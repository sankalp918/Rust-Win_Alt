//! The worker threads, driven against the fixture source without a window.

use ev_app::worker::{self, LoadMsg, Loader, Messages, PAGE};
use ev_core::filter::Filter;
use ev_probe::fixture::FixtureSource;
use ev_probe::EventSource;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn source(n: u64) -> Arc<dyn EventSource> {
    Arc::new(FixtureSource::new(n))
}

fn recv_page(rx: &mpsc::Receiver<LoadMsg>, wait: Duration) -> Option<LoadMsg> {
    rx.recv_timeout(wait).ok()
}

#[test]
fn loader_delivers_the_first_page_then_pages_on_request_with_generations() {
    let (tx, rx) = mpsc::channel();
    let wakes = Arc::new(Mutex::new(0u32));
    let w = wakes.clone();
    let mut loader = Loader::new(source(1000), tx, move || *w.lock().unwrap() += 1);
    let g1 = loader.start("System", &Filter::default(), false);
    match recv_page(&rx, Duration::from_secs(5)) {
        Some(LoadMsg::Page { generation, page }) => {
            assert_eq!(generation, g1);
            assert_eq!(page.records.len(), PAGE);
            assert!(!page.exhausted);
        }
        other => panic!("expected a page, got {}", describe(other)),
    }
    // Nothing arrives until asked.
    assert!(recv_page(&rx, Duration::from_millis(300)).is_none());
    assert!(
        *wakes.lock().unwrap() >= 1,
        "the window is woken for each page (the wake follows the send)"
    );
    loader.request_more();
    assert!(matches!(
        recv_page(&rx, Duration::from_secs(5)),
        Some(LoadMsg::Page { generation, .. }) if generation == g1
    ));
    // A new query abandons the old one: its generation is higher and the
    // old thread's later pages carry the old tag.
    let g2 = loader.start("Application", &Filter::default(), false);
    assert!(g2 > g1);
    let mut saw_new = false;
    for _ in 0..3 {
        if let Some(LoadMsg::Page { generation, page }) = recv_page(&rx, Duration::from_secs(5)) {
            if generation == g2 {
                assert!(page.records.iter().all(|r| r.channel == "Application"));
                saw_new = true;
                break;
            }
        }
    }
    assert!(saw_new);
}

#[test]
fn loader_reports_errors_and_exhaustion() {
    let (tx, rx) = mpsc::channel();
    let mut loader = Loader::new(source(300), tx, || {});
    let g = loader.start("Security", &Filter::default(), false);
    match recv_page(&rx, Duration::from_secs(5)) {
        Some(LoadMsg::Error { generation, error }) => {
            assert_eq!(generation, g);
            assert_eq!(error, ev_probe::SourceError::AccessDenied);
        }
        other => panic!("expected an error, got {}", describe(other)),
    }
    let g = loader.start("System", &Filter::default(), false);
    let mut total = 0;
    let mut exhausted = false;
    for _ in 0..10 {
        match recv_page(&rx, Duration::from_secs(5)) {
            Some(LoadMsg::Page { generation, page }) if generation == g => {
                total += page.records.len();
                if page.exhausted {
                    exhausted = true;
                    break;
                }
                loader.request_more();
            }
            other => panic!("unexpected {}", describe(other)),
        }
    }
    assert!(exhausted);
    assert_eq!(total, 300);
}

#[test]
fn loader_searches_messages_when_asked() {
    let (tx, rx) = mpsc::channel();
    let mut loader = Loader::new(source(20_000), tx, || {});
    let filter = Filter {
        text: "unexpected shutdown".into(),
        ..Default::default()
    };
    let g = loader.start("System", &filter, true);
    let started = Instant::now();
    let mut hits = 0;
    while started.elapsed() < Duration::from_secs(10) {
        match recv_page(&rx, Duration::from_secs(5)) {
            Some(LoadMsg::Page { generation, page }) if generation == g => {
                hits += page.records.len();
                assert!(page.records.iter().all(|r| r
                    .message
                    .as_deref()
                    .is_some_and(|m| m.to_lowercase().contains("unexpected shutdown"))));
                if hits > 0 || page.exhausted {
                    break;
                }
                loader.request_more();
            }
            other => panic!("unexpected {}", describe(other)),
        }
    }
    assert!(hits > 0);
}

#[test]
fn messages_are_formatted_newest_request_first_without_duplicates() {
    let (tx, rx) = mpsc::channel();
    let mut m = Messages::new(source(1000), tx, || {});
    for id in 1..=5 {
        m.want("System", id);
        m.want("System", id); // duplicate request
    }
    let mut got = Vec::new();
    for _ in 0..5 {
        let msg = rx.recv_timeout(Duration::from_secs(5)).expect("message");
        assert!(!msg.text.is_empty());
        m.finished(&msg.channel, msg.record_id);
        got.push(msg.record_id);
    }
    assert!(
        rx.recv_timeout(Duration::from_millis(300)).is_err(),
        "no duplicates"
    );
    assert_eq!(got.len(), 5);
    m.want("System", 3);
    assert!(
        rx.recv_timeout(Duration::from_millis(300)).is_err(),
        "a finished record is not formatted again"
    );
    m.reset();
    m.want("System", 3);
    assert!(
        rx.recv_timeout(Duration::from_secs(5)).is_ok(),
        "after reset it is"
    );
}

#[test]
fn benchmark_measures_the_three_phases() {
    let rx = worker::run_bench(source(50_000), "System".into(), || {});
    let b = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("bench result");
    assert!(b.error.is_none(), "{:?}", b.error);
    assert!(
        b.bulk_events >= 10_000,
        "whole pages until 10 000: {}",
        b.bulk_events
    );
    assert_eq!(b.messages, 100);
    let report = b.report();
    assert!(report.contains("First page"));
    assert!(report.contains(&format!("Loaded {} events", b.bulk_events)));
    let denied = worker::run_bench(source(10), "Security".into(), || {})
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert!(denied.error.is_some());
}

fn describe(m: Option<LoadMsg>) -> String {
    match m {
        None => "nothing".into(),
        Some(LoadMsg::Page { generation, page }) => {
            format!("page gen {generation} with {} records", page.records.len())
        }
        Some(LoadMsg::Error { generation, error }) => format!("error gen {generation}: {error}"),
    }
}
