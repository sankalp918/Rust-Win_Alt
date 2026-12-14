//! Filters and the query text pushed down to the log service.
//!
//! Everything that goes into the query is built from numbers and from
//! provider names that contain no quote characters. Free text, and any
//! provider name with a quote, is checked client side instead, so no user
//! input can change the shape of the query.

use crate::model::{EventRecord, Level};
use std::ops::RangeInclusive;

/// Which levels to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelSet(u8);

impl Default for LevelSet {
    fn default() -> Self {
        Self::all()
    }
}

impl LevelSet {
    /// Every level.
    pub fn all() -> Self {
        Self(0b11111)
    }

    /// Only the given levels.
    pub fn only(levels: &[Level]) -> Self {
        let mut s = Self(0);
        for l in levels {
            s.set(*l, true);
        }
        s
    }

    /// Is `level` included?
    pub fn contains(self, level: Level) -> bool {
        self.0 & Self::bit(level) != 0
    }

    /// Include or exclude `level`.
    pub fn set(&mut self, level: Level, on: bool) {
        if on {
            self.0 |= Self::bit(level);
        } else {
            self.0 &= !Self::bit(level);
        }
    }

    /// True when nothing is filtered out.
    pub fn is_all(self) -> bool {
        self == Self::all()
    }

    fn bit(level: Level) -> u8 {
        1 << (level.raw() - 1)
    }
}

/// One rule from the event ID box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdRule {
    /// Show ids in this range.
    Include(RangeInclusive<u32>),
    /// Hide ids in this range (a leading minus).
    Exclude(RangeInclusive<u32>),
}

/// Most rules accepted from the event ID box.
pub const MAX_ID_RULES: usize = 64;

/// Parse `1,4624-4634,-4672` into rules.
pub fn parse_event_ids(text: &str) -> Result<Vec<IdRule>, String> {
    let mut rules = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if rules.len() >= MAX_ID_RULES {
            return Err(format!("At most {MAX_ID_RULES} event ID rules."));
        }
        let (exclude, body) = match part.strip_prefix('-') {
            Some(rest) => (true, rest.trim()),
            None => (false, part),
        };
        let range = match body.split_once('-') {
            Some((lo, hi)) => parse_id(lo)?..=parse_id(hi)?,
            None => {
                let id = parse_id(body)?;
                id..=id
            }
        };
        if range.start() > range.end() {
            return Err(format!("Range {body} is reversed."));
        }
        rules.push(if exclude {
            IdRule::Exclude(range)
        } else {
            IdRule::Include(range)
        });
    }
    Ok(rules)
}

fn parse_id(s: &str) -> Result<u32, String> {
    let s = s.trim();
    let n: u32 = s
        .parse()
        .map_err(|_| format!("{s:?} is not an event ID."))?;
    if n > u16::MAX as u32 {
        return Err(format!("Event IDs go up to {}.", u16::MAX));
    }
    Ok(n)
}

/// How far back to look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TimeRange {
    /// No time limit.
    #[default]
    Any,
    /// The last N hours.
    LastHours(u32),
}

impl TimeRange {
    /// Choices offered in the UI: `(label, range)`.
    pub const CHOICES: [(&'static str, TimeRange); 5] = [
        ("Any time", TimeRange::Any),
        ("Last hour", TimeRange::LastHours(1)),
        ("Last 24 hours", TimeRange::LastHours(24)),
        ("Last 7 days", TimeRange::LastHours(24 * 7)),
        ("Last 30 days", TimeRange::LastHours(24 * 30)),
    ];
}

/// The complete filter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Levels to show.
    pub levels: LevelSet,
    /// Event ID rules.
    pub event_ids: Vec<IdRule>,
    /// Provider names (any of); matched case-insensitively.
    pub providers: Vec<String>,
    /// Time window.
    pub time: TimeRange,
    /// Free text matched against provider, event ID, task and message.
    pub text: String,
}

impl Filter {
    /// Query text for the log service. Only structured parts are used.
    pub fn to_xpath(&self) -> String {
        let mut clauses: Vec<String> = Vec::new();
        if !self.levels.is_all() {
            let parts: Vec<String> = Level::ALL
                .iter()
                .filter(|l| self.levels.contains(**l))
                .map(|l| {
                    if *l == Level::Information {
                        "Level=4 or Level=0".to_string()
                    } else {
                        format!("Level={}", l.raw())
                    }
                })
                .collect();
            if parts.is_empty() {
                clauses.push("Level=255".to_string()); // nothing selected: match nothing
            } else {
                clauses.push(format!("({})", parts.join(" or ")));
            }
        }
        let includes: Vec<String> = self
            .event_ids
            .iter()
            .filter_map(|r| match r {
                IdRule::Include(range) => Some(id_clause(range)),
                IdRule::Exclude(_) => None,
            })
            .collect();
        if !includes.is_empty() {
            clauses.push(format!("({})", includes.join(" or ")));
        }
        for r in &self.event_ids {
            if let IdRule::Exclude(range) = r {
                clauses.push(format!("not{}", id_clause(range)));
            }
        }
        let safe: Vec<String> = self
            .providers
            .iter()
            .filter(|p| is_query_safe(p))
            .map(|p| format!("Provider[@Name='{p}']"))
            .collect();
        if !safe.is_empty() && safe.len() == self.providers.len() {
            clauses.push(format!("({})", safe.join(" or ")));
        } else if !safe.is_empty() {
            // Some provider cannot be expressed; the client checks all of them.
            // Still narrow by the safe ones? No: that would hide the unsafe one.
        }
        if let TimeRange::LastHours(h) = self.time {
            let ms = u64::from(h) * 3_600_000;
            clauses.push(format!("TimeCreated[timediff(@SystemTime) <= {ms}]"));
        }
        if clauses.is_empty() {
            "*".to_string()
        } else {
            format!("*[System[{}]]", clauses.join(" and "))
        }
    }

    /// True when some criterion cannot be pushed into the query and
    /// [`Filter::matches`] must run on every record.
    pub fn needs_client_side(&self) -> bool {
        !self.text.trim().is_empty() || self.providers.iter().any(|p| !is_query_safe(p))
    }

    /// Evaluate every criterion locally.
    pub fn matches(&self, r: &EventRecord) -> bool {
        if !self.levels.contains(r.level) {
            return false;
        }
        let mut included = true;
        let mut any_include = false;
        for rule in &self.event_ids {
            match rule {
                IdRule::Include(range) => {
                    if !any_include {
                        included = false;
                        any_include = true;
                    }
                    if range.contains(&r.event_id) {
                        included = true;
                    }
                }
                IdRule::Exclude(range) => {
                    if range.contains(&r.event_id) {
                        return false;
                    }
                }
            }
        }
        if !included {
            return false;
        }
        if !self.providers.is_empty()
            && !self
                .providers
                .iter()
                .any(|p| p.eq_ignore_ascii_case(&r.provider))
        {
            return false;
        }
        let text = self.text.trim();
        if !text.is_empty() {
            let needle = text.to_lowercase();
            let hit = r.provider.to_lowercase().contains(&needle)
                || r.event_id.to_string() == needle
                || r.task.to_lowercase().contains(&needle)
                || r.level.label().to_lowercase() == needle
                || r.message
                    .as_deref()
                    .is_some_and(|m| m.to_lowercase().contains(&needle));
            if !hit {
                return false;
            }
        }
        true
    }
}

fn id_clause(range: &RangeInclusive<u32>) -> String {
    if range.start() == range.end() {
        format!("(EventID={})", range.start())
    } else {
        format!("(EventID>={} and EventID<={})", range.start(), range.end())
    }
}

/// A provider name may go into the query only if it cannot close the
/// string literal or carry anything but ordinary name characters.
fn is_query_safe(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ' | '(' | ')' | '/'))
}
