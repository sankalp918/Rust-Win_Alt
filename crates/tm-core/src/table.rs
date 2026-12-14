//! Process table view model: filtering, sorting, steady ordering.
//!
//! Pure functions over a [`Snapshot`]; the GUI only renders the returned rows.
//! Two ideas keep a live table readable: a hysteresis band so rows do not
//! swap places on tiny counter jitter, and a frozen mode (used while the
//! pointer hovers the table) that pins the current order.

use crate::model::{format_bytes, ProcessKey, ProcessStatus, Snapshot};
use crate::policy::{Protected, TerminationPolicy};
use std::cmp::Ordering;
use std::collections::HashMap;

/// A sortable column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Column {
    /// Process name.
    Name,
    /// Process identifier.
    Pid,
    /// Scheduler status.
    Status,
    /// Owning user.
    User,
    /// CPU percent.
    Cpu,
    /// Resident memory.
    Memory,
    /// Disk read rate.
    DiskRead,
    /// Disk write rate.
    DiskWrite,
}

impl Column {
    /// Every column in display order.
    pub const ALL: [Column; 8] = [
        Column::Name,
        Column::Pid,
        Column::Status,
        Column::User,
        Column::Cpu,
        Column::Memory,
        Column::DiskRead,
        Column::DiskWrite,
    ];

    /// Header text.
    pub fn title(self) -> &'static str {
        match self {
            Column::Name => "Name",
            Column::Pid => "PID",
            Column::Status => "Status",
            Column::User => "User",
            Column::Cpu => "CPU",
            Column::Memory => "Memory",
            Column::DiskRead => "Disk read",
            Column::DiskWrite => "Disk write",
        }
    }

    fn is_numeric(self) -> bool {
        matches!(
            self,
            Column::Pid | Column::Cpu | Column::Memory | Column::DiskRead | Column::DiskWrite
        )
    }

    /// How much a value must move before a row is allowed to change position.
    fn hysteresis(self) -> f64 {
        match self {
            Column::Cpu => 0.5,                      // half a percentage point
            Column::Memory => 2.0 * 1024.0 * 1024.0, // 2 MiB
            Column::DiskRead | Column::DiskWrite => 64.0 * 1024.0,
            _ => 0.0,
        }
    }
}

/// Sort column and direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortSpec {
    /// Column being sorted on.
    pub column: Column,
    /// True for largest / last first.
    pub descending: bool,
}

/// One rendered row.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Stable identity, used for selection and actions.
    pub key: ProcessKey,
    /// Process name.
    pub name: String,
    /// PID as a number.
    pub pid: u32,
    /// Scheduler status.
    pub status: ProcessStatus,
    /// Owning user, empty when unknown.
    pub user: String,
    /// CPU percent of total machine capacity.
    pub cpu_percent: f32,
    /// Resident memory in bytes.
    pub memory_bytes: u64,
    /// Disk read bytes per second.
    pub disk_read_bytes_per_sec: u64,
    /// Disk write bytes per second.
    pub disk_write_bytes_per_sec: u64,
    /// `Some` when the termination policy forbids ending this process.
    pub protected: Option<Protected>,
}

impl Row {
    /// Human readable memory column.
    pub fn memory_text(&self) -> String {
        format_bytes(self.memory_bytes)
    }
    /// Human readable status column.
    pub fn status_text(&self) -> &'static str {
        match self.status {
            ProcessStatus::Running => "Running",
            ProcessStatus::Sleeping => "Sleeping",
            ProcessStatus::Stopped => "Suspended",
            ProcessStatus::Zombie => "Zombie",
            ProcessStatus::Unknown => "",
        }
    }
}

/// Sums over the rows currently shown.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Totals {
    /// Number of visible rows.
    pub count: usize,
    /// Sum of CPU percent.
    pub cpu_percent: f32,
    /// Sum of resident memory.
    pub memory_bytes: u64,
}

impl Totals {
    /// Compute totals for a set of rows.
    pub fn of(rows: &[Row]) -> Self {
        rows.iter().fold(Totals::default(), |t, r| Totals {
            count: t.count + 1,
            cpu_percent: t.cpu_percent + r.cpu_percent,
            memory_bytes: t.memory_bytes.saturating_add(r.memory_bytes),
        })
    }
}

/// Stateful view model turning snapshots into ordered rows.
#[derive(Clone, Debug)]
pub struct TableModel {
    sort: SortSpec,
    filter: String,
    filter_lower: String,
    frozen: bool,
    /// Last sort value used for each row, for the hysteresis band.
    steady: HashMap<ProcessKey, f64>,
    /// Order shown last time, used while frozen.
    last_order: Vec<ProcessKey>,
}

impl Default for TableModel {
    fn default() -> Self {
        Self {
            sort: SortSpec {
                column: Column::Cpu,
                descending: true,
            },
            filter: String::new(),
            filter_lower: String::new(),
            frozen: false,
            steady: HashMap::new(),
            last_order: Vec::new(),
        }
    }
}

impl TableModel {
    /// Longest filter string kept; anything longer is truncated.
    pub const MAX_FILTER_LEN: usize = 256;

    /// Current sort.
    pub fn sort(&self) -> SortSpec {
        self.sort
    }

    /// Current filter text as stored.
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Whether ordering is pinned.
    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// Number of rows remembered for hysteresis (test hook).
    pub fn remembered_rows(&self) -> usize {
        self.steady.len()
    }

    /// Header click: same column flips direction, a new column starts
    /// descending for numbers and ascending for text.
    pub fn click_column(&mut self, column: Column) {
        if self.sort.column == column {
            self.sort.descending = !self.sort.descending;
        } else {
            self.sort = SortSpec {
                column,
                descending: column.is_numeric() && column != Column::Pid,
            };
            self.steady.clear();
        }
    }

    /// Set the plain-text filter. Matches name, PID and user, case-insensitively.
    pub fn set_filter(&mut self, text: &str) {
        let mut t: String = text.trim().chars().take(Self::MAX_FILTER_LEN).collect();
        t.shrink_to_fit();
        self.filter_lower = t.to_lowercase();
        self.filter = t;
    }

    /// Pin (true) or release (false) the current row order.
    pub fn set_frozen(&mut self, frozen: bool) {
        self.frozen = frozen;
    }

    /// Build the rows to display for `snapshot`.
    pub fn rows(&mut self, snapshot: &Snapshot, policy: &TerminationPolicy) -> Vec<Row> {
        let mut rows: Vec<Row> = snapshot
            .processes()
            .iter()
            .filter(|p| self.matches_filter(p.name.as_str(), p.key.pid(), p.user.as_deref()))
            .map(|p| Row {
                key: p.key,
                name: p.name.clone(),
                pid: p.key.pid(),
                status: p.status,
                user: p.user.clone().unwrap_or_default(),
                cpu_percent: p.cpu_percent,
                memory_bytes: p.memory_bytes,
                disk_read_bytes_per_sec: p.disk_read_bytes_per_sec,
                disk_write_bytes_per_sec: p.disk_write_bytes_per_sec,
                protected: policy.check(&p.name, p.key.pid()).err(),
            })
            .collect();

        // Forget rows that no longer exist so memory stays bounded.
        let live: HashMap<ProcessKey, ()> = rows.iter().map(|r| (r.key, ())).collect();
        self.steady.retain(|k, _| live.contains_key(k));

        if self.frozen && !self.last_order.is_empty() {
            self.order_frozen(&mut rows);
        } else {
            self.order_live(&mut rows);
        }
        self.last_order = rows.iter().map(|r| r.key).collect();
        rows
    }

    fn matches_filter(&self, name: &str, pid: u32, user: Option<&str>) -> bool {
        if self.filter_lower.is_empty() {
            return true;
        }
        let f = self.filter_lower.as_str();
        name.to_lowercase().contains(f)
            || pid.to_string().contains(f)
            || user.is_some_and(|u| u.to_lowercase().contains(f))
    }

    /// Sort value with hysteresis applied for numeric live columns.
    fn steady_value(&mut self, row: &Row) -> f64 {
        let live = numeric_value(self.sort.column, row);
        let band = self.sort.column.hysteresis();
        let shown = match self.steady.get(&row.key) {
            Some(&prev) if band > 0.0 && (live - prev).abs() <= band => prev,
            _ => live,
        };
        self.steady.insert(row.key, shown);
        shown
    }

    fn order_live(&mut self, rows: &mut [Row]) {
        let column = self.sort.column;
        let descending = self.sort.descending;
        if column.is_numeric() {
            let mut keyed: Vec<(f64, usize)> = rows
                .iter()
                .enumerate()
                .map(|(i, r)| (self.steady_value(r), i))
                .collect();
            keyed.sort_by(|a, b| {
                let ord = a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal);
                let ord = if descending { ord.reverse() } else { ord };
                ord.then_with(|| rows[a.1].pid.cmp(&rows[b.1].pid))
            });
            let reordered: Vec<Row> = keyed.iter().map(|(_, i)| rows[*i].clone()).collect();
            rows.clone_from_slice(&reordered);
        } else {
            rows.sort_by(|a, b| {
                let ord = text_value(column, a).cmp(&text_value(column, b));
                let ord = if descending { ord.reverse() } else { ord };
                ord.then_with(|| a.pid.cmp(&b.pid))
            });
        }
    }

    /// Keep the previous order; new rows go to the end in live order.
    fn order_frozen(&mut self, rows: &mut Vec<Row>) {
        let position: HashMap<ProcessKey, usize> = self
            .last_order
            .iter()
            .enumerate()
            .map(|(i, k)| (*k, i))
            .collect();
        let (mut known, mut fresh): (Vec<Row>, Vec<Row>) =
            rows.drain(..).partition(|r| position.contains_key(&r.key));
        known.sort_by_key(|r| position[&r.key]);
        self.order_live(&mut fresh);
        rows.extend(known);
        rows.extend(fresh);
    }
}

fn numeric_value(column: Column, row: &Row) -> f64 {
    match column {
        Column::Pid => row.pid as f64,
        Column::Cpu => row.cpu_percent as f64,
        Column::Memory => row.memory_bytes as f64,
        Column::DiskRead => row.disk_read_bytes_per_sec as f64,
        Column::DiskWrite => row.disk_write_bytes_per_sec as f64,
        _ => 0.0,
    }
}

fn text_value(column: Column, row: &Row) -> String {
    match column {
        Column::Name => row.name.to_lowercase(),
        Column::Status => row.status_text().to_lowercase(),
        Column::User => row.user.to_lowercase(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ProcessInfo, ProcessKey, ProcessStatus, Snapshot, SystemInfo};
    use crate::policy::{Protected, TerminationPolicy};

    fn p(pid: u32, name: &str, cpu: f32, mem: u64) -> ProcessInfo {
        ProcessInfo {
            key: ProcessKey::new(pid, 1),
            name: name.into(),
            exe: None,
            parent: None,
            user: Some(if pid % 2 == 0 {
                "alice".into()
            } else {
                "SYSTEM".into()
            }),
            cpu_percent: cpu,
            memory_bytes: mem,
            disk_read_bytes_per_sec: 0,
            disk_write_bytes_per_sec: 0,
            status: ProcessStatus::Running,
        }
    }

    fn snap(procs: Vec<ProcessInfo>) -> Snapshot {
        Snapshot::new(1, SystemInfo::default(), procs)
    }

    fn names(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|r| r.name.as_str()).collect()
    }

    fn policy() -> TerminationPolicy {
        TerminationPolicy::windows(9999)
    }

    #[test]
    fn default_sort_is_cpu_descending_with_pid_tiebreak() {
        let mut m = TableModel::default();
        let rows = m.rows(
            &snap(vec![
                p(3, "c", 1.0, 0),
                p(1, "a", 5.0, 0),
                p(2, "b", 1.0, 0),
            ]),
            &policy(),
        );
        assert_eq!(names(&rows), vec!["a", "b", "c"]);
        assert_eq!(
            m.sort(),
            SortSpec {
                column: Column::Cpu,
                descending: true
            }
        );
    }

    #[test]
    fn clicking_a_text_column_sorts_ascending_and_clicking_again_flips() {
        let mut m = TableModel::default();
        m.click_column(Column::Name);
        assert_eq!(
            m.sort(),
            SortSpec {
                column: Column::Name,
                descending: false
            }
        );
        let s = snap(vec![
            p(1, "zeta", 0.0, 0),
            p(2, "Alpha", 0.0, 0),
            p(3, "mid", 0.0, 0),
        ]);
        assert_eq!(
            names(&m.rows(&s, &policy())),
            vec!["Alpha", "mid", "zeta"],
            "case-insensitive"
        );
        m.click_column(Column::Name);
        assert_eq!(names(&m.rows(&s, &policy())), vec!["zeta", "mid", "Alpha"]);
    }

    #[test]
    fn clicking_a_numeric_column_sorts_descending_first() {
        let mut m = TableModel::default();
        m.click_column(Column::Memory);
        assert_eq!(
            m.sort(),
            SortSpec {
                column: Column::Memory,
                descending: true
            }
        );
        let s = snap(vec![p(1, "small", 0.0, 10), p(2, "big", 0.0, 1000)]);
        assert_eq!(names(&m.rows(&s, &policy())), vec!["big", "small"]);
    }

    #[test]
    fn filter_matches_name_pid_and_user_case_insensitively() {
        let mut m = TableModel::default();
        let s = snap(vec![
            p(10, "Notepad.exe", 0.0, 0),
            p(21, "chrome.exe", 0.0, 0),
            p(32, "code.exe", 0.0, 0),
        ]);
        m.set_filter("NOTE");
        assert_eq!(names(&m.rows(&s, &policy())), vec!["Notepad.exe"]);
        m.set_filter("21");
        assert_eq!(names(&m.rows(&s, &policy())), vec!["chrome.exe"]);
        m.set_filter("system"); // odd pids have user SYSTEM
        assert_eq!(names(&m.rows(&s, &policy())).len(), 1);
        m.set_filter("   ");
        assert_eq!(
            m.rows(&s, &policy()).len(),
            3,
            "blank filter shows everything"
        );
        m.set_filter("(unclosed[regex");
        assert_eq!(
            m.rows(&s, &policy()).len(),
            0,
            "filter is plain text, never a pattern"
        );
    }

    #[test]
    fn filter_is_length_capped() {
        let mut m = TableModel::default();
        m.set_filter(&"x".repeat(10_000));
        assert!(m.filter().len() <= TableModel::MAX_FILTER_LEN);
    }

    #[test]
    fn small_jitter_does_not_reorder_rows() {
        let mut m = TableModel::default(); // cpu desc
        let first = m.rows(
            &snap(vec![p(1, "a", 10.0, 0), p(2, "b", 9.8, 0)]),
            &policy(),
        );
        assert_eq!(names(&first), vec!["a", "b"]);
        // b nudges above a by less than the hysteresis band: order must hold.
        let second = m.rows(
            &snap(vec![p(1, "a", 9.9, 0), p(2, "b", 10.0, 0)]),
            &policy(),
        );
        assert_eq!(names(&second), vec!["a", "b"]);
        // The displayed value is still the live one.
        assert_eq!(second[1].cpu_percent, 10.0);
        // A real change reorders.
        let third = m.rows(
            &snap(vec![p(1, "a", 1.0, 0), p(2, "b", 40.0, 0)]),
            &policy(),
        );
        assert_eq!(names(&third), vec!["b", "a"]);
    }

    #[test]
    fn changing_sort_column_forgets_hysteresis_state() {
        let mut m = TableModel::default();
        m.rows(
            &snap(vec![p(1, "a", 10.0, 5), p(2, "b", 9.9, 50)]),
            &policy(),
        );
        m.click_column(Column::Memory);
        let rows = m.rows(
            &snap(vec![p(1, "a", 10.0, 5), p(2, "b", 9.9, 50)]),
            &policy(),
        );
        assert_eq!(names(&rows), vec!["b", "a"]);
    }

    #[test]
    fn frozen_table_keeps_order_drops_gone_and_appends_new() {
        let mut m = TableModel::default();
        m.rows(
            &snap(vec![
                p(1, "a", 10.0, 0),
                p(2, "b", 5.0, 0),
                p(3, "c", 1.0, 0),
            ]),
            &policy(),
        );
        m.set_frozen(true);
        // b now has the most CPU, c is gone, d is new.
        let rows = m.rows(
            &snap(vec![
                p(1, "a", 1.0, 0),
                p(2, "b", 50.0, 0),
                p(4, "d", 99.0, 0),
            ]),
            &policy(),
        );
        assert_eq!(names(&rows), vec!["a", "b", "d"]);
        m.set_frozen(false);
        let rows = m.rows(
            &snap(vec![
                p(1, "a", 1.0, 0),
                p(2, "b", 50.0, 0),
                p(4, "d", 99.0, 0),
            ]),
            &policy(),
        );
        assert_eq!(names(&rows), vec!["d", "b", "a"]);
    }

    #[test]
    fn rows_carry_protection_status() {
        let mut m = TableModel::default();
        let rows = m.rows(
            &snap(vec![
                p(4, "System", 0.0, 0),
                p(700, "csrss.exe", 0.0, 0),
                p(800, "notepad.exe", 0.0, 0),
            ]),
            &policy(),
        );
        let by_name = |n: &str| rows.iter().find(|r| r.name == n).unwrap().protected;
        assert_eq!(by_name("System"), Some(Protected::SystemPid));
        assert_eq!(by_name("csrss.exe"), Some(Protected::SystemName));
        assert_eq!(by_name("notepad.exe"), None);
    }

    #[test]
    fn stale_hysteresis_entries_are_pruned() {
        let mut m = TableModel::default();
        m.rows(
            &snap((0..100).map(|i| p(i + 1, "x", i as f32, 0)).collect()),
            &policy(),
        );
        m.rows(&snap(vec![p(1, "x", 0.0, 0)]), &policy());
        assert_eq!(m.remembered_rows(), 1);
    }

    #[test]
    fn five_thousand_processes_sort_and_filter_within_budget() {
        // Load simulation: a machine with 5000 processes, counters jittering
        // every sample, the user typing a filter. Each rows() call must stay
        // far below one sampling interval even in a debug build.
        let mut m = TableModel::default();
        let make = |tick: u32| {
            snap(
                (0..5000u32)
                    .map(|i| {
                        p(
                            i + 10,
                            &format!("proc{i}.exe"),
                            ((i * 7 + tick) % 1000) as f32 / 10.0,
                            (i as u64) << 12,
                        )
                    })
                    .collect(),
            )
        };
        let start = std::time::Instant::now();
        for tick in 0..20 {
            let rows = m.rows(&make(tick), &policy());
            assert_eq!(rows.len(), 5000);
        }
        m.set_filter("proc12");
        for tick in 0..20 {
            let rows = m.rows(&make(tick), &policy());
            assert_eq!(rows.len(), 111, "proc12, proc12x, proc12xx, proc12xxx");
        }
        let per_call = start.elapsed() / 40;
        assert!(
            per_call < std::time::Duration::from_millis(100),
            "{per_call:?} per rows() call"
        );
        assert!(m.remembered_rows() <= 5000);
    }

    #[test]
    fn totals_are_summed_over_visible_rows_only() {
        let mut m = TableModel::default();
        m.set_filter("a");
        let s = snap(vec![
            p(1, "a1", 10.0, 100),
            p(2, "a2", 20.0, 200),
            p(3, "b", 70.0, 700),
        ]);
        let rows = m.rows(&s, &policy());
        let t = Totals::of(&rows);
        assert_eq!(t.count, 2);
        assert!((t.cpu_percent - 30.0).abs() < 1e-4);
        assert_eq!(t.memory_bytes, 300);
    }
}
