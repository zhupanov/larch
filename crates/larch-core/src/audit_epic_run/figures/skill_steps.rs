//! *Skill steps* (#9231): what the steps that ran another larch skill cost,
//! what became of each target, how each agent handed off and whom it was told
//! waits, and what became of the issues the skill filed.
//!
//! The targets and the hand-offs come from the two skill-step tables of each
//! session's timeline comment, so they need no transcript. A field the skill
//! did not give is `-` there, and stays `-` here.

use super::cost::paid;
use super::{
    context::timeline_ids,
    cost::{amount_in, evidence, is_call, only},
    helpers::{UNKNOWN, known, shown_amount, sum_count},
    listed,
    page::{Cell, Column, Page, TableRow},
    run::{Row, Run, STATE_FILE, cell},
    sentences,
};
use crate::{
    audit_epic_run::read::AGENTS_FILE,
    implement_epic::{cost::Amount, table::StepKind},
};
use std::collections::BTreeMap;

/// The hand-back and the report rows `read` took from the timeline comments.
const HANDBACKS: &str = "skill-steps.tsv";
const REPORTS: &str = "skill-reports.tsv";
/// What `read` found in the skill agents' transcripts.
const HANDOFFS: &str = "skill-handoffs.tsv";
const NOTICES: &str = "notices.tsv";
/// What the forge said of the issues found in a skill step.
const FOLLOWUPS: &str = "followups.tsv";
/// The role of an agent that ran a skill, and of one that agent started.
const SKILL: &str = "skill";
const SKILL_SUB: &str = "skill/sub";
/// The evidence id of the epic's state block.
const STATE_ID: &str = "state";
/// What a forge that could not answer leaves in `state`.
const UNREAD: &str = "unknown";

const STEP: &str = "Skill step";
const TARGETS: &str = "Each target a report named, with how often one was recorded, how the last one came (*gathered* from the agent's file, *relayed* by the loop driver, *none* when the target never reported), and whether any of them said a fix was made. A report names no agent, so no dollars are split by target. Below: the agents the skill started, and the count of targets the skill step's latest hand-back gave.";
const HANDS: &str = "Each agent that ran the skill. *Finished* is its recorded hand-back's word, else what its transcript's hand-off says, *stopped* for one that names only what stopped. *Outstanding* is what an unfinished hand-back left: the PRs waiting, what it waited for, and the targets it stopped, *none* for each it said was empty; without such a hand-back, what the transcript's hand-off names.";
const BY_CHILD: &str = "The notices a skill agent was sent that an agent it started waits on its own background work, by that child and by the background call it had last made by then. *unknown* is an agent whose transcript was not read, with the count its cost row recorded.";
const FOLLOW_UPS: &str = "The issues found in each skill step, by the skill's own word for why it filed them, as the forge knew them when the audit was read. *Unknown*: those the forge could not answer for, the archived flag of their repository included. They count in no other column but *Issues*, so with any of them *Last closed* is a lower bound. *Kind* is - where the skill gave none, and for an issue the forge could not read. *Won't do* and *Archived* count open and closed issues again.";

/// Write the section.
pub fn write(run: &Run, page: &mut Page<'_>) {
    page.heading(2, "Skill steps");
    if run.state().is_none() {
        page.text(if run.table(STATE_FILE).is_some() {
            sentences::NO_SKILL_STATE
        } else {
            sentences::SKILL_STATE_UNREAD
        });
        return;
    }
    let every: Vec<&str> = run
        .whole(STATE_FILE)
        .iter()
        .filter(|row| cell(row, "kind") == StepKind::Skill.as_str())
        .map(|row| cell(row, "step"))
        .collect();
    if every.is_empty() {
        page.text(sentences::NO_SKILL_STEP);
        return;
    }
    let steps: Vec<SkillStep<'_>> = every
        .into_iter()
        .map(|name| SkillStep::new(run, name))
        .filter(|step| step.charged || !step.handbacks.is_empty() || !step.reports.is_empty())
        .collect();
    let sessions = listed(&run.sessions(), "");
    if steps.is_empty() {
        page.text(&sentences::no_selected_skill_step(&sessions));
        return;
    }
    if run.selected {
        page.text(&format!(
            "With --session, the agents of {sessions} alone, the hand-backs and reports recorded there, and the issues found in the steps those agents were charged to: a step with a record there and no such agent has - for its issues."
        ));
    }
    targets(run, &steps, page);
    handoffs(run, &steps, page);
    notices(run, &steps, page);
    follow_ups(run, &steps, page);
}

/// A skill step, with the rows of the sessions covered.
struct SkillStep<'a> {
    name: &'a str,
    /// Whether the figures cover it by its cost rows: always, but with
    /// `--session` only when an agent of theirs was charged to it. One covered
    /// by its recorded rows alone has no found issues here.
    charged: bool,
    /// Its cost rows but the CLI calls'.
    costs: Vec<&'a Row>,
    /// Those of the agents that ran the skill, by their first request.
    agents: Vec<&'a Row>,
    handbacks: Vec<&'a Row>,
    reports: Vec<&'a Row>,
}

impl<'a> SkillStep<'a> {
    fn new(run: &'a Run, name: &'a str) -> Self {
        let of = |table: &str, column: &str| -> Vec<&'a Row> {
            run.rows(table)
                .iter()
                .filter(|row| cell(row, column) == name)
                .collect()
        };
        // A session agent's item is its number, which a step may have as name.
        let costs = only(&of(AGENTS_FILE, "item"), |row| {
            !is_call(row) && [SKILL, SKILL_SUB].contains(&cell(row, "role"))
        });
        let mut agents = only(&costs, |row| cell(row, "role") == SKILL);
        agents.sort_by_cached_key(|row| {
            let first = cell(row, "first").parse::<jiff::Timestamp>().ok();
            (first.is_none(), first, cell(row, "agent"))
        });
        Self {
            name,
            charged: !of(STATE_FILE, "step").is_empty(),
            costs,
            agents,
            handbacks: of(HANDBACKS, "step"),
            reports: of(REPORTS, "step"),
        }
    }

    /// A row of its name, then `-` in each of `columns` other columns.
    fn blank(&self, columns: usize) -> TableRow {
        let unknown = std::iter::repeat_n(Cell::text(UNKNOWN), columns);
        TableRow {
            cells: std::iter::once(Cell::text(self.name))
                .chain(unknown)
                .collect(),
            evidence: Vec::new(),
        }
    }
}

/// The timeline comments of the rows' sessions, in the epic's order.
fn timelines(run: &Run, rows: &[&Row]) -> Vec<String> {
    timeline_ids(run, &rows.iter().map(|row| cell(row, "session")).collect())
}

fn figure(count: usize) -> Cell {
    Cell::text(count.to_string())
}

/// The table's columns: `keys` tell its rows apart.
fn columns<const K: usize, const N: usize>(keys: [&str; K], others: [&str; N]) -> Vec<Column> {
    keys.into_iter()
        .map(Column::key)
        .chain(others.into_iter().map(Column::new))
        .collect()
}

fn targets(run: &Run, steps: &[SkillStep<'_>], page: &mut Page<'_>) {
    page.heading(3, "Targets");
    page.text(TARGETS);
    let mut table = Vec::new();
    for step in steps {
        let mut targets: BTreeMap<&str, Vec<&Row>> = BTreeMap::new();
        for row in &step.reports {
            targets.entry(cell(row, "target")).or_default().push(row);
        }
        if targets.is_empty() {
            table.push(step.blank(4));
        }
        for (target, reports) in targets {
            let says = |fix: &str| reports.iter().any(|row| cell(row, "fix") == fix);
            let fix = ["yes", "no"].into_iter().find(|fix| says(fix));
            let last = reports.last().map_or(UNKNOWN, |row| cell(row, "report"));
            table.push(TableRow {
                cells: vec![
                    Cell::text(step.name),
                    Cell::code(target),
                    figure(reports.len()),
                    Cell::text(last),
                    Cell::text(fix.unwrap_or(UNKNOWN)),
                ],
                evidence: timelines(run, &reports),
            });
        }
    }
    page.table(
        &columns([STEP, "Target"], ["Reports", "Last report", "Fix made"]),
        &table,
    );
    let table: Vec<TableRow> = steps.iter().map(|step| started(run, step)).collect();
    page.table(
        &columns([STEP], ["Agents", "Starts", "Dollars", "Targets given"]),
        &table,
    );
}

/// The agents the skill of `step` started, and the targets its latest
/// hand-back gave. Their dollars are of every session covered, so one that
/// lacks what may be any agent's leaves them lacking.
fn started(run: &Run, step: &SkillStep<'_>) -> TableRow {
    let subs = only(&step.costs, |row| cell(row, "role") == SKILL_SUB);
    // That it started none rests on the rows of the agents that ran it, and
    // with none of those either nothing says so.
    let (figures, rests) = if !subs.is_empty() {
        let starts = known(sum_count(subs.iter().copied(), "starts"), |starts| {
            starts.to_string()
        });
        let dollars = shown_amount(amount_in(run, &run.sessions(), &subs));
        ([subs.len().to_string(), starts, dollars], &subs)
    } else if step.agents.is_empty() {
        ([UNKNOWN; 3].map(str::to_owned), &subs)
    } else {
        let short = run.sessions().iter().any(|key| run.is_short(key));
        let none = if short { Amount::Unknown } else { Amount::ZERO };
        let dollars = shown_amount(Some(none));
        (["0".to_owned(), "0".to_owned(), dollars], &step.agents)
    };
    let costs = evidence(run, rests);
    let latest: Vec<&Row> = step.handbacks.last().copied().into_iter().collect();
    let given = timelines(run, &latest);
    let targets = latest.first().map_or(UNKNOWN, |row| cell(row, "targets"));
    let mut cells = vec![Cell::text(step.name)];
    cells.extend(figures.map(|figure| Cell::text(figure).resting_on(costs.clone())));
    cells.push(Cell::text(targets).resting_on(given.clone()));
    TableRow {
        cells,
        evidence: [costs, given].concat(),
    }
}

/// What the transcript reader wrote of `agent`, a cost row. A version-58 row
/// has no id, and is told by the rest.
fn read_of<'a>(run: &'a Run, table: &str, agent: &Row) -> impl Iterator<Item = &'a Row> {
    let told = ["session", "agent", "item"].map(|column| (column, cell(agent, column).to_owned()));
    run.rows(table).iter().filter(move |row| {
        told.iter()
            .all(|(column, value)| cell(row, column) == value.as_str())
    })
}

/// The row of [`HANDOFFS`] for `agent`.
fn handoff_of<'a>(run: &'a Run, agent: &Row) -> Option<&'a Row> {
    read_of(run, HANDOFFS, agent).find(|row| cell(row, "description") == cell(agent, "description"))
}

fn handoffs(run: &Run, steps: &[SkillStep<'_>], page: &mut Page<'_>) {
    page.heading(3, "Hand-offs");
    page.text(HANDS);
    let mut table = Vec::new();
    for step in steps {
        if step.agents.is_empty() {
            table.push(step.blank(6));
        }
        for agent in &step.agents {
            let handback = step.handbacks.iter().copied().rfind(|row| {
                cell(row, "session") == cell(agent, "session")
                    && cell(row, "agent") == cell(agent, "description")
            });
            let read = handoff_of(run, agent);
            let said = |column: &str| read.map_or(UNKNOWN, |row| cell(row, column));
            let finished = handback
                .map(|row| cell(row, "finished"))
                .filter(|finished| *finished != UNKNOWN);
            let outstanding = handback
                .filter(|row| cell(row, "finished") == "no")
                .and_then(left);
            let mut evidence = evidence(run, &[agent]);
            evidence.extend(timelines(run, handback.as_slice()));
            table.push(TableRow {
                cells: vec![
                    Cell::text(step.name),
                    Cell::code(cell(agent, "agent")),
                    Cell::text(cell(agent, "description")),
                    Cell::text(paid(&[agent])),
                    Cell::text(cell(agent, "notices")),
                    Cell::text(finished.unwrap_or_else(|| said("finished"))),
                    Cell::text(outstanding.unwrap_or_else(|| said("outstanding").to_owned())),
                ],
                evidence,
            });
        }
    }
    page.table(
        &columns(
            [STEP, "Agent"],
            [
                "Started as",
                "Dollars",
                "Notices",
                "Finished",
                "Outstanding",
            ],
        ),
        &table,
    );
}

/// What an unfinished hand-back left: the cells it gave, and `None` where it
/// gave none.
fn left(handback: &Row) -> Option<String> {
    let given: Vec<&str> = ["waiting", "waiting_for", "stopped"]
        .into_iter()
        .map(|column| cell(handback, column))
        .filter(|value| *value != UNKNOWN)
        .collect();
    (!given.is_empty()).then(|| given.join("; "))
}

fn notices(run: &Run, steps: &[SkillStep<'_>], page: &mut Page<'_>) {
    page.heading(3, "Notices by child");
    page.text(BY_CHILD);
    let mut table = Vec::new();
    for step in steps {
        if step.agents.is_empty() {
            table.push(step.blank(4));
        }
        for agent in &step.agents {
            let evidence = evidence(run, &[agent]);
            let mut line = |child: Cell, operation: &str, notices: &str| {
                table.push(TableRow {
                    cells: vec![
                        Cell::text(step.name),
                        Cell::text(cell(agent, "description")),
                        child,
                        Cell::text(operation),
                        Cell::text(notices),
                    ],
                    evidence: evidence.clone(),
                });
            };
            if handoff_of(run, agent).is_none_or(|row| cell(row, "transcript") != "yes") {
                line(Cell::text(UNREAD), UNREAD, cell(agent, "notices"));
                continue;
            }
            let mut groups: Vec<([&str; 3], usize)> = Vec::new();
            for notice in read_of(run, NOTICES, agent) {
                let of =
                    ["child", "child_description", "operation"].map(|column| cell(notice, column));
                match groups.iter_mut().find(|(seen, _)| *seen == of) {
                    Some((_, notices)) => *notices += 1,
                    None => groups.push((of, 1)),
                }
            }
            if groups.is_empty() {
                line(Cell::text("none"), UNKNOWN, "0");
            }
            for ([child, description, operation], notices) in groups {
                let mut named = Cell::text(description);
                if child != UNKNOWN {
                    named = named.then(" (").and(&Cell::code(child)).then(")");
                }
                line(named, operation, &notices.to_string());
            }
        }
    }
    page.table(
        &columns([STEP, "Agent", "Child", "Operation"], ["Notices"]),
        &table,
    );
}

fn follow_ups(run: &Run, steps: &[SkillStep<'_>], page: &mut Page<'_>) {
    page.heading(3, "Follow-up issues");
    page.text(FOLLOW_UPS);
    // Without a found list in the state block nothing says what was filed.
    let answers = run.table(FOLLOWUPS).filter(|_| run.found().is_some());
    let mut table = Vec::new();
    for step in steps {
        let Some(answers) = answers.filter(|_| step.charged) else {
            table.push(step.blank(8));
            continue;
        };
        let issues: Vec<&Row> = answers
            .iter()
            .filter(|row| cell(row, "step") == step.name)
            .collect();
        let mut kinds: BTreeMap<&str, Vec<&Row>> = BTreeMap::new();
        for issue in &issues {
            kinds.entry(cell(issue, "kind")).or_default().push(issue);
        }
        let all = ("all".to_owned(), "all", issues);
        // A kind is the skill's own word, so it may be `all` too.
        let rows = kinds
            .into_iter()
            .map(|(kind, issues)| {
                let key = if kind == "all" { "all, a kind" } else { kind };
                (key.to_owned(), kind, issues)
            })
            .chain([all]);
        for (key, kind, issues) in rows {
            let mut cells = vec![Cell::text(step.name), Cell::text(kind).told_by(key)];
            cells.extend(standing(&issues));
            table.push(TableRow {
                cells,
                evidence: Some(STATE_ID.to_owned())
                    .filter(|id| run.has_evidence(id))
                    .into_iter()
                    .collect(),
            });
        }
    }
    page.table(
        &columns(
            [STEP, "Kind"],
            [
                "Issues",
                "Open",
                "Closed",
                "Unknown",
                "Won't do",
                "Archived",
                "Last closed",
            ],
        ),
        &table,
    );
}

/// How `issues` stand: *Issues* to *Last closed*.
fn standing(issues: &[&Row]) -> [Cell; 7] {
    let is_unknown = |row: &Row| cell(row, "state") == UNREAD || cell(row, "archived") == "?";
    let answered = only(issues, |row| !is_unknown(row));
    let count =
        |column: &str, value: &str| figure(only(&answered, |row| cell(row, column) == value).len());
    // `?` is a day the forge did not give, which sorts after every digit.
    let last = answered
        .iter()
        .map(|row| cell(row, "closed"))
        .filter(|day| ![UNKNOWN, "?"].contains(day))
        .max();
    [
        figure(issues.len()),
        count("state", "opened"),
        count("state", "closed"),
        figure(issues.len() - answered.len()),
        count("closed_as", "not-planned"),
        count("archived", "yes"),
        Cell::text(last.unwrap_or(UNKNOWN)),
    ]
}
