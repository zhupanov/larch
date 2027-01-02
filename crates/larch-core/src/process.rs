//! Typed, injectable external-process execution port.

use crate::checked_run::CheckProgram;
use crate::{SafeText, env};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    error::Error,
    ffi::{OsStr, OsString},
    fmt,
    future::Future,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    pin::Pin,
    time::Duration,
};

/// A true external vendor product that larch may invoke.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VendorProgram {
    /// Anthropic's Claude Code executable.
    Claude,
    /// `OpenAI`'s Codex executable.
    Codex,
    /// Anysphere's Cursor agent executable.
    Cursor,
}

/// A checksum-pinned security scanner distributed outside the Rust workspace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScannerProgram {
    executable: PathBuf,
}

/// Closed host-utility allowlist for compatibility probes unavailable in-process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostUtilityProgram {
    /// Inspect processes holding one validated file path open.
    Lsof,
    /// Bounded process-table probes for identity capture and cleanup.
    Ps,
    /// Bounded child and process-group enumeration.
    Pgrep,
    /// Read one named macOS keychain item for a vendor credential preflight.
    Security,
    /// Probe the host Python interpreter for fixed migration compatibility gates.
    Python3,
    /// Run the fixed `python3 -m pytest` runtime verification command.
    Pytest,
    /// Run a named, repository-defined runtime verification make target.
    Make,
    /// Run the repository's `pre-commit` hooks over the changed-file selection.
    PreCommit,
    /// How busy the machine is: a fixed question to the system's own tools.
    MachineLoad,
}

/// Approved GitHub CLI operations used to acquire the active `gh` credential.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitHubCliOperation {
    /// Read the token held by the authenticated GitHub CLI session.
    AuthToken,
}

impl GitHubCliOperation {
    /// Return the fixed arguments for this operation.
    #[must_use]
    pub const fn arguments(self) -> [&'static str; 4] {
        match self {
            Self::AuthToken => ["auth", "token", "--hostname", "github.com"],
        }
    }

    /// Return the stable operation label.
    #[must_use]
    pub const fn operation(self) -> &'static str {
        match self {
            Self::AuthToken => "github.auth-token",
        }
    }

    /// Return the allowlist rationale.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        "GitHub credential acquisition through the operator-authenticated gh session"
    }
}

/// Approved GitLab CLI operations used to read the `glab` credential for one host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitLabCliOperation {
    /// Read the token `glab` holds for the host the caller names as its one argument.
    ConfigGetToken,
}

impl GitLabCliOperation {
    /// Return the fixed arguments for this operation. The caller supplies the host.
    #[must_use]
    pub const fn arguments(self) -> [&'static str; 4] {
        match self {
            Self::ConfigGetToken => ["config", "get", "token", "--host"],
        }
    }

    /// Return the stable operation label.
    #[must_use]
    pub const fn operation(self) -> &'static str {
        match self {
            Self::ConfigGetToken => "gitlab.config-get-token",
        }
    }

    /// Return the allowlist rationale.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        "GitLab credential acquisition through the operator-authenticated glab session"
    }
}

impl HostUtilityProgram {
    /// Return the fixed executable name.
    #[must_use]
    pub const fn executable(self) -> &'static str {
        match self {
            Self::Lsof => "lsof",
            Self::Ps => "ps",
            Self::Pgrep => "pgrep",
            Self::Security => "security",
            Self::Python3 | Self::Pytest => "python3",
            Self::Make => "make",
            Self::PreCommit => "pre-commit",
            Self::MachineLoad => "sh",
        }
    }

    /// Return the stable operation label.
    #[must_use]
    pub const fn operation(self) -> &'static str {
        match self {
            Self::Lsof => "host.open-file-probe",
            Self::Ps => "host.process-identity-probe",
            Self::Pgrep => "host.process-group-probe",
            Self::Security => "host.keychain-credential-read",
            Self::Python3 => "host.python-version-probe",
            Self::Pytest => "analyze-bugs.runtime-pytest",
            Self::Make => "analyze-bugs.runtime-harness",
            Self::PreCommit => "checks.pre-commit-run",
            Self::MachineLoad => "checks.machine-load-probe",
        }
    }

    /// Return the allowlist rationale.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Lsof => {
                "bounded open-file holder probe required for safe stale Git index-lock recovery"
            }
            Self::Ps => {
                "bounded process start-time and command probes required for validated process termination"
            }
            Self::Pgrep => {
                "bounded descendant and process-group enumeration required for validated process termination"
            }
            Self::Security => {
                "macOS keychain read required to prove a Cursor service token is present and readable before launch"
            }
            Self::Python3 => {
                "host interpreter probe required by fixed read-only /triage and Step 8 compatibility gates"
            }
            Self::Pytest => {
                "bounded pytest execution required to verify changed Python tests in an analyze-bugs runtime bundle"
            }
            Self::Make => {
                "bounded repository harness execution required to verify an analyze-bugs runtime bundle"
            }
            Self::PreCommit => {
                "bounded repository pre-commit hook execution required to validate the changed-file selection for /implement relevant checks"
            }
            Self::MachineLoad => {
                "bounded fixed query of load, processors and memory pressure required before a long check starts"
            }
        }
    }
}

impl VendorProgram {
    /// Return the fixed executable name.
    #[must_use]
    pub const fn executable(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
        }
    }

    /// Return the allowlist rationale.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        "vendor agent product whose behavior is available only through its executable"
    }
}

impl ScannerProgram {
    /// Bind the Gitleaks scanner to an already-verified executable path.
    #[must_use]
    pub fn gitleaks(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
        }
    }

    /// Return the verified scanner executable path.
    #[must_use]
    pub fn executable(&self) -> &OsStr {
        self.executable.as_os_str()
    }

    /// Return the allowlist rationale.
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        "checksum-pinned external secret scanner required by the repository security policy"
    }
}

/// Approved installed-Git compatibility operations from issue #7671.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitCliOperation {
    ExactDiff,
    ConfigMutation,
    RemoteMutation,
    Add,
    Rm,
    Reset,
    Restore,
    Checkout,
    Clean,
    Apply,
    Commit,
    InterpretTrailers,
    BranchMutation,
    Worktree,
    Init,
    Clone,
    SparseCheckout,
    Rebase,
    Merge,
    Pull,
    Stash,
    Fetch,
    Push,
    LsRemote,
    TagMutation,
    SubmoduleUpdate,
    Version,
    /// `git merge-file` for `implement-epic rows` (#9194).
    MergeFile,
    /// `git range-diff` for `implement-epic lift-carry` (#9202).
    RangeDiff,
    /// `git merge-tree --write-tree` for `implement-epic lift-carry` (#9202).
    MergeTree,
}

impl GitCliOperation {
    /// Return the fixed first argument for this compatibility method.
    #[must_use]
    pub const fn subcommand(self) -> &'static str {
        match self {
            Self::ExactDiff => "diff",
            Self::ConfigMutation => "config",
            Self::RemoteMutation => "remote",
            Self::Add => "add",
            Self::Rm => "rm",
            Self::Reset => "reset",
            Self::Restore => "restore",
            Self::Checkout => "checkout",
            Self::Clean => "clean",
            Self::Apply => "apply",
            Self::Commit => "commit",
            Self::InterpretTrailers => "interpret-trailers",
            Self::BranchMutation => "branch",
            Self::Worktree => "worktree",
            Self::Init => "init",
            Self::Clone => "clone",
            Self::SparseCheckout => "sparse-checkout",
            Self::Rebase => "rebase",
            Self::Merge => "merge",
            Self::Pull => "pull",
            Self::Stash => "stash",
            Self::Fetch => "fetch",
            Self::Push => "push",
            Self::LsRemote => "ls-remote",
            Self::TagMutation => "tag",
            Self::SubmoduleUpdate => "submodule",
            Self::Version => "--version",
            Self::MergeFile => "merge-file",
            Self::RangeDiff => "range-diff",
            Self::MergeTree => "merge-tree",
        }
    }

    /// Return the allowlist rationale.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        "installed Git compatibility exception approved by the canonical result in issue #7671"
    }
}

/// A formatter or formatter runner a `/implement-epic` reformat block may
/// name (section 3). The executable is one of a closed list; its arguments
/// are plain words checked by the reformat block parser.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FormatterProgram(&'static str);

/// The executables a reformat command may start.
pub const FORMATTER_EXECUTABLES: [&str; 19] = [
    "make",
    "npx",
    "uvx",
    "uv",
    "npm",
    "pre-commit",
    "cargo",
    "prettier",
    "black",
    "ruff",
    "isort",
    "gofmt",
    "rustfmt",
    "shfmt",
    "clang-format",
    "dprint",
    "biome",
    "yapf",
    "autopep8",
];

impl FormatterProgram {
    /// Select a formatter executable by name.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        FORMATTER_EXECUTABLES
            .iter()
            .find(|candidate| **candidate == name)
            .map(|candidate| Self(candidate))
    }

    /// Return the fixed executable name.
    #[must_use]
    pub const fn executable(self) -> &'static str {
        self.0
    }
}

/// Closed executable allowlist. There is no arbitrary executable variant.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExternalProgram {
    /// A reformat step's allow-listed formatter (#9096).
    Formatter(FormatterProgram),
    Vendor(VendorProgram),
    Scanner(ScannerProgram),
    Git(GitCliOperation),
    GitHub(GitHubCliOperation),
    GitLab(GitLabCliOperation),
    HostUtility(HostUtilityProgram),
    /// A check that `checks run` runs for an agent (#10053).
    Check(CheckProgram),
    /// A fixed larch program derived from a validated plugin root.
    Larch(LarchProgram),
}

/// Fixed larch executable selected from a canonical plugin root.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LarchProgram {
    path: PathBuf,
    kind: LarchProgramKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LarchProgramKind {
    Bootstrap,
    Binary,
}

impl LarchProgram {
    /// Select the bounded no-binary bootstrap exception from a plugin root.
    ///
    /// # Errors
    /// Rejects a non-absolute or lexically unsafe root.
    pub fn bootstrap(root: &Path) -> Result<Self, ProcessRequestError> {
        Self::from_root(root, LarchProgramKind::Bootstrap)
    }

    /// Select the release-matched larch executable from a plugin root.
    ///
    /// # Errors
    /// Rejects a non-absolute or lexically unsafe root.
    pub fn binary(root: &Path) -> Result<Self, ProcessRequestError> {
        Self::from_root(root, LarchProgramKind::Binary)
    }

    fn from_root(root: &Path, kind: LarchProgramKind) -> Result<Self, ProcessRequestError> {
        if !root.is_absolute()
            || root.components().any(|part| {
                matches!(
                    part,
                    std::path::Component::CurDir | std::path::Component::ParentDir
                )
            })
        {
            return Err(ProcessRequestError {
                kind: ProcessRequestErrorKind::UnsafeLarchProgramRoot,
            });
        }
        let path = match kind {
            LarchProgramKind::Bootstrap => root.join("scripts/larch.sh"),
            LarchProgramKind::Binary => root.join("bin/larch"),
        };
        Ok(Self { path, kind })
    }

    fn executable(&self) -> &OsStr {
        self.path.as_os_str()
    }

    const fn operation(&self) -> &'static str {
        match self.kind {
            LarchProgramKind::Bootstrap => "larch.bootstrap",
            LarchProgramKind::Binary => "larch.self-check",
        }
    }

    const fn reason(&self) -> &'static str {
        match self.kind {
            LarchProgramKind::Bootstrap => {
                "bounded no-binary bootstrap exception approved by issue #7670"
            }
            LarchProgramKind::Binary => "release-matched larch executable self-check",
        }
    }
}

impl ExternalProgram {
    /// Return the executable path selected by the closed allowlist.
    #[must_use]
    pub fn executable(&self) -> &OsStr {
        match self {
            Self::Vendor(program) => OsStr::new(program.executable()),
            Self::Scanner(program) => program.executable(),
            Self::Git(_) => OsStr::new("git"),
            Self::GitHub(_) => OsStr::new("gh"),
            Self::GitLab(_) => OsStr::new("glab"),
            Self::HostUtility(program) => OsStr::new(program.executable()),
            Self::Larch(program) => program.executable(),
            Self::Formatter(program) => OsStr::new(program.executable()),
            Self::Check(program) => OsStr::new(program.executable()),
        }
    }

    /// Return the stable operation label used for structured observations.
    #[must_use]
    pub const fn operation(&self) -> &'static str {
        match self {
            Self::Vendor(VendorProgram::Claude) => "vendor.claude",
            Self::Vendor(VendorProgram::Codex) => "vendor.codex",
            Self::Vendor(VendorProgram::Cursor) => "vendor.cursor",
            Self::Scanner(_) => "scanner.gitleaks",
            Self::Git(operation) => operation.subcommand(),
            Self::GitHub(operation) => operation.operation(),
            Self::GitLab(operation) => operation.operation(),
            Self::HostUtility(program) => program.operation(),
            Self::Larch(program) => program.operation(),
            Self::Formatter(_) => "implement-epic.reformat-formatter",
            Self::Check(_) => "checks.run",
        }
    }

    /// Return the reason this program is allowed.
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::Vendor(program) => program.reason(),
            Self::Scanner(program) => program.reason(),
            Self::Git(operation) => operation.reason(),
            Self::GitHub(operation) => operation.reason(),
            Self::GitLab(operation) => operation.reason(),
            Self::HostUtility(program) => program.reason(),
            Self::Larch(program) => program.reason(),
            Self::Formatter(_) => {
                "an allow-listed formatter named by a trusted /implement-epic reformat block"
            }
            Self::Check(_) => {
                "one supported check whose words `checks run` holds against a closed list of forms, or that the repository's accepted instructions spell out"
            }
        }
    }

    /// Append the fixed operation prefix before caller-owned arguments.
    pub fn append_fixed_arguments(&self, arguments: &mut Vec<OsString>) {
        match self {
            Self::Git(operation) => {
                arguments.insert(0, OsString::from(operation.subcommand()));
            }
            Self::GitHub(operation) => {
                arguments.splice(0..0, operation.arguments().into_iter().map(OsString::from));
            }
            Self::GitLab(operation) => {
                arguments.splice(0..0, operation.arguments().into_iter().map(OsString::from));
            }
            Self::Vendor(_)
            | Self::Scanner(_)
            | Self::HostUtility(_)
            | Self::Larch(_)
            | Self::Check(_)
            | Self::Formatter(_) => {}
        }
    }
}

/// Environment keys that an owned child may inherit or override.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum ChildEnvironment {
    Path,
    Home,
    User,
    LogName,
    Shell,
    TempDir,
    Temp,
    Tmp,
    Lang,
    LcAll,
    LcCtype,
    /// The time zone a child renders times in. Never inherited.
    TimeZone,
    Term,
    ColorTerm,
    NoColor,
    SshAuthSock,
    SshAgentPid,
    Display,
    GpgTty,
    GitTerminalPrompt,
    /// The checks of this run are urgent in the queue of a repository.
    Asap,
    GitEditor,
    /// Keeps the system Git configuration out of an isolated diff.
    GitConfigNoSystem,
    /// Points the global Git configuration away from the user's.
    GitConfigGlobal,
    /// Names the repository, so that Git discovers none.
    GitDir,
    AnthropicApiKey,
    /// AWS named-profile selector forwarded to nested larch storage children.
    AwsProfile,
    /// AWS config-file override forwarded to nested larch storage children.
    AwsConfigFile,
    /// AWS shared-credentials-file override forwarded to nested larch storage children.
    AwsSharedCredentialsFile,
    /// AWS static access-key credential forwarded to nested larch storage children.
    AwsAccessKeyId,
    /// AWS static secret-key credential forwarded to nested larch storage children.
    AwsSecretAccessKey,
    /// AWS temporary session-token credential forwarded to nested larch storage children.
    AwsSessionToken,
    /// AWS region selector forwarded to nested larch storage children.
    AwsRegion,
    /// AWS fallback region selector forwarded to nested larch storage children.
    AwsDefaultRegion,
    /// Cloudflare R2 account identifier forwarded to nested larch storage children.
    LarchR2AccountId,
    /// Cloudflare R2 endpoint override forwarded to nested larch storage children.
    LarchR2Endpoint,
    /// Base storage URI override forwarded to nested larch children.
    LarchStorageBaseUri,
    /// Retired storage setting, forwarded so that a nested larch child refuses it.
    LarchLogsUri,
    /// Google credentials file forwarded to nested larch storage children only.
    GoogleApplicationCredentials,
    OpenAiApiKey,
    CursorApiKey,
    CursorConfigDir,
    /// Codex reviewer availability resolved during session setup.
    CodexBinaryFound,
    /// Cursor reviewer availability resolved during session setup.
    CursorBinaryFound,
    /// Isolated Codex home directory injected into probe and launch children.
    CodexHome,
    NoOpenBrowser,
    ClaudePluginRoot,
    ClaudePluginData,
    /// The Claude configuration whose own plugin registry an upgrade changes.
    ClaudeConfigDir,
    /// Plugin-provided fallback for the Codex effort setting.
    ClaudePluginOptionCodexEffort,
    /// Plugin-provided fallback for the Codex model setting.
    ClaudePluginOptionCodexModel,
    /// Plugin-provided fallback for the Cursor model setting.
    ClaudePluginOptionCursorModel,
    /// Verified local-binary override consumed only by `scripts/larch.sh`.
    LarchBinary,
    /// Claude session owner identity delegated to nested larch commands.
    LarchClaudePid,
    /// Consumer repository the invoking Claude session opened.
    ClaudeProjectDir,
    /// Claude Code effort metadata forwarded to a report-rendering child.
    ClaudeCodeEffortLevel,
    /// How long Claude Code stores the prompt of a conversation: `5m` or `1h`.
    ClaudeCodePromptCacheTtl,
    /// Legacy Claude effort metadata forwarded to a report-rendering child.
    ClaudeEffort,
    /// Explicit repository root used by nested session setup.
    RepoRoot,
    /// GitHub repository slug associated with the current workflow.
    Repo,
    /// GitHub issue number associated with the current workflow.
    IssueNumber,
    /// Run identity a composing command learned from its session artifacts.
    RunId,
    /// Session identity associated with the current workflow.
    SessionId,
    /// Canonical larch run identity associated with the current workflow.
    LarchRunId,
    ClaudeSubprocessHookExempt,
    /// Disables quiet stream routing inside a delegated larch verb.
    LarchQuietDisable,
    /// Requires a trailing plan `difficulty:` trailer in a delegated
    /// `plan validate`. Only the `/design` publish path sets it, so it is
    /// passed explicitly rather than inherited.
    LarchRequirePlanDifficulty,
    /// Optional Codex effort override passed to a nested larch composition.
    LarchCodexEffort,
    /// Optional Codex fixer model override passed to a nested larch composition.
    LarchCodexFixModel,
    /// Optional Codex implementation model override passed to a nested larch composition.
    LarchCodexModel,
    /// Optional Codex reviewer model override passed to a nested larch composition.
    LarchCodexReviewModel,
    /// Optional Codex voter model override passed to a nested larch composition.
    LarchCodexVoteModel,
    /// Optional Cursor model override passed to a nested larch composition.
    LarchCursorModel,
    /// Disable adaptive reviewer-panel pruning for a nested review round.
    LarchReviewerPrune,
    /// Reviewer straggler-cutoff multiplier.
    LarchReviewerStragglerMultiple,
    /// Reviewer straggler-cutoff minimum deadline.
    LarchReviewerStragglerFloorSeconds,
    /// Reviewer straggler-cutoff maximum deadline.
    LarchReviewerStragglerMaxSeconds,
    /// Optional sole-finder scoring bonus.
    LarchUniqueFinderBonus,
    /// Disable recursive voter-calibration feedback during calibration replay.
    LarchVoterCalibrationFeedback,
    /// Nested reviewer-probe authentication retry limit.
    LarchExternalAuthRetries,
    /// Nested external health-check timeout.
    LarchExternalHealthCheckTimeout,
    /// Nested reviewer-probe negative-cache lifetime.
    LarchProbeNegativeTtlSeconds,
    /// Nested reviewer-probe retry budget.
    LarchProbeRetries,
    /// Nested reviewer-probe timeout retry budget.
    LarchProbeTimeoutRetries,
    /// Nested reviewer-probe per-attempt timeout.
    LarchProbeTimeoutSeconds,
    /// Nested reviewer-probe positive-cache lifetime.
    LarchProbeTtlSeconds,
    /// Opt out of progress statusline installation in a nested bootstrap command.
    LarchStatuslineDisable,
    /// Panel artifact directory a dispatched review slot records against.
    LarchPanelArtifactDir,
    /// Workflow site label a dispatched review slot records against.
    LarchPanelSite,
    /// Slot name a dispatched review slot records against.
    LarchPanelSlot,
    /// Dispatch phase a review slot ran in.
    LarchPanelPhase,
    /// Vendor a dispatched review slot's phase selected.
    LarchPanelPrimaryTool,
    /// Agent definition a dispatched review slot rendered from.
    LarchPanelSourceAgentFile,
    /// Round directory a dispatched review slot belongs to.
    LarchPanelRoundDir,
    /// Round number a dispatched review slot belongs to.
    LarchPanelRoundNum,
    /// Payload size a dispatched review slot's prompt carried.
    LarchPanelPayloadBytes,
    DesignTmpdir,
    ImplementTmpdir,
    LarchRenderCacheDir,
    /// Optional model used for final-report execution-issue assessments.
    LarchExecIssueAssessmentModel,
    /// Optional Slack webhook forwarded only to the announcement child.
    LarchSlackWebhookUrl,
    LarchTokenLedger,
    LarchTokenSessionId,
    LarchTimingLedger,
    LarchTimingSkill,
    /// Dynamic-archetype cap propagated to a delegated Step 5 review round.
    LarchDynamicArchetypesMax,
    ResearchTmpdir,
    ReviewTmpdir,
    SessionEnvPath,
    /// Session root a delegated larch verb resolves its work tree from.
    SessionTmpdir,
    /// Active implementation-session root passed only to a delegated larch verb.
    ImplementTmpDir,
    /// Active design-session root passed only to a delegated larch verb.
    DesignTmpDir,
    /// Claude transcript source path passed only to a delegated larch verb.
    LarchClaudeSourceFile,
    GhConfigDir,
    /// Explicit GitLab CLI configuration directory used by the typed `glab` operation.
    GlabConfigDir,
    /// XDG cache root used by nested session setup.
    XdgCacheHome,
    XdgConfigHome,
    /// XDG state root that holds run contexts, analysis state and login evidence.
    XdgStateHome,
    /// Per-run cap on filed out-of-scope issues.
    OosIssuesPerRunCap,
    /// Per-cluster cap of the out-of-scope file-conflict edges.
    OosFileConflictClusterCap,
    /// Per-batch cap of the out-of-scope file-conflict edges.
    OosFileConflictGlobalCap,
    /// Idle-sleep prevention for background jobs on macOS.
    LarchBgjobCaffeinate,
    /// Pre-commit hook-skip selector passed to a bounded `pre-commit run`.
    PrecommitSkip,
    /// Incremental Cargo build selector for the bounded Rust Clippy hook.
    CargoIncremental,
    /// Debug-info suppression for the dev profile of the bounded Rust Clippy hook.
    CargoProfileDevDebug,
    /// Debug-info suppression for the test profile of the bounded Rust Clippy hook.
    CargoProfileTestDebug,
    /// Where the caller's Cargo keeps its registry and configuration.
    CargoHome,
    /// Where the caller's rustup keeps its toolchains.
    RustupHome,
    /// The toolchain the caller chose over the checkout's own.
    RustupToolchain,
    /// Where the caller has Cargo build.
    CargoTargetDir,
    /// Where the caller's pre-commit keeps its hooks.
    PreCommitHome,
    // Where the caller's toolchains for other languages are.
    JavaHome,
    GoPath,
    GoRoot,
    VirtualEnv,
    CondaPrefix,
    AndroidHome,
    DotnetRoot,
    PyenvRoot,
    NvmDir,
}

impl ChildEnvironment {
    #[must_use]
    // One exhaustive variant-to-name mapping stays contiguous for auditable review.
    #[allow(clippy::too_many_lines)]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Path => "PATH",
            Self::Home => "HOME",
            Self::User => "USER",
            Self::LogName => "LOGNAME",
            Self::Shell => "SHELL",
            Self::TempDir => "TMPDIR",
            Self::Temp => "TEMP",
            Self::Tmp => "TMP",
            Self::Lang => "LANG",
            Self::LcAll => "LC_ALL",
            Self::LcCtype => "LC_CTYPE",
            Self::TimeZone => "TZ",
            Self::Term => "TERM",
            Self::ColorTerm => "COLORTERM",
            Self::NoColor => "NO_COLOR",
            Self::SshAuthSock => "SSH_AUTH_SOCK",
            Self::SshAgentPid => "SSH_AGENT_PID",
            Self::Display => "DISPLAY",
            Self::GpgTty => "GPG_TTY",
            Self::GitTerminalPrompt => "GIT_TERMINAL_PROMPT",
            Self::Asap => "ASAP",
            Self::GitEditor => "GIT_EDITOR",
            Self::GitConfigNoSystem => "GIT_CONFIG_NOSYSTEM",
            Self::GitConfigGlobal => "GIT_CONFIG_GLOBAL",
            Self::GitDir => "GIT_DIR",
            Self::AnthropicApiKey => env::ANTHROPIC_API_KEY,
            Self::AwsProfile => env::AWS_PROFILE,
            Self::AwsConfigFile => env::AWS_CONFIG_FILE,
            Self::AwsSharedCredentialsFile => env::AWS_SHARED_CREDENTIALS_FILE,
            Self::AwsAccessKeyId => env::AWS_ACCESS_KEY_ID,
            Self::AwsSecretAccessKey => env::AWS_SECRET_ACCESS_KEY,
            Self::AwsSessionToken => env::AWS_SESSION_TOKEN,
            Self::AwsRegion => env::AWS_REGION,
            Self::AwsDefaultRegion => env::AWS_DEFAULT_REGION,
            Self::LarchR2AccountId => env::LARCH_R2_ACCOUNT_ID,
            Self::LarchR2Endpoint => env::LARCH_R2_ENDPOINT,
            Self::LarchStorageBaseUri => env::LARCH_STORAGE_BASE_URI,
            Self::LarchLogsUri => env::LARCH_LOGS_URI,
            Self::GoogleApplicationCredentials => env::GOOGLE_APPLICATION_CREDENTIALS,
            Self::OpenAiApiKey => env::OPENAI_API_KEY,
            Self::CursorApiKey => env::CURSOR_API_KEY,
            Self::CursorConfigDir => env::CURSOR_CONFIG_DIR,
            Self::CodexBinaryFound => "CODEX_BINARY_FOUND",
            Self::CursorBinaryFound => "CURSOR_BINARY_FOUND",
            Self::CodexHome => env::CODEX_HOME,
            Self::NoOpenBrowser => env::NO_OPEN_BROWSER,
            Self::ClaudePluginRoot => env::CLAUDE_PLUGIN_ROOT,
            Self::ClaudePluginData => env::CLAUDE_PLUGIN_DATA,
            Self::ClaudeConfigDir => crate::accounts::CLAUDE_CONFIG_DIR_ENV,
            Self::ClaudePluginOptionCodexEffort => env::CLAUDE_PLUGIN_OPTION_CODEX_EFFORT,
            Self::ClaudePluginOptionCodexModel => env::CLAUDE_PLUGIN_OPTION_CODEX_MODEL,
            Self::ClaudePluginOptionCursorModel => env::CLAUDE_PLUGIN_OPTION_CURSOR_MODEL,
            Self::LarchBinary => env::LARCH_BINARY,
            Self::LarchClaudePid => crate::ENV_LARCH_CLAUDE_PID,
            Self::ClaudeProjectDir => "CLAUDE_PROJECT_DIR",
            Self::ClaudeCodeEffortLevel => "CLAUDE_CODE_EFFORT_LEVEL",
            Self::ClaudeCodePromptCacheTtl => "CLAUDE_CODE_PROMPT_CACHE_TTL",
            Self::ClaudeEffort => "CLAUDE_EFFORT",
            Self::RepoRoot => env::REPO_ROOT,
            Self::Repo => env::REPO,
            Self::IssueNumber => env::ISSUE_NUMBER,
            Self::RunId => "RUN_ID",
            Self::SessionId => env::SESSION_ID,
            Self::LarchRunId => env::LARCH_RUN_ID,
            Self::ClaudeSubprocessHookExempt => env::LARCH_CLAUDE_SUBPROCESS_HOOK_EXEMPT,
            Self::LarchQuietDisable => "LARCH_QUIET_DISABLE",
            Self::LarchRequirePlanDifficulty => "LARCH_REQUIRE_PLAN_DIFFICULTY",
            Self::LarchCodexEffort => env::LARCH_CODEX_EFFORT,
            Self::LarchCodexFixModel => env::LARCH_CODEX_FIX_MODEL,
            Self::LarchCodexModel => env::LARCH_CODEX_MODEL,
            Self::LarchCodexReviewModel => env::LARCH_CODEX_REVIEW_MODEL,
            Self::LarchCodexVoteModel => env::LARCH_CODEX_VOTE_MODEL,
            Self::LarchCursorModel => env::LARCH_CURSOR_MODEL,
            Self::LarchReviewerPrune => "LARCH_REVIEWER_PRUNE",
            Self::LarchReviewerStragglerMultiple => "LARCH_REVIEWER_STRAGGLER_MULTIPLE",
            Self::LarchReviewerStragglerFloorSeconds => "LARCH_REVIEWER_STRAGGLER_FLOOR_SECONDS",
            Self::LarchReviewerStragglerMaxSeconds => "LARCH_REVIEWER_STRAGGLER_MAX_SECONDS",
            Self::LarchUniqueFinderBonus => "LARCH_UNIQUE_FINDER_BONUS",
            Self::LarchVoterCalibrationFeedback => "LARCH_VOTER_CALIBRATION_FEEDBACK",
            Self::LarchExternalAuthRetries => env::LARCH_EXTERNAL_AUTH_RETRIES,
            Self::LarchExternalHealthCheckTimeout => env::LARCH_EXTERNAL_HEALTH_CHECK_TIMEOUT,
            Self::LarchProbeNegativeTtlSeconds => env::LARCH_PROBE_NEGATIVE_TTL_SECONDS,
            Self::LarchProbeRetries => env::LARCH_PROBE_RETRIES,
            Self::LarchProbeTimeoutRetries => env::LARCH_PROBE_TIMEOUT_RETRIES,
            Self::LarchProbeTimeoutSeconds => env::LARCH_PROBE_TIMEOUT_SECONDS,
            Self::LarchProbeTtlSeconds => env::LARCH_PROBE_TTL_SECONDS,
            Self::LarchStatuslineDisable => crate::STATUSLINE_DISABLE_ENV,
            Self::LarchPanelArtifactDir => "LARCH_PANEL_ARTIFACT_DIR",
            Self::LarchPanelSite => "LARCH_PANEL_SITE",
            Self::LarchPanelSlot => "LARCH_PANEL_SLOT",
            Self::LarchPanelPhase => "LARCH_PANEL_PHASE",
            Self::LarchPanelPrimaryTool => "LARCH_PANEL_PRIMARY_TOOL",
            Self::LarchPanelSourceAgentFile => "LARCH_PANEL_SOURCE_AGENT_FILE",
            Self::LarchPanelRoundDir => "LARCH_PANEL_ROUND_DIR",
            Self::LarchPanelRoundNum => "LARCH_PANEL_ROUND_NUM",
            Self::LarchPanelPayloadBytes => "LARCH_PANEL_PAYLOAD_BYTES",
            Self::DesignTmpdir | Self::DesignTmpDir => env::DESIGN_TMPDIR,
            Self::ImplementTmpdir | Self::ImplementTmpDir => env::IMPLEMENT_TMPDIR,
            Self::LarchRenderCacheDir => env::LARCH_RENDER_CACHE_DIR,
            Self::LarchExecIssueAssessmentModel => "LARCH_EXEC_ISSUE_ASSESSMENT_MODEL",
            Self::LarchSlackWebhookUrl => crate::LARCH_SLACK_WEBHOOK_URL,
            Self::LarchTokenLedger => env::LARCH_TOKEN_LEDGER,
            Self::LarchTokenSessionId => env::LARCH_TOKEN_SESSION_ID,
            Self::LarchTimingLedger => env::LARCH_TIMING_LEDGER,
            Self::LarchTimingSkill => env::LARCH_TIMING_SKILL,
            Self::LarchDynamicArchetypesMax => "LARCH_DYNAMIC_ARCHETYPES_MAX",
            Self::ResearchTmpdir => env::RESEARCH_TMPDIR,
            Self::ReviewTmpdir => env::REVIEW_TMPDIR,
            Self::SessionEnvPath => env::SESSION_ENV_PATH,
            Self::SessionTmpdir => env::SESSION_TMPDIR,
            Self::LarchClaudeSourceFile => "LARCH_CLAUDE_SOURCE_FILE",
            Self::GhConfigDir => env::GH_CONFIG_DIR,
            Self::GlabConfigDir => env::GLAB_CONFIG_DIR,
            Self::XdgCacheHome => env::XDG_CACHE_HOME,
            Self::XdgConfigHome => env::XDG_CONFIG_HOME,
            Self::XdgStateHome => env::XDG_STATE_HOME,
            Self::OosIssuesPerRunCap => env::OOS_ISSUES_PER_RUN_CAP,
            Self::OosFileConflictClusterCap => env::OOS_FILE_CONFLICT_CLUSTER_CAP,
            Self::OosFileConflictGlobalCap => env::OOS_FILE_CONFLICT_GLOBAL_CAP,
            Self::LarchBgjobCaffeinate => crate::ENV_BGJOB_CAFFEINATE,
            Self::PrecommitSkip => "SKIP",
            Self::CargoIncremental => "CARGO_INCREMENTAL",
            Self::CargoProfileDevDebug => "CARGO_PROFILE_DEV_DEBUG",
            Self::CargoProfileTestDebug => "CARGO_PROFILE_TEST_DEBUG",
            Self::CargoHome => "CARGO_HOME",
            Self::RustupHome => "RUSTUP_HOME",
            Self::RustupToolchain => "RUSTUP_TOOLCHAIN",
            Self::CargoTargetDir => "CARGO_TARGET_DIR",
            Self::PreCommitHome => "PRE_COMMIT_HOME",
            Self::JavaHome => "JAVA_HOME",
            Self::GoPath => "GOPATH",
            Self::GoRoot => "GOROOT",
            Self::VirtualEnv => "VIRTUAL_ENV",
            Self::CondaPrefix => "CONDA_PREFIX",
            Self::AndroidHome => "ANDROID_HOME",
            Self::DotnetRoot => "DOTNET_ROOT",
            Self::PyenvRoot => "PYENV_ROOT",
            Self::NvmDir => "NVM_DIR",
        }
    }

    /// Iterate over the complete production inheritance allowlist.
    pub fn production() -> impl Iterator<Item = Self> {
        [
            Self::Path,
            Self::Home,
            Self::User,
            Self::LogName,
            Self::Shell,
            Self::TempDir,
            Self::Temp,
            Self::Tmp,
            Self::Lang,
            Self::LcAll,
            Self::LcCtype,
            Self::Term,
            Self::ColorTerm,
            Self::NoColor,
            Self::SshAuthSock,
            Self::SshAgentPid,
            Self::Display,
            Self::GpgTty,
            Self::GitTerminalPrompt,
            Self::Asap,
        ]
        .into_iter()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessRequestErrorKind {
    RelativeWorkingDirectory,
    ZeroTimeout,
    ZeroShutdownGrace,
    UnsafeLarchProgramRoot,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessRequestError {
    kind: ProcessRequestErrorKind,
}

impl ProcessRequestError {
    #[must_use]
    pub const fn kind(self) -> ProcessRequestErrorKind {
        self.kind
    }
}

impl fmt::Display for ProcessRequestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self.kind {
            ProcessRequestErrorKind::RelativeWorkingDirectory => {
                "child working directory must be absolute"
            }
            ProcessRequestErrorKind::ZeroTimeout => "child timeout must be non-zero",
            ProcessRequestErrorKind::ZeroShutdownGrace => {
                "child shutdown grace period must be non-zero"
            }
            ProcessRequestErrorKind::UnsafeLarchProgramRoot => {
                "larch program root must be absolute and lexically safe"
            }
        })
    }
}

impl Error for ProcessRequestError {}

/// Keeps standard input open after its bytes, for a server that stops at the
/// end of its input and drops what it has not answered by then.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StdinHold {
    /// The id of the request whose answer is the last one needed. The input
    /// closes when that answer is complete.
    pub answer: i64,
    /// The input closes after this time without the answer too.
    pub limit: Duration,
}

impl StdinHold {
    /// The answer in `line`, or `None` for anything else a server says: other
    /// answers, notifications, its own requests, and what is no message.
    #[must_use]
    pub fn answer_in(self, line: &str) -> Option<Value> {
        let message: Value = serde_json::from_str(line).ok()?;
        let answers = message.get("result").is_some() || message.get("error").is_some();
        let asked = message.get("id").and_then(Value::as_i64) == Some(self.answer);
        (answers && asked).then_some(message)
    }
}

/// Complete input for one owned child process.
#[derive(Clone, Eq, PartialEq)]
pub struct ProcessRequest {
    program: ExternalProgram,
    arguments: Vec<OsString>,
    working_directory: PathBuf,
    environment: Vec<(ChildEnvironment, OsString)>,
    stdin: Vec<u8>,
    stdin_hold: Option<StdinHold>,
    timeout: Duration,
    shutdown_grace: Duration,
    output_limit: NonZeroUsize,
    reap_group_on_exit: bool,
    given_environment_only: bool,
}

impl fmt::Debug for ProcessRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProcessRequest")
            .field("program", &self.program)
            .field("argument_count", &self.arguments.len())
            .field(
                "environment_keys",
                &self
                    .environment
                    .iter()
                    .map(|(key, _value)| key.name())
                    .collect::<Vec<_>>(),
            )
            .field("stdin_bytes", &self.stdin.len())
            .field("timeout", &self.timeout)
            .field("shutdown_grace", &self.shutdown_grace)
            .field("output_limit", &self.output_limit)
            .field("reap_group_on_exit", &self.reap_group_on_exit)
            .field("given_environment_only", &self.given_environment_only)
            .finish_non_exhaustive()
    }
}

impl ProcessRequest {
    /// Build a request whose executable and Git subcommand come from closed enums.
    /// # Errors
    /// Rejects relative working directories and zero timeout or shutdown durations.
    pub fn new<I, A>(
        program: ExternalProgram,
        arguments: I,
        working_directory: PathBuf,
        timeout: Duration,
        shutdown_grace: Duration,
        output_limit: NonZeroUsize,
    ) -> Result<Self, ProcessRequestError>
    where
        I: IntoIterator<Item = A>,
        A: Into<OsString>,
    {
        if !working_directory.is_absolute() {
            return Err(ProcessRequestError {
                kind: ProcessRequestErrorKind::RelativeWorkingDirectory,
            });
        }
        if timeout.is_zero() {
            return Err(ProcessRequestError {
                kind: ProcessRequestErrorKind::ZeroTimeout,
            });
        }
        if shutdown_grace.is_zero() {
            return Err(ProcessRequestError {
                kind: ProcessRequestErrorKind::ZeroShutdownGrace,
            });
        }
        Ok(Self {
            program,
            arguments: arguments.into_iter().map(Into::into).collect(),
            working_directory,
            environment: Vec::new(),
            stdin: Vec::new(),
            stdin_hold: None,
            timeout,
            shutdown_grace,
            output_limit,
            reap_group_on_exit: false,
            given_environment_only: false,
        })
    }

    /// Add one typed environment override.
    #[must_use]
    pub fn with_environment(mut self, key: ChildEnvironment, value: impl Into<OsString>) -> Self {
        self.environment.retain(|(existing, _)| *existing != key);
        self.environment.push((key, value.into()));
        self
    }

    /// Supply bytes for the child's standard input.
    #[must_use]
    pub fn with_stdin(mut self, stdin: impl Into<Vec<u8>>) -> Self {
        self.stdin = stdin.into();
        self
    }

    /// Keep the child's standard input open after its bytes, or close it at once.
    #[must_use]
    pub const fn with_stdin_hold(mut self, hold: Option<StdinHold>) -> Self {
        self.stdin_hold = hold;
        self
    }

    /// What keeps standard input open after its bytes.
    #[must_use]
    pub const fn stdin_hold(&self) -> Option<StdinHold> {
        self.stdin_hold
    }

    /// Also end what the child leaves in its process group when it exits
    /// normally: TERM, then KILL after the shutdown grace. Off by default;
    /// a timeout or a stop ends the group either way.
    #[must_use]
    pub const fn with_group_reaped_on_exit(mut self) -> Self {
        self.reap_group_on_exit = true;
        self
    }

    /// Give the child the request's own environment alone: nothing of
    /// [`ChildEnvironment::production`] is inherited, so no SSH agent.
    #[must_use]
    pub const fn with_given_environment_only(mut self) -> Self {
        self.given_environment_only = true;
        self
    }

    #[must_use]
    pub const fn program(&self) -> &ExternalProgram {
        &self.program
    }

    #[must_use]
    pub fn arguments(&self) -> &[OsString] {
        &self.arguments
    }

    #[must_use]
    pub fn working_directory(&self) -> &Path {
        &self.working_directory
    }

    #[must_use]
    pub fn environment(&self) -> &[(ChildEnvironment, OsString)] {
        &self.environment
    }

    #[must_use]
    pub fn stdin(&self) -> &[u8] {
        &self.stdin
    }

    #[must_use]
    pub const fn timeout(&self) -> Duration {
        self.timeout
    }

    #[must_use]
    pub const fn shutdown_grace(&self) -> Duration {
        self.shutdown_grace
    }

    #[must_use]
    pub const fn output_limit(&self) -> NonZeroUsize {
        self.output_limit
    }

    #[must_use]
    pub const fn reaps_group_on_exit(&self) -> bool {
        self.reap_group_on_exit
    }

    #[must_use]
    pub const fn has_given_environment_only(&self) -> bool {
        self.given_environment_only
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessStatus {
    success: bool,
    code: Option<i32>,
}

impl ProcessStatus {
    #[must_use]
    pub const fn new(success: bool, code: Option<i32>) -> Self {
        Self { success, code }
    }

    #[must_use]
    pub const fn success(self) -> bool {
        self.success
    }

    #[must_use]
    pub const fn code(self) -> Option<i32> {
        self.code
    }
}

/// Captured child output. Raw bytes stay available for byte-oriented adapters.
#[derive(Clone, Eq, PartialEq)]
pub struct ProcessOutput {
    status: ProcessStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_truncated: bool,
    stderr_truncated: bool,
}

impl fmt::Debug for ProcessOutput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProcessOutput")
            .field("status", &self.status)
            .field("stdout_bytes", &self.stdout.len())
            .field("stderr_bytes", &self.stderr.len())
            .field("stdout_truncated", &self.stdout_truncated)
            .field("stderr_truncated", &self.stderr_truncated)
            .finish()
    }
}

impl ProcessOutput {
    #[must_use]
    pub const fn new(
        status: ProcessStatus,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        stdout_truncated: bool,
        stderr_truncated: bool,
    ) -> Self {
        Self {
            status,
            stdout,
            stderr,
            stdout_truncated,
            stderr_truncated,
        }
    }

    #[must_use]
    pub const fn status(&self) -> ProcessStatus {
        self.status
    }
    #[must_use]
    pub fn stdout(&self) -> &[u8] {
        &self.stdout
    }
    #[must_use]
    pub fn stderr(&self) -> &[u8] {
        &self.stderr
    }

    /// Decode this output into an exit code and lossy stdout/stderr strings.
    ///
    /// The exit code defaults to `1` when the process reported none, matching
    /// the convention CLI callers use when adapting captured output.
    #[must_use]
    pub fn decoded_streams(&self) -> (i32, String, String) {
        (
            self.status.code().unwrap_or(1),
            String::from_utf8_lossy(&self.stdout).into_owned(),
            String::from_utf8_lossy(&self.stderr).into_owned(),
        )
    }

    #[must_use]
    pub const fn stdout_truncated(&self) -> bool {
        self.stdout_truncated
    }
    #[must_use]
    pub const fn stderr_truncated(&self) -> bool {
        self.stderr_truncated
    }

    /// Redact captured stdout before an observability or diagnostic write.
    #[must_use]
    pub fn safe_stdout(&self) -> SafeText {
        SafeText::from_untrusted(String::from_utf8_lossy(&self.stdout))
    }

    /// Redact captured stderr before an observability or diagnostic write.
    #[must_use]
    pub fn safe_stderr(&self) -> SafeText {
        SafeText::from_untrusted(String::from_utf8_lossy(&self.stderr))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessErrorKind {
    Spawn,
    Input,
    Wait,
    Capture,
    Cancelled,
    TimedOut,
    Termination,
}

#[derive(Clone, Eq, PartialEq)]
pub struct ProcessError {
    kind: ProcessErrorKind,
    message: SafeText,
    output: Option<ProcessOutput>,
}

impl fmt::Debug for ProcessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProcessError")
            .field("kind", &self.kind)
            .field("message", &self.message)
            .field("output", &self.output)
            .finish()
    }
}

impl ProcessError {
    #[must_use]
    pub fn new(
        kind: ProcessErrorKind,
        message: impl AsRef<str>,
        output: Option<ProcessOutput>,
    ) -> Self {
        Self {
            kind,
            message: SafeText::from_untrusted(message),
            output,
        }
    }

    #[must_use]
    pub const fn kind(&self) -> ProcessErrorKind {
        self.kind
    }
    #[must_use]
    pub fn message(&self) -> &str {
        self.message.as_str()
    }
    #[must_use]
    pub const fn output(&self) -> Option<&ProcessOutput> {
        self.output.as_ref()
    }

    /// Whether the program never ran: its launch failed, or a cancellation came
    /// before it.
    ///
    /// A cancelled child that did start always carries its output. No other
    /// kind proves this by a missing output, since a started child can end as
    /// `TimedOut`, `Wait` or `Termination` without one.
    #[must_use]
    pub const fn never_started(&self) -> bool {
        match self.kind {
            ProcessErrorKind::Spawn => true,
            ProcessErrorKind::Cancelled => self.output.is_none(),
            ProcessErrorKind::Input
            | ProcessErrorKind::Wait
            | ProcessErrorKind::Capture
            | ProcessErrorKind::TimedOut
            | ProcessErrorKind::Termination => false,
        }
    }
}

impl fmt::Display for ProcessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message.as_str())
    }
}

impl Error for ProcessError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessEventKind {
    Started,
    Exited,
    Cancelled,
    TimedOut,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessEvent {
    kind: ProcessEventKind,
    operation: &'static str,
    exit_code: Option<i32>,
    stdout_bytes: usize,
    stderr_bytes: usize,
}

impl ProcessEvent {
    #[must_use]
    pub const fn new(
        kind: ProcessEventKind,
        operation: &'static str,
        exit_code: Option<i32>,
        stdout_bytes: usize,
        stderr_bytes: usize,
    ) -> Self {
        Self {
            kind,
            operation,
            exit_code,
            stdout_bytes,
            stderr_bytes,
        }
    }
    #[must_use]
    pub const fn kind(self) -> ProcessEventKind {
        self.kind
    }
    #[must_use]
    pub const fn operation(self) -> &'static str {
        self.operation
    }
    #[must_use]
    pub const fn exit_code(self) -> Option<i32> {
        self.exit_code
    }
    #[must_use]
    pub const fn stdout_bytes(self) -> usize {
        self.stdout_bytes
    }
    #[must_use]
    pub const fn stderr_bytes(self) -> usize {
        self.stderr_bytes
    }
}

/// Count-only structured process observation sink. It never receives argv or payload bytes.
pub trait ProcessObserver: Send + Sync {
    fn observe(&self, event: ProcessEvent);
    /// The child of the last [`ProcessEventKind::Started`] runs as `pid`, in a
    /// process group of its own.
    fn spawned(&self, _pid: i32) {}
}

/// Cooperative cancellation port used by process runners and fakes.
pub trait ProcessCancellation: Send + Sync {
    fn is_cancelled(&self) -> bool;
    fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

pub type ProcessFuture<'a> =
    Pin<Box<dyn Future<Output = Result<ProcessOutput, ProcessError>> + Send + 'a>>;

/// The only injectable interface through which product code executes a child.
pub trait ExternalProcessRunner: Send + Sync {
    fn run<'a>(
        &'a self,
        request: ProcessRequest,
        cancellation: &'a dyn ProcessCancellation,
    ) -> ProcessFuture<'a>;
}

/// A borrowed runner, a trait object included, is a runner.
impl<T: ExternalProcessRunner + ?Sized> ExternalProcessRunner for &T {
    fn run<'a>(
        &'a self,
        request: ProcessRequest,
        cancellation: &'a dyn ProcessCancellation,
    ) -> ProcessFuture<'a> {
        (**self).run(request, cancellation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct NeverCancelled;
    impl ProcessCancellation for NeverCancelled {
        fn is_cancelled(&self) -> bool {
            false
        }
        fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(std::future::pending())
        }
    }

    #[derive(Default)]
    struct FakeRunner {
        calls: Mutex<Vec<ProcessRequest>>,
    }
    impl ExternalProcessRunner for FakeRunner {
        fn run<'a>(
            &'a self,
            request: ProcessRequest,
            _cancellation: &'a dyn ProcessCancellation,
        ) -> ProcessFuture<'a> {
            self.calls.lock().expect("fake lock").push(request);
            Box::pin(async move {
                Ok(ProcessOutput::new(
                    ProcessStatus::new(true, Some(0)),
                    Vec::new(),
                    Vec::new(),
                    false,
                    false,
                ))
            })
        }
    }

    #[test]
    fn fake_runner_records_typed_requests_without_launching_a_vendor() {
        let runner = FakeRunner::default();
        let request = ProcessRequest::new(
            ExternalProgram::Vendor(VendorProgram::Codex),
            ["exec", "--help"],
            std::env::current_dir().expect("cwd"),
            Duration::from_secs(1),
            Duration::from_millis(100),
            NonZeroUsize::new(1024).expect("non-zero"),
        )
        .expect("request");
        let _result = runner.run(request, &NeverCancelled);
        assert_eq!(runner.calls.lock().expect("fake lock").len(), 1);
    }

    #[test]
    fn request_rejects_relative_working_directories_and_zero_durations() {
        let limit = NonZeroUsize::new(1).expect("non-zero");
        let error = ProcessRequest::new(
            ExternalProgram::Git(GitCliOperation::ExactDiff),
            std::iter::empty::<&str>(),
            PathBuf::from("relative"),
            Duration::from_secs(1),
            Duration::from_secs(1),
            limit,
        )
        .expect_err("relative cwd must fail");
        assert_eq!(
            error.kind(),
            ProcessRequestErrorKind::RelativeWorkingDirectory
        );
    }

    #[test]
    fn git_operation_prefix_cannot_be_replaced_by_caller_arguments() {
        let mut arguments = vec![OsString::from("--exit-code")];
        ExternalProgram::Git(GitCliOperation::ExactDiff).append_fixed_arguments(&mut arguments);
        assert_eq!(arguments, ["diff", "--exit-code"]);
    }

    #[test]
    fn larch_programs_are_derived_from_absolute_safe_roots() {
        let error = LarchProgram::bootstrap(Path::new("relative"))
            .expect_err("relative plugin root must fail");
        assert_eq!(
            error.kind(),
            ProcessRequestErrorKind::UnsafeLarchProgramRoot
        );
        let root = std::env::current_dir().expect("absolute cwd");
        let bootstrap = LarchProgram::bootstrap(&root).expect("safe bootstrap root");
        let binary = LarchProgram::binary(&root).expect("safe binary root");
        assert_eq!(
            bootstrap.executable(),
            root.join("scripts/larch.sh").as_os_str()
        );
        assert_eq!(binary.executable(), root.join("bin/larch").as_os_str());
    }

    #[test]
    fn captured_diagnostics_redact_before_display() {
        let token = ["ghp_", "abcdefghijklmnopqrstuvwxyz0123456789AB"].concat();
        let output = ProcessOutput::new(
            ProcessStatus::new(false, Some(1)),
            Vec::new(),
            token.as_bytes().to_vec(),
            false,
            false,
        );
        assert_eq!(output.safe_stderr().as_str(), "<REDACTED-TOKEN>");
    }

    #[test]
    fn debug_output_omits_arguments_environment_values_stdin_and_captured_bytes() {
        let token = ["ghp_", "abcdefghijklmnopqrstuvwxyz0123456789AB"].concat();
        let request = ProcessRequest::new(
            ExternalProgram::Vendor(VendorProgram::Codex),
            [token.as_str()],
            std::env::current_dir().expect("cwd"),
            Duration::from_secs(1),
            Duration::from_secs(1),
            NonZeroUsize::new(10).expect("non-zero"),
        )
        .expect("request")
        .with_environment(ChildEnvironment::OpenAiApiKey, token.as_str())
        .with_stdin(token.as_bytes().to_vec());
        let output = ProcessOutput::new(
            ProcessStatus::new(false, Some(1)),
            token.as_bytes().to_vec(),
            token.as_bytes().to_vec(),
            false,
            false,
        );

        assert!(!format!("{request:?}").contains(&token));
        assert!(!format!("{output:?}").contains(&token));
        let error = ProcessError::new(ProcessErrorKind::Wait, "failed", Some(output));
        assert!(!format!("{error:?}").contains(&token));
    }
}
