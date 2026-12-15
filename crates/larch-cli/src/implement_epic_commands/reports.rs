//! `reports`: gather a skill step's reports into `reports.md`, wait for the
//! targets still to report, move an answered report aside, and record a
//! relayed one (#9205).
//!
//! A report is a `*.md` file in `<step dir>/reports/` (a relayed one in
//! `reports/relayed/`) whose first line is `target: <name>`; a file is
//! written whole under another name and renamed, so a half-written one is
//! never read. When a target has several files, the newest is its report.

use super::{Outcome, ReportsArgs, Run, Verb, read_file, write_atomic};
use larch_core::implement_epic::{
    reports::{
        ANSWERED_DIR, BOOK, RELAYED_DIR, REPORT_COLUMNS, REPORT_LEDGER, REPORTS_DIR, Report,
        Source, WAITS_LOG, add_ledger_row, append, blocks, file_part, is_target, parse_ledger,
        report_row, same,
    },
    settings::Settings,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// One report file waiting in `reports/`.
#[derive(Clone, Debug)]
struct Waiting {
    path: PathBuf,
    report: Report,
    source: Source,
    modified: SystemTime,
}

/// The `*.md` files of `dir`, by name.
fn report_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = super::file_names(dir)
        .into_iter()
        .filter(|name| {
            Path::new(name)
                .extension()
                .is_some_and(|extension| extension == "md")
                && !name.starts_with('.')
        })
        .map(|name| dir.join(name))
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    files
}

/// Every report waiting in `reports/` and `reports/relayed/`, and a
/// `skipped` line for each file that is no report.
fn waiting(step_dir: &Path) -> (Vec<Waiting>, Vec<String>) {
    let reports = step_dir.join(REPORTS_DIR);
    let mut found = Vec::new();
    let mut skipped = Vec::new();
    for (dir, relayed) in [(reports.clone(), false), (reports.join(RELAYED_DIR), true)] {
        for path in report_files(&dir) {
            let parsed = read_file(&path).and_then(|text| Report::parse(&text));
            match parsed {
                Ok(report) => {
                    let source = if report.is_no_report() {
                        Source::None
                    } else if relayed {
                        Source::Relayed
                    } else {
                        Source::Gathered
                    };
                    let modified = fs::metadata(&path)
                        .and_then(|meta| meta.modified())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    found.push(Waiting {
                        path,
                        report,
                        source,
                        modified,
                    });
                }
                Err(why) => skipped.push(format!("skipped\t{}\t{why}", path.display())),
            }
        }
    }
    (found, skipped)
}

/// Each target's report: its newest file.
fn newest(found: &[Waiting]) -> BTreeMap<String, Waiting> {
    let mut by_target: BTreeMap<String, Waiting> = BTreeMap::new();
    for item in found {
        let newer = by_target
            .get(&item.report.target)
            .is_none_or(|kept| (item.modified, &item.path) >= (kept.modified, &kept.path));
        if newer {
            by_target.insert(item.report.target.clone(), item.clone());
        }
    }
    by_target
}

/// The answered reports of `target`, oldest name first.
fn answered(step_dir: &Path, target: &str) -> Vec<Report> {
    report_files(&step_dir.join(REPORTS_DIR).join(ANSWERED_DIR))
        .iter()
        .filter_map(|path| read_file(path).ok())
        .filter_map(|text| Report::parse(&text).ok())
        .filter(|report| report.target == target)
        .collect()
}

/// Every target the step has seen: in `reports/`, answered, or gathered.
fn known_targets(step_dir: &Path, found: &[Waiting]) -> BTreeSet<String> {
    let mut known: BTreeSet<String> = found
        .iter()
        .map(|item| item.report.target.clone())
        .collect();
    for path in report_files(&step_dir.join(REPORTS_DIR).join(ANSWERED_DIR)) {
        if let Ok(report) = read_file(&path).and_then(|text| Report::parse(&text)) {
            known.insert(report.target);
        }
    }
    let ledger = fs::read_to_string(step_dir.join(REPORT_LEDGER)).unwrap_or_default();
    if let Ok(rows) = parse_ledger(&ledger, &REPORT_COLUMNS) {
        known.extend(rows.into_iter().filter_map(|row| row.into_iter().next()));
    }
    known
}

/// Add each waiting report that differs from the last under its heading to
/// `reports.md`, with its row in the ledger. Returns the `gathered` and
/// `skipped` lines, and each target's report.
fn gather(step_dir: &Path) -> Result<(Vec<String>, BTreeMap<String, Waiting>), String> {
    let (found, mut lines) = waiting(step_dir);
    let known = known_targets(step_dir, &found);
    let reports = newest(&found);
    let book_path = step_dir.join(BOOK);
    let ledger_path = step_dir.join(REPORT_LEDGER);
    let mut book = fs::read_to_string(&book_path).unwrap_or_default();
    let mut ledger = fs::read_to_string(&ledger_path).unwrap_or_default();
    let mut changed = false;
    for (target, item) in &reports {
        let seen = blocks(&book, target, &known);
        if seen
            .last()
            .is_some_and(|last| same(last, &item.report.body))
        {
            continue;
        }
        book = append(&book, &item.report);
        ledger = add_ledger_row(
            &ledger,
            &REPORT_COLUMNS,
            &report_row(&item.report, item.source),
        );
        lines.push(format!("gathered\t{target}"));
        changed = true;
    }
    if changed {
        write_atomic(&book_path, &book)?;
        write_atomic(&ledger_path, &ledger)?;
    }
    Ok((lines, reports))
}

fn push_new(lines: &mut Vec<String>, more: Vec<String>) {
    for line in more {
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
}

/// The comma-separated targets of `--wait`, or none for `none`.
fn wait_targets(text: &str) -> Result<Vec<String>, String> {
    if text == "none" {
        return Ok(Vec::new());
    }
    text.split(',')
        .map(|target| {
            let target = target.trim();
            if is_target(target) {
                Ok(target.to_owned())
            } else {
                Err(format!("`{target}` is no target"))
            }
        })
        .collect()
}

/// Gather until each of `targets` has a report, or for at most
/// `AWAIT_SECONDS`, polling every `AWAIT_POLL`; `sleep` waits and `now`
/// reads the clock in seconds.
fn wait(
    step_dir: &Path,
    targets: &[String],
    settings: &Settings,
    now: &dyn Fn() -> u64,
    sleep: &mut dyn FnMut(u64),
) -> Result<Vec<String>, String> {
    let start = now();
    let mut lines = Vec::new();
    loop {
        let (gathered, reports) = gather(step_dir)?;
        push_new(&mut lines, gathered);
        let missing: Vec<&str> = targets
            .iter()
            .filter(|target| !reports.contains_key(*target))
            .map(String::as_str)
            .collect();
        if missing.is_empty() {
            lines.push("reported".to_owned());
            return Ok(lines);
        }
        if now().saturating_sub(start) >= settings.await_seconds {
            let line = format!("waiting\t{}", missing.join(" "));
            let path = step_dir.join(WAITS_LOG);
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .and_then(|mut file| writeln!(file, "{line}"))
                .map_err(|error| format!("{}: {error}", path.display()))?;
            lines.push(line);
            return Ok(lines);
        }
        sleep(settings.await_poll);
    }
}

/// The first free `answered/<target>-<k>.md`.
fn answered_path(step_dir: &Path, target: &str) -> PathBuf {
    let dir = step_dir.join(REPORTS_DIR).join(ANSWERED_DIR);
    let part = file_part(target);
    let mut k = 1_u64;
    loop {
        let path = dir.join(format!("{part}-{k}.md"));
        if !path.exists() {
            return path;
        }
        k += 1;
    }
}

/// Gather, then move every report of `target` aside, newest last.
fn answer(step_dir: &Path, target: &str) -> Result<Vec<String>, String> {
    let (mut lines, _) = gather(step_dir)?;
    let (found, _) = waiting(step_dir);
    let mut ours: Vec<&Waiting> = found
        .iter()
        .filter(|item| item.report.target == target)
        .collect();
    ours.sort_by(|left, right| (left.modified, &left.path).cmp(&(right.modified, &right.path)));
    let dir = step_dir.join(REPORTS_DIR).join(ANSWERED_DIR);
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut last = "-".to_owned();
    for item in ours {
        let to = answered_path(step_dir, target);
        fs::rename(&item.path, &to).map_err(|error| format!("{}: {error}", item.path.display()))?;
        last = to.display().to_string();
    }
    lines.push(format!("answered\t{target}\t{last}"));
    Ok(lines)
}

/// Record a report relayed by message, unless the step has it already.
fn relay(step_dir: &Path, target: &str, file: &Path) -> Result<Vec<String>, String> {
    let text = read_file(file)?;
    let report = if text.starts_with("target: ") {
        let report = Report::parse(&text).map_err(|why| format!("{}: {why}", file.display()))?;
        if report.target != target {
            return Err(format!(
                "{} is the report of `{}`, not `{target}`",
                file.display(),
                report.target
            ));
        }
        report
    } else {
        Report::parse(&format!("target: {target}\n{text}"))?
    };
    if report.body.is_empty() {
        return Err(format!("{} holds no report", file.display()));
    }
    let (found, _) = waiting(step_dir);
    let known = known_targets(step_dir, &found);
    let book = fs::read_to_string(step_dir.join(BOOK)).unwrap_or_default();
    let waits = found.iter().any(|item| item.report.target == target);
    let seen = blocks(&book, target, &known)
        .iter()
        .any(|block| same(block, &report.body))
        || answered(step_dir, target)
            .iter()
            .any(|old| same(&old.body, &report.body));
    if waits || seen {
        return Ok(vec![format!("kept\t{target}")]);
    }
    let path = step_dir
        .join(REPORTS_DIR)
        .join(RELAYED_DIR)
        .join(format!("{}.md", file_part(target)));
    write_atomic(&path, &report.render())?;
    Ok(vec![format!("recorded\t{target}")])
}

/// `reports` on the wall clock.
pub fn reports(args: &ReportsArgs) -> Verb {
    let settings = Run::settings()?;
    let start = std::time::Instant::now();
    let now = move || start.elapsed().as_secs();
    let mut sleep = |seconds: u64| std::thread::sleep(std::time::Duration::from_secs(seconds));
    reports_with(args, &settings, &now, &mut sleep)
}

/// `reports` with the clock and the sleep given.
///
/// # Errors
/// Refuses a step directory that does not exist, a malformed target, or a
/// file that cannot be read or written.
pub fn reports_with(
    args: &ReportsArgs,
    settings: &Settings,
    now: &dyn Fn() -> u64,
    sleep: &mut dyn FnMut(u64),
) -> Verb {
    let dir = &args.step_dir;
    if !dir.is_dir() {
        return Err(format!("{} is no step directory", dir.display()));
    }
    for target in [&args.answered, &args.relayed].into_iter().flatten() {
        if !is_target(target) {
            return Err(format!("`{target}` is no target"));
        }
    }
    let lines = if let Some(target) = &args.answered {
        answer(dir, target)?
    } else if let Some(target) = &args.relayed {
        let file = args
            .file
            .as_deref()
            .ok_or_else(|| "--relayed needs --file".to_owned())?;
        relay(dir, target, file)?
    } else if let Some(targets) = args.wait.as_deref() {
        wait(dir, &wait_targets(targets)?, settings, now, sleep)?
    } else {
        let (mut lines, _) = gather(dir)?;
        lines.push("reported".to_owned());
        lines
    };
    Ok(Outcome::ok(lines))
}
