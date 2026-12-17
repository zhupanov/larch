//! A round's compiled list (#9187), checked against the tally of `settle`.
//!
//! At `due compile` the owner writes `findings-<n>.md`: a `heads:` line,
//! then every item settled `fix`, by its triage number, with its settled
//! severity, the settled fix's exact text and how it settled. [`check`]
//! runs the tally itself and refuses a list that differs from it, so the
//! list is exactly what the panel decided. On success it gives the round's
//! records for the step's log.

use crate::implement_epic::{
    settle::{ItemOutcome, Round, Section, Tallied, sections, tally},
    timeline::{Disposition, FindingsItem, FindingsNote, PanelNote},
};
use std::collections::{BTreeMap, BTreeSet};

/// A compiled list that matches the tally.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Compiled {
    pub blocking: usize,
    pub not_blocking: usize,
    /// A panel round's list: its items are raised by the last check.
    pub panel: bool,
    /// The round's records, the texts of `note` lines, in order.
    pub notes: Vec<String>,
}

/// What a compiled list leads to (rule 7).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Next {
    /// Nothing blocking and the pipeline green on the heads the review
    /// read: the small-findings round, then agreement.
    Agreement,
    /// A panel round's list with an item kept: each kept item gets its one
    /// last fix before agreement, whatever its severity.
    LastFix,
    /// Something blocking: a fix round on this list.
    FixRound,
    /// Nothing blocking, but the pipeline is not green on those heads: the
    /// step is not agreed until it is.
    Pipeline,
}

/// Rule 7: where a checked compiled list leads, given whether the pipeline
/// is green on the heads the review read.
#[must_use]
pub const fn next(compiled: &Compiled, green: bool) -> Next {
    if compiled.panel && compiled.blocking + compiled.not_blocking > 0 {
        Next::LastFix
    } else if compiled.blocking > 0 {
        Next::FixRound
    } else if green {
        Next::Agreement
    } else {
        Next::Pipeline
    }
}

/// `settle`'s `how` as a compiled list writes it after `settled:`.
fn settled_text(how: &str) -> String {
    how.strip_prefix("agreed ").map_or_else(
        || how.to_owned(),
        |round| format!("agreed in round {round}"),
    )
}

/// `## <m>. <blocking | not blocking>: <one line>`: its number, and its
/// severity when it is one of the two.
fn heading(line: &str) -> Option<(u32, Option<bool>)> {
    let (m, rest) = line.strip_prefix("## ")?.split_once(". ")?;
    let m = crate::fluff_analysis::parse_ascii_digits(m)?;
    let blocking = if rest.starts_with("blocking:") {
        Some(true)
    } else if rest.starts_with("not blocking:") {
        Some(false)
    } else {
        None
    };
    Some((m, blocking))
}

/// The settled fix of an item settled `fix`.
struct Settled<'a> {
    id: &'a str,
    text: Option<&'a str>,
    blocking: bool,
    how: &'a str,
}

fn settled_fix(item: &Tallied) -> Option<Settled<'_>> {
    match &item.outcome {
        ItemOutcome::Fix {
            id,
            text,
            blocking,
            how,
        } => Some(Settled {
            id,
            text: text.as_deref(),
            blocking: *blocking,
            how,
        }),
        ItemOutcome::Drop { .. } | ItemOutcome::Open => None,
    }
}

/// Check one finding's lines against its settled fix.
fn check_finding(m: u32, lines: &[&str], fix: &Settled<'_>, faults: &mut Vec<String>) {
    let fixes: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| line.starts_with("Fix ") || line.starts_with("Fix:"))
        .collect();
    match fixes.as_slice() {
        [] => faults.push(format!("finding {m} has no `Fix {}:` line", fix.id)),
        [line] => match line
            .strip_prefix("Fix ")
            .and_then(|rest| rest.split_once(':'))
        {
            None => faults.push(format!(
                "finding {m}'s `{line}` is an unnumbered `Fix:` line: want `Fix {}: <its text>`",
                fix.id
            )),
            Some((id, _)) if id.trim() != fix.id => faults.push(format!(
                "finding {m}'s Fix is `{}`, but it settled with fix {}",
                id.trim(),
                fix.id
            )),
            Some((_, text)) => {
                if let Some(settled) = fix.text
                    && text.trim() != settled
                {
                    faults.push(format!(
                        "finding {m}'s Fix {} text differs from the settled fix's text `{settled}`",
                        fix.id
                    ));
                }
            }
        },
        _ => faults.push(format!("finding {m} has {} Fix lines", fixes.len())),
    }
    if fix.text.is_none() {
        faults.push(format!(
            "item {m}'s settled fix {} has no text in the triage or the votes",
            fix.id
        ));
    }
    let want = settled_text(fix.how);
    let settled: Vec<&str> = lines
        .iter()
        .filter_map(|line| line.strip_prefix("settled:"))
        .collect();
    match settled.as_slice() {
        [] => faults.push(format!(
            "finding {m} has no `settled:` line: want `settled: {want}`"
        )),
        [how] if how.trim() != want => faults.push(format!(
            "finding {m} is `settled: {}`, but settle says `{want}`",
            how.trim()
        )),
        [_] => {}
        _ => faults.push(format!("finding {m} has two `settled:` lines")),
    }
}

/// Check one heading of the list and the lines under it, noting its number
/// in `seen`.
fn check_heading(
    section: &Section<'_>,
    items: &BTreeMap<u32, &Tallied>,
    seen: &mut BTreeSet<u32>,
    faults: &mut Vec<String>,
) {
    let Some((m, blocking)) = heading(section.heading) else {
        faults.push(format!(
            "`{}` is no finding heading: want `## <m>. blocking|not blocking: <one line>`",
            section.heading
        ));
        return;
    };
    if !seen.insert(m) {
        faults.push(format!("finding {m} has two headings"));
        return;
    }
    let Some(item) = items.get(&m) else {
        faults.push(format!("heading {m} is no item of the triage"));
        return;
    };
    let Some(fix) = settled_fix(item) else {
        let what = if item.outcome == ItemOutcome::Open {
            "an open item"
        } else {
            "a dropped item"
        };
        faults.push(format!("heading {m} is {what}"));
        return;
    };
    match blocking {
        None => faults.push(format!(
            "finding {m}'s heading is neither `blocking:` nor `not blocking:`"
        )),
        Some(blocking) if blocking != fix.blocking => faults.push(format!(
            "finding {m}'s heading is {}, but it settled {}",
            severity(blocking),
            severity(fix.blocking)
        )),
        Some(_) => {}
    }
    check_finding(m, &section.lines, &fix, faults);
}

const fn severity(blocking: bool) -> &'static str {
    if blocking { "blocking" } else { "not blocking" }
}

/// Check round `round`'s compiled list, `findings-<n>.md` among `files`,
/// against the tally of `settle` over the same files. `migrated` is
/// `settle`'s: the step was migrated from protocol 1 (#9141).
///
/// # Errors
/// Every fault found, one per entry.
pub fn check(
    round: u32,
    files: &BTreeMap<String, String>,
    migrated: bool,
) -> Result<Compiled, Vec<String>> {
    let name = format!("findings-{round}.md");
    let mut faults = Vec::new();
    let list = files.get(&name);
    if list.is_none() {
        faults.push(format!("no {name}"));
    }
    let tallied = match tally(round, files, migrated) {
        Ok(tallied) if tallied.due_compile() => Some(tallied),
        Ok(tallied) => {
            faults.push(format!(
                "settle says `{}`, not `due compile`",
                tallied.lines.last().map_or("", String::as_str)
            ));
            None
        }
        Err(refusals) => {
            faults.extend(
                refusals
                    .into_iter()
                    .map(|fault| format!("settle refuses round {round}: {fault}")),
            );
            None
        }
    };
    let (Some(list), Some(tallied)) = (list, tallied) else {
        return Err(faults);
    };
    let items: BTreeMap<u32, &Tallied> = tallied
        .items
        .iter()
        .map(|item| (item.number, item))
        .collect();
    let mut seen = BTreeSet::new();
    for section in sections(list.lines()) {
        check_heading(&section, &items, &mut seen, &mut faults);
    }
    let mut blocking = 0;
    let mut not_blocking = 0;
    for item in &tallied.items {
        let Some(fix) = settled_fix(item) else {
            continue;
        };
        if fix.blocking {
            blocking += 1;
        } else {
            not_blocking += 1;
        }
        if !seen.contains(&item.number) {
            faults.push(format!(
                "item {} settled fix {} has no heading",
                item.number, fix.id
            ));
        }
    }
    if !faults.is_empty() {
        return Err(faults);
    }
    Ok(Compiled {
        blocking,
        not_blocking,
        panel: tallied.panel,
        notes: records(round, &tallied),
    })
}

/// The finding number `i` of an item raised `check-<i>` alone.
fn check_finding_number(item: &Tallied) -> Option<u32> {
    match item.raised.as_slice() {
        [id] => crate::fluff_analysis::parse_ascii_digits(id.strip_prefix("check-")?),
        _ => None,
    }
}

/// The reviewers of an item's `<reviewer>-<i>` ids, each once, in order; a
/// check's ids name no reviewer.
fn reviewers(item: &Tallied) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for id in &item.raised {
        if let Some((reviewer, i)) = id.rsplit_once('-')
            && reviewer != "check"
            && crate::fluff_analysis::parse_ascii_digits::<u32>(i).is_some()
            && !names.iter().any(|name| name == reviewer)
        {
            names.push(reviewer.to_owned());
        }
    }
    names
}

fn disposition(item: &Tallied) -> Option<Disposition> {
    Some(match &item.outcome {
        ItemOutcome::Fix { blocking, how, .. } => Disposition {
            fix: true,
            blocking: Some(*blocking),
            how: how.clone(),
        },
        ItemOutcome::Drop { how } => Disposition {
            fix: false,
            blocking: None,
            how: how.clone(),
        },
        ItemOutcome::Open => return None,
    })
}

/// The round's records, the texts of its `note` lines.
///
/// `findings <n>: …` for its items (dropped ones included), `panel <n>: …`
/// for a panel round's items raised by one check finding alone, or
/// `findings <n>: none <reviewers>` for a clean review.
#[must_use]
pub fn records(round: u32, tallied: &Round) -> Vec<String> {
    if tallied.items.is_empty() {
        return vec![
            FindingsNote::None {
                round,
                reviewers: tallied.reviewers.clone(),
            }
            .to_string(),
        ];
    }
    let mut items = Vec::new();
    let mut panel = Vec::new();
    for item in &tallied.items {
        let Some(disposition) = disposition(item) else {
            continue;
        };
        match check_finding_number(item) {
            Some(finding) => panel.push((finding, disposition)),
            None => items.push(FindingsItem {
                number: item.number,
                reviewers: reviewers(item),
                disposition,
            }),
        }
    }
    let mut notes = Vec::new();
    if !items.is_empty() {
        notes.push(FindingsNote::Items { round, items }.to_string());
    }
    if !panel.is_empty() {
        notes.push(
            PanelNote {
                round,
                items: panel,
            }
            .to_string(),
        );
    }
    notes
}

#[cfg(test)]
mod tests;
