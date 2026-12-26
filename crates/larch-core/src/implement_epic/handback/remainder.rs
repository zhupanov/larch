//! What a protocol-2 hand-back's `left` leaves to other steps (#9174).
//!
//! On a `merged`, `review-required` or `agreed` hand-back with a `left`, the
//! rest of the step's issue is linked to the steps that hold it, or a line
//! tells the session agent to add one. The step's note records who holds the
//! rest, and `<step dir>/left.tsv` keeps that record where a later note
//! replaced by the session cannot lose it.

use super::super::{
    split::noted_parts,
    table::{StateTable, Step, StepKind, StepState},
};
use serde::{Deserialize, Serialize};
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

/// A step that a recording left the rest of the issue to, and why it holds
/// it: a run again checks the step by this, not by the note, which names it
/// by then.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase", tag = "kind")]
pub enum Chosen {
    /// The step the session is to add on the issue.
    Proposed { step: String },
    /// A step that was on the issue already.
    Sibling { step: String },
    /// A split part, with the issue it was on.
    Part { step: String, issue: Option<String> },
}

impl Chosen {
    /// The step's name.
    #[must_use]
    pub fn step(&self) -> &str {
        match self {
            Self::Proposed { step } | Self::Sibling { step } | Self::Part { step, .. } => step,
        }
    }

    /// Whether the step, in `table`, still holds the rest of `issue`.
    fn holds(&self, table: &StateTable, issue: &str) -> bool {
        table.get(self.step()).is_some_and(|row| match self {
            Self::Proposed { .. } | Self::Sibling { .. } => on_issue(row, issue),
            Self::Part { issue, .. } => row.issue == *issue,
        })
    }
}

/// The names of the steps `chosen`.
#[must_use]
pub fn names(chosen: &[Chosen]) -> Vec<String> {
    chosen.iter().map(|kept| kept.step().to_owned()).collect()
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

/// The note's entry of a hand-back's `text`, up to its steps. A `|`, which no
/// note may hold, is written as `/`.
fn entry_start(text: &str) -> String {
    format!("left: {}, in step ", flat(text).replace('|', "/"))
}

/// The note up to its first entry [`noted`] wrote: one of a text that `tsv`,
/// the step's `left.tsv`, keeps.
///
/// A step is split before its first hand-back with a `left`, and [`noted`]
/// writes each such text after what the note held, so nothing a hand-back
/// says is read as a split's entry. Any other `left: ` cuts nothing (#9922).
fn before_left<'a>(note: &'a str, tsv: &str) -> &'a str {
    let cut = tsv
        .lines()
        .filter_map(|line| line.rsplit_once('\t'))
        .filter_map(|(text, _)| {
            let entry = entry_start(text);
            if note.starts_with(&entry) {
                Some(0)
            } else {
                note.find(&format!("; {entry}"))
            }
        })
        .min();
    cut.map_or(note, |at| &note[..at])
}

/// The steps that hold the rest of `name`'s issue, in this order: the steps
/// `tsv`, its `left.tsv`, records for `text` that are still issue steps on the
/// issue, in any status; else every other issue step on the issue not
/// `merged`, `done` or `dropped`, in table order; else the split parts the
/// note names that the state has, in any status.
fn holding(table: &StateTable, name: &str, text: &str, tsv: &str) -> Result<Vec<String>, String> {
    let issue = issue_of(table, name)?;
    if let Some(recorded) = recorded(tsv, text) {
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
    Ok(noted_parts(before_left(note, tsv))
        .unwrap_or_default()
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

/// Who holds the rest of `name`'s issue after its hand-back's `left`, `text`,
/// with `tsv` the step's `left.tsv`.
///
/// # Errors
/// Names a step the table does not hold, or one with no issue.
pub fn holders(table: &StateTable, name: &str, text: &str, tsv: &str) -> Result<Holders, String> {
    let held = holding(table, name, text, tsv)?;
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
/// `; ` between, or `None` when the note holds that entry already.
#[must_use]
pub fn noted(note: &str, text: &str, steps: &[String]) -> Option<String> {
    let entry = format!("{}{}", entry_start(text), steps.join(","));
    if note.contains(&entry) {
        None
    } else if note.is_empty() || note == "-" {
        Some(entry)
    } else {
        Some(format!("{note}; {entry}"))
    }
}

/// Link `name`'s `left` to the steps that hold the rest, or name the step
/// the session adds, and note it in the step's row once; `tsv` is the step's
/// `left.tsv`.
///
/// Gives the session's line and the steps chosen, which `left.tsv` records for the text.
///
/// # Errors
/// Names a step the table does not hold, or one with no issue.
pub fn link(
    table: &mut StateTable,
    name: &str,
    text: &str,
    tsv: &str,
) -> Result<(String, Vec<Chosen>), String> {
    let issue = issue_of(table, name)?.to_owned();
    let found = holders(table, name, text, tsv)?;
    let chosen: Vec<Chosen> = match &found {
        Holders::Linked(steps) => steps
            .iter()
            .filter_map(|step| table.get(step))
            .map(|row| {
                let step = row.name.clone();
                if on_issue(row, &issue) {
                    Chosen::Sibling { step }
                } else {
                    let issue = row.issue.clone();
                    Chosen::Part { step, issue }
                }
            })
            .collect(),
        Holders::Add(new) => vec![Chosen::Proposed { step: new.clone() }],
    };
    let row = table.get_mut(name)?;
    if let Some(note) = noted(&row.note, text, &names(&chosen)) {
        row.note = note;
    }
    Ok((line(&found, &issue, name, text), chosen))
}

/// [`link`] again for a recording that has `chosen` its steps already,
/// whatever the state and the step's note hold by now: the steps on the issue
/// or its split parts, or the one still to add.
///
/// # Errors
/// Refuses when a chosen step is gone or now on another issue, or as [`link`].
pub fn link_again(
    table: &mut StateTable,
    name: &str,
    text: &str,
    chosen: &[Chosen],
) -> Result<String, String> {
    let issue = issue_of(table, name)?.to_owned();
    let steps = names(chosen);
    let found = match chosen {
        [Chosen::Proposed { step }] if table.get(step).is_none() => Holders::Add(step.clone()),
        _ => {
            if let Some(lost) = chosen.iter().find(|kept| !kept.holds(table, &issue)) {
                return Err(format!(
                    "the recording left the rest of {issue} to step {}, which does not hold it now: undo that change, then run record again",
                    lost.step()
                ));
            }
            Holders::Linked(steps.clone())
        }
    };
    let row = table.get_mut(name)?;
    if let Some(note) = noted(&row.note, text, &steps) {
        row.note = note;
    }
    Ok(line(&found, &issue, name, text))
}

/// On a replay: the `remainder add` line again, while nothing holds the rest.
/// Nothing when `tsv`, the step's `left.tsv`, records no step for the text.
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
    tsv: &str,
) -> Result<Option<(String, String)>, String> {
    let Some(recorded) = recorded(tsv, text) else {
        return Ok(None);
    };
    let issue = issue_of(table, name)?;
    if !holding(table, name, text, tsv)?.is_empty() {
        return Ok(None);
    }
    let new = match &recorded[..] {
        [kept] if table.get(kept).is_none() => kept.clone(),
        _ => rest_name(table, name),
    };
    let found = Holders::Add(new.clone());
    Ok(Some((line(&found, issue, name, text), new)))
}

#[cfg(test)]
mod tests;
