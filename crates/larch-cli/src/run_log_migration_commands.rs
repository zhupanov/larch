//! Historical run-log repair commands and the archive, storage, mapping, report
//! and verification helpers of the old-prefix cleaner.
//!
//! These verbs intentionally keep their state local to an operator supplied
//! work directory.  They neither use a Python fallback nor mutate source
//! archives.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ffi::OsString,
    fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    process::ExitCode,
};

use larch_adapters::{
    absolute_lexical, assert_no_symlink_path_or_ancestors, run_lifecycle, runtime::LarchRuntime,
    s3_storage::S3Storage,
};
use larch_core::timestamp::{self, SecondsFormat};
use larch_core::{
    ObjectStore, ObjectStoreError, OrderedJson, RemoteObject, RunLogSlug, StorageBase,
    ordered_field, ordered_insert, ordered_value_is_truthy, parse_storage_base_uri,
    validate_client_repo,
};
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use tempfile::{NamedTempFile, TempDir};
use unicode_normalization::UnicodeNormalization as _;

use crate::argparse_compat::{ParsedCommandLine, parse_with_flags};

const RETRO_V3_OPTIONS: &[&str] = &["--root"];
const RETRO_CURSOR_OPTIONS: &[&str] = &["--root", "--run-id"];
const RETRO_FLAGS: &[&str] = &["--dry-run"];
const RETRO_V3_USAGE: &str = "usage: cli.py [-h] [--root ROOT] [--dry-run]";
const RETRO_CURSOR_USAGE: &str = "usage: cli.py [-h] [--root ROOT] [--dry-run] [--run-id RUN_ID]";
const RETRO_V3_HELP: &str = "usage: cli.py [-h] [--root ROOT] [--dry-run]\n\nretro_v3_sweep.py \u{2014} transform committed session-transcript.jsonl files to v3\nformat.\n\noptions:\n  -h, --help   show this help message and exit\n  --root ROOT  Repo root (default: cwd)\n  --dry-run    Report without writing";
const RETRO_CURSOR_HELP: &str = "usage: cli.py [-h] [--root ROOT] [--dry-run] [--run-id RUN_ID]\n\nretro_fix_cursor.py \u{2014} retro-fix Cursor pricing in committed final-summary.md files.\n\noptions:\n  -h, --help         show this help message and exit\n  --root ROOT        Repo root (default: cwd)\n  --dry-run          Report without writing\n  --run-id RUN_ID    Fix only this specific run ID";

const V3_TRANSCRIPT_RELATIVE: &str = "larch-logs/implement/*/session-transcript.jsonl";
const CURSOR_INPUT_RATE_PER_M: f64 = 0.75;
const CURSOR_CACHE_READ_RATE_PER_M: f64 = 0.45;
const CURSOR_OUTPUT_RATE_PER_M: f64 = 2.75;

pub const FINAL_REPORT_SCHEMA: &str = "larch-run-log-layout-final-report-v1";
pub const RUN_LOG_PREFIX: &str = "run-logs/";
const MAX_INVENTORY_BYTES: u64 = 96 * 1024 * 1024;
const MAX_INVENTORY_ARCHIVES: usize = 5_000;
const MAX_INVENTORY_SOURCE_FILES: usize = 250_000;
const MAX_ARCHIVE_MEMBERS: usize = 10_000;
const MAX_ARCHIVE_MEMBER_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ARCHIVE_EXPANDED_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_LIST_PAGES: usize = 10_000;

/// Execute the one-time v3 session-transcript sweep.
pub fn retro_v3_sweep(arguments: &[OsString]) -> ExitCode {
    if has_help(arguments) {
        println!("{RETRO_V3_HELP}");
        return ExitCode::SUCCESS;
    }
    let parsed = parse_with_flags(arguments, RETRO_V3_OPTIONS, RETRO_FLAGS, 0);
    if let Some(error) = parsed.error() {
        return retro_argument_failure("retro-v3-sweep", RETRO_V3_USAGE, &error);
    }
    let root = parsed
        .value("--root")
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    let dry_run = parsed.flag("--dry-run");
    match retro_v3_sweep_impl(&root, dry_run) {
        Ok(outcome) => {
            if outcome.files.is_empty() {
                eprintln!(
                    "retro-v3-sweep: no files matched {V3_TRANSCRIPT_RELATIVE} under {}",
                    root.display()
                );
                return ExitCode::SUCCESS;
            }
            for file in outcome.changed {
                let key = if dry_run {
                    "DRY_RUN_PATH"
                } else {
                    "CHANGED_PATH"
                };
                println!("{key}={file}");
            }
            let verb = if dry_run {
                "would transform"
            } else {
                "transformed"
            };
            println!(
                "retro-v3-sweep: {verb} {}, skipped {} (already v3), empty/unparseable {}",
                outcome.counts.transformed, outcome.counts.skipped, outcome.counts.empty
            );
            ExitCode::SUCCESS
        }
        Err(error) => retro_failure("retro-v3-sweep", &error),
    }
}

/// Execute the one-time Cursor cost repair sweep.
pub fn retro_fix_cursor(arguments: &[OsString]) -> ExitCode {
    if has_help(arguments) {
        println!("{RETRO_CURSOR_HELP}");
        return ExitCode::SUCCESS;
    }
    let parsed = parse_with_flags(arguments, RETRO_CURSOR_OPTIONS, RETRO_FLAGS, 0);
    if let Some(error) = parsed.error() {
        return retro_argument_failure("retro-fix-cursor", RETRO_CURSOR_USAGE, &error);
    }
    let root = parsed
        .value("--root")
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    let run_id = match parsed.value("--run-id") {
        Some(value) => match value.to_str() {
            Some(value) => Some(value),
            None => {
                return retro_argument_failure(
                    "retro-fix-cursor",
                    RETRO_CURSOR_USAGE,
                    "argument --run-id must be valid UTF-8",
                );
            }
        },
        None => None,
    };
    let dry_run = parsed.flag("--dry-run");
    match retro_fix_cursor_impl(&root, dry_run, run_id) {
        Ok(outcome) => {
            if outcome.files.is_empty() {
                eprintln!("retro-fix-cursor: no final-summary.md files found");
                return ExitCode::SUCCESS;
            }
            for file in outcome.changed {
                let key = if dry_run {
                    "DRY_RUN_PATH"
                } else {
                    "CHANGED_PATH"
                };
                println!("{key}={file}");
            }
            let verb = if dry_run { "would fix" } else { "fixed" };
            println!(
                "retro-fix-cursor: {verb} {}, skipped-no-cursor {}, skipped-no-report {}, \
                 skipped-no-buckets {}, skipped-no-cache-read {}, skipped-already-correct {}, \
                 skipped-format-mismatch {}",
                outcome.counts.fixed,
                outcome.counts.no_cursor,
                outcome.counts.no_report,
                outcome.counts.no_buckets,
                outcome.counts.no_cache_read,
                outcome.counts.already_correct,
                outcome.counts.format_mismatch,
            );
            ExitCode::SUCCESS
        }
        Err(error) => retro_failure("retro-fix-cursor", &error),
    }
}

pub fn has_help(arguments: &[OsString]) -> bool {
    arguments
        .iter()
        .any(|argument| matches!(argument.to_str(), Some("-h" | "--help")))
}

pub fn retro_argument_failure(command: &str, usage: &str, message: &str) -> ExitCode {
    eprintln!("{usage}");
    eprintln!("cli.py run-log {command}: error: {message}");
    ExitCode::from(2)
}

fn retro_failure(command: &str, error: &str) -> ExitCode {
    eprintln!("{command} failed: {}", error.replace(['\n', '\r'], " "));
    ExitCode::FAILURE
}

#[derive(Default)]
struct RetroV3Counts {
    transformed: usize,
    skipped: usize,
    empty: usize,
}

struct RetroV3Outcome {
    files: Vec<PathBuf>,
    changed: Vec<String>,
    counts: RetroV3Counts,
}

fn retro_v3_sweep_impl(root: &Path, dry_run: bool) -> Result<RetroV3Outcome, String> {
    let root = trusted_root(root)?;
    let files = transcript_files(&root)?;
    let mut counts = RetroV3Counts::default();
    let mut changed = Vec::new();
    for path in &files {
        let status = transform_transcript(path, dry_run)?;
        match status {
            TranscriptStatus::Transformed => {
                counts.transformed += 1;
                changed.push(relative_display(&root, path)?);
            }
            TranscriptStatus::Skipped => counts.skipped += 1,
            TranscriptStatus::Empty => counts.empty += 1,
        }
    }
    Ok(RetroV3Outcome {
        files,
        changed,
        counts,
    })
}

#[derive(Clone, Copy)]
enum TranscriptStatus {
    Transformed,
    Skipped,
    Empty,
}

fn transform_transcript(path: &Path, dry_run: bool) -> Result<TranscriptStatus, String> {
    let content = read_regular_utf8_lossy(path)?;
    let lines: Vec<&str> = content.lines().collect();
    let Some(header_line) = lines.first() else {
        return Ok(TranscriptStatus::Empty);
    };
    let Ok(OrderedJson::Object(mut header)) = serde_json::from_str(header_line) else {
        return Ok(TranscriptStatus::Empty);
    };
    if ordered_number_is_three(ordered_field(&header, "v")) {
        return Ok(TranscriptStatus::Skipped);
    }
    ordered_insert(
        &mut header,
        "v",
        OrderedJson::Number(serde_json::Number::from(3)),
    );
    ordered_insert(
        &mut header,
        "policy",
        OrderedJson::String("prose-errors-only".to_owned()),
    );
    let mut turns = Vec::new();
    for line in lines
        .iter()
        .skip(1)
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
    {
        let Ok(OrderedJson::Object(mut record)) = serde_json::from_str(line) else {
            continue;
        };
        let Some(OrderedJson::Array(blocks)) = ordered_field(&record, "blocks") else {
            turns.push(OrderedJson::Object(record));
            continue;
        };
        let filtered: Vec<OrderedJson> = blocks
            .iter()
            .filter_map(|block| match block {
                OrderedJson::Object(block) => Some(block),
                _ => None,
            })
            .filter(|block| {
                let kind = ordered_field(block, "type").and_then(|value| match value {
                    OrderedJson::String(value) => Some(value.as_str()),
                    _ => None,
                });
                kind != Some("tool_call")
                    && (kind != Some("tool_result")
                        || ordered_field(block, "error").is_some_and(ordered_value_is_truthy)
                        || ordered_field(block, "warning").is_some_and(ordered_value_is_truthy))
            })
            .cloned()
            .map(OrderedJson::Object)
            .collect();
        if filtered.is_empty() {
            continue;
        }
        ordered_insert(&mut record, "blocks", OrderedJson::Array(filtered));
        turns.push(OrderedJson::Object(record));
    }
    ordered_insert(
        &mut header,
        "turns",
        OrderedJson::Number(serde_json::Number::from(turns.len())),
    );
    let mut rendered = serde_json::to_string(&OrderedJson::Object(header))
        .map_err(|error| format!("could not serialize transcript header: {error}"))?;
    for turn in turns {
        rendered.push('\n');
        rendered.push_str(
            &serde_json::to_string(&turn)
                .map_err(|error| format!("could not serialize transcript turn: {error}"))?,
        );
    }
    rendered.push('\n');
    if !dry_run {
        atomic_replace(path, rendered.as_bytes())?;
    }
    Ok(TranscriptStatus::Transformed)
}

fn ordered_number_is_three(value: Option<&OrderedJson>) -> bool {
    matches!(value, Some(OrderedJson::Number(number)) if number.as_f64() == Some(3.0))
}

#[derive(Default)]
struct RetroCursorCounts {
    fixed: usize,
    no_cursor: usize,
    no_report: usize,
    no_buckets: usize,
    no_cache_read: usize,
    already_correct: usize,
    format_mismatch: usize,
}

struct RetroCursorOutcome {
    files: Vec<PathBuf>,
    changed: Vec<String>,
    counts: RetroCursorCounts,
}

fn retro_fix_cursor_impl(
    root: &Path,
    dry_run: bool,
    run_id: Option<&str>,
) -> Result<RetroCursorOutcome, String> {
    let root = trusted_root(root)?;
    let files = summary_files(&root, run_id)?;
    let mut counts = RetroCursorCounts::default();
    let mut changed = Vec::new();
    for path in &files {
        let status = transform_cursor_summary(path, dry_run)?;
        match status {
            CursorStatus::Fixed => {
                counts.fixed += 1;
                changed.push(relative_display(&root, path)?);
            }
            CursorStatus::NoCursor => counts.no_cursor += 1,
            CursorStatus::NoReport => counts.no_report += 1,
            CursorStatus::NoBuckets => counts.no_buckets += 1,
            CursorStatus::NoCacheRead => counts.no_cache_read += 1,
            CursorStatus::AlreadyCorrect => counts.already_correct += 1,
            CursorStatus::FormatMismatch => counts.format_mismatch += 1,
        }
    }
    Ok(RetroCursorOutcome {
        files,
        changed,
        counts,
    })
}

#[derive(Clone, Copy)]
enum CursorStatus {
    Fixed,
    NoCursor,
    NoReport,
    NoBuckets,
    NoCacheRead,
    AlreadyCorrect,
    FormatMismatch,
}

fn transform_cursor_summary(path: &Path, dry_run: bool) -> Result<CursorStatus, String> {
    let original = read_regular_utf8(path)?;
    let Some((cursor_start, cursor_end, stored_cursor)) = decimal_after(&original, "Cursor $")
    else {
        return Ok(CursorStatus::NoCursor);
    };
    if stored_cursor == 0.0 {
        return Ok(CursorStatus::NoCursor);
    }
    let Some(report_path) = token_report(
        path.parent()
            .ok_or_else(|| "summary parent is missing".to_owned())?,
    ) else {
        return Ok(CursorStatus::NoReport);
    };
    let Some(Value::Object(report)) = read_regular_utf8(&report_path)
        .ok()
        .and_then(|encoded| serde_json::from_str::<Value>(&encoded).ok())
    else {
        return Ok(CursorStatus::NoReport);
    };
    let Some(buckets) = report.get("BUCKETS_cursor").and_then(Value::as_object) else {
        return Ok(CursorStatus::NoBuckets);
    };
    let cache_read = value_as_i64(buckets.get("cache_read"));
    if cache_read == 0 {
        return Ok(CursorStatus::NoCacheRead);
    }
    let cost = cursor_cost(
        value_as_i64(buckets.get("input")),
        cache_read,
        value_as_i64(buckets.get("output")),
    );
    if (cost - stored_cursor).abs() < f64::EPSILON {
        return Ok(CursorStatus::AlreadyCorrect);
    }
    let Some((total_start, total_end, stored_total)) = decimal_after(&original, "TOTAL ~$") else {
        return Ok(CursorStatus::FormatMismatch);
    };
    let new_total = round_money(stored_total - stored_cursor + cost);
    let mut updated = original.clone();
    // A corrected total can change width (for example, $9.99 to $10.88).
    // Replace from right to left so the earlier byte range remains valid.
    let mut replacements = [
        (cursor_start, cursor_end, format!("{cost:.2}")),
        (total_start, total_end, format!("{new_total:.2}")),
    ];
    replacements.sort_unstable_by_key(|left| std::cmp::Reverse(left.0));
    for (start, end, replacement) in replacements {
        updated.replace_range(start..end, &replacement);
    }
    if updated == original {
        return Ok(CursorStatus::FormatMismatch);
    }
    if !dry_run {
        atomic_replace(path, updated.as_bytes())?;
    }
    Ok(CursorStatus::Fixed)
}

fn token_report(run_dir: &Path) -> Option<PathBuf> {
    ["token-report-final.json", "token-report.json"]
        .into_iter()
        .map(|name| run_dir.join(name))
        .find(|path| is_regular_nonsymlink(path))
}

fn decimal_after(value: &str, prefix: &str) -> Option<(usize, usize, f64)> {
    value.match_indices(prefix).find_map(|(prefix_start, _)| {
        let start = prefix_start.checked_add(prefix.len())?;
        let suffix = value.get(start..)?;
        let bytes = suffix.as_bytes();
        let integer_digits = bytes
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if integer_digits == 0 || bytes.get(integer_digits) != Some(&b'.') {
            return None;
        }
        let fraction_start = integer_digits + 1;
        let fraction_digits = bytes[fraction_start..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if fraction_digits == 0 {
            return None;
        }
        let end = fraction_start + fraction_digits;
        suffix
            .get(..end)?
            .parse::<f64>()
            .ok()
            .map(|parsed| (start, start + end, parsed))
    })
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "The retired Python helper intentionally applies int() to finite JSON floats."
)]
fn value_as_i64(value: Option<&Value>) -> i64 {
    let Some(value) = value else {
        return 0;
    };
    if let Value::Bool(value) = value {
        return i64::from(*value);
    }
    let Some(number) = value.as_number() else {
        return 0;
    };
    if let Some(integer) = number.as_i64() {
        return integer;
    }
    if let Some(integer) = number
        .as_u64()
        .and_then(|integer| i64::try_from(integer).ok())
    {
        return integer;
    }
    let Some(float) = number.as_f64().filter(|float| float.is_finite()) else {
        return 0;
    };
    if !(float >= i64::MIN as f64 && float <= i64::MAX as f64) {
        return 0;
    }
    float as i64
}

fn cursor_cost(input: i64, cache_read: i64, output: i64) -> f64 {
    // This is the historical composer-2.5 correction contract.  Going-forward
    // pricing remains owned by the report-pricing migration leaf (#8087).
    round_money(
        bucket_cost(input, CURSOR_INPUT_RATE_PER_M)
            + bucket_cost(cache_read, CURSOR_CACHE_READ_RATE_PER_M)
            + bucket_cost(output, CURSOR_OUTPUT_RATE_PER_M),
    )
}

#[allow(
    clippy::cast_precision_loss,
    reason = "The historical wire contract calculates bucket prices with binary floating point."
)]
fn bucket_cost(tokens: i64, rate: f64) -> f64 {
    if tokens <= 0 {
        return 0.0;
    }
    ((tokens as f64 / 1_000_000.0) * rate * 1_000_000.0).round_ties_even() / 1_000_000.0
}

fn round_money(value: f64) -> f64 {
    (value * 100.0).round_ties_even() / 100.0
}

fn trusted_root(root: &Path) -> Result<PathBuf, String> {
    let absolute = absolute_lexical(root);
    assert_no_symlink_path_or_ancestors(&absolute)
        .map_err(|error| format!("configured run-log root is unsafe: {error}"))?;
    let metadata = fs::symlink_metadata(&absolute)
        .map_err(|error| format!("configured run-log root is unavailable: {error}"))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err("configured run-log root must be a real directory".to_owned());
    }
    fs::canonicalize(&absolute)
        .map_err(|error| format!("configured run-log root is unavailable: {error}"))
}

fn transcript_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let logs = root.join("larch-logs");
    if !real_directory(&logs)? {
        return Ok(Vec::new());
    }
    let directory = logs.join("implement");
    direct_child_files(&directory, "session-transcript.jsonl")
}

fn summary_files(root: &Path, run_id: Option<&str>) -> Result<Vec<PathBuf>, String> {
    if let Some(run_id) = run_id {
        RunLogSlug::parse(run_id)
            .map_err(|_| "--run-id must be a valid run-log slug".to_owned())?;
    }
    let logs = root.join("larch-logs");
    if !real_directory(&logs)? {
        return Ok(Vec::new());
    }
    if let Some(run_id) = run_id {
        let mut result = Vec::new();
        for skill in ["implement", "design"] {
            let skill_directory = logs.join(skill);
            if !real_directory(&skill_directory)? {
                continue;
            }
            let run_directory = skill_directory.join(run_id);
            if !real_directory(&run_directory)? {
                continue;
            }
            let path = run_directory.join("final-summary.md");
            if is_regular_nonsymlink(&path) {
                result.push(path);
            }
        }
        return Ok(result);
    }
    let mut result = Vec::new();
    let skills =
        fs::read_dir(&logs).map_err(|error| format!("could not read run-log root: {error}"))?;
    for skill in skills {
        let skill = skill.map_err(|error| format!("could not read run-log root: {error}"))?;
        let kind = skill
            .file_type()
            .map_err(|error| format!("could not inspect run-log root: {error}"))?;
        if !kind.is_dir() || kind.is_symlink() {
            continue;
        }
        result.extend(direct_child_files(&skill.path(), "final-summary.md")?);
    }
    result.sort();
    Ok(result)
}

fn direct_child_files(directory: &Path, filename: &str) -> Result<Vec<PathBuf>, String> {
    if !real_directory(directory)? {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(directory)
        .map_err(|error| format!("could not read run-log directory: {error}"))?;
    let mut result = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("could not read run-log directory: {error}"))?;
        let kind = entry
            .file_type()
            .map_err(|error| format!("could not inspect run-log directory: {error}"))?;
        if !kind.is_dir() || kind.is_symlink() {
            continue;
        }
        let candidate = entry.path().join(filename);
        if is_regular_nonsymlink(&candidate) {
            result.push(candidate);
        }
    }
    result.sort();
    Ok(result)
}

fn real_directory(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err("refusing to follow a symlinked run-log directory".to_owned())
        }
        Ok(metadata) => Ok(metadata.is_dir()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("could not inspect run-log directory: {error}")),
    }
}

fn relative_display(root: &Path, path: &Path) -> Result<String, String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| "run-log path escaped configured root".to_owned())?;
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

fn is_regular_nonsymlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| !metadata.file_type().is_symlink() && metadata.file_type().is_file())
}

fn read_regular_utf8(path: &Path) -> Result<String, String> {
    if !is_regular_nonsymlink(path) {
        return Err("run-log input is not a regular file".to_owned());
    }
    fs::read_to_string(path).map_err(|error| format!("could not read run-log input: {error}"))
}

fn read_regular_utf8_lossy(path: &Path) -> Result<String, String> {
    if !is_regular_nonsymlink(path) {
        return Err("run-log input is not a regular file".to_owned());
    }
    fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|error| format!("could not read run-log input: {error}"))
}

fn atomic_replace(path: &Path, bytes: &[u8]) -> Result<(), String> {
    assert_no_symlink_path_or_ancestors(path)?;
    if !is_regular_nonsymlink(path) {
        return Err("refusing to replace a non-regular run-log file".to_owned());
    }
    let parent = path
        .parent()
        .ok_or_else(|| "run-log output parent is missing".to_owned())?;
    let parent_metadata = fs::symlink_metadata(parent)
        .map_err(|error| format!("run-log output parent is unavailable: {error}"))?;
    if parent_metadata.file_type().is_symlink() || !parent_metadata.is_dir() {
        return Err("run-log output parent is unsafe".to_owned());
    }
    let permissions = fs::metadata(path)
        .map_err(|error| format!("could not inspect run-log output: {error}"))?
        .permissions();
    let mut temporary = NamedTempFile::new_in(parent)
        .map_err(|error| format!("could not create run-log temporary file: {error}"))?;
    temporary
        .write_all(bytes)
        .and_then(|()| temporary.flush())
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| format!("could not write run-log temporary file: {error}"))?;
    temporary
        .as_file()
        .set_permissions(permissions)
        .map_err(|error| format!("could not set run-log temporary mode: {error}"))?;
    assert_no_symlink_path_or_ancestors(path)?;
    temporary
        .persist(path)
        .map_err(|error| format!("could not atomically replace run-log file: {}", error.error))?;
    Ok(())
}

pub fn required_values(
    parsed: &ParsedCommandLine,
    required: &[&str],
    command: &str,
    usage: &str,
) -> Result<BTreeMap<String, String>, ExitCode> {
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|option| parsed.value(option).is_none())
        .collect();
    if !missing.is_empty() {
        return Err(retro_argument_failure(
            command,
            usage,
            &format!(
                "the following arguments are required: {}",
                missing.join(", ")
            ),
        ));
    }
    let mut values = BTreeMap::new();
    for option in required {
        let Some(value) = parsed.value(option).and_then(|value| value.to_str()) else {
            return Err(retro_argument_failure(
                command,
                usage,
                &format!("argument {option} must be valid UTF-8"),
            ));
        };
        values.insert((*option).to_owned(), value.to_owned());
    }
    Ok(values)
}

pub fn with_s3_store<T>(
    operation: impl FnOnce(&LarchRuntime, &S3Storage) -> Result<T, String>,
) -> Result<T, String> {
    let runtime = LarchRuntime::new().map_err(|error| error.to_string())?;
    let environment: HashMap<String, String> = std::env::vars().collect();
    let store = runtime
        .block_on(S3Storage::s3(&environment))
        .map_err(|_| "S3 object-store authentication failed".to_owned())?;
    operation(&runtime, &store)
}

#[derive(Clone)]
pub struct StorageRoot {
    pub base: StorageBase,
}

impl StorageRoot {
    pub fn parse(uri: &str) -> Result<Self, String> {
        parse_storage_base_uri(uri)
            .map(|base| Self { base })
            .map_err(|error| error.to_string())
    }

    pub fn uri(&self) -> String {
        self.base.uri()
    }

    pub fn key(&self, relative: &str) -> Result<String, String> {
        let prefix = relative.strip_suffix('/');
        validate_object_relative(prefix.unwrap_or(relative))?;
        Ok(if self.base.prefix.is_empty() {
            relative.to_owned()
        } else {
            format!("{}/{relative}", self.base.prefix)
        })
    }

    pub fn relative_key(&self, raw: &str) -> Result<String, String> {
        let relative = if self.base.prefix.is_empty() {
            raw
        } else {
            raw.strip_prefix(&format!("{}/", self.base.prefix))
                .ok_or_else(|| "remote object is outside configured storage root".to_owned())?
        };
        validate_object_relative(relative)?;
        Ok(relative.to_owned())
    }
}

#[derive(Clone)]
pub struct LegacyDescriptor {
    pub schema: String,
    pub source_commit: String,
    pub storage_root: String,
    pub inventory_key: String,
    pub inventory_sha256: String,
}

#[derive(Clone)]
pub struct LayoutMapping {
    pub client_repo: String,
    pub source: StorageRoot,
    pub target: StorageRoot,
    pub legacy_descriptor: Option<LegacyDescriptor>,
}

impl LayoutMapping {
    pub fn validate(&self) -> Result<(), String> {
        if validate_client_repo(&self.client_repo).map_err(|error| error.to_string())?
            != self.client_repo
        {
            return Err("client repository identity is not canonical".to_owned());
        }
        let allowed = match self.client_repo.as_str() {
            "larch" => Some(("s3://zhupanov/larch", "s3://zhupanov/larch/larch")),
            "agent-lint" => Some(("s3://zhupanov/agent-lint", "s3://zhupanov/larch/agent-lint")),
            _ => None,
        };
        let Some((source, target)) = allowed else {
            return Err("live mapping is not allowlisted".to_owned());
        };
        if self.source.uri() != source || self.target.uri() != target {
            return Err(format!(
                "live mapping is not allowlisted for {}",
                self.client_repo
            ));
        }
        if self.source.base.scheme != "s3" || self.target.base.scheme != "s3" {
            return Err("live layout migration supports S3 only".to_owned());
        }
        if self.source.base.bucket != self.target.base.bucket {
            return Err("source and target buckets differ".to_owned());
        }
        let source_logs = format!("{}/{RUN_LOG_PREFIX}", self.source.uri());
        let target_logs = format!("{}/{RUN_LOG_PREFIX}", self.target.uri());
        if source_logs == target_logs
            || source_logs.starts_with(&format!("{target_logs}/"))
            || target_logs.starts_with(&format!("{source_logs}/"))
        {
            return Err("source and target run-log prefixes overlap".to_owned());
        }
        if self.client_repo == "larch" && self.legacy_descriptor.is_none() {
            return Err("larch mapping requires a legacy descriptor".to_owned());
        }
        if self.client_repo != "larch" && self.legacy_descriptor.is_some() {
            return Err("only the larch mapping may use a legacy descriptor".to_owned());
        }
        Ok(())
    }
}

pub fn live_mappings(values: &BTreeMap<String, String>) -> Result<Vec<LayoutMapping>, String> {
    let required = |name| {
        values
            .get(name)
            .cloned()
            .ok_or_else(|| "migration parser lost a required value".to_owned())
    };
    let larch_source = StorageRoot::parse(&required("--larch-source-uri")?)?;
    let larch_target = StorageRoot::parse(&required("--larch-target-uri")?)?;
    let agent_source = StorageRoot::parse(&required("--agent-lint-source-uri")?)?;
    let agent_target = StorageRoot::parse(&required("--agent-lint-target-uri")?)?;
    let descriptor = LegacyDescriptor {
        schema: required("--legacy-schema")?,
        source_commit: required("--legacy-source-commit")?,
        storage_root: larch_source.uri(),
        inventory_key: required("--legacy-inventory-key")?,
        inventory_sha256: required("--legacy-inventory-sha256")?,
    };
    let mappings = vec![
        LayoutMapping {
            client_repo: "larch".to_owned(),
            source: larch_source,
            target: larch_target,
            legacy_descriptor: Some(descriptor),
        },
        LayoutMapping {
            client_repo: "agent-lint".to_owned(),
            source: agent_source,
            target: agent_target,
            legacy_descriptor: None,
        },
    ];
    for mapping in &mappings {
        mapping.validate()?;
    }
    Ok(mappings)
}

#[derive(Clone)]
pub struct RemoteArchive {
    pub skill: String,
    pub run_id: String,
    pub remote: RemoteObject,
}

/// List every object under `prefix`, refusing a repeated page token and
/// bounding the number of pages.
pub async fn list_objects(
    store: &dyn ObjectStore,
    bucket: &str,
    prefix: &str,
) -> Result<Vec<RemoteObject>, String> {
    let mut page_token: Option<String> = None;
    let mut seen_tokens = BTreeSet::new();
    let mut objects = Vec::new();
    for _ in 0..MAX_LIST_PAGES {
        let page = store
            .list_page(bucket, prefix, page_token.as_deref())
            .await
            .map_err(|error| store_error("list", error))?;
        objects.extend(page.objects);
        page_token = page.next_page_token;
        let Some(token) = page_token.as_ref() else {
            return Ok(objects);
        };
        if !seen_tokens.insert(token.clone()) {
            return Err("remote run-log listing repeated a page token".to_owned());
        }
    }
    Err("remote run-log listing exceeded its page limit".to_owned())
}

pub async fn list_archives(
    store: &dyn ObjectStore,
    root: &StorageRoot,
) -> Result<BTreeMap<String, RemoteArchive>, String> {
    let prefix = root.key(RUN_LOG_PREFIX)?;
    let mut archives = BTreeMap::new();
    let mut local_names = BTreeSet::new();
    for remote in list_objects(store, &root.base.bucket, &prefix).await? {
        let relative = root.relative_key(&remote.key)?;
        let (skill, run_id) = parse_archive_key(&relative)?;
        if remote.size == 0 || archives.contains_key(&relative) {
            return Err("remote run-log inventory is invalid".to_owned());
        }
        let identity = format!("{}\0{}", skill.to_lowercase(), run_id.to_lowercase());
        if !local_names.insert(identity) {
            return Err("remote run-log inventory is invalid".to_owned());
        }
        archives.insert(
            relative,
            RemoteArchive {
                skill,
                run_id,
                remote,
            },
        );
    }
    Ok(archives)
}

pub fn parse_archive_key(key: &str) -> Result<(String, String), String> {
    let relative = key
        .strip_prefix(RUN_LOG_PREFIX)
        .ok_or_else(|| "remote run-log inventory is invalid".to_owned())?;
    let mut parts = relative.split('/');
    let (Some(skill), Some(filename), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err("remote run-log inventory is invalid".to_owned());
    };
    let Some(run_id) = filename.strip_suffix(".tar.gz") else {
        return Err("remote run-log inventory is invalid".to_owned());
    };
    if !RunLogSlug::is_valid(skill) || !RunLogSlug::is_valid(run_id) {
        return Err("remote run-log inventory is invalid".to_owned());
    }
    Ok((skill.to_owned(), run_id.to_owned()))
}

pub fn validate_object_relative(value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.starts_with('/')
        || value.ends_with('/')
        || value.contains('\\')
        || value.contains('\0')
        || value
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        return Err("object key is unsafe".to_owned());
    }
    if !value.nfc().eq(value.chars()) {
        return Err("object key is non-canonical".to_owned());
    }
    Ok(())
}

pub fn store_error(operation: &str, _error: ObjectStoreError) -> String {
    format!("S3 object-store {operation} failed")
}

pub fn ensure_work_dir(path: &Path) -> Result<(), String> {
    let absolute = absolute_lexical(path);
    assert_no_symlink_path_or_ancestors(&absolute)?;
    fs::create_dir_all(&absolute)
        .map_err(|error| format!("could not create migration work directory: {error}"))?;
    assert_no_symlink_path_or_ancestors(&absolute)?;
    let metadata = fs::symlink_metadata(&absolute)
        .map_err(|error| format!("could not inspect migration work directory: {error}"))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err("migration work directory is unsafe".to_owned());
    }
    Ok(())
}

pub fn safe_snapshot_path(
    work_dir: &Path,
    area: &str,
    client: &str,
    key: &str,
) -> Result<PathBuf, String> {
    validate_object_relative(key)?;
    let (skill, run_id) = parse_archive_key(key)?;
    let base = work_dir.join(area).join(client).join("run-logs");
    let path = base.join(skill).join(format!("{run_id}.tar.gz"));
    if !path.starts_with(&base) {
        return Err("snapshot path escapes its client root".to_owned());
    }
    assert_no_symlink_path_or_ancestors(&absolute_lexical(&path))?;
    Ok(path)
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    if !is_regular_nonsymlink(path) {
        return Err("migration archive is not a regular file".to_owned());
    }
    let mut file = fs::File::open(path)
        .map_err(|error| format!("could not open migration archive: {error}"))?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("could not read migration archive: {error}"))?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(larch_core::hex_lower(&digest.finalize()))
}

pub fn canonical_json(value: &Value) -> Result<Vec<u8>, String> {
    let mut encoded = serde_json::to_vec(value)
        .map_err(|error| format!("could not encode migration JSON: {error}"))?;
    encoded.push(b'\n');
    Ok(encoded)
}

pub fn write_json_atomic(path: &Path, value: &Value) -> Result<(), String> {
    let bytes = canonical_json(value)?;
    let absolute = absolute_lexical(path);
    assert_no_symlink_path_or_ancestors(&absolute)?;
    let parent = absolute
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| "migration JSON output parent is missing".to_owned())?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("could not create migration JSON directory: {error}"))?;
    assert_no_symlink_path_or_ancestors(&absolute)?;
    let metadata = fs::symlink_metadata(parent)
        .map_err(|error| format!("could not inspect migration JSON directory: {error}"))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() || absolute.is_symlink() {
        return Err("refusing unsafe migration JSON output path".to_owned());
    }
    let mut temporary = NamedTempFile::new_in(parent)
        .map_err(|error| format!("could not create migration JSON temporary: {error}"))?;
    temporary
        .write_all(&bytes)
        .and_then(|()| temporary.flush())
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| format!("could not write migration JSON temporary: {error}"))?;
    temporary
        .persist(&absolute)
        .map_err(|error| format!("could not atomically write migration JSON: {}", error.error))?;
    Ok(())
}

pub fn read_json(path: &Path) -> Result<Value, String> {
    if !is_regular_nonsymlink(path) {
        return Err("migration JSON path is not a regular file".to_owned());
    }
    let bytes =
        fs::read(path).map_err(|error| format!("migration JSON file is unavailable: {error}"))?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "migration JSON is invalid".to_owned())?;
    parse_unique_json(text, "migration JSON is invalid")
}

pub fn parse_unique_json(text: &str, error: &str) -> Result<Value, String> {
    let ordered = OrderedJson::parse_unique(text).map_err(|_| error.to_owned())?;
    serde_json::to_value(ordered).map_err(|_| error.to_owned())
}

pub fn utc_text(current: jiff::Timestamp) -> String {
    let precision = if current.subsec_microsecond() == 0 {
        SecondsFormat::Secs
    } else {
        SecondsFormat::Micros
    };
    timestamp::rfc3339(current, precision, true)
}

pub fn descriptor_from_value(value: &Value) -> Result<Option<LegacyDescriptor>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let object = value
        .as_object()
        .ok_or_else(|| "legacy descriptor is invalid".to_owned())?;
    exact_fields(
        object,
        &[
            "inventory_key",
            "inventory_sha256",
            "schema",
            "source_commit",
            "storage_root",
        ],
        "legacy descriptor fields are invalid",
    )?;
    Ok(Some(LegacyDescriptor {
        schema: value_at_string(object, "schema")?,
        source_commit: value_at_string(object, "source_commit")?,
        storage_root: value_at_string(object, "storage_root")?,
        inventory_key: value_at_string(object, "inventory_key")?,
        inventory_sha256: value_at_string(object, "inventory_sha256")?,
    }))
}

pub async fn download_fresh(
    store: &dyn ObjectStore,
    root: &StorageRoot,
    key: &str,
    destination: &Path,
    expected_size: u64,
) -> Result<PathBuf, String> {
    let absolute = absolute_lexical(destination);
    assert_no_symlink_path_or_ancestors(&absolute)?;
    if destination.exists() {
        if !is_regular_nonsymlink(destination) {
            return Err("download snapshot path is unsafe".to_owned());
        }
        fs::remove_file(destination)
            .map_err(|error| format!("could not reset target snapshot: {error}"))?;
    }
    let parent = destination
        .parent()
        .ok_or_else(|| "target snapshot parent is missing".to_owned())?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("could not create target snapshot directory: {error}"))?;
    assert_no_symlink_path_or_ancestors(&absolute)?;
    store
        .download(&root.base.bucket, &root.key(key)?, destination)
        .await
        .map_err(|error| store_error("download", error))?;
    if !is_regular_nonsymlink(destination)
        || fs::metadata(destination)
            .map_err(|error| format!("could not inspect target snapshot: {error}"))?
            .len()
            != expected_size
    {
        return Err("downloaded target size differs from metadata".to_owned());
    }
    Ok(destination.to_path_buf())
}

pub fn update_aggregate(
    values: &mut BTreeMap<String, u64>,
    source: u64,
    target: u64,
) -> Result<(), String> {
    for (field, value) in [
        ("archives", 1),
        ("source_bytes", source),
        ("target_bytes", target),
    ] {
        *values.entry(field.to_owned()).or_default() = values
            .get(field)
            .copied()
            .unwrap_or_default()
            .checked_add(value)
            .ok_or_else(|| "migration aggregate overflowed".to_owned())?;
    }
    Ok(())
}

pub fn aggregate_map_value(values: BTreeMap<String, BTreeMap<String, u64>>) -> Value {
    Value::Object(
        values
            .into_iter()
            .map(|(name, row)| {
                (
                    name,
                    Value::Object(
                        row.into_iter()
                            .map(|(field, value)| (field, Value::from(value)))
                            .collect(),
                    ),
                )
            })
            .collect(),
    )
}

pub fn nested_aggregate_map_value(
    values: BTreeMap<String, BTreeMap<String, BTreeMap<String, u64>>>,
) -> Value {
    Value::Object(
        values
            .into_iter()
            .map(|(client, skills)| (client, aggregate_map_value(skills)))
            .collect(),
    )
}

pub fn verify_legacy_target(
    archive: &Path,
    remote: &RemoteArchive,
    legacy: &LegacyArchive,
    work_dir: &Path,
) -> Result<(), String> {
    let temporary = TempDir::new_in(work_dir).map_err(|error| {
        format!("could not create legacy target verification directory: {error}")
    })?;
    let run_dir = temporary.path().join(&remote.run_id);
    run_lifecycle::materialize_run_archive(archive, &run_dir, &remote.skill, &remote.run_id)
        .map_err(|error| error.to_string())?;
    let mut actual = BTreeMap::new();
    collect_regular_files(&run_dir, &run_dir, &mut actual)?;
    actual.remove("archive-manifest.json");
    if actual.len() != legacy.members.len() {
        return Err("legacy target members differ from inventory".to_owned());
    }
    for member in &legacy.members {
        let path = actual
            .get(&member.path)
            .ok_or_else(|| "legacy target members differ from inventory".to_owned())?;
        let metadata = fs::symlink_metadata(path)
            .map_err(|error| format!("could not inspect legacy target member: {error}"))?;
        if metadata.len() != member.size
            || sha256_file(path)? != member.sha256
            || unix_mode(&metadata) != member.mode
        {
            return Err("legacy target member metadata differs from inventory".to_owned());
        }
    }
    Ok(())
}

fn collect_regular_files(
    root: &Path,
    directory: &Path,
    files: &mut BTreeMap<String, PathBuf>,
) -> Result<(), String> {
    for entry in fs::read_dir(directory)
        .map_err(|error| format!("could not inspect legacy target: {error}"))?
    {
        let entry = entry.map_err(|error| format!("could not inspect legacy target: {error}"))?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| format!("could not inspect legacy target: {error}"))?;
        if metadata.file_type().is_symlink() {
            return Err("legacy target contains an unsupported member type".to_owned());
        }
        if metadata.is_dir() {
            collect_regular_files(root, &path, files)?;
        } else if metadata.is_file() {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| "legacy target path escaped verification root".to_owned())?
                .to_str()
                .ok_or_else(|| "legacy target member path is invalid".to_owned())?
                .replace('\\', "/");
            if files.insert(relative, path).is_some() {
                return Err("legacy target members are ambiguous".to_owned());
            }
        } else {
            return Err("legacy target contains an unsupported member type".to_owned());
        }
    }
    Ok(())
}

#[cfg(unix)]
fn unix_mode(metadata: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;

    metadata.permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn unix_mode(_metadata: &fs::Metadata) -> u32 {
    0o644
}

pub async fn publish_final_report(
    store: &dyn ObjectStore,
    target: &StorageRoot,
    key: &str,
    report: &Path,
    work_dir: &Path,
) -> Result<(), String> {
    let expected_size = fs::metadata(report)
        .map_err(|error| format!("could not inspect final migration report: {error}"))?
        .len();
    let remote = match store
        .upload_create(&target.base.bucket, &target.key(key)?, report)
        .await
    {
        Ok(remote) => remote,
        Err(ObjectStoreError::AlreadyExists) => store
            .metadata(&target.base.bucket, &target.key(key)?)
            .await
            .map_err(|error| store_error("metadata", error))?,
        Err(error) => return Err(store_error("create-only upload", error)),
    };
    if remote.size != expected_size {
        return Err("published report size differs from local report".to_owned());
    }
    let downloaded = work_dir.join("published-report.json");
    let downloaded = download_fresh(store, target, key, &downloaded, expected_size).await?;
    if sha256_file(&downloaded)? != sha256_file(report)? {
        return Err("published report digest differs from local report".to_owned());
    }
    Ok(())
}

#[derive(Clone)]
struct LegacyMember {
    path: String,
    size: u64,
    sha256: String,
    mode: u32,
}

#[derive(Clone)]
pub struct LegacyArchive {
    pub archive_size: u64,
    pub archive_sha256: String,
    members: Vec<LegacyMember>,
}

#[derive(Default)]
pub struct LegacyInventory {
    pub archives: BTreeMap<String, LegacyArchive>,
}

impl LegacyInventory {
    pub fn archive_for(&self, key: &str) -> Option<&LegacyArchive> {
        self.archives.get(key)
    }
}

pub fn descriptor_value(descriptor: Option<&LegacyDescriptor>) -> Value {
    descriptor.map_or(Value::Null, |descriptor| {
        json_object([
            (
                "inventory_key",
                Value::String(descriptor.inventory_key.clone()),
            ),
            (
                "inventory_sha256",
                Value::String(descriptor.inventory_sha256.clone()),
            ),
            ("schema", Value::String(descriptor.schema.clone())),
            (
                "source_commit",
                Value::String(descriptor.source_commit.clone()),
            ),
            (
                "storage_root",
                Value::String(descriptor.storage_root.clone()),
            ),
        ])
    })
}

pub fn json_object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

pub fn self_hashed(value: &Value, field: &str) -> Result<Value, String> {
    let mut object = value
        .as_object()
        .cloned()
        .ok_or_else(|| "self-hashed migration payload is not an object".to_owned())?;
    object.remove(field);
    let digest = Sha256::digest(&canonical_json(&Value::Object(object.clone()))?);
    object.insert(
        field.to_owned(),
        Value::String(larch_core::hex_lower(&digest)),
    );
    Ok(Value::Object(object))
}

pub fn is_lower_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

pub struct MaterializedCheck {
    pub member_count: usize,
    pub expanded_size: u64,
}

pub fn materialize_modern_for_check(
    archive: &Path,
    remote: &RemoteArchive,
    work_dir: &Path,
) -> Result<MaterializedCheck, String> {
    let temporary = TempDir::new_in(work_dir)
        .map_err(|error| format!("could not create migration validation directory: {error}"))?;
    let result = run_lifecycle::materialize_run_archive(
        archive,
        &temporary.path().join(&remote.run_id),
        &remote.skill,
        &remote.run_id,
    )
    .map_err(|error| error.to_string())?;
    Ok(MaterializedCheck {
        member_count: result.member_count,
        expanded_size: result.expanded_size,
    })
}

pub async fn load_legacy_inventory(
    store: &dyn ObjectStore,
    mapping: &LayoutMapping,
    work_dir: &Path,
) -> Result<LegacyInventory, String> {
    let Some(descriptor) = mapping.legacy_descriptor.as_ref() else {
        return Ok(LegacyInventory::default());
    };
    if descriptor.storage_root != mapping.source.uri()
        || !is_lower_hex(&descriptor.source_commit, 40)
        || !is_lower_hex(&descriptor.inventory_sha256, 64)
    {
        return Err("legacy migration descriptor is invalid".to_owned());
    }
    validate_object_relative(&descriptor.inventory_key)?;
    let directory = work_dir.join("inventory").join(&mapping.client_repo);
    assert_no_symlink_path_or_ancestors(&absolute_lexical(&directory))?;
    fs::create_dir_all(&directory)
        .map_err(|error| format!("could not create migration inventory directory: {error}"))?;
    assert_no_symlink_path_or_ancestors(&absolute_lexical(&directory))?;
    if fs::symlink_metadata(&directory)
        .map_err(|error| format!("could not inspect migration inventory directory: {error}"))?
        .file_type()
        .is_symlink()
    {
        return Err("migration inventory directory is unsafe".to_owned());
    }
    let temporary = NamedTempFile::new_in(&directory)
        .map_err(|error| format!("could not create migration inventory temporary: {error}"))?;
    let inventory_path = temporary.path().to_path_buf();
    temporary
        .close()
        .map_err(|error| format!("could not prepare migration inventory path: {error}"))?;
    let result = async {
        store
            .download(
                &mapping.source.base.bucket,
                &mapping.source.key(&descriptor.inventory_key)?,
                &inventory_path,
            )
            .await
            .map_err(|error| store_error("download", error))?;
        let metadata = fs::symlink_metadata(&inventory_path)
            .map_err(|error| format!("could not inspect migration inventory: {error}"))?;
        if !metadata.file_type().is_file() || metadata.len() > MAX_INVENTORY_BYTES {
            return Err("migration inventory exceeds byte limit".to_owned());
        }
        let encoded = fs::read(&inventory_path)
            .map_err(|error| format!("could not read migration inventory: {error}"))?;
        if sha256_bytes(&encoded) != descriptor.inventory_sha256 {
            return Err("migration inventory digest does not match repository pin".to_owned());
        }
        parse_legacy_inventory(&encoded, descriptor, &mapping.source)
    }
    .await;
    let _ = fs::remove_file(&inventory_path);
    result
}

#[derive(Clone)]
struct InventoryArchiveRow {
    object_key: String,
    relative_key: String,
    kind: String,
    skill: Option<String>,
    run_id: Option<String>,
    archive_bytes: u64,
    sha256: String,
    member_count: usize,
    uncompressed_bytes: u64,
}

#[allow(clippy::too_many_lines)] // The strict legacy schema is safest when cross-checks remain adjacent.
fn parse_legacy_inventory(
    encoded: &[u8],
    descriptor: &LegacyDescriptor,
    root: &StorageRoot,
) -> Result<LegacyInventory, String> {
    if encoded.len() as u64 > MAX_INVENTORY_BYTES {
        return Err("migration inventory exceeds byte limit".to_owned());
    }
    let text = std::str::from_utf8(encoded)
        .map_err(|_| "migration inventory is not valid UTF-8 JSON".to_owned())?;
    let value = parse_unique_json(text, "migration inventory is not valid UTF-8 JSON")?;
    let object = value
        .as_object()
        .ok_or_else(|| "migration inventory must be an object".to_owned())?;
    exact_fields(
        object,
        &[
            "archives",
            "schema",
            "source_commit",
            "source_files",
            "storage_root",
            "totals",
        ],
        "migration inventory has invalid fields",
    )?;
    if value_at_string(object, "schema")? != descriptor.schema
        || value_at_string(object, "source_commit")? != descriptor.source_commit
        || value_at_string(object, "storage_root")? != descriptor.storage_root
        || descriptor.storage_root != root.uri()
    {
        return Err("migration inventory is not pinned by the repository".to_owned());
    }
    let raw_archives = object
        .get("archives")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            "migration inventory archive and source-file rows must be lists".to_owned()
        })?;
    let raw_sources = object
        .get("source_files")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            "migration inventory archive and source-file rows must be lists".to_owned()
        })?;
    if raw_archives.is_empty() || raw_archives.len() > MAX_INVENTORY_ARCHIVES {
        return Err("migration inventory archive count is outside limits".to_owned());
    }
    if raw_sources.is_empty() || raw_sources.len() > MAX_INVENTORY_SOURCE_FILES {
        return Err("migration inventory source-file count is outside limits".to_owned());
    }
    let mut archive_rows = BTreeMap::new();
    let mut archive_order = Vec::new();
    let mut archive_casefold = BTreeSet::new();
    for raw in raw_archives {
        let row = parse_inventory_archive(raw, root)?;
        if !archive_casefold.insert(row.object_key.to_lowercase()) {
            return Err("duplicate or case-colliding migration archive keys".to_owned());
        }
        archive_order.push(row.object_key.clone());
        archive_rows.insert(row.object_key.clone(), row);
    }
    let mut members_by_archive: BTreeMap<String, Vec<LegacyMember>> = archive_rows
        .keys()
        .cloned()
        .map(|key| (key, Vec::new()))
        .collect();
    let mut member_names = BTreeSet::new();
    let mut source_paths = BTreeSet::new();
    for raw in raw_sources {
        let source = raw
            .as_object()
            .ok_or_else(|| "migration inventory source-file row must be an object".to_owned())?;
        exact_fields(
            source,
            &[
                "archive_member_path",
                "archive_object_key",
                "bytes",
                "git_oid",
                "mode",
                "path",
                "sha256",
            ],
            "migration inventory source-file row has invalid fields",
        )?;
        let archive_key = value_at_string(source, "archive_object_key")?;
        validate_object_relative(&archive_key)?;
        let archive = archive_rows.get(&archive_key).ok_or_else(|| {
            "migration inventory source file references an unknown archive".to_owned()
        })?;
        let member_path = value_at_string(source, "archive_member_path")?;
        validate_member_path(&member_path)?;
        let source_path = value_at_string(source, "path")?;
        validate_object_relative(&source_path)?;
        let expected_source = match (&archive.skill, &archive.run_id) {
            (Some(skill), Some(run_id)) if archive.kind == "run" => {
                format!("larch-logs/{skill}/{run_id}/{member_path}")
            }
            (None, None) if archive.kind == "residual" => format!("larch-logs/{member_path}"),
            _ => {
                return Err(
                    "migration inventory source path does not match archive identity".to_owned(),
                );
            }
        };
        if source_path != expected_source {
            return Err(
                "migration inventory source path does not match archive identity".to_owned(),
            );
        }
        let size = value_at_u64(source, "bytes")?;
        if size > MAX_ARCHIVE_MEMBER_BYTES {
            return Err("migration inventory source file exceeds member-size limit".to_owned());
        }
        let digest = value_at_string(source, "sha256")?;
        if !is_lower_hex(&digest, 64) || !is_lower_hex(&value_at_string(source, "git_oid")?, 40) {
            return Err("migration inventory digest is malformed".to_owned());
        }
        let mode = match value_at_string(source, "mode")?.as_str() {
            "100644" => 0o644,
            "100755" => 0o755,
            _ => return Err("migration inventory source-file mode is unsupported".to_owned()),
        };
        if !member_names.insert(format!(
            "{}\0{}",
            archive_key.to_lowercase(),
            member_path.to_lowercase()
        )) || !source_paths.insert(source_path.to_lowercase())
        {
            return Err("duplicate or case-colliding migration members".to_owned());
        }
        members_by_archive
            .get_mut(&archive_key)
            .ok_or_else(|| {
                "migration inventory source file references an unknown archive".to_owned()
            })?
            .push(LegacyMember {
                path: member_path,
                size,
                sha256: digest,
                mode,
            });
    }
    let mut archive_bytes = 0_u64;
    let mut uncompressed_bytes = 0_u64;
    for row in archive_rows.values() {
        archive_bytes = archive_bytes
            .checked_add(row.archive_bytes)
            .ok_or_else(|| "migration inventory totals overflow".to_owned())?;
        uncompressed_bytes = uncompressed_bytes
            .checked_add(row.uncompressed_bytes)
            .ok_or_else(|| "migration inventory totals overflow".to_owned())?;
        let members = members_by_archive
            .get_mut(&row.object_key)
            .ok_or_else(|| "migration inventory archive is missing members".to_owned())?;
        members.sort_by(|left, right| left.path.cmp(&right.path));
        if members.len() != row.member_count
            || members.iter().map(|member| member.size).sum::<u64>() != row.uncompressed_bytes
        {
            return Err("migration inventory per-archive totals are inconsistent".to_owned());
        }
    }
    let totals = object
        .get("totals")
        .and_then(Value::as_object)
        .ok_or_else(|| "migration inventory totals must be an object".to_owned())?;
    exact_fields(
        totals,
        &[
            "archive_bytes",
            "archive_objects",
            "members",
            "run_directories",
            "source_paths",
            "uncompressed_bytes",
        ],
        "migration inventory totals have invalid fields",
    )?;
    let expected_totals = [
        ("archive_bytes", archive_bytes),
        ("archive_objects", archive_rows.len() as u64),
        ("members", raw_sources.len() as u64),
        (
            "run_directories",
            archive_rows
                .values()
                .filter(|row| row.kind == "run")
                .count() as u64,
        ),
        ("source_paths", source_paths.len() as u64),
        ("uncompressed_bytes", uncompressed_bytes),
    ];
    for (field, expected) in expected_totals {
        if value_at_u64(totals, field)? != expected {
            return Err("migration inventory global totals are inconsistent".to_owned());
        }
    }
    let mut result = LegacyInventory::default();
    for key in archive_order {
        let row = archive_rows
            .get(&key)
            .ok_or_else(|| "migration inventory archive disappeared".to_owned())?;
        if row.kind == "run" {
            result.archives.insert(
                row.relative_key.clone(),
                LegacyArchive {
                    archive_size: row.archive_bytes,
                    archive_sha256: row.sha256.clone(),
                    members: members_by_archive.remove(&key).unwrap_or_default(),
                },
            );
        }
    }
    Ok(result)
}

fn parse_inventory_archive(raw: &Value, root: &StorageRoot) -> Result<InventoryArchiveRow, String> {
    let row = raw
        .as_object()
        .ok_or_else(|| "migration inventory archive row must be an object".to_owned())?;
    exact_fields(
        row,
        &[
            "archive_bytes",
            "kind",
            "member_count",
            "object_key",
            "run_id",
            "sha256",
            "skill",
            "uncompressed_bytes",
        ],
        "migration inventory archive row has invalid fields",
    )?;
    let object_key = value_at_string(row, "object_key")?;
    let relative_key = root.relative_key(&object_key)?;
    let kind = value_at_string(row, "kind")?;
    if !matches!(kind.as_str(), "run" | "residual") {
        return Err("migration inventory archive kind is invalid".to_owned());
    }
    let archive_bytes = value_at_u64(row, "archive_bytes")?;
    let member_count = usize::try_from(value_at_u64(row, "member_count")?)
        .map_err(|_| "migration inventory archive member count is invalid".to_owned())?;
    let uncompressed_bytes = value_at_u64(row, "uncompressed_bytes")?;
    if archive_bytes == 0
        || member_count == 0
        || member_count > MAX_ARCHIVE_MEMBERS
        || archive_bytes > MAX_ARCHIVE_EXPANDED_BYTES
        || uncompressed_bytes > MAX_ARCHIVE_EXPANDED_BYTES
    {
        return Err("migration inventory archive limits are invalid".to_owned());
    }
    let sha256 = value_at_string(row, "sha256")?;
    if !is_lower_hex(&sha256, 64) {
        return Err("migration inventory archive digest is malformed".to_owned());
    }
    let skill = row.get("skill").and_then(Value::as_str).map(str::to_owned);
    let run_id = row.get("run_id").and_then(Value::as_str).map(str::to_owned);
    if kind == "run" {
        let (Some(skill), Some(run_id)) = (&skill, &run_id) else {
            return Err("migration inventory run archive identity is invalid".to_owned());
        };
        let expected = format!("run-logs/{skill}/{run_id}.tar.gz");
        if relative_key != expected || !RunLogSlug::is_valid(skill) || !RunLogSlug::is_valid(run_id)
        {
            return Err("migration inventory run archive identity is invalid".to_owned());
        }
    } else if skill.is_some() || run_id.is_some() || !relative_key.starts_with("migration/") {
        return Err("migration inventory residual archive identity is invalid".to_owned());
    }
    Ok(InventoryArchiveRow {
        object_key,
        relative_key,
        kind,
        skill,
        run_id,
        archive_bytes,
        sha256,
        member_count,
        uncompressed_bytes,
    })
}

pub fn exact_fields(
    object: &Map<String, Value>,
    expected: &[&str],
    error: &str,
) -> Result<(), String> {
    (object.len() == expected.len() && expected.iter().all(|field| object.contains_key(*field)))
        .then_some(())
        .ok_or_else(|| error.to_owned())
}

pub fn value_at_string(object: &Map<String, Value>, field: &str) -> Result<String, String> {
    object
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("migration inventory field is invalid: {field}"))
}

pub fn value_at_u64(object: &Map<String, Value>, field: &str) -> Result<u64, String> {
    object
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("migration inventory field is invalid: {field}"))
}

fn validate_member_path(value: &str) -> Result<(), String> {
    validate_object_relative(value)?;
    if value == "archive-manifest.json" {
        return Err("migration inventory source file uses a reserved member path".to_owned());
    }
    Ok(())
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    larch_core::hex_lower(&Sha256::digest(bytes))
}

#[cfg(test)]
pub mod tests {
    use super::{
        LegacyDescriptor, StorageRoot, cursor_cost, decimal_after, live_mappings,
        parse_legacy_inventory, read_json, retro_fix_cursor, retro_fix_cursor_impl, retro_v3_sweep,
        retro_v3_sweep_impl, transform_cursor_summary, transform_transcript, validate_member_path,
        validate_object_relative, value_as_i64,
    };
    use larch_adapters::run_lifecycle;
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, ffi::OsString, fs, path::Path, process::ExitCode};

    pub fn modern_archive(root: &Path, skill: &str, run_id: &str, content: &[u8]) -> Vec<u8> {
        let staging = root.join(format!("staging-{run_id}"));
        let output = root.join(format!("output-{run_id}"));
        fs::create_dir_all(&staging).expect("staging directory");
        fs::write(staging.join("result.txt"), content).expect("archive fixture content");
        let archive = run_lifecycle::archive_run_directory(&staging, &output, skill, run_id)
            .expect("modern archive fixture");
        fs::read(archive.archive_path).expect("modern archive bytes")
    }

    pub fn legacy_archive(content: &[u8]) -> Vec<u8> {
        use flate2::{Compression, write::GzEncoder};
        use tar::Builder;

        let mut encoded = Vec::new();
        let gzip_writer = GzEncoder::new(&mut encoded, Compression::default());
        let mut archive = Builder::new(gzip_writer);
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        header.set_cksum();
        archive
            .append_data(&mut header, "result.txt", content)
            .expect("legacy archive member");
        archive.finish().expect("legacy archive finish");
        archive
            .into_inner()
            .expect("legacy compression stream")
            .finish()
            .expect("legacy archive compression finish");
        encoded
    }

    fn argv(values: &[&str]) -> Vec<OsString> {
        values.iter().map(|value| OsString::from(*value)).collect()
    }

    fn live_plan_values() -> BTreeMap<String, String> {
        BTreeMap::from([
            (
                "--larch-source-uri".to_owned(),
                "s3://zhupanov/larch".to_owned(),
            ),
            (
                "--larch-target-uri".to_owned(),
                "s3://zhupanov/larch/larch".to_owned(),
            ),
            (
                "--agent-lint-source-uri".to_owned(),
                "s3://zhupanov/agent-lint".to_owned(),
            ),
            (
                "--agent-lint-target-uri".to_owned(),
                "s3://zhupanov/larch/agent-lint".to_owned(),
            ),
            (
                "--legacy-schema".to_owned(),
                "larch-run-log-migration-inventory-v1".to_owned(),
            ),
            ("--legacy-source-commit".to_owned(), "1".repeat(40)),
            (
                "--legacy-inventory-key".to_owned(),
                "migration/inventory.json".to_owned(),
            ),
            ("--legacy-inventory-sha256".to_owned(), "2".repeat(64)),
        ])
    }

    fn legacy_inventory_fixture() -> (LegacyDescriptor, StorageRoot, Vec<u8>) {
        let descriptor = LegacyDescriptor {
            schema: "larch-run-log-migration-inventory-v1".to_owned(),
            source_commit: "1".repeat(40),
            storage_root: "s3://zhupanov/larch".to_owned(),
            inventory_key: "migration/inventory.json".to_owned(),
            inventory_sha256: "2".repeat(64),
        };
        let root = StorageRoot::parse(&descriptor.storage_root).expect("storage root");
        let payload = json!({
            "archives": [{
                "archive_bytes": 100,
                "kind": "run",
                "member_count": 1,
                "object_key": "larch/run-logs/design/legacy-run.tar.gz",
                "run_id": "legacy-run",
                "sha256": "3".repeat(64),
                "skill": "design",
                "uncompressed_bytes": 7,
            }],
            "schema": descriptor.schema,
            "source_commit": descriptor.source_commit,
            "source_files": [{
                "archive_member_path": "result.txt",
                "archive_object_key": "larch/run-logs/design/legacy-run.tar.gz",
                "bytes": 7,
                "git_oid": "4".repeat(40),
                "mode": "100644",
                "path": "larch-logs/design/legacy-run/result.txt",
                "sha256": "5".repeat(64),
            }],
            "storage_root": descriptor.storage_root,
            "totals": {
                "archive_bytes": 100,
                "archive_objects": 1,
                "members": 1,
                "run_directories": 1,
                "source_paths": 1,
                "uncompressed_bytes": 7,
            },
        });
        (
            descriptor,
            root,
            serde_json::to_vec(&payload).expect("inventory JSON"),
        )
    }

    fn write_cursor_case(root: &Path, run_id: &str, summary: &str, report: Option<&str>) {
        let run = root.join("larch-logs/implement").join(run_id);
        fs::create_dir_all(&run).expect("cursor case directory");
        fs::write(run.join("final-summary.md"), summary).expect("cursor case summary");
        if let Some(report) = report {
            fs::write(run.join("token-report-final.json"), report).expect("cursor case report");
        }
    }

    #[test]
    fn cursor_cost_preserves_the_historical_surcharge() {
        assert!((cursor_cost(0, 1_000_000, 0) - 0.45).abs() < f64::EPSILON);
    }

    #[test]
    fn decimal_parser_requires_a_decimal_value() {
        assert_eq!(
            decimal_after("Cursor $1.20", "Cursor $").map(|value| value.2),
            Some(1.2)
        );
        assert!(decimal_after("Cursor $12", "Cursor $").is_none());
        assert!(decimal_after("Cursor $.20", "Cursor $").is_none());
        assert!(decimal_after("Cursor $1.", "Cursor $").is_none());
        assert_eq!(
            decimal_after("Cursor $.20; Cursor $1.20", "Cursor $").map(|value| value.2),
            Some(1.2)
        );
    }

    #[test]
    fn migration_json_and_object_paths_stay_canonical() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("plan.json");
        fs::write(&path, r#"{"schema":"one","schema":"two"}"#).expect("fixture");
        assert!(read_json(&path).is_err());
        assert!(validate_object_relative("run-logs/e\u{301}/run.tar.gz").is_err());
    }

    #[test]
    fn transcript_transform_filters_tool_blocks() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("session-transcript.jsonl");
        fs::write(
            &path,
            "{\"z\":0,\"v\":2,\"a\":1}\n{\"tail\":true,\"blocks\":[{\"type\":\"tool_call\"},{\"type\":\"text\",\"text\":\"keep\"}]}\n",
        )
        .expect("fixture");
        assert!(matches!(
            transform_transcript(&path, false),
            Ok(super::TranscriptStatus::Transformed)
        ));
        let rendered = fs::read_to_string(path).expect("rendered transcript");
        assert!(rendered.starts_with(
            "{\"z\":0,\"v\":3,\"a\":1,\"policy\":\"prose-errors-only\",\"turns\":1}\n{\"tail\":true,\"blocks\":[{\"type\":\"text\",\"text\":\"keep\"}]}\n"
        ));
        assert!(rendered.contains("\"policy\":\"prose-errors-only\""));
        assert!(!rendered.contains("tool_call"));
    }

    #[test]
    fn transcript_with_a_float_v3_header_is_left_untouched() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("session-transcript.jsonl");
        let original = "{\"v\":3.0}\n";
        fs::write(&path, original).expect("fixture");

        assert!(matches!(
            transform_transcript(&path, false),
            Ok(super::TranscriptStatus::Skipped)
        ));
        assert_eq!(
            fs::read_to_string(path).expect("rendered transcript"),
            original
        );
    }

    #[test]
    fn cursor_repair_falls_back_to_the_nonfinal_token_report() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let summary = directory.path().join("final-summary.md");
        fs::write(&summary, "- **Cost**: TOTAL ~$9.99 — Cursor $0.01\n").expect("summary fixture");
        fs::write(
            directory.path().join("token-report.json"),
            "{\"BUCKETS_cursor\":{\"input\":0,\"cache_read\":2000000,\"output\":0}}",
        )
        .expect("token fixture");

        assert!(matches!(
            super::transform_cursor_summary(&summary, false),
            Ok(super::CursorStatus::Fixed)
        ));
        let rendered = fs::read_to_string(summary).expect("rewritten summary");
        assert!(rendered.contains("Cursor $0.90"));
        assert!(rendered.contains("TOTAL ~$10.88"));
    }

    #[test]
    fn dry_runs_name_the_same_files_that_live_retro_sweeps_change() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let implement = directory.path().join("larch-logs/implement/run-1");
        fs::create_dir_all(&implement).expect("implement fixture directory");
        let transcript = implement.join("session-transcript.jsonl");
        fs::write(
            &transcript,
            "{\"v\":2}\n{\"blocks\":[{\"type\":\"text\",\"text\":\"keep\"}]}\n",
        )
        .expect("transcript fixture");
        let summary = implement.join("final-summary.md");
        fs::write(
            &summary,
            "- **Cost**: \\u{1f4b0} TOTAL ~$20.97 \\u{2014} Cursor $2.66\n",
        )
        .expect("summary fixture");
        fs::write(
            implement.join("token-report-final.json"),
            "{\"BUCKETS_cursor\":{\"input\":1030521,\"cache_read\":9188853,\"output\":122940}}",
        )
        .expect("token fixture");

        let transcript_dry = retro_v3_sweep_impl(directory.path(), true).expect("v3 dry run");
        let cursor_dry =
            retro_fix_cursor_impl(directory.path(), true, None).expect("cursor dry run");
        assert_eq!(
            transcript_dry.changed,
            ["larch-logs/implement/run-1/session-transcript.jsonl"]
        );
        assert_eq!(
            cursor_dry.changed,
            ["larch-logs/implement/run-1/final-summary.md"]
        );
        assert!(
            !fs::read_to_string(&transcript)
                .expect("dry transcript")
                .contains("\"v\":3")
        );
        assert!(
            fs::read_to_string(&summary)
                .expect("dry summary")
                .contains("Cursor $2.66")
        );

        let transcript_live = retro_v3_sweep_impl(directory.path(), false).expect("v3 live run");
        let cursor_live =
            retro_fix_cursor_impl(directory.path(), false, None).expect("cursor live run");
        assert_eq!(transcript_live.changed, transcript_dry.changed);
        assert_eq!(cursor_live.changed, cursor_dry.changed);
        assert!(
            fs::read_to_string(&transcript)
                .expect("live transcript")
                .contains("\"v\":3")
        );
        assert!(
            fs::read_to_string(&summary)
                .expect("live summary")
                .contains("Cursor $5.25")
        );

        let transcript_repeat = retro_v3_sweep_impl(directory.path(), false).expect("v3 repeat");
        let cursor_repeat =
            retro_fix_cursor_impl(directory.path(), false, None).expect("cursor repeat");
        assert_eq!(transcript_repeat.changed, [] as [std::string::String; 0]);
        assert_eq!(cursor_repeat.changed, [] as [std::string::String; 0]);
        assert_eq!(transcript_repeat.counts.skipped, 1);
        assert_eq!(cursor_repeat.counts.already_correct, 1);
    }

    #[cfg(unix)]
    #[test]
    fn retro_sweeps_reject_a_symlinked_root() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("temporary directory");
        let linked = directory.path().join("linked-root");
        symlink(directory.path(), &linked).expect("symlink fixture");
        assert!(retro_v3_sweep_impl(&linked, true).is_err());
        assert!(retro_fix_cursor_impl(&linked, true, None).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn retro_sweeps_reject_a_symlinked_root_ancestor() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("temporary directory");
        let outside = tempfile::tempdir().expect("outside directory");
        fs::create_dir_all(outside.path().join("root")).expect("real root");
        let linked_parent = directory.path().join("linked-parent");
        symlink(outside.path(), &linked_parent).expect("symlink fixture");
        let linked_root = linked_parent.join("root");

        assert!(retro_v3_sweep_impl(&linked_root, true).is_err());
        assert!(retro_fix_cursor_impl(&linked_root, true, None).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn retro_sweeps_reject_a_symlinked_log_subtree() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("temporary directory");
        let outside = tempfile::tempdir().expect("outside directory");
        fs::create_dir_all(outside.path().join("implement/run-1"))
            .expect("outside run-log directory");
        symlink(outside.path(), directory.path().join("larch-logs")).expect("symlink fixture");
        assert!(retro_v3_sweep_impl(directory.path(), true).is_err());
        assert!(retro_fix_cursor_impl(directory.path(), true, None).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn migration_work_dir_rejects_a_symlinked_ancestor() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("temporary directory");
        let outside = tempfile::tempdir().expect("outside directory");
        let linked = directory.path().join("linked-work");
        symlink(outside.path(), &linked).expect("symlink fixture");

        assert!(super::ensure_work_dir(&linked.join("work")).is_err());
    }

    #[test]
    fn cursor_run_id_cannot_escape_the_configured_root() {
        let directory = tempfile::tempdir().expect("temporary directory");
        assert!(retro_fix_cursor_impl(directory.path(), true, Some("../outside")).is_err());
    }

    #[test]
    fn retro_command_entrypoints_cover_live_dry_and_failure_paths() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path().to_str().expect("UTF-8 root");
        let run = directory.path().join("larch-logs/implement/run-1");
        fs::create_dir_all(&run).expect("run directory");
        fs::write(
            run.join("session-transcript.jsonl"),
            "{\"v\":2}\n{\"blocks\":[{\"type\":\"text\",\"text\":\"keep\"}]}\n",
        )
        .expect("transcript fixture");
        fs::write(
            run.join("final-summary.md"),
            "- **Cost**: TOTAL ~$9.99 — Cursor $0.01\n",
        )
        .expect("summary fixture");
        fs::write(
            run.join("token-report-final.json"),
            "{\"BUCKETS_cursor\":{\"input\":0,\"cache_read\":2000000,\"output\":0}}",
        )
        .expect("token fixture");

        assert_eq!(
            retro_v3_sweep(&argv(&["--root", root, "--dry-run"])),
            ExitCode::SUCCESS
        );
        assert_eq!(retro_v3_sweep(&argv(&["--root", root])), ExitCode::SUCCESS);
        assert_eq!(
            retro_fix_cursor(&argv(&["--root", root, "--dry-run"])),
            ExitCode::SUCCESS
        );
        assert_eq!(
            retro_fix_cursor(&argv(&["--root", root])),
            ExitCode::SUCCESS
        );
        assert_eq!(retro_v3_sweep(&argv(&["--unknown"])), ExitCode::from(2));
        assert_eq!(retro_fix_cursor(&argv(&["--unknown"])), ExitCode::from(2));

        let unavailable = directory.path().join("unavailable");
        let unavailable = unavailable.to_str().expect("UTF-8 unavailable root");
        assert_eq!(
            retro_v3_sweep(&argv(&["--root", unavailable])),
            ExitCode::FAILURE
        );
        assert_eq!(
            retro_fix_cursor(&argv(&["--root", unavailable])),
            ExitCode::FAILURE
        );
    }

    #[test]
    fn live_mapping_allowlist_accepts_only_the_two_live_roots() {
        let values = live_plan_values();
        let mappings = live_mappings(&values).expect("allowlisted mappings");
        assert_eq!(mappings.len(), 2);
        assert_eq!(mappings[0].client_repo, "larch");
        assert_eq!(mappings[1].client_repo, "agent-lint");

        let mut missing = values;
        missing.remove("--larch-target-uri");
        assert!(live_mappings(&missing).is_err());

        let mut mismatched = mappings[0].clone();
        mismatched.target =
            StorageRoot::parse("s3://zhupanov/larch/not-larch").expect("mismatched target");
        assert!(mismatched.validate().is_err());
    }

    #[test]
    fn retro_transformations_classify_legacy_input_shapes() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let transcript = directory.path().join("session-transcript.jsonl");
        fs::write(&transcript, "").expect("empty transcript");
        assert!(matches!(
            transform_transcript(&transcript, true),
            Ok(super::TranscriptStatus::Empty)
        ));
        fs::write(&transcript, "not JSON\n").expect("invalid transcript");
        assert!(matches!(
            transform_transcript(&transcript, true),
            Ok(super::TranscriptStatus::Empty)
        ));
        fs::write(
            &transcript,
            "{\"v\":2}\n{\"without_blocks\":true}\n{\"blocks\":[{\"type\":\"tool_call\"}]}\n",
        )
        .expect("mixed transcript");
        assert!(matches!(
            transform_transcript(&transcript, true),
            Ok(super::TranscriptStatus::Transformed)
        ));

        let summary = directory.path().join("final-summary.md");
        fs::write(&summary, "Cursor $0.00").expect("zero cursor summary");
        assert!(matches!(
            transform_cursor_summary(&summary, true),
            Ok(super::CursorStatus::NoCursor)
        ));
        fs::write(&summary, "Cursor $1.00").expect("missing report summary");
        assert!(matches!(
            transform_cursor_summary(&summary, true),
            Ok(super::CursorStatus::NoReport)
        ));
        fs::write(directory.path().join("token-report-final.json"), "{}").expect("empty report");
        assert!(matches!(
            transform_cursor_summary(&summary, true),
            Ok(super::CursorStatus::NoBuckets)
        ));
        fs::write(
            directory.path().join("token-report-final.json"),
            "{\"BUCKETS_cursor\":{\"cache_read\":0}}",
        )
        .expect("zero-cache report");
        assert!(matches!(
            transform_cursor_summary(&summary, true),
            Ok(super::CursorStatus::NoCacheRead)
        ));
        fs::write(
            directory.path().join("token-report-final.json"),
            "{\"BUCKETS_cursor\":{\"cache_read\":1000000}}",
        )
        .expect("cost report");
        assert!(matches!(
            transform_cursor_summary(&summary, true),
            Ok(super::CursorStatus::FormatMismatch)
        ));
        fs::write(&summary, "TOTAL ~$10.45 — Cursor $0.45").expect("correct summary");
        assert!(matches!(
            transform_cursor_summary(&summary, true),
            Ok(super::CursorStatus::AlreadyCorrect)
        ));
    }

    #[test]
    fn retro_helpers_preserve_the_old_python_coercion_rules() {
        assert_eq!(value_as_i64(None), 0);
        assert_eq!(value_as_i64(Some(&json!(true))), 1);
        assert_eq!(value_as_i64(Some(&json!(false))), 0);
        assert_eq!(value_as_i64(Some(&json!(-3))), -3);
        assert_eq!(value_as_i64(Some(&json!(2.8))), 2);
        assert_eq!(value_as_i64(Some(&json!(u64::MAX))), 0);
        assert_eq!(value_as_i64(Some(&json!("7"))), 0);
    }

    #[test]
    fn run_log_discovery_keeps_summaries_inside_a_real_root() {
        let directory = tempfile::tempdir().expect("temporary directory");
        assert_eq!(
            super::summary_files(directory.path(), None).expect("missing logs"),
            [] as [std::path::PathBuf; 0]
        );
        let implement = directory.path().join("larch-logs/implement/run-1");
        let design = directory.path().join("larch-logs/design/run-1");
        fs::create_dir_all(&implement).expect("implement directory");
        fs::create_dir_all(&design).expect("design directory");
        fs::write(implement.join("final-summary.md"), "summary").expect("implement summary");
        fs::write(design.join("final-summary.md"), "summary").expect("design summary");
        fs::write(implement.join("session-transcript.jsonl"), "{\"v\":3}\n").expect("transcript");

        assert_eq!(
            super::summary_files(directory.path(), None)
                .expect("all summaries")
                .len(),
            2
        );
        assert_eq!(
            super::summary_files(directory.path(), Some("run-1"))
                .expect("selected summaries")
                .len(),
            2
        );
        assert_eq!(
            super::transcript_files(directory.path())
                .expect("transcripts")
                .len(),
            1
        );
        assert!(super::summary_files(directory.path(), Some("../run-1")).is_err());
    }

    #[test]
    fn retro_sweeps_report_empty_roots_and_account_for_every_cursor_skip() {
        let empty = tempfile::tempdir().expect("empty root");
        let empty_root = empty.path().to_str().expect("UTF-8 root");
        assert_eq!(
            retro_v3_sweep(&argv(&["--root", empty_root])),
            ExitCode::SUCCESS
        );
        assert_eq!(
            retro_fix_cursor(&argv(&["--root", empty_root])),
            ExitCode::SUCCESS
        );

        let directory = tempfile::tempdir().expect("temporary directory");
        write_cursor_case(directory.path(), "no-cursor", "no cursor here", None);
        write_cursor_case(directory.path(), "no-report", "Cursor $1.00", None);
        write_cursor_case(directory.path(), "no-buckets", "Cursor $1.00", Some("{}"));
        write_cursor_case(
            directory.path(),
            "no-cache",
            "Cursor $1.00",
            Some("{\"BUCKETS_cursor\":{\"cache_read\":0}}"),
        );
        write_cursor_case(
            directory.path(),
            "format",
            "Cursor $1.00",
            Some("{\"BUCKETS_cursor\":{\"cache_read\":1000000}}"),
        );
        write_cursor_case(
            directory.path(),
            "correct",
            "TOTAL ~$10.45 — Cursor $0.45",
            Some("{\"BUCKETS_cursor\":{\"cache_read\":1000000}}"),
        );
        let empty_transcript = directory
            .path()
            .join("larch-logs/implement/empty/session-transcript.jsonl");
        fs::create_dir_all(empty_transcript.parent().expect("transcript parent"))
            .expect("transcript directory");
        fs::write(empty_transcript, "").expect("empty transcript");

        let cursor = retro_fix_cursor_impl(directory.path(), true, None).expect("cursor sweep");
        assert_eq!(cursor.counts.no_cursor, 1);
        assert_eq!(cursor.counts.no_report, 1);
        assert_eq!(cursor.counts.no_buckets, 1);
        assert_eq!(cursor.counts.no_cache_read, 1);
        assert_eq!(cursor.counts.format_mismatch, 1);
        assert_eq!(cursor.counts.already_correct, 1);
        let transcript = retro_v3_sweep_impl(directory.path(), true).expect("v3 sweep");
        assert_eq!(transcript.counts.empty, 1);
    }

    #[test]
    fn transcript_and_storage_helpers_reject_noncanonical_records() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let transcript = directory.path().join("session-transcript.jsonl");
        fs::write(
            &transcript,
            "{\"v\":2}\nnot-json\n{\"blocks\":[1,{\"type\":true},{\"type\":\"tool_result\",\"error\":true}]}\n",
        )
        .expect("transcript fixture");
        assert!(matches!(
            transform_transcript(&transcript, true),
            Ok(super::TranscriptStatus::Transformed)
        ));

        let root = StorageRoot::parse("s3://bucket").expect("root without prefix");
        assert_eq!(root.key("run-logs/").expect("root key"), "run-logs/");
        assert_eq!(
            root.relative_key("run-logs/implement/run.tar.gz")
                .expect("relative key"),
            "run-logs/implement/run.tar.gz"
        );
        assert!(super::parse_archive_key("run-logs/implement/run.tar.gz").is_ok());
        assert!(super::parse_archive_key("run-logs/implement/nested/run.tar.gz").is_err());
        assert!(super::parse_archive_key("not-a-run-log").is_err());
    }

    #[test]
    fn legacy_inventory_parser_rejects_mutated_pinned_rows() {
        let (descriptor, root, encoded) = legacy_inventory_fixture();
        let inventory = parse_legacy_inventory(&encoded, &descriptor, &root).expect("inventory");
        assert!(
            inventory
                .archive_for("run-logs/design/legacy-run.tar.gz")
                .is_some()
        );
        assert!(
            parse_legacy_inventory(br#"{"schema":"one","schema":"two"}"#, &descriptor, &root,)
                .is_err()
        );

        let payload: Value = serde_json::from_slice(&encoded).expect("fixture value");
        let mut invalid_kind = payload.clone();
        invalid_kind["archives"][0]["kind"] = json!("unknown");
        assert!(
            parse_legacy_inventory(
                &serde_json::to_vec(&invalid_kind).expect("invalid kind JSON"),
                &descriptor,
                &root,
            )
            .is_err()
        );
        let mut unsafe_member = payload.clone();
        unsafe_member["source_files"][0]["archive_member_path"] = json!("../escape");
        assert!(
            parse_legacy_inventory(
                &serde_json::to_vec(&unsafe_member).expect("unsafe member JSON"),
                &descriptor,
                &root,
            )
            .is_err()
        );
        let mut wrong_total = payload;
        wrong_total["totals"]["members"] = json!(2);
        assert!(
            parse_legacy_inventory(
                &serde_json::to_vec(&wrong_total).expect("wrong total JSON"),
                &descriptor,
                &root,
            )
            .is_err()
        );
        assert!(validate_member_path("archive-manifest.json").is_err());
    }

    fn mutated(value: &Value, mutate: impl FnOnce(&mut Value)) -> Value {
        let mut value = value.clone();
        mutate(&mut value);
        value
    }

    fn push_row(rows: &mut Value, row: Value) {
        rows.as_array_mut().expect("JSON row list").push(row);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one table pins every inventory rejection message next to its tampering"
    )]
    #[test]
    fn legacy_inventory_parser_names_each_rejected_row() {
        let (descriptor, root, encoded) = legacy_inventory_fixture();
        let payload: Value = serde_json::from_slice(&encoded).expect("fixture value");
        let residual = json!({
            "archive_bytes": 1,
            "kind": "residual",
            "member_count": 1,
            "object_key": "larch/migration/residual.tar.gz",
            "run_id": Value::Null,
            "sha256": "6".repeat(64),
            "skill": Value::Null,
            "uncompressed_bytes": 1,
        });
        let cases: Vec<(Value, &str)> = vec![
            (json!([]), "migration inventory must be an object"),
            (
                mutated(&payload, |value| value["extra"] = json!(1)),
                "migration inventory has invalid fields",
            ),
            (
                mutated(&payload, |value| {
                    value["source_commit"] = json!("9".repeat(40));
                }),
                "migration inventory is not pinned by the repository",
            ),
            (
                mutated(&payload, |value| value["archives"] = json!({})),
                "migration inventory archive and source-file rows must be lists",
            ),
            (
                mutated(&payload, |value| value["source_files"] = json!({})),
                "migration inventory archive and source-file rows must be lists",
            ),
            (
                mutated(&payload, |value| value["archives"] = json!([])),
                "migration inventory archive count is outside limits",
            ),
            (
                mutated(&payload, |value| value["source_files"] = json!([])),
                "migration inventory source-file count is outside limits",
            ),
            (
                mutated(&payload, |value| value["archives"][0] = json!(1)),
                "migration inventory archive row must be an object",
            ),
            (
                mutated(&payload, |value| value["archives"][0]["extra"] = json!(1)),
                "migration inventory archive row has invalid fields",
            ),
            (
                mutated(&payload, |value| {
                    value["archives"][0]["archive_bytes"] = json!(0);
                }),
                "migration inventory archive limits are invalid",
            ),
            (
                mutated(&payload, |value| {
                    value["archives"][0]["sha256"] = json!("XYZ");
                }),
                "migration inventory archive digest is malformed",
            ),
            (
                mutated(&payload, |value| {
                    value["archives"][0]["run_id"] = Value::Null;
                }),
                "migration inventory run archive identity is invalid",
            ),
            (
                mutated(&payload, |value| {
                    value["archives"][0]["run_id"] = json!("other-run");
                }),
                "migration inventory run archive identity is invalid",
            ),
            (
                mutated(&payload, |value| {
                    let mut row = residual.clone();
                    row["skill"] = json!("design");
                    push_row(&mut value["archives"], row);
                }),
                "migration inventory residual archive identity is invalid",
            ),
            (
                mutated(&payload, |value| {
                    let row = value["archives"][0].clone();
                    push_row(&mut value["archives"], row);
                }),
                "duplicate or case-colliding migration archive keys",
            ),
            (
                mutated(&payload, |value| value["source_files"][0] = json!(1)),
                "migration inventory source-file row must be an object",
            ),
            (
                mutated(&payload, |value| {
                    value["source_files"][0]["extra"] = json!(1);
                }),
                "migration inventory source-file row has invalid fields",
            ),
            (
                mutated(&payload, |value| {
                    value["source_files"][0]["archive_object_key"] =
                        json!("larch/run-logs/design/other.tar.gz");
                }),
                "migration inventory source file references an unknown archive",
            ),
            (
                mutated(&payload, |value| {
                    value["source_files"][0]["path"] = json!("larch-logs/design/other/result.txt");
                }),
                "migration inventory source path does not match archive identity",
            ),
            (
                mutated(&payload, |value| {
                    value["source_files"][0]["sha256"] = json!("short");
                }),
                "migration inventory digest is malformed",
            ),
            (
                mutated(&payload, |value| {
                    value["source_files"][0]["mode"] = json!("120000");
                }),
                "migration inventory source-file mode is unsupported",
            ),
            (
                mutated(&payload, |value| {
                    value["source_files"][0]["bytes"] = json!(u64::MAX);
                }),
                "migration inventory source file exceeds member-size limit",
            ),
            (
                mutated(&payload, |value| {
                    let row = value["source_files"][0].clone();
                    push_row(&mut value["source_files"], row);
                }),
                "duplicate or case-colliding migration members",
            ),
            (
                mutated(&payload, |value| {
                    value["archives"][0]["member_count"] = json!(2);
                }),
                "migration inventory per-archive totals are inconsistent",
            ),
            (
                mutated(&payload, |value| value["totals"] = json!(1)),
                "migration inventory totals must be an object",
            ),
            (
                mutated(&payload, |value| value["totals"]["extra"] = json!(1)),
                "migration inventory totals have invalid fields",
            ),
            (
                mutated(&payload, |value| {
                    value["totals"]["archive_bytes"] = json!("100");
                }),
                "migration inventory field is invalid: archive_bytes",
            ),
        ];
        for (tampered, expected) in cases {
            let encoded = serde_json::to_vec(&tampered).expect("tampered inventory JSON");
            assert_eq!(
                parse_legacy_inventory(&encoded, &descriptor, &root)
                    .err()
                    .as_deref(),
                Some(expected),
                "{tampered}"
            );
        }
        assert_eq!(
            parse_legacy_inventory(&[0xff], &descriptor, &root)
                .err()
                .as_deref(),
            Some("migration inventory is not valid UTF-8 JSON")
        );
    }
}
