//! The operator's lift of one PR (#9202), under protocol 2: a question
//! bound to a PR at its agreed head (`waiting-add --lift`), and its settle
//! on the operator's recorded `lift` (`waiting-settle --lift`).
//!
//! Only these verbs write a run's `lifts`, under the loop's ledger lock, and
//! only from an answer `loop-answer --grant lift` recorded.

use super::{
    Outcome, Run, Verb, WaitingAddArgs,
    binding::Pace,
    ledger::{RUN_TSV, read_pairs},
    operator_answers::hold_ledger,
    steps::{dashed, keep_count, park, write_logs},
    waitlist::add_row,
    write_atomic,
};
use larch_core::implement_epic::{
    operator_answers::{
        ANSWERED, BOUND, Bound, Carry, LIFTS, Lift, RUN_BOUND, answer_for, binding_of,
        lift_refusal, lift_suffix, not_carried_suffix, parse_answered, parse_bound, parse_lifts,
        put_lift, render_answered, render_bound, render_lifts, run_binds, run_bound_line,
    },
    table::{StateTable, StepState, WaitingKind, list, one_line},
    timeline::is_full_sha,
    utc_now,
    waiting::{self, Change},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// The run's loop directory, from its `run.tsv`, when it exists.
fn loop_dir(run: &Run) -> Option<PathBuf> {
    read_pairs(&run.dir.join(RUN_TSV))
        .get("loop")
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
}

/// The step among `holds` that is agreed with `pr` among its PRs, and the
/// full head it was agreed at.
///
/// # Errors
/// Says the PR is no PR of an agreed step it holds.
pub(super) fn agreed_head(
    table: &StateTable,
    holds: &[String],
    pr: &str,
) -> Result<(String, String), String> {
    holds
        .iter()
        .filter_map(|name| table.get(name))
        .filter(|step| step.state == StepState::Agreed)
        .find_map(|step| {
            let index = step.mr.iter().position(|item| item == pr)?;
            let head = step.head.get(index).filter(|head| is_full_sha(head))?;
            Some((step.name.clone(), head.clone()))
        })
        .ok_or_else(|| {
            format!(
                "{pr} is no PR of an agreed step among {} at a full head",
                dashed(holds)
            )
        })
}

/// The newest carry record of `step` for `pr` (`carry-<i>.txt`, the
/// highest `<i>`), with its path.
pub(super) fn newest_carry(run: &Run, step: &str, pr: &str) -> Option<(Carry, PathBuf)> {
    let dir = run.dir.join("steps").join(step);
    let mut found: Option<(u32, Carry, PathBuf)> = None;
    for entry in fs::read_dir(&dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(number) = name
            .strip_prefix("carry-")
            .and_then(|rest| rest.strip_suffix(".txt"))
            .and_then(|number| number.parse::<u32>().ok())
        else {
            continue;
        };
        let text = read(&entry.path());
        let Some(carry) = text.lines().next().and_then(Carry::parse) else {
            continue;
        };
        if carry.pr == pr && found.as_ref().is_none_or(|(best, _, _)| number > *best) {
            found = Some((number, carry, entry.path()));
        }
    }
    found.map(|(_, carry, path)| (carry, path))
}

/// `waiting-add --kind question --lift <PR>` under protocol 2: the question
/// bound to `pr` at the head its held step is agreed at.
///
/// The row's why gains ` (lift <PR> at <head>)`, and, after a carry record
/// that says `not carried`, why the operator is asked again. Under the
/// loop's ledger lock, taken before the ref is given, the row is written,
/// then the binding in `<run>/bound` and the loop's `bound.tsv`; a retried
/// add writes only what is missing.
///
/// # Errors
/// Refuses another kind, a PR of no agreed step, a run with no loop, or a
/// lock that can't be taken, writing nothing.
pub fn add(run: &Run, kind: WaitingKind, args: &WaitingAddArgs, pr: &str, pace: &Pace) -> Verb {
    if kind != WaitingKind::Question {
        return Err("waiting-add refused: --lift binds a question".to_owned());
    }
    let holds = list(&args.holds);
    let table = run.table()?;
    if let Some(step) = holds.iter().find(|step| table.get(step).is_none()) {
        return Err(format!("waiting-add refused: no step {step}"));
    }
    let (step, head) =
        agreed_head(&table, &holds, pr).map_err(|why| format!("waiting-add refused: {why}"))?;
    let dir = loop_dir(run).ok_or_else(|| {
        "waiting-add refused: --lift needs the run's loop, which holds its bindings".to_owned()
    })?;
    let mut why = format!("{}{}", one_line(&args.why), lift_suffix(pr, &head));
    if let Some((carry, file)) = newest_carry(run, &step, pr)
        && carry.not_carried.is_some()
    {
        why.push_str(&not_carried_suffix(&carry, &file.display().to_string()));
    }
    let _lock = hold_ledger(pace, &dir).map_err(|why| format!("{why}: nothing added"))?;
    let reference = if args.reference == "-" {
        ""
    } else {
        args.reference.as_str()
    };
    let added = add_row(run, kind, reference, &holds, &why)?;
    if added.change == Change::Kept {
        return Ok(Outcome::ok(vec![format!(
            "waiting {} kept",
            added.reference
        )]));
    }
    let own = read(&run.dir.join(RUN_BOUND));
    if !run_binds(&own, &added.reference) {
        let line = run_bound_line(&added.reference, pr, &head);
        run.write(RUN_BOUND, &format!("{own}{line}"))?;
    }
    let shown = run.dir.display().to_string();
    let mut bound = parse_bound(&read(&dir.join(BOUND)))?;
    let row = Bound {
        run: shown,
        reference: added.reference.clone(),
        pr: pr.to_owned(),
        head,
        why: added.row.why.clone(),
        used: "-".to_owned(),
    };
    if !bound
        .iter()
        .any(|it| it.run == row.run && it.reference == row.reference && it.why == row.why)
    {
        bound.push(row);
        write_atomic(&dir.join(BOUND), &render_bound(&bound))?;
    }
    let line = match added.change {
        Change::Added => format!("waiting {} added", added.reference),
        _ => format!(
            "waiting {} {} {}",
            added.row.kind,
            added.reference,
            dashed(&added.row.holds)
        ),
    };
    Ok(Outcome::ok(vec![line]))
}

/// `waiting-settle --reference <q> --lift <PR>` under protocol 2.
///
/// Under the loop's ledger lock, the answer the settle takes for `<q>` must
/// be a recorded `lift` for the PR and head `<q>` was bound to, and the
/// step must be agreed at that head now. Then the question is settled and
/// logged with its lift, the step alone is released from the PR's approval
/// row, `<PR>\t<head>\t<q>` replaces any earlier row of the PR in
/// `<run>/lifts`, and the answer and the binding are marked used.
///
/// # Errors
/// Refuses, writing nothing and saying why, when any of that fails.
pub fn settle(run: &Run, reference: &str, pr: &str, pace: &Pace) -> Verb {
    let refused = |why: String| format!("waiting-settle refused: {why}; nothing settled");
    let mut rows = run.waiting()?;
    let row = rows
        .iter()
        .find(|row| row.reference == reference)
        .cloned()
        .ok_or_else(|| format!("`{reference}` is not on the waiting list"))?;
    if row.kind != WaitingKind::Question {
        return Err(refused(format!("{reference} is no question")));
    }
    let dir = loop_dir(run)
        .ok_or_else(|| refused("the run has no loop, so no lift of one PR".to_owned()))?;
    let table = run.table()?;
    let (step, head) = agreed_head(&table, &row.holds, pr).map_err(refused)?;
    let _lock = hold_ledger(pace, &dir).map_err(refused)?;
    let mut answered = parse_answered(&read(&dir.join(ANSWERED)))?;
    let index = answer_for(&answered, reference, &row.why)
        .ok_or_else(|| refused(format!("no answer is recorded for {reference}")))?;
    let mut bound = parse_bound(&read(&dir.join(BOUND)))?;
    let binding = binding_of(&bound, reference, &row.why)
        .cloned()
        .ok_or_else(|| refused(format!("{reference} is bound to no PR")))?;
    if let Some(why) = lift_refusal(&answered[index], &binding, pr) {
        return Err(refused(why));
    }
    if binding.head != head {
        return Err(refused(format!(
            "{step} is agreed at {head} now, not the bound {}: ask again",
            binding.head
        )));
    }
    let now = utc_now();
    let mut lifts = parse_lifts(&run.read(LIFTS)).map_err(refused)?;
    put_lift(
        &mut lifts,
        Lift {
            pr: pr.to_owned(),
            head: head.clone(),
            question: reference.to_owned(),
        },
    );
    let has = |name: &str| table.get(name).is_some();
    let lifted = Some((pr.to_owned(), head.clone()));
    let answer = answered[index].answer.clone();
    let (settled, logs) =
        waiting::settle_lifting(&mut rows, reference, Some(&answer), lifted, &now, &has)?;
    let mut lines = vec![format!("settled\t{reference}")];
    let mut parked = settled.holds;
    if let Some(at) = rows
        .iter()
        .position(|row| row.kind == WaitingKind::Approval && row.reference == pr)
    {
        rows[at].holds.retain(|held| *held != step);
        if rows[at].holds.is_empty() {
            rows.remove(at);
            lines.push(format!("settled\t{pr}"));
        } else {
            lines.push(format!("released\t{pr}\t{step}"));
        }
        if !parked.contains(&step) {
            parked.push(step);
        }
    }
    lines.push(format!("lift\t{pr}\t{head}"));
    run.write(LIFTS, &render_lifts(&lifts))?;
    run.save_waiting(&rows)?;
    keep_count(run, reference)?;
    write_logs(run, &logs)?;
    park(run, &parked)?;
    now.clone_into(&mut answered[index].used);
    write_atomic(&dir.join(ANSWERED), &render_answered(&answered))?;
    for item in &mut bound {
        if item.open() && item.reference == binding.reference && item.why == binding.why {
            now.clone_into(&mut item.used);
        }
    }
    write_atomic(&dir.join(BOUND), &render_bound(&bound))?;
    Ok(Outcome::ok(lines))
}
