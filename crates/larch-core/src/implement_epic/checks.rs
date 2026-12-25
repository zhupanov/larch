//! Checks of fixes under protocol 2 (#9188).
//!
//! Each round of fixes is checked by the reviewers that raised its findings,
//! each in its own session. [`plan`] gives each finding of `findings-<n>.md`
//! to its raisers among the reviewers given, [`substitute`] names who checks
//! for a reviewer whose check failed, and [`merge`] makes the round's
//! `findings-<m>.md` of the reviewers' `findings-<m>-<reviewer>.md`.
//!
//! After agreement (#9190), a conflict's or a red's fix gets one check:
//! [`after`] marks its round so it counts as no review round, and
//! [`exhausted`] records a check no reviewer's call could make. [`red`] makes
//! a red pipeline's round of its failed jobs. All are pure: they read only the
//! step directory's files, or the CI wait's output, they are given.

use super::{calls::Calls, finding_origin, inputs, panel_answer, reviewed, rounds};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// A step directory's round files, by name.
pub type Files = BTreeMap<String, String>;

/// A number written plainly: digits with no leading zero, 1 or more.
fn plain(text: &str) -> Option<u32> {
    if text.is_empty() || text.starts_with('0') || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// `## <k>. …`: its number.
pub(super) fn numbered(line: &str) -> Option<u32> {
    plain(line.strip_prefix("## ")?.split_once(". ")?.0)
}

/// The lines of section `k` of a numbered file, its heading first.
fn section(text: &str, k: u32) -> Option<Vec<&str>> {
    let mut lines = None;
    for line in text.lines() {
        match numbered(line) {
            Some(number) if number == k => lines = Some(vec![line]),
            Some(_) if lines.is_some() => break,
            Some(_) => {}
            None => {
                if let Some(lines) = lines.as_mut() {
                    lines.push(line);
                }
            }
        }
    }
    lines
}

/// A comma-separated list of names, blanks dropped.
fn names(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

fn add_all(into: &mut Vec<String>, names: Vec<String>) {
    for name in names {
        if !into.contains(&name) {
            into.push(name);
        }
    }
}

/// Who raised finding `k` of `findings-<round>.md`, in order: its own
/// `raised by:` line (a merged check's file); else its triage item's
/// `raised:` ids in `triage-<round>.md`, a panel item's `check-<i>` read as
/// the raisers of finding `i` of the last check before it; else none.
fn raisers(files: &Files, round: u32, k: u32) -> Vec<String> {
    if let Some(line) = files
        .get(&format!("findings-{round}.md"))
        .and_then(|text| section(text, k))
        .and_then(|lines| {
            lines[1..]
                .iter()
                .find_map(|line| line.strip_prefix("raised by:"))
        })
    {
        return names(line);
    }
    let Some(ids) = files
        .get(&format!("triage-{round}.md"))
        .and_then(|text| section(text, k))
        .and_then(|lines| {
            lines[1..]
                .iter()
                .find_map(|line| line.strip_prefix("raised:"))
        })
    else {
        return Vec::new();
    };
    let mut raised = Vec::new();
    for id in names(ids) {
        let Some((who, i)) = id.rsplit_once('-') else {
            continue;
        };
        let Some(i) = plain(i) else {
            continue;
        };
        if who == "check" {
            let earlier = finding_origin::last_check(files, round);
            if let Some(x) = earlier {
                add_all(&mut raised, raisers(files, x, i));
            }
        } else {
            add_all(&mut raised, vec![who.to_owned()]);
        }
    }
    raised
}

/// Refuse no reviewer, a name that is not lowercase letters, and a name
/// given twice.
fn check_reviewers(reviewers: &[String]) -> Result<(), String> {
    if reviewers.is_empty() {
        return Err("no reviewer given".to_owned());
    }
    let mut seen = BTreeSet::new();
    for reviewer in reviewers {
        if reviewer.is_empty() || !reviewer.bytes().all(|byte| byte.is_ascii_lowercase()) {
            return Err(format!(
                "`{reviewer}` is no reviewer's name: lowercase letters only"
            ));
        }
        if !seen.insert(reviewer.as_str()) {
            return Err(format!("reviewer {reviewer} is named twice"));
        }
    }
    Ok(())
}

/// One reviewer's share of a check round: the findings it checks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Share {
    pub reviewer: String,
    pub numbers: Vec<u32>,
}

impl Share {
    /// `<reviewer> <numbers, comma-separated>`.
    #[must_use]
    pub fn line(&self) -> String {
        format!("{} {}", self.reviewer, list(&self.numbers))
    }
}

/// Numbers comma-separated, or `none`.
fn list(numbers: &[u32]) -> String {
    if numbers.is_empty() {
        return "none".to_owned();
    }
    numbers
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// `checks plan`: who checks each finding of `findings-<round>.md`.
///
/// Each finding goes to each of `reviewers` (the first review's, in the
/// panel's order) that raised it, and one raised by none of them to the
/// first. One share per reviewer that checks any, in the reviewers' order.
///
/// # Errors
/// Refuses a reviewer named twice or not in lowercase letters, a missing
/// `findings-<round>.md`, one marked `after: <n>` (the check after
/// agreement gets no second round), and one with no finding to check.
pub fn plan(round: u32, reviewers: &[String], files: &Files) -> Result<Vec<Share>, String> {
    check_reviewers(reviewers)?;
    let name = format!("findings-{round}.md");
    let text = files
        .get(&name)
        .ok_or_else(|| format!("the step has no {name}"))?;
    if rounds::after_of(text).is_some() {
        return Err(format!(
            "{name} is the check after agreement's: it gets no second round"
        ));
    }
    let numbers: Vec<u32> = text
        .lines()
        .filter_map(rounds::finding_heading)
        .map(|(number, _)| number)
        .collect();
    if numbers.is_empty() {
        return Err(format!("{name} holds no finding to check"));
    }
    let mut shares: Vec<Share> = reviewers
        .iter()
        .map(|reviewer| Share {
            reviewer: reviewer.clone(),
            numbers: Vec::new(),
        })
        .collect();
    for k in numbers {
        let raised = raisers(files, round, k);
        let mut given = false;
        for share in &mut shares {
            if raised.contains(&share.reviewer) {
                share.numbers.push(k);
                given = true;
            }
        }
        if !given {
            shares[0].numbers.push(k);
        }
    }
    Ok(shares
        .into_iter()
        .filter(|share| !share.numbers.is_empty())
        .collect())
}

/// `checks substitute`: who checks in place of a failed reviewer.
///
/// `failed[0]` is a reviewer whose check failed after its retry, the later
/// names substitutes that failed too. The substitute is the next of
/// `reviewers` (in the panel's order) after `failed[0]`, wrapping to the
/// first, that is not in `failed`; `None` when no reviewer is left.
///
/// # Errors
/// Refuses a reviewer named twice or not in lowercase letters, no failed
/// reviewer, and a failed one not among the reviewers.
pub fn substitute(failed: &[String], reviewers: &[String]) -> Result<Option<String>, String> {
    check_reviewers(reviewers)?;
    let Some(first) = failed.first() else {
        return Err("no failed reviewer given".to_owned());
    };
    for name in failed {
        if !reviewers.contains(name) {
            return Err(format!("failed reviewer `{name}` is none of the reviewers"));
        }
    }
    let start = reviewers
        .iter()
        .position(|reviewer| reviewer == first)
        .unwrap_or_default();
    Ok((1..=reviewers.len())
        .map(|step| &reviewers[(start + step) % reviewers.len()])
        .find(|reviewer| !failed.contains(reviewer))
        .cloned())
}

/// One finding of a check file: its number, severity, whether it is new,
/// and its lines, its heading first and any `raised by:` line dropped.
struct Section<'a> {
    number: u32,
    blocking: bool,
    new: bool,
    lines: Vec<&'a str>,
}

/// One reviewer's `findings-<m>-<reviewer>.md`.
struct CheckFile<'a> {
    name: String,
    /// Who checked: its `checked by:` reviewer for a substitute's, else the
    /// reviewer.
    checker: String,
    heads: &'a str,
    settled: BTreeSet<u32>,
    later: BTreeSet<u32>,
    sections: Vec<Section<'a>>,
}

impl CheckFile<'_> {
    fn open(&self) -> impl Iterator<Item = &Section<'_>> {
        self.sections.iter().filter(|section| !section.new)
    }
}

/// `settled:` or `later:`'s value: `none` or numbers.
fn numbers(text: &str) -> Option<BTreeSet<u32>> {
    let text = text.trim();
    if text == "none" {
        return Some(BTreeSet::new());
    }
    text.split(',').map(|part| plain(part.trim())).collect()
}

/// The substitute a reviewer's file says checked for it, above its findings.
#[must_use]
pub fn checked_by(text: &str) -> Option<&str> {
    text.lines()
        .take_while(|line| numbered(line).is_none())
        .find_map(|line| line.strip_prefix("checked by:"))
        .map(str::trim)
}

fn parse_check<'a>(name: String, reviewer: &str, text: &'a str) -> Result<CheckFile<'a>, String> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let heads = lines
        .next()
        .and_then(|line| line.strip_prefix("heads:"))
        .map(str::trim)
        .ok_or_else(|| format!("{name} has no `heads:` line first"))?;
    let mut checker = None;
    let mut settled = None;
    let mut later = None;
    let mut sections: Vec<Section<'a>> = Vec::new();
    for line in text
        .lines()
        .skip_while(|line| !line.starts_with("heads:"))
        .skip(1)
    {
        if let Some(number) = numbered(line) {
            let (_, blocking) = rounds::finding_heading(line)
                .ok_or_else(|| format!("{name}'s `{line}` is a heading of neither kind"))?;
            sections.push(Section {
                number,
                blocking,
                new: line.trim_end().ends_with("(new)"),
                lines: vec![line],
            });
            continue;
        }
        if let Some(section) = sections.last_mut() {
            if !line.starts_with("raised by:") {
                section.lines.push(line);
            }
            continue;
        }
        let take = |key: &str, slot: &mut Option<BTreeSet<u32>>| -> Result<(), String> {
            if let Some(rest) = line.strip_prefix(key) {
                if slot.is_some() {
                    return Err(format!("{name} has two `{key}` lines"));
                }
                *slot =
                    Some(numbers(rest).ok_or_else(|| {
                        format!("{name}'s `{line}` is neither `none` nor numbers")
                    })?);
            }
            Ok(())
        };
        take("settled:", &mut settled)?;
        take("later:", &mut later)?;
        if let Some(rest) = line.strip_prefix("checked by:") {
            if checker.is_some() {
                return Err(format!("{name} has two `checked by:` lines"));
            }
            checker = Some(rest.trim().to_owned());
        }
    }
    for section in &mut sections {
        while section
            .lines
            .last()
            .is_some_and(|line| line.trim().is_empty())
        {
            section.lines.pop();
        }
    }
    let (Some(settled), Some(later)) = (settled, later) else {
        return Err(format!("{name} has no `settled:` and `later:` lines"));
    };
    Ok(CheckFile {
        name,
        checker: checker.unwrap_or_else(|| reviewer.to_owned()),
        heads,
        settled,
        later,
        sections,
    })
}

/// Whether `text` is in the form [`merge`] reads a check of `reviewer`'s in.
pub(super) fn check_in_form(reviewer: &str, text: &str) -> bool {
    parse_check(String::new(), reviewer, text).is_ok()
}

/// The highest finding number of the step's findings and triage files
/// before round `into`, `0` for none.
fn highest_before(files: &Files, into: u32) -> u32 {
    files
        .iter()
        .filter(|(name, _)| {
            (name.starts_with("findings-") || name.starts_with("triage-"))
                && rounds::round_of_any(name).is_some_and(|round| round < into)
        })
        .flat_map(|(_, text)| text.lines().filter_map(numbered))
        .max()
        .unwrap_or(0)
}

/// A merged check round's file and its counts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Merged {
    /// `findings-<into>.md`'s text.
    pub text: String,
    pub blocking: u32,
    pub not_blocking: u32,
    /// The file is there already with this text.
    pub kept: bool,
}

/// Where the checkers of one finding leave it.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Left {
    Settled,
    Later,
    Open,
}

/// Check each planned reviewer's file against its share and the severities
/// `source` gives the findings, and that all give the same heads.
fn check_files(shares: &[Share], checks: &[CheckFile<'_>], source: &str) -> Result<(), String> {
    let given: BTreeMap<u32, bool> = source.lines().filter_map(rounds::finding_heading).collect();
    for (share, file) in shares.iter().zip(checks) {
        if let Some(other) = checks.first().filter(|first| first.heads != file.heads) {
            return Err(format!(
                "{} and {} give different heads, {} and {}",
                other.name, file.name, other.heads, file.heads
            ));
        }
        let open: Vec<u32> = file.open().map(|section| section.number).collect();
        let disposed = file.settled.iter().chain(&file.later).chain(&open);
        if let Some(k) = disposed.clone().find(|k| !share.numbers.contains(k)) {
            return Err(format!(
                "{} checks finding {k}, which `checks plan` gave not to {}",
                file.name, share.reviewer
            ));
        }
        for k in &share.numbers {
            match disposed.clone().filter(|given| *given == k).count() {
                0 => return Err(format!("{} gives finding {k} no disposition", file.name)),
                1 => {}
                _ => return Err(format!("{} gives finding {k} two dispositions", file.name)),
            }
        }
        let later = file.later.iter().find_map(|k| {
            let blocking = given.get(k)?;
            panel_answer::later_fault(*k, *blocking)
        });
        let open = file.open().find_map(|section| {
            let blocking = given.get(&section.number)?;
            panel_answer::open_fault(section.number, section.blocking, *blocking)
        });
        if let Some(why) = later.or(open) {
            return Err(format!("{}: {why}", file.name));
        }
    }
    Ok(())
}

/// Whether every finding of a list is a failed job's or a conflict's, as
/// `checks red` and `merge-target` write them.
pub(super) fn generated(text: &str) -> bool {
    let mut headings = text.lines().filter(|line| line.starts_with("## "));
    let own = |line: &str| rounds::finding_heading(line).is_some() && after_form(line);
    headings.clone().next().is_some() && headings.all(own)
}

/// The lists the check in round `into`, whose source nothing records, may be
/// of: the newest before it that a review, a panel or a check made, and each
/// [`generated`] one after that. The newest is first.
pub(super) fn sources(files: &Files, into: u32) -> Vec<u32> {
    let mut sources = Vec::new();
    for round in (1..into).rev() {
        let Some(text) = files.get(&format!("findings-{round}.md")) else {
            continue;
        };
        sources.push(round);
        let judged = files.contains_key(&format!("triage-{round}.md"))
            || reviewer_file(files, round).is_some();
        if judged || !generated(text) {
            break;
        }
    }
    sources
}

/// The findings a list numbers, in order.
fn listed(files: &Files, round: u32) -> Vec<u32> {
    files
        .get(&format!("findings-{round}.md"))
        .into_iter()
        .flat_map(|text| text.lines())
        .filter_map(rounds::finding_heading)
        .map(|(number, _)| number)
        .collect()
}

/// Who was given round `round`'s findings to check in round `into`: its
/// record's plan, else, for a round of an earlier larch, the plan among the
/// reviewers that answered the first review. `None` when neither tells.
fn original(files: &Files, round: u32, into: u32) -> Result<Option<Vec<Share>>, String> {
    let record = inputs::of_round(files, into)?;
    if let Some(source) = record.as_ref().and_then(|record| record.source)
        && source != round
    {
        return Err(format!(
            "round {into} checks round {source}'s findings, not round {round}'s"
        ));
    }
    let Some(record) = record.filter(|record| !record.plan.is_empty()) else {
        let shares = inputs::plan(files, (into, round), &[])?;
        return Ok(Some(shares).filter(|shares| !shares.is_empty()));
    };
    let planned: BTreeSet<u32> = record
        .plan
        .iter()
        .flat_map(|share| share.numbers.iter().copied())
        .collect();
    if planned != listed(files, round).into_iter().collect() {
        return Err(format!(
            "round {into} was given other findings than findings-{round}.md lists"
        ));
    }
    Ok(Some(record.plan))
}

/// The reviewers with a file of round `round`.
pub(super) fn present(files: &Files, round: u32) -> Vec<String> {
    files
        .keys()
        .filter_map(|name| reviewed::reviewer_file(name))
        .filter(|(of, _)| *of == round)
        .map(|(_, reviewer)| reviewer.to_owned())
        .collect()
}

/// Whether round `into`'s checkers' files, as a check of round `source`'s
/// findings, make its `list`.
///
/// # Errors
/// Why they don't.
pub(super) fn made_of(files: &Files, source: u32, into: u32, list: &str) -> Result<(), String> {
    let shares = original(files, source, into)?;
    let shares = shares.map_or_else(|| plan(source, &present(files, into), files), Ok)?;
    let made = combine(source, into, &shares, files)?;
    if made.text.trim_end() == list.trim_end() {
        return Ok(());
    }
    Err(format!(
        "findings-{into}.md is not what `checks merge` makes of its checkers' files"
    ))
}

/// Hold round `into`'s `findings-<into>.md` to its checkers' files: it is what
/// [`merge`] makes of them. A check after agreement with no list is left to its
/// `exhausted-<into>.md`.
///
/// # Errors
/// What [`merge`] refuses, and a list that differs from its answers.
pub fn verify(into: u32, files: &Files) -> Result<(), String> {
    let name = format!("findings-{into}.md");
    let mark = files.get(&format!("after-{into}.md"));
    let Some(list) = files.get(&name) else {
        if mark.is_some() {
            return Ok(());
        }
        return Err(format!(
            "round {into}'s checks have no {name}: make it with `checks merge`"
        ));
    };
    let known = inputs::of_round(files, into)?
        .and_then(|record| record.source)
        .or_else(|| mark.and_then(|text| rounds::after_of(text)))
        .or_else(|| rounds::after_of(list));
    let sources = known.map_or_else(|| sources(files, into), |source| vec![source]);
    let mut faults = Vec::new();
    for source in &sources {
        let Err(why) = made_of(files, *source, into, list) else {
            return Ok(());
        };
        faults.push(if sources.len() > 1 {
            format!("as a check of findings-{source}.md, {why}")
        } else {
            why
        });
    }
    let fault = if faults.is_empty() {
        format!("no list before {name} has findings to check")
    } else {
        faults.join("; ")
    };
    Err(format!(
        "round {into}'s check does not hold: {fault}; complete its checkers' files, move {name} aside and run `checks merge` again"
    ))
}

/// `checks merge`: `findings-<into>.md` of each planned reviewer's
/// `findings-<into>-<reviewer>.md` for the findings of `findings-<round>.md`.
///
/// Its heads are the files' shared ones; `settled:` the findings every
/// checker of it settles; `later:` those some checker leaves for later and
/// none holds open; then each finding any checker holds open, with the first
/// one's text; then each new
/// finding, numbered past the step's highest before round `into`, in the
/// reviewers' order, then each file's. Under every heading, `raised by:`
/// names the open finding's checkers or the new finding's reviewer (a
/// substitute's file's `checked by:` reviewer). The check after agreement
/// (an `after-<into>.md` there) gets an `after: <round>` line after the heads.
///
/// # Errors
/// Refuses every case of [`plan`]'s, a planned reviewer's file missing,
/// files of different heads, a file checking a finding `plan` gave not to
/// it, a given finding with no disposition or two, a `findings-<into>.md`
/// there with other text, and an `after-<into>.md` marking another round; and
/// `reviewers` that would check other findings than the round gave out, an
/// answer the round asked nobody for, one by a party of no review, one that
/// leaves a blocking finding for later or changes an open one's severity, and
/// one the round's parts and ended calls do not show its checker made.
pub fn merge(round: u32, into: u32, reviewers: &[String], files: &Files) -> Result<Merged, String> {
    let given = plan(round, reviewers, files)?;
    let shares = original(files, round, into)?.unwrap_or_else(|| given.clone());
    if given.len() != shares.len() || given.iter().any(|share| !shares.contains(share)) {
        let lines = |shares: &[Share]| {
            shares
                .iter()
                .map(Share::line)
                .collect::<Vec<_>>()
                .join("; ")
        };
        return Err(format!(
            "round {into} gave its findings to {}, not to {}: name the first review's reviewers",
            lines(&shares),
            lines(&given)
        ));
    }
    let mut merged = combine(round, into, &shares, files)?;
    merged.kept = kept(files, &format!("findings-{into}.md"), &merged.text)?;
    Ok(merged)
}

/// Refuse a check made by none of the step's reviewers.
fn check_parties(into: u32, checks: &[CheckFile<'_>], files: &Files) -> Result<(), String> {
    let party = inputs::parties(files, into);
    if let Some(file) = checks
        .iter()
        .find(|file| !party.is_empty() && !party.contains(&file.checker))
    {
        return Err(format!(
            "{} is checked by {}, which is none of the step's reviewers",
            file.name, file.checker
        ));
    }
    Ok(())
}

/// Hold each check to what its round recorded: the findings its part gives,
/// and the newest call of its checker, a substitute's only once those before
/// it in the panel's order failed their retry. A round with no such file, of
/// an earlier larch, is held to nothing.
fn check_calls(
    into: u32,
    shares: &[Share],
    checks: &[CheckFile<'_>],
    files: &Files,
) -> Result<(), String> {
    let calls = Calls::ended(files, into);
    let parts: BTreeMap<&str, &str> = inputs::parts(files, into).collect();
    for (share, file) in shares.iter().zip(checks) {
        let (reviewer, checker) = (share.reviewer.as_str(), file.checker.as_str());
        if let Some(part) = parts.get(reviewer)
            && numbers(part) != Some(share.numbers.iter().copied().collect())
        {
            return Err(format!(
                "inputs-{into}-{reviewer}.md gives {reviewer} the findings {part}, not {}",
                list(&share.numbers)
            ));
        }
        if calls.is_empty() {
            continue;
        }
        if calls.answered(reviewer, checker) != Some(true) {
            return Err(format!(
                "{} is checked by {checker}, and no `inputs-{into}-{reviewer}-{checker}-…` file shows that its newest call for {reviewer} answered",
                file.name
            ));
        }
        if checker != reviewer && !stands_in(&calls, into, (reviewer, checker), files) {
            return Err(format!(
                "{} is checked by {checker}, and the round's calls do not show that {reviewer}, and each substitute before {checker}, failed its retry before that call",
                file.name
            ));
        }
    }
    Ok(())
}

/// Whether `checker` is the one [`substitute`] names for `reviewer`: each
/// before it failed its retry, for `reviewer` or on its own part, or answered
/// no first review and was not called for `reviewer`. Each failure, and each
/// failed retry for `reviewer`, comes before the call that stands in for it:
/// `checker`'s is the one that ran its CLI, not one that kept its answer.
fn stands_in(
    calls: &Calls<'_>,
    into: u32,
    (reviewer, checker): (&str, &str),
    files: &Files,
) -> bool {
    let Some(mut ready) = calls.failed(reviewer, reviewer) else {
        return false;
    };
    let order = inputs::substitutes(files, into);
    let reviewers: Vec<String> = order.iter().map(|(name, _)| name.clone()).collect();
    let mut failed = vec![reviewer.to_owned()];
    while let Ok(Some(next)) = substitute(&failed, &reviewers) {
        if next == checker {
            return calls.answer_started(reviewer, checker) >= Some(ready);
        }
        let called = calls.started(reviewer, &next);
        if called.is_some() || !order.contains(&(next.clone(), false)) {
            let retried = calls.failed(reviewer, &next);
            let stood = retried.filter(|_| called >= Some(ready));
            let Some(end) = stood.or_else(|| calls.failed(&next, &next)) else {
                return false;
            };
            ready = ready.max(end).max(retried.unwrap_or(end));
        }
        failed.push(next);
    }
    false
}

/// [`merge`] of the files of `shares`, whatever `findings-<into>.md` is there.
fn combine(round: u32, into: u32, shares: &[Share], files: &Files) -> Result<Merged, String> {
    if let Some(extra) = present(files, into)
        .iter()
        .find(|name| shares.iter().all(|share| share.reviewer != **name))
    {
        return Err(format!(
            "findings-{into}-{extra}.md is of a reviewer `checks plan` gave no finding"
        ));
    }
    let mut checks = Vec::with_capacity(shares.len());
    for share in shares {
        let name = format!("findings-{into}-{}.md", share.reviewer);
        let text = files
            .get(&name)
            .ok_or_else(|| format!("planned reviewer {} has no {name}", share.reviewer))?;
        checks.push(parse_check(name, &share.reviewer, text)?);
    }
    let source = files.get(&format!("findings-{round}.md"));
    check_files(shares, &checks, source.map_or("", String::as_str))?;
    check_parties(into, &checks, files)?;
    check_calls(into, shares, &checks, files)?;
    let given: BTreeSet<u32> = shares
        .iter()
        .flat_map(|share| share.numbers.iter().copied())
        .collect();
    let mut left: BTreeMap<u32, Left> = BTreeMap::new();
    let mut open: BTreeMap<u32, (Vec<String>, &Section<'_>)> = BTreeMap::new();
    for k in &given {
        let mut state = Left::Settled;
        for file in &checks {
            if file.later.contains(k) && state == Left::Settled {
                state = Left::Later;
            }
            if let Some(section) = file.open().find(|section| section.number == *k) {
                state = Left::Open;
                let entry = open.entry(*k).or_insert_with(|| (Vec::new(), section));
                if !entry.0.contains(&file.checker) {
                    entry.0.push(file.checker.clone());
                }
            }
        }
        left.insert(*k, state);
    }
    let pick = |want: Left| -> Vec<u32> {
        left.iter()
            .filter(|(_, state)| **state == want)
            .map(|(k, _)| *k)
            .collect()
    };
    let mut lines = vec![
        format!("heads: {}", checks[0].heads),
        format!("settled: {}", list(&pick(Left::Settled))),
        format!("later: {}", list(&pick(Left::Later))),
    ];
    let (mut blocking, mut not_blocking) = (0, 0);
    let mut count = |section: &Section<'_>| {
        if section.blocking {
            blocking += 1;
        } else {
            not_blocking += 1;
        }
    };
    for (checkers, section) in open.values() {
        count(section);
        lines.push(section.lines[0].to_owned());
        lines.push(format!("raised by: {}", checkers.join(", ")));
        lines.extend(section.lines[1..].iter().map(|line| (*line).to_owned()));
    }
    let mut next = highest_before(files, into);
    for file in &checks {
        for section in file.sections.iter().filter(|section| section.new) {
            count(section);
            next += 1;
            let (_, rest) = section.lines[0].split_once(". ").unwrap_or_default();
            lines.push(format!("## {next}. {rest}"));
            lines.push(format!("raised by: {}", file.checker));
            lines.extend(section.lines[1..].iter().map(|line| (*line).to_owned()));
        }
    }
    if let Some(mark) = files.get(&format!("after-{into}.md")) {
        match rounds::after_of(mark) {
            Some(after) if after == round => lines.insert(1, format!("after: {round}")),
            _ => {
                return Err(format!(
                    "after-{into}.md marks no check after agreement of round {round}"
                ));
            }
        }
    }
    let mut text = lines.join("\n");
    text.push('\n');
    Ok(Merged {
        text,
        blocking,
        not_blocking,
        kept: false,
    })
}

/// A finding heading the check after agreement takes: a conflict's or a
/// failed job's blocking finding.
pub(super) fn after_form(line: &str) -> bool {
    line.strip_prefix("## ")
        .and_then(|rest| rest.split_once(". "))
        .is_some_and(|(number, rest)| {
            plain(number).is_some()
                && (rest.starts_with("blocking: a conflict with ")
                    || rest.starts_with("blocking: the job "))
        })
}

/// A reviewer's `findings-<round>-<reviewer>.md` among `files`.
fn reviewer_file(files: &Files, round: u32) -> Option<&String> {
    let prefix = format!("findings-{round}-");
    files.keys().find(|name| {
        name.strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(".md"))
            .is_some_and(|reviewer| !reviewer.is_empty())
    })
}

/// A record file's text against what is there: `true` when it is there
/// with this text.
fn kept(files: &Files, name: &str, text: &str) -> Result<bool, String> {
    match files.get(name) {
        Some(there) if there == text => Ok(true),
        Some(_) => Err(format!("{name} is there with other text")),
        None => Ok(false),
    }
}

/// `checks after`'s mark and the check it plans.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct After {
    /// `after-<into>.md`'s text: `after: <round>`.
    pub text: String,
    /// `<the first reviewer> <every finding number, comma-separated>`.
    pub line: String,
    /// The mark is there already with this text.
    pub kept: bool,
}

/// `checks after`: mark round `into` as the one check after agreement of
/// round `round`'s fix, and give all its findings to the first reviewer.
///
/// # Errors
/// Refuses a reviewer named twice or not in lowercase letters; `into` not
/// past `round`; a missing `findings-<round>.md`, or a check's; a review's
/// round (a `triage-<round>.md` or a reviewer's `findings-<round>-<r>.md`
/// there); a round with no finding; a finding heading of neither a conflict
/// (`## <i>. blocking: a conflict with …`) nor a failed job
/// (`## <i>. blocking: the job …`); and an `after-<into>.md` there with other
/// text.
pub fn after(round: u32, into: u32, reviewers: &[String], files: &Files) -> Result<After, String> {
    check_reviewers(reviewers)?;
    if into <= round {
        return Err(format!("round {into} is not past round {round}"));
    }
    let name = format!("findings-{round}.md");
    let text = files
        .get(&name)
        .ok_or_else(|| format!("the step has no {name}"))?;
    if rounds::is_check(text) {
        return Err(format!(
            "{name} is a check's: a check's findings get no second round"
        ));
    }
    let triage = format!("triage-{round}.md");
    if let Some(own) = files
        .get_key_value(&triage)
        .map(|(name, _)| name)
        .or_else(|| reviewer_file(files, round))
    {
        return Err(format!("round {round} is a review's: the step has {own}"));
    }
    let mut numbers = Vec::new();
    for line in text.lines().filter(|line| line.starts_with("## ")) {
        if !after_form(line) {
            return Err(format!(
                "{name}'s `{line}` is neither a conflict's nor a failed job's finding"
            ));
        }
        numbers.extend(numbered(line));
    }
    if numbers.is_empty() {
        return Err(format!("{name} holds no finding"));
    }
    let mark = format!("after: {round}\n");
    let kept = kept(files, &format!("after-{into}.md"), &mark)?;
    Ok(After {
        text: mark,
        line: format!("{} {}", reviewers[0], list(&numbers)),
        kept,
    })
}

/// `checks exhausted`: the record of a check after agreement that no
/// reviewer's call could make, `exhausted-<into>.md`'s text `exhausted:
/// <round>`, and whether it is there already.
///
/// # Errors
/// Refuses with no `after-<into>.md` marking round `round`, a
/// `findings-<into>.md` or a reviewer's `findings-<into>-<r>.md` there (the
/// check ran: merge it), and an `exhausted-<into>.md` there with other text.
pub fn exhausted(round: u32, into: u32, files: &Files) -> Result<(String, bool), String> {
    let mark = format!("after-{into}.md");
    match files.get(&mark).and_then(|text| rounds::after_of(text)) {
        Some(after) if after == round => {}
        Some(after) => {
            return Err(format!(
                "{mark} marks round {after}'s check, not round {round}'s"
            ));
        }
        None => {
            return Err(format!(
                "no {mark} marks round {round}'s check after agreement"
            ));
        }
    }
    let merged = format!("findings-{into}.md");
    if let Some(ran) = files
        .get_key_value(&merged)
        .map(|(name, _)| name)
        .or_else(|| reviewer_file(files, into))
    {
        return Err(format!("the check ran: {ran} is there, so merge it"));
    }
    let text = format!("exhausted: {round}\n");
    let kept = kept(files, &format!("exhausted-{into}.md"), &text)?;
    Ok((text, kept))
}

/// What a red pipeline's CI wait output makes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Red {
    /// The round's findings: one blocking finding per failed job.
    Findings { text: String, jobs: u32 },
    /// Every failed job failed for the infrastructure, its retries spent:
    /// the pipeline's URL, to escalate.
    Infra(String),
}

/// A CI wait's `failed <job> <name> <reason> <url>` line: the job's name
/// (its `workflow/name`, not the forge's id) and its log URL (`-` when the
/// line has none). `None` for a line of another form.
#[must_use]
pub fn failed_job(line: &str) -> Option<(&str, &str)> {
    let words: Vec<&str> = line.split_whitespace().collect();
    if words.first() != Some(&"failed") || !(4..=5).contains(&words.len()) {
        return None;
    }
    Some((words[2], words.get(4).copied().unwrap_or("-")))
}

/// `checks red`: a red pipeline's round of its CI wait's output.
///
/// Each `failed <job> <name> <reason> <url>` line is a finding `## <i>.
/// blocking: the job <name> failed` with the job's log URL under it,
/// numbered from 1. An all-infrastructure red (its `infra <url>` line) gives
/// that URL.
///
/// # Errors
/// Refuses output that is no red, a `failed` line of another form, and a red
/// with no failed job.
pub fn red(ci: &str) -> Result<Red, String> {
    let first = ci
        .lines()
        .find(|line| !line.trim().is_empty())
        .ok_or_else(|| "the CI wait's output is empty".to_owned())?;
    if !first.starts_with("red ") {
        return Err(format!("the CI wait's output is no red: `{first}`"));
    }
    if let Some(url) = ci.lines().find_map(|line| line.strip_prefix("infra ")) {
        return Ok(Red::Infra(url.trim().to_owned()));
    }
    let mut text = String::new();
    let mut jobs = 0;
    for line in ci.lines() {
        if line.split_whitespace().next() != Some("failed") {
            continue;
        }
        let Some((name, url)) = failed_job(line) else {
            return Err(format!(
                "`{line}` is no `failed <job> <name> <reason> <url>` line"
            ));
        };
        jobs += 1;
        let _ = writeln!(text, "## {jobs}. blocking: the job {name} failed\n{url}");
    }
    if jobs == 0 {
        return Err("the red names no failed job".to_owned());
    }
    Ok(Red::Findings { text, jobs })
}

#[cfg(test)]
mod after_tests;
#[cfg(test)]
mod tests;
