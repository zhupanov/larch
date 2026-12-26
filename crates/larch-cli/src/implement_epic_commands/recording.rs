//! `record` under protocol 2 (#9173): the owner's hand-back recorded once,
//! whole, or with a clear remainder.
//!
//! Under the step's record lock, a hand-back recorded whole and not written
//! since is a replay and changes nothing. Otherwise the moves of
//! [`recording::moves`] are walked in order, those of the forge and the log
//! made, those of the state only tried. Then all of the state is read
//! afresh, moved and saved at once, under the run's state lock, so a
//! `record` of another step made meanwhile is kept, and nothing sees the step
//! half recorded. Before any of it the step's `recording.json` keeps what is
//! begun, until the receipt: a run after a crash goes on from it, and until
//! then [`super::unfinished`] holds the step (#9790). A
//! forge failure stops the walk with the moves made kept, the deadline off,
//! an `unrecorded` file and exit 3; a run again makes only the moves left. A
//! refusal keeps the moves made and the deadline, and exits 1. Moves to
//! `review` and `merged` call no forge. The move to `agreed` first runs the
//! `reviewed` gate (#9191), which reads the forge only where a head is not
//! one a review or check read, or where the continuation carried round files
//! in (those it fetches from the step's PRs first, as `round-fetch` does): a
//! `blocked` gate refuses the move and leaves the step in `review`, and a
//! forge read that fails stops the walk as any forge failure does.

use super::{
    Outcome, Run, Verb,
    binding::with_forge,
    checkpoint::marked_by_run,
    locks::{started, try_lock, unlock},
    recovering::refuse_hiding,
    replying::{HANDBACK_STOP_REASON, stop_step_jobs},
    reviewing, round_files, round_inputs,
    steps::{keep_next_phase, mark_handed_back, note_once},
    unfinished::{self, Identity},
    write_atomic,
};
use larch_core::implement_epic::{
    elsewhere,
    forge::{ChangeState, RunForge},
    handback::{
        Verdict,
        recording::{self, Move, RecordLine},
        remainder::{self, LEFT_TSV},
        v2::{OwnerHandbackV2, parse_owner_v2, prepare},
    },
    holder,
    identity::{StackResult, stack_change, step_prs},
    ops::{Effect, RunLists},
    reviewed::Verdict as Gate,
    table::{StateTable, Step, StepKind, StepState},
    timeline::is_full_sha,
    utc_now,
};
use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// A step's record of hand-backs recorded whole, one line each, by `record`
/// and `skill-record`.
pub const RECORDED: &str = "recorded.tsv";
/// A step's mark of a `record` a forge failure stopped: its line.
pub const UNRECORDED: &str = "unrecorded";
const RECORD_LOCK: &str = "record.lock";
/// The run's lock around each read, change and save of its state (#9790) and
/// of its waiting list (#9773), by every command.
const STATE_LOCK: &str = "state.lock";
/// How long a `record` waits for another `record` of the same step, or of
/// any step for the run's state.
const RECORD_LOCK_SECONDS: u64 = 120;

/// A step's record lock, the run's state lock or the lock of the loop's
/// `settling`, let go when dropped.
pub(super) struct RecordLock {
    path: PathBuf,
    line: String,
}

impl RecordLock {
    /// Take the lock at `path` for `kind` (`record`, `state` or `settling`),
    /// waiting while a live process holds it.
    ///
    /// # Errors
    /// Names the lock and its holder when it can't be had.
    pub(super) fn take(path: PathBuf, kind: &str, step: &str) -> Result<Self, String> {
        let pid = std::process::id();
        let mark = uuid::Uuid::new_v4().simple();
        let line = started(pid, &format!("{pid} {kind} {step} {mark}"));
        let deadline = Instant::now() + Duration::from_secs(RECORD_LOCK_SECONDS);
        while !try_lock(&path, &line)? {
            if Instant::now() >= deadline {
                let holder = fs::read_to_string(&path).unwrap_or_default();
                return Err(format!(
                    "the {kind} lock {} is held by {}: nothing more was recorded",
                    path.display(),
                    holder::shown(&holder)
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(Self { path, line })
    }
}

impl Drop for RecordLock {
    fn drop(&mut self) {
        unlock(&self.path, &self.line);
    }
}

/// The run's state lock, held until dropped. What changes the waiting list
/// asks for it, so a command takes it once. A command that also needs the
/// loop's ledger lock takes that one first.
pub(super) struct StateLock {
    _lock: RecordLock,
}

impl StateLock {
    /// Take `run`'s state lock for `what`, a step or a command.
    ///
    /// # Errors
    /// Names the lock and its holder when it can't be had.
    pub(super) fn take(run: &Run, what: &str) -> Result<Self, String> {
        RecordLock::take(run.dir.join(STATE_LOCK), "state", what).map(|lock| Self { _lock: lock })
    }
}

/// A result checked against the step as it was read, `step`, and ready to
/// change it.
pub struct CheckedResult<'a> {
    pub step: &'a Step,
    pub output: &'a str,
    /// Keeps that the result was taken.
    pub accept: &'a (dyn Fn() -> Result<(), String> + Sync),
}

impl CheckedResult<'_> {
    /// Take `run`'s state lock and give the table under it, once the step is
    /// still of the kind, state, issue, PRs and heads it was checked with.
    ///
    /// # Errors
    /// A step that changed meanwhile, or a file that can't be read or written.
    pub(super) fn take(&self, run: &Run) -> Result<(StateLock, StateTable), String> {
        let name = &self.step.name;
        let lock = StateLock::take(run, name)?;
        let table = run.table()?;
        let same = |now: &Step| {
            let seen = self.step;
            (now.kind, now.state) == (seen.kind, seen.state)
                && (&now.issue, &now.mr, &now.head) == (&seen.issue, &seen.mr, &seen.head)
        };
        if !table.get(name).is_some_and(same) {
            return Err(format!(
                "step {name} changed while its result was checked: record it again"
            ));
        }
        (self.accept)()?;
        Ok((lock, table))
    }
}

/// Why the walk stopped.
enum Stop {
    /// A refusal: exit 1, the deadline kept.
    Refused(String),
    /// A forge failure: exit 3, to run again.
    Failed(String),
}

/// `record --step <step>` under protocol 2.
///
/// # Errors
/// Refuses a hand-back that fails its checks, and a move the state refuses.
pub fn record(run: &Run, step: &str, dir: &Path) -> Verb {
    let _lock = RecordLock::take(dir.join(RECORD_LOCK), "record", step)?;
    let (file, bytes) = read_handback(dir)?;
    let resolved =
        fs::canonicalize(&file).map_err(|error| format!("{}: {error}", file.display()))?;
    let digest = recording::digest(&bytes);
    let recorded = fs::read_to_string(dir.join(RECORDED)).unwrap_or_default();
    if let Some(last) = recording::last_record(&recorded)
        && last.replays(&digest, modified(&file)?)
        // Refused when another hand-back's recording is unfinished.
        && unfinished::resumed(run, step, dir, &digest)?.is_none()
    {
        // Left by a record that ended right after its receipt.
        if unfinished::read(dir)?.is_none() {
            unfinished::end(dir)?;
        }
        let mut lines = vec![replay_line(step, &resolved, &last)];
        lines.extend(replay_remainder(run, step, dir, &bytes)?);
        return Ok(Outcome::ok(lines));
    }
    let recorded = record_anew(run, step, dir, bytes, &resolved, &digest);
    // The owner has handed back, refused or not: no job it left running may
    // outlive it.
    let stopped = stop_step_jobs(
        run,
        &[(step.to_owned(), dir.to_path_buf())],
        HANDBACK_STOP_REASON,
    );
    match (recorded, stopped) {
        (Ok(mut outcome), Ok(lines)) => {
            outcome.lines.extend(lines);
            Ok(outcome)
        }
        (Ok(_), Err(why)) => Err(why),
        (Err(why), Ok(lines)) => {
            // The refusal goes to stderr: the jobs stopped go to stdout first.
            let mut stdout = std::io::stdout().lock();
            for line in &lines {
                let _ = writeln!(stdout, "{line}");
            }
            Err(why)
        }
        (Err(why), Err(also)) => Err(format!("{why}; {also}")),
    }
}

/// A hand-back that is no replay: checked, its moves made, and recorded.
fn record_anew(
    run: &Run,
    step: &str,
    dir: &Path,
    bytes: Vec<u8>,
    resolved: &Path,
    digest: &str,
) -> Verb {
    let file = dir.join("handback.md");
    let text =
        String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8 text", file.display()))?;
    let identity = Identity {
        digest,
        text: &text,
    };
    unfinished::adopt(run, step)?;
    let going_on = unfinished::resumed(run, step, dir, digest)?.is_some();
    let given = parse_owner_v2(&text, step)?;
    // With a recording begun, the state as it was before it.
    let table = run.table()?;
    let mut handback = prepare(&table, &given)?;
    let row = table.get(step).ok_or_else(|| format!("no step `{step}`"))?;
    recording::refuse_unreviewed(row, &handback)?;
    let done = row.state == StepState::Done;
    if matches!(
        handback.owner.verdict,
        Verdict::Merged | Verdict::AlreadyDone
    ) {
        refuse_hiding(run, step, text.as_bytes())?;
    }
    // Its state is saved, so each forge step before that was made.
    let saved = match unfinished::own(run, step)? {
        Some(kept) => run
            .saved_table()?
            .get(step)
            .is_some_and(|row| kept.saved(row)),
        None => false,
    };
    let unread = if handback.owner.verdict == Verdict::Merged && !saved {
        with_forge(&run.epic(), async |forge, _| {
            shown_merged(forge, run, row, dir, &mut handback).await
        })?
    } else {
        None
    };
    let moves = recording::moves(&handback);
    if !going_on {
        unfinished::begin(run, dir, &handback, &moves, &identity)?;
    }
    let mut walk = Walk {
        run,
        dir,
        handback,
        moves,
        done,
        effect: None,
        commit: None,
        lines: Vec::new(),
    };
    let receipt = |verdict: Verdict| RecordLine {
        digest: digest.to_owned(),
        path: resolved.display().to_string(),
        verdict: verdict.as_str().to_owned(),
        when: jiff::Timestamp::now(),
    };
    if saved {
        return walk.finish(receipt);
    }
    let moves = walk.moves.clone();
    if let Some(failure) = unread {
        return walk.unrecorded(&[], &moves, &failure);
    }
    // The move to `agreed` reads the forge only when the step's files leave
    // its gate open.
    let forge = moves.iter().any(Move::calls_forge)
        || (moves.contains(&Move::Agreed) && gate_reads_forge(run, &table, &walk.handback));
    let stopped = if !done && forge {
        with_forge(&run.epic(), async |forge, _| {
            Ok(walk.all(Some(forge), &moves).await)
        })?
    } else {
        larch_adapters::runtime::LarchRuntime::current_thread()
            .map_err(|error| error.to_string())?
            .block_on(walk.all(None, &moves))
    };
    match stopped {
        Ok(()) => walk.finish(receipt),
        Err((Stop::Refused(why), at)) => {
            let _lock = walk.state_lock()?;
            walk.keep_made(at)?;
            unfinished::end(dir)?;
            Err(why)
        }
        Err((Stop::Failed(failure), at)) => {
            let lock = walk.state_lock()?;
            walk.keep_made(at)?;
            unfinished::begin(run, dir, &walk.handback, &moves, &identity)?;
            drop(lock);
            walk.unrecorded(&moves[..at], &moves[at..], &failure)
        }
    }
}

/// Hold a `merged` hand-back to the forge (#9788): its PRs are all the step's,
/// each of them merged. A head that merged in place of the agreed one is
/// taken for it when it makes the same change. Any other keeps the step
/// agreed, as a landing that ended on it does. Gives the read that failed,
/// which leaves nothing recorded.
///
/// # Errors
/// A PR of the step left out, one nothing shows to be the step's, or one that
/// is not merged.
async fn shown_merged(
    forge: &dyn RunForge,
    run: &Run,
    row: &Step,
    dir: &Path,
    handback: &mut OwnerHandbackV2,
) -> Result<Option<String>, String> {
    let (prs, heads) = (handback.owner.mr.clone(), handback.owner.head.clone());
    let files = round_inputs::trusted(dir)?;
    let changes = match reviewing::current(forge, &prs).await {
        Ok((changes, _)) => changes,
        Err(why) => return Ok(Some(why)),
    };
    let known = round_inputs::known(run, &row.name, &files)?;
    if let Some(left) = known.iter().find(|pr| !prs.contains(*pr)) {
        return Err(format!(
            "the hand-back of {} leaves out {left}, which the step's records name: it is not shown merged",
            row.name
        ));
    }
    for change in &changes {
        match round_inputs::shown(forge, run, &row.name, dir, &files, change).await {
            Ok(true) => {}
            Ok(false) => {
                return Err(format!(
                    "{} is not shown to be step {}'s",
                    change.reference, row.name
                ));
            }
            Err(why) => return Ok(Some(why)),
        }
        if change.state != ChangeState::Merged {
            return Err(format!("{} is not merged", change.reference));
        }
    }
    let step = step_prs(&prs, &heads);
    for (index, (change, agreed)) in changes.iter().zip(&heads).enumerate() {
        let (pr, head) = (&prs[index], &change.head);
        if let Some(commit) = change.merge_commit.as_ref().filter(|sha| is_full_sha(sha))
            && let Some(merged) = handback.owner.merged.get_mut(index)
        {
            merged.clone_from(commit);
        }
        if head == agreed || elsewhere::settled(&row.note, pr, head) {
            continue;
        }
        let why = match stack_change(forge, &step, pr, agreed, head).await {
            Ok(StackResult::Differs) => elsewhere::merged_at(pr, head, agreed),
            Ok(_) => {
                handback.owner.head[index].clone_from(head);
                continue;
            }
            Err(error) => elsewhere::uncompared(pr, head, agreed, &error.to_string()),
        };
        handback.owner.verdict = Verdict::Agreed;
        handback.owner.landing = Some(format!("blocked {why}"));
        handback.owner.merged.clear();
        break;
    }
    Ok(None)
}

/// The `left` of a `merged`, `review-required` or `agreed` hand-back.
fn landed_left(handback: &OwnerHandbackV2) -> Option<&str> {
    matches!(
        handback.owner.verdict,
        Verdict::Merged | Verdict::ReviewRequired | Verdict::Agreed
    )
    .then_some(handback.left.as_deref())
    .flatten()
}

/// On a replay, the `remainder add` line again while nothing holds the rest
/// of the step's issue, recording first the next free name when another
/// issue's step has taken the recorded one.
fn replay_remainder(
    run: &Run,
    step: &str,
    dir: &Path,
    bytes: &[u8],
) -> Result<Vec<String>, String> {
    let Some(handback) = std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| parse_owner_v2(text, step).ok())
    else {
        return Ok(Vec::new());
    };
    let Some(left) = landed_left(&handback) else {
        return Ok(Vec::new());
    };
    let path = dir.join(LEFT_TSV);
    let tsv = fs::read_to_string(&path).unwrap_or_default();
    let Some((line, new)) = remainder::replay(&run.table()?, step, left, &tsv)? else {
        return Ok(Vec::new());
    };
    let new = [new];
    if remainder::recorded(&tsv, left).as_deref() != Some(&new[..]) {
        write_atomic(&path, &remainder::keep(&tsv, left, &new))?;
    }
    Ok(vec![line])
}

/// The `handback.md` in a step directory: its path and its bytes.
pub(super) fn read_handback(dir: &Path) -> Result<(PathBuf, Vec<u8>), String> {
    let file = dir.join("handback.md");
    let bytes = fs::read(&file).map_err(|error| format!("{}: {error}", file.display()))?;
    Ok((file, bytes))
}

/// The line for a hand-back at `resolved` recorded whole as `last` and not
/// written since.
pub(super) fn replay_line(step: &str, resolved: &Path, last: &RecordLine) -> String {
    format!(
        "replay {step}: {} was recorded whole at {} (next {}) and not written since: nothing changed, no line for the session again",
        resolved.display(),
        recording::utc_nanos(last.when),
        last.verdict
    )
}

/// When a file was last written.
pub(super) fn modified(file: &Path) -> Result<jiff::Timestamp, String> {
    fs::metadata(file)
        .and_then(|meta| meta.modified())
        .map_err(|error| error.to_string())
        .and_then(|time| jiff::Timestamp::try_from(time).map_err(|error| error.to_string()))
        .map_err(|error| format!("{}: {error}", file.display()))
}

/// One recording's state as its moves are made.
struct Walk<'a> {
    run: &'a Run,
    dir: &'a Path,
    handback: OwnerHandbackV2,
    moves: Vec<Move>,
    /// The step was `done` before this run: its forge steps were made.
    done: bool,
    /// What the closing move of an `already-done` asks of its issue.
    effect: Option<Effect>,
    /// The merge commit of the PR an `already-done` names.
    commit: Option<String>,
    /// The forge's lines for the session: the issue's status, a kept issue.
    lines: Vec<String>,
}

impl Walk<'_> {
    /// Make every move in order; on a stop, say why and at which move.
    async fn all(
        &mut self,
        forge: Option<&dyn RunForge>,
        moves: &[Move],
    ) -> Result<(), (Stop, usize)> {
        for (at, next) in moves.iter().enumerate() {
            self.make(forge, at, next)
                .await
                .map_err(|stop| (stop, at))?;
        }
        Ok(())
    }

    async fn make(
        &mut self,
        forge: Option<&dyn RunForge>,
        at: usize,
        next: &Move,
    ) -> Result<(), Stop> {
        let step = self.handback.owner.step.clone();
        if self.done
            && matches!(
                next,
                Move::ReadMerged(_) | Move::LogWhy(_) | Move::Note | Move::Status
            )
        {
            return Ok(());
        }
        match next {
            // Made with the save of the state.
            Move::Approval => Ok(()),
            Move::Agreed => {
                if let Some(line) = self.gate(forge, at).await? {
                    return Err(Stop::Refused(line));
                }
                self.tried(at + 1).map(drop).map_err(Stop::Refused)
            }
            Move::LogWhy(why) => {
                self.closing_effect(at)?;
                note_once(self.run, &step, &format!("done with no PR: {why}"))
                    .map_err(Stop::Refused)
            }
            Move::ReadMerged(pr) => {
                self.closing_effect(at)?;
                let change = forge_of(forge)?
                    .read_change(pr)
                    .await
                    .map_err(|error| Stop::Failed(error.to_string()))?;
                if change.state != ChangeState::Merged {
                    return Err(Stop::Refused(format!("{pr} is not merged")));
                }
                self.commit = Some(change.merge_commit.unwrap_or_else(|| "-".to_owned()));
                Ok(())
            }
            Move::Note => {
                let Some((issue, _)) = self.effect.as_ref().and_then(|effect| effect.child.clone())
                else {
                    return Ok(());
                };
                let text = match (&self.handback.done_why, &self.handback.owner.done_by) {
                    (Some(why), _) => format!(
                        "Step {step} is done with no PR or review of its own: its Done-when holds with no change to make. {why} (/implement-epic)"
                    ),
                    (None, pr) => format!(
                        "Done already by {} (merge commit {}); step `{step}` of the epic records it.",
                        pr.as_deref().unwrap_or("-"),
                        self.commit.as_deref().unwrap_or("-")
                    ),
                };
                note_on(forge_of(forge)?, &issue, &step, &text).await
            }
            Move::Status => {
                let Some(effect) = self.effect.clone() else {
                    return Ok(());
                };
                if let Some((issue, status)) = effect.child {
                    forge_of(forge)?
                        .set_status(&issue, status)
                        .await
                        .map_err(|error| Stop::Failed(error.to_string()))?;
                    self.lines
                        .push(format!("status {issue} {}", status.as_str()));
                }
                self.lines.extend(effect.kept);
                Ok(())
            }
            _ => self.tried(at + 1).map(drop).map_err(Stop::Refused),
        }
    }

    /// The state as it is now, with the first `count` moves made in it and
    /// nothing saved.
    fn tried(&self, count: usize) -> Result<(StateTable, RunLists), String> {
        let mut table = self.run.table()?;
        let mut lists = self.run.lists();
        for next in &self.moves[..count] {
            recording::make(&mut table, &mut lists, &self.handback, next)?;
        }
        Ok((table, lists))
    }

    /// Save the moves made before the one at `at`, which stopped the walk:
    /// never an agreement, which holds only with the whole recording. The
    /// caller holds the state lock until its recording is ended or begun
    /// afresh.
    fn keep_made(&self, at: usize) -> Result<(), String> {
        let made = self.moves[..at]
            .iter()
            .position(|next| *next == Move::Agreed)
            .unwrap_or(at);
        let (table, lists) = self.tried(made)?;
        self.run.save_recorded(&table, &self.handback.owner.step)?;
        self.run.save_lists(&lists)
    }

    /// The `reviewed` gate before the move to `agreed`, on the step's PRs
    /// and heads as the fields left them: the `blocked` line, or `None` to
    /// make the move. A step already past `review` is left to the move. A
    /// step holding carried round files has them fetched from its PRs first.
    async fn gate(&self, forge: Option<&dyn RunForge>, at: usize) -> Result<Option<String>, Stop> {
        let step = &self.handback.owner.step;
        let (table, _) = self.tried(at).map_err(Stop::Refused)?;
        let Some(row) = table.get(step).filter(|row| row.state == StepState::Review) else {
            return Ok(None);
        };
        let unread = |why: String| Stop::Failed(format!("its review unread: {why}"));
        let carried = carries(self.run, row);
        let local = if carried {
            None
        } else {
            reviewing::local(self.run, row, &row.mr, &row.head).map_err(unread)?
        };
        let verdict = match local {
            Some(verdict) => verdict,
            None => reviewing::gate(forge_of(forge)?, self.run, row, &row.mr, &row.head, carried)
                .await
                .map_err(unread)?,
        };
        Ok(match verdict {
            Gate::Reviewed(_) => None,
            blocked @ Gate::Blocked { .. } => Some(blocked.line(step)),
        })
    }

    /// The run's state lock, held while its state is read, changed and saved.
    fn state_lock(&self) -> Result<StateLock, String> {
        StateLock::take(self.run, &self.handback.owner.step)
    }

    /// Under the state lock, read the state as it is now, make every move,
    /// add what adds to it, and save it whole: what another `record` saved
    /// meanwhile is kept. The approval row comes first, so an agreement that
    /// waits for it is never without it, and so do the steps that hold the
    /// rest of the issue, which a run again links to and no others. Gives the
    /// session's lines; nothing is saved on a refusal.
    fn save(&self, lock: &StateLock) -> Result<Vec<String>, Stop> {
        let name = &self.handback.owner.step;
        let refused = Stop::Refused;
        let (mut table, mut lists) = self.tried(self.moves.len()).map_err(refused)?;
        let mut lines =
            recording::finish(&mut table, &mut lists, &self.handback).map_err(refused)?;
        if let Some(text) = landed_left(&self.handback) {
            let path = self.dir.join(LEFT_TSV);
            let tsv = fs::read_to_string(&path).unwrap_or_default();
            let kept = unfinished::own(self.run, name).map_err(Stop::Failed)?;
            let chosen = kept.as_ref().map_or(&[][..], |kept| &kept.rest);
            let (line, chosen) = if chosen.is_empty() {
                remainder::link(&mut table, name, text, &tsv).map_err(refused)?
            } else {
                // The state may be saved with this link: a refusal ends nothing.
                let line =
                    remainder::link_again(&mut table, name, text, chosen).map_err(Stop::Failed)?;
                (line, chosen.to_vec())
            };
            if let Some(kept) = kept {
                unfinished::choose(self.dir, kept, &chosen).map_err(Stop::Failed)?;
            }
            lines.push(line);
            let steps = remainder::names(&chosen);
            write_atomic(&path, &remainder::keep(&tsv, text, &steps)).map_err(Stop::Failed)?;
        }
        if self.moves.contains(&Move::Approval) {
            let row = recording::approval(&self.handback, &utc_now());
            // A step owed the approval again is held once more.
            super::waitlist::add_row_locked(
                self.run,
                lock,
                row.kind,
                &row.reference,
                &row.holds,
                &row.why,
            )
            .map_err(Stop::Failed)?;
        }
        self.run
            .save_recorded(&table, name)
            .and_then(|()| self.run.save_lists(&lists))
            .map_err(Stop::Failed)?;
        Ok(lines)
    }

    /// Check the closing move of an `already-done` before any forge call,
    /// from the state as it is now with the moves before `at` made.
    fn closing_effect(&mut self, at: usize) -> Result<(), Stop> {
        let (table, lists) = self.tried(at).map_err(Stop::Refused)?;
        self.effect =
            Some(recording::closing_effect(&table, &lists, &self.handback).map_err(Stop::Refused)?);
        Ok(())
    }

    /// A forge failure stopped the walk: the deadline off, the `unrecorded`
    /// file, exit 3.
    fn unrecorded(&self, made: &[Move], left: &[Move], failure: &str) -> Verb {
        let _ = fs::remove_file(self.dir.join("deadline"));
        let names = |moves: &[Move]| {
            moves
                .iter()
                .map(Move::describe)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let line = format!(
            "unrecorded {}: recorded {}, the deadline off; left {}, then what adds to the state and the session's lines ({failure}): run record again on this hand-back at the next checkpoint",
            self.handback.owner.step,
            names(made),
            names(left)
        );
        write_atomic(&self.dir.join(UNRECORDED), &format!("{line}\n"))?;
        Ok(Outcome::with_code(vec![line], 3))
    }

    /// Every forge step made: the state, the step's files, the session's
    /// lines, and last the receipt, which ends the recording. The state lock
    /// is held from first to last: a save by another command between the two
    /// would put back the row it read.
    fn finish(mut self, receipt: impl FnOnce(Verdict) -> RecordLine) -> Verb {
        let owner = self.handback.owner.clone();
        let lock = self.state_lock()?;
        let lines = match self.save(&lock) {
            Ok(saved) => saved,
            Err(Stop::Refused(why)) => {
                unfinished::end(self.dir)?;
                return Err(why);
            }
            Err(Stop::Failed(why)) => return Err(why),
        };
        mark_handed_back(self.run, self.dir)?;
        let _ = fs::remove_file(self.dir.join("deadline"));
        let _ = fs::remove_file(self.dir.join("fix-round"));
        keep_next_phase(self.dir, owner.verdict, self.handback.next.as_ref())?;
        if let (Verdict::More, Some(left)) = (owner.verdict, &self.handback.left) {
            note_once(
                self.run,
                &owner.step,
                &format!("left ignored on a more, its next carrying the work left: {left}"),
            )?;
        }
        keep_line(self.dir, &receipt(owner.verdict))?;
        unfinished::end(self.dir)?;
        drop(lock);
        larch_adapters::remove_file_if_present(&self.dir.join(UNRECORDED))?;
        self.lines.extend(lines);
        // The MRs that merged while a project's approval rules were down go
        // into the session's report (#9200).
        self.lines.extend(
            self.handback
                .approvals
                .iter()
                .filter_map(|line| larch_core::implement_epic::lift::left::window_line(line)),
        );
        Ok(Outcome::ok(self.lines))
    }
}

/// Add `record` to the `recorded.tsv` of the step directory `dir`.
///
/// # Errors
/// Names the file when it can't be written.
pub(super) fn keep_line(dir: &Path, record: &RecordLine) -> Result<(), String> {
    keep_line_in(&dir.join(RECORDED), record)
}

/// Add `record` to the file `path`.
pub(super) fn keep_line_in(path: &Path, record: &RecordLine) -> Result<(), String> {
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(record.render().as_bytes()))
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Whether the `reviewed` gate before `agreed` must read the forge for the
/// hand-back's PRs and heads.
fn gate_reads_forge(run: &Run, table: &StateTable, handback: &OwnerHandbackV2) -> bool {
    let owner = &handback.owner;
    table.get(&owner.step).is_none_or(|row| {
        carries(run, row)
            || !matches!(
                reviewing::local(run, row, &owner.mr, &owner.head),
                Ok(Some(_))
            )
    })
}

/// Whether the issue step `row` holds round or session files the
/// continuation carried in and no fetch replaced: they count for nothing
/// until fetched. Other carried files ask for no fetch.
fn carries(run: &Run, row: &Step) -> bool {
    row.kind == StepKind::Issue
        && run
            .step_dir(&row.name)
            .is_ok_and(|dir| round_files::carries_counted(&dir))
}

fn forge_of(forge: Option<&dyn RunForge>) -> Result<&dyn RunForge, Stop> {
    forge.ok_or_else(|| Stop::Failed("no forge".to_owned()))
}

/// The marker of a step's done note, which a run again looks for.
fn done_marker(step: &str) -> String {
    format!("<!-- implement-epic:{step}:done -->")
}

/// Post `text` on `issue` under the step's done marker, unless a comment of
/// the run's account carries the marker already.
async fn note_on(forge: &dyn RunForge, issue: &str, step: &str, text: &str) -> Result<(), Stop> {
    let failed =
        |error: larch_core::implement_epic::forge::Failure| Stop::Failed(error.to_string());
    let marker = done_marker(step);
    let posted = marked_by_run(forge, issue, &marker).await.map_err(failed)?;
    if !posted {
        forge
            .post_comment(issue, &format!("{marker}\n{text}"))
            .await
            .map_err(failed)?;
    }
    Ok(())
}

/// Under protocol 2, one `unrecorded <step>` line for each step a forge
/// failure or a crash stopped `record` on, for the checkpoint to print. A
/// landing's is not for `record`: `next` names its command.
#[must_use]
pub fn unrecorded_lines(run: &Run, table: &StateTable) -> Vec<String> {
    table
        .steps
        .iter()
        .filter(|step| {
            let dir = run.dir.join("steps").join(&step.name);
            // One that can't be read is still to be looked at.
            dir.join(UNRECORDED).exists()
                || unfinished::own(run, &step.name)
                    .map_or(true, |kept| kept.is_some_and(|kept| kept.landing.is_none()))
        })
        .map(|step| format!("unrecorded {}", step.name))
        .collect()
}
