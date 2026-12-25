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
    locks::{started, try_lock, unlock},
    origins::take_input,
    recording::RecordLock,
    write_atomic,
};
use larch_adapters::runtime::LarchRuntime;
use larch_core::implement_epic::{
    blocks::{self, parts},
    evidence::{Checked, Evidence},
    grants::answer_by,
    holder,
    ledger::cell_text,
    looping::recorded_entry,
    operator_answers::{
        ASKED, Answered, Bound, LEDGER_LOCK, Occurrence, grant_of, in_answers_md, lift_suffix,
        parse_asked, shown_as,
    },
    origins::Input,
    table::WaitingRow,
    utc_now,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// How long a writer waits for the ledger lock, in seconds.
const LEDGER_LOCK_WAIT_SECONDS: u64 = 30;

/// The loop directory's marks of settles no checkpoint has published:
/// `<ref>\t<since>\t<why>` of the row, the time its answer was used, the run
/// that settles it (`-` when a start took it up again), and `lift` for one
/// that lifts, a line each. It is written under [`SETTLING_LOCK`]. A line
/// goes once a checkpoint of its run published the list without the row, or
/// with the next add of its ref.
const SETTLING: &str = "settling";

/// The lock around each read and rewrite of `settling`, which the loop's runs
/// share while each holds only its own state lock. It is taken last, after
/// the ledger lock and the state lock, and held for that one change.
const SETTLING_LOCK: &str = "settling.lock";

/// The run's record of the settles its checkpoint is about to publish.
const PUBLISHING: &str = "publishing";

/// How a line of [`PUBLISHING`] with a description's hash starts; no mark's
/// ref holds a space.
const BODY: &str = "body ";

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

/// Drop every mark of `reference`: its row is settled with no answer, or a
/// new row is about to take the ref, which must not go on from an earlier
/// asking's settle. The caller holds the run's state lock.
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

/// One line of `settling`.
struct Mark<'a> {
    reference: &'a str,
    since: &'a str,
    question: &'a str,
    used: &'a str,
    run: &'a str,
    lifts: bool,
}

impl<'a> Mark<'a> {
    /// Read `line`; an earlier larch's names no run.
    fn read(line: &'a str) -> Option<Self> {
        let cells: Vec<&str> = line.split('\t').collect();
        let [reference, since, question, used, ref rest @ ..] = cells[..] else {
            return None;
        };
        Some(Self {
            reference,
            since,
            question,
            used,
            run: rest.first().copied().unwrap_or("-"),
            lifts: rest.get(1) == Some(&"lift"),
        })
    }

    /// The mark of `asked` in `text`.
    fn of(text: &'a str, asked: &Occurrence) -> Option<Self> {
        text.lines().filter_map(Self::read).find(|mark| {
            asked.asks(mark.reference, mark.question)
                && (asked.since == "-" || mark.since == asked.since)
        })
    }
}

/// Mark in the loop directory `dir` that `run` settles `row` with the answer
/// used at `used`; `lifts` when the settle lifts a PR's approval.
///
/// # Errors
/// As [`drop_marks`].
pub(super) fn mark_settle(
    dir: &Path,
    run: &str,
    row: &WaitingRow,
    used: &str,
    lifts: bool,
) -> Result<(), String> {
    let (reference, since, question) = (&row.reference, &row.since, cell_text(&row.why));
    let how = if lifts { "\tlift" } else { "" };
    let mark = format!("{reference}\t{since}\t{question}\t{used}\t{run}{how}\n");
    replace_marks(dir, reference, &mark)
}

/// Whether a settle of `asked` that lifts was cut short: in `run`, or in any
/// run with `None`.
///
/// # Errors
/// Names `settling` when it is there but can't be read.
pub(super) fn lift_begun(
    dir: &Path,
    run: Option<&Path>,
    asked: &Occurrence,
) -> Result<bool, String> {
    let text = read_ledger(&dir.join(SETTLING))?;
    let run = run.map(|run| run.display().to_string());
    Ok(Mark::of(&text, asked)
        .is_some_and(|mark| mark.lifts && run.is_none_or(|run| mark.run == run)))
}

/// Whether a settle of `row` that lifts, by any run, is still marked.
///
/// # Errors
/// Names `settling` when it is there but can't be read.
pub(super) fn lift_marked(dir: &Path, row: &WaitingRow) -> Result<bool, String> {
    let text = read_ledger(&dir.join(SETTLING))?;
    let question = cell_text(&row.why);
    Ok(text.lines().filter_map(Mark::read).any(|mark| {
        mark.lifts
            && (mark.reference, mark.since) == (&row.reference, &row.since)
            && shown_as(mark.question, &question)
    }))
}

/// The binding of `asked`: the open one, or the newest, used or not, when a
/// lift's settle was cut short, since that settle may have used it.
///
/// # Errors
/// As [`lift_begun`].
pub(super) fn binding_of<'a>(
    dir: &Path,
    bound: &'a Evidence<Bound>,
    asked: &Occurrence,
) -> Result<Option<Checked<'a, Bound>>, String> {
    if let Some(open) = bound.to(asked) {
        return Ok(Some(open));
    }
    let begun = lift_begun(dir, None, asked)?;
    Ok(begun.then(|| bound.asked(asked)).flatten())
}

/// Record in `run`, before a checkpoint writes the epic, what it publishes:
/// the marks of the run's settles in `before`, the text of `settling` before
/// the checkpoint read the list, and the hashes of `bodies`, the description
/// folded and unfolded. A checkpoint cut short after that write is told by
/// them ([`reconcile`]).
///
/// # Errors
/// Names the file when it can't be written.
pub(super) fn publishing(run: &Run, before: &str, bodies: [&str; 2]) -> Result<(), String> {
    let own = run.dir.display().to_string();
    let mut text = String::new();
    for line in before.lines() {
        if Mark::read(line).is_some_and(|mark| mark.run == own) {
            text.push_str(line);
            text.push('\n');
        }
    }
    if text.is_empty() {
        return Ok(());
    }
    for body in bodies {
        let hash = parts::payload_hash(body);
        text.push_str(BODY);
        text.push_str(&hash);
        text.push('\n');
    }
    run.write(PUBLISHING, &text)
}

/// Drop the marks of the settles that a checkpoint of `run` published, once
/// the run's `epic.md` holds the description that was confirmed (#9782).
///
/// # Errors
/// Names a file that can't be read or written, or the lock.
pub(super) fn published(run: &Run) -> Result<(), String> {
    loop_dir(run).map_or(Ok(()), |dir| finish_publishing(&dir, run, ""))
}

/// Finish what a checkpoint of any of `runs` published but, cut short, left
/// marked: its write is confirmed when `body`, the epic's description as it
/// is read now, or the run's own confirmed `epic.md` is the one it wrote.
///
/// # Errors
/// As [`published`].
pub(super) fn reconcile(dir: &Path, runs: &[PathBuf], body: &str) -> Result<(), String> {
    for path in runs {
        finish_publishing(dir, &Run { dir: path.clone() }, body)?;
    }
    Ok(())
}

/// Drop the marks in `run`'s [`PUBLISHING`] whose row the description it
/// wrote no longer lists, when `body` or its `epic.md` shows that write.
fn finish_publishing(dir: &Path, run: &Run, body: &str) -> Result<(), String> {
    let before = run.read_kept(PUBLISHING)?;
    if before.is_empty() {
        return Ok(());
    }
    let kept = run.read_kept("epic.md")?;
    let wrote = |body: &&str| {
        let line = format!("{BODY}{}", parts::payload_hash(body));
        !body.is_empty() && before.lines().any(|own| own == line)
    };
    let Some(confirmed) = [body, &kept].into_iter().find(wrote) else {
        return Ok(());
    };
    let listed = blocks::read_state(confirmed, 2)?.map_or_default(|read| read.state.waiting);
    let own = run.dir.display().to_string();
    let gone = |line: &str| {
        before.lines().any(|kept| kept == line)
            && Mark::read(line).is_some_and(|mark| {
                mark.run == own
                    && !listed
                        .iter()
                        .any(|row| row.reference == mark.reference && row.since == mark.since)
            })
    };
    let _lock = RecordLock::take(dir.join(SETTLING_LOCK), "settling", "-")?;
    let path = dir.join(SETTLING);
    let text = read_ledger(&path)?;
    let mut next = String::new();
    for line in text.lines().filter(|line| !gone(line)) {
        next.push_str(line);
        next.push('\n');
    }
    if next != text {
        write_atomic(&path, &next)?;
    }
    run.write(PUBLISHING, "")
}

/// The answer that an unpublished settle of `asked` used, by the marks
/// `text`.
fn taken<'a>(
    text: &str,
    answered: &'a Evidence<Answered>,
    asked: &Occurrence,
) -> Option<Checked<'a, Answered>> {
    Mark::of(text, asked).and_then(|mark| answered.behind(asked, mark.used))
}

/// The answer that a settle of `asked`, cut short or never published, used
/// in the loop directory `dir` and must still finish with.
///
/// # Errors
/// Names `settling` when it is there but can't be read.
pub(super) fn pending(
    dir: &Path,
    answered: &Evidence<Answered>,
    asked: &Occurrence,
) -> Result<Option<String>, String> {
    let text = read_ledger(&dir.join(SETTLING))?;
    Ok(taken(&text, answered, asked).map(|answer| answer.words()))
}

/// Use `answer` for `run`'s settle of `row`: its mark first, so that one cut
/// short in between goes on with the same answer.
fn use_answer(
    dir: &Path,
    run: &Path,
    row: &WaitingRow,
    answered: &Evidence<Answered>,
    answer: &Checked<Answered>,
    now: &str,
) -> Result<(), String> {
    let used = if answer.open() { now } else { &answer.used };
    mark_settle(dir, &run.display().to_string(), row, used, false)?;
    if answer.open() {
        rewrite(&answered.using(answer, now))?;
    }
    Ok(())
}

/// Use the answer recorded for `row`, if any, for a settle that something
/// else brought about: its issue closed (#9782). The caller holds the ledger
/// lock and then `run`'s state lock, and removes the row.
///
/// # Errors
/// Names a ledger that can't be read or written, or a lock.
pub(super) fn consume(run: &Run, row: &WaitingRow) -> Result<(), String> {
    let Some(dir) = loop_dir(run) else {
        return Ok(());
    };
    let answered = Evidence::<Answered>::read(&dir)?;
    if !answered.mentions(&row.reference, &row.why) {
        return Ok(());
    }
    let asked = occurrence(&dir, Some(&run.dir), row)?;
    let text = read_ledger(&dir.join(SETTLING))?;
    taken(&text, &answered, &asked)
        .or_else(|| answered.to(&asked))
        .map_or(Ok(()), |answer| {
            use_answer(&dir, &run.dir, row, &answered, &answer, &utc_now())
        })
}

/// The `answers.md` entries of the answers no settle has finished with, for
/// each of `asked` that `answers`, the file's text, has not: an open
/// answer, or the one an unpublished settle used. What was delivered before
/// makes no difference, for only a settle consumes an answer (#9782).
///
/// # Errors
/// Names a ledger that can't be read.
pub(super) fn owed(dir: &Path, asked: &[Occurrence], answers: &str) -> Result<String, String> {
    let answered = Evidence::<Answered>::read(dir)?;
    let mut entries = String::new();
    for question in asked {
        let answer = pending(dir, &answered, question)?
            .or_else(|| answered.to(question).map(|answer| answer.words()));
        if let Some(answer) = answer {
            let entry = recorded_entry(&question.reference, &question.question, &answer);
            if !answers.contains(&entry) && !entries.contains(&entry) {
                entries.push_str(&entry);
            }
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
        mark_settle(dir, "-", row, &answer.used, false)?;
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
    let pid = std::process::id();
    let line = started(pid, &format!("{pid} ledger of {}", dir.display()));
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
                holder::shown(&holder)
            ));
        }
        pace.sleep(1).await;
    }
}

/// The ledger lock of `run`'s loop, if it has one, for a command that takes
/// its state lock next.
///
/// # Errors
/// As [`hold_ledger`].
pub(super) async fn hold_run_ledger(run: &Run) -> Result<Option<LedgerLock>, String> {
    match loop_dir(run) {
        Some(dir) => hold_ledger_async(&Pace::real(), &dir).await.map(Some),
        None => Ok(None),
    }
}

/// The question a protocol-2 `loop-answer` answers: its occurrence and its
/// text, and the run of the session under way.
struct Found {
    asked: Occurrence,
    question: String,
    run: Option<PathBuf>,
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
                run: Some(run),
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
                run: None,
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
    if answered.already(&found.asked) || (found.run.is_none() && in_answers_md(&answers, reference))
    {
        return Err(format!("{reference} is answered already"));
    }
    if pending(dir, &answered, &found.asked)?.is_some() {
        return Err(format!(
            "{reference} is answered already: its settle was cut short, and run again it finishes with that answer"
        ));
    }
    if lift_begun(dir, found.run.as_deref(), &found.asked)? {
        return Err(format!(
            "{reference} is answered already: its lift was cut short, and `waiting-settle --lift` run again{} finishes it",
            if found.run.is_none() {
                " in the next session"
            } else {
                ""
            }
        ));
    }
    let bindings = Evidence::<Bound>::read(dir)?;
    let mut row = Answered::new(found.asked.origin(), reference, answer, &found.question);
    row.since.clone_from(&found.asked.since);
    row.scope.clone_from(&found.asked.scope);
    let mut lines = vec![format!("answered\t{reference}")];
    let mut ended = Vec::new();
    let binding = binding_of(dir, &bindings, &found.asked)?;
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
    if found.run.is_none() {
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
/// state lock right before the row leaves the list. The mark stays until a
/// checkpoint publishes the list without the row. So no answer is open once
/// its row is gone, and a settle cut short, or lost with its session, is
/// given the same answer again. With no loop directory there is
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
    let asked = occurrence(dir, Some(run), row)?;
    let text = read_ledger(&dir.join(SETTLING))?;
    let Some(answer) = taken(&text, &answered, &asked).or_else(|| answered.to(&asked)) else {
        return settle(None, &|| Ok(()));
    };
    let using = || use_answer(dir, run, row, &answered, &answer, now);
    settle(Some(&answer.answer), &using)
}
