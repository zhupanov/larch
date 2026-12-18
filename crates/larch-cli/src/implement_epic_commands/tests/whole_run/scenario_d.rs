//! Scenario d, a lift by each authorization (#9210 rule 5d), on both fake
//! forges: four steps whose PRs owe only an approval. d1's issue carries the
//! lift section written at filing; d2 is lifted by the operator's recorded
//! answer `lift` to its bound question; d3 by the operator's standing grant
//! for its project; d4's grant is ended by a hold before its landing, so it
//! stays `review-required`. On GitLab each lift lifts the project's setting,
//! merges and restores it, leaving nothing lifted; on GitHub it is an admin
//! merge at the agreed head.
use super::{
    super::{
        lifts_landing::lifts_landing_tests::{owe_pr, owe_project},
        names,
    },
    harness::Harness,
    play::{Counts, Owner, Session},
    scenario_a::{Acts, Review, clean},
    served::serve,
};
use larch_core::implement_epic::{
    forge::{Account, ChangeState, ForgeKind},
    lift::{LIFT_MARKER, filed_by},
    table::{Step, StepKind},
};
use std::{collections::BTreeMap, fs, path::Path};

/// The owner's PR and one clean review; then the PR owes an approval.
fn owing(owner: &Owner, issue: &str) -> (String, Counts) {
    let (head, counts) = clean(owner, issue);
    owe_pr(&owner.session.harness.world, owner.pr);
    (head, counts)
}

/// An operator's rule for the run, written into the epic.
fn rule(session: &Session, text: &str) {
    let file = Path::new(&session.run).join("rule.md");
    fs::write(&file, format!("{text}\n")).expect("rule");
    let epic = session.harness.epic;
    session.harness.ok(&[
        "rule",
        "--epic",
        epic,
        "--scope",
        "the run",
        "--question",
        "-",
        "--date",
        "2026-12-18",
        "--file",
        &file.display().to_string(),
    ]);
}

/// The session's end `blocked`: its continuation, the sweep, the last
/// checkpoint and its hand-back; then `loop-end`'s lines.
fn end_blocked(session: &Session, why: &str) -> Vec<String> {
    let harness = session.harness;
    let continuation = Path::new(&session.run).join("continue.md");
    fs::write(
        &continuation,
        format!(
            "#### Where the run stands\n\nBlocked: {why}.\n\n#### First\n\nRun `next`.\n\n#### Instructions\n\nnone.\n"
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
            "session: 1\nverdict: blocked\nrun: {}\ncontinuation: {file}\nsummary: none\nwhy: {why}\n",
            session.run
        ),
    )
    .expect("session hand-back");
    harness.loop_end().expect("loop-end")
}

/// The epic: d1, whose issue carries the lift section `ann` wrote at
/// filing, and d2 to d4, which merge after it, so the session agent lands
/// them and only its landing asks a lift question. Each step's issue.
fn epic(harness: &Harness, kind: ForgeKind) -> BTreeMap<&'static str, String> {
    let n = names(kind);
    serve(harness, n.lib);
    owe_project(&harness.world, kind, n.lib);
    let mut issues = BTreeMap::new();
    let mut steps = Vec::new();
    for (step, number) in [("d1", 5), ("d2", 6), ("d3", 7), ("d4", 8)] {
        let issue = harness.child(n.lib, number);
        let mut row = Step::new(step, StepKind::Issue, Some(&issue));
        if step != "d1" {
            row.merge_after = vec!["d1".to_owned()];
        }
        steps.push(row);
        issues.insert(step, issue);
    }
    let mut state = harness.world.forge.state();
    let section = state.issues.get_mut(&issues["d1"]).expect("d1's issue");
    section.body = format!(
        "A leaf.\n\n## Merging without an approval\n\n{LIFT_MARKER}\n{}\n",
        filed_by("issue", "run-1", "1").expect("marker")
    );
    section.author = Some(Account {
        id: "id-ann".to_owned(),
        login: "ann".to_owned(),
    });
    drop(state);
    harness.plan(steps);
    issues
}

/// The ref and PR of the lift question asked for `step`.
fn question(acts: &Acts, step: &str) -> (String, String) {
    acts.questions
        .iter()
        .find(|(asked, ..)| asked == step)
        .map_or_else(
            || panic!("no lift question for {step}"),
            |(_, reference, pr)| (reference.clone(), pr.clone()),
        )
}

/// d2: the operator answers "lift" mid-session. A plain `loop-answer` is
/// refused as bound; the driver records it with `--grant lift`, and the
/// question settles on it. Its ref.
fn answer_lift(acts: &Acts, session: &Session) -> String {
    let harness = session.harness;
    let (reference, pr) = question(acts, "d2");
    let loop_dir = harness.loop_dir().display().to_string();
    let plain = [
        "loop-answer",
        "--loop",
        &loop_dir,
        "--reference",
        &reference,
        "--answer",
        "lift",
    ];
    let refused = harness.run(&plain);
    assert!(
        refused.as_ref().map_or(true, |outcome| outcome.code != 0),
        "{refused:?}"
    );
    let answered = harness.ok(&[&plain[..], &["--grant", "lift"]].concat());
    assert_eq!(
        answered[0],
        format!("answered\t{reference}"),
        "{answered:?}"
    );
    assert!(
        acts.settle_lift(session, &reference, &pr),
        "d2 settles on its answer"
    );
    // The answer is a rule for one step: d2's note, quoted and dated.
    session.verb(
        "set",
        &[
            "d2",
            &format!("note=\"lift\" (2026-12-18, step d2, answering {reference})"),
        ],
    );
    reference
}

/// d3 and d4: the operator's standing grant for the project, written into
/// the epic, settles both questions.
fn grant(acts: &Acts, session: &Session, project: &str) {
    let harness = session.harness;
    let loop_dir = harness.loop_dir().display().to_string();
    let words = format!("lift any approval {project} owes");
    let granted = harness.ok(&[
        "loop-grant",
        "--loop",
        &loop_dir,
        "--projects",
        project,
        "--words",
        &words,
    ]);
    assert_eq!(granted, [format!("granted g1 {project}")]);
    rule(session, &format!("\"{words}\" (projects {project})"));
    for step in ["d3", "d4"] {
        let (reference, pr) = question(acts, step);
        assert!(
            acts.settle_lift(session, &reference, &pr),
            "{step} settles on the grant"
        );
    }
}

/// The landings, the operator's hold arriving before d4's: it ends the
/// grant, so d4's landing finds nothing authorizing a lift and waits on its
/// approval row, asked again, bound. The session's verdict.
fn land_with_hold(acts: &mut Acts, session: &Session) -> String {
    let harness = session.harness;
    let (_, pr) = question(acts, "d4");
    let mut lines = session.next();
    assert_eq!(lines.pop().as_deref(), Some("go"));
    for line in lines {
        if line == "land d4" {
            let loop_dir = harness.loop_dir().display().to_string();
            let ended = harness.ok(&[
                "loop-hold",
                "--loop",
                &loop_dir,
                "--words",
                "hold every lift",
            ]);
            assert_eq!(ended, ["ended g1"]);
            rule(session, "\"hold every lift\"");
        }
        acts.act(session, &line);
    }
    let dir = session.step_dir("d4");
    let landing = fs::read_to_string(dir.join("land-2.out")).expect("landing");
    assert!(
        landing.ends_with(&format!("review-required {pr} notapproved\n")),
        "{landing}"
    );
    let log = fs::read_to_string(dir.join("log.md")).expect("log");
    assert!(log.contains(&format!("note: lift none {pr}: ")), "{log}");
    loop {
        match acts.pass(session).as_str() {
            "go" => {}
            verdict => break verdict.to_owned(),
        }
    }
}

/// d1 to d3 merged by a lift, each naming what authorized it in its note on
/// the PR; d4 not lifted; on GitLab every setting restored.
fn lifted(harness: &Harness, kind: ForgeKind, by: [(&str, String); 3], held: &str) {
    let n = names(kind);
    let state = harness.world.forge.state();
    for (step, by) in by {
        let pr = format!(
            "{}{}{}",
            n.lib,
            n.change,
            24 + step[1..].parse::<u32>().expect("n")
        );
        let change = &state.changes[&pr];
        assert_eq!(change.state, ChangeState::Merged, "{step}");
        assert!(
            state.calls.contains(&format!("lift {pr}")),
            "{step}: {:?}",
            state.calls
        );
        let marker = format!("<!-- larch:approval-lift {by} ");
        assert!(
            change
                .comments
                .iter()
                .any(|note| note.body.starts_with(&marker)),
            "{step}: {:?}",
            change.comments
        );
    }
    assert_ne!(state.changes[held].state, ChangeState::Merged);
    assert!(!state.calls.contains(&format!("lift {held}")));
    if kind == ForgeKind::GitLab {
        let settings = &state.lift_projects[n.lib].settings;
        assert!(
            settings.iter().all(|setting| setting.value == "1"),
            "{settings:?}"
        );
    }
    drop(state);
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn scenario_d(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let issues = epic(&harness, kind);
    harness.loop_start(None).expect("loop-start");
    let (run, _) = harness.start_session(1);
    harness.reviewers(Path::new(&run));
    let session = Session {
        harness: &harness,
        run,
    };
    session.verb("waiting-check", &[]);
    session.verb("continuation-read", &[]);
    let reviews: [(&str, Review); 4] = [("d1", owing), ("d2", owing), ("d3", owing), ("d4", owing)];
    let mut acts = Acts::new(&harness, kind, issues, reviews.into_iter().collect());
    while acts.questions.len() < 3 {
        assert_eq!(acts.pass(&session), "go", "{:?}", acts.done);
    }
    let answered = answer_lift(&acts, &session);
    grant(&acts, &session, names(kind).lib);
    let verdict = land_with_hold(&mut acts, &session);
    assert_eq!(verdict, "blocked", "{:?}", acts.done);
    let (_, held) = question(&acts, "d4");
    let ended = end_blocked(&session, &format!("{held} owes an approval"));
    assert!(ended[0].starts_with("ask\tblocked\t"), "{ended:?}");
    assert!(
        ended
            .iter()
            .any(|line| line.contains(&format!("(lift {held} at "))),
        "d4's bound question goes to the operator: {ended:?}"
    );
    let by = [
        ("d1", format!("section {}", acts.issues["d1"])),
        ("d2", format!("answer {answered}")),
        ("d3", "grant g1".to_owned()),
    ];
    lifted(&harness, kind, by, &held);
    drop(acts);
    harness.finish();
    harness
}

#[test]
fn scenario_d_lifts_by_each_authorization_and_a_hold_keeps_one() {
    for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
        scenario_d(kind);
    }
}
