//! Round files (section 4, Round files on a PR): their numbering, and their copies on the PR.
//!
//! Once a findings or answers file is final, the owner posts it on the step's
//! first PR as a marked comment whose body fences the file in a backtick run
//! longer than any run inside it, so nothing in it reads as a slash command.
//! Restoring keeps only comments by accounts with write access, a safe file
//! name, the latest comment of each name, and never overwrites a file.

use super::{
    is_token,
    publishing::{self, Kind},
};
use std::{borrow::Cow, collections::BTreeMap};

/// Whether `name` is a round file's safe name: `[A-Za-z0-9][A-Za-z0-9._-]*\.md`.
#[must_use]
pub fn is_round_file_name(name: &str) -> bool {
    name.len() > 3
        && std::path::Path::new(name)
            .extension()
            .is_some_and(|ext| ext == "md")
        && is_token(name)
}

/// The round number of a `findings-<n>.md` or `answers-<n>.md` name.
#[must_use]
pub fn round_of(name: &str) -> Option<u32> {
    let stem = name.strip_suffix(".md")?;
    let number = stem
        .strip_prefix("findings-")
        .or_else(|| stem.strip_prefix("answers-"))?;
    number.parse().ok()
}

/// The next round: 1 + the largest round among the names, or 1 if none.
#[must_use]
pub fn next_round<'a>(names: impl IntoIterator<Item = &'a str>) -> u32 {
    names
        .into_iter()
        .filter_map(round_of)
        .max()
        .map_or(1, |largest| largest.saturating_add(1))
}

/// The marker line of a round file's comment.
#[must_use]
pub fn marker(step: &str, file: &str) -> String {
    format!("<!-- implement-epic:{step}:{file} -->")
}

/// Compose the comment that carries one round file under protocol 1: the
/// marker line, the line saying what it is, then the fenced file.
///
/// # Errors
/// Refuses an unsafe step or file name.
pub fn compose_comment(
    step: &str,
    file: &str,
    what: &str,
    content: &str,
) -> Result<String, String> {
    compose(step, file, what, content, "")
}

/// Compose the comment that carries one round file under protocol 2: as
/// protocol 1's, with a blank line before the fence.
///
/// # Errors
/// Refuses an unsafe step or file name.
pub fn compose_protocol_two_comment(
    step: &str,
    file: &str,
    what: &str,
    content: &str,
) -> Result<String, String> {
    compose(step, file, what, content, "\n")
}

fn compose(step: &str, file: &str, what: &str, content: &str, gap: &str) -> Result<String, String> {
    if !is_token(step) || !is_round_file_name(file) {
        return Err(format!(
            "`{step}` / `{file}` is not a safe step and file name"
        ));
    }
    let longest = longest_backtick_run(content);
    let fence = "`".repeat(longest.max(2) + 1);
    let what = super::table::one_line(what);
    Ok(format!(
        "{}\n{what}\n{gap}{fence}text\n{}{fence}\n",
        marker(step, file),
        framed(content)
    ))
}

/// `content` as its comment holds it between the fences: its last line ended.
fn framed(content: &str) -> Cow<'_, str> {
    if content.is_empty() || content.ends_with('\n') {
        Cow::Borrowed(content)
    } else {
        Cow::Owned(format!("{content}\n"))
    }
}

/// Whether `posted`, the content read back from a round file's comment, is
/// the file `local` in its public form, as the comment frames it.
#[must_use]
pub fn is_post_of(posted: &str, local: &str) -> bool {
    crate::is_public_comment_of(posted, &framed(local))
}

/// The longest run of backticks in `text`: a fence must be longer.
pub(crate) fn longest_backtick_run(text: &str) -> usize {
    let mut longest = 0;
    let mut current = 0;
    for character in text.chars() {
        if character == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    longest
}

/// The length of the redaction mark, `<REDACTED-…>`, that `text` begins with.
fn mark_length(text: &str) -> Option<usize> {
    let kind = text.strip_prefix("<REDACTED-")?;
    let end = kind.find(|next: char| !next.is_ascii_uppercase() && next != '-')?;
    (end > 0 && kind[end..].starts_with('>')).then(|| "<REDACTED-".len() + end + 1)
}

/// `line` by character, `None` standing for a redaction mark.
fn marked(line: &str) -> Vec<Option<char>> {
    let mut rest = line;
    let mut parts = Vec::new();
    while let Some(next) = rest.chars().next() {
        let mark = mark_length(rest);
        parts.push(mark.is_none().then_some(next));
        rest = &rest[mark.unwrap_or_else(|| next.len_utf8())..];
    }
    parts
}

/// Whether two texts differ at most where one of them has a redaction mark:
/// another rule of redaction hid the same text otherwise, or not at all. A
/// mark stands for one character or more of its own line.
#[must_use]
pub fn same_but_redacted(one: &str, other: &str) -> bool {
    let same_line = |(one, other): (&str, &str)| {
        if one == other {
            return true;
        }
        let (one, other) = (marked(one), marked(other));
        if !one.contains(&None) && !other.contains(&None) {
            return false;
        }
        // Whether what is read of `one` matches each beginning of `other`.
        let mut row = vec![false; other.len() + 1];
        row[0] = true;
        for part in &one {
            let mut next = vec![false; row.len()];
            for (at, against) in other.iter().enumerate() {
                next[at + 1] = row[at] && (part == against || part.is_none() || against.is_none())
                    || part.is_none() && next[at]
                    || against.is_none() && row[at + 1];
            }
            row = next;
        }
        row[other.len()]
    };
    one.split('\n').count() == other.split('\n').count()
        && one.split('\n').zip(other.split('\n')).all(same_line)
}

/// Read one comment back: its file name and the fenced content, if it is a
/// well-formed round-file comment for `step`.
///
/// A blank line between the line saying what it is and the fence (protocol
/// 2's) is allowed.
#[must_use]
pub fn parse_comment(step: &str, body: &str) -> Option<(String, String)> {
    let mut lines = body.split_inclusive('\n');
    let first = lines.next()?.trim_end();
    let inner = first
        .strip_prefix("<!-- implement-epic:")?
        .strip_suffix(" -->")?;
    let (named_step, file) = inner.split_once(':')?;
    if named_step != step || !is_round_file_name(file) {
        return None;
    }
    lines.next()?;
    let mut opening = lines.next()?.trim_end();
    if opening.is_empty() {
        opening = lines.next()?.trim_end();
    }
    let fence_length = opening.bytes().take_while(|byte| *byte == b'`').count();
    if fence_length < 3 || opening[fence_length..].trim() != "text" {
        return None;
    }
    let fence = "`".repeat(fence_length);
    let mut content = String::new();
    for line in lines {
        if line.trim_end() == fence {
            return Some((file.to_owned(), content));
        }
        content.push_str(line);
    }
    None
}

/// A comment as the forge reports it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarkedComment {
    pub author: String,
    /// The author has write access to the repository.
    pub trusted: bool,
    pub body: String,
}

impl From<super::forge::Comment> for MarkedComment {
    fn from(comment: super::forge::Comment) -> Self {
        Self {
            author: comment.author,
            trusted: comment.trusted,
            body: comment.body,
        }
    }
}

/// What restoring decided.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Restore {
    /// Files to write, by name, from the latest trusted comment of each name.
    pub files: BTreeMap<String, String>,
    /// Anomaly lines for marked comments that were ignored.
    pub ignored: Vec<String>,
}

/// Choose which comments restore which files. Comments are in posting order;
/// files already present are kept.
#[must_use]
pub fn restore(step: &str, comments: &[MarkedComment], present: &[String]) -> Restore {
    let prefix = format!("<!-- implement-epic:{step}:");
    let mut restore = Restore::default();
    for comment in comments {
        if !comment.body.starts_with(&prefix) {
            continue;
        }
        let Some((file, content)) = parse_comment(step, &comment.body) else {
            restore.ignored.push(format!(
                "malformed round-file comment by {}",
                comment.author
            ));
            continue;
        };
        if !comment.trusted {
            restore.ignored.push(format!(
                "round file {file} by {} ignored: no write access",
                comment.author
            ));
            continue;
        }
        if !present.contains(&file) {
            restore.files.insert(file, content);
        }
    }
    restore
}

// Protocol 2 (#9178): every kind of round file, review counting, and which
// comment of a name counts.

/// The round a protocol-2 round file or reservation belongs to: findings,
/// reviewer findings, answers, triage, discuss, vote, decided, after,
/// exhausted and inputs files, and `round-<n>` reservations.
#[must_use]
pub fn round_of_any(name: &str) -> Option<u32> {
    if let Some(number) = name.strip_prefix("round-") {
        return number.parse().ok();
    }
    let stem = name.strip_suffix(".md")?;
    let (kind, rest) = stem.split_once('-')?;
    if !matches!(
        kind,
        "findings"
            | "answers"
            | "triage"
            | "discuss"
            | "vote"
            | "decided"
            | "after"
            | "exhausted"
            | "inputs"
    ) {
        return None;
    }
    let number = rest.split('-').next()?;
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

/// The next round under protocol 2: one more than the largest round of any
/// round file or reservation, or 1 if none.
#[must_use]
pub fn next_round_any<'a>(names: impl IntoIterator<Item = &'a str>) -> u32 {
    names
        .into_iter()
        .filter_map(round_of_any)
        .max()
        .map_or(1, |largest| largest.saturating_add(1))
}

/// The lines of a findings file before its first numbered heading.
fn preamble(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .take_while(|line| numbered_heading(line).is_none())
}

/// `## <i>. blocking: …` or `## <i>. not blocking: …`: its number.
fn numbered_heading(line: &str) -> Option<u32> {
    finding_heading(line).map(|(number, _)| number)
}

/// `## <i>. blocking: …` or `## <i>. not blocking: …`: its number, and
/// whether the finding is blocking.
#[must_use]
pub fn finding_heading(line: &str) -> Option<(u32, bool)> {
    let rest = line.strip_prefix("## ")?;
    let (number, rest) = rest.split_once(". ")?;
    let blocking = if rest.starts_with("blocking: ") {
        true
    } else if rest.starts_with("not blocking: ") {
        false
    } else {
        return None;
    };
    Some((number.parse().ok()?, blocking))
}

/// Whether a findings file is in its form.
///
/// Its `## ` headings are numbered `## <i>. blocking: …` or
/// `## <i>. not blocking: …`, each number above the one before: a compiled
/// list keeps its triage numbers and skips a dropped item's (#9187), and a
/// check's new findings are numbered past the step's highest. A file with
/// no heading lists nothing (an empty file, or a check's `settled:` and
/// `later:` lines): it is in form only when each non-blank line is a
/// `key: value` line whose key is a lowercase letter, then lowercase
/// letters, digits, `_` or `-`, so free text never passes for a round with
/// nothing to list.
#[must_use]
pub fn findings_in_form(text: &str) -> bool {
    let mut last = 0;
    for line in text.lines().filter(|line| line.starts_with("## ")) {
        match numbered_heading(line) {
            Some(number) if number > last => last = number,
            _ => return false,
        }
    }
    last > 0
        || text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .all(is_key_line)
}

/// `<key>: <value>` or `<key>:` with a key of `[a-z][a-z0-9_-]*`.
fn is_key_line(line: &str) -> bool {
    line.split_once(':').is_some_and(|(key, value)| {
        key.bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase())
            && key.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
            })
            && (value.is_empty() || value.starts_with(' '))
    })
}

/// Whether a reviewer's `findings-<n>-<reviewer>.md` is in its form (#9180).
///
/// It is a findings file in its form, or, with no `## ` heading, a review's
/// `result: none` line or a check's `settled:` and `later:` lines beside
/// other text.
#[must_use]
pub fn reviewer_findings_in_form(text: &str) -> bool {
    findings_in_form(text)
        || (!text.lines().any(|line| line.starts_with("## "))
            && (text.lines().any(|line| line.trim() == "result: none") || is_check(text)))
}

/// A compiled `findings-<n>.md` that is a check's: a `settled:` and a `later:`
/// line before its first numbered heading.
#[must_use]
pub fn is_check(text: &str) -> bool {
    let lines: Vec<&str> = preamble(text).collect();
    lines.iter().any(|line| line.starts_with("settled:"))
        && lines.iter().any(|line| line.starts_with("later:"))
}

/// The round an after-agreement check checks: an `after: <n>` line before the
/// first numbered heading of its `findings-<m>.md`, or the number an
/// `after-<m>.md` names.
#[must_use]
pub fn after_of(text: &str) -> Option<u32> {
    preamble(text).find_map(|line| line.strip_prefix("after:")?.trim().parse().ok())
}

/// The review rounds that ran, in order.
///
/// A round ran when a reviewer's
/// `findings-<n>-<reviewer>.md` exists, or its `findings-<n>.md` is a check's;
/// the one check after agreement is not a review round. `read` gives a file's
/// text.
#[must_use]
pub fn review_rounds(names: &[String], read: impl Fn(&str) -> Option<String>) -> Vec<u32> {
    let mut after = std::collections::BTreeSet::new();
    let mut ran = std::collections::BTreeSet::new();
    for name in names {
        let Some(stem) = name.strip_suffix(".md") else {
            continue;
        };
        if let Some(number) = stem
            .strip_prefix("after-")
            .and_then(|n| n.parse::<u32>().ok())
        {
            after.insert(number);
            continue;
        }
        let Some(rest) = stem.strip_prefix("findings-") else {
            continue;
        };
        match rest.split_once('-') {
            Some((number, reviewer)) if !reviewer.is_empty() => {
                if let Ok(number) = number.parse::<u32>() {
                    ran.insert(number);
                }
            }
            Some(_) => {}
            None => {
                let Ok(number) = rest.parse::<u32>() else {
                    continue;
                };
                let text = read(name).unwrap_or_default();
                if after_of(&text).is_some() {
                    after.insert(number);
                } else if is_check(&text) {
                    ran.insert(number);
                }
            }
        }
    }
    ran.difference(&after).copied().collect()
}

/// The review rounds that count toward a step's cap of 3, in order.
///
/// They are those [`review_rounds`] finds and, for a step migrated from
/// protocol 1 (#9141, rule 10), its version-58 rounds
/// ([`super::migrate::version_58_rounds`]).
#[must_use]
pub fn cap_rounds(
    names: &[String],
    read: impl Fn(&str) -> Option<String>,
    migrated: bool,
) -> Vec<u32> {
    let mut ran: std::collections::BTreeSet<u32> =
        review_rounds(names, &read).into_iter().collect();
    if migrated {
        ran.extend(super::migrate::version_58_rounds(names, &read));
    }
    ran.into_iter().collect()
}

/// A vote file's first non-blank line after an optional `heads:` line, and
/// whether any non-blank line follows it.
#[must_use]
pub fn vote_lead(text: &str) -> Option<(&str, bool)> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let mut first = lines.next();
    if first.is_some_and(|line| line.starts_with("heads:")) {
        first = lines.next();
    }
    Some((first?, lines.next().is_some()))
}

/// A failed party's marker vote: `none: <why>` alone, after an optional
/// `heads:` line.
#[must_use]
pub fn is_marker_vote(text: &str) -> bool {
    vote_lead(text)
        .is_some_and(|(line, more)| line.starts_with("none: ") && line.len() > 6 && !more)
}

/// Whether `name` is a vote file: `vote-<n>-<k>-<party>.md`.
#[must_use]
pub fn is_vote(name: &str) -> bool {
    matches!(discuss_or_vote(name), Some(("vote", _, _)))
}

/// Whether `name` is a Codex thread's total:
/// `usage-<role>-<round>-codex-<attempt>[-for-<reviewer>]-<digest>.md`.
#[must_use]
pub fn is_codex_total(name: &str) -> bool {
    name.starts_with("usage-") && name.contains("-codex-") && is_round_file_name(name)
}

/// Whether `name` is one reviewer's or party's file, which `round-adopt`
/// settles: `findings-<n>-<reviewer>.md`, `vote-*.md`, or `session-*.md`.
#[must_use]
pub fn is_adoptable(name: &str) -> bool {
    matches!(
        Kind::of(name),
        Some(Kind::Reviewer(..) | Kind::Vote(..) | Kind::Session)
    )
}

/// Whether a round after `round` was reserved or written among `names`: a
/// late call of `round` then writes nothing.
#[must_use]
pub fn later_round<'a>(names: impl IntoIterator<Item = &'a str>, round: u32) -> bool {
    names
        .into_iter()
        .filter_map(round_of_any)
        .any(|other| other > round)
}

/// The line a protocol-2 round file's comment says what it is with.
#[must_use]
pub fn describe(name: &str) -> String {
    let stem = name.strip_suffix(".md").unwrap_or(name);
    let words: Vec<&str> = stem.split('-').collect();
    match words.as_slice() {
        ["findings", n] => format!("Findings of round {n}"),
        ["findings", n, reviewer @ ..] => {
            format!("Findings of round {n} by {}", reviewer.join("-"))
        }
        ["triage", n] => format!("Triage of round {n}"),
        ["discuss", n, thread] => format!("Discussion {thread} of round {n}"),
        ["vote", n, thread, party @ ..] => {
            format!(
                "Vote of {} on discussion {thread} of round {n}",
                party.join("-")
            )
        }
        ["outage", n, thread] => {
            format!("Panel outage in discussion {thread} of round {n}")
        }
        ["answers", n] => format!("Answers of round {n}"),
        ["decided", n] => format!("Findings decided alone at round {n}"),
        ["after", m] => format!("The check after agreement, round {m}"),
        ["exhausted", m] => format!("No reviewer could check after agreement, round {m}"),
        ["inputs", n] => format!("What round {n} was asked and read"),
        ["inputs", n, reviewer] => format!("The part of {reviewer} in round {n}"),
        ["inputs", n, reviewer, by, attempt, ..] => {
            format!("Call {attempt} of {by} for {reviewer} in round {n}")
        }
        ["session", rest @ ..] => format!("Reviewer session {}", rest.join("-")),
        ["usage", ..] => "A Codex thread's total".to_owned(),
        _ => format!("Round file {name}"),
    }
}

/// A comment with its id, as protocol 2 reads it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdComment {
    pub id: String,
    pub author: String,
    pub body: String,
}

impl From<super::forge::Comment> for IdComment {
    fn from(comment: super::forge::Comment) -> Self {
        Self {
            id: comment.id,
            author: comment.author,
            body: comment.body,
        }
    }
}

/// What a protocol-2 selection chose.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Selection {
    /// The counting content of each name.
    pub files: BTreeMap<String, String>,
    /// The id of the comment each of `files` came from.
    pub chosen: BTreeMap<String, String>,
    /// `skipped <name> comment <id>: <why>` lines, in comment order.
    pub skipped: Vec<String>,
}

impl Selection {
    fn choose(&mut self, name: &str, (_, comment, _, content): &Own<'_>) {
        self.files.insert(name.to_owned(), content.clone());
        self.chosen.insert(name.to_owned(), comment.id.clone());
    }
}

/// A comment's place among those of its PR, `index` its place in their list.
#[must_use]
pub fn order_key(index: usize, id: &str) -> (u64, usize) {
    (id.parse().unwrap_or(u64::MAX), index)
}

fn discuss_or_vote(name: &str) -> Option<(&'static str, u32, u32)> {
    let stem = name.strip_suffix(".md")?;
    let (kind, rest) = if let Some(rest) = stem.strip_prefix("discuss-") {
        ("discuss", rest)
    } else {
        ("vote", stem.strip_prefix("vote-")?)
    };
    let mut parts = rest.splitn(3, '-');
    let round = parts.next()?.parse().ok()?;
    let thread = parts.next()?.parse().ok()?;
    Some((kind, round, thread))
}

/// Whether a round is counted, from the names and texts it can see: its
/// compiled `findings-<n>.md` exists in its form, or, for discussion round 1,
/// a `discuss-<n>-2.md` or a `vote-<n>-2-*` exists.
fn counts(name: &str, text: &str, round: u32, thread: u32) -> bool {
    if name == format!("findings-{round}.md") {
        return findings_in_form(text);
    }
    thread == 1 && discuss_or_vote(name).is_some_and(|(_, other, k)| other == round && k == 2)
}

type Own<'a> = (usize, &'a IdComment, String, String);

/// The round of a `triage-<n>.md` name, its number written plainly.
#[must_use]
pub fn triage_round(name: &str) -> Option<u32> {
    super::settle::number(name.strip_prefix("triage-")?.strip_suffix(".md")?)
}

/// A triage's text from its first `## ` line on: what its votes read by item
/// number.
fn triage_items(text: &str) -> &str {
    if text.starts_with("## ") {
        return text;
    }
    text.find("\n## ").map_or("", |at| &text[at + 1..])
}

/// [`triage_items`] of the text's public form, in which a post is compared:
/// an older GitLab comment holds a secret as written, its correction does not.
fn public_items(text: &str) -> String {
    let public = crate::redact_issue_text_outbound(text);
    triage_items(public.as_deref().unwrap_or(text)).to_owned()
}

/// Why a triage posted after the round's first use of it does not count.
const OTHER_ITEMS: &str =
    "its items are not those the round used; only the lines before them can still be corrected";

/// The choice for a triage (#9851): the latest in its form posted before the
/// round's first use of it. A round uses its triage from its first thread,
/// vote or compiled list on, so a correction posted before that counts, and a
/// later one changes nothing the votes and checks were given. When none
/// posted before the use is in its form, the first later one in its form
/// whose items are the latest earlier one's in their public form counts: only
/// the lines before them were corrected. With none posted before the use, the
/// first in its form counts.
fn choose_triage(
    selection: &mut Selection,
    name: &str,
    own: &[Own<'_>],
    of_name: &[&Own<'_>],
    round: u32,
) {
    let key = |entry: &Own<'_>| order_key(entry.0, &entry.1.id);
    let used = own
        .iter()
        .filter(|(_, _, file, content)| {
            discuss_or_vote(file).is_some_and(|(_, other, _)| other == round)
                || *file == format!("findings-{round}.md") && findings_in_form(content)
        })
        .map(key)
        .min();
    let in_form = |entry: &Own<'_>| super::settle::triage_in_form(round, &entry.3);
    let (before, after) = of_name
        .split_at(of_name.partition_point(|entry| used.is_none_or(|used| key(entry) < used)));
    let in_time = before.iter().rfind(|entry| in_form(entry));
    // The items the round used, when only a later triage can be in form.
    let used_items = before
        .last()
        .filter(|_| in_time.is_none())
        .map(|entry| public_items(&entry.3));
    let other_items = |entry: &Own<'_>| {
        used.is_some_and(|used| key(entry) > used)
            && used_items
                .as_ref()
                .is_some_and(|items| public_items(&entry.3) != *items)
    };
    let chosen = in_time.or_else(|| {
        after
            .iter()
            .find(|entry| in_form(entry) && !other_items(entry))
    });
    for entry in of_name {
        let why = match chosen {
            Some(chosen) if key(chosen) == key(entry) => continue,
            _ if !in_form(entry) => "not in its file's form",
            _ if other_items(entry) => OTHER_ITEMS,
            Some(chosen) if key(entry) < key(chosen) => "a later post of the file counts",
            _ => "an earlier comment of the name counts",
        };
        selection
            .skipped
            .push(format!("skipped {name} comment {}: {why}", entry.1.id));
    }
    if let Some(chosen) = chosen {
        selection.choose(name, chosen);
    }
}

/// Whether the triage `file` that counts among `comments` is already the text
/// of `sent`, its comment as the forge would keep it; when it is not, `sent`
/// would count once posted after them (#9851).
///
/// With `redacted`, one that
/// differs only as another rule of redaction would have it is that text too
/// (#9525).
///
/// # Errors
/// Says why `sent` would not count: it can't be read back as `file`, it is not
/// in its form, or the round used another triage.
pub fn triage_there(
    step: &str,
    file: &str,
    sent: &str,
    comments: &[IdComment],
    account: &str,
    redacted: bool,
) -> Result<bool, String> {
    let Some((_, text)) = parse_comment(step, sent).filter(|(name, _)| name == file) else {
        return Err("its comment, as the forge keeps it, can't be read back".to_owned());
    };
    let counts = select(step, comments, account).files.remove(file);
    if counts.is_some_and(|counts| counts == text || redacted && same_but_redacted(&counts, &text))
    {
        return Ok(true);
    }
    let mut after = comments.to_vec();
    // No forge gives an empty id, and one that is no number orders last.
    after.push(IdComment {
        id: String::new(),
        author: account.to_owned(),
        body: sent.to_owned(),
    });
    let selection = select(step, &after, account);
    match selection.chosen.get(file) {
        Some(id) if id.is_empty() => Ok(false),
        Some(id) => Err(format!(
            "comment {id} of {file} counts: the round's thread, votes or list were made from it, so a later triage would change nothing; triage again in a new round"
        )),
        None => {
            let line = format!("skipped {file} comment : ");
            let why = selection
                .skipped
                .iter()
                .find_map(|skipped| skipped.strip_prefix(&line))
                .unwrap_or("no comment of it counts");
            Err(if why == OTHER_ITEMS {
                format!("{why}; triage again in a new round")
            } else {
                format!("as the forge keeps it, {why}")
            })
        }
    }
}

/// Rule 5 for a vote: the latest marker, else the first ballots in their
/// form (#9180), reading only comments posted before the round was counted.
fn choose_vote(
    selection: &mut Selection,
    name: &str,
    own: &[Own<'_>],
    of_name: &[&Own<'_>],
    (round, thread): (u32, u32),
) {
    let mut skip = |comment: &IdComment, why: &str| {
        selection
            .skipped
            .push(format!("skipped {name} comment {}: {why}", comment.id));
    };
    let cutoff = own
        .iter()
        .filter(|(_, _, file, content)| counts(file, content, round, thread))
        .map(|(index, comment, _, _)| order_key(*index, &comment.id))
        .min();
    let mut readable = Vec::new();
    for entry in of_name {
        if cutoff.is_some_and(|cut| order_key(entry.0, &entry.1.id) > cut) {
            skip(entry.1, "posted after the round was counted");
        } else {
            readable.push(*entry);
        }
    }
    let chosen = readable
        .iter()
        .rev()
        .find(|entry| is_marker_vote(&entry.3))
        .or_else(|| {
            readable
                .iter()
                .find(|entry| super::panel_answer::vote_in_form(&entry.3))
        });
    for entry in &readable {
        if chosen.is_none_or(|chosen| entry.1.id != chosen.1.id) {
            if super::panel_answer::vote_in_form(&entry.3) {
                skip(entry.1, "another comment of the vote counts");
            } else {
                skip(entry.1, "not in its file's form");
            }
        }
    }
    if let Some(chosen) = chosen {
        selection.choose(name, chosen);
    }
}

/// Whether the latest comment of the round file `name` counts: a thread, and
/// a round's decisions (#9189), grow.
#[must_use]
pub fn latest_counts(name: &str) -> bool {
    name.starts_with("discuss-") || name.starts_with("decided-")
}

/// Whether `account` already posted a comment of `step` with the file name
/// and text of `sent`, a post's body as the forge keeps it.
///
/// A body whose redaction dropped its closing fence reads as no round file:
/// a comment whose whole body it is stands for it. Where a file's latest comment counts, only that one is looked at, so a
/// file that went back to an earlier text is posted again. [`triage_there`]
/// says it of a triage.
#[must_use]
pub fn posted_already(step: &str, sent: &str, comments: &[IdComment], account: &str) -> bool {
    let own = comments
        .iter()
        .enumerate()
        .filter(|(_, comment)| comment.author == account);
    let Some((file, text)) = parse_comment(step, sent) else {
        return own
            .map(|(_, comment)| comment)
            .any(|comment| comment.body == sent);
    };
    let mut posts: Vec<((u64, usize), String)> = own
        .filter_map(|(index, comment)| {
            let (name, posted) = parse_comment(step, &comment.body)?;
            (name == file).then(|| (order_key(index, &comment.id), posted))
        })
        .collect();
    posts.sort();
    let from = if latest_counts(&file) {
        posts.len().saturating_sub(1)
    } else {
        0
    };
    posts[from..].iter().any(|(_, posted)| *posted == text)
}

/// Choose, for each round-file name of `step`, the comment that counts.
///
/// Section "Round files on a PR", rule 5. `comments` are in posting order;
/// only `account`'s count. A vote of a counted round reads only the comments
/// posted before the round's first counting comment.
#[must_use]
pub fn select(step: &str, comments: &[IdComment], account: &str) -> Selection {
    select_by(step, comments, &[account])
}

/// [`select`] for a run whose sessions wrote as more than one account: a
/// comment by any of `accounts` counts.
#[must_use]
pub fn select_by(step: &str, comments: &[IdComment], accounts: &[&str]) -> Selection {
    let prefix = format!("<!-- implement-epic:{step}:");
    let mut selection = Selection::default();
    let mut own: Vec<Own<'_>> = Vec::new();
    for (index, comment) in comments.iter().enumerate() {
        if !comment.body.starts_with(&prefix) {
            continue;
        }
        let Some((file, content)) = parse_comment(step, &comment.body) else {
            continue;
        };
        if !accounts.contains(&comment.author.as_str()) {
            selection.skipped.push(format!(
                "skipped {file} comment {}: by {}, not the run's own account {}",
                comment.id,
                comment.author,
                accounts.join(" or ")
            ));
            continue;
        }
        if Kind::of(&file).is_none() {
            selection.skipped.push(format!(
                "skipped {file} comment {}: no public round file has its name",
                comment.id
            ));
            continue;
        }
        own.push((index, comment, file, content));
    }
    let mut names: Vec<&String> = own.iter().map(|(_, _, file, _)| file).collect();
    names.sort();
    names.dedup();
    // A round's record before its additions, which are held to it.
    names.sort_by_key(|name| name.starts_with("inputs-") && name.matches('-').count() > 1);
    for name in names {
        let mut of_name: Vec<&Own<'_>> = own.iter().filter(|entry| &entry.2 == name).collect();
        of_name.sort_by_key(|(index, comment, _, _)| order_key(*index, &comment.id));
        let skip = |selection: &mut Selection, comment: &IdComment, why: &str| {
            selection
                .skipped
                .push(format!("skipped {name} comment {}: {why}", comment.id));
        };
        if let Some(("vote", round, thread)) = discuss_or_vote(name) {
            choose_vote(&mut selection, name, &own, &of_name, (round, thread));
            continue;
        }
        if let Some(round) = triage_round(name) {
            choose_triage(&mut selection, name, &own, &of_name, round);
            continue;
        }
        if latest_counts(name) {
            let last = of_name
                .iter()
                .rposition(|entry| publishing::in_form(name, &entry.3));
            for (at, entry) in of_name.iter().enumerate() {
                if !publishing::in_form(name, &entry.3) {
                    skip(&mut selection, entry.1, "not in its file's form");
                } else if last != Some(at) {
                    skip(&mut selection, entry.1, "a later post of the file counts");
                }
            }
            if let Some(last) = last {
                selection.choose(name, of_name[last]);
            }
            continue;
        }
        let mut chosen = false;
        for entry in of_name {
            if let Some(why) = super::inputs::fault(step, name, &entry.3, &selection.files) {
                skip(&mut selection, entry.1, why);
            } else if chosen {
                skip(
                    &mut selection,
                    entry.1,
                    "an earlier comment of the name counts",
                );
            } else if publishing::in_form(name, &entry.3) {
                selection.choose(name, entry);
                chosen = true;
            } else {
                skip(&mut selection, entry.1, "not in its file's form");
            }
        }
    }
    selection
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redact_issue_text_outbound;

    #[test]
    fn texts_that_differ_only_where_one_is_redacted_are_the_same() {
        for (one, other, same) in [
            ("a\n", "a\n", true),
            ("a\n", "b\n", false),
            ("no, <REDACTED-TOKEN>\n", "no, (hidden)\n", true),
            ("x <REDACTED-TOKEN> b", "x abc <REDACTED-PRIVATE-KEY>", true),
            ("é <REDACTED-TOKEN>.", "é ü.", true),
            ("no, <REDACTED-TOKEN>", "yes, (hidden)", false),
            // A mark hides something, and nothing past its line.
            ("no<REDACTED-TOKEN>", "no", false),
            ("a <REDACTED-TOKEN>\n", "a x\nmore\n", false),
            ("a <REDACTED->", "a x", false),
            ("a <REDACTED-token>", "a x", false),
        ] {
            assert_eq!(same_but_redacted(one, other), same, "{one:?} {other:?}");
            assert_eq!(same_but_redacted(other, one), same, "{other:?} {one:?}");
        }
    }

    #[test]
    fn rounds_number_from_both_kinds_of_file() {
        assert_eq!(next_round([]), 1);
        assert_eq!(next_round(["findings-1.md", "answers-1.md", "log.md"]), 2);
        assert_eq!(next_round(["findings-3.md", "answers-2.md"]), 4);
        assert_eq!(round_of("findings-x.md"), None);
        assert!(is_round_file_name("findings-2.md"));
        assert!(!is_round_file_name("../x.md"));
        assert!(!is_round_file_name("x.txt"));
        assert!(!is_round_file_name(".md"));
    }

    #[test]
    fn a_comment_round_trips_and_outfences_its_content() {
        let content = "## 1. blocking: x\n```rust\nlet a = 1;\n```\n/merge\n";
        let body =
            compose_comment("7b", "findings-1.md", "Findings of round 1", content).expect("body");
        assert!(body.starts_with(
            "<!-- implement-epic:7b:findings-1.md -->\nFindings of round 1\n````text\n"
        ));
        assert_eq!(
            parse_comment("7b", &body),
            Some(("findings-1.md".to_owned(), content.to_owned()))
        );
        let empty = compose_comment("7b", "answers-1.md", "none", "").expect("empty");
        assert_eq!(
            parse_comment("7b", &empty),
            Some(("answers-1.md".to_owned(), String::new()))
        );
        let unterminated = compose_comment("7b", "a.md", "x", "y").expect("body");
        assert_eq!(
            parse_comment("7b", &unterminated),
            Some(("a.md".to_owned(), "y\n".to_owned()))
        );
        assert!(compose_comment("7b", "../x.md", "x", "").is_err());
        assert_eq!(parse_comment("8", &body), None);
        assert_eq!(
            parse_comment("7b", "<!-- implement-epic:7b:a.md -->\nx\nno fence\n"),
            None
        );
        assert_eq!(
            parse_comment("7b", "<!-- implement-epic:7b:a.md -->\nx\n````text\nopen\n"),
            None
        );
    }

    #[test]
    fn a_protocol_two_comment_has_a_blank_line_before_its_fence() {
        let content = "## 1. blocking: x\n";
        let body =
            compose_protocol_two_comment("7b", "findings-1.md", "Findings of round 1", content)
                .expect("body");
        assert_eq!(
            body,
            "<!-- implement-epic:7b:findings-1.md -->\nFindings of round 1\n\n```text\n## 1. blocking: x\n```\n"
        );
        assert_eq!(
            parse_comment("7b", &body),
            Some(("findings-1.md".to_owned(), content.to_owned()))
        );
        let empty = compose_protocol_two_comment("7b", "answers-1.md", "", "").expect("empty");
        assert_eq!(
            parse_comment("7b", &empty),
            Some(("answers-1.md".to_owned(), String::new()))
        );
        assert_eq!(
            parse_comment(
                "7b",
                "<!-- implement-epic:7b:a.md -->\nx\n\n\n```text\ny\n```\n"
            ),
            None
        );
    }

    fn own(id: u32, file: &str, content: &str) -> IdComment {
        IdComment {
            id: id.to_string(),
            author: "bot".to_owned(),
            body: compose_protocol_two_comment("7b", file, "x", content).expect("body"),
        }
    }

    #[test]
    fn protocol_two_numbers_every_kind_and_reservations() {
        assert_eq!(next_round_any([]), 1);
        assert_eq!(
            next_round_any(["vote-4-1-codex.md", "round-5", "log.md"]),
            6
        );
        assert_eq!(
            next_round_any(["findings-2-codex.md", "triage-3.md", "after-7.md"]),
            8
        );
        assert_eq!(round_of_any("discuss-9-2.md"), Some(9));
        assert_eq!(round_of_any("session-codex.md"), None);
        assert_eq!(round_of_any("findings-x.md"), None);
    }

    #[test]
    fn review_rounds_count_reviews_and_checks_but_not_the_after_check() {
        let names: Vec<String> = [
            "findings-1-codex.md",
            "findings-1.md",
            "findings-2.md",
            "findings-3.md",
            "findings-4-cursor.md",
            "round-5",
            "after-6.md",
            "findings-6-codex.md",
        ]
        .map(str::to_owned)
        .to_vec();
        let read = |name: &str| {
            Some(match name {
                "findings-2.md" => "settled: 1\nlater: 0\n## 1. blocking: x\n".to_owned(),
                "findings-3.md" => "after: 2\n".to_owned(),
                _ => "## 1. blocking: x\n".to_owned(),
            })
        };
        assert_eq!(review_rounds(&names, read), vec![1, 2, 4]);
    }

    #[test]
    fn names_say_what_they_are() {
        assert_eq!(describe("findings-3.md"), "Findings of round 3");
        assert_eq!(
            describe("findings-2-codex.md"),
            "Findings of round 2 by codex"
        );
        assert_eq!(
            describe("vote-4-1-claude-b.md"),
            "Vote of claude-b on discussion 1 of round 4"
        );
        assert_eq!(
            describe("outage-2-1.md"),
            "Panel outage in discussion 1 of round 2"
        );
        assert_eq!(describe("odd.md"), "Round file odd.md");
        assert!(is_adoptable("findings-2-codex.md"));
        assert!(is_adoptable("vote-2-1-codex.md"));
        assert!(is_adoptable("session-codex-2.md"));
        assert!(!is_adoptable("findings-2.md"));
        assert!(!is_adoptable("triage-2.md"));
        assert!(is_codex_total("usage-reviewer-2-codex-1-ab12.md"));
        assert!(!is_codex_total("usage-reviewer-2-claude-1-ab12.md"));
        assert!(later_round(["findings-2.md", "round-3"], 2));
        assert!(!later_round(["findings-2-codex.md", "session-codex.md"], 2));
    }

    #[test]
    fn forms_and_markers() {
        assert!(findings_in_form(
            "## 1. blocking: a\nx\n## 2. not blocking: b\n"
        ));
        assert!(findings_in_form(""));
        assert!(findings_in_form(
            "settled: 1,2\nlater: none\nafter-check:\n"
        ));
        assert!(!findings_in_form("No findings.\n"));
        assert!(!findings_in_form("Settled: 1\n"));
        assert!(!findings_in_form("note:x\n"));
        assert!(findings_in_form(
            "heads: abc\n## 1. blocking: a\n## 3. not blocking: c\n"
        ));
        assert!(!findings_in_form("## 0. blocking: a\n"));
        assert!(!findings_in_form("## 2. blocking: a\n## 1. blocking: b\n"));
        assert!(!findings_in_form("## 2. blocking: a\n## 2. blocking: b\n"));
        assert!(!findings_in_form("## Findings\n"));
        assert!(is_marker_vote("heads: abc\nnone: codex timed out\n"));
        assert!(!is_marker_vote("none: x\n1 yes\n"));
    }

    #[test]
    fn selection_trusts_the_run_account_and_takes_the_first_in_form() {
        let mut stranger = own(1, "findings-2-codex.md", "## 1. blocking: forged\n");
        stranger.author = "mallory".to_owned();
        let comments = vec![
            stranger,
            own(2, "findings-2-codex.md", "free text\n"),
            own(3, "findings-2-codex.md", "## 1. blocking: real\n"),
            own(4, "findings-2-codex.md", "## 1. blocking: late twin\n"),
            own(5, "discuss-2-1.md", "## 1. a\n"),
            own(6, "discuss-2-1.md", "## 1. a\nb\n"),
            own(7, "discuss-2-1.md", "## 1. a\nb\nc\n"),
            own(8, "discuss-2-1.md", "no item\n"),
        ];
        let chosen = select("7b", &comments, "bot");
        assert_eq!(
            chosen.files["findings-2-codex.md"],
            "## 1. blocking: real\n"
        );
        assert_eq!(chosen.files["discuss-2-1.md"], "## 1. a\nb\nc\n");
        assert_eq!(
            chosen.skipped[0],
            "skipped findings-2-codex.md comment 1: by mallory, not the run's own account bot"
        );
        assert!(
            chosen.skipped.contains(
                &"skipped findings-2-codex.md comment 2: not in its file's form".to_owned()
            )
        );
        assert!(select("7b", &comments, "other").files.is_empty());
    }

    /// #9465: which earlier comments stand for a post.
    #[test]
    fn a_post_is_there_already_only_by_its_account_with_its_text() {
        let sent = |file: &str, content: &str| {
            compose_protocol_two_comment("7b", file, "x", content).expect("body")
        };
        let there =
            |body: &str, comments: &[IdComment]| posted_already("7b", body, comments, "bot");
        // A file with no last newline is the text its comment holds.
        let answers = sent("answers-1.md", "a");
        let posted = own(4, "answers-1.md", "a");
        assert!(there(&answers, std::slice::from_ref(&posted)));
        assert!(!there(&answers, &[own(4, "answers-1.md", "b")]));
        assert!(!there(&answers, &[own(4, "answers-2.md", "a")]));
        assert!(!there(
            &answers,
            &[IdComment {
                author: "mallory".to_owned(),
                ..posted.clone()
            }]
        ));
        assert!(there(&answers, &[posted, own(5, "answers-1.md", "b")]));
        // A thread's latest comment counts, so an earlier one is no post.
        let thread = sent("discuss-1-1.md", "a");
        let (first, last) = (own(4, "discuss-1-1.md", "a"), own(5, "discuss-1-1.md", "b"));
        assert!(there(&thread, std::slice::from_ref(&first)));
        assert!(!there(&thread, &[last, first]));
        // An unterminated key block drops the closing fence from what GitHub
        // keeps: the same whole body is the post.
        let key = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
        let whole = sent("answers-1.md", &format!("a\n{key}\nsecret\n"));
        let cut = redact_issue_text_outbound(&whole).expect("redacted");
        assert_eq!(parse_comment("7b", &cut), None, "{cut}");
        let kept = |author: &str, body: &str| IdComment {
            author: author.to_owned(),
            body: body.to_owned(),
            ..own(4, "answers-1.md", "a")
        };
        assert!(there(&cut, &[kept("bot", &cut)]));
        assert!(!there(&cut, &[kept("mallory", &cut)]));
        assert!(!there(&cut, &[kept("bot", &answers)]));
    }

    #[test]
    fn answers_take_the_first_comment_in_their_form() {
        let comments = vec![
            own(1, "answers-2.md", "## 1. maybe\n"),
            own(2, "answers-2.md", "## 1. fixed in abc1234\n"),
        ];
        let chosen = select("7b", &comments, "bot");
        assert_eq!(chosen.files["answers-2.md"], "## 1. fixed in abc1234\n");
        assert_eq!(
            chosen.skipped,
            vec!["skipped answers-2.md comment 1: not in its file's form".to_owned()]
        );
    }

    /// #9851: the latest triage in form before the round's first use of it.
    #[test]
    fn a_corrected_triage_counts_until_the_round_uses_it() {
        let good = |what: &str| {
            format!(
                "reviewers: codex\n## 1. accepted: {what}\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): x\n"
            )
        };
        let bad = "reviewers: codex,opus\n";
        let (a, b, c) = (good("a"), good("b"), good("c"));
        let uses = [
            ("discuss-2-1.md", "## 1. a\n"),
            ("vote-2-1-owner.md", "none: x\n"),
            ("findings-2.md", "## 1. blocking: a\n"),
        ];
        for (file, text) in uses {
            let comments = [
                own(1, "triage-2.md", bad),
                own(2, "triage-2.md", &a),
                // Another round's use fixes nothing here.
                own(3, file.replace("-2", "-1").as_str(), text),
                own(4, "triage-2.md", &b),
                own(5, "triage-2.md", bad),
                own(6, file, text),
                own(7, "triage-2.md", &c),
            ];
            let chosen = select("7b", &comments, "bot");
            assert_eq!(chosen.files["triage-2.md"], b, "{file}");
            let skipped: Vec<&String> = chosen
                .skipped
                .iter()
                .filter(|line| line.contains("triage-2.md"))
                .collect();
            assert_eq!(
                skipped,
                [
                    "skipped triage-2.md comment 1: not in its file's form",
                    "skipped triage-2.md comment 2: a later post of the file counts",
                    "skipped triage-2.md comment 5: not in its file's form",
                    "skipped triage-2.md comment 7: an earlier comment of the name counts",
                ]
            );
            // Back to an earlier text before the use, it is posted again.
            let sent = |text: &str| {
                compose_protocol_two_comment("7b", "triage-2.md", "x", text).expect("body")
            };
            let there = |text: &str, comments: &[IdComment]| {
                triage_there("7b", "triage-2.md", &sent(text), comments, "bot", false)
            };
            assert_eq!(there(&a, &comments[..5]), Ok(false));
            assert_eq!(there(&b, &comments), Ok(true));
            let refused = there(&c, &comments);
            assert!(refused.is_err_and(|why| why.starts_with("comment 4 of triage-2.md counts")));
            // With none posted before the use, the first in form counts.
            let after = [
                own(1, file, text),
                own(2, "triage-2.md", bad),
                own(3, "triage-2.md", &a),
                own(4, "triage-2.md", &b),
            ];
            assert_eq!(select("7b", &after, "bot").files["triage-2.md"], a);
        }
    }

    /// #9851: once the round used a triage that was never in its form, a later
    /// one counts only with the same items, so no vote changes its finding.
    #[test]
    fn a_late_triage_corrects_only_the_lines_before_the_items() {
        let item = |m: u32, what: &str| {
            format!(
                "## {m}. contested: {what}\nraised: codex-{what}\nseverity: blocking\nfix {m}a (codex-{what}): x\n"
            )
        };
        let items = format!("{}{}", item(1, "1"), item(2, "2"));
        let swapped = format!("{}{}", item(1, "2"), item(2, "1"));
        let older = format!("reviewers: codex,opus\n{swapped}");
        let first = format!("reviewers: codex,opus\n{items}");
        let good = format!("heads: x\nreviewers: codex opus\n\n{items}");
        let swap = format!("reviewers: codex opus\n{swapped}");
        let used = [
            own(1, "triage-2.md", &older),
            own(2, "triage-2.md", &first),
            own(3, "vote-2-1-codex.md", "## 1. keep\nseverity: blocking\n"),
        ];
        let there = |text: &str, comments: &[IdComment]| {
            let sent = compose_protocol_two_comment("7b", "triage-2.md", "x", text).expect("body");
            triage_there("7b", "triage-2.md", &sent, comments, "bot", false)
        };
        assert_eq!(there(&good, &used), Ok(false));
        assert_eq!(
            there(&swap, &used),
            Err(format!("{OTHER_ITEMS}; triage again in a new round"))
        );
        assert_eq!(
            there(&first, &used),
            Err("as the forge keeps it, not in its file's form".to_owned())
        );
        let mut comments = used.to_vec();
        comments.push(own(4, "triage-2.md", &swap));
        assert!(
            !select("7b", &comments, "bot")
                .files
                .contains_key("triage-2.md")
        );
        comments.push(own(5, "triage-2.md", &good));
        comments.push(own(6, "triage-2.md", &swap));
        let chosen = select("7b", &comments, "bot");
        assert_eq!(chosen.files["triage-2.md"], good);
        assert_eq!(
            chosen.skipped,
            [
                "skipped triage-2.md comment 1: not in its file's form".to_owned(),
                "skipped triage-2.md comment 2: not in its file's form".to_owned(),
                format!("skipped triage-2.md comment 4: {OTHER_ITEMS}"),
                format!("skipped triage-2.md comment 6: {OTHER_ITEMS}"),
            ]
        );
    }

    #[test]
    fn a_triage_names_its_round_plainly() {
        assert_eq!(triage_round("triage-12.md"), Some(12));
        for name in [
            "triage-02.md",
            "triage-0.md",
            "triage-+2.md",
            "triage-2-a.md",
        ] {
            assert_eq!(triage_round(name), None, "{name}");
        }
    }

    #[test]
    fn votes_take_the_marker_and_never_a_ballot_after_the_count() {
        let marker = "none: codex failed\n";
        let after_marker = select(
            "7b",
            &[
                own(
                    1,
                    "vote-3-1-codex.md",
                    "## 1. keep: yes\nseverity: blocking\n",
                ),
                own(2, "vote-3-1-codex.md", marker),
            ],
            "bot",
        );
        assert_eq!(after_marker.files["vote-3-1-codex.md"], marker);
        let before_ballots = select(
            "7b",
            &[
                own(1, "vote-3-1-codex.md", marker),
                own(
                    2,
                    "vote-3-1-codex.md",
                    "## 1. keep: yes\nseverity: blocking\n",
                ),
            ],
            "bot",
        );
        assert_eq!(before_ballots.files["vote-3-1-codex.md"], marker);
        let counted = select(
            "7b",
            &[
                own(
                    1,
                    "vote-3-1-codex.md",
                    "## 1. keep: yes\nseverity: blocking\n",
                ),
                own(2, "findings-3.md", "## 1. blocking: a\n"),
                own(3, "vote-3-1-codex.md", marker),
            ],
            "bot",
        );
        assert_eq!(
            counted.files["vote-3-1-codex.md"],
            "## 1. keep: yes\nseverity: blocking\n"
        );
        assert!(counted.skipped[0].contains("posted after the round was counted"));
        let ballots = "## 1. keep\nseverity: blocking\n";
        let formed = select(
            "7b",
            &[
                own(1, "vote-3-1-codex.md", "1 yes\n"),
                own(2, "vote-3-1-codex.md", ballots),
            ],
            "bot",
        );
        assert_eq!(formed.files["vote-3-1-codex.md"], ballots);
        assert_eq!(
            formed.skipped,
            vec!["skipped vote-3-1-codex.md comment 1: not in its file's form".to_owned()]
        );
    }

    #[test]
    fn a_reviewers_findings_may_list_nothing_beside_text() {
        let comments = vec![
            own(1, "findings-2-codex.md", "Codex failed: timeout\n"),
            own(
                2,
                "findings-2-codex.md",
                "heads: abc\nresult: none\nAll good.\n",
            ),
            own(
                3,
                "findings-2-cursor.md",
                "heads: abc\nsettled: 1\nlater: none\nNote.\n",
            ),
            own(4, "findings-2.md", "heads: abc\nresult: none\nAll good.\n"),
        ];
        let chosen = select("7b", &comments, "bot");
        assert_eq!(
            chosen.files["findings-2-codex.md"],
            "heads: abc\nresult: none\nAll good.\n"
        );
        assert!(chosen.files.contains_key("findings-2-cursor.md"));
        assert!(
            !chosen.files.contains_key("findings-2.md"),
            "a compiled list keeps its form"
        );
    }

    #[test]
    fn restore_trusts_only_write_access_and_keeps_present_files() {
        let comment = |author: &str, trusted: bool, file: &str, content: &str| MarkedComment {
            author: author.to_owned(),
            trusted,
            body: compose_comment("7b", file, "x", content).expect("body"),
        };
        let comments = vec![
            comment("bot", true, "findings-1.md", "old\n"),
            comment("bot", true, "findings-1.md", "new\n"),
            comment("stranger", false, "findings-2.md", "forged\n"),
            comment("bot", true, "answers-1.md", "kept?\n"),
            MarkedComment {
                author: "bot".to_owned(),
                trusted: true,
                body: "<!-- implement-epic:7b:junk".to_owned(),
            },
            MarkedComment {
                author: "bot".to_owned(),
                trusted: true,
                body: "unrelated".to_owned(),
            },
        ];
        let restored = restore("7b", &comments, &["answers-1.md".to_owned()]);
        assert_eq!(restored.files.len(), 1);
        assert_eq!(restored.files["findings-1.md"], "new\n");
        assert_eq!(restored.ignored.len(), 2);
        assert!(restored.ignored[0].contains("no write access"));
    }
}
