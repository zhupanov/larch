//! Child issues and the operator's limits (the session brief's *Child
//! issues*, and *Waiting, checkpoints, tripwire*), on both fake forges: an
//! operator's message sets the tripwire's limit; a child with no step gets
//! one (`add`); the operator's word moves a step's issue off the epic
//! (`move`); a person closes a step's issue, which waits on a question row
//! until the operator's word reopens it (`reopen --person`); and a
//! hand-back's `found` line is filed against its step (`found`). A step
//! that is the library's part of the plan gets its issue filed there before
//! the first checkpoint (`split`).
use super::{
    super::names,
    harness::Harness,
    play::{Counts, Owner, Session},
    scenario_a::Acts,
    served::serve,
};
use larch_core::implement_epic::{
    forge::{ChildStatus, ForgeKind},
    table::{Step, StepKind},
};
use std::{collections::BTreeMap, fs, path::Path};

/// What c1's owner found on the way.
const FOUND: &str = "the docs still name the old limit";

/// c1: landed by its owner, whose hand-back carries a `found` line, filed
/// as work against c1: the step it adds, and its issue.
fn finds(session: &Session, issue: &str, pr: &str, project: &str) -> (&'static str, String) {
    session.start_owner("c1");
    let owner = Owner {
        session,
        step: "c1",
        pr,
    };
    let head = owner.implement(issue);
    let reviewers = owner.first_review_clean(&head);
    owner.land(&head, &Counts::clean(reviewers));
    let path = session.step_dir("c1").join("handback.md");
    let handback = fs::read_to_string(&path).expect("hand-back");
    fs::write(
        &path,
        handback.replace("found: none", &format!("found: {FOUND}")),
    )
    .expect("found");
    let recorded = session.record_handback("c1");
    assert!(recorded.contains(&format!("found {FOUND}")), "{recorded:?}");
    let body = Path::new(&session.run).join("found-c1.md");
    fs::write(&body, format!("c1's owner found that {FOUND}.\n")).expect("body");
    let filed = session.verb(
        "found",
        &[
            "--kind",
            "work",
            "--step",
            "c1",
            "--project",
            project,
            "--title",
            "Docs: the new limit",
            "--body-file",
            &body.display().to_string(),
            "--against",
            "c1",
        ],
    );
    let filed: Vec<Vec<&str>> = filed
        .iter()
        .map(|line| line.split('\t').collect())
        .collect();
    assert_eq!((filed[0][0], filed[1][0]), ("filed", "added"), "{filed:?}");
    session.checkpoint();
    let step: &'static str = Box::leak(filed[1][1].to_owned().into_boxed_str());
    (step, filed[0][1].to_owned())
}

/// c5 is the library's part of the plan: its issue is filed there before
/// the first checkpoint. The issue.
fn split_part(session: &Session, lib: &str) -> String {
    let body = Path::new(&session.run).join("part-c5.md");
    fs::write(&body, "The library's part of the change.\n").expect("part");
    let split = session.verb(
        "split",
        &[
            "--step",
            "c5",
            "--project",
            lib,
            "--title",
            "The library's part",
            "--body-file",
            &body.display().to_string(),
        ],
    );
    let part = split[0]
        .strip_prefix("split c5 ")
        .unwrap_or_else(|| panic!("{split:?}"))
        .to_owned();
    assert!(part.starts_with(lib), "{split:?}");
    part
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn children(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let n = names(kind);
    serve(&harness, n.app);
    let mut issues = BTreeMap::new();
    let mut steps = Vec::new();
    for (step, number) in [("c1", 5), ("c2", 6), ("c3", 7)] {
        let issue = harness.child(n.app, number);
        steps.push(Step::new(step, StepKind::Issue, Some(&issue)));
        issues.insert(step, issue);
    }
    serve(&harness, n.lib);
    steps.push(Step::new("c5", StepKind::Issue, None));
    let stray = harness.child(n.app, 8);
    harness.plan(steps);
    harness.loop_start(None).expect("loop-start");
    let (run, _) = harness.start_session(1);
    harness.reviewers(Path::new(&run));
    let session = Session {
        harness: &harness,
        run,
    };
    session.verb("waiting-check", &[]);
    session.verb("continuation-read", &[]);
    issues.insert("c5", split_part(&session, n.lib));
    // The operator's message: a limit of $500 a step.
    let set = session.verb("tripwire", &["--set", "500"]);
    assert!(set[0].starts_with("limit 500.00 set "), "{set:?}");
    // The operator's word: c3 leaves the epic.
    assert_eq!(
        session.verb("move", &["--step", "c3"]),
        [format!("moved {} -", issues["c3"])]
    );
    let c3 = issues.remove("c3").expect("c3");
    // The child with no step gets one.
    assert_eq!(
        session.verb(
            "add",
            &["--step", "c4", "--kind", "issue", "--issue", &stray]
        ),
        ["added c4"]
    );
    issues.insert("c4", stray);
    // A person closes c2's issue: a question row holds c2 until the
    // operator's word reopens it.
    harness
        .world
        .forge
        .state()
        .issues
        .get_mut(&issues["c2"])
        .expect("c2")
        .open = false;
    let checked = session.checkpoint();
    assert!(checked.contains(&"waitlist 1 q1".to_owned()), "{checked:?}");
    let shown = session.verb("waiting-show", &[]);
    assert!(
        shown[0].starts_with("waiting question q1 c2 ") && shown[0].contains("closed by a person"),
        "{shown:?}"
    );
    assert_eq!(
        session.verb("reopen", &["--person", "c2"]),
        [
            format!("reopened {} -", issues["c2"]),
            format!("status {} todo", issues["c2"])
        ]
    );
    // The reopen settles the row.
    assert_eq!(session.verb("waiting-show", &[]), Vec::<String>::new());
    session.checkpoint();

    let pr = format!("{}{}{}", n.app, n.change, 25);
    assert_eq!(session.next()[0], "start c1 issue");
    let (added, filed) = finds(&session, &issues["c1"], &pr, n.app);
    issues.insert(added, filed);
    let mut acts = Acts::new(&harness, kind, issues, BTreeMap::new());
    acts.done.push("start c1 issue".to_owned());
    loop {
        match acts.pass(&session).as_str() {
            "go" => {}
            "done" => break,
            verdict => panic!("ended `{verdict}`: {:?}", acts.done),
        }
    }
    session.end_done(1, "Every child landed, one moved off the epic.\n");
    drop(session);
    let ended = harness.loop_end().expect("loop-end");
    assert_eq!(ended[0], "done", "{ended:?}");
    let state = harness.world.forge.state();
    for issue in acts.issues.values() {
        let child = &state.issues[issue];
        assert_eq!(
            (child.open, child.status),
            (false, Some(ChildStatus::Done)),
            "{issue}"
        );
    }
    assert_eq!(state.issues[&c3].parent, None, "c3 left the epic");
    drop(state);
    drop(acts);
    harness.finish();
    harness
}

#[cfg(test)]
mod tests {
    #[test]
    fn child_issues_follow_the_operators_word() {
        super::super::coverage::passes("child issues");
    }
}
