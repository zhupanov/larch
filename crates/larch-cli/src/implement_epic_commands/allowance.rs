//! What is left of a limited run's allowance (#9781): the one reading behind
//! `next`, `step start`, `start-run`'s count and `loop-end`'s resume line.
//!
//! A run is unlimited only when every record says so. A limit or a count that
//! is missing, unreadable, malformed or contradicted makes what is left
//! unknown, which admits no fresh start and offers no unlimited resume.

use super::{
    COUNTED_FILE, LIMIT_FILE, Run, StartRunArgs,
    ledger::{RUN_TSV, ledger, session_runs},
    recording::StateLock,
    write_atomic,
};
use larch_core::implement_epic::{
    blocks, is_token,
    ledger::LedgerRow,
    limit::{LIMIT_NOTE, RunLimit, is_since, render_state_lines, state_line, uncounted_start},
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

/// The run's second record of its count: a step in it that `counted` lacks
/// was lost. A counted start writes it just after [`COUNTED_FILE`], and
/// `start-run`'s own count just before. A run of an earlier release has none.
pub const COUNTED_COPY: &str = "counted-copy";

/// The limit line, malformed or of another start, that the description held
/// when the run started and no run of its allowance had saved one yet: damage
/// or a count from before the allowance. Empty when there was none, and once
/// a checkpoint saved the allowance's own line. Written before the count, so a
/// finished count without it lost it, unless an earlier release made the run.
pub const LIMIT_BEFORE: &str = "limit-before";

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

/// The runs in session `n`'s record; none in a loop without one.
///
/// # Errors
/// Names the record when it can't be read or is malformed.
pub fn issued_runs(dir: &Path, n: u32) -> Result<Vec<PathBuf>, String> {
    Ok(issued(dir, n)?.map_or_default(|record| record.runs))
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
/// was issued, or, in a loop of an earlier release, what the run of its
/// newest session that began one recorded, unless a later session's own
/// start made the limit.
///
/// # Errors
/// Names a record that can't be read, is malformed or says otherwise.
pub fn loop_limit(dir: &Path, epic: &str, rows: &[LedgerRow]) -> Result<Option<RunLimit>, String> {
    let read = || {
        let kept = limit_file(dir)?;
        let last = rows.last().map(|row| row.loop_id.as_str());
        for row in rows
            .iter()
            .rev()
            .take_while(|row| Some(row.loop_id.as_str()) == last)
        {
            let was_issued = match issued(dir, row.session)? {
                Some(record) => record.limit,
                None => match session_runs(dir, epic, row.session, &row.id)?.pop() {
                    Some(run) => recorded(&run)?,
                    None if kept.as_ref().map(|limit| limit.since.as_str())
                        == Some(row.id.get(..16).unwrap_or_default()) =>
                    {
                        break;
                    }
                    None => continue,
                },
            };
            if kept != was_issued {
                return Err(format!(
                    "{} is {}, and session {} was issued {}",
                    dir.join(LIMIT_FILE).display(),
                    shown(kept.as_ref()),
                    row.session,
                    shown(was_issued.as_ref())
                ));
            }
            break;
        }
        Ok(kept)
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
    step_names(&path, &text)
}

/// The steps `text`, the count `path` holds, lists.
fn step_names(path: &Path, text: &str) -> Result<Vec<String>, String> {
    if text.starts_with(UNKNOWN) {
        return Err(text.trim().to_owned());
    }
    let counted = parse_list(text);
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
            for name in [COUNTED_FILE, COUNTED_COPY] {
                let counted = self.dir.join(name);
                if read_optional(&counted)?.is_some_and(|text| !text.trim().is_empty()) {
                    return Err(format!(
                        "{} is there, and {} is missing",
                        counted.display(),
                        self.dir.join(LIMIT_FILE).display()
                    ));
                }
            }
            return Ok(None);
        };
        let counted = counted_in(&self.dir)?;
        let lacks = |name: &str, whose: &str| {
            format!(
                "{} lacks {name}, which {whose}",
                self.dir.join(COUNTED_FILE).display()
            )
        };
        let copy = self.dir.join(COUNTED_COPY);
        let copied = read_optional(&copy)?
            .map(|text| step_names(&copy, &text))
            .transpose()?
            .unwrap_or_default();
        if let Some(name) = copied.iter().find(|name| !counted.contains(name)) {
            return Err(lacks(name, &format!("{COUNTED_COPY} holds")));
        }
        let epic = self.dir.join("epic.md");
        let body = read_optional(&epic)?.unwrap_or_default();
        let saved = blocks::read_state(&body, 2)?.map(|read| read.state);
        let allowance = Allowance { limit, counted };
        self.check_saved(&allowance, &body)
            .map_err(|why| format!("{}: {why}", epic.display()))?;
        if let Some(name) = uncounted_start(
            &self.table()?,
            saved.as_ref().map(|state| &state.table),
            &self.lists().started,
            &allowance.counted,
        ) {
            return Err(lacks(name, "this run started"));
        }
        Ok(Some(allowance))
    }

    /// Refuse a limit line of the description `body` that contradicts the
    /// run's `allowance`.
    ///
    /// # Errors
    /// Names the malformed or conflicting line, or the step `counted` lacks.
    pub fn check_saved(&self, allowance: &Allowance, body: &str) -> Result<(), String> {
        let kept = saved_count(&allowance.limit, body, |line| self.predates(line))?;
        kept.iter()
            .find(|name| !allowance.counted.contains(name))
            .map_or(Ok(()), |name| {
                Err(format!(
                    "{} lacks {name}, which the state block counts",
                    self.dir.join(COUNTED_FILE).display()
                ))
            })
    }

    /// Whether `line`, a limit line not of the run's allowance, was there
    /// before it, as far as this run tells. A run whose count is unfinished or
    /// unknown may have no record and rules nothing out; one of an earlier
    /// release, with no [`COUNTED_COPY`], saved its own line at its first
    /// checkpoint.
    ///
    /// # Errors
    /// Names the record that can't be read, or that a counted run lost.
    fn predates(&self, line: &str) -> Result<bool, String> {
        let path = self.dir.join(LIMIT_BEFORE);
        if let Some(before) = read_optional(&path)? {
            return Ok(before.trim_end() == line);
        }
        let counted = read_optional(&self.dir.join(COUNTED_FILE))?;
        if counted.is_some_and(|text| text.starts_with(UNKNOWN)) {
            return Ok(true);
        }
        if self.exists(COUNTED_COPY) {
            return Err(format!("{} is missing", path.display()));
        }
        Ok(!self.exists("checkpointed"))
    }

    /// Record that `body`, now the epic's description, holds the allowance's
    /// own limit line, if it does: from now on no other line predates it.
    ///
    /// # Errors
    /// Names the file that can't be written.
    pub fn note_saved(&self, body: &str) -> Result<(), String> {
        let state = blocks::read_block(body, "state").unwrap_or_default();
        match (limit_file(&self.dir), state_line(&state)) {
            (Ok(Some(limit)), Ok(Some(kept))) if kept.limit == limit => {
                self.write(LIMIT_BEFORE, "")
            }
            _ => Ok(()),
        }
    }

    /// [`Self::allowance`] for a fresh start, which a limited run admits only
    /// while it is the newest run of the loop's last session: an older one's
    /// starts may be counted already without what it starts now.
    ///
    /// # Errors
    /// As [`Self::allowance`], and names the run or session that is newer.
    pub fn startable(&self) -> Result<Option<Allowance>, String> {
        let kept = self.allowance()?;
        if kept.is_some() {
            self.check_newest().map_err(|why| unknown(&why))?;
        }
        Ok(kept)
    }

    fn check_newest(&self) -> Result<(), String> {
        let text = read_optional(&self.dir.join(RUN_TSV))?.unwrap_or_default();
        let Some(dir) = pair(&text, "loop").map(Path::new) else {
            return Ok(());
        };
        let (n, key) = self.session();
        let own = self.dir.display();
        let rows = ledger(dir)?;
        if rows.last().is_none_or(|row| row.id != key) {
            return Err(format!(
                "{own} is a run of session {n}, which is not the loop's last"
            ));
        }
        let newest = match issued(dir, n)? {
            Some(record) => record.runs.last().cloned(),
            None => session_runs(dir, &self.epic(), n, &key)?.pop(),
        };
        if newest.as_deref().and_then(Path::file_name) == self.dir.file_name() {
            Ok(())
        } else {
            let newest = newest.map_or_else(|| "none".to_owned(), |run| run.display().to_string());
            Err(format!(
                "{own} is not session {n}'s newest run, which is {newest}"
            ))
        }
    }

    /// Write a start's count, `text`, to both of its records: `counted`
    /// first, so a write cut short between them loses nothing, and the same
    /// start made again completes it.
    ///
    /// # Errors
    /// Names a file that can't be written.
    pub fn write_counted(&self, text: &str) -> Result<(), String> {
        self.write(COUNTED_FILE, text)?;
        self.write(COUNTED_COPY, text)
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

/// The malformed limit line of the state block of `body`, or its line of
/// another start than `limit`'s, as [`LIMIT_BEFORE`] keeps it.
fn other_line(limit: &RunLimit, body: &str) -> Option<String> {
    let state = blocks::read_block(body, "state").unwrap_or_default();
    match state_line(&state) {
        Err(line) => Some(line),
        Ok(kept) => kept
            .filter(|kept| kept.limit.since != limit.since)
            .map(|kept| render_state_lines(&kept).trim_end().to_owned()),
    }
}

/// The steps the state block of `body` counts against `limit`; none when it
/// has no limit line, or one that `predates` the limit.
///
/// # Errors
/// Names a malformed limit line, one of another start, and one of the same
/// start and another count.
fn saved_count(
    limit: &RunLimit,
    body: &str,
    predates: impl Fn(&str) -> Result<bool, String>,
) -> Result<Vec<String>, String> {
    if let Some(line) = other_line(limit, body)
        && predates(&line)?
    {
        return Ok(Vec::new());
    }
    let state = blocks::read_block(body, "state").unwrap_or_default();
    let kept = state_line(&state).map_err(|line| {
        format!(
            "the state block's limit line is malformed: `{}`",
            line.lines()
                .find(|line| *line != LIMIT_NOTE)
                .unwrap_or_default()
        )
    })?;
    match kept {
        Some(kept) if kept.limit == *limit => Ok(kept.started),
        Some(kept) => Err(format!(
            "the state block's limit is {}, and the run's is {}",
            kept.limit.render(),
            limit.render()
        )),
        None => Ok(Vec::new()),
    }
}

/// Every run of the limited run `limit`: those of the sessions from the one
/// whose id starts with its `<since>` on. What the ledger holds before that
/// session is older than the allowance and is not checked.
///
/// # Errors
/// Names a run or record that is gone, can't be read, or says otherwise.
fn allowance_runs(dir: &Path, epic: &str, limit: &RunLimit) -> Result<Vec<Run>, String> {
    let rows = ledger(dir)?;
    let first = rows
        .iter()
        .position(|row| row.id.get(..16) == Some(limit.since.as_str()));
    let mut found = Vec::new();
    for row in &rows[first.unwrap_or_default()..] {
        let n = row.session;
        if !row.id.get(..16).is_some_and(is_since) {
            return Err(format!(
                "session {n}'s id `{}` does not start with a start time",
                row.id
            ));
        }
        if first.is_none() {
            continue;
        }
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
            None if runs.is_empty() => {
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
            found.push(Run { dir: run });
        }
    }
    if first.is_none() {
        return Err(format!("the ledger has no session of {}", limit.render()));
    }
    Ok(found)
}

/// The steps every session of the limited run `limit` has counted, over the
/// loop's own runs and the state block of the epic's description `body`, so
/// a start its session never checkpointed counts too. `starting` is a
/// `start-run` whose run is the newest already: it waits for each older run's
/// start under way, and none is admitted there after it.
///
/// # Errors
/// As [`allowance_runs`], and names a count that can't be established.
fn spent(
    dir: &Path,
    epic: &str,
    limit: &RunLimit,
    body: &str,
    starting: bool,
) -> Result<Vec<String>, String> {
    let runs = allowance_runs(dir, epic, limit)?;
    // A line predates the allowance while none of its runs saved its own.
    let mut counted = saved_count(limit, body, |line| {
        for run in &runs {
            if !run.predates(line)? {
                return Ok(false);
            }
        }
        Ok(true)
    })?;
    for run in runs {
        // A run whose own count was unknown at its start, or that never got
        // to count, started nothing fresh: the record that made it so is read
        // on its own.
        let path = run.dir.join(COUNTED_FILE);
        if read_optional(&path)?.is_some_and(|text| text.starts_with(UNKNOWN)) {
            continue;
        }
        let _lock = starting
            .then(|| StateLock::take(&run, "start-run"))
            .transpose()?;
        let allowance = run
            .allowance()?
            .ok_or_else(|| format!("{} is no limited run's", path.display()))?;
        for name in allowance.counted {
            if !counted.contains(&name) {
                counted.push(name);
            }
        }
    }
    Ok(counted)
}

/// Write a limited run's `limit` file, and its count as unknown until
/// [`keep`] fills it, before the run is recorded: a start cut short in
/// between leaves a run that started nothing.
///
/// # Errors
/// Names a file that can't be written.
pub fn open(run: &Run, limit: &RunLimit) -> Result<(), String> {
    run.write(LIMIT_FILE, &format!("{}\n", limit.render()))?;
    run.write_counted(&format!("{UNKNOWN}: start-run did not finish its count\n"))
}

/// Write a limited run's count at its start, once the run is recorded as its
/// session's newest, so no older run starts a step the count misses. A count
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
    let counted = args.loop_dir.as_deref().map_or_else(
        || {
            let first = run.session().1.starts_with(&limit.since);
            saved_count(limit, body, |_| Ok(first))
        },
        |dir| spent(dir, &run.epic(), limit, body, true),
    );
    match counted {
        Ok(counted) => {
            let before = other_line(limit, body).unwrap_or_default();
            run.write(LIMIT_BEFORE, &before)?;
            // `counted` last: cut short before it, the run stays one that did
            // not finish its count, which the next `start-run` passes over.
            let list = render_list(&counted);
            run.write(COUNTED_COPY, &list)?;
            run.write(COUNTED_FILE, &list)?;
            Ok(format!(
                "limit\t{} steps, {} started",
                limit.n,
                counted.len()
            ))
        }
        Err(why) => {
            let why = unknown(&why);
            run.write_counted(&format!("{why}\n"))?;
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
    match spent(dir, epic, &limit, body, false) {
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
