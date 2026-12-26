//! One review panel call through the process runner (#9177).
//!
//! The runner is the watchdog: past the time limit, or on a stop, it sends
//! TERM to the CLI's process tree, then KILL after the grace. A call that
//! ends normally gets the same for what the CLI left in its group. Its standard
//! output and error go to the caller's output directory, then
//! `larch_core::vendor::panel` reads and classifies them.

use larch_core::{
    ChildEnvironment, CodexEnvAuth, ExternalProcessRunner, ExternalProgram, ProcessCancellation,
    ProcessErrorKind, ProcessRequest, VendorArgv, VendorLaunchRequest, VendorSessionHandle,
    accounts::AccountRoute,
    build_claude_panel_argv, build_codex_resume_argv, build_codex_session_argv,
    build_cursor_ask_resume_argv, build_cursor_create_chat_argv,
    implement_epic::{cost::prices::Billing, panel_pins::Cli, settings::ProbeLimits},
    parse_cursor_create_chat_id,
    reviewer_panel::{
        CallEnd, Outcome, PanelAuth, PanelEnvironment, PanelUsage, Spending, billing,
        check_request, check_session, classify, codex_error_text, codex_spending, codex_thread_id,
        codex_usage, parse_json_result,
    },
};
use std::{ffi::OsString, fs, io, num::NonZeroUsize, path::Path};

/// Most bytes of a call's standard output or error kept.
const CALL_OUTPUT_LIMIT: usize = 4 * 1024 * 1024;

/// One reviewer call.
pub struct PanelCall<'a> {
    pub cli: Cli,
    /// The pinned model and effort; effort `-` for none.
    pub model: &'a str,
    pub effort: &'a str,
    /// The clone the reviewer reads (absolute).
    pub workdir: &'a Path,
    pub prompt: &'a str,
    /// The session to resume, if any.
    pub session: Option<&'a VendorSessionHandle>,
    /// The time limit and the TERM-to-KILL grace.
    pub limits: &'a ProbeLimits,
    /// Where the raw output files go (absolute, existing).
    pub output_dir: &'a Path,
    /// What the caller has for a child's environment. The child gets of it
    /// only what [`PanelEnvironment`] allows its CLI.
    pub environment: &'a [(ChildEnvironment, OsString)],
    /// Codex goes through the `OPENAI_API_KEY` override.
    pub codex_env_key: bool,
    /// How the caller's Codex signs in, which its billing follows.
    pub codex_route: AccountRoute,
    /// A resumed Codex thread's baseline: the highest total kept for it.
    pub codex_baseline: PanelUsage,
}

/// What one call returns.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PanelCallResult {
    pub outcome: Outcome,
    pub answer: String,
    /// The session the call used or created.
    pub session_id: Option<String>,
    /// The call's own tokens.
    pub usage: PanelUsage,
    /// Whether `usage` is all the call spent, a proven zero included, and not
    /// what an output cut short or without its usage happens to show (#9794).
    pub usage_whole: bool,
    /// A resumed Codex thread's raw running total; none for a call proven to
    /// have spent nothing, which reported none.
    pub codex_total: Option<PanelUsage>,
    /// The Codex thread the call's tokens count against, whatever its
    /// outcome: the one its stream reported, else the one it resumed (#9183).
    pub codex_thread: Option<String>,
    pub billing: Billing,
    /// How the CLI was to log in.
    pub auth: PanelAuth,
    /// The call's standard output passed the runner's bound and was cut.
    /// Codex's usage is read from it and its `turn.completed` events come
    /// last, so its tokens may then be short or zero, and never whole.
    pub stdout_truncated: bool,
}

/// A request refused before anything ran; it earns no retry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PanelCallRefused(pub String);

/// How the runner ended one process.
struct Ran {
    status: Option<i32>,
    /// As the CLI wrote it, for the parsers alone: it may hold the key.
    stdout: String,
    stdout_truncated: bool,
    stderr: String,
    timed_out: bool,
    stopped: bool,
    failed: Option<String>,
    /// The runner's error, `Spawn` for a process that never ran.
    error: Option<ProcessErrorKind>,
}

/// Run one reviewer call and classify it.
///
/// # Errors
/// Refuses a `-fast` model, a session of another CLI or one whose id holds the
/// call's key, an unbuildable command line, a Codex key that is not given, or a
/// Codex `last-message.txt` left in the output directory that cannot be
/// removed, before any process starts.
pub async fn run_panel_call<R: ExternalProcessRunner>(
    runner: &R,
    call: &PanelCall<'_>,
    cancellation: &dyn ProcessCancellation,
) -> Result<PanelCallResult, PanelCallRefused> {
    let environment = checked_environment(call)?;
    let workdir = call.workdir.to_string_lossy().into_owned();
    let last_message = call.output_dir.join("last-message.txt");
    if call.cli == Cli::Codex {
        clear_last_message(&last_message)?;
    }
    let mut result = before_output(call, environment.auth());
    let mut session = call.session.cloned();
    if call.cli == Cli::Cursor && session.is_none() {
        let created = match create_chat(runner, call, &environment, cancellation).await? {
            Ok(created) => created,
            Err(outcome) => {
                result.outcome = outcome;
                return Ok(result);
            }
        };
        result.session_id = Some(created.session_id().to_owned());
        session = Some(created);
    }
    let resumed_id = if call.cli == Cli::Cursor {
        None
    } else {
        call.session.map(|handle| handle.session_id().to_owned())
    };
    let argv = build_argv(call, &workdir, &last_message, session.as_ref())?;
    let stdin = call.cli != Cli::Cursor;
    let ran = run(
        runner,
        call,
        &environment,
        &argv,
        "call",
        stdin,
        cancellation,
    )
    .await?;
    let read = read_output(
        call,
        &environment,
        &ran,
        &last_message,
        resumed_id.as_deref(),
    );
    let (answer, reported, error_result) = (read.answer, read.reported, read.error_result);
    result.codex_total = read.codex_total;
    if call.cli == Cli::Codex {
        result.codex_thread.clone_from(&reported);
    }
    result.usage = read.usage;
    result.usage_whole = read.spending == Spending::Reported && !ran.stdout_truncated;
    result.stdout_truncated = ran.stdout_truncated;
    if ran.stopped {
        result.outcome = Outcome::Stopped;
        return Ok(result);
    }
    if let Some(detail) = read.key_left {
        result.outcome = Outcome::Failed {
            status: ran.status,
            detail,
        };
        return Ok(result);
    }
    let error_text = error_text(call.cli, &environment, &ran, &answer, error_result);
    let outcome = classify(&CallEnd {
        status: ran.status,
        timed_out: ran.timed_out,
        seconds: &call.limits.probe.text,
        // Cursor's first call asks in the chat it just made: no session to lose.
        resumed: call.session.map(VendorSessionHandle::session_id),
        error_result,
        answer: &answer,
        error_text: &error_text,
        runner_error: ran.failed.as_deref(),
    });
    note_sign_in(call.cli, &outcome);
    if spent_nothing(call.cli, &ran, read.spending, &outcome) {
        result.usage_whole = true;
        result.codex_total = None;
    }
    result.outcome = if outcome == Outcome::Answered {
        let expected = if call.cli == Cli::Cursor {
            result.session_id.clone()
        } else {
            resumed_id
        };
        if read.id_holds_key {
            // No session to resume holds the key, so this one is another.
            expected.map_or(Outcome::NoSession, |_| Outcome::OtherSession)
        } else {
            session_outcome(call.cli, expected.as_deref(), reported.as_deref())
        }
    } else {
        outcome
    };
    if result.outcome == Outcome::Answered && call.cli != Cli::Cursor {
        result.session_id = reported;
    }
    result.answer = answer;
    Ok(result)
}

/// A call's result before its CLI wrote anything.
fn before_output(call: &PanelCall<'_>, auth: PanelAuth) -> PanelCallResult {
    PanelCallResult {
        outcome: Outcome::Answered,
        answer: String::new(),
        session_id: call.session.map(|handle| handle.session_id().to_owned()),
        usage: PanelUsage::default(),
        usage_whole: true,
        codex_total: None,
        codex_thread: None,
        billing: billing(call.cli, call.codex_route),
        auth,
        stdout_truncated: false,
    }
}

/// Whether a call that reported no usage is proven to have spent nothing: its
/// process never ran, the vendor turned it away before the turn's work, or its
/// Codex exited with a failure before any turn started. A process ended by a
/// signal proves nothing.
fn spent_nothing(cli: Cli, ran: &Ran, spending: Spending, outcome: &Outcome) -> bool {
    let turned_away = match outcome {
        Outcome::NotLoggedIn | Outcome::RateLimited | Outcome::Capacity | Outcome::SessionLost => {
            matches!(spending, Spending::NoneSeen | Spending::Started)
        }
        Outcome::Failed { .. } => {
            cli == Cli::Codex && ran.status != Some(0) && spending == Spending::NoneSeen
        }
        _ => false,
    };
    ran.error == Some(ProcessErrorKind::Spawn)
        || (turned_away && ran.status.is_some() && !ran.stdout_truncated)
}

/// A failure to sign in ends every earlier probe verdict of the vendor.
fn note_sign_in(cli: Cli, outcome: &Outcome) {
    if *outcome == Outcome::NotLoggedIn {
        crate::accounts::forget_evidence(cli.auth_tool());
    }
}

/// Check a call's request and give its CLI's environment.
fn checked_environment(call: &PanelCall<'_>) -> Result<PanelEnvironment, PanelCallRefused> {
    check_request(call.cli, call.model, call.session)
        .map_err(|error| PanelCallRefused(error.to_string()))?;
    let environment = PanelEnvironment::new(call.cli, call.codex_env_key, call.environment)
        .map_err(|error| PanelCallRefused(error.to_string()))?;
    // The id of a session is kept, printed and posted.
    if call
        .session
        .is_some_and(|handle| environment.holds_key(handle.session_id()))
    {
        return Err(PanelCallRefused(
            "the id of the session to resume holds the call's key".to_owned(),
        ));
    }
    Ok(environment)
}

/// What a call's CLI said went wrong, less the key. In `--json` mode Codex
/// writes its turn errors to standard output, and Cursor and Claude say theirs
/// in the text of an error result, the masked `answer`.
fn error_text(
    cli: Cli,
    environment: &PanelEnvironment,
    ran: &Ran,
    answer: &str,
    error_result: bool,
) -> String {
    if cli == Cli::Codex {
        let errors = environment.masked(&codex_error_text(&ran.stdout));
        format!("{}\n{errors}", ran.stderr)
    } else if error_result {
        format!("{}\n{answer}", ran.stderr)
    } else {
        ran.stderr.clone()
    }
}

/// Create the chat a first Cursor call asks in, or say how that ended.
async fn create_chat<R: ExternalProcessRunner>(
    runner: &R,
    call: &PanelCall<'_>,
    environment: &PanelEnvironment,
    cancellation: &dyn ProcessCancellation,
) -> Result<Result<VendorSessionHandle, Outcome>, PanelCallRefused> {
    let argv = build_cursor_create_chat_argv();
    let ran = run(
        runner,
        call,
        environment,
        &argv,
        "create-chat",
        false,
        cancellation,
    )
    .await?;
    let created = (ran.status == Some(0) && !ran.timed_out && !ran.stopped)
        .then(|| parse_cursor_create_chat_id(&ran.stdout).ok())
        .flatten()
        // The id is kept and posted, so one that holds the key is none.
        .filter(|id| !environment.holds_key(id))
        .and_then(|id| VendorSessionHandle::create("cursor", &id).ok());
    Ok(created.ok_or_else(|| end_without_answer(call, &ran)))
}

/// Remove a Codex `last-message.txt` an earlier call left, so its answer can
/// never read as this call's.
fn clear_last_message(last_message: &Path) -> Result<(), PanelCallRefused> {
    match fs::remove_file(last_message) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(PanelCallRefused(format!(
            "cannot clear {}: {error}",
            last_message.display()
        ))),
        _ => Ok(()),
    }
}

/// Read the answer Codex wrote itself, once, and take the call's key out of
/// it and of its file; empty when Codex wrote none. A file that cannot be read
/// or written over is removed.
///
/// # Errors
/// Names a file that may hold the key and could not be removed either.
fn take_last_message(
    last_message: &Path,
    environment: &PanelEnvironment,
) -> Result<String, String> {
    let answer = match fs::read(last_message) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            let masked = environment.masked(&text);
            if masked == text || fs::write(last_message, &masked).is_ok() {
                return Ok(masked);
            }
            masked
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(_) => String::new(),
    };
    match fs::remove_file(last_message) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(format!(
            "{} may hold the call's key and cannot be removed: {error}",
            last_message.display()
        )),
        _ => Ok(answer),
    }
}

/// The outcome of an answered call once its session is checked. Claude
/// handles are UUIDs, so a Claude id that is not one could never be resumed.
fn session_outcome(cli: Cli, expected: Option<&str>, reported: Option<&str>) -> Outcome {
    let unusable_id = matches!(cli, Cli::Opus | Cli::Fable)
        && reported.is_some_and(|id| VendorSessionHandle::create("claude", id).is_err());
    if unusable_id {
        return Outcome::NoSession;
    }
    check_session(expected, reported).unwrap_or(Outcome::Answered)
}

/// What a call's output held.
struct Read {
    answer: String,
    reported: Option<String>,
    /// Codex reported a thread whose id holds the key, so `reported` is none.
    id_holds_key: bool,
    usage: PanelUsage,
    spending: Spending,
    codex_total: Option<PanelUsage>,
    error_result: bool,
    /// Why Codex's own answer file may still hold the key.
    key_left: Option<String>,
}

/// Read the answer, the session it reported and its tokens: Codex from its
/// last-message file and its event stream, Cursor and Claude from their
/// result. The answer is masked, a JSON one once decoded.
fn read_output(
    call: &PanelCall<'_>,
    environment: &PanelEnvironment,
    ran: &Ran,
    last_message: &Path,
    resumed_id: Option<&str>,
) -> Read {
    if call.cli != Cli::Codex {
        return parse_json_result(call.cli, &ran.stdout).map_or_else(
            || Read {
                answer: String::new(),
                reported: None,
                id_holds_key: false,
                usage: PanelUsage::default(),
                spending: Spending::NoneSeen,
                codex_total: None,
                error_result: ran.status == Some(0),
                key_left: None,
            },
            |parsed| Read {
                answer: environment.masked(&parsed.answer),
                reported: parsed.session_id,
                id_holds_key: false,
                usage: parsed.usage,
                spending: if parsed.usage_seen {
                    Spending::Reported
                } else {
                    Spending::Unreported
                },
                codex_total: None,
                error_result: parsed.is_error,
                key_left: None,
            },
        );
    }
    let (answer, key_left) = match take_last_message(last_message, environment) {
        Ok(answer) => (answer, None),
        Err(why) => (String::new(), Some(why)),
    };
    let total = codex_usage(&ran.stdout);
    // A resumed thread reports its running total: the call's own tokens are
    // that total less the caller's baseline. Its id is the one its
    // `thread.started` event reports, else the one given. An id that holds the
    // key is not kept: it is another thread than the one resumed, whose
    // baseline is not its own.
    // The line an output was cut in is no event.
    let events = match ran.stdout.rfind('\n') {
        Some(end) if ran.stdout_truncated => &ran.stdout[..end],
        _ => &ran.stdout,
    };
    let started = codex_thread_id(events);
    let id_holds_key = started
        .as_deref()
        .is_some_and(|id| environment.holds_key(id));
    let resumed_id = resumed_id.filter(|_| !id_holds_key);
    let (usage, codex_total) = resumed_id.map_or((total, None), |_| {
        (total.less_baseline(&call.codex_baseline), Some(total))
    });
    let reported = started
        .filter(|_| !id_holds_key)
        .or_else(|| resumed_id.map(str::to_owned));
    Read {
        answer: answer.trim().to_owned(),
        reported,
        id_holds_key,
        usage,
        spending: codex_spending(&ran.stdout),
        codex_total,
        error_result: false,
        key_left,
    }
}

/// Classify a `create-chat` that gave no chat id. One that exited 0 reported
/// no session (rule 3), not a failure of status 1.
fn end_without_answer(call: &PanelCall<'_>, ran: &Ran) -> Outcome {
    if ran.stopped {
        return Outcome::Stopped;
    }
    if ran.status == Some(0) && !ran.timed_out && ran.failed.is_none() {
        return Outcome::NoSession;
    }
    classify(&CallEnd {
        status: ran.status.filter(|code| *code != 0).or(Some(1)),
        timed_out: ran.timed_out,
        seconds: &call.limits.probe.text,
        resumed: None,
        error_result: true,
        answer: "",
        error_text: &ran.stderr,
        runner_error: ran.failed.as_deref(),
    })
}

fn build_argv(
    call: &PanelCall<'_>,
    workdir: &str,
    last_message: &Path,
    session: Option<&VendorSessionHandle>,
) -> Result<VendorArgv, PanelCallRefused> {
    let refused = |error: larch_core::VendorArgvError| PanelCallRefused(error.to_string());
    if call.cli == Cli::Opus || call.cli == Cli::Fable {
        return build_claude_panel_argv(call.model, call.effort, workdir, session).map_err(refused);
    }
    let mut request = VendorLaunchRequest::new(
        workdir,
        last_message.to_string_lossy().into_owned(),
        call.prompt,
    );
    request.prompt_via_stdin = true;
    request.codex_env_auth = if call.codex_env_key {
        CodexEnvAuth::Include
    } else {
        CodexEnvAuth::Omit
    };
    request.model_args = if call.cli == Cli::Codex {
        let mut args = vec!["-m".to_owned(), call.model.to_owned()];
        if call.effort != "-" {
            args.push("-c".to_owned());
            args.push(format!("model_reasoning_effort={}", call.effort));
        }
        args
    } else {
        vec!["--model".to_owned(), call.model.to_owned()]
    };
    match (call.cli, session) {
        (Cli::Codex, None) => build_codex_session_argv(&request).map_err(refused),
        (Cli::Codex, Some(handle)) => build_codex_resume_argv(handle, &request).map_err(refused),
        (_, Some(handle)) => build_cursor_ask_resume_argv(handle, &request).map_err(refused),
        (_, None) => Err(PanelCallRefused("a Cursor call needs its chat".to_owned())),
    }
}

async fn run<R: ExternalProcessRunner>(
    runner: &R,
    call: &PanelCall<'_>,
    environment: &PanelEnvironment,
    argv: &VendorArgv,
    name: &str,
    stdin: bool,
    cancellation: &dyn ProcessCancellation,
) -> Result<Ran, PanelCallRefused> {
    let mut request = ProcessRequest::new(
        ExternalProgram::Vendor(argv.program()),
        argv.arguments().iter().map(OsString::from),
        call.workdir.to_path_buf(),
        call.limits.probe.duration,
        call.limits.grace.duration,
        NonZeroUsize::new(CALL_OUTPUT_LIMIT).unwrap_or(NonZeroUsize::MIN),
    )
    .map_err(|error| PanelCallRefused(error.to_string()))?
    // Cursor leaves a worker-server behind in its group after a normal exit.
    .with_group_reaped_on_exit()
    .with_given_environment_only();
    for (key, value) in environment.entries() {
        request = request.with_environment(*key, value.clone());
    }
    if stdin {
        request = request.with_stdin(call.prompt.as_bytes().to_vec());
    }
    let mut ran = Ran {
        status: None,
        stdout: String::new(),
        stdout_truncated: false,
        stderr: String::new(),
        timed_out: false,
        stopped: false,
        failed: None,
        error: None,
    };
    match runner.run(request, cancellation).await {
        Ok(output) => {
            ran.status = output.status().code();
            ran.stdout = String::from_utf8_lossy(output.stdout()).into_owned();
            ran.stdout_truncated = output.stdout_truncated();
            ran.stderr = String::from_utf8_lossy(output.stderr()).into_owned();
        }
        Err(error) => {
            if let Some(output) = error.output() {
                ran.stdout = String::from_utf8_lossy(output.stdout()).into_owned();
                ran.stdout_truncated = output.stdout_truncated();
                ran.stderr = String::from_utf8_lossy(output.stderr()).into_owned();
            }
            ran.error = Some(error.kind());
            match error.kind() {
                ProcessErrorKind::TimedOut => ran.timed_out = true,
                ProcessErrorKind::Cancelled => ran.stopped = true,
                _ => ran.failed = Some(error.message().to_owned()),
            }
        }
    }
    ran.stderr = environment.masked(&ran.stderr);
    // The raw output less the key, kept so a failed call can be read afterwards.
    let stdout = environment.masked(&ran.stdout);
    let _stdout = fs::write(call.output_dir.join(format!("{name}.stdout")), stdout);
    let _stderr = fs::write(call.output_dir.join(format!("{name}.stderr")), &ran.stderr);
    Ok(ran)
}
