//! Caps and the end path under protocol 2 (#9189).
//!
//! A finding gets at most [`FINDING_CAP`] check rounds and a step at most
//! [`REVIEW_CAP`] review rounds. Past them a blocking finding goes once to
//! the panel, and a kept finding whose last fix is still short is decided
//! by the step's owner alone, on record: [`decide`] writes that decision
//! into `decided-<q>.md`. Everything here reads only the step directory's
//! files it is given, by name.

use super::{
    answers,
    checks::Files,
    finding_origin::{self, Origins},
    inputs, reviewed, rounds,
};
use crate::is_public_comment_of;
use std::{collections::BTreeMap, fmt::Write as _};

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

/// The check rounds before `before` that a finding of `origins` was open in.
///
/// Each review round `m` whose `findings-<m>.md` is a check's and holds the
/// finding open, under whatever number. A new finding starts at none, and a
/// red pipeline's round, a conflict's and the check after agreement are no
/// review rounds.
#[must_use]
pub fn check_rounds(files: &Files, origins: &Origins, before: u32) -> Vec<u32> {
    review_rounds(files)
        .into_iter()
        .filter(|m| *m < before && finding_origin::held_open(files, *m, origins))
        .collect()
}

/// The panel rounds before `before` that a finding of `origins` went to, each
/// with the number of the item that raised it.
#[must_use]
pub fn panel_rounds(files: &Files, origins: &Origins, before: u32) -> Vec<(u32, u32)> {
    let mut rounds: Vec<(u32, u32)> = files
        .keys()
        .filter_map(|name| {
            let p: u32 = name
                .strip_prefix("triage-")?
                .strip_suffix(".md")?
                .parse()
                .ok()?;
            (p < before && is_panel(files, p)).then_some(p)
        })
        .flat_map(|p| {
            finding_origin::panel_items(files, p)
                .into_iter()
                .filter(|(_, of)| of.as_ref().is_some_and(|of| !of.is_disjoint(origins)))
                .map(move |(m, _)| (p, m))
        })
        .collect();
    rounds.sort_unstable();
    rounds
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
    let last = finding_origin::last_check(files, round);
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
            // A finding whose origin is lost is at least the last check's own.
            let origins = last
                .and_then(|last| {
                    finding_origin::of(files, last, i).or_else(|| Some(Origins::from([(last, i)])))
                })
                .unwrap_or_default();
            let had = check_rounds(files, &origins, round).len();
            if !capped && had < FINDING_CAP {
                faults.push(format!(
                    "item {m} raises `{id}`, open in {had} check rounds of {FINDING_CAP} while the step has a review round left: it gets another fix, not the panel"
                ));
            }
            if let Some((p, _)) = panel_rounds(files, &origins, round).first() {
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
    /// Whether the file held the decision already, its words the same in their
    /// public form.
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

/// The last fix a decision alone rests on, as the step's files give it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LastFix {
    /// The round whose `answers-<round>.md` answers the finding `fixed`.
    pub round: u32,
    /// The sha of that answer.
    pub sha: String,
    /// The heads the finding was kept at: the fix is none of their commits.
    pub before: Vec<String>,
    /// The heads of the check that holds the fix short, where one was due.
    pub checked: Option<Vec<String>>,
}

/// The fix `answers-<round>.md` gives finding `number`, for the heads the
/// finding stood at and those of the check that read the fix.
fn fix_of(
    files: &Files,
    (round, number): (u32, u32),
    before: Option<Vec<String>>,
    checked: Option<Vec<String>>,
) -> Result<LastFix, String> {
    let name = format!("answers-{round}.md");
    let sha = files
        .get(&name)
        .and_then(|text| {
            let line = text.lines().filter_map(answers::numbered);
            let mut given = line.filter(|(n, _)| *n == number);
            let (_, first) = given.next()?;
            given.next().is_none().then_some(first)?.strip_prefix("fixed in ")
        })
        .map(reviewed::first_word)
        .filter(|sha| reviewed::names_commit(sha))
        .ok_or_else(|| {
            format!(
                "{name} does not answer finding {number} once, `fixed in <sha>`: a finding is decided alone only once its last fix is made; if it can't be made, escalate"
            )
        })?;
    let before = before.ok_or_else(|| {
        format!("round {round}'s files give no heads finding {number} was kept at, so its last fix can't be told from what was there")
    })?;
    Ok(LastFix {
        round,
        sha: sha.to_ascii_lowercase(),
        before,
        checked,
    })
}

/// Rule 7: the last fix that lets finding `number` be decided alone at round
/// `round`.
///
/// `round` is a panel round that kept the finding, with no review round left
/// for a check of its fix; or a check round after such a panel that holds the
/// finding open; or the check after agreement ([`is_after`]) whose
/// `findings-<round>.md` holds the finding blocking, open or new: its last fix
/// has no check (#9190). A red pipeline's round, a conflict's and any other
/// list are refused. Findings are followed by their origins, never by their
/// numbers. `migrated` counts a step's version-58 rounds toward its cap.
///
/// # Errors
/// A findings file missing or without the finding; a check after agreement's
/// finding that does not block; outside it, a finding no panel kept, a round
/// of another kind, or a check still due; and a last fix not answered
/// `fixed in <sha>`, or whose files give no heads.
pub fn last_fix(files: &Files, round: u32, number: u32, migrated: bool) -> Result<LastFix, String> {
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
        return fix_of(files, (round, number), reviewed::heads_line(text), None);
    }
    let origins = finding_origin::of(files, round, number).ok_or_else(|| {
        format!("the step's files do not tell which finding {number} of {findings} is: its round is recorded by none")
    })?;
    let kept: Vec<(u32, u32)> = panel_rounds(files, &origins, round.saturating_add(1))
        .into_iter()
        .filter(|(p, m)| {
            files
                .get(&format!("findings-{p}.md"))
                .is_some_and(|list| holds(list, *m))
        })
        .collect();
    let Some(&(panel, item)) = kept.last() else {
        return Err(format!(
            "finding {number} was kept by no panel round up to round {round}: only a panel's kept finding is decided alone"
        ));
    };
    // Only a check after the panel carries the finding past it.
    let its_check = panel < round;
    // The rounds before the panel tell whether its fix was due a check: a
    // later one that used the step's last round takes none away.
    let ran = cap_rounds(files, migrated);
    if panel == round && ran.iter().filter(|ran| **ran < panel).count() < REVIEW_CAP {
        return Err(format!(
            "the step had a review round left, so finding {number}'s last fix was due a check: decide it in the round of the check that holds the fix short"
        ));
    }
    let heads = |name: String| files.get(&name).and_then(|text| reviewed::heads_line(text));
    // What the panel read is where the finding was kept; its triage may be older.
    let before = inputs::of_round(files, panel)?
        .map(|record| record.heads())
        .or_else(|| heads(format!("triage-{panel}.md")))
        .or_else(|| {
            finding_origin::last_check(files, panel)
                .and_then(|check| heads(format!("findings-{check}.md")))
        });
    let checked = if its_check {
        Some(reviewed::heads_line(text).ok_or_else(|| {
            format!("{findings} gives no heads its check read, so it does not show that it read the last fix")
        })?)
    } else {
        None
    };
    fix_of(files, (panel, item), before, checked)
}

/// Whether `decided-<round>.md` decides finding `number` for `why` already:
/// a fetched copy holds the words in their public form (#9784).
#[must_use]
pub fn decided(files: &Files, round: u32, number: u32, why: &str) -> bool {
    let prefix = format!("## {number}. ");
    files
        .get(&format!("decided-{round}.md"))
        .is_some_and(|text| {
            text.lines()
                .filter_map(|line| line.strip_prefix(&prefix))
                .any(|old| is_public_comment_of(old, why.trim()))
        })
}

/// Refuse words [`decide`] can't record, before its last fix is read.
///
/// # Errors
/// An empty or many-line `why`; the finding decided already with other words.
pub fn decidable(files: &Files, round: u32, number: u32, why: &str) -> Result<(), String> {
    let why = why.trim();
    if why.is_empty() || why.chars().any(char::is_control) {
        return Err("--why must be one line of text".to_owned());
    }
    record(files, round, number, why).map(|_| ())
}

/// Finding `number` decided alone at round `round` for `why`.
///
/// It rests on its verified `fix`, the full id and the PR of [`last_fix`]'s commit: a heading
/// `## <number>. <why>` and a line `fix: <id> <PR>` added to
/// `decided-<round>.md`. The same finding and words again change nothing.
///
/// # Errors
/// An empty or many-line `why`; the finding decided already with other words;
/// a new decision with no fix.
pub fn decide(
    files: &Files,
    round: u32,
    number: u32,
    why: &str,
    fix: Option<(&str, &str)>,
) -> Result<Decision, String> {
    let why = why.trim();
    decidable(files, round, number, why)?;
    let mut decision = record(files, round, number, why)?;
    if !decision.kept {
        let (id, pr) = fix.ok_or("a new decision needs its last fix")?;
        let _ = writeln!(decision.text, "fix: {id} {pr}");
    }
    Ok(decision)
}

/// [`decide`]'s heading `## <number>. <why>` added to `decided-<round>.md`,
/// or the file kept when it holds that heading already, in its public form too.
fn record(files: &Files, round: u32, number: u32, why: &str) -> Result<Decision, String> {
    let name = format!("decided-{round}.md");
    let there = files.get(&name).cloned().unwrap_or_default();
    let prefix = format!("## {number}. ");
    if let Some(line) = there.lines().find(|line| line.starts_with(&prefix)) {
        let old = &line[prefix.len()..];
        if is_public_comment_of(old, why) {
            return Ok(Decision {
                text: there,
                kept: true,
            });
        }
        return Err(format!(
            "{name} decides finding {number} already, with other words"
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
