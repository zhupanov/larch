//! `reviewed` under protocol 2 (#9191): the one predicate that says whether
//! an issue step's review ran and agreed to the heads it is about to land.
//! `record` runs it before it moves a step to `agreed`, and `land` before it
//! asks for the project's landing lock.
//!
//! Only round files this run wrote, or fetched from the step's PRs as the
//! run's own account's comments, count: a file the continuation carried from
//! an earlier run directory counts only once a fetch verified it. The rules
//! are [`larch_core::implement_epic::reviewed`]'s.

use super::{
    Outcome, ReviewedArgs, Run, Verb, binding::with_forge, checkpoint, file_names, round_files,
    steps,
};
use larch_core::implement_epic::{
    checks::Files,
    ci::full_sha,
    cost::cli::USAGE_FILE,
    forge::RunForge,
    reviewed::{self, Verdict},
    rounds,
    table::{Step, StepKind},
};
use std::{fs, path::Path};

/// Exit status of a `blocked` gate.
const BLOCKED: u8 = 4;

/// The step's trusted round and session files, by name: every one in its
/// directory that the list of carried copies does not name.
///
/// # Errors
/// Names a list that can't be read: any file may then be a copy.
fn trusted_files(dir: &Path) -> Result<Files, String> {
    let carried = round_files::read_carried(dir)?;
    Ok(file_names(dir)
        .into_iter()
        .filter(|name| round_files::is_counted(name) && !carried.contains(name))
        .filter_map(|name| {
            let text = fs::read_to_string(dir.join(&name)).ok()?;
            Some((name, text))
        })
        .collect())
}

/// Judge `step` landing `heads` on `prs`. With `fetch`, a step whose files
/// show no review, or that holds carried copies of round or session files,
/// has its round files fetched from all its PRs first; a marked comment by
/// another account is skipped, said on stderr and logged.
///
/// # Errors
/// A forge read that fails, a step directory that cannot be read, or a list
/// of carried files that cannot be read and that no fetch made again.
pub(super) async fn gate(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    prs: &[String],
    heads: &[String],
    merged: &[Option<String>],
    fetch: bool,
) -> Result<Verdict, String> {
    let dir = run.step_dir(&step.name)?;
    if fetch && step.kind == StepKind::Issue {
        let files = trusted_files(&dir).unwrap_or_default();
        let names: Vec<String> = files.keys().cloned().collect();
        let ran = rounds::review_rounds(&names, |name| files.get(name).cloned());
        if ran.is_empty() || round_files::carries_counted(&dir) {
            let lines = round_files::fetch_step(forge, run, &step.name, prs).await?;
            for line in lines.iter().filter(|line| line.starts_with("skipped ")) {
                eprintln!("{line}");
                if let Err(why) = steps::note_once(run, &step.name, line) {
                    eprintln!("{why}");
                }
            }
        }
    }
    let (files, usage) = inputs(step, &dir)?;
    reviewed::judge(
        forge,
        &judged(
            step,
            &files,
            usage.as_deref(),
            prs,
            heads,
            merged,
            migrated(run, step),
        ),
    )
    .await
    .map_err(|failure| failure.to_string())
}

/// The gate when the step's files alone decide it, with no forge read:
/// `None` when a head is not one a review or check read, or a capped step
/// must be held to its last fix.
///
/// # Errors
/// A step directory that cannot be made, or a list of carried files that
/// cannot be read.
pub(super) fn local(
    run: &Run,
    step: &Step,
    prs: &[String],
    heads: &[String],
    merged: &[Option<String>],
) -> Result<Option<Verdict>, String> {
    let (files, usage) = inputs(step, &run.step_dir(&step.name)?)?;
    Ok(reviewed::judge_local(&judged(
        step,
        &files,
        usage.as_deref(),
        prs,
        heads,
        merged,
        migrated(run, step),
    )))
}

/// The trusted files and the CLI usage table of `step`'s directory. A step
/// that asks no review needs none of its files.
fn inputs(step: &Step, dir: &Path) -> Result<(Files, Option<String>), String> {
    let files = if step.kind == StepKind::Issue {
        trusted_files(dir)?
    } else {
        Files::default()
    };
    Ok((files, fs::read_to_string(dir.join(USAGE_FILE)).ok()))
}

fn judged<'a>(
    step: &'a Step,
    files: &'a Files,
    usage: Option<&'a str>,
    prs: &'a [String],
    heads: &'a [String],
    merged: &'a [Option<String>],
    migrated: bool,
) -> reviewed::Step<'a> {
    reviewed::Step {
        name: &step.name,
        kind: step.kind,
        files,
        usage,
        prs,
        heads,
        merged,
        migrated,
    }
}

/// Whether the run's migration line names the step (#9141).
fn migrated(run: &Run, step: &Step) -> bool {
    checkpoint::migrated(run, &step.name)
}

/// A hand-back's `merged` list, one entry per PR: `-` or absent is none.
pub(super) fn merged_of(count: usize, merged: &[String]) -> Vec<Option<String>> {
    (0..count)
        .map(|index| merged.get(index).filter(|commit| *commit != "-").cloned())
        .collect()
}

/// `reviewed --run <run> --step <step> --prs <PRs> --heads <heads>
/// [--merged <commits>] [--fetch]`.
pub fn reviewed(args: &ReviewedArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if run.protocol()? != 2 {
        return Err("reviewed is protocol 2's: this run is protocol 1".to_owned());
    }
    let table = run.table()?;
    let step = table
        .get(&args.step)
        .ok_or_else(|| format!("`{}` is none of the run's steps", args.step))?
        .clone();
    let count = args.prs.len();
    if args.heads.len() != count {
        return Err(format!(
            "--heads names {} heads for {count} PRs",
            args.heads.len()
        ));
    }
    for head in args.heads.iter().filter(|head| *head != "-") {
        full_sha(head)?;
    }
    let merged: Vec<Option<String>> = if args.merged.is_empty() {
        vec![None; count]
    } else if args.merged.len() == count {
        args.merged
            .iter()
            .map(|commit| match commit.as_str() {
                "-" => Ok(None),
                commit => full_sha(commit).map(|()| Some(commit.to_owned())),
            })
            .collect::<Result<_, _>>()?
    } else {
        return Err(format!(
            "--merged names {} commits for {count} PRs",
            args.merged.len()
        ));
    };
    let heads: Vec<String> = args
        .heads
        .iter()
        .map(|head| head.to_ascii_lowercase())
        .collect();
    let verdict = with_forge(&run.epic(), async |forge, _| {
        gate(forge, &run, &step, &args.prs, &heads, &merged, args.fetch).await
    })?;
    let line = verdict.line(&args.step);
    Ok(match verdict {
        Verdict::Reviewed(_) => Outcome::ok(vec![line]),
        Verdict::Blocked { .. } => Outcome::with_code(vec![line], BLOCKED),
    })
}
