//! Scenario h, work outside steps (#9210 rule 5h), on both fake forges: the
//! operator's questions put to Codex and Cursor, as the session brief's
//! *Work the operator orders outside any step* says. Each is a question row
//! whose ref keys the work; its reviewers' brief is filled by `brief
//! --work`, each round is one `review-cli --work` call per reviewer with a
//! checkpoint after each, and `work-round` tallies it by the operator's
//! rule. The first question is agreed in round 2; the second is still open
//! at the cap of 3 rounds, and its open points go back to the operator as a
//! question row with each member's position. A step of the epic lands,
//! and the session ends `blocked` on that question.
use super::{
    super::names, harness::Harness, panel::Call, play::Session, scenario_a::Acts, served::serve,
};
use larch_core::implement_epic::{
    forge::{ChildStatus, ForgeKind},
    table::{Step, StepKind},
};
use std::{collections::BTreeMap, fs, path::Path};

/// The template the session briefs a work's reviewers from.
const TEMPLATE: &str = "You are {{description}}, on {{work_key}}: {{question}}\n\nRead the staged question. Answer `result: agreed` alone, or each point you hold open as `## <i>. open: <point>`, between the markers.\n";

/// Cursor's point while it holds one open.
const OPEN: &str = "## 1. open: issue 4 still says the old limit";

/// The operator's question, as a question row: its ref.
fn ask(session: &Session, why: &str) -> String {
    let added = session.verb(
        "waiting-add",
        &["--kind", "question", "--holds", "-", "--why", why],
    );
    session.checkpoint();
    added[0]
        .strip_prefix("waiting ")
        .and_then(|rest| rest.strip_suffix(" added"))
        .unwrap_or_else(|| panic!("{added:?}"))
        .to_owned()
}

/// The work keyed by `qref` put to Codex and Cursor until `work-round`
/// ends it, Cursor answering each round as `cursor` says. Every tally's
/// lines, in order.
fn put(session: &Session, qref: &str, cursor: &[Call]) -> Vec<Vec<String>> {
    let run = Path::new(&session.run);
    let template = run.join("work-review.md");
    fs::write(&template, TEMPLATE).expect("template");
    let printed = session.verb(
        "brief",
        &[
            "--work",
            qref,
            "--role",
            "review",
            "--template",
            &template.display().to_string(),
        ],
    );
    assert_eq!(
        printed[1],
        format!("description {qref} review"),
        "{printed:?}"
    );
    let brief = printed[0].strip_prefix("brief ").expect("brief").to_owned();
    let input = run.join(format!("{qref}-issues.md"));
    fs::write(&input, "Issue 3 and issue 4, rewritten.\n").expect("input");
    let input = input.display().to_string();
    session.harness.panel.script("cursor", cursor);
    let mut tallies = Vec::new();
    for round in 1..=3 {
        let round = round.to_string();
        for cli in ["codex", "cursor"] {
            let called = session.verb(
                "review-cli",
                &[
                    "--work",
                    qref,
                    "--cli",
                    cli,
                    "--role",
                    "review",
                    "--brief",
                    &brief,
                    "--round",
                    &round,
                    "--attempt",
                    "1",
                    "--inputs",
                    &input,
                ],
            );
            assert_eq!(
                called.last(),
                Some(&format!("wrote answer-{round}-{cli}.md")),
                "{called:?}"
            );
            // A checkpoint before any further paid call.
            session.checkpoint();
        }
        let tally = session.verb(
            "work-round",
            &[
                "--work",
                qref,
                "--round",
                &round,
                "--reviewers",
                "codex,cursor",
                "--rule",
                "all",
            ],
        );
        let open = tally.last().is_some_and(|line| line.starts_with("open "));
        tallies.push(tally);
        if !open {
            break;
        }
    }
    tallies
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn scenario_h(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let n = names(kind);
    serve(&harness, n.app);
    let issue = harness.child(n.app, 5);
    harness.plan(vec![Step::new("h1", StepKind::Issue, Some(&issue))]);
    harness.loop_start(None).expect("loop-start");
    let (run, _) = harness.start_session(1);
    harness.reviewers(Path::new(&run));
    let session = Session {
        harness: &harness,
        run,
    };
    session.verb("waiting-check", &[]);
    session.verb("continuation-read", &[]);

    let agreed = ask(
        &session,
        "Put the rewrite of issues 3 and 4 to Codex and Cursor until they agree",
    );
    let tallies = put(&session, &agreed, &[Call::Says(OPEN), Call::Answer]);
    assert_eq!(
        tallies,
        [
            vec![
                "answer codex agreed".to_owned(),
                "answer cursor open 1".to_owned(),
                "open 1 next 2".to_owned(),
            ],
            vec![
                "answer codex agreed".to_owned(),
                "answer cursor agreed".to_owned(),
                "agreed 2".to_owned(),
            ],
        ]
    );
    session.verb(
        "waiting-settle",
        &["--reference", &agreed, "--withdrawn", "agreed 2"],
    );
    session.checkpoint();

    let capped = ask(
        &session,
        "Put the new limit's wording to Codex and Cursor until they agree",
    );
    let tallies = put(
        &session,
        &capped,
        &[Call::Says(OPEN), Call::Says(OPEN), Call::Says(OPEN)],
    );
    assert_eq!(tallies.len(), 3, "{tallies:?}");
    let last = tallies[2].last().expect("the cap");
    let back = last
        .strip_prefix("capped 3 question ")
        .unwrap_or_else(|| panic!("{tallies:?}"));
    let shown = session.verb("waiting-show", &[]);
    let row = shown
        .iter()
        .find(|line| line.contains(&format!(" {back} ")) || line.contains(&format!("\t{back}\t")))
        .unwrap_or_else(|| panic!("{back}: {shown:?}"));
    for part in [
        "codex agreed, cursor holds 1 open",
        "cursor 1. issue 4 still says the old limit (codex agreed)",
    ] {
        assert!(row.contains(part), "{part}: {row}");
    }

    // The work ended into the cap's question: its own row is settled.
    session.verb(
        "waiting-settle",
        &["--reference", &capped, "--withdrawn", "asked anew"],
    );
    session.checkpoint();

    let mut issues = BTreeMap::new();
    issues.insert("h1", issue);
    let mut acts = Acts::new(&harness, kind, issues, BTreeMap::new());
    let verdict = loop {
        match acts.pass(&session).as_str() {
            "go" => {}
            verdict => break verdict.to_owned(),
        }
    };
    assert_eq!(verdict, "blocked", "{:?}", acts.done);
    session.end_with(
        1,
        "blocked",
        &format!("{back} asks the operator the points still open"),
    );
    drop(session);
    let ended = harness.loop_end().expect("loop-end");
    assert!(ended[0].starts_with("ask\tblocked\t"), "{ended:?}");
    assert!(
        ended
            .iter()
            .any(|line| line.contains("issue 4 still says the old limit")),
        "the open points go to the operator: {ended:?}"
    );
    let state = harness.world.forge.state();
    let child = &state.issues[&acts.issues["h1"]];
    assert_eq!((child.open, child.status), (false, Some(ChildStatus::Done)));
    drop(state);
    drop(acts);
    harness.finish();
    harness
}

#[cfg(test)]
mod tests {
    #[test]
    fn scenario_h_puts_the_operators_questions_to_the_panel() {
        super::super::coverage::passes("h. work outside steps");
    }
}
