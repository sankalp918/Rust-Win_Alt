//! Event log sources for the event viewer.
//!
//! `unsafe` is denied crate-wide and allowed only in the Windows module,
//! which wraps the Event Log API (`wevtapi.dll`). Everything else is plain
//! Rust: the fixture source used on other platforms and in tests, the
//! client-side filtering cursor, and the XML text extractor.
#![deny(unsafe_code)]
#![warn(missing_docs)]

pub mod fixture;
#[cfg(windows)]
pub mod win;
pub mod xml_text;

use ev_core::filter::Filter;
use ev_core::model::{ChannelInfo, EventRecord};
use std::fmt;
use std::sync::Arc;

/// Why a source call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceError {
    /// The log needs higher privileges (the Security log, as a normal user).
    AccessDenied,
    /// No such channel or record.
    NotFound,
    /// The log service rejected the query text.
    InvalidQuery,
    /// Anything else, already formatted.
    Os(String),
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SourceError::AccessDenied => f.write_str(
                "Access denied. This log can only be read by an administrator; \
                 run the program elevated to see it.",
            ),
            SourceError::NotFound => f.write_str("The log or event does not exist."),
            SourceError::InvalidQuery => f.write_str("The log service rejected the filter."),
            SourceError::Os(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for SourceError {}

/// One page of results.
#[derive(Debug, Default)]
pub struct Page {
    /// Records, newest first.
    pub records: Vec<EventRecord>,
    /// True when nothing older remains.
    pub exhausted: bool,
}

/// A running query.
pub trait EventCursor: Send {
    /// Fetch up to `max` more records. An exhausted cursor keeps returning
    /// an empty, exhausted page.
    fn next_page(&mut self, max: usize) -> Result<Page, SourceError>;
}

/// Where events come from.
pub trait EventSource: Send + Sync {
    /// Channels to offer. The classic logs come first.
    fn channels(&self) -> Result<Vec<ChannelInfo>, SourceError>;
    /// Number of records in a channel, when it is cheap to ask.
    fn record_count(&self, channel: &str) -> Option<u64>;
    /// Start a newest-first query; the structured parts of `filter` are
    /// pushed to the source.
    fn query(&self, channel: &str, filter: &Filter) -> Result<Box<dyn EventCursor>, SourceError>;
    /// Format the message of one event.
    fn message(&self, channel: &str, record_id: u64) -> Result<String, SourceError>;
    /// Local time offset from UTC, in seconds.
    fn utc_offset_secs(&self) -> i64;
}

/// Most raw records examined per `next_page` call when filtering client
/// side, so a search over a huge log never freezes the caller.
pub const SCAN_BUDGET: usize = 4096;

/// Applies the criteria the source could not, on top of an inner cursor.
/// With `search_messages` it formats each candidate's message before
/// matching, which is what makes free-text search slow in any viewer.
pub struct FilteredCursor {
    inner: Box<dyn EventCursor>,
    source: Arc<dyn EventSource>,
    channel: String,
    filter: Filter,
    search_messages: bool,
    exhausted: bool,
}

impl FilteredCursor {
    /// Wrap `inner`.
    pub fn new(
        inner: Box<dyn EventCursor>,
        source: Arc<dyn EventSource>,
        channel: &str,
        filter: Filter,
        search_messages: bool,
    ) -> Self {
        Self {
            inner,
            source,
            channel: channel.to_string(),
            filter,
            search_messages,
            exhausted: false,
        }
    }

    /// Fetch up to `max` matching records, scanning at most [`SCAN_BUDGET`]
    /// raw records. An empty page that is not exhausted means "keep calling".
    pub fn next_page(&mut self, max: usize) -> Result<Page, SourceError> {
        let mut out = Vec::new();
        let mut scanned = 0;
        while out.len() < max && scanned < SCAN_BUDGET && !self.exhausted {
            let want = (max - out.len()).clamp(1, 256);
            let page = self.inner.next_page(want)?;
            scanned += page.records.len().max(1);
            for mut r in page.records {
                if self.search_messages && r.message.is_none() {
                    r.message = self.source.message(&self.channel, r.record_id).ok();
                }
                if self.filter.matches(&r) {
                    out.push(r);
                }
            }
            if page.exhausted {
                self.exhausted = true;
            }
        }
        Ok(Page {
            records: out,
            exhausted: self.exhausted,
        })
    }
}

/// The source for this platform: the live event log on Windows, a fixture
/// elsewhere.
pub fn default_source() -> Arc<dyn EventSource> {
    #[cfg(windows)]
    {
        Arc::new(win::WinSource::new())
    }
    #[cfg(not(windows))]
    {
        demo_source()
    }
}

/// The in-memory demo log, on any platform.
pub fn demo_source() -> Arc<dyn EventSource> {
    Arc::new(fixture::FixtureSource::new(200_000))
}
