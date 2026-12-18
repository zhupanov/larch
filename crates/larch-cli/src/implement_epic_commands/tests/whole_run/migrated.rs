//! Rule 7, version-58 epics migrated and resumed (#9210), on both fake
//! forges. The finished version-58 fixture is checked by migration alone
//! (decision #9401): its records are read and migrated, and the result is a
//! valid protocol-2 state that reads `done`. No loop is started for it:
//! `loop-start` refuses its closed epic, before and after.
use super::{
    super::{
        migration::migration_tests::histories,
        v58_fixtures::v58_fixture_tests::{fixture_dir, load_into},
    },
    harness::Harness,
};
use crate::implement_epic_commands::migrating::set_test_histories;
use larch_core::implement_epic::{
    blocks,
    forge::ForgeKind,
    scheduler::{Inputs, next},
    table::StepState,
};
use std::collections::BTreeMap;

/// `loop-start` on the closed epic: refused, and no loop is started.
fn refused(harness: &Harness) {
    let why = harness.loop_start(None).expect_err("a closed epic");
    assert!(why.contains("is closed"), "{why}");
}

/// The finished fixture on one forge; the harness, for the coverage gate.
pub fn finished(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    load_into(&harness.world, kind, &fixture_dir(kind, "finished"));
    refused(&harness);
    let scratch = harness.scratch();
    std::fs::create_dir_all(&scratch).expect("scratch");
    set_test_histories(Some(histories(kind)));
    let printed = harness.ok(&[
        "migrate",
        "--scratch",
        &scratch.display().to_string(),
        "--epic",
        harness.epic,
    ]);
    set_test_histories(None);
    // Only its short head is resolved; it has no hand-back to record.
    assert_eq!(printed.len(), 3, "{printed:?}");
    assert!(
        printed[0].starts_with("migration hand-backs none: "),
        "{printed:?}"
    );
    assert!(printed[1].starts_with("head s1 "), "{printed:?}");
    assert!(
        printed[2].starts_with("migration\t") && printed[2].ends_with("\t0\t1\t0"),
        "{printed:?}"
    );
    let body = harness.world.forge.state().issues[harness.epic]
        .body
        .clone();
    let read = blocks::read_state(&body, 2)
        .expect("a valid state")
        .expect("a state block");
    assert_eq!(read.protocol, 2, "{body}");
    let table = &read.state.table;
    assert!(
        table.steps.iter().all(|step| step.state == StepState::Done),
        "{body}"
    );
    let scheduled = next(Inputs {
        table,
        waiting: &read.state.waiting,
        running: &[],
        agents: 12,
        draining: false,
        no_skill_steps: false,
        handed_back: &[],
        scripted: &[],
        caps: &BTreeMap::new(),
        limit: None,
    })
    .expect("next");
    assert_eq!(scheduled, ["done"]);
    refused(&harness);
    harness.finish();
    harness
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_finished_version_58_epic_migrates_and_reads_done() {
        super::super::coverage::passes("7. the finished v58 epic");
    }
}
