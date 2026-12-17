//! Caps and the end path under protocol 2 (#9189).
//!
//! A finding gets at most [`FINDING_CAP`] check rounds and a step at most
//! [`REVIEW_CAP`] review rounds. Past them a blocking finding goes once to
//! the panel, and a kept finding whose last fix is still short is decided
//! by the step's owner alone, on record: [`decide`] writes that decision
//! into `decided-<q>.md`. Everything here reads only the step directory's
//! files it is given, by name.

use super::{checks::Files, rounds};
use std::collections::BTreeMap;

/// The review rounds a step may have, across all its owners.
pub const REVIEW_CAP: usize = 3;

/// The check rounds a finding may have before it takes the end path.
pub const FINDING_CAP: usize = 2;

/// The review rounds that ran, by [`rounds::review_rounds`]'s rule.
pub(super) fn review_rounds(files: &Files) -> Vec<u32> {
    let names: Vec<String> = files.keys().cloned().collect();
    rounds::review_rounds(&names, |name| files.get(name).cloned())
}

/// The review rounds that count toward the step's [`REVIEW_CAP`], by
/// [`rounds::cap_rounds`]'s rule: a migrated step's version-58 rounds too.
pub(super) fn cap_rounds(files: &Files, migrated: bool) -> Vec<u32> {
    let names: Vec<String> = files.keys().cloned().collect();
    rounds::cap_rounds(&names, |name| files.get(name).cloned(), migrated)
}

/// Whether a findings file holds finding `number` under a heading.
fn holds(text: &str, number: u32) -> bool {
    text.lines()
        .any(|line| rounds::finding_heading(line).is_some_and(|(n, _)| n == number))
}

/// Whether a check's findings file holds finding `number` open: under its
/// heading, which is no new finding's (`(new)`).
fn held_open(text: &str, number: u32) -> bool {
    text.lines().any(|line| {
        rounds::finding_heading(line).is_some_and(|(n, _)| n == number)
            && !line.trim_end().ends_with("(new)")
    })
}

/// The check rounds before `before` that finding `number` has been open in.
///
/// Each review round `m` whose `findings-<m>.md` is a check's and holds the
/// finding open. A new finding starts at none, and a red pipeline's round,
/// a conflict's and the check after agreement are no review rounds.
#[must_use]
pub fn check_rounds(files: &Files, number: u32, before: u32) -> Vec<u32> {
    review_rounds(files)
        .into_iter()
        .filter(|m| *m < before)
        .filter(|m| {
            files
                .get(&format!("findings-{m}.md"))
                .is_some_and(|text| rounds::is_check(text) && held_open(text, number))
        })
        .collect()
}

/// The panel rounds before `before` that finding `number` went to: each
/// `triage-<p>.md` with an item `number` raised by `check-<number>` alone.
#[must_use]
pub fn panel_rounds(files: &Files, number: u32, before: u32) -> Vec<u32> {
    let id = format!("check-{number}");
    files
        .iter()
        .filter_map(|(name, text)| {
            let p: u32 = name
                .strip_prefix("triage-")?
                .strip_suffix(".md")?
                .parse()
                .ok()?;
            (p < before && raises_alone(text, number, &id)).then_some(p)
        })
        .collect()
}

/// Whether a triage's item `number` is raised by `id` alone.
fn raises_alone(text: &str, number: u32, id: &str) -> bool {
    let mut current = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            current = rest
                .split_once(". ")
                .and_then(|(m, _)| m.parse::<u32>().ok());
        } else if current == Some(number)
            && let Some(ids) = line.strip_prefix("raised:")
        {
            return ids.trim() == id;
        }
    }
    false
}

/// Rules 5 and 9: the faults of a panel round's items raised by the last
/// check, `check` giving each of its findings and whether it blocks.
///
/// An item may raise `check-<i>` only for a blocking finding `i` that has
/// had its [`FINDING_CAP`] check rounds or is past the step's
/// [`REVIEW_CAP`], and that went to no panel before: a non-blocking finding
/// past a cap is a `found` line, never a panel item, and the panel's word
/// is final. `migrated` says the step was migrated from protocol 1, so its
/// version-58 rounds count toward the cap (#9141).
#[must_use]
pub fn panel_faults(
    round: u32,
    raised: &BTreeMap<u32, Vec<String>>,
    check: &BTreeMap<u32, bool>,
    files: &Files,
    migrated: bool,
) -> Vec<String> {
    let capped = cap_rounds(files, migrated)
        .into_iter()
        .filter(|ran| *ran < round)
        .count()
        >= REVIEW_CAP;
    let mut faults = Vec::new();
    for (m, ids) in raised {
        for id in ids {
            let Some(i) = id
                .strip_prefix("check-")
                .and_then(|i| i.parse::<u32>().ok())
            else {
                continue;
            };
            if check.get(&i) == Some(&false) {
                faults.push(format!(
                    "item {m} raises `{id}`, a finding that does not block: past a cap it is a `found` line, never a panel item"
                ));
                continue;
            }
            let had = check_rounds(files, i, round).len();
            if !capped && had < FINDING_CAP {
                faults.push(format!(
                    "item {m} raises `{id}`, open in {had} check rounds of {FINDING_CAP} while the step has a review round left: it gets another fix, not the panel"
                ));
            }
            if let Some(p) = panel_rounds(files, i, round).first() {
                faults.push(format!(
                    "item {m} raises `{id}`, which went to the panel in round {p}: the panel's word is final"
                ));
            }
        }
    }
    faults
}

/// Whether round `round` is a panel round: its triage is there, and no
/// reviewer's findings of it.
#[must_use]
pub fn is_panel(files: &Files, round: u32) -> bool {
    let prefix = format!("findings-{round}-");
    files.contains_key(&format!("triage-{round}.md"))
        && !files.keys().any(|name| name.starts_with(&prefix))
}

/// Rule 6: a panel's kept finding gets one last fix, answered `fixed`,
/// never `later`. The faults of `later`, the numbers an answers or
/// decisions file answers `later` against round `round`'s list.
#[must_use]
pub fn panel_later_faults(files: &Files, round: u32, later: &[u32], what: &str) -> Vec<String> {
    if !is_panel(files, round) {
        return Vec::new();
    }
    later
        .iter()
        .map(|number| {
            format!(
                "{what} {number} is `later` on a panel's kept finding: its last fix is answered `fixed`"
            )
        })
        .collect()
}

/// What [`decide`] made of `decided-<q>.md`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Decision {
    /// The file's text with the decision in it.
    pub text: String,
    /// Whether the file held the decision already, word for word.
    pub kept: bool,
}

/// Whether round `round` is the check after agreement (#9190): an
/// `after-<round>.md` naming a round, or a `findings-<round>.md` marked
/// `after:`.
#[must_use]
pub fn is_after(files: &Files, round: u32) -> bool {
    [format!("after-{round}.md"), format!("findings-{round}.md")]
        .iter()
        .any(|name| {
            files
                .get(name)
                .and_then(|text| rounds::after_of(text))
                .is_some()
        })
}

/// Rule 7: finding `number` decided alone at round `round` for `why`.
///
/// `round` is a panel round `p` that kept the finding (its triage raises it
/// by `check-<number>` alone and its list holds it), with no check left, or
/// a check round after such a panel whose `findings-<round>.md` holds the
/// finding open (one of its [`check_rounds`]), or the check after agreement
/// ([`is_after`]) whose `findings-<round>.md` holds the finding blocking,
/// open or new: its last fix has no check, so what the owner finds short of
/// it is decided alone (#9190). A red pipeline's round, a conflict's and
/// any other list are refused. The decision is a heading
/// `## <number>. <why>` added to `decided-<round>.md`; the same finding and
/// words again change nothing.
///
/// # Errors
/// An empty or many-line `why`; a findings file missing or without the
/// finding; a check after agreement's finding that does not block; outside
/// the check after agreement, a finding no panel kept, or a round that is
/// neither such a panel's list nor a check after it holding the finding
/// open; the finding decided already with other words.
pub fn decide(files: &Files, round: u32, number: u32, why: &str) -> Result<Decision, String> {
    let why = why.trim();
    if why.is_empty() || why.chars().any(char::is_control) {
        return Err("--why must be one line of text".to_owned());
    }
    let findings = format!("findings-{round}.md");
    let text = files
        .get(&findings)
        .ok_or_else(|| format!("there is no {findings}"))?;
    if !holds(text, number) {
        return Err(format!("{findings} holds no finding {number}"));
    }
    if is_after(files, round) {
        let blocks = text
            .lines()
            .any(|line| rounds::finding_heading(line) == Some((number, true)));
        if !blocks {
            return Err(format!(
                "finding {number} of the check after agreement in round {round} does not block: it is a `found` line, not decided alone"
            ));
        }
        return record(files, round, number, why);
    }
    let kept: Vec<u32> = panel_rounds(files, number, round.saturating_add(1))
        .into_iter()
        .filter(|p| {
            files
                .get(&format!("findings-{p}.md"))
                .is_some_and(|list| holds(list, number))
        })
        .collect();
    if kept.is_empty() {
        return Err(format!(
            "finding {number} was kept by no panel round up to round {round}: only a panel's kept finding is decided alone"
        ));
    }
    let its_panel = kept.contains(&round);
    let its_check = kept.iter().any(|p| *p < round)
        && check_rounds(files, number, round.saturating_add(1)).contains(&round);
    if !its_panel && !its_check {
        return Err(format!(
            "round {round} is neither the list of a panel round that kept finding {number}, nor a check after it holding the finding open, nor the check after agreement: a red pipeline's round, a conflict's and any other list take no decision"
        ));
    }
    record(files, round, number, why)
}

/// [`decide`]'s heading `## <number>. <why>` added to `decided-<round>.md`,
/// or the file kept when it holds that heading already.
fn record(files: &Files, round: u32, number: u32, why: &str) -> Result<Decision, String> {
    let name = format!("decided-{round}.md");
    let there = files.get(&name).cloned().unwrap_or_default();
    let prefix = format!("## {number}. ");
    if let Some(line) = there.lines().find(|line| line.starts_with(&prefix)) {
        let old = &line[prefix.len()..];
        if old == why {
            return Ok(Decision {
                text: there,
                kept: true,
            });
        }
        return Err(format!(
            "{name} decides finding {number} already, for `{old}`"
        ));
    }
    let mut text = there;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&prefix);
    text.push_str(why);
    text.push('\n');
    Ok(Decision { text, kept: false })
}

#[cfg(test)]
mod tests;
