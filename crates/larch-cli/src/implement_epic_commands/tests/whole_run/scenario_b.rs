//! Scenario b, review paths (#9210 rule 5b), on both fake forges: one step
//! whose Cursor fails both attempts, so Codex reviews alone; one whose Codex
//! and Cursor both fail, so Opus stands in; one whose pipeline is red before
//! its review, a round of its own; and one through every review round
//! (`rounds.rs`). Each failed CLI is an anomaly by the outage rule, and the
//! run goes on to `done`.
use super::{
    super::{check, names},
    harness::Harness,
    panel::Call,
    play::{Counts, Owner, Session},
    rounds::every_round,
    scenario_a::{Acts, Review, clean},
    served::{commit, open_pr, project_of, push, serve},
};
use larch_core::implement_epic::{
    ci::Conclusion,
    forge::{ChildStatus, ForgeKind},
    table::{Step, StepKind},
};
use std::{collections::BTreeMap, fs, path::Path};

/// Cursor fails both attempts: Codex reviews alone.
fn cursor_out(owner: &Owner, issue: &str) -> (String, Counts) {
    let panel = &owner.session.harness.panel;
    panel.script("cursor", &[Call::Fail, Call::Fail]);
    clean(owner, issue)
}

/// Codex and Cursor both fail both attempts: Opus stands in.
fn both_out(owner: &Owner, issue: &str) -> (String, Counts) {
    let panel = &owner.session.harness.panel;
    panel.script("codex", &[Call::Fail, Call::Fail]);
    panel.script("cursor", &[Call::Fail, Call::Fail]);
    clean(owner, issue)
}

/// `ci-wait` at `head`, its lines kept in `ci-<k>.txt`: the file.
fn ci_wait(owner: &Owner, head: &str, k: u32) -> (Vec<String>, String) {
    owner.log("wait", &format!("{} {head}", owner.pr));
    let argv = [
        "ci-wait",
        "--run",
        &owner.session.run,
        "--pr",
        owner.pr,
        "--head",
        head,
    ];
    let waited = owner
        .session
        .harness
        .run(&argv)
        .unwrap_or_else(|error| panic!("{argv:?}: {error}"))
        .lines;
    let file = owner
        .session
        .step_dir(owner.step)
        .join(format!("ci-{k}.txt"));
    fs::write(&file, waited.join("\n") + "\n").expect("ci output");
    (waited, file.display().to_string())
}

/// A red pipeline before the review: a round of its own, its findings by
/// `checks red`, the fix pushed and answered, the pipeline green, then the
/// review.
fn red_first(owner: &Owner, issue: &str) -> (String, Counts) {
    let (harness, step, pr) = (owner.session.harness, owner.step, owner.pr);
    let number = issue.rsplit_once(['#', '!']).expect("issue").1;
    let (clone, head) = open_pr(
        harness,
        &owner.session.run,
        step,
        pr,
        &format!("{step}.txt"),
        "broken\n",
        &format!("Closes #{number}.\n\n## What is left\n\nnone\n"),
    );
    harness.world.forge.script_checks(
        project_of(pr),
        &head,
        vec![vec![check("test", Conclusion::Failure)]],
    );
    let (waited, ci) = ci_wait(owner, &head, 1);
    assert!(waited[0].starts_with("red "), "{waited:?}");
    owner.log("pipeline", &format!("{} {head}", waited[0]));
    let reserved = owner.verb("round", &["--prs", pr]);
    let round = reserved
        .last()
        .and_then(|line| line.strip_prefix("round "))
        .unwrap_or_else(|| panic!("{reserved:?}"))
        .to_owned();
    let dir = owner.session.step_dir(step);
    let dir_text = dir.display().to_string();
    let wrote = harness.ok(&[
        "checks", "red", "--dir", &dir_text, "--round", &round, "--ci", &ci,
    ]);
    assert_eq!(wrote[0], format!("wrote findings-{round}.md"), "{wrote:?}");
    owner.post(&format!("findings-{round}.md"));

    // The fix, pushed, answered and green.
    commit(&clone, &format!("{step}.txt"), "fixed\n");
    let head = push(harness, &clone, pr);
    owner.log("note", &format!("pushed {head}: the red job's fix"));
    let answers = dir.join(format!("answers-{round}.md"));
    fs::write(&answers, format!("## 1. fixed in {}\n", &head[..12])).expect("answers");
    owner.verb(
        "check-worker",
        &[
            "--kind",
            "answers",
            "--file",
            &answers.display().to_string(),
            "--fixed",
            "1",
            "--disputed",
            "0",
            "--later",
            "0",
            "--findings",
            &dir.join(format!("findings-{round}.md"))
                .display()
                .to_string(),
        ],
    );
    owner.post(&format!("answers-{round}.md"));
    let (waited, _) = ci_wait(owner, &head, 2);
    assert!(waited[0].starts_with("green "), "{waited:?}");
    owner.log("pipeline", &format!("{} {head}", waited[0]));
    let reviewers = owner.first_review_clean(&head);
    (head, Counts::clean(reviewers))
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn scenario_b(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let n = names(kind);
    serve(&harness, n.app);
    let mut issues = BTreeMap::new();
    let mut steps = Vec::new();
    for (step, number) in [("b1", 5), ("b2", 6), ("b3", 7), ("b4", 8)] {
        let issue = harness.child(n.app, number);
        steps.push(Step::new(step, StepKind::Issue, Some(&issue)));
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
    let reviews: [(&str, Review); 4] = [
        ("b1", cursor_out),
        ("b2", both_out),
        ("b3", red_first),
        ("b4", every_round),
    ];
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
    session.end_done(
        1,
        "Four steps landed through the panel's outages, a red, and every review round.\n",
    );

    // Each outage was logged as an anomaly, and each step's log says who
    // reviewed and who failed.
    let anomalies =
        fs::read_to_string(Path::new(&session.run).join("anomalies.md")).expect("anomalies");
    assert!(
        anomalies.contains("b1: review 1 codex, cursor failed"),
        "{anomalies}"
    );
    assert!(
        anomalies.contains("b2: review 1 opus, codex cursor failed"),
        "{anomalies}"
    );
    assert!(!anomalies.contains("b3: "), "{anomalies}");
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
fn scenario_b_takes_every_review_path_to_done() {
    for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
        scenario_b(kind);
    }
}
