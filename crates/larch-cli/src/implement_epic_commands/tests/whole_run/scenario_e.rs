//! Scenario e, a split (#9210 rule 5e), on both fake forges: step e1's
//! owner finds the plan's `size:` passed and splits it into three parts at
//! its start. The session files parts two and three once each and re-points
//! e1's dependent e2; a successor lands part 1, owners land the other parts,
//! and e1's issue closes only after all three merge.
use super::{
    super::names,
    harness::Harness,
    play::{Owner, Session},
    scenario_a::{Acts, clean},
    served::serve,
};
use larch_core::implement_epic::{
    forge::{ChildStatus, ForgeKind},
    table::{Step, StepKind},
};
use std::{collections::BTreeMap, fs, path::Path};

/// The plan's size for e1.
const SIZE: &str = "400 changed lines";

/// The owner's three-part split; part 3 needs parts 1 and 2.
const SPLIT: &str = "Over the plan's size.\n\n## 1. The parser\nneeds: -\n- it parses\n\n## 2. The verb\nneeds: 1\n- it files\n\n## 3. The docs\nneeds: 1,2\n- it is written down\n";

/// e1's first owner: over the plan's size, it writes the split and its
/// parts past the first, pushes nothing, and hands back `escalate`.
fn split_owner(session: &Session, issue: &str) {
    let brief = session.start_owner_with("e1", &["--size", SIZE]);
    assert!(brief.contains(&format!("size: {SIZE}")), "{brief}");
    let dir = session.step_dir("e1");
    let number = issue.rsplit_once(['#', '!']).expect("issue").1;
    fs::write(dir.join("split.md"), SPLIT).expect("split");
    for part in [2, 3] {
        fs::write(
            dir.join(format!("part-{part}.md")),
            format!(
                "Part {part} of #{number}, split at its start (over the plan's size: 900 lines against {SIZE})\n\nIt changes one thing.\n"
            ),
        )
        .expect("part");
    }
    let split = dir.join("split.md").display().to_string();
    fs::write(
        dir.join("handback.md"),
        format!(
            "step: e1\nverdict: escalate\nmr: -\nhead: -\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: hard over the plan's size\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: stuck split {split}\nfound: none\nnext: -\nleft: none\n"
        ),
    )
    .expect("hand-back");
}

/// The parts `split-start` filed, from e1's `split.tsv`: each one's step
/// and issue.
fn filed(session: &Session) -> Vec<(&'static str, String)> {
    let table = fs::read_to_string(session.step_dir("e1").join("split.tsv")).expect("split.tsv");
    table
        .lines()
        .skip(1)
        .map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            let step: &'static str = Box::leak(fields[2].to_owned().into_boxed_str());
            (step, fields[1].to_owned())
        })
        .collect()
}

/// The epic: e1 with the plan's size, and e2 blocked by it. Each step's
/// issue.
fn epic(harness: &Harness, kind: ForgeKind) -> BTreeMap<&'static str, String> {
    let n = names(kind);
    serve(harness, n.app);
    let mut issues = BTreeMap::new();
    let mut steps = Vec::new();
    for (step, number) in [("e1", 5), ("e2", 6)] {
        let issue = harness.child(n.app, number);
        let mut row = Step::new(step, StepKind::Issue, Some(&issue));
        if step == "e2" {
            row.blocked_by = vec!["e1".to_owned()];
        } else {
            row.note = format!("size: {SIZE}");
        }
        steps.push(row);
        issues.insert(step, issue);
    }
    harness.plan(steps);
    issues
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn scenario_e(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let n = names(kind);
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
    let mut lines = session.next();
    assert_eq!(lines, ["start e1 issue", "go"]);
    lines.clear();
    split_owner(&session, &issues["e1"]);
    let recorded = session.record_handback("e1");
    assert_eq!(recorded.last().map(String::as_str), Some("next escalate"));
    assert!(
        recorded[0].starts_with("escalate stuck split "),
        "{recorded:?}"
    );
    let split = session.verb("split-start", &["--step", "e1"]);
    session.checkpoint();
    let parts = filed(&session);
    assert_eq!(
        split,
        [
            format!("posted {}", issues["e1"]),
            format!("part 2 {} e1-p2 filed", parts[0].1),
            format!("part 3 {} e1-p3 filed", parts[1].1),
            "dependent e2 blocked_by e1-p2,e1-p3".to_owned(),
            "noted e1".to_owned(),
            "split e1 3 parts".to_owned(),
        ]
    );
    let description = session.start_successor("e1", "stuck split");
    assert_eq!(description, "e1 own 2");
    let pr = format!("{}{}{}", n.app, n.change, 25);
    let owner = Owner {
        session: &session,
        step: "e1",
        pr: &pr,
    };
    let (head, counts) = clean(&owner, &issues["e1"]);
    owner.land(&head, &counts);
    session.record_handback("e1");
    let mut acts = Acts::new(&harness, kind, issues, BTreeMap::new());
    for (step, issue) in parts {
        acts.issues.insert(step, issue);
    }
    loop {
        match acts.pass(&session).as_str() {
            "go" => {}
            "done" => break,
            verdict => panic!("ended `{verdict}`: {:?}", acts.done),
        }
    }
    // e1 is merged with its parts open: its close waits until all three
    // merge; e2 starts once the last part is in.
    let at = |line: &str| {
        acts.done
            .iter()
            .rposition(|done| done == line)
            .unwrap_or_else(|| panic!("`{line}` never acted on: {:?}", acts.done))
    };
    assert!(at("later e1") < at("start e1-p3 issue"), "{:?}", acts.done);
    assert!(at("start e1-p3 issue") < at("close e1"), "{:?}", acts.done);
    assert!(
        at("start e1-p3 issue") < at("start e2 issue"),
        "{:?}",
        acts.done
    );
    let created = harness
        .world
        .forge
        .state()
        .calls
        .iter()
        .filter(|call| call.starts_with("create-issue "))
        .count();
    assert_eq!(created, 2, "parts two and three filed once each");
    session.end_done(1, "A step split in three, and its dependent, landed.\n");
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

#[cfg(test)]
mod tests {
    #[test]
    fn scenario_e_splits_a_step_in_three_and_closes_it_after_all_merge() {
        super::super::coverage::passes("e. a split");
    }
}
