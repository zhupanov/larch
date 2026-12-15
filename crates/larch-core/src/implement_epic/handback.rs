//! Hand-backs (section 8): the owner's report and its recording in one
//! operation, and the workers' counts checked against their files.
//!
//! A hand-back is untrusted text in a fixed `key: value` form. It is checked
//! whole before anything changes; any fault changes nothing.

use super::ops::{Effect, Op, RunLists, apply, remove};
use super::table::{Review, StateTable, WaitingKind, WaitingRow, is_change_ref, is_sha};
use std::collections::{BTreeMap, BTreeSet};

/// An owner's verdict.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    Merged,
    ReviewRequired,
    Agreed,
    Escalate,
    More,
    AlreadyDone,
}

impl Verdict {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "merged" => Self::Merged,
            "review-required" => Self::ReviewRequired,
            "agreed" => Self::Agreed,
            "escalate" => Self::Escalate,
            "more" => Self::More,
            "already-done" => Self::AlreadyDone,
            _ => return None,
        })
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Merged => "merged",
            Self::ReviewRequired => "review-required",
            Self::Agreed => "agreed",
            Self::Escalate => "escalate",
            Self::More => "more",
            Self::AlreadyDone => "already-done",
        }
    }
}

/// The escalation kinds an owner may raise.
pub const ESCALATION_KINDS: [&str; 4] = ["disputed", "question", "infra", "stuck"];

/// A validated owner hand-back.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwnerHandback {
    pub step: String,
    pub verdict: Verdict,
    pub mr: Vec<String>,
    pub head: Vec<String>,
    pub merged: Vec<String>,
    pub landing: Option<String>,
    pub done_by: Option<String>,
    pub red_after: u32,
    pub rounds: u32,
    pub blocking: Option<u32>,
    pub other: Option<u32>,
    pub capped: u32,
    pub escalate: Vec<String>,
    pub found: Vec<String>,
}

const SINGLE_KEYS: [&str; 12] = [
    "step",
    "verdict",
    "mr",
    "head",
    "merged",
    "landing",
    "done_by",
    "red_after",
    "rounds",
    "blocking",
    "other",
    "capped",
];

/// Single keys, escalations, and found lines.
type Fields = (BTreeMap<String, String>, Vec<String>, Vec<String>);

/// Split `key: value` lines: single keys once each, `escalate` and `found`
/// any number of times. Blank lines are skipped.
fn key_values(text: &str) -> Result<Fields, String> {
    let (single, mut repeated) = split_keys(text, &SINGLE_KEYS, &["escalate", "found"])?;
    let escalate = repeated.remove("escalate").unwrap_or_default();
    let found = repeated.remove("found").unwrap_or_default();
    Ok((single, escalate, found))
}

/// Single and repeated keys' values.
type Split = (BTreeMap<String, String>, BTreeMap<String, Vec<String>>);

/// Split `key: value` lines, each value's copied annotation dropped:
/// `single` keys once each and all of them, `repeated` keys any number of
/// times, `none` meaning no line.
///
/// # Errors
/// Names a line that is not `key: value`, an unknown or duplicate key, and a
/// missing single key.
fn split_keys(text: &str, single_keys: &[&str], repeated_keys: &[&str]) -> Result<Split, String> {
    let mut single = BTreeMap::new();
    let mut repeated: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (key, value) in key_value_lines(text)? {
        let value = strip_comment(value);
        if repeated_keys.contains(&key) {
            if value != "none" {
                repeated
                    .entry(key.to_owned())
                    .or_default()
                    .push(value.to_owned());
            }
        } else if single_keys.contains(&key) {
            if single.insert(key.to_owned(), value.to_owned()).is_some() {
                return Err(format!("duplicate key `{key}`"));
            }
        } else {
            return Err(format!("unknown key `{key}`"));
        }
    }
    if let Some(missing) = single_keys.iter().find(|key| !single.contains_key(**key)) {
        return Err(format!("missing key `{missing}`"));
    }
    Ok((single, repeated))
}

/// Split every non-blank line of a hand-back into a trimmed key and value.
///
/// # Errors
/// Names a line that is not `key: value`.
pub(crate) fn key_value_lines(text: &str) -> Result<Vec<(&str, &str)>, String> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            line.split_once(':')
                .map(|(key, value)| (key.trim(), value.trim()))
                .ok_or_else(|| format!("`{line}` is not `key: value`"))
        })
        .collect()
}

/// Drop a trailing `(first review only)`-style annotation an agent copied.
fn strip_comment(value: &str) -> &str {
    value.split("   (").next().unwrap_or(value).trim()
}

fn refs(value: &str) -> Vec<String> {
    if value == "-" || value.is_empty() {
        return Vec::new();
    }
    value
        .split(',')
        .map(|item| item.trim().to_owned())
        .collect()
}

fn number(value: &str, key: &str) -> Result<u32, String> {
    value
        .parse::<u32>()
        .map_err(|_| format!("`{key}` is not a number: `{value}`"))
}

fn optional_number(value: &str, key: &str) -> Result<Option<u32>, String> {
    if value == "-" {
        Ok(None)
    } else {
        number(value, key).map(Some)
    }
}

/// Check a hand-back's `step` names `step` and parse its `verdict`.
fn step_verdict(named: &str, verdict: &str, step: &str) -> Result<Verdict, String> {
    if named != step {
        return Err(format!("the hand-back is for step `{named}`, not `{step}`"));
    }
    Verdict::parse(verdict).ok_or_else(|| format!("unknown verdict `{verdict}`"))
}

/// Parse and validate an owner hand-back for `step`.
///
/// # Errors
/// Names the first fault; the hand-back must then be rejected whole.
pub fn parse_owner(text: &str, step: &str) -> Result<OwnerHandback, String> {
    let (single, escalate, found) = key_values(text)?;
    let get = |key: &str| single.get(key).map_or("", String::as_str);
    let verdict = step_verdict(get("step"), get("verdict"), step)?;
    for item in &escalate {
        let kind = item.split_whitespace().next().unwrap_or("");
        if !ESCALATION_KINDS.contains(&kind) {
            return Err(format!("unknown escalation kind `{kind}`"));
        }
    }
    let optional_text = |key: &str| (get(key) != "-").then(|| get(key).to_owned());
    let handback = OwnerHandback {
        step: step.to_owned(),
        verdict,
        mr: refs(get("mr")),
        head: refs(get("head")),
        merged: refs(get("merged")),
        landing: optional_text("landing"),
        done_by: optional_text("done_by"),
        red_after: number(get("red_after"), "red_after")?,
        rounds: number(get("rounds"), "rounds")?,
        blocking: optional_number(get("blocking"), "blocking")?,
        other: optional_number(get("other"), "other")?,
        capped: number(get("capped"), "capped")?,
        escalate,
        found,
    };
    check_owner(&handback)?;
    Ok(handback)
}

fn check_owner(handback: &OwnerHandback) -> Result<(), String> {
    if let Some(pr) = handback.mr.iter().find(|pr| !is_change_ref(pr)) {
        return Err(format!("`{pr}` is no PR"));
    }
    if let Some(sha) = handback
        .head
        .iter()
        .chain(&handback.merged)
        .find(|sha| !is_sha(sha))
    {
        return Err(format!("`{sha}` is no commit SHA"));
    }
    if !handback.head.is_empty() && handback.head.len() != handback.mr.len() {
        return Err("one head per PR".to_owned());
    }
    match handback.verdict {
        Verdict::Agreed | Verdict::Merged | Verdict::ReviewRequired => check_landed(handback),
        Verdict::Escalate if handback.escalate.is_empty() => {
            Err("an escalate verdict needs an escalation line".to_owned())
        }
        Verdict::AlreadyDone => check_already_done(handback),
        Verdict::Escalate | Verdict::More => Ok(()),
    }
}

fn check_landed(handback: &OwnerHandback) -> Result<(), String> {
    let verdict = handback.verdict.as_str();
    if handback.mr.is_empty() || handback.head.is_empty() || handback.blocking.is_none() {
        return Err(format!("{verdict} needs a PR, a head, and a review"));
    }
    if !handback.escalate.is_empty() {
        return Err(format!("{verdict} carries an escalation"));
    }
    check_landing(handback, "merged needs one merge commit per PR")
}

/// The merge commits and the landing line of a `merged`, `review-required`
/// or `agreed` hand-back; `merged_fault` refuses merge commits that are not
/// one per PR.
fn check_landing(handback: &OwnerHandback, merged_fault: &str) -> Result<(), String> {
    let landing = handback.landing.as_deref().unwrap_or("-");
    match handback.verdict {
        Verdict::Merged if handback.merged.len() != handback.mr.len() => {
            Err(merged_fault.to_owned())
        }
        Verdict::ReviewRequired => {
            let named = landing
                .strip_prefix("review-required ")
                .and_then(|rest| rest.split_whitespace().next());
            if named.is_some_and(|pr| handback.mr.iter().any(|item| item == pr)) {
                Ok(())
            } else {
                Err("review-required's landing line names no PR of the step".to_owned())
            }
        }
        Verdict::Agreed if landing != "-" && !landing.starts_with("blocked") => {
            Err("agreed's landing line is neither `-` nor `blocked`".to_owned())
        }
        _ => Ok(()),
    }
}

fn check_already_done(handback: &OwnerHandback) -> Result<(), String> {
    let Some(done_by) = &handback.done_by else {
        return Err("already-done needs done_by".to_owned());
    };
    if !is_change_ref(done_by) {
        return Err(format!("`{done_by}` is no PR"));
    }
    if !handback.mr.is_empty() || handback.blocking.is_some() || !handback.escalate.is_empty() {
        return Err("already-done carries a PR, a review, or an escalation".to_owned());
    }
    Ok(())
}

/// What recording an owner hand-back asks the caller to do next.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recorded {
    /// Output lines: `landed`, `escalate`, `found`, then `next <verdict>`.
    pub lines: Vec<String>,
    /// The PR an already-done step names, for the forge comment and close.
    pub already_done: Option<String>,
    /// A waiting row to add for a review-required landing.
    pub approval: Option<WaitingRow>,
    /// Protocol 2: an already-done step's why, done with no PR, and what its
    /// move asks of the child issue.
    pub done: Option<(String, Effect)>,
}

/// Record a validated owner hand-back in one operation.
///
/// It sets the fields
/// (keeping higher counts, adding `red_after`), marks a disputed review, moves
/// the step, and takes it off the running list. Nothing changes on a fault.
///
/// # Errors
/// Refuses a move the step's state does not allow.
pub fn record_owner(
    table: &mut StateTable,
    lists: &mut RunLists,
    handback: &OwnerHandback,
    since: &str,
) -> Result<Recorded, String> {
    record_with(table, lists, handback, since, None, |_| Ok(()))
}

/// [`record_owner`], with protocol 2's two additions: an already-done step's
/// why, which moves it `done` with no PR, and `extra` fields set on the copy.
///
/// # Errors
/// Refuses a move the step's state does not allow.
fn record_with(
    table: &mut StateTable,
    lists: &mut RunLists,
    handback: &OwnerHandback,
    since: &str,
    done_why: Option<&str>,
    extra: impl FnOnce(&mut StateTable) -> Result<(), String>,
) -> Result<Recorded, String> {
    let mut copy = table.clone();
    let mut copy_lists = lists.clone();
    let name = handback.step.as_str();
    set_fields(&mut copy, handback)?;
    extra(&mut copy)?;
    let mut recorded = Recorded {
        lines: Vec::new(),
        already_done: None,
        approval: None,
        done: None,
    };
    match handback.verdict {
        Verdict::Agreed | Verdict::Merged | Verdict::ReviewRequired => {
            move_to_landed(&mut copy, &mut copy_lists, handback)?;
        }
        Verdict::AlreadyDone => {
            if let Some(why) = done_why {
                let effect = apply(&mut copy, &mut copy_lists, name, &Op::Done(why.to_owned()))?;
                recorded.done = Some((why.to_owned(), effect));
            } else {
                let pr = handback.done_by.clone().unwrap_or_default();
                apply(
                    &mut copy,
                    &mut copy_lists,
                    name,
                    &Op::AlreadyDone(pr.clone()),
                )?;
                recorded.already_done = Some(pr);
            }
        }
        Verdict::Escalate | Verdict::More => {
            // A review already ran: a successor resumes in review, not at the first review.
            let doing = copy
                .get(name)
                .is_some_and(|step| step.state == super::table::StepState::Doing);
            if handback.blocking.is_some()
                && doing
                && !copy.get(name).is_some_and(|step| step.mr.is_empty())
            {
                apply(&mut copy, &mut copy_lists, name, &Op::Review)?;
            }
        }
    }
    if handback.verdict == Verdict::ReviewRequired {
        recorded.approval = Some(approval_row(handback, since));
    }
    remove(&mut copy_lists.running, name);
    *table = copy;
    *lists = copy_lists;
    recorded.lines = record_lines(handback);
    Ok(recorded)
}

fn set_fields(table: &mut StateTable, handback: &OwnerHandback) -> Result<(), String> {
    let step = table.get_mut(&handback.step)?;
    if !handback.mr.is_empty() {
        step.mr.clone_from(&handback.mr);
    }
    if !handback.head.is_empty() {
        step.head.clone_from(&handback.head);
    }
    step.rounds = step.rounds.max(handback.rounds);
    step.blocking = step.blocking.max(handback.blocking.unwrap_or(0));
    step.other = step.other.max(handback.other.unwrap_or(0));
    step.capped = step.capped.max(handback.capped);
    step.red_after = step.red_after.saturating_add(handback.red_after);
    if handback
        .escalate
        .iter()
        .any(|item| item.starts_with("disputed"))
    {
        step.review = Review::Disputed;
    }
    table.validate()
}

fn move_to_landed(
    table: &mut StateTable,
    lists: &mut RunLists,
    handback: &OwnerHandback,
) -> Result<(), String> {
    let name = handback.step.as_str();
    let state = table.get(name).map(|step| step.state);
    if state != Some(super::table::StepState::Review) {
        apply(table, lists, name, &Op::Review)?;
    }
    apply(table, lists, name, &Op::Agreed)?;
    if handback.verdict == Verdict::Merged {
        apply(table, lists, name, &Op::Merged)?;
    }
    Ok(())
}

fn approval_row(handback: &OwnerHandback, since: &str) -> WaitingRow {
    let landing = handback.landing.as_deref().unwrap_or("");
    let rest = landing.strip_prefix("review-required ").unwrap_or(landing);
    let (pr, why) = rest.split_once(' ').unwrap_or((rest, ""));
    WaitingRow {
        kind: WaitingKind::Approval,
        reference: pr.to_owned(),
        holds: vec![handback.step.clone()],
        since: since.to_owned(),
        why: why.to_owned(),
    }
}

fn record_lines(handback: &OwnerHandback) -> Vec<String> {
    let mut lines = Vec::new();
    if handback.verdict == Verdict::Merged {
        for (pr, commit) in handback.mr.iter().zip(&handback.merged) {
            let repo = super::table::project_of(pr).unwrap_or(pr);
            lines.push(format!("landed {repo} {commit}"));
        }
    }
    lines.extend(
        handback
            .escalate
            .iter()
            .map(|item| format!("escalate {item}")),
    );
    lines.extend(handback.found.iter().map(|item| format!("found {item}")));
    lines.push(format!("next {}", handback.verdict.as_str()));
    lines
}

/// A worker hand-back's claimed counts, checked against its file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkerClaim {
    /// A reviewer's or checker's `findings <file> <blocking> <not-blocking>`.
    Findings {
        blocking: usize,
        not_blocking: usize,
    },
    /// A fixer's `answers <file> <fixed> <disputed> <later>`.
    Answers {
        fixed: usize,
        disputed: usize,
        later: usize,
    },
}

/// Check a worker file against its hand-back.
///
/// The numbered `## <n>. ...` headings must match
/// the claimed counts, kind by kind, with no duplicate number and no unknown
/// kind. An empty file is valid when every count is zero.
///
/// # Errors
/// Names the mismatch.
pub fn check_worker(text: &str, claim: WorkerClaim) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for heading in text.lines().filter_map(|line| line.strip_prefix("## ")) {
        let (number, rest) = heading
            .split_once(". ")
            .ok_or_else(|| format!("heading `## {heading}` has no `<n>. `"))?;
        let number = number
            .parse::<u32>()
            .map_err(|_| format!("heading `## {heading}` has no number"))?;
        if !seen.insert(number) {
            return Err(format!("finding {number} appears twice"));
        }
        let kind = heading_kind(rest, claim)
            .ok_or_else(|| format!("heading `## {heading}` has an unknown kind"))?;
        *counts.entry(kind).or_default() += 1;
    }
    let expected: Vec<(&str, usize)> = match claim {
        WorkerClaim::Findings {
            blocking,
            not_blocking,
        } => {
            vec![("blocking", blocking), ("not blocking", not_blocking)]
        }
        WorkerClaim::Answers {
            fixed,
            disputed,
            later,
        } => {
            vec![("fixed", fixed), ("disputed", disputed), ("later", later)]
        }
    };
    for (kind, claimed) in expected {
        let found = counts.get(kind).copied().unwrap_or(0);
        if found != claimed {
            return Err(format!(
                "{kind}: the hand-back says {claimed}, the file has {found}"
            ));
        }
    }
    Ok(())
}

/// Check that a protocol-1 findings file shows a review was read (#9302).
///
/// Before its first numbered heading the file must hold a `heads:` line
/// naming one or more commit SHAs the review read and a `read:` line listing
/// one or more files it read in full. So an empty file, which a reviewer that
/// read nothing could write, is refused.
///
/// # Errors
/// Names the missing or empty line.
pub fn check_review_evidence(text: &str) -> Result<(), String> {
    let preamble: Vec<&str> = text
        .lines()
        .take_while(|line| !line.starts_with("## "))
        .collect();
    let value = |key: &str| {
        preamble
            .iter()
            .find_map(|line| line.strip_prefix(key))
            .map(str::split_whitespace)
    };
    let heads: Vec<&str> = value("heads:")
        .ok_or("no `heads:` line before the first finding: the file shows no review")?
        .collect();
    if heads.is_empty() {
        return Err("the `heads:` line names no head".to_owned());
    }
    if let Some(head) = heads.iter().find(|head| !is_sha(head)) {
        return Err(format!("`heads:` holds `{head}`, not a commit SHA"));
    }
    let read = value("read:")
        .ok_or("no `read:` line before the first finding: the file shows no review")?;
    if read.count() == 0 {
        return Err("the `read:` line lists no file".to_owned());
    }
    Ok(())
}

fn heading_kind(rest: &str, claim: WorkerClaim) -> Option<&'static str> {
    match claim {
        WorkerClaim::Findings { .. } => {
            if rest.starts_with("not blocking:") {
                Some("not blocking")
            } else if rest.starts_with("blocking:") {
                Some("blocking")
            } else {
                None
            }
        }
        WorkerClaim::Answers { .. } => {
            let rest = rest.trim();
            if rest
                .strip_prefix("fixed in ")
                .is_some_and(|sha| is_sha(sha.split_whitespace().next().unwrap_or("")))
            {
                Some("fixed")
            } else if rest == "disputed" || rest.starts_with("disputed ") {
                Some("disputed")
            } else if rest == "later" || rest.starts_with("later ") {
                Some("later")
            } else {
                None
            }
        }
    }
}

pub mod v2;

#[cfg(test)]
mod tests;
