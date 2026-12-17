//! Moving a protocol-1 epic to protocol 2 (#9141): the migration's rules as
//! pure functions over the parsed version-58 tables.
//!
//! The CLI reads the epic, the old loop's files and the forge, then asks
//! these functions what each step becomes. Column renames need nothing here:
//! the protocol-2 table declarations in [`super::table`] already read
//! version 58's `step` as `found_in`, `bug_of` as `against`, and a missing
//! `decided_alone`, `filed` or `adopt` as `-`, unknown (rule 7).

use super::ci::full_sha;
use super::handback::{OwnerHandback, Verdict};
use super::rounds::{after_of, is_check};
use super::table::{FoundRow, Review, Step, StepKind, StepState, WaitingKind, WaitingRow};

/// Whether `text` is a short head: 7 to 39 hexadecimal digits (rule 8).
#[must_use]
pub fn is_short_head(text: &str) -> bool {
    (7..=39).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// What a short head resolves to among the commits of its PR's history.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HeadResolution {
    /// Exactly one commit starts with the short head: its full SHA.
    Full(String),
    /// No commit starts with it.
    None,
    /// Several commits start with it: their full SHAs, sorted.
    Several(Vec<String>),
}

/// Resolve `short` among `history`, the full SHAs of a PR's commits (rule 8).
/// Matching ignores case; the result is lowercase and passes [`full_sha`].
///
/// # Errors
/// Refuses a `short` that is no short head, or a history entry that is no
/// full SHA.
pub fn resolve_head(short: &str, history: &[String]) -> Result<HeadResolution, String> {
    if !is_short_head(short) {
        return Err(format!(
            "`{short}` is no short head: 7 to 39 hexadecimal digits"
        ));
    }
    let prefix = short.to_ascii_lowercase();
    let mut matches = Vec::new();
    for commit in history {
        full_sha(commit)?;
        let commit = commit.to_ascii_lowercase();
        if commit.starts_with(&prefix) && !matches.contains(&commit) {
            matches.push(commit);
        }
    }
    matches.sort();
    Ok(match matches.len() {
        0 => HeadResolution::None,
        1 => HeadResolution::Full(matches.remove(0)),
        _ => HeadResolution::Several(matches),
    })
}

/// The why of the question row that holds a step whose head did not resolve.
#[must_use]
pub fn head_question(short: &str, pr: &str, resolution: &HeadResolution) -> Option<String> {
    let found = match resolution {
        HeadResolution::Full(_) => return None,
        HeadResolution::None => "none".to_owned(),
        HeadResolution::Several(all) => format!("several: {}", all.join(" ")),
    };
    Some(format!("head {short} of {pr} resolves to {found}"))
}

/// What an agreed step not yet landed becomes (rule 11).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgreedMove {
    /// An issue step with no panel evidence: back to `review`, PRs and heads kept.
    BackToReview,
    /// Stays `agreed`: a reformat step, or an issue step the `reviewed` gate passes.
    Keep,
    /// A skill step: its PRs take their states on the forge now.
    ForgeStates,
    /// A chore or person step: untouched.
    Untouched,
}

/// Rule 11 for `step`; `None` when the step is not agreed, or is held by a
/// disputed review (rule 9). `panel_evidence` is whether `reviewed` passed.
#[must_use]
pub fn agreed_move(step: &Step, panel_evidence: bool) -> Option<AgreedMove> {
    if step.state != StepState::Agreed || step.review == Review::Disputed {
        return None;
    }
    Some(match step.kind {
        StepKind::Issue if panel_evidence => AgreedMove::Keep,
        StepKind::Issue => AgreedMove::BackToReview,
        StepKind::Reformat => AgreedMove::Keep,
        StepKind::Skill => AgreedMove::ForgeStates,
        StepKind::Chore | StepKind::Person => AgreedMove::Untouched,
    })
}

/// Apply [`AgreedMove::BackToReview`] to `step`: state `review`, review `-`,
/// PRs, heads and `rounds` (its version-58 meaning, rule 10) kept.
pub const fn send_back_to_review(step: &mut Step) {
    step.state = StepState::Review;
    step.review = Review::None;
}

/// Whether a version-58 findings file counts one review round (rule 10).
///
/// It does unless every finding is the recorder's own `blocking: CI failed
/// after agreement` or `blocking: <PR> conflicts at landing`. A file with no
/// finding heading counts one.
#[must_use]
pub fn counts_review_round(findings: &str) -> bool {
    let headings: Vec<&str> = finding_titles(findings).collect();
    headings.is_empty() || !headings.iter().all(|title| recorder_finding(title))
}

/// A migrated step's version-58 review rounds (rule 10): each
/// `findings-<n>.md` that is no protocol-2 round's file and
/// [`counts_review_round`]. `read` gives a file's text.
///
/// A round is protocol 2's when it has a reviewer's
/// `findings-<n>-<reviewer>.md`, a `triage-<n>.md` or an `after-<n>.md`, or
/// when its `findings-<n>.md` is a check's, is marked `after:`, or is a red
/// pipeline's or a conflict's list: every finding `blocking: the job <name>
/// failed` or `blocking: a conflict with …` (protocol 2 checks a conflict's
/// finding by that prefix alone).
#[must_use]
pub fn version_58_rounds(names: &[String], read: impl Fn(&str) -> Option<String>) -> Vec<u32> {
    let has = |name: &str| names.iter().any(|other| other == name);
    let mut ran = std::collections::BTreeSet::new();
    for name in names {
        let Some(number) = name
            .strip_prefix("findings-")
            .and_then(|rest| rest.strip_suffix(".md"))
            .and_then(|number| number.parse::<u32>().ok())
        else {
            continue;
        };
        let reviewer = format!("findings-{number}-");
        if has(&format!("triage-{number}.md"))
            || has(&format!("after-{number}.md"))
            || names.iter().any(|other| {
                other
                    .strip_prefix(&reviewer)
                    .and_then(|rest| rest.strip_suffix(".md"))
                    .is_some_and(|reviewer| !reviewer.is_empty())
            })
        {
            continue;
        }
        let text = read(name).unwrap_or_default();
        if !is_check(&text)
            && after_of(&text).is_none()
            && !protocol_two_list(&text)
            && counts_review_round(&text)
        {
            ran.insert(number);
        }
    }
    ran.into_iter().collect()
}

/// Whether every finding of a findings file is a red job's or a conflict's
/// in protocol 2's words, and it has one.
fn protocol_two_list(text: &str) -> bool {
    let titles: Vec<&str> = finding_titles(text).collect();
    !titles.is_empty()
        && titles
            .iter()
            .all(|title| job_finding(title) || title.starts_with("blocking: a conflict with "))
}

/// A red pipeline's finding as protocol 2's `checks red` writes it, whole:
/// `blocking: the job <name> failed`, `<name>` one word.
fn job_finding(title: &str) -> bool {
    title
        .trim_end()
        .strip_prefix("blocking: the job ")
        .and_then(|rest| rest.strip_suffix(" failed"))
        .is_some_and(|name| !name.is_empty() && !name.contains(char::is_whitespace))
}

/// The titles of a findings file's numbered headings, `## <i>. <title>`.
fn finding_titles(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter_map(|line| line.strip_prefix("## "))
        .filter_map(|rest| {
            let (number, title) = rest.split_once(". ")?;
            number
                .bytes()
                .all(|byte| byte.is_ascii_digit())
                .then_some(title)
        })
}

fn recorder_finding(title: &str) -> bool {
    let title = title.trim_end();
    title == "blocking: CI failed after agreement"
        || title
            .strip_prefix("blocking: ")
            .and_then(|rest| rest.strip_suffix(" conflicts at landing"))
            .is_some_and(|pr| !pr.is_empty() && !pr.contains(char::is_whitespace))
}

/// The title of an issue filed for a found line of an unrecorded hand-back
/// (rule 6): `<step>: <the line, first 100 characters>`.
#[must_use]
pub fn found_title(step: &str, line: &str) -> String {
    let line: String = line.trim().chars().take(100).collect();
    format!("{step}: {line}")
}

/// A partly recorded hand-back's found items (rule 6).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FoundPlan {
    /// Rows the run directory holds for the step that the epic lacks:
    /// carried into the epic as they are, never filed again.
    pub carried: Vec<FoundRow>,
    /// The hand-back's `found` lines past those already filed: filed now.
    pub to_file: Vec<String>,
    /// The why of a question holding the step, when the run's found rows
    /// for it can't be tied to the hand-back's lines: the lines it names
    /// are neither filed nor skipped.
    pub unsure: Option<String>,
}

/// What [`plan_found`] reads for one step's hand-back.
#[derive(Clone, Copy, Debug)]
pub struct FoundSources<'a> {
    pub step: &'a str,
    /// The hand-back's `found` lines, in order.
    pub lines: &'a [String],
    /// The last run directory's found table.
    pub run_found: &'a [FoundRow],
    /// The found table the run started with, when it is known: the found
    /// table of the run directory of the session before it. `None` when
    /// there is no such directory, or its table is not read.
    pub seed: Option<&'a [FoundRow]>,
    /// The issues earlier migration runs filed for the step
    /// (`migration.md`'s `filed` lines).
    pub filed_before: &'a [String],
    /// The epic's found table.
    pub epic_found: &'a [FoundRow],
    /// The issues of person steps, in the run's table or the epic's: a
    /// `disputed` escalation's or a decision's issue, which no `found` line
    /// filed.
    pub person_issues: &'a [String],
    /// Whether the step had more than one owner in the run: rows the run
    /// filed for it may be an earlier owner's.
    pub successor: bool,
}

/// Split a step's hand-back `found` lines (rule 6).
///
/// Version 58's `start-run` seeds a run's found table from the epic, and
/// its checkpoints write the run's rows back. The rows the run filed for
/// the step from the hand-back's lines are its rows for the step that no
/// person step owns and that the found table it started with lacks: a run
/// row the epic lacks is one, and a row the epic holds is one when the
/// seed lacks it. A bug row against another step (`found --kind bug
/// --bug-of <merged step>` for a found line) is one too. Those and the
/// issues an earlier migration run filed count against the lines in
/// order; only the lines past them are filed.
///
/// A row the epic holds while the seed is unknown, a filed row while the
/// step had an earlier owner in the run, or a filed bug row against the
/// step itself (a post-merge red's `--bug-of <step>`, or a found line's
/// once the step merged) can't be tied to the lines: the lines not known
/// to be filed are then named by [`FoundPlan::unsure`] instead, never
/// filed or skipped. Run rows the epic lacks are carried.
#[must_use]
pub fn plan_found(sources: &FoundSources<'_>) -> FoundPlan {
    let step = sources.step;
    let has = |rows: &[FoundRow], issue: &str| rows.iter().any(|row| row.issue == issue);
    let run_rows: Vec<&FoundRow> = sources
        .run_found
        .iter()
        .filter(|row| row.found_in == step)
        .collect();
    let carried: Vec<FoundRow> = run_rows
        .iter()
        .filter(|row| !has(sources.epic_found, &row.issue))
        .map(|row| (*row).clone())
        .collect();
    let (mut filed, mut unknown, mut own_bug) = (0, 0, 0);
    for row in run_rows.iter().filter(|row| {
        !sources.person_issues.contains(&row.issue) && !sources.filed_before.contains(&row.issue)
    }) {
        let run_filed = match sources.seed {
            _ if !has(sources.epic_found, &row.issue) => true,
            Some(seed) if !has(seed, &row.issue) => true,
            Some(_) => continue,
            None => false,
        };
        match (run_filed, row.against.as_deref() == Some(step)) {
            (true, true) => own_bug += 1,
            (true, false) => filed += 1,
            (false, _) => unknown += 1,
        }
    }
    let earlier = sources
        .filed_before
        .iter()
        .filter(|issue| !run_rows.iter().any(|row| &row.issue == *issue))
        .count();
    let past =
        |count: usize| -> Vec<String> { sources.lines.iter().skip(count).cloned().collect() };
    let (rest, reason) = if filed + unknown + own_bug == 0 {
        (past(earlier), None)
    } else if sources.successor && filed > 0 {
        (
            past(earlier),
            Some(format!(
                "{step} had an earlier owner in the last run, which filed found rows for it"
            )),
        )
    } else if unknown > 0 {
        (
            past(filed + earlier),
            Some(format!(
                "the found table the last run started with is unknown, so found rows of {step} the epic holds may be its filings"
            )),
        )
    } else if own_bug > 0 {
        (
            past(filed + earlier),
            Some(format!(
                "the last run filed bug rows of {step} against {step} itself, which may be a post-merge red's or filings of its lines"
            )),
        )
    } else {
        (past(filed + earlier), None)
    };
    match reason {
        None => FoundPlan {
            carried,
            to_file: rest,
            unsure: None,
        },
        Some(reason) => FoundPlan {
            carried,
            to_file: Vec::new(),
            unsure: (!rest.is_empty()).then(|| {
                format!(
                    "found lines of {step} not known to be filed ({reason}): {}",
                    rest.join("; ")
                )
            }),
        },
    }
}

/// Where a `disputed` escalation's person step comes from (rule 6): exactly
/// one person step holding the step results.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PersonStep {
    /// The epic already has one: nothing owed.
    InEpic,
    /// Only the run directory's state has one: carry it into the epic.
    Carry,
    /// Neither has one: make it.
    Make,
}

/// Rule 6's person step for a `disputed` escalation, given whether the epic
/// and the run directory's state each hold a person step holding the step.
#[must_use]
pub const fn person_step(in_epic: bool, in_run: bool) -> PersonStep {
    if in_epic {
        PersonStep::InEpic
    } else if in_run {
        PersonStep::Carry
    } else {
        PersonStep::Make
    }
}

/// Whether the epic already shows what version 58's recorder would make of
/// `handback` on `step` (rule 4).
///
/// That is its state move, its fields (counts kept at the higher value, `red_after`
/// added, `review=disputed` for a `disputed` escalation), and its approval
/// row. Found issues and person steps are checked by [`plan_found`] and
/// [`person_step`]; a `question` or `infra` escalation's row by the caller.
#[must_use]
pub fn effects_present(step: &Step, handback: &OwnerHandback, waiting: &[WaitingRow]) -> bool {
    let holds = |kind: WaitingKind| {
        waiting
            .iter()
            .any(|row| row.kind == kind && row.holds.contains(&step.name))
    };
    let landed = matches!(
        step.state,
        StepState::Agreed | StepState::Merged | StepState::Done
    );
    let moved = match handback.verdict {
        Verdict::Agreed => landed,
        Verdict::ReviewRequired => landed && holds(WaitingKind::Approval),
        Verdict::Merged => matches!(step.state, StepState::Merged | StepState::Done),
        Verdict::AlreadyDone => matches!(
            step.state,
            StepState::Merged | StepState::Done | StepState::Dropped
        ),
        Verdict::Escalate | Verdict::More => {
            handback.blocking.is_none()
                || handback.mr.is_empty()
                || !matches!(step.state, StepState::Todo | StepState::Doing)
        }
    };
    let escalated = |kind: &str| {
        handback
            .escalate
            .iter()
            .any(|item| item.split_whitespace().next() == Some(kind))
    };
    moved
        && (handback.mr.is_empty() || step.mr == handback.mr)
        && (handback.head.is_empty() || step.head == handback.head)
        && step.rounds >= handback.rounds
        && step.blocking >= handback.blocking.unwrap_or(0)
        && step.other >= handback.other.unwrap_or(0)
        && step.capped >= handback.capped
        && step.red_after >= handback.red_after
        && (!escalated("disputed") || step.review == Review::Disputed)
}

/// How the state block's migration line begins.
pub const MIGRATED_PREFIX: &str = "Migrated from protocol 1 at ";

/// The state block's line naming the migrated steps (rule 10).
#[must_use]
pub fn migrated_line(utc: &str, steps: &[String]) -> String {
    let steps = if steps.is_empty() {
        "-".to_owned()
    } else {
        steps.join(" ")
    };
    format!("{MIGRATED_PREFIX}{utc}: {steps}")
}

/// The migration line of a `state` block's content, read before its first
/// table.
#[must_use]
pub fn read_migrated_line(content: &str) -> Option<String> {
    content
        .lines()
        .map(str::trim)
        .take_while(|line| !line.starts_with("```"))
        .find(|line| line.starts_with(MIGRATED_PREFIX))
        .map(str::to_owned)
}

/// The steps a migration line names; none for `-` or no line.
#[must_use]
pub fn migrated_steps(line: Option<&str>) -> Vec<String> {
    line.and_then(|line| line.strip_prefix(MIGRATED_PREFIX))
        .and_then(|rest| rest.split_once(": "))
        .map_or_else(Vec::new, |(_, steps)| {
            steps
                .split_whitespace()
                .filter(|step| *step != "-")
                .map(str::to_owned)
                .collect()
        })
}

/// One line of `migration.md`, also printed by `migrate` (rule 12).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Line {
    Recorded {
        step: String,
        verdict: String,
    },
    RecordedAlready {
        step: String,
    },
    Filed {
        step: String,
        issue: String,
    },
    Carried {
        step: String,
        issue: String,
    },
    Head {
        step: String,
        pr: String,
        short: String,
        full: String,
    },
    Held {
        step: String,
        question: String,
        why: String,
    },
    Review {
        step: String,
    },
    Kept {
        step: String,
        why: String,
    },
    /// An agreed skill step given its PRs' states on the forge (rule 11):
    /// written as a `kept` line, and counted as a changed step.
    Skill {
        step: String,
        states: Vec<String>,
    },
    /// A skill step that took no PR states, its commit heads cleared
    /// (rule 11): written as a `kept` line, and counted as a changed step.
    SkillHeads {
        step: String,
    },
    /// A line kept as it is: a hand-back's `replay` line, an anomaly, or
    /// why no hand-back was read.
    Note(String),
}

impl Line {
    /// The line as written.
    #[must_use]
    pub fn render(&self) -> String {
        match self {
            Self::Recorded { step, verdict } => format!("recorded {step} {verdict}"),
            Self::RecordedAlready { step } => format!("recorded-already {step}"),
            Self::Filed { step, issue } => format!("filed {step} {issue}"),
            Self::Carried { step, issue } => format!("carried {step} {issue}"),
            Self::Head {
                step,
                pr,
                short,
                full,
            } => format!("head {step} {pr} {short} {full}"),
            Self::Held {
                step,
                question,
                why,
            } => format!("held {step} {question} {why}"),
            Self::Review { step } => {
                format!("review {step}: agreed under protocol 1, no panel evidence")
            }
            Self::Kept { step, why } => format!("kept {step} {why}"),
            Self::Skill { step, states } => {
                format!("kept {step} skill: its PRs are {}", states.join(","))
            }
            Self::SkillHeads { step } => format!("kept {step} skill: commit heads cleared"),
            Self::Note(text) => text.clone(),
        }
    }
}

/// `loop-start`'s tab-separated summary line (rule 12): the path of
/// `migration.md`, then hand-backs recorded, steps changed and steps held.
#[must_use]
pub fn summary(file: &str, lines: &[Line]) -> String {
    let recorded = lines
        .iter()
        .filter(|line| matches!(line, Line::Recorded { .. }))
        .count();
    let mut changed: Vec<&str> = lines
        .iter()
        .filter_map(|line| match line {
            Line::Head { step, .. }
            | Line::Review { step }
            | Line::Skill { step, .. }
            | Line::SkillHeads { step } => Some(step.as_str()),
            _ => None,
        })
        .collect();
    changed.sort_unstable();
    changed.dedup();
    let mut held: Vec<&str> = lines
        .iter()
        .filter_map(|line| match line {
            Line::Held { step, .. } => Some(step.as_str()),
            _ => None,
        })
        .collect();
    held.sort_unstable();
    held.dedup();
    format!(
        "migration\t{file}\t{recorded}\t{}\t{}",
        changed.len(),
        held.len()
    )
}

#[cfg(test)]
mod tests;
