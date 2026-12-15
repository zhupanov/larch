//! Protocol 2's owner hand-back (#9172).
//!
//! The keys the step flow needs, heads of 40 hex digits, bare counts, no
//! `disputed` escalation, and an `already-done` whose Done-when holds with no
//! PR. Version 58's form stays [`super::parse_owner`]'s, for protocol 1.

use super::super::{
    brief::NextPhase,
    ops::RunLists,
    risk,
    table::{StateTable, Step, StepState, is_change_ref, is_sha},
    timeline::Risk,
};
use super::{
    OwnerHandback, Recorded, Verdict, check_landing, record_with, refs, split_keys, step_verdict,
};

/// The escalation kinds a protocol-2 owner may raise: no review item leaves
/// the step, so `disputed` is not one of them.
pub const ESCALATION_KINDS: [&str; 3] = ["question", "infra", "stuck"];

const SINGLE_KEYS: [&str; 19] = [
    "step",
    "verdict",
    "mr",
    "head",
    "merged",
    "landing",
    "done_by",
    "red_after",
    "risk",
    "reviewers",
    "contested",
    "settled",
    "rounds",
    "blocking",
    "other",
    "capped",
    "decided_alone",
    "next",
    "left",
];

const REPEATED_KEYS: [&str; 3] = ["approvals", "escalate", "found"];

const DISPUTED: &str =
    "a review item is never escalated: the step's panel decides it, then its owner";
const HEAD_FORM: &str = "want each PR's head as its 40 hex digits (git rev-parse of its branch), or - for one merged already";
const NEXT_FORM: &str = "want implement <what is left>, first review, or round <n> triage|fix|check, any advice after it as (<advice>) or : <advice>";
const SETTLED_FORM: &str = "want accepted <n> agreed <n> majority <n> tie <n> dropped <n>, or -";
const DONE_BY: &str = "done_by is the merged PR alone, or a line naming no PR";

/// How a step's review items settled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Settled {
    pub accepted: u32,
    pub agreed: u32,
    pub majority: u32,
    pub tie: u32,
    pub dropped: u32,
}

/// A validated protocol-2 owner hand-back.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwnerHandbackV2 {
    /// Version 58's fields. `done_by` is set only when it names the merged
    /// PR, and a `head` item is `-` for a PR of the step merged already.
    pub owner: OwnerHandback,
    /// An `already-done` whose Done-when holds with no PR: its why.
    pub done_why: Option<String>,
    pub approvals: Vec<String>,
    pub risk: Option<Risk>,
    pub reviewers: Option<String>,
    pub contested: u32,
    pub settled: Option<Settled>,
    pub decided_alone: u32,
    pub next: Option<NextPhase>,
    pub left: Option<String>,
}

/// A bare whole number: digits alone.
fn bare(value: &str) -> Option<u32> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn count(key: &str, value: &str) -> Result<u32, String> {
    bare(value).ok_or_else(|| {
        format!(
            "\"{key}: {value}\" is no number: want a bare number, 0 for none, and any explanation on an escalate line"
        )
    })
}

fn review_count(key: &str, value: &str) -> Result<Option<u32>, String> {
    if value == "-" {
        return Ok(None);
    }
    bare(value).map(Some).ok_or_else(|| {
        format!(
            "\"{key}: {value}\" is no number: want a bare number, or - for a review the owner did not run"
        )
    })
}

/// Whether `text` is a full head: 40 lower-case hex digits.
fn is_full_head(text: &str) -> bool {
    text.len() == 40
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn heads(value: &str) -> Result<Vec<String>, String> {
    let items = refs(value);
    if let Some(bad) = items
        .iter()
        .find(|item| item.as_str() != "-" && !is_full_head(item))
    {
        return Err(format!(
            "\"head: {value}\": `{bad}` is no full head: {HEAD_FORM}"
        ));
    }
    Ok(items)
}

fn settled(value: &str) -> Result<Option<Settled>, String> {
    if value == "-" {
        return Ok(None);
    }
    let fault = || format!("\"settled: {value}\" is not the form: {SETTLED_FORM}");
    let words: Vec<&str> = value.split(' ').collect();
    let [
        "accepted",
        accepted,
        "agreed",
        agreed,
        "majority",
        majority,
        "tie",
        tie,
        "dropped",
        dropped,
    ] = words.as_slice()
    else {
        return Err(fault());
    };
    let number = |text: &str| bare(text).ok_or_else(fault);
    Ok(Some(Settled {
        accepted: number(accepted)?,
        agreed: number(agreed)?,
        majority: number(majority)?,
        tie: number(tie)?,
        dropped: number(dropped)?,
    }))
}

/// Whether `text` names a PR without being one: a PR's page or a `!<n>`.
fn names_a_pr(text: &str) -> bool {
    ["/pull/", "/merge_requests/", "!"].iter().any(|pattern| {
        text.match_indices(pattern).any(|(at, _)| {
            text[at + pattern.len()..].starts_with(|next: char| next.is_ascii_digit())
        })
    })
}

/// `done_by` split into the merged PR and a why naming no PR.
fn done_by(value: &str, verdict: Verdict) -> Result<(Option<String>, Option<String>), String> {
    if verdict != Verdict::AlreadyDone {
        return if value == "-" {
            Ok((None, None))
        } else {
            Err("done_by is an already-done hand-back's alone".to_owned())
        };
    }
    if value.is_empty() || value == "-" {
        return Err("already-done needs done_by".to_owned());
    }
    if is_change_ref(value) {
        Ok((Some(value.to_owned()), None))
    } else if names_a_pr(value) {
        Err(DONE_BY.to_owned())
    } else {
        Ok((None, Some(value.to_owned())))
    }
}

fn next(value: &str, verdict: Verdict) -> Result<Option<NextPhase>, String> {
    if verdict != Verdict::More {
        return if value == "-" {
            Ok(None)
        } else {
            Err("next is a more hand-back's alone".to_owned())
        };
    }
    if value == "-" {
        return Err(format!(
            "a more hand-back names its successor's phase in next: {NEXT_FORM}"
        ));
    }
    NextPhase::parse(value)
        .map(Some)
        .ok_or_else(|| format!("\"next: {value}\" is no phase: {NEXT_FORM}"))
}

/// `left`: what of the issue the PRs leave undone; `none` or `-` for nothing.
fn left(value: &str, verdict: Verdict) -> Result<Option<String>, String> {
    match value {
        "" => return Err("left is blank: give it, or none".to_owned()),
        "none" | "-" => return Ok(None),
        _ => {}
    }
    if matches!(verdict, Verdict::Escalate | Verdict::AlreadyDone) {
        return Err(format!(
            "left is for merged, review-required and agreed: give `left: none` on {}",
            verdict.as_str()
        ));
    }
    Ok(Some(value.to_owned()))
}

fn optional_text(key: &str, value: &str) -> Result<Option<String>, String> {
    match value {
        "-" => Ok(None),
        "" => Err(format!("{key} is blank: give it, or -")),
        _ => Ok(Some(value.to_owned())),
    }
}

/// Parse and validate a protocol-2 owner hand-back for `step`.
///
/// # Errors
/// Names the first fault; the hand-back must then be rejected whole.
pub fn parse_owner_v2(text: &str, step: &str) -> Result<OwnerHandbackV2, String> {
    let (single, mut repeated) = split_keys(text, &SINGLE_KEYS, &REPEATED_KEYS)?;
    let get = |key: &str| single.get(key).map_or("", String::as_str);
    let verdict = step_verdict(get("step"), get("verdict"), step)?;
    let escalate = repeated.remove("escalate").unwrap_or_default();
    for item in &escalate {
        match item.split_whitespace().next().unwrap_or("") {
            "disputed" => return Err(DISPUTED.to_owned()),
            kind if !ESCALATION_KINDS.contains(&kind) => {
                return Err(format!("unknown escalation kind `{kind}`"));
            }
            _ => {}
        }
    }
    let (done_pr, done_why) = done_by(get("done_by"), verdict)?;
    let risk = match get("risk") {
        "-" => None,
        text => {
            Some(risk::check(text, "").map_err(|want| format!("\"risk: {text}\": {want}, or -"))?)
        }
    };
    let owner = OwnerHandback {
        step: step.to_owned(),
        verdict,
        mr: refs(get("mr")),
        head: heads(get("head"))?,
        merged: refs(get("merged")),
        landing: (get("landing") != "-").then(|| get("landing").to_owned()),
        done_by: done_pr,
        red_after: count("red_after", get("red_after"))?,
        rounds: count("rounds", get("rounds"))?,
        blocking: review_count("blocking", get("blocking"))?,
        other: review_count("other", get("other"))?,
        capped: count("capped", get("capped"))?,
        escalate,
        found: repeated.remove("found").unwrap_or_default(),
    };
    let handback = OwnerHandbackV2 {
        contested: count("contested", get("contested"))?,
        decided_alone: count("decided_alone", get("decided_alone"))?,
        settled: settled(get("settled"))?,
        reviewers: optional_text("reviewers", get("reviewers"))?,
        next: next(get("next"), verdict)?,
        left: left(get("left"), verdict)?,
        approvals: repeated.remove("approvals").unwrap_or_default(),
        risk,
        done_why,
        owner,
    };
    check(&handback)?;
    Ok(handback)
}

fn check(handback: &OwnerHandbackV2) -> Result<(), String> {
    let owner = &handback.owner;
    if let Some(pr) = owner.mr.iter().find(|pr| !is_change_ref(pr)) {
        return Err(format!("`{pr}` is no PR"));
    }
    if let Some(sha) = owner.merged.iter().find(|sha| !is_sha(sha)) {
        return Err(format!("`{sha}` is no commit SHA"));
    }
    if !owner.head.is_empty() && owner.head.len() != owner.mr.len() {
        return Err("one head per PR".to_owned());
    }
    let verdict = owner.verdict.as_str();
    match owner.verdict {
        Verdict::Agreed | Verdict::Merged | Verdict::ReviewRequired => {
            if owner.mr.is_empty() || owner.head.is_empty() {
                return Err(format!("{verdict} needs a PR and a head"));
            }
            if !owner.escalate.is_empty() {
                return Err(format!("{verdict} carries an escalation"));
            }
            if handback.risk.is_none() {
                return Err(format!(
                    "{verdict} needs a level of risk: want risk: <easy|moderate|hard|risky> <reason>"
                ));
            }
            check_landing(owner, "merged needs one merge commit per PR, none -")
        }
        Verdict::Escalate if owner.escalate.is_empty() => {
            Err("an escalate verdict needs an escalation line".to_owned())
        }
        Verdict::AlreadyDone
            if !owner.mr.is_empty()
                || !owner.head.is_empty()
                || owner.blocking.is_some()
                || !owner.escalate.is_empty() =>
        {
            Err("already-done carries a PR, a head, a review, or an escalation".to_owned())
        }
        Verdict::Escalate | Verdict::More | Verdict::AlreadyDone => Ok(()),
    }
}

/// Record a validated protocol-2 owner hand-back in one operation.
///
/// As [`super::record_owner`] does, with protocol 2's rules: `blocking: -`
/// on a landed verdict only for a step already in `review`; a `left` only
/// for a step with an issue; a `risk` no lower than the step's note forces;
/// a head `-` keeping the row's head of that PR;
/// `decided_alone` set only above the state's; and an already-done line
/// naming no PR moving the step `done`. Nothing changes on a fault.
///
/// # Errors
/// Refuses a hand-back the step's row does not allow, and a move its state
/// does not allow.
pub fn record_owner_v2(
    table: &mut StateTable,
    lists: &mut RunLists,
    handback: &OwnerHandbackV2,
    since: &str,
) -> Result<Recorded, String> {
    let name = handback.owner.step.as_str();
    let step = table.get(name).ok_or_else(|| format!("no step `{name}`"))?;
    let landed = matches!(
        handback.owner.verdict,
        Verdict::Agreed | Verdict::Merged | Verdict::ReviewRequired
    );
    if landed && handback.owner.blocking.is_none() && step.state != StepState::Review {
        return Err(format!(
            "blocking - is for a step already in review, its first review recorded before this owner: `{name}` is {}",
            step.state
        ));
    }
    if handback.left.is_some() && step.issue.is_none() && handback.owner.verdict != Verdict::More {
        return Err(format!("`{name}` has no issue: give `left: none`"));
    }
    if let Some(given) = &handback.risk {
        let text = given.to_string();
        risk::check(&text, &step.note).map_err(|fault| format!("\"risk: {text}\": {fault}"))?;
    }
    let mut owner = handback.owner.clone();
    owner.head = kept_heads(&owner, step)?;
    let decided = handback.decided_alone;
    record_with(
        table,
        lists,
        &owner,
        since,
        handback.done_why.as_deref(),
        |table| {
            let step = table.get_mut(name)?;
            if decided > step.decided_alone.unwrap_or(0) {
                step.decided_alone = Some(decided);
            }
            Ok(())
        },
    )
}

/// The hand-back's heads, each `-` replaced by the row's head of that PR:
/// the head at that PR's place in the row's `mr`, when the row holds one
/// head per PR.
fn kept_heads(owner: &OwnerHandback, row: &Step) -> Result<Vec<String>, String> {
    owner
        .head
        .iter()
        .zip(&owner.mr)
        .map(|(head, pr)| {
            if head != "-" {
                return Ok(head.clone());
            }
            row.mr
                .iter()
                .position(|kept| kept == pr)
                .filter(|_| row.head.len() == row.mr.len())
                .and_then(|at| row.head.get(at))
                .cloned()
                .ok_or_else(|| format!("head - for {pr}: the step's row has no head of it to keep"))
        })
        .collect()
}

#[cfg(test)]
mod tests;
