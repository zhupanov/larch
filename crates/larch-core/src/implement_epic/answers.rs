//! Protocol 2's answers file (#9182): its grammar, and its check against the
//! findings it answers and the owner's decisions.
//!
//! An answers file `answers-<n>.md` has one numbered heading per finding of
//! `findings-<n>.md`: `## <m>. fixed in <sha>`, `## <m>. later` or
//! `## <m>. disputed`, text allowed after the kind. A settled finding is only
//! answered `fixed`, or `later` when settled not blocking; `disputed` is for a
//! checker's new finding or a red pipeline's failed job.

use super::table::is_sha;
use std::collections::BTreeMap;

/// An answer's kind.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Fixed,
    Later,
    Disputed,
}

impl Kind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Later => "later",
            Self::Disputed => "disputed",
        }
    }
}

/// The claimed counts of an answers file.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counts {
    pub fixed: usize,
    pub disputed: usize,
    pub later: usize,
}

/// One finding of a findings file, as the answers check reads it.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Finding {
    blocking: bool,
    origin: Origin,
    settled: bool,
}

/// Where a finding comes from, for what may dispute it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Origin {
    /// A finding the panel has seen.
    Panel,
    /// A checker's new finding, its heading ending `(new)`.
    New,
    /// A red pipeline's failed job: `## <m>. blocking: the job <name> failed`.
    FailedJob,
}

/// `<m>. <rest>` of a numbered `## <m>. ` heading; any other line is text.
pub(super) fn numbered(line: &str) -> Option<(u32, &str)> {
    let (number, rest) = line.strip_prefix("## ")?.split_once(". ")?;
    Some((number.parse::<u32>().ok()?, rest))
}

fn answer_kind(rest: &str) -> Option<Kind> {
    let rest = rest.trim_end();
    let word = |kind: &str| {
        rest == kind
            || rest
                .strip_prefix(kind)
                .is_some_and(|tail| tail.starts_with(':') || tail.starts_with(' '))
    };
    if let Some(sha) = rest.strip_prefix("fixed in ") {
        let sha = sha
            .split(|character: char| character.is_whitespace() || character == ':')
            .next()
            .unwrap_or("");
        return is_sha(sha).then_some(Kind::Fixed);
    }
    if word("later") {
        Some(Kind::Later)
    } else if word("disputed") {
        Some(Kind::Disputed)
    } else {
        None
    }
}

/// Parse an answers or decisions file: its answers by number, and its faults.
/// `decision` takes only `later: <why>` and `disputed: <why>`.
fn parse(text: &str, decision: bool) -> (BTreeMap<u32, Kind>, Vec<String>) {
    let mut answers = BTreeMap::new();
    let mut faults = Vec::new();
    for line in text.lines() {
        let Some(heading) = numbered(line) else {
            continue;
        };
        let (number, rest) = heading;
        let kind = if decision {
            let decided = [Kind::Later, Kind::Disputed].into_iter().find_map(|kind| {
                rest.strip_prefix(kind.as_str())?
                    .strip_prefix(':')
                    .map(|why| (kind, why))
            });
            match decided {
                Some((_, why)) if why.trim().is_empty() => {
                    faults.push(format!("heading `{line}` gives no why"));
                    continue;
                }
                Some((kind, why)) if why.starts_with(' ') => Some(kind),
                _ => None,
            }
        } else {
            answer_kind(rest)
        };
        let Some(kind) = kind else {
            faults.push(format!("heading `{line}` has no kind"));
            continue;
        };
        if answers.insert(number, kind).is_some() {
            faults.push(format!("finding {number} is answered twice"));
        }
    }
    (answers, faults)
}

/// Whether an answers file is in its form, as fetching a round file reads it.
#[must_use]
pub fn answers_in_form(text: &str) -> bool {
    parse(text, false).1.is_empty()
}

/// Whether a decisions file is in its form: its decisions, or nothing at all.
#[must_use]
pub fn decisions_in_form(text: &str) -> bool {
    let (decisions, faults) = parse(text, true);
    faults.is_empty() && (!decisions.is_empty() || text.trim().is_empty())
}

/// Whether `text` answers each finding of `findings_text`, and no other, as
/// the rules allow.
#[must_use]
pub fn answers_of(text: &str, findings_text: &str) -> bool {
    let of = |kind| {
        let (answers, _) = parse(text, false);
        answers.values().filter(|given| **given == kind).count()
    };
    let claim = Counts {
        fixed: of(Kind::Fixed),
        disputed: of(Kind::Disputed),
        later: of(Kind::Later),
    };
    check(text, claim, Some(findings_text), None).is_ok()
        && (claim != Counts::default() || text.trim().is_empty())
}

/// The findings of a findings file by number.
fn findings(text: &str) -> BTreeMap<u32, Finding> {
    let mut out = BTreeMap::new();
    let mut current: Option<u32> = None;
    for line in text.lines() {
        if let Some((number, rest)) = numbered(line) {
            let blocking = rest.starts_with("blocking: ");
            if blocking || rest.starts_with("not blocking: ") {
                let new = rest.trim_end().ends_with("(new)");
                let failed_job = rest
                    .strip_prefix("blocking: the job ")
                    .and_then(|tail| tail.strip_suffix(" failed"))
                    .is_some_and(|name| !name.is_empty() && !name.contains(char::is_whitespace));
                let origin = if failed_job {
                    Origin::FailedJob
                } else if new {
                    Origin::New
                } else {
                    Origin::Panel
                };
                out.insert(
                    number,
                    Finding {
                        blocking,
                        origin,
                        settled: false,
                    },
                );
                current = Some(number);
                continue;
            }
        }
        if line.starts_with("## ") {
            current = None;
        } else if line.trim_start().starts_with("settled:")
            && let Some(finding) = current.and_then(|number| out.get_mut(&number))
        {
            finding.settled = true;
        }
    }
    out
}

/// The numbers an answers file, or with `decision` a decisions file,
/// answers `later`, in order.
#[must_use]
pub fn later_numbers(text: &str, decision: bool) -> Vec<u32> {
    parse(text, decision)
        .0
        .into_iter()
        .filter(|(_, kind)| *kind == Kind::Later)
        .map(|(number, _)| number)
        .collect()
}

/// The `later` and `disputed` rules of one answer or decision.
fn rule_faults(number: u32, kind: Kind, finding: &Finding, what: &str) -> Option<String> {
    match kind {
        Kind::Later if finding.blocking => Some(format!(
            "{what} {number} is `later` on a blocking finding: blocking work is never left for later"
        )),
        Kind::Disputed if finding.settled => Some(format!(
            "{what} {number} is `disputed` on a settled finding: a settled finding is never disputed again"
        )),
        Kind::Disputed if finding.origin == Origin::Panel => Some(format!(
            "{what} {number} is `disputed` on a finding that is neither a checker's new finding nor a failed job"
        )),
        _ => None,
    }
}

/// The faults of decisions against the findings they decide: a decision of
/// no finding, and a `later` or `disputed` the rules refuse.
fn decided_faults(
    decisions: &BTreeMap<u32, Kind>,
    findings: &BTreeMap<u32, Finding>,
) -> Vec<String> {
    let mut faults = Vec::new();
    for (number, kind) in decisions {
        match findings.get(number) {
            None => faults.push(format!(
                "decision {number} decides no finding: the findings file has no finding {number}"
            )),
            Some(finding) => faults.extend(rule_faults(*number, *kind, finding, "decision")),
        }
    }
    faults
}

/// Check an answers file under protocol 2: its grammar and counts, and with
/// `findings`, against them, and with `decisions`, against the owner's
/// decisions. Every fault is listed.
///
/// # Errors
/// Every fault, one per entry.
pub fn check(
    text: &str,
    claim: Counts,
    findings_text: Option<&str>,
    decisions_text: Option<&str>,
) -> Result<Counts, Vec<String>> {
    let (answers, mut faults) = parse(text, false);
    let mut found = Counts::default();
    for kind in answers.values() {
        match kind {
            Kind::Fixed => found.fixed += 1,
            Kind::Disputed => found.disputed += 1,
            Kind::Later => found.later += 1,
        }
    }
    for (kind, claimed, have) in [
        (Kind::Fixed, claim.fixed, found.fixed),
        (Kind::Disputed, claim.disputed, found.disputed),
        (Kind::Later, claim.later, found.later),
    ] {
        if claimed != have {
            faults.push(format!(
                "{}: --{} says {claimed}, the file has {have}",
                kind.as_str(),
                kind.as_str()
            ));
        }
    }
    if let Some(findings_text) = findings_text {
        let findings = findings(findings_text);
        for (number, kind) in &answers {
            match findings.get(number) {
                None => faults.push(format!(
                    "answer {number} answers no finding: the findings file has no finding {number}"
                )),
                Some(finding) => faults.extend(rule_faults(*number, *kind, finding, "answer")),
            }
        }
        for number in findings.keys() {
            if !answers.contains_key(number) {
                faults.push(format!("finding {number} has no answer"));
            }
        }
        if let Some(decisions_text) = decisions_text {
            let (decisions, decision_faults) = parse(decisions_text, true);
            faults.extend(
                decision_faults
                    .into_iter()
                    .map(|fault| format!("decisions: {fault}")),
            );
            faults.extend(decided_faults(&decisions, &findings));
            for (number, kind) in &decisions {
                match answers.get(number) {
                    Some(answer) if answer == kind => {}
                    answer => faults.push(format!(
                        "answer {number} is {}, the owner decided {}",
                        answer.map_or("missing", |answer| answer.as_str()),
                        kind.as_str()
                    )),
                }
            }
            for (number, kind) in &answers {
                let own_failed_job = *kind == Kind::Disputed
                    && findings.get(number).is_some_and(|finding| {
                        finding.origin == Origin::FailedJob && !finding.settled
                    });
                if *kind != Kind::Fixed && !decisions.contains_key(number) && !own_failed_job {
                    faults.push(format!(
                        "answer {number} is {}, which the owner did not decide",
                        kind.as_str()
                    ));
                }
            }
        }
    }
    if faults.is_empty() {
        Ok(found)
    } else {
        Err(faults)
    }
}

/// Check an owner's decisions file (#9175) against the findings it decides.
///
/// Each heading is `## <m>. later: <why>` or `## <m>. disputed: <why>`, its
/// why not blank, naming a finding of `findings_text` once, under the `later`
/// and `disputed` rules. An empty file decides nothing and passes.
///
/// # Errors
/// Every fault, one per entry.
pub fn check_decisions(decisions_text: &str, findings_text: &str) -> Result<(), Vec<String>> {
    let (decisions, mut faults) = parse(decisions_text, true);
    faults.extend(decided_faults(&decisions, &findings(findings_text)));
    if faults.is_empty() {
        Ok(())
    } else {
        Err(faults)
    }
}

#[cfg(test)]
mod tests;
