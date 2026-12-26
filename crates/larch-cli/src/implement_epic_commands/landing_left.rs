//! Protocol 2 (#9787): what an earlier `land-record` of a landing left, and
//! what the forge shows of a landing that ended with no result.

use super::{
    Run, bindings,
    checkpoint::under_way,
    landing::{
        MERGE_SENT, landed_lines, reviewed_gate, same_change_heads, unchanged_since_asked,
        unstarted,
    },
    locks::lock_dir,
    recording::modified,
    steps::parked,
    unfinished,
    waitlist::ask_once,
};
use crate::bgjob_commands::jobs_left_under;
use larch_core::implement_epic::{
    attempt::AttemptVerb,
    forge::{ChangeState, RunForge},
    handback::{recording::utc_nanos, unfinished::LandingEffects},
    holder,
    landing::{Outcome as Landing, SentMerge},
    last_line,
    lift::{disk, lift_settings},
    read_dir_optional, read_optional,
    rounds::round_of_any,
    table::{Step, StepState, WaitingRow},
    timeline::{Holder, is_full_sha},
};
use std::{fmt::Write as _, path::Path};

/// The lines of `land-record` for the landing `attempt` recorded whole:
/// nothing is done again, and no owner or approval is asked for. What it
/// merged is named again, since a record that ended right after its receipt
/// never said it.
///
/// # Errors
/// Names a file that can't be read or removed.
pub(super) fn replayed(
    run: &Run,
    step: &str,
    attempt: &str,
) -> Result<Option<Vec<String>>, String> {
    let dir = run.step_dir(step)?;
    let Some(receipt) = unfinished::landed(&dir, attempt)? else {
        return Ok(None);
    };
    // Left by a record that ended right after its receipt.
    if unfinished::read(&dir)?.is_none() {
        unfinished::end(&dir)?;
    }
    let mut lines = vec![format!(
        "replay {step}: the landing of {attempt} was recorded whole at {} (next {}): nothing changed, no owner or approval asked for again",
        utc_nanos(receipt.when),
        receipt.verdict
    )];
    if let Some(output) = unfinished::landed_output(&dir, &receipt)? {
        lines.extend(landed_lines(&output));
    }
    Ok(Some(lines))
}

/// How far an earlier larch, which kept no recording, got.
pub(super) enum Left {
    /// To the end: the replay's lines.
    Whole(Vec<String>),
    /// Not to the end: the effects given say what it did already.
    Rest,
}

/// A findings file from its first finding on: its record lines may differ.
fn items(findings: &str) -> &str {
    findings
        .find("## ")
        .map_or(findings, |start| &findings[start..])
}

/// The rounds reserved since `began` that may be the landing's: those with its
/// `findings`, and `true`; else those with no file but their reservation. An
/// earlier landing can have had the same findings.
fn rounds(dir: &Path, findings: &str, began: jiff::Timestamp) -> Result<(Vec<u32>, bool), String> {
    let mut names = Vec::new();
    for entry in read_dir_optional(dir)?.into_iter().flatten() {
        let entry = entry.map_err(|error| format!("{}: {error}", dir.display()))?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    let reserved = |name: &String| name.strip_prefix("round-")?.parse::<u32>().ok();
    let (mut ours, mut bare) = (Vec::new(), Vec::new());
    for number in names.iter().filter_map(reserved) {
        if modified(&dir.join(format!("round-{number}")))? < began {
            continue;
        }
        let used =
            |name: &String| !name.starts_with("round-") && round_of_any(name) == Some(number);
        match read_optional(&dir.join(format!("findings-{number}.md")))? {
            Some(text) if items(&text) == items(findings) => ours.push(number),
            None if !names.iter().any(used) => bare.push(number),
            _ => {}
        }
    }
    let matched = !ours.is_empty();
    let mut found = if matched { ours } else { bare };
    found.sort_unstable();
    Ok((found, matched))
}

/// Read what an earlier larch did of recording `output` for `step`, put it
/// into `effects`, and say what is left. `ended` is the file of the step's
/// directory last written before its first effect, and `accepted` says that it
/// kept the result as taken.
///
/// # Errors
/// Asks the operator once, and changes nothing, when the state doesn't tell
/// whether this landing's red is counted, which round is its own, or whether
/// its approval is settled.
pub(super) fn begun_earlier(
    run: &Run,
    step: &Step,
    output: &str,
    (ended, accepted): (&str, bool),
    effects: &mut LandingEffects,
) -> Result<Left, String> {
    let name = &step.name;
    let whole = |more: Vec<String>| {
        let mut lines = vec![format!(
            "replay {name}: an earlier larch recorded this landing whole: nothing changed, no owner or approval asked for again"
        )];
        lines.extend(more);
        Ok(Left::Whole(lines))
    };
    let unclear = |why: &str, act: &str| {
        let text = format!("The recording of {name}'s landing is unclear: {why}. {act}");
        let question = ask_once(run, std::slice::from_ref(name), &text)?;
        Err(format!("question {question} holds the step: {text}"))
    };
    let dir = run.step_dir(name)?;
    let ended = modified(&dir.join(ended))?;
    let landing = Landing::parse(last_line(output));
    let red = matches!(landing, Some(Landing::Red { .. }));
    match &landing {
        Some(Landing::Merged | Landing::AlreadyMerged)
            if matches!(step.state, StepState::Merged | StepState::Done) =>
        {
            return whole(landed_lines(output));
        }
        // Its note says that an owner was asked, and the state that one is due.
        Some(Landing::Blocked(_))
            if unstarted(output).is_some() && effects.asked && step.state == StepState::Review =>
        {
            return whole(Vec::new());
        }
        // Its question was asked, and may be settled since.
        Some(Landing::Blocked(why))
            if unstarted(output).is_some()
                && effects.asked
                && unfinished::asked_since(run, name, &unchanged_since_asked(why), ended)?
                    .is_some() =>
        {
            return whole(Vec::new());
        }
        // It saved the heads, then the row, which goes once it is settled.
        Some(Landing::ReviewRequired { pr, .. }) => {
            let owed = |row: &WaitingRow| row.reference == *pr && row.holds.contains(name);
            if run.waiting()?.iter().any(owed) {
                return whole(Vec::new());
            }
            if accepted || parked(run)?.contains(name) {
                return unclear(
                    &format!(
                        "the approval of {pr} may be recorded and settled already, its waiting row gone"
                    ),
                    "Is it settled? If it is, record nothing more of this landing; if not, run `land` again and record that landing",
                );
            }
        }
        _ => {}
    }
    let Some(findings) = &effects.findings else {
        return Ok(Left::Rest);
    };
    let (found, matched) = rounds(&dir, findings, ended)?;
    if let ([number], true) = (&found[..], matched) {
        let marked = read_optional(&dir.join("fix-round"))?;
        if marked.is_some_and(|text| text.trim() == number.to_string())
            || dir.join(format!("answers-{number}.md")).exists()
        {
            return whole(Vec::new());
        }
    }
    if step.state == StepState::Review {
        effects.counted = red && step.red_after > 0;
        effects.round = match found[..] {
            [] => None,
            [number] => Some(number),
            _ => {
                let all: Vec<String> = found.iter().map(u32::to_string).collect();
                let has = if matched { "each has" } else { "none has" };
                return unclear(
                    &format!(
                        "rounds {} were reserved since, and {has} its findings",
                        all.join(", ")
                    ),
                    "Which is its own? Move the `round-<n>` file of each other one out of the step's directory, then run land-record again",
                );
            }
        };
    } else if red && step.red_after > 0 {
        return unclear(
            &format!(
                "red_after is {}, the step is still {}, and no round has its findings",
                step.red_after, step.state
            ),
            "Is this red counted? If it is, run `step review` for the step, then land-record again; if not, run `land` again and record that landing",
        );
    }
    Ok(Left::Rest)
}

/// Check that the landing locks tell who holds them, the step's own, in `dir`,
/// and every project's. A lock that is not there holds nothing.
///
/// # Errors
/// Names one that can't be read or names no holder, or their directory.
fn locks_told(run: &Run, dir: &Path) -> Result<(), String> {
    let mut locks = vec![dir.join("landing.lock")];
    let projects = lock_dir(&Run::settings()?, &run.dir);
    for entry in read_dir_optional(&projects)?.into_iter().flatten() {
        let entry = entry.map_err(|error| format!("{}: {error}", projects.display()))?;
        if entry.file_name().to_string_lossy().ends_with(".lock") {
            locks.push(entry.path());
        }
    }
    for path in locks {
        if let Some(line) = read_optional(&path)?
            && (holder::pid(&line).is_none() || Holder::of_lock_line(&line).is_none())
        {
            return Err(format!("{} names no holder", path.display()));
        }
    }
    Ok(())
}

/// What the forge shows of the step's landing in `job`, which ended with no
/// landing line: the output of an `already-merged` landing once every PR is
/// merged as the step agreed, or why that isn't known, for `land` to take up.
///
/// # Errors
/// The run's own files that can't be read.
pub(super) async fn reconciled(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    job: &str,
) -> Result<Result<String, String>, String> {
    let name = &step.name;
    let dir = run.step_dir(name)?;
    if under_way(run, name)? {
        return Ok(Err(
            "a landing or the owner of the step still runs: wait for its end".to_owned(),
        ));
    }
    if let Err(why) = locks_told(run, &dir) {
        return Ok(Err(format!(
            "whether a landing of it still runs can't be told: {why}: once no landing runs, mend or remove that lock, then record it again"
        )));
    }
    let (jobs, unread) = jobs_left_under(&dir, &bindings::bgjob_registry_root());
    let landing = |left: &str| left == job || AttemptVerb::of_job(left) == Some(AttemptVerb::Land);
    if let Some((left, pid)) = jobs.iter().find(|(left, _)| landing(left)) {
        return Ok(Err(format!(
            "its job {left} (process {pid}) is not known to have ended: wait for its end"
        )));
    }
    if let Some(why) = unread {
        return Ok(Err(format!(
            "whether its job ended can't be read: {why}: once it can, record it again"
        )));
    }
    let left = lift_settings(bindings::env)
        .and_then(|settings| disk::unrestored(&settings.state_dir, None));
    match left {
        Ok(left) if left.is_empty() => {}
        Ok(left) => {
            return Ok(Err(format!(
                "approvals a lift took off are not known to be restored ({}): run `approvals restore`, then record it again",
                left[0].display()
            )));
        }
        Err(why) => {
            return Ok(Err(format!(
                "whether approvals are restored can't be read: {why}: once it can, record it again"
            )));
        }
    }
    if let Some(text) = read_optional(&dir.join(MERGE_SENT))? {
        let pr = SentMerge::parse(&text).map_or_else(|| "a PR".to_owned(), |sent| sent.pr);
        return Ok(Err(format!(
            "the merge it sent for {pr} is still to be checked: land again, which checks it and sends no second one"
        )));
    }
    if step.mr.is_empty() || step.mr.len() != step.head.len() {
        return Ok(Err("the step has no agreed PR: land again".to_owned()));
    }
    let mut output = String::new();
    for pr in &step.mr {
        let change = match forge.read_change(pr).await {
            Ok(change) => change,
            Err(error) => return Ok(Err(format!("{pr} can't be read: {error}: land again"))),
        };
        if change.state != ChangeState::Merged {
            let state = if change.state == ChangeState::Open {
                "open"
            } else {
                "closed"
            };
            return Ok(Err(format!("{pr} is {state}, not merged: land again")));
        }
        let Some(commit) = change.merge_commit.filter(|commit| is_full_sha(commit)) else {
            return Ok(Err(format!(
                "the forge names no merge commit of {pr} yet: land again"
            )));
        };
        let _ = writeln!(output, "head {pr} {} {commit}", change.head);
    }
    output.push_str(&Landing::AlreadyMerged.line(name));
    let adopted = match same_change_heads(forge, 2, step, &output).await {
        Ok(heads) => heads,
        Err(why) => return Ok(Err(format!("{why}: land again"))),
    };
    for ((pr, agreed), line) in step.mr.iter().zip(&step.head).zip(output.lines()) {
        let head = line.split(' ').nth(2).unwrap_or_default();
        if head != agreed && !adopted.iter().any(|(moved, _)| moved == pr) {
            return Ok(Err(format!("{pr} merged at {head}, not at {agreed}")));
        }
    }
    if let Some(Landing::Blocked(why)) = reviewed_gate(forge, run, step).await {
        return Ok(Err(why));
    }
    Ok(Ok(output))
}
