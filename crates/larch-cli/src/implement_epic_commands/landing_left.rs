//! Protocol 2 (#9787): what an earlier `land-record` of a landing left, and
//! what the forge shows of a landing that ended with no result.

use super::{
    Run, bindings,
    checkpoint::under_way,
    landing::{MERGE_SENT, landed_lines, reviewed_gate, same_change_heads, unstarted},
    recording::modified,
    unfinished,
    waitlist::ask_once,
};
use crate::bgjob_commands::jobs_left_under;
use larch_core::implement_epic::{
    attempt::AttemptVerb,
    forge::{ChangeState, RunForge},
    handback::{recording::utc_nanos, unfinished::LandingEffects},
    landing::{Outcome as Landing, SentMerge},
    last_line,
    lift::{disk, lift_settings},
    read_dir_optional, read_optional,
    table::{Step, StepState},
    timeline::is_full_sha,
};
use std::{fmt::Write as _, path::Path};

/// The lines of `land-record` for the landing `attempt` recorded whole:
/// nothing is done again, and no owner or approval is asked for.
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
    Ok(Some(vec![format!(
        "replay {step}: the landing of {attempt} was recorded whole at {} (next {}): nothing changed, no line for the session again",
        utc_nanos(receipt.when),
        receipt.verdict
    )]))
}

/// How far an earlier larch, which kept no recording, got.
pub(super) enum Left {
    /// To the end: the replay's lines.
    Whole(Vec<String>),
    /// Not to the end: the effects given say what it did already.
    Rest,
}

/// A round of the step an earlier larch may have made for the landing.
struct Round {
    number: u32,
    /// Its findings are the landing's.
    ours: bool,
}

/// A findings file from its first finding on: its record lines may differ.
fn items(findings: &str) -> &str {
    findings
        .find("## ")
        .map_or(findings, |start| &findings[start..])
}

/// The newest round with the landing's `findings`, else each round reserved
/// since `began` that has no other file.
fn rounds(dir: &Path, findings: &str, began: jiff::Timestamp) -> Result<Vec<Round>, String> {
    let mut names = Vec::new();
    for entry in read_dir_optional(dir)?.into_iter().flatten() {
        let entry = entry.map_err(|error| format!("{}: {error}", dir.display()))?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    let reserved = |name: &String| name.strip_prefix("round-")?.parse::<u32>().ok();
    let mut numbers: Vec<u32> = names.iter().filter_map(reserved).collect();
    numbers.sort_unstable();
    let mut bare = Vec::new();
    for number in numbers.into_iter().rev() {
        let file = dir.join(format!("findings-{number}.md"));
        if let Some(text) = read_optional(&file)? {
            if items(&text) == items(findings) {
                return Ok(vec![Round { number, ours: true }]);
            }
            continue;
        }
        let used = names.iter().any(|name| {
            name.split_once(&format!("-{number}"))
                .is_some_and(|(kind, rest)| {
                    kind != "round" && !rest.starts_with(|next: char| next.is_ascii_digit())
                })
        });
        if !used && modified(&dir.join(format!("round-{number}")))? >= began {
            bare.push(Round {
                number,
                ours: false,
            });
        }
    }
    Ok(bare)
}

/// Read what an earlier larch did of recording `output` for `step`, put it
/// into `effects`, and say what is left. `ended` is the file of the step's
/// directory last written before its first effect.
///
/// # Errors
/// Asks the operator once, and changes nothing, when the state doesn't tell
/// whether this landing's red is counted or which round is its own.
pub(super) fn begun_earlier(
    run: &Run,
    step: &Step,
    output: &str,
    ended: &str,
    effects: &mut LandingEffects,
) -> Result<Left, String> {
    let name = &step.name;
    let whole = |more: Vec<String>| {
        let mut lines = vec![format!(
            "replay {name}: an earlier larch recorded this landing whole: nothing changed, no line for the session again"
        )];
        lines.extend(more);
        Ok(Left::Whole(lines))
    };
    let unclear = |why: &str, act: &str| {
        let text = format!("The recording of {name}'s landing is unclear: {why}. {act}");
        let question = ask_once(run, std::slice::from_ref(name), &text)?;
        Err(format!("question {question} holds the step: {text}"))
    };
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
        _ => {}
    }
    let Some(findings) = &effects.findings else {
        return Ok(Left::Rest);
    };
    let dir = run.step_dir(name)?;
    let found = rounds(&dir, findings, modified(&dir.join(ended))?)?;
    if let [Round { number, ours: true }] = found[..] {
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
            [Round { number, .. }] => Some(number),
            _ => {
                let all: Vec<String> = found.iter().map(|one| one.number.to_string()).collect();
                return unclear(
                    &format!(
                        "rounds {} were reserved since, and none has its findings",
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
