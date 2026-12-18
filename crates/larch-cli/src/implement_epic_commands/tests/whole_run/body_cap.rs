//! Rule 6, the body cap's worst case (#9210), on both fake forges: an
//! epic of 100 open steps, 150 dependency edges, two PRs a step and
//! 200-character notes, under `/epic`'s record of its leaves. Its first
//! checkpoint folds the state tables into an overflow part on GitHub and
//! passes; on GitLab the same epic stays in the body under its larger cap.
//! Then a full session's checkpoints on it, drained at the driver's limit,
//! and a second session: `loop-start`'s steps line, `start-run`, the
//! scheduler and `/audit-implement-epic` each read the whole table back.
use super::{
    super::{
        names,
        overflow_parts::overflow_parts_tests::{epic_record, worst_table},
    },
    harness::Harness,
    play::Session,
    scenario_a::{at_context, end_drained},
};
use larch_core::implement_epic::{blocks, forge::ForgeKind, table::StateTable};
use std::path::Path;

/// The epic's description as the forge holds it.
fn body(harness: &Harness) -> String {
    harness.world.forge.state().issues[harness.epic]
        .body
        .clone()
}

/// The part lines the epic's description lists.
fn part_lines(harness: &Harness) -> Vec<String> {
    body(harness)
        .lines()
        .filter(|line| line.starts_with("- part "))
        .map(str::to_owned)
        .collect()
}

/// A loop and its session `n`: `loop-start`, whose steps line must be
/// `steps`, then `start-run`, whose steps line must be the same.
fn start<'a>(harness: &'a Harness, n: u32, steps: &str) -> Session<'a> {
    let looped = harness.loop_start(None).expect("loop-start");
    assert!(looped.contains(&format!("session\t{n}")), "{looped:?}");
    assert!(looped.contains(&steps.replace(' ', "\t")), "{looped:?}");
    let (run, _, started) = harness.start_session_lines(n);
    assert!(started.contains(&steps.to_owned()), "{started:?}");
    harness.reviewers(Path::new(&run));
    let session = Session { harness, run };
    session.verb("waiting-check", &[]);
    session
}

/// The checkpoint's `body` line, which must fold as `kind`'s cap says:
/// the state tables into a part on GitHub, nothing on GitLab.
fn folded(kind: ForgeKind, checked: &[String]) {
    let line = checked
        .iter()
        .find(|line| line.starts_with("body "))
        .unwrap_or_else(|| panic!("{checked:?}"));
    let (size, rest) = line["body ".len()..].split_once('/').expect("size");
    let size: usize = size.parse().expect("size");
    match kind {
        ForgeKind::GitHub => {
            assert_eq!(rest, "65536 characters fold state", "{line}");
            assert!(size < 65_536, "{line}");
        }
        ForgeKind::GitLab => {
            assert_eq!(rest, "900000 bytes fold none", "{line}");
            assert!(size > 65_536, "the body is over GitHub's cap: {line}");
        }
    }
}

/// Session `n` of a loop on the worst case: every checkpoint folds as
/// `kind`'s cap says and lists the same parts, `parts`, once the first has
/// posted them. s1 alone is ready, each step waiting on the one before: its
/// review owner, started `--why why`, hands back `more` before its first
/// review once the session drains at the driver's limit. `loop-end`'s
/// line names the session's continuation. `table` is the epic's state as
/// planned. The parts listed.
fn drained_session(
    harness: &Harness,
    kind: ForgeKind,
    (n, why): (u32, &str),
    table: &StateTable,
    parts: Option<&[String]>,
) -> Vec<String> {
    let session = start(harness, n, &blocks::steps_line(table));
    folded(kind, &session.checkpoint());
    let listed = part_lines(harness);
    assert_eq!(listed.is_empty(), kind == ForgeKind::GitLab, "{listed:?}");
    if let Some(parts) = parts {
        assert_eq!(listed, parts, "the same parts, none posted again");
    }
    assert_eq!(session.next(), ["review s1", "go"]);
    session.start_review_owner("s1", why);
    assert_eq!(session.next(), ["wait"]);
    at_context(harness, n, 210_000);
    let description = format!("session {n}");
    let context = session.verb("context", &["--description", &description, "--driver"]);
    assert!(context[0].starts_with("hand-back 210000 "), "{context:?}");
    let checked = session.checkpoint();
    folded(kind, &checked);
    assert!(
        checked.contains(&"driver 210000 over".to_owned()),
        "{checked:?}"
    );
    assert_eq!(session.next(), ["drain 1"]);
    session.verb(
        "log",
        &[
            "--step",
            "s1",
            "--phase",
            "note",
            "--text",
            "both PRs read; first review next",
        ],
    );
    let s1 = &table.steps[0];
    std::fs::write(
        session.step_dir("s1").join("handback.md"),
        format!(
            "step: s1\nverdict: more\nmr: {}\nhead: {}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: first review\nleft: the first review and the landing\n",
            s1.mr.join(","),
            s1.head.join(",")
        ),
    )
    .expect("hand-back");
    let recorded = session.record_handback("s1");
    assert_eq!(recorded.last().map(String::as_str), Some("next more"));
    folded(kind, &session.checkpoint());
    assert_eq!(part_lines(harness), listed);
    assert_eq!(session.next(), ["drain 0"]);
    let continuation = end_drained(harness, &session, n);
    drop(session);
    assert_eq!(
        harness.loop_end().expect("loop-end"),
        [format!("start\t{continuation}")]
    );
    listed
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn body_cap(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let n = names(kind);
    let table = worst_table(&n);
    for number in 2..=101 {
        harness.child(n.app, number);
    }
    for step in &table.steps {
        for (k, (pr, head)) in step.mr.iter().zip(&step.head).enumerate() {
            let branch = format!("{}-{k}", step.name);
            harness.world.forge.add_change(pr, &branch, head);
        }
    }
    let text = epic_record("Ship protocol 2.\n\n", &n);
    harness.plan_under(&text, table.steps.clone());
    // Session 1's first checkpoint folds; session 2's loop-start, start-run
    // and scheduler read the folded table back whole.
    let parts = drained_session(&harness, kind, (1, "session"), &table, None);
    drained_session(&harness, kind, (2, "more"), &table, Some(&parts));
    harness.finish();
    // The audit read the folded state block back whole: a `state.tsv` row
    // for every step.
    let audited = std::fs::read_to_string(harness.world.scratch().join("audit/state.md"))
        .expect("the audit's state.md");
    let rows: Vec<&str> = audited
        .split("```state.tsv\n")
        .nth(1)
        .and_then(|rest| rest.split("```").next())
        .expect("the state table")
        .lines()
        .skip(1)
        .filter_map(|row| row.split('\t').next())
        .collect();
    let planned: Vec<&str> = table.steps.iter().map(|step| step.name.as_str()).collect();
    assert_eq!(rows, planned);
    harness
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_worst_case_folds_on_github_and_fits_on_gitlab() {
        super::super::coverage::passes("6. the body cap's worst case");
    }
}
