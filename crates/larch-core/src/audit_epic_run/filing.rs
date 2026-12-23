//! What `file` writes to the filing destination (#9240).
//!
//! It holds the check of the operator's dispositions, the filed body with its
//! decisions section, and the intent and marker that let a rerun find a write
//! whose reply was lost.
//!
//! The section is written with the grammar of [`decisions`](super::decisions)
//! and read back by its reader before anything is sent, so a body whose
//! decisions a later audit couldn't read is never filed.

use super::{
    RunFacts,
    decisions::{
        Decision, Disposition, END_MARK, HEADING, HEADING_CLOSE, MARK_CLOSE, START_MARK,
        TITLE_PREFIX, item_number, sections, well_escaped,
    },
    value_of,
    vote::VOTED_FILE,
};
use crate::{
    epic_parts::{GITHUB_DESCRIPTION_LIMIT, GITLAB_DESCRIPTION_LIMIT},
    gitlab::escape_quick_actions,
    implement_epic::{
        blocks::parts::comment_number,
        forge::{AuditItem, Failure, ForgeKind, RunForge},
        ledger::is_session_id,
        rows::outside_fences,
        table::one_line,
    },
    redact,
};
use std::{collections::BTreeSet, fmt::Write as _};

/// The directory of a run directory that holds each write's intent and result.
pub const FILING_DIR: &str = "filing";
/// The dispositions file's columns.
const COLUMNS: [&str; 5] = ["item", "disposition", "to", "changes", "words"];
/// The first line of `voted.md`.
const VOTED_HEADING: &str = "# The voted list";
/// The items asked of the forge at a time.
const PAGE_ROWS: usize = 100;

/// One write to the forge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Write {
    /// A new item at the destination.
    Item,
    /// A comment on the destination's open item of the same title.
    Comment,
    /// The comment on the audited epic that names the filed item.
    Link,
}

impl Write {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Item => "item",
            Self::Comment => "comment",
            Self::Link => "link",
        }
    }

    /// The hidden first line of what this write of the audit `audit` posts.
    #[must_use]
    pub fn marker(self, audit: &str) -> String {
        format!(
            "<!-- larch:audit-epic-run-filing {audit} {} -->",
            self.name()
        )
    }
}

/// Whether a posted text starts with the line `marker`.
#[must_use]
pub fn is_marked(text: &str, marker: &str) -> bool {
    text.lines()
        .next()
        .is_some_and(|line| line.trim_end() == marker)
}

/// The filed item's title. It has no date, so a second audit of the epic
/// finds the first one's item.
#[must_use]
pub fn title(epic: &str) -> String {
    format!("{TITLE_PREFIX}{epic}: what its runs say to change in the skills")
}

/// What is recorded before a write is sent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Intent {
    pub write: Write,
    /// The destination for `Item`, else the reference of what is commented on.
    pub target: String,
    /// The target's page; `-` for `Item`.
    pub url: String,
}

impl Intent {
    /// The intent's file: a key, a tab and a value a line.
    #[must_use]
    pub fn render(&self, facts: &RunFacts) -> String {
        format!(
            "write\t{}\ntarget\t{}\nurl\t{}\ntitle\t{}\nmarker\t{}\n",
            self.write.name(),
            self.target,
            self.url,
            title(&facts.epic),
            self.write.marker(&facts.audit)
        )
    }

    /// Read the file of the intent of `write` in the run of `facts`, which
    /// files at `place`.
    ///
    /// # Errors
    /// Names a missing key, and refuses an intent this run didn't record: a
    /// rerun would write where it says.
    pub fn parse(write: Write, text: &str, facts: &RunFacts, place: &str) -> Result<Self, String> {
        let intent = Self {
            write,
            target: value_of(text, "target")?,
            url: value_of(text, "url")?,
        };
        let aimed = match write {
            Write::Item => intent.target == place && intent.url == "-",
            Write::Comment => is_item_of(facts.forge, place, &intent.target),
            Write::Link => (&intent.target, &intent.url) == (&facts.epic, &facts.url),
        };
        // The render holds the run's own write, title and marker.
        if !aimed || intent.render(facts) != text {
            return Err(
                "is not this run's: it names another write, title, marker or target".into(),
            );
        }
        Ok(intent)
    }
}

/// Whether `reference` is an item of `place`, in any case: a forge names its
/// path as it was made, a setting as it was typed.
fn is_item_of(forge: ForgeKind, place: &str, reference: &str) -> bool {
    let mark = match forge {
        ForgeKind::GitHub => '#',
        ForgeKind::GitLab => '&',
    };
    reference.rsplit_once(mark).is_some_and(|(path, number)| {
        // A forge's number may be over a voted item's limit.
        path.eq_ignore_ascii_case(place)
            && number
                .parse::<u64>()
                .is_ok_and(|parsed| parsed > 0 && parsed.to_string() == number)
    })
}

/// The items of `voted.md`, under any of its headings: each number and its
/// heading's text.
///
/// # Errors
/// Refuses a text that is no voted list, a `###` heading that is no item, and
/// a number used twice.
pub fn voted_items(voted: &str) -> Result<Vec<(u32, String)>, String> {
    if voted.lines().next().map(str::trim_end) != Some(VOTED_HEADING) {
        return Err(format!(
            "{VOTED_FILE} does not start with `{VOTED_HEADING}`"
        ));
    }
    let mut items: Vec<(u32, String)> = Vec::new();
    for line in voted.lines() {
        let Some(heading) = line.strip_prefix("### ") else {
            continue;
        };
        let (number, item) = heading
            .split_once(". ")
            .and_then(|(number, item)| Some((item_number(number)?, one_line(item))))
            .filter(|(_, item)| !item.is_empty())
            .ok_or_else(|| {
                format!(
                    "{VOTED_FILE} has a heading that is no item: {}",
                    one_line(line)
                )
            })?;
        if items.iter().any(|(other, _)| *other == number) {
            return Err(format!("{VOTED_FILE} has item {number} twice"));
        }
        items.push((number, item));
    }
    items.sort_unstable_by_key(|(number, _)| *number);
    Ok(items)
}

/// The operator's decision on each voted item, in item order.
///
/// # Errors
/// Every fault of the dispositions file, joined with `; `.
pub fn dispositions(text: &str, items: &[(u32, String)]) -> Result<Vec<Decision>, String> {
    let mut lines = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| !line.trim().is_empty());
    if !lines
        .next()
        .is_some_and(|header| header.split('\t').eq(COLUMNS))
    {
        return Err(format!("the header is not `{}`", COLUMNS.join("<tab>")));
    }
    let mut faults = Vec::new();
    let mut seen = BTreeSet::new();
    let mut decisions = Vec::new();
    for line in lines {
        let cells: Vec<&str> = line.split('\t').collect();
        let [number, disposition, to, changes, words] = cells[..] else {
            faults.push(format!(
                "a row of {} columns, want {}: {}",
                cells.len(),
                COLUMNS.len(),
                one_line(line)
            ));
            continue;
        };
        let Some((number, item)) =
            item_number(number).and_then(|number| items.iter().find(|(voted, _)| *voted == number))
        else {
            faults.push(format!("item {number}, which {VOTED_FILE} has not"));
            continue;
        };
        if !seen.insert(*number) {
            faults.push(format!("two rows for item {number}"));
            continue;
        }
        match decision(*number, item, [disposition, to, changes, words]) {
            Ok(decision) => decisions.push(decision),
            Err(why) => faults.push(format!("item {number}: {why}")),
        }
    }
    faults.extend(
        items
            .iter()
            .filter(|(number, _)| !seen.contains(number))
            .map(|(number, _)| format!("no row for item {number}")),
    );
    if !faults.is_empty() {
        return Err(faults.join("; "));
    }
    decisions.sort_unstable_by_key(|decision| decision.number);
    Ok(decisions)
}

/// One row's decision, or the first thing wrong with it.
fn decision(
    number: u32,
    item: &str,
    [disposition, to, changes, words]: [&str; 4],
) -> Result<Decision, String> {
    let disposition = match disposition {
        "taken" => Disposition::Taken,
        "not taken" => Disposition::NotTaken,
        "changed" => Disposition::Changed,
        other => {
            return Err(format!(
                "`{other}` is no disposition: want taken, not taken or changed"
            ));
        }
    };
    let to = one_line(to);
    let to = match (disposition, to.as_str()) {
        (Disposition::Changed, "" | "-") => {
            return Err("changed, with no `to`".to_owned());
        }
        (Disposition::Changed, _) => Some(to),
        (_, "-") => None,
        _ => return Err("a `to`, which only `changed` has".to_owned()),
    };
    let changes = match changes {
        "-" => None,
        text => Some(
            text.split_once(' ')
                .filter(|(audit, _)| is_session_id(audit))
                .and_then(|(audit, number)| Some((audit.to_owned(), item_number(number)?)))
                .ok_or_else(|| {
                    format!("changes `{text}`, which is no `<audit id> <item number>`")
                })?,
        ),
    };
    if !well_escaped(words) {
        return Err("words with an escape other than \\n, \\t and \\\\".to_owned());
    }
    if words
        .replace("\\n", " ")
        .replace("\\t", " ")
        .trim()
        .is_empty()
    {
        return Err("no words".to_owned());
    }
    Ok(Decision {
        number,
        disposition,
        item: item.to_owned(),
        to,
        changes,
        words: words.to_owned(),
    })
}

/// The filed text under its marker: the proposal, the voted list, and the
/// decisions section, dated `date`, when anything was voted.
///
/// It is redacted here, since GitLab's binding posts a comment as written,
/// and on GitLab a line that starts with `/` is escaped, since GitLab would
/// run it as a quick action.
///
/// # Errors
/// Refuses a text whose decisions `decisions` would not read back: one of
/// the two files holds a decisions mark, or leaves a code fence open.
pub fn body(
    facts: &RunFacts,
    proposal: &str,
    voted: &str,
    decisions: &[Decision],
    date: &str,
) -> Result<String, String> {
    let unreadable = || {
        format!(
            "a later audit could not read the decisions back: the proposal or {VOTED_FILE} holds a decisions mark, or a code fence it does not close"
        )
    };
    // A section of the proposal's own would count as the operator's, and an
    // open fence would hide the real one.
    if [proposal, voted].iter().any(|part| {
        let part = outbound(facts.forge, part);
        let lines: Vec<String> = part
            .lines()
            .map(|line| line.trim_end().to_owned())
            .collect();
        !sections(&part).is_empty() || !outside_fences(&lines)
    }) {
        return Err(unreadable());
    }
    let mut text = format!("{}\n\n{}", proposal.trim_end(), voted.trim_end());
    if !decisions.is_empty() {
        let audit = &facts.audit;
        let items: Vec<String> = decisions.iter().flat_map(Decision::lines).collect();
        let _ = write!(
            text,
            "\n\n{START_MARK}{audit}{MARK_CLOSE}\n{HEADING}{date}{HEADING_CLOSE}\n\n{}\n{END_MARK}{audit}{MARK_CLOSE}",
            items.join("\n")
        );
    }
    let text = outbound(facts.forge, &text);
    let named = |found: &[Decision]| -> Vec<(u32, Disposition)> {
        found
            .iter()
            .map(|decision| (decision.number, decision.disposition))
            .collect()
    };
    let readable = match &sections(&text)[..] {
        [] => decisions.is_empty(),
        [Ok(section)] => {
            section.audit == facts.audit && named(&section.decisions) == named(decisions)
        }
        _ => false,
    };
    if !readable {
        return Err(unreadable());
    }
    Ok(text)
}

/// `text` as it may be posted on `forge`.
fn outbound(forge: ForgeKind, text: &str) -> String {
    let text = redact(text).text().to_owned();
    match forge {
        ForgeKind::GitHub => text,
        ForgeKind::GitLab => escape_quick_actions(&text),
    }
}

/// Refuse a text over the forge's limit.
///
/// # Errors
/// Names the size and the limit.
pub fn check_size(forge: ForgeKind, text: &str) -> Result<(), String> {
    let (size, limit, unit, name) = match forge {
        ForgeKind::GitHub => (
            text.chars().count(),
            GITHUB_DESCRIPTION_LIMIT,
            "characters",
            "GitHub",
        ),
        ForgeKind::GitLab => (text.len(), GITLAB_DESCRIPTION_LIMIT, "bytes", "GitLab"),
    };
    if size > limit {
        return Err(format!(
            "the body has {size} {unit}, over {name}'s limit of {limit}: shorten the proposal"
        ));
    }
    Ok(())
}

/// The comment that links the audited epic to what was filed at `url`, under
/// its marker.
#[must_use]
pub fn link(facts: &RunFacts, reference: &str, url: &str) -> String {
    let line = format!(
        "/audit-epic-run filed what this epic's runs say to change in the skills: {reference} {url}"
    );
    format!(
        "{}\n{}",
        Write::Link.marker(&facts.audit),
        outbound(facts.forge, &line)
    )
}

/// The page of the comment `id` on the item, epic or issue at `url`.
#[must_use]
pub fn comment_url(forge: ForgeKind, url: &str, id: &str) -> String {
    let anchor = match forge {
        ForgeKind::GitHub => "issuecomment-",
        ForgeKind::GitLab => "note_",
    };
    let number = comment_number(id).unwrap_or_else(|| id.to_owned());
    format!("{url}#{anchor}{number}")
}

/// Every item of `destination` titled exactly `title`, open or closed, the
/// lowest number first.
///
/// # Errors
/// The forge's refusal to list the items.
pub async fn items_titled(
    forge: &dyn RunForge,
    destination: &str,
    title: &str,
) -> Result<Vec<AuditItem>, Failure> {
    let mut found = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let page = forge
            .list_audit_items(destination, title, after.as_deref(), PAGE_ROWS)
            .await?;
        found.extend(page.items.into_iter().filter(|item| item.title == title));
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    found.sort_by_key(|item| {
        item.reference
            .rsplit_once(['#', '&'])
            .and_then(|(_, number)| number.parse::<u64>().ok())
    });
    Ok(found)
}

#[cfg(test)]
mod tests;
