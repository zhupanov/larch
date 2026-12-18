//! The backbone every rule-5 scenario builds on, on both fake forges: an
//! epic of one issue step taken from its plan to `done` in one session.
//! The loop driver starts the loop and the session; the session agent
//! plays `references/v2/session.md`; the owner plays `references/owner.md`
//! with the fake panel reviewing; `loop-end` reads the session's
//! hand-back and ends the loop `done`.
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
use std::path::Path;

/// The scenario on one forge; the harness, for the coverage gate.
pub fn plan_to_done(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let n = names(kind);
    serve(&harness, n.app);
    let issue = harness.child(n.app, 5);
    harness.plan(vec![Step::new("s1", StepKind::Issue, Some(&issue))]);
    harness.loop_start(None).expect("loop-start");

    // The session agent's start, and its plan or resume.
    let (run, brief) = harness.start_session(1);
    harness.reviewers(Path::new(&run));
    let session = Session {
        harness: &harness,
        run,
    };
    session.verb("waiting-check", &[]);
    assert_eq!(session.next(), ["start s1 issue", "go"]);
    assert!(input(&brief, "Continuation").starts_with("epic "));
    assert_eq!(
        session.verb("continuation-read", &[]),
        ["continuation none"]
    );

    // `start s1 issue`, and its owner's work to its landing.
    session.start_owner("s1");
    let pr = format!("{}{}7", n.app, n.change);
    let owner = Owner {
        session: &session,
        step: "s1",
        pr: &pr,
    };
    let head = owner.implement(&issue);
    owner.first_review_clean(&head);
    owner.land(&head);

    // The hand-back recorded; `close s1` once its PR merged; `done`.
    let recorded = session.record_handback("s1");
    assert_eq!(
        recorded.last().map(String::as_str),
        Some("next merged"),
        "{recorded:?}"
    );
    assert_eq!(session.next(), ["close s1", "go"]);
    assert_eq!(
        session.verb("step", &["close", "s1"]),
        ["step s1 done".to_owned(), format!("status {issue} done")]
    );
    session.checkpoint();
    assert_eq!(session.next(), ["done"]);
    let finished = session.end_done(1, "Step s1 landed its one PR.\n");
    assert_eq!(finished[0], format!("closed {}", harness.epic));
    let ended = harness.loop_end().expect("loop-end");

    // The loop ends `done`: the epic closed, its summary and the per-step
    // table printed, and the child closed with its status.
    assert_eq!(ended[0], "done", "{ended:?}");
    assert!(
        ended.contains(&"Summary: Step s1 landed its one PR.".to_owned()),
        "{ended:?}"
    );
    let pr_cell = format!("app{}7", n.change);
    assert!(
        ended
            .iter()
            .any(|line| line.starts_with("s1 ") && line.contains(&pr_cell)),
        "{ended:?}"
    );
    let state = harness.world.forge.state();
    assert!(!state.issues[harness.epic].open, "the epic is closed");
    let child = &state.issues[&issue];
    assert_eq!((child.open, child.status), (false, Some(ChildStatus::Done)));
    drop(state);
    drop(session);
    harness.finish();
    harness
}

#[test]
fn an_epic_of_one_step_runs_from_its_plan_to_done() {
    for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
        plan_to_done(kind);
    }
}

/// Scenario a's first widening, on one forge: two issue steps over two
/// repositories, `s2` in the library blocked by `s1` in the app. `s2`
/// starts only once `s1` is closed, and both close before `done`.
pub fn two_repositories(kind: ForgeKind) -> Harness {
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
    assert_eq!(
        session.verb("continuation-read", &[]),
        ["continuation none"]
    );
    // `s2` waits on `s1`; `s1`'s merge frees it in the same `next` that
    // closes `s1`.
    assert_eq!(session.next(), ["start s1 issue", "go"]);
    let mut after = vec!["close s1", "start s2 issue", "go"];
    for (step, issue, project) in [("s1", &first, n.app), ("s2", &second, n.lib)] {
        session.start_owner(step);
        let pr = format!("{project}{}7", n.change);
        let owner = Owner {
            session: &session,
            step,
            pr: &pr,
        };
        let head = owner.implement(issue);
        owner.first_review_clean(&head);
        owner.land(&head);
        let recorded = session.record_handback(step);
        assert_eq!(recorded.last().map(String::as_str), Some("next merged"));
        assert_eq!(session.next(), after);
        assert_eq!(
            session.verb("step", &["close", step]),
            [format!("step {step} done"), format!("status {issue} done")]
        );
        session.checkpoint();
        after = vec!["close s2", "go"];
    }
    assert_eq!(session.next(), ["done"]);
    session.end_done(1, "Steps s1 and s2 landed over two repositories.\n");
    let ended = harness.loop_end().expect("loop-end");
    assert_eq!(ended[0], "done", "{ended:?}");
    let state = harness.world.forge.state();
    assert!(!state.issues[harness.epic].open, "the epic is closed");
    for issue in [&first, &second] {
        let child = &state.issues[issue];
        assert_eq!((child.open, child.status), (false, Some(ChildStatus::Done)));
    }
    drop(state);
    drop(session);
    harness.finish();
    harness
}

#[test]
fn a_blocked_step_in_a_second_repository_starts_once_its_blocker_closes() {
    for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
        two_repositories(kind);
    }
}
