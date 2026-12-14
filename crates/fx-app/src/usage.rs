//! Disk usage window: scans a folder on a worker thread and paints a
//! squarified treemap. Click a folder tile to zoom in, "Up" to zoom out.

use eframe::egui::{self, Color32, Pos2, Rect as ERect, Sense, Stroke, Vec2};
use fx_core::format_bytes;
use fx_core::treemap::{layout, Rect, SizeNode, Tile, CAPTION};
use fx_fs::size::size_tree;
use fx_fs::CancelToken;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

/// Tiles smaller than this (square points) are not drawn.
const MIN_AREA: f32 = 120.0;
/// Nesting depth painted at once.
const MAX_DEPTH: u32 = 5;

enum Msg {
    Progress(u64, u64),
    Done(SizeNode),
}

/// What the user asked the window to do.
#[derive(Debug, PartialEq, Eq)]
pub enum UsageAction {
    /// Navigate the explorer to this folder.
    Open(PathBuf),
}

/// The disk usage window state.
pub struct Usage {
    root: PathBuf,
    rx: Receiver<Msg>,
    cancel: CancelToken,
    files: u64,
    bytes: u64,
    tree: Option<SizeNode>,
    zoom: PathBuf,
    cache: Option<(PathBuf, Rect, Vec<Tile>)>,
    selected: Option<Tile>,
    last_hover: Option<Tile>,
    pub(crate) open: bool,
}

impl Usage {
    /// Start scanning `root`; `wake` is called whenever progress arrives.
    pub fn start(root: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancel = CancelToken::new();
        let token = cancel.clone();
        let scan_root = root.clone();
        let spawned = std::thread::Builder::new()
            .name("fx-scan".into())
            .spawn(move || {
                let progress_tx = tx.clone();
                let tree = size_tree(&scan_root, &token, |files, bytes| {
                    let _ = progress_tx.send(Msg::Progress(files, bytes));
                    wake();
                });
                let _ = tx.send(Msg::Done(tree));
                wake();
            });
        let mut usage = Self {
            zoom: root.clone(),
            root,
            rx,
            cancel,
            files: 0,
            bytes: 0,
            tree: None,
            cache: None,
            selected: None,
            last_hover: None,
            open: true,
        };
        if spawned.is_err() {
            // Nothing will ever arrive; show an empty tree instead of a spinner forever.
            usage.tree = Some(SizeNode {
                name: usage.root.to_string_lossy().into_owned(),
                path: usage.root.clone(),
                bytes: 0,
                files: 0,
                is_dir: true,
                children: Vec::new(),
            });
        }
        usage
    }

    fn drain(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Progress(f, b) => {
                    self.files = f;
                    self.bytes = b;
                }
                Msg::Done(tree) => {
                    self.files = tree.files;
                    self.bytes = tree.bytes;
                    self.tree = Some(tree);
                    self.cache = None;
                }
            }
        }
    }

    fn zoomed(&self) -> Option<&SizeNode> {
        let root = self.tree.as_ref()?;
        let mut node = root;
        while node.path != self.zoom {
            node = node
                .children
                .iter()
                .find(|c| c.is_dir && self.zoom.starts_with(&c.path))?;
        }
        Some(node)
    }

    fn tiles(&mut self, rect: Rect) -> &[Tile] {
        let stale = match &self.cache {
            Some((z, r, _)) => *z != self.zoom || *r != rect,
            None => true,
        };
        if stale {
            let tiles = self
                .zoomed()
                .map(|n| layout(n, rect, MAX_DEPTH, MIN_AREA))
                .unwrap_or_default();
            self.cache = Some((self.zoom.clone(), rect, tiles));
        }
        &self.cache.as_ref().expect("cache filled above").2
    }

    /// Draw the window. Returns an action for the explorer to perform.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<UsageAction> {
        self.drain();
        if self.tree.is_none() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        let mut action = None;
        let mut open = self.open;
        let title = format!("Disk usage: {}", self.root.display());
        egui::Window::new(title)
            .open(&mut open)
            .default_size(Vec2::new(860.0, 560.0))
            .min_size(Vec2::new(360.0, 240.0))
            .default_pos(ctx.content_rect().center())
            .pivot(egui::Align2::CENTER_CENTER)
            .show(ctx, |ui| {
                action = self.body(ui);
            });
        self.open = open;
        if !open {
            self.cancel.cancel();
        }
        action
    }

    fn body(&mut self, ui: &mut egui::Ui) -> Option<UsageAction> {
        let mut action = None;
        ui.horizontal(|ui| {
            let can_up = self.zoom != self.root;
            if ui
                .add_enabled(can_up, egui::Button::new("Up"))
                .on_hover_text("Zoom out one folder")
                .clicked()
            {
                if let Some(p) = self.zoom.parent() {
                    self.zoom = p.to_path_buf();
                    self.selected = None;
                }
            }
            if ui.add_enabled(can_up, egui::Button::new("Top")).clicked() {
                self.zoom = self.root.clone();
                self.selected = None;
            }
            if ui
                .button("Open folder")
                .on_hover_text("Show the zoomed folder in the explorer")
                .clicked()
            {
                action = Some(UsageAction::Open(self.zoom.clone()));
            }
            ui.separator();
            if self.tree.is_none() {
                ui.spinner();
                ui.label(format!(
                    "Scanning... {} files, {}",
                    self.files,
                    format_bytes(self.bytes)
                ));
                if ui.button("Stop").clicked() {
                    self.cancel.cancel();
                }
            } else {
                let stopped = if self.cancel.is_cancelled() {
                    " (stopped early)"
                } else {
                    ""
                };
                ui.label(format!(
                    "{} in {} files{stopped}",
                    format_bytes(self.bytes),
                    self.files
                ));
            }
        });
        ui.label(
            egui::RichText::new(self.zoom.to_string_lossy().into_owned())
                .small()
                .weak(),
        );
        // Details line (above the canvas so the canvas can take all remaining
        // space without the window growing frame after frame).
        match (&self.selected, &self.last_hover) {
            (Some(t), _) | (None, Some(t)) => {
                ui.label(format!(
                    "{}  {}  {:.1}%",
                    t.path.display(),
                    format_bytes(t.bytes),
                    t.share * 100.0
                ));
            }
            _ => {
                ui.weak("Hover a tile for details; click a folder to zoom in.");
            }
        }
        let avail = ui.available_size();
        let (response, painter) = ui.allocate_painter(
            Vec2::new(avail.x.max(10.0), avail.y.max(10.0)),
            Sense::click(),
        );
        let area = response.rect;
        let rect = Rect::new(area.min.x, area.min.y, area.width(), area.height());
        let pointer = response.hover_pos();
        let clicked = response.clicked();
        let mut hovered: Option<Tile> = None;
        let total_tiles;
        {
            let tiles = self.tiles(rect);
            total_tiles = tiles.len();
            painter.rect_filled(area, 0.0, Color32::from_gray(28));
            for t in tiles {
                let r = ERect::from_min_size(
                    Pos2::new(t.rect.x, t.rect.y),
                    Vec2::new(t.rect.w, t.rect.h),
                );
                if t.is_dir {
                    painter.rect_filled(r, 2.0, dir_color(t.depth));
                    painter.rect_stroke(
                        r,
                        2.0,
                        Stroke::new(1.0, Color32::from_gray(90)),
                        egui::StrokeKind::Inside,
                    );
                    if t.rect.w > 40.0 {
                        let caption = ERect::from_min_size(r.min, Vec2::new(r.width(), CAPTION));
                        painter.text(
                            caption.left_center() + Vec2::new(4.0, 0.0),
                            egui::Align2::LEFT_CENTER,
                            clip_text(&t.name, t.rect.w - 8.0),
                            egui::FontId::proportional(11.0),
                            Color32::from_gray(230),
                        );
                    }
                } else {
                    painter.rect_filled(r.shrink(0.5), 1.0, file_color(&t.path));
                    if t.rect.w > 48.0 && t.rect.h > 16.0 {
                        painter.text(
                            r.center(),
                            egui::Align2::CENTER_CENTER,
                            clip_text(&t.name, t.rect.w - 6.0),
                            egui::FontId::proportional(10.0),
                            Color32::from_gray(20),
                        );
                    }
                }
                if let Some(p) = pointer {
                    if t.rect.contains(p.x, p.y) {
                        hovered = Some(t.clone()); // deeper tiles come later and win
                    }
                }
            }
        }
        if let Some(h) = &hovered {
            let r =
                ERect::from_min_size(Pos2::new(h.rect.x, h.rect.y), Vec2::new(h.rect.w, h.rect.h));
            painter.rect_stroke(
                r,
                1.0,
                Stroke::new(2.0, Color32::WHITE),
                egui::StrokeKind::Inside,
            );
            response.clone().on_hover_text(format!(
                "{}\n{} ({:.1}% of this folder)",
                h.path.display(),
                format_bytes(h.bytes),
                h.share * 100.0
            ));
            if clicked {
                if h.is_dir {
                    self.zoom = h.path.clone();
                    self.selected = None;
                } else {
                    self.selected = Some(h.clone());
                }
            }
        }
        if self.tree.is_some() && total_tiles == 0 {
            painter.text(
                area.center(),
                egui::Align2::CENTER_CENTER,
                "Nothing to show (empty folder, no access, or the window is too small)",
                egui::FontId::proportional(13.0),
                Color32::from_gray(170),
            );
        }
        self.last_hover = hovered;
        action
    }
}

impl Drop for Usage {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn dir_color(depth: u32) -> Color32 {
    let g = (44 + depth.min(6) * 10) as u8;
    Color32::from_gray(g)
}

/// Files in the same folder share a hue so folder boundaries read at a glance.
fn file_color(path: &Path) -> Color32 {
    let parent = path
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut h: u32 = 2_166_136_261;
    for b in parent.bytes() {
        h = (h ^ b as u32).wrapping_mul(16_777_619);
    }
    let hue = (h % 360) as f32 / 360.0;
    let rgb = egui::ecolor::Hsva::new(hue, 0.45, 0.78, 1.0).to_srgb();
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

fn clip_text(name: &str, width: f32) -> String {
    let max_chars = (width / 6.5).max(1.0) as usize;
    if name.chars().count() <= max_chars {
        name.to_string()
    } else {
        let mut s: String = name.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}
