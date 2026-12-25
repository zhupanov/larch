//! What is left of a limited run's allowance (#9781): the one reading behind
//! `next`, `step start`, `start-run`'s count and `loop-end`'s resume line.
//!
//! A run is unlimited only when every record says so. A limit or a count that
//! is missing, unreadable, malformed or contradicted makes what is left
//! unknown, which admits no fresh start and offers no unlimited resume.

use super::{
    COUNTED_FILE, LIMIT_FILE, Run, StartRunArgs,
    ledger::{RUN_TSV, ledger, session_runs},
    write_atomic,
};
use larch_core::implement_epic::{
    blocks, is_token,
    ledger::LedgerRow,
    limit::{RunLimit, read_state_line, uncounted_start},
    read_optional,
    table::{one_line, parse_list, render_list},
};
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
};

/// How every report of an allowance that can't be established starts. A run's
/// `counted` file that starts so is one `start-run` could not fill.
pub const UNKNOWN: &str = "remaining limit unknown";

/// A limited run's limit and the steps counted against it.
#[derive(Debug)]
pub struct Allowance {
    pub limit: RunLimit,
    pub counted: Vec<String>,
}

fn unknown(why: &str) -> String {
    if why.starts_with(UNKNOWN) {
        why.to_owned()
    } else {
        format!("{UNKNOWN}: {}", one_line(why))
    }
}

fn shown(limit: Option<&RunLimit>) -> String {
    limit.map_or_else(|| "none".to_owned(), RunLimit::render)
}

/// The `limit` file of a run or loop directory; `None` only when it is not
/// there.
fn limit_file(dir: &Path) -> Result<Option<RunLimit>, String> {
    let path = dir.join(LIMIT_FILE);
    read_optional(&path)?
        .map(|text| {
            RunLimit::parse(text.trim()).map_err(|why| format!("{}: {why}", path.display()))
        })
        .transpose()
}

/// The value of `key` in key-tab-value `text`.
fn pair<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .filter_map(|line| line.split_once('\t'))
        .find_map(|(name, value)| (name == key).then_some(value))
}

fn limit_pair(path: &Path, text: &str) -> Result<Option<RunLimit>, String> {
    pair(text, "limit")
        .filter(|value| *value != "none")
        .map(|value| RunLimit::parse(value).map_err(|why| format!("{}: {why}", path.display())))
        .transpose()
}

/// What `loop-start` issued to a session, in the loop's `issued-<n>`: a
/// `limit` line, `<n>/<since>` or `none`, then a `run` line for each run
/// `start-run` made of it. So a session that began no run is told from one
/// whose run is gone. A loop an earlier release began has no such file.
struct Issued {
    limit: Option<RunLimit>,
    runs: Vec<PathBuf>,
}

/// Session `n`'s record in the loop directory `dir`.
pub fn issued_path(dir: &Path, n: u32) -> PathBuf {
    dir.join(format!("issued-{n}"))
}

/// Record the limit issued to session `n`.
///
/// # Errors
/// Names the file that can't be written.
pub fn issue(dir: &Path, n: u32, limit: Option<&RunLimit>) -> Result<(), String> {
    write_atomic(&issued_path(dir, n), &format!("limit\t{}\n", shown(limit)))
}

fn issued(dir: &Path, n: u32) -> Result<Option<Issued>, String> {
    let path = issued_path(dir, n);
    let Some(text) = read_optional(&path)? else {
        return Ok(None);
    };
    if pair(&text, "limit").is_none() {
        return Err(format!("{} names no limit", path.display()));
    }
    Ok(Some(Issued {
        limit: limit_pair(&path, &text)?,
        runs: text
            .lines()
            .filter_map(|line| line.strip_prefix("run\t"))
            .map(PathBuf::from)
            .collect(),
    }))
}

/// Refuse a `start-run` of session `n` whose `--limit` is not the one the
/// loop issued to it.
///
/// # Errors
/// Names both limits, or the record that can't be read.
pub fn check_issued(dir: &Path, n: u32, limit: Option<&RunLimit>) -> Result<(), String> {
    match issued(dir, n)? {
        Some(record) if record.limit.as_ref() != limit => Err(format!(
            "--limit is {}, and loop-start issued session {n} the limit {}",
            shown(limit),
            shown(record.limit.as_ref())
        )),
        _ => Ok(()),
    }
}

/// Add `run` to session `n`'s record, once its `run.tsv` is written.
///
/// # Errors
/// Names the file that can't be read or written.
pub fn note_run(dir: &Path, n: u32, run: &Path) -> Result<(), String> {
    let path = issued_path(dir, n);
    let Some(mut text) = read_optional(&path)? else {
        return Ok(());
    };
    let _ = writeln!(text, "run\t{}", run.display());
    write_atomic(&path, &text)
}

/// The limit of the loop in `dir`, whose ledger holds `rows`; `None` for one
/// deliberately unlimited. The `limit` file must say what the last session
/// was issued, or, in a loop of an earlier release, what its run recorded.
///
/// # Errors
/// Names a record that can't be read, is malformed or says otherwise.
pub fn loop_limit(dir: &Path, epic: &str, rows: &[LedgerRow]) -> Result<Option<RunLimit>, String> {
    let read = || {
        let kept = limit_file(dir)?;
        let Some(last) = rows.last() else {
            return Ok(kept);
        };
        let last_issued = match issued(dir, last.session)? {
            Some(record) => record.limit,
            None => match session_runs(dir, epic, last.session, &last.id)?.pop() {
                Some(run) => recorded(&run)?,
                None => return Ok(kept),
            },
        };
        if kept == last_issued {
            Ok(kept)
        } else {
            Err(format!(
                "{} is {}, and session {} was issued {}",
                dir.join(LIMIT_FILE).display(),
                shown(kept.as_ref()),
                last.session,
                shown(last_issued.as_ref())
            ))
        }
    };
    read().map_err(|why: String| unknown(&why))
}

/// The limit in a run's `run.tsv`.
fn recorded(run: &Path) -> Result<Option<RunLimit>, String> {
    let path = run.join(RUN_TSV);
    limit_pair(&path, &read_optional(&path)?.unwrap_or_default())
}

/// The steps in the run directory `dir`'s `counted` file.
///
/// # Errors
/// Names the file when it is missing, unreadable or malformed.
pub fn counted_in(dir: &Path) -> Result<Vec<String>, String> {
    let path = dir.join(COUNTED_FILE);
    let text = read_optional(&path)?.ok_or_else(|| format!("{} is missing", path.display()))?;
    if text.starts_with(UNKNOWN) {
        return Err(text.trim().to_owned());
    }
    let counted = parse_list(&text);
    counted
        .iter()
        .find(|name| !is_token(name))
        .map_or(Ok(()), |name| {
            Err(format!("{}: `{name}` is no step", path.display()))
        })?;
    Ok(counted)
}

impl Run {
    /// The run's limit and count, checked against its `run.tsv`, the loop's
    /// records, and the last description it read or wrote; `None` for a run
    /// deliberately unlimited, and under protocol 1.
    ///
    /// # Errors
    /// Says `remaining limit unknown` and names the record that can't be
    /// read, is malformed, or that another contradicts.
    pub fn allowance(&self) -> Result<Option<Allowance>, String> {
        if self.protocol()? != 2 {
            return Ok(None);
        }
        self.checked_allowance().map_err(|why| unknown(&why))
    }

    fn checked_allowance(&self) -> Result<Option<Allowance>, String> {
        let limit = limit_file(&self.dir)?;
        self.check_limit(limit.as_ref())?;
        let Some(limit) = limit else {
            let counted = self.dir.join(COUNTED_FILE);
            return match read_optional(&counted)? {
                Some(text) if !text.trim().is_empty() => Err(format!(
                    "{} is there, and {} is missing",
                    counted.display(),
                    self.dir.join(LIMIT_FILE).display()
                )),
                _ => Ok(None),
            };
        };
        let counted = counted_in(&self.dir)?;
        let lacks = |name: &str, whose: &str| {
            format!(
                "{} lacks {name}, which {whose}",
                self.dir.join(COUNTED_FILE).display()
            )
        };
        let saved = blocks::read_state(
            &read_optional(&self.dir.join("epic.md"))?.unwrap_or_default(),
            2,
        )?
        .map(|read| read.state);
        if let Some(name) = saved
            .as_ref()
            .and_then(|state| state.limit.as_ref())
            .filter(|kept| kept.limit.since == limit.since)
            .and_then(|kept| kept.started.iter().find(|name| !counted.contains(name)))
        {
            return Err(lacks(name, "the state block counts"));
        }
        if let Some(name) = uncounted_start(
            &self.table()?,
            saved.as_ref().map(|state| &state.table),
            &self.lists().started,
            &counted,
        ) {
            return Err(lacks(name, "this run started"));
        }
        Ok(Some(Allowance { limit, counted }))
    }

    /// Refuse a `limit` file that `run.tsv` or the loop contradicts.
    fn check_limit(&self, limit: Option<&RunLimit>) -> Result<(), String> {
        let path = self.dir.join(RUN_TSV);
        // Only a run started by hand, with no loop, has none.
        let Some(text) = read_optional(&path)? else {
            return Ok(());
        };
        let differs = |what: String, other: Option<&RunLimit>| {
            Err(format!(
                "{} is {}, and {what} says {}",
                self.dir.join(LIMIT_FILE).display(),
                shown(limit),
                shown(other)
            ))
        };
        let own = limit_pair(&path, &text)?;
        if own.as_ref() != limit {
            return differs(path.display().to_string(), own.as_ref());
        }
        let Some(dir) = pair(&text, "loop").map(Path::new) else {
            return Ok(());
        };
        let (n, key) = self.session();
        if let Some(record) = issued(dir, n)?
            && record.limit.as_ref() != limit
        {
            return differs(
                issued_path(dir, n).display().to_string(),
                record.limit.as_ref(),
            );
        }
        let rows = ledger(dir)?;
        if rows.last().is_some_and(|row| row.id == key) {
            let kept = loop_limit(dir, &self.epic(), &rows)?;
            if kept.as_ref() != limit {
                return differs(dir.join(LIMIT_FILE).display().to_string(), kept.as_ref());
            }
        }
        Ok(())
    }
}

/// The steps the state block of `body` counts against `limit`.
fn saved_count(limit: &RunLimit, body: &str) -> Vec<String> {
    blocks::read_block(body, "state")
        .and_then(|state| read_state_line(&state))
        .filter(|kept| kept.limit.since == limit.since)
        .map_or_default(|kept| kept.started)
}

/// The steps every session of the limited run `limit` has counted, over the
/// loop's own runs and the state block of the epic's description `body`, so
/// a start its session never checkpointed counts too. `starting` is the
/// session whose `start-run` asks, which may have no run yet.
///
/// # Errors
/// Names a run or record that is gone, can't be read, or says otherwise.
fn spent(
    dir: &Path,
    epic: &str,
    limit: &RunLimit,
    body: &str,
    starting: Option<u32>,
) -> Result<Vec<String>, String> {
    let mut counted = saved_count(limit, body);
    for row in ledger(dir)? {
        // A session id starts with its start time.
        if row
            .id
            .get(..16)
            .is_none_or(|start| start < limit.since.as_str())
        {
            continue;
        }
        let n = row.session;
        let runs = session_runs(dir, epic, n, &row.id)?;
        match issued(dir, n)? {
            Some(record) => {
                if let Some(gone) = record
                    .runs
                    .iter()
                    .find(|run| !runs.iter().any(|kept| kept.file_name() == run.file_name()))
                {
                    return Err(format!("session {n}'s run {} is gone", gone.display()));
                }
            }
            None if runs.is_empty() && starting != Some(n) => {
                return Err(format!("session {n} left no run and no record of one"));
            }
            None => {}
        }
        for run in runs {
            if recorded(&run)?.as_ref() != Some(limit) {
                return Err(format!(
                    "{} does not say {}",
                    run.join(RUN_TSV).display(),
                    limit.render()
                ));
            }
            // A run whose own count was unknown at its start started nothing
            // fresh: the record that made it so is read on its own.
            let path = run.join(COUNTED_FILE);
            if read_optional(&path)?.is_some_and(|text| text.starts_with(UNKNOWN)) {
                continue;
            }
            let allowance = Run { dir: run }
                .allowance()?
                .ok_or_else(|| format!("{} is no limited run's", path.display()))?;
            for name in allowance.counted {
                if !counted.contains(&name) {
                    counted.push(name);
                }
            }
        }
    }
    Ok(counted)
}

/// Write a limited run's `limit` and `counted` files at its start. A count
/// that can't be established is kept as the reason, so the run can finish
/// what is under way and start nothing fresh. The line `start-run` prints.
/// `body` is the epic's description.
///
/// # Errors
/// Names a file that can't be written.
pub fn keep(
    run: &Run,
    limit: &RunLimit,
    args: &StartRunArgs,
    body: &str,
) -> Result<String, String> {
    run.write(LIMIT_FILE, &format!("{}\n", limit.render()))?;
    let counted = args.loop_dir.as_deref().map_or_else(
        || Ok(saved_count(limit, body)),
        |dir| spent(dir, &run.epic(), limit, body, Some(args.session)),
    );
    match counted {
        Ok(counted) => {
            run.write(COUNTED_FILE, &render_list(&counted))?;
            Ok(format!(
                "limit\t{} steps, {} started",
                limit.n,
                counted.len()
            ))
        }
        Err(why) => {
            let why = unknown(&why);
            run.write(COUNTED_FILE, &format!("{why}\n"))?;
            Ok(why)
        }
    }
}

/// What a stopped loop leaves of its limit.
pub enum Left {
    Unlimited,
    Steps(usize),
    Exhausted(usize),
    Unknown(String),
}

/// What is left of the limit of the loop in `dir`, `body` the epic's
/// description.
pub fn left(dir: &Path, epic: &str, rows: &[LedgerRow], body: &str) -> Left {
    let limit = match loop_limit(dir, epic, rows) {
        Ok(None) => return Left::Unlimited,
        Ok(Some(limit)) => limit,
        Err(why) => return Left::Unknown(why),
    };
    match spent(dir, epic, &limit, body, None) {
        Ok(counted) => match limit.n.saturating_sub(counted.len()) {
            0 => Left::Exhausted(limit.n),
            left => Left::Steps(left),
        },
        Err(why) => Left::Unknown(unknown(&why)),
    }
}

/// What stands for a number no record gives, in a command that must not read
/// as an unlimited resume.
const NEW_LIMIT: &str = " --limit <a new allowance>";

impl Left {
    /// What a command to go on names after the epic.
    pub fn suffix(&self) -> String {
        match self {
            Self::Unlimited => String::new(),
            Self::Steps(left) => format!(" --limit {left}"),
            Self::Exhausted(_) | Self::Unknown(_) => NEW_LIMIT.to_owned(),
        }
    }

    /// `loop-end`'s last line of a stop: the `resume` line, with `file` (a
    /// space and the continuation, or empty), or why there is no command.
    pub fn line(&self, epic: &str, file: &str) -> String {
        let next = "only the operator can allow more, with a new `--limit`";
        let named = if file.is_empty() { " epic" } else { file };
        match self {
            Self::Unlimited | Self::Steps(_) => {
                format!("resume\t/implement-epic {epic}{file}{}", self.suffix())
            }
            Self::Exhausted(n) => {
                format!(
                    "exhausted\tthe allowance of {n} steps is exhausted: {next}\tcontinuation{named}"
                )
            }
            Self::Unknown(why) => format!(
                "unknown\t{why}: restore that record and run `loop-end` again, or {next}\tcontinuation{named}"
            ),
        }
    }
}

/// The command the loop's `resume` file keeps for `loop-end`'s `lines`: what
/// `scripts/larch.sh` tells an operator to resume a refused run with. Empty
/// when the loop named none.
pub fn kept_command(epic: &str, lines: &[String]) -> String {
    lines
        .iter()
        .find_map(|line| {
            if let Some(command) = line.strip_prefix("resume\t") {
                return Some(format!("{command}\n"));
            }
            let (_, file) = line
                .strip_prefix("exhausted\t")
                .or_else(|| line.strip_prefix("unknown\t"))?
                .rsplit_once("\tcontinuation ")?;
            let file = if file == "epic" {
                String::new()
            } else {
                format!(" {file}")
            };
            Some(format!("/implement-epic {epic}{file}{NEW_LIMIT}\n"))
        })
        .unwrap_or_default()
}
