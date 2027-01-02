//! `review-cli`: one reviewer call of a step (#9179, #9180).
//!
//! It checks the call's arguments, reads the issue and the step's PRs from
//! the forge, writes everything the reviewer reads into a staging directory
//! under the reviewer's clone's `.git`, moves the clone's checkout to the
//! last open PR's staged head, detached, and calls the reviewer's CLI
//! through the panel transport with a one-line prompt. Every refusal comes
//! before anything is written, the clone moved, or a CLI started.
//!
//! Then it checks the answer against what was staged, writes the reviewer's
//! file into the step directory under the round lock by linking it into
//! place, posts it on `--post` and reads it back, and ends with `wrote`,
//! `kept`, `late` or `failed`. The first answer of a file wins.
//!
//! Every call that ran a CLI leaves exactly one usage row in the step's
//! `cli-usage.tsv`, stopped calls included (#9183): `TERM`, `INT` and `HUP`
//! are held off from the CLI's start, so a stop is taken only after the
//! row. The call is first written down as started, and stays outstanding
//! until its row is in the file (#9794). A Codex call that took a turn keeps its thread's running total in a
//! file of its own and posts it after the row, so a resumed call in any
//! run counts only its own tokens.

use super::programs::{handed_on, programs};
use super::{
    Outcome, ReviewCliArgs, Run, Verb,
    account::{EpicAccount, held_by_another, login_stop, set_conversation_aside},
    all_file_names, argument,
    binding::with_forge,
    bindings,
    clone::{Git, failed, git_ref},
    file_names,
    ledger::not_cancelled,
    lift_carry::merged_tree,
    locks, looping, named_step,
    outstanding::Started,
    posting::{self, UNCONFIRMED_EXIT},
    publishing::{Destination, establish},
    read_file, real_dir,
    restricting::{Limited, prove},
    reviewers::read_pins,
    round_files::{
        self, RoundLock, adopt_text, counting, is_carried, make_own, post_and_adopt, post_once,
        post_text, post_text_and_adopt,
    },
    round_inputs,
    work::usage_rows,
    write_atomic,
};
use larch_adapters::{
    CheckoutRequest, ExactDiffRequest, GitPath, GixRepository, MergeTreeRequest,
    accounts::{
        AccountContext, AccountError, decide_once, forget_evidence, key_under, require_vendor,
    },
    runtime::Cancellation,
    vendor_reviewers::{PanelCall, PanelCallResult, run_panel_call},
};
use larch_core::{
    ChildEnvironment, CodexEnvAuth, ExternalProcessRunner, RepositoryErrorKind,
    RepositoryRead as _, Revision, StatusOptions, VendorProgram, VendorSessionHandle,
    account_vendors,
    accounts::{AccountDecision, AccountRoute},
    codex_env_auth_from_key,
    implement_epic::{
        calls::Calls,
        checks::answered_by,
        clone::parse_prs,
        conflict_round::path_list,
        cost::cli::{LOST, USAGE_FILE, baseline, token_cells, total_file_name, total_line},
        cost::prices::Billing,
        forge::{ChangeRequest, ChangeState, Comment, Issue, RunForge, for_review},
        inputs,
        panel_answer::{self, CheckGround, Grammar, VoteGround},
        panel_pins::{Cli, PanelPins, Role},
        panel_sessions::{self, Disposition, SessionChoice, Writer},
        protocol, read_evidence, rounds,
        settings::{ProbeLimits, cli_limits, reviewers_setting, round_lock_seconds_setting},
        staging::{
            counts_for_highest, filter_answers, filter_findings, finding_numbers, forge_merge_base,
            heads_text, highest, is_full_id, issue_text, listed_paths, parse_before, parse_numbers,
            parse_paths, parse_round, paths_collide, pr_text, prompt, shortstat, stacked_on,
            stage_name,
        },
        utc_now,
    },
    private_key_line,
    reviewer_panel::{Outcome as CallOutcome, PanelUsage, check_request},
};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fmt::Write as _,
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    pin::Pin,
    time::Instant,
};

mod apart;
pub mod context;
pub mod launching;
pub mod lost;
pub mod panel;
pub mod sorting;
mod work;

#[cfg(test)]
pub use apart::test_waits;
use apart::{Apart, Held, Unheld};

/// Most bytes of one diff kept; a longer one is refused, never cut.
const DIFF_LIMIT: usize = 64 * 1024 * 1024;

/// The most bytes of the paths that one call of git gets, well below what a system lets
/// a program have beside its environment.
const PATHS_LIMIT: usize = 128 * 1024;

/// `paths` in parts that one call may have each, and one empty part where there are none.
fn by_length(paths: &[String]) -> Vec<&[String]> {
    let (mut parts, mut from, mut length) = (Vec::new(), 0, 0);
    for (at, path) in paths.iter().enumerate() {
        if length + path.len() >= PATHS_LIMIT && at > from {
            parts.push(&paths[from..at]);
            (from, length) = (at, 0);
        }
        length += path.len() + 1;
    }
    parts.push(&paths[from..]);
    parts
}

fn passes_limit(base: &str, head: &str) -> String {
    format!("the diff of {base} and {head} passes {DIFF_LIMIT} bytes")
}

/// The exit of a call stopped by a signal.
const STOPPED_EXIT: u8 = 143;

/// The exit of a call another call kept from starting, or whose account's
/// login stopped it: no attempt spent.
const BUSY_EXIT: u8 = 1;

/// The exit of a call that failed and earns its one retry.
const FAILED_EXIT: u8 = 2;

/// Why a session file is not on the PR: its post did not go through.
const SESSION_UNPOSTED: &str = "is on no comment of the PR yet";

/// Why a session file is not on the PR: posted, its read-back did not
/// confirm it.
const SESSION_UNREAD: &str = "is posted, but not read back as the PR's yet";

/// Why a session file posted and read back is not confirmed as the PR's.
enum Unconfirmed {
    /// Not on the PR yet: [`SESSION_UNPOSTED`] or [`SESSION_UNREAD`].
    Not(&'static str),
    /// The PR's comment of it, as this says, holds no id or one the
    /// transport cannot resume, never written over the local file: the
    /// call fails, exit 2.
    Refused(String),
}

pub fn review_cli_verb(args: &ReviewCliArgs) -> Verb {
    let run = Run::open(required(args.run.as_ref(), "run")?)?;
    not_cancelled(&run)?;
    with_setup(&run, args, |setup| {
        with_forge(&run.epic(), async |forge, _| {
            review_cli(forge, &run, args, setup, stop_signal()).await
        })
    })
}

/// Make `call` of `args.cli` with the shipped setup, under the epic's account.
fn with_setup(run: &Run, args: &ReviewCliArgs, call: impl FnOnce(&CallSetup<'_>) -> Verb) -> Verb {
    let lookup = |name: &str| bindings::env(name);
    let limits = cli_limits(lookup)?;
    let pins = pins_of(run.protocol()?, lookup)?;
    let given = call_environment();
    signed_in(run, args, cli_of(args)?, &given.accounts, |account| {
        call(&CallSetup {
            runner: &programs(),
            pins: &pins,
            limits: &limits,
            environment: &given.variables,
            codex_env_key: given.codex_env_key,
            codex_route: given.codex_route,
            account: Some(account),
        })
    })
}

/// The models for a run of `protocol`. Protocol 3's calls are priced by its own table, which
/// has each shipped model, and no setting replaces either.
pub(super) fn pins_of(
    protocol: u8,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<PanelPins, String> {
    let is_own = larch_core::implement_epic::protocol::names_reviewers(protocol);
    read_pins(if is_own {
        None
    } else {
        reviewers_setting(lookup)
    })
}

/// Make `call` of `cli` under the epic's account: its login is asked again
/// first where something changed, and no other account's conversation goes on.
///
/// # Errors
/// Refuses, with nothing called, another account or a login that can't be
/// used.
// Not `under_account`: CodeQL takes the result of a function of that name for
// account data, and so whatever a review prints for a secret.
pub fn signed_in(
    run: &Run,
    args: &ReviewCliArgs,
    cli: Cli,
    accounts: &Result<AccountDecision, AccountError>,
    call: impl FnOnce(&EpicAccount) -> Verb,
) -> Verb {
    let account = bound_account(run, cli, accounts)?;
    account.recheck(accounts, cli)?;
    // A skill step's conversations are in its work's directory.
    let directory = match (&args.step, &args.work) {
        (Some(step), _) => Some(run.step_dir(step)?),
        (None, Some(work)) => Some(run.work_dir(work)?),
        (None, None) => None,
    };
    if let Some(directory) = &directory {
        account.retire_conversation(directory, cli)?;
    }
    call(&account)
}

/// The epic's account, held to `accounts`, which must have `cli`'s vendor.
fn bound_account(
    run: &Run,
    cli: Cli,
    accounts: &Result<AccountDecision, AccountError>,
) -> Result<EpicAccount, String> {
    require_vendor(accounts, cli.program())?;
    let account = EpicAccount::of(run)?;
    account.bind(accounts)?;
    Ok(account)
}

/// Whether `cli` may be called now, some time after [`signed_in`] asked:
/// its account and login are asked again.
///
/// # Errors
/// As [`not_cancelled`] and [`signed_in`].
pub fn still_admitted(run: &Run, cli: Cli) -> Result<(), String> {
    not_cancelled(run)?;
    let accounts = call_environment().accounts;
    let account = bound_account(run, cli, &accounts)?;
    // The question runs in a runtime of its own, which can't start in another.
    std::thread::scope(|scope| {
        let asked = scope.spawn(handed_on(|| account.recheck(&accounts, cli)));
        asked
            .join()
            .unwrap_or_else(|_| Err("the login's question ended without an answer".to_owned()))
    })
}

/// What a call takes beyond its arguments: what runs its programs, the pins,
/// the time limits, and what its CLI's environment is made from.
pub struct CallSetup<'a> {
    /// What runs the CLI and the clone's git.
    pub runner: &'a dyn ExternalProcessRunner,
    pub pins: &'a PanelPins,
    pub limits: &'a ProbeLimits,
    /// The caller's variables; the transport gives the CLI only its own.
    pub environment: &'a [(ChildEnvironment, OsString)],
    /// Codex goes through the `OPENAI_API_KEY` override.
    pub codex_env_key: bool,
    /// How Codex signs in, which its billing follows.
    pub codex_route: AccountRoute,
    /// The epic's account, which must hold every conversation resumed.
    pub account: Option<&'a EpicAccount>,
}

/// What [`call_environment`] gives a call.
pub struct CallEnvironment {
    pub variables: Vec<(ChildEnvironment, OsString)>,
    pub codex_env_key: bool,
    pub codex_route: AccountRoute,
    /// The account decision, or why there is none: no CLI may start then.
    pub accounts: Result<AccountDecision, AccountError>,
}

/// What a reviewer CLI's environment is made from: the caller's `PATH`,
/// homes, locale and temporary directory, and both keys where no managed
/// account is selected. The transport gives each process only the key its own
/// CLI logs in by (#9785).
pub fn call_environment() -> CallEnvironment {
    let accounts = decide_once(AccountContext {
        vendors: &account_vendors(),
        user_home: Path::new(&bindings::env_os("HOME").unwrap_or_default()),
        variable: &bindings::env_os,
    });
    let key = |program| {
        let decision = accounts.as_ref().ok()?;
        key_under(decision, program, &bindings::env_os)
    };
    let codex_key = key(VendorProgram::Codex);
    let cursor_key = key(VendorProgram::Cursor);
    let codex_env_key = codex_env_auth_from_key(codex_key.as_deref()) == CodexEnvAuth::Include;
    let codex_route = accounts
        .as_ref()
        .ok()
        .and_then(|decision| decision.vendor(Cli::Codex.auth_tool()))
        .map_or(AccountRoute::Unknown, |account| account.route);
    let mut variables: Vec<_> = [
        (ChildEnvironment::Path, "PATH"),
        (ChildEnvironment::Home, "HOME"),
        (ChildEnvironment::User, "USER"),
        (ChildEnvironment::LogName, "LOGNAME"),
        (ChildEnvironment::Lang, "LANG"),
        (ChildEnvironment::LcAll, "LC_ALL"),
        (ChildEnvironment::TempDir, "TMPDIR"),
        (ChildEnvironment::CodexHome, "CODEX_HOME"),
        (
            ChildEnvironment::ClaudeCodePromptCacheTtl,
            "CLAUDE_CODE_PROMPT_CACHE_TTL",
        ),
    ]
    .into_iter()
    .filter_map(|(key, name)| bindings::env_os(name).map(|value| (key, value)))
    .filter(|(_, value)| !value.is_empty())
    .collect();
    let keys = [
        (ChildEnvironment::OpenAiApiKey, codex_key),
        (ChildEnvironment::CursorApiKey, cursor_key),
    ];
    variables.extend(
        keys.into_iter()
            .filter_map(|(name, key)| Some((name, OsString::from(key?)))),
    );
    CallEnvironment {
        variables,
        codex_env_key,
        codex_route,
        accounts,
    }
}

/// Resolves when `TERM`, `INT` or `HUP` asks the call to stop; never when
/// they cannot be caught. Its first poll catches them, so from then on they
/// end nothing until the command looks for them.
pub async fn stop_signal() {
    match looping::stop_signals() {
        Some(stop) => stop.await,
        None => std::future::pending().await,
    }
}

/// The call's stop, held off once first looked for and taken only where the
/// command looks for it: while the CLI runs, and after the usage row.
pub struct Stop<F> {
    future: Pin<Box<F>>,
    arrived: bool,
}

impl<F: Future<Output = ()>> Stop<F> {
    pub fn new(future: F) -> Self {
        Self {
            future: Box::pin(future),
            arrived: false,
        }
    }

    /// Wait for the stop.
    async fn wait(&mut self) {
        if !self.arrived {
            self.future.as_mut().await;
            self.arrived = true;
        }
    }

    /// Whether the stop has arrived, without waiting for it.
    pub async fn arrived(&mut self) -> bool {
        if !self.arrived {
            self.arrived = tokio::select! {
                biased;
                () = self.future.as_mut() => true,
                () = std::future::ready(()) => false,
            };
        }
        self.arrived
    }
}

pub fn required<'a, T>(value: Option<&'a T>, name: &str) -> Result<&'a T, String>
where
    T: ?Sized,
{
    value.ok_or_else(|| format!("--{name} is required"))
}

/// The call's arguments, each of its kind.
struct Request {
    step: String,
    cli: Cli,
    role: Role,
    round_text: String,
    round: u32,
    attempt: u8,
    prs: Vec<String>,
    brief: String,
    clone: PathBuf,
    findings: Option<String>,
    answers: Option<String>,
    before: Option<Vec<Option<String>>>,
    /// The findings file's path: its name tells the round checked.
    findings_file: Option<PathBuf>,
    only: Option<Vec<u32>>,
    thread: Option<String>,
    paths: Option<Vec<String>>,
    /// The reviewer a substitute checks for.
    for_cli: Option<Cli>,
    post: Option<String>,
    model: String,
    effort: String,
}

impl Request {
    /// The reviewer whose file the call writes.
    fn reviewer(&self) -> Cli {
        self.for_cli.unwrap_or(self.cli)
    }

    /// Who reports a bug of larch that the call met (#9915).
    fn reporter(&self) -> String {
        format!("{} {}", self.role.as_str(), self.cli.as_str())
    }

    /// The step's first PR, which holds each round's record.
    fn first(&self) -> &str {
        self.prs.first().map_or("", String::as_str)
    }
}

/// `--cli`: the reviewer.
///
/// # Errors
/// Refuses a missing one and one that is no CLI.
fn cli_of(args: &ReviewCliArgs) -> Result<Cli, String> {
    let text = required(args.cli.as_ref(), "cli")?;
    Cli::parse(text)
        .ok_or_else(|| format!("--cli `{text}` is no CLI (codex, sonnet, cursor, opus, fable)"))
}

/// `--attempt`: 1, or 2 for the one retry.
///
/// # Errors
/// Refuses a missing one and any other value.
fn attempt_of(args: &ReviewCliArgs) -> Result<u8, String> {
    match required(args.attempt.as_ref(), "attempt")?.as_str() {
        "1" => Ok(1),
        "2" => Ok(2),
        other => Err(format!("--attempt `{other}` is neither 1 nor 2")),
    }
}

/// A check's own options: whether each was given, and its name.
const fn check_options(args: &ReviewCliArgs) -> [(bool, &'static str); 5] {
    [
        (args.findings.is_some(), "--findings"),
        (args.answers.is_some(), "--answers"),
        (args.before.is_some(), "--before"),
        (args.only.is_some(), "--only"),
        (args.for_cli.is_some(), "--for"),
    ]
}

/// Refuse the first option given of `options`, each whether it was given
/// and its name, as `why` says.
///
/// # Errors
/// `why` of the first option given.
fn refuse_given(options: &[(bool, &str)], why: impl Fn(&str) -> String) -> Result<(), String> {
    options
        .iter()
        .find(|(given, _)| *given)
        .map_or(Ok(()), |(_, name)| Err(why(name)))
}

/// Check every argument and read the files it names.
///
/// # Errors
/// Refuses a value of any option that is none of its kind, an option its
/// role takes not, a check without `--before` or `--findings`, a vote
/// without `--thread`, an `--only` finding the findings file has not, and a
/// `-fast` model or no pin for the role and CLI.
fn check_args(
    args: &ReviewCliArgs,
    forge: &dyn RunForge,
    pins: &PanelPins,
) -> Result<Request, String> {
    let text = |value: Option<&String>, name: &str| required(value, name).cloned();
    let step = text(args.step.as_ref(), "step")?;
    let cli = cli_of(args)?;
    let role_text = text(args.role.as_ref(), "role")?;
    let role = Role::parse(&role_text)
        .filter(|role| *role != Role::Sort)
        .ok_or_else(|| format!("--role `{role_text}` is no role (review, discuss, check)"))?;
    let round_text = text(args.round.as_ref(), "round")?;
    let round = parse_round(role, &round_text)?;
    let attempt = attempt_of(args)?;
    let prs = parse_prs(&text(args.prs.as_ref(), "prs")?, forge.kind())?;
    if let (Some(post), Some(first)) = (&args.post, prs.first())
        && post != first
    {
        return Err(format!(
            "--post `{post}` is not the step's first PR, {first}"
        ));
    }
    let for_cli = args
        .for_cli
        .as_deref()
        .map(|name| {
            Cli::parse(name).ok_or_else(|| {
                format!("--for `{name}` names no CLI (codex, sonnet, cursor, opus, fable)")
            })
        })
        .transpose()?;
    let check = role == Role::Check;
    if !check {
        refuse_given(&check_options(args), |name| {
            format!("{name} is a check's, not a {role_text}'s")
        })?;
    }
    if args.thread.is_some() && role != Role::Discuss {
        return Err(format!("--thread is a vote's, not a {role_text}'s"));
    }
    if role == Role::Discuss && args.thread.is_none() {
        return Err("a vote needs --thread, its discussion thread".to_owned());
    }
    if check && args.findings.is_none() {
        return Err("a check needs --findings".to_owned());
    }
    let before = args
        .before
        .as_deref()
        .map(|text| parse_before(text, prs.len()))
        .transpose()?;
    let only = args.only.as_deref().map(parse_numbers).transpose()?;
    let paths = args.paths.as_deref().map(parse_paths).transpose()?;
    let pin = pinned(pins, role, cli)?;
    let read = |path: Option<&PathBuf>| path.map(|path| read_file(path)).transpose();
    let findings = read(args.findings.as_ref())?;
    if let (Some(findings), Some(only)) = (&findings, &only) {
        filter_findings(findings, Some(only))?;
    }
    let clone = real_clone(required(args.clone.as_ref(), "clone")?)?;
    Ok(Request {
        step,
        cli,
        role,
        round_text,
        round,
        attempt,
        prs,
        brief: read_file(required(args.brief.as_ref(), "brief")?)?,
        clone,
        findings,
        answers: read(args.answers.as_ref())?,
        before,
        findings_file: args.findings.clone(),
        only,
        thread: read(args.thread.as_ref())?,
        paths,
        for_cli,
        post: args.post.clone(),
        model: pin.model.clone(),
        effort: pin.effort.clone().unwrap_or_else(|| "-".to_owned()),
    })
}

/// `cli`'s pin for `role`, one the transport would run.
///
/// # Errors
/// Refuses a role without a pin and a model that is never called.
pub fn pinned(
    pins: &PanelPins,
    role: Role,
    cli: Cli,
) -> Result<&larch_core::implement_epic::panel_pins::Pin, String> {
    let pin = pins.pin(role, cli).ok_or_else(|| {
        format!(
            "reviewers.tsv pins no model for {} {}",
            role.as_str(),
            cli.as_str()
        )
    })?;
    check_request(cli, &pin.model, None).map_err(|error| error.to_string())?;
    Ok(pin)
}

/// The real path of a clone with a `.git` directory of its own.
pub fn real_clone(path: &Path) -> Result<PathBuf, String> {
    let clone = real_dir(path)?;
    if clone.join(".git").is_dir() {
        return Ok(clone);
    }
    Err(format!(
        "{} is no clone with a .git directory of its own",
        clone.display()
    ))
}

/// Stage a step for one reviewer call, move the clone to the staged head,
/// call the reviewer, and write, post and read back its file. A resumed
/// Codex call's baseline is its thread's highest total kept in the step
/// directory.
///
/// # Errors
/// Refuses, before anything is written or started, every case of the
/// command's refusal list, a start that cannot be recorded and a kept Codex
/// total that cannot be read. No CLI ran.
pub async fn review_cli(
    forge: &dyn RunForge,
    run: &Run,
    args: &ReviewCliArgs,
    setup: &CallSetup<'_>,
    stop: impl Future<Output = ()> + Send,
) -> Verb {
    let protocol = run.protocol()?;
    let seconds = round_lock_seconds_setting(bindings::env)?;
    if args.work.is_some() || args.inputs.is_some() {
        return work::review_cli(run, args, setup, seconds, stop).await;
    }
    let mut request = check_args(args, forge, setup.pins)?;
    if request.role == Role::Discuss {
        protocol::check_vote(protocol)?;
    }
    named_step(&run.table()?, &request.step)?;
    let dir = run.step_dir(&request.step)?;
    owner_voted(&dir, &request)?;
    let file = panel_answer::file_name(
        request.role,
        &request.round_text,
        request.reviewer().as_str(),
    );
    // An answer that is there is kept and posted in any round.
    if fs::symlink_metadata(dir.join(&file)).is_err() {
        not_passed(&dir, (request.role, request.round), &file)?;
    }
    let of = (request.step.as_str(), request.round);
    round_inputs::held(forge, run, of, &request.prs, request.post.is_some()).await?;
    let first = request.first();
    let target = Target {
        to: Some(establish(forge, run, &request.step, first, Some(request.round)).await?),
        dir,
        file,
        seconds,
    };
    let apart = Apart::new(run, &request, setup.limits)?;
    let mut lines = Vec::new();
    // Held until the call ends, so no other call's answer, usage or total
    // comes between (#9783).
    let taken = match take(&apart, forge, &request, &target, setup.account, &mut lines).await {
        Ok(taken) => taken,
        Err(why) => return why.end(lines),
    };
    let session = &taken.session;
    let read = read_step(forge, run, &request).await?;
    let source = start_check(&target.dir, &mut request, &read.changes)?;
    let mut staged = stage(forge, run, (&mut request, setup.runner), &read, source).await?;
    apart::tell_fault(&mut staged, &target, &request, session.resume.as_deref());
    let mut stop = Stop::new(stop);
    // The first look catches the signals: from here on a stop waits for
    // the usage row. One that came first ends the call before its CLI.
    if stop.arrived().await {
        staged.remove();
        lines.push(format!("staged {}", staged.stage_dir.display()));
        lines.push("stopped".to_owned());
        return Ok(Outcome::with_code(lines, STOPPED_EXIT));
    }
    let from = (taken.handle.as_ref(), taken.posted.as_slice());
    let ran = run_cli(&target.dir, &request, setup, &staged, from, &mut stop).await;
    let (called, counted, total, started) = ran.inspect_err(|_| staged.remove())?;
    if let Err(why) = &total {
        lines.push(format!("unrecorded {why}"));
    }
    let total = total.ok().flatten();
    // A conversation the call started, before another call can learn its id.
    let conversation = match &called.result.session_id {
        Some(id) if session.resume.is_none() && session.held.as_ref() != Some(id) => {
            apart.conversation(request.cli, id).await.ok()
        }
        _ => None,
    };
    let ended = Ended {
        session,
        called: &called,
        counted,
        total,
        started,
        account: setup.account,
    };
    let outcome = answer(forge, &request, &staged, &target, &ended, &mut stop, lines).await;
    drop((taken, conversation));
    outcome
}

/// What a call holds while it runs, and what it goes on with: the session,
/// its handle, and its Codex totals the PR has.
struct Taken {
    session: Session,
    handle: Option<VendorSessionHandle>,
    posted: Vec<String>,
    _conversation: Option<Held>,
    _clone: Held,
}

/// Hold the conversation, then the clone. The wait for the clone may have
/// let another call answer or start the session: the call then lets both go
/// and begins again, so it never goes on with what it read before the wait.
async fn take(
    apart: &Apart,
    forge: &dyn RunForge,
    request: &Request,
    target: &Target,
    account: Option<&EpicAccount>,
    lines: &mut Vec<String>,
) -> Result<Taken, Unheld> {
    loop {
        let (session, handle, conversation) =
            begin(apart, forge, request, target, account, lines).await?;
        keep_there(forge, request, target, &session, lines).await?;
        let clone = apart.clone(&request.clone).await?;
        let now = Session::of(&target.dir, request).map_err(Unheld::Failed)?;
        if !session.stands(&now) || fs::symlink_metadata(target.path()).is_ok() {
            continue;
        }
        // Reserved during a wait, or the answer that was there set aside.
        not_passed(&target.dir, (request.role, request.round), &target.file)
            .map_err(Unheld::Failed)?;
        let posted = posted_totals(forge, request, &session)
            .await
            .map_err(Unheld::Unconfirmed)?;
        return Ok(Taken {
            session,
            handle,
            posted,
            _conversation: conversation,
            _clone: clone,
        });
    }
}

/// Post an answer that is there already and end the call `kept`; nothing
/// when there is none or it was set aside.
async fn keep_there(
    forge: &dyn RunForge,
    request: &Request,
    target: &Target,
    session: &Session,
    lines: &mut Vec<String>,
) -> Result<(), Unheld> {
    match fs::symlink_metadata(target.path()) {
        Ok(meta) if meta.file_type().is_file() => {
            match target.post(forge, request, session, lines).await {
                Posted::Done => {
                    lines.extend(record_kept(target, request));
                    // That, and what an earlier call could not post of the
                    // round.
                    if let Some(to) = &target.to {
                        lines.extend(round_inputs::post_missing(forge, to, request.round).await);
                    }
                    Err(Unheld::Kept(target.file.clone()))
                }
                // Set aside: the call answers in the PR's session.
                Posted::SetAside(line) => {
                    lines.push(line);
                    Ok(())
                }
                Posted::Unconfirmed => Err(Unheld::Unposted(target.file.clone())),
                Posted::Failed(why) => Err(Unheld::Unconfirmed(why)),
            }
        }
        Ok(_) => Err(Unheld::Unconfirmed(target.no_regular_file())),
        Err(_) => Ok(()),
    }
}

/// The Codex totals the PR has, read while a resumed conversation is held:
/// a call of another run posts its total before it lets the conversation go.
///
/// # Errors
/// The PR's comments unread: no CLI is called on an unknown baseline.
async fn posted_totals(
    forge: &dyn RunForge,
    request: &Request,
    session: &Session,
) -> Result<Vec<String>, String> {
    let (Cli::Codex, Some(_), Some(pr)) = (request.cli, &session.resume, &request.post) else {
        return Ok(Vec::new());
    };
    let files = round_files::counting_files(forge, &request.step, pr)
        .await
        .map_err(|why| format!("the PR's comments could not be read: {why}"))?;
    Ok(files
        .into_iter()
        .filter(|(name, _)| rounds::is_codex_total(name))
        .map(|(_, text)| text)
        .collect())
}

/// Hold the conversation the call resumes and confirm it against the PR:
/// the session, its handle and the hold, which moves to the PR's session
/// when that one is adopted. A confirmed session that isn't shown to be the
/// epic's account's is not resumed: a new one takes its place.
async fn begin(
    apart: &Apart,
    forge: &dyn RunForge,
    request: &Request,
    target: &Target,
    account: Option<&EpicAccount>,
    lines: &mut Vec<String>,
) -> Result<(Session, Option<VendorSessionHandle>, Option<Held>), Unheld> {
    let (mut session, mut held) = hold_session(apart, &target.dir, request).await?;
    let before = session.resume.clone();
    let confirmed = match target.save_owed(request) {
        Ok(()) => session.confirm(forge, request, target, lines).await,
        Err(why) => Err(why),
    };
    let mut handle = confirmed.map_err(|why| {
        // The answer there needs no other: the same call confirms both.
        if target.is_there() {
            lines.push(format!("unposted {} {why}", target.file));
            Unheld::Unposted(target.file.clone())
        } else {
            Unheld::Unconfirmed(why)
        }
    })?;
    if let Some(id) = session.resume.as_deref()
        && session.resume != before
    {
        // Let go first: no call waits for one conversation holding another.
        drop(held.take());
        held = Some(apart.conversation(request.cli, id).await?);
    }
    if let (Some(account), Some(id)) = (account, session.resume.clone())
        && !account.holds(&id).map_err(Unheld::Failed)?
    {
        set_conversation_aside(&target.dir, request.cli, &id).map_err(Unheld::Failed)?;
        session = Session::replacing(&target.dir, request.cli, id);
        handle = None;
    }
    Ok((session, handle, held))
}

/// Read the reviewer's session of the step and hold its conversation, once
/// no older larch's call runs: the session as it is while held, and the
/// hold, none before a first call.
async fn hold_session(
    apart: &Apart,
    dir: &Path,
    request: &Request,
) -> Result<(Session, Option<Held>), Unheld> {
    apart.legacy(&request.clone, Some(request.cli)).await?;
    loop {
        let session = Session::of(dir, request).map_err(Unheld::Failed)?;
        let Some(id) = &session.held else {
            return Ok((session, None));
        };
        let held = apart.conversation(request.cli, id).await?;
        // The call waited for may have replaced or lost the session.
        let now = Session::of(dir, request).map_err(Unheld::Failed)?;
        if now.held == session.held {
            return Ok((now, Some(held)));
        }
    }
}

/// A call that ran: the call, its count, its total file, and its
/// record as started.
type Ran = (Called, Counted, Result<Option<String>, String>, Started);

/// Call the CLI, resuming `handle` from a Codex thread's baseline kept in `dir`
/// or `posted`, count its tokens and keep a Codex total. A count
/// whose total can't be kept is incomplete: the next call of the thread
/// counts those tokens.
///
/// # Errors
/// A start that cannot be recorded, a kept total that cannot be read, and a
/// request the transport refuses; no CLI ran.
async fn run_cli<F: Future<Output = ()>>(
    dir: &Path,
    request: &Request,
    setup: &CallSetup<'_>,
    staged: &Staged,
    (handle, posted): (Option<&VendorSessionHandle>, &[String]),
    stop: &mut Stop<F>,
) -> Result<Ran, String> {
    let mut totals = kept_totals(dir, request.cli)?;
    totals.extend_from_slice(posted);
    let (started, at) = start(dir, request, setup, staged)?;
    let mut called = call_cli(&totals, request, setup, staged, handle, stop)
        .await
        .inspect_err(|_| started.withdraw())?;
    // The record's start, which so tells the call by its row, its ended-call
    // file and a record that nothing replaced.
    called.start = at;
    // The id the CLI itself gave: a session file may be another run's by the
    // time the call ends.
    if let (Some(account), Some(id)) = (setup.account, &called.result.session_id)
        && let Err(why) = account.keep_conversation(id)
    {
        eprintln!("review-cli: {why}");
    }
    let mut counted = count(&totals, request, &called);
    let total = keep_total(dir, request, &counted);
    if total.is_err() {
        counted = Counted::unknown();
    }
    Ok((called, counted, total, started))
}

/// Call the CLI, resuming `handle` from its thread's baseline among
/// `totals`.
///
/// # Errors
/// A request the transport refuses before anything runs.
async fn call_cli<F: Future<Output = ()>>(
    totals: &[String],
    request: &Request,
    setup: &CallSetup<'_>,
    staged: &Staged,
    handle: Option<&VendorSessionHandle>,
    stop: &mut Stop<F>,
) -> Result<Called, String> {
    let codex_baseline = match handle {
        Some(handle) if request.cli == Cli::Codex => thread_baseline(totals, handle.session_id()),
        _ => PanelUsage::default(),
    };
    let call_with = CallWith {
        session: handle,
        codex_baseline,
    };
    call(request, setup, staged, &call_with, stop).await
}

/// Write the call down as started, by its assignment and the row it leaves if
/// nothing more is ever known of it: the record, and the call's start in it.
///
/// # Errors
/// The record could not be written: no CLI may start.
fn start(
    dir: &Path,
    request: &Request,
    setup: &CallSetup<'_>,
    staged: &Staged,
) -> Result<(Started, String), String> {
    let billing = request.cli.billing(setup.codex_route);
    let now = utc_now();
    let counted = Counted::unknown();
    let row = usage_row(request, &counted, (0, &now, &now), LOST, billing);
    // The row names the CLI that runs, not whom a substitute checks for.
    let whose = request
        .for_cli
        .map_or_default(|cli| format!(" for {}", cli.as_str()));
    let digest = staged.assignment.get(..12).unwrap_or(&staged.assignment);
    Started::begin(dir, &row, &format!("assignment {digest}{whose}"))
        .map(|started| (started, now))
        .map_err(|why| format!("the call's start could not be recorded, so no CLI ran: {why}"))
}

/// What a call's resume takes: the session and a Codex thread's baseline.
struct CallWith<'a> {
    session: Option<&'a VendorSessionHandle>,
    codex_baseline: PanelUsage,
}

/// The Codex totals the step directory holds as a call starts: what the
/// call is counted from, whatever another call keeps meanwhile (#9783).
///
/// # Errors
/// Names one, or the directory, that cannot be read: no CLI is called on an
/// unknown baseline.
fn kept_totals(dir: &Path, cli: Cli) -> Result<Vec<String>, String> {
    if cli != Cli::Codex {
        return Ok(Vec::new());
    }
    all_file_names(dir)
        .map_err(|error| format!("{}: {error}", dir.display()))?
        .into_iter()
        .filter(|name| rounds::is_codex_total(name))
        .map(|name| read_file(&dir.join(name)))
        .collect()
}

/// A Codex thread's highest total among `totals`, field by field.
fn thread_baseline(totals: &[String], thread: &str) -> PanelUsage {
    baseline(thread, totals.iter().map(String::as_str))
}

/// What a call counts: its own tokens, and for a Codex call that took a
/// turn its thread and the thread's running total.
struct Counted {
    usage: PanelUsage,
    /// Whether that is all the call spent.
    whole: bool,
    total: Option<(String, PanelUsage)>,
}

impl Counted {
    /// Nothing reliable of the call's charge.
    fn unknown() -> Self {
        Self {
            usage: PanelUsage::default(),
            whole: false,
            total: None,
        }
    }
}

/// Count the call's own tokens. A resumed Codex thread's running total less
/// the highest total kept, as the call started, for the thread it reported
/// (the one it resumed when it reported none, or a malformed one) is its
/// own. A Codex count that is short, or a total below the thread's baseline,
/// charges nothing known and is no baseline, so a later whole total of the
/// thread counts those tokens once (#9794).
fn count(totals: &[String], request: &Request, called: &Called) -> Counted {
    let result = &called.result;
    if request.cli == Cli::Codex {
        // A total of zero too may be below the baseline.
        let resumed = result.codex_total.zip(result.codex_thread.as_deref());
        let fell = resumed
            .is_some_and(|(total, thread)| total.fell_below(&thread_baseline(totals, thread)));
        if fell || !result.usage_whole {
            return Counted::unknown();
        }
    }
    let total = result.codex_total.unwrap_or(result.usage);
    let thread = result
        .codex_thread
        .clone()
        .filter(|_| request.cli == Cli::Codex && !total.is_zero());
    let Some(thread) = thread else {
        return Counted {
            usage: result.usage,
            whole: result.usage_whole,
            total: None,
        };
    };
    let usage = if result.codex_total.is_some() {
        total.less_baseline(&thread_baseline(totals, &thread))
    } else {
        total
    };
    Counted {
        usage,
        whole: true,
        total: Some((thread, total)),
    }
}

/// Keep a Codex call's thread total in its own file of the step directory,
/// linked into place whole: the name of the file, or none.
///
/// # Errors
/// A total that cannot be written: the tokens of a row whose total isn't kept
/// would be counted again at the next resume.
fn keep_total(dir: &Path, request: &Request, counted: &Counted) -> Result<Option<String>, String> {
    let Some((thread, total)) = &counted.total else {
        return Ok(None);
    };
    let line = total_line(thread, total);
    let name = total_file_name(
        request.role,
        &request.round_text,
        request.attempt,
        request.for_cli,
        &line,
    );
    let path = dir.join(&name);
    let text = format!("{line}\n");
    let unwritten = |why: &str| format!("the Codex total {name} could not be written: {why}");
    // A file of the name holds this very line: its name is the line's digest.
    if !locks::create(&path, &text).map_err(|why| unwritten(&why))?
        && !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file())
    {
        return Err(unwritten(&format!("{} is no regular file", path.display())));
    }
    Ok(Some(name))
}

/// A call that ran: the session it ran in, its result, what it counted,
/// and its total file.
struct Ended<'a> {
    session: &'a Session,
    called: &'a Called,
    counted: Counted,
    total: Option<String>,
    started: Started,
    account: Option<&'a EpicAccount>,
}

/// The owner votes first (#9186): a vote's call is refused while the step
/// directory holds no `vote-<n>-<k>-owner.md` regular file, so the owner's
/// ballot never follows a reviewer's.
///
/// # Errors
/// Names the owner's vote file a discussion call is missing.
fn owner_voted(dir: &Path, request: &Request) -> Result<(), String> {
    if request.role != Role::Discuss {
        return Ok(());
    }
    let owner = format!("vote-{}-owner.md", request.round_text);
    if fs::symlink_metadata(dir.join(&owner)).is_ok_and(|meta| meta.file_type().is_file()) {
        Ok(())
    } else {
        Err(format!(
            "the owner votes first: {owner} is not in the step directory"
        ))
    }
}

/// The last round after `round` that was reserved or written in `dir`.
fn later_round(dir: &Path, round: u32) -> Option<u32> {
    let names = file_names(dir);
    rounds::later_round(names.iter().map(String::as_str), round)
}

/// Refuse a call of `role` in a `round` that a later one has passed (#10115):
/// its answer, `file`, would be written nowhere, so no CLI is paid for it.
///
/// # Errors
/// Names the later round and the way on.
fn not_passed(dir: &Path, (role, round): (Role, u32), file: &str) -> Result<(), String> {
    let Some(later) = later_round(dir, round) else {
        return Ok(());
    };
    let way_on = match role {
        Role::Check => {
            "reserve the check a round of its own (`round-review`, or `round` for `checks after`), fill its briefs again with `brief` and run it as that round".to_owned()
        }
        Role::Discuss => format!(
            "write {file} yourself with `none: <why>`, as for a reviewer that failed its retry, post it and run `settle`"
        ),
        Role::Review | Role::Sort => {
            "take a further review's round with `round-review`, fill each reviewer's brief for it with `brief` and review there".to_owned()
        }
    };
    Err(format!(
        "round {round} was passed by round {later}, so {file} could not be written and no CLI is started: {way_on}"
    ))
}

/// The calling reviewer's session in the step (#9181): its file, the id a
/// call resumes, the lost id a new session replaces, and the id the file
/// held before any adopt, an unrecorded answer's writer.
#[derive(Clone)]
struct Session {
    file: String,
    resume: Option<String>,
    replaces: Option<String>,
    held: Option<String>,
}

impl Session {
    /// The CLI's last session file, resumed; a new one past it on attempt 2
    /// after its session was lost; `session-<cli>.md` on a first call.
    ///
    /// # Errors
    /// Refuses a session file that holds no valid id, or one the CLI's
    /// transport cannot resume.
    fn of(dir: &Path, request: &Request) -> Result<Self, String> {
        let cli = request.cli.as_str();
        let names = file_names(dir);
        let Some(file) = panel_sessions::last_session_file(cli, names.iter().map(String::as_str))
        else {
            return Ok(Self {
                file: panel_sessions::session_file(cli, 0),
                resume: None,
                replaces: None,
                held: None,
            });
        };
        let text = read_evidence(&dir.join(&file))?.ok_or_else(|| format!("no {file}"))?;
        let id = panel_sessions::session_id(&file, &text)?;
        if held_by_another(dir, cli, &id) {
            return Ok(Self::replacing(dir, request.cli, id));
        }
        let lost = fs::read_to_string(dir.join(panel_sessions::lost_file(cli)))
            .ok()
            .map(|text| text.trim().to_owned());
        if request.attempt == 2 && lost.as_deref() == Some(id.as_str()) {
            return Ok(Self::replacing(dir, request.cli, id));
        }
        vendor_handle(request.cli, &file, &id)?;
        Ok(Self {
            file,
            resume: Some(id.clone()),
            replaces: None,
            held: Some(id),
        })
    }

    /// The session of `cli` in the next file, in place of `old`, which is lost
    /// or on no PR.
    fn replacing(dir: &Path, cli: Cli, old: String) -> Self {
        let names = file_names(dir);
        let names = names.iter().map(String::as_str);
        Self {
            file: panel_sessions::next_session_file(cli.as_str(), names),
            resume: None,
            replaces: Some(old.clone()),
            held: Some(old),
        }
    }

    /// Whether the step directory, read again as `now`, still has the session
    /// this call goes on with, or the carried one it replaces.
    fn stands(&self, now: &Self) -> bool {
        (&now.file, &now.resume) == (&self.file, &self.resume)
            || self.replaces.is_some() && now.resume == self.replaces
    }

    /// The transport's handle of the session resumed.
    fn handle(&self, cli: Cli) -> Result<Option<VendorSessionHandle>, String> {
        self.resume
            .as_deref()
            .map(|id| vendor_handle(cli, &self.file, id))
            .transpose()
    }

    /// Before a resumed call given `--post` calls the CLI: read the PR's
    /// session; post the local one where the PR has none and read it back,
    /// or adopt the PR's. A carried copy the PR has no comment of is not
    /// posted, and a new session takes its place, unless its post is unknown or
    /// it wrote a carried answer that is owed: then its post is settled. The
    /// transport's handle of the session the call resumes, if any.
    ///
    /// # Errors
    /// The comments unread, the session not posted or not read back, or
    /// the PR's an id the transport cannot resume, never written over the
    /// local file: nothing resumed, no CLI called.
    async fn confirm(
        &mut self,
        forge: &dyn RunForge,
        request: &Request,
        target: &Target,
        lines: &mut Vec<String>,
    ) -> Result<Option<VendorSessionHandle>, String> {
        let (Some(local), Some(pr)) = (self.resume.clone(), &request.post) else {
            return self.handle(request.cli);
        };
        let there = counting(forge, &request.step, pr, &self.file)
            .await
            .map_err(|why| format!("the PR's comments could not be read: {why}"))?;
        let there = there
            .map(|text| panel_sessions::session_id(&self.file, &text))
            .transpose()?;
        let id = match panel_sessions::session_choice(&local, there.as_deref()) {
            SessionChoice::Post
                if is_carried(&target.dir, &self.file)?
                    && !target.carries_owed()
                    && !posting::is_unknown(&target.dir, &self.file)? =>
            {
                *self = Self::replacing(&target.dir, request.cli, local);
                return Ok(None);
            }
            // The read-back adopts another run's session posted meanwhile.
            SessionChoice::Post => target
                .post_session(forge, request, pr, &self.file, lines)
                .await
                .map_err(|why| match why {
                    Unconfirmed::Not(why) => format!("{} {why}", self.file),
                    Unconfirmed::Refused(why) => why,
                })?,
            SessionChoice::Resume => local,
            SessionChoice::Adopt(id) => {
                vendor_handle(request.cli, &format!("the PR's {}", self.file), &id)?;
                write_atomic(&target.dir.join(&self.file), &format!("{id}\n"))?;
                lines.push(format!("adopted {}", self.file));
                id
            }
        };
        self.resume = Some(id);
        self.handle(request.cli)
    }
}

/// The transport's handle of `id`, the session `file` of `cli` holds;
/// `file` may name the PR's comment of it.
///
/// # Errors
/// Refuses an id the transport cannot resume, such as a Codex or Claude id
/// that is no UUID.
pub fn vendor_handle(cli: Cli, file: &str, id: &str) -> Result<VendorSessionHandle, String> {
    let vendor = match cli {
        Cli::Codex => "codex",
        Cli::Cursor => "cursor",
        Cli::Sonnet | Cli::Opus | Cli::Fable => "claude",
    };
    VendorSessionHandle::create(vendor, id)
        .map_err(|error| format!("{file} holds `{id}`, no {vendor} session: {error}"))
}

/// The reviewer's file of the call in the step directory.
struct Target {
    /// Where the call's files go; `None` for a work outside steps.
    to: Option<Destination>,
    dir: PathBuf,
    file: String,
    /// The round lock's wait.
    seconds: f64,
}

/// What the call's write did.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Written {
    Wrote,
    /// Another call's file was there first.
    Kept,
    /// A later round was reserved: nothing written.
    Late,
}

impl Written {
    const fn word(self) -> &'static str {
        match self {
            Self::Wrote => "wrote",
            Self::Kept => "kept",
            Self::Late => "late",
        }
    }

    /// The call's usage status.
    const fn status(self) -> &'static str {
        match self {
            Self::Wrote => "ok",
            Self::Kept => "kept",
            Self::Late => "late",
        }
    }
}

impl Target {
    fn path(&self) -> PathBuf {
        self.dir.join(&self.file)
    }

    fn is_there(&self) -> bool {
        fs::symlink_metadata(self.path()).is_ok_and(|meta| meta.file_type().is_file())
    }

    /// Whether the answer is a carried copy whose own run was to post it
    /// (#9525): it is posted, and not set aside for another paid call.
    fn carries_owed(&self) -> bool {
        self.is_there()
            && is_carried(&self.dir, &self.file).unwrap_or(false)
            && posting::owed(&self.dir, &self.file).is_ok_and(|owed| owed.is_some())
    }

    /// Before the forge is read for an answer that is there and that the call
    /// posts, save that its post is owed. A carried copy is owed only when its
    /// own run saved so: then its writer record is put back.
    fn save_owed(&self, request: &Request) -> Result<(), String> {
        if request.post.is_none() || self.to.is_none() || !self.is_there() {
            return Ok(());
        }
        let owed = posting::owed(&self.dir, &self.file)?;
        if is_carried(&self.dir, &self.file)? {
            return match owed.as_deref().and_then(Writer::parse) {
                Some(writer) if self.writer().is_none() => self.link_writer(&writer.text()),
                _ => Ok(()),
            };
        }
        if owed.is_some() {
            return Ok(());
        }
        posting::owe(&self.dir, &self.file, self.writer().as_ref())
    }

    /// The text of the step's `file` for its post, that of a carried copy too
    /// while the answer is owed.
    fn read(&self, to: &Destination, file: &str) -> Result<String, String> {
        to.read_for(file, self.carries_owed())
    }

    fn no_regular_file(&self) -> String {
        format!(
            "the file could not be written: {} is no regular file",
            self.path().display()
        )
    }

    /// Under the round lock: nothing when a later round was reserved, else
    /// link `text` into place, never through what is at the path, and with
    /// `--post` save first that its post is owed. The lock is released on
    /// return.
    fn write(
        &self,
        request: &Request,
        session: &Session,
        writer: &Writer,
        text: Result<String, String>,
    ) -> Result<Written, String> {
        let _lock = RoundLock::take(
            &self.dir,
            &format!("review-cli {}", self.file),
            self.seconds,
        )
        .map_err(|_| format!("the step's round lock was not taken in {}s", self.seconds))?;
        if later_round(&self.dir, request.round).is_some() {
            return Ok(Written::Late);
        }
        let path = self.path();
        if fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_file()) {
            return Ok(Written::Kept);
        }
        if session.resume.is_none() {
            self.link_session(&session.file, &writer.session)?;
        }
        let text = text?;
        // Where it can't be saved that the post is owed, the writer record says
        // it: with neither written no answer is linked.
        let unsaved =
            request.post.is_some() && posting::owe(&self.dir, &self.file, Some(writer)).is_err();
        self.link_writer(&if unsaved {
            writer.owing_text()
        } else {
            writer.text()
        })?;
        make_own(&self.dir, &self.file)?;
        match locks::link_whole(&path, &text)
            .map_err(|why| format!("the file could not be written: {why}"))?
        {
            Ok(()) => Ok(Written::Wrote),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                match fs::symlink_metadata(&path) {
                    Ok(meta) if meta.file_type().is_file() => Ok(Written::Kept),
                    _ => Err(self.no_regular_file()),
                }
            }
            Err(error) => Err(format!(
                "the file could not be written: {}: {error}",
                path.display()
            )),
        }
    }

    /// Link a first call's session file into place; of two first calls the
    /// first to link wins, and the second fails so its retry resumes it.
    fn link_session(&self, file: &str, id: &str) -> Result<(), String> {
        let path = self.dir.join(file);
        make_own(&self.dir, file)?;
        match locks::link_whole(&path, &format!("{id}\n"))? {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let there = fs::read_to_string(&path).unwrap_or_default();
                if panel_sessions::session_id(file, &there).is_ok_and(|there| there == id) {
                    Ok(())
                } else {
                    Err(format!(
                        "{file} holds another call's session; the retry resumes it"
                    ))
                }
            }
            Err(error) => Err(format!("{}: {error}", path.display())),
        }
    }

    /// Link the answer's writer record `text` into place, never through what is
    /// at its path.
    fn link_writer(&self, text: &str) -> Result<(), String> {
        let name = panel_sessions::writer_file(&self.file);
        let path = self.dir.join(&name);
        let unwritten =
            |why: String| format!("the writer record {name} could not be written: {why}");
        if fs::symlink_metadata(&path).is_ok() {
            fs::remove_file(&path).map_err(|error| unwritten(error.to_string()))?;
        }
        locks::link_whole(&path, text)
            .map_err(unwritten)?
            .map_err(|error| unwritten(error.to_string()))
    }

    /// Post the session file, then the file, on `--post` and read each
    /// back; nothing without it. The file is not posted while its session
    /// is on no comment of the PR, and an answer the PR has not yet is
    /// posted only as the work of the PR's session, else set aside. Until one
    /// or the other is done, the answer's post is owed.
    async fn post(
        &self,
        forge: &dyn RunForge,
        request: &Request,
        session: &Session,
        lines: &mut Vec<String>,
    ) -> Posted {
        let mut posted = match self.save_owed(request) {
            Ok(()) => self.post_owed(forge, request, session, lines).await,
            Err(why) => {
                lines.push(format!("unposted {} {why}", self.file));
                return Posted::Unconfirmed;
            }
        };
        if matches!(posted, Posted::Done)
            && request.post.is_some()
            && let Err(why) = posting::paid(&self.dir, &self.file)
        {
            lines.push(format!("unposted {} {why}", self.file));
            posted = Posted::Unconfirmed;
        }
        posted
    }

    async fn post_owed(
        &self,
        forge: &dyn RunForge,
        request: &Request,
        session: &Session,
        lines: &mut Vec<String>,
    ) -> Posted {
        let (Some(pr), Some(to)) = (&request.post, &self.to) else {
            return Posted::Done;
        };
        let recovered = match self.recover_session(forge, request, pr).await {
            Ok(recovered) => recovered,
            Err(why) => {
                lines.push(format!("unposted {} {why}", self.file));
                return Posted::Unconfirmed;
            }
        };
        let mut session = session.clone();
        if let Some(file) = recovered {
            session.file = file;
        }
        let file = &session.file;
        let pr_session = if fs::symlink_metadata(self.dir.join(file)).is_ok() {
            match self.post_session(forge, request, pr, file, lines).await {
                Ok(id) => Some(id),
                Err(Unconfirmed::Not(why)) => {
                    lines.push(format!("unposted {} its session {file} {why}", self.file));
                    return Posted::Unconfirmed;
                }
                Err(Unconfirmed::Refused(why)) => return Posted::Failed(why),
            }
        } else {
            None
        };
        match counting(forge, &request.step, pr, &self.file).await {
            Err(why) => {
                lines.push(format!(
                    "unposted {} the PR's comments could not be read: {why}",
                    self.file
                ));
                return Posted::Unconfirmed;
            }
            Ok(Some(_)) => {
                let posted = post_and_adopt(forge, to, &self.file, self.seconds).await;
                return self.extend_adopted(lines, posted);
            }
            Ok(None) => {}
        }
        // Sent before, by a predecessor even: settled, not set aside for
        // another paid call.
        match posting::is_unknown(&self.dir, &self.file) {
            Ok(false) => {}
            Ok(true) => {
                let posted = post_and_adopt(forge, to, &self.file, self.seconds).await;
                return self.extend_adopted(lines, posted);
            }
            Err(why) => {
                lines.push(format!("unposted {} {why}", self.file));
                return Posted::Unconfirmed;
            }
        }
        let local = match self
            .settle(forge, request, (pr, to), &session, pr_session, lines)
            .await
        {
            Ok(local) => local,
            Err(posted) => return posted,
        };
        let posted = post_text_and_adopt(forge, to, &self.file, &local, self.seconds).await;
        self.extend_adopted(lines, posted)
    }

    /// Whether the file is a vote's failed-party marker, no session's work.
    fn is_marker(&self, request: &Request) -> bool {
        request.role == Role::Discuss
            && read_evidence(&self.path())
                .is_ok_and(|text| text.is_some_and(|text| rounds::is_marker_vote(&text)))
    }

    /// The session of a carried answer that is owed (#9525), checked each time
    /// against the last one of its reviewer on the PR, or here when the PR has
    /// none later. The writer record's is put in its place where no file here
    /// holds it. The name of its file when it is the call's own.
    ///
    /// # Errors
    /// No record names the session, the one that counts is another, or the PR
    /// has none of a substitute's: the answer is not posted as the work of no
    /// session, nor set aside for another paid call. One that is on the PR, or
    /// was sent there, is settled as it is.
    async fn recover_session(
        &self,
        forge: &dyn RunForge,
        request: &Request,
        pr: &str,
    ) -> Result<Option<String>, String> {
        if !self.carries_owed() || self.is_marker(request) {
            return Ok(None);
        }
        let own = request.cli.as_str();
        let names = file_names(&self.dir);
        let names = || names.iter().map(String::as_str);
        let Some(writer) = self.writer() else {
            return panel_sessions::last_session_file(own, names())
                .map(|_| None)
                .ok_or_else(|| "nothing here names its session".to_owned());
        };
        let cli = writer.cli.as_str();
        let files = round_files::counting_files(forge, &request.step, pr)
            .await
            .map_err(|why| format!("the PR's comments could not be read: {why}"))?;
        let all = names().chain(files.keys().map(String::as_str));
        let file = panel_sessions::last_session_file(cli, all)
            .unwrap_or_else(|| panel_sessions::session_file(cli, 0));
        let is_writers = |text: &String| {
            panel_sessions::session_id(&file, text).is_ok_and(|id| id == writer.session)
        };
        let there = files.get(&file);
        let here = read_evidence(&self.dir.join(&file))?;
        let confirmed = there.or(here.as_ref()).map_or(cli == own, is_writers)
            && (cli == own || there.is_some());
        if !confirmed {
            if files.contains_key(&self.file) || posting::is_unknown(&self.dir, &self.file)? {
                return Ok(None);
            }
            let session = &writer.session;
            return Err(format!(
                "the PR's session of {cli} is not {session}, its writer"
            ));
        }
        match (&here, there) {
            (None, _) => self.link_session(&file, &writer.session)?,
            (Some(here), Some(there)) if !is_writers(here) => {
                round_files::write_verified(&self.dir, &file, there)?;
            }
            _ => {}
        }
        Ok((cli == own).then_some(file))
    }

    /// Post a session file and read it back: the id the PR holds, else
    /// why it is not the PR's, [`SESSION_UNPOSTED`] when the post did not
    /// go through and [`SESSION_UNREAD`] when it did. The PR's id is
    /// checked before it is adopted over the file.
    async fn post_session(
        &self,
        forge: &dyn RunForge,
        request: &Request,
        pr: &str,
        file: &str,
        lines: &mut Vec<String>,
    ) -> Result<String, Unconfirmed> {
        let Some(to) = &self.to else {
            return Err(Unconfirmed::Not(SESSION_UNPOSTED));
        };
        let local = match to.local(file) {
            Ok(local) => local,
            Err(why) => {
                lines.push(format!("unposted {file} {why}"));
                return Err(Unconfirmed::Not(SESSION_UNPOSTED));
            }
        };
        let post = self.read(to, file);
        let (posted, chosen) = post_text(forge, to, file, post.as_deref()).await;
        let went = posted.starts_with("posted ");
        lines.push(posted);
        if let Ok(Some(text)) = &chosen {
            let there = format!("the PR's {file}");
            let id = panel_sessions::session_id(&there, text).map_err(Unconfirmed::Refused)?;
            vendor_handle(request.cli, &there, &id).map_err(Unconfirmed::Refused)?;
        }
        let read_back = adopt_text(&self.dir, pr, file, &local, chosen, self.seconds);
        let confirmed = read_back.starts_with("same ") || read_back.starts_with("adopted ");
        lines.push(read_back);
        if !confirmed {
            return Err(Unconfirmed::Not(if went {
                SESSION_UNREAD
            } else {
                SESSION_UNPOSTED
            }));
        }
        fs::read_to_string(self.dir.join(file))
            .ok()
            .and_then(|text| panel_sessions::session_id(file, &text).ok())
            .ok_or(Unconfirmed::Not(SESSION_UNREAD))
    }

    /// The post's lines; an answer adopted from the PR loses its writer
    /// record: it is the PR's session's. Only one read back is confirmed.
    fn extend_adopted(&self, lines: &mut Vec<String>, posted: Vec<String>) -> Posted {
        if posted
            .last()
            .is_some_and(|line| *line == format!("adopted {}", self.file))
        {
            let _ = fs::remove_file(self.dir.join(panel_sessions::writer_file(&self.file)));
        }
        let confirmed = posted
            .last()
            .is_some_and(|line| !line.starts_with("un") && posted[0].starts_with("posted "));
        lines.extend(posted);
        if confirmed {
            Posted::Done
        } else {
            Posted::Unconfirmed
        }
    }

    /// The answer's writer record, `None` for none or one in no valid form.
    fn writer(&self) -> Option<Writer> {
        fs::read_to_string(self.dir.join(panel_sessions::writer_file(&self.file)))
            .ok()
            .and_then(|text| Writer::parse(&text))
    }

    /// Under the round lock, read the answer and its writer record, and
    /// post it or set it aside: the text to post, or how the post ended. The
    /// PR has no comment of it, so a carried copy that is not owed is set
    /// aside: nothing will verify it.
    async fn settle(
        &self,
        forge: &dyn RunForge,
        request: &Request,
        (pr, to): (&str, &Destination),
        session: &Session,
        mut pr_session: Option<String>,
        lines: &mut Vec<String>,
    ) -> Result<String, Posted> {
        let reviewer = request.reviewer().as_str();
        for _ in 0..3 {
            // A substitute's session that wrote the reviewer's answer is
            // confirmed against the PR first, outside the lock.
            let seen = self.writer();
            let substitute = match (&seen, request.for_cli) {
                (Some(writer), None) if writer.cli != reviewer => {
                    match self
                        .substitute_session(forge, &request.step, pr, &writer.cli)
                        .await
                    {
                        Ok(id) => id,
                        Err(why) => return Err(Posted::Failed(why)),
                    }
                }
                _ => None,
            };
            let lock = RoundLock::take(
                &self.dir,
                &format!("review-cli {}", self.file),
                self.seconds,
            )
            .map_err(|_| {
                Posted::Failed(format!(
                    "the step's round lock was not taken in {}s",
                    self.seconds
                ))
            })?;
            // A recorded failure is no session's work: none is set aside for a
            // ballot, and a carried one is refused its post below.
            if self.is_marker(request) {
                return self.checked(to, lines);
            }
            if is_carried(&self.dir, &self.file).unwrap_or(false) && !self.carries_owed() {
                let writer = self.writer().map(|writer| writer.session);
                let new_name = panel_sessions::set_aside_name(&self.file, writer.as_deref());
                let line = format!(
                    "set aside {} as {new_name}: it is a carried copy, and no comment of the PR has it",
                    self.file
                );
                return Err(self.set_aside(&new_name, line));
            }
            if request.for_cli.is_some() {
                // A twin's session linked meanwhile is confirmed against the
                // PR before anything is set aside.
                let now = fs::read_to_string(self.dir.join(&session.file))
                    .ok()
                    .and_then(|text| panel_sessions::session_id(&session.file, &text).ok());
                if now.is_some() && now != pr_session {
                    drop(lock);
                    match self
                        .post_session(forge, request, pr, &session.file, lines)
                        .await
                    {
                        Ok(id) => pr_session = Some(id),
                        Err(Unconfirmed::Not(why)) => {
                            lines.push(format!(
                                "unposted {} its session {} {why}",
                                self.file, session.file
                            ));
                            return Err(Posted::Unconfirmed);
                        }
                        Err(Unconfirmed::Refused(why)) => return Err(Posted::Failed(why)),
                    }
                    continue;
                }
            }
            let writer = self.writer();
            if writer != seen {
                continue;
            }
            let by = writer
                .as_ref()
                .map(|writer| writer.session.clone())
                .or_else(|| session.resume.clone());
            return match self.disposition(
                request,
                session,
                writer,
                pr_session.as_deref(),
                substitute.as_deref(),
            ) {
                None | Some(Disposition::Post) => self
                    .checked(to, lines)
                    .and_then(|text| self.postable(text, by.as_deref(), lines)),
                Some(Disposition::SetAside { new_name, line }) => {
                    Err(self.set_aside(&new_name, line))
                }
            };
        }
        lines.push(format!(
            "unposted {} its writer record changed while it was read",
            self.file
        ));
        Err(Posted::Unconfirmed)
    }

    /// The answer's text, checked for its post; else the line that says why
    /// it is not posted, and it stays.
    fn checked(&self, to: &Destination, lines: &mut Vec<String>) -> Result<String, Posted> {
        self.read(to, &self.file).map_err(|why| {
            lines.push(format!("unposted {} {why}", self.file));
            Posted::Unconfirmed
        })
    }

    /// `text`, the answer's, unless it has a private key's BEGIN mark: then the
    /// answer, which an older larch kept, is set aside under the name of the
    /// `session` that wrote it, so that nothing is owed and its reviewer is
    /// asked again (#10119). One that can't be set aside holds the round.
    fn postable(
        &self,
        text: String,
        session: Option<&str>,
        lines: &mut Vec<String>,
    ) -> Result<String, Posted> {
        let Some(line) = private_key_line(&text) else {
            return Ok(text);
        };
        let new_name = panel_sessions::set_aside_name(&self.file, session);
        let mark = panel_answer::key_mark(line);
        let line = format!("set aside {} as {new_name}: its {mark}", self.file);
        Err(match self.set_aside(&new_name, line) {
            Posted::Failed(why) => {
                lines.push(format!("unposted {} {why}", self.file));
                Posted::Unconfirmed
            }
            ended => ended,
        })
    }

    /// Whether the answer is posted or set aside: `None` where it has no
    /// session to be posted as, posted as before. An own call's answer with
    /// no record is the session's the file held before any adopt. While the
    /// session that replaces that one is not there yet, the answer is no PR
    /// session's work.
    fn disposition(
        &self,
        request: &Request,
        session: &Session,
        writer: Option<Writer>,
        pr_session: Option<&str>,
        substitute: Option<&str>,
    ) -> Option<Disposition> {
        let reviewer = request.reviewer().as_str();
        if request.for_cli.is_some() {
            return Some(panel_sessions::substitute_disposition(
                &self.file,
                request.cli.as_str(),
                reviewer,
                writer.as_ref(),
                pr_session,
            ));
        }
        let writer = writer.or_else(|| {
            session
                .held
                .as_deref()
                .map(|held| Writer::new(reviewer, held))
        })?;
        if writer.cli != reviewer {
            return Some(panel_sessions::own_disposition(
                &self.file,
                reviewer,
                &writer,
                pr_session.unwrap_or("none yet"),
                |_| substitute.map(str::to_owned),
            ));
        }
        pr_session
            .or_else(|| session.replaces.as_ref().map(|_| "none yet"))
            .map(|pr| panel_sessions::own_disposition(&self.file, reviewer, &writer, pr, |_| None))
    }

    /// Rename the answer `new_name` under the round lock, its writer record
    /// removed.
    fn set_aside(&self, new_name: &str, line: String) -> Posted {
        match fs::rename(self.path(), self.dir.join(new_name)) {
            Ok(()) => {
                // Listed as a carried copy, it is still owed: only that lets
                // the round go on without it.
                if make_own(&self.dir, &self.file).is_ok() {
                    let _ = fs::remove_file(self.dir.join(panel_sessions::writer_file(&self.file)));
                    // Left there, it says nothing of the next answer, whose
                    // write saves its own.
                    let _ = posting::paid(&self.dir, &self.file);
                }
                Posted::SetAside(line)
            }
            Err(error) => Posted::Failed(format!(
                "{} could not be set aside as {new_name}: {error}",
                self.file
            )),
        }
    }

    /// The session of `cli`, a substitute, that its last session file holds
    /// and the PR's comment of that file names; `None` where they differ or
    /// there is none.
    ///
    /// # Errors
    /// The PR's comments unread.
    async fn substitute_session(
        &self,
        forge: &dyn RunForge,
        step: &str,
        pr: &str,
        cli: &str,
    ) -> Result<Option<String>, String> {
        let names = file_names(&self.dir);
        let Some(file) = panel_sessions::last_session_file(cli, names.iter().map(String::as_str))
        else {
            return Ok(None);
        };
        let local = fs::read_to_string(self.dir.join(&file))
            .ok()
            .and_then(|text| panel_sessions::session_id(&file, &text).ok());
        let there = counting(forge, step, pr, &file)
            .await
            .map_err(|why| format!("the PR's comments could not be read: {why}"))?;
        Ok(there
            .and_then(|text| panel_sessions::session_id(&file, &text).ok())
            .filter(|id| local.as_ref() == Some(id)))
    }
}

/// How a post ended.
enum Posted {
    /// Posted, or adopted.
    Done,
    /// Not known to be on the PR, as its lines say: the answer is kept, and
    /// the same call again posts it with no CLI.
    Unconfirmed,
    /// The answer was set aside, as this line says.
    SetAside(String),
    /// Nothing set aside or posted: the call fails, exit 2.
    Failed(String),
}

/// How a call ended: its file written, kept or late, with the session id
/// the CLI reported, failed, or stopped while its CLI ran.
enum End {
    Written(Written, String),
    Failed(String),
    /// Its account's login failed: an infrastructure stop.
    SignedOut(String),
    Stopped,
}

/// Check the answer, write the reviewer's file, record how the call ended and
/// its usage row, post the Codex total, then, unless a stop arrived, post the
/// file. A stop that arrives during a post ends the call stopped once the post
/// is done.
async fn answer<F: Future<Output = ()>>(
    forge: &dyn RunForge,
    request: &Request,
    staged: &Staged,
    target: &Target,
    ended: &Ended<'_>,
    stop: &mut Stop<F>,
    mut lines: Vec<String>,
) -> Verb {
    let called = ended.called;
    let session = ended.session;
    lines.push(format!("staged {}", staged.stage_dir.display()));
    let result = &called.result;
    let mut refused = false;
    let end = end_of(request, ended, target, &mut lines, |id| {
        let writer = Writer::new(request.cli.as_str(), id);
        let answer = &result.answer;
        write_answer(
            request,
            staged,
            target,
            session,
            &writer,
            answer,
            &mut refused,
        )
    });
    let status = end.status(staged);
    lines.extend(super::debugging::from_reviewer(
        &target.dir,
        &request.reporter(),
        &result.answer,
    ));
    // Before the usage row, which takes the place of the call's `lost` one: a
    // saved answer of a process that is then gone is known by the one or the
    // other (#10100).
    let ended_call = staged
        .inputs
        .as_ref()
        .filter(|_| request.role != Role::Discuss)
        .map(|inputs| {
            let (file, text) = inputs::ended_call(
                inputs,
                (request.round, request.reviewer().as_str()),
                (request.cli.as_str(), request.attempt),
                (&called.start, &called.end),
                status,
            );
            let kept = round_files::write_durable(&target.dir, &file, text.as_bytes(), None);
            (file, text, kept)
        });
    lines.extend(unrecorded(&target.dir, request, ended, status));
    // A stop that arrived since the CLI ended is taken here, after the row;
    // one that arrives during a post is taken once the post is done.
    let mut stopped = matches!(end, End::Stopped) || stop.arrived().await;
    if let (Some(file), Some(_), Some(to)) = (&ended.total, &request.post, &target.to) {
        lines.push(post_codex_total(forge, to, file).await);
        stopped = stopped || stop.arrived().await;
    }
    if let Some((file, text, kept)) = ended_call {
        if let Err(why) = kept {
            lines.push(format!("unrecorded {file} {why}"));
        } else if let (false, Some(to)) = (stopped, &target.to) {
            let addition = (file.as_str(), text.as_str());
            let unposted = round_inputs::post_addition(forge, to, addition);
            lines.extend(unposted.await);
            stopped = stop.arrived().await;
        }
    }
    let mut posted = Posted::Done;
    if let End::Written(written, id) = &end
        && *written != Written::Late
    {
        let session = Session {
            file: session.file.clone(),
            resume: Some(id.clone()),
            replaces: session.replaces.clone(),
            held: session.held.clone(),
        };
        note_replaced(request, target, &session, id, &mut lines);
        if !stopped {
            posted = target.post(forge, request, &session, &mut lines).await;
            stopped = stop.arrived().await;
        }
    }
    if end.settles_fault(stopped, refused) {
        apart::forget_fault(staged, target, request, session.resume.as_deref());
    }
    Ok(end.outcome(stopped, posted, &target.file, lines))
}

/// How an answered call ended: its file written, kept or late by `write`
/// with the session id the CLI reported, or failed; any other outcome as
/// the transport classed it, a lost session marked. Pushes the `answered`
/// line.
fn end_of(
    request: &Request,
    ended: &Ended<'_>,
    target: &Target,
    lines: &mut Vec<String>,
    write: impl FnOnce(&str) -> Result<Written, String>,
) -> End {
    let called = ended.called;
    let result = &called.result;
    match &result.outcome {
        CallOutcome::Answered => {
            lines.push(format!(
                "answered {} {}",
                request.cli.as_str(),
                result.session_id.as_deref().unwrap_or("-")
            ));
            let id = result
                .session_id
                .as_deref()
                .filter(|id| panel_sessions::is_session_id(id));
            let written = match (&called.unwritten, id) {
                (Some(why), _) => Err(why.clone()),
                (None, None) => Err(format!("{} reported no session id", request.cli.as_str())),
                (None, Some(id)) => write(id).map(|written| (written, id.to_owned())),
            };
            written.map_or_else(End::Failed, |(written, id)| End::Written(written, id))
        }
        CallOutcome::Stopped => End::Stopped,
        CallOutcome::SessionLost => End::Failed(mark_lost(request, target, ended.session)),
        outcome => {
            let stop = matches!(outcome, CallOutcome::NotLoggedIn)
                .then(|| login_stop(ended.account, request.cli))
                .flatten();
            stop.map_or_else(
                || {
                    End::Failed(transport_reason(
                        result,
                        request.cli,
                        "LARCH_IMPLEMENT_EPIC_CLI_SECONDS",
                    ))
                },
                End::SignedOut,
            )
        }
    }
}

/// The end of a call whose answer is there and not confirmed on the PR (#9525):
/// `pending <file>` when only the operator can say, else `unconfirmed <file>`.
fn unconfirmed_outcome(mut lines: Vec<String>, file: &str) -> Outcome {
    let pending = lines.iter().any(|line| line.starts_with("pending "));
    let word = if pending { "pending" } else { "unconfirmed" };
    lines.push(format!("{word} {file}"));
    Outcome::with_code(lines, UNCONFIRMED_EXIT)
}

impl End {
    /// The call's usage status; a failed call's staging directory removed.
    fn status(&self, staged: &Staged) -> &'static str {
        match self {
            Self::Written(written, _) => written.status(),
            Self::Failed(_) => {
                staged.remove();
                "failed"
            }
            // No failure of the reviewer's: the same attempt is made again.
            Self::SignedOut(_) => {
                staged.remove();
                "stopped"
            }
            Self::Stopped => "stopped",
        }
    }

    /// Whether the call is done with the correction it was told: not when it
    /// ends stopped with no answer, for it is run again, nor when its own
    /// answer was `refused`, whose correction took the place of that one.
    const fn settles_fault(&self, stopped: bool, refused: bool) -> bool {
        !refused
            && !matches!(self, Self::SignedOut(_))
            && (!stopped || matches!(self, Self::Written(..)))
    }

    /// The call's last line and exit, once posted as `posted` says.
    fn outcome(self, stopped: bool, posted: Posted, file: &str, mut lines: Vec<String>) -> Outcome {
        match self {
            Self::Written(written, _) if !stopped => match posted {
                Posted::Done => {
                    lines.push(format!("{} {file}", written.word()));
                    Outcome::ok(lines)
                }
                Posted::Unconfirmed => unconfirmed_outcome(lines, file),
                // Written or kept in a session not the PR's: the retry
                // answers in the PR's.
                Posted::SetAside(why) | Posted::Failed(why) => {
                    lines.push(format!("failed {why}"));
                    Outcome::with_code(lines, FAILED_EXIT)
                }
            },
            Self::Failed(why) if !stopped => {
                lines.push(format!("failed {why}"));
                Outcome::with_code(lines, FAILED_EXIT)
            }
            Self::SignedOut(why) if !stopped => {
                lines.push(why);
                Outcome::with_code(lines, BUSY_EXIT)
            }
            _ => {
                lines.push("stopped".to_owned());
                Outcome::with_code(lines, STOPPED_EXIT)
            }
        }
    }
}

/// A new session that replaced a lost one, once its file is in place:
/// the lost mark removed and the `replaces` line pushed.
fn note_replaced(
    request: &Request,
    target: &Target,
    session: &Session,
    id: &str,
    lines: &mut Vec<String>,
) {
    if let Some(old) = &session.replaces
        && target.dir.join(&session.file).is_file()
    {
        let _ = fs::remove_file(
            target
                .dir
                .join(panel_sessions::lost_file(request.cli.as_str())),
        );
        lines.push(panel_sessions::replaces_line(&session.file, id, old));
    }
}

/// Mark the session resumed lost, so attempt 2 starts a new one: the
/// `failed` reason.
fn mark_lost(request: &Request, target: &Target, session: &Session) -> String {
    let cli = request.cli.as_str();
    let id = session.resume.as_deref().unwrap_or("-");
    let mark = target.dir.join(panel_sessions::lost_file(cli));
    match fs::write(&mark, format!("{id}\n")) {
        Ok(()) => format!(
            "session-lost ({cli}): {} {id} is lost; attempt 2 starts a new session",
            session.file
        ),
        Err(error) => format!(
            "session-lost ({cli}): {} could not be written: {error}",
            mark.display()
        ),
    }
}

/// Post a Codex total on `pr` once, unless the PR holds it already. No stop
/// cuts the post short: a stop is taken only once it is done. `posted
/// <file>`, `posted <file> there already`, or `unposted <file> <why>`,
/// which the owner posts by hand with `round-post`.
async fn post_codex_total(forge: &dyn RunForge, to: &Destination, file: &str) -> String {
    let posted = post_once(forge, to, &[], file, to.read(file), None).await;
    match posted {
        Ok(true) => format!("posted {file} there already"),
        Ok(false) => format!("posted {file}"),
        Err(why) => format!("unposted {file} {why}"),
    }
}

/// Check the answer by its role's grammar and write it under the round
/// lock. `refused` says whether a refusal's correction was kept.
fn write_answer(
    request: &Request,
    staged: &Staged,
    target: &Target,
    session: &Session,
    writer: &Writer,
    answer: &str,
    refused: &mut bool,
) -> Result<Written, String> {
    let read_vote = |j: u32, party: &str| {
        fs::read_to_string(
            target
                .dir
                .join(format!("vote-{}-{j}-{party}.md", request.round)),
        )
        .ok()
    };
    let grammar = match (request.role, &staged.check) {
        (Role::Discuss, _) => Grammar::Vote(VoteGround {
            round: discussion_round(&request.round_text),
            thread: request.thread.as_deref().unwrap_or_default(),
            vote: &read_vote,
        }),
        (Role::Check, Some(check)) => Grammar::Check(CheckGround {
            findings: &check.findings,
            highest: check.highest,
            checked_by: request.for_cli.map(|_| request.cli.as_str()),
        }),
        _ => Grammar::Review,
    };
    let checked = panel_answer::no_key_mark(answer)
        .and_then(|()| panel_answer::checked_text(answer, &staged.heads, &grammar));
    let fault = checked.as_ref().err().cloned();
    let text = checked.map_err(|fault| fault.to_string());
    let written = target.write(request, session, writer, text);
    // Only a refusal of its form in a session the step keeps.
    if let (Err(why), Some(fault)) = (&written, fault)
        && *why == fault.to_string()
    {
        let correction = fault.correction();
        *refused = apart::keep_fault(staged, target, request, &writer.session, &correction);
    }
    written
}

/// A vote's discussion round `k` of its `<n>-<k>`.
fn discussion_round(round: &str) -> u32 {
    round
        .split_once('-')
        .and_then(|(_, k)| k.parse().ok())
        .unwrap_or(1)
}

/// The transport's class of a call with no answer, as the `failed` line
/// says it; `setting` is the variable of the call's time limit. A login
/// that failed is named by its method, never by its value.
pub fn transport_reason(result: &PanelCallResult, cli: Cli, setting: &str) -> String {
    let outcome = &result.outcome;
    match outcome {
        CallOutcome::TimedOut { seconds } => {
            format!("timed out after {seconds}s ({setting})")
        }
        CallOutcome::Failed { .. } | CallOutcome::RunnerError { .. } => outcome.reason(),
        CallOutcome::NotLoggedIn => {
            format!("not logged in ({}): {}", cli.as_str(), result.auth.method())
        }
        other => format!("{} ({})", other.as_str(), cli.as_str()),
    }
}

/// Record the call's usage row; `unrecorded cli-usage.tsv <why>` when it
/// could not be, a line before the call's result line, which it never
/// replaces. The signals are caught from before the CLI starts, so no
/// signal cuts the count or the row's write short.
fn unrecorded(dir: &Path, request: &Request, ended: &Ended<'_>, status: &str) -> Option<String> {
    let called = ended.called;
    let row = usage_row(
        request,
        &ended.counted,
        (called.seconds, &called.start, &called.end),
        status,
        called.result.billing,
    );
    ended
        .started
        .finish(dir, &row)
        .err()
        .map(|error| format!("unrecorded {USAGE_FILE} {error}"))
}

/// Record a call that found its answer in place and ran no CLI as an ended
/// call, when a newer one that failed or stopped had dropped that answer
/// (#9840): nothing else in the round says it stands. Only an answer that a
/// recorded call of the same reviewer gave counts, so a file alone clears
/// nothing. `unrecorded …` when it could not be written.
fn record_kept(target: &Target, request: &Request) -> Option<String> {
    if request.role == Role::Discuss {
        return None;
    }
    let (round, reviewer, by) = (
        request.round,
        request.reviewer().as_str(),
        request.cli.as_str(),
    );
    let record = || {
        let mut files = round_inputs::trusted(&target.dir)?;
        inputs::drop_strays(&request.step, &mut files);
        let rows = usage_rows(&target.dir)?;
        let calls = Calls::ended(&files, round);
        // The table names no reviewer a check's substitute stood in for.
        let calls = if request.role == Role::Review {
            calls.with_reviews(&rows, round)
        } else {
            calls
        };
        let by_caller = files
            .get(&target.file)
            .is_some_and(|text| answered_by(request.role, reviewer, text) == by);
        let Some(inputs) = files.get(&inputs::Inputs::file(round)) else {
            return Ok(());
        };
        if !by_caller || !calls.dropped(reviewer, by) {
            return Ok(());
        }
        let (file, text) =
            inputs::kept_call(inputs, (round, reviewer), (by, request.attempt), &utc_now());
        round_files::write_durable(&target.dir, &file, text.as_bytes(), None)
            .map_err(|why| format!("{file} {why}"))
    };
    record()
        .err()
        .map(|why: String| format!("unrecorded kept call: {why}"))
}

/// A call's row of `cli-usage.tsv`: its count, its seconds, start and end, its
/// status and its billing mode.
fn usage_row(
    request: &Request,
    counted: &Counted,
    (seconds, start, end): (u64, &str, &str),
    status: &str,
    billing: Billing,
) -> String {
    let [
        input,
        cache_read,
        cache_write,
        output,
        reasoning,
        cache_write_1h,
    ] = token_cells(request.cli, &counted.usage, counted.whole);
    [
        request.step.clone(),
        request.role.as_str().to_owned(),
        request.round_text.clone(),
        request.cli.as_str().to_owned(),
        request.attempt.to_string(),
        request.model.clone(),
        input,
        cache_read,
        cache_write,
        output,
        reasoning,
        seconds.to_string(),
        start.to_owned(),
        end.to_owned(),
        status.to_owned(),
        cache_write_1h,
        billing.as_str().to_owned(),
    ]
    .join("\t")
}

/// What the forge gives for a step: its issue, the issue's comments, and
/// its PRs in order.
struct StepRead {
    /// The step's note, as the state has it.
    note: String,
    issue: Issue,
    comments: Vec<Comment>,
    changes: Vec<ChangeRequest>,
    /// The epic and the other issues that the step's issue refers to.
    context: Files,
}

async fn read_step(forge: &dyn RunForge, run: &Run, request: &Request) -> Result<StepRead, String> {
    let table = run.table()?;
    let row = named_step(&table, &request.step)?;
    let issue_ref = row
        .issue
        .clone()
        .ok_or_else(|| format!("step {} has no issue", request.step))?;
    let issue = forge
        .read_issue(&issue_ref)
        .await
        .map_err(|error| format!("cannot read {issue_ref}: {error}"))?;
    let comments = forge
        .comments(&issue_ref)
        .await
        .map_err(|error| format!("cannot read {issue_ref}'s comments: {error}"))?;
    let (comments, _) = for_review(comments);
    let context = context::of_round(
        forge,
        run,
        (&request.step, request.round),
        (&issue, &comments),
    )
    .await?;
    let mut changes = Vec::with_capacity(request.prs.len());
    for pr in &request.prs {
        changes.push(
            forge
                .read_change(pr)
                .await
                .map_err(|error| format!("cannot read {pr}: {error}"))?,
        );
    }
    Ok(StepRead {
        note: row.note.clone(),
        issue,
        comments,
        changes,
        context,
    })
}

/// Where a call was staged, where its CLI runs with what prompt, and what
/// its answer is checked against.
struct Staged {
    stage_dir: PathBuf,
    output_dir: PathBuf,
    /// The CLI's working directory: the reviewer's clone of a step, a
    /// work's staging directory.
    workdir: PathBuf,
    prompt: String,
    heads: Vec<Option<String>>,
    check: Option<Checked>,
    /// The text of the round's record, `None` for a round without one.
    inputs: Option<String>,
    /// The digest of what the call is asked.
    assignment: String,
}

impl Staged {
    /// Remove the staging directory; the raw output beside it stays.
    fn remove(&self) {
        let _ = fs::remove_dir_all(&self.stage_dir);
    }
}

/// Staged files, each a name and its text.
type Files = Vec<(String, String)>;

/// A check's staged `findings.md` and `highest`.
struct Checked {
    findings: String,
    highest: u32,
}

/// Set a check's starting heads from the round it checks, which it returns.
fn start_check(
    dir: &Path,
    request: &mut Request,
    changes: &[ChangeRequest],
) -> Result<Option<u32>, String> {
    let Some(findings) = &request.findings_file else {
        return Ok(None);
    };
    let files = round_inputs::trusted(dir)?;
    let source = round_inputs::source_of(dir, &files, request.round, findings)?;
    let given = request.before.take();
    request.before = Some(round_inputs::start(
        &files,
        (request.round, source),
        changes,
        given,
    )?);
    Ok(Some(source))
}

/// The call's inputs as staged, for its round to be bound to.
fn call_inputs<'a>(
    dir: &Path,
    request: &'a Request,
    changes: &[ChangeRequest],
    heads: &[Option<String>],
    bases: &[Option<String>],
    tips: &[Option<String>],
    source: Option<u32>,
) -> Result<round_inputs::Call<'a>, String> {
    let role = match request.role {
        Role::Review => "review",
        Role::Check if dir.join(format!("after-{}.md", request.round)).is_file() => "after",
        Role::Check => "check",
        // Neither has a role or start of its own in the round's record.
        Role::Sort | Role::Discuss => inputs::PANEL,
    };
    let findings = request.only.clone().unwrap_or_else(|| {
        let text = request.findings.as_deref().unwrap_or_default();
        finding_numbers(text)
    });
    let mut panel = match request.role {
        Role::Review => round_inputs::review_panel(dir, &request.step, request.round)?,
        _ => round_inputs::panel(dir).unwrap_or_default(),
    };
    let plan = match source {
        Some(source) => {
            let files = round_inputs::trusted(dir)?;
            if let Some(first) = inputs::first_panel(&request.step, &files, request.round) {
                panel = first;
            }
            inputs::plan(&files, (request.round, source), &panel)?
        }
        None => Vec::new(),
    };
    Ok(round_inputs::Call {
        inputs: inputs::Inputs {
            step: request.step.clone(),
            round: request.round,
            role: role.to_owned(),
            source,
            panel,
            plan,
            paths: request.paths.clone().unwrap_or_default(),
            before: request
                .before
                .iter()
                .flatten()
                .map(|head| head.clone().unwrap_or_else(|| "-".to_owned()))
                .collect(),
            prs: changes
                .iter()
                .zip(heads.iter().zip(bases).zip(tips))
                .map(|(change, ((head, base), tip))| {
                    inputs::PrInput::of(change, head.as_deref(), base.as_deref(), tip.as_deref())
                })
                .collect(),
        },
        part: (!matches!(request.role, Role::Discuss | Role::Sort))
            .then(|| (request.reviewer().as_str(), findings)),
        pr: request.first(),
    })
}

/// A commit for each PR of a call, in order; none for a merged one.
type Commits = Vec<Option<String>>;

/// The request's clone, checked for its PRs, with their heads and the bases
/// their diffs are taken from.
fn checked_clone<'a>(
    request: &Request,
    changes: &[ChangeRequest],
    runner: &'a dyn ExternalProcessRunner,
) -> Result<(ReviewClone<'a>, Commits, Commits), String> {
    let heads = staged_heads(changes)?;
    let bases = diff_bases(changes, &heads)?;
    let clone = ReviewClone::new(&request.clone, runner);
    clone.check(changes, &heads, &bases, request.before.as_deref())?;
    let bases = clone.stacked_bases(changes, &heads, bases)?;
    Ok((clone, heads, bases))
}

/// The staged files every call reads: the issue, the heads, the brief, each
/// PR, and the epic and other issues the issue refers to.
fn step_texts(request: &Request, read: &StepRead, heads: &[Option<String>]) -> Files {
    let issue = &read.issue;
    let mut files = vec![
        (
            "issue.md".to_owned(),
            issue_text(&issue.url, &issue.title, &issue.body, &read.comments),
        ),
        ("heads".to_owned(), heads_text(heads)),
        ("brief.md".to_owned(), request.brief.clone()),
    ];
    for (index, change) in read.changes.iter().enumerate() {
        files.push((format!("pr-{}.md", index + 1), pr_text(change)));
    }
    files.extend(read.context.iter().cloned());
    files
}

/// The last open PR's head, which the clone is moved to.
fn last_head(heads: &[Option<String>]) -> Result<String, String> {
    let last = heads.iter().rev().flatten().next();
    Ok(last.ok_or("no open PR")?.clone())
}

/// Check the heads, bases and clone, write the staging directory, and move
/// the clone to the last open head; a refused checkout removes what was
/// staged.
async fn stage(
    forge: &dyn RunForge,
    run: &Run,
    (request, runner): (&mut Request, &dyn ExternalProcessRunner),
    read: &StepRead,
    source: Option<u32>,
) -> Result<Staged, String> {
    let changes = &read.changes;
    let (clone, heads, bases) = checked_clone(request, changes, runner)?;
    let dir = run.step_dir(&request.step)?;
    if let (Some(source), Some(before)) = (source, request.before.as_mut()) {
        let read = inputs::last_read(&round_inputs::trusted(&dir)?, source, &request.prs)?;
        clone
            .unhide(before, &read.unwrap_or_default(), &bases)
            .await?;
    }
    if let Some(paths) = &request.paths {
        let limited = Limited {
            step: &request.step,
            note: &read.note,
            issue_body: &read.issue.body,
            paths,
            changes,
            heads: &heads,
            bases: &bases,
            clone: &request.clone,
        };
        prove(&dir, &limited)?;
    }
    let tips = round_inputs::tips(forge, changes).await?;
    let call = call_inputs(&dir, request, changes, &heads, &bases, &tips, source)?;
    let inputs = round_inputs::bind(forge, run, &call, changes).await?;
    let mut files = step_texts(request, read, &heads);
    files.extend(clone.stage_texts(request, &heads, &bases).await?);
    let (check_texts, check) = check_files(run, request)?;
    files.extend(check_texts);
    if let Some(thread) = &request.thread {
        files.push(("thread.md".to_owned(), thread.clone()));
    }
    let name = stage_name(
        request.role,
        &request.round_text,
        request.cli,
        request.attempt,
        request.for_cli,
    );
    let scratch = request.clone.join(".git").join("scratch");
    let last = last_head(&heads)?;
    let assignment = apart::assignment(&files, |name| {
        matches!(
            name,
            "heads" | "brief.md" | "findings.md" | "answers.md" | "thread.md"
        )
    });
    let (stage_dir, output_dir) = apart::write_stage(&scratch, &name, &files)?;
    let staged = Staged {
        prompt: prompt(
            &stage_dir.display().to_string(),
            &request.clone.display().to_string(),
        ),
        stage_dir,
        output_dir,
        workdir: request.clone.clone(),
        heads,
        check,
        inputs,
        assignment,
    };
    if let Err(why) = clone.detach(&last).await {
        let _ = fs::remove_dir_all(&staged.stage_dir);
        let _ = fs::remove_dir_all(&staged.output_dir);
        return Err(why);
    }
    Ok(staged)
}

/// A check's `findings.md`, `answers.md` and `highest`, and what its
/// answer is checked against; none for a review or vote.
fn check_files(run: &Run, request: &Request) -> Result<(Files, Option<Checked>), String> {
    let Some(findings) = &request.findings else {
        return Ok((Vec::new(), None));
    };
    let checked = filter_findings(findings, request.only.as_deref())?;
    let mut files = Vec::new();
    if let Some(answers) = &request.answers {
        let numbers = finding_numbers(&checked);
        files.push(("answers.md".to_owned(), filter_answers(answers, &numbers)));
    }
    files.push(("findings.md".to_owned(), checked.clone()));
    let highest = highest_of(&run.step_dir(&request.step)?, request.round, findings)?;
    files.push(("highest".to_owned(), format!("{highest}\n")));
    Ok((
        files,
        Some(Checked {
            findings: checked,
            highest,
        }),
    ))
}

/// A call that ran: its result, its UTC start and end, its seconds, and
/// why its `answer.md` could not be written, if it could not.
pub struct Called {
    pub result: PanelCallResult,
    pub start: String,
    pub end: String,
    pub seconds: u64,
    pub unwritten: Option<String>,
}

/// Call the reviewer with the one-line prompt, stopping it on `stop`, and
/// keep its answer text beside its raw output.
///
/// # Errors
/// Refuses a request the transport refuses before anything runs.
async fn call<F: Future<Output = ()>>(
    request: &Request,
    setup: &CallSetup<'_>,
    staged: &Staged,
    with: &CallWith<'_>,
    stop: &mut Stop<F>,
) -> Result<Called, String> {
    let call = PanelCall {
        cli: request.cli,
        model: &request.model,
        effort: &request.effort,
        workdir: &staged.workdir,
        prompt: &staged.prompt,
        session: with.session,
        limits: setup.limits,
        output_dir: &staged.output_dir,
        environment: setup.environment,
        codex_env_key: setup.codex_env_key,
        codex_route: setup.codex_route,
        codex_baseline: with.codex_baseline,
    };
    run_call_by(&setup.runner, &call, stop).await
}

/// Run one call through the panel transport, stopping it on `stop`, and keep
/// its answer text as `answer.md` beside its raw output.
///
/// # Errors
/// Refuses a request the transport refuses before anything runs.
pub async fn run_call<F: Future<Output = ()>>(
    call: &PanelCall<'_>,
    stop: &mut Stop<F>,
) -> Result<Called, String> {
    let runner = programs();
    run_call_by(&runner, call, stop).await
}

/// [`run_call`], the CLI run by `runner`.
async fn run_call_by<F: Future<Output = ()>>(
    runner: &impl ExternalProcessRunner,
    call: &PanelCall<'_>,
    stop: &mut Stop<F>,
) -> Result<Called, String> {
    let cancellation = Cancellation::new();
    let start = utc_now();
    let started = Instant::now();
    let called = run_panel_call(runner, call, &cancellation);
    tokio::pin!(called);
    let result = tokio::select! {
        biased;
        () = stop.wait() => {
            cancellation.cancel();
            called.await
        }
        result = &mut called => result,
    }
    .map_err(|refused| refused.0)?;
    if matches!(result.outcome, CallOutcome::NotLoggedIn) {
        // The next call asks the login again before it starts.
        forget_evidence(call.cli.auth_tool());
    }
    let seconds = started.elapsed().as_secs();
    let answer = call.output_dir.join("answer.md");
    let unwritten = fs::write(&answer, &result.answer).err().map(|error| {
        format!(
            "the file could not be written: {}: {error}",
            answer.display()
        )
    });
    Ok(Called {
        result,
        start,
        end: utc_now(),
        seconds,
        unwritten,
    })
}

/// Each PR's head as the forge has it, `None` for a merged PR.
///
/// # Errors
/// Refuses an open PR with no head or one that is no full commit id, and a
/// step whose PRs are all merged.
pub(super) fn staged_heads(changes: &[ChangeRequest]) -> Result<Vec<Option<String>>, String> {
    let heads = changes
        .iter()
        .map(|change| {
            if change.state == ChangeState::Merged {
                return Ok(None);
            }
            if change.head.is_empty() {
                return Err(format!("the forge gives no head for {}", change.reference));
            }
            if !is_full_id(&change.head) {
                return Err(format!(
                    "the forge's head of {}, `{}`, is no full commit id",
                    change.reference, change.head
                ));
            }
            Ok(Some(change.head.clone()))
        })
        .collect::<Result<Vec<_>, String>>()?;
    if heads.iter().all(Option::is_none) {
        return Err("every PR is merged already: nothing to read".to_owned());
    }
    Ok(heads)
}

/// `paths` as git takes a name as it is, never as an option, a pattern or a
/// pathspec's magic.
fn literal(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .map(|path| format!(":(top,literal){path}"))
        .collect()
}

/// Each open PR's diff base: its lower PR's staged head in a stack, which
/// [`ReviewClone::stacked_bases`] narrows to a merge base, else the forge's
/// merge base for its staged head.
///
/// # Errors
/// Refuses no merge base, and one the forge reports for another head.
fn diff_bases(
    changes: &[ChangeRequest],
    heads: &[Option<String>],
) -> Result<Vec<Option<String>>, String> {
    changes
        .iter()
        .enumerate()
        .map(|(index, change)| {
            let Some(head) = &heads[index] else {
                return Ok(None);
            };
            stacked_on(changes, index).map_or_else(
                || forge_merge_base(change, head).map(Some),
                |lower| Ok(heads[lower].clone()),
            )
        })
        .collect()
}

/// `highest` for a check: the step's findings and triage files but this
/// round's own reviewer files, and the findings checked.
fn highest_of(step_dir: &Path, round: u32, findings: &str) -> Result<u32, String> {
    let mut texts = vec![findings.to_owned()];
    let mut names = file_names(step_dir);
    names.sort();
    for name in names.iter().filter(|name| counts_for_highest(name, round)) {
        texts.push(read_file(&step_dir.join(name))?);
    }
    Ok(highest(texts.iter().map(String::as_str)))
}

/// The reviewer's clone, read through gix and changed through larch's git
/// layer.
pub struct ReviewClone<'a> {
    dir: PathBuf,
    runner: &'a dyn ExternalProcessRunner,
    git: Git<&'a dyn ExternalProcessRunner>,
}

impl<'a> ReviewClone<'a> {
    pub fn new(dir: &Path, runner: &'a dyn ExternalProcessRunner) -> Self {
        Self {
            dir: dir.to_path_buf(),
            runner,
            git: Git::run_by(runner, dir)
                .with_output_limit(NonZeroUsize::new(DIFF_LIMIT).unwrap_or(NonZeroUsize::MIN)),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn repository(&self) -> Result<GixRepository, String> {
        GixRepository::open(&self.dir)
            .map_err(|error| format!("{} is no git clone: {error}", self.dir.display()))
    }

    /// Refuse what the clone cannot stage or check out: a PR branch or a
    /// commit it has not, a changed tracked file, and an ignored file where
    /// the last open head tracks one.
    fn check(
        &self,
        changes: &[ChangeRequest],
        heads: &[Option<String>],
        bases: &[Option<String>],
        before: Option<&[Option<String>]>,
    ) -> Result<(), String> {
        let repository = self.repository()?;
        let has = |id: &str| {
            repository
                .resolve_revision(&Revision::new(id))
                .ok()
                .and_then(|object| repository.object(&object).ok().flatten())
                .is_some()
        };
        for (index, change) in changes.iter().enumerate() {
            let Some(head) = &heads[index] else {
                continue;
            };
            let branch = format!("refs/heads/{}", change.branch);
            if repository
                .resolve_revision(&Revision::new(branch.as_str()))
                .is_err()
            {
                return Err(format!(
                    "the clone has no branch {} of {}",
                    change.branch, change.reference
                ));
            }
            let mut wanted = vec![("head", head.as_str(), &change.branch)];
            if let Some(base) = &bases[index] {
                wanted.push(("diff base", base.as_str(), &change.base));
            }
            if let Some(Some(before)) = before.map(|before| &before[index]) {
                wanted.push(("--before head", before.as_str(), &change.branch));
            }
            for (what, id, branch) in wanted {
                if !has(id) {
                    return Err(format!(
                        "the clone has not {}'s {what} {id}; fetch it first: `git -C {} fetch <its project's remote> {branch}`",
                        change.reference,
                        argument(&self.dir)
                    ));
                }
            }
        }
        let status = repository
            .local_status(&StatusOptions {
                pathspecs: Vec::new(),
                include_untracked: false,
                include_ignored: false,
            })
            .map_err(|error| format!("cannot read the clone's status: {error}"))?;
        if !status.tree_to_index.is_empty()
            || !status.index_to_worktree.is_empty()
            || !status.unmerged.is_empty()
        {
            return Err(format!(
                "{} has a change to a tracked file; the reviewer must read the PR's tree",
                self.dir.display()
            ));
        }
        Ok(())
    }

    /// Each stacked PR's diff base: the merge base of its lower PR's staged
    /// head and its own, as the forge's three-dot view of a stack. It is the
    /// lower head itself once the upper holds it; a lower fix not yet merged
    /// into the upper then shows in neither diff as reversed.
    fn stacked_bases(
        &self,
        changes: &[ChangeRequest],
        heads: &[Option<String>],
        mut bases: Vec<Option<String>>,
    ) -> Result<Vec<Option<String>>, String> {
        let repository = self.repository()?;
        let id = |name: &str| {
            repository
                .resolve_revision(&Revision::new(name))
                .map_err(|error| format!("cannot read {name} in the clone: {error}"))
        };
        for (index, head) in heads.iter().enumerate() {
            let (Some(head), Some(lower)) = (head, stacked_on(changes, index)) else {
                continue;
            };
            let Some(lower_head) = &heads[lower] else {
                continue;
            };
            let base = repository
                .merge_base(&id(lower_head)?, &id(head)?)
                .map_err(|error| format!("no merge base of {lower_head} and {head}: {error}"))?;
            bases[index] = Some(base.to_hex());
        }
        Ok(bases)
    }

    /// Refuse an ignored file of the clone that `head` tracks a file at,
    /// under or above, which a checkout would overwrite or remove. The paths
    /// are compared byte by byte, from a whole listing (#9783).
    async fn check_ignored(&self, head: &str) -> Result<(), String> {
        let repository = self.repository()?;
        let status = repository
            .local_status(&StatusOptions {
                pathspecs: Vec::new(),
                include_untracked: false,
                include_ignored: true,
            })
            .map_err(|error| format!("cannot read the clone's status: {error}"))?;
        if status.ignored.is_empty() {
            return Ok(());
        }
        let changed = self.diff("HEAD", head, &[], true).await?;
        let paths = listed_paths(&changed)
            .map_err(|why| format!("cannot tell the files {head} changes: {why}"))?;
        for ignored in &status.ignored {
            let ignored = ignored.path.as_bytes();
            let ignored = ignored.strip_suffix(b"/").unwrap_or(ignored);
            if let Some(path) = paths.iter().find(|path| paths_collide(path, ignored)) {
                return Err(format!(
                    "the clone's ignored {} is where {head} tracks {}; remove it first",
                    String::from_utf8_lossy(ignored),
                    String::from_utf8_lossy(path)
                ));
            }
        }
        Ok(())
    }

    /// `git diff <base> <head>`, limited to `paths` when given. Many paths are more than
    /// one call may have, so each call gets a part of them.
    pub async fn diff(
        &self,
        base: &str,
        head: &str,
        paths: &[String],
        numstat: bool,
    ) -> Result<Vec<u8>, String> {
        let mut whole = Vec::new();
        for part in by_length(paths) {
            whole.extend(self.diff_of(base, head, part, numstat).await?);
            if whole.len() > DIFF_LIMIT {
                return Err(passes_limit(base, head));
            }
        }
        Ok(whole)
    }

    async fn diff_of(
        &self,
        base: &str,
        head: &str,
        paths: &[String],
        numstat: bool,
    ) -> Result<Vec<u8>, String> {
        let request = ExactDiffRequest {
            cached: false,
            binary: false,
            no_ext_diff: true,
            numstat_z_rename_50: numstat,
            unified_context: None,
            name_only: false,
            name_status: false,
            quiet: false,
            exit_code: false,
            base: Some(git_ref(base)?),
            head: Some(git_ref(head)?),
            paths: paths
                .iter()
                .map(|path| GitPath::new(path).map_err(|error| format!("`{path}`: {error}")))
                .collect::<Result<_, _>>()?,
        };
        let result = self
            .git
            .cli()?
            .exact_diff(request, &self.git.cancellation)
            .await
            .map_err(|error| failed(&format!("diff {base} and {head}"), &error))?;
        if result.truncated() {
            return Err(passes_limit(base, head));
        }
        Ok(result.output().stdout().to_vec())
    }

    /// What the PR's own merges past `before` changed of what git makes of
    /// their parents, the oldest first, as `git log --remerge-diff` shows it,
    /// then each path git left in conflict against both parents: a fix patch
    /// hides a side that a resolution dropped (#9910).
    pub async fn resolutions(
        &self,
        base: &str,
        before: &str,
        head: &str,
    ) -> Result<String, String> {
        let resolved = self.resolved(base, before, head).await?;
        Ok(resolved.into_iter().map(|(_, text)| text).collect())
    }

    /// The tree that git makes of two commits, and the paths that it leaves in conflict.
    pub async fn merged(&self, first: &str, second: &str) -> Result<(String, Vec<String>), String> {
        let request = MergeTreeRequest {
            first: git_ref(first)?,
            second: git_ref(second)?,
        };
        let cli = self.git.cli()?;
        merged_tree(cli.merge_tree(request, &self.git.cancellation).await)
    }

    /// [`Self::merged`] without the repository's attributes, such as `merge=union`, which
    /// git doesn't read in a bare clone: so each clone gives the same.
    pub async fn merged_plainly(
        &self,
        first: &str,
        second: &str,
    ) -> Result<(String, Vec<String>), String> {
        let own = self.dir.join(".git");
        let dir = if own.is_dir() { &own } else { &self.dir };
        Self::new(dir, self.runner).merged(first, second).await
    }

    /// The commits of `head` past `base` and `before` that change something themselves, the
    /// oldest first: no empty one, and no merge that is what git makes of its parents.
    ///
    /// # Errors
    /// A head that left `before` behind, whose commits nobody can tell then, and what can't
    /// be read.
    pub async fn made(&self, base: &str, before: &str, head: &str) -> Result<Vec<String>, String> {
        let mut all = Vec::new();
        {
            let repository = self.repository()?;
            let id = |name: &str| {
                repository
                    .resolve_revision(&Revision::new(name))
                    .map_err(|error| format!("cannot read {name} in the clone: {error}"))
            };
            let past = |from: &str| {
                repository
                    .walk_commits_range(&id(from)?, &id(head)?, usize::MAX)
                    .map_err(|error| format!("cannot read the commits past {from}: {error}"))
            };
            if !super::same::is_ancestor(&repository, before, head)? {
                return Err(format!(
                    "{head} doesn't go on from {before}, which was there before: merge that in again"
                ));
            }
            let own: BTreeSet<String> = (past(base)?.iter()).map(|it| it.id.to_hex()).collect();
            for commit in past(before)?.into_iter().rev() {
                if !own.contains(&commit.id.to_hex()) {
                    continue;
                }
                let is_empty = match commit.parents.as_slice() {
                    [parent] => id(&format!("{}^{{tree}}", parent.to_hex()))? == commit.tree,
                    _ => false,
                };
                if !is_empty {
                    all.push(commit);
                }
            }
        }
        let mut made = Vec::new();
        for commit in all {
            if let [first, second] = commit.parents.as_slice() {
                let [first, second] = [first, second].map(larch_core::ObjectId::to_hex);
                let (tree, conflicts) = self.merged_plainly(&first, &second).await?;
                if conflicts.is_empty() && tree == commit.tree.to_hex() {
                    continue;
                }
            }
            made.push(commit.id.to_hex());
        }
        Ok(made)
    }

    /// Each of [`Self::resolutions`], with its merge's first parent.
    async fn resolved(
        &self,
        base: &str,
        before: &str,
        head: &str,
    ) -> Result<Vec<(String, String)>, String> {
        let merges = {
            let repository = self.repository()?;
            let id = |name: &str| {
                repository
                    .resolve_revision(&Revision::new(name))
                    .map_err(|error| format!("cannot read {name} in the clone: {error}"))
            };
            let head = id(head)?;
            let past = |from: &str| {
                repository
                    .walk_commits_range(&id(from)?, &head, usize::MAX)
                    .map_err(|error| format!("cannot read the commits past {from}: {error}"))
            };
            let own: BTreeSet<String> = past(base)?
                .iter()
                .map(|commit| commit.id.to_hex())
                .collect();
            let mut merges: Vec<[String; 3]> = Vec::new();
            for commit in past(before)?.iter().rev() {
                if let [first, second] = commit.parents.as_slice()
                    && own.contains(&commit.id.to_hex())
                {
                    merges.push([&commit.id, first, second].map(larch_core::ObjectId::to_hex));
                }
            }
            merges
        };
        let mut resolved = Vec::new();
        for [merge, first, second] in merges {
            let (made, conflicts) = self.merged(&first, &second).await?;
            let diff = self.diff(&made, &merge, &[], false).await?;
            if diff.is_empty() && conflicts.is_empty() {
                continue;
            }
            let mut text = format!("merge {merge} of {second} into {first}\n");
            text.push_str(&String::from_utf8_lossy(&diff));
            // Git's tree can hold the very side the resolution kept. No path
            // here would be every path.
            let sides = if conflicts.is_empty() {
                &[][..]
            } else {
                &[&first, &second]
            };
            let listed = path_list(&conflicts);
            let conflicts = literal(&conflicts);
            for parent in sides {
                let _ = writeln!(text, "conflict in {listed}: from {parent} to {merge}");
                let side = self.diff(parent, &merge, &conflicts, false).await?;
                text.push_str(&String::from_utf8_lossy(&side));
            }
            resolved.push((first, text));
        }
        Ok(resolved)
    }

    /// Start the check at the head `read` last where a merge resolved by hand
    /// came in between that one and its start in `before`: the heads of a
    /// red's or conflict's file prove no reading of it (#9971). Where the
    /// start doesn't hold that head, a rebase left it behind, and nobody read
    /// any such merge the PR has now: it starts before the oldest.
    async fn unhide(
        &self,
        before: &mut [Option<String>],
        read: &[String],
        bases: &[Option<String>],
    ) -> Result<(), String> {
        for ((start, read), base) in before.iter_mut().zip(read).zip(bases) {
            let (Some(at), Some(base)) = (start.as_ref(), base) else {
                continue;
            };
            if at.eq_ignore_ascii_case(read) {
                continue;
            }
            let held = {
                let repository = self.repository()?;
                match repository.resolve_revision(&Revision::new(read.as_str())) {
                    Ok(_) => super::same::is_ancestor(&repository, read, at)?,
                    Err(error) if error.kind() == RepositoryErrorKind::RevisionNotFound => false,
                    Err(error) => return Err(format!("cannot read {read}: {error}")),
                }
            };
            let from = if held { read } else { base };
            let merges = self.resolved(base, from, at).await?;
            let Some((mut oldest, _)) = merges.first().cloned() else {
                continue;
            };
            let repository = self.repository()?;
            for (parent, _) in &merges {
                // By history: the walk's order and the dates prove none.
                if super::same::is_ancestor(&repository, parent, &oldest)? {
                    oldest.clone_from(parent);
                }
            }
            *start = Some(if held { read.clone() } else { oldest });
        }
        Ok(())
    }

    /// Each open PR's `diff-<i>.patch`, with `--paths` its `diff-<i>.stat`,
    /// and for a check its `fix-<i>.patch` and `resolution-<i>.patch`, which
    /// no `--paths` limits: a fix can be anywhere (#9789).
    async fn stage_texts(
        &self,
        request: &Request,
        heads: &[Option<String>],
        bases: &[Option<String>],
    ) -> Result<Vec<(String, String)>, String> {
        if let Some(last) = heads.iter().rev().flatten().next() {
            self.check_ignored(last).await?;
        }
        let paths = literal(request.paths.as_deref().unwrap_or_default());
        let mut files = Vec::new();
        for (index, head) in heads.iter().enumerate() {
            let (Some(head), Some(base)) = (head, &bases[index]) else {
                continue;
            };
            let number = index + 1;
            let diff = self.diff(base, head, &paths, false).await?;
            files.push((
                format!("diff-{number}.patch"),
                String::from_utf8_lossy(&diff).into_owned(),
            ));
            if request.paths.is_some() {
                let numstat = self.diff(base, head, &[], true).await?;
                files.push((format!("diff-{number}.stat"), shortstat(&numstat)));
            }
            if let Some(Some(before)) = request.before.as_ref().map(|before| &before[index]) {
                let fix = self.diff(before, head, &[], false).await?;
                files.push((
                    format!("fix-{number}.patch"),
                    String::from_utf8_lossy(&fix).into_owned(),
                ));
                let resolved = self.resolutions(base, before, head).await?;
                if !resolved.is_empty() {
                    files.push((format!("resolution-{number}.patch"), resolved));
                }
            }
        }
        Ok(files)
    }

    /// Check out `head`, detached. git refuses, and leaves the clone as it
    /// was, when an untracked file is in the way.
    async fn detach(&self, head: &str) -> Result<(), String> {
        self.git
            .cli()?
            .checkout(
                CheckoutRequest::Detach {
                    target: git_ref(head)?,
                },
                &self.git.cancellation,
            )
            .await
            .map_err(|error| failed(&format!("check out {head}"), &error))?;
        Ok(())
    }
}
