//! Listing view model: sort, filter, hidden toggle, selection.

use crate::entry::{Entry, EntryKind};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// A sortable column of the file list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListColumn {
    /// File name.
    Name,
    /// Modification date.
    Modified,
    /// Type label.
    Type,
    /// Size.
    Size,
}

impl ListColumn {
    /// Columns in display order.
    pub const ALL: [ListColumn; 4] = [
        ListColumn::Name,
        ListColumn::Modified,
        ListColumn::Type,
        ListColumn::Size,
    ];

    /// Header text.
    pub fn title(self) -> &'static str {
        match self {
            ListColumn::Name => "Name",
            ListColumn::Modified => "Date modified",
            ListColumn::Type => "Type",
            ListColumn::Size => "Size",
        }
    }
}

/// Sort state and filters.
#[derive(Clone, Debug)]
pub struct ListingModel {
    column: ListColumn,
    descending: bool,
    show_hidden: bool,
    filter: String,
    filter_lower: String,
}

impl Default for ListingModel {
    fn default() -> Self {
        Self {
            column: ListColumn::Name,
            descending: false,
            show_hidden: false,
            filter: String::new(),
            filter_lower: String::new(),
        }
    }
}

impl ListingModel {
    /// Longest filter kept.
    pub const MAX_FILTER_LEN: usize = 256;

    /// Current sort column.
    pub fn column(&self) -> ListColumn {
        self.column
    }

    /// True when sorting largest / newest / z first.
    pub fn descending(&self) -> bool {
        self.descending
    }

    /// Whether hidden entries are listed.
    pub fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    /// Current filter text.
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Header click: same column flips, new column starts descending for
    /// size and date, ascending for text.
    pub fn click_column(&mut self, column: ListColumn) {
        if self.column == column {
            self.descending = !self.descending;
        } else {
            self.column = column;
            self.descending = matches!(column, ListColumn::Size | ListColumn::Modified);
        }
    }

    /// Show or hide hidden entries.
    pub fn set_show_hidden(&mut self, show: bool) {
        self.show_hidden = show;
    }

    /// Plain-text, case-insensitive name filter.
    pub fn set_filter(&mut self, text: &str) {
        let t: String = text.trim().chars().take(Self::MAX_FILTER_LEN).collect();
        self.filter_lower = t.to_lowercase();
        self.filter = t;
    }

    /// Entries to display, in order. Folders always come first.
    pub fn rows<'a>(&mut self, entries: &'a [Entry]) -> Vec<&'a Entry> {
        // Sort keys are computed once per row, not once per comparison: a
        // 50 000-entry folder compares about a million pairs per sort.
        struct Keyed<'a> {
            entry: &'a Entry,
            name_lower: String,
            type_lower: String,
        }
        let want_type = self.column == ListColumn::Type;
        let mut rows: Vec<Keyed<'a>> = entries
            .iter()
            .filter(|e| self.show_hidden || !e.hidden)
            .filter_map(|e| {
                let name_lower = e.name().to_lowercase();
                if !self.filter_lower.is_empty() && !name_lower.contains(&self.filter_lower) {
                    return None;
                }
                let type_lower = if want_type {
                    e.type_label().to_lowercase()
                } else {
                    String::new()
                };
                Some(Keyed {
                    entry: e,
                    name_lower,
                    type_lower,
                })
            })
            .collect();
        let column = self.column;
        let descending = self.descending;
        rows.sort_by(|a, b| {
            let group = dir_rank(a.entry).cmp(&dir_rank(b.entry));
            if group != Ordering::Equal {
                return group;
            }
            let ord = match column {
                ListColumn::Name => natural_cmp_folded(&a.name_lower, &b.name_lower),
                ListColumn::Modified => a.entry.modified.cmp(&b.entry.modified),
                ListColumn::Type => a.type_lower.cmp(&b.type_lower),
                ListColumn::Size => a.entry.size.cmp(&b.entry.size),
            };
            let ord = if descending { ord.reverse() } else { ord };
            ord.then_with(|| natural_cmp_folded(&a.name_lower, &b.name_lower))
        });
        rows.into_iter().map(|k| k.entry).collect()
    }
}

fn dir_rank(e: &Entry) -> u8 {
    match e.kind {
        EntryKind::Drive | EntryKind::Dir => 0,
        EntryKind::Symlink | EntryKind::File => 1,
    }
}

/// Case-insensitive comparison where digit runs compare numerically, so
/// `file2` sorts before `file10`.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    natural_cmp_folded(&a.to_lowercase(), &b.to_lowercase())
}

/// [`natural_cmp`] for strings that are already lower-cased.
fn natural_cmp_folded(a: &str, b: &str) -> Ordering {
    let (mut ia, mut ib) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ia.peek().copied(), ib.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = ia.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    ia.next();
                }
                let mut nb = String::new();
                while let Some(c) = ib.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(c);
                    ib.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let ord = ta
                    .len()
                    .cmp(&tb.len())
                    .then_with(|| ta.cmp(tb))
                    .then_with(|| na.len().cmp(&nb.len()));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(ca), Some(cb)) => {
                if ca != cb {
                    return ca.cmp(&cb);
                }
                ia.next();
                ib.next();
            }
        }
    }
}

/// Keyboard modifiers that matter for selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modifiers {
    /// Ctrl (or Command) held.
    pub ctrl: bool,
    /// Shift held.
    pub shift: bool,
}

impl Modifiers {
    /// No modifier.
    pub const NONE: Modifiers = Modifiers {
        ctrl: false,
        shift: false,
    };
    /// Ctrl only.
    pub const CTRL: Modifiers = Modifiers {
        ctrl: true,
        shift: false,
    };
    /// Shift only.
    pub const SHIFT: Modifiers = Modifiers {
        ctrl: false,
        shift: true,
    };
}

/// Multi-selection over displayed rows.
#[derive(Clone, Debug, Default)]
pub struct Selection {
    paths: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
}

impl Selection {
    /// Handle a click on `order[index]` with the given modifiers.
    pub fn click(&mut self, order: &[PathBuf], index: usize, m: Modifiers) {
        let Some(clicked) = order.get(index) else {
            return;
        };
        if m.shift {
            let anchor_idx = self
                .anchor
                .as_ref()
                .and_then(|a| order.iter().position(|p| p == a))
                .unwrap_or(index);
            let (lo, hi) = (anchor_idx.min(index), anchor_idx.max(index));
            if !m.ctrl {
                self.paths.clear();
            }
            self.paths.extend(order[lo..=hi].iter().cloned());
        } else if m.ctrl {
            if !self.paths.remove(clicked) {
                self.paths.insert(clicked.clone());
            }
            self.anchor = Some(clicked.clone());
        } else {
            self.paths.clear();
            self.paths.insert(clicked.clone());
            self.anchor = Some(clicked.clone());
        }
    }

    /// Replace the selection with exactly one path.
    pub fn set_single(&mut self, path: PathBuf) {
        self.paths.clear();
        self.paths.insert(path.clone());
        self.anchor = Some(path);
    }

    /// Select everything in `order`.
    pub fn select_all(&mut self, order: &[PathBuf]) {
        self.paths = order.iter().cloned().collect();
    }

    /// Deselect everything.
    pub fn clear(&mut self) {
        self.paths.clear();
        self.anchor = None;
    }

    /// Is `path` selected?
    pub fn contains(&self, path: &Path) -> bool {
        self.paths.contains(path)
    }

    /// Nothing selected?
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    /// Number selected.
    pub fn len(&self) -> usize {
        self.paths.len()
    }

    /// Selected paths, sorted for determinism.
    pub fn paths(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = self.paths.iter().cloned().collect();
        v.sort();
        v
    }

    /// Drop selected paths that are no longer listed.
    pub fn retain_existing(&mut self, existing: &[PathBuf]) {
        let keep: HashSet<&PathBuf> = existing.iter().collect();
        self.paths.retain(|p| keep.contains(p));
        if let Some(a) = &self.anchor {
            if !keep.contains(a) {
                self.anchor = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{Entry, EntryKind};
    use std::path::PathBuf;

    fn f(name: &str, size: u64, modified: u64) -> Entry {
        Entry::new(
            PathBuf::from(format!("/d/{name}")),
            EntryKind::File,
            size,
            Some(modified),
            name.starts_with('.'),
        )
    }
    fn d(name: &str) -> Entry {
        Entry::new(
            PathBuf::from(format!("/d/{name}")),
            EntryKind::Dir,
            0,
            Some(5),
            name.starts_with('.'),
        )
    }
    fn names(rows: &[&Entry]) -> Vec<String> {
        rows.iter().map(|e| e.name().to_string()).collect()
    }

    #[test]
    fn folders_come_first_and_names_sort_naturally_case_insensitive() {
        let mut m = ListingModel::default();
        let entries = vec![
            f("b.txt", 1, 1),
            d("Zeta"),
            f("A.txt", 1, 1),
            d("alpha"),
            f("file10", 1, 1),
            f("file2", 1, 1),
        ];
        let rows = m.rows(&entries);
        assert_eq!(
            names(&rows),
            vec!["alpha", "Zeta", "A.txt", "b.txt", "file2", "file10"]
        );
    }

    #[test]
    fn sort_by_size_and_date_with_folders_still_first() {
        let mut m = ListingModel::default();
        let entries = vec![f("small", 1, 9), f("big", 100, 1), d("dir")];
        m.click_column(ListColumn::Size);
        assert_eq!(
            names(&m.rows(&entries)),
            vec!["dir", "big", "small"],
            "numeric columns start descending"
        );
        m.click_column(ListColumn::Size);
        assert_eq!(names(&m.rows(&entries)), vec!["dir", "small", "big"]);
        m.click_column(ListColumn::Modified);
        assert_eq!(
            names(&m.rows(&entries)),
            vec!["dir", "small", "big"],
            "newest first"
        );
    }

    #[test]
    fn hidden_entries_are_skipped_unless_enabled() {
        let mut m = ListingModel::default();
        let entries = vec![f(".secret", 1, 1), f("plain", 1, 1), d(".git")];
        assert_eq!(names(&m.rows(&entries)), vec!["plain"]);
        m.set_show_hidden(true);
        assert_eq!(names(&m.rows(&entries)), vec![".git", ".secret", "plain"]);
    }

    #[test]
    fn filter_is_plain_text_case_insensitive_and_capped() {
        let mut m = ListingModel::default();
        let entries = vec![f("Report.pdf", 1, 1), f("notes.txt", 1, 1), d("Reports")];
        m.set_filter("REPO");
        assert_eq!(names(&m.rows(&entries)), vec!["Reports", "Report.pdf"]);
        m.set_filter("[");
        assert!(m.rows(&entries).is_empty());
        m.set_filter(&"x".repeat(5000));
        assert!(m.filter().len() <= ListingModel::MAX_FILTER_LEN);
    }

    #[test]
    fn selection_supports_single_toggle_and_range() {
        let mut sel = Selection::default();
        let order: Vec<PathBuf> = (0..5).map(|i| PathBuf::from(format!("/d/{i}"))).collect();
        sel.click(&order, 1, Modifiers::NONE);
        assert_eq!(sel.paths().len(), 1);
        sel.click(&order, 3, Modifiers::CTRL);
        assert_eq!(sel.paths().len(), 2);
        sel.click(&order, 3, Modifiers::CTRL);
        assert_eq!(sel.paths().len(), 1, "ctrl-click toggles off");
        sel.click(&order, 4, Modifiers::SHIFT);
        assert_eq!(
            sel.paths().len(),
            2,
            "shift extends from the anchor, which ctrl-click moved to 3"
        );
        assert!(sel.contains(&order[3]) && sel.contains(&order[4]));
        sel.click(&order, 1, Modifiers::NONE);
        sel.click(&order, 4, Modifiers::SHIFT);
        assert_eq!(
            sel.paths().len(),
            4,
            "plain click re-anchors at 1, shift selects 1..=4"
        );
        assert!(sel.contains(&order[2]));
        sel.click(&order, 0, Modifiers::NONE);
        assert_eq!(sel.paths(), vec![order[0].clone()]);
        sel.retain_existing(&order[1..]);
        assert!(sel.is_empty(), "selection drops paths that vanished");
    }

    #[test]
    fn type_sort_groups_by_label_case_insensitively_with_name_tiebreak() {
        let mk =
            |n: &str, k: EntryKind| Entry::new(PathBuf::from(format!("/d/{n}")), k, 0, None, false);
        let entries = vec![
            mk("b.TXT", EntryKind::File),
            mk("a.txt", EntryKind::File),
            mk("z.jpg", EntryKind::File),
            mk("photos", EntryKind::Dir),
            mk("README", EntryKind::File),
        ];
        let mut m = ListingModel::default();
        m.click_column(ListColumn::Type);
        let names: Vec<&str> = m.rows(&entries).iter().map(|e| e.name()).collect();
        assert_eq!(names, vec!["photos", "README", "z.jpg", "a.txt", "b.TXT"]);
        m.click_column(ListColumn::Type);
        let names: Vec<&str> = m.rows(&entries).iter().map(|e| e.name()).collect();
        assert_eq!(names, vec!["photos", "a.txt", "b.TXT", "z.jpg", "README"]);
        assert_eq!(natural_cmp("File10", "file9"), Ordering::Greater);
    }

    /// Load simulation: a 50 000-entry folder sorts, re-sorts and filters in
    /// bounded time, and a selection over all of it stays cheap.
    #[test]
    fn fifty_thousand_entries_sort_and_filter_quickly() {
        use std::time::Instant;
        let entries: Vec<Entry> = (0..50_000u32)
            .map(|i| {
                let kind = if i % 10 == 0 {
                    EntryKind::Dir
                } else {
                    EntryKind::File
                };
                Entry::new(
                    PathBuf::from(format!("/big/item{}.{}", i * 7919 % 50_000, i % 3)),
                    kind,
                    u64::from(i % 4096) * 1024,
                    Some(1_700_000_000 + u64::from(i % 86_400)),
                    i % 97 == 0,
                )
            })
            .collect();
        let mut m = ListingModel::default();
        let started = Instant::now();
        assert!(m.rows(&entries).len() < 50_000, "hidden ones are filtered");
        for col in ListColumn::ALL {
            m.click_column(col);
            m.rows(&entries);
        }
        m.set_show_hidden(true);
        assert_eq!(m.rows(&entries).len(), 50_000);
        m.set_filter("item4");
        let filtered = m.rows(&entries);
        assert!(!filtered.is_empty() && filtered.len() < 50_000);
        let sorting = started.elapsed();
        assert!(sorting.as_secs() < 5, "6 sorts + filter took {sorting:?}");

        m.set_filter("");
        let order: Vec<PathBuf> = m
            .rows(&entries)
            .iter()
            .map(|e| e.path().to_path_buf())
            .collect();
        let mut sel = Selection::default();
        let started = Instant::now();
        sel.select_all(&order);
        let hits = order.iter().filter(|p| sel.contains(p)).count();
        assert_eq!(hits, 50_000);
        sel.retain_existing(&order[..25_000]);
        assert_eq!(sel.len(), 25_000);
        let selecting = started.elapsed();
        assert!(
            selecting.as_secs() < 2,
            "selection over 50k took {selecting:?}"
        );
    }
}
