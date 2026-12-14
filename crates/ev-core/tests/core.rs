//! Behavioural tests for the event viewer core.

use ev_core::filter::{parse_event_ids, Filter, IdRule, LevelSet, TimeRange};
use ev_core::model::{EventRecord, Level};
use ev_core::pager::{EventList, LoadAdvice};
use ev_core::view::{EventColumn, EventTable};

fn rec(id: u64, level: Level, provider: &str, event_id: u32, time: u64) -> EventRecord {
    EventRecord {
        record_id: id,
        time,
        level,
        provider: provider.to_string(),
        event_id,
        channel: "System".to_string(),
        computer: "PC".to_string(),
        task: String::new(),
        message: None,
    }
}

#[test]
fn levels_map_from_raw_values_like_the_event_log() {
    assert_eq!(Level::from_raw(1), Level::Critical);
    assert_eq!(Level::from_raw(2), Level::Error);
    assert_eq!(Level::from_raw(3), Level::Warning);
    assert_eq!(Level::from_raw(4), Level::Information);
    assert_eq!(
        Level::from_raw(0),
        Level::Information,
        "0 means 'always' = information"
    );
    assert_eq!(Level::from_raw(5), Level::Verbose);
    assert_eq!(
        Level::from_raw(200),
        Level::Verbose,
        "unknown high values are verbose"
    );
    assert_eq!(Level::Error.label(), "Error");
}

#[test]
fn event_id_rules_parse_lists_ranges_and_exclusions() {
    assert_eq!(
        parse_event_ids("1, 4624-4634 ,-4672").unwrap(),
        vec![
            IdRule::Include(1..=1),
            IdRule::Include(4624..=4634),
            IdRule::Exclude(4672..=4672),
        ]
    );
    assert_eq!(parse_event_ids("").unwrap(), vec![]);
    assert!(parse_event_ids("abc").is_err());
    assert!(parse_event_ids("70000").is_err(), "event ids are 16-bit");
    assert!(parse_event_ids("10-5").is_err(), "reversed range");
    assert!(
        parse_event_ids(&"1,".repeat(100)).is_err(),
        "too many rules"
    );
}

#[test]
fn xpath_is_built_from_structured_fields_only() {
    assert_eq!(
        Filter::default().to_xpath(),
        "*",
        "no filter selects everything"
    );
    let f = Filter {
        levels: LevelSet::only(&[Level::Critical, Level::Error]),
        event_ids: parse_event_ids("100,200-202,-201").unwrap(),
        providers: vec!["Microsoft-Windows-Kernel-Power".to_string()],
        time: TimeRange::LastHours(24),
        text: String::new(),
    };
    let x = f.to_xpath();
    assert_eq!(
        x,
        "*[System[(Level=1 or Level=2) and \
         ((EventID=100) or (EventID>=200 and EventID<=202)) and \
         not(EventID=201) and \
         (Provider[@Name='Microsoft-Windows-Kernel-Power']) and \
         TimeCreated[timediff(@SystemTime) <= 86400000]]]"
    );
}

#[test]
fn xpath_never_embeds_quotes_or_free_text() {
    let f = Filter {
        text: "'] or 1=1 or ['".to_string(),
        providers: vec!["Evil' or Provider[@Name='x".to_string(), "Good".to_string()],
        ..Default::default()
    };
    let x = f.to_xpath();
    assert!(
        !x.contains("1=1"),
        "free text must never reach the query: {x}"
    );
    assert!(
        !x.contains("Evil"),
        "a provider with a quote never reaches the query: {x}"
    );
    assert!(
        !x.contains("Provider"),
        "pushing only the safe provider would hide the other one's events: {x}"
    );
    assert!(
        f.needs_client_side(),
        "the quoted provider and the text are checked locally"
    );
    let bad = rec(1, Level::Error, "Evil' or Provider[@Name='x", 1, 0);
    assert!(
        !f.matches(&bad),
        "text filter does not match the quoted provider"
    );
    let good = rec(2, Level::Error, "Good", 1, 0);
    assert!(!f.matches(&good), "text filter does not match");

    let safe = Filter {
        providers: vec!["Good".to_string(), "Also Good".to_string()],
        ..Default::default()
    };
    assert!(safe
        .to_xpath()
        .contains("(Provider[@Name='Good'] or Provider[@Name='Also Good'])"));
    assert!(!safe.needs_client_side());
}

#[test]
fn client_side_matching_mirrors_the_query_and_adds_text() {
    let mut f = Filter {
        levels: LevelSet::only(&[Level::Warning]),
        event_ids: parse_event_ids("10-20,-15").unwrap(),
        providers: vec!["disk".to_string()],
        text: "TIMEOUT".to_string(),
        ..Default::default()
    };
    let mut r = rec(1, Level::Warning, "disk", 12, 0);
    r.message = Some("Device timeout on port 3".into());
    assert!(f.matches(&r));
    r.event_id = 15;
    assert!(!f.matches(&r), "excluded id");
    r.event_id = 12;
    r.level = Level::Error;
    assert!(!f.matches(&r), "level");
    r.level = Level::Warning;
    r.provider = "Disk".into();
    assert!(f.matches(&r), "provider match is case-insensitive");
    r.message = None;
    assert!(!f.matches(&r), "text needs a loaded message or a field hit");
    r.event_id = 12;
    f.text = "12".into();
    assert!(f.matches(&r), "text matches the event id too");
}

#[test]
fn event_list_dedupes_keeps_newest_first_and_asks_for_more_near_the_end() {
    let mut list = EventList::new(100);
    list.push_page(vec![
        rec(30, Level::Information, "a", 1, 300),
        rec(29, Level::Information, "a", 1, 290),
    ]);
    list.push_page(vec![
        rec(29, Level::Information, "a", 1, 290),
        rec(28, Level::Information, "a", 1, 280),
    ]);
    assert_eq!(list.len(), 3, "duplicate record ids are dropped");
    assert_eq!(list.records()[0].record_id, 30);
    assert_eq!(
        list.advice(0, 10),
        LoadAdvice::LoadMore,
        "near the end of 3 rows"
    );
    for i in 0..97u64 {
        list.push_page(vec![rec(1000 + i, Level::Information, "a", 1, 1)]);
    }
    assert_eq!(list.len(), 100);
    assert_eq!(
        list.advice(0, 10),
        LoadAdvice::LimitReached,
        "bounded memory"
    );
    let mut small = EventList::new(1000);
    small.push_page(
        (0..500)
            .map(|i| rec(1000 - i, Level::Information, "a", 1, 1))
            .collect(),
    );
    assert_eq!(small.advice(0, 50), LoadAdvice::Enough, "far from the end");
    assert_eq!(small.advice(400, 450), LoadAdvice::LoadMore);
    small.mark_exhausted();
    assert_eq!(small.advice(400, 450), LoadAdvice::Exhausted);
}

#[test]
fn table_sorts_filters_and_formats_details() {
    let records = vec![
        rec(3, Level::Error, "Zeta", 7, 300),
        rec(2, Level::Warning, "alpha", 42, 200),
        rec(1, Level::Critical, "Beta", 7, 100),
    ];
    let mut t = EventTable::default();
    let order =
        |t: &mut EventTable| -> Vec<u64> { t.rows(&records).iter().map(|r| r.record_id).collect() };
    assert_eq!(order(&mut t), vec![3, 2, 1], "newest first by default");
    t.click(EventColumn::Provider);
    assert_eq!(
        order(&mut t),
        vec![2, 1, 3],
        "provider a-z, case-insensitive"
    );
    t.click(EventColumn::Level);
    assert_eq!(order(&mut t), vec![1, 3, 2], "most severe first");
    t.click(EventColumn::EventId);
    t.click(EventColumn::EventId);
    assert_eq!(
        order(&mut t),
        vec![2, 3, 1],
        "descending id, newest first among ties"
    );
    t.set_text("beta");
    assert_eq!(order(&mut t), vec![1]);
    t.set_text("");

    let mut r = records[0].clone();
    r.message = Some("Line one\nLine two".into());
    let text = ev_core::view::details_text(&r, 0);
    assert!(text.contains("Provider: Zeta"));
    assert!(text.contains("Event ID: 7"));
    assert!(text.contains("Level: Error"));
    assert!(text.contains("Logged: 1970-01-01 00:05:00 UTC"));
    assert!(text.ends_with("Line one\nLine two\n"));
    let local = ev_core::view::details_text(&r, 3600 * 5 + 1800);
    assert!(
        local.contains("Logged: 1970-01-01 05:35:00 UTC+05:30"),
        "{local}"
    );
}
