//! Protocol 2's owner reply with no hand-back file (#9174): the reply's
//! form check, and the scan of a step's log for fixers still running.
//!
//! An owner's Agent call can end without `handback.md`: an error, or a
//! hand-back written only in the reply. A reply in the hand-back's form is
//! recorded as the hand-back; any other reply records nothing.

use super::super::{
    brief::Role,
    ops::RunLists,
    table::StateTable,
    timeline::{Form as _, Start},
};
use super::{
    recording::{self, Move},
    v2::{OwnerHandbackV2, parse_owner_v2, prepare},
};
use std::collections::BTreeSet;

/// Check `text`, an owner's reply, by every check of the hand-back's keys
/// and by the state's own checks of its PR and head, changing nothing.
///
/// # Errors
/// Names the first fault.
pub fn check(table: &StateTable, text: &str, step: &str) -> Result<OwnerHandbackV2, String> {
    let prepared = prepare(table, &parse_owner_v2(text, step)?)?;
    recording::make(
        &mut table.clone(),
        &mut RunLists::default(),
        &prepared,
        &Move::Fields,
    )?;
    Ok(prepared)
}

/// The fixers of `step` a log says may still run, in number order: each
/// `start` line naming `<step> fix <n>` with no `handback: fix <n> …` line
/// after it, and no `fixer-<n>.md` (`has_file`).
#[must_use]
pub fn running_fixers(log: &str, step: &str, has_file: impl Fn(u32) -> bool) -> Vec<u32> {
    let mut open = BTreeSet::new();
    for line in log.lines() {
        let Some((phase, text)) = phase_text(line) else {
            continue;
        };
        match phase {
            "start" => {
                let named = text.split(':').next().unwrap_or(text).trim();
                if let Some(start) = Start::parse(named)
                    && start.step == step
                    && start.role == Role::Fixer
                {
                    open.insert(start.number);
                }
            }
            "handback" => {
                if let Some(number) = handback_fix(text) {
                    open.remove(&number);
                }
            }
            _ => {}
        }
    }
    open.into_iter()
        .filter(|number| !has_file(*number))
        .collect()
}

/// A log line's phase and text: `- <time> <phase>: <text>`.
fn phase_text(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix("- ")?;
    let (_, rest) = rest.split_once(' ')?;
    rest.split_once(": ")
}

/// The fixer a `handback` text is of: `fix <n>` then its end, a space or a
/// colon; `fix` alone is fix 1.
fn handback_fix(text: &str) -> Option<u32> {
    let rest = text.strip_prefix("fix")?;
    if rest.is_empty() || rest.starts_with(':') {
        return Some(1);
    }
    let rest = rest.strip_prefix(' ')?;
    let end = rest
        .find(|letter: char| !letter.is_ascii_digit())
        .unwrap_or(rest.len());
    let tail = &rest[end..];
    if end == 0 || !(tail.is_empty() || tail.starts_with([' ', ':'])) {
        return None;
    }
    rest[..end].parse().ok()
}

#[cfg(test)]
mod tests;
