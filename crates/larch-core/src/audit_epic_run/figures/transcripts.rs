//! *The driver* from the transcripts (#9232): what filled the session agents'
//! contexts, what the loop driver spent its requests on, and the skill
//! version each session ran.
//!
//! The operator's words are in no table `read` writes, so none is here.

use super::{
    driver::Driver,
    helpers::{UNKNOWN, code, count, float, known, money, pct, secs},
    page::{Cell, Column, Page, TableRow},
    run::{MESSAGES_FILE, Row, SKILLS_FILE, cell},
    sentences,
};
use crate::{
    audit_epic_run::read::{AGENTS_FILE, SESSIONS_FILE},
    implement_epic::cost::{
        Request,
        driver::ROLE as LOOP_ROLE,
        prices::{Billing, PriceTable},
    },
};
use std::collections::{BTreeMap, BTreeSet};

/// The model family `/implement-epic` names for its loop driver; a test holds
/// it to the skill's own text.
const LOOP_MODEL: &str = "sonnet";
/// Those in a dollar.
const PICODOLLARS: f64 = 1e12;
/// The columns of `contexts.tsv` that count characters.
const SOURCES: [&str; 7] = [
    "operator",
    "agents",
    "handbacks",
    "text",
    "calls",
    "results",
    "harness",
];
/// What begins a turn of the loop driver, in the table's order.
const PROMPTS: [&str; 6] = [
    "operator",
    "answer",
    "checkpoint",
    "relay",
    "notice",
    "other",
];

const CONTEXTS: &str = "What each span added to the session agent's context, in characters, since tokens can't be split by source. A span runs from the transcript's start, the session's first checkpoint or a compaction to the next of these, or to the end. *Operator*: the operator's messages. *Agents*: other agents' messages and the session agent's own starting prompt. *Hand-backs*: what its agents handed back. *Text*: its own text. *Calls*: its tool calls' input. *Results*: every other tool result. *Harness*: reminders, notices, compaction summaries and other attachments. Its thinking, the system prompt and the tool definitions are in none: *Opening* holds the last two.";
const COMPACTIONS: &str = "The session agent's compactions, its context in tokens before and after each. A row of `none`: its transcript has no compaction.";
const DRAINS: &str = "The session agent's context, in tokens. *Opening*: at its first request. *First checkpoint*: on the first checkpoint line. *Drained*: when it began to drain, `none` where every checkpoint it ran said its context was under the limit. *From*: `recorded`, the costs comment's drain line; `transcript`, the checkpoint output read there; `checkpoint`, the first kept checkpoint line at or past the limit, which says only that the limit had been reached by then.";
const MODELS: &str = "One row a cost row of the loop driver. *The skill's*: the model family `/implement-epic` names for it. *Same* compares each of the row's models with it by family.";
const REQUESTS: &str = "The loop driver's requests in the interval its cost row priced for the session, by what began their turn: `operator`, the operator's message; `answer`, the operator's answer to its question; `checkpoint`, a session agent's hand-back; `relay`, another agent's message; `notice`, the harness's alone; `other`, no input before it. The first of these names a turn that several began. Dollars are each request's tokens at its model's prices, times the model's factor past its size threshold, and - where no request had a price.";
const MESSAGES: &str = "The operator's turns in the loop driver's interval; a session with no row had none there. *Time* and *Prompt*: each message, and each answer to a question. *Purpose*: what the driver did for the run in the turn, from the larch commands it ran, `ask` for a question to the operator and `relay` for a message to an agent. The operator's words are left out.";
const VERSIONS: &str = "*Recorded* and *Source commit*: the release and source commit the session's costs comment names. *Changed*: whether the release differs from that of the same loop's session before; - for a loop's first, and where either is unknown.";

/// Write the tables.
pub fn write(driver: &Driver<'_>, prices: &PriceTable, page: &mut Page<'_>) {
    contexts(driver, page);
    compactions(driver, page);
    drains(driver, page);
    loop_model(driver, page);
    let work = LoopWork::new(driver, prices);
    by_prompt(driver, work.as_ref(), page);
    messages(driver, work.as_ref(), page);
    versions(driver, page);
}

/// The columns of a table whose first `keys` cells tell its rows apart.
fn columns(keys: usize, names: &[&str]) -> Vec<Column> {
    names
        .iter()
        .enumerate()
        .map(|(at, name)| {
            if at < keys {
                Column::key(name)
            } else {
                Column::new(name)
            }
        })
        .collect()
}

/// The row of `session`: its key, then `cells`.
fn row(driver: &Driver<'_>, session: &str, cells: impl IntoIterator<Item = Cell>) -> TableRow {
    TableRow {
        cells: std::iter::once(Cell::code(session)).chain(cells).collect(),
        evidence: driver.shown_by(session),
    }
}

/// The row of a session nothing is known of, `cells` cells after its key.
fn unknown_row(driver: &Driver<'_>, session: &str, cells: usize) -> TableRow {
    row(driver, session, vec![Cell::text(UNKNOWN); cells])
}

/// The covered sessions, in start order.
fn sessions<'a>(driver: &Driver<'a>) -> impl Iterator<Item = &'a str> + use<'a> {
    driver
        .run
        .rows(SESSIONS_FILE)
        .iter()
        .map(|row| cell(row, "session"))
}

/// The rows of `session` among `rows`.
fn of<'a>(rows: &'a [Row], session: &str) -> impl Iterator<Item = &'a Row> {
    rows.iter()
        .filter(move |row| cell(row, "session") == session)
}

/// The session agent's rows of `session` among a table of both drivers'.
fn of_agent<'a>(rows: &'a [Row], session: &str) -> impl Iterator<Item = &'a Row> {
    of(rows, session).filter(|row| cell(row, "driver") == "session")
}

fn contexts(driver: &Driver<'_>, page: &mut Page<'_>) {
    page.heading(3, "Context by source");
    let Some(spans) = driver.run.table("contexts.tsv") else {
        page.text(sentences::NO_CONTEXTS);
        return;
    };
    let mut rows = Vec::new();
    for session in sessions(driver) {
        rows.extend(of_agent(spans, session).map(|span| {
            let all = SOURCES
                .iter()
                .map(|source| count(span, source))
                .sum::<Option<u64>>();
            let recorded = ["span", "from", "to", "end"].into_iter().chain(SOURCES);
            row(
                driver,
                session,
                recorded
                    .map(|column| Cell::text(cell(span, column)))
                    .chain([Cell::text(known(all, |all| all.to_string()))]),
            )
        }));
    }
    page.table(
        &columns(
            2,
            &[
                "Session",
                "Span",
                "From",
                "To",
                "Ends at",
                "Operator",
                "Agents",
                "Hand-backs",
                "Text",
                "Calls",
                "Results",
                "Harness",
                "All",
            ],
        ),
        &rows,
    );
    page.text(CONTEXTS);
}

fn compactions(driver: &Driver<'_>, page: &mut Page<'_>) {
    page.heading(3, "Compactions");
    let Some(recorded) = driver.run.table("compactions.tsv") else {
        page.text(sentences::NO_COMPACTIONS);
        return;
    };
    let mut rows = Vec::new();
    for session in sessions(driver) {
        let before = rows.len();
        rows.extend(of_agent(recorded, session).map(|one| {
            row(
                driver,
                session,
                ["time", "trigger", "before", "after"].map(|column| Cell::text(cell(one, column))),
            )
        }));
        // `read` writes a row of `-` for a session with no transcript.
        if rows.len() == before {
            rows.push(row(driver, session, vec![Cell::text("none"); 4]));
        }
    }
    page.table(
        &columns(2, &["Session", "Time", "Trigger", "Before", "After"]),
        &rows,
    );
    page.text(COMPACTIONS);
}

fn drains(driver: &Driver<'_>, page: &mut Page<'_>) {
    page.heading(3, "Opening and drain");
    let Some(recorded) = driver.run.table("drivers.tsv") else {
        page.text(sentences::NO_DRIVERS);
        return;
    };
    let checkpoints = driver.run.rows("checkpoints.tsv");
    let agents = driver.run.rows(AGENTS_FILE);
    let rows: Vec<TableRow> = sessions(driver)
        .flat_map(|session| of_agent(recorded, session).map(move |one| (session, one)))
        .map(|(session, one)| {
            let first = of(checkpoints, session)
                .next()
                .map_or(UNKNOWN, |line| cell(line, "context"));
            let [transcript, opening, rest @ ..] =
                ["transcript", "opening", "drained", "context", "from"]
                    .map(|column| cell(one, column));
            // A transcript found may hold no request.
            let opening = if opening == UNKNOWN {
                of(agents, session)
                    .find(|agent| cell(agent, "role") == "session")
                    .map_or(UNKNOWN, |agent| cell(agent, "opening"))
            } else {
                opening
            };
            row(
                driver,
                session,
                [transcript, opening, first]
                    .into_iter()
                    .chain(rest)
                    .map(Cell::text),
            )
        })
        .collect();
    page.table(
        &columns(
            1,
            &[
                "Session",
                "Transcript",
                "Opening",
                "First checkpoint",
                "Drained",
                "Its context",
                "From",
            ],
        ),
        &rows,
    );
    page.text(DRAINS);
}

/// A model's family: the first word of its name after `claude-`.
fn family(model: &str) -> String {
    let model = model.to_lowercase();
    let name = model.strip_prefix("claude-").unwrap_or(&model);
    name.split('-').next().unwrap_or(name).to_owned()
}

/// Whether `models` are all of the family the skill names.
fn same(models: &[&str]) -> String {
    let matching: Vec<&str> = models
        .iter()
        .copied()
        .filter(|model| family(model) == LOOP_MODEL)
        .collect();
    if models.is_empty() {
        "unknown".to_owned()
    } else if matching.len() == models.len() {
        "yes".to_owned()
    } else if matching.is_empty() {
        "no".to_owned()
    } else {
        format!("mixed: {} of {}", matching.join(", "), models.len())
    }
}

fn loop_model(driver: &Driver<'_>, page: &mut Page<'_>) {
    page.heading(3, "The loop driver's model");
    let rows: Vec<TableRow> = driver
        .run
        .rows(AGENTS_FILE)
        .iter()
        .filter(|agent| cell(agent, "role") == LOOP_ROLE)
        .map(|agent| {
            let models: Vec<&str> = cell(agent, "model")
                .split(',')
                .map(str::trim)
                .filter(|model| !matches!(*model, "" | UNKNOWN))
                .collect();
            let shown = if models.is_empty() {
                Cell::text(UNKNOWN)
            } else {
                Cell::codes(&models)
            };
            row(
                driver,
                cell(agent, "session"),
                [shown, Cell::text(LOOP_MODEL), Cell::text(same(&models))],
            )
        })
        .collect();
    if rows.is_empty() {
        page.text(sentences::NO_LOOP);
        return;
    }
    page.table(
        &columns(1, &["Session", "Model", "The skill's", "Same"]),
        &rows,
    );
    page.text(MODELS);
}

/// Requests, and what those with a price cost.
#[derive(Clone, Copy, Default)]
struct Spent {
    requests: u64,
    /// In picodollars; `None` while none had a price.
    cost: Option<u128>,
}

impl Spent {
    const fn and(self, other: Self) -> Self {
        Self {
            requests: self.requests + other.requests,
            cost: match (self.cost, other.cost) {
                (Some(one), Some(two)) => Some(one + two),
                (one, None) => one,
                (None, two) => two,
            },
        }
    }

    fn dollars(self) -> Option<f64> {
        self.cost
            .and_then(|cost| u64::try_from(cost).ok())
            .map(|cost| float(cost) / PICODOLLARS)
    }
}

/// A turn of the loop driver's.
struct Turn<'a> {
    line: &'a Row,
    /// Its requests in the interval the driver's cost row priced.
    spent: Spent,
}

/// One session's turns, and the requests of its interval with no price.
struct Turns<'a> {
    turns: Vec<Turn<'a>>,
    unpriced: u64,
}

/// What the loop driver did in each covered session.
struct LoopWork<'a> {
    /// `None` for a session with no transcript, or an empty interval.
    sessions: Vec<(&'a str, Option<Turns<'a>>)>,
    /// The models with no price.
    unpriced: BTreeSet<&'a str>,
}

/// What a line of `loop-requests.tsv` cost, when its model has a price.
fn request_cost(line: &Row, prices: &PriceTable) -> Option<u128> {
    let request = Request {
        input: count(line, "input")?,
        output: count(line, "output")?,
        cache_read: count(line, "read")?,
        write_5m: count(line, "write5m")?,
        write_1h: count(line, "write1h")?,
        ..Request::default()
    };
    let rate = prices.lookup(cell(line, "model"), Billing::Metered).ok()?;
    Some(rate.cost(&request))
}

impl<'a> LoopWork<'a> {
    /// `None` for a read made before it wrote the loop driver's tables.
    fn new(driver: &Driver<'a>, prices: &PriceTable) -> Option<Self> {
        let turns = driver.run.table("loop-turns.tsv")?;
        let requests = driver.run.table("loop-requests.tsv")?;
        let mut unpriced = BTreeSet::new();
        let sessions = sessions(driver)
            .map(|session| {
                let mut spent: BTreeMap<&str, Spent> = BTreeMap::new();
                let mut without = 0;
                for line in of(requests, session).filter(|line| cell(line, "turn") != UNKNOWN) {
                    let cost = request_cost(line, prices);
                    if cost.is_none() {
                        without += 1;
                        unpriced.insert(cell(line, "model"));
                    }
                    let sum = spent.entry(cell(line, "turn")).or_default();
                    *sum = sum.and(Spent { requests: 1, cost });
                }
                let read = (!spent.is_empty()).then(|| Turns {
                    turns: of(turns, session)
                        .map(|line| Turn {
                            line,
                            spent: spent.get(cell(line, "turn")).copied().unwrap_or_default(),
                        })
                        .collect(),
                    unpriced: without,
                });
                (session, read)
            })
            .collect();
        Some(Self { sessions, unpriced })
    }
}

/// `<session>, <n>` for each with any, `; ` between, each count also a cell
/// of `figures.tsv` named `<what>, <session>`.
fn counted<'a>(
    driver: &Driver<'_>,
    what: &str,
    sessions: impl Iterator<Item = (&'a str, u64)>,
    page: &mut Page<'_>,
) -> String {
    sessions
        .filter(|(_, count)| *count > 0)
        .map(|(session, count)| {
            page.summary(
                &format!("{what}, {session}"),
                &count.to_string(),
                &driver.shown_by(session),
            );
            format!("{}, {count}", code(session))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn by_prompt(driver: &Driver<'_>, work: Option<&LoopWork<'_>>, page: &mut Page<'_>) {
    page.heading(3, "The loop driver's requests by prompt");
    let Some(work) = work else {
        page.text(sentences::NO_LOOP_REQUESTS);
        return;
    };
    let mut rows = Vec::new();
    for (session, read) in &work.sessions {
        let Some(read) = read else {
            rows.push(unknown_row(driver, session, 6));
            continue;
        };
        let sum = |turns: &[&Turn<'_>]| {
            turns
                .iter()
                .fold(Spent::default(), |sum, turn| sum.and(turn.spent))
        };
        let priced: Vec<&Turn<'_>> = read
            .turns
            .iter()
            .filter(|turn| turn.spent.requests > 0)
            .collect();
        let all = sum(&priced);
        let of_prompt = |prompt: &str| -> Vec<&Turn<'_>> {
            priced
                .iter()
                .copied()
                .filter(|turn| cell(turn.line, "prompt") == prompt)
                .collect()
        };
        let groups = PROMPTS
            .map(|prompt| (prompt, of_prompt(prompt)))
            .into_iter()
            .chain([("all", priced.clone())]);
        for (prompt, turns) in groups.filter(|(_, turns)| !turns.is_empty()) {
            let spent = sum(&turns);
            let share = spent
                .dollars()
                .zip(all.dollars())
                .map_or_else(|| UNKNOWN.to_owned(), |(own, all)| pct(own, all));
            rows.push(row(
                driver,
                session,
                [
                    prompt.to_owned(),
                    turns.len().to_string(),
                    spent.requests.to_string(),
                    pct(float(spent.requests), float(all.requests)),
                    known(spent.dollars(), money),
                    share,
                ]
                .map(Cell::text),
            ));
        }
    }
    page.table(
        &columns(
            2,
            &[
                "Session",
                "Prompt",
                "Turns",
                "Requests",
                "Of its requests",
                "Dollars",
                "Of its dollars",
            ],
        ),
        &rows,
    );
    let without = counted(
        driver,
        "Requests with no price",
        work.sessions
            .iter()
            .filter_map(|(session, read)| read.as_ref().map(|read| (*session, read.unpriced))),
        page,
    );
    if !without.is_empty() {
        let models: Vec<String> = work.unpriced.iter().map(|model| code(model)).collect();
        page.text(&format!(
            "With no price, counted in no dollars: {without} ({}).",
            models.join(", ")
        ));
    }
    page.text(REQUESTS);
}

fn messages(driver: &Driver<'_>, work: Option<&LoopWork<'_>>, page: &mut Page<'_>) {
    page.heading(3, "The operator's messages");
    let Some(work) = work else {
        page.text(sentences::NO_LOOP_TURNS);
        return;
    };
    let mut rows = Vec::new();
    let mut outside = Vec::new();
    for (session, read) in &work.sessions {
        let Some(read) = read else {
            rows.push(unknown_row(driver, session, 5));
            continue;
        };
        let (within, without): (Vec<_>, Vec<_>) = read
            .turns
            .iter()
            .filter(|turn| cell(turn.line, "messages") != UNKNOWN)
            .partition(|turn| turn.spent.requests > 0);
        outside.push((*session, u64::try_from(without.len()).unwrap_or(u64::MAX)));
        rows.extend(within.into_iter().map(|turn| {
            let (kinds, times): (Vec<&str>, Vec<&str>) = cell(turn.line, "messages")
                .split(',')
                .filter_map(|message| message.split_once('@'))
                .unzip();
            row(
                driver,
                session,
                [
                    times.join(", "),
                    kinds.join(", "),
                    cell(turn.line, "purpose").replace(',', ", "),
                    turn.spent.requests.to_string(),
                    known(turn.spent.dollars(), money),
                ]
                .map(Cell::text),
            )
        }));
    }
    if rows.is_empty() {
        page.text(sentences::NO_OPERATOR_TURN);
    } else {
        page.table(
            &columns(
                2,
                &[
                    "Session", "Time", "Prompt", "Purpose", "Requests", "Dollars",
                ],
            ),
            &rows,
        );
    }
    let without = counted(
        driver,
        "Turns outside the interval",
        outside.into_iter(),
        page,
    );
    if !without.is_empty() {
        page.text(&format!("Outside the interval, left out: {without}."));
    }
    if !rows.is_empty() {
        page.text(MESSAGES);
    }
}

fn versions(driver: &Driver<'_>, page: &mut Page<'_>) {
    page.heading(3, "Skill versions");
    if driver.run.table(SKILLS_FILE).is_none() {
        page.text(sentences::NO_VERSIONS);
        return;
    }
    // Whole, since a covered session's one before may not be covered.
    let skills = driver.run.whole(SKILLS_FILE);
    let recorded = |session: &str| {
        of(skills, session).next().map_or([UNKNOWN; 2], |skill| {
            ["version", "source"].map(|column| cell(skill, column))
        })
    };
    let loops: BTreeMap<&str, &str> = driver
        .run
        .rows(SESSIONS_FILE)
        .iter()
        .map(|row| (cell(row, "session"), cell(row, "loop")))
        .collect();
    let rows: Vec<TableRow> =
        sessions(driver)
            .map(|session| {
                let own_loop = loops[session];
                let [version, source] = recorded(session);
                let before = driver
                    .ran
                    .iter()
                    .filter(|row| cell(row, "loop") == own_loop && own_loop != UNKNOWN)
                    .map(|row| cell(row, "session"))
                    .take_while(|other| *other != session)
                    .last()
                    .map(|before| recorded(before)[0]);
                let changed =
                    match before {
                        Some(before) if ![before, version].contains(&UNKNOWN) => {
                            if before == version { "no" } else { "yes" }
                        }
                        _ => UNKNOWN,
                    };
                row(
                    driver,
                    session,
                    [
                        Cell::code(own_loop),
                        Cell::text(version),
                        Cell::code(source.get(..8).unwrap_or(source)),
                        Cell::text(changed),
                    ],
                )
            })
            .collect();
    page.table(
        &columns(
            1,
            &["Session", "Loop", "Recorded", "Source commit", "Changed"],
        ),
        &rows,
    );
    page.text(VERSIONS);
}

/// The sessions the loop drivers' transcripts show them start, by time and
/// number, each with the sessions whose transcript shows it.
#[must_use]
pub fn launches<'a>(driver: &Driver<'a>) -> BTreeMap<(i64, u32), Vec<&'a str>> {
    let mut launches: BTreeMap<(i64, u32), Vec<&str>> = BTreeMap::new();
    for line in driver.run.whole(MESSAGES_FILE) {
        if cell(line, "what") == "session"
            && let Some(time) = secs(cell(line, "time"))
            && let Ok(number) = cell(line, "number").parse()
        {
            launches
                .entry((time, number))
                .or_default()
                .push(cell(line, "session"));
        }
    }
    launches
}

/// When the operator wrote from `end` to `start`, by the transcripts of the
/// loop drivers of `sessions`.
#[must_use]
pub fn operator_wrote(driver: &Driver<'_>, sessions: [&str; 2], end: i64, start: i64) -> String {
    if driver.run.table(MESSAGES_FILE).is_none() {
        return "unknown".to_owned();
    }
    let messages = driver.run.whole(MESSAGES_FILE);
    // `read` writes a row of `-` for a session with no transcript.
    let is_read = |session: &&str| !of(messages, session).any(|line| cell(line, "what") == UNKNOWN);
    if !sessions.iter().any(is_read) {
        return UNKNOWN.to_owned();
    }
    // Two messages can share a second. The messages of two transcripts add up;
    // of one the two sessions share, a time stands as often as in the session
    // that has it most, as where a costs comment names no transcript.
    let [one, other] = sessions.map(|session| {
        let costs = driver.run.costs_lines(session)?;
        costs.transcript.as_deref()
    });
    let are_apart = one.zip(other).is_some_and(|(one, other)| one != other);
    let mut times: BTreeMap<&str, usize> = BTreeMap::new();
    for session in sessions {
        let mut own: BTreeMap<&str, usize> = BTreeMap::new();
        for time in of(messages, session)
            .filter(|line| cell(line, "what") == "operator")
            .map(|line| cell(line, "time"))
            .filter(|time| secs(time).is_some_and(|time| (end..=start).contains(&time)))
        {
            *own.entry(time).or_default() += 1;
        }
        for (time, count) in own {
            let most = times.entry(time).or_default();
            *most = if are_apart {
                *most + count
            } else {
                count.max(*most)
            };
        }
    }
    if times.is_empty() {
        return "none".to_owned();
    }
    times
        .into_iter()
        .flat_map(|(time, count)| std::iter::repeat_n(time, count))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::{LOOP_MODEL, same};

    #[test]
    fn the_loop_drivers_model_is_the_one_the_skill_names() {
        let skill = include_str!("../../../../../skills/implement-epic/SKILL.md");
        let named = skill
            .split_once("You are the loop driver")
            .and_then(|(_, text)| text.split_once("You run on "))
            .and_then(|(_, text)| text.split_once('.'))
            .map(|(model, _)| model.to_lowercase());
        assert_eq!(named.as_deref(), Some(LOOP_MODEL));
    }

    #[test]
    fn models_are_compared_by_family() {
        for (models, expected) in [
            (&["claude-sonnet-5-6"][..], "yes"),
            (&["claude-sonnet-5-6", "Sonnet"], "yes"),
            (&["claude-opus-5-6"], "no"),
            (&["sonnetto-1", "gpt-5"], "no"),
            (
                &["claude-opus-5-6", "claude-sonnet-5-6"],
                "mixed: claude-sonnet-5-6 of 2",
            ),
            (&[], "unknown"),
        ] {
            assert_eq!(same(models), expected, "{models:?}");
        }
    }
}
