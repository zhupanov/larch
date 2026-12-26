//! The attempts of `land`, `reformat-do` and `reformat-check` (#9780).
//!
//! Each keeps its identity in the step's directory before its work starts and
//! its result's digest after it, and `land-record` and `reformat-record` take
//! a result only from the attempt that printed it.

use super::{
    Run,
    binding::Pace,
    bindings,
    landing::{Given, land_given, landing_effects, record_landing_checked},
    landing_left::{Left, begun_earlier, reconciled, replayed},
    locks,
    recording::CheckedResult,
    round_files::write_durable,
    scripted::{
        ScriptClaim, Workspace, from_project, merge_base, reformat_branch, reformat_make,
        reformat_recheck, reformat_settle_checked,
    },
    unfinished,
};
use crate::bgjob_commands::ENV_JOB;
use larch_core::implement_epic::{
    attempt::{Attempt, AttemptEnd, AttemptVerb, attempt_line, digest, named, shown},
    forge::{ChangeState, RunForge},
    is_token, landing, last_line, read_dir_optional, read_optional,
    reformat::{self, MrLine},
    table::{Step, StepKind, one_line, project_of},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

const DIR: &str = "attempts";

fn step_of(run: &Run, name: &str) -> Result<Step, String> {
    let table = run.table()?;
    let step = table.get(name).ok_or_else(|| format!("no step `{name}`"))?;
    Ok(step.clone())
}

/// Hold the step's attempts: an attempt is registered, from the read of its
/// inputs on, and a result recorded, one at a time.
async fn hold(pace: &Pace, run: &Run, name: &str) -> Result<ScriptClaim, String> {
    let path = run.step_dir(name)?.join("attempts.lock");
    let pid = std::process::id();
    let line = locks::started(pid, &landing::lock_line(pid, name, &run.epic()));
    if locks::wait_for(pace, &path, &line).await? {
        return Ok(ScriptClaim { path, line });
    }
    Err(format!(
        "another command holds the attempts of step {name} ({}): run this one again",
        path.display()
    ))
}

/// [`hold`] the attempts of a step to register one, unless a recording was
/// left unfinished while this command waited: its hold was checked before.
async fn hold_free(pace: &Pace, run: &Run, name: &str) -> Result<ScriptClaim, String> {
    let held = hold(pace, run, name).await?;
    unfinished::refuse(run, name)?;
    Ok(held)
}

/// The run's name: its directory's.
fn run_name(run: &Run) -> String {
    let name = run.dir.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// The background job this process is the command of, when the job is the
/// step's own; `-` for none.
fn own_job(step_dir: &Path) -> String {
    let job = bindings::env(ENV_JOB).map(PathBuf::from);
    job.filter(|job| {
        let dir = job.parent().and_then(|dir| fs::canonicalize(dir).ok());
        dir.is_some() && dir == fs::canonicalize(step_dir).ok()
    })
    .and_then(|job| Some(job.file_name()?.to_str()?.to_owned()))
    .filter(|job| is_token(job))
    .unwrap_or_else(|| "-".to_owned())
}

/// The numbers of the step's attempts, in order.
fn numbers(dir: &Path) -> Result<Vec<u32>, String> {
    let Some(entries) = read_dir_optional(dir)? else {
        return Ok(Vec::new());
    };
    let mut numbers = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("{}: {error}", dir.display()))?;
        let name = entry.file_name();
        let number = name.to_str().and_then(|name| name.strip_suffix(".json"));
        numbers.extend(number.and_then(|number| number.parse::<u32>().ok()));
    }
    numbers.sort_unstable();
    Ok(numbers)
}

/// The attempt's file in the step's directory.
fn record_file(attempt: &Attempt) -> String {
    let number = attempt.id.split('.').next().unwrap_or_default();
    format!("{DIR}/{number}.json")
}

fn save(step_dir: &Path, attempt: &Attempt) -> Result<(), String> {
    let text = serde_json::to_string(attempt).map_err(|error| error.to_string())?;
    write_durable(
        step_dir,
        &record_file(attempt),
        format!("{text}\n").as_bytes(),
        None,
    )
}

/// Give `attempt` its place among the step's attempts and keep it. The place
/// is taken by a new file, so two attempts never share one; one that dies
/// before its record is whole did no work.
fn begin(step_dir: &Path, attempt: &mut Attempt) -> Result<(), String> {
    let dir = step_dir.join(DIR);
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut number = numbers(&dir)?.last().map_or(1, |last| last + 1);
    loop {
        let path = dir.join(format!("{number}.json"));
        match fs::File::create_new(&path) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => number += 1,
            Err(error) => return Err(format!("{}: {error}", path.display())),
        }
    }
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    attempt.id = format!("{number}.{}", &nonce[..8]);
    save(step_dir, attempt)
}

/// Run `work` as `attempt`: its identity first, which ends the hold on the
/// step's attempts, then its lines with the attempt's own before them, whose
/// digest the record keeps.
async fn run_attempt(
    step_dir: &Path,
    held: ScriptClaim,
    mut attempt: Attempt,
    work: impl Future<Output = Result<Vec<String>, String>>,
) -> Result<Vec<String>, String> {
    begin(step_dir, &mut attempt)?;
    drop(held);
    let mut lines = work.await?;
    lines.insert(0, attempt_line(&attempt.step, &attempt.id));
    let last = lines.last().map(String::as_str);
    attempt.end = Some(AttemptEnd {
        result: digest(&lines.join("\n")),
        yielded: matches!(
            last,
            Some("held running" | "blocked a landing of this step runs")
        ),
        merged: matches!(
            last.and_then(landing::Outcome::parse),
            Some(landing::Outcome::Merged | landing::Outcome::AlreadyMerged)
        ),
    });
    save(step_dir, &attempt)?;
    Ok(lines)
}

fn new_attempt(run: &Run, step_dir: &Path, step: &Step, verb: AttemptVerb) -> Attempt {
    Attempt {
        id: String::new(),
        run: run_name(run),
        step: step.name.clone(),
        verb,
        job: own_job(step_dir),
        project: String::new(),
        issue: step.issue.clone(),
        branch: None,
        prs: Vec::new(),
        heads: Vec::new(),
        base: None,
        end: None,
        accepted: false,
    }
}

/// `land`, as an attempt on the PRs and heads given, or the state's.
///
/// # Errors
/// As [`land_given`], and a record that can't be kept.
pub async fn land(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    workspace: &dyn Workspace,
    name: &str,
    given: Given,
) -> Result<Vec<String>, String> {
    let held = hold_free(pace, run, name).await?;
    let step = step_of(run, name)?;
    let dir = run.step_dir(name)?;
    let (prs, heads) = given
        .clone()
        .unwrap_or_else(|| (step.mr.clone(), step.head.clone()));
    let first = prs.first().and_then(|pr| project_of(pr));
    let attempt = Attempt {
        project: first.unwrap_or("-").to_owned(),
        prs,
        heads,
        ..new_attempt(run, &dir, &step, AttemptVerb::Land)
    };
    let work = Box::pin(land_given(forge, pace, run, workspace, name, given));
    run_attempt(&dir, held, attempt, work).await
}

/// `reformat-do`, as an attempt bound to the project and the branch it makes
/// or takes up.
///
/// # Errors
/// As [`reformat_make`], and a record that can't be kept.
pub async fn reformat_do(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    workspace: &dyn Workspace,
    name: &str,
) -> Result<Vec<String>, String> {
    let held = hold_free(pace, run, name).await?;
    let step = step_of(run, name)?;
    let dir = run.step_dir(name)?;
    let issue = step
        .issue
        .clone()
        .ok_or_else(|| format!("step `{name}` has no issue"))?;
    let project = project_of(&issue).ok_or("the issue has no project")?;
    let base = match forge.settings(project).await {
        Ok(settings) => forge.branch(project, &settings.default_branch).await,
        Err(why) => Err(why),
    };
    let attempt = Attempt {
        project: project.to_owned(),
        branch: Some(reformat_branch(&issue)),
        prs: step.mr.clone(),
        heads: step.head.clone(),
        base: base.ok().flatten().map(|branch| branch.head),
        ..new_attempt(run, &dir, &step, AttemptVerb::ReformatDo)
    };
    let work = reformat_make(forge, pace, run, workspace, name);
    run_attempt(&dir, held, attempt, work).await
}

/// `reformat-check`, as an attempt bound to the step's PR, its head and the
/// merge base the formatters start from, all of one read.
///
/// # Errors
/// As [`reformat_recheck`], and a record that can't be kept.
pub async fn reformat_check(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    workspace: &dyn Workspace,
    name: &str,
) -> Result<Vec<String>, String> {
    let held = hold_free(pace, run, name).await?;
    let step = step_of(run, name)?;
    let dir = run.step_dir(name)?;
    let pr = step.mr.first().ok_or("the step has no PR")?;
    let change = forge
        .read_change(pr)
        .await
        .map_err(|error| error.to_string())?;
    let base = merge_base(&change).ok_or_else(|| {
        format!(
            "the forge reports no merge base for {pr} at {}: run the command again",
            change.head
        )
    })?;
    let attempt = Attempt {
        project: project_of(pr).ok_or("the PR has no project")?.to_owned(),
        branch: Some(change.branch.clone()),
        prs: vec![pr.clone()],
        heads: vec![change.head.clone()],
        base: Some(base.to_owned()),
        ..new_attempt(run, &dir, &step, AttemptVerb::ReformatCheck)
    };
    let work = reformat_recheck(forge, pace, run, workspace, name, change);
    run_attempt(&dir, held, attempt, work).await
}

/// The attempts of this run in the step's directory, the newest first.
fn kept(run: &Run, name: &str) -> Result<impl Iterator<Item = Result<Attempt, String>>, String> {
    let dir = run.step_dir(name)?.join(DIR);
    let run_name = run_name(run);
    let read = move |number: u32| {
        let path = dir.join(format!("{number}.json"));
        let text = read_optional(&path)?.unwrap_or_default();
        serde_json::from_str::<Attempt>(&text)
            .map_err(|_| format!("{} is no whole attempt: {AGAIN}", path.display()))
    };
    let numbers = numbers(&run.step_dir(name)?.join(DIR))?;
    // A former session's attempts came with the step's files.
    Ok(numbers.into_iter().rev().map(read).filter(move |attempt| {
        attempt
            .as_ref()
            .map_or(true, |attempt| attempt.run == run_name)
    }))
}

/// One that yielded to a running job leaves that job's current.
fn yielded(attempt: &Attempt) -> bool {
    attempt.end.as_ref().is_some_and(|end| end.yielded)
}

/// The step's newest landing of this run: what the step agreed on last, before
/// a hand-back records it, once it ended with every PR merged. One that
/// yielded to another job is it only when there is no other.
///
/// # Errors
/// An attempt that can't be read.
pub(super) fn newest_landing(run: &Run, name: &str) -> Result<Option<Attempt>, String> {
    let mut waited = None;
    for attempt in kept(run, name)? {
        let attempt = attempt?;
        if attempt.verb != AttemptVerb::Land {
            continue;
        }
        if !yielded(&attempt) {
            return Ok(Some(attempt));
        }
        waited.get_or_insert(attempt);
    }
    Ok(waited)
}

/// The step's attempt whose result `output` is, still its current one; `None`
/// for the output of an older larch, in a step with no attempt of this run.
fn attempt_of(
    run: &Run,
    name: &str,
    verbs: &[AttemptVerb],
    output: &str,
) -> Result<Option<Attempt>, String> {
    let given = named(output)?;
    let mut current = None;
    for attempt in kept(run, name)? {
        let attempt = attempt?;
        if given == Some(format!("{} {}", attempt.step, attempt.id).as_str()) {
            attempt.owns(&run_name(run), verbs, output)?;
            return Ok(Some(attempt));
        }
        if !yielded(&attempt) {
            current = Some(attempt);
            break;
        }
    }
    let supplied = given.map_or_else(|| "no attempt".to_owned(), shown);
    match current {
        Some(current) => Err(format!(
            "the current attempt of step {name} is {current}, and the file is of {supplied}: {AGAIN}"
        )),
        None if given.is_none() => Ok(None),
        None => Err(format!(
            "step {name} has no attempt of this run, and the file is of {supplied}: {AGAIN}"
        )),
    }
}

/// The way on from a result that is not the current attempt's.
pub(super) const AGAIN: &str = "record the current attempt's own output, or run the command again, which takes up a merge already sent and a PR already made";

/// The newest of the step's jobs that landed or reformatted.
///
/// # Errors
/// A job's file that can't be read.
fn newest_job(run: &Run, name: &str) -> Result<Option<(AttemptVerb, String)>, String> {
    let dir = run.step_dir(name)?.join("bgjob");
    let Some(entries) = read_dir_optional(&dir)? else {
        return Ok(None);
    };
    let failed = |error: std::io::Error| format!("{}: {error}", dir.display());
    let mut newest = None;
    for entry in entries {
        let entry = entry.map_err(failed)?;
        let file = entry.file_name().to_string_lossy().into_owned();
        let Some(job) = file.strip_suffix(".stdout.log") else {
            continue;
        };
        if AttemptVerb::of_job(job).is_some() {
            let meta = entry.metadata().map_err(failed)?;
            // The file is made as the job starts.
            let started = meta
                .created()
                .or_else(|_| meta.modified())
                .map_err(failed)?;
            newest = newest.max(Some((started, job.to_owned())));
        }
    }
    Ok(newest.and_then(|(_, job)| Some((AttemptVerb::of_job(&job)?, job))))
}

/// The job of an older larch that printed `output`, and its verb: the
/// [`newest_job`], finished.
///
/// # Errors
/// A job's file that can't be read.
fn older_job(run: &Run, name: &str, output: &str) -> Result<Option<(AttemptVerb, String)>, String> {
    let Some((verb, job)) = newest_job(run, name)? else {
        return Ok(None);
    };
    let dir = run.step_dir(name)?.join("bgjob");
    let read = |end: &str| read_optional(&dir.join(format!("{job}.{end}")));
    let ended = read("result.env")?.unwrap_or_default();
    let own = ended.lines().any(|line| line == "BGJOB_RC=0")
        && read("stdout.log")?.is_some_and(|text| digest(&text) == digest(output));
    Ok(own.then_some((verb, job)))
}

/// The step's current landing, for an output with no landing line: its
/// attempt, or the job of an older larch.
fn current_landing(
    run: &Run,
    name: &str,
    output: &str,
) -> Result<(Option<Attempt>, Option<String>), String> {
    let current = kept(run, name)?.find(|attempt| !attempt.as_ref().is_ok_and(yielded));
    let given = named(output)?;
    let job = match &current {
        Some(Err(why)) => return Err(why.clone()),
        Some(Ok(attempt)) if attempt.verb == AttemptVerb::Land => {
            let own = format!("{} {}", attempt.step, attempt.id);
            // One cut off names it and has no landing line; one that has a
            // line of a landing is its whole result, changed.
            let cut = |given| {
                let landing = |line| landing::Outcome::parse(line).is_some();
                given == own && !output.lines().any(landing)
            };
            if given.is_none_or(cut) {
                return Ok((Some(attempt.clone()), Some(attempt.job.clone())));
            }
            None
        }
        Some(Ok(_)) => None,
        None => newest_job(run, name)?
            .filter(|(verb, _)| *verb == AttemptVerb::Land && given.is_none())
            .map(|(_, job)| job),
    };
    if job.is_none() {
        return Err(format!(
            "the output ends in no landing line, and is not of the step's current landing: {AGAIN}"
        ));
    }
    Ok((None, job))
}

/// Keep that `attempt`'s result was taken, before the step changes, so the
/// same record made again after a failure is the same operation.
fn accept(run: &Run, attempt: Option<&Attempt>) -> Result<(), String> {
    match attempt {
        Some(attempt) if !attempt.accepted => {
            let accepted = Attempt {
                accepted: true,
                ..attempt.clone()
            };
            save(&run.step_dir(&attempt.step)?, &accepted)
        }
        _ => Ok(()),
    }
}

/// The landing `output` is of: its attempt, `None` for an older larch's, and
/// its job. One that `ended` with a landing line is that very result.
fn landing_of(
    run: &Run,
    name: &str,
    output: &str,
    ended: bool,
) -> Result<(Option<Attempt>, String), String> {
    let refused = |why: String| format!("the landing of {name} is not recorded: {why}");
    let (attempt, job) = if ended {
        let attempt = attempt_of(run, name, &[AttemptVerb::Land], output)?;
        // Shown to be a landing's before any check quotes it.
        let job = match &attempt {
            Some(attempt) => Some(attempt.job.clone()),
            None => older_job(run, name, output)?
                .filter(|(verb, _)| *verb == AttemptVerb::Land)
                .map(|(_, job)| job),
        };
        (attempt, job)
    } else if run.protocol()? == 2 {
        current_landing(run, name, output).map_err(refused)?
    } else {
        return Err(refused("the output ends in no landing line".to_owned()));
    };
    let job = job.ok_or_else(|| refused(format!("no job of the step printed it: {AGAIN}")))?;
    Ok((attempt, job))
}

/// Check that the forge shows the PRs of a success merged as the output's
/// `head` lines say, and those of an older larch's landing at its heads.
async fn still_shown(
    forge: &dyn RunForge,
    name: &str,
    output: &str,
    landed: Vec<(&str, &str, &str)>,
    older: bool,
) -> Result<(), String> {
    let success = ["merged", "already-merged"]
        .iter()
        .any(|word| last_line(output) == format!("{word} {name}"));
    for (pr, head, commit) in landed.into_iter().filter(|_| success || older) {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        let merged = change.state == ChangeState::Merged
            && (commit == "-" || change.merge_commit.as_deref() == Some(commit));
        if change.head != head || success && !merged {
            return Err(format!(
                "the forge doesn't show {pr} {} at {} as {}: {AGAIN}",
                if success { "merged" } else { "still" },
                shown(head),
                shown(commit)
            ));
        }
    }
    Ok(())
}

/// `land-record`: record a landing's output once it is the result of the
/// step's current landing, on the step's own PRs and heads. A recording begun
/// goes on from what it kept, one made whole is only named, and an output
/// with no landing line is of a landing that broke off: the forge says
/// whether it merged (#9787).
///
/// # Errors
/// An output of another attempt, or one that doesn't fit the step or the
/// forge, changing nothing; else as the record itself.
pub async fn record_landing(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    name: &str,
    output: &str,
) -> Result<Vec<String>, String> {
    let _held = hold(pace, run, name).await?;
    let step = step_of(run, name)?;
    let refused = |why: String| format!("the landing of {name} is not recorded: {why}");
    let ended = landing::Outcome::parse(last_line(output)).is_some();
    if let Some((copy, effects)) = unfinished::landing(run, name)? {
        if ended && digest(output) != digest(&copy) {
            return Err(refused(format!(
                "the recording of {} is unfinished: record its output, or run what `next` prints for the step",
                effects.attempt
            )));
        }
        let checked = CheckedResult {
            step: &step,
            output: &copy,
            accept: &|| Ok(()),
        };
        return record_landing_checked(forge, run, checked, effects).await;
    }
    let (attempt, job) = landing_of(run, name, output, ended)?;
    let older = attempt.is_none();
    // An older larch names no attempt; its job's name may come again in a later run.
    let identity = attempt.as_ref().map_or_else(
        || format!("job {job} of {}", run_name(run)),
        ToString::to_string,
    );
    if let Some(lines) = replayed(run, name, &identity)? {
        return Ok(lines);
    }
    let made;
    let no_result = |cause: &str| {
        let cause = one_line(cause);
        format!("blocked {name} its landing has no result: {cause}")
    };
    let mut unjudged = None;
    let output = if ended {
        output
    } else {
        match reconciled(forge, run, &step, &job).await? {
            Ok((output, why)) => (made, unjudged) = (output, why),
            Err(cause) => return Ok(vec![no_result(&cause)]),
        }
        &made
    };
    let prs = attempt.as_ref().map_or(&step.mr, |attempt| &attempt.prs);
    let landed = landing::check_output(name, prs, output).map_err(refused)?;
    if let Some(attempt) = &attempt {
        // A record made again finds the heads its first try wrote.
        let same = step.head.len() == attempt.heads.len()
            && step.head.iter().enumerate().all(|(index, head)| {
                *head == attempt.heads[index]
                    || attempt.accepted && landed.get(index).is_some_and(|line| line.1 == head)
            });
        let bound = step.issue == attempt.issue && same;
        if !bound || step.mr != attempt.prs {
            return Err(refused(format!(
                "attempt {attempt} landed {} at {} for {}, and the step is {} at {} for {}",
                attempt.prs.join(","),
                attempt.heads.join(","),
                attempt.issue.as_deref().unwrap_or("-"),
                step.mr.join(","),
                step.head.join(","),
                step.issue.as_deref().unwrap_or("-")
            )));
        }
    }
    still_shown(forge, name, output, landed, older)
        .await
        .map_err(refused)?;
    let v2 = run.protocol()? == 2;
    let mut effects = landing_effects(forge, run, &step, output, &identity).await?;
    // Only a larch that kept no recording marks an attempt of protocol 2 taken.
    if v2 && (older || attempt.as_ref().is_some_and(|attempt| attempt.accepted)) {
        let ended_at = attempt
            .as_ref()
            .map_or_else(|| format!("bgjob/{job}.result.env"), record_file);
        let accepted = !older;
        match begun_earlier(run, &step, output, (&ended_at, accepted), &mut effects)? {
            Left::Whole(lines) => return Ok(lines),
            Left::Rest => {}
        }
    }
    let checked = CheckedResult {
        step: &step,
        output,
        accept: &|| {
            if v2 {
                return Ok(());
            }
            accept(run, attempt.as_ref())
        },
    };
    let mut lines = record_landing_checked(forge, run, checked, effects).await?;
    lines.extend(unjudged.as_deref().map(no_result));
    Ok(lines)
}

/// `reformat-record`: record a reformat's output once it is the result of the
/// step's current attempt and the forge shows its PR at that head.
///
/// # Errors
/// As [`record_landing`].
pub async fn record_reformat(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    name: &str,
    output: &str,
) -> Result<Vec<String>, String> {
    let _held = hold(pace, run, name).await?;
    let step = step_of(run, name)?;
    let refused = |why: String| format!("the reformat of {name} is not recorded: {why}");
    let verbs = [AttemptVerb::ReformatDo, AttemptVerb::ReformatCheck];
    let attempt = attempt_of(run, name, &verbs, output)?;
    let verb = match &attempt {
        Some(attempt) => attempt.verb,
        None => older_job(run, name, output)?
            .map(|(verb, _)| verb)
            .filter(|verb| verbs.contains(verb))
            .ok_or_else(|| refused(format!("no job of the step printed it: {AGAIN}")))?,
    };
    let recheck = verb == AttemptVerb::ReformatCheck;
    let mut mr = reformat::check_output(recheck, output).map_err(refused)?;
    let held = last_line(output).starts_with("held ");
    let accepted = attempt.as_ref().is_some_and(|attempt| attempt.accepted);
    if let Some(attempt) = attempt.as_ref().filter(|_| !held) {
        // A record made again finds the PR its first try wrote.
        let written = accepted && mr.is_some_and(|mr| step.mr == [mr.pr]);
        if step.issue != attempt.issue || step.mr != attempt.prs && !written {
            return Err(refused(format!(
                "attempt {attempt} is of {} with PRs [{}], and the step is of {} with PRs [{}]",
                attempt.issue.as_deref().unwrap_or("-"),
                attempt.prs.join(","),
                step.issue.as_deref().unwrap_or("-"),
                step.mr.join(",")
            )));
        }
    }
    if !held && !accepted && step.kind != StepKind::Reformat {
        return Err(refused(format!("{name} is no reformat step now")));
    }
    // A check that fell back before its `mr` line judged its attempt's PR.
    if let Some(Attempt {
        prs,
        heads,
        branch: Some(branch),
        ..
    }) = attempt.as_ref().filter(|_| recheck && !held)
        && let ([pr], [head]) = (prs.as_slice(), heads.as_slice())
    {
        mr = mr.or(Some(MrLine { pr, branch, head }));
    }
    if let Some(mr) = mr {
        let made = || step.issue.as_deref().map(reformat_branch);
        let (project, branch) = match &attempt {
            Some(attempt) => (Some(attempt.project.as_str()), attempt.branch.clone()),
            None if recheck => (project_of(mr.pr), Some(mr.branch.to_owned())),
            None => (step.issue.as_deref().and_then(project_of), made()),
        };
        let own = step.mr == [mr.pr] || (!recheck && step.mr.is_empty());
        if !own || project_of(mr.pr) != project || branch.as_deref() != Some(mr.branch) {
            return Err(refused(format!(
                "it names {} on {}, not the step's PR on {} of {}",
                shown(mr.pr),
                shown(mr.branch),
                branch.unwrap_or_default(),
                project.unwrap_or("-")
            )));
        }
        let change = forge
            .read_change(mr.pr)
            .await
            .map_err(|error| error.to_string())?;
        let checked = attempt.as_ref().filter(|_| recheck);
        // GitHub gives a closed PR no merge base, and falling back for one
        // rests on no comparison.
        let compared = change.state == ChangeState::Open || !last_line(output).starts_with("full ");
        let rebased = checked.is_some_and(|attempt| {
            let now = merge_base(&change);
            now != attempt.base.as_deref() && (compared || now.is_some())
        });
        let moved = checked.is_some_and(|attempt| attempt.heads != [mr.head]);
        let own = project.is_some_and(|project| from_project(&change, project));
        if change.head != mr.head || change.branch != mr.branch || !own || moved || rebased {
            return Err(refused(format!(
                "{} at {} is not as it was checked at {}: {AGAIN}",
                mr.pr,
                change.head,
                shown(mr.head)
            )));
        }
    }
    let checked = CheckedResult {
        step: &step,
        output,
        accept: &|| accept(run, attempt.as_ref()),
    };
    reformat_settle_checked(forge, run, checked).await
}
