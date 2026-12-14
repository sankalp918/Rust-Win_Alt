//! The only `unsafe` in the event viewer: the Windows Event Log API.
//!
//! Every handle is owned by a [`Handle`] that closes it on drop. All
//! buffers passed to the API are sized by the API's own "bytes used"
//! answer. Nothing here writes to any log.
#![allow(unsafe_code)]

use crate::{EventCursor, EventSource, Page, SourceError};
use ev_core::filter::Filter;
use ev_core::model::{ChannelInfo, EventRecord, Level};
use std::collections::HashMap;
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_ACCESS_DENIED, ERROR_EVT_CHANNEL_NOT_FOUND, ERROR_EVT_INVALID_QUERY,
    ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS, ERROR_TIMEOUT,
};
use windows_sys::Win32::System::EventLog::{
    EvtClose, EvtCreateRenderContext, EvtFormatMessage, EvtFormatMessageEvent, EvtGetLogInfo,
    EvtLogNumberOfLogRecords, EvtNext, EvtNextChannelPath, EvtOpenChannelEnum, EvtOpenChannelPath,
    EvtOpenLog, EvtOpenPublisherMetadata, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection,
    EvtRender, EvtRenderContextSystem, EvtRenderEventValues, EvtRenderEventXml, EvtSystemChannel,
    EvtSystemComputer, EvtSystemEventID, EvtSystemEventRecordId, EvtSystemLevel,
    EvtSystemProviderName, EvtSystemTask, EvtSystemTimeCreated, EvtVarTypeByte, EvtVarTypeFileTime,
    EvtVarTypeString, EvtVarTypeUInt16, EvtVarTypeUInt32, EvtVarTypeUInt64, EVT_HANDLE,
    EVT_VARIANT,
};
use windows_sys::Win32::System::Time::GetTimeZoneInformation;

/// Seconds between 1601-01-01 and 1970-01-01.
const FILETIME_UNIX_DIFF: u64 = 11_644_473_600;
/// Most events asked for in one `EvtNext` call.
const MAX_BATCH: usize = 256;
/// How long one `EvtNext` may block.
const NEXT_TIMEOUT_MS: u32 = 10_000;

/// An owned Event Log handle.
struct Handle(EVT_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: the handle came from the API and is closed exactly once.
            unsafe { EvtClose(self.0) };
        }
    }
}

// SAFETY: Event Log handles are process-wide objects that the API allows
// any thread to use; this crate only ever uses one at a time per handle.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

fn last_error() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetLastError() }
}

fn classify(code: u32) -> SourceError {
    match code {
        ERROR_ACCESS_DENIED => SourceError::AccessDenied,
        ERROR_EVT_CHANNEL_NOT_FOUND => SourceError::NotFound,
        ERROR_EVT_INVALID_QUERY => SourceError::InvalidQuery,
        other => SourceError::Os(format!("Event log error {other}")),
    }
}

/// UTF-16 with a terminating NUL; refuses interior NULs.
fn wide(s: &str) -> Result<Vec<u16>, SourceError> {
    if s.contains('\0') {
        return Err(SourceError::InvalidQuery);
    }
    Ok(s.encode_utf16().chain(std::iter::once(0)).collect())
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn render_context() -> Result<Handle, SourceError> {
    // SAFETY: zero value paths with the system-context flag is the
    // documented way to get the fixed system property set.
    let h = unsafe { EvtCreateRenderContext(0, std::ptr::null(), EvtRenderContextSystem) };
    if h == 0 {
        return Err(classify(last_error()));
    }
    Ok(Handle(h))
}

/// Live access to the local event log.
pub struct WinSource {
    publishers: Mutex<HashMap<String, Option<Handle>>>,
}

impl Default for WinSource {
    fn default() -> Self {
        Self::new()
    }
}

impl WinSource {
    /// A source for the local machine.
    pub fn new() -> Self {
        Self {
            publishers: Mutex::new(HashMap::new()),
        }
    }

    fn open_query(&self, channel: &str, xpath: &str) -> Result<Handle, SourceError> {
        let path = wide(channel)?;
        let query = wide(xpath)?;
        // No EvtQueryTolerateQueryErrors: with it a missing channel, a denied
        // log or a bad XPath "succeed" here and only fail at the first read.
        // Failing now lets the window show the reason straight away.
        // SAFETY: both strings are NUL-terminated and outlive the call.
        let h = unsafe {
            EvtQuery(
                0,
                path.as_ptr(),
                query.as_ptr(),
                EvtQueryChannelPath | EvtQueryReverseDirection,
            )
        };
        if h == 0 {
            return Err(classify(last_error()));
        }
        Ok(Handle(h))
    }

    /// Message text for an event handle, through the provider's metadata;
    /// falls back to the raw event data when the provider has none.
    fn format_event(&self, event: EVT_HANDLE, provider: &str) -> String {
        let publisher = {
            let mut cache = self
                .publishers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !cache.contains_key(provider) {
                let opened = wide(provider).ok().and_then(|name| {
                    // SAFETY: NUL-terminated provider name; null log path and
                    // locale 0 mean "installed metadata, current locale".
                    let h = unsafe {
                        EvtOpenPublisherMetadata(0, name.as_ptr(), std::ptr::null(), 0, 0)
                    };
                    if h == 0 {
                        None
                    } else {
                        Some(Handle(h))
                    }
                });
                cache.insert(provider.to_string(), opened);
            }
            cache.get(provider).and_then(|h| h.as_ref().map(|h| h.0))
        };
        if let Some(publisher) = publisher {
            if let Some(text) = format_message(publisher, event) {
                return text;
            }
        }
        match render_xml(event) {
            Some(xml) => {
                let data = crate::xml_text::event_data_text(&xml);
                if data.is_empty() {
                    "The description for this event could not be found.".to_string()
                } else {
                    format!(
                        "The description for this event could not be found. Event data:\n{data}"
                    )
                }
            }
            None => "The description for this event could not be found.".to_string(),
        }
    }
}

fn format_message(publisher: EVT_HANDLE, event: EVT_HANDLE) -> Option<String> {
    let mut used: u32 = 0;
    // SAFETY: a zero-sized buffer is the documented way to ask for the size.
    let ok = unsafe {
        EvtFormatMessage(
            publisher,
            event,
            0,
            0,
            std::ptr::null(),
            EvtFormatMessageEvent,
            0,
            std::ptr::null_mut(),
            &mut used,
        )
    };
    if ok == 0 && last_error() != ERROR_INSUFFICIENT_BUFFER {
        return None;
    }
    if used == 0 {
        return None;
    }
    let mut buf: Vec<u16> = vec![0; used as usize];
    // SAFETY: the buffer is exactly as large as the API asked for.
    let ok = unsafe {
        EvtFormatMessage(
            publisher,
            event,
            0,
            0,
            std::ptr::null(),
            EvtFormatMessageEvent,
            buf.len() as u32,
            buf.as_mut_ptr(),
            &mut used,
        )
    };
    // Unresolved-insert errors (15029..15031) still fill the buffer with
    // usable text; anything else without text is a failure.
    if ok == 0 && !matches!(last_error(), 15029..=15031) {
        return None;
    }
    let text = from_wide(&buf);
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

fn render_xml(event: EVT_HANDLE) -> Option<String> {
    let mut used: u32 = 0;
    let mut count: u32 = 0;
    // SAFETY: size query with a null buffer.
    let ok = unsafe {
        EvtRender(
            0,
            event,
            EvtRenderEventXml,
            0,
            std::ptr::null_mut(),
            &mut used,
            &mut count,
        )
    };
    if ok == 0 && last_error() != ERROR_INSUFFICIENT_BUFFER {
        return None;
    }
    let mut buf: Vec<u16> = vec![0; (used as usize).div_ceil(2)];
    // SAFETY: buffer of `used` bytes.
    let ok = unsafe {
        EvtRender(
            0,
            event,
            EvtRenderEventXml,
            (buf.len() * 2) as u32,
            buf.as_mut_ptr().cast(),
            &mut used,
            &mut count,
        )
    };
    if ok == 0 {
        return None;
    }
    Some(from_wide(&buf))
}

/// Read the system properties of one event into a record.
fn render_record(ctx: EVT_HANDLE, event: EVT_HANDLE) -> Option<EventRecord> {
    let mut used: u32 = 0;
    let mut count: u32 = 0;
    // SAFETY: size query with a null buffer.
    let ok = unsafe {
        EvtRender(
            ctx,
            event,
            EvtRenderEventValues,
            0,
            std::ptr::null_mut(),
            &mut used,
            &mut count,
        )
    };
    if ok == 0 && last_error() != ERROR_INSUFFICIENT_BUFFER {
        return None;
    }
    // EVT_VARIANT is 16 bytes, 8-aligned; a Vec<u64> gives the alignment.
    let mut buf: Vec<u64> = vec![0; (used as usize).div_ceil(8)];
    // SAFETY: buffer of at least `used` bytes, suitably aligned.
    let ok = unsafe {
        EvtRender(
            ctx,
            event,
            EvtRenderEventValues,
            (buf.len() * 8) as u32,
            buf.as_mut_ptr().cast(),
            &mut used,
            &mut count,
        )
    };
    if ok == 0 {
        return None;
    }
    let values = buf.as_ptr().cast::<EVT_VARIANT>();
    let count = count as usize;
    // SAFETY: the API filled `count` variants at the start of the buffer;
    // `get` bounds-checks the index and reads the union member the `Type`
    // field names, and string pointers point into the same buffer.
    let get = |id: i32| -> Option<&EVT_VARIANT> {
        let i = id as usize;
        if i < count {
            Some(unsafe { &*values.add(i) })
        } else {
            None
        }
    };
    let string = |id: i32| -> String {
        match get(id) {
            Some(v) if v.Type == EvtVarTypeString as u32 => {
                // SAFETY: a String variant holds a NUL-terminated UTF-16 pointer
                // into the render buffer, which outlives this closure.
                unsafe {
                    let p = v.Anonymous.StringVal;
                    if p.is_null() {
                        return String::new();
                    }
                    let mut len = 0;
                    while *p.add(len) != 0 {
                        len += 1;
                    }
                    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
                }
            }
            _ => String::new(),
        }
    };
    let number = |id: i32| -> u64 {
        match get(id) {
            // SAFETY: the union member read matches the declared type.
            Some(v) => unsafe {
                match v.Type as i32 {
                    t if t == EvtVarTypeByte => u64::from(v.Anonymous.ByteVal),
                    t if t == EvtVarTypeUInt16 => u64::from(v.Anonymous.UInt16Val),
                    t if t == EvtVarTypeUInt32 => u64::from(v.Anonymous.UInt32Val),
                    t if t == EvtVarTypeUInt64 => v.Anonymous.UInt64Val,
                    t if t == EvtVarTypeFileTime => v.Anonymous.FileTimeVal,
                    _ => 0,
                }
            },
            None => 0,
        }
    };
    let filetime = number(EvtSystemTimeCreated);
    let task_no = number(EvtSystemTask);
    Some(EventRecord {
        record_id: number(EvtSystemEventRecordId),
        time: (filetime / 10_000_000).saturating_sub(FILETIME_UNIX_DIFF),
        level: Level::from_raw(number(EvtSystemLevel).min(255) as u8),
        provider: string(EvtSystemProviderName),
        event_id: (number(EvtSystemEventID) & 0xFFFF) as u32,
        channel: string(EvtSystemChannel),
        computer: string(EvtSystemComputer),
        task: if task_no == 0 {
            String::new()
        } else {
            format!("({task_no})")
        },
        message: None,
    })
}

impl EventSource for WinSource {
    fn channels(&self) -> Result<Vec<ChannelInfo>, SourceError> {
        // SAFETY: null session means the local computer.
        let en = unsafe { EvtOpenChannelEnum(0, 0) };
        if en == 0 {
            return Err(classify(last_error()));
        }
        let en = Handle(en);
        let mut names = Vec::new();
        let mut buf: Vec<u16> = vec![0; 512];
        loop {
            let mut used: u32 = 0;
            // SAFETY: buffer length is passed with the buffer.
            let ok =
                unsafe { EvtNextChannelPath(en.0, buf.len() as u32, buf.as_mut_ptr(), &mut used) };
            if ok != 0 {
                names.push(from_wide(&buf));
                continue;
            }
            match last_error() {
                ERROR_NO_MORE_ITEMS => break,
                ERROR_INSUFFICIENT_BUFFER => buf.resize(used as usize + 1, 0),
                e => return Err(classify(e)),
            }
        }
        names.sort_by_key(|n| n.to_lowercase());
        let classic = ["Application", "Security", "Setup", "System"];
        let mut out: Vec<ChannelInfo> = classic
            .iter()
            .filter(|c| names.iter().any(|n| n == *c))
            .map(|c| ChannelInfo {
                name: c.to_string(),
                record_count: self.record_count(c),
            })
            .collect();
        out.extend(
            names
                .into_iter()
                .filter(|n| !classic.contains(&n.as_str()))
                .map(|name| ChannelInfo {
                    name,
                    record_count: None,
                }),
        );
        Ok(out)
    }

    fn record_count(&self, channel: &str) -> Option<u64> {
        let path = wide(channel).ok()?;
        // SAFETY: NUL-terminated path.
        let log = unsafe { EvtOpenLog(0, path.as_ptr(), EvtOpenChannelPath) };
        if log == 0 {
            return None;
        }
        let log = Handle(log);
        let mut buf: Vec<u64> = vec![0; 4]; // room for one EVT_VARIANT
        let mut used: u32 = 0;
        // SAFETY: the buffer holds a whole EVT_VARIANT and is 8-aligned.
        let ok = unsafe {
            EvtGetLogInfo(
                log.0,
                EvtLogNumberOfLogRecords,
                (buf.len() * 8) as u32,
                buf.as_mut_ptr().cast(),
                &mut used,
            )
        };
        if ok == 0 {
            return None;
        }
        // SAFETY: the API filled a UInt64 variant.
        let v = unsafe { &*buf.as_ptr().cast::<EVT_VARIANT>() };
        if v.Type as i32 == EvtVarTypeUInt64 {
            Some(unsafe { v.Anonymous.UInt64Val })
        } else {
            None
        }
    }

    fn query(&self, channel: &str, filter: &Filter) -> Result<Box<dyn EventCursor>, SourceError> {
        let query = self.open_query(channel, &filter.to_xpath())?;
        let ctx = render_context()?;
        Ok(Box::new(WinCursor {
            query,
            ctx,
            exhausted: false,
        }))
    }

    fn message(&self, channel: &str, record_id: u64) -> Result<String, SourceError> {
        let query = self.open_query(channel, &format!("*[System[EventRecordID={record_id}]]"))?;
        let ctx = render_context()?;
        let mut handles: [EVT_HANDLE; 1] = [0];
        let mut returned: u32 = 0;
        // SAFETY: a one-element handle array with its length.
        let ok = unsafe {
            EvtNext(
                query.0,
                1,
                handles.as_mut_ptr(),
                NEXT_TIMEOUT_MS,
                0,
                &mut returned,
            )
        };
        if ok == 0 || returned == 0 {
            return Err(match last_error() {
                ERROR_NO_MORE_ITEMS => SourceError::NotFound,
                e => classify(e),
            });
        }
        let event = Handle(handles[0]);
        let provider = render_record(ctx.0, event.0)
            .map(|r| r.provider)
            .unwrap_or_default();
        Ok(self.format_event(event.0, &provider))
    }

    fn utc_offset_secs(&self) -> i64 {
        // SAFETY: zeroed struct is a valid out-parameter.
        let mut tz: windows_sys::Win32::System::Time::TIME_ZONE_INFORMATION =
            unsafe { std::mem::zeroed() };
        let kind = unsafe { GetTimeZoneInformation(&mut tz) };
        const TIME_ZONE_ID_DAYLIGHT: u32 = 2;
        let bias_minutes = i64::from(tz.Bias)
            + if kind == TIME_ZONE_ID_DAYLIGHT {
                i64::from(tz.DaylightBias)
            } else {
                i64::from(tz.StandardBias)
            };
        // Windows bias is UTC = local + bias, so the offset is the negation.
        -bias_minutes * 60
    }
}

struct WinCursor {
    query: Handle,
    ctx: Handle,
    exhausted: bool,
}

impl EventCursor for WinCursor {
    fn next_page(&mut self, max: usize) -> Result<Page, SourceError> {
        if self.exhausted {
            return Ok(Page {
                records: Vec::new(),
                exhausted: true,
            });
        }
        let want = max.clamp(1, MAX_BATCH);
        let mut handles: Vec<EVT_HANDLE> = vec![0; want];
        let mut returned: u32 = 0;
        // SAFETY: the handle array and its length are passed together.
        let ok = unsafe {
            EvtNext(
                self.query.0,
                want as u32,
                handles.as_mut_ptr(),
                NEXT_TIMEOUT_MS,
                0,
                &mut returned,
            )
        };
        if ok == 0 {
            return match last_error() {
                ERROR_NO_MORE_ITEMS => {
                    self.exhausted = true;
                    Ok(Page {
                        records: Vec::new(),
                        exhausted: true,
                    })
                }
                ERROR_TIMEOUT => Ok(Page::default()),
                e => Err(classify(e)),
            };
        }
        let mut records = Vec::with_capacity(returned as usize);
        for h in handles.iter().take(returned as usize) {
            let event = Handle(*h);
            if let Some(r) = render_record(self.ctx.0, event.0) {
                records.push(r);
            }
        }
        Ok(Page {
            records,
            exhausted: false,
        })
    }
}
