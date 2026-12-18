//! Scenario c, a conflict round (#9210 rule 5c), on both fake forges: step
//! c1 is agreed, then its landing conflicts on a Markdown table that `rows`
//! merges `clean`, and `checks same` finds the agreed change unchanged; step
//! c2, blocked by c1, conflicts on a file `rows` leaves, which its owner
//! resolves, so the resolution gets its one check after agreement. Both
//! land, and the run ends `done`.
use super::{
    super::names,
    harness::Harness,
    play::{Counts, Owner, Session},
    scenario_a::{Acts, Review},
    served::{advance, open_pr, project_of, serve},
};
use larch_core::implement_epic::{
    forge::{ChildStatus, ForgeKind, Mergeability},
    table::{Step, StepKind},
};
use std::{collections::BTreeMap, fs, path::Path};

/// The table both sides add a row to.
const TABLE: &str = "| name | n |\n| --- | --- |\n| a | 1 |\n";

/// The owner's PR changing `file` to `text`, green, reviewed clean; then
/// the default branch changes `file` to `target`, so the PR conflicts.
fn conflicting(
    owner: &Owner,
    issue: &str,
    (file, text, target): (&str, &str, &str),
) -> (String, Counts) {
    let harness = owner.session.harness;
    let number = issue.rsplit_once(['#', '!']).expect("issue").1;
    let (_, head) = open_pr(
        harness,
        &owner.session.run,
        owner.step,
        owner.pr,
        file,
        text,
        &format!("Closes #{number}.\n\n## What is left\n\nnone\n"),
    );
    owner.green(&head);
    let reviewers = owner.first_review_clean(&head);
    advance(harness, project_of(owner.pr), file, target);
    harness
        .world
        .forge
        .state()
        .changes
        .get_mut(owner.pr)
        .expect("pr")
        .mergeable = Mergeability::Conflict;
    (head, Counts::clean(reviewers))
}

/// A row added on each side of the table: `rows` merges it.
fn table_row(owner: &Owner, issue: &str) -> (String, Counts) {
    conflicting(
        owner,
        issue,
        (
            "docs/t.md",
            &format!("{TABLE}| c | 3 |\n"),
            &format!("{TABLE}| d | 4 |\n"),
        ),
    )
}

/// A line changed on each side of a source file: the owner resolves it.
fn source_line(owner: &Owner, issue: &str) -> (String, Counts) {
    conflicting(owner, issue, ("src.txt", "one\nours\n", "one\ntheirs\n"))
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn scenario_c(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let n = names(kind);
    serve(&harness, n.app);
    advance(&harness, n.app, "docs/t.md", TABLE);
    advance(&harness, n.app, "src.txt", "one\n");
    let mut issues = BTreeMap::new();
    let mut steps = Vec::new();
    for (step, number, after) in [
        ("c0", 4, None),
        ("c1", 5, Some("c0")),
        ("c2", 6, Some("c0")),
    ] {
        let issue = harness.child(n.app, number);
        let mut row = Step::new(step, StepKind::Issue, Some(&issue));
        row.merge_after = after.into_iter().map(str::to_owned).collect();
        steps.push(row);
        issues.insert(step, issue);
    }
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
    let reviews: [(&str, Review); 2] = [("c1", table_row), ("c2", source_line)];
    let mut acts = Acts {
        harness: &harness,
        kind,
        issues,
        done: Vec::new(),
        reviews: reviews.into_iter().collect(),
    };
    loop {
        match acts.pass(&session).as_str() {
            "go" => {}
            "done" => break,
            verdict => panic!("ended `{verdict}`: {:?}", acts.done),
        }
    }
    session.end_done(1, "Two steps landed through a conflict round each.\n");

    // c1's round was merged by `rows` and needed no check; c2's was the
    // owner's and got its one check after agreement.
    let log =
        |step: &str| fs::read_to_string(session.step_dir(step).join("log.md")).expect("step log");
    let (c1, c2) = (log("c1"), log("c2"));
    assert!(c1.contains(" note: rows: "), "{c1}");
    assert!(c1.contains(", clean docs/t.md"), "{c1}");
    assert!(!session.step_dir("c1").join("after-3.md").exists());
    assert!(c2.contains(", conflicts src.txt"), "{c2}");
    let after = fs::read_to_string(session.step_dir("c2").join("findings-3.md")).expect("check");
    assert!(after.contains("after: 2"), "{after}");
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
    drop(state);
    drop(acts);
    harness.finish();
    harness
}

#[test]
fn scenario_c_lands_two_steps_through_their_conflict_rounds() {
    for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
        scenario_c(kind);
    }
}
