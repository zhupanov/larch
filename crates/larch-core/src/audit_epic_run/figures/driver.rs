//! *The driver*: what the session agents spent around the owners, how long the
//! run waited on the operator, and what lies between one session and the next.
//!
//! [`transcripts`] writes the section's tables that need the transcripts.

use super::helpers::{known_dollars4, shown_amount, sum_amount};
use super::{
    cost::{is_call, question},
    helpers::{UNKNOWN, count, float, hms, known, money, secs},
    page::{Cell, Column, Page, TableRow},
    questions::{Asking, Questions},
    run::{Row, Run, STATE_FILE, cell, is_driver},
    sentences, transcripts,
};
use crate::implement_epic::cost::Amount;
use crate::{
    audit_epic_run::read::{AGENTS_FILE, SESSIONS_FILE, evidence::block_id},
    implement_epic::{
        blocks::key_started,
        cost::{cli::CallKey, prices::PriceTable},
        timeline::Answer,
        utc_seconds,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::{Bound, Range},
};

/// An interval longer than this is a pause, in seconds: the session agent's
/// cache lives an hour.
const PAUSE: i64 = 3600;
/// More missing numbers in a row than this are one row: a malformed record can
/// leave billions between two.
const MANY: u32 = 100;

const INTERVALS: &str = "Each row runs from the session agent's previous checkpoint line, or the session's start, to this one. *Requests* and *Dollars* are what it added in between, *Context at the end* and *Steps finished* what the line records. A session keeps at most one line per 10 minutes, plus its last.";
const PAUSES: &str = "In an interval over an hour nothing was handed back, landed or put on the waiting list, since each of those writes a checkpoint, and the session agent's one-hour cache lapsed unless it sent a request (*Requests*).";
const QUESTIONS: &str = "An answer settles the latest open asking of its ref. *Answer*: the operator's words, then the PR whose approval the answer lifted; - while it is open, and where the record has no words.";
const BETWEEN: &str = "*Gap*: from the end of the session before to this one's start. *Held*: each step an escalation or an open question held at any moment of the gap, and since when. *Operator*: when the operator wrote in the gap, by the transcripts of the two sessions' loop drivers; - where neither was found.";
const MISSING: &str = "A session agent that died before its first checkpoint leaves no costs comment: this table is where it shows. *The transcript*: the loop driver's shows it started the session then. *The numbering*: the number lies between two its loop recorded, and no record of any kind has it. Numbers below a loop's lowest are not counted, since a loop can start past 1.";
const BY_QUESTION: &str = "The agents and CLI calls whose cost row names the question, under its latest asking before the row's first request. *Agents* leaves out the CLI calls; *Rounds* are the rounds of those calls.";
const BOTH: &str = "*Both, a step*: the driver's dollars and the owners', over the steps the session finished; - where either is unknown.";

/// Write the section.
pub fn write(run: &Run, prices: &PriceTable, page: &mut Page<'_>) {
    page.heading(2, "The driver");
    if run.rows(SESSIONS_FILE).is_empty() {
        page.text(sentences::NO_SESSIONS);
        return;
    }
    let driver = Driver::new(run);
    driver.by_interval(page);
    driver.pauses(page);
    driver.asked(page);
    let missing = driver.missing();
    driver.between(page, &missing);
    driver.no_costs_row(page, &missing);
    driver.by_question(page);
    driver.both(page);
    transcripts::write(&driver, prices, page);
}

/// What the session agent did up to one checkpoint line since the one before.
struct Interval<'a> {
    session: &'a str,
    from: Option<i64>,
    till: Option<i64>,
    requests: Option<u64>,
    /// In ten-thousandths.
    dollars: Option<u64>,
    line: &'a Row,
}

impl Interval<'_> {
    fn length(&self) -> Option<i64> {
        Some(self.till? - self.from?)
    }

    /// The cells both its tables start with.
    fn cells(&self) -> Vec<Cell> {
        vec![
            Cell::code(self.session),
            Cell::text(known(self.from, utc_seconds)),
            Cell::text(known(self.till, utc_seconds)),
            Cell::text(known(self.length(), hms)),
            Cell::text(known(self.requests, |n| n.to_string())),
        ]
    }
}

/// What lies between a session's start and the end of the one before.
#[derive(Clone, Copy)]
enum Gap {
    Unknown,
    /// It started first.
    Overlap,
    /// From the end to the start.
    Of(i64, i64),
}

/// A session that recorded no costs.
struct Missing<'a> {
    /// Its key, or its number where nothing else is known of it.
    name: Cell,
    /// `None` for one the numbering alone shows.
    key: Option<&'a str>,
    known_from: &'static str,
    /// When the loop driver started it, where its transcript shows that.
    started: Option<i64>,
    /// Its loop and its number, where they are known.
    place: Option<(&'a str, u32)>,
    /// The session that started after the gap it falls in.
    before: Option<&'a str>,
    evidence: Vec<String>,
}

/// An asking by its place, or a question nobody asked in a session.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Asked<'a> {
    At(usize),
    Never(&'a str, &'a str),
}

/// A session the loop driver's transcript shows it started, with no costs
/// comment.
struct Launched<'a> {
    time: i64,
    number: u32,
    /// Its loop, where one of the transcript's own has room for its number.
    name: Option<&'a str>,
    /// Its key, where another record has it.
    key: Option<&'a str>,
    /// The session whose binding led to the transcript.
    bound: &'a str,
}

pub struct Driver<'a> {
    pub run: &'a Run,
    /// Every session with a costs comment, by when it started.
    pub ran: Vec<&'a Row>,
    /// Those `--session` kept.
    covered: BTreeSet<&'a str>,
    questions: Questions,
}

impl<'a> Driver<'a> {
    fn new(run: &'a Run) -> Self {
        Self {
            run,
            ran: by_start(
                run.whole(SESSIONS_FILE)
                    .iter()
                    .filter(|row| run.writer(cell(row, "session")).is_some()),
            ),
            covered: run
                .rows(SESSIONS_FILE)
                .iter()
                .map(|row| cell(row, "session"))
                .collect(),
            questions: Questions::of(run),
        }
    }

    /// The `block` comments of `sessions`, those `read` lists.
    fn blocks<'s>(
        &self,
        block: &str,
        sessions: impl IntoIterator<Item = &'s str>,
    ) -> BTreeSet<String> {
        sessions
            .into_iter()
            .map(|session| block_id(block, session))
            .filter(|id| self.run.has_evidence(id))
            .collect()
    }

    /// What shows `session`: its costs comment, else its anomalies', else its
    /// timeline's.
    #[must_use]
    pub fn shown_by(&self, session: &str) -> Vec<String> {
        self.run
            .shown_by(["costs", "anomalies", "timeline"], session)
    }

    fn intervals(&self) -> Vec<Interval<'a>> {
        let lines = self.run.rows("checkpoints.tsv");
        let mut intervals = Vec::new();
        for row in self.run.rows(SESSIONS_FILE) {
            let session = cell(row, "session");
            let mut from = secs(cell(row, "started"));
            let (mut requests, mut spent) = (Some(0), Some(0));
            for line in lines.iter().filter(|line| cell(line, "session") == session) {
                let till = secs(cell(line, "time"));
                let requests_then = count(line, "requests");
                // A difference of two bounds is no bound.
                let spent_then = known_dollars4(line, "dollars");
                intervals.push(Interval {
                    session,
                    from,
                    till,
                    requests: added(requests, requests_then),
                    dollars: added(spent, spent_then),
                    line,
                });
                (from, requests, spent) = (till, requests_then, spent_then);
            }
        }
        intervals
    }

    fn by_interval(&self, page: &mut Page<'_>) {
        page.heading(3, "By interval");
        let intervals = self.intervals();
        let mut rows = Vec::new();
        for session in self.run.rows(SESSIONS_FILE) {
            let session = cell(session, "session");
            let before = rows.len();
            for one in intervals.iter().filter(|one| one.session == session) {
                let each = one
                    .dollars
                    .zip(one.requests.filter(|requests| *requests > 0))
                    .map(|(spent, requests)| in_dollars(spent) / float(requests));
                let mut cells = one.cells();
                cells.extend([
                    Cell::text(cell(one.line, "context")),
                    Cell::text(known(one.dollars.map(in_dollars), money)),
                    Cell::text(known(each, money)),
                    Cell::text(cell(one.line, "finished")),
                ]);
                rows.push(TableRow {
                    cells,
                    evidence: self.shown_by(session),
                });
            }
            if rows.len() == before {
                let mut cells = vec![Cell::code(session)];
                cells.resize(9, Cell::text(UNKNOWN));
                rows.push(TableRow {
                    cells,
                    evidence: self.shown_by(session),
                });
            }
        }
        let columns = [
            Column::key("Session"),
            Column::new("From"),
            Column::key("To"),
            Column::new("Length"),
            Column::new("Requests"),
            Column::new("Context at the end"),
            Column::new("Dollars"),
            Column::new("Dollars a request"),
            Column::new("Steps finished"),
        ];
        page.table(&columns, &rows);
        page.text(INTERVALS);
    }

    fn pauses(&self, page: &mut Page<'_>) {
        page.heading(3, "Pauses over an hour");
        let intervals = self.intervals();
        if intervals.is_empty() {
            page.text(sentences::NO_CHECKPOINTS);
            return;
        }
        let rows: Vec<TableRow> = intervals
            .iter()
            .filter(|one| one.length().is_some_and(|length| length > PAUSE))
            .map(|one| TableRow {
                cells: one.cells(),
                evidence: self.shown_by(one.session),
            })
            .collect();
        if rows.is_empty() {
            page.text(sentences::NONE);
            return;
        }
        let columns = [
            Column::key("Session"),
            Column::new("From"),
            Column::key("To"),
            Column::new("Length"),
            Column::new("Requests"),
        ];
        page.table(&columns, &rows);
        page.text(PAUSES);
    }

    fn asked(&self, page: &mut Page<'_>) {
        page.heading(3, "Questions");
        if !self.questions.has_timeline {
            page.text(sentences::NO_QUESTIONS);
            return;
        }
        let covered: Vec<[Option<i64>; 2]> = self
            .run
            .rows(SESSIONS_FILE)
            .iter()
            .map(|row| ["started", "ended"].map(|column| secs(cell(row, column))))
            .collect();
        let is_covered = |time: i64| {
            covered.iter().any(|times| match times {
                [Some(start), Some(end)] => (*start..=*end).contains(&time),
                _ => true,
            })
        };
        let rows: Vec<TableRow> = self
            .questions
            .askings
            .iter()
            .filter(|asking| !self.run.selected || is_covered(asking.time))
            .map(|asking| {
                let answered = asking.answered.as_ref();
                let logged = std::iter::once(&asking.logged_by)
                    .chain(answered.map(|answered| &answered.logged_by));
                TableRow {
                    cells: vec![
                        Cell::text(&asking.question),
                        Cell::text(utc_seconds(asking.time)),
                        Cell::text(known(answered, |answered| utc_seconds(answered.time))),
                        Cell::text(known(answered, |answered| hms(answered.time - asking.time))),
                        Cell::text(joined(&asking.holds)),
                        Cell::text(&asking.text),
                        Cell::text(known(answered, |answered| words(&answered.answer))),
                    ],
                    evidence: self
                        .blocks("timeline", logged.map(String::as_str))
                        .into_iter()
                        .collect(),
                }
            })
            .collect();
        if rows.is_empty() {
            page.text(sentences::NONE_ASKED);
            return;
        }
        let columns = [
            Column::key("Ref"),
            Column::key("Asked"),
            Column::new("Answered"),
            Column::new("Open for"),
            Column::new("Holds"),
            Column::new("Question"),
            Column::new("Answer"),
        ];
        page.table(&columns, &rows);
        page.text(QUESTIONS);
    }

    /// The gap before the session at `i` of [`Self::ran`], which isn't the
    /// first.
    fn gap(&self, i: usize) -> Gap {
        let end = secs(cell(self.ran[i - 1], "ended"));
        match end.zip(secs(cell(self.ran[i], "started"))) {
            None => Gap::Unknown,
            Some((end, start)) if start < end => Gap::Overlap,
            Some((end, start)) => Gap::Of(end, start),
        }
    }

    /// The steps held in the gap from `end` to `start`, and the sessions whose
    /// timelines say since when.
    fn held(&self, end: i64, start: i64) -> (String, BTreeSet<&str>) {
        if !self.questions.has_timeline {
            return ("unknown".to_owned(), BTreeSet::new());
        }
        let mut holds: Vec<_> = self
            .questions
            .holds
            .iter()
            .filter(|hold| hold.is_in(end, start))
            .collect();
        holds.sort_by_key(|hold| (hold.from, &hold.step));
        let steps: Vec<String> = holds
            .iter()
            .map(|hold| format!("{} since {}", hold.step, utc_seconds(hold.from)))
            .collect();
        (
            joined(&steps),
            holds.iter().map(|hold| hold.logged_by.as_str()).collect(),
        )
    }

    fn between(&self, page: &mut Page<'_>, missing: &[Missing<'_>]) {
        page.heading(3, "Between sessions");
        let mut rows = Vec::new();
        for i in 1..self.ran.len() {
            let [before, row] = [self.ran[i - 1], self.ran[i]];
            let [after, session] = [before, row].map(|row| cell(row, "session"));
            if !self.covered.contains(session) {
                continue;
            }
            let both: Vec<String> = self.blocks("costs", [after, session]).into_iter().collect();
            // *Held* and *No costs row* rest on more than the two sessions.
            let with = |more: BTreeSet<String>| -> Vec<String> {
                more.into_iter()
                    .chain(both.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect()
            };
            let gap = self.gap(i);
            let nothing = (UNKNOWN.to_owned(), BTreeSet::new());
            let (length, (held, lines), operator) = match gap {
                Gap::Unknown => (UNKNOWN.to_owned(), nothing, UNKNOWN.to_owned()),
                Gap::Overlap => ("overlap".to_owned(), nothing, UNKNOWN.to_owned()),
                Gap::Of(end, start) => {
                    let (held, logged) = self.held(end, start);
                    let lines = self.blocks("timeline", logged);
                    let wrote = transcripts::operator_wrote(self, [after, session], end, start);
                    (hms(start - end), (held, lines), wrote)
                }
            };
            let lost: Vec<&Missing<'_>> = missing
                .iter()
                .filter(|one| one.before == Some(session))
                .collect();
            let names: Vec<&str> = lost.iter().map(|one| one.name.value()).collect();
            let shown: BTreeSet<String> = lost
                .iter()
                .flat_map(|one| one.evidence.iter().cloned())
                .collect();
            let mut cells: Vec<Cell> = [
                Cell::code(session),
                Cell::code(after),
                Cell::text(cell(before, "ended")),
                Cell::text(cell(row, "started")),
                Cell::text(length),
            ]
            .map(|cell| cell.resting_on(both.clone()))
            .into();
            cells.extend([
                Cell::text(held).resting_on(with(lines.clone())),
                Cell::text(operator).resting_on(both.clone()),
                Cell::text(joined(&names)).resting_on(with(shown.clone())),
            ]);
            rows.push(TableRow {
                cells,
                evidence: with(lines.into_iter().chain(shown).collect()),
            });
        }
        if rows.is_empty() {
            page.text(if self.run.selected {
                sentences::FIRST_SESSIONS
            } else {
                sentences::ONE_SESSION
            });
            return;
        }
        let columns: Vec<Column> = std::iter::once(Column::key("Session"))
            .chain(
                [
                    "After",
                    "Ended",
                    "Started",
                    "Gap",
                    "Held",
                    "Operator",
                    "No costs row",
                ]
                .map(Column::new),
            )
            .collect();
        page.table(&columns, &rows);
        page.text(BETWEEN);
    }

    /// The number of the session of `row` in its loop: the sessions table's,
    /// or for protocol 1, which has none there, its session agent's item.
    fn number(&self, row: &Row) -> Option<u32> {
        let session = cell(row, "session");
        cell(row, "number").parse().ok().or_else(|| {
            self.run
                .whole(AGENTS_FILE)
                .iter()
                .find(|agent| cell(agent, "session") == session && cell(agent, "role") == "session")
                .and_then(|agent| cell(agent, "item").parse().ok())
        })
    }

    /// The sessions the loop drivers' transcripts show them start that have no
    /// costs comment, by time. `loops` are each loop's recorded sessions, by
    /// number.
    fn launched(&self, loops: &BTreeMap<&'a str, BTreeMap<u32, &'a str>>) -> Vec<Launched<'a>> {
        let launches = transcripts::launches(self);
        let times: BTreeSet<i64> = launches.keys().map(|(time, _)| *time).collect();
        let called: Vec<(i64, u32)> = launches.keys().copied().collect();
        // From the next recorded session's key on, a call is no longer that of
        // the session of `key`.
        let is_before_next = |key: i64, call: i64| {
            self.ran
                .iter()
                .filter_map(|row| key_time(cell(row, "session")))
                .filter(|other| key < *other)
                .all(|later| call < later)
        };
        let mut lost: Vec<Launched<'a>> = Vec::new();
        for ((time, number), shown_in) in launches {
            let before = times.range(..time).next_back().copied();
            let next = times.range(time + 1..).next().copied();
            // `loop-start` makes a session's key right before the call.
            let is_new = |key: i64| key <= time && before.is_none_or(|before| before < key);
            let is_recorded = self.ran.iter().any(|row| {
                let session = cell(row, "session");
                let its_own = if cell(row, "protocol") == "1" {
                    // Protocol 1's session agent made its key after the call.
                    key_time(session)
                        .is_some_and(|key| time <= key && next.is_none_or(|next| key < next))
                } else {
                    let ended = secs(cell(row, "ended"));
                    key_time(session).is_some_and(|key| {
                        if key <= time {
                            ended.map_or_else(
                                || is_new(key) && is_before_next(key, time),
                                |ended| time <= ended,
                            )
                        } else {
                            // A key is issued past the clock when the clock is
                            // not past the last one. The call is then the last
                            // of the session's number before its end, or
                            // where that is unknown, up to the first call
                            // from its key on that no later session's key
                            // precedes.
                            let until = ended.unwrap_or_else(|| {
                                times
                                    .range(key..)
                                    .next()
                                    .copied()
                                    .filter(|call| is_before_next(key, *call))
                                    .unwrap_or(key)
                            });
                            shown_in.contains(&session)
                                && self.number(row) == Some(number)
                                && !called.iter().any(|(other, of)| {
                                    *of == number && (time + 1..=until).contains(other)
                                })
                        }
                    })
                };
                its_own && self.number(row).is_none_or(|own| own == number)
            });
            if is_recorded {
                continue;
            }
            let bound = shown_in
                .iter()
                .rfind(|session| key_time(session).is_some_and(|key| key <= time))
                .unwrap_or(&shown_in[0]);
            // The loop of the recorded session nearest before it, else after
            // it, whose numbers rise past this one's right then.
            let has_room = |name: &str| {
                loops.get(name).is_some_and(|sessions| {
                    sessions.iter().all(|(other, session)| {
                        key_time(session).is_none_or(|key| {
                            if key <= time {
                                *other < number
                            } else {
                                *other > number
                            }
                        })
                    })
                })
            };
            let (earlier, later): (Vec<&Row>, Vec<&Row>) = self
                .ran
                .iter()
                .copied()
                .filter(|row| shown_in.contains(&cell(row, "session")))
                .partition(|row| key_time(cell(row, "session")).is_some_and(|key| key <= time));
            let name = earlier
                .into_iter()
                .rev()
                .chain(later)
                .map(|row| cell(row, "loop"))
                .find(|name| has_room(name));
            let key = self
                .run
                .epic_sessions
                .iter()
                .map(String::as_str)
                .rfind(|key| self.run.writer(key).is_none() && key_time(key).is_some_and(is_new));
            // A call made again for the same session starts no other.
            let is_again = lost
                .iter()
                .any(|one| one.number == number && name.is_some() && one.name == name);
            if !is_again {
                lost.push(Launched {
                    time,
                    number,
                    name,
                    key,
                    bound,
                });
            }
        }
        lost
    }

    /// The row of a session the loop driver's transcript shows it started.
    fn in_transcript(&self, one: &Launched<'a>) -> Missing<'a> {
        let before = (1..self.ran.len())
            .find(|i| matches!(self.gap(*i), Gap::Of(end, start) if (end..=start).contains(&one.time)))
            .map(|i| cell(self.ran[i], "session"));
        let name = one.key.map_or_else(
            || session_number(one.name.unwrap_or(UNKNOWN), one.number),
            Cell::code,
        );
        let shown: BTreeSet<String> = one
            .key
            .into_iter()
            .chain([one.bound])
            .flat_map(|session| self.shown_by(session))
            .collect();
        Missing {
            name,
            key: one.key,
            known_from: "the transcript",
            started: Some(one.time),
            place: one.name.map(|name| (name, one.number)),
            before,
            evidence: shown.into_iter().collect(),
        }
    }

    /// The sessions of the epic that recorded no costs: by loop and number,
    /// then those whose number or loop can't be told.
    fn missing(&self) -> Vec<Missing<'a>> {
        // Each loop's recorded sessions, by number.
        let mut loops: BTreeMap<&str, BTreeMap<u32, &'a str>> = BTreeMap::new();
        let mut placed: BTreeMap<&str, (&str, u32)> = BTreeMap::new();
        for row in &self.ran {
            if let Some(number) = self.number(row) {
                let [session, name] = ["session", "loop"].map(|column| cell(row, column));
                loops.entry(name).or_default().insert(number, session);
                placed.insert(session, (name, number));
            }
        }
        let launched = self.launched(&loops);
        let starts = self.run.starts();
        let mut numbered: BTreeMap<(&str, u32), &'a str> = BTreeMap::new();
        // The transcripts tell a number outright, before any is worked out.
        let mut taken: BTreeSet<(&str, u32)> = launched
            .iter()
            .filter_map(|one| Some((one.name?, one.number)))
            .collect();
        let mut told: BTreeSet<&str> = launched.iter().filter_map(|one| one.key).collect();
        // Such a session recorded no number, so its start tells it: the lowest
        // free one between the numbered session before it and that loop's next.
        // Without a costs comment it recorded no loop either, and takes that
        // of the numbered session before it.
        let loop_of: BTreeMap<&str, &str> = self
            .ran
            .iter()
            .map(|row| (cell(row, "session"), cell(row, "loop")))
            .collect();
        for (i, (_, session)) in starts.iter().enumerate() {
            if placed.contains_key(session) || told.contains(session) {
                continue;
            }
            let free = starts[..i]
                .iter()
                .rev()
                .filter_map(|(_, before)| placed.get(before))
                .find(|(name, _)| loop_of.get(session).is_none_or(|own| own == name))
                .and_then(|&(name, number)| {
                    let later = (Bound::Excluded(number), Bound::Unbounded);
                    let next = loops[name].range(later).next()?.0;
                    (number + 1..*next)
                        .find(|free| !taken.contains(&(name, *free)))
                        .map(|free| (name, free))
                });
            if let Some(place) = free {
                taken.insert(place);
                if self.run.writer(session).is_none() {
                    numbered.insert(place, session);
                }
            }
        }
        let mut missing: Vec<Missing<'a>> =
            launched.iter().map(|one| self.in_transcript(one)).collect();
        for (name, sessions) in &loops {
            for ((&low, &before), (&high, &after)) in sessions.iter().zip(sessions.iter().skip(1)) {
                let between = (
                    Bound::Excluded((*name, low)),
                    Bound::Excluded((*name, high)),
                );
                let mut from = low + 1;
                for number in taken
                    .range(between)
                    .map(|(_, number)| *number)
                    .chain([high])
                {
                    if from < number {
                        let gap = self.gap_after(before, name, from);
                        let evidence: Vec<String> =
                            self.blocks("costs", [before, after]).into_iter().collect();
                        let place = Some((*name, from));
                        missing.extend(numbers(name, from..number).map(|name| Missing {
                            name,
                            key: None,
                            known_from: "the numbering",
                            started: None,
                            place,
                            before: gap,
                            evidence: evidence.clone(),
                        }));
                    }
                    if let Some(session) = numbered.get(&(*name, number)) {
                        missing.extend(self.uncosted(
                            session,
                            Some((*name, number)),
                            self.gap_after(before, name, number),
                        ));
                    }
                    from = number.saturating_add(1);
                }
            }
        }
        told.extend(numbered.into_values());
        for session in &self.run.epic_sessions {
            if self.run.writer(session).is_none() && !told.contains(session.as_str()) {
                missing.extend(self.uncosted(session, None, None));
            }
        }
        missing.sort_by_key(|one| (one.place.is_none(), one.place));
        missing
    }

    /// The row of `session`, which has no costs comment.
    fn uncosted(
        &self,
        session: &'a str,
        place: Option<(&'a str, u32)>,
        before: Option<&'a str>,
    ) -> Option<Missing<'a>> {
        [("anomalies", "the anomalies"), ("timeline", "the timeline")]
            .into_iter()
            .find_map(|(block, known_from)| {
                let evidence: Vec<String> = self.blocks(block, [session]).into_iter().collect();
                (!evidence.is_empty()).then(|| Missing {
                    name: Cell::code(session),
                    key: Some(session),
                    known_from,
                    started: None,
                    place,
                    before,
                    evidence,
                })
            })
    }

    /// The session that started after the gap which session `number` of the
    /// loop `name` falls in: right after `lower`, when the next to start is a
    /// later one of the same loop.
    fn gap_after(&self, lower: &str, name: &str, number: u32) -> Option<&'a str> {
        let i = 1 + self
            .ran
            .iter()
            .position(|row| cell(row, "session") == lower)?;
        let next = self.ran.get(i)?;
        let is_later = self.number(next).is_some_and(|next| next > number);
        (cell(next, "loop") == name && is_later && matches!(self.gap(i), Gap::Of(..)))
            .then(|| cell(next, "session"))
    }

    fn no_costs_row(&self, page: &mut Page<'_>, missing: &[Missing<'_>]) {
        page.heading(3, "Session numbers with no costs row");
        let rows: Vec<TableRow> = missing
            .iter()
            .filter(|one| {
                !self.run.selected
                    || [one.key, one.before]
                        .into_iter()
                        .flatten()
                        .any(|session| self.covered.contains(session))
            })
            .map(|one| TableRow {
                cells: vec![
                    one.name.clone(),
                    Cell::text(known(one.started, utc_seconds)),
                    Cell::text(one.known_from),
                    Cell::text(known(one.before, |session| format!("before {session}"))),
                ],
                evidence: one.evidence.clone(),
            })
            .collect();
        if rows.is_empty() {
            page.text(sentences::NONE);
            return;
        }
        let columns = [
            Column::key("Session"),
            Column::new("Started"),
            Column::new("Known from"),
            Column::new("Between"),
        ];
        page.table(&columns, &rows);
        page.text(MISSING);
    }

    fn by_question(&self, page: &mut Page<'_>) {
        page.heading(3, "By question");
        let starts = self.run.starts();
        let asked_in = |asking: &Asking| {
            starts
                .iter()
                .rfind(|(start, _)| *start <= asking.time)
                .map_or(UNKNOWN, |(_, session)| *session)
        };
        let mut work: BTreeMap<Asked<'_>, Vec<&Row>> = BTreeMap::new();
        for (i, asking) in self.questions.askings.iter().enumerate() {
            if self.covered.contains(asked_in(asking)) || !self.run.selected {
                work.entry(Asked::At(i)).or_default();
            }
        }
        let steps: BTreeSet<&str> = self
            .run
            .whole(STATE_FILE)
            .iter()
            .map(|row| cell(row, "step"))
            .collect();
        for row in self.run.rows(AGENTS_FILE) {
            let named = question(row);
            if named == UNKNOWN || is_driver(row) || steps.contains(cell(row, "item")) {
                continue;
            }
            let asked = secs(cell(row, "first"))
                .and_then(|first| {
                    self.questions
                        .askings
                        .iter()
                        .rposition(|asking| asking.question == named && asking.time <= first)
                })
                .map_or_else(|| Asked::Never(cell(row, "session"), named), Asked::At);
            work.entry(asked).or_default().push(row);
        }
        if work.is_empty() {
            page.text(if self.questions.has_timeline {
                sentences::NO_WORK
            } else {
                sentences::NO_WORK_KNOWN
            });
            return;
        }
        let rows: Vec<TableRow> = work
            .into_iter()
            .map(|(asked, work)| {
                let (start, logged) = match asked {
                    Asked::Never(session, named) => (
                        [session, named, UNKNOWN, UNKNOWN, UNKNOWN].map(str::to_owned),
                        BTreeSet::new(),
                    ),
                    Asked::At(i) => {
                        let asking = &self.questions.askings[i];
                        let answered = asking.answered.as_ref();
                        let logged = std::iter::once(&asking.logged_by)
                            .chain(answered.map(|answered| &answered.logged_by));
                        (
                            [
                                asked_in(asking).to_owned(),
                                asking.question.clone(),
                                utc_seconds(asking.time),
                                known(answered, |answered| utc_seconds(answered.time)),
                                joined(&asking.holds),
                            ],
                            self.blocks("timeline", logged.map(String::as_str)),
                        )
                    }
                };
                let [session, rest @ ..] = start;
                let mut cells = vec![Cell::code(&session)];
                cells.extend(rest.map(Cell::text));
                cells.extend(work_cells(&work));
                let spent = self.blocks("costs", work.iter().map(|row| cell(row, "session")));
                TableRow {
                    cells,
                    evidence: logged.into_iter().chain(spent).collect(),
                }
            })
            .collect();
        let columns = [
            Column::key("Session"),
            Column::key("Ref"),
            Column::new("Asked"),
            Column::new("Answered"),
            Column::new("Holds"),
            Column::new("Agents"),
            Column::new("Rounds"),
            Column::new("Dollars"),
        ];
        page.table(&columns, &rows);
        page.text(BY_QUESTION);
    }

    fn both(&self, page: &mut Page<'_>) {
        page.heading(3, "Both, a step");
        let agents = self.run.rows(AGENTS_FILE);
        let rows: Vec<TableRow> = self
            .run
            .rows(SESSIONS_FILE)
            .iter()
            .map(|row| {
                let session = cell(row, "session");
                let owners: Vec<&Row> = agents
                    .iter()
                    .filter(|agent| {
                        cell(agent, "session") == session && cell(agent, "role") == "own"
                    })
                    .collect();
                let driver = sum_amount([row], "driver");
                let own = sum_amount(owners.iter().copied(), "cost");
                let both = driver
                    .zip(own)
                    .zip(count(row, "steps_finished").filter(|finished| *finished > 0))
                    .map(|((driver, own), finished)| {
                        driver.plus(own).map(|sum| sum / u128::from(finished))
                    });
                TableRow {
                    cells: vec![
                        Cell::code(session),
                        Cell::text(shown_amount(driver)),
                        Cell::text(shown_amount(own)),
                        Cell::text(cell(row, "steps_finished")),
                        Cell::text(shown_amount(both)),
                    ],
                    evidence: self.shown_by(session),
                }
            })
            .collect();
        let columns = [
            Column::key("Session"),
            Column::new("Driver"),
            Column::new("Own"),
            Column::new("Steps finished"),
            Column::new("Both, a step"),
        ];
        page.table(&columns, &rows);
        page.text(BOTH);
    }
}

/// The names of the missing sessions `numbers` of the loop `name`: each one's,
/// or one for them all past [`MANY`].
fn numbers(name: &str, numbers: Range<u32>) -> impl Iterator<Item = Cell> {
    let Range { start, end } = numbers;
    let (whole, each) = if end - start > MANY {
        (
            Some(of_loop(format!("sessions {start} to {}", end - 1), name)),
            0..0,
        )
    } else {
        (None, start..end)
    };
    whole
        .into_iter()
        .chain(each.map(move |number| session_number(name, number)))
}

/// The name of session `number` of the loop `name`, which has no key.
fn session_number(name: &str, number: u32) -> Cell {
    of_loop(format!("session {number}"), name)
}

fn of_loop(text: String, name: &str) -> Cell {
    Cell::text(if name == UNKNOWN {
        text
    } else {
        format!("{text} of loop {name}")
    })
}

/// The time in a session's key.
fn key_time(session: &str) -> Option<i64> {
    secs(&key_started(session)?)
}

/// The *Agents*, *Rounds* and *Dollars* of the cost rows that name a question.
fn work_cells(rows: &[&Row]) -> [Cell; 3] {
    let agents = rows.iter().filter(|row| !is_call(row)).count();
    let rounds: BTreeSet<&str> = rows
        .iter()
        .filter_map(|row| CallKey::parse(cell(row, "agent")))
        .filter_map(|key| key.round.split('-').next())
        .collect();
    let rounds = Some(rounds.len()).filter(|rounds| *rounds > 0);
    // A question nobody worked on cost nothing.
    let paid = if rows.is_empty() {
        Some(Amount::ZERO)
    } else {
        sum_amount(rows.iter().copied(), "cost")
    };
    [
        Cell::text(agents.to_string()),
        Cell::text(known(rounds, |rounds| rounds.to_string())),
        Cell::text(shown_amount(paid)),
    ]
}

/// The sessions by when they started; one with no known start keeps its place
/// after the row before it.
fn by_start<'a>(rows: impl Iterator<Item = &'a Row>) -> Vec<&'a Row> {
    let mut last = None;
    let mut sessions: Vec<(Option<i64>, &Row)> = rows
        .map(|row| {
            last = secs(cell(row, "started")).or(last);
            (last, row)
        })
        .collect();
    sessions.sort_by_key(|(start, _)| *start);
    sessions.into_iter().map(|(_, row)| row).collect()
}

/// What a running figure gained; `None` where either is unknown, or it fell.
fn added(before: Option<u64>, now: Option<u64>) -> Option<u64> {
    now?.checked_sub(before?)
}

fn in_dollars(ten_thousandths: u64) -> f64 {
    float(ten_thousandths) / 10_000.0
}

fn joined<T: AsRef<str>>(items: &[T]) -> String {
    if items.is_empty() {
        return UNKNOWN.to_owned();
    }
    items
        .iter()
        .map(AsRef::as_ref)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The operator's words, and the PR whose approval they lifted.
fn words(answer: &Answer) -> String {
    let lifted = answer
        .lifts
        .as_ref()
        .map(|(pr, head)| format!("lifts {pr} at {head}"));
    match (&answer.answer, lifted) {
        (Some(words), Some(lifted)) => format!("{words} ({lifted})"),
        (Some(words), None) => words.clone(),
        (None, Some(lifted)) => lifted,
        (None, None) => UNKNOWN.to_owned(),
    }
}
