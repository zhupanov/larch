//! Shared resolver for a Rust command that must call another production
//! command through the verified plugin bootstrap.
//!
//! The migration intentionally has a small number of composition commands that
//! reuse an already-owned verb.  They must not guess at `bin/larch`: the shell
//! bootstrap owns first-use installation and version verification.

use crate::process_scope::env;
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::Duration,
};

use larch_core::{
    ChildEnvironment, ExternalProgram, LarchProgram, ProcessOutput, ProcessRequest,
    is_valid_plugin_root_value,
};

use crate::checks_run_commands::CALLER_ENVIRONMENT;
use crate::child_process::{
    ShutdownScope, bounded_request, bounded_request_in, run_bounded, run_bounded_in, run_watched,
};

const PLUGIN_ROOT_ENV: &str = "CLAUDE_PLUGIN_ROOT";
const VERIFIED_LARCH_TIMEOUT: Duration = Duration::from_secs(600);
const VERIFIED_LARCH_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
const VERIFIED_LARCH_OUTPUT_LIMIT: usize = 256 * 1024;

/// Session-derived child environment used by later nested Rust commands.
static SESSION_ENVIRONMENT: Mutex<Vec<(ChildEnvironment, OsString)>> = Mutex::new(Vec::new());

/// Publish session-derived rows for later verified larch subprocesses.
pub fn publish_session_environment(rows: Vec<(ChildEnvironment, OsString)>) {
    *SESSION_ENVIRONMENT
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = rows;
}

fn session_environment() -> Vec<(ChildEnvironment, OsString)> {
    SESSION_ENVIRONMENT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Explicit context read by the current nested larch composition graph.
///
/// The shared runner clears every other ambient variable, while this allowlist
/// preserves session placement, operator-selected storage, model, probe, issue
/// cap and idle-sleep settings, and the storage and vendor credentials that the
/// previously inherited first-party call used. Only a nested larch receives
/// these rows; they never join [`ChildEnvironment::production`].
pub const VERIFIED_LARCH_CONTEXT: &[ChildEnvironment] = &[
    ChildEnvironment::AnthropicApiKey,
    ChildEnvironment::AwsProfile,
    ChildEnvironment::AwsConfigFile,
    ChildEnvironment::AwsSharedCredentialsFile,
    ChildEnvironment::AwsAccessKeyId,
    ChildEnvironment::AwsSecretAccessKey,
    ChildEnvironment::AwsSessionToken,
    ChildEnvironment::AwsRegion,
    ChildEnvironment::AwsDefaultRegion,
    ChildEnvironment::LarchR2AccountId,
    ChildEnvironment::LarchR2Endpoint,
    ChildEnvironment::LarchStorageBaseUri,
    ChildEnvironment::LarchLogsUri,
    ChildEnvironment::GoogleApplicationCredentials,
    ChildEnvironment::ClaudeCodePromptCacheTtl,
    ChildEnvironment::ClaudePluginData,
    ChildEnvironment::ClaudePluginOptionCodexEffort,
    ChildEnvironment::ClaudePluginOptionCodexModel,
    ChildEnvironment::ClaudePluginOptionCursorModel,
    ChildEnvironment::ClaudeProjectDir,
    ChildEnvironment::ClaudeSubprocessHookExempt,
    ChildEnvironment::CodexHome,
    ChildEnvironment::CursorApiKey,
    ChildEnvironment::CursorConfigDir,
    ChildEnvironment::DesignTmpdir,
    ChildEnvironment::GhConfigDir,
    ChildEnvironment::ImplementTmpdir,
    ChildEnvironment::LarchBinary,
    ChildEnvironment::LarchClaudePid,
    ChildEnvironment::LarchClaudeSourceFile,
    ChildEnvironment::LarchCodexEffort,
    ChildEnvironment::LarchCodexFixModel,
    ChildEnvironment::LarchCodexModel,
    ChildEnvironment::LarchCodexReviewModel,
    ChildEnvironment::LarchCodexVoteModel,
    ChildEnvironment::LarchCursorModel,
    ChildEnvironment::LarchReviewerPrune,
    ChildEnvironment::LarchReviewerStragglerMultiple,
    ChildEnvironment::LarchReviewerStragglerFloorSeconds,
    ChildEnvironment::LarchReviewerStragglerMaxSeconds,
    ChildEnvironment::LarchUniqueFinderBonus,
    ChildEnvironment::LarchExternalAuthRetries,
    ChildEnvironment::LarchExternalHealthCheckTimeout,
    ChildEnvironment::LarchProbeNegativeTtlSeconds,
    ChildEnvironment::LarchProbeRetries,
    ChildEnvironment::LarchProbeTimeoutRetries,
    ChildEnvironment::LarchProbeTimeoutSeconds,
    ChildEnvironment::LarchProbeTtlSeconds,
    ChildEnvironment::LarchQuietDisable,
    ChildEnvironment::LarchRenderCacheDir,
    ChildEnvironment::LarchTimingLedger,
    ChildEnvironment::LarchTimingSkill,
    ChildEnvironment::LarchTokenLedger,
    ChildEnvironment::LarchTokenSessionId,
    ChildEnvironment::LarchStatuslineDisable,
    ChildEnvironment::NoOpenBrowser,
    ChildEnvironment::OpenAiApiKey,
    ChildEnvironment::RepoRoot,
    ChildEnvironment::ResearchTmpdir,
    ChildEnvironment::ReviewTmpdir,
    ChildEnvironment::SessionEnvPath,
    ChildEnvironment::SessionTmpdir,
    ChildEnvironment::XdgCacheHome,
    ChildEnvironment::XdgConfigHome,
    ChildEnvironment::XdgStateHome,
    ChildEnvironment::OosIssuesPerRunCap,
    ChildEnvironment::OosFileConflictClusterCap,
    ChildEnvironment::OosFileConflictGlobalCap,
    ChildEnvironment::LarchBgjobCaffeinate,
];

/// Reduce a composed process result to `(exit_code, stdout)`.
///
/// Nested-composition callers that branch on a verified larch command's exit
/// code and captured stdout share this projection: a missing exit code and a
/// start failure both read as `1`.
#[must_use]
pub fn code_and_stdout(result: Result<ProcessOutput, String>) -> (i32, String) {
    match result {
        Ok(output) => (
            output.status().code().unwrap_or(1),
            String::from_utf8_lossy(output.stdout()).into_owned(),
        ),
        Err(_error) => (1, String::new()),
    }
}

/// Resolve and run the verified larch entrypoint with the supplied command.
///
/// # Errors
///
/// Returns a concise diagnostic when the active plugin root is unavailable or
/// the bootstrap process cannot be started. A non-zero child exit is returned
/// in [`ProcessOutput`] so the caller can preserve that command's own contract.
pub fn run_verified_larch(arguments: &[OsString]) -> Result<ProcessOutput, String> {
    run_verified_larch_with_environment(arguments, &[])
}

/// Run verified larch with a caller-owned deadline for a composed phase.
///
/// # Errors
/// Returns the same resolution and process errors as [`run_verified_larch`].
pub fn run_verified_larch_with_timeout(
    arguments: &[OsString],
    timeout: Duration,
) -> Result<ProcessOutput, String> {
    run_verified_larch_with_options(arguments, &[], timeout)
}

/// Run verified larch with explicitly scoped environment overrides.
///
/// # Errors
/// Returns the same resolution and process errors as [`run_verified_larch`].
pub fn run_verified_larch_with_environment(
    arguments: &[OsString],
    environment: &[(ChildEnvironment, OsString)],
) -> Result<ProcessOutput, String> {
    run_verified_larch_with_options(arguments, environment, VERIFIED_LARCH_TIMEOUT)
}

/// Run verified larch from a caller-selected plugin root with explicitly
/// scoped environment overrides.
///
/// # Errors
/// Returns a concise diagnostic when `plugin_root` is not an absolute,
/// resolvable directory or the bootstrap process cannot be started.
pub fn run_verified_larch_from_root_with_environment(
    plugin_root: &Path,
    arguments: &[OsString],
    environment: &[(ChildEnvironment, OsString)],
) -> Result<ProcessOutput, String> {
    let root = validate_verified_plugin_root(plugin_root)?;
    run_verified_larch_at_root(&root, arguments, environment, None, VERIFIED_LARCH_TIMEOUT)
}

pub fn run_verified_larch_with_options(
    arguments: &[OsString],
    environment: &[(ChildEnvironment, OsString)],
    timeout: Duration,
) -> Result<ProcessOutput, String> {
    run_verified_larch_at(arguments, environment, None, timeout)
}

/// Run verified larch from a caller-validated repository directory.
///
/// # Errors
/// Returns the same resolution and process errors as
/// [`run_verified_larch_with_options`].
pub fn run_verified_larch_with_options_in(
    arguments: &[OsString],
    environment: &[(ChildEnvironment, OsString)],
    working_directory: &Path,
    timeout: Duration,
) -> Result<ProcessOutput, String> {
    run_verified_larch_at(arguments, environment, Some(working_directory), timeout)
}

fn run_verified_larch_at(
    arguments: &[OsString],
    environment: &[(ChildEnvironment, OsString)],
    working_directory: Option<&Path>,
    timeout: Duration,
) -> Result<ProcessOutput, String> {
    let root = plugin_root()?;
    run_verified_larch_at_root(&root, arguments, environment, working_directory, timeout)
}

/// Forward every set [`VERIFIED_LARCH_CONTEXT`] key from the current process.
///
/// Callers apply this before explicit overrides so site-specific rows still win.
#[must_use]
pub fn with_verified_larch_context(mut request: ProcessRequest) -> ProcessRequest {
    // A check that a nested `checks run` starts finds its tools by the second list.
    for key in VERIFIED_LARCH_CONTEXT.iter().chain(&CALLER_ENVIRONMENT) {
        if let Some(value) = env::var_os(key.name()) {
            request = request.with_environment(*key, value);
        }
    }
    request
}

/// Run verified larch for a wait that can take hours: its stderr is shown as it comes, and
/// the output has only its stdout.
///
/// # Errors
/// Returns the same resolution and process errors as
/// [`run_verified_larch_with_options`].
pub fn run_verified_larch_watched(
    arguments: &[OsString],
    environment: &[(ChildEnvironment, OsString)],
    timeout: Duration,
) -> Result<ProcessOutput, String> {
    let request = verified_request(&plugin_root()?, arguments, environment, None, timeout)?;
    run_watched(request, Box::new(std::io::stderr())).map_err(|error| not_started(&error))
}

/// Run verified larch in `working_directory` until its end, `timeout` or the end of `scope`.
///
/// # Errors
/// Returns the same resolution and process errors as
/// [`run_verified_larch_with_options`].
pub fn run_verified_larch_in_scope(
    arguments: &[OsString],
    environment: &[(ChildEnvironment, OsString)],
    working_directory: &Path,
    timeout: Duration,
    scope: &ShutdownScope,
) -> Result<ProcessOutput, String> {
    let root = plugin_root()?;
    let request = verified_request(
        &root,
        arguments,
        environment,
        Some(working_directory),
        timeout,
    )?;
    run_bounded_in(request, scope).map_err(|error| not_started(error.message()))
}

fn not_started(error: &str) -> String {
    format!("could not start verified larch entrypoint: {error}")
}

fn run_verified_larch_at_root(
    root: &Path,
    arguments: &[OsString],
    environment: &[(ChildEnvironment, OsString)],
    working_directory: Option<&Path>,
    timeout: Duration,
) -> Result<ProcessOutput, String> {
    let request = verified_request(root, arguments, environment, working_directory, timeout)?;
    run_bounded(request).map_err(|error| not_started(&error))
}

fn verified_request(
    root: &Path,
    arguments: &[OsString],
    environment: &[(ChildEnvironment, OsString)],
    working_directory: Option<&Path>,
    timeout: Duration,
) -> Result<ProcessRequest, String> {
    let script = root.join("scripts").join("larch.sh");
    if !script.is_file() || script.is_symlink() {
        return Err("CLAUDE_PLUGIN_ROOT does not contain a safe scripts/larch.sh".to_owned());
    }
    let program = LarchProgram::bootstrap(root)
        .map_err(|error| format!("could not select verified larch entrypoint: {error}"))?;
    let mut request = match working_directory {
        Some(directory) => bounded_request_in(
            ExternalProgram::Larch(program),
            arguments.iter().cloned(),
            directory,
            timeout,
            VERIFIED_LARCH_SHUTDOWN_GRACE,
            VERIFIED_LARCH_OUTPUT_LIMIT,
        ),
        None => bounded_request(
            ExternalProgram::Larch(program),
            arguments.iter().cloned(),
            timeout,
            VERIFIED_LARCH_SHUTDOWN_GRACE,
            VERIFIED_LARCH_OUTPUT_LIMIT,
        ),
    }?;
    request = with_verified_larch_context(request);
    request = request.with_environment(
        ChildEnvironment::ClaudePluginRoot,
        root.as_os_str().to_owned(),
    );
    for (key, value) in session_environment() {
        request = request.with_environment(key, value);
    }
    for (key, value) in environment {
        request = request.with_environment(*key, value.clone());
    }
    Ok(request)
}

/// Resolve the active plugin root without falling back to the ambient cwd.
///
/// A production command must use the installed plugin it was launched from,
/// not a checkout that happens to be the process working directory.
pub fn plugin_root() -> Result<PathBuf, String> {
    let root =
        plugin_root_directory().ok_or_else(|| "CLAUDE_PLUGIN_ROOT is required".to_owned())?;
    validate_plugin_root_directory(&root)
}

/// Resolve and validate an explicitly selected plugin root.
///
/// # Errors
/// Returns a concise diagnostic when `root` is relative, missing, or not a
/// directory.
pub fn validate_plugin_root_directory(root: &Path) -> Result<PathBuf, String> {
    if !root.is_absolute() {
        return Err("CLAUDE_PLUGIN_ROOT must be an absolute path".to_owned());
    }
    let root = fs::canonicalize(root)
        .map_err(|error| format!("could not resolve CLAUDE_PLUGIN_ROOT: {error}"))?;
    let metadata = fs::symlink_metadata(&root)
        .map_err(|error| format!("could not inspect CLAUDE_PLUGIN_ROOT: {error}"))?;
    if !metadata.is_dir() {
        return Err("CLAUDE_PLUGIN_ROOT must name a directory".to_owned());
    }
    Ok(root)
}

/// Resolve an explicitly selected plugin root and require its safe bootstrap
/// script.
///
/// # Errors
/// Returns the directory-validation diagnostic or reports that `scripts/larch.sh`
/// is missing, non-regular, or a symlink.
pub fn validate_verified_plugin_root(root: &Path) -> Result<PathBuf, String> {
    let root = validate_plugin_root_directory(root)?;
    let script = root.join("scripts").join("larch.sh");
    if !script.is_file() || script.is_symlink() {
        return Err("CLAUDE_PLUGIN_ROOT does not contain a safe scripts/larch.sh".to_owned());
    }
    Ok(root)
}

/// Resolve the active plugin root from the wrapper environment or executable.
///
/// Installed binaries live at `<root>/bin/larch`, so the executable fallback
/// stays within the verified runtime layout and never consults the ambient
/// working directory.
#[must_use]
pub fn plugin_root_directory() -> Option<PathBuf> {
    let declared = env::var(PLUGIN_ROOT_ENV).unwrap_or_default();
    if is_valid_plugin_root_value(&declared) {
        return Some(PathBuf::from(declared));
    }
    env::current_exe()
        .ok()?
        .parent()?
        .parent()
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::VERIFIED_LARCH_CONTEXT;
    use larch_core::ChildEnvironment;

    #[test]
    fn nested_larch_context_forwards_storage_credential_selectors() {
        // A nested `run-log lifecycle-start` (Step 0 bootstrap) resolves S3/R2
        // credentials from its own process environment, so the operator's
        // credential selection must be forwarded to nested larch children.
        for key in [
            ChildEnvironment::AwsProfile,
            ChildEnvironment::AwsConfigFile,
            ChildEnvironment::AwsSharedCredentialsFile,
            ChildEnvironment::AwsAccessKeyId,
            ChildEnvironment::AwsSecretAccessKey,
            ChildEnvironment::AwsSessionToken,
            ChildEnvironment::AwsRegion,
            ChildEnvironment::AwsDefaultRegion,
            ChildEnvironment::LarchR2AccountId,
            ChildEnvironment::LarchR2Endpoint,
        ] {
            assert!(
                VERIFIED_LARCH_CONTEXT.contains(&key),
                "nested larch context must forward {}",
                key.name()
            );
        }
    }

    #[test]
    fn nested_larch_context_alone_forwards_the_operator_settings() {
        for (key, name) in [
            (
                ChildEnvironment::LarchStorageBaseUri,
                "LARCH_STORAGE_BASE_URI",
            ),
            (ChildEnvironment::LarchLogsUri, "LARCH_LOGS_URI"),
            (
                ChildEnvironment::GoogleApplicationCredentials,
                "GOOGLE_APPLICATION_CREDENTIALS",
            ),
            (ChildEnvironment::XdgStateHome, "XDG_STATE_HOME"),
            (
                ChildEnvironment::OosIssuesPerRunCap,
                "OOS_ISSUES_PER_RUN_CAP",
            ),
            (
                ChildEnvironment::OosFileConflictClusterCap,
                "OOS_FILE_CONFLICT_CLUSTER_CAP",
            ),
            (
                ChildEnvironment::OosFileConflictGlobalCap,
                "OOS_FILE_CONFLICT_GLOBAL_CAP",
            ),
            (
                ChildEnvironment::LarchBgjobCaffeinate,
                "LARCH_BGJOB_CAFFEINATE",
            ),
            (
                ChildEnvironment::ClaudeCodePromptCacheTtl,
                "CLAUDE_CODE_PROMPT_CACHE_TTL",
            ),
        ] {
            assert_eq!(key.name(), name);
            assert!(VERIFIED_LARCH_CONTEXT.contains(&key), "{name}");
            assert!(
                !ChildEnvironment::production().any(|inherited| inherited == key),
                "{name} reaches only a nested larch"
            );
        }
    }

    #[test]
    fn nested_larch_context_forwards_vendor_credentials_and_model_overrides() {
        // Step 2's dispatcher child must see the same vendor credentials and
        // model overrides as Step 0's probe; otherwise Cursor falls back to the
        // keychain JWT and Codex loses OPENAI_API_KEY / LARCH_CODEX_*.
        for key in [
            ChildEnvironment::CursorApiKey,
            ChildEnvironment::OpenAiApiKey,
            ChildEnvironment::AnthropicApiKey,
            ChildEnvironment::LarchCodexModel,
            ChildEnvironment::LarchCodexEffort,
            ChildEnvironment::LarchCursorModel,
        ] {
            assert!(
                VERIFIED_LARCH_CONTEXT.contains(&key),
                "nested larch context must forward {}",
                key.name()
            );
        }
    }
}
