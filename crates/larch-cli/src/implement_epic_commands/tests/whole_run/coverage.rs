//! Rule 11, the coverage gate: every `implement-epic` verb the v2 briefs
//! name is called by some scenario, so a brief can't name a path no whole
//! run takes.
use super::{
    admission::admission,
    harness::{Harness, plugin_root},
    review_calls::review_calls,
};
use larch_core::implement_epic::{brief::verbs_named, forge::ForgeKind};
use std::{collections::BTreeSet, fs};

/// A scenario: its name and its script on one forge.
type Scenario = (&'static str, fn(ForgeKind) -> Harness);

/// Every scenario the gate counts.
const SCENARIOS: &[Scenario] = &[("admission", admission), ("review calls", review_calls)];

/// The verbs the v2 briefs name that no scenario calls yet, each owed by a
/// scenario still to be written (#9210). The gate fails when a verb outside
/// this list goes uncalled and when a verb in it is called, so the list only
/// shrinks; the gate is whole once it is empty.
const NOT_YET_CALLED: &[&str] = &[
    "add",
    "await-file",
    "check-worker",
    "checkpoint",
    "chore",
    "ci-wait",
    "clean",
    "context",
    "continuation",
    "continuation-read",
    "deadline",
    "decide",
    "draft",
    "finish",
    "fixer-check",
    "found",
    "land",
    "land-record",
    "log",
    "loop-answer",
    "loop-grant",
    "loop-hold",
    "merge-target",
    "move",
    "next",
    "panel",
    "post-merge",
    "record",
    "reformat-check",
    "reformat-do",
    "reformat-record",
    "reopen",
    "reports",
    "round",
    "round-fetch",
    "round-post",
    "round-review",
    "rule",
    "set",
    "show",
    "skill-record",
    "split",
    "split-start",
    "stop-jobs",
    "tripwire",
    "wait",
    "waiting-add",
    "waiting-check",
    "waiting-settle",
    "waiting-show",
    "watch",
    "work-round",
];

/// The verbs the shipped v2 briefs name.
fn named() -> BTreeSet<String> {
    let dir = plugin_root().join("skills/implement-epic/references/v2");
    let mut verbs = BTreeSet::new();
    for entry in fs::read_dir(&dir).expect("v2 briefs") {
        let path = entry.expect("entry").path();
        if path.extension().is_some_and(|extension| extension == "md") {
            verbs.extend(verbs_named(&fs::read_to_string(&path).expect("brief")));
        }
    }
    verbs
}

/// The verbs `scenarios` call, each run on the fake GitHub forge.
fn called(scenarios: &[Scenario]) -> BTreeSet<String> {
    let mut verbs = BTreeSet::new();
    for (_, scenario) in scenarios {
        verbs.extend(scenario(ForgeKind::GitHub).verbs());
    }
    verbs
}

/// The gate: every named verb called, but for those still `pending`, and
/// none of those called.
fn gate(
    named: &BTreeSet<String>,
    called: &BTreeSet<String>,
    pending: &[&str],
) -> Result<(), String> {
    let uncalled: Vec<&String> = named
        .iter()
        .filter(|verb| !called.contains(*verb) && !pending.contains(&verb.as_str()))
        .collect();
    let now_called: Vec<&&str> = pending
        .iter()
        .filter(|verb| called.contains(**verb))
        .collect();
    let gone: Vec<&&str> = pending
        .iter()
        .filter(|verb| !named.contains(**verb))
        .collect();
    if uncalled.is_empty() && now_called.is_empty() && gone.is_empty() {
        return Ok(());
    }
    Err(format!(
        "named by a v2 brief but called by no scenario: {uncalled:?}; called now, so off the pending list: {now_called:?}; pending but named by no brief: {gone:?}"
    ))
}

#[test]
fn every_verb_a_v2_brief_names_is_called_by_a_scenario() {
    let named = named();
    assert!(named.len() > 50, "{named:?}");
    assert_eq!(gate(&named, &called(SCENARIOS), NOT_YET_CALLED), Ok(()));
}

#[test]
fn the_gate_fails_when_a_scenario_is_removed() {
    let named = named();
    for (index, (name, _)) in SCENARIOS.iter().enumerate() {
        let mut fewer = SCENARIOS.to_vec();
        fewer.remove(index);
        let without = called(&fewer);
        let only_here: Vec<String> = called(&SCENARIOS[index..=index])
            .into_iter()
            .filter(|verb| {
                named.contains(verb)
                    && !without.contains(verb)
                    && !NOT_YET_CALLED.contains(&verb.as_str())
            })
            .collect();
        if !only_here.is_empty() {
            let failed = gate(&named, &without, NOT_YET_CALLED).expect_err(name);
            for verb in only_here {
                assert!(failed.contains(&format!("\"{verb}\"")), "{name}: {failed}");
            }
        }
    }
    let failed = gate(&named, &BTreeSet::new(), NOT_YET_CALLED).expect_err("no scenario");
    assert!(failed.contains("\"loop-start\""), "{failed}");
}
