//! The cost tables (#9223): dollars by role, by model and by kind of token,
//! the dearest agents and CLI calls, what no step was charged, and the
//! drivers.
//!
//! A table of one session's rows shows them as recorded. A sum over sessions
//! adds the rows [`counted`] keeps, so a loop driver whose whole transcript
//! protocol 1 priced at every checkpoint is counted once.

use super::helpers::{known_dollars4, shown_amount, sum_amount};
use super::{
    helpers::{UNKNOWN, count, dollars, float, known, money, pct, sum_count, sum_dollars},
    page::{Cell, Column, Page, TableRow},
    run::{Row, Run, cell, is_driver},
    sentences,
};
use crate::{
    audit_epic_run::read::{AGENTS_FILE, SESSIONS_FILE, evidence::block_id},
    implement_epic::{
        cost::{
            Amount, LOOP_AGENT,
            cli::{KEY_PREFIX, is_cli_role},
            prices::{Billing, LongContext, PriceTable, Rate},
        },
        work::{is_qref, qref_of},
    },
};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
};

const ROLES: &str = "A role is what the agent's description named as it was started (own, the owner of a step; implement, review, fix, check, skill; */sub* for an agent another started that names no step); *other* is an agent whose description names none. The drivers: *session*, a session agent, and *loop*, the loop driver.";
const PANEL_ROLES: &str = "The panel's roles: *review-*, *discuss-* and *check-*, then the reviewer's CLI. A CLI call is a line each attempt, a failed one among them, its tokens summed over the command's own turns and no context of its own: it is no agent in the agents' counts. A call billed by a subscription is counted at $0; a metered call at its model's price.";
const REVIEWS: &str = "What the reviews found, beside these dollars: Steps and its Quality, and each session's under Session against session.";
/// How many rows a table of the dearest has.
const DEAREST: usize = 10;
/// The context a request of the *over 200k* column has more than.
const LARGE: u64 = 200_000;
/// A token at one micro-dollar a million tokens, in the attodollars (10^-18 of
/// a dollar) a line is priced in: fine enough for any factor of six places.
pub(super) const TOKEN_AT_MICRO: u128 = 1_000_000;
/// A ten-thousandth of a dollar in attodollars.
const TEN_THOUSANDTH: u64 = 100_000_000_000_000;
/// The kinds of token, by their column in `agents.tsv` and in the table.
const KINDS: [(&str, &str); 5] = [
    ("input", "Input"),
    ("output", "Output"),
    ("read", "Cache reads"),
    ("write5m", "5-minute writes"),
    ("write1h", "1-hour writes"),
];

/// Write the sections.
pub fn write(run: &Run, prices: &PriceTable, page: &mut Page<'_>) {
    let rows: Vec<&Row> = run.rows(AGENTS_FILE).iter().collect();
    if rows.is_empty() {
        for (level, name) in [
            (2, "By role"),
            (2, "By model"),
            (2, "By token kind"),
            (2, "The dearest agents"),
            (2, "The dearest paid CLI calls"),
            (2, "Charged to no step"),
            (3, "The drivers apart"),
        ] {
            page.heading(level, name);
            page.text(sentences::NO_COST_ROWS);
        }
        return;
    }
    let once = counted(run);
    page.heading(2, "By role");
    split(run, page, &rows, &once, ("Role", "role"));
    page.text(ROLES);
    if rows.iter().any(|row| is_cli_role(cell(row, "role"))) {
        page.text(PANEL_ROLES);
    }
    if run.state().is_some() {
        page.text(REVIEWS);
    }
    page.heading(2, "By model");
    split(run, page, &rows, &once, ("Model", "model"));
    by_token_kind(run, prices, page, &once);
    dearest_agents(run, page, &rows);
    dearest_calls(run, page, &rows);
    no_step(run, page, &rows);
    drivers(run, page, &rows, &once);
}

/// Whether a row is a reviewer's command-line call.
pub(super) fn is_call(row: &Row) -> bool {
    cell(row, "agent").starts_with(KEY_PREFIX)
}

pub(super) fn only<'a>(rows: &[&'a Row], keep: impl Fn(&Row) -> bool) -> Vec<&'a Row> {
    rows.iter().copied().filter(|row| keep(row)).collect()
}

/// The rows a sum over sessions adds: [`Run::once`]'s but the loop driver's
/// rows of protocol 1 that a later one of the same transcript holds. A row
/// recorded with no dollars holds no other's.
pub(super) fn counted(run: &Run) -> Vec<&Row> {
    let rows: Vec<&Row> = run.once().iter().collect();
    let old: BTreeSet<&str> = run
        .rows(SESSIONS_FILE)
        .iter()
        .filter(|row| cell(row, "protocol") == "1")
        .map(|row| cell(row, "session"))
        .collect();
    let transcript = |row: &Row| {
        let first = cell(row, "first");
        let whole = cell(row, "agent") == LOOP_AGENT
            && old.contains(cell(row, "session"))
            && dollars(row, "cost").is_some()
            && first != UNKNOWN;
        whole.then(|| first.to_owned())
    };
    // To the fraction of a second: a transcript's times have one.
    let last = |index: usize| cell(rows[index], "last").parse::<jiff::Timestamp>().ok();
    let mut latest: BTreeMap<String, usize> = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        if let Some(first) = transcript(row) {
            let kept = latest.entry(first).or_insert(index);
            if last(index) >= last(*kept) {
                *kept = index;
            }
        }
    }
    rows.iter()
        .enumerate()
        .filter(|(index, row)| transcript(row).is_none_or(|first| latest[&first] == *index))
        .map(|(_, row)| *row)
        .collect()
}

/// The costs comments of the rows' sessions, in the sessions' order.
pub(super) fn evidence(run: &Run, rows: &[&Row]) -> Vec<String> {
    let of: BTreeSet<&str> = rows.iter().map(|row| cell(row, "session")).collect();
    run.sessions()
        .iter()
        .filter(|session| of.contains(session.as_str()))
        .map(|session| block_id("costs", session))
        .filter(|id| run.has_evidence(id))
        .collect()
}

/// The reliable part of what `rows` cost, for shares and orders.
pub(super) fn spent(rows: &[&Row]) -> Option<f64> {
    sum_dollars(rows.iter().copied(), "cost")
}

/// What `rows` cost, as a reader is shown it (#9526).
pub(super) fn paid(rows: &[&Row]) -> String {
    shown_amount(sum_amount(rows.iter().copied(), "cost"))
}

/// `part` of `whole` in percent; `?` when either isn't known.
pub(super) fn share_of(part: Option<Amount>, whole: Option<Amount>) -> String {
    let unit = |sum: u128| float(u64::try_from(sum).unwrap_or(u64::MAX));
    match (part, whole) {
        (None, _) | (_, None) => UNKNOWN.to_owned(),
        (Some(Amount::Known(part)), Some(Amount::Known(whole))) => pct(unit(part), unit(whole)),
        _ => "?".to_owned(),
    }
}

/// What `rows` of `sessions` cost: lacking when one of those sessions' costs
/// lack what may be any step's or agent's.
pub(super) fn amount_in(run: &Run, sessions: &[String], rows: &[&Row]) -> Option<Amount> {
    let sum = sum_amount(rows.iter().copied(), "cost")?;
    let short = sessions.iter().any(|session| run.is_short(session));
    Some(if short { sum.lacking() } else { sum })
}

/// `sum` over `count`, of the same kind, rounded once.
pub(super) fn each_of(sum: Option<Amount>, count: u64) -> String {
    known(sum, |sum| {
        sum.show(|sum| {
            let dollars = float(u64::try_from(sum).unwrap_or(u64::MAX)) / 10_000.0;
            money(dollars / float(count.max(1)))
        })
    })
}

/// Whether a call isn't known to have cost nothing.
pub(super) fn is_paid(row: &Row) -> bool {
    is_call(row) && known_dollars4(row, "cost") != Some(0)
}

pub(super) fn requests(rows: &[&Row]) -> Cell {
    Cell::text(known(sum_count(rows.iter().copied(), "requests"), |sum| {
        sum.to_string()
    }))
}

fn recorded(rows: &[&Row]) -> Cell {
    Cell::text(paid(rows))
}

/// High to low, the unknown last; equals keep their order.
fn dearest_first<T>(items: &mut [T], dollars: impl Fn(&T) -> Option<f64>) {
    items.sort_by(|a, b| {
        dollars(b)
            .partial_cmp(&dollars(a))
            .unwrap_or(Ordering::Equal)
    });
}

/// `rows` by their cell of `column`, the dearest first, then by name.
fn grouped<'a>(rows: &[&'a Row], column: &str) -> Vec<(&'a str, Vec<&'a Row>)> {
    let mut groups: BTreeMap<&str, Vec<&Row>> = BTreeMap::new();
    for row in rows {
        groups.entry(cell(row, column)).or_default().push(row);
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    dearest_first(&mut groups, |(_, rows)| spent(rows));
    groups
}

/// The table of `column`, headed `name`: a row for each of a session's
/// values, then for each value over every session.
fn split(
    run: &Run,
    page: &mut Page<'_>,
    rows: &[&Row],
    once: &[&Row],
    (name, column): (&str, &str),
) {
    let columns: Vec<Column> = ["Session", name]
        .map(Column::key)
        .into_iter()
        .chain(
            [
                "Agents",
                "Requests",
                "Dollars",
                "Share of the session",
                "Dollars an agent",
            ]
            .map(Column::new),
        )
        .collect();
    let mut table = Vec::new();
    let mut add = |session: &Cell, of: &[String], rows: &[&Row]| {
        let total = amount_in(run, of, rows);
        for (value, rows) in grouped(rows, column) {
            let dollars = amount_in(run, of, &rows);
            table.push(TableRow {
                cells: vec![
                    session.clone(),
                    Cell::text(value),
                    Cell::text(rows.len().to_string()),
                    requests(&rows),
                    Cell::text(shown_amount(dollars)),
                    Cell::text(share_of(dollars, total)),
                    Cell::text(each_of(dollars, rows.len() as u64)),
                ],
                evidence: evidence(run, &rows),
            });
        }
    };
    let sessions = run.sessions();
    for session in &sessions {
        let own = only(rows, |row| cell(row, "session") == session);
        add(&Cell::code(session), std::slice::from_ref(session), &own);
    }
    if sessions.len() > 1 {
        add(&Cell::text("all"), &sessions, once);
    }
    page.table(&columns, &table);
}

/// How a line's requests stand to its model's size threshold.
enum Size {
    /// None is known to be past it, and none need be.
    Base,
    /// Every one is past it.
    Past(LongContext),
    /// One is past it, and the others may not be.
    Mixed,
}

fn size(row: &Row, long: Option<LongContext>) -> Size {
    let of = |column: &str| count(row, column).unwrap_or_default();
    let peak = of("peak");
    let Some(long) = long.filter(|long| peak > long.over) else {
        return Size::Base;
    };
    let context = ["input", "read", "write5m", "write1h"]
        .map(of)
        .into_iter()
        .fold(0, u64::saturating_add);
    // With no request count recorded, nothing is known of every request.
    let every = count(row, "requests").is_some_and(|requests| {
        let others = requests.saturating_sub(1);
        let least = context.saturating_sub(others.saturating_mul(peak));
        let all_large = count(row, "over200k") == Some(requests) && long.over <= LARGE;
        others == 0 || all_large || least > long.over
    });
    if every { Size::Past(long) } else { Size::Mixed }
}

/// The price row of the first model a line names, in its billing mode; `None`
/// without one.
pub(super) fn first_rate(row: &Row, prices: &PriceTable) -> Option<Rate> {
    let model = cell(row, "model").split(',').next()?;
    if let Some(billing) = Billing::parse(cell(row, "billing")) {
        return prices.lookup(model, billing).ok();
    }
    // An older costs comment doesn't record how a call was billed: one that
    // used tokens for $0 was on a subscription. One that used none cost $0
    // either way, so it is no sign of a subscription.
    let used = KINDS
        .iter()
        .any(|(column, _)| count(row, column).is_some_and(|tokens| tokens > 0));
    if is_call(row) && dollars(row, "cost") == Some(0.0) {
        let subscription = prices.lookup(model, Billing::Subscription);
        return if used {
            subscription
        } else {
            prices.lookup(model, Billing::Metered).or(subscription)
        }
        .ok();
    }
    prices.lookup(model, Billing::Metered).ok()
}

/// A line's attodollars by kind of token, and whether they rest on no
/// assumption.
fn priced(row: &Row, prices: &PriceTable) -> ([u128; 5], bool) {
    let one_model = !cell(row, "model").contains(',');
    let Some(rate) = first_rate(row, prices) else {
        return ([0; 5], false);
    };
    let ((numerator, denominator), sure) = match size(row, rate.long) {
        Size::Base => ((1, 1), true),
        Size::Past(long) => ((long.numerator, long.denominator), true),
        Size::Mixed => ((1, 1), false),
    };
    let mut kinds = [
        rate.input,
        rate.output,
        rate.cache_read,
        rate.write_5m,
        rate.write_1h,
    ]
    .map(u128::from);
    for (kind, (column, _)) in kinds.iter_mut().zip(KINDS) {
        *kind = kind
            .saturating_mul(u128::from(count(row, column).unwrap_or_default()))
            .saturating_mul(TOKEN_AT_MICRO)
            .saturating_mul(u128::from(numerator))
            / u128::from(denominator);
    }
    (kinds, sure && one_model)
}

/// Attodollars to the cent. A whole number of ten-thousandths becomes the very
/// number [`sum_dollars`] gives for it, so it rounds as recorded dollars do.
pub(super) fn rounded(amount: u128) -> String {
    let part = |units: u128| float(u64::try_from(units).unwrap_or(u64::MAX));
    let unit = u128::from(TEN_THOUSANDTH);
    let units = part(amount / unit) + part(amount % unit) / float(TEN_THOUSANDTH);
    money(units / 10_000.0)
}

/// `a` less `b`, in attodollars, to the cent, with no `-0.00`.
fn difference(a: u128, b: u128) -> String {
    let apart = rounded(a.abs_diff(b));
    if a < b && apart != money(0.0) {
        format!("-{apart}")
    } else {
        apart
    }
}

fn by_token_kind(run: &Run, prices: &PriceTable, page: &mut Page<'_>, once: &[&Row]) {
    page.heading(2, "By token kind");
    let columns: Vec<Column> = std::iter::once(Column::key("Role"))
        .chain(std::iter::once(Column::new("Lines")))
        .chain(KINDS.map(|(_, name)| Column::new(name)))
        .chain(["By kind", "Recorded", "Difference", "Not exact"].map(Column::new))
        .collect();
    let sessions = run.sessions();
    let mut groups = grouped(once, "role");
    if groups.len() > 1 {
        groups.push(("all", once.to_vec()));
    }
    let table: Vec<TableRow> = groups
        .iter()
        .map(|(role, rows)| {
            let mut kinds = [0_u128; 5];
            let mut assumed = 0;
            // A line with no dollars recorded has no tokens recorded either.
            for row in rows.iter().filter(|row| dollars(row, "cost").is_some()) {
                let (line, exact) = priced(row, prices);
                for (sum, kind) in kinds.iter_mut().zip(line) {
                    *sum = sum.saturating_add(kind);
                }
                assumed += usize::from(!exact);
            }
            let by_kind = kinds.into_iter().fold(0, u128::saturating_add);
            let total = amount_in(run, &sessions, rows)
                .map(|total| total.map(|sum| sum * u128::from(TEN_THOUSANDTH)));
            // What the recorded dollars lack, their tokens lack too.
            let shown = |amount: u128| {
                Cell::text(known(total, |total| {
                    if total.is_known() {
                        rounded(amount)
                    } else {
                        Amount::Known(amount).lacking().show(rounded)
                    }
                }))
            };
            let mut cells = vec![Cell::text(*role), Cell::text(rows.len().to_string())];
            cells.extend(kinds.map(shown));
            cells.extend([
                shown(by_kind),
                Cell::text(known(total, |total| total.show(rounded))),
                Cell::text(known(total, |total| match total {
                    Amount::Known(total) => difference(total, by_kind),
                    _ => "?".to_owned(),
                })),
                Cell::text(assumed.to_string()),
            ]);
            TableRow {
                cells,
                evidence: evidence(run, rows),
            }
        })
        .collect();
    page.table(&columns, &table);
    page.text(&format!(
        "Each line, an agent's or a CLI call's, is priced again from its tokens, at the row of the prices read {} for the first model it names, in its billing mode: the one recorded for a CLI call, or where none is, a CLI call recorded at $0 for tokens it used is taken as billed by a subscription, and every other line as metered. A kind's dollars are its tokens times its price, over a million; *By kind* is their sum, *Recorded* what the sessions recorded, and *Difference* *Recorded* less *By kind*. A cell is rounded to the cent, and less than half a cent is 0.00. A line is past when its model has a size threshold and its peak exceeds it. It is priced at the model's factor, on every kind, when every request is known to be past: it has one request; or each of its requests is over 200k and the threshold is 200,000 or less; or the least any request could have had, input + cache reads + both writes - (requests - 1) x peak, exceeds the threshold. *Not exact* counts the lines priced by assumption: a line of more than one model (priced at the first's), a past line not known to be past on every request (priced at the base prices), and a line whose model has no price row in its mode, or that names no model, as no protocol-1 line does (nothing priced, its dollars all in *Difference*). A protocol-1 row's dollars are recorded to the cent, a protocol-2 row's to four places, so a protocol-1 role shows its rounding in *Difference*.",
        prices.read_date()
    ));
}

/// The dearest of `rows`, those of equal dollars by session and agent.
fn dearest<'a>(rows: &[&'a Row]) -> Vec<&'a Row> {
    let mut rows = rows.to_vec();
    rows.sort_by_key(|row| (cell(row, "session"), cell(row, "agent")));
    dearest_first(&mut rows, |row| dollars(row, "cost"));
    rows.truncate(DEAREST);
    rows
}

/// A row's cells: its session and agent as code, `cost` as dollars, and every
/// other of `columns` as it is recorded.
pub(super) fn line(run: &Run, row: &Row, columns: &[&str]) -> TableRow {
    let cells = columns
        .iter()
        .map(|column| match *column {
            "session" | "agent" => Cell::code(cell(row, column)),
            "cost" => recorded(&[row]),
            _ => Cell::text(cell(row, column)),
        })
        .collect();
    TableRow {
        cells,
        evidence: evidence(run, &[row]),
    }
}

fn dearest_agents(run: &Run, page: &mut Page<'_>, rows: &[&Row]) {
    page.heading(2, "The dearest agents");
    let agents = only(rows, |row| !is_driver(row) && !is_call(row));
    if agents.is_empty() {
        page.text(sentences::NONE);
        return;
    }
    page.text("The ten dearest, the drivers apart (Sessions has theirs).");
    let mut columns = vec![Column::key("Session"), Column::key("Agent")];
    columns.extend(
        [
            "Role",
            "Item",
            "Model",
            "Requests",
            "Peak",
            "Dollars",
            "Started as",
        ]
        .map(Column::new),
    );
    let table: Vec<TableRow> = dearest(&agents)
        .into_iter()
        .map(|row| {
            line(
                run,
                row,
                &[
                    "session",
                    "agent",
                    "role",
                    "item",
                    "model",
                    "requests",
                    "peak",
                    "cost",
                    "description",
                ],
            )
        })
        .collect();
    page.table(&columns, &table);
}

fn dearest_calls(run: &Run, page: &mut Page<'_>, rows: &[&Row]) {
    page.heading(2, "The dearest paid CLI calls");
    let paid = only(rows, is_paid);
    if paid.is_empty() {
        page.text("None: no CLI call was priced over $0.");
        return;
    }
    let total = self::paid(&paid);
    let mut columns = vec![Column::key("Session"), Column::key("Call")];
    columns.extend(["Role", "Item", "Model", "Tokens", "Dollars", "Started as"].map(Column::new));
    let table: Vec<TableRow> = dearest(&paid)
        .into_iter()
        .map(|row| {
            // A call's peak holds its input, cache read and cache write
            // tokens together.
            line(
                run,
                row,
                &[
                    "session",
                    "agent",
                    "role",
                    "item",
                    "model",
                    "peak",
                    "cost",
                    "description",
                ],
            )
        })
        .collect();
    page.table(&columns, &table);
    let calls = paid.len().to_string();
    page.text(&format!(
        "All the paid CLI calls: {calls}, {total} dollars."
    ));
    let evidence = evidence(run, &paid);
    page.summary("Paid CLI calls", &calls, &evidence);
    page.summary("Paid CLI calls, dollars", &total, &evidence);
}

/// The operator's question a row's work answers: its item's, or with no item
/// the first word's of what it was started as.
pub(super) fn question(row: &Row) -> &str {
    let named = match cell(row, "item") {
        UNKNOWN => cell(row, "description")
            .split_whitespace()
            .next()
            .unwrap_or_default(),
        item => qref_of(item).unwrap_or(item),
    };
    if is_qref(named) { named } else { UNKNOWN }
}

fn no_step(run: &Run, page: &mut Page<'_>, rows: &[&Row]) {
    page.heading(2, "Charged to no step");
    let steps: Option<BTreeSet<&str>> = run
        .state()
        .map(|steps| steps.iter().map(|row| cell(row, "step")).collect());
    let mut charged = only(rows, |row| {
        let item = cell(row, "item");
        !is_driver(row)
            && (item == UNKNOWN || steps.as_ref().is_some_and(|steps| !steps.contains(item)))
    });
    if charged.is_empty() {
        page.text(sentences::NONE);
        return;
    }
    charged.sort_by_key(|row| cell(row, "agent"));
    dearest_first(&mut charged, |row| dollars(row, "cost"));
    let sessions = run.sessions();
    charged.sort_by_key(|row| {
        sessions
            .iter()
            .position(|session| session == cell(row, "session"))
    });
    let mut columns = vec![Column::key("Session"), Column::key("Agent")];
    columns.extend(
        [
            "Started as",
            "Role",
            "Model",
            "Requests",
            "Dollars",
            "Question",
        ]
        .map(Column::new),
    );
    let mut table: Vec<TableRow> = charged
        .iter()
        .map(|row| {
            let mut shown = line(
                run,
                row,
                &[
                    "session",
                    "agent",
                    "description",
                    "role",
                    "model",
                    "requests",
                    "cost",
                ],
            );
            shown.cells.push(Cell::text(question(row)));
            shown
        })
        .collect();
    if charged.len() > 1 {
        let unknown = || Cell::text(UNKNOWN);
        table.push(TableRow {
            cells: vec![
                Cell::text("all"),
                unknown(),
                unknown(),
                unknown(),
                unknown(),
                requests(&charged),
                recorded(&charged),
                unknown(),
            ],
            evidence: evidence(run, &charged),
        });
    }
    page.table(&columns, &table);
}

fn drivers(run: &Run, page: &mut Page<'_>, rows: &[&Row], once: &[&Row]) {
    page.heading(3, "The drivers apart");
    let driving = only(rows, is_driver);
    if driving.is_empty() {
        page.text(sentences::NONE);
    } else {
        let mut columns = vec![Column::key("Session"), Column::key("Role")];
        columns.extend(["Model", "Requests", "Dollars"].map(Column::new));
        let mut table: Vec<TableRow> = driving
            .iter()
            .map(|row| line(run, row, &["session", "role", "model", "requests", "cost"]))
            .collect();
        if table.len() > 1 {
            let sums = only(once, is_driver);
            table.push(TableRow {
                cells: vec![
                    Cell::text("all"),
                    Cell::text(UNKNOWN),
                    Cell::text(UNKNOWN),
                    requests(&sums),
                    recorded(&sums),
                ],
                evidence: evidence(run, &sums),
            });
        }
        page.table(&columns, &table);
    }
    let looped = |row: &Row| cell(row, "agent") == LOOP_AGENT && dollars(row, "cost").is_some();
    let (every, summed) = (only(rows, looped), only(once, looped));
    let sessions: BTreeSet<&str> = every.iter().map(|row| cell(row, "session")).collect();
    let spend = paid(&summed);
    page.text(&format!(
        "The loop driver's spend: {spend} over {} sessions.",
        sessions.len()
    ));
    page.summary("Loop driver", &spend, &evidence(run, &summed));
    let repeated = every.len() - summed.len();
    if repeated > 0 {
        page.text(&format!(
            "{repeated} loop driver rows of a protocol-1 record repeat an earlier one's transcript and are counted once."
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::{KEY_PREFIX, PriceTable, Row, cell, first_rate};
    use crate::implement_epic::{
        cost::{
            cli::{USAGE_HEADER, parse_usage, price_usage},
            render_agents,
        },
        records::named_rows,
    };

    /// #9834: only a call that used tokens for $0 was on a subscription.
    #[test]
    fn a_call_that_used_nothing_is_read_as_metered() {
        let prices = PriceTable::shipped().expect("prices");
        let rate = |input: &str| {
            let row: Row = [
                ("agent", format!("{KEY_PREFIX}s1:review:1:codex:1:ok")),
                ("model", "gpt-6.3-astra".to_owned()),
                ("cost", "0.0000".to_owned()),
                ("input", input.to_owned()),
            ]
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect();
            first_rate(&row, &prices).expect("a rate").input
        };
        assert_eq!(rate("10"), 0);
        assert!(rate("0") > 0);
    }

    /// The billing mode that the usage row gives decides through the costs
    /// comment, whatever its rounded amount says.
    #[test]
    fn a_recorded_billing_mode_prices_the_call() {
        let prices = PriceTable::shipped().expect("prices");
        let recorded = |billing: &str, input: &str| -> Row {
            let usage = format!(
                "{USAGE_HEADER}\ns1\treview\t1\tcodex\t1\tgpt-6.3-astra\t{input}\t0\t0\t0\t0\t1\t2026-12-01T10:00:00Z\t2026-12-01T10:00:01Z\tok\t0\t{billing}\n"
            );
            let calls = parse_usage("u", &usage).expect("a usage row");
            let agents = price_usage(&calls, &prices).expect("priced");
            let table = render_agents("K", 1, &agents, None);
            let lines: Vec<&str> = table.lines().collect();
            let mut row = named_rows(&lines[1..], &mut Vec::new())
                .pop()
                .expect("a recorded row");
            // As the audit's reader names a call, by its key.
            row.insert("agent".to_owned(), cell(&row, "key").to_owned());
            row
        };
        for input in ["0", "1"] {
            for (billing, metered) in [("metered", true), ("subscription", false)] {
                let mut row = recorded(billing, input);
                assert_eq!(cell(&row, "cost"), "0.0000", "{billing} {input}");
                let rate = first_rate(&row, &prices).expect("a rate").input;
                assert_eq!(rate > 0, metered, "{billing} {input}");
                // An older record says nothing: the amount decides as before.
                row.remove("billing");
                let rate = first_rate(&row, &prices).expect("a rate").input;
                assert_eq!(rate > 0, input == "0", "{billing} {input}");
            }
        }
    }
}
