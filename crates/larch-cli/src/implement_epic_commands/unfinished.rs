//! Protocol 2 (#9790): a step whose owner's hand-back is only partly
//! recorded. Its `recording.json` says how far; until the receipt the state
//! is read as it was before, and the step is held for `record`.

use super::{
    Run, carrying::is_past, recording::RECORDED, replying::newest_owner, steps::HANDBACK_RECORDED,
    waitlist::ask_once, write_atomic,
};
use larch_core::implement_epic::{
    handback::{
        recording::{Move, digest, last_record},
        unfinished::{Earlier, Traces, Unfinished, earlier, rows},
        v2::OwnerHandbackV2,
    },
    table::{StateTable, Step, WaitingKind, one_line},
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
    let receipts = fs::read_to_string(dir.join(RECORDED)).unwrap_or_default();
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

/// Read each step with an unfinished recording as it was before it.
///
/// # Errors
/// As [`read`].
pub(super) fn hide(run: &Run, table: &mut StateTable) -> Result<(), String> {
    if table.protocol != 2 {
        return Ok(());
    }
    for step in &mut table.steps {
        if let Some(kept) = own(run, &step.name)? {
            kept.hide(step);
        }
    }
    Ok(())
}

/// Before a save, give each step [`hide`] changed what its recording saved.
///
/// # Errors
/// As [`read`], or for a malformed state.
pub(super) fn keep(run: &Run, table: &mut StateTable) -> Result<(), String> {
    if run.protocol()? != 2 {
        return Ok(());
    }
    let mut saved = None;
    for step in &mut table.steps {
        let Some(kept) = own(run, &step.name)? else {
            continue;
        };
        if saved.is_none() {
            saved = Some(run.saved_table()?);
        }
        if let Some(row) = saved.as_ref().and_then(|table| table.get(&step.name)) {
            kept.keep(step, row);
        }
    }
    Ok(())
}

/// A hand-back about to be recorded: its digest and its text.
pub(super) struct Identity<'a> {
    pub digest: &'a str,
    pub text: &'a str,
}

fn owner(dir: &Path, step: &str) -> String {
    newest_owner(dir, step).map_or_else(|_| "-".to_owned(), |(owner, _)| owner)
}

/// The step's unfinished recording for `record` to go on with, `None` for a
/// hand-back whose recording has not begun in this run.
///
/// # Errors
/// Refuses another hand-back than the one begun, and a state the recording
/// did not leave, saying what is still to be done.
pub(super) fn resumed(
    run: &Run,
    step: &str,
    dir: &Path,
    digest: &str,
) -> Result<Option<Unfinished>, String> {
    let Some(kept) = own(run, step)? else {
        return Ok(None);
    };
    let table = run.saved_table()?;
    let row = table.get(step);
    let refused = |why: &str, act: &str| {
        format!(
            "{step} has an unfinished recording of its `{}` hand-back ({}): {why}. {act}. To give the recording up instead, move {} aside: the step then stays as the state has it",
            kept.verdict,
            kept.left(row),
            dir.join(RECORDING).display()
        )
    };
    kept.admit(digest, &owner(dir, step)).map_err(|why| {
        refused(
            &why,
            &format!(
                "Copy {} over handback.md and record it first; another hand-back is recorded after it",
                dir.join(HANDBACK_COPY).display()
            ),
        )
    })?;
    if !row.is_some_and(|row| kept.explains(row)) {
        return Err(refused(
            &format!(
                "something else changed the step, now {}, since",
                row.map_or_else(|| "gone".to_owned(), |row| row.state.to_string())
            ),
            "Undo that change, then run record again",
        ));
    }
    Ok(Some(kept))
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
    let rows = rows(&run.saved_table()?, &run.lists(), handback, moves);
    write(run, dir, handback, moves, identity, rows)
}

fn write(
    run: &Run,
    dir: &Path,
    handback: &OwnerHandbackV2,
    moves: &[Move],
    identity: &Identity<'_>,
    (rows, whole): (Vec<Step>, bool),
) -> Result<(), String> {
    let kept = Unfinished {
        run: run.dir.display().to_string(),
        digest: identity.digest.to_owned(),
        owner: owner(dir, &handback.owner.step),
        verdict: handback.owner.verdict.as_str().to_owned(),
        began: jiff::Timestamp::now(),
        moves: moves.iter().map(Move::describe).collect(),
        whole,
        rows,
    };
    write_atomic(&dir.join(HANDBACK_COPY), identity.text)?;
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

/// When an earlier larch, which kept no [`RECORDING`], had saved the state of
/// this hand-back and no receipt, take the recording up from there.
///
/// # Errors
/// Asks the operator, and refuses, when it can't be told whether it had.
pub(super) fn adopt(
    run: &Run,
    dir: &Path,
    handback: &OwnerHandbackV2,
    moves: &[Move],
    identity: &Identity<'_>,
) -> Result<bool, String> {
    let step = &handback.owner.step;
    let table = run.table()?;
    let Some(row) = table.get(step) else {
        return Ok(false);
    };
    let carried = fs::read_to_string(dir.join(super::round_files::CARRIED)).unwrap_or_default();
    let ours = |name: &str| !carried.lines().any(|line| line == name);
    // Each larch that records in a run it marked keeps what it begins.
    if run.exists(KEPT_HERE) && ours("handback.md") {
        return Ok(false);
    }
    let written = super::recording::modified(&dir.join("handback.md"))?;
    // The mark has whole seconds, so an equal one proves nothing.
    let marked = ours(HANDBACK_RECORDED)
        && fs::read_to_string(dir.join(HANDBACK_RECORDED))
            .ok()
            .and_then(|text| text.trim().parse::<jiff::Timestamp>().ok())
            .is_some_and(|mark| mark > written);
    // The step is where an earlier owner's receipt of the same text says it is.
    let receipts = fs::read_to_string(dir.join(RECORDED)).unwrap_or_default();
    if !marked && last_record(&receipts).is_some_and(|last| last.digest == identity.digest) {
        return Ok(false);
    }
    let traces = Traces {
        marked,
        unlisted: ours("handback.md") && !run.lists().running.contains(step),
        approval: run.waiting()?.iter().any(|row| {
            row.kind == WaitingKind::Approval
                && row.holds.contains(step)
                && handback.owner.mr.contains(&row.reference)
        }),
    };
    match earlier(row, handback, traces) {
        Earlier::Nothing => Ok(false),
        Earlier::Saved(start) => {
            let rows = vec![*start, row.clone()];
            write(run, dir, handback, moves, identity, (rows, true))?;
            Ok(true)
        }
        Earlier::Unclear(why) => {
            let asked = ask_once(
                run,
                std::slice::from_ref(step),
                &format!(
                    "The recording of {step}'s {} hand-back is unclear: {why}. Was it recorded in part?",
                    handback.owner.verdict.as_str()
                ),
            )?;
            Err(format!(
                "{why}: question {asked} holds the step. Once it is answered: if its reds are not counted, add them with `set {step} red_after=<n>`; then set `red_after: 0` in handback.md, run `step review {step}` if its `blocking` is -, and record again"
            ))
        }
    }
}

/// One step's hold: whether it was carried in, and its line.
struct Hold {
    carried: bool,
    line: String,
}

fn hold(run: &Run, step: &Step) -> Result<Option<Hold>, String> {
    let dir = dir_of(run, &step.name);
    let Some(kept) = read(&dir)? else {
        return Ok(None);
    };
    let carried = kept.run != run.dir.display().to_string();
    if carried {
        // It holds only the hand-back it was carried in with, for a state
        // not past it.
        let there =
            fs::read(dir.join("handback.md")).is_ok_and(|bytes| digest(&bytes) == kept.digest);
        if !there || is_past(step.state) {
            return Ok(None);
        }
    }
    let left = if carried {
        "an earlier session's, to record from this run's state".to_owned()
    } else {
        kept.left(run.saved_table()?.get(&step.name))
    };
    Ok(Some(Hold {
        carried,
        line: format!(
            "recording {} {}: {}; run record --step {}",
            step.name,
            kept.verdict,
            one_line(&left),
            step.name
        ),
    }))
}

/// The steps held for an unfinished recording, and their `recording` lines.
///
/// # Errors
/// As [`read`].
pub(super) fn held(run: &Run) -> Result<(Vec<String>, Vec<String>), String> {
    let table = run.table()?;
    let (mut steps, mut lines) = (Vec::new(), Vec::new());
    if table.protocol == 2 {
        for step in &table.steps {
            if let Some(hold) = hold(run, step)? {
                steps.push(step.name.clone());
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
    refuse_but(run, step, false)
}

fn refuse_but(run: &Run, step: &str, carried_is_free: bool) -> Result<(), String> {
    if run.protocol()? != 2 {
        return Ok(());
    }
    let table = run.table()?;
    let Some(row) = table.get(step) else {
        return Ok(());
    };
    match hold(run, row)? {
        Some(hold) if !(hold.carried && carried_is_free) => Err(format!(
            "step {step} is held for its hand-back: {}",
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
        C::Step(args) if args.operation != "give-up" => (&args.run, &args.step),
        C::Brief(args) if args.work.is_none() => (&args.run, &args.step),
        C::Land(args) if !args.check => (&args.run, &args.step),
        C::LandRecord(args) => (&args.run, &args.step),
        C::ReformatRecord(args) => (&args.run, &args.step),
        C::Clean(args) => (&args.run, &args.step),
        C::Chore(args)
        | C::ReformatDo(args)
        | C::ReformatCheck(args)
        | C::SkillRecord(args)
        | C::SplitStart(args) => (&args.run, &args.step),
        _ => return Ok(()),
    };
    let review = matches!(command, C::Step(args) if args.operation == "review");
    // A path that is no run directory is left to the verb to refuse.
    Run::open(run).map_or(Ok(()), |run| refuse_but(&run, step, review))
}
