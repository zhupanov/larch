//! Rule 8, a version-58 loop across the switch (#9210, #9211 acceptance
//! 4), on both fake forges. A version-58 loop driver starts a loop on the
//! live fixture under version 58, where the unset setting meant protocol 1
//! (in a test, this build with the setting `1`, its `protocol` pin and its
//! warning taken away, as version 58 writes neither). Between its two
//! sessions the installed larch is refreshed to this version, the setting
//! unset. Its second `loop-start` finds the version-58 directory and
//! prints version 58's eight lines with no warning, and its last session
//! leaves one owner hand-back unrecorded (a `disputed` escalation). The
//! next `/implement-epic`, the setting still unset, is a new loop beside
//! the old directory: it records that hand-back, migrates, and runs a
//! first protocol-2 session.
use super::{
    harness::Harness, migrated::live_loaded, play::Session, protocol_one::start_v58,
    scenario_a::Acts,
};
use crate::implement_epic_commands::{looping::loop_dir, migrating::set_test_histories};
use larch_core::implement_epic::{blocks, forge::ForgeKind};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// The owner's hand-back the last version-58 session leaves unrecorded.
const B102: &str = "step: b102\nverdict: escalate\nmr: -\nhead: -\nmerged: -\nlanding: -\ndone_by: -\nred_after: 0\nrounds: 1\nblocking: 1\nother: 0\ncapped: 0\nescalate: disputed findings-1.md 1\nfound: none\n";

/// One version-58 session `n`, started as version 58's loop driver and
/// session brief start it (`loop-start`'s eight lines, the Agent call
/// `session <n>`, its transcript and `start-run`), then its first `next`.
/// The session and every line printed.
fn v58_session(harness: &Harness, n: u32) -> (Session<'_>, Vec<String>) {
    let old = loop_dir(&harness.scratch(), harness.epic);
    let (mut printed, started) = start_v58(harness, &old, n);
    let run = started[0]
        .strip_prefix("run ")
        .expect("run line")
        .to_owned();
    printed.extend(started);
    let session = Session { harness, run };
    printed.extend(session.next());
    (session, printed)
}

/// Session `n`'s hand-back in the version-58 loop directory, and
/// `loop-end`'s lines.
fn v58_end(harness: &Harness, n: u32, run: &str, verdict: &str) -> Vec<String> {
    let old = loop_dir(&harness.scratch(), harness.epic);
    fs::write(
        old.join(format!("session-{n}.md")),
        format!(
            "session: {n}\nverdict: {verdict}\nrun: {run}\ncontinuation: epic\nsummary: none\nwhy: the operator's message\n"
        ),
    )
    .expect("session hand-back");
    harness.loop_end_at(&old).expect("loop-end")
}

/// The version-58 loop's two sessions, the second after the refresh: the
/// loop directory, left on disk.
fn v58_loop(harness: &mut Harness) -> PathBuf {
    let (session, mut printed) = v58_session(harness, 1);
    let old = loop_dir(&harness.scratch(), harness.epic);
    fs::remove_file(old.join("protocol")).expect("version 58 writes no pin");
    harness.warnings.borrow_mut().clear();
    printed.extend(session.checkpoint());
    let ended = v58_end(harness, 1, &session.run, "next");
    drop(session);
    assert_eq!(ended, ["start epic"]);
    printed.extend(ended);
    // The installed larch is refreshed here, the setting unset: the loop
    // directory, version 58's with `sessions` and no pin, is protocol 1, so
    // the second session runs as version 58's. It starts b102's owner, as
    // `next` says, with protocol 1's `brief`, `step start` and checkpoint,
    // and leaves the owner's hand-back unrecorded.
    harness.protocol = None;
    let (session, more) = v58_session(harness, 2);
    assert!(more.contains(&"start b102 issue".to_owned()), "{more:?}");
    printed.extend(more);
    session.start_owner("b102");
    let dir = session.step_dir("b102");
    fs::create_dir_all(&dir).expect("b102");
    fs::write(dir.join("handback.md"), B102).expect("hand-back");
    printed.extend(session.checkpoint());
    let ended = v58_end(harness, 2, &session.run, "blocked");
    drop(session);
    assert_eq!(ended[0], "stop blocked the operator's message", "{ended:?}");
    printed.extend(ended);
    for line in &printed {
        assert!(!line.starts_with("protocol"), "{line}");
    }
    assert!(!old.join("protocol").exists(), "the v58 loop gets no pin");
    assert!(
        harness.warnings.borrow().is_empty(),
        "no warning after the switch"
    );
    old
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn across_the_switch(kind: ForgeKind) -> Harness {
    let mut harness = Harness::new(kind);
    harness.protocol = Some("1");
    live_loaded(&harness, kind);
    let old = v58_loop(&mut harness);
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
