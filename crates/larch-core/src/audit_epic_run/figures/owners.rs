//! *Owners* (#9225): how full each step's owner grew, what its successors
//! spent before they got going, and why each was started.
//!
//! What filled the owners' contexts, and their long gaps, are
//! [`transcripts`]'s.

mod transcripts;

use super::{
    context::{OWNER, has_bands, is_owners, timeline_ids},
    cost::{evidence, spent},
    helpers::{UNKNOWN, count, known, money, secs},
    page::{Cell, Column, Page, TableRow},
    run::{RUN_LABEL, Row, Run, STATE_FILE, cell},
    sentences,
    timeline::{Line, Timeline, owner_start},
};
use crate::{
    audit_epic_run::read::{AGENTS_FILE, TIMELINE_FILE},
    implement_epic::{
        brief::Role,
        timeline::{Context, Form as _, Start, Text, parse},
        utc_seconds,
    },
};
use std::cmp::Reverse;

/// A figure that only a timeline could tell, in an epic with none.
const NO_LINES: &str = "?";

const CONTEXTS: &str = "Owners' contexts";
const START: &str = "Successors' start";
const LIMITED: &str = "Limit successors before the first review";
const SHARED: &str = "Steps with more than one owner";

const CONTEXTS_ARE: &str = "How full each owner was, in tokens: at its first request, at its first `risk` line, where it chooses the panel (its last context reading before that line, with the reading's verdict), and at its last reading. *Its end* is the first word of its last `end` line. - is not recorded, and ? is what a timeline would tell in an epic that has none.";
const NO_CONTEXT: &str =
    "None: every owner was recorded before its opening context and its logged readings.";
const START_IS: &str = "What a successor, an owner of a step that had an earlier one, spent before it got going. *Its first commit or review* is its first `review` line or `pushed` note, and the requests and the context are those of its first context reading at that time or after.";
const NO_START: &str = "None counted: every successor was recorded before its bands.";
const NO_SUCCESSOR: &str = "None: no step had a successor.";
const LIMITED_ARE: &str = "The successors started because their predecessor was past its context limit (`more`) before the step's first review: the steps that outgrew an owner before anyone reviewed them, which a smaller step, or a fixer earlier, would have saved.";
const REASONS_UNREAD: &str =
    "Unknown: the run has no timeline, so no successor's reason can be read.";
const NO_LIMITED: &str =
    "None: no successor started for its predecessor's limit before its step's first review.";
const WHY: &str = "The owners covered that weren't their step's first, their predecessors counted in any session. *Why* is the last reason logged for an owner's start (a note `own <n>: <reason>`, or version 58's phase `own <n>`) between the previous owner's first request and its own, by the reason's first word: `more` is *limit*, `stale` is *stall*, `stuck` and `answered` are *escalation*, `conflict` and `red` are a conflict and a red pipeline after the step was agreed, and `session` is *earlier session*. With no reason logged it is read from the line before the owner's start, past notes, answers, waits and merges: a question or an escalation is *escalation*, an agreement with a conflict noted after it is *conflict after agreed*, and an end for `more` is *limit*. Anything else is *unknown*, with what was read.";

/// Why an owner was started, in the summary's order.
const KINDS: [&str; 7] = [CONFLICT, RED, ESCALATION, LIMIT, STALL, EARLIER, UNTOLD];
const CONFLICT: &str = "conflict after agreed";
const RED: &str = "red after agreed";
const ESCALATION: &str = "escalation";
const LIMIT: &str = "limit";
const STALL: &str = "stall";
const EARLIER: &str = "earlier session";
const UNTOLD: &str = "unknown";

/// Write the section.
pub fn write(run: &Run, page: &mut Page<'_>) {
    page.heading(2, "Owners");
    if run.rows(AGENTS_FILE).is_empty() {
        page.text(sentences::NO_COST_ROWS);
        for name in [CONTEXTS, START, LIMITED, SHARED]
            .into_iter()
            .chain(transcripts::TABLES)
        {
            page.heading(3, name);
            page.text(sentences::NO_COST_ROWS);
        }
        return;
    }
    page.text("The owners of the sessions covered, each named as it was started: `<step> own`, and `<step> own <n>` for the step's nth. A successor's predecessor is found whichever session it worked in.");
    let timeline = Timeline::sorted(run);
    let owners = Owners::new(run, &timeline);
    owners.contexts(page);
    owners.start(page);
    owners.limited(page);
    owners.shared(page);
    transcripts::write(run, page);
}

/// `text`'s first word, which a colon can end.
fn first_word(text: &str) -> &str {
    text.split([' ', ':']).next().unwrap_or_default()
}

/// The reading of `owner` that `line` is. Another session's owner can have the
/// same description.
fn reading(line: &Line, owner: &Owner<'_>) -> Option<Context> {
    (line.phase == "note" && line.session == cell(owner.row, "session"))
        .then(|| Context::parse(&line.text))?
        .filter(|reading| reading.description == owner.description)
}

/// Whether `line` starts another agent than an owner.
fn starts_another(line: &Line) -> bool {
    Start::parse(&line.text).is_some_and(|start| start.role != Role::Owner)
}

/// `<n>th`, as a step's owners are counted.
fn ordinal(n: usize) -> String {
    let ending = match (n % 100, n % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{n}{ending}")
}

/// Why an owner was started: one of [`KINDS`], and what more is told of it.
struct Why<'a> {
    kind: &'static str,
    detail: String,
    /// The lines it was read from.
    read: Vec<&'a Line>,
}

impl<'a> Why<'a> {
    fn new(kind: &'static str, detail: impl Into<String>, read: Vec<&'a Line>) -> Self {
        Self {
            kind,
            detail: detail.into(),
            read,
        }
    }

    /// By the `reason` that `line` logs.
    fn logged(reason: &str, line: &'a Line) -> Self {
        let word = first_word(reason);
        let (kind, detail) = match word {
            "more" => (LIMIT, ""),
            "stale" => (STALL, ""),
            "stuck" | "answered" => (ESCALATION, reason),
            "conflict" => (CONFLICT, ""),
            "red" => (RED, ""),
            "session" => (EARLIER, ""),
            "other" => {
                let words = reason[word.len()..].trim_start_matches([' ', ':']);
                (UNTOLD, if words.is_empty() { reason } else { words })
            }
            _ => (UNTOLD, reason),
        };
        Self::new(kind, detail, vec![line])
    }

    fn shown(&self) -> String {
        if self.detail.is_empty() {
            self.kind.to_owned()
        } else {
            format!("{}: {}", self.kind, self.detail)
        }
    }
}

struct Owner<'a> {
    row: &'a Row,
    step: &'a str,
    description: &'a str,
    /// Its number in its step; `None` for a description that isn't an
    /// owner's.
    number: Option<u32>,
    first: Option<i64>,
    last: Option<i64>,
}

impl<'a> Owner<'a> {
    fn new(row: &'a Row) -> Self {
        let description = cell(row, "description");
        Self {
            row,
            step: cell(row, "item"),
            description,
            number: Start::parse(description)
                .filter(|start| start.role == Role::Owner)
                .map(|start| start.number),
            first: secs(cell(row, "first")),
            last: secs(cell(row, "last")),
        }
    }

    /// Whether `other` is a row of the same agent. A version-58 row has no id.
    fn is(&self, other: &Self) -> bool {
        let agent = cell(self.row, "agent");
        agent != UNKNOWN
            && agent == cell(other.row, "agent")
            && cell(self.row, "session") == cell(other.row, "session")
    }

    /// Whether `line`, a start of an owner `number`, is this owner's. A later
    /// session's owner can have the same number.
    fn is_started_by(&self, number: u32, line: &Line) -> bool {
        Some(number) == self.number && line.session == cell(self.row, "session")
    }

    fn cells(&self) -> [Cell; 2] {
        [Cell::text(self.step), Cell::text(self.description)]
    }
}

struct Owners<'a> {
    run: &'a Run,
    timeline: &'a Timeline,
    /// Whether the epic's timeline has a line of any step.
    has_timeline: bool,
    /// Every session's.
    all: Vec<Owner<'a>>,
}

impl<'a> Owners<'a> {
    fn new(run: &'a Run, timeline: &'a Timeline) -> Self {
        Self {
            run,
            timeline,
            has_timeline: run
                .whole(TIMELINE_FILE)
                .iter()
                .any(|row| cell(row, "label") != RUN_LABEL),
            all: run
                .whole(AGENTS_FILE)
                .iter()
                .filter(|row| cell(row, "role") == OWNER && cell(row, "item") != UNKNOWN)
                .map(Owner::new)
                .collect(),
        }
    }

    fn is_covered(&self, owner: &Owner<'_>) -> bool {
        self.run
            .sessions()
            .iter()
            .any(|session| session == cell(owner.row, "session"))
    }

    fn covered(&self) -> impl Iterator<Item = &Owner<'a>> {
        self.all.iter().filter(|owner| self.is_covered(owner))
    }

    /// The covered owners that had a predecessor, each once, with it: the
    /// step's owner that started last before it.
    fn successors(&self) -> Vec<(&Owner<'a>, &Owner<'a>)> {
        let mut successors: Vec<(&Owner<'a>, &Owner<'a>)> = Vec::new();
        for owner in self.covered() {
            let before = self
                .all
                .iter()
                .filter(|other| other.step == owner.step && !other.is(owner))
                .filter(|other| other.first.is_some() && other.first < owner.first)
                .max_by_key(|other| other.first);
            if let Some(before) = before
                && !successors.iter().any(|(seen, _)| seen.is(owner))
            {
                successors.push((owner, before));
            }
        }
        successors
    }

    /// The lines of `step`, in order.
    fn lines(&self, step: &str) -> &'a [Line] {
        let lines = &self.timeline.lines;
        let start = lines
            .iter()
            .position(|line| line.step == step)
            .unwrap_or(lines.len());
        let end = lines[start..]
            .iter()
            .position(|line| line.step != step)
            .map_or(lines.len(), |length| start + length);
        &lines[start..end]
    }

    /// The lines of the owner's step within its first and last request.
    fn own(&self, owner: &Owner<'_>) -> &'a [Line] {
        let lines = self.lines(owner.step);
        let (Some(first), Some(last)) = (owner.first, owner.last) else {
            return &[];
        };
        let start = lines.partition_point(|line| line.time < first);
        let end = lines.partition_point(|line| line.time <= last);
        lines.get(start..end).unwrap_or_default()
    }

    /// The costs comment that recorded `owner`, and the timeline comments
    /// that hold the lines of `read`.
    fn evidence(&self, owner: &Owner<'_>, read: &[&Line]) -> Vec<String> {
        let mut ids = evidence(self.run, &[owner.row]);
        let sessions = read.iter().map(|line| line.session.as_str()).collect();
        ids.extend(timeline_ids(self.run, &sessions));
        ids
    }

    fn contexts(&self, page: &mut Page<'_>) {
        page.heading(3, CONTEXTS);
        let mut table = Vec::new();
        for owner in self.covered() {
            let opening = count(owner.row, "opening");
            let lines = self.lines(owner.step);
            let own = self.own(owner);
            let last_reading = |lines: &'a [Line]| {
                lines
                    .iter()
                    .rev()
                    .find_map(|line| Some((line, reading(line, owner)?)))
            };
            let last = last_reading(lines);
            if opening.is_none() && last.is_none() {
                continue;
            }
            let risk = own.iter().find(|line| line.phase == "risk");
            let at_risk = risk.and_then(|risk| {
                let place = lines.iter().position(|line| std::ptr::eq(line, risk))?;
                last_reading(&lines[..place])
            });
            let end = own.iter().rfind(|line| line.phase == "end");
            let mut cells = owner.cells().to_vec();
            cells.push(Cell::text(known(opening, |tokens| tokens.to_string())));
            if self.has_timeline {
                cells.extend(
                    [
                        known(at_risk.as_ref(), |(_, at)| {
                            format!("{} ({})", at.tokens, at.tier.as_str())
                        }),
                        known(last.as_ref(), |(_, at)| {
                            format!("{} {}", at.tier.as_str(), at.tokens)
                        }),
                        known(end, |end| first_word(&end.text).to_owned()),
                    ]
                    .map(Cell::text),
                );
            } else {
                cells.extend([NO_LINES; 3].map(Cell::text));
            }
            let read: Vec<&Line> = [at_risk, last]
                .into_iter()
                .flatten()
                .map(|(line, _)| line)
                .chain(risk)
                .chain(end)
                .collect();
            table.push(TableRow {
                cells,
                evidence: self.evidence(owner, &read),
            });
        }
        if table.is_empty() {
            page.text(NO_CONTEXT);
            return;
        }
        page.text(CONTEXTS_ARE);
        page.table(
            &columns(
                &["Step", "Owner"],
                &[
                    "At its first request",
                    "At its risk line",
                    "Its last reading",
                    "Its end",
                ],
            ),
            &table,
        );
    }

    fn start(&self, page: &mut Page<'_>) {
        page.heading(3, START);
        let successors = self.successors();
        if successors.is_empty() {
            page.text(NO_SUCCESSOR);
            return;
        }
        let (banded, before): (Vec<_>, Vec<_>) = successors
            .into_iter()
            .map(|(owner, _)| owner)
            .partition(|owner| has_bands(owner.row));
        if banded.is_empty() {
            page.text(NO_START);
        } else {
            page.text(START_IS);
            let table: Vec<TableRow> = banded.iter().map(|owner| self.start_row(owner)).collect();
            page.table(
                &columns(
                    &["Step", "Successor"],
                    &[
                        "Requests",
                        "Its first commit or review",
                        "Requests to then",
                        "Its context then",
                    ],
                ),
                &table,
            );
            if !before.is_empty() {
                page.text(&format!(
                    "Not shown: {} successor(s) recorded before their bands.",
                    before.len()
                ));
            }
        }
        if !before.is_empty() {
            let rows: Vec<&Row> = before.iter().map(|owner| owner.row).collect();
            page.summary(
                "Successors recorded before their bands",
                &before.len().to_string(),
                &evidence(self.run, &rows),
            );
        }
    }

    fn start_row(&self, owner: &Owner<'_>) -> TableRow {
        let going = self.own(owner).iter().find(|line| {
            line.phase == "review"
                || matches!(parse(&line.phase, &line.text), Ok(Some(Text::Pushed(_))))
        });
        let then = going.and_then(|going| {
            self.lines(owner.step)
                .iter()
                .filter(|line| line.time >= going.time)
                .find_map(|line| Some((line, reading(line, owner)?)))
        });
        let mut cells = owner.cells().to_vec();
        cells.push(Cell::text(cell(owner.row, "requests")));
        if self.has_timeline {
            cells.extend(
                [
                    known(going, |line| {
                        format!("{} {}", line.phase, utc_seconds(line.time))
                    }),
                    known(then.as_ref(), |(_, at)| at.requests.to_string()),
                    known(then.as_ref(), |(_, at)| at.tokens.to_string()),
                ]
                .map(Cell::text),
            );
        } else {
            cells.extend([NO_LINES; 3].map(Cell::text));
        }
        let read: Vec<&Line> = going
            .into_iter()
            .chain(then.map(|(line, _)| line))
            .collect();
        TableRow {
            cells,
            evidence: self.evidence(owner, &read),
        }
    }

    fn limited(&self, page: &mut Page<'_>) {
        page.heading(3, LIMITED);
        if !self.has_timeline {
            page.text(REASONS_UNREAD);
            return;
        }
        let (mut table, mut unknown) = (Vec::new(), Vec::new());
        for (owner, before) in self.successors() {
            let lines = self.lines(owner.step);
            let started = known(owner.first, utc_seconds);
            let logged = lines.iter().enumerate().rev().find_map(|(place, line)| {
                let (number, reason) = owner_start(&line.phase, &line.text)?;
                let time = Some(line.time);
                (Some(number) == owner.number
                    && !before.is_started_by(number, line)
                    && before.first <= time
                    && time <= owner.first)
                    .then_some((place, reason))
            });
            let Some((place, reason)) = logged else {
                unknown.push((owner, format!("{} at {started}", owner.description)));
                continue;
            };
            let review = lines.iter().find(|line| line.phase == "review");
            if first_word(reason) != "more"
                || review.is_some_and(|review| Some(review.time) <= owner.first)
            {
                continue;
            }
            // The predecessor's lines up to the end that says `more`.
            let ended =
                &lines[lines.partition_point(|line| Some(line.time) < before.first)..=place];
            let end = ended
                .iter()
                .rposition(|line| line.phase == "end" && first_word(&line.text) == "more");
            let note = end.and_then(|end| {
                ended[..end]
                    .iter()
                    .rfind(|line| line.phase == "note" && is_owners(line))
            });
            let read: Vec<&Line> = std::iter::once(&lines[place])
                .chain(review)
                .chain(end.map(|end| &ended[end]))
                .chain(note)
                .collect();
            let mut cells = owner.cells().to_vec();
            cells.push(Cell::text(started));
            cells.push(Cell::text(known(note, |note| note.text.clone())));
            table.push(TableRow {
                cells,
                evidence: self.evidence(owner, &read),
            });
        }
        if table.is_empty() && unknown.is_empty() {
            page.text(NO_LIMITED);
        }
        if !table.is_empty() {
            page.text(LIMITED_ARE);
            page.table(
                &columns(
                    &["Step", "Successor"],
                    &["Started", "The predecessor's last note before its more"],
                ),
                &table,
            );
        }
        if !unknown.is_empty() {
            let (rows, named): (Vec<&Row>, Vec<String>) = unknown
                .into_iter()
                .map(|(owner, named)| (owner.row, named))
                .unzip();
            page.text(&format!(
                "Unknown for {} successor(s), whose start no note `own <n>:` in the timeline explains: {}.",
                rows.len(),
                named.join(", ")
            ));
            page.summary(
                "Successors no note explains",
                &rows.len().to_string(),
                &evidence(self.run, &rows),
            );
        }
    }

    /// Why `owner` was started after `before` and, where there is one, before
    /// `next`.
    fn why(&self, before: &Owner<'_>, owner: &Owner<'_>, next: Option<&Owner<'_>>) -> Why<'a> {
        let none = || Why::new(UNTOLD, "no line", Vec::new());
        let Some(first) = owner.first else {
            return none();
        };
        let lines = self.lines(owner.step);
        let logged = lines
            .iter()
            .rev()
            .filter(|line| line.time <= first && Some(line.time) >= before.first)
            .find_map(|line| {
                let (number, reason) = owner_start(&line.phase, &line.text)?;
                // The previous owner's own reason can be of its first second.
                (!before.is_started_by(number, line)).then_some((line, reason))
            });
        if let Some((line, reason)) = logged {
            return Why::logged(reason, line);
        }
        let from = lines.partition_point(|line| line.time < first);
        let until = next
            .and_then(|next| next.first)
            .map_or(lines.len(), |next| {
                lines.partition_point(|line| line.time < next)
            });
        let start = (from..until)
            .find(|&place| lines[place].phase == "start" && !starts_another(&lines[place]));
        let start_line = start.map(|place| &lines[place]);
        let passed = lines[..start.unwrap_or(from)]
            .iter()
            .rposition(|line| !["note", "answer", "wait", "merged"].contains(&line.phase.as_str()));
        let Some(place) = passed else {
            return none();
        };
        let line = &lines[place];
        let mut read: Vec<&Line> = lines[place..start.map_or(from, |start| start + 1)]
            .iter()
            .collect();
        let has_conflict = lines[place + 1..start.unwrap_or(from)]
            .iter()
            .filter(|line| line.phase == "note")
            .chain(start_line)
            .any(|line| line.text.contains("conflict"));
        let is_end = |word: &str| line.phase == "end" && first_word(&line.text) == word;
        if ["escalate", "ask"].contains(&line.phase.as_str()) {
            Why::new(ESCALATION, &line.text, read)
        } else if is_end("escalate") {
            let escalate = lines[..place].iter().rfind(|line| line.phase == "escalate");
            read.extend(escalate);
            Why::new(ESCALATION, &escalate.unwrap_or(line).text, read)
        } else if (line.phase == "agreed" || is_end("agreed")) && has_conflict {
            Why::new(CONFLICT, "", read)
        } else if is_end("more") {
            Why::new(LIMIT, "", read)
        } else {
            Why::new(UNTOLD, format!("{}: {}", line.phase, line.text), read)
        }
    }

    fn shared(&self, page: &mut Page<'_>) {
        page.heading(3, SHARED);
        let Some(state) = self.run.state() else {
            page.text(if self.run.table(STATE_FILE).is_some() {
                sentences::NO_STATE
            } else {
                sentences::STATE_UNREAD
            });
            return;
        };
        let mut table = Vec::new();
        let (mut steps, mut owners) = (0, 0);
        let mut started: Vec<(&Row, Why<'_>)> = Vec::new();
        for step in state.iter().map(|row| cell(row, "step")) {
            let mut of_step: Vec<&Owner<'_>> = Vec::new();
            for owner in self.all.iter().filter(|owner| owner.step == step) {
                if !of_step.iter().any(|seen| seen.is(owner)) {
                    of_step.push(owner);
                }
            }
            of_step.sort_by_key(|owner| (owner.first.is_none(), owner.first));
            let shown = table.len();
            for place in 1..of_step.len() {
                let owner = of_step[place];
                if !self.is_covered(owner) {
                    continue;
                }
                let why = self.why(of_step[place - 1], owner, of_step.get(place + 1).copied());
                table.push(TableRow {
                    cells: vec![
                        Cell::text(step),
                        Cell::text(of_step.len().to_string()),
                        Cell::text(ordinal(place + 1)),
                        Cell::code(cell(owner.row, "agent")),
                        Cell::text(known(owner.first, utc_seconds)),
                        Cell::text(why.shown()),
                        Cell::text(known(spent(&[owner.row]), money)),
                    ],
                    evidence: self.evidence(owner, &why.read),
                });
                started.push((owner.row, why));
            }
            if table.len() > shown {
                steps += 1;
                owners += of_step.len();
            }
        }
        if table.is_empty() {
            page.text(sentences::NONE);
            return;
        }
        page.text(WHY);
        let mut columns = columns(
            &["Step"],
            &["Owners", "Successor", "Agent", "Started", "Why", "Dollars"],
        );
        columns[3] = Column::key("Agent");
        page.table(&columns, &table);
        summary(self.run, page, [owners, steps], &started);
    }
}

/// How many successors each kind of reason `started`, and what they cost.
fn summary(
    run: &Run,
    page: &mut Page<'_>,
    [owners, steps]: [usize; 2],
    started: &[(&Row, Why<'_>)],
) {
    let every: Vec<&Row> = started.iter().map(|(row, _)| *row).collect();
    let rests = evidence(run, &every);
    for (column, count) in [
        ("Owners", owners),
        ("Steps", steps),
        ("Successors", started.len()),
    ] {
        page.summary(column, &count.to_string(), &rests);
    }
    let mut kinds = Vec::new();
    for kind in KINDS {
        let (rows, whys): (Vec<&Row>, Vec<&Why<'_>>) = started
            .iter()
            .filter(|(_, why)| why.kind == kind)
            .map(|(row, why)| (*row, why))
            .unzip();
        if rows.is_empty() {
            continue;
        }
        let dollars = known(spent(&rows), money);
        kinds.push(format!("{} {kind} ({dollars})", rows.len()));
        let mut rests = evidence(run, &rows);
        let sessions = whys
            .iter()
            .flat_map(|why| &why.read)
            .map(|line| line.session.as_str())
            .collect();
        rests.extend(timeline_ids(run, &sessions));
        page.summary(kind, &rows.len().to_string(), &rests);
        page.summary(&format!("{kind}, dollars"), &dollars, &rests);
    }
    page.text(&format!(
        "{owners} owners, {steps} steps, {} successors: {}.",
        started.len(),
        kinds.join(", ")
    ));
}

fn columns(keys: &[&str], others: &[&str]) -> Vec<Column> {
    keys.iter()
        .map(|name| Column::key(name))
        .chain(others.iter().map(|name| Column::new(name)))
        .collect()
}

/// Sort `items` by `figures`, high to low, then by `name`.
fn most_first<T, F: Ord, N: Ord>(
    items: &mut [T],
    figures: impl Fn(&T) -> F,
    name: impl Fn(&T) -> N,
) {
    items.sort_by_cached_key(|item| (Reverse(figures(item)), name(item)));
}
