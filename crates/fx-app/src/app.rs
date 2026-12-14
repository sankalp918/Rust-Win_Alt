//! The explorer window. All filesystem work happens on other threads; this
//! file only renders state and dispatches user actions.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, CornerRadius, Key, Modifiers as EguiMods, RichText, Sense, Stroke,
};
use egui_extras::{Column as TableColumn, TableBuilder};
use fx_core::entry::{Entry, EntryKind};
use fx_core::format_bytes;
use fx_core::listing::{ListColumn, ListingModel, Modifiers, Selection};
use fx_core::naming::validate_name;
use fx_core::nav::{breadcrumbs, parent_dir, History};
use fx_core::time::format_timestamp;
use fx_fs::copy::{transfer, Progress, TransferMode};
use fx_fs::lister::{ListMessage, Lister};
use fx_fs::ops::OpError;
use fx_fs::search::SEARCH_CAP;
use fx_fs::size::SizeResult;
use fx_fs::CancelToken;

use crate::deep::{normalize, DeepSearch, DEBOUNCE_MS};
use crate::icons::{icon_button, Icon};
use crate::usage::{Usage, UsageAction};

const ROW_HEIGHT: f32 = 24.0;
const REFRESH_EVERY: Duration = Duration::from_secs(3);
/// Height always kept free below the file table for right-clicking the background.
const BACKGROUND_STRIP: f32 = 36.0;
/// While a big folder streams in, re-sort what has arrived at most this often.
const PARTIAL_PAINT_EVERY: Duration = Duration::from_millis(250);
const FOLDER_COLOR: Color32 = Color32::from_rgb(222, 178, 68);
const FILE_COLOR: Color32 = Color32::from_rgb(150, 160, 175);

/// What the user is being asked.
enum Dialog {
    Rename { path: PathBuf, text: String },
    NewFolder { text: String },
    Delete { paths: Vec<PathBuf> },
    Message { title: String, body: String },
}

/// A copy or move running on a worker thread.
struct Transfer {
    rx: Receiver<Progress>,
    done: Receiver<Result<(), OpError>>,
    cancel: CancelToken,
    last: Option<Progress>,
    mode: TransferMode,
}

/// The properties window.
struct Properties {
    entry: Entry,
    size: Option<SizeResult>,
    size_rx: Option<Receiver<SizeResult>>,
    cancel: CancelToken,
    open: bool,
}

/// Top-level application state.
pub struct ExplorerApp {
    history: History,
    lister: Lister,
    list_rx: Receiver<ListMessage>,
    generation: u64,
    entries: Vec<Entry>,
    incoming: Vec<Entry>,
    show_partial: bool,
    last_partial_paint: Instant,
    loading: bool,
    /// A refresh was asked for while a listing was still running.
    refresh_pending: bool,
    list_error: Option<String>,
    model: ListingModel,
    rows_cache: Vec<Entry>,
    rows_dirty: bool,
    selection: Selection,
    path_text: String,
    editing_path: bool,
    filter: String,
    text_focused: bool,
    clipboard: Option<(Vec<PathBuf>, TransferMode)>,
    transfer: Option<Transfer>,
    dialog: Option<Dialog>,
    dialog_error: Option<String>,
    dialog_needs_focus: bool,
    properties: Option<Properties>,
    /// Search the whole tree under the current folder instead of one level.
    include_subfolders: bool,
    deep: Option<DeepSearch>,
    /// When the search text last changed (debounce for subfolder search).
    filter_changed_at: Option<Instant>,
    /// Enter or the checkbox was used: start even if the text is unchanged.
    deep_retrigger: bool,
    /// Select this path once the listing that is loading has arrived.
    pending_select: Option<PathBuf>,
    usage: Option<Usage>,
    ctx: egui::Context,
    status: Option<(String, bool)>,
    last_refresh: Instant,
    quick_access: Vec<(String, PathBuf)>,
    drives: Vec<Entry>,
}

impl ExplorerApp {
    /// Create the app and start listing `start`.
    pub fn new(ctx: &egui::Context, start: PathBuf) -> Self {
        let (tx, list_rx) = mpsc::channel();
        let wake_ctx = ctx.clone();
        let lister = Lister::new(tx, move || wake_ctx.request_repaint());
        let mut app = Self {
            history: History::new(start.clone()),
            lister,
            list_rx,
            generation: 0,
            entries: Vec::new(),
            incoming: Vec::new(),
            show_partial: true,
            last_partial_paint: Instant::now(),
            loading: false,
            refresh_pending: false,
            list_error: None,
            model: ListingModel::default(),
            rows_cache: Vec::new(),
            rows_dirty: true,
            selection: Selection::default(),
            path_text: start.to_string_lossy().into_owned(),
            editing_path: false,
            filter: String::new(),
            text_focused: false,
            clipboard: None,
            transfer: None,
            dialog: None,
            dialog_error: None,
            dialog_needs_focus: false,
            properties: None,
            include_subfolders: false,
            deep: None,
            filter_changed_at: None,
            deep_retrigger: false,
            pending_select: None,
            usage: None,
            ctx: ctx.clone(),
            status: None,
            last_refresh: Instant::now(),
            quick_access: fx_fs::places::quick_access(),
            drives: fx_fs::places::drives(),
        };
        app.reload();
        app
    }

    // ----- navigation and listing -------------------------------------------------

    fn current(&self) -> PathBuf {
        self.history.current().to_path_buf()
    }

    fn navigate(&mut self, path: PathBuf) {
        // Typed names such as "Documents" are relative to the folder on
        // screen, never to the process working directory.
        let path = if path.is_absolute() {
            path
        } else {
            self.current().join(path)
        };
        if !path.is_dir() {
            self.set_status(format!("{} is not a folder.", path.display()), true);
            self.path_text = self.current().to_string_lossy().into_owned();
            return;
        }
        self.history.go(path);
        self.after_navigation();
    }

    fn after_navigation(&mut self) {
        self.selection.clear();
        self.filter.clear();
        self.model.set_filter("");
        self.stop_deep();
        self.path_text = self.current().to_string_lossy().into_owned();
        self.editing_path = false;
        self.reload();
    }

    fn reload(&mut self) {
        self.refresh_pending = false;
        self.pending_select = None;
        self.entries.clear();
        self.incoming.clear();
        self.show_partial = true;
        self.rows_dirty = true;
        self.list_error = None;
        self.loading = true;
        self.generation = self.lister.start(self.current());
        self.last_refresh = Instant::now();
    }

    /// Silent re-list that keeps the current rows until the new ones arrive.
    fn refresh(&mut self) {
        if self.loading {
            self.refresh_pending = true;
            return;
        }
        self.incoming.clear();
        self.show_partial = false;
        self.loading = true;
        self.generation = self.lister.start(self.current());
        self.last_refresh = Instant::now();
        // Subfolder results go stale after a delete or rename: run them again.
        if let Some(d) = &mut self.deep {
            let needle = d.needle().to_string();
            d.restart(&needle);
            self.rows_dirty = true;
        }
    }

    fn drain_listing(&mut self) {
        while let Ok(msg) = self.list_rx.try_recv() {
            match msg {
                ListMessage::Batch {
                    generation,
                    entries,
                } if generation == self.generation => {
                    self.incoming.extend(entries);
                    // First load of a folder: paint the first batch at once,
                    // then at most a few times a second (each paint re-sorts).
                    if self.show_partial
                        && (self.entries.is_empty()
                            || self.last_partial_paint.elapsed() >= PARTIAL_PAINT_EVERY)
                    {
                        self.entries.clone_from(&self.incoming);
                        self.rows_dirty = true;
                        self.last_partial_paint = Instant::now();
                    }
                }
                ListMessage::Done { generation } if generation == self.generation => {
                    self.entries = std::mem::take(&mut self.incoming);
                    self.loading = false;
                    self.rows_dirty = true;
                    if let Some(p) = self.pending_select.take() {
                        self.selection.set_single(p);
                    }
                    if std::mem::take(&mut self.refresh_pending) {
                        self.refresh();
                    }
                }
                ListMessage::Error {
                    generation,
                    message,
                } if generation == self.generation => {
                    self.entries.clear();
                    self.incoming.clear();
                    self.loading = false;
                    self.refresh_pending = false;
                    self.rows_dirty = true;
                    self.list_error = Some(message);
                }
                _ => {} // stale generation
            }
        }
    }

    fn rows(&mut self) -> &[Entry] {
        if self.rows_dirty {
            let source: &[Entry] = match &self.deep {
                Some(d) => &d.results,
                None => &self.entries,
            };
            self.rows_cache = self.model.rows(source).into_iter().cloned().collect();
            let paths: Vec<PathBuf> = self
                .rows_cache
                .iter()
                .map(|e| e.path().to_path_buf())
                .collect();
            self.selection.retain_existing(&paths);
            self.rows_dirty = false;
        }
        &self.rows_cache
    }

    fn set_status(&mut self, msg: String, is_error: bool) {
        self.status = Some((msg, is_error));
    }

    // ----- actions ----------------------------------------------------------------

    fn open_entry(&mut self, entry: &Entry) {
        let dir_link = entry.kind == EntryKind::Symlink && entry.path().is_dir();
        if entry.is_dir_like() || dir_link {
            self.navigate(entry.path().to_path_buf());
        } else if let Err(e) = fx_fs::open::open_path(entry.path()) {
            self.set_status(e.to_string(), true);
        }
    }

    fn open_selection(&mut self) {
        let paths = self.selection.paths();
        if paths.len() == 1 {
            if let Some(e) = self.rows().iter().find(|e| e.path() == paths[0]).cloned() {
                self.open_entry(&e);
            }
        }
    }

    fn copy_or_cut(&mut self, mode: TransferMode) {
        let paths = self.selection.paths();
        if paths.is_empty() {
            return;
        }
        let n = paths.len();
        self.clipboard = Some((paths, mode));
        let verb = if mode == TransferMode::Copy {
            "Copied"
        } else {
            "Cut"
        };
        self.set_status(
            format!(
                "{verb} {n} item(s). Paste into a folder to {}.",
                if mode == TransferMode::Copy {
                    "copy"
                } else {
                    "move"
                }
            ),
            false,
        );
    }

    fn paste(&mut self) {
        let dest = self.current();
        self.paste_to(dest);
    }

    fn paste_to(&mut self, dest: PathBuf) {
        let Some((paths, mode)) = self.clipboard.clone() else {
            return;
        };
        if self.transfer.is_some() {
            self.set_status("Another copy or move is still running.".into(), true);
            return;
        }
        let (ptx, prx) = mpsc::channel();
        let (dtx, drx) = mpsc::channel();
        let cancel = CancelToken::new();
        let token = cancel.clone();
        let spawned = std::thread::Builder::new()
            .name("fx-transfer".into())
            .spawn(move || {
                let result = transfer(&paths, &dest, mode, &token, &ptx);
                let _ = dtx.send(result);
            });
        if let Err(e) = spawned {
            self.set_status(format!("Could not start the copy: {e}"), true);
            return;
        }
        self.transfer = Some(Transfer {
            rx: prx,
            done: drx,
            cancel,
            last: None,
            mode,
        });
    }

    fn poll_transfer(&mut self, ctx: &egui::Context) {
        let Some(t) = &mut self.transfer else { return };
        while let Ok(p) = t.rx.try_recv() {
            t.last = Some(p);
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        if let Ok(result) = t.done.try_recv() {
            let mode = t.mode;
            let summary = t.last.clone();
            self.transfer = None;
            match result {
                Ok(()) => {
                    if mode == TransferMode::Move {
                        // The sources are gone; a second paste would fail.
                        self.clipboard = None;
                    }
                    let verb = if mode == TransferMode::Copy {
                        "Copied"
                    } else {
                        "Moved"
                    };
                    let detail = match &summary {
                        Some(p) => {
                            format!("{} file(s), {}", p.files_done, format_bytes(p.bytes_done))
                        }
                        None => String::new(),
                    };
                    let skipped = match &summary {
                        Some(p) if p.skipped > 0 => format!(" ({} link(s) skipped)", p.skipped),
                        _ => String::new(),
                    };
                    self.set_status(format!("{verb} {detail}{skipped}."), false);
                }
                Err(e) => self.set_status(e.to_string(), true),
            }
            self.refresh();
        }
    }

    fn start_rename(&mut self) {
        let paths = self.selection.paths();
        if paths.len() != 1 {
            return;
        }
        let name = fx_core::entry::display_name(&paths[0]);
        self.dialog = Some(Dialog::Rename {
            path: paths[0].clone(),
            text: name,
        });
        self.dialog_error = None;
        self.dialog_needs_focus = true;
    }

    fn start_delete(&mut self) {
        let paths = self.selection.paths();
        if !paths.is_empty() {
            self.dialog = Some(Dialog::Delete { paths });
            self.dialog_error = None;
        }
    }

    fn do_delete(&mut self, paths: Vec<PathBuf>) {
        let mut failed = Vec::new();
        for p in &paths {
            if let Err(e) = fx_fs::trash::trash(p) {
                failed.push(format!("{}: {e}", fx_core::entry::display_name(p)));
            }
        }
        if failed.is_empty() {
            self.set_status(
                format!("Moved {} item(s) to the Recycle Bin.", paths.len()),
                false,
            );
        } else {
            self.dialog = Some(Dialog::Message {
                title: "Some items could not be deleted".into(),
                body: failed.join("\n"),
            });
        }
        self.selection.clear();
        self.refresh();
    }

    fn show_properties(&mut self) {
        let paths = self.selection.paths();
        let Some(entry) = paths
            .first()
            .and_then(|p| self.rows().iter().find(|e| e.path() == p).cloned())
        else {
            return;
        };
        if let Some(old) = &self.properties {
            old.cancel.cancel();
        }
        let cancel = CancelToken::new();
        let mut size_rx = None;
        if entry.kind == EntryKind::Dir {
            let (tx, rx) = mpsc::channel();
            let token = cancel.clone();
            let path = entry.path().to_path_buf();
            let spawned = std::thread::Builder::new()
                .name("fx-size".into())
                .spawn(move || {
                    let _ = tx.send(fx_fs::size::dir_size(&path, &token));
                });
            // If the thread cannot start the receiver simply never fires and
            // the window shows "Calculating..."; the size is not essential.
            if spawned.is_ok() {
                size_rx = Some(rx);
            }
        }
        self.properties = Some(Properties {
            entry,
            size: None,
            size_rx,
            cancel,
            open: true,
        });
    }

    // ----- subfolder search and disk usage ----------------------------------------

    fn stop_deep(&mut self) {
        if let Some(mut d) = self.deep.take() {
            d.stop();
            self.rows_dirty = true;
        }
        self.filter_changed_at = None;
    }

    /// Start, restart or stop the subfolder search so it matches the search
    /// box, the checkbox and the folder on screen.
    fn sync_deep(&mut self) {
        let want = self.include_subfolders && !self.filter.trim().is_empty();
        if !want {
            self.stop_deep();
            self.deep_retrigger = false;
            return;
        }
        if let Some(at) = self.filter_changed_at {
            if at.elapsed() < Duration::from_millis(DEBOUNCE_MS) {
                self.ctx
                    .request_repaint_after(Duration::from_millis(DEBOUNCE_MS));
                return;
            }
        }
        self.filter_changed_at = None;
        let retrigger = std::mem::take(&mut self.deep_retrigger);
        let root = self.current();
        let needle = normalize(&self.filter);
        match &mut self.deep {
            Some(d) if *d.root() == root => {
                // After Stop the stored needle is empty: wait for Enter, the
                // checkbox or an edit rather than restarting on the next frame.
                let stopped = d.needle().is_empty();
                let edited = !stopped && d.needle() != needle;
                if edited || (stopped && retrigger) {
                    d.restart(&needle);
                    self.selection.clear();
                    self.rows_dirty = true;
                }
            }
            _ => {
                let wake_ctx = self.ctx.clone();
                self.deep = Some(DeepSearch::start(root, &needle, move || {
                    wake_ctx.request_repaint()
                }));
                self.selection.clear();
                self.rows_dirty = true;
            }
        }
    }

    fn drain_deep(&mut self) {
        if let Some(d) = &mut self.deep {
            if d.drain() {
                self.rows_dirty = true;
            }
        }
    }

    /// Navigate to the folder holding `path` and select it there.
    fn open_location(&mut self, path: PathBuf) {
        let Some(parent) = path.parent().map(|p| p.to_path_buf()) else {
            return;
        };
        self.include_subfolders = false;
        self.navigate(parent);
        self.pending_select = Some(path);
    }

    fn show_usage(&mut self, root: PathBuf) {
        let wake_ctx = self.ctx.clone();
        self.usage = Some(Usage::start(root, move || wake_ctx.request_repaint()));
    }

    fn usage_window(&mut self, ctx: &egui::Context) {
        let Some(u) = &mut self.usage else {
            return;
        };
        let action = u.show(ctx);
        if !u.open {
            self.usage = None;
        }
        if let Some(UsageAction::Open(path)) = action {
            self.navigate(path);
        }
    }

    // ----- keyboard ---------------------------------------------------------------

    fn shortcuts(&mut self, ctx: &egui::Context, dialog_was_open: bool) {
        if dialog_was_open || self.dialog.is_some() || self.text_focused {
            return;
        }
        let pressed =
            |ctx: &egui::Context, m: EguiMods, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        if pressed(ctx, EguiMods::COMMAND, Key::C) {
            self.copy_or_cut(TransferMode::Copy);
        } else if pressed(ctx, EguiMods::COMMAND, Key::X) {
            self.copy_or_cut(TransferMode::Move);
        } else if pressed(ctx, EguiMods::COMMAND, Key::V) {
            self.paste();
        } else if pressed(ctx, EguiMods::COMMAND, Key::A) {
            let order: Vec<PathBuf> = self.rows().iter().map(|e| e.path().to_path_buf()).collect();
            self.selection.select_all(&order);
        } else if pressed(ctx, EguiMods::COMMAND, Key::H) {
            let show = !self.model.show_hidden();
            self.model.set_show_hidden(show);
            self.rows_dirty = true;
        } else if pressed(ctx, EguiMods::COMMAND | EguiMods::SHIFT, Key::N) {
            self.run(Action::NewFolder);
        } else if pressed(ctx, EguiMods::ALT, Key::Enter) {
            self.show_properties();
        } else if pressed(ctx, EguiMods::NONE, Key::F2) {
            self.start_rename();
        } else if pressed(ctx, EguiMods::NONE, Key::F5) {
            self.refresh();
        } else if pressed(ctx, EguiMods::NONE, Key::Delete) {
            self.start_delete();
        } else if pressed(ctx, EguiMods::NONE, Key::Enter) {
            self.open_selection();
        } else if pressed(ctx, EguiMods::NONE, Key::Backspace)
            || pressed(ctx, EguiMods::ALT, Key::ArrowLeft)
        {
            if self.history.back().is_some() {
                self.after_navigation();
            }
        } else if pressed(ctx, EguiMods::ALT, Key::ArrowRight) {
            if self.history.forward().is_some() {
                self.after_navigation();
            }
        } else if pressed(ctx, EguiMods::ALT, Key::ArrowUp) {
            if let Some(p) = parent_dir(&self.current()) {
                self.navigate(p);
            }
        } else if pressed(ctx, EguiMods::NONE, Key::Escape) {
            self.selection.clear();
        }
    }

    // ----- panels -----------------------------------------------------------------

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if icon_button(ui, Icon::Back, self.history.can_back(), "Back").clicked() {
                self.history.back();
                self.after_navigation();
            }
            if icon_button(ui, Icon::Forward, self.history.can_forward(), "Forward").clicked() {
                self.history.forward();
                self.after_navigation();
            }
            let parent = parent_dir(&self.current());
            if icon_button(ui, Icon::Up, parent.is_some(), "Up (Alt+Up)").clicked() {
                if let Some(p) = parent {
                    self.navigate(p);
                }
            }
            if icon_button(ui, Icon::Refresh, true, "Refresh (F5)").clicked() {
                self.refresh();
            }
            ui.separator();

            let search_width = 220.0;
            let check_width = 140.0;
            let avail = ui.available_width() - search_width - check_width - 16.0;
            ui.allocate_ui_with_layout(
                egui::vec2(avail.max(100.0), ROW_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    self.path_bar(ui);
                },
            );

            let hint = if self.include_subfolders {
                "Search this folder and subfolders"
            } else {
                "Search this folder"
            };
            let search = ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text(hint)
                    .desired_width(search_width - 8.0),
            );
            self.text_focused |= search.has_focus();
            if search.changed() {
                self.model.set_filter(&self.filter);
                self.rows_dirty = true;
                self.filter_changed_at = Some(Instant::now());
            }
            if search.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.filter_changed_at = None; // search right now
                self.deep_retrigger = true;
            }
            if ui
                .checkbox(&mut self.include_subfolders, "Include subfolders")
                .on_hover_text("Also match files and folders anywhere beneath this folder")
                .changed()
            {
                self.filter_changed_at = None;
                self.deep_retrigger = true;
            }
        });
    }

    fn path_bar(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::symmetric(6, 2))
            .corner_radius(CornerRadius::same(4));
        frame.show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if self.editing_path {
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.path_text)
                        .desired_width(ui.available_width() - 60.0),
                );
                self.text_focused |= edit.has_focus();
                if !edit.has_focus() && !edit.lost_focus() {
                    edit.request_focus();
                }
                let go = ui.button("Go").clicked()
                    || (edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
                if go {
                    let target = PathBuf::from(self.path_text.trim());
                    self.editing_path = false;
                    self.navigate(target);
                } else if ui.input(|i| i.key_pressed(Key::Escape)) {
                    self.editing_path = false;
                    self.path_text = self.current().to_string_lossy().into_owned();
                }
            } else {
                let crumbs = breadcrumbs(&self.current());
                let mut go: Option<PathBuf> = None;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (i, c) in crumbs.iter().enumerate() {
                        if i > 0 {
                            ui.weak("›");
                        }
                        if ui.add(egui::Button::new(&c.label).frame(false)).clicked() {
                            go = Some(c.path.clone());
                        }
                    }
                    let rest = ui.available_size();
                    if ui.allocate_response(rest, Sense::click()).clicked() {
                        self.editing_path = true;
                    }
                });
                if let Some(p) = go {
                    self.navigate(p);
                }
            }
        });
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let current = self.current();
        let mut go: Option<PathBuf> = None;
        ui.add_space(6.0);
        ui.label(RichText::new("Quick access").small().weak());
        for (label, path) in &self.quick_access {
            if ui.selectable_label(*path == current, label).clicked() {
                go = Some(path.clone());
            }
        }
        ui.add_space(8.0);
        ui.label(RichText::new("This PC").small().weak());
        for d in &self.drives {
            let label = d.path().to_string_lossy().into_owned();
            if ui.selectable_label(d.path() == current, label).clicked() {
                go = Some(d.path().to_path_buf());
            }
        }
        if let Some(p) = go {
            self.navigate(p);
        }
    }

    fn file_table(&mut self, ui: &mut egui::Ui) {
        if let Some(err) = &self.list_error {
            ui.add_space(12.0);
            ui.colored_label(
                Color32::from_rgb(200, 60, 60),
                format!("Cannot open this folder: {err}"),
            );
            return;
        }
        self.rows();
        let rows = std::mem::take(&mut self.rows_cache);
        let column = self.model.column();
        let descending = self.model.descending();
        let modifiers = ui.input(|i| Modifiers {
            ctrl: i.modifiers.command,
            shift: i.modifiers.shift,
        });

        let mut clicked_column: Option<ListColumn> = None;
        let mut clicked: Option<usize> = None;
        let mut secondary: Option<usize> = None;
        let mut opened: Option<Entry> = None;
        let mut action: Option<Action> = None;
        let clipboard_ready = self.clipboard.is_some();
        let selection = self.selection.clone();
        let deep_root: Option<PathBuf> = self.deep.as_ref().map(|d| d.root().clone());

        // The header row is laid out outside the scrolled body.
        let table_height = (ui.available_height() - ROW_HEIGHT - BACKGROUND_STRIP).max(ROW_HEIGHT);
        let body = TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(TableColumn::remainder().at_least(160.0).clip(true))
            .column(TableColumn::initial(130.0).at_least(90.0))
            .column(TableColumn::initial(110.0).at_least(70.0).clip(true))
            .column(TableColumn::initial(90.0).at_least(60.0))
            .min_scrolled_height(0.0)
            // Leave a strip below the rows so the background context menu
            // (New folder, Paste, ...) stays reachable in long folders.
            .max_scroll_height(table_height)
            .header(ROW_HEIGHT, |mut header| {
                for col in ListColumn::ALL {
                    header.col(|ui| {
                        let text = RichText::new(col.title()).strong();
                        if ui
                            .add(egui::Label::new(text).sense(Sense::click()))
                            .clicked()
                        {
                            clicked_column = Some(col);
                        }
                        if col == column {
                            sort_arrow(ui, descending);
                        }
                    });
                }
            })
            .body(|body| {
                body.rows(ROW_HEIGHT, rows.len(), |mut row| {
                    let i = row.index();
                    let e = &rows[i];
                    row.set_selected(selection.contains(e.path()));
                    row.col(|ui| {
                        icon(ui, e);
                        let name = if e.hidden {
                            RichText::new(e.name()).weak()
                        } else {
                            RichText::new(e.name())
                        };
                        ui.label(name);
                        if let Some(root) = &deep_root {
                            if let Some(rel) = e
                                .path()
                                .parent()
                                .and_then(|p| p.strip_prefix(root).ok())
                                .filter(|r| !r.as_os_str().is_empty())
                            {
                                ui.weak(format!("in {}", rel.display()));
                            }
                        }
                    });
                    row.col(|ui| {
                        ui.label(e.modified.map(format_timestamp).unwrap_or_default());
                    });
                    row.col(|ui| {
                        ui.label(e.type_label());
                    });
                    row.col(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(e.size_text())
                        });
                    });
                    let response = row.response();
                    if response.double_clicked() {
                        opened = Some(e.clone());
                    } else if response.clicked() {
                        clicked = Some(i);
                    } else if response.secondary_clicked() {
                        secondary = Some(i);
                    }
                    response.context_menu(|ui| {
                        if ui.button("Open").clicked() {
                            opened = Some(e.clone());
                            ui.close();
                        }
                        if deep_root.is_some() && ui.button("Open location").clicked() {
                            action = Some(Action::OpenLocation(e.path().to_path_buf()));
                            ui.close();
                        }
                        if e.kind == EntryKind::Dir && ui.button("Disk usage").clicked() {
                            action = Some(Action::DiskUsage(e.path().to_path_buf()));
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Cut").clicked() {
                            action = Some(Action::Cut);
                            ui.close();
                        }
                        if ui.button("Copy").clicked() {
                            action = Some(Action::Copy);
                            ui.close();
                        }
                        if e.is_dir_like()
                            && ui
                                .add_enabled(clipboard_ready, egui::Button::new("Paste into"))
                                .clicked()
                        {
                            action = Some(Action::PasteInto(e.path().to_path_buf()));
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Rename").clicked() {
                            action = Some(Action::Rename);
                            ui.close();
                        }
                        if ui.button("Delete").clicked() {
                            action = Some(Action::Delete);
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Properties").clicked() {
                            action = Some(Action::Properties);
                            ui.close();
                        }
                    });
                });
            });

        // Right-click on the empty area below the rows.
        let empty = ui.allocate_response(ui.available_size(), Sense::click());
        if empty.clicked() {
            self.selection.clear();
        }
        empty.context_menu(|ui| {
            if ui.button("New folder").clicked() {
                action = Some(Action::NewFolder);
                ui.close();
            }
            if ui
                .add_enabled(clipboard_ready, egui::Button::new("Paste"))
                .clicked()
            {
                action = Some(Action::Paste);
                ui.close();
            }
            if ui.button("Refresh").clicked() {
                action = Some(Action::Refresh);
                ui.close();
            }
            if ui.button("Disk usage of this folder").clicked() {
                action = Some(Action::DiskUsage(self.current()));
                ui.close();
            }
            let label = if self.model.show_hidden() {
                "Hide hidden items"
            } else {
                "Show hidden items"
            };
            if ui.button(label).clicked() {
                action = Some(Action::ToggleHidden);
                ui.close();
            }
        });
        let _ = body;

        if clicked.is_some() || secondary.is_some() {
            let order: Vec<PathBuf> = rows.iter().map(|e| e.path().to_path_buf()).collect();
            if let Some(i) = clicked {
                self.selection.click(&order, i, modifiers);
            }
            if let Some(i) = secondary {
                if !self.selection.contains(&order[i]) {
                    self.selection.set_single(order[i].clone());
                }
            }
        }
        self.rows_cache = rows;
        if let Some(c) = clicked_column {
            self.model.click_column(c);
            self.rows_dirty = true;
        }
        if let Some(e) = opened {
            self.open_entry(&e);
        }
        if let Some(a) = action {
            self.run(a);
        }
    }

    fn run(&mut self, action: Action) {
        match action {
            Action::Cut => self.copy_or_cut(TransferMode::Move),
            Action::Copy => self.copy_or_cut(TransferMode::Copy),
            Action::Paste => self.paste(),
            Action::PasteInto(dir) => self.paste_to(dir),
            Action::Rename => self.start_rename(),
            Action::Delete => self.start_delete(),
            Action::Properties => self.show_properties(),
            Action::NewFolder => {
                self.dialog = Some(Dialog::NewFolder {
                    text: "New folder".into(),
                });
                self.dialog_error = None;
                self.dialog_needs_focus = true;
            }
            Action::Refresh => self.refresh(),
            Action::OpenLocation(path) => self.open_location(path),
            Action::DiskUsage(path) => self.show_usage(path),
            Action::ToggleHidden => {
                let show = !self.model.show_hidden();
                self.model.set_show_hidden(show);
                self.rows_dirty = true;
            }
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let total = self.rows().len();
        let selected = self.selection.len();
        let selected_bytes: u64 = {
            let sel = &self.selection;
            self.rows_cache
                .iter()
                .filter(|e| sel.contains(e.path()))
                .map(|e| e.size)
                .sum()
        };
        let deep_status = self
            .deep
            .as_ref()
            .map(|d| (d.done, d.truncated(), d.error.clone()));
        ui.horizontal(|ui| {
            if self.loading {
                ui.spinner();
            }
            match deep_status {
                Some((_, _, Some(err))) => {
                    ui.colored_label(Color32::from_rgb(200, 60, 60), err);
                }
                Some((false, _, None)) => {
                    ui.spinner();
                    ui.label(format!("Searching subfolders... {total} found"));
                    if ui.button("Stop").clicked() {
                        if let Some(d) = &mut self.deep {
                            d.stop();
                        }
                    }
                }
                Some((true, truncated, None)) => {
                    let cap = if truncated {
                        format!(" (showing the first {SEARCH_CAP})")
                    } else {
                        String::new()
                    };
                    ui.label(format!("{total} found in subfolders{cap}"));
                }
                None => {
                    ui.label(format!("{total} items"));
                }
            }
            if selected > 0 {
                ui.separator();
                ui.label(format!(
                    "{selected} selected, {}",
                    format_bytes(selected_bytes)
                ));
            }
            if let Some(t) = &self.transfer {
                ui.separator();
                let (frac, text) = match &t.last {
                    Some(p) if p.bytes_total > 0 => (
                        p.bytes_done as f32 / p.bytes_total as f32,
                        format!(
                            "{} / {}  {}",
                            format_bytes(p.bytes_done),
                            format_bytes(p.bytes_total),
                            fx_core::entry::display_name(&p.current)
                        ),
                    ),
                    Some(p) if p.files_total > 0 => (
                        p.files_done as f32 / p.files_total as f32,
                        format!("{} / {} files", p.files_done, p.files_total),
                    ),
                    _ => (0.0, "Preparing...".to_string()),
                };
                let verb = if t.mode == TransferMode::Copy {
                    "Copying"
                } else {
                    "Moving"
                };
                ui.label(verb);
                ui.add(egui::ProgressBar::new(frac).desired_width(200.0).text(text));
                if ui.button("Cancel").clicked() {
                    t.cancel.cancel();
                }
            }
            if let Some((msg, is_error)) = &self.status {
                ui.separator();
                let text = if *is_error {
                    RichText::new(msg).color(Color32::from_rgb(200, 60, 60))
                } else {
                    RichText::new(msg)
                };
                ui.label(text);
            }
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        let mut keep = true;
        let mut focus_text = false;
        let mut dialog = dialog;
        let error = self.dialog_error.clone();
        let needs_focus = std::mem::take(&mut self.dialog_needs_focus);
        let mut result: Option<Result<(), OpError>> = None;
        let modal = egui::Modal::new(egui::Id::unique("fx-dialog")).show(ctx, |ui| {
            ui.set_width(380.0);
            match &mut dialog {
                Dialog::Rename { path, text } => {
                    ui.heading("Rename");
                    ui.label(format!(
                        "New name for {}:",
                        fx_core::entry::display_name(path)
                    ));
                    let id = egui::Id::unique("fx-rename-edit");
                    let edit = ui.add(
                        egui::TextEdit::singleline(text)
                            .id(id)
                            .desired_width(f32::INFINITY),
                    );
                    focus_text = edit.has_focus();
                    if needs_focus {
                        edit.request_focus();
                        select_stem(ui.ctx(), id, text);
                    }
                    let live = validate_name(text)
                        .err()
                        .map(|e| e.message().to_string())
                        .or(error.clone());
                    if let Some(msg) = &live {
                        ui.colored_label(Color32::from_rgb(200, 60, 60), msg);
                    }
                    let ok = validate_name(text).is_ok();
                    let submit = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.add_space(8.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled(ok, egui::Button::new("Rename")).clicked()
                            || (submit && ok)
                        {
                            result = Some(fx_fs::ops::rename(path, text).map(|_| ()));
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::NewFolder { text } => {
                    ui.heading("New folder");
                    let edit =
                        ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY));
                    focus_text = edit.has_focus();
                    if needs_focus {
                        edit.request_focus();
                    }
                    let live = validate_name(text)
                        .err()
                        .map(|e| e.message().to_string())
                        .or(error.clone());
                    if let Some(msg) = &live {
                        ui.colored_label(Color32::from_rgb(200, 60, 60), msg);
                    }
                    let ok = validate_name(text).is_ok();
                    let submit = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.add_space(8.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled(ok, egui::Button::new("Create")).clicked()
                            || (submit && ok)
                        {
                            result = Some(
                                fx_fs::ops::create_dir(self.history.current(), text).map(|_| ()),
                            );
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Delete { paths } => {
                    ui.heading(format!("Move {} item(s) to the Recycle Bin?", paths.len()));
                    egui::ScrollArea::vertical()
                        .max_height(160.0)
                        .show(ui, |ui| {
                            for p in paths.iter().take(50) {
                                ui.label(fx_core::entry::display_name(p));
                            }
                            if paths.len() > 50 {
                                ui.weak(format!("... and {} more", paths.len() - 50));
                            }
                        });
                    ui.add_space(8.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Delete").clicked() || ui.input(|i| i.key_pressed(Key::Enter))
                        {
                            result = Some(Ok(()));
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Message { title, body } => {
                    ui.heading(title.as_str());
                    egui::ScrollArea::vertical()
                        .max_height(200.0)
                        .show(ui, |ui| ui.label(body.as_str()));
                    ui.add_space(8.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("OK").clicked() || ui.input(|i| i.key_pressed(Key::Enter)) {
                            keep = false;
                        }
                    });
                }
            }
        });
        self.text_focused |= focus_text;
        if modal.should_close() || ctx.input(|i| i.key_pressed(Key::Escape)) {
            keep = false;
        }
        match result {
            Some(Ok(())) => {
                match dialog {
                    Dialog::Delete { paths } => self.do_delete(paths),
                    Dialog::Rename { path, text } => {
                        self.selection.set_single(path.with_file_name(&text));
                        self.refresh();
                    }
                    Dialog::NewFolder { text } => {
                        self.selection
                            .set_single(self.history.current().join(&text));
                        self.refresh();
                    }
                    Dialog::Message { .. } => self.refresh(),
                }
                self.dialog_error = None;
            }
            Some(Err(e)) => {
                self.dialog_error = Some(e.to_string());
                self.dialog = Some(dialog);
            }
            None => {
                if keep {
                    self.dialog = Some(dialog);
                } else {
                    self.dialog_error = None;
                }
            }
        }
    }

    fn properties_window(&mut self, ctx: &egui::Context) {
        let Some(props) = &mut self.properties else {
            return;
        };
        if let Some(rx) = &props.size_rx {
            if let Ok(r) = rx.try_recv() {
                props.size = Some(r);
                props.size_rx = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        }
        let e = props.entry.clone();
        let size = props.size;
        let mut open = props.open;
        egui::Window::new(format!("{} properties", e.name()))
            .open(&mut open)
            .resizable(false)
            .default_pos(ctx.content_rect().center())
            .pivot(egui::Align2::CENTER_CENTER)
            .show(ctx, |ui| {
                egui::Grid::new("props")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Type");
                        ui.label(e.type_label());
                        ui.end_row();
                        ui.label("Location");
                        ui.label(
                            e.path()
                                .parent()
                                .map(|p| p.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        );
                        ui.end_row();
                        ui.label("Size");
                        match (e.kind, size) {
                            (EntryKind::Dir, None) => {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label("Calculating...");
                                });
                            }
                            (EntryKind::Dir, Some(r)) => {
                                ui.label(format!(
                                    "{} ({} files, {} folders){}",
                                    format_bytes(r.bytes),
                                    r.files,
                                    r.dirs.saturating_sub(1),
                                    if r.cancelled { ", stopped" } else { "" }
                                ));
                            }
                            _ => {
                                ui.label(format!("{} ({} bytes)", format_bytes(e.size), e.size));
                            }
                        }
                        ui.end_row();
                        ui.label("Modified");
                        ui.label(
                            e.modified
                                .map(|m| format!("{} UTC", format_timestamp(m)))
                                .unwrap_or_default(),
                        );
                        ui.end_row();
                        ui.label("Hidden");
                        ui.label(if e.hidden { "Yes" } else { "No" });
                        ui.end_row();
                    });
            });
        if !open {
            props.cancel.cancel();
            self.properties = None;
        }
    }
}

/// Something chosen from a menu.
enum Action {
    Cut,
    Copy,
    Paste,
    PasteInto(PathBuf),
    Rename,
    Delete,
    Properties,
    NewFolder,
    Refresh,
    OpenLocation(PathBuf),
    DiskUsage(PathBuf),
    ToggleHidden,
}

impl eframe::App for ExplorerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let dialog_was_open = self.dialog.is_some();
        self.text_focused = false;
        self.drain_listing();
        self.drain_deep();
        self.sync_deep();
        self.poll_transfer(&ctx);
        if self.last_refresh.elapsed() > REFRESH_EVERY
            && self.dialog.is_none()
            && self.transfer.is_none()
            && self.deep.is_none()
            && self.entries.len() < 5000
        {
            self.refresh();
        }
        ctx.request_repaint_after(REFRESH_EVERY);

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.add_space(2.0);
            self.status_bar(ui);
            ui.add_space(2.0);
        });
        egui::Panel::left("sidebar")
            .default_size(170.0)
            .show(ui, |ui| self.sidebar(ui));
        egui::CentralPanel::default().show(ui, |ui| self.file_table(ui));

        self.dialogs(&ctx);
        self.properties_window(&ctx);
        self.usage_window(&ctx);
        self.shortcuts(&ctx, dialog_was_open);
    }
}

/// Select the part of `name` before the extension so typing replaces it,
/// the way Explorer's inline rename does.
fn select_stem(ctx: &egui::Context, id: egui::Id, name: &str) {
    use egui::text::{CCursor, CCursorRange};
    let stem_chars = fx_core::naming::stem_len(name);
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    state.cursor.set_char_range(Some(CCursorRange::two(
        CCursor::new(0),
        CCursor::new(stem_chars),
    )));
    egui::TextEdit::store_state(ctx, id, state);
}

fn icon(ui: &mut egui::Ui, e: &Entry) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 14.0), Sense::hover());
    let p = ui.painter();
    match e.kind {
        EntryKind::Dir | EntryKind::Drive => {
            let tab = egui::Rect::from_min_size(rect.min, egui::vec2(7.0, 3.0));
            let body =
                egui::Rect::from_min_max(egui::pos2(rect.left(), rect.top() + 2.0), rect.max);
            p.rect_filled(tab, CornerRadius::same(1), FOLDER_COLOR);
            p.rect_filled(body, CornerRadius::same(2), FOLDER_COLOR);
        }
        EntryKind::File | EntryKind::Symlink => {
            let body = egui::Rect::from_min_max(
                egui::pos2(rect.left() + 3.0, rect.top()),
                egui::pos2(rect.right() - 3.0, rect.bottom()),
            );
            p.rect_stroke(
                body,
                CornerRadius::same(1),
                Stroke::new(1.2, FILE_COLOR),
                egui::StrokeKind::Inside,
            );
            for i in 0..3 {
                let y = body.top() + 4.0 + i as f32 * 3.0;
                p.line_segment(
                    [
                        egui::pos2(body.left() + 2.5, y),
                        egui::pos2(body.right() - 2.5, y),
                    ],
                    Stroke::new(1.0, FILE_COLOR.linear_multiply(0.6)),
                );
            }
            if e.kind == EntryKind::Symlink {
                p.circle_filled(
                    egui::pos2(body.right(), body.bottom()),
                    3.0,
                    Color32::from_rgb(90, 160, 240),
                );
            }
        }
    }
}

fn sort_arrow(ui: &mut egui::Ui, descending: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
    let c = rect.center();
    let (top, bottom) = (c.y - 3.0, c.y + 3.0);
    let pts = if descending {
        vec![
            egui::pos2(c.x - 4.0, top),
            egui::pos2(c.x + 4.0, top),
            egui::pos2(c.x, bottom),
        ]
    } else {
        vec![
            egui::pos2(c.x, top),
            egui::pos2(c.x + 4.0, bottom),
            egui::pos2(c.x - 4.0, bottom),
        ]
    };
    ui.painter().add(egui::Shape::convex_polygon(
        pts,
        ui.visuals().strong_text_color(),
        Stroke::NONE,
    ));
}
