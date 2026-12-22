//! *By reviewer* and *Calls by reviewer* (#9227): what each reviewer of the
//! panel found, what it cost, and how its command-line calls went.
//!
//! The findings come from the round records `/implement-epic` logs in a step's
//! timeline, read by the parser it writes them with; the dollars and the calls
//! from the calls' cost rows, by their `cli:` keys. Neither needs the state.

use super::{
    context::timeline_ids,
    cost::{evidence, is_call, only, spent},
    helpers::{UNKNOWN, dollars, known, money, secs},
    listed,
    page::{Cell, Column, Page, TableRow},
    run::{Row, Run, cell},
    steps::is_review,
    timeline::{Line, Timeline},
};
use crate::{
    audit_epic_run::read::{AGENTS_FILE, SESSIONS_FILE},
    implement_epic::{
        cost::cli::{CallKey, is_cli_role},
        panel_pins::{Cli, Role},
        timeline::{CheckState, CheckedEntry, Disposition, FindingsNote, Text, parse},
    },
};
use std::collections::BTreeSet;

const REVIEWERS: &str = "What each reviewer of the panel found, from the round records in the steps' timelines, and what its calls cost. *Findings raised*: the findings that name it, each one finding however many reviewers raised it; *Alone*: those that name it alone; *Kept*: those to be fixed or left for later, not dropped; *Blocking*: those kept that block. A finding a check raised new counts for the reviewer that raised it, and is kept or dropped as the first later record of its step settles it. *Dollars*: its review, check and discuss calls; a call billed by a subscription is $0. *all* counts each finding once.";
const CALLS: &str = "The reviewers' command-line calls, a cost row each attempt. *Reviews*: the rounds of a step it reviewed, by a review call that ran. *With no finding*: those whose round's record names it in no finding; *No record*: those whose round has none. *Calls*: every attempt of a review, a check or a discussion; *Failed*: those that failed or were stopped; *Late*: those that answered too late, which neither ran nor failed. *Seconds*: from a call's start to its end, summed.";
const NO_REVIEWER: &str = "No reviewer of the panel: no review, check or discuss call named one, and no round was recorded.";
const NO_RECORD: &str = "Recorded: none, so the findings are unknown.";
const NO_CALL: &str = "None: no call of a reviewer was recorded.";
const REVIEWER: &str = "Reviewer";
const ALL: &str = "all";

/// Write the sections.
pub fn write(run: &Run, page: &mut Page<'_>) {
    let timeline = Timeline::sorted(run);
    let rows: Vec<&Row> = run.rows(AGENTS_FILE).iter().collect();
    let (calls, unread) = calls(&rows);
    let records = Records::of(run, &timeline);
    let panel = Panel {
        run,
        findings: records.findings(),
        records,
        calls,
    };
    page.heading(3, "By reviewer");
    panel.by_reviewer(page);
    plain_reviews(run, page, &rows);
    page.heading(3, "Calls by reviewer");
    panel.by_calls(page);
    if !unread.is_empty() {
        let keys: Vec<String> = unread
            .iter()
            .map(|row| cell(row, "agent").to_owned())
            .collect();
        page.text(&format!(
            "{} CLI call row(s) whose key could not be read: {}.",
            keys.len(),
            listed(&keys, "")
        ));
        page.summary(
            "CLI call rows whose key could not be read",
            &keys.len().to_string(),
            &evidence(run, &unread),
        );
    }
}

/// A round record and where it stands.
struct Record<'a> {
    /// Its line's place in the timeline.
    at: usize,
    line: &'a Line,
    note: Text,
}

/// Which record a note is: its form's word and its round. `None` for a note
/// that is no round record.
const fn round_of(note: &Text) -> Option<(&'static str, u32)> {
    match note {
        Text::Findings(FindingsNote::Items { round, .. } | FindingsNote::None { round, .. }) => {
            Some(("findings", *round))
        }
        Text::Panel(note) => Some(("panel", note.round)),
        Text::Checked(note) => Some(("checked", note.round)),
        _ => None,
    }
}

/// What became of a finding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Fate {
    /// To be fixed, or left for later by a record.
    Kept {
        blocking: bool,
    },
    Dropped,
    /// Not blocking, settled by no record, its step agreed since: left for
    /// later.
    Left,
    /// Not blocking, settled by no record, its step not agreed since.
    Open,
    /// Blocking, and settled by no record.
    Blocks,
    /// Settled, with no answer recorded to tell how.
    Untold,
}

impl Fate {
    fn of(disposition: &Disposition) -> Self {
        if disposition.fix {
            Self::Kept {
                blocking: disposition.blocking == Some(true),
            }
        } else {
            Self::Dropped
        }
    }

    const fn is_kept(self) -> bool {
        matches!(self, Self::Kept { .. } | Self::Left)
    }
}

/// One finding, however many reviewers raised it.
struct Finding<'a> {
    reviewers: Vec<String>,
    fate: Fate,
    /// Whether a check raised it.
    new: bool,
    /// The sessions whose lines tell of it.
    sessions: BTreeSet<&'a str>,
}

impl Finding<'_> {
    fn names(&self, reviewer: &str) -> bool {
        self.reviewers.iter().any(|name| name == reviewer)
    }
}

/// The steps' round records in the timeline's order, the last of each form,
/// step and round: a round's record is compiled again when its triage changes.
/// Only a protocol-2 session logs them; a protocol-1 note may say anything.
struct Records<'a> {
    timeline: &'a Timeline,
    kept: Vec<Record<'a>>,
}

impl<'a> Records<'a> {
    fn of(run: &Run, timeline: &'a Timeline) -> Self {
        // A kept step's line may be of a session `Run::select` left out.
        let recording: BTreeSet<&str> = run
            .whole(SESSIONS_FILE)
            .iter()
            .filter(|row| cell(row, "protocol") == "2")
            .map(|row| cell(row, "session"))
            .collect();
        let mut seen = BTreeSet::new();
        let mut kept: Vec<Record<'a>> = timeline
            .lines
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, line)| line.phase == "note" && recording.contains(line.session.as_str()))
            .filter_map(|(at, line)| {
                let note = parse("note", &line.text).ok()??;
                let round = round_of(&note)?;
                seen.insert((line.step.as_str(), round))
                    .then_some(Record { at, line, note })
            })
            .collect();
        kept.reverse();
        Self { timeline, kept }
    }

    /// The `findings` record of a step's round.
    fn round(&self, step: &str, round: u32) -> Option<(&Record<'a>, &FindingsNote)> {
        self.kept.iter().find_map(|record| match &record.note {
            Text::Findings(note)
                if record.line.step == step && round_of(&record.note)?.1 == round =>
            {
                Some((record, note))
            }
            _ => None,
        })
    }

    /// The findings of the rounds, and those the checks raised new.
    fn findings(&self) -> Vec<Finding<'a>> {
        let mut findings = Vec::new();
        for record in &self.kept {
            let session = record.line.session.as_str();
            match &record.note {
                Text::Findings(FindingsNote::Items { items, .. }) => {
                    findings.extend(items.iter().map(|item| Finding {
                        reviewers: item.reviewers.clone(),
                        fate: Fate::of(&item.disposition),
                        new: false,
                        sessions: BTreeSet::from([session]),
                    }));
                }
                Text::Checked(note) => {
                    for entry in &note.entries {
                        let CheckedEntry::New {
                            number,
                            reviewers,
                            blocking,
                        } = entry
                        else {
                            continue;
                        };
                        let (fate, told) = self.settled(record, *number, *blocking);
                        findings.push(Finding {
                            reviewers: reviewers.clone(),
                            fate,
                            new: true,
                            sessions: std::iter::once(session).chain(told).collect(),
                        });
                    }
                }
                _ => {}
            }
        }
        findings
    }

    /// What became of the finding `number` the check `raised` raised new, and
    /// the session of the line that tells.
    fn settled(&self, raised: &Record<'_>, number: u32, blocking: bool) -> (Fate, Option<&'a str>) {
        // Every review round numbers its items from 1, so a later round's item
        // may take the number: the rounds after that one mean the item.
        let mut taken = None;
        for record in self
            .kept
            .iter()
            .filter(|record| record.at > raised.at && record.line.step == raised.line.step)
        {
            if let Some((_, round)) = round_of(&record.note)
                && taken.is_some_and(|taken| round > taken)
            {
                break;
            }
            let fate = match &record.note {
                Text::Findings(FindingsNote::Items { round, items }) => {
                    if items.iter().any(|item| item.number == number) {
                        taken = taken.or(Some(*round));
                    }
                    None
                }
                Text::Checked(note) => note
                    .entries
                    .iter()
                    .find_map(|entry| checked(entry, number, blocking)),
                Text::Panel(note) => note
                    .items
                    .iter()
                    .find(|(finding, _)| *finding == number)
                    .map(|(_, disposition)| Fate::of(disposition)),
                _ => None,
            };
            if let Some(fate) = fate {
                return (fate, Some(record.line.session.as_str()));
            }
        }
        if blocking {
            return (Fate::Blocks, None);
        }
        self.timeline.lines[raised.at + 1..]
            .iter()
            .find(|line| {
                line.step == raised.line.step && (line.phase == "merged" || line.is_agreement())
            })
            .map_or((Fate::Open, None), |line| {
                (Fate::Left, Some(line.session.as_str()))
            })
    }
}

/// What an entry of a later check says of the finding `number`; `None` for
/// another's, and for one that holds it open.
fn checked(entry: &CheckedEntry, number: u32, blocking: bool) -> Option<Fate> {
    match entry {
        CheckedEntry::Checked {
            number: checked,
            answer,
            state,
        } if *checked == number => match (state, answer.as_deref()) {
            (CheckState::Open, _) => None,
            (CheckState::Settled, None) => Some(Fate::Untold),
            (CheckState::Settled, Some("disputed")) => Some(Fate::Dropped),
            (CheckState::Settled | CheckState::Later, _) => Some(Fate::Kept { blocking }),
        },
        _ => None,
    }
}

/// A reviewer's command-line call: one attempt.
struct Call<'a> {
    key: CallKey<'a>,
    row: &'a Row,
}

impl<'a> Call<'a> {
    fn ran(&self) -> bool {
        ["ok", "kept"].contains(&self.key.status)
    }

    fn failed(&self) -> bool {
        ["failed", "stopped"].contains(&self.key.status)
    }

    /// Its seconds; `None` without its start or its end.
    fn seconds(&self) -> Option<u64> {
        let [first, last] = ["first", "last"].map(|column| secs(cell(self.row, column)));
        u64::try_from(last?.saturating_sub(first?).max(0)).ok()
    }

    /// The reviewer, step and round of a review that ran.
    fn review(&self) -> Option<(Cli, &'a str, &'a str)> {
        (self.key.role == Role::Review && self.ran()).then_some((
            self.key.reviewer,
            self.key.step,
            self.key.round,
        ))
    }
}

/// The CLI calls of `rows`, and the call rows whose key can't be read.
fn calls<'a>(rows: &[&'a Row]) -> (Vec<Call<'a>>, Vec<&'a Row>) {
    let mut calls = Vec::new();
    let mut unread = Vec::new();
    for row in only(rows, is_call) {
        match CallKey::parse(cell(row, "agent")) {
            Some(key) => calls.push(Call { key, row }),
            None => unread.push(row),
        }
    }
    (calls, unread)
}

struct Panel<'a> {
    run: &'a Run,
    records: Records<'a>,
    findings: Vec<Finding<'a>>,
    calls: Vec<Call<'a>>,
}

impl Panel<'_> {
    /// The reviewers a call or a record names, the panel's own first.
    fn reviewers(&self) -> Vec<String> {
        let recorded = self
            .records
            .kept
            .iter()
            .flat_map(|record| match &record.note {
                Text::Findings(FindingsNote::None { reviewers, .. }) => reviewers.clone(),
                Text::Findings(FindingsNote::Items { items, .. }) => items
                    .iter()
                    .flat_map(|item| item.reviewers.clone())
                    .collect(),
                Text::Checked(note) => note
                    .entries
                    .iter()
                    .flat_map(|entry| match entry {
                        CheckedEntry::New { reviewers, .. } => reviewers.clone(),
                        CheckedEntry::Checked { .. } => Vec::new(),
                    })
                    .collect(),
                _ => Vec::new(),
            });
        let mut names: Vec<String> = Vec::new();
        let called = self
            .calls
            .iter()
            .map(|call| call.key.reviewer.as_str().to_owned());
        for name in called.chain(recorded) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names.sort_by_key(|name| {
            Cli::ALL
                .iter()
                .position(|cli| cli.as_str() == name)
                .unwrap_or(Cli::ALL.len())
        });
        names
    }

    /// The calls of `reviewer`, or of them all.
    fn calls_of(&self, reviewer: Option<&str>) -> Vec<&Call<'_>> {
        self.calls
            .iter()
            .filter(|call| reviewer.is_none_or(|name| call.key.reviewer.as_str() == name))
            .collect()
    }

    /// The costs comments whose dollars `calls` sum, then the timelines of
    /// `sessions`.
    fn rests(&self, calls: &[&Call<'_>], sessions: &BTreeSet<&str>) -> Vec<String> {
        let rows: Vec<&Row> = calls.iter().map(|call| call.row).collect();
        let mut ids = evidence(self.run, &rows);
        ids.extend(timeline_ids(self.run, sessions));
        ids
    }

    /// The sessions whose records tell of `reviewer`, or of them all. No
    /// finding of a reviewer that no record names rests on every record.
    fn told(&self, reviewer: Option<&str>) -> BTreeSet<&str> {
        let findings = self
            .findings
            .iter()
            .filter(|finding| reviewer.is_none_or(|name| finding.names(name)))
            .flat_map(|finding| finding.sessions.iter().copied());
        let clean = self
            .records
            .kept
            .iter()
            .filter(|record| match &record.note {
                Text::Findings(FindingsNote::None { reviewers, .. }) => {
                    reviewer.is_none_or(|name| reviewers.iter().any(|other| other == name))
                }
                _ => reviewer.is_none(),
            });
        let told: BTreeSet<&str> = findings
            .chain(clean.map(|record| record.line.session.as_str()))
            .collect();
        if told.is_empty() && reviewer.is_some() {
            return self.told(None);
        }
        told
    }

    fn by_reviewer(&self, page: &mut Page<'_>) {
        if self.calls.is_empty() && self.records.kept.is_empty() {
            page.text(NO_REVIEWER);
            return;
        }
        if self.run.selected {
            page.text(&format!(
                "With --session, the findings are those of the records of the steps the agents of {} were charged to, whatever session logged them, and the dollars those sessions' alone.",
                listed(&self.run.sessions(), "")
            ));
        }
        page.text(REVIEWERS);
        let reviewers = self.reviewers();
        let rows: Vec<TableRow> = reviewers
            .iter()
            .map(|name| Some(name.as_str()))
            .chain([None])
            .map(|reviewer| self.finder(reviewer))
            .collect();
        table(
            page,
            &["Findings raised", "Alone", "Blocking", "Kept", "Dollars"],
            &rows,
        );
        self.recorded(page);
        self.raised_new(page);
    }

    /// The *By reviewer* row of `reviewer`, or of them all.
    fn finder(&self, reviewer: Option<&str>) -> TableRow {
        let findings: Vec<&Finding<'_>> = self
            .findings
            .iter()
            .filter(|finding| reviewer.is_none_or(|name| finding.names(name)))
            .collect();
        let count = |keep: &dyn Fn(&Finding<'_>) -> bool| {
            Cell::text(if self.records.kept.is_empty() {
                UNKNOWN.to_owned()
            } else {
                findings
                    .iter()
                    .filter(|finding| keep(finding))
                    .count()
                    .to_string()
            })
        };
        let mut calls = self.calls_of(reviewer);
        calls.retain(|call| dollars(call.row, "cost").is_some());
        let rows: Vec<&Row> = calls.iter().map(|call| call.row).collect();
        TableRow {
            cells: vec![
                Cell::text(reviewer.unwrap_or(ALL)),
                count(&|_| true),
                count(&|finding| finding.reviewers.len() == 1),
                count(&|finding| finding.fate == Fate::Kept { blocking: true }),
                count(&|finding| finding.fate.is_kept()),
                Cell::text(known(spent(&rows), money)),
            ],
            evidence: self.rests(&calls, &self.told(reviewer)),
        }
    }

    /// How many rounds and checks the findings come from.
    fn recorded(&self, page: &mut Page<'_>) {
        if self.records.kept.is_empty() {
            page.text(NO_RECORD);
            return;
        }
        let mut rounds = BTreeSet::new();
        let mut checks = BTreeSet::new();
        let mut steps = BTreeSet::new();
        for record in &self.records.kept {
            let step = record.line.step.as_str();
            steps.insert(step);
            match round_of(&record.note) {
                Some(("checked", round)) => checks.insert((step, round)),
                Some((_, round)) => rounds.insert((step, round)),
                None => false,
            };
        }
        let and_checks = if checks.is_empty() {
            String::new()
        } else {
            format!(" and {} check(s)", checks.len())
        };
        page.text(&format!(
            "Recorded: {} round(s){and_checks} of {} step(s).",
            rounds.len(),
            steps.len()
        ));
        let evidence = self.rests(&[], &self.told(None));
        for (column, count) in [
            ("Rounds recorded", rounds.len()),
            ("Checks recorded", checks.len()),
            ("Steps recorded", steps.len()),
        ] {
            page.summary(column, &count.to_string(), &evidence);
        }
    }

    /// The findings the checks raised new that no record tells the end of.
    fn raised_new(&self, page: &mut Page<'_>) {
        let new: Vec<&Finding<'_>> = self.findings.iter().filter(|finding| finding.new).collect();
        if new.is_empty() {
            return;
        }
        let count = |fate: Fate| new.iter().filter(|finding| finding.fate == fate).count();
        let [left, open, blocks, untold] =
            [Fate::Left, Fate::Open, Fate::Blocks, Fate::Untold].map(count);
        page.text(&format!(
            "{} findings a check raised new: {left} not blocking settled by no record after it, kept as left for later; {open} not blocking settled by none in a step not agreed since its check, still open, in neither; {blocks} blocking settled by none, in neither; {untold} settled with no answer recorded, of unknown outcome, in neither.",
            new.len()
        ));
        let sessions = new
            .iter()
            .flat_map(|finding| finding.sessions.iter().copied())
            .collect();
        let evidence = self.rests(&[], &sessions);
        for (column, count) in [
            ("Findings a check raised new", new.len()),
            ("Raised new, left for later", left),
            ("Raised new, still open", open),
            ("Raised new, blocking, settled by none", blocks),
            ("Raised new, settled with no answer recorded", untold),
        ] {
            page.summary(column, &count.to_string(), &evidence);
        }
    }

    fn by_calls(&self, page: &mut Page<'_>) {
        if self.calls.is_empty() {
            page.text(NO_CALL);
            return;
        }
        page.text(CALLS);
        let reviewers = self.reviewers();
        let mut rows: Vec<TableRow> = reviewers
            .iter()
            .map(|name| self.caller(name, &self.calls_of(Some(name))))
            .collect();
        rows.push(self.caller(ALL, &self.calls_of(None)));
        table(
            page,
            &[
                "Reviews",
                "With no finding",
                "No record",
                "Calls",
                "Failed",
                "Late",
                "Seconds",
                "Seconds a call",
            ],
            &rows,
        );
        let mut untimed = self.calls_of(None);
        untimed.retain(|call| call.seconds().is_none());
        if untimed.is_empty() {
            return;
        }
        page.text(&format!(
            "{} call(s) with no start or end, in no seconds.",
            untimed.len()
        ));
        page.summary(
            "Calls with no start or end",
            &untimed.len().to_string(),
            &self.rests(&untimed, &BTreeSet::new()),
        );
    }

    /// The *Calls by reviewer* row of `calls`. That a reviewer made none rests
    /// on every call read.
    fn caller(&self, name: &str, calls: &[&Call<'_>]) -> TableRow {
        let reviews: BTreeSet<_> = calls.iter().filter_map(|call| call.review()).collect();
        let mut sessions = BTreeSet::new();
        let mut clean = 0;
        let mut unrecorded = 0;
        for (reviewer, step, round) in &reviews {
            let record = round
                .parse()
                .ok()
                .and_then(|round| self.records.round(step, round));
            let Some((record, note)) = record else {
                unrecorded += 1;
                continue;
            };
            sessions.insert(record.line.session.as_str());
            let found = match note {
                FindingsNote::None { .. } => false,
                FindingsNote::Items { items, .. } => items
                    .iter()
                    .flat_map(|item| &item.reviewers)
                    .any(|name| name == reviewer.as_str()),
            };
            clean += usize::from(!found);
        }
        let count = |keep: &dyn Fn(&Call<'_>) -> bool| {
            Cell::text(calls.iter().filter(|call| keep(call)).count().to_string())
        };
        let seconds: Vec<u64> = calls.iter().filter_map(|call| call.seconds()).collect();
        let timed = seconds.len() as u64;
        let sum = (timed > 0).then(|| seconds.into_iter().fold(0, u64::saturating_add));
        TableRow {
            cells: vec![
                Cell::text(name),
                Cell::text(reviews.len().to_string()),
                Cell::text(clean.to_string()),
                Cell::text(unrecorded.to_string()),
                Cell::text(calls.len().to_string()),
                count(&|call| call.failed()),
                count(&|call| call.key.status == "late"),
                Cell::text(known(sum, |sum| sum.to_string())),
                Cell::text(known(sum, |sum| {
                    (sum.saturating_add(timed / 2) / timed).to_string()
                })),
            ],
            evidence: if calls.is_empty() {
                self.rests(&self.calls_of(None), &sessions)
            } else {
                self.rests(calls, &sessions)
            },
        }
    }
}

/// The review agents that name no reviewer, as every one did before the panel.
fn plain_reviews(run: &Run, page: &mut Page<'_>, rows: &[&Row]) {
    let plain = only(rows, |row| {
        let role = cell(row, "role");
        is_review(role) && !is_cli_role(role)
    });
    if plain.is_empty() {
        return;
    }
    let dollars = known(spent(&plain), money);
    page.text(&format!(
        "Beside them, {} review agent(s) naming no reviewer (role review, from before the panel): {dollars}.",
        plain.len()
    ));
    let evidence = evidence(run, &plain);
    let agents = "Review agents naming no reviewer";
    page.summary(agents, &plain.len().to_string(), &evidence);
    page.summary(&format!("{agents}, dollars"), &dollars, &evidence);
}

fn table(page: &mut Page<'_>, columns: &[&str], rows: &[TableRow]) {
    let columns: Vec<Column> = std::iter::once(Column::key(REVIEWER))
        .chain(columns.iter().map(|name| Column::new(name)))
        .collect();
    page.table(&columns, rows);
}
