//! `review-cli`: a reviewer's answer (#9180).
//!
//! The pure half: the answer between its markers, its `heads:` line checked
//! against the staged heads, the three grammars (a review, a discussion
//! vote, a check) with their fault texts, a vote's reasonless ballot made
//! whole, and the file each answer is written as. The CLI calls the
//! reviewer, takes the round lock, writes the file and posts it.

use super::{
    is_token,
    panel_pins::Role,
    reviewed::two_heads_lines,
    settle::{Choice, choice, sections, severity, value},
};
use std::collections::{BTreeMap, BTreeSet};

/// The line that opens an answer.
pub const OPEN: &str = "<<<IMPLEMENT-EPIC-ANSWER";

/// The line that closes an answer.
pub const CLOSE: &str = "IMPLEMENT-EPIC-ANSWER>>>";

/// The reason a ballot given with its kind alone is written with.
pub const NO_REASON: &str = "no reason given";

/// What a role's answer is checked against.
pub enum Grammar<'a> {
    Review,
    Vote(VoteGround<'a>),
    Check(CheckGround<'a>),
}

/// A discussion vote's ground: its round, its thread, and the step's vote
/// files an `amend <m>.<j>.<party>` names.
pub struct VoteGround<'a> {
    /// The discussion round `k`, 1 or 2.
    pub round: u32,
    pub thread: &'a str,
    /// The text of a party's vote of discussion round `j`, by `(j, party)`;
    /// the party is a safe name.
    pub vote: &'a dyn Fn(u32, &str) -> Option<String>,
}

/// A check's ground: the findings staged, the staged `highest`, and the
/// command's own CLI when it checks for another reviewer.
pub struct CheckGround<'a> {
    pub findings: &'a str,
    pub highest: u32,
    pub checked_by: Option<&'a str>,
}

/// The file a call writes: `findings-<n>-<reviewer>.md` for a review or
/// check, `vote-<n>-<k>-<cli>.md` for a vote.
#[must_use]
pub fn file_name(role: Role, round: &str, reviewer: &str) -> String {
    match role {
        Role::Discuss => format!("vote-{round}-{reviewer}.md"),
        Role::Review | Role::Check => format!("findings-{round}-{reviewer}.md"),
    }
}

/// [`checked_text`], its fault as the owner reads it.
///
/// # Errors
/// As [`checked_text`].
pub fn file_text(
    answer: &str,
    heads: &[Option<String>],
    grammar: &Grammar<'_>,
) -> Result<String, String> {
    checked_text(answer, heads, grammar).map_err(|fault| fault.to_string())
}

/// The text a checked answer is written as: its `heads:` line with the full
/// staged heads, a check's own `checked by:` line, then the answer with its
/// counts lines dropped and a reasonless ballot made whole.
///
/// # Errors
/// Names every fault of the markers, the heads, the counts and the role's
/// grammar, the grammar's faults separated by `; `, and a second `heads:` line
/// before a review's or check's first finding.
pub fn checked_text(
    answer: &str,
    heads: &[Option<String>],
    grammar: &Grammar<'_>,
) -> Result<String, Fault> {
    marked_text(answer, heads, grammar).map_err(Fault::new)
}

fn marked_text(
    answer: &str,
    heads: &[Option<String>],
    grammar: &Grammar<'_>,
) -> Result<String, String> {
    let lines = between_markers(answer)?;
    check_heads(lines[0], heads)?;
    let Some((last, body)) = lines[1..].split_last() else {
        return Err("no counts line: the answer ends at its heads line".to_owned());
    };
    let mut file = vec![format!("heads: {}", staged(heads))];
    let written = match grammar {
        Grammar::Review => review(body, last),
        Grammar::Vote(ground) => vote(body, last, ground),
        Grammar::Check(ground) => {
            if let Some(cli) = ground.checked_by {
                file.push(format!("checked by: {cli}"));
            }
            check(body, last, ground)
        }
    }
    .map_err(|faults| faults.join("; "))?;
    let start = written.iter().position(|line| !line.trim().is_empty());
    let end = written.iter().rposition(|line| !line.trim().is_empty());
    if let (Some(start), Some(end)) = (start, end) {
        file.extend(written[start..=end].iter().cloned());
    }
    let mut text = file.join("\n");
    text.push('\n');
    if !matches!(grammar, Grammar::Vote(_)) && two_heads_lines(&text) {
        return Err("two `heads:` lines before the first finding".to_owned());
    }
    Ok(text)
}

/// The staged heads as an answer's `heads:` line gives them.
fn staged(heads: &[Option<String>]) -> String {
    heads
        .iter()
        .map(|head| head.as_deref().unwrap_or("-"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The marks around text a fault quotes from an answer, taken out before the
/// fault is shown.
const QUOTE: [char; 2] = ['\u{2}', '\u{3}'];

/// Most characters of a correction.
const CORRECTION_CHARS: usize = 600;

/// At most 120 characters of an answer's own text, marked as its own, so a
/// correction can leave it out.
pub(super) fn quoted(text: &str) -> String {
    format!("{}{}{}", QUOTE[0], clip(text).replace(QUOTE, ""), QUOTE[1])
}

/// Why an answer was refused: the checker's words, and the answer's text
/// they quote.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fault(String);

impl std::fmt::Display for Fault {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&shown(&self.0))
    }
}

impl Fault {
    pub(super) const fn new(marked: String) -> Self {
        Self(marked)
    }

    /// The checker's own words, on one line and bounded, `…` where they
    /// quote the answer: what a retry may be told (#9783).
    #[must_use]
    pub fn correction(&self) -> String {
        let mut text = String::new();
        let mut within = false;
        for character in self.0.chars() {
            if character == QUOTE[0] {
                within = true;
                text.push('…');
            } else if character == QUOTE[1] {
                within = false;
            } else if !within {
                text.push(if character.is_control() {
                    ' '
                } else {
                    character
                });
            }
        }
        if text.chars().count() > CORRECTION_CHARS {
            text = text.chars().take(CORRECTION_CHARS).collect();
            text.push('…');
        }
        text
    }
}

/// A fault as the owner reads it, the answer's text in it unmarked.
fn shown(marked: &str) -> String {
    marked.replace(QUOTE, "")
}

/// At most 120 characters of a line, for a fault text.
pub(crate) fn clip(line: &str) -> String {
    line.chars().take(120).collect()
}

/// The lines of the last block between the markers, blank lines around it
/// dropped.
pub(crate) fn between_markers(answer: &str) -> Result<Vec<&str>, String> {
    between(answer, OPEN, CLOSE)
}

/// The lines of the last block between a line `opening` and a line
/// `closing`, blank lines around it dropped.
///
/// # Errors
/// Refuses an answer with no such block, or an empty one.
pub(crate) fn between<'a>(
    answer: &'a str,
    opening: &str,
    closing: &str,
) -> Result<Vec<&'a str>, String> {
    let lines: Vec<&str> = answer.lines().collect();
    let is = |line: &str, marker: &str| line.trim_end_matches([' ', '\r']) == marker;
    let Some(close) = lines.iter().rposition(|line| is(line, closing)) else {
        return Err(format!("no markers: no line `{closing}` in the answer"));
    };
    let Some(open) = lines[..close].iter().rposition(|line| is(line, opening)) else {
        return Err(format!(
            "no markers: no line `{opening}` before the last `{closing}`"
        ));
    };
    let inner: Vec<&str> = lines[open + 1..close]
        .iter()
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    let start = inner.iter().position(|line| !line.trim().is_empty());
    let end = inner.iter().rposition(|line| !line.trim().is_empty());
    match (start, end) {
        (Some(start), Some(end)) => Ok(inner[start..=end].to_vec()),
        _ => Err("an empty answer between the markers".to_owned()),
    }
}

/// The `heads:` line: one head per PR in order, each the staged head or a
/// prefix of it of at least 7 hex characters, `-` for a merged PR's.
fn check_heads(line: &str, heads: &[Option<String>]) -> Result<(), String> {
    let Some(given) = line.strip_prefix("heads:") else {
        return Err(format!(
            "no heads line: the answer's first line is `{}`",
            quoted(line)
        ));
    };
    let given = given.trim();
    let parts: Vec<&str> = given.split(',').map(str::trim).collect();
    let same = parts.len() == heads.len()
        && parts.iter().zip(heads).all(|(part, head)| {
            head.as_ref().map_or_else(
                || *part == "-",
                |head| {
                    part.len() >= 7
                        && part.bytes().all(|byte| byte.is_ascii_hexdigit())
                        && head.starts_with(&part.to_ascii_lowercase())
                },
            )
        });
    if same {
        Ok(())
    } else {
        Err(format!(
            "heads {} differ from the staged ones, {}",
            quoted(given),
            staged(heads)
        ))
    }
}

/// A count: digits.
pub(crate) fn count(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// A number written plainly: digits with no leading zero, 1 or more.
pub(crate) fn plain(text: &str) -> Option<u32> {
    if text.starts_with('0') {
        return None;
    }
    count(text)
}

/// `blocking: <b>   not blocking: <nb>`.
fn finding_counts(line: &str) -> Option<(u32, u32)> {
    match line.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["blocking:", blocking, "not", "blocking:", not_blocking] => {
            Some((count(blocking)?, count(not_blocking)?))
        }
        _ => None,
    }
}

/// `keep: <a>   drop: <b>   amend: <c>`.
fn vote_counts(line: &str) -> Option<[u32; 3]> {
    match line.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["keep:", keep, "drop:", drop, "amend:", amend] => {
            Some([count(keep)?, count(drop)?, count(amend)?])
        }
        _ => None,
    }
}

fn no_counts(last: &str, want: &str) -> Vec<String> {
    vec![format!(
        "no counts line: the answer's last line is `{}`, not `{want}`",
        quoted(last)
    )]
}

/// A finding's heading `## <i>. blocking: …` or `## <i>. not blocking: …`:
/// its number as written, whether it is blocking, and its text.
fn finding_heading(line: &str) -> Option<(&str, bool, &str)> {
    let (number, rest) = line.strip_prefix("## ")?.split_once(". ")?;
    if let Some(text) = rest.strip_prefix("blocking: ") {
        return Some((number, true, text));
    }
    rest.strip_prefix("not blocking: ")
        .map(|text| (number, false, text))
}

fn neither(line: &str) -> String {
    format!(
        "`{}` is a heading of neither kind: want `## <i>. blocking: …` or `## <i>. not blocking: …`",
        quoted(line)
    )
}

fn counts_differ(given: (u32, u32), headings: (u32, u32)) -> String {
    format!(
        "counts blocking: {} not blocking: {} differ from the headings, blocking: {} not blocking: {}",
        given.0, given.1, headings.0, headings.1
    )
}

/// Rule 3: findings numbered `1, 2, …` in turn, or `result: none` alone.
fn review(body: &[&str], last: &str) -> Result<Vec<String>, Vec<String>> {
    let given = finding_counts(last)
        .ok_or_else(|| no_counts(last, "blocking: <b>   not blocking: <nb>"))?;
    let mut faults = Vec::new();
    let mut headings = (0, 0);
    let mut findings = 0;
    let mut none = false;
    for line in body {
        if line.trim() == "result: none" {
            none = true;
        } else if line.starts_with("## ") {
            let Some((number, blocking, _)) = finding_heading(line) else {
                faults.push(neither(line));
                continue;
            };
            findings += 1;
            if plain(number) != Some(findings) {
                faults.push(format!(
                    "`{}` is numbered out of turn: finding {findings} is due",
                    quoted(line)
                ));
            }
            if blocking {
                headings.0 += 1;
            } else {
                headings.1 += 1;
            }
        }
    }
    if none && findings > 0 {
        faults.push(format!("`result: none` beside {findings} findings"));
    }
    if !none && findings == 0 && faults.is_empty() {
        faults.push("no finding and no `result: none` line".to_owned());
    }
    if given != headings {
        faults.push(counts_differ(given, headings));
    }
    if faults.is_empty() {
        Ok(body.iter().map(|line| (*line).to_owned()).collect())
    } else {
        Err(faults)
    }
}

/// A check's open or new finding, by its heading's ending.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Ending {
    Open,
    New,
}

fn ending(text: &str) -> Option<Ending> {
    let text = text.trim_end();
    if text.ends_with("(new)") {
        return Some(Ending::New);
    }
    let start = text.rfind("(open after round ")?;
    let round = text[start + "(open after round ".len()..].strip_suffix(')')?;
    plain(round).map(|_| Ending::Open)
}

/// The findings a check is given: each number and whether it is blocking.
fn checked(findings: &str) -> BTreeMap<u32, bool> {
    findings
        .lines()
        .filter_map(finding_heading)
        .filter_map(|(number, blocking, _)| Some((plain(number)?, blocking)))
        .collect()
}

/// A check's `settled:` or `later:` value: `none`, or numbers.
fn number_list(key: &str, value: &str, faults: &mut Vec<String>) -> BTreeSet<u32> {
    let value = value.trim();
    if value == "none" {
        return BTreeSet::new();
    }
    let numbers: Option<BTreeSet<u32>> = value.split(',').map(|part| plain(part.trim())).collect();
    numbers.unwrap_or_else(|| {
        faults.push(format!(
            "`{key} {}` is neither `none` nor numbers",
            quoted(value)
        ));
        BTreeSet::new()
    })
}

/// A check's lines above its first heading: its `settled:` and `later:`
/// values, and the lines kept, an answer's own `checked by:` dropped.
struct Preamble {
    settled: BTreeSet<u32>,
    later: BTreeSet<u32>,
    kept: Vec<String>,
}

fn preamble(lines: &[&str], faults: &mut Vec<String>) -> Preamble {
    let mut values: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut kept = Vec::new();
    for line in lines {
        if line.starts_with("checked by:") {
            continue;
        }
        if let Some(key) = ["settled:", "later:"]
            .into_iter()
            .find(|key| line.starts_with(key))
        {
            values.entry(key).or_default().push(&line[key.len()..]);
        }
        kept.push((*line).to_owned());
    }
    let mut list = |key: &'static str| match values.get(key).map(Vec::as_slice) {
        Some([value]) => number_list(key, value, faults),
        Some(_) => {
            faults.push(format!("two `{key}` lines"));
            BTreeSet::new()
        }
        None => {
            faults.push(format!("no `{key}` line"));
            BTreeSet::new()
        }
    };
    let settled = list("settled:");
    let later = list("later:");
    Preamble {
        settled,
        later,
        kept,
    }
}

/// A check's headings: each finding open or new, numbered past the one
/// before. Returns the open numbers, each with whether its heading is
/// blocking, and the headings' counts.
fn check_headings(
    lines: &[&str],
    highest: u32,
    faults: &mut Vec<String>,
) -> (BTreeMap<u32, bool>, (u32, u32)) {
    let mut open = BTreeMap::new();
    let mut headings = (0, 0);
    let mut last = 0;
    for line in lines.iter().filter(|line| line.starts_with("## ")) {
        let Some((number, blocking, text)) = finding_heading(line) else {
            faults.push(neither(line));
            continue;
        };
        if blocking {
            headings.0 += 1;
        } else {
            headings.1 += 1;
        }
        let Some(number) = plain(number) else {
            faults.push(format!("`{}` has no finding number", quoted(line)));
            continue;
        };
        if number == last {
            faults.push(format!("finding {number} has two headings"));
        } else if number < last {
            faults.push(format!(
                "finding {number} comes after {last}: give the findings in ascending order"
            ));
        }
        last = last.max(number);
        match ending(text) {
            Some(Ending::Open) => {
                open.insert(number, blocking);
            }
            Some(Ending::New) if number <= highest => faults.push(format!(
                "new finding {number} is at or below the staged highest, {highest}"
            )),
            Some(Ending::New) => {}
            None => faults.push(format!(
                "`{}` ends with neither `(open after round <r>)` nor `(new)`",
                quoted(line)
            )),
        }
    }
    (open, headings)
}

const fn severity_name(blocking: bool) -> &'static str {
    if blocking { "blocking" } else { "not blocking" }
}

/// Why a check may not hold finding `number` open as `blocking`, when it was
/// `given` with another severity.
pub(super) fn open_fault(number: u32, blocking: bool, given: bool) -> Option<String> {
    (given != blocking).then(|| {
        format!(
            "open finding {number} is {}, but was given {}: an open finding keeps its severity",
            severity_name(blocking),
            severity_name(given)
        )
    })
}

/// Why a check may not leave finding `number`, given as `blocking`, for later.
pub(super) fn later_fault(number: u32, blocking: bool) -> Option<String> {
    blocking.then(|| format!("`later:` holds finding {number}, which is blocking"))
}

/// A check's file as `review-cli` wrote it, `findings-<m>-<cli>.md` (#9188):
/// its `heads:` line, then the check's grammar against `ground`, with
/// `blocking` and `not_blocking` the counts its dropped counts line gave.
///
/// # Errors
/// Names every fault, each on its own.
pub fn check_written(
    text: &str,
    ground: &CheckGround<'_>,
    blocking: u32,
    not_blocking: u32,
) -> Result<(), Vec<String>> {
    let lines: Vec<&str> = text
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    let start = lines.iter().position(|line| !line.trim().is_empty());
    let Some(first) = start.filter(|start| lines[*start].starts_with("heads:")) else {
        return Err(vec![format!(
            "no heads line: the file's first line is `{}`",
            clip(start.map_or("", |start| lines[start]))
        )]);
    };
    let counts = format!("blocking: {blocking}   not blocking: {not_blocking}");
    check(&lines[first + 1..], &counts, ground)
        .map(drop)
        .map_err(|faults| faults.iter().map(|fault| shown(fault)).collect())
}

/// Rule 5: `settled:` and `later:`, then each open and new finding.
fn check(body: &[&str], last: &str, ground: &CheckGround<'_>) -> Result<Vec<String>, Vec<String>> {
    let given = finding_counts(last)
        .ok_or_else(|| no_counts(last, "blocking: <b>   not blocking: <nb>"))?;
    let mut faults = Vec::new();
    let first = body
        .iter()
        .position(|line| line.starts_with("## "))
        .unwrap_or(body.len());
    let lists = preamble(&body[..first], &mut faults);
    let (open, headings) = check_headings(&body[first..], ground.highest, &mut faults);
    let findings = checked(ground.findings);
    for (key, list) in [("settled:", &lists.settled), ("later:", &lists.later)] {
        for number in list.iter().filter(|number| !findings.contains_key(number)) {
            faults.push(format!(
                "`{key}` names {number}, which is no finding checked"
            ));
        }
    }
    for (number, blocking) in &open {
        match findings.get(number) {
            None => faults.push(format!(
                "finding {number} is headed `(open after round …)`, but it is no finding checked"
            )),
            Some(given) => faults.extend(open_fault(*number, *blocking, *given)),
        }
    }
    for (number, blocking) in &findings {
        let given = [&lists.settled, &lists.later]
            .iter()
            .filter(|set| set.contains(number))
            .count()
            + usize::from(open.contains_key(number));
        if given == 0 {
            faults.push(format!(
                "finding {number} checked has no disposition: give it in `settled:`, `later:` or open"
            ));
        } else if given > 1 {
            faults.push(format!("finding {number} is given two dispositions"));
        }
        if lists.later.contains(number) {
            faults.extend(later_fault(*number, *blocking));
        }
    }
    if given != headings {
        faults.push(counts_differ(given, headings));
    }
    if !faults.is_empty() {
        return Err(faults);
    }
    let mut lines = lists.kept;
    lines.extend(body[first..].iter().map(|line| (*line).to_owned()));
    Ok(lines)
}

/// A ballot kind's counts: keep, drop, amend.
const fn choice_counts(choice: &Choice) -> [u32; 3] {
    match choice {
        Choice::Keep => [1, 0, 0],
        Choice::Drop => [0, 1, 0],
        Choice::Amend(_) | Choice::New => [0, 0, 1],
    }
}

/// One ballot: its item, kind, whole heading, the lines under it, and its
/// own counts lines.
struct Ballot<'a> {
    item: u32,
    choice: Choice,
    heading: String,
    lines: Vec<&'a str>,
    counts: Vec<&'a str>,
}

/// `## <m>. keep|drop|amend <id>|amend new[: <reason>]`: its item, kind and
/// whole heading, a reasonless one given [`NO_REASON`].
fn ballot_heading(line: &str) -> Result<(u32, Choice, String), String> {
    let no_kind = || {
        format!(
            "`{}` is a ballot of no kind: want `## <m>. keep|drop|amend <fix id>|amend new: <reason>`",
            quoted(line)
        )
    };
    let (item, rest) = line
        .strip_prefix("## ")
        .and_then(|rest| rest.split_once(". "))
        .ok_or_else(no_kind)?;
    let Some(item) = plain(item) else {
        return Err(if count(item).is_some() {
            format!("`{}` numbers its item with a leading zero", quoted(line))
        } else {
            no_kind()
        });
    };
    let (head, reason) = rest.split_once(':').unwrap_or((rest, ""));
    let choice = choice(head).map_err(|_| no_kind())?;
    let heading = if reason.trim().is_empty() {
        format!("## {item}. {}: {NO_REASON}", head.trim())
    } else {
        line.to_owned()
    };
    Ok((item, choice, heading))
}

/// A vote's ballots, the lines above the first, and the faults of their
/// headings.
fn ballots<'a>(lines: &[&'a str], faults: &mut Vec<String>) -> (Vec<&'a str>, Vec<Ballot<'a>>) {
    let above = lines
        .iter()
        .take_while(|line| !line.starts_with("## "))
        .copied()
        .collect();
    let mut ballots = Vec::new();
    for section in sections(lines.iter().copied()) {
        match ballot_heading(section.heading) {
            Ok((item, choice, heading)) => {
                let (counts, lines) = section
                    .lines
                    .into_iter()
                    .partition(|line| vote_counts(line).is_some());
                ballots.push(Ballot {
                    item,
                    choice,
                    heading,
                    lines,
                    counts,
                });
            }
            Err(fault) => faults.push(fault),
        }
    }
    (above, ballots)
}

/// A ballot's `severity:`, and an `amend new`'s `fix:`.
fn ballot_lines(ballot: &Ballot<'_>, faults: &mut Vec<String>) {
    let item = ballot.item;
    let value = |key: &str| value(&ballot.lines, key);
    if value("severity:").and_then(severity).is_none() {
        faults.push(format!(
            "item {item}'s ballot has no `severity: blocking` or `severity: not blocking` line"
        ));
    }
    if ballot.choice == Choice::New && value("fix:").is_none_or(str::is_empty) {
        faults.push(format!("item {item}'s `amend new` has no `fix:` line"));
    }
}

/// Whether a vote file is in its form: a failed party's marker, or ballots
/// each with a kind, a severity, and an `amend new`'s `fix:`, one per item.
#[must_use]
pub fn vote_in_form(text: &str) -> bool {
    if super::rounds::is_marker_vote(text) {
        return true;
    }
    let lines: Vec<&str> = text.lines().collect();
    let mut faults = Vec::new();
    let (_, ballots) = ballots(&lines, &mut faults);
    let mut items = BTreeSet::new();
    let mut once = true;
    for ballot in &ballots {
        ballot_lines(ballot, &mut faults);
        once &= items.insert(ballot.item);
    }
    once && faults.is_empty() && !ballots.is_empty()
}

/// Whether a discussion thread is in its form: it holds a numbered item.
#[must_use]
pub fn thread_in_form(text: &str) -> bool {
    !thread_items(text).is_empty()
}

/// A discussion thread's items, each with the fix ids listed under it.
fn thread_items(thread: &str) -> BTreeMap<u32, BTreeSet<String>> {
    let mut items: BTreeMap<u32, BTreeSet<String>> = BTreeMap::new();
    for section in sections(thread.lines()) {
        let Some(item) = section.heading[3..]
            .split_once(". ")
            .and_then(|(item, _)| plain(item))
        else {
            continue;
        };
        let ids = items.entry(item).or_default();
        for rest in section
            .lines
            .iter()
            .filter_map(|line| line.strip_prefix("fix "))
        {
            let id: String = rest
                .chars()
                .take_while(|character| !matches!(character, ' ' | '(' | ':'))
                .collect();
            if !id.is_empty() {
                ids.insert(id);
            }
        }
    }
    items
}

/// Whether `<m>.<j>.<party>` names an `amend new` of that party on item `m`
/// in discussion round `j`: this round or round 1.
fn proposed(id: &str, item: u32, ground: &VoteGround<'_>) -> Result<(), String> {
    let mut fields = id.splitn(3, '.');
    let (Some(m), Some(j), Some(party)) = (fields.next(), fields.next(), fields.next()) else {
        return Err(format!(
            "item {item}'s amend names {}, no fix id",
            quoted(id)
        ));
    };
    let (Some(m), Some(j)) = (plain(m), plain(j)) else {
        return Err(format!(
            "item {item}'s amend names {}, whose numbers are not written plainly",
            quoted(id)
        ));
    };
    let in_round = j == 1 || j == ground.round;
    if m != item || !in_round || !is_token(party) {
        return Err(format!(
            "item {item}'s amend names {}, which no vote of this item's rounds can propose",
            quoted(id)
        ));
    }
    let holds = (ground.vote)(j, party).is_some_and(|text| {
        let lines: Vec<&str> = text.lines().collect();
        let (_, ballots) = ballots(&lines, &mut Vec::new());
        ballots.iter().any(|ballot| {
            ballot.item == item
                && ballot.choice == Choice::New
                && ballot.lines.iter().any(|line| {
                    line.strip_prefix("fix:")
                        .is_some_and(|fix| !fix.trim().is_empty())
                })
        })
    });
    if holds {
        Ok(())
    } else {
        Err(format!(
            "item {item}'s amend names {}, but {}'s vote of discussion round {j} holds no `amend new` on item {item}",
            quoted(id),
            quoted(party)
        ))
    }
}

/// Each ballot's amend names a fix its item lists in the thread, and a
/// party's `amend new` that party's vote holds.
fn check_amends(
    ballots: &[Ballot<'_>],
    items: &BTreeMap<u32, BTreeSet<String>>,
    ground: &VoteGround<'_>,
    faults: &mut Vec<String>,
) {
    for ballot in ballots {
        let Choice::Amend(id) = &ballot.choice else {
            continue;
        };
        let item = ballot.item;
        if id.contains('.')
            && let Err(fault) = proposed(id, item, ground)
        {
            faults.push(fault);
            continue;
        }
        if items.get(&item).is_some_and(|ids| !ids.contains(id)) {
            faults.push(format!(
                "item {item}'s amend names {}, which the thread lists not under item {item}",
                quoted(id)
            ));
        }
    }
}

/// The ballots' own counts lines, each checked against its ballot. `None`
/// when no ballot has one, so `last` is the total; else whether `last` is
/// the last ballot's own line, since every ballot but the last has one.
fn own_counts<'a>(
    ballots: &mut [Ballot<'a>],
    last: &'a str,
    faults: &mut Vec<String>,
) -> Option<bool> {
    let with = ballots
        .iter()
        .filter(|ballot| !ballot.counts.is_empty())
        .count();
    if with == 0 {
        return None;
    }
    let taken = if with + 1 == ballots.len()
        && let Some(final_ballot) = ballots.last_mut()
        && final_ballot.counts.is_empty()
    {
        final_ballot.counts.push(last);
        true
    } else {
        false
    };
    for ballot in ballots.iter() {
        let item = ballot.item;
        match ballot.counts.as_slice() {
            [] => faults.push(format!(
                "item {item}'s ballot has no counts line, where other ballots have one"
            )),
            [line] => {
                let want = choice_counts(&ballot.choice);
                if vote_counts(line) != Some(want) {
                    faults.push(format!(
                        "item {item}'s counts line `{}` is not its ballot's: want keep: {} drop: {} amend: {}",
                        quoted(line),
                        want[0],
                        want[1],
                        want[2]
                    ));
                }
            }
            _ => faults.push(format!("item {item}'s ballot has two counts lines")),
        }
    }
    Some(taken)
}

/// Rule 4: one ballot per item of the thread.
fn vote(body: &[&str], last: &str, ground: &VoteGround<'_>) -> Result<Vec<String>, Vec<String>> {
    let given =
        vote_counts(last).ok_or_else(|| no_counts(last, "keep: <a>   drop: <b>   amend: <c>"))?;
    let mut faults = Vec::new();
    let (above, mut ballots) = ballots(body, &mut faults);
    if above.iter().any(|line| vote_counts(line).is_some()) {
        faults.push("a counts line before any ballot".to_owned());
    }
    let items = thread_items(ground.thread);
    if items.is_empty() {
        faults.push("the thread holds no item".to_owned());
    }
    let mut seen = BTreeSet::new();
    let mut tally = [0; 3];
    for ballot in &ballots {
        ballot_lines(ballot, &mut faults);
        if !seen.insert(ballot.item) {
            faults.push(format!("two ballots for item {}", ballot.item));
        } else if !items.is_empty() && !items.contains_key(&ballot.item) {
            faults.push(format!(
                "a ballot for item {}, which the thread holds not",
                ballot.item
            ));
        }
        for (total, one) in tally.iter_mut().zip(choice_counts(&ballot.choice)) {
            *total += one;
        }
    }
    for item in items.keys().filter(|item| !seen.contains(item)) {
        faults.push(format!("no ballot for item {item} of the thread"));
    }
    check_amends(&ballots, &items, ground, &mut faults);
    let last_is_own = own_counts(&mut ballots, last, &mut faults).unwrap_or(false);
    if !last_is_own && given != tally {
        faults.push(format!(
            "counts keep: {} drop: {} amend: {} differ from the ballots, keep: {} drop: {} amend: {}",
            given[0], given[1], given[2], tally[0], tally[1], tally[2]
        ));
    }
    if !faults.is_empty() {
        return Err(faults);
    }
    let mut lines: Vec<String> = above.iter().map(|line| (*line).to_owned()).collect();
    for ballot in ballots {
        lines.push(ballot.heading);
        lines.extend(ballot.lines.iter().map(|line| (*line).to_owned()));
    }
    Ok(lines)
}

#[cfg(test)]
mod tests;
