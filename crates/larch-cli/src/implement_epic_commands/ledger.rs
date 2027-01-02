//! Protocol 2's loop ledger (#9157): which loop directory a `loop-start`
//! takes, the session's id, start time and binding, `sessions.tsv`, the
//! continuation, and `loop-end`'s reading of a hand-back.
//!

use super::{
    LIMIT_FILE, Run,
    allowance::{self, Left, loop_limit},
    binding::{Pace, with_forge},
    bindings::{bindings_dir, state_dir, write_binding},
    brief_place, check_pin, check_run_of,
    deciding_alone::is_operators,
    issuing::{occurrence, occurrence_asked, unpublished},
    locks::{EpicLocks, hold_blocking, unlock, write_line},
    operator_answers::{hold_ledger, lift_begun, owed, reopen},
    origins::UNMATCHED,
    read_file, read_unchanged, real_path,
    steps::check_continuation_file,
    write_atomic,
};
use larch_core::implement_epic::{
    bindings::{Binding, next_session, transcript_id},
    blocks, brief, continuation,
    cost::{
        Amount, parse_dollars4,
        prices::{PriceTable, row_model},
    },
    cost_table::{Charged, by_step},
    evidence::Evidence,
    forge::{Comment, EpicView, Moved},
    grants::Grant,
    ledger::{
        BROKEN, LedgerRow, broke_before, ledger_running, loop_key, loop_name, next_start,
        parse_last_start, parse_ledger, render_ledger, session_id, state_name,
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
    parse_utc, protocol, read_optional,
    records::{gather, parse_costs, to_cents},
    settings::{ENV_PREFIX, dollars, parse_dollars},
    table::{StateTable, Step, StepState, WaitingRow, one_line, parse_waiting_for, render_waiting},
    utc_seconds,
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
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
/// would go on: the session's id and why, [`CANCELLED`] or `blocked` (#9795), or
/// [`MOVED`] (#10130).
pub const STOPPED: &str = "stopped";
const CANCELLED: &str = "cancelled";
/// The run's record of the operator's cancellation (#10628), which the ledger loses
/// sight of once the next session is in it.
/// In the loop's directory it has the ids of the cancelled sessions.
const CANCELLED_RUN: &str = "cancelled";
/// Why a cancelled session's work stops.
pub(super) const CANCELLATION: &str = "the operator cancelled the invocation";
/// What a refused end of a cancelled session says after why.
const UNENDED: &str =
    "the session is cancelled, but its end isn't recorded: run loop-end --cancel again";
const MOVED: &str = "moved";

fn read(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).unwrap_or_default()
}

/// A key-tab-value file's pairs; lines of another form are skipped.
#[must_use]
pub fn read_pairs(path: &Path) -> BTreeMap<String, String> {
    pairs_of(&read_unchanged(path).unwrap_or_default())
}

pub(super) fn pairs_of(text: &str) -> BTreeMap<String, String> {
    text.lines()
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

/// Whether the run directory `run` is session `n`'s, as [`run_is`] tells it.
///
/// # Errors
/// Names a `run.tsv` that can't be read, but for one that is not there, in a
/// directory that `start-run` named for the session `id`: it may be its run
/// (#10076).
fn may_be_run(run: &Path, epic: &str, n: u32, id: &str) -> Result<bool, String> {
    refuse_unread(run, [id])?;
    Ok(run_is(run, epic, n, id))
}

/// Refuse a run directory whose `run.tsv` can't be read, but for one that is
/// not there, when `start-run` named it for one of the sessions `ids`.
///
/// # Errors
/// Names that file.
pub(super) fn refuse_unread<'a>(
    run: &Path,
    ids: impl IntoIterator<Item = &'a str>,
) -> Result<(), String> {
    let file = run.join(RUN_TSV);
    let name = run.file_name().unwrap_or_default().to_string_lossy();
    match fs::read_to_string(&file) {
        Err(error)
            if error.kind() != std::io::ErrorKind::NotFound
                && ids.into_iter().any(|id| name.contains(&format!("-{id}"))) =>
        {
            Err(format!("{}: {error}", file.display()))
        }
        _ => Ok(()),
    }
}

pub(super) use larch_core::implement_epic::table::run_slug;

/// The protocol-2 loop directory of `epic` on `host` under `scratch`.
#[must_use]
pub fn v2_loop_dir(scratch: &Path, host: &str, epic: &str) -> PathBuf {
    scratch
        .join("implement-epic")
        .join(loop_name(&loop_key(host, epic)))
}

/// The loop a `loop-start` belongs to: its directory, and whether this start
/// begins a new loop there.
#[derive(Debug, Eq, PartialEq)]
pub struct Located {
    pub dir: PathBuf,
    pub new_loop: bool,
    /// The protocol its `protocol` file pins, once a session began.
    pub pinned: Option<u8>,
}

fn answered(dir: &Path) -> bool {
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
    // A run that can't be read left no body: the file is then named, and what
    // is left is told by `allowance::left`, which reads the runs itself.
    let left_by_run = || {
        session_run(dir, own.as_deref(), epic, last.session, &last.id)
            .ok()
            .flatten()
            .map_or_default(|run| read(&run, "epic.md"))
    };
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

/// The protocol of the loop directory `dir`; `None` before its first session,
/// which pins it.
///
/// # Errors
/// As [`check_pin`], for one that had.
pub(super) fn check_begun(dir: &Path) -> Result<Option<u8>, String> {
    let begun = dir.join("protocol").exists() || dir.join(LEDGER).exists();
    begun.then(|| check_pin(dir)).transpose()
}

/// Find the loop of `epic`, whose forge is on `host`, under `scratch`: the
/// protocol-2 directory, its loop going on or a new one.
///
/// # Errors
/// Refuses a loop as [`check_begun`], a malformed ledger, and a directory of
/// another epic. Nothing is changed.
pub fn locate(scratch: &Path, host: &str, epic: &str) -> Result<Located, String> {
    let dir = v2_loop_dir(scratch, host, epic);
    let mut new_loop = true;
    let mut pinned = None;
    if dir.exists() {
        super::relocating::settled(&dir)?;
        let named = read(&dir, "epic").trim().to_owned();
        if !named.is_empty() && named != epic {
            return Err(format!(
                "{} is the loop directory of {named}: end that loop, or use another scratch directory",
                dir.display()
            ));
        }
        if let Some(protocol) = check_begun(&dir)? {
            new_loop = !running(&dir, &ledger(&dir)?)?;
            pinned = Some(protocol);
        }
    }
    Ok(Located {
        dir,
        new_loop,
        pinned,
    })
}

/// Issue session start time for `epic`, whose key is `key`, under the
/// epic's write lock: `now`, or one second past the last one issued when
/// that is not earlier. The last one is kept in larch's state directory.
///
/// # Errors
/// Fails when the lock can't be had, or the state file can't be read, is
/// malformed or can't be written: a start before the last one would make this
/// session the older one.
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
        let last = read_optional(&path)?
            .map(|text| {
                parse_last_start(&text)
                    .ok_or_else(|| format!("{}: it holds no start second", path.display()))
            })
            .transpose()?;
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
/// row's `total`, to two places, then what a finished and a started step of
/// `table` cost on average in those same sessions: `-` where that can't be known. `open`
/// are the keys of the sessions whose last costs are not on record, and none under a
/// protocol that keeps none. With one of them, or a session whose total isn't known, the
/// line says from which session on it is incomplete (#10696).
#[must_use]
pub fn spend_line(
    comments: &[Comment],
    table: Option<&StateTable>,
    open: Option<&[String]>,
) -> String {
    let gathered = gather(comments);
    // A session whose total can't be read leaves the sum at least the rest.
    let mut total = Amount::ZERO;
    if gathered.faults.iter().any(|fault| fault.unreadable) {
        total = total.lacking();
    }
    let mut since = open.and_then(|open| open.iter().min()).cloned();
    if since.is_some() {
        total = total.lacking();
    }
    let mut is_any = false;
    let mut sessions = Vec::new();
    let mut short = BTreeSet::new();
    for (key, named) in &gathered.sessions {
        let costs = named
            .get("costs")
            .and_then(|joined| parse_costs(&joined.text).ok());
        let row = costs.as_ref().and_then(|(costs, _)| costs.session_row(key));
        let cost = row
            .and_then(|row| Amount::parse(row.get("total")?, parse_dollars4))
            .unwrap_or(Amount::Unknown);
        total = total.plus(cost);
        if open.is_some() && !cost.is_known() {
            since = Some(since.map_or_else(|| key.clone(), |it| it.min(key.clone())));
        }
        is_any |= row.is_some();
        if let Some((costs, bad)) = costs {
            let gap = |(_, what): &(String, String)| what.clone();
            let missing = costs.missing.iter().filter(|(item, _)| item == "-");
            short.extend(costs.missing.iter().map(|(item, _)| item.clone()));
            sessions.push(Charged {
                key: key.clone(),
                missing: missing.map(gap).chain(bad).collect(),
                rows: costs.rows,
                ..Charged::default()
            });
        }
    }
    if !is_any && since.is_none() {
        return "spend\tnone".to_owned();
    }
    // A row that is missing and names no step may be of any, so nobody can count them.
    let is_whole = open.is_none_or(<[String]>::is_empty)
        && sessions.len() == gathered.sessions.len()
        && sessions.iter().all(|one| one.missing.is_empty())
        && !gathered.faults.iter().any(|fault| fault.unreadable);
    let steps = table.filter(|_| is_whole).map_or_default(|table| {
        let names: Vec<&str> = table.steps.iter().map(|step| step.name.as_str()).collect();
        let charged = by_step(&sessions, &names);
        // A whole row can be missing, so the rows that are there don't show it.
        let charged = charged.into_iter().zip(&names).map(|(cost, name)| {
            if short.contains(*name) {
                Some(cost.unwrap_or(Amount::Unknown).lacking())
            } else {
                cost
            }
        });
        table.steps.iter().zip(charged).collect::<Vec<_>>()
    });
    let average = |counts: &dyn Fn(StepState) -> bool| {
        let of = |(step, cost): &(&Step, Option<Amount>)| cost.filter(|_| counts(step.state));
        let costs: Vec<Amount> = steps.iter().filter_map(of).collect();
        let sum: Amount = costs.iter().copied().sum();
        let each = sum.map(|sum| sum / costs.len().max(1) as u128);
        let shown = each.show(shown_dollars);
        if costs.is_empty() || shown == "?" {
            "-".to_owned()
        } else {
            shown
        }
    };
    let since = since.map_or_else(String::new, |key| {
        format!("\t{}", super::open_costs::from_session(&key))
    });
    format!(
        "spend\t{}\t{}\t{}{since}",
        total.show(shown_dollars),
        average(&|state| matches!(state, StepState::Merged | StepState::Done)),
        average(&|_| true)
    )
}

/// Ten-thousandths of a dollar, to two places.
fn shown_dollars(cost: u128) -> String {
    dollars(to_cents(u64::try_from(cost).unwrap_or(u64::MAX)))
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
    let kept = read(run, "epic.md");
    let held = blocks::read_block(&kept, "continuation");
    let of = Run {
        dir: run.to_path_buf(),
    };
    let looped = super::lifting::loop_dir(&of);
    let whole = super::readers::whole(run.parent(), looped.as_deref(), &kept);
    let written = blocks::read_block(&whole, "continuation");
    written.as_deref().map(str::trim) != Some(text.trim())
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
/// checkpoint never wrote it, or that of one a move ended `broken`; else `epic`.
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
        "blocked" | "tripwire" | "denied" | "limit" | BROKEN => handback_run(dir, last.session)
            .is_some_and(|run| {
                unwritten(&run, epic, last.session, &last.id, Path::new(&file), body)
            }),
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
    continuation::check(text, &roots, &steps_in(body)?).map(drop)
}

/// The step names of the state table in `body`, an epic's whole description;
/// none when it has no state block.
///
/// # Errors
/// Fails on a state block that cannot be read.
pub(super) fn steps_in(body: &str) -> Result<Vec<String>, String> {
    let state = blocks::read_state(body, &super::bindings::runs())?;
    let steps = state.map_or_else(Vec::new, |state| state.table.steps);
    Ok(steps.into_iter().map(|step| step.name).collect())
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
/// ordinary reviewers that are down, and the brief's `{{panel}}` value.
///
/// # Errors
/// At a `new_loop`, refuses when neither Codex nor Sonnet can review.
pub fn admit(probes: &[ReviewerProbe], new_loop: bool) -> Result<(Vec<String>, String), String> {
    let why = |cli: Cli| {
        probes.iter().find(|probe| probe.cli == cli).map_or_else(
            || Some("not probed".to_owned()),
            |probe| probe.unavailable.clone(),
        )
    };
    let down: Vec<(Cli, String)> = larch_core::implement_epic::step_panel::ORDINARY
        .into_iter()
        .filter_map(|cli| why(cli).map(|why| (cli, why)))
        .collect();
    if new_loop && down.len() == 2 {
        return Err(format!(
            "neither Codex nor Sonnet can review: codex {}; sonnet {}",
            down[0].1, down[1].1
        ));
    }
    let named: Vec<(&str, String)> = down
        .into_iter()
        .map(|(cli, why)| (cli.as_str(), why))
        .collect();
    Ok(panel_down(&named))
}

/// The `panel` lines of the reviewers that are `down`, each with the reason,
/// and the brief's `{{panel}}` value.
#[must_use]
pub fn panel_down(down: &[(&str, String)]) -> (Vec<String>, String) {
    let lines = down
        .iter()
        .map(|(name, why)| format!("panel\t{name}\tunavailable\t{}", one_line(why)))
        .collect();
    let value = if down.is_empty() {
        "none".to_owned()
    } else {
        down.iter()
            .map(|(name, why)| format!("{name} unavailable: {}", one_line(why)))
            .collect::<Vec<_>>()
            .join("; ")
    };
    (lines, value)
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
    pub started_by: StartedBy,
    /// The epic's protocol, which pins a new loop.
    pub protocol: u8,
    pub scratch: &'a Path,
    pub body: &'a str,
    pub comments: &'a [Comment],
    pub given: Option<&'a Path>,
    pub transcript: &'a Path,
    pub template: &'a str,
    pub panel: (Vec<String>, String),
    pub skill: &'a dyn Fn(bool) -> Result<String, String>,
    /// Records the installation of the loop id it is given, notes the session
    /// id for a debugger (#9915), and binds the epic to its account, before
    /// the session is in the ledger.
    pub keep: &'a dyn Fn(&str, &str) -> Result<(), String>,
    /// Undoes the account that `keep` bound the epic to, when the start fails.
    pub unkeep: &'a dyn Fn() -> Result<(), String>,
    /// Whether a signal asks the start to stop.
    pub stopped: &'a dyn Fn() -> bool,
    /// `--limit <n>`: a new limited run starts at this session (#9161).
    pub limit: Option<usize>,
}

/// The loop's file with the id of the last session that a person started or
/// resumed it with.
const BY_PERSON: &str = "by-person";

/// Who starts a session of a loop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartedBy {
    /// A person, who starts or resumes the loop with it.
    Person,
    /// The loop itself, after its last session.
    Loop,
}

/// The session of [`BY_PERSON`], or none when the loop in `dir` has no such file.
///
/// # Errors
/// A file that is there and can't be read.
pub fn started_by_person(dir: &Path) -> Result<Option<String>, String> {
    let path = dir.join(BY_PERSON);
    match fs::read_to_string(&path) {
        Ok(id) => Ok(Some(id.trim().to_owned())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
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
        kept: Kept::read(start.dir, &id)?,
        id,
        loop_id,
        limit,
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

/// What the brief's `start-run` says of `limit`: nothing without one.
fn limit_option(limit: Option<&RunLimit>) -> String {
    limit.map_or_else(String::new, |limit| format!(" --limit {}", limit.render()))
}

/// Fill the session's brief with `values` and what `start` gives, at `path`.
fn write_brief(
    start: &SessionStart,
    path: &Path,
    mut values: Vec<(&str, String)>,
) -> Result<(), String> {
    let place = brief_place(start.protocol);
    values.extend([
        ("epic", start.epic.to_owned()),
        ("loop", place(start.dir)),
        ("scratch", place(start.scratch)),
        ("protocol", start.protocol.to_string()),
        ("transcript", place(start.transcript)),
        ("panel", start.panel.1.clone()),
    ]);
    let values: BTreeMap<String, String> = values
        .into_iter()
        .filter(|(key, _)| start.template.contains(&format!("{{{{{key}}}}}")))
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    let filled = brief::fill(start.template, &values, &[])?;
    let filled = brief::tell_plain(filled, &[start.dir, start.scratch, start.transcript]);
    write_atomic(path, &filled)
}

/// Write the ledger `rows` with the new session `id`.
///
/// Who comes back wants the repairs that were given up tried again. So they go
/// before the session is there, and a ledger that can't be written brings them
/// back.
fn publish(dir: &Path, rows: &[LedgerRow], by: StartedBy, id: &str) -> Result<(), String> {
    let ledger = || write_atomic(&dir.join(LEDGER), &render_ledger(rows));
    if by == StartedBy::Loop {
        return ledger();
    }
    write_atomic(&dir.join(BY_PERSON), id)?;
    let mut kept = Vec::new();
    let mut replaces = || {
        for name in [
            super::red_main::LEFT,
            super::red_main::TRIES,
            super::session_requests::RED_AT_START,
        ] {
            let file = dir.join(name);
            let aside = file.with_extension("before");
            match fs::rename(&file, &aside) {
                Ok(()) => kept.push((file, aside)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("{}: {error}", file.display())),
            }
        }
        ledger()
    };
    let written = replaces();
    written.map_err(|mut why| {
        for (file, aside) in kept {
            if let Err(error) = fs::rename(&aside, &file) {
                why = format!("{why}; {}: {error}", file.display());
            }
        }
        why
    })
}

/// Remove what only the start of the session that the ledger now has needed.
fn clear(dir: &Path) {
    // Left behind, it is of a session the ledger has, so it says nothing.
    let _ = remove_file(&dir.join(BEFORE));
    // The session is issued and its file holds these. Left behind, they are
    // only given again.
    let _ = remove_file(&dir.join("answers.md"));
    // The session is issued: the last end's questions are its to settle now.
    // A file that can't be removed is no reason to refuse an issued session.
    let _ = remove_asked(dir);
    // The last end's stop is over; its session's verdict stays in the ledger.
    let _ = remove_file(&dir.join(STOPPED));
}

/// Start the next protocol-2 session in `start.dir`: issue it, bind it,
/// record it, and print its lines. Everything that can be refused is read
/// before the first write; a start that fails or is stopped after that
/// removes the session's answers file, binding and brief and puts the epic's
/// account record back, and the ledger's new line, written last, is never left
/// behind. Only then does `answers.md` go: what it held, and each answer still
/// owed, is in the session's file.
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
    let mut rows = settled_ledger(dir)?;
    let continuation = choose_continuation(dir, start.epic, start.given, &rows, start.body)?;
    let body = super::readers::whole(dir.parent(), Some(dir), start.body);
    let state = blocks::read_state(&body, &super::bindings::runs())?;
    let steps = state
        .as_ref()
        .map(|state| tabbed(&blocks::steps_line(&state.table)));
    let given = delivery(dir, state.as_ref(), &body)?;
    let open = super::open_costs::keys(dir, start.protocol)?;
    let table = state.as_ref().map(|state| &state.table);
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
        super::open_costs::begin(dir, &issued.id, session)?;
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
                ("limit_option", limit_option(issued.limit.as_ref())),
                ("tripwire", tripwire.clone()),
            ],
        )?;
        if (start.stopped)() {
            return Err(
                "stopped before printing the prompt: the loop's lock is put back".to_owned(),
            );
        }
        keep_limit(dir, start, &issued)?;
        (start.keep)(&issued.loop_id, &issued.id)?;
        rows.push(LedgerRow {
            session,
            id: issued.id.clone(),
            loop_id: issued.loop_id.clone(),
            launched: launched.clone(),
            continuation: continuation.clone(),
            verdict: "-".to_owned(),
            why: "-".to_owned(),
        });
        publish(dir, &rows, start.started_by, &issued.id)
    })();
    if let Err(why) = recorded {
        return Err(unstart(start, &answers, &issued, &brief_path, why));
    }
    clear(dir);
    let mut lines = vec![
        format!("protocol\t{}", start.protocol),
        format!("loop\t{}", dir.display()),
        format!("session\t{session}"),
        format!("id\t{}", issued.id),
        format!("continuation\t{continuation}"),
        format!("answers\t{answers}"),
        steps.unwrap_or_else(|| "steps\tnone".to_owned()),
        spend_line(start.comments, table, open.as_deref()),
        format!("limit\t{limit}"),
        format!("tripwire\t{tripwire}"),
        skill,
    ];
    lines.extend(start.panel.0.iter().cloned());
    lines.extend(super::assignments::session_lines(start.protocol, session)?);
    lines.push(format!(
        "prompt\t{}",
        larch_core::implement_epic::brief::prompt_line(&brief_path.display().to_string())
    ));
    Ok(lines)
}

/// The loop's `first` file: the number of the limited run's first session
/// (#9161).
pub const FIRST: &str = "first";

/// What a start found in the `limit` and `first` files before it wrote its own,
/// kept until the ledger has its session: a start cut short in between is
/// undone from it (#9917).
pub const BEFORE: &str = "limit-before-start";

/// Keep the loop's limit for the session `issued` (#9161): a `--limit` writes
/// the `limit` file and makes this session the `first`; a new loop with none
/// removes the `limit` file and makes it the `first`; a loop that goes on
/// keeps both. Each session's own record of it is written first (#9781), then
/// what the files held.
fn keep_limit(dir: &Path, start: &SessionStart, issued: &Issued) -> Result<(), String> {
    let (session, limit) = (issued.session, issued.limit.as_ref());
    allowance::issue(dir, session, limit)?;
    if start.limit.is_none() && !start.new_loop {
        return Ok(());
    }
    let before = serde_json::to_string(&issued.kept).map_err(|error| error.to_string())?;
    write_atomic(&dir.join(BEFORE), &(before + "\n"))?;
    match limit {
        Some(limit) => write_atomic(&dir.join(LIMIT_FILE), &format!("{}\n", limit.render()))?,
        None => remove_file(&dir.join(LIMIT_FILE))?,
    }
    write_atomic(&dir.join(FIRST), &format!("{session}\n"))
}

/// The loop's `limit` and `first` files as the start of the session `id` found
/// them, put back when it fails.
#[derive(serde::Deserialize, serde::Serialize)]
pub struct Kept {
    id: String,
    pub limit: Option<String>,
    first: Option<String>,
}

impl Kept {
    fn read(dir: &Path, id: &str) -> Result<Self, String> {
        Ok(Self {
            id: id.to_owned(),
            limit: read_optional(&dir.join(LIMIT_FILE))?,
            first: read_optional(&dir.join(FIRST))?,
        })
    }

    fn put_back(&self, dir: &Path) -> Result<(), String> {
        for (name, text) in [(LIMIT_FILE, &self.limit), (FIRST, &self.first)] {
            text.as_ref().map_or_else(
                || remove_file(&dir.join(name)),
                |text| write_atomic(&dir.join(name), text),
            )?;
        }
        remove_file(&dir.join(BEFORE))
    }
}

/// What the loop in `dir` kept of its limit before a start that was cut short;
/// none when the ledger `rows` have that start's session.
///
/// # Errors
/// Names the record when it can't be read or is malformed.
pub fn cut_short(dir: &Path, rows: &[LedgerRow]) -> Result<Option<Kept>, String> {
    let path = dir.join(BEFORE);
    let Some(text) = read_optional(&path)? else {
        return Ok(None);
    };
    let before: Kept =
        serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(Some(before).filter(|before| rows.iter().all(|row| row.id != before.id)))
}

/// The ledger of the loop in `dir`, whose limit is put back as it was before a
/// start that was cut short. The caller holds the ledger lock.
///
/// # Errors
/// As [`cut_short`], or a file that can't be written.
fn settled_ledger(dir: &Path) -> Result<Vec<LedgerRow>, String> {
    let rows = ledger(dir)?;
    settle_limit(dir, &rows)?;
    Ok(rows)
}

/// [`settled_ledger`] for the ledger `rows` that were read.
///
/// # Errors
/// As [`cut_short`], or a file that can't be written.
pub fn settle_limit(dir: &Path, rows: &[LedgerRow]) -> Result<(), String> {
    cut_short(dir, rows)?.map_or_else(
        || remove_file(&dir.join(BEFORE)),
        |before| before.put_back(dir),
    )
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

/// Whether an answer of the operator is in the loop directory `dir` that no
/// published settle has finished with; `body` is the epic's description.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn owes_answer(dir: &Path, body: &str) -> Result<bool, String> {
    if !super::granting::read_ledger(&dir.join("answers.md"))?
        .trim()
        .is_empty()
    {
        return Ok(true);
    }
    let answered = Evidence::<Answered>::read(dir)?;
    let body = &super::readers::whole(dir.parent(), Some(dir), body);
    let state = blocks::read_state(body, &super::bindings::runs())?;
    let open = state.as_ref().map_or(&[][..], |state| &state.waiting);
    for row in open.iter().filter(|row| answerable(row.kind)) {
        // A used one too: the epic still lists its question.
        if answered.last(&occurrence(dir, None, row)?).is_some() {
            return Ok(true);
        }
    }
    let unfinished = |step: &str| {
        state
            .as_ref()
            .is_some_and(|state| state.table.unfinished(step))
    };
    for row in unpublished(dir, None, (open, body), &unfinished)? {
        let asked = occurrence(dir, None, &row)?;
        if lift_begun(dir, None, &asked)? || !owed(dir, &[asked], "")?.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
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
/// put the loop's `limit` and `first` files and the epic's account record back
/// as they were. Returns `why` it failed, and an account record that stays.
fn unstart(
    start: &SessionStart,
    answers: &str,
    issued: &Issued,
    brief: &Path,
    why: String,
) -> String {
    let dir = start.dir;
    if answers != "none" {
        let _ = fs::remove_file(answers);
    }
    if let Ok(bindings) = bindings_dir() {
        let _ = fs::remove_file(bindings.join(&issued.id));
    }
    let _ = fs::remove_file(brief);
    let _ = super::open_costs::end(dir, &issued.id);
    let _ = remove_file(&allowance::issued_path(dir, issued.session));
    // Failing here, the next start does it.
    let _ = issued.kept.put_back(dir);
    match (start.unkeep)() {
        Ok(()) => why,
        Err(left) => format!("{why}; and the epic's account record is not put back: {left}"),
    }
}

/// Have the loop directory `dir` and the one that all loops and runs of its scratch lie in,
/// both the user's alone.
///
/// # Errors
/// One of them is another user's, or can't be made.
pub(super) fn own_loop(dir: &Path) -> Result<(), String> {
    if let Some(all) = dir.parent() {
        super::lasting::own_folder(all)?;
    }
    super::lasting::own_folder(dir)
}

/// Make the loop directory, with its `epic` and `protocol` files once.
fn open_dir(start: &SessionStart) -> Result<(), String> {
    let dir = start.dir;
    own_loop(dir)?;
    if !dir.join("epic").exists() {
        write_atomic(&dir.join("epic"), &format!("{}\n", start.epic))?;
    }
    if !dir.join("protocol").exists() {
        write_atomic(&dir.join("protocol"), &format!("{}\n", start.protocol))?;
    }
    if protocol::keeps_remainders(start.protocol) {
        super::lasting::begin(dir, start.key)?;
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
        || of.waiting()?.iter().any(WaitingRow::is_open_work);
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
    let text = read_file(path)?;
    check_continuation_file(&run, path, &text)
        .and_then(|_| super::progress::check_continuation(&run, &text))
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

/// Why `loop-end` could not read the epic.
pub enum Unread {
    /// Its repository has another name now, so asking again never helps.
    Moved(Box<Moved>),
    Failed(String),
}

impl From<Unread> for String {
    fn from(unread: Unread) -> Self {
        match unread {
            Unread::Moved(place) => place.to_string(),
            Unread::Failed(why) => why,
        }
    }
}

/// Reads an epic from its forge.
pub(super) type EpicNow<'a> = &'a dyn Fn(&str) -> Result<EpicView, Unread>;

/// The epic as one `loop-end` reads it: a repository that moved leaves the
/// epic unread and never refuses the end (#10130).
struct EpicRead<'a> {
    epic: &'a str,
    now: EpicNow<'a>,
    /// Where the repository went, once a read said so.
    moved: RefCell<Option<Moved>>,
    /// What the unread epic left unchecked.
    unchecked: RefCell<Vec<&'static str>>,
}

impl<'a> EpicRead<'a> {
    /// `epic` as `now` reads it, its repository `moved` when that is proved.
    fn new(epic: &'a str, now: EpicNow<'a>, moved: Option<&Moved>) -> Self {
        Self {
            epic,
            now,
            moved: RefCell::new(moved.cloned()),
            unchecked: RefCell::default(),
        }
    }

    /// The epic read to tell `what`; `None` when its repository has moved.
    ///
    /// # Errors
    /// Any other failure, which proves nothing: the end is run again.
    fn read(&self, what: &'static str) -> Result<Option<EpicView>, String> {
        match (self.now)(self.epic) {
            Ok(view) => Ok(Some(view)),
            Err(Unread::Moved(place)) => {
                *self.moved.borrow_mut() = Some(*place);
                let mut unchecked = self.unchecked.borrow_mut();
                if !unchecked.contains(&what) {
                    unchecked.push(what);
                }
                Ok(None)
            }
            Err(failed) => Err(failed.into()),
        }
    }

    /// The epic's reference, under the repository's present name when a move
    /// gave one: what a command to go on names.
    fn reference(&self) -> String {
        let moved = self.moved.borrow();
        let to = moved.as_ref().and_then(|place| place.to.as_ref());
        match (to, self.epic.split_once('#')) {
            (Some(to), Some((_, number))) => format!("{to}#{number}"),
            _ => self.epic.to_owned(),
        }
    }

    /// The last line of a stop of session `n`, whose id is `id`: what is left
    /// of the limit, with the continuation of its `handback` when the epic does
    /// not hold it.
    ///
    /// # Errors
    /// As [`Self::read`].
    fn resume(
        &self,
        left: &Left,
        handback: &SessionHandback,
        (n, id): (u32, &str),
    ) -> Result<String, String> {
        let run = Path::new(&handback.run);
        let mut named = String::new();
        if let Some(file) = &handback.continuation {
            // Unread after a move, the epic counts as this run last wrote it:
            // the newer file is named, never lost.
            let body = self
                .read("whether the epic holds the continuation")?
                .map_or_else(|| read(run, "epic.md"), |now| now.body);
            if unwritten(run, self.epic, n, id, Path::new(file), &body) {
                named = format!(" {file}");
            }
        }
        Ok(left.line(&self.reference(), &named))
    }

    /// The `moved` line of the end of the loop in `dir`, when a read said so:
    /// the new place, the command to go on, and what was not checked.
    fn line(&self, dir: &Path) -> Option<String> {
        let moved = self.moved.borrow();
        let place = moved.as_ref()?.to_string();
        let place = place.replace("<loop directory>", &dir.display().to_string());
        let unchecked = self.unchecked.borrow().join(" and ");
        Some(format!(
            "moved\t{place}; the epic was not read, so this end does not know {unchecked}"
        ))
    }
}

/// A hand-back as read, a `done` refused as [`check_closed`] does, and one
/// whose epic can't be read because its repository moved.
///
/// # Errors
/// An epic that can't be read, which proves nothing: the end is run again.
fn done_closed(
    read: Result<SessionHandback, String>,
    epic: &EpicRead<'_>,
) -> Result<Result<SessionHandback, String>, String> {
    Ok(match read {
        Ok(handback) if handback.verdict == SessionVerdict::Done => {
            match epic.read("whether the epic is closed")? {
                Some(now) => check_closed(Path::new(&handback.run), &now).map(|()| handback),
                None => Err(
                    "the session handed back done, and the epic's repository has moved, so nothing shows that the epic is closed"
                        .to_owned(),
                ),
            }
        }
        read => read,
    })
}

/// `done`, the summary as `finish` wrote it, a blank line, then the epic's
/// cost table or why there is none (#9156). Under protocol 3 it is the summary that
/// others may read, with the name of the operator's own. The name alone is told where the
/// run doesn't say which of the two forms it has.
fn done_output(handback: &SessionHandback) -> Vec<String> {
    let mut lines = vec!["done".to_owned()];
    let summary = Path::new(handback.summary.as_deref().unwrap_or(""));
    let opened = Run::open(Path::new(&handback.run));
    let known = opened.and_then(|run| Ok((run.protocol()?, run))).ok();
    if known
        .as_ref()
        .is_none_or(|(of, _)| protocol::keeps_phases(*of))
    {
        lines.extend(super::closing::told_of(
            known.map(|(_, run)| run).as_ref(),
            summary,
        ));
    } else {
        lines.extend(
            read(Path::new(""), &summary.display().to_string())
                .lines()
                .map(str::to_owned),
        );
    }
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

/// A session whose end nothing shows (#10624).
pub struct OpenEnd {
    /// Its id.
    id: String,
    /// What is open.
    pub why: String,
}

/// Why a `loop-end` comes too early for the last session of the loop in
/// `dir`, if it does: the session has no end and no valid hand-back, and its
/// agent may still work.
///
/// # Errors
/// A ledger that can't be read.
pub(super) fn still_working(dir: &Path) -> Result<Option<OpenEnd>, String> {
    let rows = ledger(dir)?;
    let Some(last) = rows.last().filter(|last| last.verdict == "-") else {
        return Ok(None);
    };
    let n = last.session;
    let epic = read(dir, "epic").trim().to_owned();
    let limited = !matches!(loop_limit(dir, &epic, &rows), Ok(None));
    if read_handback(dir, &epic, n, &last.id, limited).is_ok() {
        return Ok(None);
    }
    let why = super::addressing::may_work(n, &last.id, &epic);
    Ok(why.map(|why| OpenEnd {
        id: last.id.clone(),
        why: format!("session {n} has not handed back, and {}", one_line(&why)),
    }))
}

/// Keep the question rows of the session's `run` for the operator's answers
/// (#9159): write them to `asked.tsv` and carry each open answer recorded
/// mid-session, and each a settle cut short must finish with, into
/// `answers.md`. Those that the operator is still to answer, and whether another has an
/// answer that came too late for this session (#10686). Of a list that can't be read, those
/// that the epic had last; where that can't be read either, none, and [`unread_line`] says it.
fn keep_questions(dir: &Path, run: Option<&Path>) -> Result<(Vec<WaitingRow>, bool), String> {
    let Some(run) = run else {
        return Ok((Vec::new(), false));
    };
    let Ok(mut asked) = mend_list(run).and_then(|()| questions(run)) else {
        return Ok((Vec::new(), false));
    };
    if !asked.is_empty() {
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
    // The next session decides by itself what is no wall (#10679).
    let own = Run::open(run).ok();
    asked.retain(|row| own.as_ref().is_none_or(|run| is_operators(run, row)));
    let Some(run) = own.filter(|run| run.protocol().is_ok_and(protocol::drives_session)) else {
        return Ok((asked, false));
    };
    let seen = super::declined::seen(&run)?;
    asked.retain(|row| !seen.contains(&row.reference));
    let all = asked.len();
    let open = super::telling::unanswered(dir, &run, asked)?;
    let is_late = open.len() < all;
    Ok((open, is_late))
}

/// Session `n`'s run, whose questions `loop-end` keeps and `loop-answer`
/// answers: `own`, the hand-back's run, when its `run.tsv` names `epic`,
/// session `n` and its id `id`, else the newest run directory beside the
/// loop's that does. Never another session's run.
///
/// # Errors
/// As [`session_runs`].
pub fn session_run(
    dir: &Path,
    own: Option<&Path>,
    epic: &str,
    n: u32,
    id: &str,
) -> Result<Option<PathBuf>, String> {
    if let Some(own) = own.filter(|own| run_is(own, epic, n, id)) {
        return Ok(Some(own.to_path_buf()));
    }
    Ok(session_runs(dir, epic, n, id)?.pop())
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
/// Names a run root, or a run that may be the session's, that can't be read.
pub fn session_runs(dir: &Path, epic: &str, n: u32, id: &str) -> Result<Vec<PathBuf>, String> {
    let mut runs = Vec::new();
    for path in run_root_dirs(dir)? {
        if may_be_run(&path, epic, n, id)? {
            let started = read_pairs(&path.join(RUN_TSV)).remove("started");
            runs.push((started.unwrap_or_default(), path));
        }
    }
    runs.sort();
    Ok(runs.into_iter().map(|(_, path)| path).collect())
}

/// The run whose state the last session of the loop in `dir` left: the one its
/// hand-back names, or with none in form its newest run. Never another
/// session's, and always one of `roots`, the epic's run directories beside
/// `dir`; `unread` are the places there that may be one.
///
/// # Errors
/// Why it can't be told for sure.
pub(super) fn concluded_run(
    dir: &Path,
    epic: &str,
    roots: &[PathBuf],
    unread: &[String],
) -> Result<PathBuf, String> {
    let rows = ledger(dir)?;
    let last = rows
        .last()
        .ok_or_else(|| "the loop had no session".to_owned())?;
    let (n, id) = (last.session, last.id.as_str());
    let real = |path: &Path| fs::canonicalize(path).ok();
    let text = super::granting::read_ledger(&dir.join(format!("session-{n}.md")))?;
    if let Ok(handback) = parse_session_for(&text, n, 2) {
        let own = PathBuf::from(handback.run);
        // A link's own name is kept, so one that leads to a run is none.
        let named = own
            .parent()
            .and_then(real)
            .zip(own.file_name())
            .map(|(parent, name)| parent.join(name));
        return roots
            .iter()
            .find(|root| named.is_some() && real(root) == named && run_is(root, epic, n, id))
            .cloned()
            .ok_or_else(|| {
                format!(
                    "nothing shows that {} is the run of session {n}",
                    own.display()
                )
            });
    }
    if let Some(place) = unread.first() {
        return Err(format!("session {n}'s newest run may be {place}"));
    }
    let mut runs = Vec::new();
    for root in roots {
        if is_loop(root, dir)? {
            continue;
        }
        if let Some(started) = started_in(root, epic, n, id)? {
            runs.push((started, root));
        }
    }
    let gone = |made: &&PathBuf| {
        !runs
            .iter()
            .any(|(_, run)| run.file_name() == made.file_name())
    };
    if let Some(gone) = allowance::issued_runs(dir, n)?.iter().find(gone) {
        return Err(format!("session {n}'s run {} is gone", gone.display()));
    }
    runs.sort();
    let (started, newest) = runs
        .pop()
        .ok_or_else(|| format!("session {n} left no run"))?;
    if runs.last().is_some_and(|(before, _)| *before == started) {
        return Err(format!("session {n} left two runs of one time"));
    }
    Ok(newest.clone())
}

/// Whether `root`, one of the epic's directories beside the loop's `dir`, is a
/// loop's own and no run: `dir` itself, or the loop of the same reference on
/// another host.
///
/// # Errors
/// Names a path that can't be read.
fn is_loop(root: &Path, dir: &Path) -> Result<bool, String> {
    if real_path(root)? == real_path(dir)? {
        return Ok(true);
    }
    Ok(!root.join(RUN_TSV).exists() && root.join(LEDGER).exists())
}

/// Refuse one of `roots`, the epic's directories beside the loop's `dir`, that
/// may be a run of a session in `rows` and can't be read as one.
///
/// # Errors
/// As [`started_in`].
pub(super) fn check_runs(
    dir: &Path,
    epic: &str,
    roots: &[PathBuf],
    rows: &[LedgerRow],
) -> Result<(), String> {
    for root in roots {
        if is_loop(root, dir)? {
            continue;
        }
        for row in rows {
            started_in(root, epic, row.session, &row.id)?;
        }
    }
    Ok(())
}

/// A session's number, only as larch writes it.
fn session_number(text: &str) -> Option<u32> {
    text.parse().ok().filter(|n: &u32| n.to_string() == text)
}

/// The number and the id in the text of a run's `session` file, only as larch
/// writes it: `<number> <id>`, with no other blank but the line's end.
pub(super) fn session_of(text: &str) -> Option<(u32, &str)> {
    let (number, id) = text.strip_suffix('\n').unwrap_or(text).split_once(' ')?;
    (!id.is_empty() && !id.contains(char::is_whitespace)).then_some((session_number(number)?, id))
}

/// When session `n`, whose id is `id`, started the run `root` of `epic`; `None`
/// for another session's.
///
/// # Errors
/// What of its records is missing or malformed, or contradicts another, so that
/// it may be a newer run of the session.
pub(super) fn started_in(root: &Path, epic: &str, n: u32, id: &str) -> Result<Option<i64>, String> {
    let file = root.join(RUN_TSV);
    let unsure = |why: &dyn std::fmt::Display| Err(format!("{}: {why}", file.display()));
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) => {
            // A start cut short has the session it was for in `session` alone.
            let session = fs::read_to_string(root.join("session")).unwrap_or_default();
            return match session_of(&session) {
                Some((number, key))
                    if error.kind() == std::io::ErrorKind::NotFound
                        && (number != n || key != id) =>
                {
                    Ok(None)
                }
                _ => unsure(&error),
            };
        }
    };
    for key in ["epic", "session", "id", "started"] {
        let mut values = text
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|(name, _)| *name == key)
            .map(|(_, value)| value);
        let first = values.next();
        if values.any(|value| Some(value) != first) {
            return unsure(&format!("it has more than one `{key}`"));
        }
        // `run_is` compares each as it is written.
        if first.is_some_and(|value| value != value.trim()) {
            return unsure(&format!("it has blanks around its `{key}`"));
        }
    }
    let pairs = pairs_of(&text);
    let field = |key| pairs.get(key).map_or("", String::as_str);
    let Some(session) = session_number(field("session")) else {
        return unsure(&"it names no session");
    };
    if field("epic") != epic || field("id").is_empty() || (session != n && field("id") == id) {
        return unsure(&"it does not tell whose run it is");
    }
    match fs::read_to_string(root.join("session")) {
        Ok(own) if session_of(&own) == Some((session, field("id"))) => {}
        Ok(_) => return unsure(&"its `session` file names another session"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return unsure(&format!("its `session` file: {error}")),
    }
    if field("id") != id {
        return Ok(None);
    }
    parse_utc(field("started")).map_or_else(|| unsure(&"it has no start time"), |at| Ok(Some(at)))
}

/// The rows of `run`'s waiting list the operator answers: its question
/// rows and its person rows (#9408). A question whose words this machine lacks is the
/// session's to settle (#10678).
///
/// # Errors
/// Names a list that is there and can't be read: it isn't one without questions (#10714).
pub fn questions(run: &Path) -> Result<Vec<WaitingRow>, String> {
    let mut rows = own_list(run)?;
    rows.retain(|row| {
        answerable(row.kind) && !larch_core::implement_epic::withheld_words::is_unreadable(row)
    });
    Ok(rows)
}

/// `run`'s waiting list. One that [`mend_list`] moved aside, and couldn't replace, isn't empty.
fn own_list(run: &Path) -> Result<Vec<WaitingRow>, String> {
    let (file, damaged) = (run.join("waiting.tsv"), run.join(DAMAGED_LIST));
    if damaged.exists() && !file.exists() {
        return Err(format!(
            "{}: it is only there as {DAMAGED_LIST}, damaged",
            file.display()
        ));
    }
    list_of(&file)
}

fn list_of(file: &Path) -> Result<Vec<WaitingRow>, String> {
    parse_waiting_for(&super::granting::read_ledger(file)?, 2)
        .map_err(|why| format!("{}: {why}", file.display()))
}

/// The waiting list of a run as it was when `loop-end` couldn't read it.
const DAMAGED_LIST: &str = "waiting-damaged.tsv";

/// The waiting list that the epic last had, as `run` read or wrote it, with the words that
/// this machine has of it.
///
/// # Errors
/// Names what of the run can't be read, or has no state.
pub(super) fn list_of_epic(run: &Path) -> Result<Vec<WaitingRow>, String> {
    let epic = super::granting::read_ledger(&run.join("epic.md"))?;
    let of = Run {
        dir: run.to_path_buf(),
    };
    let looped = super::lifting::loop_dir(&of);
    let whole = super::readers::whole(run.parent(), looped.as_deref(), &epic);
    let state = blocks::read_state(&whole, &super::bindings::runs())?;
    state.map_or_else(
        || Err("its epic.md has no state".to_owned()),
        |state| Ok(state.waiting),
    )
}

/// Put the list that the epic last had in the place of that of the ended `run`, which can't
/// be read and is moved aside. Cut short between the two, the next end goes on.
fn mend_list(run: &Path) -> Result<(), String> {
    let (file, damaged) = (run.join("waiting.tsv"), run.join(DAMAGED_LIST));
    if own_list(run).is_ok() {
        return Ok(());
    }
    let rows = list_of_epic(run)?;
    if file.exists() || !damaged.exists() {
        fs::rename(&file, &damaged).map_err(|why| format!("{}: {why}", damaged.display()))?;
    }
    write_atomic(&file, &render_waiting(&rows))
}

/// The line of an end whose `run` has, or had, a waiting list that can't be read.
fn unread_line(run: &Path) -> Option<String> {
    let (why, then) = if let Err(why) = own_list(run) {
        let gone = mend_list(run).err().unwrap_or_default();
        let then = format!("what it asks is not known here, nor by the epic: {gone}");
        (why, then)
    } else {
        let why = list_of(&run.join(DAMAGED_LIST)).err()?;
        let then = "the questions are those that the epic had last";
        (why, then.to_owned())
    };
    Some(format!("unread\t{}", one_line(&format!("{why}; {then}"))))
}

/// Whether a `blocked` end with these `lines` may have questions in `run`'s list that
/// nobody can read.
fn may_ask(lines: &[String], run: Option<&Path>) -> bool {
    lines[0].starts_with("stop\tblocked") && run.is_some_and(|run| questions(run).is_err())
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
/// description or a run of the session that can't be read (#10076), or a
/// file error. The lock, ledger and `grants.tsv` refusals come before any
/// write but the marks of a cancellation; the other read refusals come after the last
/// end's `asked.tsv` is removed and before any other write.
pub fn conclude(
    dir: &Path,
    epic_now: EpicNow<'_>,
    pace: &Pace,
    root: Option<&str>,
    cancel: bool,
    told: Option<&OpenEnd>,
) -> Result<(Vec<String>, Option<Terminal>), String> {
    conclude_as(dir, epic_now, pace, root, (cancel, told), None)
}

/// What `loop-relocate` gives the end of a session: the proved move, and how
/// it keeps the end's lines, called just before the ledger is written.
type Relocated<'a> = (&'a Moved, &'a dyn Fn(&[String]) -> Result<(), String>);

/// End the last session of the loop in `dir`, whose epic's repository is
/// proved to have moved as `now` says: `broken` whatever it handed back, and the loop
/// stopped. A valid hand-back's continuation and questions are kept.
///
/// # Errors
/// As [`conclude`], and where `keep` fails: the session then has no end yet.
pub(super) fn conclude_moved(
    dir: &Path,
    now: &Moved,
    pace: &Pace,
    keep: &dyn Fn(&[String]) -> Result<(), String>,
) -> Result<(), String> {
    let unread = |_: &str| Err(Unread::Moved(Box::new(now.clone())));
    conclude_as(dir, &unread, pace, None, (false, None), Some((now, keep))).map(|_| ())
}

/// What the why of a session says after it when `--ended` gave its end (#10624). It is
/// fixed: words of the records could be taken for the session's own.
const TOLD: &str = "; ended by --ended";

/// `why`, with [`TOLD`] when the end was `told`, or was by the `earlier` why.
fn told_why(why: &str, earlier: &str, told: bool) -> String {
    let told = told || earlier.ends_with(TOLD);
    format!("{}{}", one_line(why), if told { TOLD } else { "" })
}

/// The lines, verdict, why and continuation of the end that a move gives a
/// session with a valid `handback`.
fn moved_end(
    handback: SessionHandback,
    resume: String,
) -> (Vec<String>, String, String, Option<String>) {
    let why = format!(
        "the epic's repository has moved, and the session had handed back {}: {}",
        handback.verdict.as_str(),
        one_line(&handback.why)
    );
    let lines = broken_lines(&why, Some(resume));
    (lines, BROKEN.to_owned(), why, handback.continuation)
}

/// The lines of the cancelled session's end, whose own were `lines`, with what still
/// works: a `valid` hand-back's last one names its continuation, else `resume` does.
///
/// # Errors
/// As [`still_lines`].
fn cancelled_lines(
    mut lines: Vec<String>,
    valid: bool,
    resume: String,
    (dir, epic, rows): (&Path, &str, &[LedgerRow]),
) -> Result<Vec<String>, String> {
    let resume = lines.pop().filter(|_| valid).unwrap_or(resume);
    let mut cancelled = vec![format!("stop\tcancelled\t{CANCELLATION}")];
    cancelled.extend(still_lines(dir, epic, rows)?);
    cancelled.push(resume);
    Ok(cancelled)
}

/// Have the runs of the cancelled loop's last session, and of each before it that broke
/// off and isn't settled, begin nothing more and merge nothing that is not sent yet
/// (#10628): what is under way ends at its next safe point.
///
/// # Errors
/// Names a run that can't be read or marked.
fn wind_down(dir: &Path, epic: &str, rows: &[LedgerRow]) -> Result<(), String> {
    for row in super::recovering::unsettled(dir, rows)? {
        for dir in session_runs(dir, epic, row.session, &row.id)? {
            let run = Run { dir };
            run.write(CANCELLED_RUN, "\n")?;
            run.drain("\n")?;
        }
    }
    Ok(())
}

/// A `still` line for each agent and job of the sessions that [`wind_down`] cancelled
/// that may work until their next safe point.
///
/// # Errors
/// Names a run that can't be read.
fn still_lines(dir: &Path, epic: &str, rows: &[LedgerRow]) -> Result<Vec<String>, String> {
    let mut newest = None;
    let mut sessions = Vec::new();
    for row in super::recovering::unsettled(dir, rows)? {
        let runs = session_runs(dir, epic, row.session, &row.id)?;
        newest = runs.last().cloned().or(newest);
        sessions.push((row, runs.is_empty()));
    }
    let mut still = Vec::new();
    for (row, has_no_run) in sessions {
        let working = match &newest {
            Some(newest) if !has_no_run => {
                let run = Run {
                    dir: newest.clone(),
                };
                super::recovering::at_work(&run, dir, row)
            }
            _ => {
                let may_work = super::addressing::may_work(row.session, &row.id, epic);
                let named = may_work.map(|why| format!("`session {}`: {why}", row.session));
                Ok(named.into_iter().collect())
            }
        };
        // The cancellation holds, whatever can be told of what works.
        still.extend(working.unwrap_or_else(|why| {
            vec![format!(
                "what of session {} works can't be told: {why}",
                row.session
            )]
        }));
    }
    Ok(still
        .iter()
        .map(|what| format!("still\t{}", one_line(what)))
        .collect())
}

/// Whether the operator cancelled the session of `run`: by the run's mark or, where it
/// was made too late for one, by the loop's record.
///
/// # Errors
/// Names the record when it can't be told whether it is there.
pub(super) fn is_cancelled(run: &Run) -> Result<bool, String> {
    let file = run.path(CANCELLED_RUN);
    let is_marked = file
        .try_exists()
        .map_err(|error| format!("{}: {error}", file.display()))?;
    let looped = super::recovering::loop_of(run).filter(|_| !is_marked);
    looped.map_or(Ok(is_marked), |dir| {
        is_session_cancelled(&dir, &run.session().1)
    })
}

/// Refuse the next piece of work of a job of `run` once the operator has cancelled its
/// session.
///
/// # Errors
/// That refusal, and as [`is_cancelled`].
pub(super) fn not_cancelled(run: &Run) -> Result<(), String> {
    if is_cancelled(run)? {
        return Err(CANCELLATION.to_owned());
    }
    Ok(())
}

/// Whether the operator cancelled the session `id` of the loop in `dir`, by an end that may
/// have been refused since.
///
/// # Errors
/// Names the record when it can't be read.
pub(super) fn is_session_cancelled(dir: &Path, id: &str) -> Result<bool, String> {
    let ids = read_optional(&dir.join(CANCELLED_RUN))?.unwrap_or_default();
    Ok(ids.lines().any(|line| line == id))
}

/// Cancel the last session of `rows`, when `cancel` says so or an earlier end did: its
/// record, then [`wind_down`]. It goes before all that can refuse the end, so that no
/// outage leaves the session at work. Whether it is cancelled, and a `still` line for
/// each repair that may merge all the same.
///
/// # Errors
/// Names a record that can't be read or written, and as [`wind_down`].
fn cancels(
    dir: &Path,
    epic: &str,
    rows: &[LedgerRow],
    cancel: bool,
) -> Result<(bool, Vec<String>), String> {
    let mut left = Vec::new();
    let Some(last) = rows.last() else {
        return Ok((false, left));
    };
    if !is_session_cancelled(dir, &last.id)? {
        if !cancel && stopped(dir, rows)?.as_deref() != Some(CANCELLED) {
            return Ok((false, left));
        }
        let path = dir.join(CANCELLED_RUN);
        let ids = read_optional(&path)?.unwrap_or_default();
        write_atomic(&path, &format!("{ids}{}\n", last.id))?;
    }
    wind_down(dir, epic, rows)?;
    // A repair may outlive the session that gave it to an agent, and that agent too.
    for row in rows {
        let runs = session_runs(dir, epic, row.session, &row.id)?;
        let queued = super::red_main::withdraw(epic, &runs).into_iter();
        left.extend(queued.map(|what| format!("still\t{}", one_line(&what))));
    }
    Ok((true, left))
}

/// [`conclude`], or with `relocated` [`conclude_moved`].
fn conclude_as(
    dir: &Path,
    epic_now: EpicNow<'_>,
    pace: &Pace,
    root: Option<&str>,
    (cancel, told): (bool, Option<&OpenEnd>),
    relocated: Option<Relocated<'_>>,
) -> Result<(Vec<String>, Option<Terminal>), String> {
    let epic = read(dir, "epic").trim().to_owned();
    let _lock = hold_ledger(pace, dir).map_err(|why| format!("{why}: nothing ended"))?;
    let mut rows = settled_ledger(dir)?;
    let at = rows
        .len()
        .checked_sub(1)
        .ok_or_else(|| format!("{}: no session to end", dir.join(LEDGER).display()))?;
    let (n, id) = (rows[at].session, rows[at].id.clone());
    let limited = loop_limit(dir, &epic, &rows);
    let (cancel, queued) = cancels(dir, &epic, &rows, cancel)?;
    let grants = Evidence::<Grant>::read(dir)?;
    let now = EpicRead::new(&epic, epic_now, relocated.map(|(place, _)| place));
    let left = || match limited {
        Ok(None) => Ok(Left::Unlimited),
        _ => now.read("what is left of the limit").map(|read| {
            read.map_or(Left::Uncounted, |read| {
                allowance::left(dir, &epic, &rows, &read.body)
            })
        }),
    };
    let plain = |needed: bool| {
        let line = || left().map(|left| left.line(&now.reference(), ""));
        needed.then(line).transpose()
    };
    // Read before the first write, as every refusal is.
    let cancelled = plain(cancel).map_err(|why| format!("{why}: {UNENDED}"))?;
    let read = done_closed(
        read_handback(dir, &epic, n, &id, !matches!(limited, Ok(None))),
        &now,
    )?;
    let own = read.as_ref().ok().map(|back| Path::new(&back.run));
    let run = session_run(dir, own, &epic, n, &id)?;
    run.iter().try_for_each(|run| check_run_of(dir, run))?;
    remove_asked(dir)?;
    let keep = || keep_questions(dir, run.as_deref());
    let (mut lines, verdict, why, continuation) = match read {
        Err(why) => {
            let resume = plain(broke_before(&rows, at) || now.moved.borrow().is_some())?;
            keep()?;
            let why = told_why(&why, &rows[at].why, told.is_some_and(|open| open.id == id));
            let lines = broken_lines(&why, resume);
            (lines, BROKEN.to_owned(), why, None)
        }
        Ok(handback) if relocated.is_some() => {
            let resume = now.resume(&left()?, &handback, (n, &id))?;
            keep()?;
            moved_end(handback, resume)
        }
        Ok(handback) => {
            let why = one_line(&handback.why);
            let file = handback.continuation.clone();
            // A stop before the limit names what is left of it; the end at
            // the limit names none. Built before `keep` writes, so an epic
            // that can't be read refuses the end with nothing written.
            let resume_line = |left: Left| now.resume(&left, &handback, (n, &id));
            let limit = |known: bool, resumed: String| {
                let table = || limit_table(dir, &rows, &handback.run);
                limit_end(known, &limited, &why, resumed, table)
            };
            let lines = verdict_lines(dir, &handback, cancel, keep, left, resume_line, limit)?;
            (lines, handback.verdict.as_str().to_owned(), why, file)
        }
    };
    let mut stop = None;
    if let Some(resume) = cancelled
        && (goes_on(&lines) || verdict == BROKEN || may_ask(&lines, run.as_deref()))
    {
        stop = Some(CANCELLED);
        lines = cancelled_lines(lines, verdict != BROKEN, resume, (dir, &epic, &rows))?;
    }
    lines.splice(1..1, queued);
    let ended = Ended {
        dir,
        epic: &epic,
        rows: &rows,
        run,
        verdict: &verdict,
        why: &why,
        root,
        moved: now.line(dir),
    };
    let (waits, held) = ended.tell(&mut lines);
    let moved = ended.moved.is_some();
    let ended = ended.run;
    if held {
        stop = Some(SessionVerdict::Blocked.as_str());
    } else if verdict == BROKEN && moved {
        stop = stop.or(Some(MOVED));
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
    close_row(dir, &rows[at], (ended, &mut lines), stop)?;
    if let Some((_, keep_lines)) = relocated {
        keep_lines(&lines)?;
    }
    write_atomic(&dir.join(LEDGER), &render_ledger(&rows))?;
    let terminal = Terminal::of(&lines, waits);
    Ok((lines, terminal))
}

/// End the loop in `dir` whose epic is closed, if its last session broke off before it
/// could hand back (#9574). One that ended otherwise stays as it is.
///
/// # Errors
/// Fails on a file error, and when the ledger can't be had.
pub(super) fn end_closed(dir: &Path, pace: &Pace) -> Result<(), String> {
    if !dir.join(LEDGER).exists() {
        return Ok(());
    }
    let _lock = hold_ledger(pace, dir)?;
    let mut rows = settled_ledger(dir)?;
    let grants = Evidence::<Grant>::read(dir)?;
    let done = SessionVerdict::Done.as_str();
    let cut = |last: &&mut LedgerRow| matches!(last.verdict.as_str(), "-" | BROKEN);
    let Some(last) = rows.last_mut().filter(cut) else {
        return Ok(());
    };
    super::granting::end_at_loop_end(&grants, done)?;
    done.clone_into(&mut last.verdict);
    let why = "the epic is closed, and the session broke off";
    last.why = told_why(why, &last.why, false);
    remove_file(&dir.join(TRIPWIRE))?;
    remove_file(&dir.join(STOPPED))?;
    remove_asked(dir)?;
    super::lasting::done(dir, jiff::Timestamp::now().as_second())?;
    write_atomic(&dir.join(LEDGER), &render_ledger(&rows))
}

/// Keep why the end of the session `row` stopped a loop that would go on, if
/// it did. A `blocked` end stopped so, or any after a move, asked none of the
/// questions of `run`, which are held back for the resumed loop. An end whose `lines`
/// ask put them to the operator, and after any other the next session tells of them. Where
/// one of them was answered too late for this session, the end asks none: the loop goes on.
/// [`unread_line`] comes right after the first line.
fn close_row(
    dir: &Path,
    row: &LedgerRow,
    (run, lines): (Option<PathBuf>, &mut Vec<String>),
    stop: Option<&str>,
) -> Result<(), String> {
    let unread = run.as_deref().and_then(unread_line);
    let asking = run.as_ref().filter(|_| lines[0].starts_with("ask\t"));
    let asking = asking.map(|run| Run { dir: run.clone() });
    if let Some(run) = &asking
        && super::telling::is_late(dir, run)?
    {
        *lines = vec![format!("start\t{}", row.continuation)];
        super::telling::ended(dir, None)?;
    } else {
        super::telling::ended(dir, asking.as_ref())?;
    }
    lines.splice(1..1, unread);
    let Some(why) = stop else {
        return remove_file(&dir.join(STOPPED));
    };
    let unasked = why == MOVED || row.verdict == SessionVerdict::Blocked.as_str();
    if let (Some(run), true) = (run, unasked) {
        super::issuing::hold_back(dir, &run)?;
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
    keep: impl Fn() -> Result<(Vec<WaitingRow>, bool), String>,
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
            let (asked, is_late) = keep()?;
            // `close_row` goes on with a late answer, unless something stops the loop.
            if asked.is_empty() && !is_late {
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
            let known = !matches!(left, Left::Unknown(_) | Left::Uncounted);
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
    /// The `moved` line, when the epic's repository moved.
    moved: Option<String>,
}

impl Ended<'_> {
    /// Put what stopped the session after the first of `lines`, none at a
    /// `start`: first the approvals its last restore left lifted and the
    /// `restore` command, which a `done` end tells alone, then [`Self::trip`].
    /// The `moved` line comes before them. While approvals are left lifted, or
    /// after a move, no question is asked: an `ask` is a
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
        let held = (outstanding || self.moved.is_some()) && lines[0].starts_with("ask");
        if held {
            lines[0] = format!("stop\tblocked\t{}", self.why);
            lines.retain(|line| !line.starts_with("question\t"));
        }
        if !lines[0].starts_with("done") {
            said.extend(self.trip(outstanding));
        }
        said.splice(0..0, self.moved.clone());
        let open = |run: &Path| {
            // One that can't be read is none without a row.
            own_list(run).map_or(true, |rows| !rows.is_empty())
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
            let n = row.session;
            let run = match session_run(self.dir, own.as_deref(), self.epic, n, &row.id) {
                Ok(run) => run,
                Err(why) => {
                    let why = format!("a run of session {n} can't be read: {why}");
                    return explain_trip(Err(&why), "").lines;
                }
            };
            if approvals_left(run.as_deref(), &row.why).is_empty() {
                break;
            }
            if row.verdict == tripwire || run.as_deref().is_some_and(trips) {
                return trip_lines(run.as_deref(), n, self.root);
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
    #[cfg(test)]
    crate::implement_commands::test_write(path)?;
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
/// Fails with the forge's error, a move told apart from any other.
pub fn read_epic(epic: &str) -> Result<EpicView, Unread> {
    with_forge(epic, async |forge, _| Ok(forge.read_epic(epic).await))
        .map_err(Unread::Failed)?
        .map_err(|error| match error.moved {
            Some(place) => Unread::Moved(place),
            None => Unread::Failed(error.to_string()),
        })
}
