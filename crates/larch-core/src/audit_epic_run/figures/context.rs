//! The context tables (#9224): how large the agents' contexts grew, what was
//! written to the cache again after it lapsed, and the turns spent on notices.
//!
//! Protocol 1 recorded no bands, no times of the contexts written again and
//! no tokens of theirs: its rows are `-` there, and in no table that needs
//! them.

use super::{
    cost::{TOKEN_AT_MICRO, counted, evidence, first_rate, is_call, line, only, requests, rounded},
    helpers::{UNKNOWN, count, each, float, hms, known, mean, money, over, pct, secs, sum_count},
    page::{Cell, Column, Page, TableRow},
    run::{Row, Run, cell, is_driver},
    sentences,
    timeline::{Line, Timeline, owner_start},
};
use crate::{
    audit_epic_run::read::{AGENTS_FILE, evidence::block_id},
    implement_epic::{
        brief::Role,
        cost::prices::{PriceTable, Rate},
        timeline::{Start, Text, parse},
    },
};
use std::{cmp::Reverse, collections::BTreeSet};

/// The context past which an owner calls in a fixer, `/implement-epic`'s
/// default.
pub(super) const FIXER_LIMIT: u64 = 150_000;
/// An owner waiting in the foreground sends a request each this many seconds.
const WAIT_SECONDS: f64 = 150.0;
/// The role of a step's owner.
pub(super) const OWNER: &str = "own";
/// The operation of a context written again that no line tells.
const UNTOLD: &str = "unknown";
/// The columns of a row's requests by context, up to 150k first.
const BANDS: [&str; 4] = ["to150k", "to200k", "to250k", "past250k"];

const CONTEXT: &str = "How large the agents' contexts grew, a row a role over the sessions covered. *Over 200k*: requests sent with more than 200,000 tokens of context, and their share. A peak is the largest context an agent sent. *Past 150,000*: the agents whose peak passed the fixer limit, past which an owner calls in a fixer; - for the drivers, which it does not bind. A CLI call has no context of its own, so *Over 200k*, the peaks and *Past 150,000* are - for its role. *Written again*: requests that wrote their context to the cache again after it lapsed. A protocol-1 record has no tokens for them, so those are -, and a sum leaves them out. *Their cost, estimated*: those tokens at the write price of the first model the agent names, in the agent's own mix of 5-minute and 1-hour writes, or at the 1-hour price when it wrote nothing at 5 minutes (as a driver does), with no size factor; - for a role with an agent whose model has no price row. *Waits, priced*, for the owners alone: what waiting awake would have cost, to set beside *Their cost, estimated*, what waking from a lapsed cache cost. It is the seconds after the timeline's wait lines (each to its step's next line past the context readings after it, a wait with only readings after it not counted), divided by 150, times the owners' mean peak, times the mean cache-read price of their first models, over a million; then the time in parentheses. The 150 seconds is the audit's model of an owner waiting in the foreground: one request each 150 seconds, re-reading its context from the cache. It is - with no wait timed, for any other role, and when an owner's model has no price row. A loop driver row of a protocol-1 record that a later one of the same transcript holds is left out, as in the cost tables.";
const RESUMED: &str = "An agent given more than one prompt was resumed, which /implement-epic forbids. The drivers apart: their prompts are the operator's, or a session agent's the loop driver's, an operator's message forwarded among them.";
const NOTICES: &str = "The notices each role was sent that an agent it started is waiting on its own background work, each a turn on a message that carries no decision. Other messages that carry no decision look like those that do in a transcript, and are not counted. An agent recorded before the notices column is not counted either: a session with none counted has no row, which is no evidence that it had no notices.";
const NO_NOTICES: &str = "None counted: every agent was recorded before its notices column.";
const REQUESTS: &str = "Each role's requests by the context they were sent with, the limits /implement-epic's defaults: 150,000 tokens, past which an owner calls in a fixer, and 250,000, past which an owner hands back. The bands are cut there whatever limits a run set, since no record holds a run's own. *Past the limit*: the share of requests at 250,000 or more. A CLI call has no context and no bands, and a protocol-1 record has none for any agent: neither is counted.";
const NO_BANDS: &str = "None counted: every agent was recorded before its bands.";
const OPERATIONS: &str = "Each context an owner wrote again, by the operation it waited on: the phase of the owner's own last timeline line by then, or *review* when its next own line is a review line, since an owner's context lapses while the panel reviews and that line is logged as the reviewers end. *unknown* has no such line, or no time. The owner's own lines are its step's between its first and last request, without its context readings, the operator's questions and answers, a session agent's lines (a question's hold, a new owner's reason), and a fixer's start and hand-back. An owner recorded before its rewrite times, as every protocol-1 owner was, is not counted.";
const NO_OPERATIONS: &str = "None counted: every owner was recorded before its rewrite times.";
const NONE_WRITTEN: &str = "None: no owner's context was written again.";
const NONE: &str = "None.";

const WRITTEN_AGAIN: &str = "Written again, by session";
const PAST_LIMIT: &str = "Agents past the fixer limit (150,000)";
const STARTED_AGAIN: &str = "Agents started more than once";
const NOTICE_TURNS: &str = "Notice turns";
const BY_CONTEXT: &str = "Requests by context";
const BY_OPERATION: &str = "Contexts written again, by the operation before";

/// Write the section.
pub fn write(run: &Run, prices: &PriceTable, page: &mut Page<'_>) {
    page.heading(2, "Context");
    let rows: Vec<&Row> = run.rows(AGENTS_FILE).iter().collect();
    if rows.is_empty() {
        page.text(sentences::NO_COST_ROWS);
        for name in [
            WRITTEN_AGAIN,
            PAST_LIMIT,
            STARTED_AGAIN,
            NOTICE_TURNS,
            BY_CONTEXT,
            BY_OPERATION,
        ] {
            page.heading(3, name);
            page.text(sentences::NO_COST_ROWS);
        }
        return;
    }
    let once = counted(run, &rows);
    let timeline = Timeline::sorted(run);
    contexts(run, prices, page, &once, &timeline);
    written_again(run, prices, page, &rows);
    past_the_limit(run, page, &rows);
    started_again(run, page, &rows);
    notice_turns(run, page, &rows, &once);
    by_context(run, page, &once);
    by_operation(run, page, &rows, &timeline);
}

fn columns<const K: usize, const N: usize>(keys: [&str; K], others: [&str; N]) -> Vec<Column> {
    keys.map(Column::key)
        .into_iter()
        .chain(others.map(Column::new))
        .collect()
}

fn sum(rows: &[&Row], column: &str) -> Option<u64> {
    sum_count(rows.iter().copied(), column)
}

fn total(rows: &[&Row], column: &str) -> Cell {
    Cell::text(known(sum(rows, column), |sum| sum.to_string()))
}

/// `rows` by role, in first-seen order.
fn by_role<'a>(rows: &[&'a Row]) -> Vec<(&'a str, Vec<&'a Row>)> {
    let mut groups: Vec<(&str, Vec<&Row>)> = Vec::new();
    for row in rows {
        let role = cell(row, "role");
        match groups.iter_mut().find(|(seen, _)| *seen == role) {
            Some((_, group)) => group.push(row),
            None => groups.push((role, vec![row])),
        }
    }
    groups
}

/// `rows` by role, those with the most of `column` first, then by name.
fn most_first<'a>(rows: &[&'a Row], column: &str) -> Vec<(&'a str, Vec<&'a Row>)> {
    let mut groups = by_role(rows);
    groups.sort_by_key(|(role, rows)| (Reverse(sum(rows, column)), *role));
    groups
}

/// The timeline comments of `sessions`, in the epic's order.
pub(super) fn timeline_ids(run: &Run, sessions: &BTreeSet<&str>) -> Vec<String> {
    run.epic_sessions
        .iter()
        .filter(|session| sessions.contains(session.as_str()))
        .map(|session| block_id("timeline", session))
        .filter(|id| run.has_evidence(id))
        .collect()
}

/// Each row's price row; `None` when one has none. A row that sent no request
/// names no model and needs none.
fn rates<'a>(rows: &[&'a Row], prices: &PriceTable) -> Option<Vec<(&'a Row, Rate)>> {
    rows.iter()
        .filter(|row| count(row, "requests") != Some(0))
        .map(|row| Some((*row, first_rate(row, prices)?)))
        .collect()
}

/// `tokens` at the price of `weighted / writes`, rounded down once, at the
/// end. The part the price's own division leaves over takes the tokens in two
/// halves of 32 bits, so that no product on the way passes a u128.
fn share(weighted: u128, writes: u128, tokens: u128) -> u128 {
    let (price, rest) = (weighted / writes, weighted % writes);
    let high = rest * (tokens >> 32);
    let low = rest * (tokens & u128::from(u32::MAX));
    price
        .saturating_mul(tokens)
        .saturating_add((high / writes) << 32)
        .saturating_add((((high % writes) << 32) + low) / writes)
}

/// The peaks of `rows` that recorded one.
fn peaks(rows: &[&Row]) -> Vec<u64> {
    rows.iter().filter_map(|row| count(row, "peak")).collect()
}

/// What the tokens written again cost, to the cent.
fn estimate(rows: &[&Row], prices: &PriceTable) -> Cell {
    let cost = sum(rows, "rewritten")
        .and_then(|_| rates(rows, prices))
        .map(|rates| {
            rates
                .iter()
                .map(|(row, rate)| {
                    let of = |column| u128::from(count(row, column).unwrap_or_default());
                    let (short, long) = (of("write5m"), of("write1h"));
                    let (short_price, long_price) =
                        (u128::from(rate.write_5m), u128::from(rate.write_1h));
                    let (weighted, writes) = if short == 0 {
                        (long_price, 1)
                    } else {
                        (
                            short_price
                                .saturating_mul(short)
                                .saturating_add(long_price.saturating_mul(long)),
                            short.saturating_add(long),
                        )
                    };
                    let weighted = weighted.saturating_mul(TOKEN_AT_MICRO);
                    share(weighted, writes, of("rewritten"))
                })
                .fold(0, u128::saturating_add)
        });
    Cell::text(known(cost, rounded))
}

/// What `owners` would have paid for `seconds` of waiting awake: a request each
/// [`WAIT_SECONDS`], reading their mean peak from the cache. `None` when it
/// can't be told.
pub(super) fn awake(seconds: i64, owners: &[&Row], prices: &PriceTable) -> Option<f64> {
    let rates = rates(owners, prices).filter(|rates| !rates.is_empty())?;
    let price: f64 = rates
        .iter()
        .map(|(_, rate)| float(rate.cache_read) / 1_000_000.0)
        .sum::<f64>()
        / float(rates.len() as u64);
    let peak = mean(&peaks(owners))?;
    let requests = float(u64::try_from(seconds).unwrap_or_default()) / WAIT_SECONDS;
    Some(requests * peak * price / 1_000_000.0)
}

/// The seconds after the timeline's `wait` lines, and the sessions of those
/// lines, timed or not, and of the lines that ended them.
#[derive(Default)]
struct Waited<'a> {
    seconds: Option<i64>,
    sessions: BTreeSet<&'a str>,
}

impl<'a> Waited<'a> {
    fn of(timeline: &'a Timeline) -> Self {
        let mut waited = Self::default();
        for (index, line) in timeline.lines.iter().enumerate() {
            if line.phase != "wait" {
                continue;
            }
            waited.sessions.insert(&line.session);
            if let Some(next) = timeline.till(index) {
                let next = &timeline.lines[next];
                let seconds = waited.seconds.unwrap_or_default();
                waited.seconds = Some(seconds.saturating_add(next.time - line.time));
                waited.sessions.insert(&next.session);
            }
        }
        waited
    }

    /// What `owners` would have paid to wait awake; `None` when it can't be
    /// told.
    fn priced(&self, owners: &[&Row], prices: &PriceTable) -> Option<String> {
        let seconds = self.seconds?;
        let dollars = awake(seconds, owners, prices)?;
        Some(format!("{} ({})", money(dollars), hms(seconds)))
    }
}

fn contexts(
    run: &Run,
    prices: &PriceTable,
    page: &mut Page<'_>,
    once: &[&Row],
    timeline: &Timeline,
) {
    let waited = Waited::of(timeline);
    let table: Vec<TableRow> = most_first(once, "requests")
        .into_iter()
        .map(|(role, rows)| {
            let costs = evidence(run, &rows);
            // A CLI call's peak is all its tokens, which no one request sent.
            let agents = only(&rows, |row| !is_call(row));
            let peaks = peaks(&agents);
            let past = (!peaks.is_empty() && !agents.iter().any(|row| is_driver(row)))
                .then(|| peaks.iter().filter(|peak| **peak > FIXER_LIMIT).count());
            let mut cells: Vec<Cell> = [
                Cell::text(role),
                Cell::text(rows.len().to_string()),
                requests(&rows),
                Cell::text(known(sum(&agents, "over200k"), |large| {
                    over(large, sum(&agents, "requests").unwrap_or_default())
                })),
                Cell::text(known(peaks.iter().max(), u64::to_string)),
                Cell::text(known(mean(&peaks), |mean| format!("{mean:.0}"))),
                Cell::text(known(past, |past| past.to_string())),
                total(&rows, "rewrites"),
                total(&rows, "rewritten"),
                estimate(&rows, prices),
            ]
            .map(|cell| cell.resting_on(costs.clone()))
            .into();
            let mut evidence = costs;
            let mut waits = None;
            if role == OWNER {
                waits = waited.priced(&rows, prices);
                evidence.extend(timeline_ids(run, &waited.sessions));
            }
            cells.push(Cell::text(known(waits, |waits| waits)));
            TableRow { cells, evidence }
        })
        .collect();
    page.text(CONTEXT);
    page.table(
        &columns(
            ["Role"],
            [
                "Agents",
                "Requests",
                "Over 200k",
                "Largest peak",
                "Mean peak",
                "Past 150,000",
                "Written again",
                "Tokens written again",
                "Their cost, estimated",
                "Waits, priced",
            ],
        ),
        &table,
    );
}

fn written_again(run: &Run, prices: &PriceTable, page: &mut Page<'_>, rows: &[&Row]) {
    page.heading(3, WRITTEN_AGAIN);
    let wrote = |row: &Row| count(row, "rewrites").is_some_and(|times| times > 0);
    let mut table = Vec::new();
    for session in run.sessions() {
        let own = only(rows, |row| cell(row, "session") == session);
        for (role, rows) in most_first(&own, "rewritten") {
            let agents = only(&rows, wrote).len();
            if agents > 0 {
                table.push(TableRow {
                    cells: vec![
                        Cell::code(&session),
                        Cell::text(role),
                        Cell::text(agents.to_string()),
                        total(&rows, "rewrites"),
                        total(&rows, "rewritten"),
                        estimate(&rows, prices),
                    ],
                    evidence: evidence(run, &rows),
                });
            }
        }
    }
    if table.is_empty() {
        page.text(NONE);
        return;
    }
    page.table(
        &columns(
            ["Session", "Role"],
            [
                "Agents that wrote again",
                "Written again",
                "Tokens written again",
                "Their cost, estimated",
            ],
        ),
        &table,
    );
}

/// A row an agent of `rows`, `figure` (its name and its column) after its
/// item; `None.` with none.
fn agents(run: &Run, page: &mut Page<'_>, rows: &[&Row], (name, column): (&str, &str)) {
    if rows.is_empty() {
        page.text(NONE);
        return;
    }
    let shown = [
        "session",
        "agent",
        "role",
        "item",
        column,
        "cost",
        "description",
    ];
    let table: Vec<TableRow> = rows.iter().map(|row| line(run, row, &shown)).collect();
    page.table(
        &columns(
            ["Session", "Agent"],
            ["Role", "Item", name, "Dollars", "Started as"],
        ),
        &table,
    );
}

fn past_the_limit(run: &Run, page: &mut Page<'_>, rows: &[&Row]) {
    page.heading(3, PAST_LIMIT);
    let mut past = only(rows, |row| {
        !is_driver(row)
            && !is_call(row)
            && count(row, "peak").is_some_and(|peak| peak > FIXER_LIMIT)
    });
    past.sort_by_key(|row| (Reverse(count(row, "peak")), cell(row, "agent")));
    agents(run, page, &past, ("Peak", "peak"));
}

fn started_again(run: &Run, page: &mut Page<'_>, rows: &[&Row]) {
    page.heading(3, STARTED_AGAIN);
    page.text(RESUMED);
    let again = only(rows, |row| {
        !is_driver(row) && count(row, "starts").is_some_and(|starts| starts > 1)
    });
    agents(run, page, &again, ("Starts", "starts"));
}

fn notice_turns(run: &Run, page: &mut Page<'_>, rows: &[&Row], once: &[&Row]) {
    page.heading(3, NOTICE_TURNS);
    let recorded = |row: &Row| count(row, "notices").is_some();
    let told = only(rows, recorded);
    if told.is_empty() {
        page.text(NO_NOTICES);
        return;
    }
    let mut table = Vec::new();
    let mut add = |session: &Cell, rows: &[&Row]| {
        for (role, rows) in most_first(rows, "notices") {
            let notices = float(sum(&rows, "notices").unwrap_or_default());
            let sent = float(sum(&rows, "requests").unwrap_or_default());
            table.push(TableRow {
                cells: vec![
                    session.clone(),
                    Cell::text(role),
                    Cell::text(rows.len().to_string()),
                    total(&rows, "notices"),
                    Cell::text(pct(notices, sent)),
                    Cell::text(each(notices, rows.len() as u64)),
                ],
                evidence: evidence(run, &rows),
            });
        }
    };
    let mut sessions = 0;
    for session in run.sessions() {
        let own = only(&told, |row| cell(row, "session") == session);
        sessions += usize::from(!own.is_empty());
        add(&Cell::code(&session), &own);
    }
    if sessions > 1 {
        add(&Cell::text("all"), &only(once, recorded));
    }
    page.text(NOTICES);
    page.table(
        &columns(
            ["Session", "Role"],
            [
                "Agents counted",
                "Notices",
                "Of their requests",
                "Notices an agent",
            ],
        ),
        &table,
    );
}

/// Whether the row's requests were recorded by context.
pub(super) fn has_bands(row: &Row) -> bool {
    BANDS.iter().all(|band| count(row, band).is_some())
}

fn by_context(run: &Run, page: &mut Page<'_>, once: &[&Row]) {
    page.heading(3, BY_CONTEXT);
    let banded = only(once, has_bands);
    if banded.is_empty() {
        page.text(NO_BANDS);
        return;
    }
    let table: Vec<TableRow> = by_role(&banded)
        .into_iter()
        .map(|(role, rows)| {
            let sent = |column| float(sum(&rows, column).unwrap_or_default());
            let mut cells = vec![
                Cell::text(role),
                Cell::text(rows.len().to_string()),
                requests(&rows),
            ];
            cells.extend(BANDS.map(|band| total(&rows, band)));
            cells.push(Cell::text(pct(sent(BANDS[3]), sent("requests"))));
            TableRow {
                cells,
                evidence: evidence(run, &rows),
            }
        })
        .collect();
    page.text(REQUESTS);
    page.table(
        &columns(
            ["Role"],
            [
                "Agents counted",
                "Requests",
                "Under 150k",
                "150k to 200k",
                "200k to 250k",
                "250k or more",
                "Past the limit",
            ],
        ),
        &table,
    );
}

/// Whether a step's line is its owner's own: no reading, and none that the
/// operator, a session agent or a fixer's work wrote.
pub(super) fn is_owners(line: &Line) -> bool {
    if line.is_reading() {
        return false;
    }
    match line.phase.as_str() {
        "ask" | "answer" => false,
        "escalate" => !line.text.starts_with("held for "),
        "handback" => line
            .text
            .strip_prefix("fix ")
            .and_then(|rest| rest.split([' ', ':']).next())
            .is_none_or(|round| round.parse::<u32>().is_err()),
        "note" if owner_start("note", &line.text).is_some() => false,
        phase => !matches!(
            parse(phase, &line.text),
            Ok(Some(Text::Start(Start {
                role: Role::Fixer,
                ..
            })))
        ),
    }
}

/// What an owner waited on as its context lapsed, and the line that tells it.
/// `lines` are its own, in time order.
fn operation<'a>(lines: &[&'a Line], time: Option<i64>) -> (&'a str, Option<&'a Line>) {
    let Some(time) = time else {
        return (UNTOLD, None);
    };
    let (before, after) = lines.split_at(lines.partition_point(|line| line.time <= time));
    after
        .first()
        .filter(|line| line.phase == "review")
        .or_else(|| before.last())
        .map_or((UNTOLD, None), |line| (&line.phase, Some(line)))
}

/// The contexts written again after one operation.
struct After<'a> {
    operation: &'a str,
    times: u64,
    tokens: u64,
    owners: Vec<&'a Row>,
    sessions: BTreeSet<&'a str>,
}

fn by_operation(run: &Run, page: &mut Page<'_>, rows: &[&Row], timeline: &Timeline) {
    page.heading(3, BY_OPERATION);
    let owners = only(rows, |row| {
        cell(row, "role") == OWNER && cell(row, "item") != UNKNOWN && has_bands(row)
    });
    if owners.is_empty() {
        page.text(NO_OPERATIONS);
        return;
    }
    let mut table: Vec<After<'_>> = Vec::new();
    for owner in owners {
        let (first, last) = (secs(cell(owner, "first")), secs(cell(owner, "last")));
        let own: Vec<&Line> = timeline
            .lines
            .iter()
            .filter(|line| line.step == cell(owner, "item") && is_owners(line))
            .filter(|line| {
                first.is_some_and(|first| first <= line.time)
                    && last.is_some_and(|last| line.time <= last)
            })
            .collect();
        for (time, tokens) in cell(owner, "written_at")
            .split(',')
            .filter_map(|entry| entry.split_once('/'))
        {
            let (operation, told_by) = operation(&own, secs(time));
            let index = table
                .iter()
                .position(|after| after.operation == operation)
                .unwrap_or_else(|| {
                    table.push(After {
                        operation,
                        times: 0,
                        tokens: 0,
                        owners: Vec::new(),
                        sessions: BTreeSet::new(),
                    });
                    table.len() - 1
                });
            let after = &mut table[index];
            after.times += 1;
            after.tokens = after.tokens.saturating_add(tokens.parse().unwrap_or(0));
            // An agent can have more than one row.
            if !after.owners.iter().any(|seen| {
                ["session", "agent"]
                    .iter()
                    .all(|column| cell(seen, column) == cell(owner, column))
            }) {
                after.owners.push(owner);
            }
            after
                .sessions
                .extend(told_by.map(|line| line.session.as_str()));
        }
    }
    if table.is_empty() {
        page.text(NONE_WRITTEN);
        return;
    }
    let table: Vec<TableRow> = table
        .iter()
        .map(|after| {
            let mut evidence = evidence(run, &after.owners);
            evidence.extend(timeline_ids(run, &after.sessions));
            TableRow {
                cells: vec![
                    Cell::text(after.operation),
                    Cell::text(after.times.to_string()),
                    Cell::text(after.tokens.to_string()),
                    Cell::text(after.owners.len().to_string()),
                ],
                evidence,
            }
        })
        .collect();
    page.text(OPERATIONS);
    page.table(
        &columns(["Operation before"], ["Written again", "Tokens", "Owners"]),
        &table,
    );
}
