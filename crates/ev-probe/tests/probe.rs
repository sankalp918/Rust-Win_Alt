//! Tests for the event sources: the fixture everywhere, the live log on Windows.

use ev_core::filter::{parse_event_ids, Filter, LevelSet};
use ev_core::model::Level;
use ev_probe::fixture::FixtureSource;
use ev_probe::xml_text::event_data_text;
use ev_probe::{EventSource, FilteredCursor, Page, SourceError};
use std::sync::Arc;
use std::time::Instant;

#[test]
fn fixture_pages_newest_first_until_exhausted() {
    let src = FixtureSource::new(1000);
    let channels = src.channels().unwrap();
    assert!(channels.iter().any(|c| c.name == "System"));
    assert_eq!(src.record_count("System"), Some(1000));
    let mut cur = src.query("System", &Filter::default()).unwrap();
    let Page { records, exhausted } = cur.next_page(300).unwrap();
    assert_eq!(records.len(), 300);
    assert!(!exhausted);
    assert!(
        records.windows(2).all(|w| w[0].record_id > w[1].record_id),
        "newest first"
    );
    assert!(records.windows(2).all(|w| w[0].time >= w[1].time));
    let mut total = 300;
    loop {
        let p = cur.next_page(300).unwrap();
        total += p.records.len();
        if p.exhausted {
            break;
        }
    }
    assert_eq!(total, 1000);
    assert!(cur.next_page(10).unwrap().exhausted, "stays exhausted");
}

#[test]
fn fixture_honours_the_filter_and_formats_messages() {
    let src = FixtureSource::new(5000);
    let filter = Filter {
        levels: LevelSet::only(&[Level::Error, Level::Critical]),
        event_ids: parse_event_ids("-41").unwrap(),
        ..Default::default()
    };
    let mut cur = src.query("System", &filter).unwrap();
    let page = cur.next_page(200).unwrap();
    assert!(!page.records.is_empty());
    assert!(page
        .records
        .iter()
        .all(|r| matches!(r.level, Level::Error | Level::Critical) && r.event_id != 41));
    let first = &page.records[0];
    let msg = src.message("System", first.record_id).unwrap();
    assert!(!msg.is_empty());
    assert_eq!(
        src.message("System", 10_000_000).unwrap_err(),
        SourceError::NotFound
    );
    assert_eq!(
        src.query("Nope", &Filter::default()).err(),
        Some(SourceError::NotFound)
    );
    assert_eq!(
        src.query("Security", &Filter::default()).err(),
        Some(SourceError::AccessDenied),
        "the fixture models the Security log needing administrator"
    );
}

#[test]
fn filtered_cursor_searches_messages_with_a_bounded_scan() {
    let src: Arc<dyn EventSource> = Arc::new(FixtureSource::new(20_000));
    let filter = Filter {
        text: "unexpected shutdown".to_string(),
        ..Default::default()
    };
    assert!(filter.needs_client_side());
    let inner = src.query("System", &filter).unwrap();
    let mut cur = FilteredCursor::new(inner, src.clone(), "System", filter.clone(), true);
    let started = Instant::now();
    let page = cur.next_page(50).unwrap();
    assert!(
        !page.records.is_empty(),
        "the fixture contains matching messages"
    );
    assert!(page.records.iter().all(|r| {
        r.message
            .as_deref()
            .is_some_and(|m| m.to_lowercase().contains("unexpected shutdown"))
    }));
    assert!(started.elapsed().as_secs() < 5);
    // Without message search, only field hits count and the cursor must
    // still terminate: no match on fields means pages come back empty but
    // the scan is bounded per call.
    let inner = src.query("System", &filter).unwrap();
    let mut fields_only = FilteredCursor::new(inner, src.clone(), "System", filter, false);
    let mut calls = 0;
    loop {
        let p = fields_only.next_page(50).unwrap();
        calls += 1;
        assert!(
            p.records.is_empty(),
            "no field matches 'unexpected shutdown'"
        );
        if p.exhausted {
            break;
        }
        assert!(calls < 1000, "each call must make progress");
    }
}

#[test]
fn event_data_is_extracted_as_plain_text() {
    let xml = r#"<Event xmlns="http://schemas.microsoft.com/win/2004/08/events/event"><System><Provider Name="X"/><EventID>7</EventID></System><EventData><Data Name="Device">\Device\Harddisk0 &amp; friends</Data><Data Name="Count">3</Data><Data>loose &lt;b&gt;value&lt;/b&gt;</Data><Binary>00FF</Binary></EventData></Event>"#;
    let text = event_data_text(xml);
    assert_eq!(
        text,
        "Device: \\Device\\Harddisk0 & friends\nCount: 3\nloose <b>value</b>\nBinary: 00FF"
    );
    let user = r#"<Event><System/><UserData><Foo xmlns="u"><Name>svc</Name><State>stopped</State></Foo></UserData></Event>"#;
    assert_eq!(event_data_text(user), "Name: svc\nState: stopped");
    assert_eq!(event_data_text("<Event><System/></Event>"), "");
    assert_eq!(event_data_text("not xml at all"), "");
}

#[cfg(windows)]
mod live {
    use super::*;

    #[test]
    fn system_log_first_page_is_fast_and_populated() {
        let src = ev_probe::default_source();
        let channels = src.channels().unwrap();
        assert!(channels.iter().any(|c| c.name == "System"), "{channels:?}");
        let started = Instant::now();
        let mut cur = src.query("System", &Filter::default()).unwrap();
        let page = cur.next_page(256).unwrap();
        let first_page = started.elapsed();
        assert!(!page.records.is_empty());
        assert!(
            first_page.as_millis() < 2000,
            "first page took {first_page:?}"
        );
        let r = &page.records[0];
        assert!(!r.provider.is_empty());
        assert_eq!(r.channel, "System");
        assert!(r.time > 1_262_304_000, "time is after 2010: {}", r.time);
        let msg = src.message("System", r.record_id).unwrap();
        assert!(!msg.trim().is_empty());
        assert!(src.record_count("System").is_some());
        assert!(src.utc_offset_secs().abs() <= 14 * 3600);
    }

    #[test]
    fn errors_are_classified() {
        let src = ev_probe::default_source();
        assert_eq!(
            src.query("No-Such-Channel-Here", &Filter::default()).err(),
            Some(SourceError::NotFound)
        );
        match src.query("Security", &Filter::default()) {
            Ok(_) => {} // running elevated
            Err(SourceError::AccessDenied) => {}
            Err(e) => panic!("unexpected {e:?}"),
        }
    }
}
