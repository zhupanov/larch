//! Rule 10, admission: a first `loop-start` with neither fake Codex nor
//! fake Cursor logged in is refused, and with Cursor out the run goes on,
//! `loop-start`, `reviewers` and the session's anomalies saying so.
use super::{
    super::names,
    harness::{Harness, input, plugin_root},
    panel::Mode,
};
use larch_core::implement_epic::{
    forge::ForgeKind,
    table::{Step, StepKind},
};
use std::{fs, path::Path};

const CONTINUATION: &str = "#### Where the run stands\nx\n#### First\nx\n#### Instructions\nx\n";

/// The scenario on one forge; the harness, for the coverage gate.
pub fn admission(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let issue = harness.child(names(kind).app, 2);
    harness.world.forge.add_project(names(kind).app);
    harness.plan(vec![Step::new("s1", StepKind::Issue, Some(&issue))]);

    // The loop driver's first `loop-start`, neither CLI logged in: refused,
    // nothing written.
    harness.panel.set("codex", Mode::LoggedOut);
    harness.panel.set("cursor", Mode::LoggedOut);
    let refused = harness.loop_start(None).expect_err("refused");
    assert!(
        refused.starts_with("neither Codex nor Cursor can review: codex not logged in"),
        "{refused}"
    );
    assert!(refused.contains("; cursor not logged in"), "{refused}");
    assert!(
        !harness.loop_dir().exists(),
        "a refused start writes no loop"
    );

    // Codex logs in: the run goes on without Cursor, and says so.
    harness.panel.set("codex", Mode::LoggedIn);
    let printed = harness.loop_start(None).expect("loop-start");
    assert!(printed.contains(&"protocol\t2".to_owned()), "{printed:?}");
    let out: Vec<&String> = printed
        .iter()
        .filter(|line| line.starts_with("panel\t"))
        .collect();
    assert_eq!(out.len(), 1, "{printed:?}");
    assert!(
        out[0].starts_with("panel\tcursor\tunavailable\tnot logged in"),
        "{out:?}"
    );

    // Session 1, as its brief says: `start-run`, then `reviewers`, then an
    // anomaly for each reviewer down.
    let (run, brief) = harness.start_session(1);
    assert!(
        brief.contains(&plugin_root().display().to_string()),
        "the brief names this larch"
    );
    let down = input(&brief, "Reviewers down");
    assert!(
        down.starts_with("cursor unavailable: not logged in"),
        "{down}"
    );
    let reviewers = harness.reviewers(Path::new(&run));
    let cursor = reviewers
        .iter()
        .find(|line| line.starts_with("reviewer cursor unavailable "))
        .unwrap_or_else(|| panic!("{reviewers:?}"));
    assert!(
        reviewers.contains(&"reviewer codex ok gpt-6.3-astra".to_owned()),
        "{reviewers:?}"
    );
    let logged = harness.ok(&[
        "anomaly",
        "--run",
        &run,
        "--what",
        &format!("Cursor is out: {cursor}"),
        "--where",
        "reviewers",
        "--instead",
        "the steps go on with Codex",
    ]);
    assert!(logged[0].starts_with("anomaly A1 "), "{logged:?}");
    let logged = fs::read_to_string(Path::new(&run).join("anomalies.md")).expect("logged");
    assert!(logged.contains("Cursor is out"), "{logged}");

    // The session hands back `next` with its continuation; the loop driver
    // runs `loop-end`, which starts the next session.
    let continuation = Path::new(&run).join("continue.md");
    fs::write(&continuation, CONTINUATION).expect("continuation");
    fs::write(
        harness.loop_dir().join("session-1.md"),
        format!(
            "session: 1\nverdict: next\nrun: {run}\ncontinuation: {}\nsummary: none\nwhy: Cursor is out; the steps go on with Codex\n",
            continuation.display()
        ),
    )
    .expect("hand-back");
    let ended = harness.loop_end().expect("loop-end");
    assert_eq!(ended, [format!("start\t{}", continuation.display())]);

    let calls = harness.panel.calls();
    assert!(
        calls.iter().any(|call| call == "cursor agent status"),
        "{calls:?}"
    );
    harness.finish();
    harness
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_run_needs_codex_or_cursor_and_goes_on_with_one() {
        super::super::coverage::passes("admission");
    }
}
