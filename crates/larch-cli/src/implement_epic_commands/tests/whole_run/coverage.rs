//! Rule 11, the coverage gate: every `implement-epic` verb the v2 briefs
//! name is called by some scenario, so a brief can't name a path no whole
//! run takes.
use super::{
    admission::admission,
    body_cap::body_cap,
    children::children,
    harness::{Harness, plugin_root},
    migrated::{finished, live},
    plan_to_done::plan_to_done,
    protocol_one::protocol_one,
    review_calls::review_calls,
    scenario_a::scenario_a,
    scenario_b::scenario_b,
    scenario_c::scenario_c,
    scenario_d::scenario_d,
    scenario_e::scenario_e,
    scenario_f::scenario_f,
    scenario_g::scenario_g,
    scenario_h::scenario_h,
    switch::across_the_switch,
};
use larch_core::implement_epic::{brief::verbs_named, forge::ForgeKind};
use std::{
    collections::BTreeSet,
    fs,
    panic::{self, AssertUnwindSafe},
    sync::{LazyLock, OnceLock},
    thread,
    time::{Duration, Instant},
};

/// A scenario: its name and its script on one forge.
type Scenario = (&'static str, fn(ForgeKind) -> Harness);

/// Every scenario the gate counts.
const SCENARIOS: &[Scenario] = &[
    ("admission", admission),
    ("review calls", review_calls),
    ("plan to done", plan_to_done),
    ("a. plan to done", scenario_a),
    ("a. under protocol 1", protocol_one),
    ("b. review paths", scenario_b),
    ("c. a conflict round", scenario_c),
    ("d. a lift by each authorization", scenario_d),
    ("e. a split", scenario_e),
    ("f. a limited run", scenario_f),
    ("g. owners in trouble", scenario_g),
    ("h. work outside steps", scenario_h),
    ("child issues", children),
    ("6. the body cap's worst case", body_cap),
    ("7. the finished v58 epic", finished),
    ("7. the live v58 epic", live),
    ("8. across the switch", across_the_switch),
];

/// The verbs the v2 briefs name that no scenario calls yet, each owed by a
/// scenario still to be written (#9210). The gate fails when a verb outside
/// this list goes uncalled and when a verb in it is called, so the list only
/// shrinks; the gate is whole once it is empty.
const NOT_YET_CALLED: &[&str] = &[];

/// The verbs the shipped v2 briefs and the loop driver's text, `SKILL.md`
/// since the switch (#9211), name.
fn named() -> BTreeSet<String> {
    let skill = plugin_root().join("skills/implement-epic");
    let dir = skill.join("references/v2");
    let mut verbs = BTreeSet::new();
    verbs.extend(verbs_named(
        &fs::read_to_string(skill.join("SKILL.md")).expect("SKILL.md"),
    ));
    for entry in fs::read_dir(&dir).expect("v2 briefs") {
        let path = entry.expect("entry").path();
        if path.extension().is_some_and(|extension| extension == "md") {
            verbs.extend(verbs_named(&fs::read_to_string(&path).expect("brief")));
        }
    }
    verbs
}

/// The longest the gate may wait for one run of every scenario on the fake
/// GitHub forge, the scenarios run side by side, as the suite's tests run,
/// and the longest a scenario's own test may wait for its two runs, one on
/// each fake forge. Every whole-run test is one of these, so acceptance
/// 5's five minutes hold with room.
const ONE_RUN_BUDGET: Duration = Duration::from_secs(100);

/// One scenario's run on one forge: the verbs it called, or why it failed.
type Ran = Result<BTreeSet<String>, String>;

/// The run of scenario `index` on `kind`, made once in this process and
/// shared by its own test and the gate, so under `cargo test` the gate adds
/// no run of its own.
fn ran(index: usize, kind: ForgeKind) -> &'static Ran {
    static RUNS: LazyLock<Vec<[OnceLock<Ran>; 2]>> =
        LazyLock::new(|| SCENARIOS.iter().map(|_| Default::default()).collect());
    let slot = match kind {
        ForgeKind::GitHub => 0,
        ForgeKind::GitLab => 1,
    };
    RUNS[index][slot].get_or_init(|| {
        let (_, scenario) = SCENARIOS[index];
        panic::catch_unwind(AssertUnwindSafe(|| scenario(kind).verbs()))
            .map(|verbs| verbs.into_iter().collect())
            .map_err(|payload| {
                payload
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| {
                        payload
                            .downcast_ref::<&str>()
                            .map(|text| (*text).to_owned())
                    })
                    .unwrap_or_default()
            })
    })
}

/// Every scenario on the fake GitHub forge, each on a thread of its own.
fn run_on_github() {
    thread::scope(|scope| {
        for index in 0..SCENARIOS.len() {
            scope.spawn(move || ran(index, ForgeKind::GitHub));
        }
    });
}

/// The verbs scenario `index` called on the fake GitHub forge.
fn on_github(index: usize) -> &'static BTreeSet<String> {
    let (name, _) = SCENARIOS[index];
    ran(index, ForgeKind::GitHub)
        .as_ref()
        .unwrap_or_else(|why| panic!("{name} failed on GitHub: {why}"))
}

/// A scenario's test: the scenario `name` passes on the fake GitHub forge
/// and on the fake GitLab forge, the two runs side by side.
pub fn passes(name: &str) {
    let index = SCENARIOS
        .iter()
        .position(|(listed, _)| *listed == name)
        .unwrap_or_else(|| panic!("no scenario `{name}`"));
    let kinds = [ForgeKind::GitHub, ForgeKind::GitLab];
    let started = Instant::now();
    thread::scope(|scope| {
        for kind in kinds {
            scope.spawn(move || ran(index, kind));
        }
    });
    let took = started.elapsed();
    assert!(
        took < ONE_RUN_BUDGET,
        "{name} took {took:?} on both forges, over {ONE_RUN_BUDGET:?}"
    );
    for kind in kinds {
        if let Err(why) = ran(index, kind) {
            panic!("{name} failed on {kind:?}: {why}");
        }
    }
}

/// The verbs the scenarios at `indices` call.
fn called(indices: impl Iterator<Item = usize>) -> BTreeSet<String> {
    indices
        .flat_map(|index| on_github(index).iter().cloned())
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

#[cfg(test)]
mod tests {
    use super::{
        NOT_YET_CALLED, ONE_RUN_BUDGET, SCENARIOS, called, gate, named, on_github, run_on_github,
    };
    use std::{collections::BTreeSet, time::Instant};

    /// Rule 11 and acceptances 4 and 5 in one test, so CI's
    /// process-per-test runner runs the scenarios for the gate once: the
    /// gate passes in time, and fails when any one scenario is removed.
    #[test]
    fn every_verb_a_v2_brief_names_is_called_by_a_scenario() {
        let named = named();
        assert!(named.len() > 50, "{named:?}");
        let started = Instant::now();
        run_on_github();
        let all = called(0..SCENARIOS.len());
        let took = started.elapsed();
        assert!(
            took < ONE_RUN_BUDGET,
            "one run of every scenario took {took:?}, over {ONE_RUN_BUDGET:?}"
        );
        assert_eq!(gate(&named, &all, NOT_YET_CALLED), Ok(()));
        for (index, (name, _)) in SCENARIOS.iter().enumerate() {
            let without = called((0..SCENARIOS.len()).filter(|other| *other != index));
            let only_here: Vec<&String> = on_github(index)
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
}
