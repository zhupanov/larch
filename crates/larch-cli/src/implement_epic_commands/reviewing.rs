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
    Outcome, ReviewedArgs, Run, Verb, binding::with_forge, checkpoint, posting, round_files,
    round_inputs, steps,
};
use larch_core::implement_epic::{
    agreement::RECHECK_FILE,
    checks::Files,
    ci::full_sha,
    cost::cli::USAGE_FILE,
    forge::{ChangeRequest, ChangeState, RunForge},
    inputs::drop_strays,
    read_evidence,
    reviewed::{self, Resolution, Verdict},
    rounds,
    table::{Step, StepKind, StepState},
};
use std::path::Path;

/// Exit status of a `blocked` gate.
const BLOCKED: u8 = 4;

/// The note of a step whose rounds an earlier larch ran.
const NO_RECORD: &str =
    "its rounds have no inputs-<n>.md: a target changed since the review is not seen";

/// Why a reformat `step` can't land `prs` at `heads`, for `land`, its check
/// and the gate alike: its recheck and the record of it are its only gate
/// (#9789). `None` for any other step. `step` is its row, before a caller
/// puts what it was given in it.
pub(super) fn replaced(step: &Step, prs: &[String], heads: &[String]) -> Option<String> {
    let recorded = step.state == StepState::Agreed && step.mr == prs && step.head == heads;
    (step.kind == StepKind::Reformat && !recorded).then(|| {
        format!(
            "{} is a reformat step, {} at [{}], and lands only agreed and at the head its recheck recorded, not at {}: land it with no --prs and --heads, or run `reformat-check` and `reformat-record` again",
            step.name,
            step.state,
            step.head.join(","),
            heads.join(",")
        )
    })
}

/// Judge `step` landing `heads` on `prs`. With `fetch`, a step whose files
/// show no review, or that holds carried copies of round or session files,
/// has its round files fetched from all its PRs first; a marked comment by
/// another account is skipped, said on stderr and logged.
///
/// # Errors
/// A forge read that fails, a step directory or a file of it that cannot be
/// read, or a list of carried files that cannot be read and that no fetch made
/// again.
pub(super) async fn gate(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    prs: &[String],
    heads: &[String],
    fetch: bool,
) -> Result<Verdict, String> {
    if let Some(why) = replaced(step, prs, heads) {
        return Ok(Verdict::Blocked {
            head: heads.join(","),
            why,
        });
    }
    let dir = run.step_dir(&step.name)?;
    if fetch && step.kind == StepKind::Issue {
        let files = round_files::trusted_files(&dir, || round_files::read_carried(&dir))
            .unwrap_or_default();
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
    let (files, usage, recheck, strays) = inputs(step, &dir)?;
    for line in strays {
        eprintln!("{line}");
        if fetch && let Err(why) = steps::note_once(run, &step.name, &line) {
            eprintln!("{why}");
        }
    }
    if let Some(blocked) = unconfirmed(step, &dir, heads)? {
        return Ok(blocked);
    }
    let verdict = reviewed::judge(
        forge,
        &judged(
            step,
            &files,
            (usage.as_deref(), recheck.as_deref()),
            prs,
            heads,
            migrated(run, step),
        ),
    )
    .await
    .map_err(|failure| failure.to_string())?;
    // A gate with no fetch, `land --check`'s among them, writes nothing.
    if fetch
        && matches!(verdict, Verdict::Reviewed(_))
        && step.kind == StepKind::Issue
        && !round_inputs::recorded(&files, prs)
        && let Err(why) = steps::note_once(run, &step.name, NO_RECORD)
    {
        eprintln!("{why}");
    }
    Ok(verdict)
}

/// The gate when the step's files alone decide it, with no forge read:
/// `None` when a head is not one a review or check read, or a capped step
/// must be held to its last fix.
///
/// # Errors
/// A step directory that cannot be made, or a file of it that cannot be read.
pub(super) fn local(
    run: &Run,
    step: &Step,
    prs: &[String],
    heads: &[String],
) -> Result<Option<Verdict>, String> {
    let dir = run.step_dir(&step.name)?;
    if let Some(blocked) = unconfirmed(step, &dir, heads)? {
        return Ok(Some(blocked));
    }
    let (files, usage, recheck, _) = inputs(step, &dir)?;
    Ok(reviewed::judge_local(&judged(
        step,
        &files,
        (usage.as_deref(), recheck.as_deref()),
        prs,
        heads,
        migrated(run, step),
    )))
}

/// The verdict of a step with a round file whose post is not confirmed: a later
/// session might never read it (#9525).
fn unconfirmed(step: &Step, dir: &Path, heads: &[String]) -> Result<Option<Verdict>, String> {
    if step.kind != StepKind::Issue {
        return Ok(None);
    }
    Ok(posting::unconfirmed(dir)?.map(|why| Verdict::Blocked {
        head: heads.join(","),
        why,
    }))
}

/// `prs` as the forge has them now, and the heads to land: `-` for a merged one.
pub(super) async fn current(
    forge: &dyn RunForge,
    prs: &[String],
) -> Result<(Vec<ChangeRequest>, Vec<String>), String> {
    let mut changes = Vec::new();
    for pr in prs {
        let change = forge.read_change(pr).await;
        changes.push(change.map_err(|failure| failure.to_string())?);
    }
    let heads = changes
        .iter()
        .map(|change| match change.state {
            ChangeState::Merged => "-".to_owned(),
            _ => change.head.clone(),
        })
        .collect();
    Ok((changes, heads))
}

/// The unread resolutions that alone keep `heads` from landing (#9910).
///
/// # Errors
/// What else blocks the step, or a failed read.
pub(super) async fn resolutions(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    prs: &[String],
    heads: &[String],
) -> Result<Vec<Resolution>, String> {
    let (files, usage, recheck, _) = inputs(step, &run.step_dir(&step.name)?)?;
    let texts = (usage.as_deref(), recheck.as_deref());
    let step = judged(step, &files, texts, prs, heads, migrated(run, step));
    reviewed::resolutions(forge, &step)
        .await
        .map_err(|failure| failure.to_string())?
}

/// What the landing would refuse of `answers`, round `round`'s, at the PRs'
/// heads now, and a `read` line for each resolution a reviewer has to read.
///
/// # Errors
/// A failed read.
pub(super) async fn answered(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    prs: &[String],
    (round, answers): (u32, &str),
) -> Result<(Vec<String>, Vec<String>), String> {
    let (_, heads) = current(forge, prs).await?;
    let (mut files, usage, recheck, _) = inputs(step, &run.step_dir(&step.name)?)?;
    files.insert(format!("answers-{round}.md"), answers.to_owned());
    let texts = (usage.as_deref(), recheck.as_deref());
    let step = judged(step, &files, texts, prs, &heads, migrated(run, step));
    let (faults, unread) = reviewed::answered_heads(forge, &step, round)
        .await
        .map_err(|failure| failure.to_string())?;
    let unread = unread
        .iter()
        .map(|item| format!("unread {}", item.why(&prs[item.index])))
        .collect();
    Ok((faults, unread))
}

/// A step directory's files the gate reads: the trusted round files, the CLI
/// usage table and a scripted reformat's rechecks; then a line for each
/// addition to another record than its round's, which counts for nothing.
type Read = (Files, Option<String>, Option<String>, Vec<String>);

/// The files of `step`'s directory. A step that asks no review needs none.
///
/// # Errors
/// Names a file that is there and can't be read: it is not an absent one.
fn inputs(step: &Step, dir: &Path) -> Result<Read, String> {
    let text = |name: &str| read_evidence(&dir.join(name));
    match step.kind {
        StepKind::Issue => {}
        StepKind::Reformat => return Ok((Files::new(), None, text(RECHECK_FILE)?, Vec::new())),
        _ => return Ok(Read::default()),
    }
    let mut files = round_files::evidence_files(dir)?;
    let strays = drop_strays(&step.name, &mut files);
    Ok((files, text(USAGE_FILE)?, text(RECHECK_FILE)?, strays))
}

fn judged<'a>(
    step: &'a Step,
    files: &'a Files,
    (usage, recheck): (Option<&'a str>, Option<&'a str>),
    prs: &'a [String],
    heads: &'a [String],
    migrated: bool,
) -> reviewed::Step<'a> {
    reviewed::Step {
        name: &step.name,
        kind: step.kind,
        files,
        usage,
        prs,
        heads,
        migrated,
        recheck,
        issue: step.issue.as_deref(),
    }
}

/// Whether the run's migration line names the step (#9141).
fn migrated(run: &Run, step: &Step) -> bool {
    checkpoint::migrated(run, &step.name)
}

/// `reviewed --run <run> --step <step> --prs <PRs> --heads <heads>
/// [--merged <commits>] [--fetch]`. `--merged` is only checked for its form:
/// the forge says which PRs merged.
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
    if !args.merged.is_empty() && args.merged.len() != count {
        return Err(format!(
            "--merged names {} commits for {count} PRs",
            args.merged.len()
        ));
    }
    for commit in args.merged.iter().filter(|commit| *commit != "-") {
        full_sha(commit)?;
    }
    let heads: Vec<String> = args
        .heads
        .iter()
        .map(|head| head.to_ascii_lowercase())
        .collect();
    let verdict = with_forge(&run.epic(), async |forge, _| {
        gate(forge, &run, &step, &args.prs, &heads, args.fetch).await
    })?;
    let line = verdict.line(&args.step);
    Ok(match verdict {
        Verdict::Reviewed(_) => Outcome::ok(vec![line]),
        Verdict::Blocked { .. } => Outcome::with_code(vec![line], BLOCKED),
    })
}
