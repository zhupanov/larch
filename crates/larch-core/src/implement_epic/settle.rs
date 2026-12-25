//! Protocol 2's triage and its tally, `settle` (#9185).
//!
//! Once a step's review round `n` has run, the owner triages every
//! reviewer's findings into one numbered list, `triage-<n>.md`, and marks
//! each item `accepted` or `contested`. The parties vote on the contested
//! items in at most two discussion rounds, `vote-<n>-<k>-<party>.md`.
//! [`settle`] checks those files and tallies each item by fixed rules, so the
//! owner never counts votes. It reads only the files it is given; the CLI
//! reads them from the step directory in one scan.

use super::{caps, finding_origin, inputs, rounds, timeline::Settled};
use std::collections::{BTreeMap, BTreeSet};

/// The owner's party name.
pub const OWNER: &str = "owner";

/// The reviewer that stands in when every reviewer's call of a round failed.
pub const STAND_IN: &str = "opus";

/// Whether `settle` reads a file of this name: a findings, check, triage,
/// or vote file, or a round's record.
#[must_use]
pub fn reads(name: &str) -> bool {
    rounds::is_round_file_name(name)
        && (["findings-", "after-", "triage-", "vote-"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
            || (name.starts_with("inputs-") && rounds::round_of_any(name).is_some()))
}

/// A number written plainly: digits with no leading zero, 1 or more.
pub(super) fn number(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) || text.starts_with('0') {
        return None;
    }
    text.parse().ok()
}

const fn severity_word(blocking: bool) -> &'static str {
    if blocking { "blocking" } else { "not blocking" }
}

/// A ballot's or an item's severity: `blocking` (true) or `not blocking`.
pub(crate) fn severity(text: &str) -> Option<bool> {
    match text.trim() {
        "blocking" => Some(true),
        "not blocking" => Some(false),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Accepted,
    Contested,
}

#[derive(Debug)]
struct Fix {
    id: String,
    /// How many ids its parentheses name.
    raisers: usize,
    /// The fix's text, trimmed.
    text: String,
}

#[derive(Debug, Default)]
struct Item {
    kind: Option<Kind>,
    raised: Option<Vec<String>>,
    severity_line: bool,
    blocking: bool,
    fixes: Vec<Fix>,
}

impl Item {
    /// The item's first fix, the one an accepted item is fixed with.
    fn first_fix(&self) -> String {
        self.fixes
            .first()
            .map_or_else(|| "-".to_owned(), |fix| fix.id.clone())
    }

    /// The base fix: the triage fix with the most ids in its parentheses,
    /// then the first.
    fn base_fix(&self) -> String {
        self.fixes
            .iter()
            .fold(None::<&Fix>, |best, fix| match best {
                Some(best) if best.raisers >= fix.raisers => Some(best),
                _ => Some(fix),
            })
            .map_or_else(|| "-".to_owned(), |fix| fix.id.clone())
    }
}

#[derive(Debug, Default)]
struct Triage {
    reviewers: Vec<String>,
    items: BTreeMap<u32, Item>,
}

impl Triage {
    fn names(&self, party: &str) -> bool {
        self.reviewers.iter().any(|name| name == party)
    }

    fn contested(&self) -> BTreeSet<u32> {
        self.items
            .iter()
            .filter(|(_, item)| item.kind == Some(Kind::Contested))
            .map(|(m, _)| *m)
            .collect()
    }
}

enum Place {
    Preamble,
    Item(u32),
    Skip,
}

fn parse_triage(round: u32, text: &str, faults: &mut Vec<String>) -> Triage {
    let mut triage = Triage::default();
    let mut reviewers_line = false;
    let mut place = Place::Preamble;
    for line in text.lines() {
        if line.starts_with("## ") {
            place = item_heading(line, &mut triage.items, faults);
            continue;
        }
        match place {
            Place::Preamble => {
                if let Some(rest) = line.strip_prefix("reviewers:")
                    && !reviewers_line
                {
                    reviewers_line = true;
                    triage.reviewers = rest.split_whitespace().map(str::to_owned).collect();
                }
            }
            Place::Item(m) => {
                if let Some(item) = triage.items.get_mut(&m) {
                    item_line(m, line, item, faults);
                }
            }
            Place::Skip => {}
        }
    }
    check_items(round, &triage, faults);
    triage
}

fn check_items(round: u32, triage: &Triage, faults: &mut Vec<String>) {
    if triage.reviewers.is_empty() {
        faults.push(format!(
            "triage-{round}.md names no reviewer in its `reviewers:` line"
        ));
    }
    let mut named = BTreeSet::new();
    for reviewer in &triage.reviewers {
        if reviewer == OWNER || !super::is_token(reviewer) || !named.insert(reviewer) {
            faults.push(format!(
                "triage-{round}.md's `reviewers:` line names `{reviewer}`, which is no reviewer's name or is named twice"
            ));
        }
    }
    for (m, item) in &triage.items {
        if item.raised.as_ref().is_none_or(Vec::is_empty) {
            faults.push(format!("item {m} has no `raised:` line"));
        }
        if !item.severity_line {
            faults.push(format!("item {m} has no `severity:` line"));
        }
        if item.fixes.is_empty() {
            faults.push(format!("item {m} has no fix line"));
        }
    }
}

fn item_heading(line: &str, items: &mut BTreeMap<u32, Item>, faults: &mut Vec<String>) -> Place {
    let Some((m, rest)) = line[3..]
        .split_once(". ")
        .and_then(|(m, rest)| Some((number(m)?, rest)))
    else {
        faults.push(format!(
            "`{line}` is no item heading: want `## <m>. accepted|contested: <one line>`"
        ));
        return Place::Skip;
    };
    if items.contains_key(&m) {
        faults.push(format!("item {m} is numbered twice"));
        return Place::Skip;
    }
    let kind = if rest.starts_with("accepted:") {
        Some(Kind::Accepted)
    } else if rest.starts_with("contested:") {
        Some(Kind::Contested)
    } else {
        faults.push(format!(
            "item {m} is of neither kind: want `accepted` or `contested`"
        ));
        None
    };
    items.insert(
        m,
        Item {
            kind,
            ..Item::default()
        },
    );
    Place::Item(m)
}

fn item_line(m: u32, line: &str, item: &mut Item, faults: &mut Vec<String>) {
    if let Some(rest) = line.strip_prefix("raised:") {
        if item.raised.is_none() {
            item.raised = Some(
                rest.split(',')
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned)
                    .collect(),
            );
        }
    } else if let Some(rest) = line.strip_prefix("severity:") {
        if item.severity_line {
            return;
        }
        item.severity_line = true;
        match severity(rest) {
            Some(blocking) => item.blocking = blocking,
            None => faults.push(format!(
                "item {m}'s severity `{}` is neither `blocking` nor `not blocking`",
                rest.trim()
            )),
        }
    } else if let Some(rest) = line.strip_prefix("fix ") {
        match parse_fix(rest) {
            None => faults.push(format!(
                "item {m}'s line `{line}` is no fix line: want `fix <m><letter> (<ids>): <fix>`"
            )),
            Some((number, fix)) if number != m => faults.push(format!(
                "item {m} has fix line `fix {}`, numbered for item {number}",
                fix.id
            )),
            Some((_, fix)) if item.fixes.iter().any(|known| known.id == fix.id) => {
                faults.push(format!("item {m} has fix {} twice", fix.id));
            }
            Some((_, fix)) => item.fixes.push(fix),
        }
    }
}

/// `<m><letter> (<ids>): <fix>`: the item number and the fix.
fn parse_fix(rest: &str) -> Option<(u32, Fix)> {
    let (id, rest) = rest.split_once(' ')?;
    let item = number(id.strip_suffix(|letter: char| letter.is_ascii_lowercase())?)?;
    let (ids, after) = rest.strip_prefix('(')?.split_once(')')?;
    let text = after.strip_prefix(':')?.trim().to_owned();
    let raisers = ids.split(',').filter(|id| !id.trim().is_empty()).count();
    Some((
        item,
        Fix {
            id: id.to_owned(),
            raisers,
            text,
        },
    ))
}

/// A findings file's numbered findings and whether each is blocking.
fn findings(text: &str) -> BTreeMap<u32, bool> {
    text.lines().filter_map(rounds::finding_heading).collect()
}

/// The findings of the last check before round `round`.
fn last_check(round: u32, files: &BTreeMap<String, String>) -> Option<BTreeMap<u32, bool>> {
    let m = finding_origin::last_check(files, round)?;
    files
        .get(&format!("findings-{m}.md"))
        .map(|text| findings(text))
}

/// Whether round `round`'s triage was completed before the severity rule: its
/// list is compiled, and no record up to it is of a larch with the rule.
fn completed(round: u32, files: &BTreeMap<String, String>) -> bool {
    files.contains_key(&format!("findings-{round}.md")) && !inputs::holds_severity(files, round)
}

/// An accepted item keeps the highest severity its raisers gave: a lower one
/// is a dispute, for the panel's vote. `raised` gives each finding's severity.
fn lowered(triage: &Triage, raised: &BTreeMap<String, bool>, faults: &mut Vec<String>) {
    for (m, item) in &triage.items {
        if item.kind != Some(Kind::Accepted) || item.blocking || !item.severity_line {
            continue;
        }
        let ids: BTreeSet<&String> = item.raised.iter().flatten().collect();
        for id in ids {
            if raised.get(id) == Some(&true) {
                faults.push(format!(
                    "item {m} is accepted as not blocking, and `{id}` is blocking: make it `contested`, for the vote on its severity"
                ));
            }
        }
    }
}

/// Check the reviewers' findings files and that every finding is in exactly
/// one item; in a panel round, the check's findings and the end path.
/// Returns whether the round is a panel round. `migrated`: the step was
/// migrated from protocol 1, and its version-58 rounds count toward its cap.
fn check_findings(
    round: u32,
    triage: &Triage,
    files: &BTreeMap<String, String>,
    migrated: bool,
    faults: &mut Vec<String>,
) -> bool {
    let prefix = format!("findings-{round}-");
    let present: BTreeMap<&str, &String> = files
        .iter()
        .filter_map(|(name, text)| {
            let reviewer = name.strip_prefix(&prefix)?.strip_suffix(".md")?;
            (!reviewer.is_empty()).then_some((reviewer, text))
        })
        .collect();
    let check = if present.is_empty() {
        last_check(round, files)
    } else {
        None
    };
    // Each known finding id, and whether it must be in an item.
    let mut known: BTreeMap<String, bool> = BTreeMap::new();
    let mut severities: BTreeMap<String, bool> = BTreeMap::new();
    if let Some(check) = &check {
        for (number, blocking) in check {
            known.insert(format!("check-{number}"), false);
            severities.insert(format!("check-{number}"), *blocking);
        }
        end_path(round, triage, check, files, migrated, faults);
        let raised: BTreeMap<u32, Vec<String>> = triage
            .items
            .iter()
            .map(|(m, item)| (*m, item.raised.clone().unwrap_or_default()))
            .collect();
        faults.extend(caps::panel_faults(round, &raised, check, files, migrated));
    } else {
        for reviewer in &triage.reviewers {
            match present.get(reviewer.as_str()) {
                Some(text) => {
                    for (number, blocking) in findings(text) {
                        known.insert(format!("{reviewer}-{number}"), true);
                        severities.insert(format!("{reviewer}-{number}"), blocking);
                    }
                }
                None => faults.push(format!(
                    "reviewer {reviewer} has no findings-{round}-{reviewer}.md"
                )),
            }
        }
    }
    for reviewer in present.keys() {
        if !triage
            .reviewers
            .iter()
            .any(|named| named.as_str() == *reviewer)
        {
            faults.push(format!(
                "findings-{round}-{reviewer}.md is of a reviewer the `reviewers:` line does not name"
            ));
        }
    }
    cover(round, triage, &known, faults);
    if !completed(round, files) {
        lowered(triage, &severities, faults);
    }
    check.is_some()
}

fn cover(round: u32, triage: &Triage, known: &BTreeMap<String, bool>, faults: &mut Vec<String>) {
    let mut items_of: BTreeMap<&str, Vec<u32>> = BTreeMap::new();
    for (m, item) in &triage.items {
        let ids: BTreeSet<&String> = item.raised.iter().flatten().collect();
        for id in ids {
            if known.contains_key(id) {
                items_of.entry(id.as_str()).or_default().push(*m);
            } else {
                faults.push(format!(
                    "item {m} raises `{id}`, which is no finding of round {round}"
                ));
            }
        }
    }
    for (id, must) in known {
        match items_of.get(id.as_str()).map_or(&[][..], Vec::as_slice) {
            [] if *must => faults.push(format!("finding {id} is in no item")),
            [] | [_] => {}
            many => faults.push(format!(
                "finding {id} is in two items: {}",
                many.iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }
}

/// Past the step's last review round (3), every blocking finding `i` of the
/// last check must be a contested item `i` raised by `check-<i>` alone.
fn end_path(
    round: u32,
    triage: &Triage,
    check: &BTreeMap<u32, bool>,
    files: &BTreeMap<String, String>,
    migrated: bool,
    faults: &mut Vec<String>,
) {
    let ran = caps::cap_rounds(files, migrated)
        .into_iter()
        .filter(|ran| *ran < round)
        .count();
    if ran < caps::REVIEW_CAP {
        return;
    }
    for (i, _) in check.iter().filter(|(_, blocking)| **blocking) {
        let id = format!("check-{i}");
        let held = triage.items.get(i).is_some_and(|item| {
            item.kind == Some(Kind::Contested) && item.raised.as_deref() == Some(&[id.clone()][..])
        });
        if !held {
            faults.push(format!(
                "the panel past the step's 3 review rounds has no contested item {i} raised by `{id}` alone, for the last check's blocking finding {i}"
            ));
        }
    }
}

/// A ballot's kind, the one grammar of a vote file's ballot heads, which
/// `settle` tallies and `review-cli` writes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Choice {
    Keep,
    Drop,
    Amend(String),
    New,
}

/// Why a ballot's head is no [`Choice`]: a bare `amend`, or no kind at all.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NoChoice {
    BareAmend,
    NoKind,
}

/// A ballot heading's head, the text after `## <m>. ` and before its
/// first `:`: `keep`, `drop`, `amend new`, or `amend <fix id>`, the id one
/// word.
pub(crate) fn choice(head: &str) -> Result<Choice, NoChoice> {
    match head.trim() {
        "keep" => Ok(Choice::Keep),
        "drop" => Ok(Choice::Drop),
        "amend new" => Ok(Choice::New),
        "amend" => Err(NoChoice::BareAmend),
        other => match other.strip_prefix("amend ").map(str::trim) {
            Some(id) if !id.contains(char::is_whitespace) => Ok(Choice::Amend(id.to_owned())),
            _ => Err(NoChoice::NoKind),
        },
    }
}

/// The value of the first of `lines` that starts with `key`, trimmed.
pub(crate) fn value<'a>(lines: &[&'a str], key: &str) -> Option<&'a str> {
    lines
        .iter()
        .find_map(|line| line.strip_prefix(key).map(str::trim))
}

#[derive(Clone, Debug)]
struct Ballot {
    choice: Choice,
    blocking: bool,
    /// An `amend new`'s `fix:` text, trimmed.
    fix: Option<String>,
}

#[derive(Debug, Default)]
struct Vote {
    none: bool,
    ballots: BTreeMap<u32, Ballot>,
}

/// One `## ` heading of a vote file or a compiled list, and the lines under
/// it.
pub(crate) struct Section<'a> {
    pub(crate) heading: &'a str,
    pub(crate) lines: Vec<&'a str>,
}

/// A vote file's `none:` reason, when its first non-blank line after an
/// optional `heads:` line is `none:` (as [`rounds::is_marker_vote`] reads
/// it), and whether any non-blank line follows it.
fn none_of(text: &str) -> Option<(&str, bool)> {
    let (first, more) = rounds::vote_lead(text)?;
    Some((first.strip_prefix("none:")?.trim(), more))
}

/// A vote file's or a compiled list's sections; lines before the first
/// heading are in none.
pub(crate) fn sections<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<Section<'a>> {
    let mut sections: Vec<Section<'a>> = Vec::new();
    for line in lines {
        if line.starts_with("## ") {
            sections.push(Section {
                heading: line,
                lines: Vec::new(),
            });
        } else if let Some(section) = sections.last_mut() {
            section.lines.push(line);
        }
    }
    sections
}

/// What one discussion round checks a vote against.
struct Ground<'a> {
    /// The items open in this round.
    open: &'a BTreeSet<u32>,
    /// Contested items settled in an earlier round: their ballots are ignored.
    frozen: &'a BTreeSet<u32>,
}

fn parse_vote(
    file: &str,
    party: &str,
    text: &str,
    ground: &Ground<'_>,
    faults: &mut Vec<String>,
) -> Vote {
    let sections = sections(text.lines());
    if let Some((why, more)) = none_of(text) {
        if party == OWNER {
            faults.push(format!(
                "{file} is `none:`, but the owner makes no call that can fail"
            ));
        }
        if why.is_empty() {
            faults.push(format!("{file}'s `none:` gives no reason"));
        }
        if !sections.is_empty() {
            faults.push(format!("{file} holds `none:` beside ballots"));
        } else if more {
            faults.push(format!("{file} holds `none:` beside other lines"));
        }
        return Vote {
            none: true,
            ballots: BTreeMap::new(),
        };
    }
    let mut vote = Vote::default();
    let mut seen = BTreeSet::new();
    for section in &sections {
        let Some((m, rest)) = section.heading[3..]
            .split_once(". ")
            .and_then(|(m, rest)| Some((number(m)?, rest)))
        else {
            faults.push(no_kind(file, section.heading));
            continue;
        };
        if ground.frozen.contains(&m) {
            continue;
        }
        if !seen.insert(m) {
            faults.push(format!("{file} has two ballots for item {m}"));
        } else if !ground.open.contains(&m) {
            faults.push(format!(
                "{file} votes on item {m}, which is no contested item"
            ));
        } else if let Some(ballot) = parse_ballot(file, m, rest, section, faults) {
            vote.ballots.insert(m, ballot);
        }
    }
    for m in ground.open.difference(&seen) {
        faults.push(format!("{file} has no ballot for open item {m}"));
    }
    vote
}

fn no_kind(file: &str, heading: &str) -> String {
    format!(
        "{file}: `{heading}` is a ballot of no kind: want `## <m>. keep|drop|amend <fix id>|amend new: <reason>`"
    )
}

fn parse_ballot(
    file: &str,
    m: u32,
    rest: &str,
    section: &Section<'_>,
    faults: &mut Vec<String>,
) -> Option<Ballot> {
    let head = rest.split_once(':').map_or(rest, |(head, _)| head);
    let choice = match choice(head) {
        Ok(choice) => choice,
        Err(NoChoice::BareAmend) => {
            faults.push(format!("{file}: item {m}'s amend names no alternative"));
            return None;
        }
        Err(NoChoice::NoKind) => {
            faults.push(no_kind(file, section.heading));
            return None;
        }
    };
    let value = |key: &str| value(&section.lines, key);
    let blocking = match value("severity:") {
        None => {
            faults.push(format!("{file}: item {m}'s ballot has no `severity:` line"));
            None
        }
        Some(text) => severity(text).or_else(|| {
            faults.push(format!(
                "{file}: item {m}'s severity `{text}` is neither `blocking` nor `not blocking`"
            ));
            None
        }),
    };
    let fix = value("fix:").filter(|text| !text.is_empty());
    if choice == Choice::New && fix.is_none() {
        faults.push(format!("{file}: item {m}'s `amend new` has no `fix:` line"));
        return None;
    }
    Some(Ballot {
        choice,
        blocking: blocking?,
        fix: fix.map(str::to_owned),
    })
}

/// How an item settled.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Settlement {
    Fix {
        id: String,
        blocking: bool,
        how: String,
    },
    Drop {
        how: String,
    },
}

/// The fix an amendment or a new fix names: `<id>`, or `<m>.<k>.<party>`.
fn named(m: u32, k: u32, party: &str, ballot: &Ballot) -> Option<String> {
    match &ballot.choice {
        Choice::Amend(id) => Some(id.clone()),
        Choice::New => Some(format!("{m}.{k}.{party}")),
        Choice::Keep | Choice::Drop => None,
    }
}

/// Rule 11: which fix the deciding round's ballots choose.
fn choose_fix(m: u32, k: u32, item: &Item, ballots: &[(&str, &Ballot)]) -> String {
    let base = item.base_fix();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for (party, ballot) in ballots {
        if let Some(id) = named(m, k, party, ballot) {
            *counts.entry(id).or_default() += 1;
        }
    }
    let Some(most) = counts.values().copied().max() else {
        return base;
    };
    let tied: Vec<&String> = counts
        .iter()
        .filter(|(_, count)| **count == most)
        .map(|(id, _)| id)
        .collect();
    if let [only] = tied.as_slice() {
        return (*only).clone();
    }
    if ballots.iter().any(|(party, ballot)| {
        ballot.choice == Choice::Keep || named(m, k, party, ballot).as_ref() == Some(&base)
    }) {
        return base;
    }
    ballots
        .iter()
        .find_map(|(party, ballot)| named(m, k, party, ballot).filter(|id| tied.contains(&id)))
        .unwrap_or(base)
}

/// With `p` parties, a side wins with `p - 1` of them when `p` is 3 or more,
/// and with all of them otherwise.
const fn threshold(parties: usize) -> usize {
    if parties >= 3 { parties - 1 } else { parties }
}

/// Tally one open item in discussion round `k`: settled by the threshold, by
/// a majority after round 2, or still open (`None`).
fn decide(m: u32, k: u32, item: &Item, ballots: &[(&str, &Ballot)]) -> Option<Settlement> {
    let parties = ballots.len();
    let wins = threshold(parties);
    let fixes = ballots
        .iter()
        .filter(|(_, ballot)| ballot.choice != Choice::Drop)
        .count();
    let drops = parties - fixes;
    let blocking = ballots.iter().filter(|(_, ballot)| ballot.blocking).count();
    let not_blocking = parties - blocking;
    let agreed = format!("agreed {k}");
    if drops >= wins {
        return Some(Settlement::Drop { how: agreed });
    }
    let settled_severity = if blocking >= wins {
        Some(true)
    } else if not_blocking >= wins {
        Some(false)
    } else {
        None
    };
    if fixes >= wins
        && let Some(blocking) = settled_severity
    {
        return Some(Settlement::Fix {
            id: choose_fix(m, k, item, ballots),
            blocking,
            how: agreed,
        });
    }
    if k < 2 {
        return None;
    }
    let how = if fixes == drops || blocking == not_blocking {
        "tie"
    } else {
        "majority"
    }
    .to_owned();
    Some(if fixes >= drops {
        Settlement::Fix {
            id: choose_fix(m, k, item, ballots),
            blocking: blocking >= not_blocking,
            how,
        }
    } else {
        Settlement::Drop { how }
    })
}

/// The tally across both discussion rounds.
struct Tally<'a> {
    round: u32,
    triage: &'a Triage,
    /// Contested items settled so far.
    settled: BTreeMap<u32, Settlement>,
    /// Every `amend new` with a `fix:` line, `(k, party, item)`, and its
    /// text.
    new_fixes: BTreeMap<(u32, String, u32), String>,
    outages: Vec<String>,
}

impl<'a> Tally<'a> {
    const fn new(round: u32, triage: &'a Triage) -> Self {
        Self {
            round,
            triage,
            settled: BTreeMap::new(),
            new_fixes: BTreeMap::new(),
            outages: Vec::new(),
        }
    }

    /// The contested items still open, and those settled.
    fn open(&self) -> (BTreeSet<u32>, BTreeSet<u32>) {
        self.triage
            .contested()
            .into_iter()
            .partition(|m| !self.settled.contains_key(m))
    }

    /// Whether every reviewer's vote of a discussion round is `none:`, so that
    /// the stand-in's counts.
    fn all_failed(&self, votes: &BTreeMap<&str, &str>) -> bool {
        self.triage.reviewers.iter().all(|reviewer| {
            votes
                .get(reviewer.as_str())
                .is_some_and(|text| none_of(text).is_some())
        })
    }

    /// Rule 12: whether an amend in round `k` on item `m` names a fix a
    /// ballot may name.
    fn known_fix(&self, id: &str, m: u32, k: u32) -> bool {
        let Some((item, rest)) = id.split_once('.') else {
            return self
                .triage
                .items
                .get(&m)
                .is_some_and(|item| item.fixes.iter().any(|fix| fix.id == id));
        };
        let Some((j, party)) = rest.split_once('.') else {
            return false;
        };
        let (Some(item), Some(j)) = (number(item), number(j)) else {
            return false;
        };
        item == m
            && j <= k
            && (j < k || party == OWNER)
            && self.new_fixes.contains_key(&(j, party.to_owned(), m))
    }

    /// One discussion round `k`: check its vote files, and when every
    /// expected party has a file, settle what it decides. Returns whether the
    /// round is complete.
    fn discuss(
        &mut self,
        k: u32,
        open: &BTreeSet<u32>,
        frozen: &BTreeSet<u32>,
        files: &BTreeMap<&str, &str>,
        faults: &mut Vec<String>,
    ) -> bool {
        let triage = self.triage;
        let reviewers = &triage.reviewers;
        let stand_in = !reviewers.iter().any(|reviewer| reviewer == STAND_IN);
        let outage = self.all_failed(files);
        let votes = self.read_votes(k, open, frozen, files, outage, faults);
        if open.is_empty() {
            return true;
        }
        let has = |party: &str| votes.contains_key(party);
        let is_none = |party: &str| votes.get(party).is_some_and(|vote| vote.none);
        let mut complete = has(OWNER) && reviewers.iter().all(|reviewer| has(reviewer));
        let mut parties: Vec<&str> = std::iter::once(OWNER)
            .chain(reviewers.iter().map(String::as_str))
            .filter(|party| has(party) && !is_none(party))
            .collect();
        let mut outage_fix = false;
        if outage {
            if !stand_in || is_none(STAND_IN) {
                outage_fix = complete;
                if complete {
                    self.outages.push(format!("outage {k} fix"));
                }
            } else if has(STAND_IN) {
                self.outages.push(format!("outage {k} opus voted"));
                parties.push(STAND_IN);
            } else {
                self.outages.push(format!("outage {k} opus due"));
                complete = false;
            }
        }
        if complete && parties.is_empty() {
            faults.push(format!(
                "discussion {k} of round {} is complete with no party",
                self.round
            ));
        }
        if !faults.is_empty() || !complete {
            return false;
        }
        for m in open {
            let Some(item) = triage.items.get(m) else {
                continue;
            };
            let settlement = if outage_fix {
                Some(Settlement::Fix {
                    id: item.base_fix(),
                    blocking: item.blocking,
                    how: "tie".to_owned(),
                })
            } else {
                let ballots: Vec<(&str, &Ballot)> = parties
                    .iter()
                    .filter_map(|party| Some((*party, votes.get(*party)?.ballots.get(m)?)))
                    .collect();
                decide(*m, k, item, &ballots)
            };
            if let Some(settlement) = settlement {
                self.settled.insert(*m, settlement);
            }
        }
        true
    }

    /// Read round `k`'s vote files: refuse those of no expected party, check
    /// every counted party's file, and keep each `amend new` with a fix. The
    /// stand-in's file outside an outage counts for no one and is not checked.
    fn read_votes<'f>(
        &mut self,
        k: u32,
        open: &BTreeSet<u32>,
        frozen: &BTreeSet<u32>,
        files: &BTreeMap<&'f str, &'f str>,
        stand_in_counts: bool,
        faults: &mut Vec<String>,
    ) -> BTreeMap<&'f str, Vote> {
        let ground = Ground { open, frozen };
        let mut votes = BTreeMap::new();
        for (party, text) in files {
            let file = format!("vote-{}-{k}-{party}.md", self.round);
            let reviewer = self
                .triage
                .reviewers
                .iter()
                .any(|name| name.as_str() == *party);
            if *party != OWNER && !reviewer && *party != STAND_IN {
                faults.push(format!("{file} is a vote of `{party}`, no expected party"));
                continue;
            }
            let mut ignored = Vec::new();
            let sink = if *party == STAND_IN && !reviewer && !stand_in_counts {
                &mut ignored
            } else {
                &mut *faults
            };
            let vote = parse_vote(&file, party, text, &ground, sink);
            for (m, ballot) in &vote.ballots {
                if ballot.choice == Choice::New {
                    self.new_fixes.insert(
                        (k, (*party).to_owned(), *m),
                        ballot.fix.clone().unwrap_or_default(),
                    );
                }
            }
            votes.insert(*party, vote);
        }
        for (party, vote) in &votes {
            if *party == STAND_IN
                && !self
                    .triage
                    .reviewers
                    .iter()
                    .any(|name| name.as_str() == *party)
                && !stand_in_counts
            {
                continue;
            }
            for (m, ballot) in &vote.ballots {
                if let Choice::Amend(id) = &ballot.choice
                    && !self.known_fix(id, *m, k)
                {
                    faults.push(format!(
                        "vote-{}-{k}-{party}.md: item {m}'s `amend {id}` names an unknown fix",
                        self.round
                    ));
                }
            }
        }
        votes
    }
}

/// The vote files of round `round`, by discussion round and party.
fn votes_of(round: u32, files: &BTreeMap<String, String>) -> BTreeMap<u32, BTreeMap<&str, &str>> {
    let prefix = format!("vote-{round}-");
    let mut votes: BTreeMap<u32, BTreeMap<&str, &str>> = BTreeMap::new();
    for (name, text) in files {
        let Some((k, party)) = name
            .strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(".md"))
            .and_then(|rest| rest.split_once('-'))
        else {
            continue;
        };
        if let Some(k) = number(k).filter(|k| *k <= 2)
            && !party.is_empty()
        {
            votes.entry(k).or_default().insert(party, text.as_str());
        }
    }
    votes
}

/// How `settle` tallied an item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ItemOutcome {
    /// Fixed with fix `id` at a severity, settled `how` (`accepted`,
    /// `agreed <k>`, `majority` or `tie`). `text` is the fix's text, trimmed:
    /// the triage's fix line, or for an `amend new` id `<m>.<k>.<party>` that
    /// ballot's `fix:` line; `None` when neither gives one.
    Fix {
        id: String,
        text: Option<String>,
        blocking: bool,
        how: String,
    },
    /// Dropped, settled `how`.
    Drop { how: String },
    /// Still open.
    Open,
}

/// One item of a round's tally.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tallied {
    pub number: u32,
    /// The ids of its `raised:` line.
    pub raised: Vec<String>,
    pub outcome: ItemOutcome,
}

/// A round's tally.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Round {
    /// The triage's `reviewers:` line.
    pub reviewers: Vec<String>,
    /// A panel round: no reviewer's findings file, its items raised by the
    /// last check.
    pub panel: bool,
    /// Every item, in number order.
    pub items: Vec<Tallied>,
    /// The lines `settle` prints; the last is what is due.
    pub lines: Vec<String>,
}

impl Round {
    /// Whether `settle` says `due compile`.
    #[must_use]
    pub fn due_compile(&self) -> bool {
        self.lines.last().is_some_and(|line| line == "due compile")
    }
}

/// `settle --round <n>`: check round `n`'s triage, its reviewers' findings
/// and its vote files, given by name, and tally every item.
///
/// On success, the lines to print: one `item` line per item in number
/// order (tab-separated: number, `fix|drop|open`, the fix id or `-`, the
/// severity or `-`, and how it settled), then the outage lines, the
/// `settled` line, and what is due next. `migrated` says the step was
/// migrated from protocol 1, so its version-58 rounds count toward its cap
/// of review rounds (#9141).
///
/// # Errors
/// Every fault found, one per entry.
pub fn settle(
    round: u32,
    files: &BTreeMap<String, String>,
    migrated: bool,
) -> Result<Vec<String>, Vec<String>> {
    tally(round, files, migrated).map(|tallied| tallied.lines)
}

/// Round `round`'s triage, checked against the findings it triages, and
/// whether the round is a panel round.
fn read_triage(
    round: u32,
    files: &BTreeMap<String, String>,
    migrated: bool,
) -> Result<(Triage, bool), Vec<String>> {
    let Some(text) = files.get(&format!("triage-{round}.md")) else {
        return Err(vec![format!("no triage-{round}.md")]);
    };
    let mut faults = Vec::new();
    let triage = parse_triage(round, text, &mut faults);
    let panel = check_findings(round, &triage, files, migrated, &mut faults);
    if faults.is_empty() {
        Ok((triage, panel))
    } else {
        Err(faults)
    }
}

/// What [`settle`] refuses round `round`'s triage for, its votes unread:
/// `round-post` asks before it posts one (#9851).
///
/// # Errors
/// Every fault found, one per entry.
pub fn check_triage(
    round: u32,
    files: &BTreeMap<String, String>,
    migrated: bool,
) -> Result<(), Vec<String>> {
    read_triage(round, files, migrated).map(drop)
}

/// Whether `text` alone, no other file read, is a triage in its form.
pub(crate) fn triage_in_form(round: u32, text: &str) -> bool {
    let mut faults = Vec::new();
    parse_triage(round, text, &mut faults);
    faults.is_empty()
}

/// [`settle`]'s tally, item by item, with the lines it prints.
///
/// # Errors
/// Every fault found, one per entry.
pub fn tally(
    round: u32,
    files: &BTreeMap<String, String>,
    migrated: bool,
) -> Result<Round, Vec<String>> {
    let (triage, panel) = read_triage(round, files, migrated)?;
    let mut faults = Vec::new();
    let votes = votes_of(round, files);
    let empty = BTreeMap::new();
    let mut tally = Tally::new(round, &triage);
    let mut due = None;
    for k in [1, 2] {
        let (open, frozen) = tally.open();
        let complete = tally.discuss(
            k,
            &open,
            &frozen,
            votes.get(&k).unwrap_or(&empty),
            &mut faults,
        );
        if !faults.is_empty() {
            return Err(faults);
        }
        if !complete {
            due = Some(k);
            break;
        }
    }
    let items = outcomes(&tally);
    let lines = report(&items, &tally.outages, due);
    Ok(Round {
        reviewers: triage.reviewers.clone(),
        panel,
        items,
        lines,
    })
}

/// Round `round`'s triage among `files`, read alone; `None` for none in form.
fn triage_alone(round: u32, files: &BTreeMap<String, String>) -> Option<Triage> {
    let mut faults = Vec::new();
    let triage = parse_triage(
        round,
        files.get(&format!("triage-{round}.md"))?,
        &mut faults,
    );
    faults.is_empty().then_some(triage)
}

/// The tally as discussion `k` finds it. `None` when `k` is not due: the second
/// is only once the first is complete, with no fault, and left an item open.
fn before<'a>(
    k: u32,
    round: u32,
    triage: &'a Triage,
    votes: &BTreeMap<u32, BTreeMap<&str, &str>>,
) -> Option<Tally<'a>> {
    let mut tally = Tally::new(round, triage);
    if k == 1 {
        return Some(tally);
    }
    let mut faults = Vec::new();
    let empty = BTreeMap::new();
    let complete = tally.discuss(
        1,
        &triage.contested(),
        &BTreeSet::new(),
        votes.get(&1).unwrap_or(&empty),
        &mut faults,
    );
    (complete && faults.is_empty() && !tally.open().0.is_empty()).then_some(tally)
}

/// Whether [`settle`] takes `party`'s vote of discussion `k` of round `round`.
///
/// By the round's triage among `files` it is an expected party's, with a ballot
/// for each open item and known fixes. A fault of another party's file of the
/// same discussion is none of this one's. No vote of the second discussion is
/// taken before the first is complete: until then what is open is unknown.
#[must_use]
pub fn takes_vote(round: u32, k: u32, party: &str, files: &BTreeMap<String, String>) -> bool {
    let Some(triage) = triage_alone(round, files) else {
        return false;
    };
    let votes = votes_of(round, files);
    let Some(mut tally) = before(k, round, &triage, &votes) else {
        return false;
    };
    let Some(of) = votes.get(&k).filter(|of| of.contains_key(party)) else {
        return false;
    };
    let failed = tally.all_failed(of);
    if party != OWNER && !triage.names(party) && !(party == STAND_IN && failed) {
        return false;
    }
    let (open, frozen) = tally.open();
    let mut faults = Vec::new();
    tally.read_votes(k, &open, &frozen, of, failed, &mut faults);
    let file = format!("vote-{round}-{k}-{party}.md");
    !faults.iter().any(|fault| fault.starts_with(&file))
}

/// Whether [`settle`] says that discussion `k` of round `round` is an outage
/// that settles exactly `items`, with `parties` among those whose calls failed.
/// It says nothing of a round it refuses.
#[must_use]
pub fn is_outage(
    round: u32,
    k: u32,
    (items, parties): (&BTreeSet<u32>, &[&str]),
    files: &BTreeMap<String, String>,
    migrated: bool,
) -> bool {
    let (Some(triage), Ok(settled)) = (triage_alone(round, files), tally(round, files, migrated))
    else {
        return false;
    };
    let votes = votes_of(round, files);
    before(k, round, &triage, &votes).is_some_and(|tally| tally.open().0 == *items)
        && settled.lines.contains(&format!("outage {k} fix"))
        && parties
            .iter()
            .all(|party| *party == STAND_IN || triage.names(party))
}

/// Whether `items`, those of the thread of discussion `k` of round `round`, are
/// contested ones of the round's triage, with each still open. The second
/// discussion has no thread before the first is complete.
#[must_use]
pub fn discusses(
    round: u32,
    k: u32,
    items: &BTreeSet<u32>,
    files: &BTreeMap<String, String>,
) -> bool {
    let Some(triage) = triage_alone(round, files) else {
        return false;
    };
    before(k, round, &triage, &votes_of(round, files)).is_some_and(|tally| {
        items.is_subset(&triage.contested()) && tally.open().0.is_subset(items)
    })
}

/// The numbers of the `## <m>. …` headings of a thread or a vote.
#[must_use]
pub fn numbered(text: &str) -> BTreeSet<u32> {
    sections(text.lines())
        .iter()
        .filter_map(|section| number(section.heading[3..].split_once(". ")?.0))
        .collect()
}

/// The text of fix `id` of item `m`: the triage's, or an `amend new`'s.
fn fix_text(tally: &Tally<'_>, m: u32, item: &Item, id: &str) -> Option<String> {
    let text = match id.split('.').collect::<Vec<_>>().as_slice() {
        [_, k, party] => tally
            .new_fixes
            .get(&(number(k)?, (*party).to_owned(), m))?
            .clone(),
        _ => item.fixes.iter().find(|fix| fix.id == id)?.text.clone(),
    };
    (!text.is_empty()).then_some(text)
}

fn outcomes(tally: &Tally<'_>) -> Vec<Tallied> {
    tally
        .triage
        .items
        .iter()
        .map(|(m, item)| {
            let fix = |id: String, blocking: bool, how: &str| ItemOutcome::Fix {
                text: fix_text(tally, *m, item, &id),
                id,
                blocking,
                how: how.to_owned(),
            };
            let outcome = if item.kind == Some(Kind::Accepted) {
                fix(item.first_fix(), item.blocking, "accepted")
            } else {
                match tally.settled.get(m) {
                    Some(Settlement::Fix { id, blocking, how }) => fix(id.clone(), *blocking, how),
                    Some(Settlement::Drop { how }) => ItemOutcome::Drop { how: how.clone() },
                    None => ItemOutcome::Open,
                }
            };
            Tallied {
                number: *m,
                raised: item.raised.clone().unwrap_or_default(),
                outcome,
            }
        })
        .collect()
}

fn report(items: &[Tallied], outages: &[String], due: Option<u32>) -> Vec<String> {
    let mut lines = Vec::new();
    let mut counts = Settled {
        accepted: 0,
        agreed: 0,
        majority: 0,
        tie: 0,
        dropped: 0,
        open: 0,
    };
    for item in items {
        let (outcome, id, severity, how) = match &item.outcome {
            ItemOutcome::Fix {
                id, blocking, how, ..
            } => ("fix", id.as_str(), severity_word(*blocking), how.as_str()),
            ItemOutcome::Drop { how } => {
                counts.dropped += 1;
                ("drop", "-", "-", how.as_str())
            }
            ItemOutcome::Open => {
                counts.open += 1;
                ("open", "-", "-", "open")
            }
        };
        match how {
            "accepted" => counts.accepted += 1,
            "majority" => counts.majority += 1,
            "tie" => counts.tie += 1,
            "open" => {}
            _ => counts.agreed += 1,
        }
        lines.push(format!(
            "item\t{}\t{outcome}\t{id}\t{severity}\t{how}",
            item.number
        ));
    }
    lines.extend(outages.iter().cloned());
    lines.push(counts.to_string());
    lines.push(if counts.open == 0 {
        "due compile".to_owned()
    } else {
        format!("due discuss {}", due.unwrap_or(2))
    });
    lines
}

#[cfg(test)]
mod tests;
