//! The egui user interface. All state lives in [`TaskManagerApp`]; all
//! decisions about what to show come from `tm-core`.

use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Color32, CornerRadius, Key, RichText, Sense, Stroke};
use egui_extras::{Column as TableColumn, TableBuilder};
use tm_core::chart;
use tm_core::history::History;
use tm_core::model::{format_bytes, ProcessKey, Snapshot};
use tm_core::policy::TerminationPolicy;
use tm_core::sampler::Sampler;
use tm_core::source::ProcessControl;
use tm_core::table::{Column, Row, TableModel, Totals};

/// Which page is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Processes,
    Performance,
}

/// A request to end a process, awaiting the user's confirmation.
struct PendingEnd {
    key: ProcessKey,
    name: String,
}

/// Top-level application state.
pub struct TaskManagerApp {
    sampler: Sampler,
    control: Arc<dyn ProcessControl>,
    policy: TerminationPolicy,
    table: TableModel,
    tab: Tab,
    filter: String,
    selected: Option<ProcessKey>,
    pending_end: Option<PendingEnd>,
    status_message: Option<(String, bool)>,
    interval_secs: f32,
    row_cache: Vec<Row>,
    cached_seq: u64,
    /// True while the search box owns the keyboard; shortcuts are off then.
    filter_focused: bool,
    /// True while a row's right-click menu is open.
    menu_open: bool,
}

const ROW_HEIGHT: f32 = 22.0;
const INTERVALS: [(f32, &str); 4] = [(0.5, "0.5 s"), (1.0, "1 s"), (2.0, "2 s"), (5.0, "5 s")];
const CPU_COLOR: Color32 = Color32::from_rgb(17, 125, 187);
const MEM_COLOR: Color32 = Color32::from_rgb(139, 18, 174);

impl TaskManagerApp {
    /// Build the app. `sampler` must already be running.
    pub fn new(
        sampler: Sampler,
        control: Arc<dyn ProcessControl>,
        policy: TerminationPolicy,
    ) -> Self {
        let interval_secs = sampler.interval().as_secs_f32();
        Self {
            sampler,
            control,
            policy,
            table: TableModel::default(),
            tab: Tab::Processes,
            filter: String::new(),
            selected: None,
            pending_end: None,
            status_message: None,
            interval_secs,
            row_cache: Vec::new(),
            cached_seq: 0,
            filter_focused: false,
            menu_open: false,
        }
    }

    /// Rows for the current snapshot, recomputed only when the snapshot or
    /// the table settings change.
    fn rows(&mut self, snapshot: &Snapshot) -> &[Row] {
        if snapshot.seq() != self.cached_seq {
            self.row_cache = self.table.rows(snapshot, &self.policy);
            self.cached_seq = snapshot.seq();
            // Drop a selection whose process has gone away.
            if let Some(sel) = self.selected {
                if snapshot.find(sel).is_none() {
                    self.selected = None;
                }
            }
        }
        &self.row_cache
    }

    fn request_end(&mut self, snapshot: &Snapshot, key: ProcessKey) {
        let Some(p) = snapshot.find(key) else {
            self.status_message = Some(("That process has already exited.".into(), true));
            return;
        };
        if let Err(reason) = self.policy.check(&p.name, key.pid()) {
            self.status_message = Some((reason.message().into(), true));
            return;
        }
        self.pending_end = Some(PendingEnd {
            key,
            name: p.name.clone(),
        });
    }

    fn confirm_end(&mut self) {
        if let Some(pending) = self.pending_end.take() {
            self.status_message = Some(match self.control.terminate(pending.key) {
                Ok(()) => (format!("Ended {}.", pending.name), false),
                Err(e) => (e.to_string(), true),
            });
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui, snapshot: &Snapshot) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Processes, "Processes");
            ui.selectable_value(&mut self.tab, Tab::Performance, "Performance");
            ui.separator();

            let search = egui::TextEdit::singleline(&mut self.filter)
                .hint_text("Search by name, PID or user")
                .desired_width(240.0);
            let search = ui.add(search);
            self.filter_focused = search.has_focus();
            if search.changed() {
                self.table.set_filter(&self.filter);
                self.cached_seq = 0;
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_end = self
                    .selected
                    .and_then(|k| snapshot.find(k))
                    .is_some_and(|p| self.policy.check(&p.name, p.key.pid()).is_ok());
                if ui
                    .add_enabled(can_end, egui::Button::new("End task"))
                    .clicked()
                {
                    if let Some(k) = self.selected {
                        self.request_end(snapshot, k);
                    }
                }
                ui.label("Update speed");
                let label = INTERVALS
                    .iter()
                    .find(|(s, _)| (*s - self.interval_secs).abs() < 1e-3)
                    .map(|(_, l)| *l)
                    .unwrap_or("custom");
                egui::ComboBox::from_id_salt("interval")
                    .selected_text(label)
                    .width(70.0)
                    .show_ui(ui, |ui| {
                        for (secs, text) in INTERVALS {
                            if ui
                                .selectable_value(&mut self.interval_secs, secs, text)
                                .clicked()
                            {
                                self.sampler.set_interval(Duration::from_secs_f32(secs));
                            }
                        }
                    });
            });
        });
    }

    fn processes_tab(&mut self, ui: &mut egui::Ui, snapshot: &Snapshot) {
        let sort = self.table.sort();
        let mut clicked_column: Option<Column> = None;
        let mut clicked_row: Option<ProcessKey> = None;
        let mut end_row: Option<ProcessKey> = None;
        let mut menu_open = false;
        let selected = self.selected;
        let rows: Vec<Row> = self.rows(snapshot).to_vec();

        let table = TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(TableColumn::initial(260.0).at_least(120.0).clip(true))
            .column(TableColumn::initial(70.0).at_least(50.0))
            .column(TableColumn::initial(90.0).at_least(60.0))
            .column(TableColumn::initial(120.0).at_least(60.0).clip(true))
            .column(TableColumn::initial(70.0).at_least(50.0))
            .column(TableColumn::initial(100.0).at_least(70.0))
            .column(TableColumn::initial(100.0).at_least(70.0))
            .column(TableColumn::remainder().at_least(70.0))
            .min_scrolled_height(0.0);

        let body = table
            .header(ROW_HEIGHT, |mut header| {
                for column in Column::ALL {
                    header.col(|ui| {
                        let text = RichText::new(column.title()).strong();
                        if ui
                            .add(egui::Label::new(text).sense(Sense::click()))
                            .clicked()
                        {
                            clicked_column = Some(column);
                        }
                        if sort.column == column {
                            sort_arrow(ui, sort.descending);
                        }
                    });
                }
            })
            .body(|body| {
                body.rows(ROW_HEIGHT, rows.len(), |mut row| {
                    let r = &rows[row.index()];
                    row.set_selected(selected == Some(r.key));
                    let dim = r.protected.is_some();
                    let cell = |ui: &mut egui::Ui, s: String| {
                        let t = if dim {
                            RichText::new(s).weak()
                        } else {
                            RichText::new(s)
                        };
                        ui.label(t);
                    };
                    row.col(|ui| cell(ui, r.name.clone()));
                    row.col(|ui| cell(ui, r.pid.to_string()));
                    row.col(|ui| cell(ui, r.status_text().to_string()));
                    row.col(|ui| cell(ui, r.user.clone()));
                    row.col(|ui| cell(ui, format!("{:.1}%", r.cpu_percent)));
                    row.col(|ui| cell(ui, r.memory_text()));
                    row.col(|ui| {
                        cell(ui, format!("{}/s", format_bytes(r.disk_read_bytes_per_sec)))
                    });
                    row.col(|ui| {
                        cell(
                            ui,
                            format!("{}/s", format_bytes(r.disk_write_bytes_per_sec)),
                        )
                    });

                    let response = row.response();
                    if response.clicked() || response.secondary_clicked() {
                        clicked_row = Some(r.key);
                    }
                    if let Some(reason) = r.protected {
                        response.clone().on_hover_text(reason.message());
                    }
                    let menu = response.context_menu(|ui| {
                        let enabled = r.protected.is_none();
                        if ui
                            .add_enabled(enabled, egui::Button::new("End task"))
                            .clicked()
                        {
                            end_row = Some(r.key);
                            ui.close();
                        }
                        if let Some(reason) = r.protected {
                            ui.weak(reason.message());
                        }
                    });
                    menu_open |= menu.is_some();
                });
            });
        self.menu_open = menu_open;

        // Freeze ordering while the pointer is over the table so rows do not
        // move away from under a click.
        // ... and also while a context menu or the confirmation dialog is up,
        // so the row the user is acting on stays where they clicked it.
        let pinned = ui.rect_contains_pointer(body.inner_rect)
            || self.menu_open
            || self.pending_end.is_some();
        if pinned != self.table.is_frozen() {
            self.table.set_frozen(pinned);
        }

        if let Some(c) = clicked_column {
            self.table.click_column(c);
            self.cached_seq = 0;
        }
        if let Some(k) = clicked_row {
            self.selected = Some(k);
        }
        if let Some(k) = end_row {
            self.request_end(snapshot, k);
        }
    }

    fn performance_tab(&mut self, ui: &mut egui::Ui, snapshot: &Snapshot, history: &History) {
        let sys = snapshot.system();
        let capacity = history.capacity();
        ui.horizontal_wrapped(|ui| {
            stat_tile(
                ui,
                "CPU",
                &format!("{:.0}%", sys.cpu_total_percent),
                CPU_COLOR,
            );
            stat_tile(
                ui,
                "Memory",
                &format!(
                    "{} / {}",
                    format_bytes(sys.memory_used_bytes),
                    format_bytes(sys.memory_total_bytes)
                ),
                MEM_COLOR,
            );
            stat_tile(
                ui,
                "Swap",
                &format!(
                    "{} / {}",
                    format_bytes(sys.swap_used_bytes),
                    format_bytes(sys.swap_total_bytes)
                ),
                Color32::GRAY,
            );
            stat_tile(
                ui,
                "Processes",
                &snapshot.processes().len().to_string(),
                Color32::GRAY,
            );
            stat_tile(
                ui,
                "Up time",
                &format_uptime(sys.uptime_secs),
                Color32::GRAY,
            );
        });
        ui.add_space(8.0);

        let width = ui.available_width();
        ui.label(RichText::new("CPU utilisation, % over the last minutes").strong());
        draw_chart(
            ui,
            egui::vec2(width, 140.0),
            history.cpu(),
            capacity,
            100.0,
            CPU_COLOR,
        );
        ui.add_space(8.0);
        ui.label(RichText::new("Memory in use, %").strong());
        draw_chart(
            ui,
            egui::vec2(width, 140.0),
            history.memory_percent(),
            capacity,
            100.0,
            MEM_COLOR,
        );
        ui.add_space(8.0);

        let cores = history.core_count();
        if cores > 0 {
            ui.label(RichText::new(format!("Logical processors ({cores})")).strong());
            let per_row = ((width / 110.0).floor() as usize).clamp(1, 16);
            let w = (width - 6.0 * (per_row as f32 - 1.0)) / per_row as f32;
            egui::Grid::new("cores")
                .spacing(egui::vec2(6.0, 6.0))
                .show(ui, |ui| {
                    for i in 0..cores {
                        draw_chart(
                            ui,
                            egui::vec2(w, 50.0),
                            history.core(i),
                            capacity,
                            100.0,
                            CPU_COLOR,
                        );
                        if (i + 1) % per_row == 0 {
                            ui.end_row();
                        }
                    }
                });
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui, snapshot: &Snapshot) {
        let totals = Totals::of(self.rows(snapshot));
        ui.horizontal(|ui| {
            ui.label(format!(
                "{} of {} processes shown",
                totals.count,
                snapshot.processes().len()
            ));
            ui.separator();
            ui.label(format!("CPU {:.0}%", snapshot.system().cpu_total_percent));
            ui.separator();
            ui.label(format!("Memory {:.0}%", snapshot.system().memory_percent()));
            if let Some((msg, is_error)) = &self.status_message {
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

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.pending_end else {
            return;
        };
        let name = pending.name.clone();
        let pid = pending.key.pid();
        let mut decision: Option<bool> = None;
        let modal = egui::Modal::new(egui::Id::unique("confirm-end")).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.heading(format!("End {name}?"));
            ui.add_space(4.0);
            ui.label(format!(
                "PID {pid}. Any unsaved data in this program will be lost."
            ));
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("End process").clicked() {
                    decision = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    decision = Some(false);
                }
            });
        });
        if modal.should_close() || ctx.input(|i| i.key_pressed(Key::Escape)) {
            decision.get_or_insert(false);
        }
        if !self.filter_focused && ctx.input(|i| i.key_pressed(Key::Enter)) {
            decision.get_or_insert(true);
        }
        match decision {
            Some(true) => self.confirm_end(),
            Some(false) => self.pending_end = None,
            None => {}
        }
    }
}

impl eframe::App for TaskManagerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        let snapshot = self.sampler.latest();
        let history = self.sampler.history();

        // Delete key ends the selected process (after confirmation).
        if self.pending_end.is_none()
            && !self.filter_focused
            && ctx.input(|i| i.key_pressed(Key::Delete))
        {
            if let Some(k) = self.selected {
                self.request_end(&snapshot, k);
            }
        }

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui, &snapshot);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.add_space(2.0);
            self.status_bar(ui, &snapshot);
            ui.add_space(2.0);
        });
        egui::CentralPanel::default().show(ui, |ui| match self.tab {
            Tab::Processes => self.processes_tab(ui, &snapshot),
            Tab::Performance => {
                egui::ScrollArea::vertical()
                    .show(ui, |ui| self.performance_tab(ui, &snapshot, &history));
            }
        });
        self.confirm_dialog(ctx);
    }
}

/// Small painted triangle; drawn rather than typed so it never depends on
/// which glyphs the bundled fonts happen to contain.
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
    let color = ui.visuals().strong_text_color();
    ui.painter()
        .add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn stat_tile(ui: &mut egui::Ui, title: &str, value: &str, accent: Color32) {
    egui::Frame::group(ui.style())
        .corner_radius(CornerRadius::same(4))
        .show(ui, |ui| {
            ui.set_min_width(140.0);
            ui.vertical(|ui| {
                ui.label(RichText::new(title).small().color(accent));
                ui.label(RichText::new(value).heading());
            });
        });
}

fn draw_chart(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    values: impl Iterator<Item = f32>,
    capacity: usize,
    max: f32,
    color: Color32,
) {
    let (response, painter) = ui.allocate_painter(size, Sense::hover());
    let rect = response.rect;
    let bg = ui.visuals().extreme_bg_color;
    painter.rect_filled(rect, CornerRadius::same(2), bg);
    let grid = Stroke::new(1.0, ui.visuals().weak_text_color().linear_multiply(0.25));
    for i in 1..4 {
        let y = rect.top() + rect.height() * i as f32 / 4.0;
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            grid,
        );
    }
    let inner = rect.shrink(1.0);
    let pts = chart::polyline(
        values,
        capacity,
        max,
        chart::Rect {
            x: inner.left(),
            y: inner.top(),
            w: inner.width(),
            h: inner.height(),
        },
    );
    if pts.len() >= 2 {
        // Light fill under the curve, drawn as thin vertical strips.
        let fill = color.linear_multiply(0.18);
        for w in pts.windows(2) {
            let quad = vec![
                egui::pos2(w[0].0, w[0].1),
                egui::pos2(w[1].0, w[1].1),
                egui::pos2(w[1].0, inner.bottom()),
                egui::pos2(w[0].0, inner.bottom()),
            ];
            painter.add(egui::Shape::convex_polygon(quad, fill, Stroke::NONE));
        }
        let line: Vec<egui::Pos2> = pts.iter().map(|p| egui::pos2(p.0, p.1)).collect();
        painter.add(egui::Shape::line(line, Stroke::new(1.5, color)));
    } else if let Some(p) = pts.first() {
        painter.circle_filled(egui::pos2(p.0, p.1), 2.0, color);
    }
    painter.rect_stroke(
        rect,
        CornerRadius::same(2),
        Stroke::new(1.0, color.linear_multiply(0.6)),
        egui::StrokeKind::Inside,
    );
}

fn format_uptime(secs: u64) -> String {
    let d = secs / 86_400;
    let h = (secs % 86_400) / 3_600;
    let m = (secs % 3_600) / 60;
    let s = secs % 60;
    if d > 0 {
        format!("{d}d {h:02}:{m:02}:{s:02}")
    } else {
        format!("{h:02}:{m:02}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::format_uptime;

    #[test]
    fn uptime_formats_days_and_clock() {
        assert_eq!(format_uptime(0), "00:00:00");
        assert_eq!(format_uptime(3661), "01:01:01");
        assert_eq!(format_uptime(90_061), "1d 01:01:01");
    }
}
