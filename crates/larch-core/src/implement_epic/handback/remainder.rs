//! What a protocol-2 hand-back's `left` leaves to other steps (#9174).
//!
//! On a `merged`, `review-required` or `agreed` hand-back with a `left`, the
//! rest of the step's issue is linked to the steps that hold it, or a line
//! tells the session agent to add one. The step's note records who holds the
//! rest, and `<step dir>/left.tsv` keeps that record where a later note
//! replaced by the session cannot lose it.

use super::super::table::{StateTable, Step, StepKind, StepState};
use std::fmt::Write as _;

/// A step's record of who holds the rest of its issue: `<text>\t<steps>`.
pub const LEFT_TSV: &str = "left.tsv";

/// Who holds the rest of a step's issue.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Holders {
    /// Steps of the state that hold it.
    Linked(Vec<String>),
    /// No step holds it: the session adds this one.
    Add(String),
}

/// `text` with tabs and line breaks as spaces, as `left.tsv` and the note
/// keep it.
#[must_use]
pub fn flat(text: &str) -> String {
    text.replace(['\t', '\n', '\r'], " ")
}

/// The steps `left.tsv` records for `text`, if it records any.
#[must_use]
pub fn recorded(tsv: &str, text: &str) -> Option<Vec<String>> {
    let text = flat(text);
    tsv.lines().rev().find_map(|line| {
        let (kept, steps) = line.rsplit_once('\t')?;
        (kept == text).then(|| {
            steps
                .split(',')
                .filter(|step| !step.is_empty())
                .map(str::to_owned)
                .collect()
        })
    })
}

/// `left.tsv` with the line of `text` naming `steps`, replacing an earlier
/// line of the same text.
#[must_use]
pub fn keep(tsv: &str, text: &str, steps: &[String]) -> String {
    let text = flat(text);
    let mut out = String::new();
    for line in tsv.lines().filter(|line| {
        line.rsplit_once('\t')
            .is_none_or(|(kept, _)| kept != text.as_str())
    }) {
        let _ = writeln!(out, "{line}");
    }
    let _ = writeln!(out, "{text}\t{}", steps.join(","));
    out
}

/// Whether `step` is an issue step of the state on `issue`.
fn on_issue(step: &Step, issue: &str) -> bool {
    step.kind == StepKind::Issue && step.issue.as_deref() == Some(issue)
}

/// The issue of `name`'s row.
fn issue_of<'a>(table: &'a StateTable, name: &str) -> Result<&'a str, String> {
    table
        .get(name)
        .ok_or_else(|| format!("no step `{name}`"))?
        .issue
        .as_deref()
        .ok_or_else(|| format!("`{name}` has no issue"))
}

/// The split parts a note names: the steps after `parts ` in a `split: …;
/// parts <steps>` or `left: parts <steps>` entry, up to the next `;`.
#[must_use]
pub fn split_parts(note: &str) -> Vec<String> {
    let mut parts = Vec::new();
    for marker in ["; parts ", "left: parts "] {
        for (at, _) in note.match_indices(marker) {
            let rest = &note[at + marker.len()..];
            let list = rest.split(';').next().unwrap_or(rest);
            for part in list.split([',', ' ']).filter(|part| !part.is_empty()) {
                if !parts.iter().any(|kept| kept == part) {
                    parts.push(part.to_owned());
                }
            }
        }
    }
    parts
}

/// The steps that hold the rest of `name`'s issue, in this order: the steps
/// `recorded` for the text that are still issue steps on the issue, in any
/// status; else every other issue step on the issue not `merged`, `done` or
/// `dropped`, in table order; else the split parts the note names that the
/// state has, in any status.
fn holding(
    table: &StateTable,
    name: &str,
    recorded: Option<&[String]>,
) -> Result<Vec<String>, String> {
    let issue = issue_of(table, name)?;
    if let Some(recorded) = recorded {
        let still: Vec<String> = recorded
            .iter()
            .filter(|kept| table.get(kept).is_some_and(|step| on_issue(step, issue)))
            .cloned()
            .collect();
        if !still.is_empty() {
            return Ok(still);
        }
    }
    let open: Vec<String> = table
        .steps
        .iter()
        .filter(|step| step.name != name && on_issue(step, issue))
        .filter(|step| {
            !matches!(
                step.state,
                StepState::Merged | StepState::Done | StepState::Dropped
            )
        })
        .map(|step| step.name.clone())
        .collect();
    if !open.is_empty() {
        return Ok(open);
    }
    let note = table.get(name).map_or("", |step| step.note.as_str());
    Ok(split_parts(note)
        .into_iter()
        .filter(|part| table.get(part).is_some())
        .collect())
}

/// The first of `<step>-rest`, `<step>-rest2`, `<step>-rest3`, … no step
/// of the state has.
#[must_use]
pub fn rest_name(table: &StateTable, step: &str) -> String {
    let mut name = format!("{step}-rest");
    let mut number = 1_usize;
    // Each taken name is a row of the table, so the loop ends.
    while table.get(&name).is_some() {
        number += 1;
        name = format!("{step}-rest{number}");
    }
    name
}

/// Who holds the rest of `name`'s issue after its hand-back's `left`.
///
/// # Errors
/// Names a step the table does not hold, or one with no issue.
pub fn holders(
    table: &StateTable,
    name: &str,
    recorded: Option<&[String]>,
) -> Result<Holders, String> {
    let held = holding(table, name, recorded)?;
    Ok(if held.is_empty() {
        Holders::Add(rest_name(table, name))
    } else {
        Holders::Linked(held)
    })
}

/// The line for the session: `remainder linked <steps>`, or
/// `remainder add <new step> <issue> <step> the rest of <issue> after step
/// <step>: <text>`.
fn line(holders: &Holders, issue: &str, name: &str, text: &str) -> String {
    match holders {
        Holders::Linked(steps) => format!("remainder linked {}", steps.join(",")),
        Holders::Add(new) => format!(
            "remainder add {new} {issue} {name} the rest of {issue} after step {name}: {}",
            flat(text)
        ),
    }
}

/// The step's note with `left: <text>, in step <steps>` after what it held,
/// `; ` between, or `None` when the note holds that entry already. A `|`,
/// which no note may hold, is written as `/`.
#[must_use]
pub fn noted(note: &str, text: &str, steps: &[String]) -> Option<String> {
    let entry = format!("left: {}, in step {}", flat(text), steps.join(",")).replace('|', "/");
    if note.contains(&entry) {
        None
    } else if note.is_empty() || note == "-" {
        Some(entry)
    } else {
        Some(format!("{note}; {entry}"))
    }
}

/// Link `name`'s `left` to the steps that hold the rest, or name the step
/// the session adds, and note it in the step's row once. Gives the session's
/// line and the steps `left.tsv` records for the text.
///
/// # Errors
/// Names a step the table does not hold, or one with no issue.
pub fn link(
    table: &mut StateTable,
    name: &str,
    text: &str,
    recorded: Option<&[String]>,
) -> Result<(String, Vec<String>), String> {
    let issue = issue_of(table, name)?.to_owned();
    let found = holders(table, name, recorded)?;
    let steps = match &found {
        Holders::Linked(steps) => steps.clone(),
        Holders::Add(new) => vec![new.clone()],
    };
    let row = table.get_mut(name)?;
    if let Some(note) = noted(&row.note, text, &steps) {
        row.note = note;
    }
    Ok((line(&found, &issue, name, text), steps))
}

/// [`link`] again for a recording that has chosen `steps` already, whatever
/// the state holds by now: the steps on the issue or its split parts, or the
/// one still to add.
///
/// # Errors
/// Refuses when a chosen step is gone or now on another issue, or as [`link`].
pub fn link_again(
    table: &mut StateTable,
    name: &str,
    text: &str,
    steps: &[String],
) -> Result<String, String> {
    let issue = issue_of(table, name)?.to_owned();
    let proposed = |step: &str| step.starts_with(&format!("{name}-rest"));
    let parts = split_parts(table.get(name).map_or("", |step| step.note.as_str()));
    let found = match steps {
        [new] if table.get(new).is_none() && proposed(new) => Holders::Add(new.clone()),
        _ => {
            if let Some(lost) = steps.iter().find(|kept| {
                !table
                    .get(kept)
                    .is_some_and(|step| on_issue(step, &issue) || parts.contains(kept))
            }) {
                return Err(format!(
                    "the recording left the rest of {issue} to step {lost}, which does not hold it now: undo that change, then run record again"
                ));
            }
            Holders::Linked(steps.to_vec())
        }
    };
    let row = table.get_mut(name)?;
    if let Some(note) = noted(&row.note, text, steps) {
        row.note = note;
    }
    Ok(line(&found, &issue, name, text))
}

/// On a replay: the `remainder add` line again, while nothing holds the rest.
///
/// That is while no issue step on the issue is the recorded target, no other
/// step holds the rest, and no split part does. Gives the line and the step
/// to record, the next free name when another issue's step has taken the
/// recorded one since.
///
/// # Errors
/// Names a step the table does not hold, or one with no issue.
pub fn replay(
    table: &StateTable,
    name: &str,
    text: &str,
    recorded: &[String],
) -> Result<Option<(String, String)>, String> {
    let issue = issue_of(table, name)?;
    if !holding(table, name, Some(recorded))?.is_empty() {
        return Ok(None);
    }
    let new = match recorded {
        [kept] if table.get(kept).is_none() => kept.clone(),
        _ => rest_name(table, name),
    };
    let found = Holders::Add(new.clone());
    Ok(Some((line(&found, issue, name, text), new)))
}

#[cfg(test)]
mod tests;
