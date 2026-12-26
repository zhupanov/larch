//! Live `check_reviewers` probe orchestration and Cursor model-list spawning.
//!
//! Credentials and vendor executables never touch this process environment.
//! Probe children receive typed [`ChildEnvironment`] overlays on an approved
//! [`ProcessRequest`] only.

use crate::{
    SecureTempDir, TemporaryRoot,
    accounts::{account_decision, evidence_scope, installed_under, require_vendor},
    codex_home::populate_home,
    vendor_auth::{
        CursorPreflightConfig, CursorProbeSession, CursorTokenPreread, ProbeCache,
        VendorAuthContext, cursor_auth_preflight, cursor_preread_service_token,
    },
    vendor_lifecycle::{StartupLockConfig, StartupLockGuard},
};
use larch_core::{
    CODEX_REVIEW_MODEL_DEFAULT, CURSOR_MODEL_LIST_ARGV, CURSOR_PREFLIGHT_AUTH_RC,
    CheckReviewersConfig, CheckReviewersResult, ChildEnvironment, CodexEnvAuth, CodexModelRole,
    CodexProbeAttempt, CodexProbeLoop, CursorModelListOutcome, CursorProbeLoop,
    ExternalProcessRunner, ExternalProgram, ModelTool, PROBE_NO_RETRY_RC, PROBE_TIMEOUT_EXIT_CODE,
    ProbeStep, ProbeTtl, ProcessCancellation, ProcessErrorKind, ProcessRequest, VendorProgram,
    account_vendor, binary_on_path, codex_auth_args, codex_env_auth_from_key, codex_probe_identity,
    cursor_probe_identity, detect_codex_cli_gate, external_auth_verdict, extract_model_from_argv,
    probe_attempt_rc, resolve_model_args,
};
use std::{
    collections::BTreeMap, ffi::OsString, fs, num::NonZeroUsize, path::Path, time::Duration,
};

mod panel;
mod panel_call;

pub use panel::{PanelProbeContext, probe_panel};
pub use panel_call::{PanelCall, PanelCallRefused, PanelCallResult, run_panel_call};

/// Bounded capture ceiling for one probe or model-list child.
const PROBE_OUTPUT_LIMIT: usize = 256 * 1024;

/// Bounded shutdown grace for one probe or model-list child.
const PROBE_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// Cursor probe prompt matching the Python check-reviewers child.
const CURSOR_PROBE_PROMPT: &str = " /max-mode on. Prompt: Respond with OK";

/// Codex probe prompt matching the Python check-reviewers child.
const CODEX_PROBE_PROMPT: &str = "Respond with OK";

/// Resolved inputs for one `check_reviewers` run.
#[derive(Clone, Copy, Debug)]
pub struct CheckReviewersContext<'a> {
    /// Temporary root owning probe homes, locks, and the probe cache.
    pub temporary_root: &'a TemporaryRoot,
    /// Operator home used to source `~/.codex` and `~/.cursor` material.
    pub home: &'a Path,
    /// Absolute working directory for probe children.
    pub working_directory: &'a Path,
    /// `PATH` value used for binary discovery (never applied to this process).
    pub path_env: Option<&'a str>,
    /// Optional user component for probe-cache and startup-lock basenames.
    pub user: Option<&'a str>,
    /// Optional live `OPENAI_API_KEY` for Codex env-key auth.
    pub openai_api_key: Option<&'a str>,
    /// Optional live `CURSOR_API_KEY` for Cursor preflight / injection.
    pub cursor_api_key: Option<&'a str>,
    /// `uname`-style platform name (`Darwin`, `Linux`, …).
    pub platform: &'a str,
    /// Environment map for [`resolve_model_args`] (never applied to this process).
    pub env_map: &'a BTreeMap<String, String>,
}

/// Resolved inputs for one authenticated Cursor model-list run.
#[derive(Clone, Copy, Debug)]
pub struct CursorModelListContext<'a> {
    /// Temporary root owning the isolated Cursor configuration directory.
    pub temporary_root: &'a TemporaryRoot,
    /// Operator home used to source the Cursor CLI configuration.
    pub home: &'a Path,
    /// Absolute working directory for the model-list child.
    pub working_directory: &'a Path,
    /// Optional user component for the shared vendor startup lock.
    pub user: Option<&'a str>,
    /// Optional live `CURSOR_API_KEY` for Cursor preflight and injection.
    pub cursor_api_key: Option<&'a str>,
    /// `uname`-style platform name (`Darwin`, `Linux`, …).
    pub platform: &'a str,
    /// Stable caller identity for Cursor preflight diagnostics.
    pub caller: &'a str,
}

/// Probe Codex and Cursor availability, reusing fresh stamps when present.
pub async fn check_reviewers<R: ExternalProcessRunner>(
    runner: &R,
    config: &CheckReviewersConfig,
    context: CheckReviewersContext<'_>,
    cancellation: &dyn ProcessCancellation,
) -> CheckReviewersResult {
    let cache = ProbeCache::new(
        context.temporary_root.clone(),
        context.user,
        ProbeTtl::from_seconds(config.ttl_seconds, config.negative_ttl_seconds),
    );
    let decision = account_decision(context.home);
    let found = |program: VendorProgram| {
        installed_under(&decision, account_vendor(program), context.path_env, || {
            binary_on_path(program.executable(), context.path_env)
        })
    };
    let codex_binary_found = found(VendorProgram::Codex);
    let cursor_binary_found = found(VendorProgram::Cursor);
    let scope = |program| evidence_scope(&decision, program, context.path_env);
    let configured = |program| require_vendor(&decision, program).is_ok();

    let (cursor_present, cursor_probe_timed_out) =
        if configured(VendorProgram::Cursor) && cursor_binary_found && !config.skip_cursor_probe {
            let cache = cache.for_account(&scope(VendorProgram::Cursor));
            probe_cursor(runner, config, context, &cache, cancellation).await
        } else {
            (false, false)
        };

    let (codex_present, codex_probe_timed_out, codex_gate_detail) =
        if configured(VendorProgram::Codex) && codex_binary_found && !config.skip_codex_probe {
            let cache = cache.for_account(&scope(VendorProgram::Codex));
            probe_codex(runner, config, context, &cache, cancellation).await
        } else {
            (false, false, None)
        };

    CheckReviewersResult::new(
        codex_binary_found,
        cursor_binary_found,
        codex_present,
        cursor_present,
        codex_probe_timed_out,
        cursor_probe_timed_out,
        codex_gate_detail,
    )
}

/// Spawn `cursor agent models` and capture the list outcome.
pub async fn run_cursor_model_list<R: ExternalProcessRunner>(
    runner: &R,
    context: CursorModelListContext<'_>,
    timeout: Duration,
    cancellation: &dyn ProcessCancellation,
) -> CursorModelListOutcome {
    let preflight_config = CursorPreflightConfig::from_values(
        context.platform,
        context.cursor_api_key,
        context.caller,
    );
    let startup_lock = startup_lock(VendorProgram::Cursor, context.platform, context.user);
    let auth_context = VendorAuthContext {
        temporary_root: context.temporary_root,
        startup_lock: &startup_lock,
        working_directory: context.working_directory,
    };
    let prepared = prepare_cursor_probe_session(
        runner,
        &preflight_config,
        auth_context,
        context.home,
        cancellation,
    )
    .await;
    let Some(session) = prepared.session else {
        return cursor_model_list_session_failure();
    };
    let outcome = run_cursor_model_list_in_session(
        runner,
        context.working_directory,
        &session,
        timeout,
        cancellation,
    )
    .await;
    let _ = session.close();
    outcome
}

async fn run_cursor_model_list_in_session<R: ExternalProcessRunner>(
    runner: &R,
    working_directory: &Path,
    session: &CursorProbeSession,
    timeout: Duration,
    cancellation: &dyn ProcessCancellation,
) -> CursorModelListOutcome {
    let Ok(request) = ProcessRequest::new(
        ExternalProgram::Vendor(VendorProgram::Cursor),
        CURSOR_MODEL_LIST_ARGV.map(OsString::from),
        working_directory.to_path_buf(),
        timeout,
        PROBE_SHUTDOWN_GRACE,
        NonZeroUsize::new(PROBE_OUTPUT_LIMIT).unwrap_or(NonZeroUsize::MIN),
    ) else {
        return CursorModelListOutcome {
            returncode: 1,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
        };
    };
    let mut request = request;
    for (key, value) in session.child_environment() {
        request = request.with_environment(key, value);
    }
    run_outcome(runner, request, cancellation).await
}

/// Run one probe child: its exit code and output, `124` and nothing when it
/// timed out, `1` and nothing when it could not run.
async fn run_outcome<R: ExternalProcessRunner>(
    runner: &R,
    request: ProcessRequest,
    cancellation: &dyn ProcessCancellation,
) -> CursorModelListOutcome {
    run_captured(runner, request, cancellation).await.0
}

/// [`run_outcome`], and whether the child's stdout passed the request's
/// output limit.
async fn run_captured<R: ExternalProcessRunner>(
    runner: &R,
    request: ProcessRequest,
    cancellation: &dyn ProcessCancellation,
) -> (CursorModelListOutcome, bool) {
    let outcome = match runner.run(request, cancellation).await {
        Ok(output) => {
            return (
                CursorModelListOutcome {
                    returncode: output.status().code().unwrap_or(1),
                    stdout: String::from_utf8_lossy(output.stdout()).into_owned(),
                    stderr: String::from_utf8_lossy(output.stderr()).into_owned(),
                    timed_out: false,
                },
                output.stdout_truncated(),
            );
        }
        Err(error) if error.kind() == ProcessErrorKind::TimedOut => CursorModelListOutcome {
            returncode: PROBE_TIMEOUT_EXIT_CODE,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: true,
        },
        Err(_) => CursorModelListOutcome {
            returncode: 1,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
        },
    };
    (outcome, false)
}

fn cursor_model_list_session_failure() -> CursorModelListOutcome {
    CursorModelListOutcome {
        returncode: 1,
        stdout: String::new(),
        stderr: "cursor model-list could not prepare an authenticated session\n".to_owned(),
        timed_out: false,
    }
}

/// Prepare an isolated Codex home for one probe attempt.
///
/// Ports the focused `_prepare_codex_home` path without trusted-instructions.
///
/// # Errors
/// Returns an operator-facing message when directory setup or auth linking fails.
pub fn prepare_codex_home(
    probe_home: &Path,
    operator_home: &Path,
    openai_api_key: Option<&str>,
) -> Result<(), String> {
    let failed = |error: &dyn std::fmt::Display| format!("codex auth setup failed: {error}");
    fs::create_dir_all(probe_home).map_err(|error| failed(&error))?;
    let root = TemporaryRoot::resolve(Some(probe_home)).map_err(|error| failed(&error))?;
    populate_home(
        &root,
        root.path(),
        operator_home,
        None,
        codex_env_auth_from_key(openai_api_key),
    )
    .map_err(|error| error.to_string())
}

async fn probe_cursor<R: ExternalProcessRunner>(
    runner: &R,
    config: &CheckReviewersConfig,
    context: CheckReviewersContext<'_>,
    cache: &ProbeCache,
    cancellation: &dyn ProcessCancellation,
) -> (bool, bool) {
    let model_args = resolve_model_args(
        ModelTool::Cursor,
        false,
        "",
        CodexModelRole::Default,
        context.env_map,
    )
    .map_or_default(|result| result.argv().to_vec());
    let identity = cursor_probe_identity(&extract_model_from_argv(&model_args));
    if let Some(cached) = cache.read_verdict(&identity) {
        return (cached, false);
    }

    let preflight_config = CursorPreflightConfig::from_values(
        context.platform,
        context.cursor_api_key,
        "agent check-reviewers",
    );
    let startup_lock = startup_lock(VendorProgram::Cursor, context.platform, context.user);
    let auth_context = VendorAuthContext {
        temporary_root: context.temporary_root,
        startup_lock: &startup_lock,
        working_directory: context.working_directory,
    };
    let prepared = prepare_cursor_probe_session(
        runner,
        &preflight_config,
        auth_context,
        context.home,
        cancellation,
    )
    .await;
    let mut retry_limits = config.retry_limits;
    if !prepared.preflight.ok || prepared.preflight.rc == CURSOR_PREFLIGHT_AUTH_RC {
        retry_limits = retry_limits.after_failed_preflight();
    }
    let Some(session) = prepared.session else {
        let _ = cache.write_verdict(&identity, false);
        return (false, false);
    };

    let mut loop_state = CursorProbeLoop::new(retry_limits);
    let conclusion = loop {
        let rc = run_one_cursor_probe(
            runner,
            context,
            &session,
            &model_args,
            &startup_lock,
            config.timeout_seconds,
            cancellation,
        )
        .await;
        match loop_state.observe(rc) {
            ProbeStep::Retry => {}
            ProbeStep::Stop(conclusion) => break conclusion,
        }
    };
    let _ = session.close();
    let _ = cache.write_verdict(&identity, conclusion.present());
    (conclusion.present(), conclusion.timed_out())
}

async fn run_one_cursor_probe<R: ExternalProcessRunner>(
    runner: &R,
    context: CheckReviewersContext<'_>,
    session: &CursorProbeSession,
    model_args: &[String],
    startup_lock: &StartupLockConfig,
    timeout_seconds: u64,
    cancellation: &dyn ProcessCancellation,
) -> i32 {
    let mut arguments = vec![
        OsString::from("agent"),
        OsString::from("-p"),
        OsString::from(CURSOR_PROBE_PROMPT),
        OsString::from("--trust"),
        OsString::from("--workspace"),
        OsString::from(context.working_directory.as_os_str()),
    ];
    arguments.extend(model_args.iter().map(OsString::from));

    let Ok(mut request) = ProcessRequest::new(
        ExternalProgram::Vendor(VendorProgram::Cursor),
        arguments,
        context.working_directory.to_path_buf(),
        Duration::from_secs(timeout_seconds.max(1)),
        PROBE_SHUTDOWN_GRACE,
        NonZeroUsize::new(PROBE_OUTPUT_LIMIT).unwrap_or(NonZeroUsize::MIN),
    ) else {
        return PROBE_NO_RETRY_RC;
    };
    for (key, value) in session.child_environment() {
        request = request.with_environment(key, value);
    }

    let _guard = StartupLockGuard::acquire(context.temporary_root, startup_lock);
    match runner.run(request, cancellation).await {
        Ok(output) => {
            let exit_code = output.status().code().unwrap_or(1);
            if exit_code == 0 {
                return 0;
            }
            let stdout = String::from_utf8_lossy(output.stdout());
            let stderr = String::from_utf8_lossy(output.stderr());
            let verdict = external_auth_verdict("cursor", [stdout.as_ref(), stderr.as_ref()]);
            probe_attempt_rc(exit_code, false, verdict)
        }
        Err(error) if error.kind() == ProcessErrorKind::TimedOut => PROBE_TIMEOUT_EXIT_CODE,
        Err(_) => 1,
    }
}

async fn probe_codex<R: ExternalProcessRunner>(
    runner: &R,
    config: &CheckReviewersConfig,
    context: CheckReviewersContext<'_>,
    cache: &ProbeCache,
    cancellation: &dyn ProcessCancellation,
) -> (bool, bool, Option<larch_core::CodexGateDetail>) {
    let model_result = resolve_model_args(
        ModelTool::Codex,
        true,
        "",
        CodexModelRole::Review,
        context.env_map,
    );
    let (model_args, resolved_model) = model_result.map_or_else(
        |_| (Vec::new(), "unknown".to_owned()),
        |result| {
            let model = extract_model_from_argv(result.argv());
            let model = if model.is_empty() {
                CODEX_REVIEW_MODEL_DEFAULT.to_owned()
            } else {
                model
            };
            (result.argv().to_vec(), model)
        },
    );
    let auth = codex_env_auth_from_key(context.openai_api_key);
    let identity = codex_probe_identity(auth, &resolved_model);
    let ttl = ProbeTtl::from_seconds(config.ttl_seconds, config.negative_ttl_seconds);

    if let Some(cached) = cache.read_verdict(&identity) {
        let gate = if cached {
            None
        } else {
            cache.read_gate_detail(&identity, ttl.immediate_gate_max_age())
        };
        return (cached, false, gate);
    }

    let _lock = cache.update_lock(&identity).ok();
    if let Some(cached) = cache.read_verdict(&identity) {
        let gate = if cached {
            None
        } else {
            cache.read_gate_detail(&identity, ttl.immediate_gate_max_age())
        };
        return (cached, false, gate);
    }

    if model_args.is_empty() && resolved_model == "unknown" {
        let _ = cache.write_verdict(&identity, false);
        let _ = cache.clear_gate_detail(&identity);
        return (false, false, None);
    }

    let startup_lock = startup_lock(VendorProgram::Codex, context.platform, context.user);
    let mut loop_state = CodexProbeLoop::new(config.retry_limits);
    let (conclusion, gate_detail) = loop {
        let attempt = run_one_codex_probe(
            runner,
            context,
            &model_args,
            &resolved_model,
            auth,
            &startup_lock,
            config.timeout_seconds,
            cancellation,
        )
        .await;
        match loop_state.observe(attempt) {
            ProbeStep::Retry => {}
            ProbeStep::Stop(conclusion) => {
                break (conclusion, loop_state.gate_detail().cloned());
            }
        }
    };

    let _ = cache.write_verdict(&identity, conclusion.present());
    if let Some(ref detail) = gate_detail {
        let _ = cache.write_gate_detail(&identity, detail);
    } else {
        let _ = cache.clear_gate_detail(&identity);
    }
    (conclusion.present(), conclusion.timed_out(), gate_detail)
}

#[allow(clippy::too_many_arguments)] // mirrors the Python one-shot Codex probe surface
async fn run_one_codex_probe<R: ExternalProcessRunner>(
    runner: &R,
    context: CheckReviewersContext<'_>,
    model_args: &[String],
    resolved_model: &str,
    auth: CodexEnvAuth,
    startup_lock: &StartupLockConfig,
    timeout_seconds: u64,
    cancellation: &dyn ProcessCancellation,
) -> CodexProbeAttempt {
    let Ok(codex_home) = SecureTempDir::create(context.temporary_root, "larch-codex-probe-home-")
    else {
        return CodexProbeAttempt::from_exit(PROBE_NO_RETRY_RC);
    };
    if prepare_codex_home(codex_home.path(), context.home, context.openai_api_key).is_err() {
        return CodexProbeAttempt::from_exit(PROBE_NO_RETRY_RC);
    }

    let mut arguments = vec![
        OsString::from("exec"),
        OsString::from("--sandbox"),
        OsString::from("read-only"),
        OsString::from("-C"),
        OsString::from(context.working_directory.as_os_str()),
    ];
    arguments.extend(model_args.iter().map(OsString::from));
    arguments.extend(codex_auth_args(auth).into_iter().map(OsString::from));
    arguments.push(OsString::from("--"));
    arguments.push(OsString::from(CODEX_PROBE_PROMPT));

    let Ok(mut request) = ProcessRequest::new(
        ExternalProgram::Vendor(VendorProgram::Codex),
        arguments,
        context.working_directory.to_path_buf(),
        Duration::from_secs(timeout_seconds.max(1)),
        PROBE_SHUTDOWN_GRACE,
        NonZeroUsize::new(PROBE_OUTPUT_LIMIT).unwrap_or(NonZeroUsize::MIN),
    ) else {
        return CodexProbeAttempt::from_exit(PROBE_NO_RETRY_RC);
    };
    request = request.with_environment(ChildEnvironment::CodexHome, codex_home.path().as_os_str());
    if let (CodexEnvAuth::Include, Some(key)) = (auth, context.openai_api_key) {
        request = request.with_environment(ChildEnvironment::OpenAiApiKey, key);
    }

    let _guard = StartupLockGuard::acquire(context.temporary_root, startup_lock);
    let (exit_code, timed_out, stdout, stderr) = match runner.run(request, cancellation).await {
        Ok(output) => (
            output.status().code().unwrap_or(1),
            false,
            String::from_utf8_lossy(output.stdout()).into_owned(),
            String::from_utf8_lossy(output.stderr()).into_owned(),
        ),
        Err(error) if error.kind() == ProcessErrorKind::TimedOut => {
            (PROBE_TIMEOUT_EXIT_CODE, true, String::new(), String::new())
        }
        Err(_) => (1, false, String::new(), String::new()),
    };

    let diagnostics = format!("{stdout}\n{stderr}");
    if let Some(detail) = detect_codex_cli_gate(&diagnostics, resolved_model) {
        return CodexProbeAttempt::from_gate(detail);
    }
    let verdict = external_auth_verdict("codex", [stdout.as_ref(), stderr.as_ref()]);
    CodexProbeAttempt::from_exit(probe_attempt_rc(exit_code, timed_out, verdict))
}

struct PreparedCursorProbeSession {
    preflight: larch_core::ReviewAuthVerdict,
    session: Option<CursorProbeSession>,
}

async fn prepare_cursor_probe_session<R: ExternalProcessRunner>(
    runner: &R,
    preflight_config: &CursorPreflightConfig,
    auth_context: VendorAuthContext<'_>,
    home: &Path,
    cancellation: &dyn ProcessCancellation,
) -> PreparedCursorProbeSession {
    let preflight =
        cursor_auth_preflight(runner, preflight_config, auth_context, cancellation).await;
    let preread =
        cursor_preread_service_token(runner, preflight_config, auth_context, cancellation).await;
    let session = match preread {
        CursorTokenPreread::Proceed(credential) => {
            CursorProbeSession::open(auth_context.temporary_root, home, credential).ok()
        }
        CursorTokenPreread::Unreadable => None,
    };
    PreparedCursorProbeSession { preflight, session }
}

fn startup_lock(program: VendorProgram, platform: &str, user: Option<&str>) -> StartupLockConfig {
    StartupLockConfig::from_values(program, platform, user, None, None, Some("0")).unwrap_or_else(
        |_| {
            StartupLockConfig::from_values(program, platform, Some("larch"), None, None, Some("0"))
                .expect("fallback startup lock config")
        },
    )
}
