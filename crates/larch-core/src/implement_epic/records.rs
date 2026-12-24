//! The records `/implement-epic` leaves on an epic, read back: its sessions'
//! `timeline`, `anomalies`, and `costs` comments ([`super::blocks`]).
//!
//! * [`gather`] keeps only trusted comments (the forge decides trust: write
//!   access on GitHub, the run account's notes on GitLab), joins the parts of
//!   one complete publication in order, and reports a missing part, a repeated
//!   part of a comment older than publications, and an unfinished replacement
//!   as a [`Fault`].
//! * [`parse_anomalies`] and [`parse_costs`] read a joined block against the
//!   grammar its writer uses, and return each line no writer produces.
//!   [`super::timeline`] reads the timeline.
//!
//! `/audit-epic-run` reads the runs with these, and so do the checkpoint, the
//! ledger, the cost table and `record-session`. Comment text is untrusted
//! data: it is parsed against fixed grammars, never interpreted.

use super::blocks::{
    COMMENT_NAMES, Publication, comment_marker, parse_comment, parse_marker, read_publication,
};
use super::cost::{
    AGENTS_HEADER, AGENTS_TABLE, Amount, CHECKPOINTS_TABLE, DRAINS_TABLE, ROWS_HEADER,
    SESSION_TABLE, TripLine, cli::KEY_PREFIX, parse_context_line, parse_dollars4,
    parse_missing_line, parse_prices_read_line, parse_recorded_late_line, parse_transcript_line,
    parse_trip_line,
};
use super::forge::Comment;
use super::table::one_line;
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
    /// Whether it is a replacement cut short, which writing the block again
    /// completes.
    pub unfinished: bool,
}

impl Fault {
    #[must_use]
    pub fn new(session: &str, block: &str, why: impl Into<String>, unreadable: bool) -> Self {
        Self {
            session: session.to_owned(),
            block: block.to_owned(),
            why: one_line(&why.into()),
            unreadable,
            unfinished: false,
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

/// The session-comment name a comment's first line marks, if any.
#[must_use]
pub fn marked_name(body: &str) -> Option<&'static str> {
    COMMENT_NAMES
        .into_iter()
        .find(|name| body.starts_with(&format!("<!-- implement-epic:{name}:")))
}

/// One trusted part of a session block.
struct SessionPart {
    comment: String,
    content: String,
    publication: Option<Publication>,
}

/// One block's parts by number, the first copy of each, the faults of the
/// other copies, and the comments that can't be read, by part number.
#[derive(Default)]
struct Slots {
    parts: BTreeMap<usize, SessionPart>,
    repeats: Vec<Fault>,
    broken: Vec<(usize, Fault)>,
}

impl Slots {
    /// The block's current text, part 1 deciding what it is. A part 1 of a
    /// publication needs that publication's other parts, and any other part is
    /// left over from an older one. A part 1 older than publications is joined
    /// with every part, none of which may be a publication's.
    ///
    /// Gives `None` when the current publication is empty: it retired the
    /// block. A comment that can't be read is a fault, but not one left over
    /// from an older publication once the current one is complete.
    fn join(self, key: &str, name: &str) -> (Option<Joined>, Vec<Fault>) {
        let mut broken = self.broken;
        let faults = |broken: Vec<(usize, Fault)>| broken.into_iter().map(|(_, fault)| fault);
        if self.parts.is_empty() {
            return (None, faults(broken).collect());
        }
        let publication = self.parts.get(&1).and_then(|part| part.publication.clone());
        let last = self.parts.keys().max().copied().unwrap_or(1);
        let count = publication.as_ref().map_or(last, |found| found.parts);
        let replacing = self.parts.values().any(|part| part.publication.is_some());
        let mut joined = Joined::default();
        for number in 1..=count {
            let part = self.parts.get(&number);
            let Some(part) = part.filter(|part| part.publication == publication) else {
                let why = if replacing {
                    format!(
                        "its replacement is incomplete at part {number}: writing the comment again completes it"
                    )
                } else {
                    format!("part {number} is missing, so the block cannot be joined")
                };
                let mut fault = Fault::new(key, name, why, true);
                fault.unfinished = replacing;
                return (None, faults(broken).chain([fault]).collect());
            };
            joined.text.push_str(&part.content);
            joined.comments.push(part.comment.clone());
        }
        if publication.is_some() {
            broken.retain(|(part, _)| *part <= count);
            let joined = (!joined.text.is_empty()).then_some(joined);
            return (joined, faults(broken).collect());
        }
        (Some(joined), faults(broken).chain(self.repeats).collect())
    }
}

/// Gather the per-session blocks from an epic's comments, oldest first.
///
/// Comments by untrusted authors are ignored and listed. A part that repeats
/// keeps the first copy, as a checkpoint edits the first it finds. A block
/// with no complete publication, or whose older parts do not run 1, 2, ...
/// without a gap, is unreadable. An empty publication gives no block, and a
/// session with neither a block nor a fault is not there.
#[must_use]
pub fn gather(comments: &[Comment]) -> Gathered {
    let mut gathered = Gathered::default();
    let mut parts: BTreeMap<(String, String), Slots> = BTreeMap::new();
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
        let marked = parse_marker(name, first).filter(|(key, _)| is_session_key(key));
        let session = marked
            .as_ref()
            .map_or_else(|| "-".to_owned(), |(key, _)| key.clone());
        // A fault of a part a writer numbered waits for the block's other parts.
        let numbered = marked.filter(|(key, part)| first == comment_marker(name, key, *part));
        let mut broken = |why: String| {
            let fault = Fault::new(&session, name, why, true);
            match &numbered {
                Some((key, part)) => parts
                    .entry((key.clone(), name.to_owned()))
                    .or_default()
                    .broken
                    .push((*part, fault)),
                None => gathered.faults.push(fault),
            }
        };
        let Some((key, part, content)) = parse_comment(name, &comment.body) else {
            broken(format!(
                "comment {} has no closed fenced block after its marker",
                comment.id
            ));
            continue;
        };
        let publication = read_publication(name, &comment.body);
        // `parse_marker` also reads part numbers no writer gives, such as 0.
        let odd = if !is_session_key(&key) {
            Some("names no session key".to_owned())
        } else if first != comment_marker(name, &key, part) {
            Some(format!("gives part {part} in a form no writer uses"))
        } else {
            publication.as_ref().err().cloned()
        };
        if let Some(why) = odd {
            broken(format!("comment {} {why}", comment.id));
            continue;
        }
        gathered.accounts.insert(comment.author.clone());
        let slot = parts.entry((key.clone(), name.to_owned())).or_default();
        if slot.parts.contains_key(&part) {
            slot.repeats.push(Fault::new(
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
        slot.parts.insert(
            part,
            SessionPart {
                comment: comment.id.clone(),
                content,
                publication: publication.ok().flatten(),
            },
        );
    }
    for ((key, name), slot) in parts {
        let (joined, faults) = slot.join(&key, &name);
        gathered.faults.extend(faults);
        if let Some(joined) = joined {
            let blocks = gathered.sessions.entry(key).or_default();
            blocks.insert(name, joined);
        }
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
    pub cost: Amount,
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
    pub cents: Amount,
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
    /// What the figures lack: the item it belongs to, `-` for any, and what.
    pub missing: Vec<(String, String)>,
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
    /// Whether they lack what may be any step's (#9526).
    #[must_use]
    pub fn is_short(&self) -> bool {
        self.missing.iter().any(|(item, _)| item == "-")
    }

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
        Amount::parse(&cell("cost"), |cost| {
            super::settings::parse_dollars(cost)?.checked_mul(100)
        })?
    } else {
        Amount::parse(&cell("cost"), parse_dollars4)?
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
    let words = super::cost::figure_words(line);
    match words
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["driver", last, requests, tokens, dollars, finished] => Some(DriverLine {
            last: (*last).to_owned(),
            requests: requests.parse().ok()?,
            tokens: tokens.parse().ok()?,
            cents: Amount::parse(dollars, super::settings::parse_dollars)?,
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
    } else if let Some(missing) = parse_missing_line(line) {
        costs.missing.push(missing);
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

#[cfg(test)]
mod tests;
