//! Rust owner for `implement scope-disposition` (#8612).
//!
//! Classifies diff content against plan scope, records operator disposition,
//! and validates shipping gates. Wire contracts match the retired Python owner.

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use larch_adapters::{GixRepository, github::DependencyTargetCheck};
use larch_core::{
    DuplicatePolicy, KvDocument, ParseOptions, ProcessOutput, RepositoryRead as _, Revision,
    StatusOptions, emit_kv, extract_firm_scope_paths, private_atomic_write,
    read_universal_newlines,
};
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};

use crate::{
    argparse_compat::{ParsedCommandLine, parse_with_flags, usage_error},
    implement_child_seam::resolve_plugin_root,
    implement_commands::read_kv_first,
    implement_dispatch_commands::delegate_verified_larch,
    issue_create_commands::FilingTarget,
    issue_dependency_commands::{EdgeAuthorization, apply_blocked_by, in_process_edge_with_id},
};

const PROGRAM: &str = "cli.py implement scope-disposition";
const USAGE: &str = "usage: cli.py implement scope-disposition [-h] {compute,record,validate-ship,invalidate-if-stale,render-deferred-inventory,summary-line} [--tmpdir TMPDIR] [--repo-root REPO_ROOT] [--plan-file PLAN_FILE] [--manifest-path MANIFEST_PATH] [--disposition {proceed-partial,bail-rescope}] [--repo REPO] [--tracking-issue TRACKING_ISSUE] [--run-id RUN_ID]";
const HELP: &str = concat!(
    "usage: cli.py implement scope-disposition [-h]\n",
    "                                          {compute,record,validate-ship,invalidate-if-stale,render-deferred-inventory,summary-line}\n",
    "                                          [--tmpdir TMPDIR] [--repo-root REPO_ROOT]\n",
    "                                          [--plan-file PLAN_FILE]\n",
    "                                          [--manifest-path MANIFEST_PATH]\n",
    "                                          [--disposition {proceed-partial,bail-rescope}]\n",
    "                                          [--repo REPO] [--tracking-issue TRACKING_ISSUE]\n",
    "                                          [--run-id RUN_ID]\n",
    "\n",
    "positional arguments:\n",
    "  {compute,record,validate-ship,invalidate-if-stale,render-deferred-inventory,summary-line}\n",
    "\n",
    "options:\n",
    "  -h, --help            show this help message and exit\n",
    "  --tmpdir TMPDIR\n",
    "  --repo-root REPO_ROOT\n",
    "  --plan-file PLAN_FILE\n",
    "  --manifest-path MANIFEST_PATH\n",
    "  --disposition {proceed-partial,bail-rescope}\n",
    "  --repo REPO\n",
    "  --tracking-issue TRACKING_ISSUE\n",
    "  --run-id RUN_ID"
);
const OPTIONS: [&str; 8] = [
    "--tmpdir",
    "--repo-root",
    "--plan-file",
    "--manifest-path",
    "--disposition",
    "--repo",
    "--tracking-issue",
    "--run-id",
];
const ACTIONS: [&str; 6] = [
    "compute",
    "record",
    "validate-ship",
    "invalidate-if-stale",
    "render-deferred-inventory",
    "summary-line",
];
const DISPOSITIONS: [&str; 2] = ["proceed-partial", "bail-rescope"];
const COVERAGE_JSON: &str = "plan-coverage.json";
const COVERAGE_ENV: &str = "plan-coverage.env";
const UNTOUCHED_PATHS: &str = "plan-coverage-untouched.txt";
const TODOS_LEFT: &str = "plan-coverage-todos-left.txt";
const DISPOSITION_JSON: &str = "scope-disposition.json";
const FALLBACK_PROVENANCE: &str = "scope-fallback-provenance.json";
const SHIP_PR_STATE: &str = "ship-pr-state.sh";
const SESSION_ENV: &str = "session-env.sh";
const MAX_TODO_ITEMS: usize = 20;
const MAX_TODO_CHARS: usize = 4000;
const MAX_UNTOUCHED_INVENTORY: usize = 80;
const MIDDLE_PERCENT: i64 = 20;
const MIDDLE_COUNT: i64 = 10;
const HIGH_PERCENT: i64 = 50;
const HIGH_COUNT: i64 = 30;
const STALE_LIVE: &str = "coverage artifact does not match live repository inputs";
const NO_TRUSTED_COVERAGE: &str = "scope disposition exists without trusted coverage";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlanCoverage {
    pub total: i64,
    pub touched: i64,
    pub untouched: i64,
    pub untouched_percent: i64,
    pub band: String,
    pub plan_paths: Vec<String>,
    pub touched_paths: Vec<String>,
    pub untouched_paths: Vec<String>,
    pub todos_left_count: i64,
    pub todos_left: Vec<String>,
    pub fingerprint: String,
    pub disposition_required: bool,
    pub plan_fidelity_forced: bool,
    pub coverage_file: String,
    pub untouched_file: String,
    pub todos_file: String,
}

#[derive(Clone, Debug, PartialEq)]
struct DispositionRecord {
    disposition: String,
    fingerprint: String,
    followup_issue_number: String,
    followup_issue_url: String,
    coverage_file: String,
}

#[derive(Clone, Debug)]
struct ValidationResult {
    ok: bool,
    required: bool,
    reason: String,
    coverage: Option<PlanCoverage>,
}

/// The narrow ship-gate result consumed by the Rust pre-driver.
pub struct ShipDispositionValidation {
    pub ok: bool,
    pub reason: String,
}

/// Trusted scope-disposition fields consumed while composing a PR body.
pub struct ShipPrDisposition {
    pub deferred_inventory: String,
    pub partial: bool,
}

/// Result of the ambient scope-disposition gate used by standalone PR mutations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrMutationScopeGate {
    Allowed,
    NeedsUser,
}

/// Closing-footer policy consumed by terminal teardown.
pub struct TeardownDisposition {
    pub partial: bool,
    pub recovered_stale_live: bool,
}

#[derive(Clone, Debug)]
struct BaselineResolution {
    sha: String,
    frozen_fallback_active: bool,
}

/// Internal provenance for frozen-fallback committed-path attribution.
#[derive(Clone, Debug)]
struct FallbackProvenance {
    session_id: String,
    anchor_head: String,
    path_signatures: BTreeMap<String, String>,
}

fn choices(values: &[&str]) -> String {
    values
        .iter()
        .map(|value| format!("'{value}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Render the optional `Plan coverage` body for the terminal report.
///
/// `final-report write` runs in this process, so it reads the line here instead
/// of re-entering the bootstrap. Callers keep the owner's own error text: an
/// expected post-merge stale fingerprint already degrades to an empty line, so
/// anything left is a coverage-integrity failure.
pub fn plan_coverage_report_line(tmpdir: &Path, manifest: Option<&Path>) -> Result<String, String> {
    plan_coverage_summary_line(tmpdir, manifest)
}

/// The plan-coverage measurement this module owns, for in-process callers.
///
/// `implement step2-dispatch` runs in this process, so it measures coverage
/// through the owner directly instead of re-entering the bootstrap for a value
/// it must then re-parse.
pub type PlanCoverageView = PlanCoverage;

/// Measure plan coverage without publishing any artifact.
///
/// # Errors
///
/// Returns the owner's own diagnostic when the plan or manifest cannot be read
/// or the baseline delta cannot be resolved.
pub fn compute_plan_coverage(
    tmpdir: &Path,
    repo_root: &Path,
    plan_file: Option<&Path>,
    manifest: Option<&Path>,
) -> Result<PlanCoverageView, String> {
    compute_coverage(tmpdir, repo_root, plan_file, manifest)
}

/// Validate the current plan-coverage disposition before any PR mutation.
///
/// This keeps the pre-driver inside the canonical scope owner instead of
/// reproducing its fingerprint and stale-artifact rules.
pub fn validate_ship_disposition(
    tmpdir: &Path,
    repo_root: &Path,
    manifest: Option<&Path>,
) -> Result<ShipDispositionValidation, String> {
    validate_for_ship(tmpdir, repo_root, manifest).map(|result| ShipDispositionValidation {
        ok: result.ok,
        reason: result.reason,
    })
}

/// Return the canonical deferred inventory and closing-footer policy.
///
/// The inventory read is also the owner's trusted-coverage integrity gate.
pub fn ship_pr_disposition(
    tmpdir: &Path,
    repo_root: &Path,
    manifest: Option<&Path>,
) -> Result<ShipPrDisposition, String> {
    let deferred_inventory = deferred_inventory(tmpdir, repo_root, manifest)?;
    let coverage = load_coverage(tmpdir)?;
    let record = load_disposition(tmpdir, coverage.as_ref())?;
    Ok(ShipPrDisposition {
        deferred_inventory,
        partial: record.is_some_and(|record| record.disposition == "proceed-partial"),
    })
}

/// Validate an ambient `/implement` context before a standalone PR mutation.
///
/// With no `IMPLEMENT_TMPDIR`, or with a session that has not materialized any
/// scope artifacts, this is a no-op. A declared context is validated before
/// the canonical ship gate reads it, matching the retired Python consumer.
pub fn validate_pr_mutation_scope(repo_root: &Path) -> Result<PrMutationScopeGate, String> {
    let Some(raw_tmpdir) = env::var_os("IMPLEMENT_TMPDIR").filter(|value| !value.is_empty()) else {
        return Ok(PrMutationScopeGate::Allowed);
    };
    let tmpdir = PathBuf::from(raw_tmpdir);
    larch_adapters::assert_no_symlink_path_or_ancestors(&tmpdir)
        .map_err(|error| format!("declared implement tmpdir is invalid: {error}"))?;
    let metadata = fs::symlink_metadata(&tmpdir)
        .map_err(|error| format!("declared implement tmpdir is invalid: {error}"))?;
    if !metadata.is_dir() {
        return Err(format!(
            "declared implement tmpdir is invalid: trusted artifact root is not a directory: {}",
            tmpdir.display()
        ));
    }
    let manifest = resolve_implement_manifest(&tmpdir, None)?;
    if !is_pr_mutation_gate_relevant(&tmpdir, manifest.as_deref()) {
        return Ok(PrMutationScopeGate::Allowed);
    }
    let validation = validate_for_ship(&tmpdir, repo_root, manifest.as_deref())?;
    Ok(if validation.ok {
        PrMutationScopeGate::Allowed
    } else {
        PrMutationScopeGate::NeedsUser
    })
}

/// Resolve terminal close-vs-part-of policy, with the one post-merge recovery.
pub fn teardown_disposition(
    tmpdir: &Path,
    repo_root: &Path,
    manifest: Option<&Path>,
    allow_persisted_recovery: bool,
) -> Result<TeardownDisposition, String> {
    match ship_pr_disposition(tmpdir, repo_root, manifest) {
        Ok(disposition) => Ok(TeardownDisposition {
            partial: disposition.partial,
            recovered_stale_live: false,
        }),
        Err(error) if error == STALE_LIVE && allow_persisted_recovery => {
            let coverage = load_coverage(tmpdir)?.ok_or_else(|| STALE_LIVE.to_owned())?;
            let record = load_disposition(tmpdir, Some(&coverage))?;
            Ok(TeardownDisposition {
                partial: record.is_some_and(|value| value.disposition == "proceed-partial"),
                recovered_stale_live: true,
            })
        }
        Err(error) => Err(error),
    }
}

/// Return whether teardown has a complete, trusted persisted coverage set.
pub fn has_persisted_coverage(tmpdir: &Path) -> Result<bool, String> {
    load_coverage(tmpdir).map(|coverage| coverage.is_some())
}

/// Resolve the repository root persisted by the session owner.
pub fn persisted_repo_root(tmpdir: &Path) -> Option<PathBuf> {
    resolve_persisted_repo_root(tmpdir)
}

/// The plan-coverage contract rows, in the order every consumer emits them.
///
/// `PLAN_COVERAGE_FINGERPRINT` is deliberately absent: only this command's own
/// envelope publishes it, and it appends the row itself.
#[must_use]
pub fn plan_coverage_contract_rows(coverage: &PlanCoverageView) -> Vec<(&'static str, String)> {
    coverage_contract_rows(coverage)
}

/// Measure plan coverage and publish its artifacts under `tmpdir`.
///
/// # Errors
///
/// Returns the owner's own diagnostic when measurement or publication fails.
pub fn compute_and_write_plan_coverage(
    tmpdir: &Path,
    repo_root: &Path,
    plan_file: Option<&Path>,
    manifest: Option<&Path>,
) -> Result<PlanCoverageView, String> {
    compute_and_write(tmpdir, repo_root, plan_file, manifest)
}

/// Remove a stale scope disposition and report whether it was invalidated.
///
/// Mirrors the `invalidate-if-stale` action for the commit-route coverage relay
/// (#8611): a disposition whose recorded inputs no longer match the live
/// coverage is deleted and reported as invalidated.
///
/// # Errors
///
/// Returns the owner's diagnostic when validation itself cannot complete.
pub fn invalidate_if_stale(
    tmpdir: &Path,
    repo_root: &Path,
    manifest: Option<&Path>,
) -> Result<bool, String> {
    let result = validate_for_ship(tmpdir, repo_root, manifest)?;
    let stale = result.reason == "scope-disposition-stale";
    if stale {
        let _ = fs::remove_file(tmpdir.join(DISPOSITION_JSON));
    }
    Ok(stale)
}

/// Public entry for `implement scope-disposition`.
pub fn scope_disposition(arguments: &[OsString]) -> ExitCode {
    let parsed = parse_with_flags(arguments, &OPTIONS, &["-h", "--help"], 1);
    if parsed.flag("-h") || parsed.flag("--help") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if let Some(error) = parsed.value_error() {
        return usage_error(USAGE, PROGRAM, error, 2);
    }
    let Some(action) = parsed
        .positional(0)
        .map(|value| value.to_string_lossy().into_owned())
    else {
        return usage_error(
            USAGE,
            PROGRAM,
            "the following arguments are required: action",
            2,
        );
    };
    if !ACTIONS.contains(&action.as_str()) {
        return usage_error(
            USAGE,
            PROGRAM,
            &format!(
                "argument action: invalid choice: '{action}' (choose from {})",
                choices(&ACTIONS)
            ),
            2,
        );
    }
    if let Some(error) = parsed.error() {
        return usage_error(USAGE, PROGRAM, &error, 2);
    }
    let tmpdir_raw = opt(&parsed, "--tmpdir")
        .or_else(|| env::var("IMPLEMENT_TMPDIR").ok())
        .unwrap_or_default();
    let tmpdir = PathBuf::from(&tmpdir_raw);
    if tmpdir_raw.is_empty() || !tmpdir.is_dir() {
        eprintln!("implement scope-disposition: --tmpdir is required");
        return ExitCode::from(2);
    }
    let repo_root = {
        let raw = opt(&parsed, "--repo-root").unwrap_or_default();
        if raw.is_empty() {
            env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        } else {
            PathBuf::from(raw)
        }
    };
    let repo_root = fs::canonicalize(&repo_root).unwrap_or(repo_root);
    let manifest = opt_path(&parsed, "--manifest-path");
    let plan_file = opt_path(&parsed, "--plan-file");
    let disposition = opt(&parsed, "--disposition").unwrap_or_else(|| "proceed-partial".to_owned());
    if !DISPOSITIONS.contains(&disposition.as_str()) {
        return usage_error(
            USAGE,
            PROGRAM,
            &format!(
                "argument --disposition: invalid choice: '{disposition}' (choose from {})",
                choices(&DISPOSITIONS)
            ),
            2,
        );
    }
    let request = ScopeRequest {
        action,
        tmpdir,
        repo_root,
        plan_file,
        manifest,
        disposition,
        repo: opt(&parsed, "--repo").unwrap_or_default(),
        tracking_issue: opt(&parsed, "--tracking-issue").unwrap_or_default(),
        run_id: opt(&parsed, "--run-id").unwrap_or_default(),
    };
    match run_action(&request) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("implement scope-disposition: {}", safe_line(&message, 300));
            ExitCode::from(4)
        }
    }
}

/// One validated invocation of `implement scope-disposition`.
struct ScopeRequest {
    action: String,
    tmpdir: PathBuf,
    repo_root: PathBuf,
    plan_file: Option<PathBuf>,
    manifest: Option<PathBuf>,
    disposition: String,
    repo: String,
    tracking_issue: String,
    run_id: String,
}

fn run_action(request: &ScopeRequest) -> Result<ExitCode, String> {
    let tmpdir = request.tmpdir.as_path();
    let repo_root = request.repo_root.as_path();
    let manifest = request.manifest.as_deref();
    match request.action.as_str() {
        "summary-line" => Ok(emit_summary_line(tmpdir, manifest)),
        "compute" => {
            let coverage =
                compute_and_write(tmpdir, repo_root, request.plan_file.as_deref(), manifest)?;
            emit_coverage(&coverage);
            Ok(ExitCode::SUCCESS)
        }
        "record" => {
            let record = record_disposition(
                tmpdir,
                &request.disposition,
                repo_root,
                manifest,
                &request.repo,
                &request.tracking_issue,
                &request.run_id,
            )?;
            emit_kv("SCOPE_DISPOSITION_RECORDED", "true");
            emit_kv("SCOPE_DISPOSITION", &record.disposition);
            if !record.followup_issue_number.is_empty() {
                emit_kv("FOLLOWUP_ISSUE_NUMBER", &record.followup_issue_number);
                emit_kv("FOLLOWUP_ISSUE_URL", &record.followup_issue_url);
            }
            Ok(ExitCode::SUCCESS)
        }
        "render-deferred-inventory" => {
            print!("{}", deferred_inventory(tmpdir, repo_root, manifest)?);
            Ok(ExitCode::SUCCESS)
        }
        "invalidate-if-stale" | "validate-ship" => {
            let result = validate_for_ship(tmpdir, repo_root, manifest)?;
            if request.action == "invalidate-if-stale" && result.reason == "scope-disposition-stale"
            {
                let _ = fs::remove_file(tmpdir.join(DISPOSITION_JSON));
            }
            if let Some(coverage) = &result.coverage {
                emit_coverage(coverage);
            }
            emit_kv(
                "SCOPE_DISPOSITION_VALID",
                if result.ok { "true" } else { "false" },
            );
            emit_kv(
                "SCOPE_DISPOSITION_REQUIRED",
                if result.required { "true" } else { "false" },
            );
            if !result.reason.is_empty() {
                emit_kv("SCOPE_DISPOSITION_REASON", &result.reason);
            }
            Ok(if result.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(3)
            })
        }
        other => Err(format!("unknown action {other}")),
    }
}

fn opt(parsed: &ParsedCommandLine, name: &str) -> Option<String> {
    parsed
        .value(name)
        .map(|value| value.to_string_lossy().into_owned())
}

fn opt_path(parsed: &ParsedCommandLine, name: &str) -> Option<PathBuf> {
    opt(parsed, name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn safe_line(value: &str, limit: usize) -> String {
    let text = value.replace(['\r', '\n'], " ").trim().to_owned();
    if text.chars().count() > limit {
        let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
        out.push('…');
        out
    } else {
        text
    }
}

fn artifact_present(path: &Path) -> bool {
    path.exists() || path.symlink_metadata().is_ok()
}

fn json_text(value: &Value) -> String {
    let mut text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_owned());
    text.push('\n');
    text
}

fn read_trusted_text(path: &Path) -> Result<String, String> {
    read_universal_newlines(path).ok_or_else(|| format!("unreadable: {}", path.display()))
}

fn write_trusted(path: &Path, text: &str, root: &Path) -> Result<(), String> {
    private_atomic_write(path, text, root).map_err(|error| error.to_string())
}

// Continued in part 2 via include — keep helpers below.
include!("implement_scope_disposition_commands_impl.rs");
