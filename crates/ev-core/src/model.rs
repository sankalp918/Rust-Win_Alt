//! Event records and levels.

/// Severity of an event, as the Windows event log numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Level {
    /// Level 1.
    Critical,
    /// Level 2.
    Error,
    /// Level 3.
    Warning,
    /// Level 4, and 0 ("log always").
    Information,
    /// Level 5 and anything higher.
    Verbose,
}

impl Level {
    /// Every level, most severe first.
    pub const ALL: [Level; 5] = [
        Level::Critical,
        Level::Error,
        Level::Warning,
        Level::Information,
        Level::Verbose,
    ];

    /// Map the raw `Level` field of an event.
    pub fn from_raw(raw: u8) -> Level {
        match raw {
            1 => Level::Critical,
            2 => Level::Error,
            3 => Level::Warning,
            0 | 4 => Level::Information,
            _ => Level::Verbose,
        }
    }

    /// The raw value used in queries.
    pub fn raw(self) -> u8 {
        match self {
            Level::Critical => 1,
            Level::Error => 2,
            Level::Warning => 3,
            Level::Information => 4,
            Level::Verbose => 5,
        }
    }

    /// Text for the Level column.
    pub fn label(self) -> &'static str {
        match self {
            Level::Critical => "Critical",
            Level::Error => "Error",
            Level::Warning => "Warning",
            Level::Information => "Information",
            Level::Verbose => "Verbose",
        }
    }
}

/// One event, with the system fields the list shows and an optional
/// message that is formatted lazily.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventRecord {
    /// Record number within the channel; unique and increasing.
    pub record_id: u64,
    /// Creation time, seconds since the Unix epoch (UTC).
    pub time: u64,
    /// Severity.
    pub level: Level,
    /// Provider (source) name.
    pub provider: String,
    /// Event ID (the low 16 bits, as Event Viewer shows it).
    pub event_id: u32,
    /// Channel (log) name.
    pub channel: String,
    /// Computer name recorded with the event.
    pub computer: String,
    /// Task category text, when known.
    pub task: String,
    /// Formatted message, once loaded.
    pub message: Option<String>,
}

/// A log channel as listed in the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelInfo {
    /// Channel path, e.g. `System` or `Microsoft-Windows-Sysmon/Operational`.
    pub name: String,
    /// Number of records, when cheap to know.
    pub record_count: Option<u64>,
}
