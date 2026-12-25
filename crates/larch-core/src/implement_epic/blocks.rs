//! The epic's blocks and per-session comments (section 3, Blocks in the epic body and comments, Plan table and Checkpoints; section 1, The session agent).
//!
//! Only three bounded blocks live in the epic body: `plan`, `state`, and
//! `continuation`, each between `<!-- implement-epic:<name>:begin -->` and
//! `<!-- implement-epic:<name>:end -->`. A checkpoint rewrites only these
//! blocks and proves the write keeps the shared description contract with
//! `/epic`'s proposal block. Each session's `timeline`, `anomalies`, and
//! `costs` go in comments that start with
//! `<!-- implement-epic:<name>:<session key> -->` and continue at `:2`, `:3`,
//! ... past 65,000 characters. Each part ends with a publication line, which
//! names the one write it belongs to and that write's part count.

use super::limit::StateLimit;
use super::reformat::fenced_blocks;
use super::settings::limits;
use super::table::{
    FoundRow, MovedRow, StateTable, StepState, WaitingRow, one_line, parse_found_for,
    parse_moved_for, parse_waiting_for, reference_step, render_found_for, render_moved,
    render_waiting,
};
use crate::{DescriptionWriter, check_shared_description_write};
use std::collections::BTreeMap;
use std::fmt::Write as _;

pub mod parts;
mod public;
pub use public::public_body;

/// The body blocks, in body order.
pub const BODY_BLOCKS: [&str; 3] = ["plan", "state", "continuation"];
/// The per-session comment names.
pub const COMMENT_NAMES: [&str; 3] = ["timeline", "anomalies", "costs"];
/// The state block's `Skill steps: none` line.
pub const NO_SKILL_STEPS_LINE: &str = "Skill steps: none";

fn begin(name: &str) -> String {
    format!("<!-- implement-epic:{name}:begin -->")
}

fn end(name: &str) -> String {
    format!("<!-- implement-epic:{name}:end -->")
}

/// The inclusive line span of a block, if present (outside code fences).
fn span(lines: &[&str], name: &str) -> Option<(usize, usize)> {
    let fenced = crate::text::balanced_fence_line_indices(lines);
    let (begin, end) = (begin(name), end(name));
    let start =
        (0..lines.len()).find(|index| !fenced.contains(index) && lines[*index].trim() == begin)?;
    let stop = (start..lines.len())
        .find(|index| !fenced.contains(index) && lines[*index].trim() == end)?;
    Some((start, stop))
}

/// The inner text of a body block.
#[must_use]
pub fn read_block(body: &str, name: &str) -> Option<String> {
    let lines = crate::text::split_lines_keep_ends(body);
    let (start, stop) = span(&lines, name)?;
    Some(lines[start + 1..stop].concat())
}

/// Replace, insert, or (with `None`) remove one block.
///
/// Every other byte of the body is kept.
/// A new block goes before the next block in [`BODY_BLOCKS`]
/// order, else after the previous one, else before the first larch block,
/// else at the end.
///
/// # Errors
/// Refuses a write that breaks the shared description contract.
pub fn write_block(body: &str, name: &str, content: Option<&str>) -> Result<String, String> {
    let lines = crate::text::split_lines_keep_ends(body);
    let block = content.map(|content| {
        let mut inner = content.to_owned();
        if !inner.is_empty() && !inner.ends_with('\n') {
            inner.push('\n');
        }
        format!("{}\n{inner}{}\n", begin(name), end(name))
    });
    let updated = if let Some((start, stop)) = span(&lines, name) {
        let mut text = lines[..start].concat();
        text.push_str(block.as_deref().unwrap_or(""));
        text.push_str(&lines[stop + 1..].concat());
        text
    } else if let Some(block) = block {
        insert(&lines, name, &block)
    } else {
        body.to_owned()
    };
    check_shared_description_write(body, &updated, DescriptionWriter::ImplementEpic)
        .map_err(|reason| format!("the body write is refused: {reason}"))?;
    Ok(updated)
}

fn insert(lines: &[&str], name: &str, block: &str) -> String {
    let order = BODY_BLOCKS
        .iter()
        .position(|item| *item == name)
        .unwrap_or(0);
    let after = BODY_BLOCKS[order + 1..]
        .iter()
        .find_map(|later| span(lines, later))
        .map(|(start, _)| start);
    let before = BODY_BLOCKS[..order]
        .iter()
        .rev()
        .find_map(|earlier| span(lines, earlier))
        .map(|(_, stop)| stop + 1);
    let first_larch = lines.iter().position(|line| {
        let line = line.trim();
        line.starts_with("<!-- larch:") || line.starts_with("<!-- implement-epic:")
    });
    let at = after.or(before).or(first_larch);
    let index = at.unwrap_or(lines.len());
    let mut text = lines[..index].concat();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if at.is_none() && !text.is_empty() && !text.ends_with("\n\n") {
        text.push('\n');
    }
    text.push_str(block);
    text.push_str(&lines[index..].concat());
    text
}

/// The run's durable state: what the `state` block holds.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DurableState {
    pub table: StateTable,
    pub waiting: Vec<WaitingRow>,
    pub found: Vec<FoundRow>,
    pub moved: Vec<MovedRow>,
    pub no_skill_steps: bool,
    /// A limited run's limit and counted steps (protocol 2, #9161).
    pub limit: Option<StateLimit>,
    /// A malformed limit line and its note, kept as they stand (#9781).
    pub broken_limit: Option<String>,
    /// The line naming the steps a migration from protocol 1 moved
    /// (protocol 2, #9141): `Migrated from protocol 1 at <UTC>: <steps>`.
    pub migrated: Option<String>,
}

fn fence_for(text: &str) -> String {
    "`".repeat(longest_run(text).max(2) + 1)
}

/// The length of the longest backtick run in `text`.
fn longest_run(text: &str) -> usize {
    let mut longest = 0;
    let mut run = 0;
    for character in text.chars() {
        run = if character == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    longest
}

/// Render the `state` block's content under protocol 1.
#[must_use]
pub fn render_state(state: &DurableState) -> String {
    render_tables(state, 1)
}

/// The `state` block's tables as a writer of `protocol` writes them.
fn render_tables(state: &DurableState, protocol: u8) -> String {
    let mut text = String::new();
    if let Some(kept) = state.limit.as_ref().filter(|_| protocol == 2) {
        text.push_str(&super::limit::render_state_lines(kept));
        text.push('\n');
    } else if let Some(line) = state.broken_limit.as_ref().filter(|_| protocol == 2) {
        text.push_str(line);
        text.push_str("\n\n");
    }
    if let Some(line) = state.migrated.as_ref().filter(|_| protocol == 2) {
        text.push_str(line);
        text.push_str("\n\n");
    }
    if state.no_skill_steps {
        text.push_str(NO_SKILL_STEPS_LINE);
        text.push_str("\n\n");
    }
    for (info, table) in [
        ("state.tsv", state.table.render_for(protocol)),
        ("waiting.tsv", render_waiting(&state.waiting)),
        ("found.tsv", render_found_for(&state.found, protocol)),
        ("moved.tsv", render_moved(&state.moved)),
    ] {
        let fence = fence_for(&table);
        let _ = write!(text, "{fence}{info}\n{table}{fence}\n\n");
    }
    text.trim_end().to_owned() + "\n"
}

/// Parse the `state` block's content. A table an older run did not write is
/// empty, so a newer version still reads older state.
///
/// # Errors
/// Refuses a malformed table.
pub fn parse_state(content: &str) -> Result<DurableState, String> {
    parse_state_for(content, 1)
}

/// Parse the `state` block's content as a reader of `protocol` reads it:
/// protocol 2 reads its tables by column name.
///
/// # Errors
/// Refuses a malformed table.
pub fn parse_state_for(content: &str, protocol: u8) -> Result<DurableState, String> {
    let one = |info: &str| {
        fenced_blocks(content, info)
            .into_iter()
            .next()
            .unwrap_or_default()
    };
    let limit = if protocol == 2 {
        super::limit::state_line(content)
    } else {
        Ok(None)
    };
    Ok(DurableState {
        table: StateTable::parse_for(&one("state.tsv"), protocol)?,
        waiting: parse_waiting_for(&one("waiting.tsv"), protocol)?,
        found: parse_found_for(&one("found.tsv"), protocol)?,
        moved: parse_moved_for(&one("moved.tsv"), protocol)?,
        no_skill_steps: content
            .lines()
            .any(|line| line.trim() == NO_SKILL_STEPS_LINE),
        broken_limit: limit.as_ref().err().cloned(),
        limit: limit.ok().flatten(),
        migrated: if protocol == 2 {
            super::migrate::read_migrated_line(content)
        } else {
            None
        },
    })
}

/// The state block's first line under protocol 2.
pub const PROTOCOL_LINE: &str = "Protocol: 2";

/// Render the `state` block's content for a run of `protocol`: protocol 2
/// puts [`PROTOCOL_LINE`] first and writes its tables' headers; `Protocol: 1`
/// is never written.
#[must_use]
pub fn render_state_for(state: &DurableState, protocol: u8) -> String {
    let text = render_tables(state, protocol);
    if protocol == 2 {
        format!("{PROTOCOL_LINE}\n\n{text}")
    } else {
        text
    }
}

/// [`render_state_for`] under protocol 2, with the line naming the writer's
/// `version` after [`PROTOCOL_LINE`]; a version larch can't read writes none.
#[must_use]
pub fn render_state_written(state: &DurableState, version: &str) -> String {
    let text = render_tables(state, 2);
    if version == super::version::UNKNOWN {
        format!("{PROTOCOL_LINE}\n\n{text}")
    } else {
        format!(
            "{PROTOCOL_LINE}\n\n{}\n\n{text}",
            super::version::written_line(version)
        )
    }
}

/// The version the `state` block of `body` records as its last writer's, if
/// it has a block with a [`super::version::written_line`].
#[must_use]
pub fn recorded_version(body: &str) -> Option<String> {
    read_block(body, "state").and_then(|content| super::version::read_written(&content))
}

/// The state block's hidden writer line under protocol 2: the session that
/// wrote the block, and when its run started (`YYYY-MM-DDTHH:MM:SSZ`).
#[must_use]
pub fn writer_line(key: &str, started: &str) -> String {
    format!("<!-- implement-epic:writer {key} {started} -->")
}

/// The session key and start a `state` block's writer line names, if its
/// first line is one.
#[must_use]
pub fn read_writer(content: &str) -> Option<(String, String)> {
    let first = content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let inner = first
        .strip_prefix("<!-- implement-epic:writer ")?
        .strip_suffix(" -->")?;
    let (key, started) = inner.split_once(' ')?;
    let compact = started.replace(['-', ':'], "");
    (!key.is_empty() && started.len() == 20 && key_started(&compact).as_deref() == Some(started))
        .then(|| (key.to_owned(), started.to_owned()))
}

/// When the session of `key` started, if the key begins with its start time
/// (`YYYYMMDDTHHMMSSZ`): as `YYYY-MM-DDTHH:MM:SSZ`.
#[must_use]
pub fn key_started(key: &str) -> Option<String> {
    let stamp = key.get(..16)?.as_bytes();
    let digits = |range: std::ops::Range<usize>| stamp[range].iter().all(u8::is_ascii_digit);
    if !(digits(0..8) && stamp[8] == b'T' && digits(9..15) && stamp[15] == b'Z') {
        return None;
    }
    let text = |range: std::ops::Range<usize>| String::from_utf8_lossy(&stamp[range]).into_owned();
    Some(format!(
        "{}-{}-{}T{}:{}:{}Z",
        text(0..4),
        text(4..6),
        text(6..8),
        text(9..11),
        text(11..13),
        text(13..15)
    ))
}

/// The later-session guard (protocol 2): the latest later session.
///
/// It is the session other than the session of `key` whose start is
/// strictly later than `started`, among the state block's writer line and
/// the session keys of trusted per-session comments. Comment keys that
/// don't begin with a start time are ignored.
#[must_use]
pub fn later_session(
    key: &str,
    started: &str,
    writer: Option<(String, String)>,
    comment_keys: &[String],
) -> Option<(String, String)> {
    writer
        .into_iter()
        .chain(
            comment_keys
                .iter()
                .filter_map(|other| key_started(other).map(|time| (other.clone(), time))),
        )
        .filter(|(other, time)| other != key && time.as_str() > started)
        .max_by(|left, right| left.1.cmp(&right.1))
}

/// The protocol a `state` block's records were written under: its first line
/// past any hidden marker line, `Protocol: <n>`, or 1 without one.
///
/// # Errors
/// Refuses a protocol newer than this larch reads.
pub fn state_protocol(content: &str) -> Result<u8, String> {
    let first = content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("<!--"));
    let Some(number) = first.and_then(|line| line.strip_prefix("Protocol:")) else {
        return Ok(1);
    };
    match number.trim() {
        "1" => Ok(1),
        "2" => Ok(2),
        other => Err(format!(
            "this epic's records are protocol {other}, newer than this larch reads"
        )),
    }
}

/// Refuse a body whose block marks don't pair (protocol 2): for each body
/// block, either no marks or one begin mark followed later by one end mark,
/// outside code fences.
///
/// # Errors
/// Names the first broken block.
pub fn check_pairs(body: &str) -> Result<(), String> {
    BODY_BLOCKS
        .into_iter()
        .try_for_each(|name| check_pair(body, name))
}

/// [`check_pairs`] for the block `name` alone.
///
/// # Errors
/// Names the block when it is broken.
pub fn check_pair(body: &str, name: &str) -> Result<(), String> {
    let lines = crate::text::split_lines_keep_ends(body);
    let fenced = crate::text::balanced_fence_line_indices(&lines);
    let at = |mark: &str| {
        (0..lines.len())
            .filter(|index| !fenced.contains(index) && lines[*index].trim() == mark)
            .collect::<Vec<_>>()
    };
    let paired = match (at(&begin(name)).as_slice(), at(&end(name)).as_slice()) {
        ([], []) => true,
        ([start], [stop]) => start < stop,
        _ => false,
    };
    if paired {
        Ok(())
    } else {
        Err(format!(
            "the epic's {name} block is broken: its begin and end marks don't pair. Mend the description by hand"
        ))
    }
}

/// A `state` block read from the epic body, with its records' protocol.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StateRead {
    pub protocol: u8,
    pub state: DurableState,
}

/// The one reader of the `state` block from the epic body.
///
/// It reads as a reader of `protocol`, giving `None` when there is no block.
/// Protocol 2 first refuses marks that don't pair, and a block whose parts
/// [`parts::unfold`] has not put back; a protocol-1 reader refuses a block
/// with parts as protocol-2 records; every reader refuses records of an
/// unknown protocol. The tables are read by column name when
/// either the reader or the records are protocol 2, so a protocol-1 reader
/// gets protocol-2 records whatever their column order, for its caller to
/// refuse.
///
/// # Errors
/// Refuses broken marks, an unknown protocol, or a malformed table.
pub fn read_state(body: &str, protocol: u8) -> Result<Option<StateRead>, String> {
    if protocol == 2 {
        check_pairs(body)?;
    }
    let Some(content) = read_block(body, "state") else {
        return Ok(None);
    };
    let records = state_protocol(&content)?;
    if parts::has_list(&content) {
        // Only protocol 2 folds: a protocol-1 reader refuses the folded
        // records as protocol 2 and never reads them as empty tables.
        return Err(if protocol == 2 {
            "the state block lists overflow parts: it is read only after `parts::unfold` puts them back"
        } else {
            "this epic's records are protocol 2; a protocol-1 session cannot write them"
        }
        .to_owned());
    }
    Ok(Some(StateRead {
        protocol: records,
        state: parse_state_for(&content, protocol.max(records))?,
    }))
}

/// One row of the human-readable plan table.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlanRow {
    pub step: String,
    pub status: String,
    pub issue: String,
    pub blocked_by: String,
    pub what: String,
}

fn cells(line: &str) -> Option<Vec<String>> {
    let line = line.trim();
    let inner = line.strip_prefix('|')?.strip_suffix('|')?;
    let mut cells = vec![String::new()];
    let mut escaped = false;
    for character in inner.chars() {
        match character {
            '|' if !escaped => cells.push(String::new()),
            _ => {
                if let Some(cell) = cells.last_mut() {
                    cell.push(character);
                }
            }
        }
        escaped = character == '\\' && !escaped;
    }
    Some(cells.iter().map(|cell| cell.trim().to_owned()).collect())
}

/// Find the first Markdown table whose first column is `Step`: its line span
/// and its rows as `step -> what`.
#[must_use]
pub fn plan_table(text: &str) -> Option<((usize, usize), BTreeMap<String, String>)> {
    let lines = crate::text::split_lines_keep_ends(text);
    let fenced = crate::text::balanced_fence_line_indices(&lines);
    let start = (0..lines.len()).find(|index| {
        !fenced.contains(index)
            && cells(lines[*index]).is_some_and(|row| {
                row.first()
                    .is_some_and(|cell| cell.eq_ignore_ascii_case("step"))
            })
    })?;
    let header = cells(lines[start])?;
    let what_column = header
        .iter()
        .position(|cell| cell.eq_ignore_ascii_case("what"))
        .unwrap_or_else(|| header.len().saturating_sub(1));
    let mut rows = BTreeMap::new();
    let mut stop = start;
    for (index, line) in lines.iter().enumerate().skip(start + 1) {
        let Some(row) = cells(line) else { break };
        stop = index;
        if row
            .iter()
            .all(|cell| cell.chars().all(|c| matches!(c, '-' | ':' | ' ')))
        {
            continue;
        }
        if let (Some(step), Some(what)) = (row.first(), row.get(what_column)) {
            rows.insert(step.trim_matches('`').to_owned(), what.clone());
        }
    }
    Some(((start, stop), rows))
}

/// The status a plan row shows.
#[must_use]
pub const fn plan_status(state: StepState) -> &'static str {
    match state {
        StepState::Todo => "Todo",
        StepState::Doing | StepState::Review | StepState::Agreed | StepState::Merged => "Doing",
        StepState::Done | StepState::Dropped => "Done",
    }
}

/// The live steps' names in plan order, and whether some of them wait for
/// each other in a cycle.
///
/// No dropped step shows, and each step comes after the live steps it is
/// blocked by, `<step>:agreed` read as `<step>`, else in table order. Steps
/// in a cycle are placed in table order.
fn plan_order(table: &StateTable) -> (Vec<&str>, bool) {
    let mut placed: Vec<&str> = Vec::new();
    let mut cycle = false;
    let live: Vec<_> = table
        .steps
        .iter()
        .filter(|step| step.state != StepState::Dropped)
        .collect();
    while placed.len() < live.len() {
        let ready = live.iter().find(|step| {
            !placed.contains(&step.name.as_str())
                && step.blocked_by.iter().all(|blocker| {
                    let blocker = reference_step(blocker).0;
                    placed.contains(&blocker) || !live.iter().any(|other| other.name == blocker)
                })
        });
        cycle |= ready.is_none();
        let next = ready.or_else(|| {
            live.iter()
                .find(|step| !placed.contains(&step.name.as_str()))
        });
        let Some(step) = next else { break };
        placed.push(step.name.as_str());
    }
    (placed, cycle)
}

/// Whether the live steps wait for each other in a cycle, so that no plan
/// order puts each row after its blockers.
#[must_use]
pub fn plan_cycle(table: &StateTable) -> bool {
    plan_order(table).1
}

/// Build the plan rows.
///
/// No dropped step shows, each row comes after its blockers (`<step>:agreed`
/// read as `<step>`), else in table order. `what` holds the text earlier
/// plan tables gave each step and `titles` the issue titles; a new row falls
/// back to its note.
#[must_use]
pub fn plan_rows(
    table: &StateTable,
    what: &BTreeMap<String, String>,
    titles: &BTreeMap<String, String>,
) -> Vec<PlanRow> {
    plan_order(table)
        .0
        .iter()
        .filter_map(|name| table.get(name))
        .map(|step| {
            let text = what.get(&step.name).cloned().or_else(|| {
                step.issue
                    .as_ref()
                    .and_then(|issue| titles.get(issue))
                    .cloned()
            });
            PlanRow {
                step: step.name.clone(),
                status: plan_status(step.state).to_owned(),
                issue: step.issue.clone().unwrap_or_else(|| "-".to_owned()),
                blocked_by: if step.blocked_by.is_empty() {
                    "-".to_owned()
                } else {
                    step.blocked_by.join(", ")
                },
                what: text.unwrap_or_else(|| format!("{}{NO_TITLE}", one_line(&step.note))),
            }
        })
        .collect()
}

/// The mark a plan row's What carries while it is its step's note.
pub const NO_TITLE: &str = " (the note: no title yet)";

/// The What text the epic `body` already gives each step: its plan block's
/// rows, less those still marked [`NO_TITLE`]; before the first checkpoint
/// (no plan or state block), the body's own first `Step` table's.
#[must_use]
pub fn known_what(body: &str) -> BTreeMap<String, String> {
    let plan = read_block(body, "plan");
    if plan.is_none() && read_block(body, "state").is_none() {
        return plan_table(body).map_or_default(|(_, rows)| rows);
    }
    plan.map_or_default(|text| parse_plan(&text))
        .into_iter()
        .filter(|row| !row.what.ends_with(NO_TITLE.trim_start()))
        .map(|row| (row.step, row.what))
        .collect()
}

/// The plan and state blocks' content as a checkpoint writes them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rendered {
    pub rows: Vec<PlanRow>,
    /// The plan block's content.
    pub plan: String,
    /// The state block's content.
    pub state: String,
}

/// Render the plan and state blocks a checkpoint writes and `show` prints.
///
/// The plan rows are [`plan_rows`]. The state block is
/// [`render_state_written`] with the writer's `version` under protocol 2,
/// else [`render_state_for`], with the `writer` line first when given.
#[must_use]
pub fn render_blocks(
    state: &DurableState,
    protocol: u8,
    version: &str,
    writer: Option<&str>,
    what: &BTreeMap<String, String>,
    titles: &BTreeMap<String, String>,
) -> Rendered {
    let rows = plan_rows(&state.table, what, titles);
    let plan = render_plan(&rows);
    let mut content = if protocol == 2 {
        render_state_written(state, version)
    } else {
        render_state_for(state, protocol)
    };
    if let Some(line) = writer {
        content = format!("{line}\n{content}");
    }
    Rendered {
        rows,
        plan,
        state: content,
    }
}

/// Render the plan block's table.
#[must_use]
pub fn render_plan(rows: &[PlanRow]) -> String {
    let mut text =
        "| Step | Status | Issue | Blocked by | What |\n|---|---|---|---|---|\n".to_owned();
    for row in rows {
        let what = one_line(&row.what).replace('|', "\\|");
        let _ = writeln!(
            text,
            "| {} | {} | {} | {} | {what} |",
            row.step, row.status, row.issue, row.blocked_by
        );
    }
    text
}

/// What changed between two plans: added, removed, and reblocked steps.
#[must_use]
pub fn plan_changes(before: &[PlanRow], after: &[PlanRow]) -> Vec<String> {
    let mut changes = Vec::new();
    for row in after {
        match before.iter().find(|old| old.step == row.step) {
            None => changes.push(format!("added {}", row.step)),
            Some(old) if old.blocked_by != row.blocked_by => {
                changes.push(format!(
                    "reblocked {}: {} -> {}",
                    row.step, old.blocked_by, row.blocked_by
                ));
            }
            Some(_) => {}
        }
    }
    for row in before {
        if !after.iter().any(|new| new.step == row.step) {
            changes.push(format!("removed {}", row.step));
        }
    }
    changes
}

/// Parse the rows of a rendered plan block.
#[must_use]
pub fn parse_plan(content: &str) -> Vec<PlanRow> {
    content
        .lines()
        .skip(2)
        .filter_map(cells)
        .filter(|row| row.len() == 5)
        .map(|row| PlanRow {
            step: row[0].clone(),
            status: row[1].clone(),
            issue: row[2].clone(),
            blocked_by: row[3].clone(),
            what: row[4].replace("\\|", "|"),
        })
        .collect()
}

/// Remove the plan's own first `Step` table, for the first checkpoint, which
/// puts the plan block in its place.
#[must_use]
pub fn take_plan_table(body: &str) -> String {
    let Some(((start, stop), _)) = plan_table(body) else {
        return body.to_owned();
    };
    let lines = crate::text::split_lines_keep_ends(body);
    let mut text = lines[..start].concat();
    text.push_str(&begin("plan"));
    text.push('\n');
    text.push_str(&end("plan"));
    text.push('\n');
    text.push_str(&lines[stop + 1..].concat());
    text
}

/// The marker line of one session comment part.
#[must_use]
pub fn comment_marker(name: &str, key: &str, part: usize) -> String {
    if part > 1 {
        format!("<!-- implement-epic:{name}:{key}:{part} -->")
    } else {
        format!("<!-- implement-epic:{name}:{key} -->")
    }
}

/// The line below the fence of a part that ends inside a line, which the next
/// part continues: the line break before that fence is not the text's.
const MIDLINE: &str = "<!-- implement-epic:midline -->\n";

/// Compose a session comment without publication lines, as larch wrote it
/// before #9763, split on line boundaries. A line too long for one part is
/// cut, and a [`MIDLINE`] line says so.
///
/// A part has at most 65,000 characters. That counts the marker, both fences,
/// the [`MIDLINE`] line and, for [`compose_publication`], the publication line.
#[must_use]
pub fn compose_comments(name: &str, key: &str, content: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut longest = 0;
    let limit = limits::COMMENT_SPLIT - 200;
    let frame = comment_marker(name, key, usize::MAX).len()
        + "\ntext\n\n\n".len()
        + MIDLINE.len()
        + publication_line(&"0".repeat(32), usize::MAX).len();
    let fits = |length: usize, longest: usize| {
        length <= limit && length + 2 * (longest.max(2) + 1) + frame <= limits::COMMENT_SPLIT
    };
    for line in content.split_inclusive('\n') {
        for piece in chunk(line, |piece| fits(piece.len(), longest_run(piece))) {
            let run = if current.is_empty() || current.ends_with('\n') {
                longest.max(longest_run(piece))
            } else {
                longest_run(&format!("{current}{piece}"))
            };
            if current.is_empty() || fits(current.len() + piece.len(), run) {
                longest = run;
            } else {
                parts.push(std::mem::take(&mut current));
                longest = longest_run(piece);
            }
            current.push_str(piece);
        }
    }
    parts.push(current);
    parts
        .iter()
        .enumerate()
        .map(|(index, part)| {
            let fence = fence_for(part);
            let whole = part.ends_with('\n') || part.is_empty();
            format!(
                "{}\n{fence}text\n{part}{}{fence}\n{}",
                comment_marker(name, key, index + 1),
                if whole { "" } else { "\n" },
                if whole || index + 1 == parts.len() {
                    ""
                } else {
                    MIDLINE
                }
            )
        })
        .collect()
}

const PUBLICATION_PREFIX: &str = "<!-- implement-epic:publication:";

/// One write of a session comment: the id all its parts share, and how many
/// parts it has.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Publication {
    /// 32 lowercase hex digits, new for each write.
    pub id: String,
    pub parts: usize,
}

impl Publication {
    fn parse(line: &str) -> Option<Self> {
        let inner = line
            .trim_end()
            .strip_prefix(PUBLICATION_PREFIX)?
            .strip_suffix(" -->")?;
        let (id, parts) = inner.split_once(':')?;
        let hex = id.len() == 32
            && id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        let parts = parts::above_zero(parts)?;
        hex.then(|| Self {
            id: id.to_owned(),
            parts,
        })
    }
}

fn publication_line(id: &str, parts: usize) -> String {
    format!("{PUBLICATION_PREFIX}{id}:{parts} -->\n")
}

/// Compose a session comment as publication `id`: [`compose_comments`]' parts,
/// each closed by `<!-- implement-epic:publication:<id>:<part count> -->`
/// below its fence.
#[must_use]
pub fn compose_publication(name: &str, key: &str, id: &str, content: &str) -> Vec<String> {
    let mut parts = compose_comments(name, key, content);
    let line = publication_line(id, parts.len());
    for part in &mut parts {
        part.push_str(&line);
    }
    parts
}

/// The publication a session comment belongs to: `None` for one written
/// before publications.
///
/// # Errors
/// Names a publication line no writer gives.
pub fn read_publication(name: &str, body: &str) -> Result<Option<Publication>, String> {
    let Some((_, part, content)) = parse_comment(name, body) else {
        return Ok(None);
    };
    // The marker, the opening fence, the content and the closing fence come first.
    let Some(line) = body
        .lines()
        .skip(content.lines().count() + 3)
        .find(|line| line.starts_with(PUBLICATION_PREFIX))
    else {
        return Ok(None);
    };
    Publication::parse(line)
        .filter(|publication| part <= publication.parts)
        .map(Some)
        .ok_or_else(|| format!("has a publication line no writer uses: `{}`", line.trim()))
}

/// Cut `line` into pieces that fit.
fn chunk(line: &str, fits: impl Fn(&str) -> bool) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut rest = line;
    while !fits(rest) {
        let mut cut = rest.len().min(limits::COMMENT_SPLIT - 200);
        while !rest.is_char_boundary(cut) || !fits(&rest[..cut]) {
            cut = if rest.is_char_boundary(cut) {
                cut / 2
            } else {
                cut - 1
            };
        }
        pieces.push(&rest[..cut]);
        rest = &rest[cut..];
    }
    pieces.push(rest);
    pieces
}

/// Read a session comment's part number and content back, if `body` is one
/// of `name`'s parts: its marker, then a fence as [`compose_comments`] opens
/// it, closed by a line of the same backticks.
///
/// The content of a part a [`MIDLINE`] line follows ends without the line break
/// the writer added.
#[must_use]
pub fn parse_comment(name: &str, body: &str) -> Option<(String, usize, String)> {
    let mut lines = body.split_inclusive('\n');
    let (key, part) = parse_marker(name, lines.next()?)?;
    let opening = lines.next()?.trim_end();
    let fence_length = opening.bytes().take_while(|byte| *byte == b'`').count();
    if fence_length < 3 || &opening[fence_length..] != "text" {
        return None;
    }
    let fence = "`".repeat(fence_length);
    let mut content = String::new();
    while let Some(line) = lines.next() {
        if line.trim_end() == fence {
            let midline = lines
                .next()
                .is_some_and(|line| line.trim_end() == MIDLINE.trim_end());
            if midline && content.ends_with('\n') {
                content.pop();
            }
            return Some((key, part, content));
        }
        content.push_str(line);
    }
    None
}

/// Read a session comment's marker line: its session key and part number, if
/// `line` is one of `name`'s markers ([`comment_marker`] in reverse).
#[must_use]
pub fn parse_marker(name: &str, line: &str) -> Option<(String, usize)> {
    let inner = line
        .trim_end()
        .strip_prefix(&format!("<!-- implement-epic:{name}:"))?
        .strip_suffix(" -->")?;
    match inner.rsplit_once(':') {
        Some((key, part)) if part.parse::<usize>().is_ok() => {
            Some((key.to_owned(), part.parse().ok()?))
        }
        _ => Some((inner.to_owned(), 1)),
    }
}

/// The required continuation headings, in order.
pub const CONTINUATION_HEADINGS: [&str; 3] = [
    "#### Where the run stands",
    "#### First",
    "#### Instructions",
];

/// A continuation's lines, at most the continuation line limit.
///
/// # Errors
/// Names the line count when it is over the limit.
pub(super) fn continuation_lines(text: &str) -> Result<Vec<&str>, String> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() > limits::CONTINUATION_LINES {
        return Err(format!(
            "{} lines, more than {}",
            lines.len(),
            limits::CONTINUATION_LINES
        ));
    }
    Ok(lines)
}

/// Check a `continue.md`: exactly the three headings in order, no level 1 to
/// 3 heading, no block markers, at most 60 lines.
///
/// # Errors
/// Names the first fault.
pub fn check_continuation(text: &str) -> Result<(), String> {
    let lines = continuation_lines(text)?;
    if text.contains("<!-- implement-epic:") || text.contains("<!-- larch:") {
        return Err("it carries block markers".to_owned());
    }
    let headings: Vec<&str> = lines
        .iter()
        .map(|line| line.trim_end())
        .filter(|line| line.starts_with('#'))
        .collect();
    if let Some(heading) = headings.iter().find(|line| {
        let level = line.bytes().take_while(|byte| *byte == b'#').count();
        level <= 3 && line.as_bytes().get(level) == Some(&b' ')
    }) {
        return Err(format!("`{heading}` is a level 1 to 3 heading"));
    }
    let level_four: Vec<&str> = headings
        .into_iter()
        .filter(|line| line.starts_with("#### "))
        .collect();
    if level_four != CONTINUATION_HEADINGS {
        return Err(
            "the headings are not exactly Where the run stands, First, Instructions".to_owned(),
        );
    }
    Ok(())
}

/// The `steps` checkpoint line.
#[must_use]
pub fn steps_line(table: &StateTable) -> String {
    let count = |state: StepState| {
        table
            .steps
            .iter()
            .filter(|step| step.state == state)
            .count()
    };
    format!(
        "steps {} {} {} {} {} {} {} {}",
        table.steps.len(),
        count(StepState::Done),
        count(StepState::Merged),
        count(StepState::Agreed),
        count(StepState::Review),
        count(StepState::Doing),
        count(StepState::Todo),
        count(StepState::Dropped)
    )
}

/// Prepend the done summary's header.
#[must_use]
pub fn summary(url: &str, title: &str, children: usize, repos: &[String], text: &str) -> String {
    let mut header =
        format!("FYI: Epic done: {url}\n{title}\nChild Issues: {children}\nAffected Repos:\n");
    for repo in repos {
        header.push_str(repo);
        header.push('\n');
    }
    format!("{header}Summary: {}\n", text.trim())
}

/// The done summary's opening, which a summary file under protocol 2 may
/// repeat.
const SUMMARY_OPENING: &str = "FYI: Epic done: ";
/// The line before the issues past the forge's child limit.
pub const NOT_CHILDREN: &str = "Not children (the forge's child limit):";

/// Protocol 2's done summary (#9156): the header, every affected
/// repository, the issues the forge refused to make children (under their
/// own line, only when there are any), then the text.
#[must_use]
pub fn summary_two(
    url: &str,
    title: &str,
    children: usize,
    repos: &[String],
    not_children: &[String],
    text: &str,
) -> String {
    let mut header =
        format!("{SUMMARY_OPENING}{url}\n{title}\nChild Issues: {children}\nAffected Repos:\n");
    for repo in repos {
        header.push_str(repo);
        header.push('\n');
    }
    if !not_children.is_empty() {
        header.push_str(NOT_CHILDREN);
        header.push('\n');
        for issue in not_children {
            header.push_str(issue);
            header.push('\n');
        }
    }
    format!("{header}Summary: {}\n", text.trim())
}

/// Whether `text` is a summary as `finish` writes it of the epic at `url`
/// (#9777): its header, then a `Summary: ` line.
#[must_use]
pub fn is_done_summary(text: &str, url: &str) -> bool {
    text.lines()
        .next()
        .and_then(|line| line.strip_prefix(SUMMARY_OPENING))
        == Some(url)
        && text
            .lines()
            .nth(2)
            .is_some_and(|line| line.starts_with("Child Issues: "))
        && text.lines().any(|line| line.starts_with("Summary: "))
}

/// A header line after the title: a count, a list's opening line, or a URL.
fn header_line(line: &str) -> bool {
    let line = line.trim();
    line.strip_prefix("Child Issues: ")
        .is_some_and(|count| count.parse::<u64>().is_ok())
        || line == "Affected Repos:"
        || line == NOT_CHILDREN
        || ((line.starts_with("https://") || line.starts_with("http://"))
            && !line.contains(char::is_whitespace))
}

/// A summary file's text alone, under protocol 2 (#9156).
///
/// A file that starts with the done summary's header anyway (its first
/// non-blank line opening `FYI: Epic done: `, the title after it, then
/// count, list and URL lines up to a blank line or the text) has the header
/// dropped; a `Summary: ` that starts the text is dropped too.
///
/// # Errors
/// Refuses an empty file, and one that holds the header alone.
pub fn summary_text(file: &str) -> Result<String, String> {
    let lines: Vec<&str> = file.lines().collect();
    let mut at = lines
        .iter()
        .position(|line| !line.trim().is_empty())
        .ok_or_else(|| "the summary file is missing or empty".to_owned())?;
    let header = lines[at].starts_with(SUMMARY_OPENING);
    if header {
        at += 2;
        while lines.get(at).is_some_and(|line| header_line(line)) {
            at += 1;
        }
    }
    let rest = lines.get(at..).unwrap_or_default().join("\n");
    let rest = rest.trim();
    let text = rest
        .strip_prefix("Summary:")
        .filter(|after| after.is_empty() || after.starts_with(char::is_whitespace))
        .unwrap_or(rest)
        .trim();
    if text.is_empty() {
        return Err(if header {
            "the summary file holds the done summary's header alone".to_owned()
        } else {
            "the summary file is missing or empty".to_owned()
        });
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests;
