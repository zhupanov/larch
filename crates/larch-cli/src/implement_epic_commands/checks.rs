//! Protocol 2's checks of a round of fixes (#9188): `checks plan`,
//! `checks substitute` and `checks merge`, and `check-worker --kind
//! checked`, the check of one reviewer's file of a check round.

use super::{
    CheckWorkerArgs, Outcome, Verb, file_names, locks, read_file,
    steps::{KINDS, note_once, settle_files, step_of},
};
use clap::{Args, Subcommand};
use larch_core::implement_epic::{
    checks,
    panel_answer::{self, CheckGround},
    staging::{counts_for_highest, filter_findings, highest, parse_numbers},
    timeline::CheckedNote,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Args)]
pub struct ChecksArgs {
    #[command(subcommand)]
    command: ChecksCommand,
}

#[derive(Subcommand)]
enum ChecksCommand {
    /// Print `<reviewer> <numbers>` for each reviewer that checks any of
    /// `findings-<round>.md`'s findings: each to the given reviewers that
    /// raised it, one raised by none of them to the first.
    Plan(PlanArgs),
    /// Print who checks in place of a failed reviewer: the next reviewer
    /// after it, wrapping, that is not in the failed list; exit 1 when none
    /// is left.
    Substitute(SubstituteArgs),
    /// Write `findings-<into>.md` of the planned reviewers' checks, and
    /// record the round's `checked` note once.
    Merge(MergeArgs),
}

#[derive(Args)]
struct PlanArgs {
    /// The step directory.
    #[arg(long)]
    dir: PathBuf,
    /// The fix round `n` whose findings are checked.
    #[arg(long)]
    round: String,
    /// The reviewers of the first review, in the panel's order.
    #[arg(required = true)]
    reviewers: Vec<String>,
}

#[derive(Args)]
struct SubstituteArgs {
    /// The failed reviewer, then each substitute that failed for it,
    /// comma-separated.
    failed: String,
    /// The reviewers of the first review, in the panel's order.
    #[arg(required = true)]
    reviewers: Vec<String>,
}

#[derive(Args)]
struct MergeArgs {
    /// The step directory, inside a run's `steps`.
    #[arg(long)]
    dir: PathBuf,
    /// The fix round `n` whose findings were checked.
    #[arg(long)]
    round: String,
    /// The check round `m`.
    #[arg(long)]
    into: String,
    /// The reviewers of the first review, in the panel's order.
    #[arg(required = true)]
    reviewers: Vec<String>,
}

pub fn checks(args: &ChecksArgs) -> Verb {
    match &args.command {
        ChecksCommand::Plan(args) => plan(args),
        ChecksCommand::Substitute(args) => substitute(args),
        ChecksCommand::Merge(args) => merge(args),
    }
}

/// A round: a whole number, 1 or more, with no leading zero.
fn whole(text: &str, name: &str) -> Result<u32, String> {
    match text.parse::<u32>() {
        Ok(round) if round > 0 && !text.starts_with(['0', '+']) => Ok(round),
        _ => Err(format!("{name} `{text}` is no whole number")),
    }
}

fn plan(args: &PlanArgs) -> Verb {
    let round = whole(&args.round, "--round")?;
    let shares = checks::plan(round, &args.reviewers, &settle_files(&args.dir)?)?;
    Ok(Outcome::ok(
        shares.iter().map(checks::Share::line).collect(),
    ))
}

fn substitute(args: &SubstituteArgs) -> Verb {
    let failed: Vec<String> = args.failed.split(',').map(str::to_owned).collect();
    Ok(checks::substitute(&failed, &args.reviewers)?.map_or_else(
        || {
            Outcome::with_code(
                vec![format!("no reviewer left: {} failed", failed.join(","))],
                1,
            )
        },
        |reviewer| Outcome::ok(vec![reviewer]),
    ))
}

fn merge(args: &MergeArgs) -> Verb {
    let round = whole(&args.round, "--round")?;
    let into = whole(&args.into, "--into")?;
    let (run, step) = step_of(&args.dir)?;
    if run.protocol()? != 2 {
        return Err("checks merge is protocol 2's; this run is protocol 1".to_owned());
    }
    let merged = checks::merge(round, into, &args.reviewers, &settle_files(&args.dir)?)?;
    let answers = read_optional(&args.dir.join(format!("answers-{round}.md")))?;
    let note = CheckedNote::of(into, &merged.text, answers.as_deref())?;
    let name = format!("findings-{into}.md");
    let path = args.dir.join(&name);
    let word = if merged.kept {
        "kept"
    } else {
        match locks::link_whole(&path, &merged.text)? {
            Ok(()) => "wrote",
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if read_optional(&path)?.as_deref() != Some(merged.text.as_str()) {
                    return Err(format!("{name} is there with other text"));
                }
                "kept"
            }
            Err(error) => return Err(format!("{}: {error}", path.display())),
        }
    };
    note_once(&run, &step, &note.to_string())?;
    Ok(Outcome::ok(vec![
        format!("{word} {name}"),
        format!(
            "blocking: {}   not blocking: {}",
            merged.blocking, merged.not_blocking
        ),
    ]))
}

/// A file's text, `None` when there is none.
fn read_optional(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// `check-worker --kind checked --file <findings-<m>-<cli>.md> --findings
/// <findings-<n>.md> --blocking <b> --not-blocking <nb> [--only <numbers>]`
/// (protocol 2): the reviewer's file as `review-cli` wrote it, checked by
/// the check's grammar against the findings given. Prints `<file>: <b>
/// blocking, <nb> not blocking`, or every fault on its own line with exit 1.
/// `highest` is read from the step's other findings and triage files beside
/// `--findings`, this round's own checkers' files and merged file left out.
pub(super) fn check_checked(args: &CheckWorkerArgs, file: &Path) -> Verb {
    let Some(findings_path) = &args.findings else {
        return Err(KINDS.to_owned());
    };
    let dir = findings_path.parent().unwrap_or_else(|| Path::new("."));
    let (run, _) = step_of(dir)?;
    if run.protocol()? != 2 {
        return Err(KINDS.to_owned());
    }
    if args.counts.is_some()
        || args.fixed.is_some()
        || args.disputed.is_some()
        || args.later.is_some()
        || args.decisions.is_some()
    {
        return Err(
            "--kind checked takes --blocking and --not-blocking, not --counts, --fixed, --disputed, --later or --decisions"
                .to_owned(),
        );
    }
    let (Some(blocking), Some(not_blocking)) = (args.blocking, args.not_blocking) else {
        return Err("--kind checked needs --blocking and --not-blocking".to_owned());
    };
    let name = file.file_name().map_or_else(
        || file.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let Some(round) = name
        .strip_prefix("findings-")
        .and_then(|rest| rest.split_once('-'))
        .and_then(|(round, _)| round.parse::<u32>().ok())
    else {
        return Err(format!("{name} is no `findings-<m>-<cli>.md`"));
    };
    if !file.exists() {
        return Ok(Outcome::with_code(
            vec![format!("{} does not exist", file.display())],
            1,
        ));
    }
    let text = read_file(file)?;
    let findings = read_file(findings_path)?;
    let only = args.only.as_deref().map(parse_numbers).transpose()?;
    let given = filter_findings(&findings, only.as_deref())?;
    let merged = format!("findings-{round}.md");
    let mut texts = vec![findings];
    let mut names = file_names(dir);
    names.sort();
    for other in names
        .iter()
        .filter(|other| counts_for_highest(other, round) && **other != merged)
    {
        texts.push(read_file(&dir.join(other))?);
    }
    let ground = CheckGround {
        findings: &given,
        highest: highest(texts.iter().map(String::as_str)),
        checked_by: None,
    };
    match panel_answer::check_written(&text, &ground, blocking, not_blocking) {
        Ok(()) => Ok(Outcome::ok(vec![format!(
            "{name}: {blocking} blocking, {not_blocking} not blocking"
        )])),
        Err(faults) => Ok(Outcome::with_code(faults, 1)),
    }
}
