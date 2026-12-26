//! Protocol 2 (#9790): a step whose owner's hand-back is only partly
//! recorded. Its `recording.json` says how far; until the receipt the state
//! is read as it was before, and the step is held for `record`.

use super::{
    Run,
    carrying::{is_past, kept_throughout},
    recording::{RECORDED, StateLock, keep_line_in, modified},
    replying::newest_owner,
    round_files::CARRIED,
    steps::HANDBACK_RECORDED,
    waitlist::{ask_once, ask_once_locked, log_text},
    write_atomic,
};
use larch_core::implement_epic::{
    handback::{
        recording::{Move, RecordLine, digest, last_record, moves},
        remainder::Chosen,
        unfinished::{Asked, Earlier, LandingEffects, Shown, Unfinished, earlier, rows},
        v2::{OwnerHandbackV2, parse_owner_v2, prepare},
    },
    ops::RunLists,
    read_evidence, read_optional_file,
    table::{StateTable, Step, StepKind, WaitingKind, one_line},
    timeline::{Answer, Ask, Form as _},
    waiting::question_number,
};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// A step's unfinished recording; gone with its receipt.
pub(super) const RECORDING: &str = "recording.json";
/// The hand-back of that recording, as it was when it began.
const HANDBACK_COPY: &str = "recording.md";

/// A step's record of landings recorded whole, one line each (#9787).
pub(super) const LANDINGS: &str = "landings.tsv";

/// The run's mark that every `record` in it keeps a [`RECORDING`]: a run an
/// earlier larch started has none.
pub(super) const KEPT_HERE: &str = "recordings-kept";

/// The unfinished recording in the step directory `dir`; `None` once its
/// receipt is there.
///
/// # Errors
/// Names a file that can't be read: what it holds is then unknown.
pub(super) fn read(dir: &Path) -> Result<Option<Unfinished>, String> {
    let path = dir.join(RECORDING);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let kept = Unfinished::parse(&text).map_err(|why| format!("{}: {why}", path.display()))?;
    let ends = if kept.landing.is_some() {
        LANDINGS
    } else {
        RECORDED
    };
    let receipts = fs::read_to_string(dir.join(ends)).unwrap_or_default();
    Ok((!kept.finished_by(last_record(&receipts).as_ref())).then_some(kept))
}

fn dir_of(run: &Run, step: &str) -> PathBuf {
    run.dir.join("steps").join(step)
}

/// The step's unfinished recording in this very run, not one carried in from
/// an earlier run, whose rows are not of this run's state.
///
/// # Errors
/// As [`read`].
pub(super) fn own(run: &Run, step: &str) -> Result<Option<Unfinished>, String> {
    let here = run.dir.display().to_string();
    Ok(read(&dir_of(run, step))?.filter(|kept| kept.run == here))
}

/// Whether the recording `kept`, carried into a run where the step's row is
/// `row`, is of no use there: the step went past it since it began. One that
/// began on a step past already is still to be recorded.
fn superseded(kept: &Unfinished, row: &Step) -> bool {
    is_past(row.state) && row.state != kept.rows[0].state
}

/// Whether the step directory `dir` holds an unfinished recording that `run`,
/// where the step's row is `row`, has still to go on with.
///
/// # Errors
/// As [`read`].
pub(super) fn stands(run: &Run, dir: &Path, row: &Step) -> Result<bool, String> {
    let here = run.dir.display().to_string();
    Ok(read(dir)?.is_some_and(|kept| kept.run == here || !superseded(&kept, row)))
}

/// What an earlier larch, which kept no [`RECORDING`], left of the step's
/// hand-back, as such a recording.
struct Partial {
    text: String,
    handback: OwnerHandbackV2,
    kept: Unfinished,
}

impl Partial {
    /// [`complete`] what is left of the recording that `row` in `table` is
    /// in, where that is known and not all saved.
    fn complete(&mut self, table: &StateTable, row: &Step) -> Result<(), String> {
        if self.kept.whole || self.kept.unclear.is_some() {
            return Ok(());
        }
        complete(table.clone(), &mut self.kept, &self.handback, row)
    }
}

/// Read what an earlier larch left of the hand-back of the saved `row`:
/// `None` when that is nothing, or this larch kept what it began.
///
/// # Errors
/// Names a file that can't be read.
fn partial(run: &Run, row: &Step) -> Result<Option<Partial>, String> {
    let dir = dir_of(run, &row.name);
    let file = dir.join("handback.md");
    if row.kind != StepKind::Issue || dir.join(RECORDING).exists() || !file.exists() {
        return Ok(None);
    }
    let carried = fs::read_to_string(dir.join(CARRIED)).unwrap_or_default();
    let ours = |name: &str| !carried.lines().any(|line| line == name);
    let here = ours("handback.md");
    // Each larch that records in a run it marked keeps what it begins, and a
    // carried hand-back of a finished step is of no use here.
    if here && run.exists(KEPT_HERE) || !here && is_past(row.state) {
        return Ok(None);
    }
    let bytes = fs::read(&file).map_err(|error| format!("{}: {error}", file.display()))?;
    let written = modified(&file)?;
    let digest = digest(&bytes);
    let receipts = fs::read_to_string(dir.join(RECORDED)).unwrap_or_default();
    if last_record(&receipts).is_some_and(|last| last.replays(&digest, written)) {
        return Ok(None);
    }
    // `record` says what is wrong with one that can't be read.
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(None);
    };
    let Ok(handback) = parse_owner_v2(&text, &row.name) else {
        return Ok(None);
    };
    // The mark has whole seconds, so an equal one proves nothing.
    let marked = ours(HANDBACK_RECORDED)
        && fs::read_to_string(dir.join(HANDBACK_RECORDED))
            .ok()
            .and_then(|text| text.trim().parse::<jiff::Timestamp>().ok())
            .is_some_and(|mark| mark > written);
    let (start, whole, unclear) = match earlier(row, &handback, marked) {
        Earlier::Nothing => return Ok(None),
        Earlier::Saved(start) => (start, true, None),
        Earlier::Moved(start) => (start, false, None),
        Earlier::Unclear(start, why) => (start, false, Some(why)),
    };
    if kept_throughout(run, &row.name, &digest, written) {
        return Ok(None);
    }
    let kept = Unfinished {
        run: run.dir.display().to_string(),
        digest,
        owner: owner(&dir, &row.name),
        verdict: handback.owner.verdict.as_str().to_owned(),
        began: jiff::Timestamp::now(),
        moves: moves(&handback).iter().map(Move::describe).collect(),
        whole,
        rows: vec![*start, row.clone()],
        landing: None,
        shown: None,
        unclear,
        question: None,
        rest: Vec::new(),
    };
    Ok(Some(Partial {
        text,
        handback,
        kept,
    }))
}

/// The recording begun and not ended of the saved `row`'s hand-back in this
/// run, by whichever larch.
fn begun(run: &Run, row: &Step) -> Result<Option<Unfinished>, String> {
    if let Some(kept) = own(run, &row.name)? {
        return Ok(Some(kept));
    }
    Ok(partial(run, row)?.map(|left| left.kept))
}

/// Read each step with an unfinished recording as it was before it.
///
/// # Errors
/// As [`read`].
pub(super) fn hide(run: &Run, table: &mut StateTable) -> Result<(), String> {
    if table.protocol != 2 {
        return Ok(());
    }
    for step in &mut table.steps {
        if let Some(kept) = begun(run, step)? {
            kept.hide(step);
        }
    }
    Ok(())
}

/// Before a save, give each step [`hide`] changed what its recording saved,
/// but the step `recorded`, whose own recording saves it.
///
/// # Errors
/// As [`read`], or for a malformed state.
pub(super) fn keep(
    run: &Run,
    table: &mut StateTable,
    recorded: Option<&str>,
) -> Result<(), String> {
    if run.protocol()? != 2 {
        return Ok(());
    }
    let saved = run.saved_table()?;
    for step in &mut table.steps {
        let Some(row) = saved
            .get(&step.name)
            .filter(|row| recorded != Some(row.name.as_str()))
        else {
            continue;
        };
        if let Some(kept) = begun(run, row)? {
            kept.keep(step, row);
        }
    }
    Ok(())
}

/// A hand-back about to be recorded: its digest and its text.
pub(super) struct Identity<'a> {
    pub digest: &'a str,
    pub text: &'a str,
    /// It is a `merged` one, and the forge showed what is recorded of it.
    pub shown: bool,
}

fn owner(dir: &Path, step: &str) -> String {
    newest_owner(dir, step).map_or_else(|_| "-".to_owned(), |(owner, _)| owner)
}

/// The step's unfinished recording for `record` to go on with, `None` for a
/// hand-back whose recording has not begun in this run. One carried in from
/// an earlier run is recorded from this run's state, once it is checked.
///
/// # Errors
/// Refuses another hand-back than the one begun, a step that has another
/// issue or kind since, and a state the recording did not leave, saying what
/// is still to be done. An unclear one is refused until it is [`settled`].
pub(super) fn resumed(
    run: &Run,
    step: &str,
    dir: &Path,
    digest: &str,
) -> Result<Option<Unfinished>, String> {
    let Some(kept) = read(dir)? else {
        return Ok(None);
    };
    let carried = kept.run != run.dir.display().to_string();
    let table = run.saved_table()?;
    let row = table.get(step);
    if carried && row.is_none_or(|row| superseded(&kept, row)) {
        return Ok(None);
    }
    if kept.landing.is_some() {
        return refuse(run, step).map(|()| None);
    }
    let refused = |why: &str, act: &str| {
        format!(
            "{step} has an unfinished recording of its `{}` hand-back ({}): {why}. {act}. To give the recording up instead, move {} aside: the step then stays as the state has it",
            kept.verdict,
            kept.left(row),
            dir.join(RECORDING).display()
        )
    };
    // An unclear one's, once the answer that its reds are counted is applied.
    let applied = match kept.unclear {
        Some(_) => reds_counted(step, dir, digest)?,
        None => None,
    };
    let given = if applied.is_some() {
        &kept.digest
    } else {
        digest
    };
    kept.admit(given, &owner(dir, step)).map_err(|why| {
        refused(
            &why,
            &format!(
                "Copy {} over handback.md and record it first; another hand-back is recorded after it",
                dir.join(HANDBACK_COPY).display()
            ),
        )
    })?;
    let undo = "Undo that change, then run record again";
    if let Some(row) = row {
        kept.admit_step(row).map_err(|why| refused(&why, undo))?;
    }
    let going_on = if kept.unclear.is_some() {
        settled(run, step, dir, kept.clone(), applied.as_deref())?
    } else {
        kept.clone()
    };
    if carried {
        return Ok(None);
    }
    if !row.is_some_and(|row| going_on.explains(row)) {
        return Err(refused(
            &format!(
                "something else changed the step, now {}, since",
                row.map_or_else(|| "gone".to_owned(), |row| row.state.to_string())
            ),
            undo,
        ));
    }
    Ok(Some(going_on))
}

/// Keep that the recording of `handback` begins, from the state as it is.
///
/// # Errors
/// Names a file that can't be written: nothing is recorded then.
pub(super) fn begin(
    run: &Run,
    dir: &Path,
    handback: &OwnerHandbackV2,
    moves: &[Move],
    identity: &Identity<'_>,
) -> Result<(), String> {
    // After a forge failure, from the moves it kept.
    let (rows, whole) = rows(&run.saved_table()?, &run.lists(), handback, moves);
    // Begun again, here or in a later session: its note may be saved.
    let rest = read(dir)?
        .filter(|kept| kept.digest == identity.digest)
        .map_or_default(|kept| kept.rest);
    let kept = Unfinished {
        run: run.dir.display().to_string(),
        digest: identity.digest.to_owned(),
        owner: owner(dir, &handback.owner.step),
        verdict: handback.owner.verdict.as_str().to_owned(),
        began: jiff::Timestamp::now(),
        moves: moves.iter().map(Move::describe).collect(),
        whole,
        rows,
        landing: None,
        shown: identity.shown.then(|| Shown {
            heads: handback.owner.head.clone(),
            commits: handback.owner.merged.clone(),
            landing: handback.owner.landing.clone(),
        }),
        unclear: None,
        question: None,
        rest,
    };
    save(dir, &kept, identity.text)
}

/// The step's unfinished recording of a landing, for `land-record` to go on
/// with: the landing's output and what is still to be done with it. One
/// carried in from an earlier run goes on from this run's state.
///
/// # Errors
/// Refuses a step held for its hand-back, and a step or a copy of the output
/// that the recording did not leave.
pub(super) fn landing(run: &Run, step: &str) -> Result<Option<(String, LandingEffects)>, String> {
    let dir = dir_of(run, step);
    let Some(kept) = read(&dir)? else {
        return Ok(None);
    };
    let Some(effects) = kept.landing.clone() else {
        return refuse(run, step).map(|()| None);
    };
    let carried = kept.run != run.dir.display().to_string();
    let table = run.saved_table()?;
    let row = table.get(step);
    if carried && row.is_none_or(|row| superseded(&kept, row)) {
        return Ok(None);
    }
    let start = &kept.rows[0];
    let known = row.is_some_and(|row| {
        row.issue == start.issue
            && row.mr == start.mr
            && (kept.explains(row) || carried && row.head == start.head)
    });
    let copy = dir.join(HANDBACK_COPY);
    let text = fs::read_to_string(&copy).map_err(|error| format!("{}: {error}", copy.display()))?;
    if !known || digest(text.as_bytes()) != kept.digest {
        return Err(format!(
            "{step} has an unfinished recording of {} ({}): something else changed the step or {} since. Undo that change, then run land-record again. To give the recording up instead, move {} aside: the step then stays as the state has it",
            effects.attempt,
            kept.left(row),
            copy.display(),
            dir.join(RECORDING).display()
        ));
    }
    Ok(Some((text, effects)))
}

/// Keep that the recording of the landing's `output` begins, or goes on with
/// `effects`: `rows` are the step's row before it and at its end.
///
/// # Errors
/// Names a file that can't be written: nothing more is recorded then.
pub(super) fn begin_landing(
    run: &Run,
    output: &str,
    verdict: &str,
    rows: Vec<Step>,
    effects: &LandingEffects,
) -> Result<(), String> {
    let mut moves = vec![format!("the state after `{verdict}`")];
    if verdict == "review-required" {
        moves.push("the approval row".to_owned());
    }
    if effects.findings.is_some() {
        moves.push("its repair round".to_owned());
    }
    if effects.asked {
        moves.push("its question".to_owned());
    }
    let dir = run.step_dir(&rows[0].name)?;
    let digest = digest(output.as_bytes());
    let same = |kept: &Unfinished| {
        let landing = kept.landing.as_ref();
        kept.digest == digest && landing.is_some_and(|one| one.attempt == effects.attempt)
    };
    // One gone on with began when it first did.
    let began = read(&dir)?
        .filter(same)
        .map_or_else(jiff::Timestamp::now, |kept| kept.began);
    let kept = Unfinished {
        run: run.dir.display().to_string(),
        digest,
        owner: owner(&dir, &rows[0].name),
        verdict: verdict.to_owned(),
        began,
        moves,
        whole: true,
        rows,
        landing: Some(effects.clone()),
        shown: None,
        unclear: None,
        question: None,
        rest: Vec::new(),
    };
    save(&dir, &kept, output)
}

/// The receipt of the landing of `attempt` recorded whole.
///
/// # Errors
/// Names the file when it can't be read.
pub(super) fn landed(dir: &Path, attempt: &str) -> Result<Option<RecordLine>, String> {
    let text = read_optional_file(&dir.join(LANDINGS))?;
    let mut receipts = text.lines().filter_map(RecordLine::parse);
    Ok(receipts.rfind(|line| line.path == attempt))
}

/// The file that keeps the output of a merged landing past its receipt, by the
/// output's `digest`: what merged is acted on once the receipt is there.
fn landed_file(digest: &str) -> String {
    let sha = digest.split('/').next().unwrap_or_default();
    format!("landed-{sha}.md")
}

/// Whether a landing with this verdict merged.
fn is_merged(verdict: &str) -> bool {
    matches!(verdict, "merged" | "already-merged")
}

/// The output of the merged landing `receipt` is of; `None` for any other.
///
/// # Errors
/// Names the file when it can't be read, is gone, or is not what was recorded.
pub(super) fn landed_output(dir: &Path, receipt: &RecordLine) -> Result<Option<String>, String> {
    if !is_merged(&receipt.verdict) {
        return Ok(None);
    }
    let path = dir.join(landed_file(&receipt.digest));
    let why = match read_evidence(&path)? {
        Some(text) if digest(text.as_bytes()) == receipt.digest => return Ok(Some(text)),
        Some(_) => "is not the output recorded",
        None => "is gone",
    };
    Err(format!(
        "the landing of {} was recorded whole ({}), but {}, which says what it merged, {why}: read the merge commit of each of the step's PRs on the forge, and run `post-merge` for each that has none",
        receipt.path,
        receipt.verdict,
        path.display()
    ))
}

/// The number of the question that asked `why` for `step` since `since`,
/// settled or not, from the step's timeline.
///
/// # Errors
/// Names the timeline when it can't be read.
pub(super) fn asked_since(
    run: &Run,
    step: &str,
    why: &str,
    since: jiff::Timestamp,
) -> Result<Option<String>, String> {
    let since = since.strftime("%Y-%m-%dT%H:%M:%SZ").to_string();
    let why = one_line(why);
    let log = log_text(run, step)?;
    Ok(log.lines().rev().find_map(|line| {
        let (time, entry) = line.strip_prefix("- ")?.split_once(' ')?;
        let ask = Ask::parse(entry.strip_prefix("ask: ")?)?;
        (time >= since.as_str() && ask.text == why).then(|| format!("q{}", ask.question))
    }))
}

/// Ask `why` for the step whose recording [`begin`] or [`begin_landing`] keeps, once:
/// gone on with, it doesn't ask again what the operator settled meanwhile.
///
/// # Errors
/// As [`ask_once_locked`] and [`asked_since`].
pub(super) fn ask_in_recording(
    run: &Run,
    lock: &StateLock,
    step: &str,
    why: &str,
) -> Result<String, String> {
    let asked = match own(run, step)? {
        Some(kept) => asked_since(run, step, why, kept.began)?,
        None => None,
    };
    if let Some(question) = asked {
        return Ok(question);
    }
    ask_once_locked(run, lock, &[step.to_owned()], why).map(|added| added.reference)
}

/// Write that receipt, which ends the recording. A merged landing's `output`
/// is kept first.
///
/// # Errors
/// Names a file that can't be written or removed.
pub(super) fn end_landing(
    dir: &Path,
    attempt: &str,
    output: &str,
    verdict: &str,
) -> Result<(), String> {
    let line = RecordLine {
        digest: digest(output.as_bytes()),
        path: attempt.to_owned(),
        verdict: verdict.to_owned(),
        when: jiff::Timestamp::now(),
    };
    if is_merged(verdict) {
        write_atomic(&dir.join(landed_file(&line.digest)), output)?;
    }
    keep_line_in(&dir.join(LANDINGS), &line)?;
    end(dir)
}

/// Keep that the recording `kept` leaves the rest of the issue to `steps`,
/// before the state says so.
///
/// # Errors
/// Names the file when it can't be written.
pub(super) fn choose(dir: &Path, mut kept: Unfinished, steps: &[Chosen]) -> Result<(), String> {
    if kept.rest == steps {
        return Ok(());
    }
    kept.rest = steps.to_vec();
    write_atomic(&dir.join(RECORDING), &kept.render())
}

/// Write the recording `kept` of the hand-back `text`.
fn save(dir: &Path, kept: &Unfinished, text: &str) -> Result<(), String> {
    write_atomic(&dir.join(HANDBACK_COPY), text)?;
    write_atomic(&dir.join(RECORDING), &kept.render())
}

/// The recording is over, by its receipt or by a refusal that left nothing.
///
/// # Errors
/// Names a file that can't be removed.
pub(super) fn end(dir: &Path) -> Result<(), String> {
    larch_adapters::remove_file_if_present(&dir.join(RECORDING))?;
    larch_adapters::remove_file_if_present(&dir.join(HANDBACK_COPY))
}

/// Give `kept` the rows that recording `handback` from its start row still
/// leaves, after the `saved` row there is in `table`.
///
/// # Errors
/// Refuses a hand-back its step does not allow.
fn complete(
    mut table: StateTable,
    kept: &mut Unfinished,
    handback: &OwnerHandbackV2,
    saved: &Step,
) -> Result<(), String> {
    *table.get_mut(&saved.name)? = kept.rows[0].clone();
    let handback = prepare(&table, handback)?;
    let (mut next, whole) = rows(&table, &RunLists::default(), &handback, &moves(&handback));
    next.insert(1, saved.clone());
    kept.rows = next;
    kept.whole = whole;
    Ok(())
}

/// When an earlier larch, which kept no [`RECORDING`], had begun to record
/// the step's hand-back, keep one, for [`resumed`] to go on with.
///
/// # Errors
/// Refuses a hand-back its step does not allow, or as [`read`].
pub(super) fn adopt(run: &Run, step: &str) -> Result<(), String> {
    let table = run.saved_table()?;
    let Some(row) = table.get(step) else {
        return Ok(());
    };
    let Some(mut left) = partial(run, row)? else {
        return Ok(());
    };
    left.complete(&table, row)?;
    save(&dir_of(run, step), &left.kept, &left.text)
}

/// Before a checkpoint publishes each step as it was before its recording,
/// keep what an earlier larch left of one, for a later session to go on with.
///
/// # Errors
/// Names a file that can't be read or written, or a lock that can't be had.
pub(super) fn persist(run: &Run) -> Result<(), String> {
    // Every run this larch starts keeps its own; its lock is left alone.
    let mut found = Vec::new();
    for row in run.saved_table()?.steps {
        if partial(run, &row)?.is_some() {
            found.push(row.name);
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    // A `record` writes its receipt under it.
    let _lock = StateLock::take(run, "checkpoint")?;
    let table = run.saved_table()?;
    for row in table.steps.iter().filter(|row| found.contains(&row.name)) {
        let Some(mut left) = partial(run, row)? else {
            continue;
        };
        // One its step does not allow is refused by `record`, and still held.
        if let Err(why) = left.complete(&table, row) {
            eprintln!(
                "checkpoint: warning: {}'s hand-back: {}",
                row.name,
                one_line(&why)
            );
            continue;
        }
        save(&dir_of(run, &row.name), &left.kept, &left.text).map_err(|why| {
            format!(
                "{}'s unfinished recording can't be kept, so nothing is published: {why}",
                row.name
            )
        })?;
    }
    Ok(())
}

/// The text of the step's hand-back, whose digest is `digest`, when it is the
/// one whose recording began but for a `red_after` of 0: the operator's answer
/// about its reds is applied.
fn reds_counted(step: &str, dir: &Path, digest: &str) -> Result<Option<String>, String> {
    let read = |name: &str| {
        let path = dir.join(name);
        fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))
    };
    let mut begun = parse_owner_v2(&read(HANDBACK_COPY)?, step)?;
    begun.owner.red_after = 0;
    // `record` says what is wrong with one that can't be read.
    let Ok(text) = read("handback.md") else {
        return Ok(None);
    };
    let same = parse_owner_v2(&text, step).is_ok_and(|given| given == begun);
    Ok((same && recording_digest(&text) == digest).then_some(text))
}

/// Whether the question `asked` is still on the run's waiting list.
fn listed(run: &Run, asked: &Asked) -> Result<bool, String> {
    Ok(run.waiting()?.iter().any(|row| {
        row.kind == WaitingKind::Question
            && (&row.reference, &row.since) == (&asked.reference, &asked.since)
    }))
}

/// What the operator is asked about the unclear recording `kept`.
fn wording(step: &str, kept: &Unfinished) -> String {
    format!(
        "The recording of {step}'s {} hand-back is unclear: {}. Had it begun? Start the answer with yes or no; with yes, say whether its reds are counted.",
        kept.verdict,
        kept.unclear.as_deref().unwrap_or_default()
    )
}

/// The operator's answer to the question `asked` in the words `why`, from the
/// step's timeline: a row that is gone may be lost with a broken session, or
/// withdrawn, and its number then given to another question.
fn answered(run: &Run, step: &str, asked: &Asked, why: &str) -> Result<Option<String>, String> {
    let number = question_number(&asked.reference);
    let why = one_line(why);
    for line in log_text(run, step)?.lines() {
        let Some((phase, text)) = line
            .strip_prefix("- ")
            .and_then(|line| line.split_once(' '))
            .filter(|(time, _)| *time >= asked.since.as_str())
            .and_then(|(_, entry)| entry.split_once(": "))
        else {
            continue;
        };
        match phase {
            "ask"
                if Ask::parse(text)
                    .is_some_and(|ask| Some(ask.question) == number && ask.text != why) =>
            {
                return Ok(None);
            }
            // The first ends the question, with an answer or withdrawn.
            "answer" => {
                if let Some(given) =
                    Answer::parse(text).filter(|given| Some(given.question) == number)
                {
                    let held = given.holds.iter().any(|held| held == step);
                    return Ok(given.answer.filter(|_| held));
                }
            }
            _ => {}
        }
    }
    Ok(None)
}

/// Whether the operator's `answer` says that the recording had begun, by its
/// first word; `None` when that is neither yes nor no.
fn had_begun(answer: &str) -> Option<bool> {
    let first = answer
        .split(|letter: char| !letter.is_alphabetic())
        .find(|word| !word.is_empty())?;
    match first.to_lowercase().as_str() {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

/// The unclear recording `kept` once the operator has said that it had begun,
/// and that is `applied`: the hand-back's text, with no reds left to count.
///
/// # Errors
/// Asks the operator until the answer says yes or no, and refuses until it is
/// yes and applied.
fn settled(
    run: &Run,
    step: &str,
    dir: &Path,
    mut kept: Unfinished,
    applied: Option<&str>,
) -> Result<Unfinished, String> {
    let why = kept.unclear.clone().unwrap_or_default();
    let aside =
        format!("move handback.md and {RECORDING} aside: the step stays as the state has it");
    let act = format!(
        "when it has reds and they are not counted, add them with `set {step} red_after=<n>`; then set `red_after: 0` in handback.md, and record again"
    );
    let asking = wording(step, &kept);
    let waits = match &kept.question {
        Some(asked) => listed(run, asked)?,
        None => false,
    };
    let answer = match &kept.question {
        Some(asked) if !waits => answered(run, step, asked, &asking)?,
        _ => None,
    };
    match answer.as_deref().and_then(had_begun) {
        Some(true) => {}
        Some(false) => {
            return Err(format!(
                "{why}. The operator's answer is that it had not begun: {aside}"
            ));
        }
        None => {
            if !waits {
                let reference = ask_once(run, &[step.to_owned()], &asking)?;
                let since = run
                    .waiting()?
                    .into_iter()
                    .find(|row| row.reference == reference)
                    .map(|row| row.since)
                    .ok_or_else(|| format!("question {reference} is gone: run record again"))?;
                kept.question = Some(Asked { reference, since });
                write_atomic(&dir.join(RECORDING), &kept.render())?;
            }
            let reference = kept.question.map_or_default(|asked| asked.reference);
            return Err(format!(
                "{why}: question {reference} holds the step. Once it is answered: if it had not begun, {aside}. If it had: {act}"
            ));
        }
    }
    let Some(text) = applied else {
        return Err(format!("{why}. Apply the operator's answer: {act}"));
    };
    kept.digest = recording_digest(text);
    kept.unclear = None;
    // One carried in is recorded from this run's state.
    if kept.run != run.dir.display().to_string() {
        return Ok(kept);
    }
    let table = run.saved_table()?;
    let saved = table.get(step).cloned();
    // The state from before it, with the reds the answer added.
    if let Some(saved) = saved
        && let Some(start) = run.table()?.get(step)
        && start.state == kept.rows[0].state
    {
        kept.rows[0] = start.clone();
        complete(table, &mut kept, &parse_owner_v2(text, step)?, &saved)?;
    }
    save(dir, &kept, text)?;
    Ok(kept)
}

fn recording_digest(text: &str) -> String {
    digest(text.as_bytes())
}

/// One step's hold: whether it was carried in, whether only the operator's
/// answer is waited for, and its line.
struct Hold {
    /// It is a landing's, not a hand-back's.
    landing: bool,
    carried: bool,
    asked: bool,
    line: String,
}

/// The hold of the saved row `step`.
fn hold(run: &Run, step: &Step) -> Result<Option<Hold>, String> {
    let name = &step.name;
    let mut carried = false;
    let kept = if let Some(kept) = read(&dir_of(run, name))? {
        carried = kept.run != run.dir.display().to_string();
        if carried && superseded(&kept, step) {
            return Ok(None);
        }
        kept
    } else if let Some(left) = partial(run, step)? {
        left.kept
    } else {
        return Ok(None);
    };
    let landing = kept.landing.is_some();
    let left = match &kept.unclear {
        Some(why) => why.clone(),
        None if carried => "an earlier session's, to record from this run's state".to_owned(),
        None => kept.left(Some(step)),
    };
    let asked = match kept.question {
        Some(asked) if listed(run, &asked)? => Some(asked.reference),
        _ => None,
    };
    let verdict = kept.verdict;
    let first = asked.as_ref().map_or_default(|question| {
        format!("once question {question} is answered and its answer applied, ")
    });
    let verb = if landing {
        let copy = dir_of(run, name).join(HANDBACK_COPY);
        format!("land-record --step {name} --file {}", copy.display())
    } else {
        format!("record --step {name}")
    };
    Ok(Some(Hold {
        landing,
        carried,
        asked: asked.is_some(),
        line: format!(
            "recording {name} {verdict}: {}; {first}run {verb}",
            one_line(&left)
        ),
    }))
}

/// The steps whose unfinished recording the session is to go on with, and the
/// `recording` line of each, and of each whose question the operator has: its
/// waiting row holds that one.
///
/// # Errors
/// As [`read`].
pub(super) fn held(run: &Run) -> Result<(Vec<String>, Vec<String>), String> {
    let table = run.saved_table()?;
    let (mut steps, mut lines) = (Vec::new(), Vec::new());
    if table.protocol == 2 {
        for step in &table.steps {
            if let Some(hold) = hold(run, step)? {
                if !hold.asked {
                    steps.push(step.name.clone());
                }
                lines.push(hold.line);
            }
        }
    }
    Ok((steps, lines))
}

/// Refuse to act on `step` while its recording is unfinished.
///
/// # Errors
/// That refusal, or [`read`]'s.
pub(super) fn refuse(run: &Run, step: &str) -> Result<(), String> {
    refuse_but(run, step, |_| false)
}

/// [`refuse`], for the recording of a landing only.
///
/// # Errors
/// As [`refuse`].
pub(super) fn refuse_landing(run: &Run, step: &str) -> Result<(), String> {
    refuse_but(run, step, |hold| !hold.landing)
}

fn refuse_but(run: &Run, step: &str, free: impl Fn(&Hold) -> bool) -> Result<(), String> {
    if run.protocol()? != 2 {
        return Ok(());
    }
    let table = run.saved_table()?;
    let Some(row) = table.get(step) else {
        return Ok(());
    };
    match hold(run, row)? {
        Some(hold) if !free(&hold) => Err(format!(
            "step {step} is held for its {}: {}",
            if hold.landing { "landing" } else { "hand-back" },
            hold.line
        )),
        _ => Ok(()),
    }
}

/// Refuse a command that would assign, land, close, move or clean a step
/// whose recording is unfinished: `record` alone goes on with it. A step may
/// go back to review for a hand-back an earlier session left, and be given up
/// at a session's early end, which keeps its state.
///
/// # Errors
/// As [`refuse`].
pub(super) fn admit(command: &super::ImplementEpicCommand) -> Result<(), String> {
    use super::ImplementEpicCommand as C;
    let (run, step) = match command {
        C::LandRecord(args) => (&args.run, &args.step),
        C::ReformatRecord(args) => (&args.run, &args.step),
        C::ReformatCheck(args) | C::SplitStart(args) => (&args.run, &args.step),
        _ => match super::recovering::acting(command) {
            Some(named) => named,
            None => return Ok(()),
        },
    };
    let review = matches!(command, C::Step(args) if args.operation == "review");
    let record = matches!(command, C::LandRecord(_));
    let free = |hold: &Hold| review && hold.carried || record && hold.landing;
    // A path that is no run directory is left to the verb to refuse.
    Run::open(run).map_or(Ok(()), |run| refuse_but(&run, step, free))
}
