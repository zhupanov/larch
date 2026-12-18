//! Scenario a's two sessions, on both fake forges: the first drained at
//! the loop driver's context limit once its first step closes, the second
//! started by `loop-end` from its continuation to finish the epic.
use super::{
    super::names,
    harness::{Harness, input},
    play::{Owner, Session},
    served::serve,
};
use larch_core::implement_epic::{
    forge::{ChildStatus, ForgeKind},
    table::{Step, StepKind},
};
use serde_json::json;
use std::{fs, path::Path};

/// Session `n`'s own transcript at `tokens` of context, where `context
/// --driver` reads it: a sub-agent of the loop driver's transcript.
fn at_context(harness: &Harness, n: u32, tokens: u64) {
    let dir = harness.transcript.with_extension("").join("subagents");
    fs::create_dir_all(&dir).expect("subagents");
    let request = json!({
        "type": "assistant",
        "timestamp": "2026-01-01T00:01:00Z",
        "message": {
            "id": format!("m{n}"),
            "model": "claude-haiku-5-5",
            "content": [],
            "usage": {"input_tokens": tokens, "output_tokens": 1},
        },
    });
    fs::write(dir.join(format!("s{n}.jsonl")), format!("{request}\n")).expect("jsonl");
    fs::write(
        dir.join(format!("s{n}.meta.json")),
        json!({"description": format!("session {n}")}).to_string(),
    )
    .expect("meta");
}

/// Start `step`'s owner and play its work from its PR `pr` closing
/// `issue` to its landing, then record its hand-back.
fn land(session: &Session, step: &str, issue: &str, pr: &str) {
    session.start_owner(step);
    let owner = Owner { session, step, pr };
    let head = owner.implement(issue);
    owner.first_review_clean(&head);
    owner.land(&head);
    session.record_handback(step);
}

/// Session 1's end at `drain 0`: its continuation kept, the sweep, the
/// last checkpoint and its hand-back `next`. The continuation's path.
fn end_drained(harness: &Harness, session: &Session) -> String {
    let continuation = Path::new(&session.run).join("continue.md");
    fs::write(
        &continuation,
        format!(
            "#### Where the run stands\n\nDrained at the driver's context limit; s1 is done at {}.\n\n#### First\n\nStart s2.\n\n#### Instructions\n\nnone.\n",
            session.step_dir("s1").display()
        ),
    )
    .expect("continuation");
    let file = continuation.display().to_string();
    assert_eq!(
        session.verb("continuation", &["--file", &file]),
        ["continuation ok"]
    );
    assert_eq!(session.verb("stop-jobs", &[]), Vec::<String>::new());
    session.checkpoint();
    fs::write(
        harness.loop_dir().join("session-1.md"),
        format!(
            "session: 1\nverdict: next\nrun: {}\ncontinuation: {file}\nsummary: none\nwhy: drained at the driver's context limit\n",
            session.run
        ),
    )
    .expect("session hand-back");
    file
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn drained(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let n = names(kind);
    serve(&harness, n.app);
    serve(&harness, n.lib);
    let first = harness.child(n.app, 5);
    let second = harness.child(n.lib, 6);
    let mut blocked = Step::new("s2", StepKind::Issue, Some(&second));
    blocked.blocked_by = vec!["s1".to_owned()];
    harness.plan(vec![
        Step::new("s1", StepKind::Issue, Some(&first)),
        blocked,
    ]);
    harness.loop_start(None).expect("loop-start");

    let (run, _) = harness.start_session(1);
    harness.reviewers(Path::new(&run));
    let session = Session {
        harness: &harness,
        run,
    };
    session.verb("waiting-check", &[]);
    session.verb("continuation-read", &[]);
    assert_eq!(session.next(), ["start s1 issue", "go"]);
    land(&session, "s1", &first, &format!("{}{}7", n.app, n.change));
    at_context(&harness, 1, 210_000);
    assert_eq!(
        session.verb("context", &["--description", "session 1", "--driver"]),
        ["hand-back 210000 1"]
    );
    let checked = session.checkpoint();
    assert!(
        checked.contains(&"driver 210000 over".to_owned()),
        "{checked:?}"
    );

    // The drain: `s1` closes, `s2` is left for the next session.
    assert_eq!(session.next(), ["close s1", "drain 0"]);
    assert_eq!(
        session.verb("step", &["close", "s1"]),
        ["step s1 done".to_owned(), format!("status {first} done")]
    );
    session.checkpoint();
    assert_eq!(session.next(), ["drain 0"]);
    let file = end_drained(&harness, &session);
    drop(session);
    assert_eq!(
        harness.loop_end().expect("loop-end"),
        [format!("start\t{file}")]
    );

    // The driver's next pass: `loop-start` with the epic alone, then
    // session 2 from the continuation, which finishes the epic.
    let started = harness.loop_start(None).expect("second loop-start");
    assert!(started.contains(&"session\t2".to_owned()), "{started:?}");
    assert!(
        started.contains(&format!("continuation\t{file}")),
        "{started:?}"
    );
    let (run, brief) = harness.start_session(2);
    assert!(input(&brief, "Continuation").starts_with(&format!("{file} ")));
    let session = Session {
        harness: &harness,
        run,
    };
    session.verb("waiting-check", &[]);
    // The continuation is copied into the new run, and the old run's step
    // directories carried over.
    let read = session.verb("continuation-read", &["--file", &file]);
    assert_eq!(
        read[0],
        format!("continuation {}/continued.md", session.run),
        "{read:?}"
    );
    let old_run = Path::new(&file)
        .parent()
        .expect("old run")
        .display()
        .to_string();
    assert!(
        read[1].starts_with("carried ") && read[1].ends_with(&format!(" {old_run}")),
        "{read:?}"
    );
    assert_eq!(session.next(), ["start s2 issue", "go"]);
    land(&session, "s2", &second, &format!("{}{}7", n.lib, n.change));
    assert_eq!(session.next(), ["close s2", "go"]);
    session.verb("step", &["close", "s2"]);
    session.checkpoint();
    assert_eq!(session.next(), ["done"]);
    session.end_done(2, "Two sessions landed s1 and s2.\n");
    drop(session);
    let ended = harness.loop_end().expect("loop-end");
    assert_eq!(ended[0], "done", "{ended:?}");
    let state = harness.world.forge.state();
    assert!(!state.issues[harness.epic].open, "the epic is closed");
    for issue in [&first, &second] {
        let child = &state.issues[issue];
        assert_eq!((child.open, child.status), (false, Some(ChildStatus::Done)));
    }
    drop(state);
    let sessions: Vec<String> = harness
        .agents()
        .into_iter()
        .map(|call| call.description)
        .filter(|description| description.starts_with("session "))
        .collect();
    assert_eq!(sessions, ["session 1", "session 2"]);
    harness.finish();
    harness
}

#[test]
fn a_session_drained_at_the_driver_limit_hands_on_to_a_second() {
    for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
        drained(kind);
    }
}
