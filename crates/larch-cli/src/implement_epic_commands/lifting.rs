//! The operator's lift of one PR (#9202), under protocol 2: a question
//! bound to a PR at its agreed head (`waiting-add --lift`), and its settle
//! on the operator's recorded `lift` (`waiting-settle --lift`).
//!
//! Only these verbs write a run's `lifts`, under the loop's ledger lock, and
//! only from an answer `loop-answer --grant lift` recorded, or from the
//! operator's standing grant (#9203).

use super::{
    Outcome, Run, Verb, WaitingAddArgs,
    binding::Pace,
    granting::read_ledger,
    ledger::{RUN_TSV, read_pairs},
    operator_answers::hold_ledger,
    steps::{dashed, keep_count, park, settle_reads, write_logs},
    waitlist::{add_row, held_table},
    write_atomic,
};
use larch_core::implement_epic::{
    grants::{
        GRANTED, GRANTS, Granted, granted_answer, parse_granted, parse_grants, render_granted,
    },
    ledger::cell_text,
    operator_answers::{
        ANSWERED, BOUND, Bound, Carry, LIFTS, Lift, RUN_BOUND, answer_for, binding_of,
        lift_refusal, lift_suffix, not_carried_suffix, parse_answered, parse_bound, parse_lifts,
        put_lift, render_answered, render_bound, render_lifts, run_binds, run_bound_line,
        says_not_carried,
    },
    table::{StateTable, StepState, WaitingKind, WaitingRow, list, one_line, project_of},
    timeline::is_full_sha,
    utc_now,
    waiting::{self, Change},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// A step's (or the run's) timeline file.
const TIMELINE_FILE: &str = "log.md";

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// The run's loop directory, from its `run.tsv`, when it exists.
pub(super) fn loop_dir(run: &Run) -> Option<PathBuf> {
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
///
/// # Errors
/// Names the step directory when it can't be listed, and a record newer
/// than the PR's newest that can't be read or whose first line is no carry:
/// it may be the PR's own, so no older one stands in for it.
pub(super) fn newest_carry(
    run: &Run,
    step: &str,
    pr: &str,
) -> Result<Option<(Carry, PathBuf)>, String> {
    let dir = run.dir.join("steps").join(step);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", dir.display())),
    };
    let mut records: Vec<(u32, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let number = name
                .strip_prefix("carry-")?
                .strip_suffix(".txt")?
                .parse::<u32>()
                .ok()?;
            Some((number, entry.path()))
        })
        .collect();
    records.sort_unstable_by_key(|record| std::cmp::Reverse(record.0));
    for (_, path) in records {
        let text = read_ledger(&path)?;
        let carry = text
            .lines()
            .next()
            .and_then(Carry::parse)
            .ok_or_else(|| format!("{}: its first line is no carry", path.display()))?;
        if carry.pr == pr {
            return Ok(Some((carry, path)));
        }
    }
    Ok(None)
}

/// `waiting-add --kind question --lift <PR>` under protocol 2: the question
/// bound to `pr` at the head its held step is agreed at.
///
/// The row's why gains ` (lift <PR> at <head>)`, and, after a carry record
/// to `<head>` that says `not carried`, why the operator is asked again. Under the
/// loop's ledger lock, taken before the ref is given, the row is written,
/// then the binding in `<run>/bound` and the loop's `bound.tsv`; a retried
/// add writes only what is missing.
///
/// # Errors
/// Refuses another kind, a PR of no agreed step, a run with no loop, a
/// `<run>/bound`, `bound.tsv` or run file the add rewrites (`waiting.tsv`,
/// `adds`, `questions`, `parked`) that is there but can't be read, or a
/// lock that can't be taken, writing nothing.
pub fn add(run: &Run, kind: WaitingKind, args: &WaitingAddArgs, pr: &str, pace: &Pace) -> Verb {
    if kind != WaitingKind::Question {
        return Err("waiting-add refused: --lift binds a question".to_owned());
    }
    let holds = list(&args.holds);
    let table = held_table(run, &holds)?;
    let (step, head) =
        agreed_head(&table, &holds, pr).map_err(|why| format!("waiting-add refused: {why}"))?;
    let dir = loop_dir(run).ok_or_else(|| {
        "waiting-add refused: --lift needs the run's loop, which holds its bindings".to_owned()
    })?;
    let mut why = format!("{}{}", one_line(&args.why), lift_suffix(pr, &head));
    let newest =
        newest_carry(run, &step, pr).map_err(|why| format!("waiting-add refused: {why}"))?;
    if let Some((carry, file)) = newest
        && carry.not_carried.is_some()
        && carry.to == head
    {
        why.push_str(&not_carried_suffix(&carry, &file.display().to_string()));
    }
    let _lock = hold_ledger(pace, &dir).map_err(|why| format!("{why}: nothing added"))?;
    let reference = if args.reference == "-" {
        ""
    } else {
        args.reference.as_str()
    };
    let own = read_ledger(&run.dir.join(RUN_BOUND))?;
    let mut bound = parse_bound(&read_ledger(&dir.join(BOUND))?)?;
    let added = add_row(run, kind, reference, &holds, &why)?;
    if added.change == Change::Kept {
        return Ok(Outcome::ok(vec![format!(
            "waiting {} kept",
            added.reference
        )]));
    }
    if !run_binds(&own, &added.reference) {
        let line = run_bound_line(&added.reference, pr, &head);
        run.write(RUN_BOUND, &format!("{own}{line}"))?;
    }
    let shown = run.dir.display().to_string();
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
/// `<run>/lifts`, and the answer and the binding are marked used. With no
/// answer recorded for `<q>`, the operator's standing grant may settle it
/// (#9203): see [`settle_on_grant`].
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
    let mut answered = parse_answered(&read_ledger(&dir.join(ANSWERED))?)?;
    let Some(index) = answer_for(&answered, reference, &row.why) else {
        let settling = Settling {
            run,
            dir: &dir,
            table: &table,
            reference,
            pr,
            step: &step,
            head: &head,
        };
        return settle_on_grant(&settling, rows, &row).map_err(refused);
    };
    let mut bound = parse_bound(&read_ledger(&dir.join(BOUND))?)?;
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
    let mut lifts = read_ledger(&run.path(LIFTS))
        .and_then(|text| parse_lifts(&text))
        .map_err(refused)?;
    let mut already = settle_reads(run).map_err(refused)?;
    put_lift(
        &mut lifts,
        Lift {
            pr: pr.to_owned(),
            head: head.clone(),
            question: reference.to_owned(),
            grant: None,
        },
    );
    let has = |name: &str| table.get(name).is_some();
    let lifted = Some((pr.to_owned(), head.clone()));
    let answer = answered[index].answer.clone();
    let (settled, logs) =
        waiting::settle_lifting(&mut rows, reference, Some(&answer), lifted, &now, &has)?;
    let mut lines = vec![format!("settled\t{reference}")];
    let mut parked = settled.holds;
    release(&mut rows, pr, &step, &mut lines, &mut parked);
    lines.push(format!("lift\t{pr}\t{head}"));
    run.write(LIFTS, &render_lifts(&lifts))?;
    run.save_waiting(&rows)?;
    keep_count(run, reference)?;
    write_logs(run, &logs)?;
    park(run, &mut already, &parked)?;
    now.clone_into(&mut answered[index].used);
    write_atomic(&dir.join(ANSWERED), &render_answered(&answered))?;
    mark_used(&mut bound, &binding, &now);
    write_atomic(&dir.join(BOUND), &render_bound(&bound))?;
    Ok(Outcome::ok(lines))
}

/// Release `step` alone from `pr`'s approval row in `rows`, if there is one:
/// the row leaves the list once it holds none. The step joins `parked`.
fn release(
    rows: &mut Vec<WaitingRow>,
    pr: &str,
    step: &str,
    lines: &mut Vec<String>,
    parked: &mut Vec<String>,
) {
    let Some(at) = rows
        .iter()
        .position(|row| row.kind == WaitingKind::Approval && row.reference == pr)
    else {
        return;
    };
    rows[at].holds.retain(|held| held != step);
    if rows[at].holds.is_empty() {
        rows.remove(at);
        lines.push(format!("settled\t{pr}"));
    } else {
        lines.push(format!("released\t{pr}\t{step}"));
    }
    if !parked.iter().any(|held| held == step) {
        parked.push(step.to_owned());
    }
}

/// Mark `binding`'s open rows in `bound` used at `now`; whether any was.
fn mark_used(bound: &mut [Bound], binding: &Bound, now: &str) -> bool {
    let mut marked = false;
    for item in bound.iter_mut() {
        if item.open() && item.reference == binding.reference && item.why == binding.why {
            now.clone_into(&mut item.used);
            marked = true;
        }
    }
    marked
}

/// Why `binding` can't be settled on a grant: bound to another PR, at
/// another head than the step is agreed at now, or `not carried` by the
/// binding or the step's carry record for that head.
fn check_binding(place: &Settling, binding: &Bound, no_answer: &str) -> Result<(), String> {
    let Settling {
        run,
        reference,
        pr,
        step,
        head,
        ..
    } = *place;
    if binding.pr != pr {
        return Err(format!("{reference} is bound to {}, not {pr}", binding.pr));
    }
    if binding.head != head {
        return Err(format!(
            "{step} is agreed at {head} now, not the bound {}: ask again",
            binding.head
        ));
    }
    if says_not_carried(&binding.why) {
        return Err(format!(
            "{no_answer}, and its binding says not carried: the operator answers it"
        ));
    }
    if let Some((carry, file)) = newest_carry(run, step, pr)?
        && carry.to == head
        && carry.not_carried.is_some()
    {
        return Err(format!(
            "{no_answer}, and {} says not carried: the operator answers it",
            file.display()
        ));
    }
    Ok(())
}

/// A settle with no operator answer: the run, its loop directory and
/// table, the question, the PR, and the step agreed with it at `head`.
struct Settling<'a> {
    run: &'a Run,
    dir: &'a Path,
    table: &'a StateTable,
    reference: &'a str,
    pr: &'a str,
    step: &'a str,
    head: &'a str,
}

/// `waiting-settle --lift` on the operator's standing grant (#9203), under
/// the ledger lock the caller holds, when no answer to the question is
/// recorded.
///
/// It takes a grant only when the grant is open, of the run's loop, and
/// names the PR's project; the question was bound to the PR at the head the
/// step is agreed at now; and neither the step's carry record for that head
/// nor the binding says `not carried`. Then it writes, each once: the
/// `lifts` row with the grant, the binding marked used, the loop's
/// `granted.tsv` row, the answer's timeline line, the question count, the
/// parked step, and last the waiting list without the question. A retry in
/// this run after a failure past the binding finds its `lifts` row and
/// finishes.
///
/// # Errors
/// Says why, writing nothing, when it can't take a grant.
fn settle_on_grant(place: &Settling, mut rows: Vec<WaitingRow>, row: &WaitingRow) -> Verb {
    let Settling {
        run,
        dir,
        table,
        reference,
        pr,
        step,
        head,
    } = *place;
    let no_answer = format!("no answer is recorded for {reference}");
    let mut lifts = parse_lifts(&read_ledger(&run.path(LIFTS))?)?;
    let mut bound = parse_bound(&read_ledger(&dir.join(BOUND))?)?;
    let grants = parse_grants(&read_ledger(&dir.join(GRANTS))?)?;
    let mut granted = parse_granted(&read_ledger(&dir.join(GRANTED))?)?;
    let mut already = settle_reads(run)?;
    let earlier = lifts
        .iter()
        .find(|lift| lift.pr == pr && lift.head == head && lift.question == reference)
        .and_then(|lift| lift.grant.clone());
    let question = cell_text(&row.why);
    let binding = binding_of(&bound, reference, &row.why)
        .or_else(|| {
            earlier.as_ref()?;
            bound.iter().rev().find(|item| {
                item.reference == reference
                    && item.why == question
                    && item.pr == pr
                    && item.head == head
            })
        })
        .cloned()
        .ok_or_else(|| format!("{no_answer}, and {reference} is bound to no PR"))?;
    check_binding(place, &binding, &no_answer)?;
    let loop_id = read_pairs(&run.dir.join(RUN_TSV))
        .get("loop_id")
        .filter(|id| id.as_str() != "-")
        .cloned()
        .ok_or_else(|| format!("{no_answer}, and the run names no loop id"))?;
    let project = project_of(pr).ok_or_else(|| format!("{pr} names no project"))?;
    let grant = grants
        .iter()
        .find(|grant| {
            grant.covers(&loop_id, project)
                && earlier
                    .as_ref()
                    .is_none_or(|earlier| *earlier == grant.grant)
        })
        .cloned()
        .ok_or_else(|| {
            format!("{no_answer}, and no open standing grant of this loop names {project}")
        })?;
    let now = utc_now();
    put_lift(
        &mut lifts,
        Lift {
            pr: pr.to_owned(),
            head: head.to_owned(),
            question: reference.to_owned(),
            grant: Some(grant.grant.clone()),
        },
    );
    run.write(LIFTS, &render_lifts(&lifts))?;
    if mark_used(&mut bound, &binding, &now) {
        write_atomic(&dir.join(BOUND), &render_bound(&bound))?;
    }
    let taken = Granted {
        grant: grant.grant.clone(),
        run: run.dir.display().to_string(),
        reference: reference.to_owned(),
        pr: pr.to_owned(),
        head: head.to_owned(),
    };
    if !granted.contains(&taken) {
        granted.push(taken);
        write_atomic(&dir.join(GRANTED), &render_granted(&granted))?;
    }
    let has = |name: &str| table.get(name).is_some();
    let lifted = Some((pr.to_owned(), head.to_owned()));
    let answer = granted_answer(&grant);
    let (settled, lines_to_write) =
        waiting::settle_lifting(&mut rows, reference, Some(&answer), lifted, &now, &has)?;
    let mut lines = vec![format!("settled\t{reference}")];
    let mut parked = settled.holds;
    release(&mut rows, pr, step, &mut lines, &mut parked);
    lines.push(format!("lift\t{pr}\t{head}"));
    lines.push(format!("grant\t{}", grant.grant));
    let fresh: Vec<_> = lines_to_write
        .into_iter()
        .filter(|line| !written_already(run, line))
        .collect();
    write_logs(run, &fresh)?;
    keep_count(run, reference)?;
    parked.retain(|step| !already.contains(step));
    park(run, &mut already, &parked)?;
    run.save_waiting(&rows)?;
    Ok(Outcome::ok(lines))
}

/// Whether `line`'s text, after its time, is in its step's timeline file
/// already, so a retried settle writes it once.
fn written_already(run: &Run, line: &waiting::LogLine) -> bool {
    let dir = if line.step == "-" {
        run.dir.clone()
    } else {
        run.dir.join("steps").join(&line.step)
    };
    let tail = |text: &str| {
        text.strip_prefix("- ")
            .and_then(|rest| rest.split_once(' '))
            .map(|(_, rest)| rest.to_owned())
    };
    let Some(text) = tail(&line.line) else {
        return false;
    };
    read(&dir.join(TIMELINE_FILE))
        .lines()
        .any(|kept| tail(kept).as_deref() == Some(text.as_str()))
}
