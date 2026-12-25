//! Protocol 2's questions and answers ledger (#9159).
//!
//! `loop-answer` records the operator's words with the question they
//! answer, between sessions and while one runs, and `waiting-settle` takes
//! them back, both under the loop's ledger lock.

use super::{
    Run,
    binding::Pace,
    granting::{put_back, read_ledger, rewrite},
    issuing::{occurrence, occurrence_asked},
    ledger::{self, questions, session_run},
    lifting::loop_dir,
    locks::{try_lock, unlock},
    origins::take_input,
    recording::RecordLock,
    write_atomic,
};
use larch_adapters::runtime::LarchRuntime;
use larch_core::implement_epic::{
    evidence::Evidence,
    grants::answer_by,
    looping::recorded_entry,
    operator_answers::{
        ASKED, Answered, Bound, LEDGER_LOCK, Occurrence, grant_of, in_answers_md, lift_suffix,
        parse_asked,
    },
    origins::Input,
    table::WaitingRow,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// How long a writer waits for the ledger lock, in seconds.
const LEDGER_LOCK_WAIT_SECONDS: u64 = 30;

/// The loop directory's marks of settles under way: `<ref>\t<since>\t<why>`
/// of the row and the time its answer was used, a line each. It is written
/// under [`SETTLING_LOCK`]. A line outlives only a settle cut short after
/// it used the answer, and never the next add of its ref.
const SETTLING: &str = "settling";

/// The lock around each read and rewrite of `settling`, which the loop's runs
/// share while each holds only its own state lock. It is taken last, after
/// the ledger lock and the state lock, and held for that one change.
const SETTLING_LOCK: &str = "settling.lock";

fn read(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).unwrap_or_default()
}

/// The loop's `settling` file and its text, for a run that has a loop.
///
/// # Errors
/// Names the file when it is there but can't be read.
pub(super) fn settling(run: &Run) -> Result<Option<(PathBuf, String)>, String> {
    let Some(dir) = loop_dir(run) else {
        return Ok(None);
    };
    let path = dir.join(SETTLING);
    let text = read_ledger(&path)?;
    Ok(Some((path, text)))
}

/// Drop every mark of `reference`: its row left the list, or a new row is
/// about to take the ref, which must not go on from an earlier asking's
/// settle. The caller holds the run's state lock.
///
/// # Errors
/// Names `settling` or its lock when it can't be read, written or taken.
pub(super) fn drop_marks(run: &Run, reference: &str) -> Result<(), String> {
    loop_dir(run).map_or(Ok(()), |dir| replace_marks(&dir, reference, ""))
}

/// Put `mark`, a whole line or nothing, in the place of every mark of
/// `reference` in the loop directory `dir`, under [`SETTLING_LOCK`]. The
/// marks of other refs stay.
fn replace_marks(dir: &Path, reference: &str, mark: &str) -> Result<(), String> {
    let _lock = RecordLock::take(dir.join(SETTLING_LOCK), "settling", reference)?;
    let path = dir.join(SETTLING);
    let text = read_ledger(&path)?;
    let next = without(&text, reference) + mark;
    if next == text {
        return Ok(());
    }
    write_atomic(&path, &next)
}

/// The marks in `text` of other refs than `reference`.
fn without(text: &str, reference: &str) -> String {
    let mut others = String::new();
    for line in text.lines() {
        if line.split('\t').next() != Some(reference) {
            others.push_str(line);
            others.push('\n');
        }
    }
    others
}

/// When the settle that `text` marks for `reference` asking `question`, asked
/// at `since` when that is given, used its answer.
fn marked<'a>(
    text: &'a str,
    reference: &str,
    since: Option<&str>,
    question: &str,
) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let row = line.strip_prefix(reference)?.strip_prefix('\t')?;
        let (asked, rest) = row.split_once('\t')?;
        let used = rest.strip_prefix(question)?.strip_prefix('\t')?;
        since.is_none_or(|since| since == asked).then_some(used)
    })
}

/// The answer that a settle of `asked`, cut short in the loop directory
/// `dir`, used and must still finish with.
///
/// # Errors
/// Names `settling` when it is there but can't be read.
pub(super) fn pending(
    dir: &Path,
    answered: &Evidence<Answered>,
    asked: &Occurrence,
) -> Result<Option<String>, String> {
    let text = read_ledger(&dir.join(SETTLING))?;
    let since = Some(asked.since.as_str()).filter(|since| *since != "-");
    Ok(marked(&text, &asked.reference, since, &asked.question)
        .and_then(|used| answered.behind(asked, used))
        .map(|answer| answer.answer.clone()))
}

/// The `answers.md` entries of the answers no settle has finished with, for
/// each of `asked` that `answers`, the file's text, has none for: an open
/// answer, or the one a settle cut short used. What was delivered before
/// makes no difference, for only a settle consumes an answer (#9782).
///
/// # Errors
/// Names a ledger that can't be read.
pub(super) fn owed(dir: &Path, asked: &[Occurrence], answers: &str) -> Result<String, String> {
    let answered = Evidence::<Answered>::read(dir)?;
    let mut entries = String::new();
    for question in asked {
        let answer = pending(dir, &answered, question)?
            .or_else(|| answered.to(question).map(|answer| answer.answer.clone()));
        if let Some(answer) = answer
            && !in_answers_md(&format!("{answers}{entries}"), &question.reference)
        {
            entries.push_str(&recorded_entry(
                &question.reference,
                &question.question,
                &answer,
            ));
        }
    }
    Ok(entries)
}

/// Take up again each answer a settle used while the epic still lists its
/// question `open`: that settle was never published, so its effects may be
/// lost with its session, and it must finish again (#9782). It is marked in
/// `settling` as one cut short. The caller holds the ledger lock.
///
/// # Errors
/// Names a ledger that can't be read or written.
pub(super) fn reopen(dir: &Path, open: &[(&WaitingRow, Occurrence)]) -> Result<(), String> {
    let answered = Evidence::<Answered>::read(dir)?;
    for (row, asked) in open {
        let Some(answer) = answered.last(asked).filter(|answer| !answer.open()) else {
            continue;
        };
        let (reference, since, question) = (&row.reference, &row.since, &row.why);
        let mark = format!("{reference}\t{since}\t{question}\t{}\n", answer.used);
        replace_marks(dir, reference, &mark)?;
    }
    Ok(())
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
    LarchRuntime::current_thread()
        .map_err(|error| error.to_string())?
        .block_on(hold_ledger_async(pace, dir))
}

/// [`hold_ledger`] for a command that already runs on a runtime.
///
/// # Errors
/// As [`hold_ledger`].
pub async fn hold_ledger_async(pace: &Pace, dir: &Path) -> Result<LedgerLock, String> {
    let path = dir.join(LEDGER_LOCK);
    let line = format!("{} ledger of {}\n", std::process::id(), dir.display());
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
        pace.sleep(1).await;
    }
}

/// The question a protocol-2 `loop-answer` answers: its occurrence and its
/// text, and whether a session runs.
struct Found {
    asked: Occurrence,
    question: String,
    running: bool,
}

/// Find `reference`'s question in the loop directory `dir`: in `asked.tsv`
/// between sessions; while a session runs (its ledger line's verdict `-`
/// and no `asked.tsv`), among the question and person rows of that
/// session's run. A person row's question is its `why` (#9408).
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
                        "session {n}'s run asks no {reference}: {}/waiting.tsv has no such question or person row",
                        run.display()
                    )
                })?;
            Ok(Found {
                asked: occurrence(dir, Some(&run), &row)?,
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
                asked: occurrence_asked(dir, &row)?,
                question: row.question,
                running: false,
            })
        }
    }
}

/// Protocol 2's `loop-answer`: record `answer` verbatim, with the question
/// it answers, in `answered.tsv`, and between sessions in `answers.md`.
///
/// A question bound to a PR's agreed head in `bound.tsv` (#9202) needs
/// `grant` (`lift` or `hold`); its row records `lift` only when `grant` is
/// `lift` and the words say exactly `lift`, else `hold`, with the bound PR
/// and head. Any other question refuses `grant`. A `hold` first ends each
/// open standing grant naming the PR's project (#9203), printing `ended
/// <g>` for each after the other lines.
///
/// # Errors
/// Refuses a blank answer, a ref not asked, a second open answer, any answer
/// while a settle cut short must still finish with the one it used, a
/// `grant` on an unbound question or none on a bound one, an answer that
/// none of `inputs`, the host's operator inputs, gives (#9734), an
/// `answered.tsv`, `settling`, `answers.md` or `bound.tsv` that is there but can't be
/// read, and a ledger lock that can't be taken; each leaves both files
/// unchanged.
pub fn record(
    dir: &Path,
    reference: &str,
    answer: &str,
    grant: Option<&str>,
    inputs: &[Input],
    pace: &Pace,
) -> Result<Vec<String>, String> {
    if answer.trim().is_empty() {
        return Err(format!("an answer to {reference} needs words"));
    }
    let _lock = hold_ledger(pace, dir).map_err(|why| format!("{why}: nothing recorded"))?;
    let found = find_question(dir, reference)?;
    let answered = Evidence::<Answered>::read(dir)?;
    let answers = read_ledger(&dir.join("answers.md"))?;
    if answered.already(&found.asked) || (!found.running && in_answers_md(&answers, reference)) {
        return Err(format!("{reference} is answered already"));
    }
    if pending(dir, &answered, &found.asked)?.is_some() {
        return Err(format!(
            "{reference} is answered already: its settle was cut short, and run again it finishes with that answer"
        ));
    }
    let bindings = Evidence::<Bound>::read(dir)?;
    let mut row = Answered::new(found.asked.origin(), reference, answer, &found.question);
    let mut lines = vec![format!("answered\t{reference}")];
    let mut ended = Vec::new();
    let binding = bindings.to(&found.asked);
    if binding.is_some() == grant.is_some() {
        let bound = binding
            .as_ref()
            .map(|bound| lift_suffix(&bound.pr, &bound.head));
        let recorded = answered.count(&found.asked) > 0;
        take_input(
            dir,
            inputs,
            (found.asked.origin(), reference, answer),
            bound.as_deref().map(str::trim),
            recorded,
        )
        .map_err(|why| format!("{why}: nothing recorded"))?;
    }
    match (&binding, grant) {
        (Some(bound), Some(grant)) => {
            grant_of(grant == "lift", answer).clone_into(&mut row.grant);
            row.pr.clone_from(&bound.pr);
            row.head.clone_from(&bound.head);
            lines.push(format!("{}\t{}\t{}", row.grant, row.pr, row.head));
            if row.grant == "hold" {
                // A hold first ends the standing grants naming the PR's
                // project (#9203); `n` makes a retry find the same ones.
                let asked = bindings.count(&found.asked);
                let given = answered.count(&found.asked);
                let by = answer_by(reference, found.asked.origin(), &bound.pr, asked + given);
                ended = super::granting::end_for_hold(dir, &bound.pr, answer, &by)?;
            }
        }
        (Some(bound), None) => {
            return Err(format!(
                "{reference} is bound to {} at {}: answer it with --grant lift or --grant hold",
                bound.pr, bound.head
            ));
        }
        (None, Some(_)) => {
            return Err(format!(
                "{reference} is bound to no PR: --grant answers only a lift question"
            ));
        }
        (None, None) => {}
    }
    rewrite(&answered.with(row))?;
    if !found.running {
        let entry = recorded_entry(reference, &found.question, answer);
        if let Err(why) = write_atomic(&dir.join("answers.md"), &format!("{answers}{entry}")) {
            put_back(&answered);
            return Err(why);
        }
    }
    lines.extend(ended.iter().map(|grant| format!("ended {grant}")));
    Ok(lines)
}

/// Settle the question or person `row` of protocol 2, given its loop
/// directory and its run: under the loop's ledger lock, `settle` is given the recorded answer (the
/// one an earlier settle of the row used before it was cut short, else the
/// newest open one given to this asking of the question, in whatever
/// session), or
/// none, and what marks it used at `now`, which it calls under the run's
/// state lock right before the row leaves the list; it then drops the mark.
/// So no answer is open once its row is gone, and a settle cut short in
/// between is given the same answer again. With no loop directory there is
/// no recorded answer.
///
/// # Errors
/// A ledger lock that can't be taken, an unreadable or malformed
/// `answered.tsv`, an unreadable `settling`, or `settle`'s error.
pub fn settle_question<T>(
    pace: &Pace,
    loop_and_run: Option<(&Path, &Path)>,
    row: &WaitingRow,
    now: &str,
    settle: impl FnOnce(Option<&str>, &dyn Fn() -> Result<(), String>) -> Result<T, String>,
) -> Result<T, String> {
    let Some((dir, run)) = loop_and_run else {
        return settle(None, &|| Ok(()));
    };
    let _lock = hold_ledger(pace, dir).map_err(|why| format!("{why}: nothing settled"))?;
    let answered = Evidence::<Answered>::read(dir)?;
    let (reference, question) = (row.reference.as_str(), row.why.as_str());
    let asked = occurrence(dir, Some(run), row)?;
    let text = read_ledger(&dir.join(SETTLING))?;
    let cut_short = marked(&text, reference, Some(&row.since), question)
        .and_then(|used| answered.behind(&asked, used));
    let Some(answer) = cut_short.or_else(|| answered.to(&asked)) else {
        return settle(None, &|| Ok(()));
    };
    let using = || {
        if !answer.open() {
            return Ok(());
        }
        let mark = format!("{reference}\t{}\t{question}\t{now}\n", row.since);
        replace_marks(dir, reference, &mark)?;
        rewrite(&answered.using(&answer, now))
    };
    settle(Some(&answer.answer), &using)
}
