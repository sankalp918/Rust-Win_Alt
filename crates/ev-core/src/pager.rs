//! Newest-first paging state with bounded memory.

use crate::model::EventRecord;
use std::collections::HashMap;

/// What the view should do about loading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadAdvice {
    /// Enough rows are loaded for what is visible.
    Enough,
    /// The user is near the end; fetch another page.
    LoadMore,
    /// The source has no more records.
    Exhausted,
    /// The in-memory cap was hit; narrow the filter to see older events.
    LimitReached,
}

/// Rows loaded so far, newest first, with duplicate record ids dropped.
#[derive(Debug)]
pub struct EventList {
    records: Vec<EventRecord>,
    index: HashMap<u64, usize>,
    cap: usize,
    exhausted: bool,
}

impl EventList {
    /// Rows to keep in memory at most.
    pub fn new(cap: usize) -> Self {
        Self {
            records: Vec::new(),
            index: HashMap::new(),
            cap,
            exhausted: false,
        }
    }

    /// Append a page as the source returned it (newest first).
    pub fn push_page(&mut self, page: Vec<EventRecord>) {
        for r in page {
            if self.records.len() >= self.cap {
                break;
            }
            if let std::collections::hash_map::Entry::Vacant(e) = self.index.entry(r.record_id) {
                e.insert(self.records.len());
                self.records.push(r);
            }
        }
    }

    /// The source said there is nothing older.
    pub fn mark_exhausted(&mut self) {
        self.exhausted = true;
    }

    /// Forget everything (new channel or filter).
    pub fn clear(&mut self) {
        self.records.clear();
        self.index.clear();
        self.exhausted = false;
    }

    /// Loaded rows.
    pub fn records(&self) -> &[EventRecord] {
        &self.records
    }

    /// Position of a record by id.
    pub fn position(&self, record_id: u64) -> Option<usize> {
        self.index.get(&record_id).copied()
    }

    /// Attach a lazily loaded message; returns false if the record is gone.
    pub fn set_message(&mut self, record_id: u64, message: String) -> bool {
        match self.position(record_id) {
            Some(i) => {
                self.records[i].message = Some(message);
                true
            }
            None => false,
        }
    }

    /// Number loaded.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Nothing loaded yet?
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Has the source run out?
    pub fn is_exhausted(&self) -> bool {
        self.exhausted
    }

    /// Given the visible row range, decide whether to fetch more.
    pub fn advice(&self, _first_visible: usize, last_visible: usize) -> LoadAdvice {
        if self.exhausted {
            return LoadAdvice::Exhausted;
        }
        if self.records.len() >= self.cap {
            return LoadAdvice::LimitReached;
        }
        if last_visible + Self::PREFETCH_ROWS >= self.records.len() {
            LoadAdvice::LoadMore
        } else {
            LoadAdvice::Enough
        }
    }

    /// Start loading this many rows before the end comes into view.
    pub const PREFETCH_ROWS: usize = 64;
}
