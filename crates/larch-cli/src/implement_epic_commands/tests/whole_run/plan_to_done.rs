//! The backbone every rule-5 scenario builds on, on both fake forges: an
//! epic of one issue step taken from its plan to `done` in one session.
//! The loop driver starts the loop and the session; the session agent
//! plays `references/v2/session.md`; the owner plays `references/v2/owner.md`
//! with the fake panel reviewing; `loop-end` reads the session's
//! hand-back and ends the loop `done`.
use super::{
    super::names,
    harness::{Harness, input},
    play::{Counts, Owner, Session},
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
    let reviewers = owner.first_review_clean(&head);
    owner.land(&head, &Counts::clean(reviewers));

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

#[cfg(test)]
mod tests {
    #[test]
    fn an_epic_of_one_step_runs_from_its_plan_to_done() {
        super::super::coverage::passes("plan to done");
    }
}
