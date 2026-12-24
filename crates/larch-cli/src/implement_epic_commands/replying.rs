//! Protocol 2's owner reply with no hand-back file, and the jobs an owner
//! left running (#9174).
//!
//! `record --reply` handles the result of the step's newest owner's Agent
//! call when it came with no hand-back recorded: a newer `handback.md` is
//! recorded as any hand-back; else a reply in the hand-back's form is written
//! as `handback.md` and recorded; else nothing is recorded, and the owner's
//! fixers decide between a successor now and the late-owner path.
//! `stop-jobs` stops the `bgjob` jobs left running in step directories, by
//! their registry entries alone.

use super::{
    Outcome, RecordArgs, Run, StepOnlyArgs, StopJobsArgs, Verb, bindings, file_names, read_file,
    read_optional_file, steps, write_atomic,
};
use crate::bgjob_commands::{JobStop, stop_jobs_under};
use larch_core::implement_epic::{
    brief::{Role, description},
    handback::reply,
    is_token,
    table::one_line,
    utc_now, waiting,
};
use larch_core::{ENV_TEST_STOP_GRACE_S, epic_stop_grace};
use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Why `record` stops a job, in its note and its kill log.
pub(super) const HANDBACK_STOP_REASON: &str = "left running at the hand-back";
/// Why the end-of-session sweep (`stop-jobs` with no step) stops a job.
const SWEEP_STOP_REASON: &str = "left running when the session ended";
/// Why `stop-jobs --step`, run when the session gives up on an owner, stops
/// a job.
const GIVE_UP_STOP_REASON: &str = "left running by an owner the session gave up on";
/// Why `record --reply` stops a job when the owner's reply is out of form
/// and no fixer may still run: no hand-back came.
const NO_HANDBACK_STOP_REASON: &str = "left running by an owner that returned with no hand-back";

/// `record`, with protocol 2's `--reply` and `--check`.
///
/// # Errors
/// Refuses `--reply` and `--check` under protocol 1, a reply out of form
/// under `--check`, and whatever `record` refuses.
pub fn record(args: &RecordArgs) -> Verb {
    let step_args = StepOnlyArgs {
        run: args.run.clone(),
        step: args.step.clone(),
    };
    let Some(reply_path) = &args.reply else {
        return steps::record(&step_args);
    };
    let run = Run::open(&args.run)?;
    if run.protocol()? != 2 {
        return Err(
            "--reply and --check are protocol 2's: under protocol 1 record reads handback.md alone"
                .to_owned(),
        );
    }
    let step = args.step.as_str();
    let dir = run.step_dir(step)?;
    let text = read_file(reply_path)?;
    if args.check {
        let handback = reply::check(&run.table()?, &text, step)?;
        return Ok(Outcome::ok(vec![form_line(step, &handback)]));
    }
    let (owner, brief) = newest_owner(&dir, step)?;
    let file = dir.join("handback.md");
    if modified(&file).is_some_and(|written| written > brief) {
        return steps::record(&step_args);
    }
    match reply::check(&run.table()?, &text, step) {
        Ok(handback) => {
            write_atomic(&file, &text)?;
            let recorded = steps::record(&step_args)?;
            let mut lines = vec![form_line(step, &handback)];
            lines.extend(recorded.lines);
            Ok(Outcome::with_code(lines, recorded.code))
        }
        Err(why) => no_handback(&run, step, &dir, &owner, &one_line(&why)),
    }
}

fn form_line(
    step: &str,
    handback: &larch_core::implement_epic::handback::v2::OwnerHandbackV2,
) -> String {
    format!("form {step} {}", handback.owner.verdict.as_str())
}

/// When a file was last written, if it exists. A symlink is no such file.
pub(super) fn modified(file: &Path) -> Option<SystemTime> {
    let meta = fs::symlink_metadata(file).ok()?;
    meta.is_file().then(|| meta.modified().ok()).flatten()
}

/// The newest owner brief in the step directory (`brief-own.md` is owner 1,
/// `brief-own-<n>.md` owner `n`): its owner's description and its time.
pub(super) fn newest_owner(dir: &Path, step: &str) -> Result<(String, SystemTime), String> {
    let (number, name) = file_names(dir)
        .into_iter()
        .filter_map(|name| {
            let rest = name.strip_prefix("brief-own")?.strip_suffix(".md")?;
            let number = match rest {
                "" => 1,
                _ => rest.strip_prefix('-')?.parse::<u32>().ok()?,
            };
            Some((number, name))
        })
        .max()
        .ok_or_else(|| {
            format!(
                "{} holds no owner brief: no owner's reply to record",
                dir.display()
            )
        })?;
    let path = dir.join(&name);
    let time = modified(&path).ok_or_else(|| format!("{}: no time", path.display()))?;
    Ok((description(step, Role::Owner, number), time))
}

/// Whether the step's newest owner has written its hand-back, its last act.
pub(super) fn handed_back(dir: &Path, step: &str) -> bool {
    newest_owner(dir, step).is_ok_and(|(_, brief)| {
        modified(&dir.join("handback.md")).is_some_and(|written| written > brief)
    })
}

/// The rounds whose fixer the step's log says may still run.
///
/// # Errors
/// Names a log that is there but cannot be read.
pub(super) fn open_fixers(dir: &Path, step: &str) -> Result<Vec<u32>, String> {
    let log = read_optional_file(&dir.join("log.md"))?;
    Ok(reply::running_fixers(&log, step, |number| {
        dir.join(format!("fixer-{number}.md")).exists()
    }))
}

/// A reply out of form: the fixers that may still run, or else the owner's
/// jobs stopped, the deadline off, the anomaly, and a successor now, or none
/// while a job of the owner's may still run.
fn no_handback(run: &Run, step: &str, dir: &Path, owner: &str, why: &str) -> Verb {
    let mut lines = vec![format!("no-handback {step}: {why}")];
    let fixers = open_fixers(dir, step)?;
    if !fixers.is_empty() {
        lines.extend(
            fixers
                .iter()
                .map(|number| format!("fixer {step} fix {number} may run")),
        );
        return Ok(Outcome::ok(lines));
    }
    let stopped = stop_step_jobs(
        run,
        &[(step.to_owned(), dir.to_path_buf())],
        NO_HANDBACK_STOP_REASON,
    )?;
    lines.extend(jobs_stopped(run, step, dir, owner, why, stopped)?);
    Ok(Outcome::ok(lines))
}

/// The end of [`no_handback`] once the stop printed `lines`: with every job
/// ended, the successor; with one unanswered, no successor, since the job may
/// still work on the step.
pub(super) fn jobs_stopped(
    run: &Run,
    step: &str,
    dir: &Path,
    owner: &str,
    why: &str,
    mut lines: Vec<String>,
) -> Result<Vec<String>, String> {
    let unanswered = lines.iter().any(|line| line.starts_with("unanswered "));
    let _ = fs::remove_file(dir.join("deadline"));
    steps::log_anomaly(
        run,
        &format!("owner {owner} returned with no hand-back: {why}"),
        &dir.display().to_string(),
        if unanswered {
            "record --reply took the deadline off and started no successor: a job of the owner's did not end"
        } else {
            "record --reply stopped the owner's jobs, took the deadline off and started a successor at once (why stale)"
        },
        "-",
    )?;
    lines.push(if unanswered {
        format!(
            "no-successor {step}: a job may still run; repeat stop-jobs --step {step} until it prints no unanswered line"
        )
    } else {
        format!("successor {step} why=stale")
    });
    Ok(lines)
}

/// `stop-jobs`: the jobs left running in one step directory, or in every
/// step directory of the run.
///
/// # Errors
/// Refuses protocol 1, an unsafe step name and a malformed grace override.
pub fn stop_jobs(args: &StopJobsArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if run.protocol()? != 2 {
        return Err("stop-jobs is protocol 2's: under protocol 1 no job is stopped".to_owned());
    }
    let reason = if args.step.is_some() {
        GIVE_UP_STOP_REASON
    } else {
        SWEEP_STOP_REASON
    };
    Ok(Outcome::ok(stop_step_jobs(
        &run,
        &swept(&run, args.step.as_deref())?,
        reason,
    )?))
}

/// The step directories `stop-jobs` stops jobs under: `step`'s, or with no
/// step every step directory of the run, by name.
///
/// # Errors
/// Refuses an unsafe step name.
pub(super) fn swept(run: &Run, step: Option<&str>) -> Result<Vec<(String, PathBuf)>, String> {
    let names = step.map_or_else(
        || {
            let mut names: Vec<String> = file_names(&run.dir.join("steps"))
                .into_iter()
                .filter(|name| is_token(name) && run.dir.join("steps").join(name).is_dir())
                .collect();
            names.sort();
            names
        },
        |step| vec![step.to_owned()],
    );
    let mut dirs = Vec::new();
    for name in names {
        let dir = run.step_dir(&name)?;
        dirs.push((name, dir));
    }
    Ok(dirs)
}

/// Stop the jobs left running in each step directory, side by side: print
/// `stopped <step> <job>` and log the note `stopped <job>: <reason>` for
/// each job stopped, and `unanswered <step> <job> <pid>` for each that
/// outlived its KILL or could not be checked.
///
/// # Errors
/// Refuses a malformed grace override; names a log that could not be written.
pub(super) fn stop_step_jobs(
    run: &Run,
    steps: &[(String, PathBuf)],
    reason: &str,
) -> Result<Vec<String>, String> {
    let grace = epic_stop_grace(&bindings::env(ENV_TEST_STOP_GRACE_S).unwrap_or_default())?;
    let registry = bindings::bgjob_registry_root();
    stop_step_jobs_with(run, steps, reason, |dir| {
        stop_jobs_under(dir, &registry, grace, "implement-epic", reason)
    })
}

/// [`stop_step_jobs`] with `stop` stopping the jobs of one step directory,
/// so a test can play a job that outlives its KILL.
///
/// # Errors
/// Names a log that could not be written.
pub(super) fn stop_step_jobs_with(
    run: &Run,
    steps: &[(String, PathBuf)],
    reason: &str,
    stop: impl Fn(&Path) -> Vec<(String, JobStop)> + Sync,
) -> Result<Vec<String>, String> {
    let stop = &stop;
    // Every step's stop is started before any is waited on, so the whole
    // sweep waits one grace, however many steps it stops.
    let outcomes: Vec<Vec<(String, JobStop)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = steps
            .iter()
            .map(|(_, dir)| scope.spawn(move || stop(dir)))
            .collect();
        let mut outcomes = Vec::new();
        for handle in handles {
            outcomes.push(handle.join().unwrap_or_default());
        }
        outcomes
    });
    let mut lines = Vec::new();
    for ((step, _), jobs) in steps.iter().zip(outcomes) {
        for (job, stop) in jobs {
            match stop {
                JobStop::Stopped => {
                    let note = format!("stopped {job}: {reason}");
                    run.log(step, &waiting::log_line(&utc_now(), "note", &note))?;
                    lines.push(format!("stopped {step} {job}"));
                }
                JobStop::Unanswered(pid) => lines.push(format!("unanswered {step} {job} {pid}")),
            }
        }
    }
    Ok(lines)
}
