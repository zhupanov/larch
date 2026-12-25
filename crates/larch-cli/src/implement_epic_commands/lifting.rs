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
    granting::{read_ledger, rewrite},
    issuing::occurrence,
    ledger::{RUN_TSV, read_pairs},
    operator_answers::{
        LedgerLock, binding_of, hold_ledger, hold_ledger_async, lift_begun, mark_settle, pending,
    },
    recording::StateLock,
    steps::{dashed, keep_count, park, settle_reads},
    waitlist::{add_row_locked, approved_at, finish_ask, held_table},
    write_atomic,
};
use larch_core::implement_epic::{
    evidence::{Checked, Evidence},
    forge::{ChangeState, Mergeability, RunForge},
    grants::{Granted, granted_answer},
    operator_answers::{
        Answered, Bound, Carry, Lift, RUN_BOUND, lift_suffix, not_carried_suffix, run_binds,
        run_bound_line, says_not_carried,
    },
    table::{StateTable, StepState, WaitingKind, WaitingRow, list, one_line, project_of},
    timeline::{Answer, Form, is_full_sha},
    utc_now,
    waiting::{self, Change},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// A step's (or the run's) timeline file.
const TIMELINE_FILE: &str = "log.md";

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
/// loop's ledger lock and then the run's state lock, the row is written,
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
    let dir = loop_dir(run).ok_or_else(|| {
        "waiting-add refused: --lift needs the run's loop, which holds its bindings".to_owned()
    })?;
    let _ledger = hold_ledger(pace, &dir).map_err(|why| format!("{why}: nothing added"))?;
    let lock = StateLock::take(run, "waiting-add")?;
    let table = held_table(run, &holds)?;
    let (step, head) =
        agreed_head(&table, &holds, pr).map_err(|why| format!("waiting-add refused: {why}"))?;
    let mut why = format!("{}{}", one_line(&args.why), lift_suffix(pr, &head));
    let newest =
        newest_carry(run, &step, pr).map_err(|why| format!("waiting-add refused: {why}"))?;
    if let Some((carry, file)) = newest
        && carry.not_carried.is_some()
        && carry.to == head
    {
        why.push_str(&not_carried_suffix(&carry, &file.display().to_string()));
    }
    let reference = if args.reference == "-" {
        ""
    } else {
        args.reference.as_str()
    };
    let own = read_ledger(&run.dir.join(RUN_BOUND))?;
    let bound = Evidence::<Bound>::read(&dir)?;
    let added = add_row_locked(run, &lock, kind, reference, &holds, &why)?;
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
    if let Some(next) = bound.with_once(row) {
        rewrite(&next)?;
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
/// Under the loop's ledger lock and then the run's state lock, the answer the settle takes for `<q>` must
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
    let dir = loop_dir(run);
    let _ledger = match &dir {
        Some(dir) => Some(hold_ledger(pace, dir).map_err(refused)?),
        None => None,
    };
    let lock = StateLock::take(run, reference).map_err(refused)?;
    let mut rows = run.waiting()?;
    let row = rows
        .iter()
        .find(|row| row.reference == reference)
        .cloned()
        .ok_or_else(|| format!("`{reference}` is not on the waiting list"))?;
    if row.kind != WaitingKind::Question {
        return Err(refused(format!("{reference} is no question")));
    }
    let dir = dir.ok_or_else(|| refused("the run has no loop, so no lift of one PR".to_owned()))?;
    let table = run.table()?;
    let (step, head) = agreed_head(&table, &row.holds, pr).map_err(refused)?;
    let answered = Evidence::<Answered>::read(&dir)?;
    let asked = occurrence(&dir, Some(&run.dir), &row).map_err(refused)?;
    if pending(&dir, &answered, &asked).map_err(refused)?.is_some()
        && !lift_begun(&dir, Some(&run.dir), &asked).map_err(refused)?
    {
        return Err(refused(format!(
            "a settle of {reference} was cut short after it used the answer: finish it without --lift"
        )));
    }
    let lifts = Evidence::<Lift>::read(&run.dir).map_err(|why| refused(why.into()))?;
    let earlier = lifts.of(pr).ok();
    let taken = || answered.lifting(&asked, earlier.as_ref()?);
    let Some(answer) = answered.to(&asked).or_else(taken) else {
        let settling = Settling {
            run,
            dir: &dir,
            table: &table,
            reference,
            pr,
            step: &step,
            head: &head,
        };
        return settle_on_grant(&settling, &lock, rows, &row).map_err(refused);
    };
    let bound = Evidence::<Bound>::read(&dir)?;
    let binding = binding_of(&dir, &bound, &asked)
        .map_err(refused)?
        .or_else(|| bound.behind(earlier.as_ref()?, &row.why))
        .ok_or_else(|| refused(format!("{reference} is bound to no PR")))?;
    let lift = lifts.by_answer(&answer, &binding, pr).map_err(refused)?;
    if binding.head != head {
        return Err(refused(format!(
            "{step} is agreed at {head} now, not the bound {}: ask again",
            binding.head
        )));
    }
    let now = utc_now();
    let mut already = settle_reads(run).map_err(refused)?;
    let has = |name: &str| table.get(name).is_some();
    let lifted = Some((pr.to_owned(), head.clone()));
    let words = Some(answer.answer.as_str());
    let (settled, logs) = waiting::settle_lifting(&mut rows, reference, words, lifted, &now, &has)?;
    let mut lines = vec![format!("settled\t{reference}")];
    let mut parked = settled.holds;
    release(&mut rows, pr, &step, &mut lines, &mut parked);
    lines.push(format!("lift\t{pr}\t{head}"));
    finish_ask(run, &lock, &row).map_err(refused)?;
    // The row leaves last, once its lift and answer are recorded: a settle
    // cut short is made again and writes only what is missing. Its mark comes
    // first: until the row is gone, the question takes no other answer.
    let used = if answer.open() { &now } else { &answer.used };
    mark_settle(&dir, &run.dir.display().to_string(), &row, used, true)?;
    rewrite(&lift)?;
    for line in &logs {
        log_answer(run, line)?;
    }
    keep_count(run, reference)?;
    parked.retain(|step| !already.contains(step));
    park(run, &mut already, &parked)?;
    rewrite(&answered.using(&answer, used))?;
    if let Some(next) = bound.using(&binding, &now) {
        rewrite(&next)?;
    }
    run.save_waiting(&rows)?;
    Ok(Outcome::ok(lines))
}

/// A lift question that a fresh forge read made obsolete (#9773): its PR
/// merged, or is approved in the normal way at the head the question was
/// bound to.
pub(super) struct Obsolete {
    dir: PathBuf,
    pr: String,
    head: String,
    how: &'static str,
}

/// Whether the question `row` asks for a lift that nothing needs any more.
/// That is a question bound to a PR of a step it holds, at that step's head
/// for the PR; no answer to it is recorded that a settle must still take or,
/// cut short, finish with, and no lift was taken on it; and the forge, read now, says the PR merged,
/// or is open at that head, not blocked, with no approval owed. An approval
/// that can't be read keeps the question.
///
/// # Errors
/// Fails on a forge error reading the PR, or names a ledger that proves
/// nothing.
pub(super) async fn obsolete(
    forge: &dyn RunForge,
    run: &Run,
    table: &StateTable,
    row: &WaitingRow,
) -> Result<Option<Obsolete>, String> {
    let Some(dir) = loop_dir(run) else {
        return Ok(None);
    };
    let Some((pr, head)) = still_asked(run, &dir, row)? else {
        return Ok(None);
    };
    let change = forge
        .read_change(&pr)
        .await
        .map_err(|error| error.to_string())?;
    let at_head = |name: &String| {
        table.get(name).is_some_and(|step| {
            let own = step.mr.iter().position(|item| *item == pr);
            own.and_then(|at| step.head.get(at)) == Some(&head)
        })
    };
    let how = match change.state {
        ChangeState::Merged if row.holds.iter().any(at_head) => "merged",
        ChangeState::Open
            if change.head == head
                && matches!(
                    change.mergeable,
                    Mergeability::Clean | Mergeability::Behind | Mergeability::Conflict
                )
                && agreed_head(table, &row.holds, &pr).is_ok_and(|(_, agreed)| agreed == head)
                && approved_at(forge, &pr, &head).await =>
        {
            "approved"
        }
        _ => return Ok(None),
    };
    Ok(Some(Obsolete { dir, pr, head, how }))
}

/// The PR and head that the question `row` is bound to, while no recorded
/// answer and no lift of this run speaks for it. A retirement cut short
/// after it used the binding is found again by the used binding.
fn still_asked(
    run: &Run,
    dir: &Path,
    row: &WaitingRow,
) -> Result<Option<(String, String)>, String> {
    let bound = Evidence::<Bound>::read(dir)?;
    let asked = occurrence(dir, Some(&run.dir), row)?;
    let Some(binding) = bound.asked(&asked) else {
        return Ok(None);
    };
    let answered = Evidence::<Answered>::read(dir)?;
    let lifts = Evidence::<Lift>::read(&run.dir)?;
    let lifted = lifts
        .of(&binding.pr)
        .is_ok_and(|lift| (&lift.question, &lift.head) == (&binding.reference, &binding.head));
    if lifted || answered.to(&asked).is_some() || pending(dir, &answered, &asked)?.is_some() {
        return Ok(None);
    }
    Ok(Some((binding.pr.clone(), binding.head.clone())))
}

impl Obsolete {
    /// Take the ledger lock that [`Obsolete::retire`] needs.
    ///
    /// # Errors
    /// Says why it can't be taken.
    pub(super) async fn hold(&self, pace: &Pace) -> Result<LedgerLock, String> {
        hold_ledger_async(pace, &self.dir)
            .await
            .map_err(|why| format!("{why}: nothing retired"))
    }

    /// Retire the question `row` under the ledger lock and the state lock:
    /// its binding is marked used, its settle is logged with a note that no
    /// lift was taken, and last it leaves `rows`, so a retirement cut short
    /// is made again. An answer or a lift recorded meanwhile keeps it.
    ///
    /// # Errors
    /// Names a file that can't be read or written.
    pub(super) fn retire(
        &self,
        run: &Run,
        lock: &StateLock,
        table: &StateTable,
        rows: &mut Vec<WaitingRow>,
        row: &WaitingRow,
        parked: &mut Vec<String>,
    ) -> Result<Vec<String>, String> {
        let Self { dir, pr, head, how } = self;
        if still_asked(run, dir, row)? != Some((pr.clone(), head.clone())) {
            return Ok(Vec::new());
        }
        finish_ask(run, lock, row)?;
        let reference = row.reference.as_str();
        let now = utc_now();
        let asked = occurrence(dir, Some(&run.dir), row)?;
        // A lift's mark that an earlier run left becomes this run's, so that
        // its checkpoint drops it with the row.
        if lift_begun(dir, None, &asked)? {
            mark_settle(dir, &run.dir.display().to_string(), row, &now, true)?;
        }
        let bound = Evidence::<Bound>::read(dir)?;
        if let Some(next) = bound
            .to(&asked)
            .and_then(|binding| bound.using(&binding, &now))
        {
            rewrite(&next)?;
        }
        let has = |name: &str| table.get(name).is_some();
        let (_, mut logs) = waiting::settle_recorded(rows, reference, None, &now, &has)?;
        let text = format!("{reference} retired: {pr} at {head} {how}; no lift was taken");
        logs.push(waiting::LogLine {
            step: waiting::log_step(&row.holds, &has),
            line: larch_core::implement_epic::timeline::line(&now, "note", &text),
        });
        for log in &logs {
            let written = super::waitlist::log_text(run, &log.step)?;
            if !waiting::has_logged(&written, &log.line) {
                run.log(&log.step, &log.line)?;
            }
        }
        keep_count(run, reference)?;
        park(run, parked, &row.holds)?;
        run.save_waiting(rows)?;
        Ok(vec![format!(
            "settled question {reference} {how} {}",
            dashed(&row.holds)
        )])
    }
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

/// Why `binding` can't be settled on a grant: bound to another PR, at
/// another head than the step is agreed at now, or `not carried` by the
/// binding or the step's carry record for that head.
fn check_binding(
    place: &Settling,
    binding: &Checked<Bound>,
    no_answer: &str,
) -> Result<(), String> {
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
/// names the PR's project in the operator's explicit instruction (#9523); the
/// question was bound to the PR at the head the step is agreed at now; and neither the step's carry record for that head
/// nor the binding says `not carried`. Then it writes, each once: the
/// `lifts` row with the grant, the binding marked used, the loop's
/// `granted.tsv` row, the answer's timeline line, the question count, the
/// parked step, and last the waiting list without the question. A retry in
/// this run after a failure past the binding finds its `lifts` row and
/// finishes, on the grant given since when the row's is in other words, whose
/// answer then replaces the earlier one in the timeline.
///
/// # Errors
/// Says why, writing nothing, when it can't take a grant.
fn settle_on_grant(
    place: &Settling,
    lock: &StateLock,
    mut rows: Vec<WaitingRow>,
    row: &WaitingRow,
) -> Verb {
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
    let lifts = Evidence::<Lift>::read(&run.dir)?;
    let bound = Evidence::<Bound>::read(dir)?;
    let grants = Evidence::read(dir)?;
    let granted = Evidence::<Granted>::read(dir)?;
    let mut already = settle_reads(run)?;
    let earlier = lifts
        .of(pr)
        .ok()
        .filter(|lift| lift.head == head && lift.question == reference && lift.grant.is_some());
    let binding = binding_of(dir, &bound, &occurrence(dir, Some(&run.dir), row)?)?
        .or_else(|| bound.behind(earlier.as_ref()?, &row.why))
        .ok_or_else(|| format!("{no_answer}, and {reference} is bound to no PR"))?;
    check_binding(place, &binding, &no_answer)?;
    let loop_id = read_pairs(&run.dir.join(RUN_TSV))
        .get("loop_id")
        .filter(|id| id.as_str() != "-")
        .cloned()
        .ok_or_else(|| format!("{no_answer}, and the run names no loop id"))?;
    let project = project_of(pr).ok_or_else(|| format!("{pr} names no project"))?;
    let earlier = earlier.as_ref().and_then(|lift| lift.grant.as_deref());
    let grant = grants
        .taking(&loop_id, project, earlier)
        .map_err(|why| format!("{no_answer}, and {why}"))?;
    finish_ask(run, lock, row)?;
    let now = utc_now();
    mark_settle(dir, &run.dir.display().to_string(), row, &now, true)?;
    rewrite(&lifts.by_grant(&grant, &binding))?;
    if let Some(next) = bound.using(&binding, &now) {
        rewrite(&next)?;
    }
    let taken = Granted {
        grant: grant.grant.clone(),
        run: run.dir.display().to_string(),
        reference: reference.to_owned(),
        pr: pr.to_owned(),
        head: head.to_owned(),
    };
    if let Some(next) = granted.with_once(taken) {
        rewrite(&next)?;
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
    for line in &lines_to_write {
        log_answer(run, line)?;
    }
    keep_count(run, reference)?;
    parked.retain(|step| !already.contains(step));
    park(run, &mut already, &parked)?;
    run.save_waiting(&rows)?;
    Ok(Outcome::ok(lines))
}

/// Log the answer in `line` once: an earlier attempt's line for the same
/// question, PR and head stays when it says the same, else `line` replaces
/// it, since the settle goes on with another grant.
///
/// # Errors
/// Names a timeline file that can't be read or written.
fn log_answer(run: &Run, line: &waiting::LogLine) -> Result<(), String> {
    let dir = if line.step == "-" {
        run.dir.clone()
    } else {
        run.dir.join("steps").join(&line.step)
    };
    let path = dir.join(TIMELINE_FILE);
    let log = read_ledger(&path)?;
    let answer = answer_in(&line.line);
    let same = |kept: &str| {
        answer_in(kept)
            .zip(answer.as_ref())
            .is_some_and(|(kept, new)| kept.question == new.question && kept.lifts == new.lifts)
    };
    let (earlier, others): (Vec<&str>, Vec<&str>) = log.lines().partition(|kept| same(kept));
    match earlier[..] {
        [] => run.log(&line.step, &line.line),
        [kept] if answer_in(kept) == answer => Ok(()),
        _ => {
            let mut text = String::new();
            for kept in others.into_iter().chain([line.line.as_str()]) {
                text.push_str(kept);
                text.push('\n');
            }
            write_atomic(&path, &text)
        }
    }
}

/// The answer a timeline line logs, if it is an `answer` line.
fn answer_in(line: &str) -> Option<Answer> {
    let (_, entry) = line.strip_prefix("- ")?.split_once(' ')?;
    Answer::parse(entry.strip_prefix("answer: ")?)
}
