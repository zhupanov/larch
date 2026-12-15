//! Protocol 2's questions and answers ledger (#9159).
//!
//! `loop-answer` records the operator's words with the question they
//! answer, between sessions and while one runs, and `waiting-settle` takes
//! them back, both under the loop's ledger lock.

use super::{
    binding::Pace,
    ledger::{self, questions, session_run},
    locks::{try_lock, unlock},
    write_atomic,
};
use larch_adapters::runtime::LarchRuntime;
use larch_core::implement_epic::{
    looping::recorded_entry,
    operator_answers::{
        ANSWERED, ASKED, Answered, LEDGER_LOCK, answer_for, answered_already, in_answers_md,
        parse_answered, parse_asked, render_answered,
    },
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// How long a writer waits for the ledger lock, in seconds.
const LEDGER_LOCK_WAIT_SECONDS: u64 = 30;

fn read(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).unwrap_or_default()
}

/// The loop directory's ledger lock, held until dropped.
pub struct LedgerLock {
    path: PathBuf,
    line: String,
}

impl Drop for LedgerLock {
    fn drop(&mut self) {
        unlock(&self.path, &self.line);
    }
}

/// Take the loop directory `dir`'s ledger lock, polling every second for up
/// to [`LEDGER_LOCK_WAIT_SECONDS`] of `pace`. Every writer of the loop
/// directory's ledgers takes it; it is not the loop lock of `loop-start`.
///
/// # Errors
/// `the ledger lock <path> <why>` when it can't be taken.
pub fn hold_ledger(pace: &Pace, dir: &Path) -> Result<LedgerLock, String> {
    let path = dir.join(LEDGER_LOCK);
    let line = format!("{} ledger of {}\n", std::process::id(), dir.display());
    let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
    let start = pace.now();
    loop {
        let taken = try_lock(&path, &line)
            .map_err(|why| format!("the ledger lock {} can't be taken: {why}", path.display()))?;
        if taken {
            return Ok(LedgerLock { path, line });
        }
        let waited = u64::try_from(pace.now() - start).unwrap_or(0);
        if waited >= LEDGER_LOCK_WAIT_SECONDS {
            let holder = fs::read_to_string(&path).unwrap_or_default();
            return Err(format!(
                "the ledger lock {} is held by {}",
                path.display(),
                holder.trim()
            ));
        }
        runtime.block_on(pace.sleep(1));
    }
}

/// The question a protocol-2 `loop-answer` answers: the run that asked it
/// and its text, and whether a session runs.
struct Found {
    run: String,
    question: String,
    running: bool,
}

/// Find `reference`'s question in the loop directory `dir`: in `asked.tsv`
/// between sessions; while a session runs (its ledger line's verdict `-`
/// and no `asked.tsv`), among the question rows of that session's run.
fn find_question(dir: &Path, reference: &str) -> Result<Found, String> {
    let rows = ledger::ledger(dir)?;
    let asked = dir.join(ASKED);
    match rows.last() {
        Some(last) if last.verdict == "-" && !asked.exists() => {
            let epic = read(dir, "epic").trim().to_owned();
            let n = last.session;
            let run = session_run(dir, None, &epic, n, &last.id).ok_or_else(|| {
                format!(
                    "{} asked no question, and session {n} has no run under way to answer one in",
                    dir.display()
                )
            })?;
            let row = questions(Some(&run))
                .into_iter()
                .find(|row| row.reference == reference)
                .ok_or_else(|| {
                    format!(
                        "session {n}'s run asks no {reference}: {}/waiting.tsv has no such question row",
                        run.display()
                    )
                })?;
            Ok(Found {
                run: run.display().to_string(),
                question: row.why,
                running: true,
            })
        }
        _ => {
            let rows = parse_asked(&read(dir, ASKED))?;
            let row = rows
                .into_iter()
                .find(|row| row.reference == reference)
                .ok_or_else(|| format!("the last end asked no {reference}"))?;
            Ok(Found {
                run: row.run,
                question: row.question,
                running: false,
            })
        }
    }
}

/// Protocol 2's `loop-answer`: record `answer` verbatim, with the question
/// it answers, in `answered.tsv`, and between sessions in `answers.md`.
///
/// # Errors
/// Refuses a blank answer, a ref not asked, a second open answer, and a
/// ledger lock that can't be taken; each leaves both files unchanged.
pub fn record(
    dir: &Path,
    reference: &str,
    answer: &str,
    pace: &Pace,
) -> Result<Vec<String>, String> {
    if answer.trim().is_empty() {
        return Err(format!("an answer to {reference} needs words"));
    }
    let _lock = hold_ledger(pace, dir).map_err(|why| format!("{why}: nothing recorded"))?;
    let found = find_question(dir, reference)?;
    let before = read(dir, ANSWERED);
    let mut rows = parse_answered(&before)?;
    let answers = read(dir, "answers.md");
    if answered_already(&rows, &found.run, reference)
        || (!found.running && in_answers_md(&answers, reference))
    {
        return Err(format!("{reference} is answered already"));
    }
    rows.push(Answered::new(
        &found.run,
        reference,
        answer,
        &found.question,
    ));
    write_atomic(&dir.join(ANSWERED), &render_answered(&rows))?;
    if !found.running {
        let entry = recorded_entry(reference, &found.question, answer);
        if let Err(why) = write_atomic(&dir.join("answers.md"), &format!("{answers}{entry}")) {
            let _ = write_atomic(&dir.join(ANSWERED), &before);
            return Err(why);
        }
    }
    Ok(vec![format!("answered\t{reference}")])
}

/// Settle a question row of protocol 2 asking `question` as `<q>`: under
/// the loop directory `dir`'s ledger lock, `settle` is given the recorded
/// answer (the newest open one with that ref and question, whatever run
/// asked it), or none, and once it succeeds the answer is marked used at
/// `now`. With no loop directory there is no recorded answer.
///
/// # Errors
/// A ledger lock that can't be taken, a malformed `answered.tsv`, or
/// `settle`'s error; nothing is marked used on an error.
pub fn settle_question<T>(
    pace: &Pace,
    dir: Option<&Path>,
    reference: &str,
    question: &str,
    now: &str,
    settle: impl FnOnce(Option<&str>) -> Result<T, String>,
) -> Result<T, String> {
    let Some(dir) = dir else {
        return settle(None);
    };
    let _lock = hold_ledger(pace, dir).map_err(|why| format!("{why}: nothing settled"))?;
    let mut rows = parse_answered(&read(dir, ANSWERED))?;
    let Some(index) = answer_for(&rows, reference, question) else {
        return settle(None);
    };
    let settled = settle(Some(&rows[index].answer))?;
    now.clone_into(&mut rows[index].used);
    write_atomic(&dir.join(ANSWERED), &render_answered(&rows))?;
    Ok(settled)
}
