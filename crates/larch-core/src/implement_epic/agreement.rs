//! What an agreement rests on (#9765): a full review of the step's change, and
//! every list of findings the one its panel or its checkers made.
//!
//! [`prove`] reads the step's trusted round files, its usage table and its
//! scripted reformat's rechecks. A review round's and a panel round's list is
//! held to `settle`'s tally, a check round's to `checks merge` of its
//! checkers' files, and at least one review must have read the whole change of
//! every PR. A generated job or conflict list stands by itself, and never for
//! a review.

use super::calls::Calls;
use super::checks::{self, Files, generated};
use super::cost::cli::{UsageRow, parse_usage};
use super::handback::compiled;
use super::inputs::{self, Inputs, PANEL, REVIEW};
use super::migrate::version_58_rounds;
use super::panel_pins::Role;
use super::reformat::Verdict;
use super::reviewed::{Step, heads_of, list_round, reviewer_file};
use super::rounds::{after_of, finding_heading, is_check, round_of_any};
use std::collections::{BTreeMap, BTreeSet};

/// The step directory's record of a scripted reformat's rechecks that found
/// other paths changed: each one's own `differs <PR> <head> <paths>` line,
/// which the recheck alone writes.
pub const RECHECK_FILE: &str = "reformat-recheck.txt";

fn triage_round(name: &str) -> Option<u32> {
    name.strip_prefix("triage-")?
        .strip_suffix(".md")?
        .parse()
        .ok()
}

/// Whether the paths `record` limits its diffs to leave out nothing a review
/// owes: none, or all a recheck found beyond the formatters of the step's one
/// PR at the head the round read. Neither a note nor the caller's list shows
/// that, and nothing shows it of another head.
fn whole(step: &Step<'_>, record: Option<&Inputs>) -> bool {
    let Some(record) = record.filter(|record| !record.paths.is_empty()) else {
        return true;
    };
    let ([pr], [read]) = (step.prs, &record.prs[..]) else {
        return false;
    };
    let mut rechecks = step
        .recheck
        .unwrap_or("")
        .lines()
        .filter_map(Verdict::parse);
    rechecks.any(|recheck| match recheck {
        Verdict::Differs {
            pr: of,
            head,
            paths,
        } => {
            of == *pr
                && read.reference == *pr
                && head.eq_ignore_ascii_case(&read.head)
                && !paths.is_empty()
                && paths.iter().all(|path| record.paths.contains(path))
        }
        _ => false,
    })
}

/// What made a round's list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Review,
    Check,
    Panel,
    /// Nothing but the list itself.
    List,
}

/// A round of the step: its files, its record and its recorded calls.
struct Round<'a> {
    number: u32,
    files: &'a Files,
    list: Option<&'a String>,
    /// Its reviewers' files.
    texts: BTreeMap<&'a str, &'a str>,
    record: Option<Inputs>,
    calls: Calls<'a>,
}

impl<'a> Round<'a> {
    fn read(files: &'a Files, rows: &'a [UsageRow], number: u32) -> Result<Self, String> {
        let texts = files
            .iter()
            .filter_map(|(name, text)| Some((reviewer_file(name)?, text)))
            .filter(|((of, _), _)| *of == number)
            .map(|((_, reviewer), text)| (reviewer, text.as_str()))
            .collect();
        Ok(Self {
            number,
            files,
            list: files.get(&format!("findings-{number}.md")),
            texts,
            record: inputs::of_round(files, number)?,
            calls: Calls::ended(files, number).with_reviews(rows, number),
        })
    }

    /// What the round is: by its record's role, else by its files.
    ///
    /// # Errors
    /// A record of no known role, and files that contradict it.
    fn kind(&self) -> Result<Kind, String> {
        let number = self.number;
        let mark = self.files.get(&format!("after-{number}.md"));
        let marked = mark.is_some();
        let mark = mark.and_then(|text| after_of(text));
        let triaged = self.files.contains_key(&format!("triage-{number}.md"));
        let listed = self.list.and_then(|text| after_of(text));
        let list_checks = listed.is_some() || self.list.is_some_and(|text| is_check(text));
        let checks = marked || list_checks || self.texts.values().any(|text| is_check(text));
        let Some(record) = &self.record else {
            return Ok(if checks {
                Kind::Check
            } else if !self.texts.is_empty() || !self.calls.answering().is_empty() {
                Kind::Review
            } else if triaged {
                Kind::Panel
            } else {
                Kind::List
            });
        };
        let (kind, contradicted) = match record.role.as_str() {
            REVIEW => (Kind::Review, checks),
            role @ ("check" | "after") => (
                Kind::Check,
                triaged
                    || (self.list.is_some() && !list_checks)
                    || if role == "check" {
                        marked || listed.is_some()
                    } else {
                        // One that ended exhausted has no list.
                        mark.is_none()
                            || mark != record.source
                            || (self.list.is_some() && listed != mark)
                    }
                    || self.texts.values().any(|text| !is_check(text)),
            ),
            PANEL => (Kind::Panel, checks || !self.texts.is_empty()),
            role => {
                return Err(format!(
                    "inputs-{number}.md's role `{role}` is none of review, check, after, panel"
                ));
            }
        };
        if contradicted {
            return Err(format!(
                "round {number}'s files are not of the `{}` its inputs-{number}.md records",
                record.role
            ));
        }
        Ok(kind)
    }

    /// Whether `reviewer`'s file is a review's: no newer call of it failed.
    fn read_by(&self, reviewer: &str) -> bool {
        self.texts.contains_key(reviewer) && self.calls.answered(reviewer, reviewer) != Some(false)
    }

    /// Why the review round is unfinished, `None` when every reviewer it owes
    /// is accounted for: with a record, each it was given, and Opus once no
    /// codex and no cursor is left, has a review or a failure after its retry.
    ///
    /// # Errors
    /// An answered call whose file is missing.
    fn unfinished(&self) -> Result<Option<String>, String> {
        let number = self.number;
        let answering = self.calls.answering();
        if let Some(reviewer) = answering
            .iter()
            .find(|name| !self.texts.contains_key(*name))
        {
            return Err(format!(
                "round {number}'s review by {reviewer} answered, and its findings-{number}-{reviewer}.md is missing: `round-fetch` it"
            ));
        }
        let Some(record) = &self.record else {
            return Ok(None);
        };
        let parts = inputs::parts(self.files, number).map(|(reviewer, _)| reviewer);
        let given: Vec<&str> = record
            .panel
            .iter()
            .map(String::as_str)
            .chain(parts)
            .collect();
        let missing = |reviewer: &&str| {
            !self.read_by(reviewer) && self.calls.failed(reviewer, reviewer).is_none()
        };
        if let Some(reviewer) = given.iter().copied().find(missing) {
            return Ok(Some(format!(
                "round {number} was given to {reviewer}, and neither its review nor a call that failed after its retry is recorded: `round-fetch`, or call it again with `review-cli`; once a PR has moved, run a full review in a new round"
            )));
        }
        let mut first = given
            .iter()
            .filter(|name| matches!(**name, "codex" | "cursor"))
            .peekable();
        let left = first.peek().is_none() || first.any(|reviewer| self.read_by(reviewer));
        Ok((!left && missing(&"opus")).then(|| {
            format!(
                "round {number} has no codex and no cursor left, and neither opus's review in their place nor its call that failed after its retry is recorded: call opus with `review-cli`"
            )
        }))
    }

    /// Whether the round holds a successful review of every one of `prs`.
    ///
    /// # Errors
    /// A file that holds neither a finding nor `result: none`.
    fn reviewed(&self, prs: &[String]) -> Result<Reviewed, String> {
        let mut found = Reviewed::No;
        for (reviewer, text) in &self.texts {
            let finding = text.lines().any(|line| finding_heading(line).is_some());
            if !finding && !text.lines().any(|line| line.trim() == "result: none") {
                return Err(format!(
                    "findings-{}-{reviewer}.md holds neither a finding nor `result: none`, so it is no review",
                    self.number
                ));
            }
            if !self.read_by(reviewer) {
                continue;
            }
            let all = self.record.as_ref().map_or_else(
                || heads_of(text, prs.len()).is_some(),
                |record| {
                    let read = record.references();
                    prs.iter().all(|pr| read.contains(pr))
                },
            );
            if all {
                found = Reviewed::Every;
            } else if found == Reviewed::No {
                found = Reviewed::Some;
            }
        }
        Ok(found)
    }
}

/// Which of the step's PRs a round's successful reviews read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Reviewed {
    No,
    Some,
    Every,
}

/// The step's rounds with a list, a triage, a reviewer's file or a review call
/// that answered.
fn rounds(files: &Files, rows: &[UsageRow]) -> Result<BTreeSet<u32>, String> {
    let of = |name: &String| {
        list_round(name)
            .or_else(|| reviewer_file(name).map(|(round, _)| round))
            .or_else(|| triage_round(name))
    };
    let mut rounds: BTreeSet<u32> = files.keys().filter_map(of).collect();
    rounds.append(&mut answered_reviews(files, rows)?);
    Ok(rounds)
}

/// The rounds a reviewer's newest review call answered, by the usage rows and
/// the ended-call files.
///
/// # Errors
/// A record that is none of its round's.
pub(super) fn answered_reviews(files: &Files, rows: &[UsageRow]) -> Result<BTreeSet<u32>, String> {
    let mut rounds = BTreeSet::new();
    let called = rows
        .iter()
        .filter(|row| row.role == Role::Review)
        .filter_map(|row| row.round.parse().ok());
    let recorded = files.keys().filter_map(|name| round_of_any(name));
    let called: BTreeSet<u32> = called.chain(recorded).collect();
    for round in called {
        let calls = Calls::ended(files, round).with_reviews(rows, round);
        // An ended call's file is a review's only where the round's record is.
        if !calls.answering().is_empty()
            && inputs::of_round(files, round)?.is_none_or(|record| record.role == REVIEW)
        {
            rounds.insert(round);
        }
    }
    Ok(rounds)
}

/// Hold `step`'s agreement to its evidence.
///
/// # Errors
/// Names the round and what is missing: a list that is not the one its triage
/// and votes, or its checkers' answers, make; a list of no known origin; files
/// that contradict the round's record; a reviewer not accounted for; a round
/// limited to some paths; and no full review.
pub fn prove(step: &Step<'_>) -> Result<(), String> {
    let files = step.files;
    let names: Vec<String> = files.keys().cloned().collect();
    let old = if step.migrated {
        version_58_rounds(&names, |name| files.get(name).cloned())
    } else {
        Vec::new()
    };
    let rows = step.usage.map(|text| parse_usage("cli-usage.tsv", text));
    let rows = rows.transpose()?.unwrap_or_default();
    let mut full = false;
    let mut unfinished = None;
    let mut limited = None;
    let mut partial = None;
    let numbers = rounds(files, &rows)?;
    for number in numbers.into_iter().filter(|round| !old.contains(round)) {
        let round = Round::read(files, &rows, number)?;
        let kind = round.kind()?;
        let why = if kind == Kind::Review {
            round.unfinished()?
        } else {
            None
        };
        let finished = why.is_none();
        unfinished = why.or(unfinished);
        match kind {
            Kind::Check => checks::verify(number, files)?,
            Kind::Review | Kind::Panel => {
                compiled::check(number, files, step.migrated).map_err(|faults| {
                    format!(
                        "round {number}'s findings-{number}.md is not what its triage and votes settle: {}; write it again, check it with `check-worker --kind compiled` and post it with `round-post`",
                        faults.join("; ")
                    )
                })?;
            }
            Kind::List => {
                if round.list.is_some_and(|text| !generated(text)) {
                    return Err(format!(
                        "findings-{number}.md is of no review, check, failed job or conflict: round {number} has no triage-{number}.md and no reviewer's file"
                    ));
                }
            }
        }
        if kind == Kind::Panel {
            continue;
        }
        let whole = whole(step, round.record.as_ref());
        if kind == Kind::Review {
            match round.reviewed(step.prs)? {
                Reviewed::Every if whole && finished => {
                    full = true;
                    // It covers what an earlier round left unread.
                    unfinished = None;
                    limited = None;
                    continue;
                }
                Reviewed::Some => partial = Some(number),
                Reviewed::Every | Reviewed::No => {}
            }
        }
        if !whole {
            limited = Some(number);
        }
    }
    if let Some(why) = unfinished {
        return Err(why);
    }
    if let Some(round) = limited {
        return Err(format!(
            "round {round} read only the paths of its inputs-{round}.md, and no {RECHECK_FILE} of the step's scripted reformat shows that the rest is a formatter's at the head it read: run `reformat-check` at that head, or a full review, `round-review` and `review-cli` with no --paths"
        ));
    }
    if full {
        return Ok(());
    }
    Err(partial.map_or_else(
        || {
            "no full review ran: a check, a vote, a session file or a failed job's round is none. Run one with `round-review`, within the step's 3 review rounds"
                .to_owned()
        },
        |round| {
            format!(
                "no full review ran: round {round}'s did not read every PR of the step. Run one of all of them with `round-review`, within the step's 3 review rounds"
            )
        },
    ))
}
