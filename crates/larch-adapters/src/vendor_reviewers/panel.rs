//! The live reviewer probe of `/implement-epic`'s review panel (#9176).
//!
//! Each CLI the pins name is probed in a fixed order: installed, logged in,
//! and (for Codex and Cursor) every pinned model listed. Installed and logged
//! in reuse `agent check-reviewers`' pieces: its `PATH` lookup, its isolated
//! Codex home and Codex `OPENAI_API_KEY` rule, its Cursor credential session,
//! and its retry loops with their auth, transient and timeout budgets. Every
//! command runs through the process runner under the probe's own watchdog,
//! which terminates the command's whole process group, TERM then KILL.

use super::{
    CheckReviewersContext, PROBE_OUTPUT_LIMIT, PreparedCursorProbeSession, prepare_codex_home,
    prepare_cursor_probe_session, run_captured, startup_lock,
};
use crate::{
    SecureTempDir,
    accounts::{account_decision, installed_under, require_vendor},
    vendor_auth::{CursorPreflightConfig, VendorAuthContext},
    vendor_lifecycle::StartupLockGuard,
};
use larch_core::{
    CURSOR_PREFLIGHT_AUTH_RC, CURSOR_PREREAD_FAIL_MSG, ChildEnvironment, CodexEnvAuth,
    CodexProbeAttempt, CodexProbeLoop, CursorProbeLoop, ExternalProcessRunner, ExternalProgram,
    PROBE_NO_RETRY_RC, PROBE_TIMEOUT_EXIT_CODE, ProbeRetryLimits, ProbeStep, ProcessCancellation,
    ProcessRequest, VendorProgram, account_vendor,
    accounts::AccountRoute,
    binary_on_path, codex_env_auth_from_key,
    implement_epic::{
        panel_pins::{
            Cli, NO_PIN, PanelPins, ReviewerProbe, check_listed, command_text, first_line,
            newer_models, parse_codex_models, status_attempt_rc, why,
        },
        settings::ProbeLimits,
    },
    parse_cursor_model_list,
    reviewer_panel::panel_variables,
};
use std::{collections::BTreeMap, ffi::OsString, num::NonZeroUsize};

/// Capture ceiling for a model list: `codex debug models` prints each model's
/// instructions, near 1 MB in codex-cli 0.177 (#9430).
const MODEL_LIST_OUTPUT_LIMIT: usize = 16 * 1024 * 1024;

/// Resolved inputs for one panel probe.
#[derive(Clone, Copy, Debug)]
pub struct PanelProbeContext<'a> {
    /// `agent check-reviewers`' inputs: homes, paths, keys, platform.
    pub reviewers: CheckReviewersContext<'a>,
    /// `agent check-reviewers`' retry budgets.
    pub retry_limits: ProbeRetryLimits,
    /// Each command's watchdog and its TERM-to-KILL grace.
    pub limits: &'a ProbeLimits,
    /// What the caller has for a child's environment. A command gets of it
    /// only what [`panel_variables`] allows.
    pub environment: &'a [(ChildEnvironment, OsString)],
    /// Why the selected account can't use a vendor, by registry key.
    pub refused: &'a BTreeMap<&'static str, String>,
}

/// Probe every CLI of the panel, Codex, Cursor, Opus, Fable, in that order.
/// A CLI that can't run is reported, never an error.
pub async fn probe_panel<R: ExternalProcessRunner>(
    runner: &R,
    pins: &PanelPins,
    context: PanelProbeContext<'_>,
    cancellation: &dyn ProcessCancellation,
) -> Vec<ReviewerProbe> {
    let key_live =
        codex_env_auth_from_key(context.reviewers.openai_api_key) == CodexEnvAuth::Include;
    let decision = account_decision(context.reviewers.home);
    let route = if key_live {
        AccountRoute::ApiKey
    } else {
        decision
            .as_ref()
            .ok()
            .and_then(|decision| decision.vendor(Cli::Codex.auth_tool()))
            .map_or(AccountRoute::Unknown, |account| account.route)
    };
    let mut claude: Option<Result<(), String>> = None;
    let mut probes = Vec::new();
    for cli in Cli::ALL {
        let models = pins.models(cli);
        let mut newer = Vec::new();
        let outcome = if models.is_empty() {
            Err(NO_PIN.to_owned())
        } else if let Some(why) = context.refused.get(cli.auth_tool()) {
            Err(why.clone())
        } else if let Err(why) = require_vendor(&decision, cli.program()) {
            Err(why)
        } else if !installed_under(
            &decision,
            account_vendor(cli.program()),
            context.reviewers.path_env,
            || binary_on_path(cli.binary(), context.reviewers.path_env),
        ) {
            Err(why::not_installed(cli.binary()))
        } else {
            match cli {
                Cli::Codex => probe_codex(runner, &models, key_live, context, cancellation)
                    .await
                    .map(|listed| newer = newer_models(&models, &listed)),
                Cli::Cursor => probe_cursor(runner, &models, context, cancellation).await,
                Cli::Opus | Cli::Fable => {
                    // Both are one `claude`: its status is asked once.
                    if claude.is_none() {
                        claude = Some(
                            logged_in(
                                runner,
                                cli,
                                &[],
                                context.retry_limits,
                                context,
                                cancellation,
                            )
                            .await,
                        );
                    }
                    claude.clone().unwrap_or(Ok(()))
                }
            }
        };
        probes.push(ReviewerProbe {
            cli,
            models,
            unavailable: outcome.err(),
            billing: cli.billing(route),
            newer,
        });
    }
    probes
}

async fn probe_codex<R: ExternalProcessRunner>(
    runner: &R,
    models: &[String],
    key_live: bool,
    context: PanelProbeContext<'_>,
    cancellation: &dyn ProcessCancellation,
) -> Result<Vec<String>, String> {
    let home = SecureTempDir::create(context.reviewers.temporary_root, "larch-codex-probe-home-")
        .map_err(|error| format!("codex auth setup failed: {error}"))?;
    prepare_codex_home(
        home.path(),
        context.reviewers.home,
        context.reviewers.openai_api_key,
    )?;
    let environment = [(
        ChildEnvironment::CodexHome,
        home.path().as_os_str().to_owned(),
    )];
    // larch's Codex auth rule: a live OPENAI_API_KEY is the login a call uses.
    if !key_live {
        let lock = startup_lock(
            VendorProgram::Codex,
            context.reviewers.platform,
            context.reviewers.user,
        );
        let _guard = StartupLockGuard::acquire(context.reviewers.temporary_root, &lock);
        logged_in(
            runner,
            Cli::Codex,
            &environment,
            context.retry_limits,
            context,
            cancellation,
        )
        .await?;
    }
    let listed = listed(runner, Cli::Codex, &environment, context, cancellation).await?;
    check_listed(models, &listed, &list_text(Cli::Codex))?;
    Ok(listed)
}

async fn probe_cursor<R: ExternalProcessRunner>(
    runner: &R,
    models: &[String],
    context: PanelProbeContext<'_>,
    cancellation: &dyn ProcessCancellation,
) -> Result<(), String> {
    let preflight_config = CursorPreflightConfig::from_values(
        context.reviewers.platform,
        context.reviewers.cursor_api_key,
        "implement-epic reviewers",
    );
    let lock = startup_lock(
        VendorProgram::Cursor,
        context.reviewers.platform,
        context.reviewers.user,
    );
    let auth_context = VendorAuthContext {
        temporary_root: context.reviewers.temporary_root,
        startup_lock: &lock,
        working_directory: context.reviewers.working_directory,
    };
    let PreparedCursorProbeSession { preflight, session } = prepare_cursor_probe_session(
        runner,
        &preflight_config,
        auth_context,
        context.reviewers.home,
        cancellation,
    )
    .await;
    let mut retry_limits = context.retry_limits;
    if !preflight.ok || preflight.rc == CURSOR_PREFLIGHT_AUTH_RC {
        retry_limits = retry_limits.after_failed_preflight();
    }
    let status = command_text(Cli::Cursor, Cli::Cursor.status_command());
    let Some(session) = session else {
        return Err(why::not_logged_in(&status, CURSOR_PREREAD_FAIL_MSG));
    };
    let environment = session.child_environment();
    let result = async {
        {
            let _guard = StartupLockGuard::acquire(context.reviewers.temporary_root, &lock);
            logged_in(
                runner,
                Cli::Cursor,
                &environment,
                retry_limits,
                context,
                cancellation,
            )
            .await?;
        }
        let listed = listed(runner, Cli::Cursor, &environment, context, cancellation).await?;
        check_listed(models, &listed, &list_text(Cli::Cursor))
    }
    .await;
    let _ = session.close();
    result
}

/// Ask the CLI's status under `agent check-reviewers`' retry loops: logged in,
/// or why not.
async fn logged_in<R: ExternalProcessRunner>(
    runner: &R,
    cli: Cli,
    environment: &[(ChildEnvironment, OsString)],
    retry_limits: ProbeRetryLimits,
    context: PanelProbeContext<'_>,
    cancellation: &dyn ProcessCancellation,
) -> Result<(), String> {
    let arguments = cli.status_command();
    let command = command_text(cli, arguments);
    let mut codex_loop = CodexProbeLoop::new(retry_limits);
    let mut other_loop = CursorProbeLoop::new(retry_limits);
    loop {
        let ran = run(
            runner,
            cli,
            arguments,
            environment,
            context,
            PROBE_OUTPUT_LIMIT,
            cancellation,
        )
        .await;
        let rc = match &ran {
            Ran::Exited {
                code,
                stdout,
                stderr,
                ..
            } => status_attempt_rc(cli, *code, stdout, stderr),
            Ran::TimedOut => PROBE_TIMEOUT_EXIT_CODE,
            Ran::Failed(_) => PROBE_NO_RETRY_RC,
        };
        let step = if cli == Cli::Codex {
            codex_loop.observe(CodexProbeAttempt::from_exit(rc))
        } else {
            other_loop.observe(rc)
        };
        let ProbeStep::Stop(conclusion) = step else {
            continue;
        };
        if conclusion.present() {
            return Ok(());
        }
        return Err(match ran {
            Ran::TimedOut => why::timed_out(&command, &context.limits.probe.text),
            Ran::Failed(error) => why::failed(&command, &error),
            Ran::Exited { stdout, stderr, .. } => {
                why::not_logged_in(&command, &format!("{stdout}\n{stderr}"))
            }
        });
    }
}

fn list_text(cli: Cli) -> String {
    command_text(cli, cli.list_command().unwrap_or_default())
}

/// Read the CLI's model list once.
async fn listed<R: ExternalProcessRunner>(
    runner: &R,
    cli: Cli,
    environment: &[(ChildEnvironment, OsString)],
    context: PanelProbeContext<'_>,
    cancellation: &dyn ProcessCancellation,
) -> Result<Vec<String>, String> {
    let command = list_text(cli);
    let arguments = cli.list_command().unwrap_or_default();
    let ran = run(
        runner,
        cli,
        arguments,
        environment,
        context,
        MODEL_LIST_OUTPUT_LIMIT,
        cancellation,
    )
    .await;
    match ran {
        Ran::TimedOut => Err(why::timed_out(&command, &context.limits.probe.text)),
        Ran::Failed(error) => Err(why::failed(&command, &error)),
        Ran::Exited {
            code,
            stdout,
            stderr,
            ..
        } if code != 0 => {
            let detail = first_line(&stderr)
                .or_else(|| first_line(&stdout))
                .unwrap_or_else(|| format!("exit {code}"));
            Err(why::failed(&command, &detail))
        }
        Ran::Exited {
            stdout_truncated: true,
            ..
        } => Err(why::failed(&command, "its output passed 16 MiB")),
        Ran::Exited { stdout, .. } => {
            let models = if cli == Cli::Codex {
                parse_codex_models(&stdout)
            } else {
                parse_cursor_model_list(&stdout).map(|ids| ids.into_iter().collect())
            };
            models.ok_or_else(|| why::failed(&command, "its output is no model list"))
        }
    }
}

/// How one probe command ended.
enum Ran {
    Exited {
        code: i32,
        stdout: String,
        stderr: String,
        stdout_truncated: bool,
    },
    TimedOut,
    Failed(String),
}

async fn run<R: ExternalProcessRunner>(
    runner: &R,
    cli: Cli,
    arguments: &[&str],
    environment: &[(ChildEnvironment, OsString)],
    context: PanelProbeContext<'_>,
    output_limit: usize,
    cancellation: &dyn ProcessCancellation,
) -> Ran {
    let program = match cli {
        Cli::Codex => VendorProgram::Codex,
        Cli::Cursor => VendorProgram::Cursor,
        Cli::Opus | Cli::Fable => VendorProgram::Claude,
    };
    let request = match ProcessRequest::new(
        ExternalProgram::Vendor(program),
        arguments.iter().map(OsString::from),
        context.reviewers.working_directory.to_path_buf(),
        context.limits.probe.duration,
        context.limits.grace.duration,
        NonZeroUsize::new(output_limit).unwrap_or(NonZeroUsize::MIN),
    ) {
        Ok(request) => {
            let request = panel_variables(context.environment).into_iter().fold(
                request.with_given_environment_only(),
                |request, (key, value)| request.with_environment(key, value),
            );
            // The CLI runs where `binary_on_path` looked for it.
            let request = request.with_environment(ChildEnvironment::Home, context.reviewers.home);
            let request = match context.reviewers.path_env {
                Some(path) => request.with_environment(ChildEnvironment::Path, path),
                None => request,
            };
            environment.iter().fold(request, |request, (key, value)| {
                request.with_environment(*key, value.clone())
            })
        }
        Err(error) => return Ran::Failed(error.to_string()),
    };
    let (outcome, stdout_truncated) = run_captured(runner, request, cancellation).await;
    if outcome.timed_out {
        Ran::TimedOut
    } else {
        Ran::Exited {
            code: outcome.returncode,
            stdout: outcome.stdout,
            stderr: outcome.stderr,
            stdout_truncated,
        }
    }
}
