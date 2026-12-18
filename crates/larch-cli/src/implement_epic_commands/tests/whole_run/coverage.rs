//! Rule 11, the coverage gate: every `implement-epic` verb the v2 briefs
//! name is called by some scenario, so a brief can't name a path no whole
//! run takes.
use super::{
    admission::admission,
    drained::drained,
    harness::{Harness, plugin_root},
    plan_to_done::{plan_to_done, two_repositories},
    review_calls::review_calls,
};
use larch_core::implement_epic::{brief::verbs_named, forge::ForgeKind};
use std::{
    collections::BTreeSet,
    fs,
    sync::OnceLock,
    time::{Duration, Instant},
};

/// A scenario: its name and its script on one forge.
type Scenario = (&'static str, fn(ForgeKind) -> Harness);

/// Every scenario the gate counts.
const SCENARIOS: &[Scenario] = &[
    ("admission", admission),
    ("review calls", review_calls),
    ("plan to done", plan_to_done),
    ("two repositories", two_repositories),
    ("drained", drained),
];

/// The verbs the v2 briefs name that no scenario calls yet, each owed by a
/// scenario still to be written (#9210). The gate fails when a verb outside
/// this list goes uncalled and when a verb in it is called, so the list only
/// shrinks; the gate is whole once it is empty.
const NOT_YET_CALLED: &[&str] = &[
    "add",
    "await-file",
    "chore",
    "decide",
    "draft",
    "fixer-check",
    "found",
    "land-record",
    "loop-answer",
    "loop-grant",
    "loop-hold",
    "merge-target",
    "move",
    "reformat-check",
    "reformat-do",
    "reformat-record",
    "reopen",
    "reports",
    "round",
    "round-fetch",
    "rule",
    "set",
    "show",
    "skill-record",
    "split",
    "split-start",
    "tripwire",
    "wait",
    "waiting-add",
    "waiting-settle",
    "waiting-show",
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

/// The longest one run of every scenario on one forge may take. The suite
/// runs each scenario three times (once per forge, once here), so even run
/// one after another it stays under acceptance 5's five minutes.
const ONE_RUN_BUDGET: Duration = Duration::from_secs(100);

/// One run of `SCENARIOS` on the fake GitHub forge, shared by both gate
/// tests, so a new scenario adds one run, not one per test or per removal:
/// the verbs each scenario calls, in its order, and the run's wall time.
fn one_run() -> &'static (Vec<BTreeSet<String>>, Duration) {
    static RUN: OnceLock<(Vec<BTreeSet<String>>, Duration)> = OnceLock::new();
    RUN.get_or_init(|| {
        let started = Instant::now();
        let per = SCENARIOS
            .iter()
            .map(|(_, scenario)| scenario(ForgeKind::GitHub).verbs().into_iter().collect())
            .collect();
        (per, started.elapsed())
    })
}

/// The verbs the scenarios at `indices` call.
fn called(indices: impl Iterator<Item = usize>) -> BTreeSet<String> {
    let (per, _) = one_run();
    indices
        .flat_map(|index| per[index].iter().cloned())
        .collect()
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
    let (_, took) = one_run();
    assert!(
        *took < ONE_RUN_BUDGET,
        "one run of every scenario took {took:?}, over {ONE_RUN_BUDGET:?}"
    );
    assert_eq!(
        gate(&named, &called(0..SCENARIOS.len()), NOT_YET_CALLED),
        Ok(())
    );
}

#[test]
fn the_gate_fails_when_a_scenario_is_removed() {
    let named = named();
    for (index, (name, _)) in SCENARIOS.iter().enumerate() {
        let without = called((0..SCENARIOS.len()).filter(|other| *other != index));
        let only_here: Vec<&String> = one_run().0[index]
            .iter()
            .filter(|verb| {
                named.contains(*verb)
                    && !without.contains(*verb)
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
