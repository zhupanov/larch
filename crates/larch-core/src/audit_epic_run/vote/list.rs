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

use super::{numbered, voters};
use crate::{
    audit_epic_run::decisions::above_zero, implement_epic::panel_pins::Cli, text::fence_marker,
};
use std::collections::{BTreeMap, BTreeSet};

/// The heading of the proposal whose level-3 sections are its changes.
const CHANGES_HEADING: &str = "## Proposed changes";
/// What a `prior:` line says when no recorded decision meets the item.
const NO_PRIOR: &str = "none";

/// The lines of `lines`' code fences and HTML comments, each with the lines
/// that open and close it. A marker inside either opens nothing. One that
/// never closes hides nothing, and after such a fence no other opens. A
/// comment is one that starts its line.
fn hidden(lines: &[&str]) -> BTreeSet<usize> {
    let mut hidden = BTreeSet::new();
    let mut fences = true;
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at].trim();
        let end = if line.starts_with("<!--") {
            (at..lines.len()).find(|end| lines[*end].contains("-->"))
        } else if let Some((marker, length, _)) = fence_marker(line).filter(|_| fences) {
            let end = (at + 1..lines.len()).find(|end| {
                fence_marker(lines[*end].trim()).is_some_and(|(closing, long, rest)| {
                    closing == marker && long >= length && rest.is_empty()
                })
            });
            fences = end.is_some();
            end
        } else {
            None
        };
        if let Some(end) = end {
            hidden.extend(at..=end);
            at = end;
        }
        at += 1;
    }
    hidden
}

/// The id of each change of a proposal, `proposal-<n>`: the `### <n>.`
/// sections under `## Proposed changes`, outside code fences and comments.
///
/// # Errors
/// Refuses a proposal without that heading, which would hide its changes, and
/// two changes of one number, whose ids would be one.
pub fn change_ids(proposal: &str) -> Result<Vec<String>, String> {
    let lines: Vec<&str> = proposal.lines().map(str::trim_end).collect();
    let hidden = hidden(&lines);
    let mut found = false;
    let mut within = false;
    let mut numbers = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        if hidden.contains(&at) {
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
    /// Read a line that begins `form <letter>`, or `form <word>:`, or
    /// `form <word> (…):`. Whether it is whole is for the check to say.
    fn parse(line: &str) -> Option<Self> {
        let rest = line.strip_prefix("form ")?;
        let (letter, after) = rest.split_at(rest.find([':', ' ', '(']).unwrap_or(rest.len()));
        let lettered = letter.len() == 1 && letter.bytes().all(|byte| byte.is_ascii_lowercase());
        let formed = after.starts_with(':') || (after.starts_with(" (") && after.contains("):"));
        (lettered || formed).then(|| Self {
            letter: letter.to_owned(),
            line: line.to_owned(),
        })
    }

    /// What it takes the item as: what follows `form <letter>:` or
    /// `form <letter> (…):`.
    fn text(&self) -> &str {
        let after = &self.line["form ".len() + self.letter.len()..];
        after
            .strip_prefix(':')
            .or_else(|| after.split_once("):").map(|(_, text)| text))
            .unwrap_or_default()
            .trim()
    }

    /// Whether it is `form <letter> (<who>, round <k>): <text>`, as the tally
    /// adds an amendment and the session a combination of forms.
    fn is_later(&self) -> bool {
        let Some((record, text)) = self
            .line
            .strip_prefix(&format!("form {} (", self.letter))
            .and_then(|rest| rest.split_once("):"))
        else {
            return false;
        };
        let Some((who, round)) = record.rsplit_once(", round ") else {
            return false;
        };
        let attributed = who.strip_prefix("session, combining ").map_or_else(
            || {
                who.split(", ")
                    .all(|name| voters().any(|voter| voter == name))
            },
            is_combination,
        );
        attributed && above_zero(round).is_some() && !text.trim().is_empty()
    }

    /// Whether it is the item as the session wrote it, with a text.
    fn is_first(&self) -> bool {
        self.line
            .strip_prefix("form a:")
            .is_some_and(|text| !text.trim().is_empty())
    }
}

/// Whether `letters` names two forms or more: `b and c`, `b, c and d`.
fn is_combination(letters: &str) -> bool {
    let letters = letters.replace(", and ", ", ").replace(" and ", ", ");
    let mut names = letters.split(", ");
    names.clone().count() > 1
        && names.all(|name| name.len() == 1 && name.bytes().all(|byte| byte.is_ascii_lowercase()))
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
    /// The index of its last line that isn't ignored, which a new form follows.
    last: usize,
}

/// A form the voters named proposed, in a line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Amendment {
    pub voters: Vec<&'static str>,
    pub text: String,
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

    /// Its `from:` lines, as a voted list shows them.
    pub fn from_lines(&self) -> impl Iterator<Item = String> {
        self.from.iter().map(|from| format!("from: {from}"))
    }

    /// The line of its form `letter`.
    #[must_use]
    pub fn form(&self, letter: &str) -> Option<&str> {
        self.forms
            .iter()
            .find(|form| form.letter == letter)
            .map(|form| form.line.as_str())
    }

    /// The lines that add the texts of `amendments` it has no form of, each as
    /// its next form.
    ///
    /// # Errors
    /// Refuses a form after `z`.
    fn next_forms(&self, amendments: &[Amendment], round: usize) -> Result<Vec<String>, String> {
        let last = self.forms.iter().map(|form| form.letter.as_str()).max();
        let mut letters = ('a'..='z')
            .skip_while(|letter| last.is_some_and(|last| letter.to_string().as_str() <= last));
        amendments
            .iter()
            .filter(|new| self.forms.iter().all(|form| form.text() != new.text))
            .map(|new| {
                let letter = letters.next().ok_or_else(|| {
                    format!(
                        "item {} has no letter left after z for a new form: {}",
                        self.number, new.text
                    )
                })?;
                let voters = new.voters.join(", ");
                Ok(format!(
                    "form {letter} ({voters}, round {round}): {}",
                    new.text
                ))
            })
            .collect()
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
            if form.letter != "a" && !form.is_later() {
                faults.push(format!(
                    "{name}: a form that is not form <letter> (<who>, round <k>): <text>: {}",
                    form.line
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
        for (at, line) in text.lines().map(str::trim_end).enumerate() {
            if line == "##" || line.starts_with("## ") {
                match numbered(line, "## ") {
                    Some((number, text)) => list.items.push(Item {
                        number,
                        text: text.to_owned(),
                        last: at,
                        ..Item::default()
                    }),
                    None => list.stray.push(line.to_owned()),
                }
            } else if let Some(item) = list.items.last_mut() {
                if let Some(from) = line.strip_prefix("from:") {
                    item.from.push(from.trim().to_owned());
                } else if let Some(prior) = line.strip_prefix("prior:") {
                    item.prior.push(prior.trim().to_owned());
                } else if let Some(form) = Form::parse(line) {
                    item.forms.push(form);
                } else {
                    continue;
                }
                item.last = at;
            }
        }
        list
    }

    /// The item numbered `number`.
    #[must_use]
    pub fn item(&self, number: u32) -> Option<&Item> {
        self.items.iter().find(|item| item.number == number)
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

/// `text`, a `list.md`, with each item's new `amendments` of `round` added
/// under it as its next forms. No other line changes.
///
/// # Errors
/// Refuses an item that would need a form after `z`.
pub fn amended(
    text: &str,
    amendments: &BTreeMap<u32, Vec<Amendment>>,
    round: usize,
) -> Result<String, String> {
    let mut new: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for item in &List::parse(text).items {
        if let Some(amendments) = amendments.get(&item.number) {
            new.insert(item.last, item.next_forms(amendments, round)?);
        }
    }
    let mut whole = String::new();
    for (at, line) in text.split_inclusive('\n').enumerate() {
        whole.push_str(line);
        let end = if line.ends_with("\r\n") { "\r\n" } else { "\n" };
        for form in new.get(&at).into_iter().flatten() {
            if !whole.ends_with('\n') {
                whole.push('\n');
            }
            whole.push_str(form);
            whole.push_str(end);
        }
    }
    Ok(whole)
}
