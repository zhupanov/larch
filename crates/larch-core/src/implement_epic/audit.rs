//! `/audit-implement-epic` (#9128): read every `/implement-epic` session an
//! epic recorded and aggregate how the runs went.
//!
//! The audit is read-only. It reads the epic's per-session `timeline`,
//! `anomalies`, and `costs` comments ([`super::blocks`]), keeps only trusted
//! ones (the forge decides trust: write access on GitHub, the run account's
//! notes on GitLab), joins each comment's continuation parts in order, and
//! parses each block against the grammar its writer uses. A missing part, a
//! malformed block, or a line no writer produces is a [`Fault`] reported with
//! its session, never skipped silently.
//!
//! * [`gather`] turns the epic's comments into joined blocks and faults.
//! * [`parse_session`] reads one session's blocks.
//! * [`report`] aggregates sessions into the per-session and cross-session
//!   report.
//! * [`proposals`] checks the skill's proposals against the evidence.
//!
//! Comment text is untrusted data: it is parsed against fixed grammars and
//! rendered as one-line data, never interpreted.

pub mod proposals;
pub mod report;

use super::blocks::{COMMENT_NAMES, parse_comment, parse_marker};
use super::cost::{
    ROWS_HEADER, TripLine, parse_context_line, parse_prices_read_line, parse_transcript_line,
    parse_trip_line,
};
use super::forge::Comment;
use super::table::one_line;
use std::collections::BTreeMap;

/// Whether `text` is a session key: the compact UTC time its run started,
/// `YYYYMMDDTHHMMSSZ`.
#[must_use]
pub fn is_session_key(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 16
        && bytes[..8].iter().all(u8::is_ascii_digit)
        && bytes[8] == b'T'
        && bytes[9..15].iter().all(u8::is_ascii_digit)
        && bytes[15] == b'Z'
}

/// The citation id of one session block: `<name>:<key>`, the marker's own words.
#[must_use]
pub fn block_id(name: &str, key: &str) -> String {
    format!("{name}:{key}")
}

/// The citation id of one anomaly entry: `anomalies:<key>#A<n>`.
#[must_use]
pub fn anomaly_id(key: &str, entry: &str) -> String {
    format!("anomalies:{key}#{entry}")
}

/// Something wrong with the evidence, reported with the session it belongs to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fault {
    /// The session key, or `-` when the marker names none.
    pub session: String,
    /// `timeline`, `anomalies`, or `costs`.
    pub block: String,
    pub why: String,
    /// Whether the block could not be read at all (missing or malformed).
    pub unreadable: bool,
}

impl Fault {
    fn new(session: &str, block: &str, why: impl Into<String>, unreadable: bool) -> Self {
        Self {
            session: session.to_owned(),
            block: block.to_owned(),
            why: one_line(&why.into()),
            unreadable,
        }
    }
}

/// One session block with its continuation parts joined in order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Joined {
    pub text: String,
    /// The forge ids of the comments it was joined from, part 1 first.
    pub comments: Vec<String>,
}

/// What [`gather`] found among an epic's comments.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Gathered {
    /// Joined blocks by session key, then block name.
    pub sessions: BTreeMap<String, BTreeMap<String, Joined>>,
    pub faults: Vec<Fault>,
    /// Ids of marked session comments whose author the forge does not trust.
    pub ignored: Vec<String>,
}

/// The session-comment name a first line marks, if any.
fn marked_name(first: &str) -> Option<&'static str> {
    COMMENT_NAMES
        .into_iter()
        .find(|name| first.starts_with(&format!("<!-- implement-epic:{name}:")))
}

/// Gather the per-session blocks from an epic's comments, oldest first.
///
/// Comments by untrusted authors are ignored and listed. A part that repeats
/// keeps the first copy, as a checkpoint edits the first it finds. A block
/// whose parts do not run 1, 2, ... without a gap is unreadable.
#[must_use]
pub fn gather(comments: &[Comment]) -> Gathered {
    let mut gathered = Gathered::default();
    let mut parts: BTreeMap<(String, String), BTreeMap<usize, (String, String)>> = BTreeMap::new();
    for comment in comments {
        let first = comment.body.lines().next().unwrap_or("").trim_end();
        let Some(name) = marked_name(first) else {
            continue;
        };
        if !comment.trusted {
            gathered.ignored.push(comment.id.clone());
            continue;
        }
        let marked_key = parse_marker(name, first).map(|(key, _)| key);
        let session = marked_key
            .as_deref()
            .filter(|key| is_session_key(key))
            .unwrap_or("-")
            .to_owned();
        let Some((key, part, content)) = parse_comment(name, &comment.body) else {
            gathered.faults.push(Fault::new(
                &session,
                name,
                format!(
                    "comment {} has no closed fenced block after its marker",
                    comment.id
                ),
                true,
            ));
            continue;
        };
        if !is_session_key(&key) {
            gathered.faults.push(Fault::new(
                "-",
                name,
                format!("comment {} names no session key", comment.id),
                true,
            ));
            continue;
        }
        let slot = parts.entry((key.clone(), name.to_owned())).or_default();
        if slot.contains_key(&part) {
            gathered.faults.push(Fault::new(
                &key,
                name,
                format!(
                    "comment {} repeats part {part}; the first copy is kept",
                    comment.id
                ),
                false,
            ));
            continue;
        }
        slot.insert(part, (comment.id.clone(), content));
    }
    for ((key, name), slot) in parts {
        let expected = 1..=slot.len();
        if !slot.keys().copied().eq(expected) {
            let missing = (1..=slot.keys().max().copied().unwrap_or(1))
                .find(|part| !slot.contains_key(part))
                .unwrap_or(1);
            gathered.faults.push(Fault::new(
                &key,
                &name,
                format!("part {missing} is missing, so the block cannot be joined"),
                true,
            ));
            gathered.sessions.entry(key).or_default();
            continue;
        }
        let mut joined = Joined::default();
        for (id, content) in slot.into_values() {
            joined.text.push_str(&content);
            joined.comments.push(id);
        }
        gathered
            .sessions
            .entry(key)
            .or_default()
            .insert(name, joined);
    }
    for fault in &gathered.faults {
        if fault.session != "-" {
            gathered.sessions.entry(fault.session.clone()).or_default();
        }
    }
    gathered
}

/// One timeline line: `- <UTC time> <phase>: <text>` under a `### <label>`
/// heading (`run`, or a step name).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub label: String,
    /// Unix seconds.
    pub time: i64,
    pub phase: String,
    pub text: String,
}

impl Entry {
    /// The owner number of an `own <n>: <reason>` line.
    #[must_use]
    pub fn owner(&self) -> Option<u32> {
        self.phase.strip_prefix("own ")?.parse().ok()
    }
}

/// Parse a joined timeline. Returns the entries and the lines no writer
/// produces.
#[must_use]
pub fn parse_timeline(text: &str) -> (Vec<Entry>, Vec<String>) {
    let mut entries = Vec::new();
    let mut bad = Vec::new();
    let mut label: Option<String> = None;
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(heading) = line.strip_prefix("### ") {
            label = Some(heading.trim().to_owned());
            continue;
        }
        let parsed = label.as_ref().and_then(|label| {
            let rest = line.strip_prefix("- ")?;
            let (time, rest) = rest.split_once(' ')?;
            let (phase, text) = rest.split_once(": ")?;
            Some(Entry {
                label: label.clone(),
                time: super::parse_utc(time)?,
                phase: phase.to_owned(),
                text: text.to_owned(),
            })
        });
        match parsed {
            Some(entry) => entries.push(entry),
            None => bad.push(line.to_owned()),
        }
    }
    (entries, bad)
}

/// One `anomalies.md` entry.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Anomaly {
    /// `A<n>`.
    pub entry: String,
    pub what: String,
    pub place: String,
    pub instead: String,
    pub filed: String,
}

/// Parse a joined `anomalies.md`: `A<n>. <what>` then `Where:`, `Instead:`,
/// and `Filed as:` lines. Returns the entries and the lines no writer produces.
#[must_use]
pub fn parse_anomalies(text: &str) -> (Vec<Anomaly>, Vec<String>) {
    let mut entries: Vec<Anomaly> = Vec::new();
    let mut bad = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let head = line.strip_prefix('A').and_then(|rest| {
            let (number, what) = rest.split_once(". ")?;
            number.parse::<u32>().ok()?;
            Some(Anomaly {
                entry: format!("A{number}"),
                what: what.trim().to_owned(),
                ..Anomaly::default()
            })
        });
        if let Some(anomaly) = head {
            entries.push(anomaly);
            continue;
        }
        let field = entries.last_mut().and_then(|anomaly| {
            for (prefix, slot) in [
                ("Where: ", &mut anomaly.place),
                ("Instead: ", &mut anomaly.instead),
                ("Filed as: ", &mut anomaly.filed),
            ] {
                if let Some(value) = line.strip_prefix(prefix) {
                    value.trim().clone_into(slot);
                    return Some(());
                }
            }
            None
        });
        if field.is_none() {
            bad.push(line.to_owned());
        }
    }
    (entries, bad)
}

/// One agent row of a costs block.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CostRow {
    /// `<session key>` for the loop driver, `<session key>.<n>` for the session's agents.
    pub key: String,
    pub item: String,
    pub role: String,
    pub requests: u64,
    pub first: String,
    pub last: String,
    pub cents: u64,
    pub description: String,
}

/// One driver line: `driver <last> <requests> <tokens> <dollars> <finished>`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DriverLine {
    pub last: String,
    pub requests: u64,
    pub tokens: u64,
    pub cents: u64,
    pub finished: u64,
}

/// A parsed costs block.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Costs {
    pub rows: Vec<CostRow>,
    pub driver: Vec<DriverLine>,
    /// The session agent's context and whether it drained; absent in blocks
    /// written before the line existed.
    pub context: Option<(u64, bool)>,
    /// The tripwire verdict; absent in blocks written before the line existed
    /// or by a late checkpoint.
    pub tripwire: Option<TripLine>,
    /// The loop driver's transcript id; written under protocol 2 only.
    pub transcript: Option<String>,
    /// The date of the prices the checkpoint used (protocol 2).
    pub prices_read: Option<String>,
}

fn parse_row(line: &str) -> Option<CostRow> {
    let cells: Vec<&str> = line.split('\t').collect();
    if cells.len() != ROWS_HEADER.split('\t').count() {
        return None;
    }
    for cell in &cells[3..14] {
        cell.parse::<u64>().ok()?;
    }
    Some(CostRow {
        key: cells[0].to_owned(),
        item: cells[1].to_owned(),
        role: cells[2].to_owned(),
        requests: cells[3].parse().ok()?,
        first: cells[14].to_owned(),
        last: cells[15].to_owned(),
        cents: super::settings::parse_dollars(cells[16])?,
        description: cells[17].to_owned(),
    })
}

fn parse_driver(line: &str) -> Option<DriverLine> {
    match line.split(' ').collect::<Vec<_>>().as_slice() {
        ["driver", last, requests, tokens, dollars, finished] => Some(DriverLine {
            last: (*last).to_owned(),
            requests: requests.parse().ok()?,
            tokens: tokens.parse().ok()?,
            cents: super::settings::parse_dollars(dollars)?,
            finished: finished.parse().ok()?,
        }),
        _ => None,
    }
}

/// The price lines a checkpoint writes after the tripwire line's siblings.
const PRICE_PREFIXES: [&str; 4] = ["spend ", "finished ", "started ", "skills "];

/// Parse a joined costs block.
///
/// # Errors
/// Refuses a block whose first line is not the agent rows' header.
pub fn parse_costs(text: &str) -> Result<(Costs, Vec<String>), String> {
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some(ROWS_HEADER) {
        return Err("the first line is not the agent rows' header".to_owned());
    }
    let mut costs = Costs::default();
    let mut bad = Vec::new();
    for line in lines {
        if line.trim().is_empty() || PRICE_PREFIXES.iter().any(|p| line.starts_with(p)) {
            continue;
        }
        if let Some(row) = parse_row(line) {
            costs.rows.push(row);
        } else if let Some(driver) = parse_driver(line) {
            costs.driver.push(driver);
        } else if let Some(context) = parse_context_line(line) {
            costs.context = Some(context);
        } else if let Some(trip) = parse_trip_line(line) {
            costs.tripwire = Some(trip);
        } else if let Some(id) = parse_transcript_line(line) {
            costs.transcript = Some(id.to_owned());
        } else if let Some(date) = parse_prices_read_line(line) {
            costs.prices_read = Some(date);
        } else {
            bad.push(line.to_owned());
        }
    }
    Ok((costs, bad))
}

/// One session's blocks, read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Session {
    pub key: String,
    /// The session's number, from its agent rows.
    pub number: Option<u32>,
    /// `None` when the block is missing or unreadable.
    pub timeline: Option<Vec<Entry>>,
    pub anomalies: Vec<Anomaly>,
    pub costs: Option<Costs>,
    /// The comment ids each block was joined from, by block name.
    pub comments: BTreeMap<String, Vec<String>>,
    pub faults: Vec<Fault>,
}

impl Session {
    /// Whether any block of the session could not be read.
    #[must_use]
    pub fn has_unreadable(&self) -> bool {
        self.faults.iter().any(|fault| fault.unreadable)
    }
}

const BAD_LINES_SHOWN: usize = 3;

fn bad_lines_fault(key: &str, name: &str, bad: &[String]) -> Option<Fault> {
    if bad.is_empty() {
        return None;
    }
    let shown: Vec<String> = bad
        .iter()
        .take(BAD_LINES_SHOWN)
        .map(|line| format!("`{}`", one_line(line).chars().take(80).collect::<String>()))
        .collect();
    let more = bad.len().saturating_sub(BAD_LINES_SHOWN);
    let tail = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    Some(Fault::new(
        key,
        name,
        format!(
            "{} line(s) match no writer's grammar and were not counted: {}{tail}",
            bad.len(),
            shown.join(", ")
        ),
        false,
    ))
}

/// Read one session's joined blocks. `faults` are the session's faults from
/// [`gather`]; a block it could not join is reported there.
#[must_use]
pub fn parse_session(key: &str, blocks: &BTreeMap<String, Joined>, faults: &[Fault]) -> Session {
    let mut session = Session {
        key: key.to_owned(),
        faults: faults.to_vec(),
        ..Session::default()
    };
    let unreadable = |name: &str| {
        faults
            .iter()
            .any(|fault| fault.block == name && fault.unreadable)
    };
    for (name, joined) in blocks {
        session
            .comments
            .insert(name.clone(), joined.comments.clone());
    }
    match blocks.get("timeline") {
        Some(joined) => {
            let (entries, bad) = parse_timeline(&joined.text);
            session
                .faults
                .extend(bad_lines_fault(key, "timeline", &bad));
            session.timeline = Some(entries);
        }
        None if !unreadable("timeline") => session.faults.push(Fault::new(
            key,
            "timeline",
            "no timeline comment: the session logged nothing or never checkpointed",
            true,
        )),
        None => {}
    }
    if let Some(joined) = blocks.get("anomalies") {
        let (entries, bad) = parse_anomalies(&joined.text);
        session
            .faults
            .extend(bad_lines_fault(key, "anomalies", &bad));
        session.anomalies = entries;
    }
    match blocks.get("costs") {
        Some(joined) => match parse_costs(&joined.text) {
            Ok((costs, bad)) => {
                session.faults.extend(bad_lines_fault(key, "costs", &bad));
                session.number = costs
                    .rows
                    .iter()
                    .find_map(|row| {
                        row.key
                            .strip_prefix(&format!("{key}."))
                            .and_then(|n| n.parse().ok())
                    })
                    .or_else(|| {
                        costs
                            .rows
                            .iter()
                            .find(|row| row.role == "session")
                            .and_then(|row| row.item.parse().ok())
                    });
                session.costs = Some(costs);
            }
            Err(why) => {
                session
                    .faults
                    .push(Fault::new(key, "costs", format!("malformed: {why}"), true));
            }
        },
        None if !unreadable("costs") => session.faults.push(Fault::new(
            key,
            "costs",
            "no costs comment: the session never finished a priced checkpoint",
            true,
        )),
        None => {}
    }
    session
}

/// Read every gathered session, oldest first (session keys sort by time).
#[must_use]
pub fn parse_sessions(gathered: &Gathered) -> Vec<Session> {
    gathered
        .sessions
        .iter()
        .map(|(key, blocks)| {
            let faults: Vec<Fault> = gathered
                .faults
                .iter()
                .filter(|fault| &fault.session == key)
                .cloned()
                .collect();
            parse_session(key, blocks, &faults)
        })
        .collect()
}

#[cfg(test)]
mod tests;
