//! What the operator decided on earlier audits (#9236): the grammar of the
//! decisions section, its parser, and the rule for which sections count.
//!
//! The filing step writes a section into the audit item it files, or into a
//! later comment there; [`sections`] reads it back. Both sides take the
//! grammar from the constants here and one item's lines from
//! [`Decision::lines`], so they can't drift apart.
//!
//! A section counts only when it is well formed and its carrier, the item's
//! body or one comment, was written and edited only by accounts with write
//! access at the destination. Whatever can't be read doesn't count.

pub use crate::implement_epic::blocks::parts::above_zero;
use crate::implement_epic::{
    forge::{AccessTier, Account, AuditItem, Failure, RunForge},
    ledger::is_session_id,
    rows::{Fence, closes, opener},
    table::one_line,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// The file of a run directory that holds the earlier decisions.
pub const DECISIONS_FILE: &str = "decisions.md";
/// How an audit item's title starts. It only selects what to read.
pub const TITLE_PREFIX: &str = "/audit-epic-run: ";
/// A section's first line, up to the audit's id.
pub const START_MARK: &str = "<!-- larch:audit-epic-run-decisions:start ";
/// A section's last line, up to the audit's id.
pub const END_MARK: &str = "<!-- larch:audit-epic-run-decisions:end ";
/// What follows the id in both marks.
pub const MARK_CLOSE: &str = " -->";
/// The section's heading, up to its date.
pub const HEADING: &str = "## The operator's decisions (";
/// What follows the date in the heading.
pub const HEADING_CLOSE: &str = ")";
/// The indent of an item's lines after its disposition.
pub const INDENT: &str = "   ";
pub const WORDS: &str = "words: ";
pub const TO: &str = "to: ";
pub const CHANGES: &str = "changes: ";

/// The setting that bounds how many pages of items are read.
pub const PAGES_SETTING: &str = "DECISION_PAGES";
pub const DEFAULT_PAGES: usize = 4;
/// How many items with a counted section are wanted.
pub const DEFAULT_COUNT: usize = 5;
/// The items asked of the forge at a time.
const PAGE_ROWS: usize = 50;
/// How much of a malformed line is shown, in characters.
const EXCERPT: usize = 80;

/// What the operator did with one item of a voted list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Disposition {
    Taken,
    NotTaken,
    Changed,
}

impl Disposition {
    /// How a disposition line names it, after the item's number.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Taken => "taken: ",
            Self::NotTaken => "not taken: ",
            Self::Changed => "changed: ",
        }
    }
}

/// One item of a section. Its texts are as written, escapes included.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Decision {
    /// The item's number in the voted list.
    pub number: u32,
    pub disposition: Disposition,
    pub item: String,
    /// The item as the operator changed it: set exactly for `Changed`.
    pub to: Option<String>,
    /// The earlier audit's id and item this one changes.
    pub changes: Option<(String, u32)>,
    /// The operator's words, or `-`.
    pub words: String,
}

impl Decision {
    /// The item's lines, as the grammar has them.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "{}. {}{}",
            self.number,
            self.disposition.label(),
            self.item
        )];
        if let Some(to) = &self.to {
            lines.push(format!("{INDENT}{TO}{to}"));
        }
        if let Some((audit, number)) = &self.changes {
            lines.push(format!("{INDENT}{CHANGES}{audit} {number}"));
        }
        lines.push(format!("{INDENT}{WORDS}{}", self.words));
        lines
    }

    fn parse(line: &str) -> Option<Self> {
        let (number, rest) = line.split_once(". ")?;
        let (disposition, item) = [
            Disposition::Taken,
            Disposition::NotTaken,
            Disposition::Changed,
        ]
        .into_iter()
        .find_map(|kind| Some((kind, rest.strip_prefix(kind.label())?)))?;
        Some(Self {
            number: item_number(number)?,
            disposition,
            item: item.to_owned(),
            to: None,
            changes: None,
            words: String::new(),
        })
    }

    const fn complete(&self) -> bool {
        !self.words.is_empty()
            && matches!(self.disposition, Disposition::Changed) == self.to.is_some()
    }

    /// Take one of the lines under the disposition, its trailing blanks
    /// included; `words:` is the last.
    fn take(&mut self, raw: &str) -> Option<()> {
        let line = raw
            .trim_end()
            .strip_prefix(INDENT)
            .filter(|_| self.words.is_empty())?;
        if let Some(words) = line.strip_prefix(WORDS) {
            if !well_escaped(raw) {
                return None;
            }
            words.clone_into(&mut self.words);
        } else if let Some(to) = line.strip_prefix(TO) {
            if self.disposition != Disposition::Changed || self.to.is_some() {
                return None;
            }
            self.to = Some(to.to_owned());
        } else {
            let (audit, number) = line
                .strip_prefix(CHANGES)
                .filter(|_| self.changes.is_none())?
                .split_once(' ')?;
            if !is_session_id(audit) {
                return None;
            }
            self.changes = Some((audit.to_owned(), item_number(number)?));
        }
        Some(())
    }
}

/// Whether every tab, carriage return and backslash of the text is escaped:
/// `\n`, `\t` and `\\` are the only escapes.
pub(super) fn well_escaped(text: &str) -> bool {
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        let good = match character {
            '\t' | '\r' => false,
            '\\' => matches!(characters.next(), Some('n' | 't' | '\\')),
            _ => true,
        };
        if !good {
            return false;
        }
    }
    true
}

/// An item's number: digits, above 0, with no leading zero.
pub(super) fn item_number(text: &str) -> Option<u32> {
    let number = u32::try_from(above_zero(text)?).ok()?;
    (number.to_string() == text).then_some(number)
}

/// One well-formed decisions section.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Section {
    /// The id of the audit whose items were decided.
    pub audit: String,
    /// The UTC day the section was written.
    pub date: String,
    pub decisions: Vec<Decision>,
}

/// A section being read.
struct Draft {
    section: Section,
    begin: String,
    /// The disposition line of the last item.
    last: String,
    /// The first line that fits no form.
    bad: Option<String>,
}

impl Draft {
    fn new(begin: &str, rest: &str) -> Self {
        let id = rest.strip_suffix(MARK_CLOSE).unwrap_or(rest);
        let mut draft = Self {
            section: Section {
                audit: id.to_owned(),
                ..Section::default()
            },
            begin: begin.to_owned(),
            last: String::new(),
            bad: None,
        };
        if !rest.ends_with(MARK_CLOSE) || !is_session_id(id) {
            draft.refuse(begin);
        }
        draft
    }

    fn refuse(&mut self, line: &str) {
        self.bad
            .get_or_insert_with(|| one_line(line).chars().take(EXCERPT).collect());
    }

    /// The last item must be whole before another line may follow it.
    fn settle(&mut self) {
        if self
            .section
            .decisions
            .last()
            .is_some_and(|item| !item.complete())
        {
            let line = self.last.clone();
            self.refuse(&line);
        }
    }

    fn line(&mut self, raw: &str) {
        let line = raw.trim_end();
        if line.is_empty() {
            return;
        }
        if self.section.date.is_empty() {
            match heading_date(line) {
                Some(date) => date.clone_into(&mut self.section.date),
                None => self.refuse(line),
            }
        } else if let Some(item) = Decision::parse(line) {
            self.settle();
            // A second line for one number would give an item two dispositions.
            if self
                .section
                .decisions
                .iter()
                .any(|other| other.number == item.number)
            {
                self.refuse(line);
            }
            line.clone_into(&mut self.last);
            self.section.decisions.push(item);
        } else if self
            .section
            .decisions
            .last_mut()
            .and_then(|item| item.take(raw))
            .is_none()
        {
            self.refuse(line);
        }
    }

    /// End the section at its own end mark, or, with none, at `None`.
    fn close(mut self, end: Option<&str>) -> Result<Section, String> {
        self.settle();
        match end {
            Some(end) if self.section.decisions.is_empty() => self.refuse(end),
            Some(_) => {}
            None => {
                let begin = self.begin.clone();
                self.refuse(&begin);
            }
        }
        self.bad.map_or(Ok(self.section), Err)
    }
}

fn heading_date(line: &str) -> Option<&str> {
    let date = line.strip_prefix(HEADING)?.strip_suffix(HEADING_CLOSE)?;
    let real = date.parse::<jiff::civil::Date>().ok()?;
    (real.to_string() == date).then_some(date)
}

/// Every decisions section of one body, in order: a well-formed one, or the
/// first line that makes it malformed.
///
/// Marks inside a code fence are text. A begin mark always starts a section,
/// so one left open by a lost end mark does not hide the next.
#[must_use]
pub fn sections(text: &str) -> Vec<Result<Section, String>> {
    let mut found = Vec::new();
    let mut fence: Option<Fence> = None;
    let mut open: Option<Draft> = None;
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let line = raw.trim_end();
        let fenced = fence.is_some();
        fence = match fence {
            Some(fence) if closes(line, fence) => None,
            None => opener(line),
            inside => inside,
        };
        if !fenced && let Some(rest) = line.strip_prefix(START_MARK) {
            if let Some(mut draft) = open.replace(Draft::new(line, rest)) {
                draft.settle();
                draft.refuse(line);
                found.push(draft.close(None));
            }
        } else if let Some(mut draft) = open.take() {
            let ends = !fenced
                && line
                    .strip_prefix(END_MARK)
                    .and_then(|rest| rest.strip_suffix(MARK_CLOSE))
                    == Some(draft.section.audit.as_str());
            if ends {
                found.push(draft.close(Some(line)));
            } else {
                draft.line(raw);
                open = Some(draft);
            }
        }
    }
    found.extend(open.map(|draft| draft.close(None)));
    found
}

/// A counted section and its carrier: `body` or `comment <id>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Counted {
    pub carrier: String,
    pub section: Section,
}

/// What the latest audits decided.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Decisions {
    /// The items with a counted section, newest first.
    pub items: Vec<(AuditItem, Vec<Counted>)>,
    /// Each section that doesn't count: its item and carrier, and why.
    pub not_counted: Vec<(String, String)>,
}

/// Reads who may decide at one destination, each account once.
struct Access<'a> {
    forge: &'a dyn RunForge,
    destination: &'a str,
    /// By the account's id: a login can change hands.
    known: BTreeMap<String, Result<AccessTier, Failure>>,
}

impl Access<'_> {
    /// Refuse an account, who `did` something to the carrier, without write
    /// access.
    async fn check(&mut self, account: &Account, did: &str) -> Result<(), String> {
        let login = &account.login;
        if !self.known.contains_key(&account.id) {
            let read = self
                .forge
                .destination_access(self.destination, account)
                .await;
            self.known.insert(account.id.clone(), read);
        }
        match self.known.get(&account.id) {
            Some(Ok(tier)) if *tier >= AccessTier::Write => Ok(()),
            Some(Ok(_)) => Err(format!(
                "{did} by {login}, who has no write access in {}",
                self.destination
            )),
            _ => Err(format!("access of {login} can't be read")),
        }
    }

    /// Whether everyone who wrote the carrier (`comment` or, with `None`, the
    /// item's body) has write access. The carrier's text was read before
    /// this, so an edit in between can only void it.
    async fn carrier(&mut self, item: &AuditItem, comment: Option<&str>) -> Result<(), String> {
        let unreadable = |_| "its editors can't be read".to_owned();
        let (author, editors) = match comment {
            None => {
                let author = item.author.clone().ok_or("its author can't be read")?;
                let editors = self.forge.issue_editors(&item.reference).await;
                (author, editors.map_err(unreadable)?)
            }
            Some(id) => self
                .forge
                .comment_writers(&item.reference, id)
                .await
                .map_err(unreadable)?,
        };
        self.check(&author, "authored").await?;
        for editor in &editors {
            self.check(editor, "edited").await?;
        }
        Ok(())
    }
}

/// Read the destination's audit items, newest first, until `count` of them
/// have a counted section or `pages` pages are read.
///
/// # Errors
/// The forge's refusal to list the items, or to list an item's comments,
/// which could hide a decision.
pub async fn collect(
    forge: &dyn RunForge,
    destination: &str,
    count: usize,
    pages: usize,
) -> Result<Decisions, String> {
    let mut access = Access {
        forge,
        destination,
        known: BTreeMap::new(),
    };
    let mut decisions = Decisions::default();
    // An item filed between two page reads moves the rest one place on.
    let mut seen = BTreeSet::new();
    let mut after = None;
    for _ in 0..pages {
        let page = forge
            .list_audit_items(destination, TITLE_PREFIX, after.as_deref(), PAGE_ROWS)
            .await
            .map_err(|failure| failure.to_string())?;
        for item in page.items {
            if !seen.insert(item.reference.clone()) {
                continue;
            }
            let counted = read_item(&mut access, &item, &mut decisions.not_counted).await?;
            if counted.is_empty() {
                continue;
            }
            decisions.items.push((item, counted));
            if decisions.items.len() == count {
                return Ok(decisions);
            }
        }
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    Ok(decisions)
}

/// The counted sections of one item: its body's, then its comments' in order.
async fn read_item(
    access: &mut Access<'_>,
    item: &AuditItem,
    not_counted: &mut Vec<(String, String)>,
) -> Result<Vec<Counted>, String> {
    let comments = access
        .forge
        .comments(&item.reference)
        .await
        .map_err(|failure| format!("the comments of {}: {failure}", item.reference))?;
    let carriers = std::iter::once((None, item.body.as_str())).chain(
        comments
            .iter()
            .map(|comment| (Some(comment.id.as_str()), comment.body.as_str())),
    );
    let mut counted = Vec::new();
    for (comment, text) in carriers {
        let found = sections(text);
        if found.is_empty() {
            continue;
        }
        let carrier = comment.map_or_else(|| "body".to_owned(), |id| format!("comment {id}"));
        let trusted = access.carrier(item, comment).await;
        for section in found {
            match section
                .map_err(|line| format!("malformed: {line}"))
                .and_then(|section| trusted.clone().map(|()| section))
            {
                Ok(section) => counted.push(Counted {
                    carrier: carrier.clone(),
                    section,
                }),
                Err(why) => not_counted.push((format!("{}, {carrier}", item.reference), why)),
            }
        }
    }
    Ok(counted)
}

/// `decisions.md` when no destination is configured.
#[must_use]
pub fn render_none(forge: &str, key: &str) -> String {
    format!("{TITLE}\n\nNone: no destination is configured for {forge}; set {key}.\n")
}

const TITLE: &str = "# What the latest audits decided";

/// The references of the audit items a `decisions.md` lists a counted section
/// of: its `## <item ref>: <title> (<open|closed>)` headings.
#[must_use]
pub fn counted_items(text: &str) -> BTreeSet<&str> {
    text.lines()
        .filter_map(|line| line.strip_prefix("## "))
        .filter(|line| line.ends_with(" (open)") || line.ends_with(" (closed)"))
        .filter_map(|line| line.split_once(": "))
        .map(|(reference, _)| reference)
        .collect()
}

impl Decisions {
    fn sections(&self) -> impl Iterator<Item = &Section> {
        self.items
            .iter()
            .flat_map(|(_, counted)| counted)
            .map(|counted| &counted.section)
    }

    /// The later items that change item `number` of `audit`.
    fn changed_by(&self, audit: &str, number: u32) -> String {
        let mut text = String::new();
        for section in self.sections() {
            for item in &section.decisions {
                if item
                    .changes
                    .as_ref()
                    .is_some_and(|(id, changed)| (id.as_str(), *changed) == (audit, number))
                {
                    let _ = write!(
                        text,
                        " (changed by {}, item {})",
                        section.audit, item.number
                    );
                }
            }
        }
        text
    }

    fn counts(&self, audit: &str, number: u32) -> bool {
        self.sections().any(|section| {
            section.audit == audit && section.decisions.iter().any(|item| item.number == number)
        })
    }

    /// `decisions.md`. The forge's text is copied as data: every piece of it
    /// stays on its own line.
    #[must_use]
    pub fn render(&self) -> String {
        let mut text = format!("{TITLE}\n");
        if self.items.is_empty() {
            text.push_str("\nNone.\n");
        }
        for (item, counted) in &self.items {
            let state = if item.open { "open" } else { "closed" };
            let _ = write!(
                text,
                "\n## {}: {} ({state})\n\n{}\n",
                item.reference,
                one_line(&item.title),
                one_line(&item.url)
            );
            for Counted { carrier, section } in counted {
                let _ = write!(
                    text,
                    "\n### Audit {}, {carrier}, {}\n\n",
                    section.audit, section.date
                );
                for decision in &section.decisions {
                    let mut lines = decision.lines();
                    lines[0].push_str(&self.changed_by(&section.audit, decision.number));
                    if let Some((audit, number)) = &decision.changes
                        && !self.counts(audit, *number)
                        && let Some(line) = lines
                            .iter_mut()
                            .skip(1)
                            .find(|line| line.starts_with(&format!("{INDENT}{CHANGES}")))
                    {
                        line.push_str(" (names no counted decision)");
                    }
                    text.push_str(&lines.join("\n"));
                    text.push('\n');
                }
            }
        }
        if !self.not_counted.is_empty() {
            text.push_str("\n## Not counted\n\n");
            for (place, why) in &self.not_counted {
                let _ = writeln!(text, "- {place}: {why}");
            }
        }
        text
    }
}

#[cfg(test)]
mod tests;
