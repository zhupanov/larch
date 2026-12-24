//! Rust-owned, operator-only cleanup of the two retired run-log prefixes.
//!
//! Issue #7957 retires `s3://zhupanov/larch/run-logs/` and
//! `s3://zhupanov/agent-lint/run-logs/` after the #7966 tool-first migration.
//! `plan` is read-only. `apply` is the only destructive phase: it issues
//! exact-key, ETag-conditional deletes for the rows of one reviewed,
//! self-hashed plan. `verify` is read-only except for one create-only report
//! upload. Storage, JSON, and archive helpers live in
//! `run_log_migration_commands`, beside the historical repair commands.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::ExitCode,
};

use jiff::{SignedDuration, Timestamp};
use larch_adapters::{absolute_lexical, assert_no_symlink_path_or_ancestors};
use larch_core::{ObjectDelete, ObjectStore, ObjectStoreError, RunLogSlug, timestamp};
use serde_json::{Map, Value};

use crate::argparse_compat::{parse, parse_with_flags};
use crate::run_log_migration_commands::{
    FINAL_REPORT_SCHEMA, LayoutMapping, RUN_LOG_PREFIX, RemoteArchive, StorageRoot,
    aggregate_map_value, canonical_json, descriptor_from_value, descriptor_value, download_fresh,
    ensure_work_dir, exact_fields, has_help, is_lower_hex, json_object, list_archives,
    list_objects, live_mappings, load_legacy_inventory, materialize_modern_for_check,
    nested_aggregate_map_value, parse_archive_key, parse_unique_json, publish_final_report,
    read_json, required_values, retro_argument_failure, safe_snapshot_path, self_hashed,
    sha256_bytes, sha256_file, store_error, update_aggregate, utc_text, validate_object_relative,
    value_at_string, value_at_u64, verify_legacy_target, with_s3_store, write_json_atomic,
};

const COMMAND: &str = "cleanup-old-prefixes";
const PLAN_SCHEMA: &str = "larch-run-log-old-prefix-cleanup-plan-v1";
const AUDIT_SCHEMA: &str = "larch-run-log-old-prefix-cleanup-audit-v1";
const REPORT_SCHEMA: &str = "larch-run-log-old-prefix-cleanup-report-v1";
const MIGRATION_ISSUE_URL: &str = "https://github.com/zhupanov/larch/issues/7956";
const MIGRATION_PLAN_FILE: &str = "unavailable-pinned-by-final-report";
const RETENTION_DAYS: u32 = 30;
const MAX_MIGRATION_REPORT_BYTES: u64 = 64 * 1024 * 1024;
const MIGRATION_REPORTS: &str = "migration-reports/";
const PUBLISHED_REPORT_SUFFIX: &str = "-old-prefix-cleanup-v1.json";
const WILDCARDS: &[char] = &['*', '?', '['];
/// The only `(bucket, prefix)` pairs below which apply may ever delete.
const DELETABLE_PREFIXES: &[(&str, &str)] = &[
    ("zhupanov", "larch/run-logs/"),
    ("zhupanov", "agent-lint/run-logs/"),
];
/// Retained targets and provenance that no cleanup key may ever name.
const PROTECTED_PREFIXES: &[&str] = &["larch/larch/", "larch/agent-lint/", "larch/migration/"];
/// Migration provenance that verify proves unchanged after the cleanup.
const PROVENANCE_PREFIXES: &[&str] = &["larch/migration/", "larch/larch/migration-reports/"];

const PLAN_OPTIONS: &[&str] = &[
    "--larch-source-uri",
    "--larch-target-uri",
    "--agent-lint-source-uri",
    "--agent-lint-target-uri",
    "--legacy-schema",
    "--legacy-source-commit",
    "--legacy-inventory-key",
    "--legacy-inventory-sha256",
    "--migration-report-key",
    "--migration-report-sha256",
    "--migration-plan-sha256",
    "--migration-issue-json",
    "--migration-completed-at",
    "--larch-release",
    "--larch-config-sha256",
    "--agent-lint-config-sha256",
    "--operator",
    "--tool-version",
    "--source-commit",
    "--output",
    "--work-dir",
];
const APPLY_OPTIONS: &[&str] = &[
    "--plan",
    "--plan-sha256",
    "--audit",
    "--operator",
    "--approved-at",
];
const APPLY_FLAGS: &[&str] = &[
    "--authorize-old-prefix-deletion",
    "--confirm-rollback-not-required",
];
const VERIFY_OPTIONS: &[&str] = &[
    "--plan",
    "--plan-sha256",
    "--audit",
    "--work-dir",
    "--sync-evidence",
    "--final-report",
    "--publish-report-key",
];
const VERIFY_FLAGS: &[&str] = &["--authorize-report-publication"];
const USAGE: &str = "usage: cli.py run-log cleanup-old-prefixes [-h] {plan,apply,verify} ...";
const HELP: &str = "usage: cli.py run-log cleanup-old-prefixes [-h] {plan,apply,verify} ...\n\npositional arguments:\n  {plan,apply,verify}\n\noptions:\n  -h, --help           show this help message and exit";
const PLAN_USAGE: &str = "usage: cli.py run-log cleanup-old-prefixes plan [-h] --larch-source-uri LARCH_SOURCE_URI --larch-target-uri LARCH_TARGET_URI --agent-lint-source-uri AGENT_LINT_SOURCE_URI --agent-lint-target-uri AGENT_LINT_TARGET_URI --legacy-schema LEGACY_SCHEMA --legacy-source-commit LEGACY_SOURCE_COMMIT --legacy-inventory-key LEGACY_INVENTORY_KEY --legacy-inventory-sha256 LEGACY_INVENTORY_SHA256 --migration-report-key MIGRATION_REPORT_KEY --migration-report-sha256 MIGRATION_REPORT_SHA256 --migration-plan-sha256 MIGRATION_PLAN_SHA256 --migration-issue-json MIGRATION_ISSUE_JSON --migration-completed-at MIGRATION_COMPLETED_AT --larch-release LARCH_RELEASE --larch-config-sha256 LARCH_CONFIG_SHA256 --agent-lint-config-sha256 AGENT_LINT_CONFIG_SHA256 --operator OPERATOR --tool-version TOOL_VERSION --source-commit SOURCE_COMMIT --output OUTPUT --work-dir WORK_DIR";
const APPLY_USAGE: &str = "usage: cli.py run-log cleanup-old-prefixes apply [-h] --plan PLAN --plan-sha256 PLAN_SHA256 --audit AUDIT --operator OPERATOR --approved-at APPROVED_AT [--authorize-old-prefix-deletion] [--confirm-rollback-not-required]";
const VERIFY_USAGE: &str = "usage: cli.py run-log cleanup-old-prefixes verify [-h] --plan PLAN --plan-sha256 PLAN_SHA256 --audit AUDIT --work-dir WORK_DIR --sync-evidence SYNC_EVIDENCE --final-report FINAL_REPORT --publish-report-key PUBLISH_REPORT_KEY [--authorize-report-publication]";

/// Plan, apply, or verify the irreversible old run-log prefix cleanup.
pub fn cleanup_old_prefixes(arguments: &[OsString]) -> ExitCode {
    if arguments.is_empty() {
        return argument_failure(USAGE, "the following arguments are required: phase");
    }
    match arguments.first().and_then(|value| value.to_str()) {
        Some("-h" | "--help") => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        Some("plan") => plan_phase(&arguments[1..]),
        Some("apply") => apply_phase(&arguments[1..]),
        Some("verify") => verify_phase(&arguments[1..]),
        Some(value) => argument_failure(
            USAGE,
            &format!(
                "argument phase: invalid choice: '{value}' (choose from 'plan', 'apply', 'verify')"
            ),
        ),
        None => argument_failure(USAGE, "argument phase must be valid UTF-8"),
    }
}

fn argument_failure(usage: &str, message: &str) -> ExitCode {
    retro_argument_failure(COMMAND, usage, message)
}

fn failure(error: &str) -> ExitCode {
    eprintln!(
        "run-log cleanup-old-prefixes failed: {}",
        error.replace(['\n', '\r'], " ")
    );
    ExitCode::FAILURE
}

fn phase_help(arguments: &[OsString], usage: &str) -> bool {
    let help = has_help(arguments);
    if help {
        println!("{usage}\n\noptions:\n  -h, --help  show this help message and exit");
    }
    help
}

/// Destructive and publication flags must be spelled out, never abbreviated.
fn exact_flag(arguments: &[OsString], flag: &str) -> bool {
    arguments
        .iter()
        .any(|argument| argument.to_str() == Some(flag))
}

fn plan_phase(arguments: &[OsString]) -> ExitCode {
    if phase_help(arguments, PLAN_USAGE) {
        return ExitCode::SUCCESS;
    }
    let parsed = parse(arguments, PLAN_OPTIONS, 0);
    if let Some(error) = parsed.error() {
        return argument_failure(PLAN_USAGE, &error);
    }
    let values = match required_values(&parsed, PLAN_OPTIONS, COMMAND, PLAN_USAGE) {
        Ok(values) => values,
        Err(code) => return code,
    };
    let request = match PlanRequest::from_values(&values) {
        Ok(request) => request,
        Err(error) => return failure(&error),
    };
    match with_s3_store(|runtime, store| {
        runtime.block_on(plan_cleanup(store, &request, Timestamp::now()))
    }) {
        Ok(plan) => {
            let retained: usize = plan["mappings"].as_array().map_or(0, |mappings| {
                mappings
                    .iter()
                    .filter_map(|mapping| mapping["retained_target_only_keys"].as_array())
                    .map(Vec::len)
                    .sum()
            });
            println!("CLEANUP_PLAN_PATH={}", request.output.display());
            println!(
                "CLEANUP_PLAN_SHA256={}",
                plan["plan_sha256"].as_str().unwrap_or_default()
            );
            println!(
                "PLANNED_DELETIONS={}",
                plan["rows"].as_array().map_or(0, Vec::len)
            );
            println!("RETAINED_TARGET_ONLY={retained}");
            println!("CLEANUP_PLAN_OK=true");
            ExitCode::SUCCESS
        }
        Err(error) => failure(&error),
    }
}

fn apply_phase(arguments: &[OsString]) -> ExitCode {
    if phase_help(arguments, APPLY_USAGE) {
        return ExitCode::SUCCESS;
    }
    let parsed = parse_with_flags(arguments, APPLY_OPTIONS, APPLY_FLAGS, 0);
    if let Some(error) = parsed.error() {
        return argument_failure(APPLY_USAGE, &error);
    }
    let values = match required_values(&parsed, APPLY_OPTIONS, COMMAND, APPLY_USAGE) {
        Ok(values) => values,
        Err(code) => return code,
    };
    if !exact_flag(arguments, "--authorize-old-prefix-deletion") {
        return failure("old-prefix deletion requires --authorize-old-prefix-deletion");
    }
    if !exact_flag(arguments, "--confirm-rollback-not-required") {
        return failure("old-prefix deletion requires --confirm-rollback-not-required");
    }
    let request = ApplyRequest {
        plan: PathBuf::from(&values["--plan"]),
        plan_sha256: values["--plan-sha256"].clone(),
        audit: PathBuf::from(&values["--audit"]),
        operator: values["--operator"].clone(),
        approved_at: values["--approved-at"].clone(),
    };
    match with_s3_store(|runtime, store| {
        runtime.block_on(apply_cleanup(store, store, &request, Timestamp::now()))
    }) {
        Ok(outcome) => {
            println!("CLEANUP_AUDIT_PATH={}", request.audit.display());
            println!("DELETED_OBJECTS={}", outcome.deleted);
            println!("RESUMED_SKIPPED={}", outcome.resumed_skipped);
            println!("CLEANUP_APPLY_OK=true");
            ExitCode::SUCCESS
        }
        Err(error) => failure(&error),
    }
}

fn verify_phase(arguments: &[OsString]) -> ExitCode {
    if phase_help(arguments, VERIFY_USAGE) {
        return ExitCode::SUCCESS;
    }
    let parsed = parse_with_flags(arguments, VERIFY_OPTIONS, VERIFY_FLAGS, 0);
    if let Some(error) = parsed.error() {
        return argument_failure(VERIFY_USAGE, &error);
    }
    let values = match required_values(&parsed, VERIFY_OPTIONS, COMMAND, VERIFY_USAGE) {
        Ok(values) => values,
        Err(code) => return code,
    };
    if !exact_flag(arguments, "--authorize-report-publication") {
        return failure("cleanup report publication requires --authorize-report-publication");
    }
    let request = VerifyRequest {
        plan: PathBuf::from(&values["--plan"]),
        plan_sha256: values["--plan-sha256"].clone(),
        audit: PathBuf::from(&values["--audit"]),
        work_dir: PathBuf::from(&values["--work-dir"]),
        sync_evidence: PathBuf::from(&values["--sync-evidence"]),
        final_report: PathBuf::from(&values["--final-report"]),
        publish_report_key: values["--publish-report-key"].clone(),
    };
    match with_s3_store(|runtime, store| runtime.block_on(verify_cleanup(store, &request))) {
        Ok(report) => {
            println!("CLEANUP_REPORT_PATH={}", request.final_report.display());
            println!(
                "CLEANUP_REPORT_SHA256={}",
                report["report_sha256"].as_str().unwrap_or_default()
            );
            println!("PUBLISHED_REPORT_KEY={}", request.publish_report_key);
            println!("OLD_PREFIX_OBJECTS=0");
            println!(
                "VERIFIED_TARGETS={}",
                report["target_verification"]["objects"]
                    .as_u64()
                    .unwrap_or_default()
            );
            println!("CLEANUP_VERIFY_OK=true");
            ExitCode::SUCCESS
        }
        Err(error) => failure(&error),
    }
}

// Shared validation ---------------------------------------------------------

/// Validate one old source and retained target prefix pair, both bucket-relative.
fn validate_prefix_pair(source_prefix: &str, target_prefix: &str) -> Result<(), String> {
    let suffix = format!("/{RUN_LOG_PREFIX}");
    for prefix in [source_prefix, target_prefix] {
        if prefix.starts_with('/')
            || !prefix.ends_with(&suffix)
            || prefix.contains(WILDCARDS)
            || prefix.contains('\\')
        {
            return Err(
                "cleanup prefix must be a non-root, wildcard-free run-logs/ prefix".to_owned(),
            );
        }
        validate_object_relative(prefix.trim_end_matches('/'))?;
    }
    if source_prefix.starts_with(target_prefix) || target_prefix.starts_with(source_prefix) {
        return Err("cleanup source and target prefixes overlap".to_owned());
    }
    Ok(())
}

/// Return the exact allowlisted source and target prefixes of one mapping.
fn mapping_prefixes(mapping: &LayoutMapping) -> Result<(String, String), String> {
    mapping.validate()?;
    let source = mapping.source.key(RUN_LOG_PREFIX)?;
    let target = mapping.target.key(RUN_LOG_PREFIX)?;
    validate_prefix_pair(&source, &target)?;
    if !DELETABLE_PREFIXES
        .iter()
        .any(|(bucket, prefix)| *bucket == mapping.source.base.bucket && *prefix == source)
    {
        return Err("cleanup source prefix is not allowlisted".to_owned());
    }
    Ok((source, target))
}

/// Refuse every delete except the one exact old key a plan row names.
fn guard_delete(
    bucket: &str,
    key: &str,
    source_prefix: &str,
    planned_relative: &str,
    target_prefixes: &[&str],
) -> Result<(), String> {
    let allowed = DELETABLE_PREFIXES
        .iter()
        .any(|(allowed_bucket, prefix)| *allowed_bucket == bucket && *prefix == source_prefix);
    let exact = source_prefix
        .strip_suffix(RUN_LOG_PREFIX)
        .is_some_and(|root| key == format!("{root}{planned_relative}"));
    if !allowed
        || !exact
        || !key.starts_with(source_prefix)
        || key.contains(WILDCARDS)
        || parse_archive_key(planned_relative).is_err()
        || PROTECTED_PREFIXES
            .iter()
            .chain(target_prefixes)
            .any(|protected| key.starts_with(protected))
    {
        return Err("refusing to delete a key outside the planned old prefix".to_owned());
    }
    Ok(())
}

fn parse_utc(text: &str, field: &str) -> Result<Timestamp, String> {
    text.ends_with('Z')
        .then(|| timestamp::parse_rfc3339(text))
        .flatten()
        .ok_or_else(|| format!("{field} must be an RFC 3339 UTC timestamp"))
}

fn earliest_deletion(completed_at: Timestamp) -> Result<Timestamp, String> {
    completed_at
        .checked_add(SignedDuration::from_hours(i64::from(RETENTION_DAYS) * 24))
        .map_err(|_| "retention window overflowed".to_owned())
}

fn identity_text(value: &str, field: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value.len() > 200 || value.chars().any(char::is_control) {
        return Err(format!("{field} must be a short single-line identity"));
    }
    Ok(value.to_owned())
}

fn require_hex(value: &str, length: usize, field: &str) -> Result<(), String> {
    is_lower_hex(value, length)
        .then_some(())
        .ok_or_else(|| format!("{field} must be lowercase {length}-hex"))
}

/// Keep cleanup downloads out of any Git checkout.
fn ensure_cleanup_work_dir(path: &Path) -> Result<(), String> {
    if absolute_lexical(path)
        .ancestors()
        .any(|directory| directory.join(".git").exists())
    {
        return Err("cleanup work directory must be outside a Git checkout".to_owned());
    }
    ensure_work_dir(path)
}

/// Fixed, path-free error class for the audit trail and report.
fn error_token(message: &str) -> String {
    let mut token = String::new();
    for character in message.split(':').next().unwrap_or_default().chars() {
        if character.is_ascii_alphanumeric() {
            token.push(character.to_ascii_lowercase());
        } else if !token.is_empty() && !token.ends_with('-') {
            token.push('-');
        }
    }
    token.truncate(96);
    let token = token.trim_end_matches('-');
    if token.is_empty() {
        "unclassified-error".to_owned()
    } else {
        token.to_owned()
    }
}

fn object<'a>(value: &'a Value, context: &str) -> Result<&'a Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{context} is invalid"))
}

fn text(object: &Map<String, Value>, field: &str, context: &str) -> Result<String, String> {
    value_at_string(object, field)
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{context} field is invalid: {field}"))
}

fn number(object: &Map<String, Value>, field: &str, context: &str) -> Result<u64, String> {
    value_at_u64(object, field).map_err(|_| format!("{context} field is invalid: {field}"))
}

fn is_true(object: &Map<String, Value>, field: &str) -> bool {
    object.get(field) == Some(&Value::Bool(true))
}

fn run_logs_uri(root: &StorageRoot) -> Value {
    Value::String(format!("{}/{RUN_LOG_PREFIX}", root.uri()))
}

// plan ----------------------------------------------------------------------

struct PlanRequest {
    mappings: Vec<LayoutMapping>,
    migration_report_key: String,
    migration_report_sha256: String,
    migration_plan_sha256: String,
    migration_issue_json: PathBuf,
    migration_completed_at: String,
    larch_release: String,
    larch_config_sha256: String,
    agent_lint_config_sha256: String,
    operator: String,
    tool_version: String,
    source_commit: String,
    output: PathBuf,
    work_dir: PathBuf,
}

impl PlanRequest {
    fn from_values(values: &BTreeMap<String, String>) -> Result<Self, String> {
        let value = |name: &str| {
            values
                .get(name)
                .cloned()
                .ok_or_else(|| "cleanup parser lost a required value".to_owned())
        };
        for option in [
            "--larch-source-uri",
            "--larch-target-uri",
            "--agent-lint-source-uri",
            "--agent-lint-target-uri",
        ] {
            if value(option)?.contains(WILDCARDS) {
                return Err("storage roots must not contain wildcards".to_owned());
            }
        }
        Ok(Self {
            mappings: live_mappings(values)?,
            migration_report_key: value("--migration-report-key")?,
            migration_report_sha256: value("--migration-report-sha256")?,
            migration_plan_sha256: value("--migration-plan-sha256")?,
            migration_issue_json: PathBuf::from(value("--migration-issue-json")?),
            migration_completed_at: value("--migration-completed-at")?,
            larch_release: value("--larch-release")?,
            larch_config_sha256: value("--larch-config-sha256")?,
            agent_lint_config_sha256: value("--agent-lint-config-sha256")?,
            operator: value("--operator")?,
            tool_version: value("--tool-version")?,
            source_commit: value("--source-commit")?,
            output: PathBuf::from(value("--output")?),
            work_dir: PathBuf::from(value("--work-dir")?),
        })
    }
}

struct ReportRow {
    client: String,
    kind: String,
    skill: String,
    run_id: String,
    key: String,
    target_sha256: String,
    target_size: u64,
}

struct MigrationReport {
    verified_at: Timestamp,
    verified_at_text: String,
    rows: Vec<ReportRow>,
}

/// Verify the #7966 final report that replaces its lost frozen plan file.
fn verify_migration_report(
    value: &Value,
    expected_sha256: &str,
    expected_plan_sha256: &str,
) -> Result<MigrationReport, String> {
    const CONTEXT: &str = "migration final report";
    let report = object(value, CONTEXT)?;
    exact_fields(
        report,
        &[
            "apply_completed_at",
            "independent_verification",
            "migration_aggregates",
            "migration_plan_sha256",
            "report_sha256",
            "schema",
            "source_commit",
            "source_objects_retained",
            "target_writes_create_only",
            "tool_version",
        ],
        "migration final report fields are invalid",
    )?;
    let mut unsigned = report.clone();
    unsigned.remove("report_sha256");
    if sha256_bytes(&canonical_json(&Value::Object(unsigned))?) != expected_sha256
        || text(report, "report_sha256", CONTEXT)? != expected_sha256
    {
        return Err("migration final report digest does not match its pin".to_owned());
    }
    if text(report, "schema", CONTEXT)? != FINAL_REPORT_SCHEMA
        || text(report, "migration_plan_sha256", CONTEXT)? != expected_plan_sha256
        || !is_true(report, "source_objects_retained")
        || !is_true(report, "target_writes_create_only")
    {
        return Err("migration final report does not pin the completed migration".to_owned());
    }
    let verification = object(&report["independent_verification"], CONTEXT)?;
    exact_fields(
        verification,
        &[
            "completed_at",
            "rows",
            "target_manifestless_archives",
            "verified_archives",
        ],
        "migration final report verification is invalid",
    )?;
    let verified_at_text = text(verification, "completed_at", CONTEXT)?;
    let verified_at = parse_utc(&verified_at_text, "migration verification time")?;
    let raw_rows = verification
        .get("rows")
        .and_then(Value::as_array)
        .filter(|rows| !rows.is_empty())
        .ok_or_else(|| "migration final report rows are invalid".to_owned())?;
    if number(verification, "target_manifestless_archives", CONTEXT)? != 0
        || number(verification, "verified_archives", CONTEXT)? != raw_rows.len() as u64
    {
        return Err("migration final report verification is incomplete".to_owned());
    }
    let mut rows = Vec::with_capacity(raw_rows.len());
    let mut identities = BTreeSet::new();
    for raw in raw_rows {
        let row = report_row(raw)?;
        if !identities.insert(format!("{}\0{}", row.client, row.key.to_lowercase())) {
            return Err("migration final report has duplicate or case-colliding rows".to_owned());
        }
        rows.push(row);
    }
    Ok(MigrationReport {
        verified_at,
        verified_at_text,
        rows,
    })
}

fn report_row(value: &Value) -> Result<ReportRow, String> {
    const CONTEXT: &str = "migration final report row";
    let row = object(value, CONTEXT)?;
    exact_fields(
        row,
        &[
            "archive_kind",
            "client_repo",
            "run_id",
            "skill",
            "source_key",
            "target_key",
            "target_sha256",
            "target_size",
            "verified",
        ],
        "migration final report row fields are invalid",
    )?;
    let parsed = ReportRow {
        client: text(row, "client_repo", CONTEXT)?,
        kind: text(row, "archive_kind", CONTEXT)?,
        skill: text(row, "skill", CONTEXT)?,
        run_id: text(row, "run_id", CONTEXT)?,
        key: text(row, "source_key", CONTEXT)?,
        target_sha256: text(row, "target_sha256", CONTEXT)?,
        target_size: number(row, "target_size", CONTEXT)?,
    };
    let kind_allowed = matches!(
        (parsed.client.as_str(), parsed.kind.as_str()),
        ("larch", "legacy" | "modern") | ("agent-lint", "modern")
    );
    if !is_true(row, "verified")
        || !kind_allowed
        || text(row, "target_key", CONTEXT)? != parsed.key
        || parse_archive_key(&parsed.key)? != (parsed.skill.clone(), parsed.run_id.clone())
        || !is_lower_hex(&parsed.target_sha256, 64)
        || parsed.target_size == 0
    {
        return Err("migration final report row is not a verified archive".to_owned());
    }
    Ok(parsed)
}

/// Read the closed #7966 issue state exported by `gh issue view --json`.
fn migration_issue_closed_at(path: &Path) -> Result<String, String> {
    const CONTEXT: &str = "migration issue state";
    let value = read_json(path).map_err(|_| "migration issue state is unreadable".to_owned())?;
    let issue = object(&value, CONTEXT)?;
    exact_fields(
        issue,
        &["closedAt", "state", "url"],
        "migration issue state is invalid",
    )?;
    if text(issue, "url", CONTEXT)? != MIGRATION_ISSUE_URL {
        return Err("migration issue state names a different issue".to_owned());
    }
    if text(issue, "state", CONTEXT)? != "CLOSED" {
        return Err("migration issue is not closed".to_owned());
    }
    let closed_at = text(issue, "closedAt", CONTEXT)?;
    parse_utc(&closed_at, "migration issue close time")?;
    Ok(closed_at)
}

struct Retention {
    completed_at: Timestamp,
    earliest: Timestamp,
}

fn retention(completed_at: &str, plan_time: Timestamp) -> Result<Retention, String> {
    let completed_at = parse_utc(completed_at, "--migration-completed-at")?;
    let earliest = earliest_deletion(completed_at)?;
    if plan_time < earliest {
        return Err(format!(
            "the {RETENTION_DAYS}-day retention window has not elapsed"
        ));
    }
    Ok(Retention {
        completed_at,
        earliest,
    })
}

fn validate_plan_scalars(request: &PlanRequest) -> Result<(), String> {
    for (value, field) in [
        (
            &request.migration_report_sha256,
            "--migration-report-sha256",
        ),
        (&request.migration_plan_sha256, "--migration-plan-sha256"),
        (&request.larch_config_sha256, "--larch-config-sha256"),
        (
            &request.agent_lint_config_sha256,
            "--agent-lint-config-sha256",
        ),
    ] {
        require_hex(value, 64, field)?;
    }
    require_hex(&request.source_commit, 40, "--source-commit")?;
    identity_text(&request.operator, "--operator")?;
    identity_text(&request.tool_version, "--tool-version")?;
    identity_text(&request.larch_release, "--larch-release")?;
    Ok(())
}

/// Return the larch-target-relative path of a bucket-relative report key.
fn migration_report_relative(larch_target: &StorageRoot, key: &str) -> Result<String, String> {
    let relative = key
        .strip_prefix(&format!("{}/", larch_target.base.prefix))
        .filter(|relative| {
            !larch_target.base.prefix.is_empty()
                && relative.starts_with(MIGRATION_REPORTS)
                && relative.len() > MIGRATION_REPORTS.len()
                && Path::new(relative)
                    .extension()
                    .is_some_and(|extension| extension == "json")
                && !relative.contains(WILDCARDS)
        })
        .ok_or_else(|| {
            "report key must name one JSON object under migration-reports/".to_owned()
        })?;
    validate_object_relative(relative)?;
    Ok(relative.to_owned())
}

async fn download_migration_report(
    store: &dyn ObjectStore,
    larch_target: &StorageRoot,
    key: &str,
    work_dir: &Path,
) -> Result<Value, String> {
    let relative = migration_report_relative(larch_target, key)?;
    let metadata = store
        .metadata(&larch_target.base.bucket, &larch_target.key(&relative)?)
        .await
        .map_err(|error| store_error("metadata", error))?;
    if metadata.size == 0 || metadata.size > MAX_MIGRATION_REPORT_BYTES {
        return Err("migration final report size is outside limits".to_owned());
    }
    let destination = work_dir.join("migration-final-report.json");
    let path = download_fresh(store, larch_target, &relative, &destination, metadata.size).await?;
    let bytes = fs::read(&path)
        .map_err(|error| format!("could not read migration final report: {error}"))?;
    let text =
        std::str::from_utf8(&bytes).map_err(|_| "migration final report is invalid".to_owned())?;
    parse_unique_json(text, "migration final report is invalid")
}

async fn plan_cleanup(
    store: &dyn ObjectStore,
    request: &PlanRequest,
    plan_time: Timestamp,
) -> Result<Value, String> {
    validate_plan_scalars(request)?;
    let retention = retention(&request.migration_completed_at, plan_time)?;
    let issue_closed_at = migration_issue_closed_at(&request.migration_issue_json)?;
    ensure_cleanup_work_dir(&request.work_dir)?;
    let larch = request
        .mappings
        .iter()
        .find(|mapping| mapping.client_repo == "larch")
        .ok_or_else(|| "larch mapping is absent".to_owned())?;
    let report_value = download_migration_report(
        store,
        &larch.target,
        &request.migration_report_key,
        &request.work_dir,
    )
    .await?;
    let report = verify_migration_report(
        &report_value,
        &request.migration_report_sha256,
        &request.migration_plan_sha256,
    )?;
    if retention.completed_at < report.verified_at {
        return Err("migration completion precedes its independent verification".to_owned());
    }
    let (mappings, rows) = plan_mappings(store, request, &report).await?;
    let migration = migration_evidence(request, larch, &report, issue_closed_at);
    let unsigned = json_object([
        ("aggregates", plan_aggregates(&rows)?),
        ("created_at", Value::String(utc_text(plan_time))),
        (
            "legacy_descriptor",
            descriptor_value(larch.legacy_descriptor.as_ref()),
        ),
        ("mappings", Value::Array(mappings)),
        ("migration", migration),
        (
            "operator",
            Value::String(identity_text(&request.operator, "--operator")?),
        ),
        (
            "provenance",
            provenance_objects(store, larch, &request.migration_report_key).await?,
        ),
        (
            "releases",
            json_object([
                (
                    "agent_lint_config_sha256",
                    Value::String(request.agent_lint_config_sha256.clone()),
                ),
                (
                    "larch_config_sha256",
                    Value::String(request.larch_config_sha256.clone()),
                ),
                (
                    "larch_release",
                    Value::String(identity_text(&request.larch_release, "--larch-release")?),
                ),
            ]),
        ),
        (
            "retention",
            json_object([
                (
                    "earliest_deletion_at",
                    Value::String(utc_text(retention.earliest)),
                ),
                (
                    "migration_completed_at",
                    Value::String(utc_text(retention.completed_at)),
                ),
                ("retention_days", Value::from(RETENTION_DAYS)),
            ]),
        ),
        ("rows", Value::Array(rows)),
        ("schema", Value::String(PLAN_SCHEMA.to_owned())),
        (
            "source_commit",
            Value::String(request.source_commit.clone()),
        ),
        ("tool", Value::String("larch".to_owned())),
        (
            "tool_version",
            Value::String(identity_text(&request.tool_version, "--tool-version")?),
        ),
    ]);
    let plan = self_hashed(&unsigned, "plan_sha256")?;
    write_json_atomic(&request.output, &plan)?;
    Ok(plan)
}

/// Validate both clients and return their mapping records and sorted rows.
async fn plan_mappings(
    store: &dyn ObjectStore,
    request: &PlanRequest,
    report: &MigrationReport,
) -> Result<(Vec<Value>, Vec<Value>), String> {
    let mut rows = Vec::new();
    let mut mappings = Vec::new();
    for mapping in &request.mappings {
        let (source_prefix, target_prefix) = mapping_prefixes(mapping)?;
        let expected: BTreeMap<&str, &ReportRow> = report
            .rows
            .iter()
            .filter(|row| row.client == mapping.client_repo)
            .map(|row| (row.key.as_str(), row))
            .collect();
        let retained =
            plan_mapping_rows(store, mapping, &expected, &request.work_dir, &mut rows).await?;
        mappings.push(json_object([
            ("client_repo", Value::String(mapping.client_repo.clone())),
            ("retained_target_only_keys", Value::Array(retained)),
            ("source_prefix", Value::String(source_prefix)),
            ("source_run_logs_uri", run_logs_uri(&mapping.source)),
            ("source_uri", Value::String(mapping.source.uri())),
            ("target_prefix", Value::String(target_prefix)),
            ("target_run_logs_uri", run_logs_uri(&mapping.target)),
            ("target_uri", Value::String(mapping.target.uri())),
        ]));
    }
    if rows.len() != report.rows.len() {
        return Err("migration final report names an unmapped client".to_owned());
    }
    rows.sort_by_key(row_order);
    Ok((mappings, rows))
}

/// Record the #7966 identities that replace the lost frozen plan file.
fn migration_evidence(
    request: &PlanRequest,
    larch: &LayoutMapping,
    report: &MigrationReport,
    issue_closed_at: String,
) -> Value {
    json_object([
        (
            "final_report_key",
            Value::String(request.migration_report_key.clone()),
        ),
        (
            "final_report_schema",
            Value::String(FINAL_REPORT_SCHEMA.to_owned()),
        ),
        (
            "final_report_sha256",
            Value::String(request.migration_report_sha256.clone()),
        ),
        (
            "final_report_uri",
            Value::String(format!(
                "s3://{}/{}",
                larch.target.base.bucket, request.migration_report_key
            )),
        ),
        (
            "independent_verification_completed_at",
            Value::String(report.verified_at_text.clone()),
        ),
        ("issue_closed_at", Value::String(issue_closed_at)),
        ("issue_state", Value::String("CLOSED".to_owned())),
        ("issue_url", Value::String(MIGRATION_ISSUE_URL.to_owned())),
        (
            "migration_plan_file",
            Value::String(MIGRATION_PLAN_FILE.to_owned()),
        ),
        (
            "migration_plan_sha256",
            Value::String(request.migration_plan_sha256.clone()),
        ),
        ("verified_archives", Value::from(report.rows.len())),
    ])
}

fn is_provenance_key(key: &str) -> bool {
    PROVENANCE_PREFIXES
        .iter()
        .any(|prefix| key.starts_with(prefix))
        && !key.contains(WILDCARDS)
        && validate_object_relative(key).is_ok()
}

/// Record the migration provenance that the cleanup must leave unchanged.
async fn provenance_objects(
    store: &dyn ObjectStore,
    larch: &LayoutMapping,
    report_key: &str,
) -> Result<Value, String> {
    let bucket = larch.source.base.bucket.as_str();
    let mut objects = list_objects(store, bucket, &larch.source.key("migration/")?).await?;
    objects.push(
        store
            .metadata(&larch.target.base.bucket, report_key)
            .await
            .map_err(|error| store_error("metadata", error))?,
    );
    let mut entries = BTreeMap::new();
    for object in objects {
        let etag = object
            .etag
            .filter(|etag| !etag.is_empty())
            .ok_or_else(|| "remote object ETag is unavailable".to_owned())?;
        if !is_provenance_key(&object.key)
            || entries.insert(object.key, (object.size, etag)).is_some()
        {
            return Err("migration provenance inventory is invalid".to_owned());
        }
    }
    Ok(Value::Array(
        entries
            .into_iter()
            .map(|(key, (size, etag))| {
                json_object([
                    ("etag", Value::String(etag)),
                    ("key", Value::String(key)),
                    ("size", Value::from(size)),
                ])
            })
            .collect(),
    ))
}

fn row_order(row: &Value) -> (String, String) {
    (
        row["client_repo"].as_str().unwrap_or_default().to_owned(),
        row["source_key"].as_str().unwrap_or_default().to_owned(),
    )
}

/// Validate one client's old source and retained target against the report.
///
/// Appends one plan row per old source archive and returns the retained
/// target-only keys, which are valid post-cutover runs.
async fn plan_mapping_rows(
    store: &dyn ObjectStore,
    mapping: &LayoutMapping,
    expected: &BTreeMap<&str, &ReportRow>,
    work_dir: &Path,
    rows: &mut Vec<Value>,
) -> Result<Vec<Value>, String> {
    let source = list_archives(store, &mapping.source).await?;
    if !source
        .keys()
        .map(String::as_str)
        .eq(expected.keys().copied())
    {
        return Err("old source inventory differs from the migration report".to_owned());
    }
    let target = list_archives(store, &mapping.target).await?;
    let retained = retained_target_keys(&target, expected)?;
    let inventory = load_legacy_inventory(store, mapping, work_dir).await?;
    let legacy = expected
        .values()
        .filter(|row| row.kind == "legacy")
        .map(|row| row.key.as_str());
    if !inventory.archives.keys().map(String::as_str).eq(legacy) {
        return Err("legacy inventory differs from the migration report".to_owned());
    }
    for (index, row) in expected.values().enumerate() {
        let source_remote = &source[&row.key];
        let target_remote = target
            .get(&row.key)
            .ok_or_else(|| "target inventory differs from the migration report".to_owned())?;
        let destination =
            safe_snapshot_path(work_dir, "cleanup-source", &mapping.client_repo, &row.key)?;
        let snapshot = download_fresh(
            store,
            &mapping.source,
            &row.key,
            &destination,
            source_remote.remote.size,
        )
        .await?;
        let source_sha256 = sha256_file(&snapshot)?;
        let _ = fs::remove_file(&snapshot);
        let legacy_archive = inventory.archive_for(&row.key);
        let (expected_sha256, expected_size) = legacy_archive
            .map_or((row.target_sha256.as_str(), row.target_size), |legacy| {
                (legacy.archive_sha256.as_str(), legacy.archive_size)
            });
        if source_sha256 != expected_sha256 || source_remote.remote.size != expected_size {
            return Err("old source archive differs from its proven migration digest".to_owned());
        }
        let destination =
            safe_snapshot_path(work_dir, "cleanup-target", &mapping.client_repo, &row.key)?;
        let snapshot = download_fresh(
            store,
            &mapping.target,
            &row.key,
            &destination,
            target_remote.remote.size,
        )
        .await?;
        if sha256_file(&snapshot)? != row.target_sha256 {
            return Err("target digest differs from the migration report".to_owned());
        }
        let check = materialize_modern_for_check(&snapshot, target_remote, work_dir)?;
        if let Some(legacy) = legacy_archive {
            verify_legacy_target(&snapshot, target_remote, legacy, work_dir)?;
        }
        let _ = fs::remove_file(&snapshot);
        rows.push(json_object([
            ("archive_kind", Value::String(row.kind.clone())),
            ("client_repo", Value::String(mapping.client_repo.clone())),
            ("run_id", Value::String(row.run_id.clone())),
            ("skill", Value::String(row.skill.clone())),
            ("source_etag", Value::String(required_etag(source_remote)?)),
            ("source_key", Value::String(row.key.clone())),
            ("source_sha256", Value::String(source_sha256)),
            ("source_size", Value::from(source_remote.remote.size)),
            ("target_etag", Value::String(required_etag(target_remote)?)),
            ("target_expanded_bytes", Value::from(check.expanded_size)),
            ("target_key", Value::String(row.key.clone())),
            ("target_member_count", Value::from(check.member_count)),
            ("target_sha256", Value::String(row.target_sha256.clone())),
            ("target_size", Value::from(target_remote.remote.size)),
        ]));
        if (index + 1) % 100 == 0 {
            eprintln!(
                "plan {}: validated {}/{}",
                mapping.client_repo,
                index + 1,
                expected.len()
            );
        }
    }
    Ok(retained)
}

/// Require every report target at its size; return the target-only keys.
fn retained_target_keys(
    target: &BTreeMap<String, RemoteArchive>,
    expected: &BTreeMap<&str, &ReportRow>,
) -> Result<Vec<Value>, String> {
    let mut retained = Vec::new();
    for (key, remote) in target {
        match expected.get(key.as_str()) {
            Some(row) if remote.remote.size != row.target_size => {
                return Err("target inventory differs from the migration report".to_owned());
            }
            Some(_) => {}
            None => retained.push(json_object([
                ("etag", Value::String(required_etag(remote)?)),
                ("key", Value::String(key.clone())),
                ("size", Value::from(remote.remote.size)),
            ])),
        }
    }
    Ok(retained)
}

fn required_etag(remote: &RemoteArchive) -> Result<String, String> {
    remote
        .remote
        .etag
        .clone()
        .filter(|etag| !etag.is_empty())
        .ok_or_else(|| "remote object ETag is unavailable".to_owned())
}

#[derive(Default)]
struct Totals {
    objects: u64,
    source_bytes: u64,
    target_bytes: u64,
    target_members: u64,
    target_expanded_bytes: u64,
}

impl Totals {
    fn add(&mut self, row: &PlanRow) -> Result<(), String> {
        let sum = |left: u64, right: u64| {
            left.checked_add(right)
                .ok_or_else(|| "cleanup aggregate overflowed".to_owned())
        };
        self.objects = sum(self.objects, 1)?;
        self.source_bytes = sum(self.source_bytes, row.source_size)?;
        self.target_bytes = sum(self.target_bytes, row.target_size)?;
        self.target_members = sum(self.target_members, row.target_member_count)?;
        self.target_expanded_bytes = sum(self.target_expanded_bytes, row.target_expanded_bytes)?;
        Ok(())
    }

    fn value(&self) -> Value {
        json_object([
            ("objects", Value::from(self.objects)),
            ("source_bytes", Value::from(self.source_bytes)),
            ("target_bytes", Value::from(self.target_bytes)),
            (
                "target_expanded_bytes",
                Value::from(self.target_expanded_bytes),
            ),
            ("target_members", Value::from(self.target_members)),
        ])
    }
}

type Aggregate = BTreeMap<String, BTreeMap<String, u64>>;

fn plan_aggregates(rows: &[Value]) -> Result<Value, String> {
    let mut by_client = Aggregate::new();
    let mut by_client_skill: BTreeMap<String, Aggregate> = BTreeMap::new();
    let mut by_kind = Aggregate::new();
    let mut totals = Totals::default();
    for value in rows {
        let row = plan_row(value)?;
        for counters in [
            by_client.entry(row.client.clone()).or_default(),
            by_client_skill
                .entry(row.client.clone())
                .or_default()
                .entry(row.skill.clone())
                .or_default(),
            by_kind.entry(row.kind.clone()).or_default(),
        ] {
            update_aggregate(counters, row.source_size, row.target_size)?;
        }
        totals.add(&row)?;
    }
    Ok(json_object([
        ("by_archive_kind", aggregate_map_value(by_kind)),
        ("by_client", aggregate_map_value(by_client)),
        (
            "by_client_and_skill",
            nested_aggregate_map_value(by_client_skill),
        ),
        ("totals", totals.value()),
    ]))
}

// Reviewed plan loading -----------------------------------------------------

struct PlanRow {
    client: String,
    kind: String,
    skill: String,
    key: String,
    source_size: u64,
    source_etag: String,
    target_size: u64,
    target_etag: String,
    target_sha256: String,
    target_member_count: u64,
    target_expanded_bytes: u64,
}

struct RetainedObject {
    key: String,
    size: u64,
    etag: String,
}

struct CleanupMapping {
    client: String,
    source: StorageRoot,
    target: StorageRoot,
    source_prefix: String,
    target_prefix: String,
    retained: Vec<RetainedObject>,
}

struct CleanupPlan {
    plan_sha256: String,
    created_at: Timestamp,
    earliest_deletion: Timestamp,
    value: Value,
    mappings: Vec<CleanupMapping>,
    rows: Vec<PlanRow>,
    provenance: Vec<RetainedObject>,
}

impl CleanupPlan {
    fn mapping(&self, client: &str) -> Result<&CleanupMapping, String> {
        self.mappings
            .iter()
            .find(|mapping| mapping.client == client)
            .ok_or_else(|| "cleanup plan row names an unmapped client".to_owned())
    }

    fn client_rows<'a>(&'a self, client: &'a str) -> impl Iterator<Item = &'a PlanRow> + 'a {
        self.rows.iter().filter(move |row| row.client == client)
    }
}

fn plan_row(value: &Value) -> Result<PlanRow, String> {
    const CONTEXT: &str = "cleanup plan row";
    let row = object(value, CONTEXT)?;
    exact_fields(
        row,
        &[
            "archive_kind",
            "client_repo",
            "run_id",
            "skill",
            "source_etag",
            "source_key",
            "source_sha256",
            "source_size",
            "target_etag",
            "target_expanded_bytes",
            "target_key",
            "target_member_count",
            "target_sha256",
            "target_size",
        ],
        "cleanup plan row fields are invalid",
    )?;
    let parsed = PlanRow {
        client: text(row, "client_repo", CONTEXT)?,
        kind: text(row, "archive_kind", CONTEXT)?,
        skill: text(row, "skill", CONTEXT)?,
        key: text(row, "source_key", CONTEXT)?,
        source_size: number(row, "source_size", CONTEXT)?,
        source_etag: text(row, "source_etag", CONTEXT)?,
        target_size: number(row, "target_size", CONTEXT)?,
        target_etag: text(row, "target_etag", CONTEXT)?,
        target_sha256: text(row, "target_sha256", CONTEXT)?,
        target_member_count: number(row, "target_member_count", CONTEXT)?,
        target_expanded_bytes: number(row, "target_expanded_bytes", CONTEXT)?,
    };
    if !matches!(parsed.kind.as_str(), "legacy" | "modern")
        || text(row, "target_key", CONTEXT)? != parsed.key
        || parse_archive_key(&parsed.key)? != (parsed.skill.clone(), text(row, "run_id", CONTEXT)?)
        || !is_lower_hex(&text(row, "source_sha256", CONTEXT)?, 64)
        || !is_lower_hex(&parsed.target_sha256, 64)
        || parsed.source_size == 0
        || parsed.target_size == 0
    {
        return Err("cleanup plan row identity is invalid".to_owned());
    }
    Ok(parsed)
}

fn retained_object(value: &Value) -> Result<RetainedObject, String> {
    const CONTEXT: &str = "cleanup plan retained target";
    let entry = object(value, CONTEXT)?;
    exact_fields(
        entry,
        &["etag", "key", "size"],
        "cleanup plan retained target is invalid",
    )?;
    Ok(RetainedObject {
        key: text(entry, "key", CONTEXT)?,
        size: number(entry, "size", CONTEXT)?,
        etag: text(entry, "etag", CONTEXT)?,
    })
}

fn cleanup_mapping(value: &Value, descriptor: &Value) -> Result<CleanupMapping, String> {
    const CONTEXT: &str = "cleanup plan mapping";
    let mapping = object(value, CONTEXT)?;
    exact_fields(
        mapping,
        &[
            "client_repo",
            "retained_target_only_keys",
            "source_prefix",
            "source_run_logs_uri",
            "source_uri",
            "target_prefix",
            "target_run_logs_uri",
            "target_uri",
        ],
        "cleanup plan mapping fields are invalid",
    )?;
    let client = text(mapping, "client_repo", CONTEXT)?;
    let layout = LayoutMapping {
        legacy_descriptor: if client == "larch" {
            descriptor_from_value(descriptor)?
        } else {
            None
        },
        client_repo: client.clone(),
        source: StorageRoot::parse(&text(mapping, "source_uri", CONTEXT)?)?,
        target: StorageRoot::parse(&text(mapping, "target_uri", CONTEXT)?)?,
    };
    let (source_prefix, target_prefix) = mapping_prefixes(&layout)?;
    if text(mapping, "source_prefix", CONTEXT)? != source_prefix
        || text(mapping, "target_prefix", CONTEXT)? != target_prefix
        || mapping.get("source_run_logs_uri") != Some(&run_logs_uri(&layout.source))
        || mapping.get("target_run_logs_uri") != Some(&run_logs_uri(&layout.target))
    {
        return Err("cleanup plan mapping prefixes are invalid".to_owned());
    }
    let retained = mapping
        .get("retained_target_only_keys")
        .and_then(Value::as_array)
        .ok_or_else(|| "cleanup plan retained targets are invalid".to_owned())?
        .iter()
        .map(retained_object)
        .collect::<Result<Vec<_>, _>>()?;
    for retained in &retained {
        parse_archive_key(&retained.key)?;
    }
    Ok(CleanupMapping {
        client,
        source: layout.source,
        target: layout.target,
        source_prefix,
        target_prefix,
        retained,
    })
}

fn plan_retention(plan: &Map<String, Value>) -> Result<(Timestamp, Timestamp), String> {
    const CONTEXT: &str = "cleanup plan retention";
    let created_at = parse_utc(
        &text(plan, "created_at", "cleanup plan")?,
        "cleanup plan time",
    )?;
    let retention = object(&plan["retention"], CONTEXT)?;
    exact_fields(
        retention,
        &[
            "earliest_deletion_at",
            "migration_completed_at",
            "retention_days",
        ],
        "cleanup plan retention is invalid",
    )?;
    let completed_at = parse_utc(
        &text(retention, "migration_completed_at", CONTEXT)?,
        "cleanup plan migration completion time",
    )?;
    let earliest = parse_utc(
        &text(retention, "earliest_deletion_at", CONTEXT)?,
        "cleanup plan earliest deletion time",
    )?;
    if number(retention, "retention_days", CONTEXT)? != u64::from(RETENTION_DAYS)
        || earliest != earliest_deletion(completed_at)?
        || created_at < earliest
    {
        return Err("cleanup plan retention evidence is invalid".to_owned());
    }
    Ok((created_at, earliest))
}

fn plan_rows(raw_rows: &[Value], mappings: &[CleanupMapping]) -> Result<Vec<PlanRow>, String> {
    let mut rows: Vec<PlanRow> = Vec::with_capacity(raw_rows.len());
    for raw in raw_rows {
        let row = plan_row(raw)?;
        if rows
            .last()
            .is_some_and(|previous| (&previous.client, &previous.key) >= (&row.client, &row.key))
        {
            return Err("cleanup plan rows are not unique and canonically ordered".to_owned());
        }
        let mapping = mappings
            .iter()
            .find(|mapping| mapping.client == row.client)
            .ok_or_else(|| "cleanup plan row names an unmapped client".to_owned())?;
        if (row.kind == "legacy" && row.client != "larch")
            || mapping
                .retained
                .iter()
                .any(|retained| retained.key == row.key)
        {
            return Err("cleanup plan row identity is invalid".to_owned());
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return Err("cleanup plan rows are invalid".to_owned());
    }
    Ok(rows)
}

/// Load the reviewed plan only when its self-digest equals the operator pin.
fn load_cleanup_plan(path: &Path, expected_sha256: &str) -> Result<CleanupPlan, String> {
    require_hex(expected_sha256, 64, "--plan-sha256")?;
    let value = read_json(path)?;
    let plan = object(&value, "cleanup plan")?;
    exact_fields(
        plan,
        &[
            "aggregates",
            "created_at",
            "legacy_descriptor",
            "mappings",
            "migration",
            "operator",
            "plan_sha256",
            "provenance",
            "releases",
            "retention",
            "rows",
            "schema",
            "source_commit",
            "tool",
            "tool_version",
        ],
        "cleanup plan fields are invalid",
    )?;
    let mut unsigned = plan.clone();
    unsigned.remove("plan_sha256");
    if plan.get("plan_sha256").and_then(Value::as_str) != Some(expected_sha256)
        || sha256_bytes(&canonical_json(&Value::Object(unsigned))?) != expected_sha256
    {
        return Err("cleanup plan digest does not match the reviewed pin".to_owned());
    }
    if plan.get("schema").and_then(Value::as_str) != Some(PLAN_SCHEMA) {
        return Err("cleanup plan schema is invalid".to_owned());
    }
    let (created_at, earliest_deletion) = plan_retention(plan)?;
    let mappings: Vec<CleanupMapping> = plan
        .get("mappings")
        .and_then(Value::as_array)
        .ok_or_else(|| "cleanup plan mappings are invalid".to_owned())?
        .iter()
        .map(|mapping| cleanup_mapping(mapping, &plan["legacy_descriptor"]))
        .collect::<Result<_, _>>()?;
    if !mappings
        .iter()
        .map(|mapping| mapping.client.as_str())
        .eq(["larch", "agent-lint"])
    {
        return Err("cleanup plan must map exactly larch and agent-lint".to_owned());
    }
    let raw_rows = plan
        .get("rows")
        .and_then(Value::as_array)
        .ok_or_else(|| "cleanup plan rows are invalid".to_owned())?;
    let rows = plan_rows(raw_rows, &mappings)?;
    if plan_aggregates(raw_rows)? != plan["aggregates"] {
        return Err("cleanup plan aggregates differ from its rows".to_owned());
    }
    let provenance: Vec<RetainedObject> = plan
        .get("provenance")
        .and_then(Value::as_array)
        .filter(|entries| !entries.is_empty())
        .ok_or_else(|| "cleanup plan provenance is invalid".to_owned())?
        .iter()
        .map(retained_object)
        .collect::<Result<_, _>>()?;
    if !provenance.iter().all(|entry| is_provenance_key(&entry.key))
        || !provenance.windows(2).all(|pair| pair[0].key < pair[1].key)
    {
        return Err("cleanup plan provenance is invalid".to_owned());
    }
    Ok(CleanupPlan {
        plan_sha256: expected_sha256.to_owned(),
        created_at,
        earliest_deletion,
        value,
        mappings,
        rows,
        provenance,
    })
}

// Append-only audit trail ---------------------------------------------------

#[derive(Default)]
struct AuditLog {
    exists: bool,
    deleted: BTreeMap<(String, String), String>,
    operators: BTreeSet<String>,
    approvals: BTreeSet<String>,
    started_at: Option<String>,
    error_tokens: Vec<String>,
}

impl AuditLog {
    fn completed(&self, client: &str, key: &str) -> bool {
        self.deleted
            .contains_key(&(client.to_owned(), key.to_owned()))
    }
}

/// Parse an existing audit file bound to `plan`, rejecting any foreign line.
fn load_audit(path: &Path, plan: &CleanupPlan) -> Result<AuditLog, String> {
    let absolute = absolute_lexical(path);
    assert_no_symlink_path_or_ancestors(&absolute)?;
    let bytes = match fs::symlink_metadata(&absolute) {
        Ok(metadata) if metadata.file_type().is_file() => {
            fs::read(&absolute).map_err(|error| format!("could not read cleanup audit: {error}"))?
        }
        Ok(_) => return Err("cleanup audit path is not a regular file".to_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(format!("could not inspect cleanup audit: {error}")),
    };
    let mut audit = AuditLog::default();
    if bytes.is_empty() {
        return Ok(audit);
    }
    audit.exists = true;
    let body = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|content| content.strip_suffix('\n'))
        .ok_or_else(|| "cleanup audit is invalid or ends with a partial line".to_owned())?;
    for (index, line) in body.split('\n').enumerate() {
        let value = parse_unique_json(line, "cleanup audit is invalid")?;
        let line = object(&value, "cleanup audit line")?;
        match (index, line.get("kind").and_then(Value::as_str)) {
            (0, Some("header")) => audit_header(line, plan)?,
            (0, _) | (_, Some("header")) => {
                return Err("cleanup audit header is invalid".to_owned());
            }
            (_, Some("session")) => audit_session(line, &mut audit)?,
            (_, Some("deleted")) => audit_deletion(line, plan, &mut audit)?,
            (_, Some("failure")) => {
                let token = text(line, "error_token", "cleanup audit failure")?;
                audit.error_tokens.push(token);
            }
            _ => return Err("cleanup audit line kind is invalid".to_owned()),
        }
    }
    Ok(audit)
}

fn audit_header(line: &Map<String, Value>, plan: &CleanupPlan) -> Result<(), String> {
    exact_fields(
        line,
        &["kind", "plan_sha256", "schema"],
        "cleanup audit header is invalid",
    )?;
    if line.get("schema").and_then(Value::as_str) != Some(AUDIT_SCHEMA)
        || line.get("plan_sha256").and_then(Value::as_str) != Some(plan.plan_sha256.as_str())
    {
        return Err("cleanup audit is bound to a different plan".to_owned());
    }
    Ok(())
}

fn audit_session(line: &Map<String, Value>, audit: &mut AuditLog) -> Result<(), String> {
    const CONTEXT: &str = "cleanup audit session";
    exact_fields(
        line,
        &["approved_at", "kind", "operator", "started_at"],
        "cleanup audit session is invalid",
    )?;
    audit.operators.insert(text(line, "operator", CONTEXT)?);
    audit.approvals.insert(text(line, "approved_at", CONTEXT)?);
    let started_at = text(line, "started_at", CONTEXT)?;
    audit.started_at.get_or_insert(started_at);
    Ok(())
}

fn audit_deletion(
    line: &Map<String, Value>,
    plan: &CleanupPlan,
    audit: &mut AuditLog,
) -> Result<(), String> {
    const CONTEXT: &str = "cleanup audit deletion";
    exact_fields(
        line,
        &[
            "absence_verified",
            "client_repo",
            "deleted_at",
            "etag",
            "key",
            "kind",
            "size",
            "status",
            "target_verified",
        ],
        "cleanup audit deletion is invalid",
    )?;
    let client = text(line, "client_repo", CONTEXT)?;
    let key = text(line, "key", CONTEXT)?;
    let row = plan
        .rows
        .iter()
        .find(|row| row.client == client && row.key == key)
        .ok_or_else(|| "cleanup audit names an unplanned deletion".to_owned())?;
    if line.get("status").and_then(Value::as_str) != Some("deleted")
        || !is_true(line, "absence_verified")
        || !is_true(line, "target_verified")
        || number(line, "size", CONTEXT)? != row.source_size
        || text(line, "etag", CONTEXT)? != row.source_etag
    {
        return Err("cleanup audit deletion differs from the plan".to_owned());
    }
    let deleted_at = text(line, "deleted_at", CONTEXT)?;
    if audit.deleted.insert((client, key), deleted_at).is_some() {
        return Err("cleanup audit has a duplicate deletion".to_owned());
    }
    Ok(())
}

/// Append-only audit writer that syncs every complete line.
struct AuditWriter {
    file: fs::File,
}

impl AuditWriter {
    fn open(path: &Path) -> Result<Self, String> {
        let absolute = absolute_lexical(path);
        assert_no_symlink_path_or_ancestors(&absolute)?;
        let file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&absolute)
            .map_err(|error| format!("could not open cleanup audit: {error}"))?;
        Ok(Self { file })
    }

    fn append(&mut self, value: &Value) -> Result<(), String> {
        let mut line = serde_json::to_vec(value)
            .map_err(|error| format!("could not encode cleanup audit: {error}"))?;
        line.push(b'\n');
        self.file
            .write_all(&line)
            .and_then(|()| self.file.sync_all())
            .map_err(|error| format!("could not append cleanup audit: {error}"))
    }
}

// apply ---------------------------------------------------------------------

struct ApplyRequest {
    plan: PathBuf,
    plan_sha256: String,
    audit: PathBuf,
    operator: String,
    approved_at: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ApplyOutcome {
    deleted: usize,
    resumed_skipped: usize,
}

async fn apply_cleanup(
    store: &dyn ObjectStore,
    deleter: &dyn ObjectDelete,
    request: &ApplyRequest,
    started: Timestamp,
) -> Result<ApplyOutcome, String> {
    let plan = load_cleanup_plan(&request.plan, &request.plan_sha256)?;
    let operator = identity_text(&request.operator, "--operator")?;
    let approved_at = parse_utc(&request.approved_at, "--approved-at")?;
    if approved_at < plan.earliest_deletion
        || approved_at < plan.created_at
        || approved_at > started
    {
        return Err("approval time is outside the plan's deletion window".to_owned());
    }
    let audit = load_audit(&request.audit, &plan)?;
    let mut writer = AuditWriter::open(&request.audit)?;
    if !audit.exists {
        writer.append(&json_object([
            ("kind", Value::String("header".to_owned())),
            ("plan_sha256", Value::String(plan.plan_sha256.clone())),
            ("schema", Value::String(AUDIT_SCHEMA.to_owned())),
        ]))?;
    }
    writer.append(&json_object([
        ("approved_at", Value::String(utc_text(approved_at))),
        ("kind", Value::String("session".to_owned())),
        ("operator", Value::String(operator)),
        ("started_at", Value::String(utc_text(started))),
    ]))?;
    let mut last_attempted = None;
    let result = apply_rows(
        store,
        deleter,
        &plan,
        &audit,
        &mut writer,
        &mut last_attempted,
    )
    .await;
    let Err(error) = result else {
        return result;
    };
    // Stop issuing deletes, then record the stop point and both re-listings.
    let (source_counts, target_counts) = relist_counts(store, &plan).await;
    let (client, key) = last_attempted.map_or((Value::Null, Value::Null), |(client, key)| {
        (Value::String(client), Value::String(key))
    });
    let recorded = writer.append(&json_object([
        ("error_token", Value::String(error_token(&error))),
        ("failed_at", Value::String(utc_text(Timestamp::now()))),
        ("kind", Value::String("failure".to_owned())),
        ("last_attempted_client", client),
        ("last_attempted_key", key),
        ("source_objects_remaining", source_counts),
        ("target_objects", target_counts),
    ]));
    Err(match recorded {
        Ok(()) => error,
        Err(audit_error) => format!("{error}; {audit_error}"),
    })
}

/// Re-list both prefixes after a failure; an invalid listing records `null`.
async fn relist_counts(store: &dyn ObjectStore, plan: &CleanupPlan) -> (Value, Value) {
    let mut sources = Map::new();
    let mut targets = Map::new();
    for mapping in &plan.mappings {
        for (root, counts) in [
            (&mapping.source, &mut sources),
            (&mapping.target, &mut targets),
        ] {
            let count = list_archives(store, root)
                .await
                .map_or(Value::Null, |listing| Value::from(listing.len()));
            counts.insert(mapping.client.clone(), count);
        }
    }
    (Value::Object(sources), Value::Object(targets))
}

fn same_object(remote: Option<&RemoteArchive>, size: u64, etag: &str) -> bool {
    remote.is_some_and(|remote| {
        remote.remote.size == size && remote.remote.etag.as_deref() == Some(etag)
    })
}

/// Recheck both complete inventories against the plan before any delete.
async fn recheck_inventories(
    store: &dyn ObjectStore,
    plan: &CleanupPlan,
    audit: &AuditLog,
) -> Result<(), String> {
    for mapping in &plan.mappings {
        let planned: BTreeMap<&str, &PlanRow> = plan
            .client_rows(&mapping.client)
            .map(|row| (row.key.as_str(), row))
            .collect();
        let source = list_archives(store, &mapping.source).await?;
        for (key, remote) in &source {
            let row = planned
                .get(key.as_str())
                .ok_or_else(|| "old source prefix contains an unplanned object".to_owned())?;
            if !same_object(Some(remote), row.source_size, &row.source_etag) {
                return Err("source object changed after planning".to_owned());
            }
            if audit.completed(&mapping.client, key) {
                return Err("audited source deletion reappeared".to_owned());
            }
        }
        if planned
            .keys()
            .any(|key| !source.contains_key(*key) && !audit.completed(&mapping.client, key))
        {
            return Err("planned source object is absent without a completed audit row".to_owned());
        }
        let target = list_archives(store, &mapping.target).await?;
        if !planned
            .values()
            .all(|row| same_object(target.get(&row.key), row.target_size, &row.target_etag))
            || !mapping.retained.iter().all(|retained| {
                same_object(target.get(&retained.key), retained.size, &retained.etag)
            })
        {
            return Err("target object is missing or changed after planning".to_owned());
        }
    }
    Ok(())
}

async fn expect_target_unchanged(
    store: &dyn ObjectStore,
    mapping: &CleanupMapping,
    row: &PlanRow,
) -> Result<(), String> {
    let head = store
        .metadata(&mapping.target.base.bucket, &mapping.target.key(&row.key)?)
        .await
        .map_err(|error| store_error("target metadata", error))?;
    if head.size != row.target_size || head.etag.as_deref() != Some(row.target_etag.as_str()) {
        return Err("target object changed after planning".to_owned());
    }
    Ok(())
}

async fn expect_source_absent(
    store: &dyn ObjectStore,
    bucket: &str,
    key: &str,
) -> Result<(), String> {
    match store.metadata(bucket, key).await {
        Err(ObjectStoreError::NotFound) => Ok(()),
        Ok(_) => Err("source object is still present after its deletion".to_owned()),
        Err(error) => Err(store_error("source metadata", error)),
    }
}

async fn apply_rows(
    store: &dyn ObjectStore,
    deleter: &dyn ObjectDelete,
    plan: &CleanupPlan,
    audit: &AuditLog,
    writer: &mut AuditWriter,
    last_attempted: &mut Option<(String, String)>,
) -> Result<ApplyOutcome, String> {
    recheck_inventories(store, plan, audit).await?;
    let target_prefixes: Vec<&str> = plan
        .mappings
        .iter()
        .map(|mapping| mapping.target_prefix.as_str())
        .collect();
    let mut outcome = ApplyOutcome::default();
    for (index, row) in plan.rows.iter().enumerate() {
        *last_attempted = Some((row.client.clone(), row.key.clone()));
        let mapping = plan.mapping(&row.client)?;
        let bucket = mapping.source.base.bucket.as_str();
        let key = mapping.source.key(&row.key)?;
        guard_delete(
            bucket,
            &key,
            &mapping.source_prefix,
            &row.key,
            &target_prefixes,
        )?;
        if audit.completed(&row.client, &row.key) {
            expect_source_absent(store, bucket, &key).await?;
            expect_target_unchanged(store, mapping, row).await?;
            outcome.resumed_skipped += 1;
            continue;
        }
        let head = store
            .metadata(bucket, &key)
            .await
            .map_err(|error| store_error("source metadata", error))?;
        if head.size != row.source_size || head.etag.as_deref() != Some(row.source_etag.as_str()) {
            return Err("source object changed after planning".to_owned());
        }
        expect_target_unchanged(store, mapping, row).await?;
        deleter
            .delete_if_match(bucket, &key, &row.source_etag)
            .await
            .map_err(|error| store_error("conditional delete", error))?;
        expect_source_absent(store, bucket, &key).await?;
        expect_target_unchanged(store, mapping, row).await?;
        writer.append(&json_object([
            ("absence_verified", Value::Bool(true)),
            ("client_repo", Value::String(row.client.clone())),
            ("deleted_at", Value::String(utc_text(Timestamp::now()))),
            ("etag", Value::String(row.source_etag.clone())),
            ("key", Value::String(row.key.clone())),
            ("kind", Value::String("deleted".to_owned())),
            ("size", Value::from(row.source_size)),
            ("status", Value::String("deleted".to_owned())),
            ("target_verified", Value::Bool(true)),
        ]))?;
        outcome.deleted += 1;
        if (index + 1) % 100 == 0 {
            eprintln!("apply: processed {}/{}", index + 1, plan.rows.len());
        }
    }
    *last_attempted = None;
    Ok(outcome)
}

// verify --------------------------------------------------------------------

struct VerifyRequest {
    plan: PathBuf,
    plan_sha256: String,
    audit: PathBuf,
    work_dir: PathBuf,
    sync_evidence: PathBuf,
    final_report: PathBuf,
    publish_report_key: String,
}

/// Validate operator cold and warm reader evidence for both clients.
fn sync_evidence(path: &Path, plan: &CleanupPlan) -> Result<Value, String> {
    const CONTEXT: &str = "sync evidence";
    let value = read_json(path).map_err(|_| "sync evidence is unreadable".to_owned())?;
    let clients = object(&value, CONTEXT)?;
    exact_fields(
        clients,
        &["agent-lint", "larch"],
        "sync evidence clients are invalid",
    )?;
    for mapping in &plan.mappings {
        let evidence = object(&clients[&mapping.client], CONTEXT)?;
        exact_fields(
            evidence,
            &[
                "analysis_consumers",
                "cold_downloaded",
                "cold_listed",
                "storage_origin_id",
                "warm_downloaded",
                "warm_present",
                "warm_repaired",
            ],
            "sync evidence fields are invalid",
        )?;
        let required = plan.client_rows(&mapping.client).count() + mapping.retained.len();
        let cold_listed = number(evidence, "cold_listed", CONTEXT)?;
        let consumers_valid = evidence
            .get("analysis_consumers")
            .and_then(Value::as_array)
            .is_some_and(|consumers| {
                !consumers.is_empty()
                    && consumers
                        .iter()
                        .all(|consumer| consumer.as_str().is_some_and(RunLogSlug::is_valid))
            });
        if !consumers_valid
            || cold_listed < required as u64
            || number(evidence, "cold_downloaded", CONTEXT)? != cold_listed
            || number(evidence, "warm_present", CONTEXT)? != cold_listed
            || number(evidence, "warm_downloaded", CONTEXT)? != 0
            || number(evidence, "warm_repaired", CONTEXT)? != 0
            || !is_lower_hex(&text(evidence, "storage_origin_id", CONTEXT)?, 64)
        {
            return Err("cold or warm reader validation did not pass".to_owned());
        }
    }
    Ok(value)
}

/// Verify empty old prefixes and every unchanged target; return recomputed totals.
async fn verify_targets(
    store: &dyn ObjectStore,
    plan: &CleanupPlan,
    work_dir: &Path,
) -> Result<Totals, String> {
    let mut totals = Totals::default();
    for mapping in &plan.mappings {
        if !list_archives(store, &mapping.source).await?.is_empty() {
            return Err("old source prefix is not empty".to_owned());
        }
        let target = list_archives(store, &mapping.target).await?;
        if !mapping
            .retained
            .iter()
            .all(|retained| same_object(target.get(&retained.key), retained.size, &retained.etag))
        {
            return Err("retained target-only object is missing or changed".to_owned());
        }
        for row in plan.client_rows(&mapping.client) {
            let remote = target
                .get(&row.key)
                .filter(|remote| same_object(Some(remote), row.target_size, &row.target_etag))
                .ok_or_else(|| "target object is missing or changed after cleanup".to_owned())?;
            let destination =
                safe_snapshot_path(work_dir, "cleanup-verify", &mapping.client, &row.key)?;
            let snapshot = download_fresh(
                store,
                &mapping.target,
                &row.key,
                &destination,
                row.target_size,
            )
            .await?;
            if sha256_file(&snapshot)? != row.target_sha256 {
                return Err("target digest changed after cleanup".to_owned());
            }
            let check = materialize_modern_for_check(&snapshot, remote, work_dir)?;
            let _ = fs::remove_file(&snapshot);
            if check.member_count as u64 != row.target_member_count
                || check.expanded_size != row.target_expanded_bytes
            {
                return Err("target materialization changed after cleanup".to_owned());
            }
            totals.add(row)?;
        }
    }
    if totals.value() != plan.value["aggregates"]["totals"] {
        return Err("recomputed target totals differ from the plan".to_owned());
    }
    Ok(totals)
}

/// Prove the legacy inventory, residual archive, and migration reports unchanged.
async fn verify_provenance(store: &dyn ObjectStore, plan: &CleanupPlan) -> Result<(), String> {
    let bucket = &plan.mapping("larch")?.source.base.bucket;
    for entry in &plan.provenance {
        let head = store
            .metadata(bucket, &entry.key)
            .await
            .map_err(|error| store_error("provenance metadata", error))?;
        if head.size != entry.size || head.etag.as_deref() != Some(entry.etag.as_str()) {
            return Err("migration provenance object changed after planning".to_owned());
        }
    }
    Ok(())
}

fn validate_publish_key(plan: &CleanupPlan, key: &str) -> Result<String, String> {
    let relative = migration_report_relative(&plan.mapping("larch")?.target, key)?;
    if !relative.ends_with(PUBLISHED_REPORT_SUFFIX) {
        return Err("published cleanup report key is invalid".to_owned());
    }
    Ok(relative)
}

fn deletion_summary(plan: &CleanupPlan, audit: &AuditLog) -> Result<(Value, Value), String> {
    let mut rows = Vec::with_capacity(plan.rows.len());
    let mut by_client = Aggregate::new();
    let mut by_client_skill: BTreeMap<String, Aggregate> = BTreeMap::new();
    let mut overall = BTreeMap::new();
    for row in &plan.rows {
        let deleted_at = audit
            .deleted
            .get(&(row.client.clone(), row.key.clone()))
            .ok_or_else(|| "cleanup audit lacks a completed deletion".to_owned())?;
        for counters in [
            by_client.entry(row.client.clone()).or_default(),
            by_client_skill
                .entry(row.client.clone())
                .or_default()
                .entry(row.skill.clone())
                .or_default(),
            &mut overall,
        ] {
            for (field, amount) in [("objects", 1), ("bytes", row.source_size)] {
                let total = counters.entry(field.to_owned()).or_default();
                *total = total
                    .checked_add(amount)
                    .ok_or_else(|| "cleanup aggregate overflowed".to_owned())?;
            }
        }
        rows.push(json_object([
            ("absence_verified", Value::Bool(true)),
            ("client_repo", Value::String(row.client.clone())),
            ("deleted", Value::Bool(true)),
            ("deleted_at", Value::String(deleted_at.clone())),
            ("size", Value::from(row.source_size)),
            ("source_key", Value::String(row.key.clone())),
        ]));
    }
    let summary = json_object([
        ("by_client", aggregate_map_value(by_client)),
        (
            "by_client_and_skill",
            nested_aggregate_map_value(by_client_skill),
        ),
        (
            "bytes",
            Value::from(overall.get("bytes").copied().unwrap_or(0)),
        ),
        (
            "objects",
            Value::from(overall.get("objects").copied().unwrap_or(0)),
        ),
    ]);
    Ok((summary, Value::Array(rows)))
}

fn apply_summary(audit: &AuditLog) -> Value {
    let strings = |values: &BTreeSet<String>| {
        Value::Array(values.iter().cloned().map(Value::String).collect())
    };
    json_object([
        ("approved_at", strings(&audit.approvals)),
        (
            "completed_at",
            audit
                .deleted
                .values()
                .max()
                .cloned()
                .map_or(Value::Null, Value::String),
        ),
        (
            "error_tokens",
            Value::Array(
                audit
                    .error_tokens
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        ),
        ("operators", strings(&audit.operators)),
        (
            "started_at",
            audit.started_at.clone().map_or(Value::Null, Value::String),
        ),
    ])
}

fn target_verification(plan: &CleanupPlan, totals: &Totals) -> Value {
    let retained: usize = plan
        .mappings
        .iter()
        .map(|mapping| mapping.retained.len())
        .sum();
    json_object([
        ("compressed_bytes", Value::from(totals.target_bytes)),
        ("expanded_bytes", Value::from(totals.target_expanded_bytes)),
        ("manifestless_archives", Value::from(0)),
        ("members", Value::from(totals.target_members)),
        ("objects", Value::from(totals.objects)),
        ("retained_target_only_objects", Value::from(retained)),
    ])
}

async fn verify_cleanup(store: &dyn ObjectStore, request: &VerifyRequest) -> Result<Value, String> {
    let verify_started = Timestamp::now();
    let plan = load_cleanup_plan(&request.plan, &request.plan_sha256)?;
    let publish_relative = validate_publish_key(&plan, &request.publish_report_key)?;
    ensure_cleanup_work_dir(&request.work_dir)?;
    let audit = load_audit(&request.audit, &plan)?;
    let (deleted, rows) = deletion_summary(&plan, &audit)?;
    let cache_validation = sync_evidence(&request.sync_evidence, &plan)?;
    let totals = verify_targets(store, &plan, &request.work_dir).await?;
    verify_provenance(store, &plan).await?;
    let mappings = plan
        .mappings
        .iter()
        .map(|mapping| {
            json_object([
                ("client_repo", Value::String(mapping.client.clone())),
                (
                    "retained_target_only_objects",
                    Value::from(mapping.retained.len()),
                ),
                ("source_objects_remaining", Value::from(0)),
                ("source_run_logs_uri", run_logs_uri(&mapping.source)),
                ("target_run_logs_uri", run_logs_uri(&mapping.target)),
            ])
        })
        .collect();
    let unsigned = json_object([
        ("apply", apply_summary(&audit)),
        ("cache_validation", cache_validation),
        ("cleanup_plan_created_at", plan.value["created_at"].clone()),
        ("cleanup_plan_operator", plan.value["operator"].clone()),
        (
            "cleanup_plan_sha256",
            Value::String(plan.plan_sha256.clone()),
        ),
        ("deleted", deleted),
        ("mappings", Value::Array(mappings)),
        ("migration", plan.value["migration"].clone()),
        ("rows", rows),
        ("schema", Value::String(REPORT_SCHEMA.to_owned())),
        ("source_commit", plan.value["source_commit"].clone()),
        ("target_and_provenance_retained", Value::Bool(true)),
        ("target_verification", target_verification(&plan, &totals)),
        ("tool_version", plan.value["tool_version"].clone()),
        (
            "verify_completed_at",
            Value::String(utc_text(Timestamp::now())),
        ),
        ("verify_started_at", Value::String(utc_text(verify_started))),
    ]);
    let report = self_hashed(&unsigned, "report_sha256")?;
    write_json_atomic(&request.final_report, &report)?;
    publish_final_report(
        store,
        &plan.mapping("larch")?.target,
        &publish_relative,
        &request.final_report,
        &request.work_dir,
    )
    .await?;
    Ok(report)
}

#[cfg(test)]
#[path = "../tests/support/run_log_prefix_cleanup_commands_unit.rs"]
mod tests;
