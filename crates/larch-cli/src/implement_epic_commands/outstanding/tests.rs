use super::{PREFIX, Started, settle};
use larch_core::implement_epic::cost::cli::{USAGE_FILE, USAGE_HEADER};
use std::fs;

fn row(status: &str, tokens: &str) -> String {
    let at = "2026-01-01T00:00:00Z";
    format!("s1\treview\t1\tcodex\t1\tm\t{tokens}\t0\t0\t0\t0\t9\t{at}\t{at}\t{status}\t0\tmetered")
}

/// #9794: wherever an append was cut short, a later look completes the row
/// once; what another call wrote stays; and a call withdrawn leaves nothing.
#[test]
fn a_row_cut_short_anywhere_is_completed_once() {
    let scratch = tempfile::tempdir().expect("scratch");
    let dir = scratch.path();
    let (usage, record) = (dir.join(USAGE_FILE), dir.join(format!("{PREFIX}9-1-1")));
    let before = format!("{USAGE_HEADER}\n{}\n", row("ok", "5"));
    let line = format!("{}\n", row("ok", "7"));
    let whole = format!("{before}{line}");
    let kept = format!("at {}\n{line}", before.len());
    for cut in 0..=line.len() {
        fs::write(&usage, format!("{before}{}", &line[..cut])).expect("usage");
        fs::write(&record, &kept).expect("record");
        for _ in 0..2 {
            assert_eq!(settle(dir).unsettled, [] as [String; 0]);
            assert_eq!(fs::read_to_string(&usage).expect("usage"), whole, "{cut}");
        }
        assert!(!record.exists());
    }
    // Another writer's row is at the place: this one goes after it.
    let other = format!("{before}{}\n", row("late", "8"));
    fs::write(&usage, &other).expect("usage");
    fs::write(&record, &kept).expect("record");
    assert_eq!(settle(dir).unsettled, [] as [String; 0]);
    assert_eq!(
        fs::read_to_string(&usage).expect("usage"),
        format!("{other}{line}")
    );

    let started = Started::begin(dir, &row("lost", "≥0")).expect("started");
    assert_eq!(settle(dir).under_way, ["cli:s1:review:1:codex:1:lost"]);
    started.withdraw();
    let left = settle(dir);
    assert!(left.under_way.is_empty() && left.unsettled.is_empty());
    fs::write(&record, "at x\n").expect("record");
    assert_eq!(settle(dir).unsettled.len(), 1);
    assert!(Started::begin(&dir.join("none"), "x").is_err());
}
