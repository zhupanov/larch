//! Historical run-log repair commands. They change local files only.

use std::{
    ffi::OsString,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::ExitCode,
};

use larch_adapters::{absolute_lexical, assert_no_symlink_path_or_ancestors};
use larch_core::{OrderedJson, RunLogSlug, ordered_field, ordered_insert, ordered_value_is_truthy};
use serde_json::Value;
use tempfile::NamedTempFile;

use crate::argparse_compat::parse_with_flags;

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

fn has_help(arguments: &[OsString]) -> bool {
    arguments
        .iter()
        .any(|argument| matches!(argument.to_str(), Some("-h" | "--help")))
}

fn retro_argument_failure(command: &str, usage: &str, message: &str) -> ExitCode {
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

#[cfg(test)]
mod tests {
    use super::{
        cursor_cost, decimal_after, retro_fix_cursor, retro_fix_cursor_impl, retro_v3_sweep,
        retro_v3_sweep_impl, transform_cursor_summary, transform_transcript, value_as_i64,
    };
    use serde_json::json;
    use std::{ffi::OsString, fs, path::Path, process::ExitCode};

    fn argv(values: &[&str]) -> Vec<OsString> {
        values.iter().map(|value| OsString::from(*value)).collect()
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
    fn transcript_transform_accepts_noncanonical_records() {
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
    }
}
