//! *Steps* and its *By kind*, *Quality*, *Bugs filed during the run* and *By
//! risk* (#9226): what the run's dollars got for them.
//!
//! Every figure but the dollars, the agents and the risk is the state
//! block's, the run's latest. Only [`Step::reviewed`] decides whether a step's
//! review figures count, so that a step moved through review with no reviewer
//! counts nowhere.

use super::{
    cost::{amount_in, each_of, share_of},
    helpers::shown_amount,
};
use super::{
    cost::{counted, evidence, spent},
    helpers::{UNKNOWN, count, each, float, known, sum_count},
    listed,
    page::{Cell, Column, Page, TableRow},
    run::{Row, Run, STATE_FILE, cell, is_driver},
    sentences,
    timeline::Timeline,
};
use crate::implement_epic::cost::Amount;
use crate::{
    audit_epic_run::read::{AGENTS_FILE, evidence::block_id},
    implement_epic::{
        cost::cli::is_cli_role,
        panel_pins::Role,
        table::{StepKind, StepState},
        timeline::Level,
    },
};
use std::{collections::BTreeSet, fmt::Write as _};

/// The evidence id of the epic's state block.
pub(super) const STATE_ID: &str = "state";
/// The found table's word for an issue filed as no merged step's bug.
const NO_STEP: &str = "none";
/// The found table's word, and *Against*'s, for a filing that named nothing.
const NOT_NAMED: &str = "unknown";
/// The forge reader's answers about the found issues.
const ANSWERS: [&str; 2] = ["bugs.tsv", "followups.tsv"];

const STEPS: &str = "One row a step, in the state's order. *Dollars* and *Agents* are those of the cost rows charged to the step in the sessions covered, a reviewer's CLI call among them, a line each attempt; - with none. *Risk* is the level its timeline's last risk line names, - with none. *Rounds* to *Red after agreed* are the state's: its review rounds; the findings that block and those that don't; those that *Reached the cap* of rounds; those the owner *Decided alone*; and the times CI went red after agreement. They are - for a step not reviewed. A step is reviewed when the state has a review or a round of it, or has it in review, and some session of the epic charged a review agent or a reviewer's CLI review call to it.";
const KINDS: &str = "A reformat step runs no agent, so its near-zero dollars stand apart from the reviewed steps'; one that fell back to a full step is an issue step. *Dollars a step* is over every step of the kind.";
const QUALITY: &str = "*Steps reviewed* to *Red after agreed* are over the reviewed steps (Steps). The others count the issues the run filed, by the state's found list. *Filed during the run*: those not found in a skill step. *A skill step's issues*: those found in one, kept apart because a skill step files follow-ups of its own work, not bugs of the run's steps. *Bugs left by a step's own review*: filed against the step they were found in, findings its review saw and left for later. *Bugs found afterwards*: filed against a step and found in another step or in none, which its review missed. *Against no step*: filed as no merged step's bug. *Against unknown*: the filing named nothing, as no filing of a protocol-1 list with no bug_of does. Neither of these two counts a skill step's issues.";
const BUGS: &str = "Every issue *Quality* counts but a skill step's follow-ups, those found in a skill step and filed against no step or against nothing named. *Worked by*: the steps of the whole state whose issue it is, with their states. *Issue state*: what the forge said as the audit was read, unknown where it didn't answer, - where the audit was read before larch asked.";
const RISKS: &str = "Each step once, under its *Risk* (Steps); - holds the steps with no risk line, a step not reviewed among them. *Dollars a step* is over every step of the level, *Mean rounds a step* and *Reached the cap* over its reviewed steps. *Bugs* are the issues filed against its steps, those left by a step's own review and those found afterwards.";

/// Write the sections.
pub fn write(run: &Run, page: &mut Page<'_>) {
    page.heading(2, "Steps");
    let Some(state) = run.state() else {
        page.text(if run.table(STATE_FILE).is_some() {
            sentences::NO_STATE
        } else {
            sentences::STATE_UNREAD
        });
        return;
    };
    let costs = counted(run);
    let timeline = Timeline::sorted(run);
    let steps = Steps {
        run,
        covered: state
            .iter()
            .map(|row| Step::new(run, row, &costs, &timeline))
            .collect(),
        costs,
    };
    steps.table(page);
    steps.kinds(page);
    steps.quality(page);
    steps.bugs(page);
    steps.risks(page);
}

/// A step of the state, with what the other tables say of it.
struct Step<'a> {
    row: &'a Row,
    /// Whether its review figures count.
    reviewed: bool,
    risk: String,
    /// The cost rows charged to it.
    charged: Vec<&'a Row>,
    /// The evidence of `charged`, and that of its risk lines.
    costs: Vec<String>,
    risks: Vec<String>,
}

impl<'a> Step<'a> {
    fn new(run: &Run, row: &'a Row, costs: &[&'a Row], timeline: &Timeline) -> Self {
        let step = cell(row, "step");
        let charged: Vec<&Row> = costs
            .iter()
            .copied()
            .filter(|row| item(row) == Some(step))
            .collect();
        let risks: Vec<_> = timeline
            .lines
            .iter()
            .filter(|line| line.step == step && line.phase == "risk")
            .collect();
        let sessions: BTreeSet<&str> = risks.iter().map(|line| line.session.as_str()).collect();
        Self {
            row,
            reviewed: is_reviewed(run, row),
            risk: risks
                .last()
                .map_or(UNKNOWN, |line| level(&line.text))
                .to_owned(),
            costs: evidence(run, &charged),
            charged,
            risks: sessions
                .into_iter()
                .map(|session| block_id("timeline", session))
                .filter(|id| run.has_evidence(id))
                .collect(),
        }
    }

    fn name(&self) -> &'a str {
        cell(self.row, "step")
    }

    /// A review figure of the state's.
    fn figure(&self, column: &str) -> Cell {
        Cell::text(if self.reviewed {
            cell(self.row, column)
        } else {
            UNKNOWN
        })
    }

    /// Its cost rows by role, `own 2, review-codex 1`.
    fn agents(&self) -> String {
        let mut roles: Vec<(&str, usize)> = Vec::new();
        for row in &self.charged {
            let role = cell(row, "role");
            match roles.iter_mut().find(|(seen, _)| *seen == role) {
                Some((_, agents)) => *agents += 1,
                None => roles.push((role, 1)),
            }
        }
        if roles.is_empty() {
            return UNKNOWN.to_owned();
        }
        roles
            .iter()
            .map(|(role, agents)| format!("{role} {agents}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Whether the state's step `row` was reviewed.
///
/// A step the session moved through review with no reviewer has review figures
/// too, so a review must have been charged to it, whichever sessions are
/// selected.
pub(super) fn is_reviewed(run: &Run, row: &Row) -> bool {
    (cell(row, "state") == StepState::Review.as_str()
        || cell(row, "review") != UNKNOWN
        || count(row, "rounds").is_some_and(|rounds| rounds > 0))
        && run.whole(AGENTS_FILE).iter().any(|charged| {
            item(charged) == Some(cell(row, "step")) && is_review(cell(charged, "role"))
        })
}

/// The item a cost row is charged to; `None` for a row of no item and for a
/// driver's, since a session agent's item is its number, which a step may have
/// as its name.
pub(super) fn item(row: &Row) -> Option<&str> {
    Some(cell(row, "item")).filter(|item| *item != UNKNOWN && !is_driver(row))
}

/// Whether a cost row of `role` is a review: a review agent's, one it
/// started, or a reviewer's CLI review call.
pub(super) fn is_review(role: &str) -> bool {
    let review = Role::Review.as_str();
    role.strip_prefix(review)
        .is_some_and(|rest| ["", "/sub"].contains(&rest) || is_cli_role(role))
}

/// The level a risk line's text names, `<level> <reason>`.
fn level(text: &str) -> &str {
    text.split(|character: char| character.is_whitespace() || character == ':')
        .find(|word| !word.is_empty())
        .unwrap_or(UNKNOWN)
}

/// How an issue the run filed stands to the step it is against.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Against {
    /// The step it was found in: its own review saw it and left it.
    Own,
    /// A step whose review missed it.
    Another,
    /// No merged step.
    Nothing,
    /// The filing named nothing.
    Unknown,
}

impl Against {
    pub(super) fn of(row: &Row) -> Self {
        match cell(row, "against") {
            NO_STEP => Self::Nothing,
            NOT_NAMED | UNKNOWN => Self::Unknown,
            step if step == cell(row, "found_in") => Self::Own,
            _ => Self::Another,
        }
    }

    /// Whether it is a step's bug.
    fn is_bug(self) -> bool {
        [Self::Own, Self::Another].contains(&self)
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Own => "left by its own review",
            Self::Another => "found afterwards",
            Self::Nothing => "against no step",
            Self::Unknown => NOT_NAMED,
        }
    }
}

/// Steps' dollars, and those dollars for each step; `-` with none recorded.
fn spend(run: &Run, steps: &[&Step<'_>]) -> [Cell; 2] {
    let rows: Vec<&Row> = steps.iter().flat_map(|step| step.charged.clone()).collect();
    let sum = amount_in(run, &run.sessions(), &rows);
    [
        Cell::text(shown_amount(sum)),
        Cell::text(each_of(sum, steps.len() as u64)),
    ]
}

/// A state column's sum over the reviewed of `steps`; `-` with none, or with
/// none that has the column.
fn total(steps: &[&Step<'_>], column: &str) -> Option<u64> {
    let reviewed = steps.iter().filter(|step| step.reviewed);
    sum_count(reviewed.map(|step| step.row), column)
}

/// How many of `steps` were reviewed, and their mean rounds.
fn reviews(steps: &[&Step<'_>]) -> [Cell; 2] {
    let reviewed = steps.iter().filter(|step| step.reviewed).count();
    let rounds = known(total(steps, "rounds"), |rounds| {
        each(float(rounds), reviewed as u64)
    });
    [Cell::text(reviewed.to_string()), Cell::text(rounds)]
}

fn figure(count: Option<u64>) -> Cell {
    Cell::text(known(count, |count| count.to_string()))
}

/// The table, or that it has no row.
fn table(page: &mut Page<'_>, key: &str, columns: &[&str], rows: &[TableRow]) {
    if rows.is_empty() {
        page.text(sentences::NONE);
        return;
    }
    let columns: Vec<Column> = std::iter::once(Column::key(key))
        .chain(columns.iter().map(|name| Column::new(name)))
        .collect();
    page.table(&columns, rows);
}

struct Steps<'a> {
    run: &'a Run,
    /// The steps covered, in the state's order.
    covered: Vec<Step<'a>>,
    /// The cost rows of the sessions covered, a loop driver's transcript once.
    costs: Vec<&'a Row>,
}

impl<'a> Steps<'a> {
    /// `state`, then the costs comments and the timelines `steps` rest on, in
    /// the sessions' order.
    fn evidence(&self, steps: &[&Step<'_>], risks: bool) -> Vec<String> {
        let ids: BTreeSet<&String> = steps
            .iter()
            .flat_map(|step| {
                let risks = step.risks.iter().filter(|_| risks);
                step.costs.iter().chain(risks)
            })
            .collect();
        let sessions = &self.run.epic_sessions;
        let mut evidence = self.state_evidence();
        evidence.extend(
            ["costs", "timeline"]
                .into_iter()
                .flat_map(|block| sessions.iter().map(move |session| block_id(block, session)))
                .filter(|id| ids.contains(id)),
        );
        evidence
    }

    /// What `rows` of the sessions covered cost.
    fn paid(&self, rows: &[&Row]) -> String {
        shown_amount(amount_in(self.run, &self.run.sessions(), rows))
    }

    fn state_evidence(&self) -> Vec<String> {
        Some(STATE_ID.to_owned())
            .filter(|id| self.run.has_evidence(id))
            .into_iter()
            .collect()
    }

    /// The selected sessions' keys, in code spans.
    fn keys(&self) -> String {
        listed(&self.run.sessions(), "")
    }

    /// The steps covered, by what `of` gives for each, in first-seen order.
    fn grouped<'b>(&'b self, of: impl Fn(&'b Step<'a>) -> &'b str) -> Vec<Group<'a, 'b>> {
        let mut groups: Vec<Group<'a, 'b>> = Vec::new();
        for step in &self.covered {
            let name = of(step);
            match groups.iter_mut().find(|(seen, _)| *seen == name) {
                Some((_, steps)) => steps.push(step),
                None => groups.push((name, vec![step])),
            }
        }
        groups
    }

    fn table(&self, page: &mut Page<'_>) {
        page.text(STEPS);
        if self.run.selected {
            page.text(&format!(
                "With --session, the steps the agents of {} were charged to alone: {} of the state's {}, with those sessions' dollars and agents alone, and the state's figures, the run's latest, not what they were in those sessions; Quality counts the issues found in those steps, and the bugs against them.",
                self.keys(),
                self.covered.len(),
                self.run.whole(STATE_FILE).len()
            ));
        }
        let rows: Vec<TableRow> = self
            .covered
            .iter()
            .map(|step| {
                let text = |column: &str| Cell::text(cell(step.row, column));
                TableRow {
                    cells: vec![
                        text("step"),
                        text("kind"),
                        text("state"),
                        Cell::text(self.paid(&step.charged)),
                        Cell::text(step.agents()),
                        Cell::text(cell(step.row, "mr").replace(',', ", ")),
                        Cell::text(&step.risk),
                        step.figure("rounds"),
                        step.figure("blocking"),
                        step.figure("other"),
                        step.figure("capped"),
                        step.figure("decided_alone"),
                        step.figure("red_after"),
                    ],
                    evidence: self.evidence(&[step], true),
                }
            })
            .collect();
        table(
            page,
            "Step",
            &[
                "Kind",
                "State",
                "Dollars",
                "Agents",
                "PRs",
                "Risk",
                "Rounds",
                "Blocking",
                "Other",
                "Reached the cap",
                "Decided alone",
                "Red after agreed",
            ],
            &rows,
        );
    }

    fn kinds(&self, page: &mut Page<'_>) {
        page.heading(3, "By kind");
        page.text(KINDS);
        let rows: Vec<TableRow> = self
            .grouped(|step| cell(step.row, "kind"))
            .iter()
            .map(|(kind, steps)| {
                let [dollars, each] = spend(self.run, steps);
                TableRow {
                    cells: vec![
                        Cell::text(*kind),
                        Cell::text(steps.len().to_string()),
                        dollars,
                        each,
                    ],
                    evidence: self.evidence(steps, false),
                }
            })
            .collect();
        table(page, "Kind", &["Steps", "Dollars", "Dollars a step"], &rows);
        self.no_step(page);
    }

    /// What the steps' dollars leave out.
    fn no_step(&self, page: &mut Page<'_>) {
        let only = |keep: &dyn Fn(&Row) -> bool| -> Vec<&Row> {
            self.costs.iter().copied().filter(|row| keep(row)).collect()
        };
        // No row of the kind is no dollars, once any row's dollars were read.
        let all = spent(&self.costs);
        let charged = only(&|row| item(row).is_none());
        let drivers = only(&is_driver);
        let others = only(&|row| item(row).is_none() && !is_driver(row));
        let sessions = self.run.sessions();
        let amount = |rows: &[&Row]| amount_in(self.run, &sessions, rows);
        // With what may be any row's missing, no row is no zero.
        let none = if sessions.iter().any(|session| self.run.is_short(session)) {
            Amount::Unknown
        } else {
            Amount::ZERO
        };
        let sum = if charged.is_empty() {
            all.map(|_| none)
        } else {
            amount(&charged)
        };
        let share = share_of(sum, amount(&self.costs));
        let [sum, driving, other] = [&charged, &drivers, &others].map(|rows| {
            if rows.is_empty() {
                shown_amount(all.map(|_| none))
            } else {
                self.paid(rows)
            }
        });
        page.text(&format!(
            "Charged to no step: {sum}, {share} of all (the drivers {driving}, the other agents {other})."
        ));
        for (column, value, rows) in [
            ("Charged to no step", &sum, &charged),
            ("Charged to no step, of all", &share, &self.costs),
            ("Charged to no step, the drivers", &driving, &drivers),
            ("Charged to no step, the other agents", &other, &others),
        ] {
            // A sum of no row rests on every row that was read.
            let rests = if rows.is_empty() { &self.costs } else { rows };
            page.summary(column, value, &evidence(self.run, rests));
        }
        let steps: BTreeSet<&str> = self.covered.iter().map(Step::name).collect();
        let strays = only(&|row| item(row).is_some_and(|item| !steps.contains(item)));
        if strays.is_empty() {
            return;
        }
        let mut items: Vec<(&str, Vec<&Row>)> = Vec::new();
        for row in &strays {
            let name = cell(row, "item");
            match items.iter_mut().find(|(seen, _)| *seen == name) {
                Some((_, rows)) => rows.push(row),
                None => items.push((name, vec![row])),
            }
        }
        let mut named = String::new();
        for (name, rows) in items {
            let comma = if named.is_empty() { "" } else { ", " };
            let _ = write!(named, "{comma}{name} ({})", self.paid(&rows));
        }
        page.text(&format!(
            "Charged to items the state has no step for: {named}."
        ));
        page.summary(
            "Charged to items the state has no step for",
            &named,
            &evidence(self.run, &strays),
        );
    }

    /// Whether `step` is a skill step of the state, covered or not.
    fn is_skill(&self, step: &str) -> bool {
        self.run
            .whole(STATE_FILE)
            .iter()
            .any(|row| cell(row, "step") == step && cell(row, "kind") == StepKind::Skill.as_str())
    }

    /// Whether the figures cover what the found table's `column` names: with
    /// `--session` a covered step alone, else anything.
    fn covers(&self, row: &Row, column: &str) -> bool {
        !self.run.selected
            || self
                .covered
                .iter()
                .any(|step| step.name() == cell(row, column))
    }

    /// Whether an issue was found in what the figures cover, in a skill step
    /// or in no such step as `skill` says.
    fn is_found(&self, row: &Row, skill: bool) -> bool {
        self.covers(row, "found_in") && self.is_skill(cell(row, "found_in")) == skill
    }

    /// Whether an issue is a bug of `kind` against what the figures cover.
    fn is_bug(&self, row: &Row, kind: Against) -> bool {
        self.covers(row, "against") && Against::of(row) == kind
    }

    fn quality(&self, page: &mut Page<'_>) {
        page.heading(3, "Quality");
        if self.run.selected {
            page.text(&format!(
                "Over the steps the agents of {} were charged to (Steps).",
                self.keys()
            ));
        }
        let steps: Vec<&Step<'_>> = self.covered.iter().collect();
        let mut cells: Vec<Cell> = reviews(&steps).into();
        cells.extend(
            ["blocking", "other", "capped", "decided_alone", "red_after"]
                .map(|column| figure(total(&steps, column))),
        );
        let issues = |keep: &dyn Fn(&Row) -> bool| {
            figure(
                self.run
                    .found()
                    .map(|found| found.iter().filter(|row| keep(row)).count() as u64),
            )
        };
        cells.extend([
            issues(&|row| self.is_found(row, false)),
            issues(&|row| self.is_found(row, true)),
            issues(&|row| self.is_bug(row, Against::Own)),
            issues(&|row| self.is_bug(row, Against::Another)),
            issues(&|row| self.is_found(row, false) && Against::of(row) == Against::Nothing),
            issues(&|row| self.is_found(row, false) && Against::of(row) == Against::Unknown),
        ]);
        page.table(
            &[
                "Steps reviewed",
                "Mean rounds a step",
                "Findings that block",
                "Findings that don't",
                "Reached the cap",
                "Decided alone",
                "Red after agreed",
                "Filed during the run",
                "A skill step's issues",
                "Bugs left by a step's own review",
                "Bugs found afterwards",
                "Against no step",
                "Against unknown",
            ]
            .map(Column::new),
            &[TableRow {
                cells,
                evidence: self.state_evidence(),
            }],
        );
        page.text(QUALITY);
    }

    fn bugs(&self, page: &mut Page<'_>) {
        page.heading(3, "Bugs filed during the run");
        let Some(found) = self.run.found() else {
            page.text(sentences::NO_FOUND);
            return;
        };
        let rows: Vec<TableRow> = found
            .iter()
            .filter(|row| {
                self.is_found(row, false)
                    || Against::of(row).is_bug()
                        && (self.is_found(row, true) || self.covers(row, "against"))
            })
            .map(|row| {
                let against = match cell(row, "against") {
                    UNKNOWN => NOT_NAMED,
                    against => against,
                };
                let issue = cell(row, "issue");
                TableRow {
                    cells: vec![
                        Cell::text(issue),
                        Cell::text(cell(row, "found_in")),
                        Cell::text(against),
                        Cell::text(cell(row, "filed")),
                        Cell::text(Against::of(row).as_str()),
                        Cell::text(self.worked_by(issue)),
                        Cell::text(self.issue_state(issue)),
                    ],
                    evidence: self.state_evidence(),
                }
            })
            .collect();
        if !rows.is_empty() {
            page.text(BUGS);
        }
        table(
            page,
            "Issue",
            &[
                "Found in",
                "Against",
                "Filed",
                "Kind",
                "Worked by",
                "Issue state",
            ],
            &rows,
        );
    }

    /// The steps of the whole state that work `issue`, `<step> <state>` each.
    fn worked_by(&self, issue: &str) -> String {
        let steps: Vec<String> = self
            .run
            .whole(STATE_FILE)
            .iter()
            .filter(|row| cell(row, "issue") == issue)
            .map(|row| format!("{} {}", cell(row, "step"), cell(row, "state")))
            .collect();
        if steps.is_empty() {
            UNKNOWN.to_owned()
        } else {
            steps.join(", ")
        }
    }

    /// What the forge said of `issue`; `-` in a run directory `read` filled
    /// before it asked.
    fn issue_state(&self, issue: &str) -> &'static str {
        if ANSWERS.iter().all(|name| self.run.table(name).is_none()) {
            return UNKNOWN;
        }
        let answer = ANSWERS
            .iter()
            .flat_map(|name| self.run.rows(name))
            .find(|row| cell(row, "issue") == issue)
            .map(|row| cell(row, "state"));
        match answer {
            Some("opened") => "open",
            Some("closed") => "closed",
            _ => NOT_NAMED,
        }
    }

    fn risks(&self, page: &mut Page<'_>) {
        page.heading(3, "By risk");
        let known_levels =
            [Level::Easy, Level::Moderate, Level::Hard, Level::Risky].map(Level::as_str);
        let mut levels = self.grouped(|step| &step.risk);
        levels.sort_by_key(|(level, _)| {
            known_levels
                .iter()
                .position(|known| known == level)
                .unwrap_or_else(|| known_levels.len() + usize::from(*level == UNKNOWN))
        });
        let rows: Vec<TableRow> = levels
            .iter()
            .map(|(level, steps)| {
                let [dollars, each] = spend(self.run, steps);
                let [reviewed, rounds] = reviews(steps);
                let bugs = self.run.found().map(|found| {
                    found
                        .iter()
                        .filter(|row| Against::of(row).is_bug())
                        .filter(|row| steps.iter().any(|step| step.name() == cell(row, "against")))
                        .count() as u64
                });
                TableRow {
                    cells: vec![
                        Cell::text(*level),
                        Cell::text(steps.len().to_string()),
                        dollars,
                        each,
                        reviewed,
                        rounds,
                        figure(total(steps, "capped")),
                        figure(bugs),
                    ],
                    evidence: self.evidence(steps, true),
                }
            })
            .collect();
        page.text(RISKS);
        table(
            page,
            "Risk",
            &[
                "Steps",
                "Dollars",
                "Dollars a step",
                "Steps reviewed",
                "Mean rounds a step",
                "Reached the cap",
                "Bugs",
            ],
            &rows,
        );
    }
}

/// The steps that share a name, a kind's or a level's.
type Group<'a, 'b> = (&'b str, Vec<&'b Step<'a>>);

#[cfg(test)]
mod tests {
    use super::{is_review, level};

    #[test]
    fn a_review_is_a_reviewers_and_no_other_call_of_the_panel() {
        for role in ["review", "review/sub", "review-codex", "review-fable"] {
            assert!(is_review(role), "{role}");
        }
        for role in [
            "own",
            "check-codex",
            "discuss-opus",
            "review-other",
            "reviewer",
        ] {
            assert!(!is_review(role), "{role}");
        }
    }

    #[test]
    fn a_risk_lines_level_is_its_first_word_without_its_colon() {
        for (text, named) in [
            ("moderate two modules", "moderate"),
            ("hard: the landing", "hard"),
            ("hard", "hard"),
            ("", "-"),
        ] {
            assert_eq!(level(text), named, "{text:?}");
        }
    }
}
