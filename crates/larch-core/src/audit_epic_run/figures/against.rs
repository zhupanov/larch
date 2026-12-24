//! *Session against session* (#9234): one table whose rows are figures and
//! whose columns are the sessions covered, those of `--beside` after this
//! run's.
//!
//! Each cell rests on its column's session alone, so that no figure one
//! session supports reads as a trend of several.

use super::helpers::{shown_amount, sum_amount};
use super::{
    cost::{is_call, only, spent},
    helpers::{UNKNOWN, count, dollars, each, float, known, mean, money, over, pct, sum_count},
    page::{Cell, Column, Page, TableRow},
    run::{Row, Run, STATE_FILE, Writer, cell, is_driver},
    sentences,
    sessions::recorded,
    steps::{Against, STATE_ID, is_reviewed, item},
};
use crate::audit_epic_run::read::{AGENTS_FILE, SESSIONS_FILE, evidence::block_id};
use std::collections::BTreeSet;

pub const HEADING: &str = "Session against session";

const LEGEND: &str = "A column a session, a row a figure; each cell rests on its column's session alone, so a trend takes the cells of two or more columns. *Skill* to *Total, dollars*, and *Steps finished* to *Average started*, are the session's row (Sessions). *Agents, the driver apart* are its cost rows but the drivers' and the CLI calls'; the four rows below it are theirs, *Agents past 150,000* those whose peak passed the fixer limit. *Agents, dollars* includes the CLI calls. *Items its agents were charged to* leaves out a session agent's number, which is no item. *Steps its agents worked* are the state's steps they were charged to, so a step that spans sessions counts in each. The rows from *Of them reviewed* down are quality figures of those steps: the state's latest, the run's, not what they were during that session. *Bugs its own review left against them* were found in the step they are against, *Bugs found against them afterwards* in another step or in none.";

/// The first of the rows that read the state, as every row after it does.
const FIRST_OF_STATE: &str = "Steps its agents worked";

/// Write the section.
pub fn write(run: &Run, beside: Option<&Run>, page: &mut Page<'_>) {
    page.heading(2, HEADING);
    let covered: Vec<Session<'_>> = Session::all(run, "")
        .chain(beside.into_iter().flat_map(|other| {
            let prefix = format!("{}:", other.facts.epic);
            Session::all(other, &prefix).collect::<Vec<_>>()
        }))
        .collect();
    if covered.len() < 2 {
        page.text(if covered.is_empty() {
            sentences::NO_SESSIONS
        } else {
            sentences::NOTHING_AGAINST
        });
        return;
    }
    page.text(LEGEND);
    if let Some(other) = beside {
        let epic = &other.facts.epic;
        page.text(&format!(
            "A column named `{epic}:<session>` is another epic's session (--beside), its quality figures from that epic's own state and found tables."
        ));
    }
    let columns: Vec<Column> = std::iter::once(Column::key("Figure"))
        .chain(
            covered
                .iter()
                .map(|session| Column::session(&session.name, &session.name)),
        )
        .collect();
    let figures: Vec<Vec<(&str, Cell)>> = covered.iter().map(Session::figures).collect();
    // A session with no evidence of its own is still one of its row's.
    let names: BTreeSet<String> = covered.iter().map(|session| session.name.clone()).collect();
    let mut of_state = false;
    let rows: Vec<TableRow> = figures[0]
        .iter()
        .enumerate()
        .map(|(index, (name, _))| {
            of_state |= *name == FIRST_OF_STATE;
            let mut cells = vec![Cell::text(*name).of_sessions(names.clone())];
            let mut evidence = Vec::new();
            for (session, figures) in covered.iter().zip(&figures) {
                let rests = session.evidence(of_state);
                for id in &rests {
                    if !evidence.contains(id) {
                        evidence.push(id.clone());
                    }
                }
                cells.push(figures[index].1.clone().resting_on(rests));
            }
            TableRow { cells, evidence }
        })
        .collect();
    page.table(&columns, &rows);
}

/// One column's session.
struct Session<'a> {
    run: &'a Run,
    row: &'a Row,
    key: &'a str,
    /// What its evidence ids stand after: nothing, or `<epic>:`.
    prefix: String,
    name: String,
    /// Its cost rows.
    rows: Vec<&'a Row>,
}

impl<'a> Session<'a> {
    fn all(run: &'a Run, prefix: &str) -> impl Iterator<Item = Self> {
        run.rows(SESSIONS_FILE).iter().map(move |row| {
            let key = cell(row, "session");
            Self {
                run,
                row,
                key,
                prefix: prefix.to_owned(),
                name: format!("{prefix}{key}"),
                rows: run
                    .rows(AGENTS_FILE)
                    .iter()
                    .filter(|row| cell(row, "session") == key)
                    .collect(),
            }
        })
    }

    /// Its costs comment, and for a figure of the state the state block, which
    /// holds the found table too.
    fn evidence(&self, of_state: bool) -> Vec<String> {
        std::iter::once(block_id("costs", self.key))
            .chain(of_state.then(|| STATE_ID.to_owned()))
            .filter(|id| self.run.has_evidence(id))
            .map(|id| format!("{}{id}", self.prefix))
            .collect()
    }

    /// Every figure, by its row's name, in the rows' order.
    fn figures(&self) -> Vec<(&'static str, Cell)> {
        let mut figures = self.recorded();
        figures.extend(self.agents());
        figures.extend(self.averages());
        figures.extend(self.quality());
        figures
    }

    fn text(&self, column: &str) -> Cell {
        Cell::text(cell(self.row, column))
    }

    fn money(&self, column: &str) -> Cell {
        Cell::text(shown_amount(sum_amount([self.row], column)))
    }

    /// The session row's figures.
    fn recorded(&self) -> Vec<(&'static str, Cell)> {
        let requests = count(self.row, "requests");
        let large = count(self.row, "over200k").zip(requests);
        let share = dollars(self.row, "driver").zip(dollars(self.row, "total"));
        vec![
            ("Skill", Cell::code(cell(self.row, "version"))),
            ("Recorded", Cell::text(recorded(self.run, self.row))),
            ("Started", self.text("started")),
            ("Requests", self.text("requests")),
            (
                "Over 200k",
                Cell::text(known(large, |(large, requests)| over(large, requests))),
            ),
            ("Written again", self.text("rewrites")),
            ("Driver, dollars", self.money("driver")),
            ("Agents, dollars", self.money("agents")),
            ("Total, dollars", self.money("total")),
            (
                "Driver's share",
                Cell::text(known(share, |(driver, total)| pct(driver, total))),
            ),
        ]
    }

    /// The figures of its agents and CLI calls; all unknown with no cost row at
    /// all, since a session that ran has its session agent's.
    fn agents(&self) -> Vec<(&'static str, Cell)> {
        let read = !self.rows.is_empty();
        let agents = only(&self.rows, |row| !is_driver(row) && !is_call(row));
        let peaks: Vec<u64> = agents.iter().filter_map(|row| count(row, "peak")).collect();
        let starts: Vec<u64> = agents
            .iter()
            .filter_map(|row| count(row, "starts"))
            .collect();
        let above = |counts: &[u64], limit: u64| {
            figure((!counts.is_empty()).then(|| counts.iter().filter(|n| **n > limit).count()))
        };
        let priced = only(&agents, |row| dollars(row, "cost").is_some()).len();
        let paid = only(&self.rows, |row| {
            is_call(row) && dollars(row, "cost").is_some_and(|dollars| dollars > 0.0)
        });
        vec![
            (
                "Agents, the driver apart",
                figure(read.then_some(agents.len())),
            ),
            (
                "Dollars an agent",
                Cell::text(known(spent(&agents), |dollars| {
                    each(dollars, priced as u64)
                })),
            ),
            (
                "Mean peak of an agent",
                Cell::text(known(mean(&peaks), |mean| format!("{mean:.0}"))),
            ),
            (
                "Agents past 150,000",
                above(&peaks, super::context::FIXER_LIMIT),
            ),
            ("Agents started more than once", above(&starts, 1)),
            ("Paid CLI calls", figure(read.then_some(paid.len()))),
            (
                "Paid CLI calls, dollars",
                Cell::text(if read && paid.is_empty() {
                    money(0.0)
                } else {
                    super::cost::paid(&paid)
                }),
            ),
            (
                "Items its agents were charged to",
                figure(self.items().map(|items| items.len())),
            ),
        ]
    }

    /// The tripwire's figures, as the session recorded them.
    fn averages(&self) -> Vec<(&'static str, Cell)> {
        vec![
            ("Steps finished", self.text("steps_finished")),
            ("Average finished", self.money("average_finished")),
            ("Steps started", self.text("steps_started")),
            ("Average started", self.money("average_started")),
        ]
    }

    /// The items its agents were charged to; `None` where that is unknown:
    /// with no cost row at all, or in a late record that charged none.
    fn items(&self) -> Option<BTreeSet<&'a str>> {
        if self.rows.is_empty() {
            return None;
        }
        let items: BTreeSet<&str> = self.rows.iter().filter_map(|row| item(row)).collect();
        match self.run.writer(self.key)? {
            Writer::Late => Some(items).filter(|items| !items.is_empty()),
            Writer::Checkpoint => Some(items),
        }
    }

    /// The figures of the state's steps its agents were charged to.
    fn quality(&self) -> Vec<(&'static str, Cell)> {
        let worked: Option<Vec<&Row>> = self.run.state().and_then(|_| self.items()).map(|items| {
            self.run
                .whole(STATE_FILE)
                .iter()
                .filter(|row| items.contains(cell(row, "step")))
                .collect()
        });
        let steps = worked.as_deref().unwrap_or_default();
        let reviewed = only(steps, |row| is_reviewed(self.run, row));
        let total = |column: &str| sum_count(reviewed.iter().copied(), column);
        let sum = |column: &str| Cell::text(known(total(column), |sum| sum.to_string()));
        let bugs = |kind: Against| {
            figure(self.run.found().filter(|_| !steps.is_empty()).map(|found| {
                found
                    .iter()
                    .filter(|row| {
                        Against::of(row) == kind
                            && steps
                                .iter()
                                .any(|step| cell(step, "step") == cell(row, "against"))
                    })
                    .count()
            }))
        };
        vec![
            (FIRST_OF_STATE, figure(worked.as_ref().map(Vec::len))),
            (
                "Of them reviewed",
                figure(worked.as_ref().map(|_| reviewed.len())),
            ),
            (
                "Mean rounds a step",
                Cell::text(known(total("rounds"), |rounds| {
                    each(float(rounds), reviewed.len() as u64)
                })),
            ),
            ("Findings that block", sum("blocking")),
            ("Findings that don't", sum("other")),
            ("Reached the cap", sum("capped")),
            ("Decided alone", sum("decided_alone")),
            ("Red after agreed", sum("red_after")),
            ("Bugs its own review left against them", bugs(Against::Own)),
            ("Bugs found against them afterwards", bugs(Against::Another)),
        ]
    }
}

fn figure(count: Option<usize>) -> Cell {
    Cell::text(count.map_or_else(|| UNKNOWN.to_owned(), |count| count.to_string()))
}
