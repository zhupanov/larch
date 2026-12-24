//! Protocol 2's checks of a round of fixes (#9188): `checks plan`,
//! `checks substitute` and `checks merge`, and `check-worker --kind
//! checked`, the check of one reviewer's file of a check round. After
//! agreement (#9190): `checks after`, `checks exhausted`, `checks red` and
//! `checks same`.

use super::{
    CheckWorkerArgs, Outcome, Verb, all_file_names, file_names, locks, read_file,
    same::{SameArgs, same},
    steps::{KINDS, note_once, read_worker_file, settle_files, step_of},
};
use clap::{Args, Subcommand};
pub(super) use larch_core::implement_epic::read_optional;
use larch_core::implement_epic::{
    checks,
    inputs::drop_strays,
    panel_answer::{self, CheckGround},
    rounds::round_of_any,
    staging::{counts_for_highest, filter_findings, highest, parse_numbers},
    timeline::CheckedNote,
};
use std::path::{Path, PathBuf};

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
    /// Mark round `into` as the one check after agreement of round
    /// `round`'s fix in `after-<into>.md`, and print the first reviewer
    /// with every finding of `findings-<round>.md`.
    After(MergeArgs),
    /// Record in `exhausted-<into>.md` that no reviewer's call could make
    /// the check after agreement marked for round `into`, and print its
    /// path.
    Exhausted(ExhaustedArgs),
    /// Write a red pipeline's round, `findings-<round>.md`, of the CI
    /// wait's `failed` lines; print `infra <url>` and write nothing for an
    /// all-infrastructure red.
    Red(RedArgs),
    /// Print `same <before> <head>` when the new head leaves the agreed
    /// change as it was, else `changed <before> <head>`.
    Same(SameArgs),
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

#[derive(Args)]
struct ExhaustedArgs {
    /// The step directory, inside a run's `steps`.
    #[arg(long)]
    dir: PathBuf,
    /// The fix round `n` whose check after agreement no reviewer made.
    #[arg(long)]
    round: String,
    /// The check round `m` marked for it.
    #[arg(long)]
    into: String,
}

#[derive(Args)]
struct RedArgs {
    /// The step directory, inside a run's `steps`.
    #[arg(long)]
    dir: PathBuf,
    /// The red's round `n`, reserved with `round`.
    #[arg(long)]
    round: String,
    /// The CI wait's output, saved to a file.
    #[arg(long)]
    ci: PathBuf,
}

pub fn checks(args: &ChecksArgs) -> Verb {
    match &args.command {
        ChecksCommand::Plan(args) => plan(args),
        ChecksCommand::Substitute(args) => substitute(args),
        ChecksCommand::Merge(args) => merge(args),
        ChecksCommand::After(args) => after(args),
        ChecksCommand::Exhausted(args) => exhausted(args),
        ChecksCommand::Red(args) => red(args),
        ChecksCommand::Same(args) => same(args),
    }
}

/// The run directory whose step directory `--dir` names, for the protocol
/// check (#9212 rule 5); `None` for the subcommands that take no step
/// directory.
pub fn run_of(args: &ChecksArgs) -> Option<&Path> {
    let dir = match &args.command {
        ChecksCommand::Plan(PlanArgs { dir, .. })
        | ChecksCommand::Merge(MergeArgs { dir, .. })
        | ChecksCommand::After(MergeArgs { dir, .. })
        | ChecksCommand::Exhausted(ExhaustedArgs { dir, .. })
        | ChecksCommand::Red(RedArgs { dir, .. }) => dir,
        ChecksCommand::Substitute(_) | ChecksCommand::Same(_) => return None,
    };
    dir.parent().and_then(Path::parent)
}

/// Refuse a step directory of a protocol-1 run for `verb`.
fn protocol_two(dir: &Path, verb: &str) -> Result<(super::Run, String), String> {
    let (run, step) = step_of(dir)?;
    if run.protocol()? != 2 {
        return Err(format!("{verb} is protocol 2's; this run is protocol 1"));
    }
    Ok((run, step))
}

/// Link `text` into place as the step's `name` unless it is there with this
/// text: `wrote` or `kept`.
fn write_once(dir: &Path, name: &str, text: &str) -> Result<&'static str, String> {
    let path = dir.join(name);
    match locks::link_whole(&path, text)? {
        Ok(()) => Ok("wrote"),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if read_optional(&path)?.as_deref() != Some(text) {
                return Err(format!("{name} is there with other text"));
            }
            Ok("kept")
        }
        Err(error) => Err(format!("{}: {error}", path.display())),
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
    let (run, step) = protocol_two(&args.dir, "checks merge")?;
    let mut files = settle_files(&args.dir)?;
    // What each round was asked and who answered it.
    for name in all_file_names(&args.dir)
        .map_err(|error| format!("{}: {error}", args.dir.display()))?
        .into_iter()
        .filter(|name| name.starts_with("inputs-") && round_of_any(name).is_some())
    {
        if let Some(text) = read_optional(&args.dir.join(&name))? {
            files.insert(name, text);
        }
    }
    for line in drop_strays(&step, &mut files) {
        eprintln!("{line}");
    }
    let merged = checks::merge(round, into, &args.reviewers, &files)?;
    let answers = read_optional(&args.dir.join(format!("answers-{round}.md")))?;
    let note = CheckedNote::of(into, &merged.text, answers.as_deref())?;
    let name = format!("findings-{into}.md");
    let word = if merged.kept {
        "kept"
    } else {
        write_once(&args.dir, &name, &merged.text)?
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

fn after(args: &MergeArgs) -> Verb {
    let round = whole(&args.round, "--round")?;
    let into = whole(&args.into, "--into")?;
    protocol_two(&args.dir, "checks after")?;
    let after = checks::after(round, into, &args.reviewers, &settle_files(&args.dir)?)?;
    if !after.kept {
        write_once(&args.dir, &format!("after-{into}.md"), &after.text)?;
    }
    Ok(Outcome::ok(vec![after.line]))
}

fn exhausted(args: &ExhaustedArgs) -> Verb {
    let round = whole(&args.round, "--round")?;
    let into = whole(&args.into, "--into")?;
    protocol_two(&args.dir, "checks exhausted")?;
    let name = format!("exhausted-{into}.md");
    let mut files = settle_files(&args.dir)?;
    if let Some(text) = read_optional(&args.dir.join(&name))? {
        files.insert(name.clone(), text);
    }
    let (text, kept) = checks::exhausted(round, into, &files)?;
    if !kept {
        write_once(&args.dir, &name, &text)?;
    }
    Ok(Outcome::ok(vec![args.dir.join(name).display().to_string()]))
}

fn red(args: &RedArgs) -> Verb {
    let round = whole(&args.round, "--round")?;
    protocol_two(&args.dir, "checks red")?;
    match checks::red(&read_file(&args.ci)?)? {
        checks::Red::Infra(url) => Ok(Outcome::ok(vec![format!("infra {url}")])),
        checks::Red::Findings { text, jobs } => {
            let name = format!("findings-{round}.md");
            let word = write_once(&args.dir, &name, &text)?;
            Ok(Outcome::ok(vec![
                format!("{word} {name}"),
                format!("blocking: {jobs}   not blocking: 0"),
            ]))
        }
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
    let text = match read_worker_file(file)? {
        Ok(text) => text,
        Err(missing) => return Ok(missing),
    };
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
