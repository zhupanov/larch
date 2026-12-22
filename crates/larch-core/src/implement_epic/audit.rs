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

use super::blocks::{COMMENT_NAMES, comment_marker, parse_comment, parse_marker};
use super::cost::{
    AGENTS_HEADER, AGENTS_TABLE, CHECKPOINTS_TABLE, DRAINS_TABLE, ROWS_HEADER, SESSION_TABLE,
    TripLine, cli::KEY_PREFIX, parse_context_line, parse_dollars4, parse_prices_read_line,
    parse_recorded_late_line, parse_transcript_line, parse_trip_line,
};
use super::forge::Comment;
use super::table::one_line;
pub use super::timeline::{Entry, parse_timeline};
pub use crate::audit_epic_run::read::evidence::{anomaly_id, block_id};
use std::collections::{BTreeMap, BTreeSet};

/// Whether `text` is a session key: the compact UTC time its run started,
/// `YYYYMMDDTHHMMSSZ`, or a protocol-2 session id, that time with `-` and
/// four lowercase hex digits (#9157).
#[must_use]
pub fn is_session_key(text: &str) -> bool {
    super::ledger::is_start_key(text) || super::ledger::is_session_id(text)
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
    #[must_use]
    pub fn new(session: &str, block: &str, why: impl Into<String>, unreadable: bool) -> Self {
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

/// A marked session comment whose author the forge does not trust.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Ignored {
    pub comment: String,
    pub author: String,
    /// `timeline`, `anomalies`, or `costs`.
    pub block: String,
}

/// What [`gather`] found among an epic's comments.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Gathered {
    /// Joined blocks by session key, then block name.
    pub sessions: BTreeMap<String, BTreeMap<String, Joined>>,
    pub faults: Vec<Fault>,
    pub ignored: Vec<Ignored>,
    /// The authors of the trusted, valid session comments: a marker alone, on a
    /// comment that can't be read, or whose session key or part number no writer
    /// gives, adds none.
    pub accounts: BTreeSet<String>,
}

impl Gathered {
    /// The ids of the ignored comments.
    #[must_use]
    pub fn ignored_ids(&self) -> Vec<String> {
        self.ignored
            .iter()
            .map(|ignored| ignored.comment.clone())
            .collect()
    }
}

/// The session-comment name a comment's first line marks, if any.
#[must_use]
pub fn marked_name(body: &str) -> Option<&'static str> {
    COMMENT_NAMES
        .into_iter()
        .find(|name| body.starts_with(&format!("<!-- implement-epic:{name}:")))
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
            gathered.ignored.push(Ignored {
                comment: comment.id.clone(),
                author: comment.author.clone(),
                block: name.to_owned(),
            });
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
        // `parse_marker` also reads part numbers no writer gives, such as 0.
        let odd = if !is_session_key(&key) {
            Some("names no session key".to_owned())
        } else if first != comment_marker(name, &key, part) {
            Some(format!("gives part {part} in a form no writer uses"))
        } else {
            None
        };
        if let Some(why) = odd {
            let why = format!("comment {} {why}", comment.id);
            gathered.faults.push(Fault::new(&session, name, why, true));
            continue;
        }
        gathered.accounts.insert(comment.author.clone());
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

/// One agent row of a costs block, from version 58's rows or protocol 2's
/// `table agents`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CostRow {
    /// `<session key>` for the loop driver, `<session key>.<n>` for the
    /// session's agents, `cli:<step>:<role>:<round>:<reviewer>:<attempt>:<status>`
    /// for a panel CLI call (#9183).
    pub key: String,
    pub item: String,
    pub role: String,
    pub requests: u64,
    pub first: String,
    pub last: String,
    /// Ten-thousandths of a dollar: a version-58 row's cents as written, times 100.
    pub cost: u64,
    pub description: String,
    /// Every column of the agents table by name, as written; a column the
    /// row's form lacks reads `-` (unknown).
    pub columns: BTreeMap<String, String>,
}

impl CostRow {
    /// A column by its header name; `-` when the row's form has none.
    #[must_use]
    pub fn column(&self, name: &str) -> &str {
        self.columns.get(name).map_or("-", String::as_str)
    }
}

/// Ten-thousandths of a dollar as cents, rounded half up.
#[must_use]
pub const fn to_cents(cost: u64) -> u64 {
    cost.saturating_add(50) / 100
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
    /// Protocol 2's `table session` rows, each by column name.
    pub session: Vec<BTreeMap<String, String>>,
    /// Protocol 2's `table checkpoints` rows, each by column name.
    pub checkpoints: Vec<BTreeMap<String, String>>,
    /// Protocol 2's `table drains` rows, each by column name.
    pub drains: Vec<BTreeMap<String, String>>,
    /// When `record-session` recorded the session from its transcripts.
    pub recorded_late: Option<String>,
    /// The larch the session ran: version, projection and source (#9153).
    pub skill: Option<[String; 3]>,
    /// The loop driver row's interval (#9158).
    pub driver_interval: Option<super::cost::driver::IntervalLine>,
}

impl Costs {
    /// The session's own row of `table session`, keyed `<key>.<n>`.
    #[must_use]
    pub fn session_row(&self, key: &str) -> Option<&BTreeMap<String, String>> {
        let prefix = format!("{key}.");
        self.session.iter().find(|row| {
            row.get("session")
                .is_some_and(|session| session.starts_with(&prefix))
        })
    }
}

/// Read a named table part's rows by its header's column names; a row whose
/// cell count is not the header's is bad.
pub(crate) fn named_rows(part: &[&str], bad: &mut Vec<String>) -> Vec<BTreeMap<String, String>> {
    let header: Vec<&str> = part
        .first()
        .map_or_default(|line| line.split('\t').collect());
    let mut rows = Vec::new();
    for line in part.iter().skip(1) {
        let cells: Vec<&str> = line.split('\t').collect();
        if cells.len() == header.len() {
            rows.push(
                header
                    .iter()
                    .zip(cells)
                    .map(|(name, cell)| ((*name).to_owned(), cell.to_owned()))
                    .collect(),
            );
        } else {
            bad.push((*line).to_owned());
        }
    }
    rows
}

/// The columns both row forms carry that the audit reads.
const REQUIRED: [&str; 8] = [
    "key",
    "item",
    "role",
    "requests",
    "first",
    "last",
    "cost",
    "description",
];

/// Columns that hold a whole number in every row that has them.
const NUMBERS: [&str; 16] = [
    "requests",
    "over_200k",
    "peak",
    "input",
    "output",
    "cache_read",
    "write_5m",
    "write_1h",
    "rewrites",
    "starts",
    "notices",
    "rewritten",
    "to_150k",
    "to_200k",
    "to_250k",
    "past_250k",
];

/// The context bands, which a panel CLI call's `cli:` row leaves `-` (#9183).
const BANDS: [&str; 4] = ["to_150k", "to_200k", "to_250k", "past_250k"];

/// Read one row against `header`'s columns. Version 58's rows (`old`) carry
/// their cost in cents; protocol 2's in dollars to 4 places.
fn parse_row(header: &[&str], line: &str, old: bool) -> Option<CostRow> {
    let cells: Vec<&str> = line.split('\t').collect();
    if cells.len() != header.len() {
        return None;
    }
    let mut columns: BTreeMap<String, String> = AGENTS_HEADER
        .split('\t')
        .map(|name| (name.to_owned(), "-".to_owned()))
        .collect();
    let cli = header
        .iter()
        .zip(&cells)
        .any(|(name, cell)| *name == "key" && cell.starts_with(KEY_PREFIX));
    for (name, cell) in header.iter().zip(&cells) {
        let unbanded = cli && BANDS.contains(name) && *cell == "-";
        if NUMBERS.contains(name) && !unbanded {
            cell.parse::<u64>().ok()?;
        }
        columns.insert((*name).to_owned(), (*cell).to_owned());
    }
    let cell = |name: &str| columns.get(name).cloned().unwrap_or_default();
    let cost = if old {
        super::settings::parse_dollars(&cell("cost"))?.checked_mul(100)?
    } else {
        parse_dollars4(&cell("cost"))?
    };
    Some(CostRow {
        key: cell("key"),
        item: cell("item"),
        role: cell("role"),
        requests: cell("requests").parse().ok()?,
        first: cell("first"),
        last: cell("last"),
        cost,
        description: cell("description"),
        columns,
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

/// The price lines a checkpoint writes after the tripwire line's siblings,
/// protocol 2's `loop` line among them (#9155).
const PRICE_PREFIXES: [&str; 7] = [
    "spend ",
    "loop ",
    "session ",
    "finished ",
    "started ",
    "skills ",
    "steps ",
];

/// One part of a costs block, its lines unread.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CostPart<'a> {
    /// Protocol 2's `table <name>`: the header, then the rows.
    Table { name: &'a str, lines: Vec<&'a str> },
    /// A line outside a table; `alone` when blank lines or the block's ends
    /// enclose it.
    Line { text: &'a str, alone: bool },
}

/// Split a costs block into its parts, and whether version 58 wrote it: its
/// first line is then [`ROWS_HEADER`], which is no part, and every line after
/// it is a [`CostPart::Line`].
#[must_use]
pub fn cost_parts(text: &str) -> (bool, Vec<CostPart<'_>>) {
    let all: Vec<&str> = text.lines().collect();
    let blank = |line: Option<&&str>| line.is_none_or(|line| line.trim().is_empty());
    let old = all
        .first()
        .is_some_and(|line| line.trim_end() == ROWS_HEADER);
    let mut parts = Vec::new();
    let mut at = usize::from(old);
    while let Some(line) = all.get(at) {
        at += 1;
        if let Some(name) = line.trim_end().strip_prefix("table ").filter(|_| !old) {
            let start = at;
            while !blank(all.get(at)) {
                at += 1;
            }
            parts.push(CostPart::Table {
                name,
                lines: all[start..at].to_vec(),
            });
        } else if !line.trim().is_empty() {
            let before = at.checked_sub(2).and_then(|index| all.get(index));
            parts.push(CostPart::Line {
                text: line,
                alone: blank(before) && blank(all.get(at)),
            });
        }
    }
    (old, parts)
}

/// Parse a joined costs block, version 58's or protocol 2's.
///
/// Version 58's first line is its agent rows' header. Protocol 2's parts are
/// separated by blank lines: a table part (`table <name>`, a header, rows) is
/// found by name and read by column name, and every other part is one tagged
/// line. A table or column the reader doesn't know is skipped.
///
/// # Errors
/// Refuses a block in neither form, and an agents table lacking a column
/// the audit reads.
pub fn parse_costs(text: &str) -> Result<(Costs, Vec<String>), String> {
    let (old, parts) = cost_parts(text);
    let old_header: Vec<&str> = ROWS_HEADER.split('\t').collect();
    let mut costs = Costs::default();
    let mut bad = Vec::new();
    let mut agents = false;
    for part in parts {
        let (name, part) = match part {
            CostPart::Table { name, lines } => (name, lines),
            CostPart::Line { text, .. } => {
                match parse_row(&old_header, text, true).filter(|_| old) {
                    Some(row) => costs.rows.push(row),
                    None => tagged_line(text, &mut costs, &mut bad),
                }
                continue;
            }
        };
        let table = format!("table {name}");
        let slot = match table.as_str() {
            SESSION_TABLE => Some(&mut costs.session),
            CHECKPOINTS_TABLE => Some(&mut costs.checkpoints),
            DRAINS_TABLE => Some(&mut costs.drains),
            _ => None,
        };
        if let Some(slot) = slot {
            *slot = named_rows(&part, &mut bad);
            continue;
        }
        if table != AGENTS_TABLE {
            continue;
        }
        agents = true;
        let header: Vec<&str> = part
            .first()
            .map_or_default(|line| line.split('\t').collect());
        if let Some(missing) = REQUIRED.iter().find(|name| !header.contains(name)) {
            return Err(format!("the agents table has no `{missing}` column"));
        }
        for row in part.iter().skip(1) {
            match parse_row(&header, row, false) {
                Some(row) => costs.rows.push(row),
                None => bad.push((*row).to_owned()),
            }
        }
    }
    if !old && !agents {
        return Err(
            "the first line is not version 58's agent rows' header, and no `table agents` part is there"
                .to_owned(),
        );
    }
    Ok((costs, bad))
}

/// Read one line outside the agent rows: a driver, context, tripwire,
/// transcript, prices, `recorded-late`, `skill`, or `driver-interval` line;
/// any other is bad.
pub(crate) fn tagged_line(line: &str, costs: &mut Costs, bad: &mut Vec<String>) {
    if line.trim().is_empty() || PRICE_PREFIXES.iter().any(|p| line.starts_with(p)) {
        return;
    }
    if let Some(driver) = parse_driver(line) {
        costs.driver.push(driver);
    } else if let Some(context) = parse_context_line(line) {
        costs.context = Some(context);
    } else if let Some(trip) = parse_trip_line(line) {
        costs.tripwire = Some(trip);
    } else if let Some(id) = parse_transcript_line(line) {
        costs.transcript = Some(id.to_owned());
    } else if let Some(date) = parse_prices_read_line(line) {
        costs.prices_read = Some(date);
    } else if let Some(time) = parse_recorded_late_line(line) {
        costs.recorded_late = Some(time);
    } else if let Some(skill) = super::version::parse_skill_line(line) {
        costs.skill = Some(skill);
    } else if let Some(interval) = super::cost::driver::parse_interval_line(line) {
        costs.driver_interval = Some(interval);
    } else {
        bad.push(line.to_owned());
    }
}

/// One session's blocks, read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Session {
    pub key: String,
    /// The session's number, from its agent rows.
    pub number: Option<u32>,
    /// `None` when the block is unreadable, or missing with no readable
    /// costs comment. A session whose costs read and that logged nothing
    /// has an empty timeline.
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

/// The fault quoting the first bad lines of a block, if it has any.
#[must_use]
pub fn bad_lines_fault(key: &str, name: &str, bad: &[String]) -> Option<Fault> {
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
    let costs_read = blocks.get("costs").map(|joined| parse_costs(&joined.text));
    match blocks.get("timeline") {
        Some(joined) => {
            let (entries, bad) = parse_timeline(&joined.text);
            session
                .faults
                .extend(bad_lines_fault(key, "timeline", &bad));
            session.timeline = Some(entries);
        }
        // A checkpoint skips an empty timeline comment, so a session whose
        // readable costs show it checkpointed logged nothing (#9396). A
        // timeline `gather` could not read stays unread.
        None if !unreadable("timeline") && matches!(costs_read, Some(Ok(_))) => {
            session.timeline = Some(Vec::new());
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
    match costs_read {
        Some(Ok((costs, bad))) => {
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
        Some(Err(why)) => {
            session
                .faults
                .push(Fault::new(key, "costs", format!("malformed: {why}"), true));
        }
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
