//! The event viewer window. The UI thread never touches the event log; it
//! renders state and hands work to the threads in `worker`.

use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

use eframe::egui::{self, Color32, Key, Modifiers, RichText, Sense, Stroke};
use egui_extras::{Column as TableColumn, TableBuilder};
use ev_core::filter::{parse_event_ids, Filter, LevelSet, TimeRange};
use ev_core::model::{ChannelInfo, EventRecord, Level};
use ev_core::pager::{EventList, LoadAdvice};
use ev_core::view::{details_text, format_time_short, EventColumn, EventTable};
use ev_probe::{EventSource, SourceError};

use crate::icons::{icon_button, Icon};
use crate::worker::{self, Bench, LoadMsg, Loader, MessageMsg, Messages};

const ROW_HEIGHT: f32 = 22.0;
/// Rows kept in memory per query. Older events need a narrower filter.
const ROW_CAP: usize = 200_000;
const CLASSIC: [&str; 4] = ["Application", "Security", "Setup", "System"];

/// Top-level application state.
pub struct EventViewerApp {
    source: Arc<dyn EventSource>,
    utc_offset: i64,
    channels: Vec<ChannelInfo>,
    channels_rx: Option<Receiver<Result<Vec<ChannelInfo>, SourceError>>>,
    channel_filter: String,
    channel: String,
    // query state
    loader: Loader,
    load_rx: Receiver<LoadMsg>,
    generation: u64,
    loading: bool,
    load_error: Option<String>,
    list: EventList,
    table: EventTable,
    order: Vec<usize>,
    order_dirty: bool,
    selected: Option<u64>,
    scroll_to_selected: Option<u64>,
    // messages
    messages: Messages,
    msg_rx: Receiver<MessageMsg>,
    // filter UI
    levels: LevelSet,
    ids_text: String,
    ids_error: Option<String>,
    providers_text: String,
    time_idx: usize,
    text: String,
    search_messages: bool,
    applied: Filter,
    text_focused: bool,
    // benchmark
    bench_rx: Option<Receiver<Bench>>,
    bench: Option<Bench>,
    status: Option<(String, bool)>,
}

impl EventViewerApp {
    /// Build the app and start listing channels and the System log.
    pub fn new(ctx: &egui::Context, source: Arc<dyn EventSource>) -> Self {
        let (load_tx, load_rx) = mpsc::channel();
        let (msg_tx, msg_rx) = mpsc::channel();
        let wake = {
            let c = ctx.clone();
            move || c.request_repaint()
        };
        let loader = Loader::new(source.clone(), load_tx, wake.clone());
        let messages = Messages::new(source.clone(), msg_tx, wake.clone());
        let channels_rx = Some(worker::list_channels(source.clone(), wake));
        let mut app = Self {
            utc_offset: source.utc_offset_secs(),
            source,
            channels: Vec::new(),
            channels_rx,
            channel_filter: String::new(),
            channel: "System".to_string(),
            loader,
            load_rx,
            generation: 0,
            loading: false,
            load_error: None,
            list: EventList::new(ROW_CAP),
            table: EventTable::default(),
            order: Vec::new(),
            order_dirty: true,
            selected: None,
            scroll_to_selected: None,
            messages,
            msg_rx,
            levels: LevelSet::all(),
            ids_text: String::new(),
            ids_error: None,
            providers_text: String::new(),
            time_idx: 0,
            text: String::new(),
            search_messages: false,
            applied: Filter::default(),
            text_focused: false,
            bench_rx: None,
            bench: None,
            status: None,
        };
        app.run_query();
        app
    }

    // ----- query lifecycle ---------------------------------------------------

    fn build_filter(&mut self) -> Option<Filter> {
        let event_ids = match parse_event_ids(&self.ids_text) {
            Ok(v) => {
                self.ids_error = None;
                v
            }
            Err(e) => {
                self.ids_error = Some(e);
                return None;
            }
        };
        let providers: Vec<String> = self
            .providers_text
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .take(32)
            .collect();
        Some(Filter {
            levels: self.levels,
            event_ids,
            providers,
            time: TimeRange::CHOICES[self.time_idx.min(TimeRange::CHOICES.len() - 1)].1,
            text: self.text.trim().chars().take(256).collect(),
        })
    }

    fn run_query(&mut self) {
        let Some(filter) = self.build_filter() else {
            return;
        };
        self.applied = filter;
        self.list.clear();
        self.order.clear();
        self.order_dirty = true;
        self.selected = None;
        self.load_error = None;
        self.messages.reset();
        self.loading = true;
        self.generation = self
            .loader
            .start(&self.channel, &self.applied, self.search_messages);
    }

    fn select_channel(&mut self, name: String) {
        if name != self.channel {
            self.channel = name;
            self.run_query();
        }
    }

    fn drain(&mut self) {
        if let Some(rx) = &self.channels_rx {
            if let Ok(result) = rx.try_recv() {
                match result {
                    Ok(list) => self.channels = list,
                    Err(e) => self.status = Some((format!("Could not list logs: {e}"), true)),
                }
                self.channels_rx = None;
            }
        }
        while let Ok(msg) = self.load_rx.try_recv() {
            match msg {
                LoadMsg::Page { generation, page } if generation == self.generation => {
                    let exhausted = page.exhausted;
                    let any = !page.records.is_empty();
                    self.list.push_page(page.records);
                    if exhausted {
                        self.list.mark_exhausted();
                    }
                    self.loading = false;
                    if any {
                        self.order_dirty = true;
                    }
                }
                LoadMsg::Error { generation, error } if generation == self.generation => {
                    self.loading = false;
                    self.load_error = Some(error.to_string());
                }
                _ => {}
            }
        }
        while let Ok(m) = self.msg_rx.try_recv() {
            self.messages.finished(&m.channel, m.record_id);
            if m.channel == self.channel && self.list.set_message(m.record_id, m.text) {
                // A text filter over messages may change which rows match.
                if !self.table_text_empty() {
                    self.order_dirty = true;
                }
            }
        }
        if let Some(rx) = &self.bench_rx {
            if let Ok(b) = rx.try_recv() {
                self.bench = Some(b);
                self.bench_rx = None;
            }
        }
    }

    fn table_text_empty(&self) -> bool {
        self.applied.text.trim().is_empty()
    }

    fn ensure_order(&mut self) {
        if self.order_dirty {
            self.order = self.table.order(self.list.records());
            self.order_dirty = false;
        }
    }

    fn request_more_if_needed(&mut self, last_visible: usize) {
        if self.loading || self.load_error.is_some() {
            return;
        }
        match self.list.advice(0, last_visible) {
            LoadAdvice::LoadMore => {
                self.loading = true;
                self.loader.request_more();
            }
            LoadAdvice::Enough | LoadAdvice::Exhausted | LoadAdvice::LimitReached => {}
        }
    }

    fn selected_record(&self) -> Option<&EventRecord> {
        let id = self.selected?;
        self.list.position(id).map(|i| &self.list.records()[i])
    }

    fn move_selection(&mut self, delta: i64) {
        self.ensure_order();
        if self.order.is_empty() {
            return;
        }
        let current = self
            .selected
            .and_then(|id| self.list.position(id))
            .and_then(|idx| self.order.iter().position(|&i| i == idx));
        let next = match current {
            Some(p) => (p as i64 + delta).clamp(0, self.order.len() as i64 - 1) as usize,
            None => 0,
        };
        let id = self.list.records()[self.order[next]].record_id;
        self.selected = Some(id);
        self.scroll_to_selected = Some(id);
    }

    // ----- panels ------------------------------------------------------------

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Levels").small().weak());
            for level in Level::ALL {
                let mut on = self.levels.contains(level);
                let text = RichText::new(level.label()).color(if on {
                    level_color(level)
                } else {
                    ui.visuals().weak_text_color()
                });
                if ui.toggle_value(&mut on, text).changed() {
                    self.levels.set(level, on);
                }
            }
            ui.separator();
            ui.label(RichText::new("Event IDs").small().weak());
            let ids = ui.add(
                egui::TextEdit::singleline(&mut self.ids_text)
                    .hint_text("e.g. 41, 1000-1099, -7036")
                    .desired_width(170.0),
            );
            self.text_focused |= ids.has_focus();
            ui.label(RichText::new("Source").small().weak());
            let prov = ui.add(
                egui::TextEdit::singleline(&mut self.providers_text)
                    .hint_text("provider names, comma separated")
                    .desired_width(200.0),
            );
            self.text_focused |= prov.has_focus();
            egui::ComboBox::from_id_salt("time-range")
                .selected_text(TimeRange::CHOICES[self.time_idx].0)
                .show_ui(ui, |ui| {
                    for (i, (label, _)) in TimeRange::CHOICES.iter().enumerate() {
                        ui.selectable_value(&mut self.time_idx, i, *label);
                    }
                });
            ui.separator();
            let search = ui.add(
                egui::TextEdit::singleline(&mut self.text)
                    .hint_text("Find text")
                    .desired_width(180.0),
            );
            self.text_focused |= search.has_focus();
            ui.checkbox(&mut self.search_messages, "in messages")
                .on_hover_text(
                    "Also search the message text. Every candidate event is formatted \
                     first, which is what makes free-text search slow in any viewer.",
                );
            let submitted = (ids.lost_focus() || prov.lost_focus() || search.lost_focus())
                && ui.input(|i| i.key_pressed(Key::Enter));
            if ui.button("Apply").clicked() || submitted {
                self.run_query();
            }
            if ui.button("Clear").clicked() {
                self.levels = LevelSet::all();
                self.ids_text.clear();
                self.ids_error = None;
                self.providers_text.clear();
                self.time_idx = 0;
                self.text.clear();
                self.search_messages = false;
                self.run_query();
            }
            if icon_button(ui, Icon::Refresh, true, "Refresh (F5)").clicked() {
                self.run_query();
            }
            ui.separator();
            let benching = self.bench_rx.is_some();
            if ui
                .add_enabled(!benching, egui::Button::new("Benchmark"))
                .on_hover_text("Time this log: first page, 10 000 events, 100 messages")
                .clicked()
            {
                let wake = {
                    let c = ui.ctx().clone();
                    move || c.request_repaint()
                };
                self.bench_rx = Some(worker::run_bench(
                    self.source.clone(),
                    self.channel.clone(),
                    wake,
                ));
            }
            if benching {
                ui.spinner();
            }
        });
        if let Some(e) = &self.ids_error {
            ui.colored_label(Color32::from_rgb(200, 60, 60), e);
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let mut go: Option<String> = None;
        ui.add_space(6.0);
        ui.label(RichText::new("Windows Logs").small().weak());
        for name in CLASSIC {
            let count = self
                .channels
                .iter()
                .find(|c| c.name == name)
                .and_then(|c| c.record_count);
            let label = match count {
                Some(n) => format!("{name}  ({n})"),
                None => name.to_string(),
            };
            if ui.selectable_label(self.channel == name, label).clicked() {
                go = Some(name.to_string());
            }
        }
        ui.add_space(8.0);
        ui.label(RichText::new("Applications and Services").small().weak());
        let edit = ui.add(
            egui::TextEdit::singleline(&mut self.channel_filter)
                .hint_text("filter logs")
                .desired_width(f32::INFINITY),
        );
        self.text_focused |= edit.has_focus();
        let needle = self.channel_filter.trim().to_lowercase();
        if self.channels_rx.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("listing...");
            });
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for c in &self.channels {
                    if CLASSIC.contains(&c.name.as_str()) {
                        continue;
                    }
                    if !needle.is_empty() && !c.name.to_lowercase().contains(&needle) {
                        continue;
                    }
                    if ui
                        .selectable_label(self.channel == c.name, &c.name)
                        .on_hover_text(&c.name)
                        .clicked()
                    {
                        go = Some(c.name.clone());
                    }
                }
            });
        if let Some(name) = go {
            self.select_channel(name);
        }
    }

    fn table(&mut self, ui: &mut egui::Ui) {
        if let Some(err) = &self.load_error {
            ui.add_space(12.0);
            ui.colored_label(Color32::from_rgb(200, 60, 60), err);
            return;
        }
        self.ensure_order();
        let order = std::mem::take(&mut self.order);
        let records = self.list.records();
        let column = self.table.column();
        let descending = self.table.descending();
        let selected = self.selected;
        let offset = self.utc_offset;
        let channel = self.channel.clone();

        let scroll_to = self.scroll_to_selected.take().and_then(|id| {
            let idx = self.list.position(id)?;
            order.iter().position(|&i| i == idx)
        });
        let mut clicked_column: Option<EventColumn> = None;
        let mut clicked: Option<u64> = None;
        let mut copy: Option<String> = None;
        let mut last_visible = 0usize;
        let mut want_messages: Vec<u64> = Vec::new();

        let mut builder = TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
        if let Some(row) = scroll_to {
            builder = builder.scroll_to_row(row, Some(egui::Align::Center));
        }
        builder
            .column(TableColumn::initial(110.0).at_least(80.0))
            .column(TableColumn::initial(150.0).at_least(120.0))
            .column(TableColumn::remainder().at_least(160.0).clip(true))
            .column(TableColumn::initial(70.0).at_least(60.0))
            .column(TableColumn::initial(110.0).at_least(60.0).clip(true))
            .min_scrolled_height(0.0)
            .header(ROW_HEIGHT, |mut header| {
                for col in EventColumn::ALL {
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
                body.rows(ROW_HEIGHT, order.len(), |mut row| {
                    let i = row.index();
                    let r = &records[order[i]];
                    last_visible = last_visible.max(i);
                    if r.message.is_none() {
                        want_messages.push(r.record_id);
                    }
                    row.set_selected(selected == Some(r.record_id));
                    row.col(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
                        ui.painter()
                            .circle_filled(rect.center(), 4.0, level_color(r.level));
                        ui.label(r.level.label());
                    });
                    row.col(|ui| {
                        ui.label(format_time_short(r.time, offset));
                    });
                    row.col(|ui| {
                        ui.label(&r.provider).on_hover_text(&r.provider);
                    });
                    row.col(|ui| {
                        ui.label(r.event_id.to_string());
                    });
                    row.col(|ui| {
                        ui.label(&r.task);
                    });
                    let response = row.response();
                    if response.clicked() || response.secondary_clicked() {
                        clicked = Some(r.record_id);
                    }
                    response.context_menu(|ui| {
                        if ui.button("Copy event as text").clicked() {
                            copy = Some(details_text(r, offset));
                            ui.close();
                        }
                        if ui.button("Copy message").clicked() {
                            copy = Some(r.message.clone().unwrap_or_default());
                            ui.close();
                        }
                        if ui.button("Copy Event ID").clicked() {
                            copy = Some(r.event_id.to_string());
                            ui.close();
                        }
                    });
                });
            });

        self.order = order;
        for id in want_messages.into_iter().take(64) {
            self.messages.want(&channel, id);
        }
        if let Some(c) = clicked_column {
            self.table.click(c);
            self.order_dirty = true;
        }
        if let Some(id) = clicked {
            self.selected = Some(id);
        }
        if let Some(text) = copy {
            ui.ctx().copy_text(text);
            self.status = Some(("Copied.".into(), false));
        }
        if !self.order.is_empty() {
            self.request_more_if_needed(last_visible);
        } else {
            self.request_more_if_needed(0);
        }
    }

    fn details(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.selected_record().cloned() else {
            ui.weak("Select an event to see its details.");
            return;
        };
        if r.message.is_none() {
            self.messages.want(&self.channel, r.record_id);
        }
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
            ui.painter()
                .circle_filled(rect.center(), 4.0, level_color(r.level));
            ui.strong(format!(
                "{}  ·  Event {}  ·  {}",
                r.provider,
                r.event_id,
                ev_core::view::format_time(r.time, self.utc_offset)
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(details_text(&r, self.utc_offset));
                    self.status = Some(("Copied.".into(), false));
                }
            });
        });
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| match &r.message {
                Some(m) => {
                    ui.add(egui::Label::new(m.as_str()).wrap());
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.weak("Loading message...");
                    });
                }
            });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if self.loading {
                ui.spinner();
            }
            let shown = self.order.len();
            let loaded = self.list.len();
            let total = self
                .channels
                .iter()
                .find(|c| c.name == self.channel)
                .and_then(|c| c.record_count);
            let mut text = if shown == loaded {
                format!("{loaded} events loaded")
            } else {
                format!("{shown} shown of {loaded} loaded")
            };
            if let Some(t) = total {
                text.push_str(&format!(" · {t} in log"));
            }
            if self.list.is_exhausted() {
                text.push_str(" · end of log");
            } else if self.list.len() >= ROW_CAP {
                text.push_str(" · limit reached, narrow the filter to see older events");
            }
            ui.label(text);
            ui.separator();
            ui.weak(format!("Log: {}", self.channel));
            if let Some((msg, is_error)) = &self.status {
                ui.separator();
                let t = if *is_error {
                    RichText::new(msg).color(Color32::from_rgb(200, 60, 60))
                } else {
                    RichText::new(msg)
                };
                ui.label(t);
            }
        });
    }

    fn bench_dialog(&mut self, ctx: &egui::Context) {
        let Some(b) = self.bench.clone() else { return };
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::unique("ev-bench")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading("Benchmark");
            ui.add_space(6.0);
            ui.label(b.report());
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    close = true;
                }
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(b.report());
                }
            });
        });
        if close || modal.should_close() {
            self.bench = None;
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.text_focused || self.bench.is_some() {
            return;
        }
        let pressed = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        if pressed(Modifiers::NONE, Key::F5) {
            self.run_query();
        } else if pressed(Modifiers::NONE, Key::ArrowDown) {
            self.move_selection(1);
        } else if pressed(Modifiers::NONE, Key::ArrowUp) {
            self.move_selection(-1);
        } else if pressed(Modifiers::NONE, Key::PageDown) {
            self.move_selection(20);
        } else if pressed(Modifiers::NONE, Key::PageUp) {
            self.move_selection(-20);
        } else if pressed(Modifiers::NONE, Key::End) {
            self.move_selection(i64::MAX / 2);
        } else if pressed(Modifiers::NONE, Key::Home) {
            self.move_selection(i64::MIN / 2);
        } else if pressed(Modifiers::COMMAND, Key::C) {
            if let Some(r) = self.selected_record().cloned() {
                ctx.copy_text(details_text(&r, self.utc_offset));
                self.status = Some(("Copied.".into(), false));
            }
        } else if pressed(Modifiers::NONE, Key::Escape) {
            self.selected = None;
        }
    }
}

impl eframe::App for EventViewerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.text_focused = false;
        self.drain();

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
        egui::Panel::left("logs")
            .default_size(230.0)
            .show(ui, |ui| self.sidebar(ui));
        egui::Panel::bottom("details")
            .resizable(true)
            .default_size(180.0)
            .show(ui, |ui| {
                ui.add_space(4.0);
                self.details(ui);
            });
        egui::CentralPanel::default().show(ui, |ui| self.table(ui));

        self.bench_dialog(&ctx);
        self.shortcuts(&ctx);
    }
}

fn level_color(level: Level) -> Color32 {
    match level {
        Level::Critical => Color32::from_rgb(200, 40, 40),
        Level::Error => Color32::from_rgb(225, 85, 70),
        Level::Warning => Color32::from_rgb(230, 170, 50),
        Level::Information => Color32::from_rgb(90, 160, 240),
        Level::Verbose => Color32::from_rgb(140, 140, 150),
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
