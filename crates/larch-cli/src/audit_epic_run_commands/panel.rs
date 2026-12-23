//! `audit-epic-run panel`: one reviewer's call (#9237).
//!
//! Every refusal comes before a CLI is called. Then the reviewer is probed,
//! unless it has a session already; the audit's one snapshot of larch's source
//! is taken or read, and the reviewer's own clone of it; and what the reviewer
//! reads is staged under that clone's `.git`. The call goes through
//! `/implement-epic`'s reviewer transport. Its session is kept before its
//! answer is checked, so a retry for a malformed answer resumes it.
//!
//! The command makes no forge call, and each invocation is one attempt: the
//! retry is the skill's.

mod snapshot;

use crate::implement_epic_commands::{
    Outcome, Verb, bindings,
    locks::link_whole,
    real_dir,
    review_cli::{
        Called, Stop, call_environment, required, run_call, stop_signal, transport_reason,
        vendor_handle,
    },
    reviewers::{probe, read_pins},
    write_atomic,
};
use clap::Args;
use larch_adapters::{runtime::LarchRuntime, vendor_reviewers::PanelCall};
use larch_core::{
    VendorSessionHandle,
    audit_epic_run::{
        decisions::DECISIONS_FILE,
        figures::FIGURES_FILE,
        panel::{
            PANEL_DIR, PROPOSAL_FILE, REVIEW_BRIEF, REVIEW_SECONDS_SETTING, answer::review_text,
            prompt, review_seconds,
        },
        read_run,
        settings::ENV_PREFIX,
    },
    implement_epic::{
        cost::cli::{baseline, total_line},
        panel_pins::{Cli, PanelPins, Pin, Role},
        panel_sessions, read_optional,
        settings::{ProbeLimits, grace_setting, probe_limits, reviewers_setting},
        table::one_line,
    },
    reviewer_panel::{Outcome as CallOutcome, PanelUsage, check_request},
};
use snapshot::Tree;
use std::{
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

/// The exit of a call that failed: the skill runs it once more.
const FAILED_EXIT: u8 = 2;
/// One row a call that ran a CLI, in the reviewer's directory.
const USAGE_FILE: &str = "usage.tsv";
const USAGE_HEADER: &str = "role\tround\tmodel\tinput\tcache_read\tcache_write\tcache_write_1h\toutput\treasoning\tseconds\tstart\tend\toutcome\tbilling";
/// What the transport writes in the reviewer's directory at every call.
const TRANSPORT_FILES: [&str; 6] = [
    "create-chat.stdout",
    "create-chat.stderr",
    "call.stdout",
    "call.stderr",
    "last-message.txt",
    "answer.md",
];
/// The running totals a Codex thread reported, a resumed call's baseline.
const TOTALS_FILE: &str = "codex-totals.tsv";

#[derive(Args)]
pub struct PanelArgs {
    /// The run directory, after `decisions`, with its `proposal.md`.
    #[arg(long)]
    pub run: Option<PathBuf>,
    /// The reviewer: `codex`, `cursor`, `opus` or `fable`.
    #[arg(long)]
    pub reviewer: Option<String>,
    /// The reviewer's role: `review`.
    #[arg(long)]
    pub role: Option<String>,
    /// The round: 1 for a review.
    // A negative round is refused by the check, as every wrong one is.
    #[arg(long, allow_negative_numbers = true)]
    pub round: Option<String>,
}

/// A call every refusal has passed.
struct Request {
    run: PathBuf,
    cli: Cli,
    pins: PanelPins,
    pin: Pin,
    limits: ProbeLimits,
    probe_limits: ProbeLimits,
    /// What is staged beside the brief and the head, by name.
    inputs: Vec<(&'static str, String)>,
    session: Option<VendorSessionHandle>,
}

impl Request {
    /// Check the arguments and read the files a review needs.
    ///
    /// # Errors
    /// Refuses every case of the command's refusal list.
    fn read(args: &PanelArgs) -> Result<Self, String> {
        let env = |name: &str| bindings::env(name);
        let reviewer = required(args.reviewer.as_ref(), "reviewer")?;
        let cli = Cli::parse(reviewer).ok_or_else(|| {
            format!(
                "--reviewer `{}` is no reviewer (codex, cursor, opus, fable)",
                one_line(reviewer)
            )
        })?;
        let role = required(args.role.as_ref(), "role")?;
        if role != "review" {
            return Err(format!("--role `{}` is no role (review)", one_line(role)));
        }
        let round = required(args.round.as_ref(), "round")?;
        if round != "1" {
            return Err(format!(
                "--round `{}`: a review's round is always 1",
                one_line(round)
            ));
        }
        let run = required(args.run.as_ref(), "run")?;
        let run =
            std::path::absolute(run).map_err(|error| format!("{}: {error}", run.display()))?;
        read_run(&run)?;
        let limits = ProbeLimits {
            probe: review_seconds(env)?,
            grace: grace_setting(env)?,
        };
        let probe_limits = probe_limits(env)?;
        let pins = read_pins(reviewers_setting(env))?;
        let pin = pins
            .pin(Role::Review, cli)
            .cloned()
            .ok_or_else(|| format!("reviewers.tsv pins no model for review {}", cli.as_str()))?;
        check_request(cli, &pin.model, None).map_err(|error| error.to_string())?;
        if cli == Cli::Cursor
            && let Some(effort) = &pin.effort
        {
            return Err(format!(
                "reviewers.tsv gives review cursor the effort {effort}: Cursor's models take none, so want -"
            ));
        }
        let mut inputs = Vec::new();
        for (name, writer) in [
            (PROPOSAL_FILE, "the session writes it"),
            (DECISIONS_FILE, "run larch audit-epic-run decisions first"),
        ] {
            let text = read_optional(&run.join(name))?.filter(|text| !text.trim().is_empty());
            let text = text.ok_or_else(|| {
                format!("no {}, or it is empty: {writer}", run.join(name).display())
            })?;
            inputs.push((name, text));
        }
        if let Some(figures) = read_optional(&run.join(FIGURES_FILE))? {
            inputs.push((FIGURES_FILE, figures));
        }
        let kept = session_path(&run, cli);
        let session = read_optional(&kept)?
            .map(|text| {
                let file = kept.display().to_string();
                vendor_handle(cli, &file, &panel_sessions::session_id(&file, &text)?)
            })
            .transpose()?;
        Ok(Self {
            run,
            cli,
            pins,
            pin,
            limits,
            probe_limits,
            inputs,
            session,
        })
    }

    /// The reviewer's own directory.
    fn dir(&self) -> PathBuf {
        self.run.join(PANEL_DIR).join(self.cli.as_str())
    }

    /// Make the reviewer's directory. The panel's and it must be directories
    /// of the run's own: a symlink could lead every write and removal out of
    /// the run directory.
    ///
    /// # Errors
    /// Refuses either one that is no directory, or can't be made.
    fn make_dir(&self) -> Result<PathBuf, String> {
        let dir = self.dir();
        for path in [&self.run.join(PANEL_DIR), &dir] {
            let named = |error: io::Error| format!("{}: {error}", path.display());
            match fs::create_dir(path) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                    return Err(named(error));
                }
                _ => {}
            }
            let kind = fs::symlink_metadata(path).map_err(named)?;
            if kind.is_symlink() {
                return Err(format!("{} is a symlink", path.display()));
            }
            if !kind.is_dir() {
                return Err(format!("{} is no directory", path.display()));
            }
        }
        Ok(dir)
    }

    fn output(&self) -> PathBuf {
        self.run.join(format!("review-{}.md", self.cli.as_str()))
    }

    /// Record a failed call: its reason a line of `review-1.failed`, exit 2.
    fn failed(&self, mut lines: Vec<String>, why: &str) -> Verb {
        let why = one_line(why);
        append(&self.dir().join("review-1.failed"), None, &why)?;
        lines.push(format!("failed {why}"));
        Ok(Outcome::with_code(lines, FAILED_EXIT))
    }
}

/// The file a reviewer's session is kept in for the whole audit.
fn session_path(run: &Path, cli: Cli) -> PathBuf {
    run.join(PANEL_DIR)
        .join(format!("session-{}", cli.as_str()))
}

/// Append `line` to `path`, a new file starting with `header`.
fn append(path: &Path, header: Option<&str>, line: &str) -> Result<(), String> {
    let mut text = header
        .filter(|_| !path.exists())
        .map_or_else(String::new, |header| format!("{header}\n"));
    text.push_str(line);
    text.push('\n');
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// `panel`: one reviewer's review of the audit.
pub fn panel(args: &PanelArgs) -> Verb {
    let request = Request::read(args)?;
    let output = request.output();
    match fs::symlink_metadata(&output) {
        Ok(meta) if meta.is_file() => {
            return Ok(Outcome::ok(vec![format!("kept {}", output.display())]));
        }
        Ok(_) => return Err(format!("{} is no regular file", output.display())),
        Err(_) => {}
    }
    let dir = request.make_dir()?;
    if request.session.is_none()
        && let Some(why) = unavailable(&request)?
    {
        return request.failed(Vec::new(), &format!("unavailable {why}"));
    }
    let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
    runtime.block_on(async {
        let tree = snapshot::reviewer_tree(&request.run, &dir).await?;
        review(&request, &tree).await
    })
}

/// Why the reviewer can't be called, by `/implement-epic`'s probe of its CLI
/// and this call's pin alone; `None` when it can.
fn unavailable(request: &Request) -> Result<Option<String>, String> {
    let probes = probe(
        &request.pins.only(request.pin.role, request.cli),
        &request.probe_limits,
    )?;
    Ok(probes
        .into_iter()
        .find(|probe| probe.cli == request.cli)
        .and_then(|probe| probe.unavailable))
}

/// Write what the reviewer reads into a fresh `<clone>/.git/scratch/review-1`.
fn stage(request: &Request, tree: &Tree, clone: &Path) -> Result<PathBuf, String> {
    let stage = clone.join(".git/scratch/review-1");
    let failed = |path: &Path, error: io::Error| format!("{}: {error}", path.display());
    match fs::remove_dir_all(&stage) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(failed(&stage, error));
        }
        _ => {}
    }
    fs::create_dir_all(&stage).map_err(|error| failed(&stage, error))?;
    let head = format!("{}\n", tree.head);
    let mut files = vec![("brief.md", REVIEW_BRIEF), ("head", head.as_str())];
    files.extend(
        request
            .inputs
            .iter()
            .map(|(name, text)| (*name, text.as_str())),
    );
    for (name, text) in files {
        let path = stage.join(name);
        fs::write(&path, text).map_err(|error| failed(&path, error))?;
    }
    Ok(stage)
}

/// Move what an earlier attempt's call left in `dir` to a new `attempt-<n>`
/// there, before this call uses the names again.
fn set_aside(dir: &Path) -> Result<(), String> {
    let left: Vec<&str> = TRANSPORT_FILES
        .into_iter()
        .filter(|name| dir.join(name).symlink_metadata().is_ok())
        .collect();
    if left.is_empty() {
        return Ok(());
    }
    let mut attempt = 1;
    let to = loop {
        let to = dir.join(format!("attempt-{attempt}"));
        match fs::create_dir(&to) {
            Ok(()) => break to,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => attempt += 1,
            Err(error) => return Err(format!("{}: {error}", to.display())),
        }
    };
    for name in left {
        let from = dir.join(name);
        fs::rename(&from, to.join(name)).map_err(|error| format!("{}: {error}", from.display()))?;
    }
    Ok(())
}

/// Call the reviewer in its clone and write its review.
async fn review(request: &Request, tree: &Tree) -> Verb {
    let clone = real_dir(&tree.clone)?;
    let stage = stage(request, tree, &clone)?;
    let dir = real_dir(&request.dir())?;
    let (environment, codex_env_key) = call_environment();
    let session = request.session.as_ref();
    let totals = read_optional(&dir.join(TOTALS_FILE))?.unwrap_or_default();
    set_aside(&dir)?;
    let mut stop = Stop::new(stop_signal());
    // The first look catches the signals: from here on one ends the call as
    // `stopped`, and its CLI with it.
    let _ = stop.arrived().await;
    let called = run_call(
        &PanelCall {
            cli: request.cli,
            model: &request.pin.model,
            effort: request.pin.effort.as_deref().unwrap_or("-"),
            workdir: &clone,
            prompt: &prompt(&stage, &clone),
            session,
            limits: &request.limits,
            output_dir: &dir,
            environment: &environment,
            codex_env_key,
            codex_baseline: session.map_or_else(PanelUsage::default, |handle| {
                baseline(handle.session_id(), totals.lines())
            }),
        },
        &mut stop,
    )
    .await?;
    let kept = session_path(&request.run, request.cli);
    let outcome = &called.result.outcome;
    match (outcome, &called.result.session_id) {
        (CallOutcome::Answered, Some(id)) => write_atomic(&kept, &format!("{id}\n"))?,
        // The retry starts a new session.
        (CallOutcome::SessionLost, _) => {
            fs::remove_file(&kept).map_err(|error| format!("{}: {error}", kept.display()))?;
        }
        _ => {}
    }
    // An unwritten row is said, and costs no reviewer its answer.
    let mut lines = Vec::new();
    if let Err(why) = record_usage(request, &dir, &called) {
        lines.push(format!("unrecorded {}", one_line(&why)));
    }
    if *outcome != CallOutcome::Answered {
        let setting = format!("{ENV_PREFIX}{REVIEW_SECONDS_SETTING}");
        let why = transport_reason(outcome, request.cli, &setting);
        return request.failed(lines, &why);
    }
    let text = match review_text(&called.result.answer, &tree.head, tree.shipped) {
        Ok(text) => text,
        Err(why) => return request.failed(lines, &format!("malformed answer: {why}")),
    };
    // Linked into place whole: of two calls, the first answer wins.
    let output = request.output();
    let word = match link_whole(&output, &text)? {
        Ok(()) => "wrote",
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => "kept",
        Err(error) => return Err(format!("{}: {error}", output.display())),
    };
    lines.push(format!("{word} {}", output.display()));
    Ok(Outcome::ok(lines))
}

/// Keep the call's tokens and billing mode beside its output, and a Codex
/// thread's running total, the next call's baseline.
fn record_usage(request: &Request, dir: &Path, called: &Called) -> Result<(), String> {
    let result = &called.result;
    let usage = &result.usage;
    let mut row = vec![
        "review".to_owned(),
        "1".to_owned(),
        request.pin.model.clone(),
    ];
    row.extend(
        [
            usage.input,
            usage.cache_read,
            usage.cache_write,
            usage.cache_write_1h,
            usage.output,
            usage.reasoning,
            called.seconds,
        ]
        .map(|number| number.to_string()),
    );
    row.extend([
        called.start.clone(),
        called.end.clone(),
        result.outcome.as_str().to_owned(),
        result.billing.as_str().to_owned(),
    ]);
    append(&dir.join(USAGE_FILE), Some(USAGE_HEADER), &row.join("\t"))?;
    let total = result.codex_total.unwrap_or(result.usage);
    match &result.codex_thread {
        Some(thread) if !total.is_zero() => {
            append(&dir.join(TOTALS_FILE), None, &total_line(thread, &total))
        }
        _ => Ok(()),
    }
}
