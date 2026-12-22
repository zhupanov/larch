//! A session's costs comment, version 58's or protocol 2's, as rows of
//! named cells.
//!
//! The block's parts, its tagged lines and its tables' cells come from
//! `/implement-epic`'s own reader. What differs is what the audit does with
//! a gap: a column the table lacks, or a figure the loop driver's row leaves
//! `-`, stays `-` (not recorded), where a checkpoint that adds up spending
//! refuses it.

use crate::implement_epic::{
    audit::{CostPart, Costs, cost_parts, named_rows, tagged_line},
    cost::{
        AGENTS_TABLE, CHECKPOINTS_TABLE, DRAINS_TABLE, LOOP_AGENT, ROWS_HEADER, SESSION_TABLE,
        cli::KEY_PREFIX, driver::ROLE as LOOP_ROLE, parse_dollars4,
    },
    parse_utc,
    settings::{dollars, parse_dollars},
};
use std::collections::BTreeMap;

/// One table row: its cells by column name.
pub type Row = BTreeMap<String, String>;

/// `agents.tsv`'s columns after `session`, each with the recorded column it
/// comes from.
pub const AGENT_COLUMNS: [(&str, &str); 28] = [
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
];

/// The first words of the tagged lines the reader knows: one of these in
/// another form is a bad line, any other word another writer's line.
const KNOWN_TAGS: [&str; 9] = [
    "table",
    "driver",
    "context",
    "tripwire",
    "transcript",
    "prices",
    "recorded-late",
    "skill",
    "driver-interval",
];

/// A costs comment, read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionCosts {
    /// Whether version 58 wrote it.
    pub old: bool,
    /// The agents table's rows, `agent` and `role` named by the row's key.
    pub agents: Vec<Row>,
    /// The session's own row of `table session`.
    pub own: Option<Row>,
    /// The loop driver's row of `table session`.
    pub loop_driver: Option<Row>,
    pub checkpoints: Vec<Row>,
    pub drains: Vec<Row>,
    /// The tagged lines.
    pub lines: Costs,
}

/// A row's cell; `-` when its table lacks the column.
#[must_use]
pub fn cell<'a>(row: &'a Row, name: &str) -> &'a str {
    row.get(name).map_or("-", String::as_str)
}

fn is_count(text: &str) -> bool {
    text.parse::<u64>().is_ok()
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

/// Whether the loop driver's row, the session's own agents or a CLI call
/// writes `key` in the block of `session`.
fn is_row_key(key: &str, session: &str) -> bool {
    key == session
        || key.starts_with(KEY_PREFIX)
        || key
            .strip_prefix(session)
            .and_then(|rest| rest.strip_prefix('.'))
            .is_some_and(|number| number.parse::<u32>().is_ok())
}

/// Read one agents row; `None` for a line no writer produces.
fn agent_row(header: &[&str], line: &str, session: &str, old: bool) -> Option<Row> {
    let mut row = named_rows(&[&header.join("\t"), line], &mut Vec::new()).pop()?;
    let key = row.get("key").cloned();
    if key.as_ref().is_some_and(|key| !is_row_key(key, session)) {
        return None;
    }
    let is_loop = key.as_deref() == Some(session);
    let good = row.iter().all(|(name, cell)| {
        let unknown = cell == "-";
        match name.as_str() {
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
                        parse_dollars(cell).is_some()
                    } else {
                        parse_dollars4(cell).is_some()
                    }
            }
            "first" | "last" => is_time(cell),
            "written_at" => is_written_at(cell),
            "first_id" | "last_id" => is_encoded_id(cell),
            _ => !cell.trim().is_empty(),
        }
    });
    if !good {
        return None;
    }
    if is_loop {
        row.insert("agent".to_owned(), LOOP_AGENT.to_owned());
        row.insert("role".to_owned(), LOOP_ROLE.to_owned());
    } else if let Some(key) = key.filter(|key| key.starts_with(KEY_PREFIX)) {
        row.insert("agent".to_owned(), key);
    }
    Some(row)
}

/// Read a session, checkpoints or drains table: a row with an empty cell, or
/// a figure that is neither a number nor `-`, is bad.
fn figure_rows(lines: &[&str], bad: &mut Vec<String>) -> Vec<Row> {
    let Some((header, rows)) = lines.split_first() else {
        return Vec::new();
    };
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
                    | "average_skills" | "dollars" => cell == "-" || parse_dollars4(cell).is_some(),
                    "first" | "last" | "time" => is_time(cell),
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

/// Read the joined costs block of `session`, and the lines no writer produces.
///
/// # Errors
/// Refuses a block in neither version's form.
pub fn read_costs(session: &str, text: &str) -> Result<(SessionCosts, Vec<String>), String> {
    let (old, parts) = cost_parts(text);
    let old_header: Vec<&str> = ROWS_HEADER.split('\t').collect();
    let mut costs = SessionCosts {
        old,
        ..SessionCosts::default()
    };
    let mut bad = Vec::new();
    let mut agents = old;
    for part in parts {
        let (name, lines) = match part {
            CostPart::Table { name, lines } => (format!("table {name}"), lines),
            CostPart::Line { text, alone } => {
                if old && let Some(row) = agent_row(&old_header, text, session, true) {
                    costs.agents.push(row);
                } else {
                    let mut unread = Vec::new();
                    tagged_line(text, &mut costs.lines, &mut unread);
                    if old || !alone || !is_other_tag(text) {
                        bad.extend(unread);
                    }
                }
                continue;
            }
        };
        match name.as_str() {
            AGENTS_TABLE => {
                agents = true;
                let Some((header, rows)) = lines.split_first() else {
                    continue;
                };
                let header: Vec<&str> = header.split('\t').collect();
                for line in rows {
                    match agent_row(&header, line, session, false) {
                        Some(row) => costs.agents.push(row),
                        None => bad.push((*line).to_owned()),
                    }
                }
            }
            SESSION_TABLE => {
                for row in figure_rows(&lines, &mut bad) {
                    let key = cell(&row, "session").to_owned();
                    if key == session {
                        costs.loop_driver.get_or_insert(row);
                    } else if is_row_key(&key, session) {
                        costs.own.get_or_insert(row);
                    } else {
                        bad.push(format!("the session table's row `{key}`"));
                    }
                }
            }
            CHECKPOINTS_TABLE => costs.checkpoints.extend(figure_rows(&lines, &mut bad)),
            DRAINS_TABLE => costs.drains.extend(figure_rows(&lines, &mut bad)),
            _ => {}
        }
    }
    if !agents {
        return Err(
            "the first line is not version 58's agent rows' header, and no `table agents` part is there"
                .to_owned(),
        );
    }
    Ok((costs, bad))
}

/// Ten-thousandths of a dollar, to 4 places.
fn dollars4(cost: u64) -> String {
    format!("{}.{:04}", cost / 10_000, cost % 10_000)
}

/// A column's sum over `rows`; `-` when none recorded it.
fn sum<'a>(
    rows: impl IntoIterator<Item = &'a Row>,
    column: &str,
    parse: impl Fn(&str) -> Option<u64>,
    write: impl Fn(u64) -> String,
) -> String {
    rows.into_iter()
        .filter_map(|row| parse(cell(row, column)))
        .reduce(u64::saturating_add)
        .map_or_else(|| "-".to_owned(), write)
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
            let rows = || costs.agents.iter();
            let drives = |row: &&Row| cell(row, "key") == session || cell(row, "role") == "session";
            if let Some(ended) = rows().filter_map(|row| parse_utc(cell(row, "last"))).max() {
                figures.insert("ended", crate::implement_epic::utc_seconds(ended));
            }
            figures.insert(
                "requests",
                sum(rows(), "requests", count, |n| n.to_string()),
            );
            for (name, rows) in [
                ("driver", rows().filter(drives).collect::<Vec<_>>()),
                ("agents", rows().filter(|row| !drives(row)).collect()),
                ("total", rows().collect()),
            ] {
                // A record with rows but none of this kind cost nothing.
                let none = rows.is_empty() && !costs.agents.is_empty();
                let figure = if none {
                    dollars(0)
                } else {
                    sum(rows, "cost", parse_dollars, dollars)
                };
                figures.insert(name, figure);
            }
        }
    } else if let Some(costs) = costs {
        if let Some(interval) = &costs.lines.driver_interval {
            figures.insert("loop", interval.loop_id.clone());
        }
        let number = costs.agents.iter().find_map(|row| {
            (cell(row, "role") == "session")
                .then(|| cell(row, "key").strip_prefix(session)?.strip_prefix('.'))
                .flatten()
        });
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
            let both = |column: &str, parse: fn(&str) -> Option<u64>, write: fn(u64) -> String| {
                if cell(own, column) == "-" {
                    return dash();
                }
                sum(
                    std::iter::once(own).chain(&costs.loop_driver),
                    column,
                    parse,
                    write,
                )
            };
            for (name, column) in [
                ("requests", "requests"),
                ("over200k", "over_200k"),
                ("rewrites", "written_again"),
            ] {
                figures.insert(name, both(column, count, |n| n.to_string()));
            }
            figures.insert("total", both("total", parse_dollars4, dollars4));
            let driver = parse_dollars4(cell(own, "driver")).map(|driver| {
                let looped = costs
                    .loop_driver
                    .as_ref()
                    .and_then(|row| parse_dollars4(cell(row, "total")));
                dollars4(driver.saturating_add(looped.unwrap_or(0)))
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
                    dollars(line.cents),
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
    use super::{AGENT_COLUMNS, is_encoded_id, is_other_tag, is_written_at};
    use crate::implement_epic::cost::AGENTS_HEADER;

    #[test]
    fn every_recorded_agent_column_has_its_short_name() {
        let mut recorded: Vec<&str> = AGENTS_HEADER.split('\t').skip(1).collect();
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
