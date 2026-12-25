//! Protocol 2's waiting list (#9166): adds that retry, regain holds or turn
//! an approval row into an author row; `waiting-check`'s settles and partial
//! releases; the `waitlist` line; and `waiting-show`.

use super::{
    Outcome, Run, RunArgs, Verb, WaitingAddArgs,
    binding::Pace,
    issuing::{Numbering, occurrence},
    lifting::loop_dir,
    operator_answers::{consume, drop_marks, hold_run_ledger, settling},
    posting,
    recording::StateLock,
    steps::{dashed, keep_count, park, parked, questions_given, step_local, step_status},
};
use larch_core::implement_epic::{
    evidence::Evidence,
    forge::{ChangeState, Mergeability, RunForge},
    operator_answers::{Answered, shown_as},
    ops::Op,
    scheduler::waiting_line,
    table::{
        StateTable, StepKind, StepState, WaitingKind, WaitingRow, list, one_line, parse_list,
        render_list,
    },
    utc_now,
    waiting::{self, AddedTwo, Change, Request},
};
use std::{fs, io::ErrorKind};

/// The run file recording each question ref an add gave, written before
/// its row, so a retry knows the ref is its own.
pub(super) const ADDS: &str = "adds";

/// Record the new question `row`: in the loop's `questions.tsv`, in `adds`
/// and in the run's question counter.
fn record_add(run: &Run, numbering: &Numbering, row: &WaitingRow) -> Result<(), String> {
    numbering.issue(run, row)?;
    let reference = row.reference.as_str();
    let mut recorded = parse_list(&run.read_kept(ADDS)?);
    if !recorded.iter().any(|item| item == reference) {
        recorded.push(reference.to_owned());
        run.write(ADDS, &render_list(&recorded))?;
    }
    keep_count(run, reference)
}

/// A step's `log.md`, or the run's own for `-`: empty when there is none.
///
/// # Errors
/// Names the file when it is there but can't be read.
pub(super) fn log_text(run: &Run, step: &str) -> Result<String, String> {
    let path = if step == "-" {
        run.dir.join("log.md")
    } else {
        run.dir.join("steps").join(step).join("log.md")
    };
    match fs::read(&path) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Read the run files a protocol-2 add rewrites after its first write,
/// `adds`, `questions` and the loop's `settling`, and `parked`: the steps
/// parked so far.
///
/// # Errors
/// Names the file that can't be read.
pub(super) fn add_reads(run: &Run) -> Result<Vec<String>, String> {
    run.read_kept(ADDS)?;
    questions_given(run)?;
    settling(run)?;
    parked(run)
}

/// Park each step not in `already`, the steps parked before the add.
pub(super) fn park_new(
    run: &Run,
    already: &mut Vec<String>,
    steps: &[String],
) -> Result<(), String> {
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
/// parked, and the lines are logged (a retry whose `ask` the log has writes
/// nothing: it is written last). A kept row writes nothing, but a person
/// row's missing lines.
/// All of it happens under the run's state lock.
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
    let lock = StateLock::take(run, "waiting-add")?;
    add_row_locked(run, &lock, kind, reference, holds, why)
}

/// Ask `why` holding `holds`, unless a listed question asks it already, whose
/// add is then retried: the question's ref either way.
///
/// # Errors
/// As [`add_row`].
pub fn ask_once(run: &Run, holds: &[String], why: &str) -> Result<String, String> {
    add_once(run, holds, why).map(|added| added.reference)
}

/// [`ask_once`], and what its add did.
fn add_once(run: &Run, holds: &[String], why: &str) -> Result<AddedTwo, String> {
    let lock = StateLock::take(run, "waiting-add")?;
    ask_once_locked(run, &lock, holds, why)
}

/// [`ask_once`] for a caller that holds the state lock, and what its add
/// did.
///
/// # Errors
/// As [`add_row`].
pub(super) fn ask_once_locked(
    run: &Run,
    lock: &StateLock,
    holds: &[String],
    why: &str,
) -> Result<AddedTwo, String> {
    let asked = one_line(why);
    let dir = loop_dir(run);
    let mut listed = None;
    for row in run.waiting()? {
        if row.kind != WaitingKind::Question || !shown_as(&asked, &row.why) {
            continue;
        }
        // The epic may show another question in these words, redacted.
        let same = match &dir {
            Some(dir) => occurrence(dir, Some(&run.dir), &row)?.worded(&asked),
            None => row.why == asked,
        };
        if same {
            listed = Some(row);
            break;
        }
    }
    let (reference, holds) = listed.as_ref().map_or(("", holds), |row| {
        (row.reference.as_str(), row.holds.as_slice())
    });
    add_row_locked(run, lock, WaitingKind::Question, reference, holds, why)
}

/// Record what each unfinished person step whose note says nothing of its
/// holds held under an earlier larch (#9773), so that the scheduler's first
/// pass holds it already.
///
/// # Errors
/// As [`person_intent`].
pub(super) fn recover_holds(run: &Run) -> Result<(), String> {
    let table = run.table()?;
    let mut silent = table.steps.iter().filter(|step| {
        table.protocol == 2
            && step.kind == StepKind::Person
            && !step.state.is_finished()
            && waiting::person_holds(&step.note).is_none()
    });
    let Some(first) = silent.next() else {
        return Ok(());
    };
    let lock = StateLock::take(run, "next")?;
    for step in std::iter::once(first).chain(silent) {
        person_intent(run, &lock, &step.name, &[])?;
    }
    Ok(())
}

/// Let the waiting row of the person step `name` hold none when its note in
/// `table` says `holds: -`.
///
/// # Errors
/// Names a run file that can't be read or written.
pub(super) fn let_go(
    run: &Run,
    _lock: &StateLock,
    table: &StateTable,
    name: &str,
) -> Result<(), String> {
    let released = table.get(name).is_some_and(|step| {
        table.protocol == 2
            && step.kind == StepKind::Person
            && waiting::person_holds(&step.note).is_some_and(|held| held.is_empty())
    });
    if !released {
        return Ok(());
    }
    let mut parked = parked(run)?;
    let mut rows = run.waiting()?;
    if let Some(row) = rows
        .iter_mut()
        .find(|row| row.kind == WaitingKind::Person && row.reference == name)
    {
        let holds = std::mem::take(&mut row.holds);
        park_new(run, &mut parked, &holds)?;
        run.save_waiting(&rows)?;
    }
    Ok(())
}

/// Record in the unfinished person step `name`'s note every step it holds
/// (#9773), and give them: its row's, those the note recorded, or with no
/// such record those whose timeline says they were held for it, and
/// `asked`. A recorded `holds: -` let the earlier ones go: only `asked` is
/// held then. A finished step, or one that is no person step, gives `asked`
/// and records nothing.
///
/// # Errors
/// Names a run file that can't be read or written.
pub(super) fn person_intent(
    run: &Run,
    _lock: &StateLock,
    name: &str,
    asked: &[String],
) -> Result<Vec<String>, String> {
    let mut table = run.table()?;
    let Some(step) = table
        .get(name)
        .filter(|step| step.kind == StepKind::Person && !step.state.is_finished())
    else {
        return Ok(asked.to_vec());
    };
    let record = waiting::person_holds(&step.note);
    let released = record.as_ref().is_some_and(Vec::is_empty);
    let recorded: Vec<String> = if let Some(held) = record {
        held.into_iter().map(str::to_owned).collect()
    } else {
        // Every timeline is read before the note is saved: a note that left
        // one out would keep the next pass from reading it.
        let mut held = Vec::new();
        for step in &table.steps {
            if waiting::logged_held_for(&log_text(run, &step.name)?, name) {
                held.push(step.name.clone());
            }
        }
        held
    };
    let rows = run.waiting()?;
    let listed = rows
        .iter()
        .find(|row| !released && row.kind == WaitingKind::Person && row.reference == name)
        .map_or_default(|row| row.holds.clone());
    let mut holds: Vec<String> = Vec::new();
    for held in listed.iter().chain(&recorded).chain(asked) {
        if held != name && table.get(held).is_some() && !holds.contains(held) {
            holds.push(held.clone());
        }
    }
    let note = waiting::note_holding(&step.note, &holds);
    if !holds.is_empty() && note != step.note {
        table.get_mut(name)?.note = note;
        run.save_table(&table)?;
    }
    Ok(holds)
}

/// [`add_row`] for a caller that holds the state lock.
///
/// # Errors
/// As [`add_row`].
pub(super) fn add_row_locked(
    run: &Run,
    lock: &StateLock,
    kind: WaitingKind,
    reference: &str,
    holds: &[String],
    why: &str,
) -> Result<AddedTwo, String> {
    add_reads(run)?;
    let intent = if kind == WaitingKind::Person {
        person_intent(run, lock, reference, holds)?
    } else {
        holds.to_vec()
    };
    let holds = intent.as_slice();
    let table = run.table()?;
    let mut rows = run.waiting()?;
    let recorded = parse_list(&run.read_kept(ADDS)?);
    let mut already = parked(run)?;
    let numbering = if kind == WaitingKind::Question {
        Some(Numbering::take(run)?)
    } else {
        None
    };
    let mut now = utc_now();
    if kind == WaitingKind::Person
        && !rows.iter().any(|row| row.reference == reference)
        && let Some(dir) = loop_dir(run)
    {
        now = Evidence::<Answered>::read(&dir)?.past(reference, &now);
    }
    let request = Request {
        kind,
        reference,
        holds,
        why,
        now: &now,
        given: numbering.as_ref().map_or(0, |held| held.given),
        recorded: &recorded,
    };
    let added = waiting::add_two(&mut rows, &request, &|step| table.get(step).is_some())?;
    // The lines this asking lacks: for a new row, all of them.
    let mut missing = Vec::new();
    for log in &added.logs {
        if added.change == Change::Added
            || !waiting::logged_asking(
                &log_text(run, &log.step)?,
                &added.row.since,
                &added.reference,
                &log.line,
            )
        {
            missing.push(log);
        }
    }
    match added.change {
        Change::Kept if kind != WaitingKind::Person => return Ok(added),
        // The `ask` is written last, so nothing of that add is missing.
        Change::Retried if missing.is_empty() => return Ok(added),
        Change::Kept | Change::Retried => {}
        Change::Added | Change::Changed => {
            if added.change == Change::Added {
                if let Some(numbering) = &numbering {
                    numbering.known()?;
                }
                drop_marks(run, &added.reference)?;
            }
            if let (Change::Added, Some(numbering)) = (added.change, &numbering) {
                record_add(run, numbering, &added.row)?;
            }
            run.save_waiting(&rows)?;
        }
    }
    park_new(run, &mut already, &added.row.holds)?;
    for log in missing {
        run.log(&log.step, &log.line)?;
    }
    Ok(added)
}

/// Log the `ask` that the add of the question `row`, cut short, still owes,
/// before a settle logs its answer: no `ask` may follow the answer. Any other
/// row, and a question whose add this run did not record, owes none. The
/// steps it parks are the row's, which the settle parks as well.
///
/// # Errors
/// As [`add_row`].
pub(super) fn finish_ask(run: &Run, lock: &StateLock, row: &WaitingRow) -> Result<(), String> {
    if row.kind != WaitingKind::Question {
        return Ok(());
    }
    add_row_locked(run, lock, row.kind, &row.reference, &row.holds, &row.why).map(drop)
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
    // A hand-back read again asks of the same post in the same words (#9525).
    let added = if kind == WaitingKind::Question && reference.is_empty() && posting::asks(&args.why)
    {
        add_once(run, &holds, &args.why)?
    } else {
        add_row(run, kind, reference, &holds, &args.why)?
    };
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
    /// Retire this lift question: its PR needs no lift any more.
    Retire(super::lifting::Obsolete),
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

/// Whether the open PR `pr` owes no approval at `head`. The forge answers for
/// whatever head the PR has then, so the PR is read again after it: at
/// another head, or no longer open, or on a failed read, it says nothing.
pub(super) async fn approved_at(forge: &dyn RunForge, pr: &str, head: &str) -> bool {
    matches!(forge.approval_owed(pr).await, Ok(false))
        && forge
            .read_change(pr)
            .await
            .is_ok_and(|now| now.state == ChangeState::Open && now.head == head)
}

/// An approval row: merged or closed settles it; an open PR that is clean,
/// behind or conflicted and owes no approval releases the held steps agreed
/// with it, at the head it has, in their `mr` and `head`.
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
                let own = step.mr.iter().position(|pr| *pr == row.reference);
                step.state == StepState::Agreed
                    && own.and_then(|at| step.head.get(at)) == Some(&change.head)
            })
        })
        .cloned()
        .collect();
    if released.is_empty() {
        return Ok(Checked::Keep);
    }
    let approved = match change.mergeable {
        Mergeability::Clean | Mergeability::Behind | Mergeability::Conflict => {
            approved_at(forge, &row.reference, &change.head).await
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
    run: &Run,
    table: &StateTable,
    row: &WaitingRow,
) -> Result<Checked, String> {
    let settled = match row.kind {
        WaitingKind::Question => {
            return Ok(super::lifting::obsolete(forge, run, table, row)
                .await?
                .map_or(Checked::Keep, Checked::Retire));
        }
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
/// steps, in one list write, recording and logging it as any question. The
/// caller holds the state lock.
fn author_closed(run: &Run, rows: &mut Vec<WaitingRow>, index: usize) -> Result<(), String> {
    let row = rows.remove(index);
    let table = run.table()?;
    let recorded = parse_list(&run.read_kept(ADDS)?);
    let numbering = Numbering::take(run)?;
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
        given: numbering.given,
        recorded: &recorded,
    };
    let added = waiting::add_two(rows, &request, &|step| table.get(step).is_some())?;
    if let Some(question) = rows.pop() {
        rows.insert(index, question);
    }
    numbering.known()?;
    drop_marks(run, &added.reference)?;
    record_add(run, &numbering, &added.row)?;
    run.save_waiting(rows)?;
    for log in &added.logs {
        run.log(&log.step, &log.line)?;
    }
    Ok(())
}

/// Settle the row at `index` as `how`, printing its `settled` line: an
/// approval PR merged writes `merged` into skill steps' heads first, a
/// closed author PR becomes a question. Its held steps join `parked`, the
/// steps parked so far. The caller holds the state lock, and closed a person
/// row's step.
fn settle_row(
    run: &Run,
    rows: &mut Vec<WaitingRow>,
    index: usize,
    how: &str,
    parked: &mut Vec<String>,
) -> Result<String, String> {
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
    Ok(format!(
        "settled {} {} {how} {}",
        row.kind,
        row.reference,
        dashed(&row.holds)
    ))
}

/// Whether `row` and the steps it holds are as they were when the forge was
/// read for it: only then does what the forge said still hold for the row.
pub(super) fn unchanged(
    run: &Run,
    before: &StateTable,
    row: &WaitingRow,
) -> Result<Option<usize>, String> {
    let table = run.table()?;
    let mut read = row.holds.clone();
    if row.kind == WaitingKind::Person {
        read.push(row.reference.clone());
    }
    let same = read.iter().all(|name| before.get(name) == table.get(name));
    Ok(run
        .waiting()?
        .iter()
        .position(|now| now == row)
        .filter(|_| same))
}

/// `waiting-check` under protocol 2: settled rows and partial releases, then
/// the `waitlist` line. It prints no `land` lines: the scheduler does once
/// the hold is gone.
///
/// # Errors
/// Fails on a forge error reading a PR or an issue, or names a run file a
/// settle or a release rewrites that can't be read, before any write.
pub async fn check(forge: &dyn RunForge, run: &Run) -> Result<Vec<String>, String> {
    let rows = run.waiting()?;
    add_reads(run)?;
    let mut lines = Vec::new();
    for row in rows {
        let table = run.table()?;
        let found = check_row(forge, run, &table, &row).await?;
        if matches!(found, Checked::Keep) {
            continue;
        }
        // The ledger lock comes before the state lock.
        let ledger = match &found {
            Checked::Retire(obsolete) => Some(obsolete.hold(&Pace::real()).await?),
            Checked::Settle(_) if row.kind == WaitingKind::Person => hold_run_ledger(run).await?,
            _ => None,
        };
        let lock = StateLock::take(run, "waiting-check")?;
        let Some(index) = unchanged(run, &table, &row)? else {
            continue;
        };
        let mut rows = run.waiting()?;
        let mut parked = add_reads(run)?;
        let mut closed = None;
        match found {
            Checked::Keep => {}
            Checked::Retire(obsolete) => {
                lines.extend(obsolete.retire(run, &lock, &table, &mut rows, &row, &mut parked)?);
            }
            Checked::Release(released) => {
                rows[index].holds.retain(|step| !released.contains(step));
                run.save_waiting(&rows)?;
                park(run, &mut parked, &released)?;
                lines.push(format!("released {} {}", row.reference, released.join(",")));
            }
            Checked::Settle(how) => {
                // The closed issue does what the operator's answer would.
                if row.kind == WaitingKind::Person {
                    consume(run, &row)?;
                }
                // Closed before its row leaves, under one lock: a retry that
                // comes between finds the step finished and holds nothing.
                if row.kind == WaitingKind::Person
                    && run
                        .table()?
                        .get(&row.reference)
                        .is_some_and(|step| !step.state.is_finished())
                {
                    closed = Some(step_local(run, &lock, &row.reference, &Op::Close)?);
                }
                lines.push(settle_row(run, &mut rows, index, how, &mut parked)?);
            }
        }
        drop(lock);
        drop(ledger);
        if let Some((line, effect)) = closed {
            lines.push(line);
            lines.extend(step_status(forge, effect).await);
        }
    }
    lines.push(waiting::waitlist_line(&run.waiting()?));
    Ok(lines)
}
