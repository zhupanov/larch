//! Scenario f, a limited run (#9210 rule 5f), on both fake forges:
//! `--limit 2` on an epic of four ready steps. Two start and both finish;
//! the loop ends `limit` with its `resume` line, which carries no
//! `--limit`, and the per-step table. A second `/implement-epic --limit 2`
//! starts the rest.
use super::{super::names, harness::Harness, play::Session, scenario_a::Acts, served::serve};
use larch_core::implement_epic::{
    forge::{ChildStatus, ForgeKind},
    table::{Step, StepKind},
};
use std::{collections::BTreeMap, path::Path};

/// One limited loop: `loop-start --limit 2`, its session's passes to their
/// end, and `loop-end`'s lines. The steps it started.
fn limited(harness: &Harness, acts: &mut Acts) -> (Vec<String>, Vec<String>) {
    let printed = harness.loop_start(Some("2")).expect("loop-start");
    assert!(
        printed.iter().any(|line| line.starts_with("limit\t2/")),
        "{printed:?}"
    );
    let n: u32 = printed
        .iter()
        .find_map(|line| line.strip_prefix("session\t"))
        .and_then(|n| n.parse().ok())
        .expect("session line");
    let (run, _) = harness.start_session(n);
    harness.reviewers(Path::new(&run));
    let session = Session { harness, run };
    session.verb("waiting-check", &[]);
    session.verb("continuation-read", &[]);
    let from = acts.done.len();
    let verdict = loop {
        match acts.pass(&session).as_str() {
            "go" => {}
            verdict => break verdict.to_owned(),
        }
    };
    let started = acts.done[from..]
        .iter()
        .filter_map(|line| line.strip_prefix("start "))
        .map(str::to_owned)
        .collect();
    if verdict == "done" {
        session.end_done(n, "The rest landed.\n");
    } else {
        session.end_with(n, "limit", "the run started its 2 steps and finished them");
    }
    drop(session);
    (started, harness.loop_end().expect("loop-end"))
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn scenario_f(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let n = names(kind);
    serve(&harness, n.app);
    let mut issues = BTreeMap::new();
    let mut steps = Vec::new();
    for (step, number) in [("f1", 5), ("f2", 6), ("f3", 7), ("f4", 8)] {
        let issue = harness.child(n.app, number);
        steps.push(Step::new(step, StepKind::Issue, Some(&issue)));
        issues.insert(step, issue);
    }
    harness.plan(steps);
    let mut acts = Acts::new(&harness, kind, issues, BTreeMap::new());
    let (first, ended) = limited(&harness, &mut acts);
    assert_eq!(first, ["f1 issue", "f2 issue"]);
    assert_eq!(
        ended[0],
        "limit\t2\tthe run started its 2 steps and finished them"
    );
    assert_eq!(
        ended[1],
        format!("resume\t/implement-epic {}", harness.epic)
    );
    assert!(
        ended[2].starts_with("Each step's cost, over the limited run's sessions from "),
        "{ended:?}"
    );
    for step in ["f1", "f2"] {
        assert!(
            ended
                .iter()
                .any(|line| line.starts_with(&format!("{step} "))),
            "{step}: {ended:?}"
        );
    }
    let (second, ended) = limited(&harness, &mut acts);
    assert_eq!(second, ["f3 issue", "f4 issue"]);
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
    fn scenario_f_runs_two_limited_loops_to_done() {
        super::super::coverage::passes("f. a limited run");
    }
}
