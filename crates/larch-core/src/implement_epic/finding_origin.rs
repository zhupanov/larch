//! Where a finding first arose (#9766).
//!
//! Every round numbers its findings for itself, so one printed number may
//! name several findings of a step. A finding is told apart by its origins:
//! the round and item that first raised it. [`of`] recovers them from the
//! step's files, a run's from before this rule too; no file holds them.

use super::{caps, checks, checks::Files, inputs, rounds};
use std::collections::{BTreeMap, BTreeSet};

/// The round and the number under which a finding first arose.
pub type Origin = (u32, u32);

/// A finding's origins: one, or several where a panel joined findings.
pub type Origins = BTreeSet<Origin>;

/// Finding `number`'s heading in `findings-<round>.md`.
fn heading(files: &Files, round: u32, number: u32) -> Option<&str> {
    files
        .get(&format!("findings-{round}.md"))?
        .lines()
        .find(|line| rounds::finding_heading(line).is_some_and(|(n, _)| n == number))
}

/// Whether a check's heading is a new finding's.
fn is_new(heading: &str) -> bool {
    heading.trim_end().ends_with("(new)")
}

/// The round a check's open heading says it checked.
fn checked_round(heading: &str) -> Option<u32> {
    let (_, rest) = heading.trim_end().rsplit_once("(open after round ")?;
    rest.strip_suffix(')')?.parse().ok()
}

/// The last check before round `round`: the newest review round below it
/// whose list is a check's.
#[must_use]
pub fn last_check(files: &Files, round: u32) -> Option<u32> {
    caps::review_rounds(files)
        .into_iter()
        .filter(|m| {
            *m < round
                && files
                    .get(&format!("findings-{m}.md"))
                    .is_some_and(|text| rounds::is_check(text))
        })
        .max()
}

/// The rounds whose list the check of round `round` may have checked: the
/// one its record or its mark names, else those its files leave possible, and
/// of these the ones its checkers' files make its list of. `None` where those
/// files make it of no list: nothing else may name a source they rule out.
fn sources(files: &Files, round: u32) -> Option<Vec<u32>> {
    let list = files.get(&format!("findings-{round}.md"));
    let mark = files.get(&format!("after-{round}.md"));
    let named = match inputs::of_round(files, round) {
        Err(_) => return Some(Vec::new()),
        Ok(record) => record.and_then(|record| record.source),
    }
    .or_else(|| mark.or(list).and_then(|text| rounds::after_of(text)));
    if let Some(source) = named {
        return Some(vec![source]);
    }
    let possible = checks::sources(files, round);
    if possible.is_empty() || checks::present(files, round).is_empty() {
        return Some(possible);
    }
    let made: Vec<u32> = possible
        .iter()
        .copied()
        .filter(|source| {
            list.is_some_and(|list| checks::made_of(files, *source, round, list).is_ok())
        })
        .collect();
    (!made.is_empty()).then_some(made)
}

/// The origins of finding `number` of `findings-<round>.md`.
///
/// A check's open finding has those of the finding it checked, and a panel's
/// item those of every finding it raises. A review's item, a check's new
/// finding, and a failed job's or a conflict's arise in the round itself.
/// A check whose source is lost is where its finding is first seen. `None` for
/// no such finding, for an old check that may have checked either of two
/// findings of that number, and for one its checkers' files make of no list.
#[must_use]
pub fn of(files: &Files, round: u32, number: u32) -> Option<Origins> {
    let heading = heading(files, round, number)?;
    let text = &files[&format!("findings-{round}.md")];
    if rounds::is_check(text) || rounds::after_of(text).is_some() {
        if is_new(heading) {
            return Some(Origins::from([(round, number)]));
        }
        let holding: Vec<u32> = sources(files, round)?
            .into_iter()
            .filter(|source| *source < round && self::heading(files, *source, number).is_some())
            .collect();
        let said = checked_round(heading).filter(|said| holding.contains(said));
        let source = match (holding.as_slice(), said) {
            // No list it checked is left: this is where it is first seen.
            ([], _) => return Some(Origins::from([(round, number)])),
            ([source], _) => *source,
            (_, Some(said)) => said,
            _ => return None,
        };
        return of(files, source, number);
    }
    if caps::is_panel(files, round) {
        return panel_items(files, round).remove(&number)?;
    }
    Some(Origins::from([(round, number)]))
}

/// The origins of each item of the panel round `round`'s triage, `None` for
/// an item raising a finding the files do not trace.
#[must_use]
pub fn panel_items(files: &Files, round: u32) -> BTreeMap<u32, Option<Origins>> {
    let check = last_check(files, round);
    let mut items = BTreeMap::new();
    let mut current = None;
    for line in files
        .get(&format!("triage-{round}.md"))
        .into_iter()
        .flat_map(|text| text.lines())
    {
        if line.starts_with("## ") {
            current = checks::numbered(line);
        } else if let Some(m) = current
            && let Some(ids) = line.strip_prefix("raised:")
        {
            items.entry(m).or_insert_with(|| {
                let mut origins = Origins::new();
                for id in ids.split(',').map(str::trim).filter(|id| !id.is_empty()) {
                    match id.strip_prefix("check-") {
                        Some(i) => origins.extend(of(files, check?, i.parse().ok()?)?),
                        None => {
                            origins.insert((round, m));
                        }
                    }
                }
                Some(origins)
            });
        }
    }
    items
}

/// Whether the check of round `round` holds a finding of `origins` open.
#[must_use]
pub fn held_open(files: &Files, round: u32, origins: &Origins) -> bool {
    let Some(text) = files.get(&format!("findings-{round}.md")) else {
        return false;
    };
    rounds::is_check(text)
        && text
            .lines()
            .filter(|line| !is_new(line))
            .filter_map(rounds::finding_heading)
            .any(|(n, _)| of(files, round, n).is_some_and(|open| !open.is_disjoint(origins)))
}

#[cfg(test)]
mod tests;
