//! Table view model and plain-text rendering of an event.

use crate::model::{EventRecord, Level};
use std::cmp::Ordering;

/// Sortable columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventColumn {
    /// Severity.
    Level,
    /// Creation time.
    Time,
    /// Provider name.
    Provider,
    /// Event ID.
    EventId,
    /// Task category.
    Task,
}

impl EventColumn {
    /// Columns in display order.
    pub const ALL: [EventColumn; 5] = [
        EventColumn::Level,
        EventColumn::Time,
        EventColumn::Provider,
        EventColumn::EventId,
        EventColumn::Task,
    ];

    /// Header text.
    pub fn title(self) -> &'static str {
        match self {
            EventColumn::Level => "Level",
            EventColumn::Time => "Date and time",
            EventColumn::Provider => "Source",
            EventColumn::EventId => "Event ID",
            EventColumn::Task => "Task category",
        }
    }
}

/// Sort and local text filter over loaded rows.
#[derive(Clone, Debug)]
pub struct EventTable {
    column: EventColumn,
    descending: bool,
    text: String,
}

impl Default for EventTable {
    fn default() -> Self {
        Self {
            column: EventColumn::Time,
            descending: true,
            text: String::new(),
        }
    }
}

impl EventTable {
    /// Current sort column.
    pub fn column(&self) -> EventColumn {
        self.column
    }

    /// Current direction.
    pub fn descending(&self) -> bool {
        self.descending
    }

    /// Header click: same column flips; a new column starts with its
    /// natural order (newest first, most severe first, a-z, ascending id).
    pub fn click(&mut self, column: EventColumn) {
        if self.column == column {
            self.descending = !self.descending;
        } else {
            self.column = column;
            self.descending = column == EventColumn::Time;
        }
    }

    /// Local text filter (applied in addition to the query filter).
    pub fn set_text(&mut self, text: &str) {
        self.text = text
            .trim()
            .chars()
            .take(256)
            .collect::<String>()
            .to_lowercase();
    }

    /// Rows in display order.
    pub fn rows<'a>(&self, records: &'a [EventRecord]) -> Vec<&'a EventRecord> {
        self.order(records)
            .into_iter()
            .map(|i| &records[i])
            .collect()
    }

    /// Indices into `records` in display order; what a view caches.
    pub fn order(&self, records: &[EventRecord]) -> Vec<usize> {
        let mut rows: Vec<usize> = (0..records.len())
            .filter(|&i| self.text.is_empty() || text_hit(&records[i], &self.text))
            .collect();
        let col = self.column;
        let desc = self.descending;
        rows.sort_by(|&ia, &ib| {
            let (a, b) = (&records[ia], &records[ib]);
            let ord = match col {
                EventColumn::Level => a.level.cmp(&b.level),
                EventColumn::Time => a.time.cmp(&b.time).then(a.record_id.cmp(&b.record_id)),
                EventColumn::Provider => a.provider.to_lowercase().cmp(&b.provider.to_lowercase()),
                EventColumn::EventId => a.event_id.cmp(&b.event_id),
                EventColumn::Task => a.task.to_lowercase().cmp(&b.task.to_lowercase()),
            };
            let ord = if desc { ord.reverse() } else { ord };
            // Ties: newest first, always.
            ord.then_with(|| b.time.cmp(&a.time))
                .then_with(|| b.record_id.cmp(&a.record_id))
        });
        rows
    }
}

fn text_hit(r: &EventRecord, needle: &str) -> bool {
    r.provider.to_lowercase().contains(needle)
        || r.event_id.to_string() == needle
        || r.task.to_lowercase().contains(needle)
        || r.level.label().to_lowercase().starts_with(needle)
        || r.message
            .as_deref()
            .is_some_and(|m| m.to_lowercase().contains(needle))
}

/// `YYYY-MM-DD HH:MM:SS` shifted by `offset_secs` with a zone suffix.
pub fn format_time(secs: u64, offset_secs: i64) -> String {
    let shifted = (secs as i64 + offset_secs).max(0) as u64;
    let (y, mo, d, h, mi, s) = crate::civil_from_unix(shifted);
    let zone = if offset_secs == 0 {
        "UTC".to_string()
    } else {
        let sign = if offset_secs < 0 { '-' } else { '+' };
        let abs = offset_secs.unsigned_abs();
        format!("UTC{sign}{:02}:{:02}", abs / 3600, (abs % 3600) / 60)
    };
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} {zone}")
}

/// Time for the table column: no zone suffix.
pub fn format_time_short(secs: u64, offset_secs: i64) -> String {
    let shifted = (secs as i64 + offset_secs).max(0) as u64;
    let (y, mo, d, h, mi, s) = crate::civil_from_unix(shifted);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
}

/// Plain text for the details pane and the clipboard.
pub fn details_text(r: &EventRecord, offset_secs: i64) -> String {
    let mut out = String::new();
    out.push_str(&format!("Log: {}\n", r.channel));
    out.push_str(&format!("Provider: {}\n", r.provider));
    out.push_str(&format!("Event ID: {}\n", r.event_id));
    out.push_str(&format!("Level: {}\n", r.level.label()));
    if !r.task.is_empty() {
        out.push_str(&format!("Task: {}\n", r.task));
    }
    out.push_str(&format!("Logged: {}\n", format_time(r.time, offset_secs)));
    out.push_str(&format!("Computer: {}\n", r.computer));
    out.push_str(&format!("Record: {}\n", r.record_id));
    out.push('\n');
    match &r.message {
        Some(m) => {
            out.push_str(m.trim_end());
            out.push('\n');
        }
        None => out.push_str("(message not loaded)\n"),
    }
    out
}

/// Colour class for a level, for the UI to map to its palette.
pub fn severity_rank(level: Level) -> u8 {
    match level {
        Level::Critical => 4,
        Level::Error => 3,
        Level::Warning => 2,
        Level::Information => 1,
        Level::Verbose => 0,
    }
}

/// Keep `Ordering` import used in a way clippy accepts on every platform.
#[allow(dead_code)]
fn _ordering_marker(_: Ordering) {}
