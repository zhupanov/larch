//! Protocol 2 (#9787): what an earlier `land-record` of a landing left, and
//! what the forge shows of a landing that ended with no result.

use super::{
    Run, bindings,
    checkpoint::under_way,
    landing::{
        MERGE_SENT, landed_lines, note_lifts, reviewed_gate, unchanged_since_asked, unstarted,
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
    elsewhere,
    forge::{ChangeState, RunForge},
    handback::{
        recording::{digest, utc_nanos},
        unfinished::LandingEffects,
    },
    holder,
    identity::step_prs,
    landing::{Outcome as Landing, SentMerge},
    last_line,
    lift::{disk, lift_settings},
    read_dir_optional, read_evidence, read_optional,
    rounds::round_of_any,
    table::{Step, StepState, WaitingKind, one_line},
    timeline::{Holder, is_full_sha},
};
use std::{fmt::Write as _, fs, path::Path};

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

/// The digest of the findings file of round `number` when it is `findings` but
/// for the heads its first line names: an earlier larch named the heads agreed
/// on there, not the ones tested. That line names as many, each in full.
fn stale(dir: &Path, number: u32, findings: &str) -> Result<Option<String>, String> {
    /// How many heads the first line names, and all that follows it.
    fn parts(text: &str) -> Option<(usize, &str)> {
        let (first, rest) = text.split_once('\n')?;
        let heads: Vec<&str> = first.strip_prefix("heads: ")?.split(',').collect();
        let full = heads.iter().all(|head| is_full_sha(head));
        full.then_some((heads.len(), rest))
    }
    let own = parts(findings);
    let there = read_evidence(&dir.join(format!("findings-{number}.md")))?;
    Ok(there
        .filter(|text| text != findings && own.is_some() && parts(text) == own)
        .map(|text| digest(text.as_bytes())))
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

/// Whether the step has every head that `output` names, whatever change
/// another one makes.
fn has_heads(step: &Step, output: &str) -> bool {
    let mut heads = output.lines().filter_map(|line| line.strip_prefix("head "));
    heads.all(|line| {
        let mut words = line.split(' ');
        let (pr, head) = (words.next(), words.next());
        let mut saved = step.mr.iter().zip(&step.head);
        saved.any(|(mr, at)| {
            pr == Some(mr.as_str()) && head.is_some_and(|head| at.eq_ignore_ascii_case(head))
        })
    })
}

/// The replay's lines for a landing an earlier larch recorded to the end.
fn whole(name: &str, more: Vec<String>) -> Left {
    let mut lines = vec![format!(
        "replay {name}: an earlier larch recorded this landing whole: nothing changed, no owner or approval asked for again"
    )];
    lines.extend(more);
    Left::Whole(lines)
}

/// Ask the operator once what the state doesn't tell, and refuse.
fn unclear(run: &Run, name: &String, why: &str, act: &str) -> Result<Left, String> {
    let text = format!("The recording of {name}'s landing is unclear: {why}. {act}");
    let question = ask_once(run, std::slice::from_ref(name), &text)?;
    Err(format!("question {question} holds the step: {text}"))
}

/// Read what an earlier larch did of recording `output` for `step`, put it
/// into `effects`, and say what is left. `ended` is the file of the step's
/// directory last written before its first effect, and `accepted` says that it
/// kept the result as taken.
///
/// # Errors
/// Asks the operator once, and changes nothing, when the state doesn't tell
/// whether this landing's red is counted, which round is its own, or whether
/// its approval is recorded or settled.
pub(super) fn begun_earlier(
    run: &Run,
    step: &Step,
    output: &str,
    (ended, accepted): (&str, bool),
    effects: &mut LandingEffects,
) -> Result<Left, String> {
    let name = &step.name;
    let dir = run.step_dir(name)?;
    // A job that was lost has no such file, and what merged needs none.
    let ended = || modified(&dir.join(ended));
    let landing = Landing::parse(last_line(output));
    match &landing {
        Some(Landing::Merged | Landing::AlreadyMerged)
            if matches!(step.state, StepState::Merged | StepState::Done) =>
        {
            return Ok(whole(name, landed_lines(output)));
        }
        // Its note says that an owner was asked, and the state that one is due.
        Some(Landing::Blocked(_))
            if unstarted(output).is_some() && effects.asked && step.state == StepState::Review =>
        {
            return Ok(whole(name, Vec::new()));
        }
        // Its question was asked, and may be settled since.
        Some(Landing::Blocked(why))
            if unstarted(output).is_some()
                && effects.asked
                && unfinished::asked_since(run, name, &unchanged_since_asked(why), ended()?)?
                    .is_some() =>
        {
            return Ok(whole(name, Vec::new()));
        }
        // It saved the heads, then the row, which goes once it is settled.
        Some(Landing::ReviewRequired { pr, why }) => {
            let rows = run.waiting()?;
            let mut owed = rows
                .iter()
                .filter(|row| row.reference == *pr && row.holds.contains(name));
            if let Some(row) = owed.next() {
                let mut noted = step.clone();
                note_lifts(&mut noted, output);
                if row.kind == WaitingKind::Approval
                    && row.why == one_line(why)
                    && has_heads(step, output)
                    && noted.note == step.note
                {
                    return Ok(whole(name, Vec::new()));
                }
                return unclear(
                    run,
                    name,
                    &format!(
                        "a waiting row of {pr} holds the step, but that row, the step's heads or its note are not what this landing leaves"
                    ),
                    "Is the approval this landing asked for still owed? If it is, run `land` again and record that landing; if not, record nothing more of this one",
                );
            }
            if accepted || parked(run)?.contains(name) {
                return unclear(
                    run,
                    name,
                    &format!(
                        "the approval of {pr} may be recorded and settled already, its waiting row gone"
                    ),
                    "Is it settled? If it is, record nothing more of this landing; if not, run `land` again and record that landing",
                );
            }
        }
        _ => {}
    }
    if effects.findings.is_none() {
        return Ok(Left::Rest);
    }
    let red = matches!(landing, Some(Landing::Red { .. }));
    round_begun(run, step, red, ended()?, effects)
}

/// [`begun_earlier`] for a `red` or a conflict, which `ended` then: its count
/// and its round.
fn round_begun(
    run: &Run,
    step: &Step,
    red: bool,
    ended: jiff::Timestamp,
    effects: &mut LandingEffects,
) -> Result<Left, String> {
    let name = &step.name;
    let dir = run.step_dir(name)?;
    let Some(findings) = &effects.findings else {
        return Ok(Left::Rest);
    };
    let (found, matched) = rounds(&dir, findings, ended)?;
    if let ([number], true) = (&found[..], matched) {
        let marked = read_optional(&dir.join("fix-round"))?;
        if marked.is_some_and(|text| text.trim() == number.to_string())
            || dir.join(format!("answers-{number}.md")).exists()
        {
            return Ok(whole(name, Vec::new()));
        }
    }
    if found.len() > 1 {
        let all: Vec<String> = found.iter().map(u32::to_string).collect();
        let has = if matched { "each has" } else { "none has" };
        return unclear(
            run,
            name,
            &format!(
                "rounds {} were reserved since, and {has} its findings",
                all.join(", ")
            ),
            "Which is its own? Move the `round-<n>` file of each other one out of the step's directory, then run land-record again",
        );
    }
    let own = found.first().copied();
    if step.state == StepState::Review {
        effects.counted = red && step.red_after > 0;
        effects.round = own;
    } else if red && step.red_after > 0 {
        let has = own.filter(|_| matched).map_or_else(
            || "no round has".to_owned(),
            |number| format!("round {number} has"),
        );
        return unclear(
            run,
            name,
            &format!(
                "red_after is {}, the step is still {}, and {has} its findings",
                step.red_after, step.state
            ),
            "Is this red counted? If it is, run `step review` for the step, then land-record again; if not, run `land` again and record that landing",
        );
    } else {
        effects.round = own.filter(|_| matched);
    }
    if let Some(number) = effects.round.filter(|_| matched) {
        effects.stale = stale(&dir, number, findings)?;
    }
    Ok(Left::Rest)
}

/// Check that the landing locks tell who holds them, the step's own, in `dir`,
/// and every project's. A lock that is not there holds nothing; a link that
/// leads nowhere is there.
///
/// # Errors
/// Names one that can't be read or names no holder, or their directory.
fn locks_told(run: &Run, dir: &Path) -> Result<(), String> {
    let mut locks = vec![dir.join("landing.lock")];
    let projects = lock_dir(&Run::settings()?, &run.dir);
    let bad = |why: &dyn std::fmt::Display| format!("{}: {why}", projects.display());
    let entries = read_dir_optional(&projects)?;
    if entries.is_none() {
        match fs::symlink_metadata(&projects) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(bad(&error)),
            Ok(_) => return Err(bad(&"it leads to no directory")),
        }
    }
    for entry in entries.into_iter().flatten() {
        let entry = entry.map_err(|error| bad(&error))?;
        if entry.file_name().to_string_lossy().ends_with(".lock") {
            locks.push(entry.path());
        }
    }
    for path in locks {
        if let Some(line) = read_evidence(&path)?
            && (holder::pid(&line).is_none() || Holder::of_lock_line(&line).is_none())
        {
            return Err(format!("{} names no holder", path.display()));
        }
    }
    Ok(())
}

/// The output [`reconciled`] makes of a landing, and why a PR of the step
/// could not be judged, when it tells of a merge read past that one.
pub(super) type Made = (String, Option<String>);

/// What the forge shows of the step's landing in `job`, which ended with no
/// landing line: the output of an `already-merged` landing once every PR is
/// merged as the step agreed, that of one that ended on the first PR merged at
/// another head (#9788), or why neither is known, for `land` to take up. A PR
/// that can't be judged hides no later one's merge at another head.
///
/// # Errors
/// The run's own files that can't be read.
pub(super) async fn reconciled(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    job: &str,
) -> Result<Result<Made, String>, String> {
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
    // Only another change that merged, read below, needs no landing to be told.
    let sent = read_optional(&dir.join(MERGE_SENT))?.map(|text| {
        let pr = SentMerge::parse(&text).map_or_else(|| "a PR".to_owned(), |sent| sent.pr);
        format!(
            "the merge it sent for {pr} is still to be checked: land again, which checks it and sends no second one"
        )
    });
    if step.mr.is_empty() || step.mr.len() != step.head.len() {
        return Ok(Err("the step has no agreed PR: land again".to_owned()));
    }
    let mut output = String::new();
    // Why the first PR that can't be judged can't be.
    let mut unjudged: Option<String> = None;
    let agreed = step_prs(&step.mr, &step.head);
    for (pr, at) in step.mr.iter().zip(&step.head) {
        let change = match forge.read_change(pr).await {
            Ok(change) => change,
            Err(error) => {
                unjudged.get_or_insert_with(|| format!("{pr} can't be read: {error}: land again"));
                continue;
            }
        };
        if change.state != ChangeState::Merged {
            let state = if change.state == ChangeState::Open {
                "open"
            } else {
                "closed"
            };
            unjudged.get_or_insert_with(|| format!("{pr} is {state}, not merged: land again"));
            continue;
        }
        let head = &change.head;
        let commit = change.merge_commit.filter(|commit| is_full_sha(commit));
        let shown = commit.as_deref().unwrap_or("-");
        if unjudged.is_none() {
            let _ = writeln!(output, "head {pr} {head} {shown}");
        }
        let merge = (pr.as_str(), at.as_str(), head.as_str());
        if let Some(why) = elsewhere::unresolved(forge, &agreed, &step.note, merge).await {
            if unjudged.is_some() {
                let _ = writeln!(output, "{}{pr} {head} {shown}", elsewhere::APART);
            }
            output.push_str(&Landing::Blocked(why).line(name));
            return Ok(Ok((output, unjudged)));
        }
        if commit.is_none() {
            unjudged.get_or_insert_with(|| {
                format!("the forge names no merge commit of {pr} yet: land again")
            });
        }
    }
    if let Some(why) = sent.or(unjudged) {
        return Ok(Err(why));
    }
    output.push_str(&Landing::AlreadyMerged.line(name));
    if let Some(Landing::Blocked(why)) = reviewed_gate(forge, run, step).await {
        return Ok(Err(why));
    }
    Ok(Ok((output, None)))
}
