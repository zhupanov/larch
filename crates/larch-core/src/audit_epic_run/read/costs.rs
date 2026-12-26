//! A session's costs comment, version 58's or protocol 2's, as rows of
//! named cells.
//!
//! The block's parts, its tagged lines and its tables' cells come from
//! `/implement-epic`'s own reader. What differs is what the audit does with
//! a gap: a column the table lacks, or a figure the loop driver's row leaves
//! `-`, stays `-` (not recorded), where a checkpoint that adds up spending
//! refuses it.

use super::{super::figures::helpers::sum_amount, split_table};
use crate::implement_epic::{
    cost::{
        AGENTS_TABLE, Amount, CHECKPOINTS_TABLE, DRAINS_TABLE, LOOP_AGENT, ROWS_HEADER,
        SESSION_TABLE, cli::is_cli_key, driver::ROLE as LOOP_ROLE, parse_dollars4, prices::Billing,
    },
    parse_utc,
    records::{CostPart, Costs, cost_parts, named_rows, tagged_line},
    settings::{dollars, parse_dollars},
};
use std::collections::BTreeMap;

/// One table row: its cells by column name.
pub type Row = BTreeMap<String, String>;

/// `agents.tsv`'s columns after `session`, each with the recorded column it
/// comes from.
pub const AGENT_COLUMNS: [(&str, &str); 29] = [
    ("agent", "agent"),
    ("item", "item"),
    ("role", "role"),
    ("model", "model"),
    ("requests", "requests"),
    ("over200k", "over_200k"),
    ("peak", "peak"),
    ("input", "input"),
    ("output", "output"),
    ("read", "cache_read"),
    ("write5m", "write_5m"),
    ("write1h", "write_1h"),
    ("rewrites", "rewrites"),
    ("rewritten", "rewritten"),
    ("starts", "starts"),
    ("first", "first"),
    ("last", "last"),
    ("cost", "cost"),
    ("description", "description"),
    ("notices", "notices"),
    ("to150k", "to_150k"),
    ("to200k", "to_200k"),
    ("to250k", "to_250k"),
    ("past250k", "past_250k"),
    ("opening", "opening"),
    ("written_at", "written_at"),
    ("first_id", "first_id"),
    ("last_id", "last_id"),
    ("billing", "billing"),
];

/// The first words of the tagged lines the reader knows: one of these in
/// another form is a bad line, any other word another writer's line.
const KNOWN_TAGS: [&str; 10] = [
    "table",
    "driver",
    "context",
    "tripwire",
    "missing",
    "transcript",
    "prices",
    "recorded-late",
    "skill",
    "driver-interval",
];

/// The cells that say whose cost an agents row is.
const NAMES: [&str; 4] = ["key", "agent", "item", "role"];

/// The tables every protocol-2 costs comment holds; it has a drains table
/// only when the session drained.
const REQUIRED_TABLES: [&str; 3] = [AGENTS_TABLE, SESSION_TABLE, CHECKPOINTS_TABLE];

/// A costs comment, read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionCosts {
    /// Whether version 58 wrote it.
    pub old: bool,
    /// The agents table's rows, `agent` and `role` named by the row's key.
    pub agents: Vec<Row>,
    /// The rows with a malformed cell, their [`NAMES`] alone: whose cost is
    /// unknown.
    pub unread: Vec<Row>,
    /// The session's own row of `table session`.
    pub own: Option<Row>,
    /// The loop driver's row of `table session`.
    pub loop_driver: Option<Row>,
    pub checkpoints: Vec<Row>,
    pub drains: Vec<Row>,
    /// The tagged lines.
    pub lines: Costs,
}

impl SessionCosts {
    /// The agents table's rows, then those whose figures are unknown.
    pub fn charged(&self) -> impl Iterator<Item = &Row> {
        self.agents.iter().chain(&self.unread)
    }

    /// Add what [`agent_row`] made of a line; whether that was a whole row.
    fn charge(&mut self, row: Result<Row, Option<Row>>) -> bool {
        match row {
            Ok(row) => {
                self.agents.push(row);
                true
            }
            Err(unread) => {
                self.unread.extend(unread);
                false
            }
        }
    }

    /// Whether it gave any record: a row of any table, or a tagged line.
    #[must_use]
    pub fn has_record(&self) -> bool {
        !self.agents.is_empty()
            || self.own.is_some()
            || self.loop_driver.is_some()
            || !self.checkpoints.is_empty()
            || !self.drains.is_empty()
            || self.lines != Costs::default()
    }
}

/// What [`read_costs`] made of a costs comment.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CostsRead {
    pub costs: SessionCosts,
    /// The lines no writer produces.
    pub bad: Vec<String>,
    /// Why each missing or malformed table gave no row.
    pub broken: Vec<String>,
}

/// A row's cell; `-` when its table lacks the column.
#[must_use]
pub fn cell<'a>(row: &'a Row, name: &str) -> &'a str {
    row.get(name).map_or("-", String::as_str)
}

fn is_count(text: &str) -> bool {
    text.parse::<u64>().is_ok()
}

/// A figure of dollars to 4 places, `≥ <figure>`, or `?` (#9526).
fn is_amount(text: &str) -> bool {
    Amount::parse(text, |text| {
        parse_dollars4(text).or_else(|| parse_dollars(text))
    })
    .is_some()
}

fn is_time(text: &str) -> bool {
    text == "-" || parse_utc(text).is_some()
}

/// `-`, or a request id as [`crate::implement_epic::cost::encode_id`] writes it.
fn is_encoded_id(text: &str) -> bool {
    let mut bytes = text.bytes();
    let hex = |bytes: &mut std::str::Bytes<'_>| {
        bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte))
    };
    while let Some(byte) = bytes.next() {
        let good = match byte {
            b'%' => hex(&mut bytes) && hex(&mut bytes),
            _ => byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'),
        };
        if !good {
            return false;
        }
    }
    !text.is_empty()
}

/// `-`, or comma-separated `<UTC|->/<tokens>`.
fn is_written_at(text: &str) -> bool {
    text == "-"
        || text.split(',').all(|item| {
            item.split_once('/')
                .is_some_and(|(time, tokens)| is_time(time) && is_count(tokens))
        })
}

/// Whether `key` is `<session>.<n>`, the key of the session's own rows.
fn is_own_key(key: &str, session: &str) -> bool {
    key.strip_prefix(session)
        .and_then(|rest| rest.strip_prefix('.'))
        .is_some_and(|text| {
            text.parse::<u32>()
                .is_ok_and(|number| number > 0 && number.to_string() == text)
        })
}

/// The session's number, by the key of its agent's own row; `None` for any
/// other row.
fn session_number<'a>(row: &'a Row, session: &str) -> Option<&'a str> {
    (cell(row, "role") == "session")
        .then(|| cell(row, "key").strip_prefix(session)?.strip_prefix('.'))
        .flatten()
}

/// Read one agents row. A line no writer produces is an error: its [`NAMES`]
/// alone when only another cell is malformed, else `None`.
fn agent_row(header: &[&str], line: &str, session: &str, old: bool) -> Result<Row, Option<Row>> {
    let mut row = named_rows(&[&header.join("\t"), line], &mut Vec::new())
        .pop()
        .ok_or(None)?;
    let key = row.get("key").cloned();
    if key
        .as_ref()
        .is_some_and(|key| key != session && !is_own_key(key, session) && (old || !is_cli_key(key)))
    {
        return Err(None);
    }
    let is_loop = key.as_deref() == Some(session);
    let is_good = |name: &str, cell: &str| {
        let unknown = cell == "-";
        match name {
            "requests" | "over_200k" | "peak" | "input" | "output" | "cache_read" | "write_5m"
            | "write_1h" | "rewrites" | "rewritten" | "starts" => {
                is_count(cell) || (is_loop && unknown)
            }
            "notices" | "to_150k" | "to_200k" | "to_250k" | "past_250k" | "opening" => {
                is_count(cell) || unknown
            }
            "cost" => {
                (is_loop && unknown)
                    || if old {
                        Amount::parse(cell, parse_dollars).is_some()
                    } else {
                        is_amount(cell)
                    }
            }
            "first" | "last" => is_time(cell),
            "written_at" => is_written_at(cell),
            "first_id" | "last_id" => is_encoded_id(cell),
            "billing" => unknown || Billing::parse(cell).is_some(),
            _ => !cell.trim().is_empty(),
        }
    };
    let good = row.iter().all(|(name, cell)| is_good(name, cell));
    if !good {
        // Without them, no telling what the cost was for.
        if !["item", "role"]
            .iter()
            .all(|name| row.get(*name).is_some_and(|cell| is_good(name, cell)))
        {
            return Err(None);
        }
        row.retain(|name, cell| NAMES.contains(&name.as_str()) && is_good(name, cell));
    }
    if is_loop {
        row.insert("agent".to_owned(), LOOP_AGENT.to_owned());
        row.insert("role".to_owned(), LOOP_ROLE.to_owned());
    } else if let Some(key) = key.filter(|key| is_cli_key(key)) {
        row.insert("agent".to_owned(), key);
    }
    if good { Ok(row) } else { Err(Some(row)) }
}

/// Read a session, checkpoints or drains table: a row whose `session` cell
/// is no `good_key`, one with an empty cell, or a figure that is neither a
/// number nor `-`, is bad.
fn figure_rows(
    (header, rows): (&str, &[&str]),
    good_key: impl Fn(&str) -> bool,
    bad: &mut Vec<String>,
) -> Vec<Row> {
    let mut good = Vec::new();
    for line in rows {
        let row = named_rows(&[header, line], &mut Vec::new())
            .pop()
            .filter(|row| {
                row.iter().all(|(name, cell)| match name.as_str() {
                    "requests" | "over_200k" | "written_again" | "steps_finished"
                    | "steps_started" | "targets_counted" | "context" | "finished" => {
                        cell == "-" || is_count(cell)
                    }
                    "driver" | "agents" | "total" | "average_finished" | "average_started"
                    | "average_skills" | "dollars" => cell == "-" || is_amount(cell),
                    "first" | "last" | "time" => is_time(cell),
                    "session" => good_key(cell),
                    _ => !cell.trim().is_empty(),
                })
            });
        match row {
            Some(row) => good.push(row),
            None => bad.push((*line).to_owned()),
        }
    }
    good
}

/// Whether a one-line part of protocol 2 is another writer's tagged line:
/// a lowercase word the reader doesn't know, then its fields.
fn is_other_tag(line: &str) -> bool {
    let Some((tag, rest)) = line.split_once(' ') else {
        return false;
    };
    !rest.trim().is_empty()
        && !line.contains('\t')
        && !KNOWN_TAGS.contains(&tag)
        && tag.starts_with(|first: char| first.is_ascii_lowercase())
        && tag
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// The number of a block's session agent, by its own row wherever the block
/// has it: the block's writer gives every numbered row the same one. A row
/// with a malformed figure gives it only when no whole one does.
fn block_number(parts: &[CostPart<'_>], session: &str, old: bool) -> Option<String> {
    let number = |header: &str, line: &str, whole: bool| {
        let header: Vec<&str> = header.split('\t').collect();
        let row = match agent_row(&header, line, session, old) {
            Err(unread) if !whole => unread?,
            row => row.ok()?,
        };
        session_number(&row, session).map(str::to_owned)
    };
    let first = |whole: bool| {
        parts.iter().find_map(|part| match part {
            CostPart::Table { name, lines } if format!("table {name}") == AGENTS_TABLE => {
                let (header, rows) = split_table(AGENTS_TABLE, lines, "key").ok()?;
                rows.iter().find_map(|line| number(header, line, whole))
            }
            CostPart::Line { text, .. } if old => number(ROWS_HEADER, text, whole),
            _ => None,
        })
    };
    first(true).or_else(|| first(false))
}

/// Read the joined costs block of `session`: every table and line that can be
/// read, beside what can't.
///
/// # Errors
/// Refuses a block in neither version's form: no agents table that can be
/// read, and no other record.
pub fn read_costs(session: &str, text: &str) -> Result<CostsRead, String> {
    let (old, parts) = cost_parts(text);
    let old_header: Vec<&str> = ROWS_HEADER.split('\t').collect();
    let mut costs = SessionCosts {
        old,
        ..SessionCosts::default()
    };
    let mut bad = Vec::new();
    let mut broken = Vec::new();
    let number = block_number(&parts, session, old);
    let own = |key: &str| {
        is_own_key(key, session)
            && number
                .as_ref()
                .is_none_or(|number| key == format!("{session}.{number}"))
    };
    let read_agent = |header: &[&str], line: &str| {
        let numbered = |row: &Row| {
            let key = cell(row, "key");
            !is_own_key(key, session) || own(key)
        };
        match agent_row(header, line, session, old) {
            Ok(row) if numbered(&row) => Ok(row),
            Ok(_) => Err(None),
            Err(unread) => Err(unread.filter(numbered)),
        }
    };
    let mut agents = old;
    let mut absent = if old {
        Vec::new()
    } else {
        REQUIRED_TABLES.to_vec()
    };
    for part in parts {
        let (name, lines) = match part {
            CostPart::Table { name, lines } => (format!("table {name}"), lines),
            CostPart::Line { text, alone } => {
                if old && costs.charge(read_agent(&old_header, text)) {
                    continue;
                }
                let mut unread = Vec::new();
                tagged_line(text, &mut costs.lines, &mut unread);
                if old || !alone || !is_other_tag(text) {
                    bad.extend(unread);
                }
                continue;
            }
        };
        absent.retain(|table| *table != name);
        let key = match name.as_str() {
            AGENTS_TABLE => "key",
            SESSION_TABLE | CHECKPOINTS_TABLE | DRAINS_TABLE => "session",
            _ => continue,
        };
        let table = match split_table(&name, &lines, key) {
            Ok(table) => table,
            Err(why) => {
                broken.push(why);
                continue;
            }
        };
        match name.as_str() {
            AGENTS_TABLE => {
                agents = true;
                let header: Vec<&str> = table.0.split('\t').collect();
                for line in table.1 {
                    if !costs.charge(read_agent(&header, line)) {
                        bad.push((*line).to_owned());
                    }
                }
            }
            SESSION_TABLE => {
                for row in figure_rows(table, |key| key == session || own(key), &mut bad) {
                    if cell(&row, "session") == session {
                        costs.loop_driver.get_or_insert(row);
                    } else {
                        costs.own.get_or_insert(row);
                    }
                }
            }
            CHECKPOINTS_TABLE => costs.checkpoints.extend(figure_rows(table, own, &mut bad)),
            _ => costs.drains.extend(figure_rows(table, own, &mut bad)),
        }
    }
    broken.extend(
        absent
            .iter()
            .map(|table| format!("no `{table}` part is there")),
    );
    if !agents && !costs.has_record() {
        return Err(format!(
            "the first line is not version 58's agent rows' header, and {}",
            broken.join("; ")
        ));
    }
    Ok(CostsRead { costs, bad, broken })
}

/// Ten-thousandths of a dollar, to 4 places.
pub(crate) fn dollars4(cost: u128) -> String {
    format!("{}.{:04}", cost / 10_000, cost % 10_000)
}

/// Ten-thousandths of a dollar, to the cent.
fn dollars2(cost: u128) -> String {
    dollars(u64::try_from(cost / 100).unwrap_or(u64::MAX))
}

/// A count's sum over `rows`; `-` when none recorded it.
fn sum<'a>(rows: impl IntoIterator<Item = &'a Row>, column: &str) -> String {
    rows.into_iter()
        .filter_map(|row| count(cell(row, column)))
        .reduce(u64::saturating_add)
        .map_or_else(|| "-".to_owned(), |sum| sum.to_string())
}

/// The sum of a column of dollars, of the kind its parts make it (#9526).
fn paid<'a>(
    rows: impl IntoIterator<Item = &'a Row>,
    column: &str,
    write: fn(u128) -> String,
) -> String {
    sum_amount(rows, column).map_or_else(|| "-".to_owned(), |sum| sum.show(write))
}

fn count(text: &str) -> Option<u64> {
    text.parse().ok()
}

/// The figures of `sessions.tsv` after `session` and `protocol`, in order.
#[must_use]
pub fn session_figures(session: &str, costs: Option<&SessionCosts>, old: bool) -> Vec<String> {
    let dash = || "-".to_owned();
    let mut figures: BTreeMap<&str, String> = BTreeMap::new();
    if old {
        if let Some(started) = crate::implement_epic::blocks::key_started(session) {
            figures.insert("started", started);
        }
        if let Some(costs) = costs {
            let rows = || costs.charged();
            let drives = |row: &&Row| cell(row, "key") == session || cell(row, "role") == "session";
            if let Some(ended) = rows().filter_map(|row| parse_utc(cell(row, "last"))).max() {
                figures.insert("ended", crate::implement_epic::utc_seconds(ended));
            }
            figures.insert("requests", sum(rows(), "requests"));
            for (name, rows) in [
                ("driver", rows().filter(drives).collect::<Vec<_>>()),
                ("agents", rows().filter(|row| !drives(row)).collect()),
                ("total", rows().collect()),
            ] {
                // A record with rows but none of this kind cost nothing.
                let none = rows.is_empty() && !costs.agents.is_empty();
                let session = rows.iter().any(|row| cell(row, "role") == "session");
                let sum = if none {
                    Some(Amount::ZERO)
                } else {
                    sum_amount(rows, "cost")
                };
                // The drivers' own rows say what each lacks.
                let whole = !costs.lines.is_short() || (name == "driver" && session);
                let sum = sum.map(|sum| if whole { sum } else { sum.lacking() });
                figures.insert(name, sum.map_or_else(dash, |sum| sum.show(dollars2)));
            }
        }
    } else if let Some(costs) = costs {
        if let Some(interval) = &costs.lines.driver_interval {
            figures.insert("loop", interval.loop_id.clone());
        }
        let number = costs
            .agents
            .iter()
            .find_map(|row| session_number(row, session));
        figures.insert("number", number.map_or_else(dash, str::to_owned));
        if let Some([version, projection, source]) = &costs.lines.skill {
            figures.insert("version", version.clone());
            figures.insert("projection", projection.clone());
            figures.insert("source", source.clone());
        }
        // Without the session's own row, the loop driver's alone would read
        // as the whole session's figures.
        if let Some(own) = &costs.own {
            for (name, column) in [
                ("started", "first"),
                ("ended", "last"),
                ("agents", "agents"),
                ("steps_finished", "steps_finished"),
                ("average_finished", "average_finished"),
                ("steps_started", "steps_started"),
                ("average_started", "average_started"),
                ("targets_counted", "targets_counted"),
                ("average_targets", "average_skills"),
                ("note", "note"),
            ] {
                figures.insert(name, cell(own, column).to_owned());
            }
            let both = || std::iter::once(own).chain(&costs.loop_driver);
            for (name, column) in [
                ("requests", "requests"),
                ("over200k", "over_200k"),
                ("rewrites", "written_again"),
            ] {
                if cell(own, column) != "-" {
                    figures.insert(name, sum(both(), column));
                }
            }
            if cell(own, "total") != "-" {
                figures.insert("total", paid(both(), "total", dollars4));
            }
            let amount = |row: &Row, column: &str| sum_amount([row], column);
            let driver = amount(own, "driver").map(|driver| {
                let looped = costs
                    .loop_driver
                    .as_ref()
                    .map(|row| amount(row, "total").unwrap_or(Amount::Unknown));
                driver.plus(looped.unwrap_or_default()).show(dollars4)
            });
            figures.insert("driver", driver.unwrap_or_else(dash));
        }
    }
    super::SESSION_COLUMNS[2..]
        .iter()
        .map(|name| figures.remove(name).unwrap_or_else(dash))
        .collect()
}

/// The checkpoints as recorded: `time requests context dollars finished`.
#[must_use]
pub fn checkpoint_rows(costs: &SessionCosts) -> Vec<Vec<String>> {
    if costs.old {
        return costs
            .lines
            .driver
            .iter()
            .map(|line| {
                vec![
                    line.last.clone(),
                    line.requests.to_string(),
                    line.tokens.to_string(),
                    line.cents
                        .show(|cents| dollars(u64::try_from(cents).unwrap_or(u64::MAX))),
                    line.finished.to_string(),
                ]
            })
            .collect();
    }
    costs
        .checkpoints
        .iter()
        .map(|row| {
            super::CHECKPOINT_COLUMNS[1..]
                .iter()
                .map(|name| cell(row, name).to_owned())
                .collect()
        })
        .collect()
}

/// The drains: `time context`. Version 58 recorded no time.
#[must_use]
pub fn drain_rows(costs: &SessionCosts) -> Vec<Vec<String>> {
    if costs.old {
        return costs
            .lines
            .context
            .filter(|(_, over)| *over)
            .map(|(tokens, _)| vec!["-".to_owned(), tokens.to_string()])
            .into_iter()
            .collect();
    }
    costs
        .drains
        .iter()
        .map(|row| {
            super::DRAIN_COLUMNS[1..]
                .iter()
                .map(|name| cell(row, name).to_owned())
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{AGENT_COLUMNS, is_encoded_id, is_other_tag, is_own_key, is_written_at};
    use crate::implement_epic::cost::AGENTS_HEADER;

    #[test]
    fn every_recorded_agent_column_has_its_short_name() {
        // `held_ids` serves a later pricing alone.
        let mut recorded: Vec<&str> = AGENTS_HEADER
            .split('\t')
            .skip(1)
            .filter(|column| *column != "held_ids")
            .collect();
        let mut read: Vec<&str> = AGENT_COLUMNS.iter().map(|(_, column)| *column).collect();
        recorded.sort_unstable();
        read.sort_unstable();
        assert_eq!(read, recorded);
    }

    #[test]
    fn cell_forms() {
        for good in ["-", "req_01Ab", "%2D", "a%20b"] {
            assert!(is_encoded_id(good), "{good}");
        }
        for bad in ["", "a b", "a%2", "a%zz"] {
            assert!(!is_encoded_id(bad), "{bad}");
        }
        for good in ["-", "-/12", "2026-01-02T03:04:05Z/12,-/3"] {
            assert!(is_written_at(good), "{good}");
        }
        for bad in ["", "12", "2026-01-02T03:04:05Z/", "soon/12"] {
            assert!(!is_written_at(bad), "{bad}");
        }
    }

    #[test]
    fn a_sessions_own_key_is_the_session_and_its_number() {
        assert!(is_own_key("k.1", "k") && is_own_key("k.12", "k"));
        for bad in ["k", "k.", "k.0", "k.01", "k.+1", "k.x", "j.1", "cli:junk"] {
            assert!(!is_own_key(bad, "k"), "{bad}");
        }
    }

    #[test]
    fn only_an_unknown_lowercase_word_with_fields_is_another_writers_line() {
        assert!(is_other_tag("later 1 2"));
        for bad in [
            "skill x",
            "table later",
            "later",
            "Later 1",
            "a\tb c",
            "- x",
        ] {
            assert!(!is_other_tag(bad), "{bad}");
        }
    }
}
