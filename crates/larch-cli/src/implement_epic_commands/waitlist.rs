//! Protocol 2's waiting list (#9166): adds that retry, regain holds or turn
//! an approval row into an author row; `waiting-check`'s settles and partial
//! releases; the `waitlist` line; and `waiting-show`.

use super::{
    Outcome, Run, RunArgs, Verb, WaitingAddArgs,
    steps::{dashed, keep_count, park, parked, questions_given, step_op},
};
use larch_core::implement_epic::{
    forge::{ChangeState, Mergeability, RunForge},
    ops::Op,
    scheduler::waiting_line,
    table::{StateTable, StepState, WaitingKind, WaitingRow, list, parse_list, render_list},
    utc_now,
    waiting::{self, AddedTwo, Change, Request},
};
use std::{fs, io::ErrorKind};

/// The run file recording each question ref an add gave, written before
/// its row, so a retry knows the ref is its own.
const ADDS: &str = "adds";

/// Record a new question's ref in `adds` and the run's question counter.
fn record_add(run: &Run, reference: &str) -> Result<(), String> {
    let mut recorded = parse_list(&run.read_kept(ADDS)?);
    if !recorded.iter().any(|item| item == reference) {
        recorded.push(reference.to_owned());
        run.write(ADDS, &render_list(&recorded))?;
    }
    keep_count(run, reference)
}

/// A step's `log.md`, or the run's own for `-`.
fn log_text(run: &Run, step: &str) -> String {
    let path = if step == "-" {
        run.dir.join("log.md")
    } else {
        run.dir.join("steps").join(step).join("log.md")
    };
    fs::read_to_string(path).unwrap_or_default()
}

/// Read the run files a protocol-2 add rewrites after its first write,
/// `adds` and `questions`, and `parked`: the steps parked so far.
///
/// # Errors
/// Names the file that can't be read.
pub(super) fn add_reads(run: &Run) -> Result<Vec<String>, String> {
    run.read_kept(ADDS)?;
    questions_given(run)?;
    parked(run)
}

/// Park each step not in `already`, the steps parked before the add.
fn park_new(run: &Run, already: &mut Vec<String>, steps: &[String]) -> Result<(), String> {
    let new: Vec<String> = steps
        .iter()
        .filter(|step| !already.contains(step))
        .cloned()
        .collect();
    if new.is_empty() {
        return Ok(());
    }
    park(run, already, &new)
}

/// Protocol 2's add: a new question's ref goes into `adds` before its row,
/// then the row is written, each step of a new, changed or retried row is
/// parked, and the lines are logged (a retry's `ask` only where the log
/// lacks it). A kept row writes nothing.
///
/// # Errors
/// Refuses an empty ref for a non-question, or names a file it rewrites
/// that can't be read, before any write, or one that could not be written.
pub fn add_row(
    run: &Run,
    kind: WaitingKind,
    reference: &str,
    holds: &[String],
    why: &str,
) -> Result<AddedTwo, String> {
    let table = run.table()?;
    let mut rows = run.waiting()?;
    let recorded = parse_list(&run.read_kept(ADDS)?);
    let mut already = parked(run)?;
    let now = utc_now();
    let request = Request {
        kind,
        reference,
        holds,
        why,
        now: &now,
        given: questions_given(run)?,
        recorded: &recorded,
    };
    let added = waiting::add_two(&mut rows, &request, &|step| table.get(step).is_some())?;
    match added.change {
        Change::Kept => return Ok(added),
        Change::Retried => {}
        Change::Added | Change::Changed => {
            if added.change == Change::Added && kind == WaitingKind::Question {
                record_add(run, &added.reference)?;
            }
            run.save_waiting(&rows)?;
        }
    }
    park_new(run, &mut already, &added.row.holds)?;
    for log in &added.logs {
        if added.change == Change::Retried
            && waiting::logged_since_answer(&log_text(run, &log.step), &added.reference, &log.line)
        {
            continue;
        }
        run.log(&log.step, &log.line)?;
    }
    Ok(added)
}

/// The run's table, once every step `holds` names is in it.
///
/// # Errors
/// `waiting-add refused: no step <step>` for the first that is not.
pub(super) fn held_table(run: &Run, holds: &[String]) -> Result<StateTable, String> {
    let table = run.table()?;
    if let Some(step) = holds.iter().find(|step| table.get(step).is_none()) {
        return Err(format!("waiting-add refused: no step {step}"));
    }
    Ok(table)
}

/// `waiting-add` under protocol 2: an author's ref is its PR, every held
/// step is in the table, and the line says what the add did.
///
/// # Errors
/// Refuses as the rules say, writing nothing.
pub fn waiting_add(run: &Run, kind: WaitingKind, args: &WaitingAddArgs) -> Verb {
    let holds = list(&args.holds);
    if kind == WaitingKind::Author {
        super::steps::check_author(run, &args.reference, &holds)?;
    }
    held_table(run, &holds)?;
    let reference = if kind == WaitingKind::Question && args.reference == "-" {
        ""
    } else {
        args.reference.as_str()
    };
    let added = add_row(run, kind, reference, &holds, &args.why)?;
    let line = match added.change {
        Change::Added => format!("waiting {} added", added.reference),
        Change::Kept => format!("waiting {} kept", added.reference),
        Change::Retried | Change::Changed => format!(
            "waiting {} {} {}",
            added.row.kind,
            added.reference,
            dashed(&added.row.holds)
        ),
    };
    Ok(Outcome::ok(vec![line]))
}

/// `waiting-show`: each row in full, in list order. It calls no forge and
/// writes nothing; a missing list is empty, an unreadable one an error.
pub fn waiting_show(args: &RunArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let path = run.dir.join("waiting.tsv");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let rows = larch_core::implement_epic::table::parse_waiting_for(&text, run.protocol()?)
        .map_err(|why| format!("{}: {why}", path.display()))?;
    Ok(Outcome::ok(rows.iter().map(waiting_line).collect()))
}

/// What `waiting-check` makes of one row.
enum Checked {
    Keep,
    /// Release these held steps; the row keeps the rest.
    Release(Vec<String>),
    Settle(&'static str),
}

async fn read_state(forge: &dyn RunForge, pr: &str) -> Result<ChangeState, String> {
    forge
        .read_change(pr)
        .await
        .map(|change| change.state)
        .map_err(|error| error.to_string())
}

async fn issue_closed(forge: &dyn RunForge, issue: &str) -> Result<bool, String> {
    forge
        .read_issue(issue)
        .await
        .map(|issue| !issue.open)
        .map_err(|error| error.to_string())
}

/// An approval row: merged or closed settles it; an open PR that the forge
/// would merge, or that is only behind or conflicted and owes no approval,
/// releases the held steps agreed with it in their `mr`.
async fn check_approval(
    forge: &dyn RunForge,
    table: &StateTable,
    row: &WaitingRow,
) -> Result<Checked, String> {
    let change = forge
        .read_change(&row.reference)
        .await
        .map_err(|error| error.to_string())?;
    match change.state {
        ChangeState::Merged => return Ok(Checked::Settle("merged")),
        ChangeState::Closed => return Ok(Checked::Settle("closed")),
        ChangeState::Open => {}
    }
    let released: Vec<String> = row
        .holds
        .iter()
        .filter(|step| {
            table.get(step).is_some_and(|step| {
                step.state == StepState::Agreed && step.mr.contains(&row.reference)
            })
        })
        .cloned()
        .collect();
    if released.is_empty() {
        return Ok(Checked::Keep);
    }
    let approved = match change.mergeable {
        Mergeability::Clean => true,
        // A failed read leaves the row waiting.
        Mergeability::Behind | Mergeability::Conflict => {
            matches!(forge.approval_owed(&row.reference).await, Ok(false))
        }
        Mergeability::ReviewRequired(_) | Mergeability::Pending => false,
    };
    Ok(if !approved {
        Checked::Keep
    } else if released.len() == row.holds.len() {
        Checked::Settle("approved")
    } else {
        Checked::Release(released)
    })
}

async fn check_row(
    forge: &dyn RunForge,
    table: &StateTable,
    row: &WaitingRow,
) -> Result<Checked, String> {
    let settled = match row.kind {
        WaitingKind::Question => None,
        WaitingKind::Approval => return check_approval(forge, table, row).await,
        // Only the author settles an author row, however mergeable its PR.
        WaitingKind::Author => match read_state(forge, &row.reference).await? {
            ChangeState::Merged => Some("merged"),
            ChangeState::Closed => Some("closed"),
            ChangeState::Open => None,
        },
        WaitingKind::Decision => issue_closed(forge, &row.reference)
            .await?
            .then_some("closed"),
        WaitingKind::Person => match table
            .get(&row.reference)
            .and_then(|step| step.issue.clone())
        {
            Some(issue) => issue_closed(forge, &issue).await?.then_some("closed"),
            None => None,
        },
    };
    Ok(settled.map_or(Checked::Keep, Checked::Settle))
}

/// Replace a closed author row at `index` with a question holding its
/// steps, in one list write, recording and logging it as any question.
fn author_closed(run: &Run, rows: &mut Vec<WaitingRow>, index: usize) -> Result<(), String> {
    let row = rows.remove(index);
    let table = run.table()?;
    let recorded = parse_list(&run.read_kept(ADDS)?);
    let now = utc_now();
    let why = format!(
        "{} was closed unmerged by its author: drop {}, or what?",
        row.reference,
        dashed(&row.holds)
    );
    let request = Request {
        kind: WaitingKind::Question,
        reference: "",
        holds: &row.holds,
        why: &why,
        now: &now,
        given: questions_given(run)?,
        recorded: &recorded,
    };
    let added = waiting::add_two(rows, &request, &|step| table.get(step).is_some())?;
    if let Some(question) = rows.pop() {
        rows.insert(index, question);
    }
    record_add(run, &added.reference)?;
    run.save_waiting(rows)?;
    for log in &added.logs {
        run.log(&log.step, &log.line)?;
    }
    Ok(())
}

/// Settle the row at `index` as `how`, printing its `settled` line: an
/// approval PR merged writes `merged` into skill steps' heads first, a
/// closed author PR becomes a question, and a person row closes its step.
/// Its held steps join `parked`, the steps parked so far.
async fn settle_row(
    forge: &dyn RunForge,
    run: &Run,
    rows: &mut Vec<WaitingRow>,
    index: usize,
    how: &str,
    parked: &mut Vec<String>,
) -> Result<Vec<String>, String> {
    let row = rows[index].clone();
    if row.kind == WaitingKind::Approval && how == "merged" {
        let mut table = run.table()?;
        if waiting::merged_into_heads(&mut table, &row.reference) {
            run.save_table(&table)?;
        }
    }
    if row.kind == WaitingKind::Author && how == "closed" {
        author_closed(run, rows, index)?;
    } else {
        rows.remove(index);
        run.save_waiting(rows)?;
    }
    park(run, parked, &row.holds)?;
    let mut lines = vec![format!(
        "settled {} {} {how} {}",
        row.kind,
        row.reference,
        dashed(&row.holds)
    )];
    if row.kind == WaitingKind::Person
        && run
            .table()?
            .get(&row.reference)
            .is_some_and(|step| !step.state.is_finished())
    {
        lines.extend(step_op(forge, run, &row.reference, &Op::Close).await?.lines);
    }
    Ok(lines)
}

/// `waiting-check` under protocol 2: settled rows and partial releases, then
/// the `waitlist` line. It prints no `land` lines: the scheduler does once
/// the hold is gone.
///
/// # Errors
/// Fails on a forge error reading a PR or an issue, or names a run file a
/// settle or a release rewrites that can't be read, before any write.
pub async fn check(forge: &dyn RunForge, run: &Run) -> Result<Vec<String>, String> {
    let mut rows = run.waiting()?;
    let mut parked = add_reads(run)?;
    let mut lines = Vec::new();
    let mut index = 0;
    while index < rows.len() {
        let table = run.table()?;
        let row = rows[index].clone();
        match check_row(forge, &table, &row).await? {
            Checked::Keep => index += 1,
            Checked::Release(released) => {
                rows[index].holds.retain(|step| !released.contains(step));
                run.save_waiting(&rows)?;
                park(run, &mut parked, &released)?;
                lines.push(format!("released {} {}", row.reference, released.join(",")));
                index += 1;
            }
            Checked::Settle(how) => {
                let before = rows.len();
                lines.extend(settle_row(forge, run, &mut rows, index, how, &mut parked).await?);
                // A closed author row's question took its place.
                if rows.len() == before {
                    index += 1;
                }
            }
        }
    }
    run.save_waiting(&rows)?;
    lines.push(waiting::waitlist_line(&rows));
    Ok(lines)
}
