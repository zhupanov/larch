//! Check the skill's ranked proposals against the collected evidence.
//!
//! The skill writes each proposal as a `## P<n>. <title>` section with five
//! labeled lines:
//!
//! ```text
//! ## P1. <title>
//!
//! Problem: <what goes wrong>
//! Sources: `timeline:<key>`, `anomalies:<key>#A2`
//! Change: `skills/implement-epic/SKILL.md`
//! Effect: <what the change should do>
//! Scope: trend
//! ```
//!
//! Every source must be a known evidence id, at least one must be a session
//! comment, and `Scope` must be `single session` exactly when the session
//! comments cited come from one session. A file with no proposals says
//! `No proposals.` on a line of its own.

use crate::implement_epic::skill_paths::{SKILL_PATHS, is_skill_path};
use std::collections::BTreeSet;

/// The labeled lines every proposal carries, in order.
pub const FIELDS: [&str; 5] = ["Problem", "Sources", "Change", "Effect", "Scope"];

/// The `Scope` of a proposal backed by one session.
pub const SINGLE_SESSION: &str = "single session";
/// The `Scope` of a proposal backed by two or more sessions.
pub const TREND: &str = "trend";
/// The line of a proposals file with nothing to propose.
pub const NO_PROPOSALS: &str = "No proposals.";

/// One proposal's heading and labeled lines.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Proposal {
    /// `0` when the heading's number is malformed.
    number: u32,
    heading: String,
    fields: Vec<(String, String)>,
}

impl Proposal {
    fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// The number of a `## P<n>.` heading, or `0` for a malformed number.
fn heading_number(line: &str) -> Option<u32> {
    let rest = line.strip_prefix("## P")?;
    let (number, _) = rest.split_once('.').unwrap_or((rest, ""));
    Some(number.trim().parse().unwrap_or(0))
}

fn split(text: &str) -> Vec<Proposal> {
    let lines: Vec<&str> = text.lines().collect();
    let fenced = crate::text::balanced_fence_line_indices(&lines);
    let mut proposals: Vec<Proposal> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if fenced.contains(&index) {
            continue;
        }
        if let Some(number) = heading_number(line) {
            proposals.push(Proposal {
                number,
                heading: line.trim().to_owned(),
                fields: Vec::new(),
            });
            continue;
        }
        if let Some(proposal) = proposals.last_mut()
            && let Some((key, value)) = line.split_once(':')
            && FIELDS.contains(&key.trim())
            && proposal.field(key.trim()).is_none()
        {
            proposal
                .fields
                .push((key.trim().to_owned(), value.trim().to_owned()));
        }
    }
    proposals
}

/// The ids a `Sources` line names: backticked or comma-separated words.
#[must_use]
pub fn source_ids(line: &str) -> Vec<String> {
    line.split(',')
        .map(|item| item.trim().trim_matches('`').trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect()
}

/// The session key a session-comment id cites, if it cites one.
#[must_use]
pub fn cited_session(id: &str) -> Option<&str> {
    let rest = ["timeline:", "anomalies:", "costs:"]
        .iter()
        .find_map(|prefix| id.strip_prefix(prefix))?;
    let key = rest.split('#').next().unwrap_or(rest);
    super::is_session_key(key).then_some(key)
}

/// The path a word of prose holds: the word without the brackets, quote marks
/// and punctuation around it, and without a `:<line>` or `#<anchor>` tail.
fn path_of(word: &str) -> &str {
    let quote = |c: char| matches!(c, '"' | '\'' | '“' | '”' | '‘' | '’');
    let path = word
        .trim_start_matches(|c| c == '(' || quote(c))
        .trim_end_matches(|c| matches!(c, ')' | '.' | ';' | ':' | '!' | '?') || quote(c));
    let path = path.split_once('#').map_or(path, |(path, _)| path);
    match path.rsplit_once(':') {
        Some((path, line))
            if line
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'-') =>
        {
            path
        }
        _ => path,
    }
}

fn names_change(line: &str) -> bool {
    line.split(|c: char| c.is_whitespace() || c == '`' || c == ',')
        .any(|word| is_skill_path(path_of(word)))
}

/// Check a proposals file. `known` holds every citable evidence id.
///
/// # Errors
/// Lists every fault found, one per entry.
pub fn check(text: &str, known: &BTreeSet<String>) -> Result<usize, Vec<String>> {
    let proposals = split(text);
    let mut faults = Vec::new();
    if proposals.is_empty() {
        if text.lines().any(|line| line.trim() == NO_PROPOSALS) {
            return Ok(0);
        }
        return Err(vec![format!(
            "no `## P<n>.` proposal and no `{NO_PROPOSALS}` line"
        )]);
    }
    for (index, proposal) in proposals.iter().enumerate() {
        let expected = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let name = format!("P{expected}");
        if proposal.number != expected {
            faults.push(format!(
                "`{}` is out of order: expected `## {name}.`",
                proposal.heading
            ));
        }
        for field in FIELDS {
            if proposal.field(field).is_none_or(str::is_empty) {
                faults.push(format!("{name} has no `{field}:` line"));
            }
        }
        let sources = source_ids(proposal.field("Sources").unwrap_or(""));
        for id in &sources {
            if !known.contains(id) {
                faults.push(format!("{name} cites `{id}`, which is not in the evidence"));
            }
        }
        let sessions: BTreeSet<&str> = sources
            .iter()
            .filter(|id| known.contains(*id))
            .filter_map(|id| cited_session(id))
            .collect();
        if sessions.is_empty() {
            faults.push(format!(
                "{name} cites no session comment (`timeline:`, `anomalies:`, or `costs:`)"
            ));
        }
        let scope = proposal.field("Scope").unwrap_or("").trim_end_matches('.');
        let wanted = if sessions.len() == 1 {
            SINGLE_SESSION
        } else {
            TREND
        };
        if !sessions.is_empty() && !scope.eq_ignore_ascii_case(wanted) {
            faults.push(format!(
                "{name} cites {} session(s), so its scope is `{wanted}`, not `{scope}`",
                sessions.len()
            ));
        }
        if let Some(change) = proposal.field("Change")
            && !change.is_empty()
            && !names_change(change)
        {
            faults.push(format!(
                "{name}'s change names no path under {}",
                SKILL_PATHS.join(", ")
            ));
        }
    }
    if faults.is_empty() {
        Ok(proposals.len())
    } else {
        Err(faults)
    }
}
