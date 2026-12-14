//! A deterministic in-memory event log, for development on other platforms,
//! for tests, and for the `--demo` flag.

use crate::{EventCursor, EventSource, Page, SourceError};
use ev_core::filter::Filter;
use ev_core::model::{ChannelInfo, EventRecord, Level};

const PROVIDERS: &[&str] = &[
    "Microsoft-Windows-Kernel-General",
    "Microsoft-Windows-Kernel-Power",
    "Service Control Manager",
    "Microsoft-Windows-WindowsUpdateClient",
    "disk",
    "Microsoft-Windows-DistributedCOM",
    "Microsoft-Windows-Time-Service",
    "Microsoft-Windows-DNS-Client",
    "Application Error",
    "Microsoft-Windows-Security-SPP",
];

const MESSAGES: &[&str] = &[
    "The system has returned from a low power state.",
    "The system has rebooted without cleanly shutting down first. This error could be caused if the system stopped responding, crashed, or lost power unexpectedly (unexpected shutdown).",
    "The {svc} service entered the running state.",
    "The {svc} service terminated unexpectedly. It has done this 1 time(s).",
    "Installation Successful: Windows successfully installed the following update: 2024-05 Cumulative Update.",
    "The IO operation at logical block address 0x1a2b3c for Disk 1 was retried.",
    "The application-specific permission settings do not grant Local Activation permission for the COM Server application.",
    "The time provider NtpClient is currently receiving valid time data from time.windows.com.",
    "Name resolution for the name wpad timed out after none of the configured DNS servers responded.",
    "Faulting application name: {svc}.exe, version: 10.0.19041.1, time stamp: 0x6d2f0e71",
];

const SERVICES: &[&str] = &["Spooler", "WSearch", "BITS", "Dnscache", "wuauserv"];

/// Base time for the newest record: 2025-06-01 12:00:00 UTC.
const BASE_TIME: u64 = 1_748_779_200;

/// An in-memory log with `count` records per channel.
pub struct FixtureSource {
    count: u64,
}

impl FixtureSource {
    /// Build a source with `count` events in each readable channel.
    pub fn new(count: u64) -> Self {
        Self { count }
    }

    fn readable(channel: &str) -> Result<(), SourceError> {
        match channel {
            "Application" | "System" | "Setup" | "Microsoft-Windows-Demo/Operational" => Ok(()),
            "Security" => Err(SourceError::AccessDenied),
            _ => Err(SourceError::NotFound),
        }
    }

    /// The record with this id (ids run 1..=count).
    pub fn record(&self, channel: &str, id: u64) -> EventRecord {
        // A small LCG so neighbouring records differ but everything is reproducible.
        let h = id
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let pick = (h >> 33) as usize;
        let provider = PROVIDERS[pick % PROVIDERS.len()];
        let level = match pick % 100 {
            0 => Level::Critical,
            1..=6 => Level::Error,
            7..=20 => Level::Warning,
            21..=97 => Level::Information,
            _ => Level::Verbose,
        };
        let event_id = match level {
            Level::Critical => 41,
            Level::Error => 1000 + (pick % 7) as u32 * 3,
            Level::Warning => 100 + (pick % 11) as u32,
            Level::Information => 7036 + (pick % 5) as u32,
            Level::Verbose => 1,
        };
        EventRecord {
            record_id: id,
            // Roughly one event every 4 seconds, newest at BASE_TIME.
            time: BASE_TIME.saturating_sub((self.count.saturating_sub(id)) * 4),
            level,
            provider: provider.to_string(),
            event_id,
            channel: channel.to_string(),
            computer: "DESKTOP-DEMO".to_string(),
            task: if pick % 3 == 0 {
                "None".to_string()
            } else {
                String::new()
            },
            message: None,
        }
    }

    fn message_for(&self, id: u64) -> String {
        let h = id
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let pick = (h >> 33) as usize;
        let template = match pick % 100 {
            0 => MESSAGES[1],
            _ => MESSAGES[pick % MESSAGES.len()],
        };
        template.replace("{svc}", SERVICES[pick % SERVICES.len()])
    }
}

impl EventSource for FixtureSource {
    fn channels(&self) -> Result<Vec<ChannelInfo>, SourceError> {
        Ok([
            "Application",
            "Security",
            "Setup",
            "System",
            "Microsoft-Windows-Demo/Operational",
        ]
        .iter()
        .map(|n| ChannelInfo {
            name: n.to_string(),
            record_count: self.record_count(n),
        })
        .collect())
    }

    fn record_count(&self, channel: &str) -> Option<u64> {
        Self::readable(channel).ok().map(|_| self.count)
    }

    fn query(&self, channel: &str, filter: &Filter) -> Result<Box<dyn EventCursor>, SourceError> {
        Self::readable(channel)?;
        Ok(Box::new(FixtureCursor {
            source: FixtureSource { count: self.count },
            channel: channel.to_string(),
            filter: filter.clone(),
            next_id: self.count,
        }))
    }

    fn message(&self, channel: &str, record_id: u64) -> Result<String, SourceError> {
        Self::readable(channel)?;
        if record_id == 0 || record_id > self.count {
            return Err(SourceError::NotFound);
        }
        Ok(self.message_for(record_id))
    }

    fn utc_offset_secs(&self) -> i64 {
        0
    }
}

struct FixtureCursor {
    source: FixtureSource,
    channel: String,
    filter: Filter,
    next_id: u64,
}

impl EventCursor for FixtureCursor {
    fn next_page(&mut self, max: usize) -> Result<Page, SourceError> {
        let mut records = Vec::with_capacity(max.min(256));
        // The structured filter is applied here, as the log service would;
        // the text filter is left to the client, as the log service would.
        let structured = Filter {
            text: String::new(),
            ..self.filter.clone()
        };
        while records.len() < max && self.next_id > 0 {
            let r = self.source.record(&self.channel, self.next_id);
            self.next_id -= 1;
            if structured.matches(&r) {
                records.push(r);
            }
        }
        Ok(Page {
            records,
            exhausted: self.next_id == 0,
        })
    }
}
