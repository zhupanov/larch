//! *Sessions*: one row a session, and with more than one a row for them all.

use super::{
    helpers::{
        UNKNOWN, code, count, dollars, fold, known, money, over, secs, sum_count, sum_dollars,
    },
    page::{Cell, Column, Page, TableRow},
    run::{Row, Run, Writer, cell},
    sentences,
};
use crate::audit_epic_run::read::{SESSIONS_FILE, evidence::block_id};

/// Protocol 1's sessions, as *Recorded* names them.
const PROTOCOL_1: &str = "protocol 1";
const LATE: &str = "recorded late";

const LEGEND: &str = "*Over 200k*: requests sent with more than 200,000 tokens of context, and their share. *Written again*: requests that wrote their context to the cache again after it lapsed. The averages are the tripwire's, dollars a step, as the session recorded them; *Targets counted*, the skill-step targets the tripwire set the skill steps' dollars against; *Average a target*, those dollars over them; both - with no skill step's spend and in a record from before the columns.";
const LATE_LEGEND: &str = "*Recorded late*: written by record-session after the session ended without its last checkpoint, from its transcripts: its tripwire figures are those of its last checkpoint, - for a session no checkpoint recorded.";
const PROTOCOL_1_LEGEND: &str = "*Protocol 1*: a record from before larch recorded a session row: its requests and dollars are its cost rows' sums, and what it never recorded is -.";

/// The columns after the key.
const COLUMNS: [&str; 16] = [
    "Started",
    "Ended",
    "Skill",
    "Recorded",
    "Requests",
    "Over 200k",
    "Written again",
    "Driver",
    "Agents",
    "Total",
    "Steps finished",
    "Average finished",
    "Steps started",
    "Average started",
    "Targets counted",
    "Average a target",
];

/// Write the section.
pub fn write(run: &Run, page: &mut Page<'_>) {
    page.heading(2, "Sessions");
    let sessions = run.rows(SESSIONS_FILE);
    if sessions.is_empty() {
        page.text(sentences::NO_SESSIONS);
        return;
    }
    let columns: Vec<Column> = std::iter::once(Column::key("Session"))
        .chain(COLUMNS.map(Column::new))
        .collect();
    let mut rows: Vec<TableRow> = sessions.iter().map(|row| session_row(run, row)).collect();
    if rows.len() > 1 {
        rows.push(TableRow {
            cells: all_cells(sessions),
            evidence: rows.iter().flat_map(|row| row.evidence.clone()).collect(),
        });
    }
    page.table(&columns, &rows);
    page.text(LEGEND);
    for (recorded_as, legend) in [(LATE, LATE_LEGEND), (PROTOCOL_1, PROTOCOL_1_LEGEND)] {
        if sessions.iter().any(|row| recorded(run, row) == recorded_as) {
            page.text(legend);
        }
    }
    let notes: Vec<String> = sessions
        .iter()
        .filter(|row| cell(row, "note") != UNKNOWN)
        .map(|row| {
            format!(
                "- {}: {}",
                code(cell(row, "session")),
                fold(cell(row, "note"))
            )
        })
        .collect();
    if !notes.is_empty() {
        page.text("Each session's note:");
        page.text(&notes.join("\n"));
    }
}

/// How the session's record came to be; `-` with no costs comment.
fn recorded(run: &Run, row: &Row) -> &'static str {
    match run.writer(cell(row, "session")) {
        None => UNKNOWN,
        Some(_) if cell(row, "protocol") == "1" => PROTOCOL_1,
        Some(Writer::Late) => LATE,
        Some(Writer::Checkpoint) => "in a run",
    }
}

fn session_row(run: &Run, row: &Row) -> TableRow {
    let session = cell(row, "session");
    let text = |column: &str| Cell::text(cell(row, column));
    let spent = |column: &str| Cell::text(known(dollars(row, column), money));
    let evidence = block_id("costs", session);
    TableRow {
        cells: vec![
            Cell::code(session),
            text("started"),
            text("ended"),
            Cell::code(cell(row, "version")),
            Cell::text(recorded(run, row)),
            text("requests"),
            over_200k(std::slice::from_ref(row)),
            text("rewrites"),
            spent("driver"),
            spent("agents"),
            spent("total"),
            text("steps_finished"),
            spent("average_finished"),
            text("steps_started"),
            spent("average_started"),
            text("targets_counted"),
            spent("average_targets"),
        ],
        evidence: Some(evidence)
            .filter(|id| run.has_evidence(id))
            .into_iter()
            .collect(),
    }
}

/// The requests over 200,000 tokens, of the sessions that recorded them:
/// another's requests would make the share too small.
fn over_200k(sessions: &[Row]) -> Cell {
    let recorded = || {
        sessions
            .iter()
            .filter(|row| count(row, "over200k").is_some() && count(row, "requests").is_some())
    };
    Cell::text(known(sum_count(recorded(), "over200k"), |large| {
        over(large, sum_count(recorded(), "requests").unwrap_or(0))
    }))
}

fn all_cells(sessions: &[Row]) -> Vec<Cell> {
    let unknown = || Cell::text(UNKNOWN);
    let times = |column: &'static str| {
        sessions
            .iter()
            .map(move |row| cell(row, column))
            .filter(|time| *time != UNKNOWN)
    };
    let counted = |column: &str| Cell::text(known(sum_count(sessions, column), |n| n.to_string()));
    let spent = |column: &str| Cell::text(known(sum_dollars(sessions, column), money));
    vec![
        Cell::text("all"),
        Cell::text(
            times("started")
                .min_by_key(|time| secs(time))
                .unwrap_or(UNKNOWN),
        ),
        Cell::text(
            times("ended")
                .max_by_key(|time| secs(time))
                .unwrap_or(UNKNOWN),
        ),
        unknown(),
        unknown(),
        counted("requests"),
        over_200k(sessions),
        counted("rewrites"),
        spent("driver"),
        spent("agents"),
        spent("total"),
        counted("steps_finished"),
        unknown(),
        counted("steps_started"),
        unknown(),
        unknown(),
        unknown(),
    ]
}
