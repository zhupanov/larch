//! *Across sessions*: the tables that read the run as a sequence of sessions.

use super::{
    ending::{Drain, Ending, Signs, ending, tripwire},
    helpers::{UNKNOWN, shown_amount, sum_amount},
    page::{Cell, Column, Page, TableRow},
    run::{RUN_LABEL, Row, Run, STATE_FILE, cell, is_driver},
    sentences,
    timeline::owner_start,
};
use crate::implement_epic::cost::Amount;
use crate::{
    audit_epic_run::read::{
        AGENTS_FILE, SESSIONS_FILE, TIMELINE_FILE,
        evidence::{anomaly_id, block_id},
    },
    implement_epic::table::StepState,
};
use std::collections::{BTreeMap, BTreeSet};

/// A step that shows in this many sessions' timelines has stalled.
pub const STALL_SESSIONS: usize = 3;
/// The kind of the drivers' cost rows, and of a row with no item.
const RUN_KIND: &str = "run";
const UNKNOWN_KIND: &str = "unknown step";
/// The cells a cost row keeps when another of its cells was malformed.
const NAMES: [&str; 4] = ["session", "agent", "item", "role"];
/// The evidence id of the epic's state block.
const STATE_ID: &str = "state";

/// A normalized anomaly text: lower case, digit runs as `#`, single spaces.
#[must_use]
pub fn normalize_anomaly(what: &str) -> String {
    let mut text = String::new();
    let mut digits = false;
    for character in what.to_lowercase().chars() {
        if character.is_ascii_digit() {
            if !digits {
                text.push('#');
            }
            digits = true;
            continue;
        }
        digits = false;
        text.push(character);
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Write the section.
pub fn write(run: &Run, driver_context: u64, page: &mut Page<'_>) {
    page.heading(2, "Across sessions");
    let sessions = run.rows(SESSIONS_FILE);
    if sessions.is_empty() {
        page.text(sentences::NO_SESSIONS);
        return;
    }
    let across = Across {
        run,
        sessions: sessions
            .iter()
            .map(|row| {
                let (ended, why) = ended(run, row, driver_context);
                Ended {
                    key: cell(row, "session"),
                    ending: ended,
                    why,
                }
            })
            .collect(),
    };
    across.endings(page);
    across.anomalies(page);
    across.redone(page);
    across.stalled(page);
    across.tripwires(page);
    across.costs(page);
}

/// How the session of `row` ended. Its place is among the epic's sessions,
/// not the selected ones, so that no selection changes it.
fn ended(run: &Run, row: &Row, driver_context: u64) -> (Ending, String) {
    let session = cell(row, "session");
    let costs = run.costs_lines(session);
    let drain = if cell(row, "protocol") == "1" {
        costs.and_then(|costs| Drain::of_protocol_1(costs, driver_context))
    } else {
        run.rows("drains.tsv")
            .iter()
            .find(|drain| cell(drain, "session") == session)
            .map(|drain| Drain::At {
                time: cell(drain, "time").to_owned(),
                tokens: cell(drain, "context").to_owned(),
            })
    };
    let state = run.whole(STATE_FILE);
    let limit = run
        .limit
        .as_ref()
        .filter(|kept| kept.started.iter().collect::<BTreeSet<_>>().len() == kept.limit.n)
        .filter(|_| !state.is_empty() && !state.iter().any(|row| is_in(row, &UNDER_WAY)))
        .map(|kept| kept.limit.n);
    ending(&Signs {
        unreadable: run.is_unreadable(session, None),
        last: run.epic_sessions.last().map(String::as_str) == Some(session),
        open: run.facts.open,
        trip: costs.and_then(|costs| costs.tripwire.as_ref()),
        drain,
        limit,
    })
}

/// The states of a step a `--limit` run waits for.
const UNDER_WAY: [StepState; 3] = [StepState::Doing, StepState::Review, StepState::Agreed];
/// The states in which a step's cost no longer grows, or hasn't begun to.
const SETTLED: [StepState; 3] = [StepState::Done, StepState::Dropped, StepState::Todo];

fn is_in(row: &Row, states: &[StepState]) -> bool {
    StepState::parse(cell(row, "state")).is_some_and(|state| states.contains(&state))
}

/// Whether a timeline row starts an owner: protocol 1's `own <n>` phase, or
/// protocol 2's note `own <n>: <reason>`.
fn starts_owner(row: &Row) -> bool {
    owner_start(cell(row, "phase"), cell(row, "text")).is_some()
}

/// A session, and how it ended.
struct Ended<'a> {
    key: &'a str,
    ending: Ending,
    why: String,
}

/// One anomaly, with the text it is grouped by.
struct Seen<'a> {
    normalized: String,
    session: &'a str,
    what: &'a str,
    id: String,
}

struct Across<'a> {
    run: &'a Run,
    /// The selected sessions, in order.
    sessions: Vec<Ended<'a>>,
}

impl<'a> Across<'a> {
    /// Those of `ids` that `read` lists as evidence.
    fn listed(&self, ids: impl IntoIterator<Item = String>) -> Vec<String> {
        ids.into_iter()
            .filter(|id| self.run.has_evidence(id))
            .collect()
    }

    /// The step lines of `session`'s own timeline.
    fn lines(&self, session: &'a str) -> impl Iterator<Item = &'a Row> + use<'a> {
        self.run
            .whole(TIMELINE_FILE)
            .iter()
            .filter(move |row| cell(row, "session") == session && cell(row, "label") != RUN_LABEL)
    }

    fn endings(&self, page: &mut Page<'_>) {
        page.heading(3, "How each session ended");
        let rows: Vec<TableRow> = self
            .sessions
            .iter()
            .map(|session| {
                let state = [Ending::Done, Ending::Limit]
                    .contains(&session.ending)
                    .then(|| STATE_ID.to_owned());
                let blocks = ["costs", "timeline"].map(|block| block_id(block, session.key));
                TableRow {
                    cells: vec![
                        Cell::code(session.key),
                        Cell::text(session.ending.as_str()),
                        Cell::text(&session.why),
                    ],
                    evidence: self.listed(blocks.into_iter().chain(state)),
                }
            })
            .collect();
        page.table(
            &[
                Column::key("Session"),
                Column::new("Ended"),
                Column::new("Why"),
            ],
            &rows,
        );
    }

    /// The anomalies by normalized text, in the order each was first seen.
    fn groups(&self) -> Vec<Vec<Seen<'a>>> {
        let mut groups: Vec<Vec<Seen<'a>>> = Vec::new();
        for row in self.run.rows("anomalies.tsv") {
            let (session, what) = (cell(row, "session"), cell(row, "what"));
            let seen = Seen {
                normalized: normalize_anomaly(what),
                session,
                what,
                id: anomaly_id(session, cell(row, "anomaly")),
            };
            match groups
                .iter_mut()
                .find(|group| group[0].normalized == seen.normalized)
            {
                Some(group) => group.push(seen),
                None => groups.push(vec![seen]),
            }
        }
        groups
    }

    fn anomalies(&self, page: &mut Page<'_>) {
        page.heading(3, "Recurring anomalies");
        let (mut recurring, mut single) = (Vec::new(), Vec::new());
        for group in self.groups() {
            let first = &group[0];
            let sessions: BTreeSet<&str> = group.iter().map(|seen| seen.session).collect();
            let (rows, count) = if sessions.len() > 1 {
                (&mut recurring, sessions.len())
            } else {
                (&mut single, group.len())
            };
            let what = Cell::text(first.what).told_by(first.normalized.clone());
            let (count, session) = (Cell::text(count.to_string()), Cell::code(first.session));
            rows.push(TableRow {
                cells: if sessions.len() > 1 {
                    vec![what, count, session]
                } else {
                    vec![what, session, count]
                },
                evidence: group.iter().map(|seen| seen.id.clone()).collect(),
            });
        }
        if recurring.is_empty() {
            page.text(sentences::NO_RECURRING);
        } else {
            page.table(
                &[
                    Column::key("Anomaly"),
                    Column::new("Sessions"),
                    Column::new("First seen"),
                ],
                &recurring,
            );
        }
        if !single.is_empty() {
            page.text("Seen in a single session (not a trend):");
            page.table(
                &[
                    Column::key("Anomaly"),
                    Column::new("Session"),
                    Column::new("Times"),
                ],
                &single,
            );
        }
    }

    fn redone(&self, page: &mut Page<'_>) {
        page.heading(3, "Work redone after a drain or a broken session");
        let (mut rows, mut unknown) = (Vec::new(), Vec::new());
        for pair in self.run.epic_sessions.windows(2) {
            let of = |key: &String| self.sessions.iter().find(|session| session.key == key);
            let (Some(first), Some(second)) = (of(&pair[0]), of(&pair[1])) else {
                continue;
            };
            if ![Ending::Drained, Ending::Broken].contains(&first.ending) {
                continue;
            }
            let after = Cell::code(first.key).then(&format!(" ({})", first.ending.as_str()));
            let timelines = [first, second].map(|session| block_id("timeline", session.key));
            if self.run.is_unreadable(first.key, Some("timeline")) {
                unknown.push(format!(
                    "- After {}: cannot tell, its timeline is missing or unreadable (`{}`).",
                    after.shown(),
                    timelines[0]
                ));
                continue;
            }
            let steps = |landed: bool| -> BTreeSet<&str> {
                self.lines(first.key)
                    .filter(|row| !landed || ["merged", "end"].contains(&cell(row, "phase")))
                    .map(|row| cell(row, "label"))
                    .collect()
            };
            let (seen, landed) = (steps(false), steps(true));
            let mut starts: BTreeMap<&str, usize> = BTreeMap::new();
            for row in self.lines(second.key).filter(|row| starts_owner(row)) {
                let step = cell(row, "label");
                if seen.contains(step) && !landed.contains(step) {
                    let start = starts.entry(step).or_default();
                    *start += 1;
                    let mut redone_in = Cell::code(second.key);
                    if *start > 1 {
                        redone_in = redone_in.told_by(format!("{} ({start})", second.key));
                    }
                    rows.push(TableRow {
                        cells: vec![
                            Cell::text(step),
                            after.clone(),
                            redone_in,
                            Cell::text(format!("{}: {}", cell(row, "phase"), cell(row, "text"))),
                        ],
                        evidence: self.listed(timelines.clone()),
                    });
                }
            }
        }
        if rows.is_empty() && unknown.is_empty() {
            page.text(sentences::NO_REDONE);
        }
        if !rows.is_empty() {
            page.table(
                &[
                    Column::key("Step"),
                    Column::new("After"),
                    Column::key("Redone in"),
                    Column::new("Owner line"),
                ],
                &rows,
            );
        }
        if !unknown.is_empty() {
            page.text(&unknown.join("\n"));
        }
    }

    fn stalled(&self, page: &mut Page<'_>) {
        page.heading(3, "Steps seen in 3 or more sessions");
        let mut seen: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for session in &self.sessions {
            let steps: BTreeSet<&str> = self
                .lines(session.key)
                .map(|row| cell(row, "label"))
                .collect();
            for step in steps {
                seen.entry(step).or_default().push(session.key);
            }
        }
        let state = self.run.whole(STATE_FILE);
        let rows: Vec<TableRow> = seen
            .into_iter()
            .filter(|(_, sessions)| sessions.len() >= STALL_SESSIONS)
            .map(|(step, sessions)| {
                let last = state.iter().find(|row| cell(row, "step") == step);
                TableRow {
                    cells: vec![
                        Cell::text(step),
                        Cell::codes(&sessions),
                        Cell::text(last.map_or(UNKNOWN, |row| cell(row, "state"))),
                    ],
                    evidence: self.listed(
                        sessions
                            .iter()
                            .map(|session| block_id("timeline", session))
                            .chain([STATE_ID.to_owned()]),
                    ),
                }
            })
            .collect();
        if rows.is_empty() {
            page.text(sentences::NO_STALLED);
            return;
        }
        page.table(
            &[
                Column::key("Step"),
                Column::new("Sessions"),
                Column::new("Final state"),
            ],
            &rows,
        );
    }

    fn tripwires(&self, page: &mut Page<'_>) {
        page.heading(3, "Tripwire");
        let rows: Vec<TableRow> = self
            .sessions
            .iter()
            .map(|session| {
                let costs = self.run.costs_lines(session.key);
                TableRow {
                    cells: vec![
                        Cell::code(session.key),
                        Cell::text(tripwire(costs.and_then(|costs| costs.tripwire.as_ref()))),
                    ],
                    evidence: self.listed([block_id("costs", session.key)]),
                }
            })
            .collect();
        page.table(&[Column::key("Session"), Column::new("Tripwire")], &rows);
    }

    /// The cost rows of each kind of step, by the epic's final state table.
    /// The drivers come first: a session agent's item is its number, which a
    /// step may have as its name.
    fn by_kind(&self, rows: &'a [Row]) -> BTreeMap<&'a str, Vec<&'a Row>> {
        let kinds: BTreeMap<&str, &str> = self
            .run
            .whole(STATE_FILE)
            .iter()
            .map(|row| (cell(row, "step"), cell(row, "kind")))
            .collect();
        let mut by_kind: BTreeMap<&str, Vec<&Row>> = BTreeMap::new();
        for row in rows {
            let item = cell(row, "item");
            let kind = if is_driver(row) || item == UNKNOWN {
                RUN_KIND
            } else {
                kinds.get(item).copied().unwrap_or(UNKNOWN_KIND)
            };
            by_kind.entry(kind).or_default().push(row);
        }
        by_kind
    }

    fn costs(&self, page: &mut Page<'_>) {
        page.heading(3, "Cost by step kind");
        let by_kind = self.by_kind(self.run.rows(AGENTS_FILE));
        let once = self.by_kind(self.run.once());
        if by_kind.is_empty() {
            page.text(sentences::NO_COSTS);
            return;
        }
        // The loop driver's row is always written, so a session with no whole
        // row has lost its agents table. A whole row records at least its
        // description.
        let is_read = |session: &str| {
            self.run.rows(AGENTS_FILE).iter().any(|row| {
                cell(row, "session") == session
                    && row
                        .iter()
                        .any(|(name, cell)| !NAMES.contains(&name.as_str()) && cell != UNKNOWN)
            })
        };
        let evidence = |kind: &str, sessions: &[&str]| {
            let state = (kind != RUN_KIND).then(|| STATE_ID.to_owned());
            let costs = sessions.iter().map(|session| block_id("costs", session));
            self.listed(costs.chain(state))
        };
        let columns: Vec<Column> = std::iter::once(Column::key("Kind"))
            .chain(
                self.sessions
                    .iter()
                    .map(|session| Column::session(session.key, session.key)),
            )
            .chain([Column::new("Total")])
            .collect();
        let rows: Vec<TableRow> = by_kind
            .into_iter()
            .map(|(kind, charged)| {
                let mut cells = vec![Cell::text(kind)];
                let mut paid = Vec::new();
                let mut whole = true;
                for session in &self.sessions {
                    let own: Vec<&Row> = charged
                        .iter()
                        .copied()
                        .filter(|row| cell(row, "session") == session.key)
                        .collect();
                    let recorded = sum_amount(own.iter().copied(), "cost");
                    if recorded.is_some() {
                        paid.push(session.key);
                    }
                    let paid_in = if own.is_empty() && is_read(session.key) {
                        Some(Amount::ZERO)
                    } else {
                        recorded
                    };
                    // A session's unread cost is missing from the total too.
                    let short = self.run.is_short(session.key);
                    whole &= paid_in.is_some() && !short;
                    let paid_in = if short {
                        Some(paid_in.unwrap_or_default().lacking())
                    } else {
                        paid_in
                    };
                    cells.push(
                        Cell::text(shown_amount(paid_in))
                            .resting_on(evidence(kind, &[session.key])),
                    );
                }
                let counted = once.get(kind).into_iter().flatten().copied();
                let total = sum_amount(counted, "cost")
                    .map(|total| if whole { total } else { total.lacking() });
                cells.push(Cell::text(shown_amount(total)));
                TableRow {
                    cells,
                    evidence: evidence(kind, &paid),
                }
            })
            .collect();
        page.table(&columns, &rows);
        page.text(sentences::STEP_KINDS);
        let open = self
            .run
            .rows(STATE_FILE)
            .iter()
            .filter(|row| !is_in(row, &SETTLED))
            .count();
        if open > 0 {
            page.text(&format!(
                "{open} step(s) are still under way, so their cost is not final."
            ));
            page.summary(
                "Steps under way",
                &open.to_string(),
                &self.listed([STATE_ID.to_owned()]),
            );
        }
    }
}
