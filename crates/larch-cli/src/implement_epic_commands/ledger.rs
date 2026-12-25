//! Protocol 2's loop ledger (#9157): which loop directory a `loop-start`
//! takes, the session's id, start time and binding, `sessions.tsv`, the
//! continuation, and `loop-end`'s reading of a hand-back.
//!
//! Protocol 1 never comes here: its loop keeps version 58's directory,
//! `sessions` file and lines (see `looping.rs`).

use super::{
    LIMIT_FILE, Run,
    allowance::{self, Left, loop_limit},
    binding::{Pace, with_forge},
    bindings::{bindings_dir, state_dir, write_binding},
    issuing::{occurrence, occurrence_asked, unpublished},
    locks::{EpicLocks, hold_blocking, unlock, write_line},
    looping::loop_dir,
    operator_answers::{hold_ledger, lift_begun, owed, reopen},
    origins::UNMATCHED,
    read_file,
    steps::check_continuation_file,
    write_atomic,
};
use larch_core::implement_epic::{
    bindings::{Binding, next_session, transcript_id},
    blocks, continuation,
    cost::{
        Amount, parse_dollars4,
        prices::{PriceTable, row_model},
    },
    evidence::Evidence,
    forge::{Comment, EpicView},
    grants::Grant,
    ledger::{
        BROKEN, LedgerRow, broke_before, ledger_running, loop_key, loop_name, next_start,
        parse_last_start, parse_ledger, render_ledger, session_id, state_name, v58_running,
    },
    limit::RunLimit,
    looping::{
        FAILED, SessionHandback, SessionVerdict, Terminal, explain_trip, no_run_line,
        parse_session_for, raise_line, restore_line, tab_question_line,
    },
    operator_answers::{
        ASKED, Answered, Occurrence, answerable, asked_rows, in_answers_md, parse_asked,
        render_asked,
    },
    panel_pins::{Cli, ReviewerProbe},
    read_optional,
    records::{gather, parse_costs, to_cents},
    settings::{ENV_PREFIX, dollars, parse_dollars, parse_protocol},
    table::{WaitingRow, one_line, parse_waiting_for},
    utc_seconds,
};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

/// The run's record of itself, written whole and last by `start-run`.
pub const RUN_TSV: &str = "run.tsv";
/// The protocol-2 ledger file.
pub const LEDGER: &str = "sessions.tsv";
/// The loop's kept tripwire limit, and a run's own (#9155).
pub const TRIPWIRE: &str = "tripwire";
/// A run's `approvals` lines of what its last restore left lifted (#9795).
pub const APPROVALS_LEFT: &str = "approvals-left";
/// The loop's record of an end that stopped it although its session's verdict
/// would go on: the session's id and why, [`CANCELLED`] or `blocked` (#9795).
pub const STOPPED: &str = "stopped";
const CANCELLED: &str = "cancelled";

fn read(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).unwrap_or_default()
}

/// A key-tab-value file's pairs; lines of another form are skipped.
#[must_use]
pub fn read_pairs(path: &Path) -> BTreeMap<String, String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

/// Render key-tab-value lines, each value on one line.
#[must_use]
pub fn render_pairs(pairs: &[(&str, String)]) -> String {
    pairs.iter().fold(String::new(), |mut text, (key, value)| {
        let _ = writeln!(text, "{key}\t{}", one_line(value));
        text
    })
}

/// Whether the run directory `run` is session `n`'s run of `epic`, whose
/// session id is `id`: its `run.tsv` names all three. Numbers restart in
/// each loop directory, so the number alone could name another root's run.
#[must_use]
pub fn run_is(run: &Path, epic: &str, n: u32, id: &str) -> bool {
    let pairs = read_pairs(&run.join(RUN_TSV));
    pairs.get("epic").map(String::as_str) == Some(epic)
        && pairs.get("session").map(String::as_str) == Some(n.to_string().as_str())
        && pairs.get("id").map(String::as_str) == Some(id)
}

/// The protocol-2 loop directory of `epic` on `host` under `scratch`.
#[must_use]
pub fn v2_loop_dir(scratch: &Path, host: &str, epic: &str) -> PathBuf {
    scratch
        .join("implement-epic")
        .join(loop_name(&loop_key(host, epic)))
}

/// Which loop a `loop-start` belongs to.
#[derive(Debug, Eq, PartialEq)]
pub enum Located {
    /// A protocol-1 loop in version 58's directory.
    One(PathBuf),
    /// A protocol-2 loop; `new_loop` when this start begins a new loop.
    Two { dir: PathBuf, new_loop: bool },
}

/// A loop directory's `protocol` pin: none without the file.
pub(super) fn pin_of(dir: &Path) -> Result<Option<u8>, String> {
    let path = dir.join("protocol");
    if !path.exists() {
        return Ok(None);
    }
    let text = read(dir, "protocol");
    parse_protocol(text.strip_suffix('\n').unwrap_or(&text))
        .map(Some)
        .ok_or_else(|| {
            format!(
                "{}: `{}` is not a protocol (1 or 2)",
                path.display(),
                text.trim_end()
            )
        })
}

pub(super) fn answered(dir: &Path) -> bool {
    !read(dir, "answers.md").trim().is_empty()
}

/// Why the end of the last of `rows` stopped the loop in `dir` although its
/// verdict would go on, `None` when it did not. A record of another session
/// says nothing of this one.
///
/// # Errors
/// Names the record when it is there and can't be read.
pub(super) fn stopped(dir: &Path, rows: &[LedgerRow]) -> Result<Option<String>, String> {
    let text = super::granting::read_ledger(&dir.join(STOPPED))?;
    Ok(text
        .trim()
        .split_once(' ')
        .filter(|(id, _)| rows.last().is_some_and(|row| row.id == *id))
        .map(|(_, why)| why.to_owned()))
}

/// Whether the loop in `dir`, whose ledger is `rows`, goes on.
fn running(dir: &Path, rows: &[LedgerRow]) -> Result<bool, String> {
    let stopped = stopped(dir, rows)?.is_some();
    Ok(ledger_running(rows, answered(dir), stopped))
}

/// Whether version 58's loop in `dir` is still running: never once its
/// `ended` file is there (#9212 rule 6), whatever its newest hand-back says.
pub(super) fn v58_dir_running(dir: &Path) -> bool {
    if dir.join(super::looping::ENDED_FILE).exists() {
        return false;
    }
    let newest = read(dir, "sessions")
        .lines()
        .filter_map(|line| line.trim().parse::<u32>().ok())
        .max();
    let handback =
        newest.and_then(|n| fs::read_to_string(dir.join(format!("session-{n}.md"))).ok());
    v58_running(
        newest,
        handback.as_deref(),
        dir.join("broken").exists(),
        answered(dir),
    )
}

/// The ledger of the loop directory `dir`, empty when it has none.
///
/// # Errors
/// Refuses a malformed `sessions.tsv`, and one that is there but can't be
/// read.
pub fn ledger(dir: &Path) -> Result<Vec<LedgerRow>, String> {
    let text = super::granting::read_ledger(&dir.join(LEDGER))?;
    parse_ledger(&text).map_err(|why| format!("{}: {why}", dir.display()))
}

/// What the command that goes on with the stopped loop in `dir` names after
/// the epic, as `loop-end`'s `resume` line did: ` <file>`, the last session's
/// continuation when the epic doesn't hold it, and ` --limit <n>`, what is
/// left of the limit, or that a new allowance is needed. Both empty while the
/// loop goes on, since it keeps both itself.
/// `body` is the epic's description, else it is read here, or taken as the
/// session's run left it when it can't be.
pub fn resume_tail(dir: &Path, epic: &str, body: Option<&str>) -> [String; 2] {
    let rows = ledger(dir).unwrap_or_default();
    let Some(last) = rows
        .last()
        .filter(|_| !running(dir, &rows).unwrap_or(false))
    else {
        return [String::new(), String::new()];
    };
    let own = handback_run(dir, last.session);
    let run = session_run(dir, own.as_deref(), epic, last.session, &last.id);
    let left_by_run = || run.as_deref().map_or_default(|run| read(run, "epic.md"));
    let body = body.map_or_else(
        || read_epic(epic).map_or_else(|_| left_by_run(), |view| view.body),
        str::to_owned,
    );
    let file = choose_continuation(dir, epic, None, &rows, &body)
        .ok()
        .filter(|file| file != "epic")
        .map_or_default(|file| format!(" {file}"));
    let left = match last.verdict.as_str() {
        "done" => String::new(),
        verdict => match allowance::left(dir, epic, &rows, &body) {
            // The end at the limit names none.
            Left::Steps(_) | Left::Exhausted(_) if verdict == "limit" => String::new(),
            left => left.suffix(),
        },
    };
    [file, left]
}

/// Find the loop of `epic`, whose forge is on `host`, under `scratch`:
/// version 58's directory while its loop still runs, else the protocol-2
/// directory, its loop going on or a new one.
///
/// # Errors
/// Refuses a malformed pin or ledger, and a protocol-2 directory of another
/// epic.
pub fn locate(scratch: &Path, host: &str, epic: &str) -> Result<Located, String> {
    let old = loop_dir(scratch, epic);
    if old.is_dir()
        && read(&old, "epic").trim() == epic
        && pin_of(&old)? != Some(2)
        && v58_dir_running(&old)
    {
        return Ok(Located::One(old));
    }
    let dir = v2_loop_dir(scratch, host, epic);
    if dir.exists() {
        let named = read(&dir, "epic").trim().to_owned();
        if !named.is_empty() && named != epic {
            return Err(format!(
                "{} is the loop directory of {named}: end that loop, or use another scratch directory",
                dir.display()
            ));
        }
        if pin_of(&dir)? == Some(2) && running(&dir, &ledger(&dir)?)? {
            return Ok(Located::Two {
                dir,
                new_loop: false,
            });
        }
    }
    Ok(Located::Two {
        dir,
        new_loop: true,
    })
}

/// Issue session start time for `epic`, whose key is `key`, under the
/// epic's write lock: `now`, or one second past the last one issued when
/// that is not earlier. The last one is kept in larch's state directory.
///
/// # Errors
/// Fails when the lock can't be had or the state file can't be written.
pub fn issue_start(
    pace: &Pace,
    locks: &EpicLocks,
    epic: &str,
    key: &str,
    now: i64,
) -> Result<i64, String> {
    let line = write_line("loop-start", epic, "-");
    hold_blocking(pace, &locks.write, &line)?;
    let issued = (|| {
        let dir = state_dir()?.join(state_name(key));
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        let path = dir.join("last-start");
        let last = parse_last_start(&fs::read_to_string(&path).unwrap_or_default());
        let next = next_start(now, last);
        write_atomic(&path, &format!("{next}\n"))?;
        Ok(next)
    })();
    unlock(&locks.write, &line);
    issued
}

/// Four hex digits from the system's random source.
pub fn suffix() -> u16 {
    let bytes = uuid::Uuid::new_v4().into_bytes();
    u16::from_be_bytes([bytes[0], bytes[1]])
}

/// The current time to the millisecond: `YYYY-MM-DDTHH:MM:SS.mmmZ`.
#[must_use]
pub fn now_millis() -> String {
    let now = jiff::Timestamp::now();
    let seconds = utc_seconds(now.as_second());
    format!(
        "{}.{:03}Z",
        seconds.trim_end_matches('Z'),
        now.as_millisecond().rem_euclid(1000)
    )
}

/// `spend`, from the trusted costs comments: the sum of each session's own
/// row's `total`, to two places, then the newest such row's averages.
#[must_use]
pub fn spend_line(comments: &[Comment]) -> String {
    let gathered = gather(comments);
    // A session whose total can't be read leaves the sum at least the rest.
    let mut total = Amount::ZERO;
    if gathered.faults.iter().any(|fault| fault.unreadable) {
        total = total.lacking();
    }
    let mut newest = None;
    for (key, named) in &gathered.sessions {
        let costs = named
            .get("costs")
            .and_then(|joined| parse_costs(&joined.text).ok());
        let row = costs.as_ref().and_then(|(costs, _)| costs.session_row(key));
        let cost = row
            .and_then(|row| Amount::parse(row.get("total")?, parse_dollars4))
            .unwrap_or(Amount::Unknown);
        total = total.plus(cost);
        newest = row.cloned().or(newest);
    }
    let Some(row) = newest else {
        return "spend\tnone".to_owned();
    };
    let cell = |name: &str| row.get(name).cloned().unwrap_or_else(|| "-".to_owned());
    format!(
        "spend\t{}\t{}\t{}",
        total.show(|cost| dollars(to_cents(u64::try_from(cost).unwrap_or(u64::MAX)))),
        cell("average_finished"),
        cell("average_started")
    )
}

/// Whether session `n`'s continuation `file` of `epic`, the session with
/// the id `id`, was never written to the epic by its own run's last
/// checkpoint: the file sits in that run,
/// the run's `epic.md` holds no continuation block with the file's text,
/// and the epic's continuation block now is the one `epic.md` holds.
#[must_use]
pub fn unwritten(run: &Path, epic: &str, n: u32, id: &str, file: &Path, body_now: &str) -> bool {
    if !run_is(run, epic, n, id) {
        return false;
    }
    let (Ok(run_real), Ok(file_real)) = (fs::canonicalize(run), fs::canonicalize(file)) else {
        return false;
    };
    if !file_real.starts_with(&run_real) {
        return false;
    }
    let text = read(Path::new(""), &file.display().to_string());
    let held = blocks::read_block(&read(run, "epic.md"), "continuation");
    held.as_deref().map(str::trim) != Some(text.trim())
        && blocks::read_block(body_now, "continuation") == held
}

/// The last session's run directory, from its hand-back, if it parses.
fn handback_run(dir: &Path, n: u32) -> Option<PathBuf> {
    let text = fs::read_to_string(dir.join(format!("session-{n}.md"))).ok()?;
    parse_session_for(&text, n, 2)
        .ok()
        .map(|handback| PathBuf::from(handback.run))
}

/// The continuation of the next session (rule 12): the file given, else the
/// last session's when it handed back `next` or an answered `blocked`, or
/// when a `blocked`, `tripwire`, `denied` or `limit` session's last
/// checkpoint never wrote it; else `epic`.
///
/// # Errors
/// Refuses a given file that can't be read or fails the continuation check.
pub fn choose_continuation(
    dir: &Path,
    epic: &str,
    given: Option<&Path>,
    rows: &[LedgerRow],
    body: &str,
) -> Result<String, String> {
    if let Some(path) = given {
        let text = read_file(path)?;
        check_given(dir, path, &text, body).map_err(|why| format!("{}: {why}", path.display()))?;
        return Ok(path.display().to_string());
    }
    let Some(last) = rows.last() else {
        return Ok("epic".to_owned());
    };
    if matches!(last.continuation.as_str(), "-" | "epic") {
        return Ok("epic".to_owned());
    }
    let file = last.continuation.clone();
    let taken = match last.verdict.as_str() {
        "next" => true,
        "blocked" if answered(dir) => true,
        "blocked" | "tripwire" | "denied" | "limit" => {
            handback_run(dir, last.session).is_some_and(|run| {
                unwritten(&run, epic, last.session, &last.id, Path::new(&file), body)
            })
        }
        _ => false,
    };
    Ok(if taken { file } else { "epic".to_owned() })
}

/// A continuation given to the loop checked as protocol 2 checks it (#9168):
/// one in a run directory beside the loop as `continuation` checks it in
/// that run, by its protocol; any other by protocol 2's form and step
/// paths, against the epic's state table.
fn check_given(dir: &Path, path: &Path, text: &str, body: &str) -> Result<(), String> {
    let root = dir
        .parent()
        .ok_or_else(|| format!("{} has no run root", dir.display()))?;
    if let Some(run) = run_holding(dir, root, path) {
        return check_continuation_file(&run, path, text).map(drop);
    }
    let mut roots = vec![root.display().to_string()];
    if let Ok(canonical) = fs::canonicalize(root) {
        roots.push(canonical.display().to_string());
    }
    let steps: Vec<String> = blocks::read_state(body, 2)?.map_or_else(Vec::new, |read| {
        read.state
            .table
            .steps
            .into_iter()
            .map(|step| step.name)
            .collect()
    });
    continuation::check(text, &roots, &steps).map(drop)
}

/// The run directory under `root`, other than the loop's `dir`, that holds
/// `file`, if any.
fn run_holding(dir: &Path, root: &Path, file: &Path) -> Option<Run> {
    Run::open(&place_holding(dir, root, file)?).ok()
}

/// The directory under `root`, other than the loop's `dir`, that holds
/// `file` at any depth, whether it is still a run directory or not.
pub(super) fn place_holding(dir: &Path, root: &Path, file: &Path) -> Option<PathBuf> {
    let root = fs::canonicalize(root).ok()?;
    let file = fs::canonicalize(file).ok()?;
    let first = file.strip_prefix(&root).ok()?.components().next()?;
    let candidate = root.join(first);
    (fs::canonicalize(dir).ok().as_ref() != Some(&candidate) && candidate.is_dir())
        .then_some(candidate)
}

/// What the panel probe says for `loop-start`: the `panel` lines of the
/// Codex and Cursor that are down, and the brief's `{{panel}}` value.
///
/// # Errors
/// At a `new_loop`, refuses when neither Codex nor Cursor can review.
pub fn admit(probes: &[ReviewerProbe], new_loop: bool) -> Result<(Vec<String>, String), String> {
    let why = |cli: Cli| {
        probes.iter().find(|probe| probe.cli == cli).map_or_else(
            || Some("not probed".to_owned()),
            |probe| probe.unavailable.clone(),
        )
    };
    let down: Vec<(Cli, String)> = [Cli::Codex, Cli::Cursor]
        .into_iter()
        .filter_map(|cli| why(cli).map(|why| (cli, why)))
        .collect();
    if new_loop && down.len() == 2 {
        return Err(format!(
            "neither Codex nor Cursor can review: codex {}; cursor {}",
            down[0].1, down[1].1
        ));
    }
    let lines = down
        .iter()
        .map(|(cli, why)| format!("panel\t{}\tunavailable\t{}", cli.as_str(), one_line(why)))
        .collect();
    let value = if down.is_empty() {
        "none".to_owned()
    } else {
        down.iter()
            .map(|(cli, why)| format!("{} unavailable: {}", cli.as_str(), one_line(why)))
            .collect::<Vec<_>>()
            .join("; ")
    };
    Ok((lines, value))
}

/// Refuse a panel the run could not pay for (#9455): a CLI that can review
/// and pins a model with no row in `table` for its billing mode, whose first
/// call would leave the session unpriced. `file` is the prices file the
/// operator named, if any.
///
/// # Errors
/// Names each such CLI, model and mode, and where to add the row.
pub fn check_priced(
    probes: &[ReviewerProbe],
    table: &PriceTable,
    file: Option<&str>,
) -> Result<(), String> {
    let missing: Vec<String> = probes
        .iter()
        .filter(|probe| probe.available())
        .flat_map(|probe| probe.models.iter().map(move |model| (probe, model)))
        .filter(|(probe, model)| table.lookup(model, probe.billing).is_err())
        .map(|(probe, model)| {
            format!(
                "{} {} ({})",
                probe.cli.as_str(),
                row_model(model),
                probe.billing.as_str()
            )
        })
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let fix = file.map_or_else(
        || {
            format!(
                "add each row to a copy of skills/implement-epic/prices.tsv and name the copy in {ENV_PREFIX}PRICES"
            )
        },
        |file| format!("add each row to {file}"),
    );
    Err(format!("no price for {}: {fix}", missing.join(", ")))
}

/// A `loop-start` line of words as a tab-separated one: the first word,
/// then the rest split at each space (`steps`, the counts).
fn tabbed(line: &str) -> String {
    line.replace(' ', "\t")
}

/// `skill <version>[ <note>]` as `skill\t<version>[\t<note>]`.
#[must_use]
pub fn skill_tabbed(line: &str) -> String {
    let rest = line.strip_prefix("skill ").unwrap_or(line);
    match rest.split_once(' ') {
        Some((version, note)) => format!("skill\t{version}\t{note}"),
        None => format!("skill\t{rest}"),
    }
}

/// Everything a protocol-2 session's start needs once its loop is located
/// and its lock is held.
pub struct SessionStart<'a> {
    pub dir: &'a Path,
    pub epic: &'a str,
    pub key: &'a str,
    pub new_loop: bool,
    pub scratch: &'a Path,
    pub body: &'a str,
    pub comments: &'a [Comment],
    pub given: Option<&'a Path>,
    pub transcript: &'a Path,
    pub template: &'a str,
    pub panel: (Vec<String>, String),
    pub skill: &'a dyn Fn(bool) -> Result<String, String>,
    /// Records the installation of the loop id it is given, before the
    /// session is in the ledger.
    pub keep: &'a dyn Fn(&str) -> Result<(), String>,
    /// Whether a signal asks the start to stop.
    pub stopped: &'a dyn Fn() -> bool,
    /// `--limit <n>`: a new limited run starts at this session (#9161).
    pub limit: Option<usize>,
}

/// The session's number, id and loop id, issued under the write lock.
struct Issued {
    session: u32,
    id: String,
    loop_id: String,
    /// The session's limited run (#9161), and the loop's `limit` and
    /// `first` files as they were.
    limit: Option<RunLimit>,
    kept: Kept,
}

fn issue(
    start: &SessionStart,
    rows: &[LedgerRow],
    pace: &Pace,
    locks: &EpicLocks,
) -> Result<Issued, String> {
    let last = rows.iter().map(|row| row.session).max().unwrap_or(0);
    let descriptions =
        super::watching::agent_descriptions(&super::watching::session_dir_of(start.transcript));
    let session = next_session(last, descriptions.iter().map(String::as_str));
    let second = issue_start(
        pace,
        locks,
        start.epic,
        start.key,
        jiff::Timestamp::now().as_second(),
    )?;
    let id = session_id(second, suffix());
    if start.new_loop {
        write_atomic(&start.dir.join("loop"), &format!("{id}\n"))?;
    }
    let loop_id = read(start.dir, "loop").trim().to_owned();
    if loop_id.is_empty() {
        return Err(format!("{} has no loop id", start.dir.display()));
    }
    let limit = match start.limit {
        Some(n) => Some(RunLimit {
            n,
            since: id.get(..16).unwrap_or_default().to_owned(),
        }),
        None if start.new_loop => None,
        None => loop_limit(start.dir, start.epic, rows).map_err(|why| {
            format!("{why}: restore that record, or start with a new `--limit <n>`")
        })?,
    };
    Ok(Issued {
        session,
        id,
        loop_id,
        limit,
        kept: Kept::read(start.dir),
    })
}

/// The id of the transcript at `path`: its `<id>.jsonl` name's `<id>`.
fn transcript_id_of(path: &Path) -> Result<String, String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(transcript_id)
        .map(str::to_owned)
        .ok_or_else(|| format!("{} is no `<id>.jsonl` transcript", path.display()))
}

/// Fill the session's brief with `values` and what `start` gives, at `path`.
fn write_brief(
    start: &SessionStart,
    path: &Path,
    mut values: Vec<(&str, String)>,
) -> Result<(), String> {
    values.extend([
        ("epic", start.epic.to_owned()),
        ("loop", start.dir.display().to_string()),
        ("scratch", start.scratch.display().to_string()),
        ("protocol", "2".to_owned()),
        ("transcript", start.transcript.display().to_string()),
        ("panel", start.panel.1.clone()),
    ]);
    let values: BTreeMap<String, String> = values
        .into_iter()
        .filter(|(key, _)| start.template.contains(&format!("{{{{{key}}}}}")))
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    let filled = larch_core::implement_epic::brief::fill(start.template, &values, &[])?;
    write_atomic(path, &filled)
}

/// Start the next protocol-2 session in `start.dir`: issue it, bind it,
/// record it, and print its lines. Everything that can be refused is read
/// before the first write; a start that fails or is stopped after that
/// removes the session's answers file, binding and brief, and the ledger's
/// new line, written last, is never left behind. Only then does `answers.md`
/// go: what it held, and each answer still owed, is in the session's file.
///
/// # Errors
/// Fails on a file error, a malformed ledger, a refused continuation, an
/// unreadable state block, a brief that does not fill, or a stop.
pub fn start_session(
    start: &SessionStart,
    pace: &Pace,
    locks: &EpicLocks,
) -> Result<Vec<String>, String> {
    let dir = start.dir;
    open_dir(start)?;
    let _lock = hold_ledger(pace, dir).map_err(|why| format!("{why}: nothing started"))?;
    let mut rows = ledger(dir)?;
    let continuation = choose_continuation(dir, start.epic, start.given, &rows, start.body)?;
    let state = blocks::read_state(start.body, 2)?.map(|read| read.state);
    let steps = state.as_ref().map_or_else(
        || "steps\tnone".to_owned(),
        |state| tabbed(&blocks::steps_line(&state.table)),
    );
    let given = delivery(dir, state.as_ref(), start.body)?;
    let spend = spend_line(start.comments);
    let transcript = start.transcript.display().to_string();
    let transcript_id = transcript_id_of(start.transcript)?;
    let skill = skill_tabbed(&(start.skill)(start.new_loop)?);
    let tripwire = kept_limit(dir);
    let issued = issue(start, &rows, pace, locks)?;
    let session = issued.session;
    let limit = issued
        .limit
        .as_ref()
        .map_or_else(|| "none".to_owned(), RunLimit::render);
    let answers = answers_file(dir, session, &given);
    let launched = now_millis();
    let handback = dir.join(format!("session-{session}.md"));
    let brief_path = dir.join(format!("session-{session}-brief.md"));
    let recorded = (|| {
        if !given.is_empty() {
            write_atomic(Path::new(&answers), &given)?;
        }
        write_binding(&Binding {
            epic: start.epic.to_owned(),
            loop_dir: dir.display().to_string(),
            session: issued.id.clone(),
            number: session,
            transcript: transcript.clone(),
            transcript_id,
            loop_id: Some(issued.loop_id.clone()),
            launched: Some(launched.clone()),
            agents: Vec::new(),
        })?;
        write_brief(
            start,
            &brief_path,
            vec![
                ("session", session.to_string()),
                ("id", issued.id.clone()),
                ("loop_id", issued.loop_id.clone()),
                ("continuation", continuation.clone()),
                ("answers", answers.clone()),
                ("handback", handback.display().to_string()),
                ("limit", limit.clone()),
                ("tripwire", tripwire.clone()),
            ],
        )?;
        if (start.stopped)() {
            return Err(
                "stopped before printing the prompt: the loop's lock is put back".to_owned(),
            );
        }
        keep_limit(dir, start, session, issued.limit.as_ref())?;
        (start.keep)(&issued.loop_id)?;
        rows.push(LedgerRow {
            session,
            id: issued.id.clone(),
            loop_id: issued.loop_id.clone(),
            launched: launched.clone(),
            continuation: continuation.clone(),
            verdict: "-".to_owned(),
            why: "-".to_owned(),
        });
        write_atomic(&dir.join(LEDGER), &render_ledger(&rows))
    })();
    if let Err(why) = recorded {
        unstart(dir, &answers, &issued, &brief_path);
        return Err(why);
    }
    // The session is issued and its file holds these. Left behind, they are
    // only given again.
    let _ = remove_file(&dir.join("answers.md"));
    // The session is issued: the last end's questions are its to settle now.
    // A file that can't be removed is no reason to refuse an issued session.
    let _ = remove_asked(dir);
    // The last end's stop is over; its session's verdict stays in the ledger.
    let _ = remove_file(&dir.join(STOPPED));
    let mut lines = vec![
        "protocol\t2".to_owned(),
        format!("loop\t{}", dir.display()),
        format!("session\t{session}"),
        format!("id\t{}", issued.id),
        format!("continuation\t{continuation}"),
        format!("answers\t{answers}"),
        steps,
        spend,
        format!("limit\t{limit}"),
        format!("tripwire\t{tripwire}"),
        skill,
    ];
    lines.extend(start.panel.0.iter().cloned());
    lines.push(format!("description\tsession {session}"));
    lines.push(format!(
        "prompt\t{}",
        larch_core::implement_epic::brief::prompt_line(&brief_path.display().to_string())
    ));
    Ok(lines)
}

/// The loop's `first` file: the number of the limited run's first session
/// (#9161).
pub const FIRST: &str = "first";

/// Keep the loop's limit for session `session` (#9161): a `--limit` writes
/// the `limit` file and makes this session the `first`; a new loop with none
/// removes the `limit` file and makes it the `first`; a loop that goes on
/// keeps both. Each session's own record of it is written first (#9781).
fn keep_limit(
    dir: &Path,
    start: &SessionStart,
    session: u32,
    limit: Option<&RunLimit>,
) -> Result<(), String> {
    allowance::issue(dir, session, limit)?;
    match (limit, start.limit.is_some() || start.new_loop) {
        (_, false) => return Ok(()),
        (Some(limit), true) => {
            write_atomic(&dir.join(LIMIT_FILE), &format!("{}\n", limit.render()))?;
        }
        (None, true) => remove_file(&dir.join(LIMIT_FILE))?,
    }
    write_atomic(&dir.join(FIRST), &format!("{session}\n"))
}

/// The loop's `limit` and `first` files as a start found them, put back when
/// it fails.
struct Kept {
    limit: Option<String>,
    first: Option<String>,
}

impl Kept {
    fn read(dir: &Path) -> Self {
        Self {
            limit: fs::read_to_string(dir.join(LIMIT_FILE)).ok(),
            first: fs::read_to_string(dir.join(FIRST)).ok(),
        }
    }

    fn put_back(&self, dir: &Path) {
        for (name, text) in [(LIMIT_FILE, &self.limit), (FIRST, &self.first)] {
            let _ = text.as_ref().map_or_else(
                || remove_file(&dir.join(name)),
                |text| write_atomic(&dir.join(name), text),
            );
        }
    }
}

/// The limit the loop keeps for its next session (#9155): its `tripwire`
/// file's dollars, or `none`.
fn kept_limit(dir: &Path) -> String {
    parse_dollars(&read(dir, TRIPWIRE))
        .filter(|cents| *cents > 0)
        .map_or_else(|| "none".to_owned(), dollars)
}

/// What the next session is told of the operator's words: `answers.md`, and
/// each answer no published settle has finished with, whoever it was given to
/// before (#9782): to a question of the epic's `state`, to one whose session
/// ended before it published it, or to one of the last end's `asked.tsv`. The
/// question entries of `answers.md` are given only so, from the ledger: one
/// that no such question owns is withheld, and says so. Empty when there is
/// nothing.
fn delivery(
    dir: &Path,
    state: Option<&blocks::DurableState>,
    body: &str,
) -> Result<String, String> {
    let answers = super::granting::read_ledger(&dir.join("answers.md"))?;
    let open = state.map_or(&[][..], |state| &state.waiting);
    let mut listed = Vec::new();
    for row in open.iter().filter(|row| answerable(row.kind)) {
        listed.push((row, occurrence(dir, None, row)?));
    }
    reopen(dir, &listed)?;
    let mut asked: Vec<Occurrence> = listed.into_iter().map(|(_, asked)| asked).collect();
    let unfinished = |step: &str| state.is_some_and(|state| state.table.unfinished(step));
    for row in unpublished(dir, None, (open, body), &unfinished)? {
        asked.push(occurrence(dir, None, &row)?);
    }
    for row in parse_asked(&super::granting::read_ledger(&dir.join(ASKED))?)? {
        // The session lists the asking found above, not this one.
        if !asked.iter().any(|own| own.reference == row.reference) {
            asked.push(occurrence_asked(dir, &row)?);
        }
    }
    let (mut given, untold) = {
        let genuine = super::granting::given_entries(dir)?;
        Evidence::<Answered>::read(dir)?.parted(&answers, &genuine)
    };
    let owed = owed(dir, &asked, "")?;
    for reference in untold {
        // A lift cut short takes no answer: the session finishes it.
        let own = asked.iter().find(|own| own.reference == reference);
        if own.map_or(Ok(false), |own| lift_begun(dir, None, own))? {
            continue;
        }
        if !in_answers_md(&owed, &reference) && !in_answers_md(&given, &reference) {
            let _ = write!(given, "#### {reference}\n\nUnmatched: {UNMATCHED}\n\n");
        }
    }
    Ok(given + &owed)
}

/// Where session `session` reads what it is `given`: a path, or `none`.
fn answers_file(dir: &Path, session: u32, given: &str) -> String {
    if given.is_empty() {
        return "none".to_owned();
    }
    let path = dir.join(format!("answers-{session}.md"));
    path.display().to_string()
}

/// Undo a start that failed or was stopped after its first write: remove
/// the session's answers file, binding and brief, and
/// put the loop's `limit` and `first` files back as they were.
fn unstart(dir: &Path, answers: &str, issued: &Issued, brief: &Path) {
    if answers != "none" {
        let _ = fs::remove_file(answers);
    }
    if let Ok(bindings) = bindings_dir() {
        let _ = fs::remove_file(bindings.join(&issued.id));
    }
    let _ = fs::remove_file(brief);
    let _ = remove_file(&allowance::issued_path(dir, issued.session));
    issued.kept.put_back(dir);
}

/// Make the loop directory, with its `epic` and `protocol` files once.
fn open_dir(start: &SessionStart) -> Result<(), String> {
    let dir = start.dir;
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    if !dir.join("epic").exists() {
        write_atomic(&dir.join("epic"), &format!("{}\n", start.epic))?;
    }
    if !dir.join("protocol").exists() {
        write_atomic(&dir.join("protocol"), "2\n")?;
    }
    Ok(())
}

/// Refuse a hand-back whose run is another session's or another epic's (#9777).
fn own_run(run: &Path, epic: &str, n: u32, id: &str) -> Result<(), String> {
    if run_is(run, epic, n, id) {
        Ok(())
    } else {
        Err(format!("run {} is not session {n}'s", run.display()))
    }
}

/// Refuse a `done` whose run `finish` did not complete (#9777): the summary is
/// the run's own file, and no step or waiting row of the run is open. What
/// only the forge shows is [`check_closed`]'s.
pub(super) fn check_finished(run: &Path, summary: &Path) -> Result<(), String> {
    let own = run.join("summary.md");
    let linked = fs::symlink_metadata(&own).is_ok_and(|meta| meta.file_type().is_symlink());
    if linked || fs::canonicalize(summary).ok() != fs::canonicalize(&own).ok() {
        return Err(format!("done, but the summary is not {}", own.display()));
    }
    let of = Run {
        dir: run.to_path_buf(),
    };
    let open = !of.exists("state.tsv")
        || of
            .table()?
            .steps
            .iter()
            .any(|step| !step.state.is_finished())
        || !of.waiting()?.is_empty();
    if open {
        return Err(unfinished(run));
    }
    Ok(())
}

fn unfinished(run: &Path) -> String {
    format!("done, but `finish` did not complete run {}", run.display())
}

/// Refuse a `done` of `run` whose summary is not what `finish` writes of the
/// epic `view`, or whose epic is open: `finish` closes the epic before it
/// writes the summary, in every earlier version too (#9777).
pub(super) fn check_closed(run: &Path, view: &EpicView) -> Result<(), String> {
    let summary = read(run, "summary.md");
    if view.open || !larch_core::implement_epic::blocks::is_done_summary(&summary, &view.url) {
        return Err(unfinished(run));
    }
    Ok(())
}

/// The hand-back's files checked (rule 14): a continuation that is there
/// and passes the check; a `done` run with `run.tsv` and a non-empty
/// summary.
fn check_files(handback: &SessionHandback, epic: &str, n: u32, id: &str) -> Result<(), String> {
    if handback.verdict == SessionVerdict::Done {
        let summary = handback.summary.clone().unwrap_or_default();
        if read(Path::new(""), &summary).trim().is_empty() {
            return Err(format!("done, with no summary file: summary: {summary}"));
        }
        let run = Path::new(&handback.run);
        if !run.join(RUN_TSV).is_file() {
            return Err(format!("done, but run {} has no run.tsv", run.display()));
        }
        own_run(run, epic, n, id)?;
        return check_finished(run, Path::new(&summary));
    }
    let file = handback.continuation.clone().unwrap_or_default();
    let path = Path::new(&file);
    if !path.is_file() {
        return Err(format!("session {n} handed back no {file}"));
    }
    let run = Run {
        dir: PathBuf::from(&handback.run),
    };
    own_run(&run.dir, epic, n, id)?;
    check_continuation_file(&run, path, &read_file(path)?)
        .map(drop)
        .map_err(|why| format!("{file}: {why}"))
}

/// The lines of a broken hand-back: a second one in a row stops the loop with
/// its `resume` line, or why there is none.
fn broken_lines(why: &str, resume: Option<String>) -> Vec<String> {
    resume.map_or_else(
        || vec![format!("start\tbroken\t{why}")],
        |resume| vec![format!("stop\tbroken\t{why}"), resume],
    )
}

/// Reads an epic from its forge.
pub(super) type EpicNow<'a> = &'a dyn Fn(&str) -> Result<EpicView, String>;

/// A hand-back as read, a `done` refused as [`check_closed`] does.
///
/// # Errors
/// An epic that can't be read, which proves nothing: the end is run again.
fn done_closed(
    read: Result<SessionHandback, String>,
    epic: &str,
    epic_now: EpicNow<'_>,
) -> Result<Result<SessionHandback, String>, String> {
    Ok(match read {
        Ok(handback) if handback.verdict == SessionVerdict::Done => {
            check_closed(Path::new(&handback.run), &epic_now(epic)?).map(|()| handback)
        }
        read => read,
    })
}

/// `done`, the summary as `finish` wrote it, a blank line, then the epic's
/// cost table or why there is none (#9156).
fn done_output(handback: &SessionHandback) -> Vec<String> {
    let mut lines = vec!["done".to_owned()];
    let summary = read(Path::new(""), handback.summary.as_deref().unwrap_or(""));
    lines.extend(summary.lines().map(str::to_owned));
    lines.push(String::new());
    lines.extend(super::cost_table::done_lines(&handback.run));
    lines
}

/// Read session `n`'s hand-back in `dir`: version 58's key check, then its
/// files; a `limit` needs a loop that is `limited` (#9161).
fn read_handback(
    dir: &Path,
    epic: &str,
    n: u32,
    id: &str,
    limited: bool,
) -> Result<SessionHandback, String> {
    let path = dir.join(format!("session-{n}.md"));
    let text = fs::read_to_string(&path).unwrap_or_default();
    if text.trim().is_empty() {
        return Err(format!("session {n} handed back no {}", path.display()));
    }
    let handback = parse_session_for(&text, n, 2).map_err(|why| {
        let named = why
            .strip_prefix("the hand-back is for session `")
            .and_then(|rest| rest.split_once("`, not "))
            .map(|(named, _)| named.to_owned());
        if why == "done needs a summary" {
            "done, with no summary file: summary: none".to_owned()
        } else if let Some(named) = named {
            format!("{} says session {named}, not {n}", path.display())
        } else {
            why
        }
    })?;
    check_files(&handback, epic, n, id)?;
    if handback.verdict == SessionVerdict::Limit && !limited {
        return Err("verdict limit, and the run has no limit".to_owned());
    }
    Ok(handback)
}

/// Keep session `n`'s question rows for the operator's answers (#9159):
/// write them to `asked.tsv` and carry each open answer recorded
/// mid-session, and each a settle cut short must finish with, into
/// `answers.md`. The rows kept.
fn keep_questions(
    dir: &Path,
    own: Option<&Path>,
    epic: &str,
    n: u32,
    id: &str,
) -> Result<Vec<WaitingRow>, String> {
    let run = session_run(dir, own, epic, n, id);
    let asked = questions(run.as_deref());
    if let (Some(run), false) = (&run, asked.is_empty()) {
        let mut kept = asked_rows(&asked, &run.display().to_string());
        let mut occurrences = Vec::new();
        for (row, kept) in asked.iter().zip(&mut kept) {
            let occurrence = occurrence(dir, Some(run), row)?;
            occurrence.origin().clone_into(&mut kept.run);
            occurrences.push(occurrence);
        }
        let answers = super::granting::read_ledger(&dir.join("answers.md"))?;
        // Read before the first write, so that a fault leaves none.
        let carried = owed(dir, &occurrences, &answers)?;
        write_atomic(&dir.join(ASKED), &render_asked(&kept))?;
        if !carried.is_empty() {
            write_atomic(&dir.join("answers.md"), &format!("{answers}{carried}"))?;
        }
    }
    Ok(asked)
}

/// Session `n`'s run, whose questions `loop-end` keeps and `loop-answer`
/// answers: `own`, the hand-back's run, when its `run.tsv` names `epic`,
/// session `n` and its id `id`, else the newest run directory beside the
/// loop's that does. Never another session's run.
pub fn session_run(
    dir: &Path,
    own: Option<&Path>,
    epic: &str,
    n: u32,
    id: &str,
) -> Option<PathBuf> {
    if let Some(own) = own.filter(|own| run_is(own, epic, n, id)) {
        return Some(own.to_path_buf());
    }
    session_runs(dir, epic, n, id).ok()?.pop()
}

/// Every directory of the run root that holds the loop directory `dir`,
/// `dir` among them, in no order.
///
/// # Errors
/// Names a run root that can't be read.
pub(super) fn run_root_dirs(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let beside = dir
        .parent()
        .ok_or_else(|| format!("{} has no run root", dir.display()))?;
    let unread = |error: std::io::Error| format!("{}: {error}", beside.display());
    let mut found = Vec::new();
    for entry in fs::read_dir(beside).map_err(unread)? {
        let path = entry.map_err(unread)?.path();
        if path.is_dir() {
            found.push(path);
        }
    }
    Ok(found)
}

/// Every run directory beside the loop's that is session `n`'s, oldest first:
/// a `start-run` run again makes a further one.
///
/// # Errors
/// Names a run root that can't be read.
pub fn session_runs(dir: &Path, epic: &str, n: u32, id: &str) -> Result<Vec<PathBuf>, String> {
    let mut runs = Vec::new();
    for path in run_root_dirs(dir)? {
        if run_is(&path, epic, n, id) {
            let started = read_pairs(&path.join(RUN_TSV)).remove("started");
            runs.push((started.unwrap_or_default(), path));
        }
    }
    runs.sort();
    Ok(runs.into_iter().map(|(_, path)| path).collect())
}

/// The rows of `run`'s waiting list the operator answers: its question
/// rows and its person rows (#9408).
pub fn questions(run: Option<&Path>) -> Vec<WaitingRow> {
    run.map_or_default(|run| {
        let protocol = parse_protocol(&read(run, "protocol")).unwrap_or(1);
        parse_waiting_for(&read(run, "waiting.tsv"), protocol)
            .unwrap_or_default()
            .into_iter()
            .filter(|row| answerable(row.kind))
            .collect()
    })
}

/// `loop-end` under protocol 2: read the last session's hand-back, record
/// its verdict in the ledger, and print the loop's next move. It first
/// reads the loop's `grants.tsv` (#9203), then removes the last end's
/// `asked.tsv`. Before it writes `asked.tsv` or `answers.md` it reads
/// `answers.md`, `answered.tsv` and, for a stop that names a continuation,
/// the epic's description. At every end but `done` it keeps the session's
/// question rows in `asked.tsv` for the operator's answers (#9159), and
/// only `ask` prints them. A stop of a limited run whose limit is used up or
/// can't be established has an `exhausted` or `unknown` line for its
/// `resume` line (#9781). It adds to `answers.md` each open answer
/// recorded mid-session to a question it keeps, all under the loop's
/// ledger lock.
/// `epic_now` reads the epic, needed only to test whether a stopped session's
/// continuation reached its description, and whether a `done` session closed
/// it. After the first line of every end but `start`, [`Ended::tell`] says
/// what stopped the session, its commands under the plugin `root`; a `done`
/// end removes the loop's kept limit. With `cancel`, the operator's
/// cancellation, an end that would go on or ask, or that has no valid
/// hand-back, is `stop cancelled`; any other stands, and an end run again
/// after a cancellation is cancelled too (#9795). Also how the end closes the
/// invocation, if it does.
///
/// # Errors
/// Fails on a ledger lock that can't be taken, a malformed or empty
/// ledger, a `grants.tsv` that is there but can't be read or is malformed,
/// an `answers.md` or `answered.tsv` the same, an epic
/// description that can't be read, or a file error. The lock, ledger and
/// `grants.tsv` refusals come before any write; the other read refusals
/// come after the last end's `asked.tsv` is removed and before any other
/// write.
pub fn conclude(
    dir: &Path,
    epic_now: EpicNow<'_>,
    pace: &Pace,
    root: Option<&str>,
    cancel: bool,
) -> Result<(Vec<String>, Option<Terminal>), String> {
    let epic = read(dir, "epic").trim().to_owned();
    let _lock = hold_ledger(pace, dir).map_err(|why| format!("{why}: nothing ended"))?;
    let mut rows = ledger(dir)?;
    let at = rows
        .len()
        .checked_sub(1)
        .ok_or_else(|| format!("{}: no session to end", dir.join(LEDGER).display()))?;
    let n = rows[at].session;
    let id = rows[at].id.clone();
    let previous_broken = broke_before(&rows, at);
    let limited = loop_limit(dir, &epic, &rows);
    let grants = Evidence::<Grant>::read(dir)?;
    let cancel = cancel || stopped(dir, &rows)?.as_deref() == Some(CANCELLED);
    remove_asked(dir)?;
    let keep = |own: Option<&Path>| keep_questions(dir, own, &epic, n, &id);
    let left = || match limited {
        Ok(None) => Ok(Left::Unlimited),
        _ => epic_now(&epic).map(|now| allowance::left(dir, &epic, &rows, &now.body)),
    };
    // Read before the first write, as every refusal is.
    let cancelled = cancel
        .then(|| left().map(|left| left.line(&epic, "")))
        .transpose()?;
    let read = done_closed(
        read_handback(dir, &epic, n, &id, !matches!(limited, Ok(None))),
        &epic,
        epic_now,
    )?;
    let own = read.as_ref().ok().map(|back| PathBuf::from(&back.run));
    let (mut lines, verdict, why, continuation) = match read {
        Err(why) => {
            let resume = previous_broken
                .then(|| left().map(|left| left.line(&epic, "")))
                .transpose()?;
            keep(None)?;
            let why = one_line(&why);
            let lines = broken_lines(&why, resume);
            (lines, BROKEN.to_owned(), why, None)
        }
        Ok(handback) => {
            let why = one_line(&handback.why);
            let file = handback.continuation.clone();
            let run = Path::new(&handback.run);
            // A stop before the limit names what is left of it; the end at
            // the limit names none. Built before `keep` writes, so an epic
            // that can't be read refuses the end with nothing written.
            let resume_line = |left: Left| -> Result<String, String> {
                let named = match &file {
                    Some(file) => {
                        unwritten(run, &epic, n, &id, Path::new(file), &epic_now(&epic)?.body)
                            .then(|| format!(" {file}"))
                    }
                    None => None,
                };
                Ok(left.line(&epic, &named.unwrap_or_default()))
            };
            let limit = |known: bool, resumed: String| {
                let table = || limit_table(dir, &rows, &handback.run);
                limit_end(known, &limited, &why, resumed, table)
            };
            let keep = || keep(Some(run));
            let lines = verdict_lines(dir, &handback, cancel, keep, left, resume_line, limit)?;
            (lines, handback.verdict.as_str().to_owned(), why, file)
        }
    };
    let mut stop = None;
    if let Some(resume) = cancelled
        && (goes_on(&lines) || verdict == BROKEN)
    {
        stop = Some(CANCELLED);
        // A valid hand-back's own last line names its continuation.
        let resume = lines.pop().filter(|_| verdict != BROKEN).unwrap_or(resume);
        lines = vec![
            "stop\tcancelled\tthe operator cancelled the invocation".to_owned(),
            resume,
        ];
    }
    let ended = Ended {
        dir,
        epic: &epic,
        rows: &rows,
        run: session_run(dir, own.as_deref(), &epic, n, &id),
        verdict: &verdict,
        why: &why,
        root,
    };
    let (waits, held) = ended.tell(&mut lines);
    let ended = ended.run;
    if held {
        stop = Some(SessionVerdict::Blocked.as_str());
    }
    // The loop's end with no next session ends its standing grants (#9203).
    if !goes_on(&lines) {
        super::granting::end_at_loop_end(&grants, &verdict)?;
    }
    rows[at].verdict = verdict;
    rows[at].why = why;
    if let Some(file) = continuation {
        rows[at].continuation = file;
    }
    keep_stop(dir, &rows[at], ended.as_deref(), stop)?;
    write_atomic(&dir.join(LEDGER), &render_ledger(&rows))?;
    let terminal = Terminal::of(&lines, waits);
    Ok((lines, terminal))
}

/// Keep why the end of the session `row` stopped a loop that would go on, if
/// it did. A `blocked` end stopped so asked none of the questions of `run`,
/// which are held back for the resumed loop.
fn keep_stop(
    dir: &Path,
    row: &LedgerRow,
    run: Option<&Path>,
    stop: Option<&str>,
) -> Result<(), String> {
    let Some(why) = stop else {
        return remove_file(&dir.join(STOPPED));
    };
    if let (Some(run), true) = (run, row.verdict == SessionVerdict::Blocked.as_str()) {
        super::issuing::hold_back(dir, run)?;
    }
    write_atomic(&dir.join(STOPPED), &format!("{} {why}\n", row.id))
}

/// The lines of a valid hand-back's end by its verdict: `keep` keeps the
/// session's questions, `left` reads what is left of the limit,
/// `resume_line` names it with the continuation, and `limit` ends a run at
/// its limit. With `cancel`, a `next` has its `resume` line last too.
fn verdict_lines(
    dir: &Path,
    handback: &SessionHandback,
    cancel: bool,
    keep: impl Fn() -> Result<Vec<WaitingRow>, String>,
    left: impl Fn() -> Result<Left, String>,
    resume_line: impl Fn(Left) -> Result<String, String>,
    limit: impl Fn(bool, String) -> Vec<String>,
) -> Result<Vec<String>, String> {
    let why = one_line(&handback.why);
    let mut lines = Vec::new();
    match handback.verdict {
        SessionVerdict::Next => {
            let resumed = cancel.then(|| resume_line(left()?)).transpose()?;
            keep()?;
            lines.push(format!(
                "start\t{}",
                handback.continuation.clone().unwrap_or_default()
            ));
            lines.extend(resumed);
        }
        SessionVerdict::Done => {
            remove_file(&dir.join(TRIPWIRE))?;
            lines.extend(done_output(handback));
        }
        SessionVerdict::Blocked => {
            let resumed = resume_line(left()?)?;
            let asked = keep()?;
            if asked.is_empty() {
                lines.push(format!("stop\tblocked\t{why}"));
            } else {
                lines.push(format!("ask\tblocked\t{why}"));
                lines.extend(asked.iter().map(tab_question_line));
            }
            lines.push(resumed);
        }
        SessionVerdict::Limit => {
            // The limit ended the run only when the count shows it.
            let left = left()?;
            let known = !matches!(left, Left::Unknown(_));
            let resumed = resume_line(if known { Left::Unlimited } else { left })?;
            keep()?;
            lines.extend(limit(known, resumed));
        }
        verdict => {
            let resumed = resume_line(left()?)?;
            keep()?;
            lines.push(format!("stop\t{}\t{why}", verdict.as_str()));
            lines.push(resumed);
        }
    }
    Ok(lines)
}

/// Whether `loop-end`'s `lines` go on to a next session: they start with
/// `start` or `ask`.
fn goes_on(lines: &[String]) -> bool {
    lines
        .first()
        .and_then(|line| line.split(['\t', ' ']).next())
        .is_some_and(|word| word == "start" || word == "ask")
}

/// The lines of a `limit` hand-back's end, with the run's cost `table`: a
/// stop and no table unless what is left of the `limit` is `known`.
fn limit_end(
    known: bool,
    limit: &Result<Option<RunLimit>, String>,
    why: &str,
    resumed: String,
    table: impl FnOnce() -> Vec<String>,
) -> Vec<String> {
    let (true, Ok(limit)) = (known, limit) else {
        return vec![format!("stop\tlimit\t{why}"), resumed];
    };
    let n = limit.as_ref().map_or(0, |limit| limit.n);
    let mut lines = vec![format!("limit\t{n}\t{why}"), resumed];
    lines.extend(table());
    lines
}

/// The per-step cost table at a `limit` end (#9161): the sessions from the
/// loop's first session of this limit, or the line saying why there is none.
fn limit_table(dir: &Path, rows: &[LedgerRow], run: &str) -> Vec<String> {
    let first = read(dir, FIRST).trim().parse::<u32>().ok();
    first
        .and_then(|first| rows.iter().find(|row| row.session == first))
        .map_or_else(
            || {
                vec![larch_core::implement_epic::cost_table::none_line(
                    "the loop keeps no first session of this limit",
                )]
            },
            |row| super::cost_table::limit_lines(run, &row.id),
        )
}

/// A session's end, for what its own records say stopped it (#9795).
struct Ended<'a> {
    dir: &'a Path,
    epic: &'a str,
    /// The ledger, the session's row last.
    rows: &'a [LedgerRow],
    /// The hand-back's run, else the session's newest.
    run: Option<PathBuf>,
    verdict: &'a str,
    why: &'a str,
    /// The plugin root of the commands it names.
    root: Option<&'a str>,
}

impl Ended<'_> {
    /// Put what stopped the session after the first of `lines`, none at a
    /// `start`: first the approvals its last restore left lifted and the
    /// `restore` command, which a `done` end tells alone, then [`Self::trip`].
    /// While approvals are left lifted no question is asked: an `ask` is a
    /// `stop blocked`, its questions kept for the resumed loop. Whether a
    /// `blocked` end waits for a person and no failure caused it, and whether
    /// its questions were held back so.
    fn tell(&self, lines: &mut Vec<String>) -> (bool, bool) {
        if lines[0].starts_with("start") {
            return (false, false);
        }
        let run = self.run.as_deref();
        let mut said = approvals_left(run, self.why);
        let outstanding = !said.is_empty();
        if outstanding {
            said.push(restore_line(self.root));
        }
        let held = outstanding && lines[0].starts_with("ask");
        if held {
            lines[0] = format!("stop\tblocked\t{}", self.why);
            lines.retain(|line| !line.starts_with("question\t"));
        }
        if !lines[0].starts_with("done") {
            said.extend(self.trip(outstanding));
        }
        let open = |run: &Path| {
            let run = Run {
                dir: run.to_path_buf(),
            };
            run.waiting().is_ok_and(|rows| !rows.is_empty())
        };
        let waits = said.is_empty() && !self.why.starts_with(FAILED) && run.is_some_and(open);
        lines.splice(1..1, said);
        (waits, held)
    }

    /// The trip, when the session kept one or its verdict is `tripwire`,
    /// with a `raise` command where a limit can help. A session that an
    /// `outstanding` restore stopped again names the trip of the earlier
    /// session it stopped.
    fn trip(&self, outstanding: bool) -> Vec<String> {
        let trips = |run: &Path| run.join("tripped").exists();
        let tripwire = SessionVerdict::Tripwire.as_str();
        let run = self.run.as_deref();
        if self.verdict == tripwire || run.is_some_and(trips) {
            let session = self.rows.last().map_or(0, |row| row.session);
            return trip_lines(run, session, self.root);
        }
        if !outstanding {
            return Vec::new();
        }
        for row in self.rows.iter().rev().skip(1) {
            let own = handback_run(self.dir, row.session);
            let run = session_run(self.dir, own.as_deref(), self.epic, row.session, &row.id);
            if approvals_left(run.as_deref(), &row.why).is_empty() {
                break;
            }
            if row.verdict == tripwire || run.as_deref().is_some_and(trips) {
                return trip_lines(run.as_deref(), row.session, self.root);
            }
        }
        Vec::new()
    }
}

/// The `approvals` lines of what `run`'s last restore left lifted. A run
/// whose file is empty or not there, as an earlier release's or one it could
/// not write, has what its hand-back's `why` quotes.
fn approvals_left(run: Option<&Path>, why: &str) -> Vec<String> {
    let kept = run.map(|run| fs::read_to_string(run.join(APPROVALS_LEFT)));
    match kept {
        Some(Ok(text)) if !text.trim().is_empty() => text.lines().map(str::to_owned).collect(),
        Some(Err(error)) if error.kind() != std::io::ErrorKind::NotFound => {
            vec![format!("approvals\tunread {APPROVALS_LEFT}: {error}")]
        }
        _ => ["approvals left ", "approvals failed "]
            .iter()
            .find_map(|said| why.find(said))
            .map(|at| why[at..].replacen(' ', "\t", 1))
            .into_iter()
            .collect(),
    }
}

/// A trip's `tripped` and `explained` lines from the session's run and, when
/// a higher limit may help, its `raise` line.
fn trip_lines(run: Option<&Path>, n: u32, root: Option<&str>) -> Vec<String> {
    let Some(run) = run else {
        return vec![no_run_line(n)];
    };
    let kept = read_optional(&run.join("tripped"))
        .map_err(|why| format!("the kept trip can't be read: {why}"));
    let kept = kept.as_ref().map(Option::as_deref).map_err(String::as_str);
    let mut explained = explain_trip(kept, &read(run, "trip-lines"));
    if explained.raise {
        let raise = raise_line(root, &run.display().to_string());
        explained.lines.push(raise);
    }
    explained.lines
}

/// Remove the last end's `asked.tsv`, answered or not.
///
/// # Errors
/// Names the file when it is there and can't be removed.
pub fn remove_asked(dir: &Path) -> Result<(), String> {
    remove_file(&dir.join(ASKED))
}

/// Remove `path` when it is there.
///
/// # Errors
/// Names the file when it is there and can't be removed.
pub(super) fn remove_file(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {error}", path.display()))
        }
        _ => Ok(()),
    }
}

/// `loop-end`'s reader of the epic's description.
///
/// # Errors
/// Fails with the forge's error.
pub fn read_epic(epic: &str) -> Result<EpicView, String> {
    with_forge(epic, async |forge, _| {
        forge
            .read_epic(epic)
            .await
            .map_err(|error| error.to_string())
    })
}
