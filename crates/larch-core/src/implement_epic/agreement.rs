//! What an agreement rests on (#9765): a full review of the step's change, and
//! every list of findings the one its panel or its checkers made.
//!
//! [`prove`] reads the step's trusted round files alone. A review round's and
//! a panel round's list is held to `settle`'s tally, a check round's to
//! `checks merge` of its checkers' files, and at least one review must have
//! read the whole change. A generated job or conflict list stands by itself,
//! and never for a review.

use super::checks::{self, Files};
use super::cost::cli::{UsageRow, parse_usage};
use super::handback::compiled;
use super::inputs::{self, Inputs, PANEL};
use super::migrate::version_58_rounds;
use super::panel_pins::Role;
use super::reformat::Verdict;
use super::reviewed::{Step, list_round, reviewer_file};
use super::rounds::{after_of, finding_heading, is_check};
use std::collections::{BTreeMap, BTreeSet};

/// The step directory's record of a scripted reformat's recheck that found
/// other paths changed: the recheck's own `differs <PR> <head> <paths>` line.
pub const RECHECK_FILE: &str = "reformat-recheck.txt";

/// Whether a call of this status answered.
fn answered(status: &str) -> bool {
    matches!(status, "ok" | "kept")
}

fn triage_round(name: &str) -> Option<u32> {
    name.strip_prefix("triage-")?
        .strip_suffix(".md")?
        .parse()
        .ok()
}

/// Whether every finding of a list is a failed job's or a conflict's, as
/// `checks red` and `merge-target` write them.
fn generated(text: &str) -> bool {
    let mut headings = text.lines().filter(|line| line.starts_with("## "));
    let own = |line: &str| finding_heading(line).is_some() && checks::after_form(line);
    headings.clone().next().is_some() && headings.all(own)
}

/// Whether the paths `record` limits its diffs to leave out nothing a review
/// owes: none, or all a verified recheck of the step's one PR found beyond the
/// formatters. Neither a note nor the caller's list shows that.
fn whole(step: &Step<'_>, record: Option<&Inputs>) -> bool {
    let Some(record) = record.filter(|record| !record.paths.is_empty()) else {
        return true;
    };
    match step
        .recheck
        .and_then(|text| Verdict::parse(text.trim_end()))
    {
        Some(Verdict::Differs { pr, paths, .. }) => {
            step.prs == [pr]
                && !paths.is_empty()
                && paths.iter().all(|path| record.paths.contains(path))
        }
        _ => false,
    }
}

/// The reviewers a call of review round `round` answered for, by the usage
/// table and the round's own record.
fn answering<'a>(files: &'a Files, rows: &'a [UsageRow], round: u32) -> BTreeSet<&'a str> {
    let named = round.to_string();
    let ran = rows
        .iter()
        .filter(|row| row.role == Role::Review && row.round == named && answered(&row.status))
        .map(|row| row.reviewer.as_str());
    let recorded = inputs::ended(files, round)
        .filter(|(_, status)| answered(status))
        .map(|(reviewer, _)| reviewer);
    ran.chain(recorded).collect()
}

/// Whether review round `round` holds a successful review; `texts` are its
/// reviewers' files.
///
/// # Errors
/// An answered call whose file is missing, and a file that holds neither a
/// finding nor `result: none`.
fn reviewed(
    files: &Files,
    rows: &[UsageRow],
    round: u32,
    texts: &BTreeMap<&str, &str>,
) -> Result<bool, String> {
    let answers = answering(files, rows, round);
    if let Some(reviewer) = answers.iter().find(|name| !texts.contains_key(*name)) {
        return Err(format!(
            "round {round}'s review by {reviewer} answered, and its findings-{round}-{reviewer}.md is missing: `round-fetch` it"
        ));
    }
    let named = round.to_string();
    let mut any = false;
    for (reviewer, text) in texts {
        let found = text.lines().any(|line| finding_heading(line).is_some());
        if !found && !text.lines().any(|line| line.trim() == "result: none") {
            return Err(format!(
                "findings-{round}-{reviewer}.md holds neither a finding nor `result: none`, so it is no review"
            ));
        }
        let called = rows.iter().any(|row| {
            row.role == Role::Review && row.round == named && row.reviewer.as_str() == *reviewer
        });
        any |= !called || answers.contains(reviewer);
    }
    Ok(any)
}

/// Hold `step`'s agreement to its evidence.
///
/// # Errors
/// Names the round and what is missing: a list that is not the one its triage
/// and votes, or its checkers' answers, make; a list of no known origin; a
/// round limited to some paths; and no full review.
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
    let round_of = |name: &String| {
        list_round(name)
            .or_else(|| reviewer_file(name).map(|(round, _)| round))
            .or_else(|| triage_round(name))
    };
    let rounds: BTreeSet<u32> = names.iter().filter_map(round_of).collect();
    let mut full = false;
    let mut limited = None;
    for round in rounds.into_iter().filter(|round| !old.contains(round)) {
        let list = files.get(&format!("findings-{round}.md"));
        let texts: BTreeMap<&str, &str> = files
            .iter()
            .filter_map(|(name, text)| Some((reviewer_file(name)?, text)))
            .filter(|((of, _), _)| *of == round)
            .map(|((_, reviewer), text)| (reviewer, text.as_str()))
            .collect();
        let record = inputs::of_round(files, round)?;
        let whole = whole(step, record.as_ref());
        let check = files.contains_key(&format!("after-{round}.md"))
            || list.is_some_and(|text| is_check(text) || after_of(text).is_some())
            || texts.values().any(|text| is_check(text));
        if check {
            checks::verify(round, files)?;
        } else if !texts.is_empty() || files.contains_key(&format!("triage-{round}.md")) {
            compiled::check(round, files, step.migrated).map_err(|faults| {
                format!(
                    "round {round}'s findings-{round}.md is not what its triage and votes settle: {}; write it again, check it with `check-worker --kind compiled` and post it with `round-post`",
                    faults.join("; ")
                )
            })?;
            if texts.is_empty() {
                continue;
            }
            let review = reviewed(files, &rows, round, &texts)?
                && record.is_none_or(|record| record.role != PANEL);
            if review && whole {
                full = true;
                limited = None;
                continue;
            }
        } else if list.is_some_and(|text| !generated(text)) {
            return Err(format!(
                "findings-{round}.md is of no review, check, failed job or conflict: round {round} has no triage-{round}.md and no reviewer's file"
            ));
        }
        if !whole {
            limited = Some(round);
        }
    }
    if let Some(round) = limited {
        return Err(format!(
            "round {round} read only the paths of its inputs-{round}.md, and no {RECHECK_FILE} of the step's scripted reformat shows the rest is a formatter's: the change needs a full review, `round-review` and `review-cli` with no --paths"
        ));
    }
    if !full {
        return Err(
            "no full review ran: a check, a vote, a session file or a failed job's round is none. Run one with `round-review`, within the step's 3 review rounds"
                .to_owned(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;
