//! `list.md`: the proposal's changes and the reviews' findings, merged into
//! items by the session.
//!
//! ```text
//! ## <m>. <the item, in a line>
//! from: <id>, <id>, …
//! prior: none | <ref>: <the decision it meets, quoted>
//! form a: <the item as it would be taken>
//! form b (<who>, round <k>): <an amended form>
//! ```
//!
//! Merging is where work gets lost, so [`List::faults`] wants every change and
//! every finding in exactly one item. Every other line is ignored.

use super::numbered;
use crate::{implement_epic::panel_pins::Cli, text::balanced_fence_line_indices};
use std::collections::{BTreeMap, BTreeSet};

/// The heading of the proposal whose level-3 sections are its changes.
const CHANGES_HEADING: &str = "## Proposed changes";
/// What a `prior:` line says when no recorded decision meets the item.
const NO_PRIOR: &str = "none";

/// The line of each part of `text`'s HTML comments: a comment is one that
/// starts its line and ends.
fn commented(lines: &[&str], fenced: &BTreeSet<usize>) -> BTreeSet<usize> {
    let mut inside = BTreeSet::new();
    let mut at = 0;
    while at < lines.len() {
        let opens = !fenced.contains(&at) && lines[at].trim_start().starts_with("<!--");
        let end = opens
            .then(|| (at..lines.len()).find(|line| lines[*line].contains("-->")))
            .flatten();
        if let Some(end) = end {
            inside.extend(at..=end);
            at = end;
        }
        at += 1;
    }
    inside
}

/// The id of each change of a proposal, `proposal-<n>`: the `### <n>.`
/// sections under `## Proposed changes`, outside code fences and comments.
///
/// # Errors
/// Refuses a proposal without that heading, which would hide its changes, and
/// two changes of one number, whose ids would be one.
pub fn change_ids(proposal: &str) -> Result<Vec<String>, String> {
    let lines: Vec<&str> = proposal.lines().map(str::trim_end).collect();
    let fenced = balanced_fence_line_indices(&lines);
    let hidden = commented(&lines, &fenced);
    let mut found = false;
    let mut within = false;
    let mut numbers = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        if fenced.contains(&at) || hidden.contains(&at) {
            continue;
        }
        if line.starts_with("# ") || line.starts_with("## ") {
            within = *line == CHANGES_HEADING;
            found |= within;
        } else if within && let Some((number, _)) = numbered(line, "### ") {
            numbers.push(number);
        }
    }
    if !found {
        return Err(format!("has no `{CHANGES_HEADING}` heading"));
    }
    ids("proposal", numbers)
}

/// The id of each finding of a review, `<reviewer>-<i>`: its `## <i>.`
/// headings.
///
/// # Errors
/// Refuses two findings of one number.
pub fn finding_ids(reviewer: Cli, review: &str) -> Result<Vec<String>, String> {
    ids(
        reviewer.as_str(),
        review
            .lines()
            .filter_map(|line| numbered(line, "## "))
            .map(|(number, _)| number),
    )
}

fn ids(source: &str, numbers: impl IntoIterator<Item = u32>) -> Result<Vec<String>, String> {
    let mut seen = BTreeSet::new();
    numbers
        .into_iter()
        .map(|number| {
            if seen.insert(number) {
                Ok(format!("{source}-{number}"))
            } else {
                Err(format!("numbers two sections {number}"))
            }
        })
        .collect()
}

/// One form an item may be taken in.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Form {
    /// What stands where the letter goes.
    letter: String,
    /// The whole line.
    line: String,
}

impl Form {
    /// Read `form <letter>: <text>` or `form <letter> (<who>, round <k>): <text>`.
    fn parse(line: &str) -> Option<Self> {
        let rest = line.strip_prefix("form ")?;
        let end = rest.find([':', ' '])?;
        let (letter, after) = rest.split_at(end);
        (after.starts_with(':') || (after.starts_with(" (") && after.contains("):"))).then(|| {
            Self {
                letter: letter.to_owned(),
                line: line.to_owned(),
            }
        })
    }

    /// Whether it is the item as the session wrote it, with a text.
    fn is_first(&self) -> bool {
        self.line
            .strip_prefix("form a:")
            .is_some_and(|text| !text.trim().is_empty())
    }
}

/// One item of the list.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Item {
    pub number: u32,
    pub text: String,
    /// What each `from:` line holds.
    from: Vec<String>,
    /// What each `prior:` line holds.
    prior: Vec<String>,
    forms: Vec<Form>,
}

impl Item {
    /// Its heading, its `prior:` line and its forms, as a thread shows them.
    #[must_use]
    pub fn thread_lines(&self) -> Vec<String> {
        let mut lines = vec![format!("## {}. {}", self.number, self.text)];
        lines.extend(self.prior.iter().map(|prior| format!("prior: {prior}")));
        lines.extend(self.forms.iter().map(|form| form.line.clone()));
        lines
    }

    /// The ids its `from:` lines name, each once.
    fn sources(&self) -> Vec<&str> {
        let mut seen = BTreeSet::new();
        self.from
            .iter()
            .flat_map(|line| line.split(','))
            .map(str::trim)
            .filter(|id| !id.is_empty() && seen.insert(*id))
            .collect()
    }

    /// The faults of its lines alone; `decided` holds the references a
    /// `prior:` may cite.
    fn faults(&self, decided: &BTreeSet<&str>) -> Vec<String> {
        let name = format!("item {}", self.number);
        let mut faults = Vec::new();
        for (key, lines) in [("from:", &self.from), ("prior:", &self.prior)] {
            if lines.len() != 1 {
                faults.push(format!("{name}: {} {key} lines, want one", lines.len()));
            }
        }
        if let [prior] = self.prior.as_slice()
            && prior != NO_PRIOR
        {
            let reference = prior.split([':', ' ']).next().unwrap_or(prior);
            if prior.is_empty() {
                faults.push(format!("{name}: an empty prior: line"));
            } else if !decided.contains(reference) {
                faults.push(format!(
                    "{name}: prior: {reference}, which decisions.md lists no decision of"
                ));
            }
        }
        // With no `form a:`, the forms there are would be out of turn by one.
        let whole = self.forms.iter().any(Form::is_first);
        if !whole {
            faults.push(format!("{name}: no form a: line"));
        }
        let mut letters = ('a'..='z').skip(usize::from(!whole));
        for form in &self.forms {
            let want = letters.next();
            if want.is_none_or(|want| form.letter != want.to_string()) {
                let want = want.map_or_else(|| "none after z".to_owned(), String::from);
                faults.push(format!(
                    "{name}: form {} out of turn: want {want}",
                    form.letter
                ));
            }
        }
        faults
    }
}

/// `list.md`, as it was read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct List {
    pub items: Vec<Item>,
    /// Its level-2 headings that are no item's.
    stray: Vec<String>,
}

impl List {
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut list = Self::default();
        for line in text.lines().map(str::trim_end) {
            if line == "##" || line.starts_with("## ") {
                match numbered(line, "## ") {
                    Some((number, text)) => list.items.push(Item {
                        number,
                        text: text.to_owned(),
                        ..Item::default()
                    }),
                    None => list.stray.push(line.to_owned()),
                }
            } else if let Some(item) = list.items.last_mut() {
                if let Some(from) = line.strip_prefix("from:") {
                    item.from.push(from.trim().to_owned());
                } else if let Some(prior) = line.strip_prefix("prior:") {
                    item.prior.push(prior.trim().to_owned());
                } else {
                    item.forms.extend(Form::parse(line));
                }
            }
        }
        list
    }

    /// Every fault, one a line. `ids` are the changes and findings there are,
    /// and `decided` the audit items `decisions.md` lists as counted.
    #[must_use]
    pub fn faults(&self, ids: &[String], decided: &BTreeSet<&str>) -> Vec<String> {
        let mut faults: Vec<String> = self
            .stray
            .iter()
            .map(|line| format!("a heading that is no item: {line}"))
            .collect();
        if self.items.is_empty() {
            faults.push("no item: each is a heading ## <m>. <the item>".to_owned());
            return faults;
        }
        let mut owners: BTreeMap<&str, u32> = BTreeMap::new();
        for (item, want) in self.items.iter().zip(1_u32..) {
            let number = item.number;
            if number != want {
                faults.push(format!(
                    "item {number} is numbered out of turn: want {want}"
                ));
            }
            faults.extend(item.faults(decided));
            let sources = item.sources();
            if sources.is_empty() && !item.from.is_empty() {
                faults.push(format!("item {number}: from: names nothing"));
            }
            for id in sources {
                if !ids.iter().any(|known| known == id) {
                    faults.push(format!(
                        "item {number}: from: {id}, which is no change of the proposal and no finding of a review"
                    ));
                } else if let Some(other) = owners.insert(id, number) {
                    faults.push(format!("{id} is in item {other} and item {number}"));
                }
            }
        }
        faults.extend(
            ids.iter()
                .filter(|id| !owners.contains_key(id.as_str()))
                .map(|id| format!("{id} is in no item's from: line")),
        );
        faults
    }
}
