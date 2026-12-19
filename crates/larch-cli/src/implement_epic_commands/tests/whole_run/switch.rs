//! Rule 8, a version-58 loop across the switch (#9210, #9211 acceptance
//! 4), and acceptance 2 of protocol 1's removal (#9212), on both fake
//! forges. Version 58 runs two sessions of a loop on the live fixture; its
//! last session ends `blocked` and leaves one owner hand-back unrecorded (a
//! `disputed` escalation). The installed larch is then refreshed to this
//! version. The next `/implement-epic` is a new loop beside the old
//! directory: it records that hand-back, its person step made once,
//! migrates, and runs a first protocol-2 session.
use super::{
    harness::Harness,
    migrated::live_loaded,
    play::Session,
    protocol_one::{B102, end_v58, start_owner_v58, v58_session},
    scenario_a::Acts,
};
use crate::implement_epic_commands::{looping::loop_dir, migrating::set_test_histories};
use larch_core::implement_epic::{blocks, forge::ForgeKind};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// The version-58 loop's two sessions, both before the refresh: the loop
/// directory, left on disk.
fn v58_loop(harness: &Harness) -> PathBuf {
    let old = loop_dir(&harness.scratch(), harness.epic);
    let (session, mut printed) = v58_session(harness, 1);
    printed.extend(session.checkpoint());
    let fields = |run: &str, verdict: &str| {
        format!(
            "verdict: {verdict}\nrun: {run}\ncontinuation: epic\nsummary: none\nwhy: the operator's message\n"
        )
    };
    let ended = end_v58(harness, &old, 1, &fields(&session.run, "next"));
    drop(session);
    assert_eq!(ended, ["start epic"]);
    printed.extend(ended);
    // The second session starts b102's owner, as `next` says, and leaves
    // the owner's hand-back unrecorded.
    let (session, more) = v58_session(harness, 2);
    assert!(more.contains(&"start b102 issue".to_owned()), "{more:?}");
    printed.extend(more);
    start_owner_v58(&session, "b102");
    let dir = session.step_dir("b102");
    fs::create_dir_all(&dir).expect("b102");
    fs::write(dir.join("handback.md"), B102).expect("hand-back");
    printed.extend(session.checkpoint());
    let ended = end_v58(harness, &old, 2, &fields(&session.run, "blocked"));
    drop(session);
    assert_eq!(ended[0], "stop blocked the operator's message", "{ended:?}");
    printed.extend(ended);
    for line in &printed {
        assert!(!line.starts_with("protocol"), "{line}");
    }
    assert!(!old.join("protocol").exists(), "the v58 loop gets no pin");
    old
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn across_the_switch(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    harness.v58.set(true);
    live_loaded(&harness, kind);
    let old = v58_loop(&harness);
    // The installed larch is refreshed here, the setting unset.
    harness.v58.set(false);
    let body = harness.world.forge.state().issues[harness.epic]
        .body
        .clone();
    let read = blocks::read_state(&body, 1)
        .expect("protocol-1 records")
        .expect("state");
    assert_eq!(
        read.protocol, 1,
        "the protocol-1 sessions leave the epic unmigrated"
    );
    // The next `/implement-epic`, the setting unset: a new protocol-2 loop.
    let printed = harness.loop_start(None).expect("protocol-2 loop-start");
    set_test_histories(None);
    assert_eq!(printed[0], "protocol\t2", "{printed:?}");
    let file = harness.loop_dir().join("migration.md");
    assert_eq!(
        printed[1],
        format!("migration\t{}\t1\t5\t0", file.display()),
        "{printed:?}"
    );
    let migrated = fs::read_to_string(&file).expect("migration.md");
    assert!(migrated.contains("recorded b102 escalate"), "{migrated}");
    assert!(old.exists(), "the old loop directory is left on disk");
    let n: u32 = printed
        .iter()
        .find_map(|line| line.strip_prefix("session\t"))
        .and_then(|n| n.parse().ok())
        .expect("session line");
    let (run, _) = harness.start_session(n);
    harness.reviewers(Path::new(&run));
    let session = Session {
        harness: &harness,
        run,
    };
    session.verb("waiting-check", &[]);
    session.verb("continuation-read", &[]);
    // The recorded hand-back's disputed escalation: a person step holds b102.
    let shown = session.verb("waiting-show", &[]);
    assert!(
        shown
            .iter()
            .any(|row| row.starts_with("waiting person ") && row.contains(" b102 ")),
        "{shown:?}"
    );
    let mut acts = Acts::new(&harness, kind, BTreeMap::new(), BTreeMap::new());
    let verdict = loop {
        match acts.pass(&session).as_str() {
            "go" => {}
            verdict => break verdict.to_owned(),
        }
    };
    assert_eq!(
        acts.done[..3],
        ["review s3", "review s4", "land r1"],
        "{:?}",
        acts.done
    );
    session.end_with(n, &verdict, "every step left waits on a person");
    drop(session);
    drop(acts);
    // Every step left waits on a person: `loop-end` asks the operator,
    // b102's disputed escalation among the questions.
    let ended = harness.loop_end().expect("loop-end");
    assert_eq!(
        ended[0],
        format!("ask\t{verdict}\tevery step left waits on a person"),
        "{ended:?}"
    );
    assert!(
        ended
            .iter()
            .any(|line| line.starts_with("question\t") && line.contains("\tb102\t")),
        "{ended:?}"
    );
    harness.finish();
    harness
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_version_58_loop_crosses_the_switch_into_a_new_protocol_2_loop() {
        super::super::coverage::passes("8. across the switch");
    }
}
