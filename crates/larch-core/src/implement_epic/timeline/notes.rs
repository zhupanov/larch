//! A round's records (#9187): the `findings`, `panel` and `checked` notes
//! that carry who raised each finding and how it settled from a step's log
//! to the audit, through the timeline comment.

use super::{Form, join, list, number, step};
use crate::implement_epic::rounds::finding_heading;
use std::{collections::BTreeMap, fmt};

/// A severity as a record writes it: `blocking`, `not-blocking`, or `-` for
/// none.
const fn severity_text(blocking: Option<bool>) -> &'static str {
    match blocking {
        Some(true) => "blocking",
        Some(false) => "not-blocking",
        None => "-",
    }
}

/// `blocking` or `not-blocking`.
fn parse_blocking(text: &str) -> Option<bool> {
    match text {
        "blocking" => Some(true),
        "not-blocking" => Some(false),
        _ => None,
    }
}

/// How an item settled, as `settle` prints it (`accepted`, `agreed <k>`,
/// `majority`, `tie`), read from its record's form (`agreed-1`).
fn parse_how(text: &str) -> Option<String> {
    match text {
        "accepted" | "majority" | "tie" => Some(text.to_owned()),
        _ => {
            let round: u32 = number(text.strip_prefix("agreed-")?)?;
            Some(format!("agreed {round}"))
        }
    }
}

/// How one item settled: fixed at a severity, or dropped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Disposition {
    /// Fixed (`fix`) or dropped (`drop`).
    pub fix: bool,
    /// The settled severity; `None` for a dropped item.
    pub blocking: Option<bool>,
    /// As `settle` prints it: `accepted`, `agreed <k>`, `majority` or `tie`.
    pub how: String,
}

impl fmt::Display for Disposition {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "{} {} {}",
            if self.fix { "fix" } else { "drop" },
            severity_text(self.blocking),
            self.how.replace(' ', "-")
        )
    }
}

impl Disposition {
    /// `<fix|drop> <severity> <how>`, a fix with a severity and a drop with
    /// none.
    fn parse(fix: &str, severity: &str, how: &str) -> Option<Self> {
        let fix = match fix {
            "fix" => true,
            "drop" => false,
            _ => return None,
        };
        let blocking = if severity == "-" {
            None
        } else {
            Some(parse_blocking(severity)?)
        };
        let how = parse_how(how)?;
        (fix == blocking.is_some() && (fix || how != "accepted")).then_some(Self {
            fix,
            blocking,
            how,
        })
    }
}

/// One item of a `findings` note.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FindingsItem {
    /// The item's triage number.
    pub number: u32,
    /// The reviewers of its `raised:` ids; none is written `-`.
    pub reviewers: Vec<String>,
    pub disposition: Disposition,
}

/// `findings <n>: <item> <reviewers> <fix|drop> <severity> <how>[; …]`, or
/// for a clean review `findings <n>: none <reviewers>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FindingsNote {
    Items {
        round: u32,
        items: Vec<FindingsItem>,
    },
    None {
        round: u32,
        reviewers: Vec<String>,
    },
}

impl fmt::Display for FindingsNote {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None { round, reviewers } => {
                write!(out, "findings {round}: none {}", join(reviewers))
            }
            Self::Items { round, items } => {
                let entries: Vec<String> = items
                    .iter()
                    .map(|item| {
                        format!(
                            "{} {} {}",
                            item.number,
                            join(&item.reviewers),
                            item.disposition
                        )
                    })
                    .collect();
                write!(out, "findings {round}: {}", entries.join("; "))
            }
        }
    }
}

/// `<head> <n>: <entries>`: the round and the entries' text.
fn round_and_entries<'a>(text: &'a str, head: &str) -> Option<(u32, &'a str)> {
    let (round, entries) = text.strip_prefix(head)?.split_once(": ")?;
    Some((number(round)?, entries))
}

/// `<reviewers>`: a comma-separated list, or `-` for none.
fn reviewers(text: &str) -> Option<Vec<String>> {
    if text == "-" {
        Some(Vec::new())
    } else {
        list(text, step)
    }
}

impl Form for FindingsNote {
    const FORM: &'static str = "findings <n>: <item> <reviewers> <fix|drop> <severity> <how>[; …] or findings <n>: none <reviewers>";

    fn parse(text: &str) -> Option<Self> {
        let (round, entries) = round_and_entries(text, "findings ")?;
        if let Some(names) = entries.strip_prefix("none ") {
            return Some(Self::None {
                round,
                reviewers: list(names, step)?,
            });
        }
        let items = entries
            .split("; ")
            .map(
                |entry| match entry.split(' ').collect::<Vec<_>>().as_slice() {
                    [item, names, fix, severity, how] => Some(FindingsItem {
                        number: number(item)?,
                        reviewers: reviewers(names)?,
                        disposition: Disposition::parse(fix, severity, how)?,
                    }),
                    _ => None,
                },
            )
            .collect::<Option<Vec<_>>>()?;
        Some(Self::Items { round, items })
    }
}

/// `panel <n>: <i> <fix|drop> <severity> <how>[; …]`: a panel round's items
/// raised by one check's finding alone, numbered by that finding.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PanelNote {
    pub round: u32,
    /// The check's finding number and how its item settled.
    pub items: Vec<(u32, Disposition)>,
}

impl fmt::Display for PanelNote {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entries: Vec<String> = self
            .items
            .iter()
            .map(|(finding, disposition)| format!("{finding} {disposition}"))
            .collect();
        write!(out, "panel {}: {}", self.round, entries.join("; "))
    }
}

impl Form for PanelNote {
    const FORM: &'static str = "panel <n>: <i> <fix|drop> <severity> <how>[; …]";

    fn parse(text: &str) -> Option<Self> {
        let (round, entries) = round_and_entries(text, "panel ")?;
        let items = entries
            .split("; ")
            .map(
                |entry| match entry.split(' ').collect::<Vec<_>>().as_slice() {
                    [finding, fix, severity, how] => {
                        Some((number(finding)?, Disposition::parse(fix, severity, how)?))
                    }
                    _ => None,
                },
            )
            .collect::<Option<Vec<_>>>()?;
        Some(Self { round, items })
    }
}

/// Where a check round leaves a finding it checked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckState {
    Settled,
    Later,
    Open,
}

impl CheckState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Settled => "settled",
            Self::Later => "later",
            Self::Open => "open",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [Self::Settled, Self::Later, Self::Open]
            .into_iter()
            .find(|state| state.as_str() == text)
    }
}

/// The words an answer may start with.
const ANSWERS: [&str; 3] = ["fixed", "later", "disputed"];

/// One entry of a `checked` note.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CheckedEntry {
    /// `<k> <answer> <settled|later|open>`: a finding checked, its answer's
    /// word (`None` for none, written `-`), and where the check left it.
    Checked {
        number: u32,
        answer: Option<String>,
        state: CheckState,
    },
    /// `<k> new <reviewer> <severity>`: a finding the check raised.
    New {
        number: u32,
        reviewers: Vec<String>,
        blocking: bool,
    },
}

impl fmt::Display for CheckedEntry {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Checked {
                number,
                answer,
                state,
            } => write!(
                out,
                "{number} {} {}",
                answer.as_deref().unwrap_or("-"),
                state.as_str()
            ),
            Self::New {
                number,
                reviewers,
                blocking,
            } => write!(
                out,
                "{number} new {} {}",
                join(reviewers),
                severity_text(Some(*blocking))
            ),
        }
    }
}

impl CheckedEntry {
    fn parse(text: &str) -> Option<Self> {
        match text.split(' ').collect::<Vec<_>>().as_slice() {
            [k, "new", names, severity] => Some(Self::New {
                number: number(k)?,
                reviewers: list(names, step)?,
                blocking: parse_blocking(severity)?,
            }),
            [k, answer, state] => Some(Self::Checked {
                number: number(k)?,
                answer: match *answer {
                    "-" => None,
                    word if ANSWERS.contains(&word) => Some(word.to_owned()),
                    _ => return None,
                },
                state: CheckState::parse(state)?,
            }),
            _ => None,
        }
    }
}

/// `checked <m>: <k> <answer> <settled|later|open>; …; <k> new <reviewer>
/// <severity>`: check round `m`, one entry per finding checked in number
/// order, then one per new finding in its file's order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckedNote {
    pub round: u32,
    pub entries: Vec<CheckedEntry>,
}

impl fmt::Display for CheckedNote {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entries: Vec<String> = self.entries.iter().map(ToString::to_string).collect();
        write!(out, "checked {}: {}", self.round, entries.join("; "))
    }
}

impl Form for CheckedNote {
    const FORM: &'static str =
        "checked <m>: <k> <answer> <settled|later|open>[; …][; <k> new <reviewer> <severity>]";

    fn parse(text: &str) -> Option<Self> {
        let (round, entries) = round_and_entries(text, "checked ")?;
        let entries = entries
            .split("; ")
            .map(CheckedEntry::parse)
            .collect::<Option<Vec<_>>>()?;
        Some(Self { round, entries })
    }
}

/// `settled:` or `later:`'s list: `none`, or comma-separated numbers.
fn numbers(text: &str) -> Option<Vec<u32>> {
    let text = text.trim();
    if text == "none" {
        return Some(Vec::new());
    }
    text.split(',').map(|item| number(item.trim())).collect()
}

/// Each answer's word in an answers file: `## <k>. fixed in <sha>`,
/// `## <k>. later` or `## <k>. disputed`, text after the word allowed. A
/// number answered twice keeps its first.
fn answer_words(text: &str) -> BTreeMap<u32, String> {
    let mut words = BTreeMap::new();
    for line in text.lines() {
        let Some((k, rest)) = line
            .strip_prefix("## ")
            .and_then(|rest| rest.split_once(". "))
        else {
            continue;
        };
        let word = rest.split([' ', ':']).next().unwrap_or_default().to_owned();
        if let Some(k) = number(k)
            && ANSWERS.contains(&word.as_str())
        {
            words.entry(k).or_insert(word);
        }
    }
    words
}

impl CheckedNote {
    /// The record of check round `round`, from its merged `findings-<m>.md`
    /// and the answers of the round it checks (`None` when there is no
    /// answers file, each answer written `-`).
    ///
    /// The `settled:` and `later:` lines are the merged file's own, before
    /// its first numbered heading; such a line in a finding's text is never
    /// read. A heading ending `(new)` is a new finding, raised by its
    /// `raised by:` line; every other heading is a finding held open.
    ///
    /// # Errors
    /// Refuses a merged file with no `settled:` or `later:` line before its
    /// first heading, a list that is neither `none` nor numbers, a new
    /// finding with no `raised by:` reviewer, and a round with no entry.
    pub fn of(round: u32, merged: &str, answers: Option<&str>) -> Result<Self, String> {
        let mut settled = None;
        let mut later = None;
        let mut state: BTreeMap<u32, CheckState> = BTreeMap::new();
        let mut new: Vec<(u32, bool, Vec<String>)> = Vec::new();
        let mut in_new = false;
        let mut headed = false;
        for line in merged.lines() {
            if let Some((k, blocking)) = finding_heading(line) {
                headed = true;
                in_new = line.trim_end().ends_with("(new)");
                if in_new {
                    new.push((k, blocking, Vec::new()));
                } else {
                    state.insert(k, CheckState::Open);
                }
                continue;
            }
            if !headed {
                for (key, slot) in [("settled:", &mut settled), ("later:", &mut later)] {
                    if slot.is_none()
                        && let Some(rest) = line.strip_prefix(key)
                    {
                        *slot =
                            Some(numbers(rest).ok_or_else(|| {
                                format!("`{line}` is neither `none` nor numbers")
                            })?);
                    }
                }
            } else if in_new
                && let Some(rest) = line.strip_prefix("raised by:")
                && let Some((_, _, raisers)) = new.last_mut()
                && raisers.is_empty()
            {
                *raisers = rest
                    .split(',')
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
        }
        let (Some(settled), Some(later)) = (settled, later) else {
            return Err(format!(
                "findings-{round}.md has no `settled:` and `later:` lines before its first heading"
            ));
        };
        for k in later {
            state.entry(k).or_insert(CheckState::Later);
        }
        for k in settled {
            state.entry(k).or_insert(CheckState::Settled);
        }
        let words = answers.map_or_default(answer_words);
        let mut entries: Vec<CheckedEntry> = state
            .into_iter()
            .map(|(number, state)| CheckedEntry::Checked {
                number,
                answer: words.get(&number).cloned(),
                state,
            })
            .collect();
        for (number, blocking, reviewers) in new {
            if reviewers.is_empty() || !reviewers.iter().all(|name| step(name).is_some()) {
                return Err(format!(
                    "new finding {number} of findings-{round}.md has no `raised by:` reviewer"
                ));
            }
            entries.push(CheckedEntry::New {
                number,
                reviewers,
                blocking,
            });
        }
        if entries.is_empty() {
            return Err(format!("findings-{round}.md checks no finding"));
        }
        Ok(Self { round, entries })
    }
}
