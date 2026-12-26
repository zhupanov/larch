//! What a review round was asked and what it read (#9764).
//!
//! `inputs-<n>.md` binds round `n`, before its first paid call, to its PRs,
//! heads, diff bases, targets and path limits; the first one posted is the
//! round's. Each reviewer's part is an addition of its own,
//! `inputs-<n>-<reviewer>.md`, and so is each ended call,
//! `inputs-<n>-<reviewer>-<cli>-<attempt>-<digest>.md`. A line of another key
//! is a later larch's and is passed over.

use super::calls::Call;
use super::checks::{self, Files, Share};
use super::forge::{ChangeRequest, ChangeState, Failure, RunForge};
use super::identity::same_change;
use super::panel_pins::{Cli, Role};
use super::reviewed::{answers, heads_of, reviewer_file};
use super::rounds::{after_of, is_check};
use super::table::project_of;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The role of a round only votes ran in: it read no change whole.
pub const PANEL: &str = "panel";

/// The line of a record written by a larch that holds an accepted item to its
/// raisers' severity (#9766): the rule binds the step's triages from it on.
const SEVERITY_HELD: &str = "severity: held";

/// The role of a round whose reviewers read the change.
pub const REVIEW: &str = "review";

/// One PR of a round, `-` for a value it has not.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PrInput {
    pub reference: String,
    pub merged: bool,
    /// The head read, `-` for a merged PR.
    pub head: String,
    /// The commit the staged diff starts at, `-` for a merged PR.
    pub base: String,
    pub source_project: String,
    pub source_branch: String,
    /// The target branch, in the reference's own project.
    pub target: String,
    /// The target branch's tip at the reading, never the diff base.
    pub target_revision: String,
    pub merge_commit: String,
}

impl PrInput {
    /// `change` as staged with `head` and diff base `base`, its target at `tip`.
    #[must_use]
    pub fn of(
        change: &ChangeRequest,
        head: Option<&str>,
        base: Option<&str>,
        tip: Option<&str>,
    ) -> Self {
        let or_dash = |text: Option<&str>| text.unwrap_or("-").to_owned();
        Self {
            reference: change.reference.clone(),
            merged: change.state == ChangeState::Merged,
            head: or_dash(head),
            base: or_dash(base),
            source_project: or_dash(change.source_project.as_deref()),
            source_branch: change.branch.clone(),
            target: change.base.clone(),
            target_revision: or_dash(tip),
            merge_commit: or_dash(change.merge_commit.as_deref()),
        }
    }

    /// Whether `now` is the merge read: both name its commit, and the same.
    #[must_use]
    pub fn same_merge(&self, now: &ChangeRequest) -> bool {
        self.merged
            && self.merge_commit != "-"
            && now.merge_commit.as_ref() == Some(&self.merge_commit)
    }

    fn line(&self) -> String {
        let state = if self.merged { "merged" } else { "open" };
        [
            self.reference.as_str(),
            state,
            &self.head,
            &self.base,
            &self.source_project,
            &self.source_branch,
            &self.target,
            &self.target_revision,
            &self.merge_commit,
        ]
        .join("\t")
    }

    pub(super) fn parse(text: &str) -> Option<Self> {
        let cells: Vec<String> = text.split('\t').map(str::to_owned).collect();
        if cells.len() < 9 || cells.iter().any(String::is_empty) {
            return None;
        }
        Some(Self {
            merged: match cells[1].as_str() {
                "merged" => true,
                "open" => false,
                _ => return None,
            },
            reference: cells[0].clone(),
            head: cells[2].clone(),
            base: cells[3].clone(),
            source_project: cells[4].clone(),
            source_branch: cells[5].clone(),
            target: cells[6].clone(),
            target_revision: cells[7].clone(),
            merge_commit: cells[8].clone(),
        })
    }
}

/// A round's inputs.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Inputs {
    pub step: String,
    pub round: u32,
    /// `review`, `check`, `after` (the check after agreement) or [`PANEL`].
    pub role: String,
    /// The round whose findings a check checks.
    pub source: Option<u32>,
    /// The reviewers the step was given; none when it has no risk.
    pub panel: Vec<String>,
    /// Each planned checker's findings; none for a round that is no check.
    pub plan: Vec<Share>,
    /// The paths the diffs are limited to.
    pub paths: Vec<String>,
    /// A check's starting heads, one per PR.
    pub before: Vec<String>,
    pub prs: Vec<PrInput>,
}

fn list(text: &str) -> Vec<String> {
    match text {
        "-" => Vec::new(),
        text => text.split(',').map(str::to_owned).collect(),
    }
}

fn listed(items: &[String]) -> String {
    if items.is_empty() {
        "-".to_owned()
    } else {
        items.join(",")
    }
}

/// `<reviewer> <numbers>` of each share, `;` between them.
fn shares(text: &str) -> Option<Vec<Share>> {
    if text == "-" {
        return Some(Vec::new());
    }
    text.split(';')
        .map(|share| {
            let (reviewer, numbers) = share.split_once(' ')?;
            let numbers = numbers.split(',').map(|number| number.parse().ok());
            Some(Share {
                reviewer: reviewer.to_owned(),
                numbers: numbers.collect::<Option<_>>()?,
            })
        })
        .collect()
}

/// The value of the only `<key>: <value>` line of `text`.
fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut found = text
        .lines()
        .filter_map(|line| line.strip_prefix(key)?.strip_prefix(": "));
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

impl Inputs {
    /// The record's file name.
    #[must_use]
    pub fn file(round: u32) -> String {
        format!("inputs-{round}.md")
    }

    #[must_use]
    pub fn text(&self) -> String {
        let source = self
            .source
            .map_or_else(|| "-".to_owned(), |n| n.to_string());
        let plan: Vec<String> = self.plan.iter().map(Share::line).collect();
        let plan = if plan.is_empty() {
            "-".to_owned()
        } else {
            plan.join(";")
        };
        let mut text = format!(
            "step: {}\nround: {}\nrole: {}\nsource: {source}\npanel: {}\nplan: {plan}\npaths: {}\nbefore: {}\n{SEVERITY_HELD}\n",
            self.step,
            self.round,
            self.role,
            listed(&self.panel),
            listed(&self.paths),
            listed(&self.before),
        );
        for pr in &self.prs {
            let _ = writeln!(text, "pr: {}", pr.line());
        }
        text
    }

    /// The record of `text`; `None` for one not in its form.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let prs = text
            .lines()
            .filter_map(|line| line.strip_prefix("pr: "))
            .map(PrInput::parse)
            .collect::<Option<Vec<_>>>()?;
        let source = value(text, "source")?;
        let inputs = Self {
            step: value(text, "step")?.to_owned(),
            round: value(text, "round")?.parse().ok()?,
            role: value(text, "role")?.to_owned(),
            source: if source == "-" {
                None
            } else {
                Some(source.parse().ok()?)
            },
            panel: list(value(text, "panel")?),
            plan: shares(value(text, "plan")?)?,
            paths: list(value(text, "paths")?),
            before: list(value(text, "before")?),
            prs,
        };
        let whole = !inputs.prs.is_empty()
            && (inputs.before.is_empty() || inputs.before.len() == inputs.prs.len());
        whole.then_some(inputs)
    }

    /// The heads the round read, one per PR.
    #[must_use]
    pub fn heads(&self) -> Vec<String> {
        self.prs.iter().map(|pr| pr.head.clone()).collect()
    }

    /// The round's PRs, in order.
    #[must_use]
    pub fn references(&self) -> Vec<String> {
        self.prs.iter().map(|pr| pr.reference.clone()).collect()
    }

    /// Refuse other PRs than the round's, or another order of them.
    ///
    /// # Errors
    /// Both lists.
    pub fn asked_of(&self, prs: &[String]) -> Result<(), String> {
        let had = self.references();
        if had == prs {
            return Ok(());
        }
        Err(format!(
            "round {} read {}, not {}",
            self.round,
            had.join(","),
            prs.join(",")
        ))
    }

    /// Hold `reviewer`'s check, or a substitute's for it, to its planned
    /// findings.
    ///
    /// # Errors
    /// Other findings than the plan gives it.
    pub fn planned(&self, reviewer: &str, findings: &[u32]) -> Result<(), String> {
        let share = self.plan.iter().find(|share| share.reviewer == reviewer);
        let mut asked = findings.to_vec();
        asked.sort_unstable();
        if self.plan.is_empty() || share.is_some_and(|share| share.numbers == asked) {
            return Ok(());
        }
        let plan: Vec<String> = self.plan.iter().map(Share::line).collect();
        Err(format!(
            "round {} gives its findings to {}, not {} to {reviewer}",
            self.round,
            plan.join("; "),
            listed(&findings.iter().map(u32::to_string).collect::<Vec<_>>())
        ))
    }

    /// What `other`, a call's own inputs, reads otherwise than this round;
    /// `None` when they agree. A target's tip may move meanwhile: the diff
    /// base is what a call reads. A vote has no role or start of its own.
    #[must_use]
    pub fn differs(&self, other: &Self) -> Option<String> {
        let (had, has) = (self.references(), other.references());
        if had != has {
            return Some(format!("the PRs {}, not {}", had.join(","), has.join(",")));
        }
        for (pr, now) in self.prs.iter().zip(&other.prs) {
            for (what, had, has) in [
                ("head", &pr.head, &now.head),
                ("diff base", &pr.base, &now.base),
                ("source project", &pr.source_project, &now.source_project),
                ("source branch", &pr.source_branch, &now.source_branch),
                ("target", &pr.target, &now.target),
                ("merge commit", &pr.merge_commit, &now.merge_commit),
            ] {
                if had != has {
                    return Some(format!("{}'s {what} {had}, not {has}", pr.reference));
                }
            }
        }
        if self.paths != other.paths {
            return Some(format!(
                "the paths {}, not {}",
                listed(&self.paths),
                listed(&other.paths)
            ));
        }
        if other.role == PANEL {
            return None;
        }
        ((&self.role, self.source, &self.before) != (&other.role, other.source, &other.before))
            .then(|| {
                format!(
                    "a {} from {}, not a {} from {}",
                    self.role,
                    listed(&self.before),
                    other.role,
                    listed(&other.before)
                )
            })
    }
}

/// The record of round `round` among a step's trusted files.
///
/// # Errors
/// A record of another form, step or round.
pub fn of_round(files: &Files, round: u32) -> Result<Option<Inputs>, String> {
    let name = Inputs::file(round);
    files
        .get(&name)
        .map(|text| {
            Inputs::parse(text)
                .filter(|inputs| inputs.round == round)
                .ok_or_else(|| format!("{name} is no record of round {round}"))
        })
        .transpose()
}

/// Whether a record up to round `round` is of a larch with the severity rule.
#[must_use]
pub fn holds_severity(files: &Files, round: u32) -> bool {
    (1..=round)
        .filter_map(|round| files.get(&Inputs::file(round)))
        .any(|text| text.lines().any(|line| line == SEVERITY_HELD))
}

/// Whether round `round` checked fixes and reviewed nothing, by its mark, its
/// record's role or a reviewer's file.
fn checked(files: &Files, round: u32) -> bool {
    files.contains_key(&format!("after-{round}.md"))
        || matches!(of_round(files, round), Ok(Some(record)) if record.role != REVIEW)
        || files.iter().any(|(name, text)| {
            reviewer_file(name).is_some_and(|(of, _)| of == round) && is_check(text)
        })
}

/// The step's first review before round `round`: its round, and the reviewers
/// that answered it. A check, as of a failed job's fix, is none.
fn first_review(files: &Files, round: u32) -> Option<(u32, Vec<&str>)> {
    let ran = || {
        let ran = files.keys().filter_map(|name| reviewer_file(name));
        ran.filter(|(ran, _)| *ran < round && !checked(files, *ran))
    };
    let first = ran().map(|(round, _)| round).min()?;
    let of_first = ran().filter(|(round, _)| *round == first);
    Some((first, of_first.map(|(_, reviewer)| reviewer).collect()))
}

/// The panel of `step`'s first review before round `round`, by its record.
#[must_use]
pub fn first_panel(step: &str, files: &Files, round: u32) -> Option<Vec<String>> {
    let (first, _) = first_review(files, round)?;
    records(step, files)
        .find(|inputs| inputs.round == first && !inputs.panel.is_empty())
        .map(|inputs| inputs.panel)
}

/// The reviewers that may check in round `round`: those of its record's panel
/// and plan, and those that answered the first review. Empty when nothing tells.
#[must_use]
pub fn parties(files: &Files, round: u32) -> Vec<String> {
    let mut parties: Vec<String> = first_review(files, round)
        .into_iter()
        .flat_map(|(_, first)| first)
        .map(str::to_owned)
        .collect();
    if let Ok(Some(record)) = of_round(files, round) {
        parties.extend(record.panel);
        parties.extend(record.plan.into_iter().map(|share| share.reviewer));
    }
    parties
}

/// Put each of `others` that `reviewers` lacks at the place [`Cli::ALL`] gives
/// it among them.
fn placed(reviewers: &mut Vec<String>, others: &[&str]) {
    let place = |name: &str| Cli::ALL.iter().position(|cli| cli.as_str() == name);
    for reviewer in others {
        if !reviewers.iter().any(|had| had == reviewer) {
            let after = |had: &String| place(had) > place(reviewer);
            let at = reviewers.iter().position(after);
            reviewers.insert(at.unwrap_or(reviewers.len()), (*reviewer).to_owned());
        }
    }
}

/// The [`parties`] of check round `round` in the order they substitute for one
/// another, each with whether it answered the step's first review.
#[must_use]
pub fn substitutes(files: &Files, round: u32) -> Vec<(String, bool)> {
    let record = of_round(files, round).ok().flatten();
    let mut order = record.map_or_default(|record| record.panel);
    let parties = parties(files, round);
    let others: Vec<&str> = parties.iter().map(String::as_str).collect();
    placed(&mut order, &others);
    let first = first_review(files, round).map_or_else(Vec::new, |(_, first)| first);
    order
        .into_iter()
        .map(|name| {
            let answered = first.contains(&name.as_str());
            (name, answered)
        })
        .collect()
}

/// Each checker's share of round `source`'s findings in check round `round`.
///
/// By the rule of `checks plan`, among the reviewers that answered the step's
/// first review, in the order of its `panel`; one that stood in takes the
/// place [`Cli::ALL`] gives it. None when neither tells a reviewer.
///
/// # Errors
/// As [`checks::plan`].
pub fn plan(
    files: &Files,
    (round, source): (u32, u32),
    panel: &[String],
) -> Result<Vec<Share>, String> {
    let mut reviewers = panel.to_vec();
    if let Some((_, first)) = first_review(files, round) {
        placed(&mut reviewers, &first);
        reviewers.retain(|reviewer| first.contains(&reviewer.as_str()));
    }
    if reviewers.is_empty() {
        return Ok(Vec::new());
    }
    checks::plan(source, &reviewers, files)
}

/// The newest record of a round, `round` or before, under which a review or
/// check read `prs`.
///
/// # Errors
/// As [`read_in`].
pub fn newest(files: &Files, round: u32, prs: &[String]) -> Result<Option<Inputs>, String> {
    for round in (1..=round).rev() {
        if let Some(inputs) = of_round(files, round)?.filter(|inputs| inputs.role != PANEL)
            && read_in(files, round, prs)?.is_some()
        {
            return Ok(Some(inputs));
        }
    }
    Ok(None)
}

/// The one set of heads of `prs` that round `round` read, by its record and
/// every reviewer's and check's file; `None` when nothing read it.
///
/// # Errors
/// A record of other PRs, a file that does not say one head per PR, and
/// readings that contradict each other or the record.
pub fn read_in(files: &Files, round: u32, prs: &[String]) -> Result<Option<Vec<String>>, String> {
    let record = of_round(files, round)?.filter(|inputs| inputs.role != PANEL);
    let mut read: Option<(String, Vec<String>)> = None;
    for (name, text) in answers(files, round) {
        if read.is_none()
            && let Some(record) = &record
        {
            record.asked_of(prs)?;
            read = Some((Inputs::file(round), record.heads()));
        }
        let heads = heads_of(text, prs.len()).ok_or_else(|| {
            format!(
                "{name} has no one `heads:` line of {} full commit ids, so what it read is unknown: the change needs a fresh review",
                prs.len()
            )
        })?;
        match &read {
            Some((first, had)) if !same_heads(had, &heads) => {
                return Err(format!(
                    "round {round}'s readings disagree: {first} read {}, {name} {}: the change needs a fresh review",
                    had.join(","),
                    heads.join(",")
                ));
            }
            Some(_) => {}
            None => read = Some((name.to_owned(), heads)),
        }
    }
    Ok(read.map(|(_, heads)| heads))
}

fn same_heads(one: &[String], other: &[String]) -> bool {
    one.len() == other.len()
        && one
            .iter()
            .zip(other)
            .all(|(one, other)| one.eq_ignore_ascii_case(other))
}

/// The heads a check of `prs` in round `round` of `source`'s findings starts
/// from.
///
/// After agreement the agreed ones a red's or conflict's file holds, else the
/// last ones a review or check read by then, so nothing pushed since goes
/// unread. `None` with no reading: a compiled list alone proves none.
///
/// # Errors
/// As [`read_in`], and a `source` whose record is of other PRs or another
/// order of them, answered or not.
pub fn starting(
    files: &Files,
    round: u32,
    source: u32,
    prs: &[String],
) -> Result<Option<Vec<String>>, String> {
    if let Some(record) = of_round(files, source)? {
        record.asked_of(prs)?;
    }
    let after = files.get(&format!("after-{round}.md"));
    if after.and_then(|text| after_of(text)) == Some(source)
        && checks::after(source, round, &[Cli::Codex.as_str().to_owned()], files).is_ok()
        && let Some(agreed) = files
            .get(&format!("findings-{source}.md"))
            .and_then(|text| heads_of(text, prs.len()))
    {
        // The agreed heads are of the PRs last read.
        newest(files, source, prs)?;
        return Ok(Some(agreed));
    }
    for round in (1..=source).rev() {
        if let Some(heads) = read_in(files, round, prs)? {
            return Ok(Some(heads));
        }
    }
    Ok(None)
}

/// The first open PR of `inputs` whose diff may now bring in commits the
/// round did not read; `changes` are the PRs as the forge has them now.
///
/// Its merge base with its target, as that branch is now, must be the one read
/// from or hold it, whether or not the target has another name. Else the old
/// target must be the branch of a lower PR of this stack that held that base as
/// read: still open and still the target, or merged, its own change as read,
/// into the new target or with the target still holding the head that merged. A
/// merged PR is held to the base of its merge.
///
/// # Errors
/// A forge read that fails.
pub async fn retargeted<F: RunForge + ?Sized>(
    forge: &F,
    inputs: &Inputs,
    changes: &BTreeMap<String, ChangeRequest>,
) -> Result<Option<String>, Failure> {
    for pr in inputs.prs.iter().filter(|pr| !pr.merged) {
        let Some(now) = changes.get(&pr.reference) else {
            continue;
        };
        let project = project_of(&pr.reference).unwrap_or_default();
        let target = match &now.base_commit {
            Some(base) if now.state == ChangeState::Merged => base,
            _ => &now.base,
        };
        let base = forge.merge_base(project, target, &now.head).await?;
        let kept = match &base {
            Some(base) => holds(forge, project, base, &pr.base).await?,
            None => false,
        };
        if !kept
            && !on_open_lower(forge, inputs, changes, pr, &now.base).await?
            && !merged_under(forge, inputs, changes, pr, (&now.base, target)).await?
        {
            return Ok(Some(pr.reference.clone()));
        }
    }
    Ok(None)
}

/// Whether `head` is `commit` or holds it.
async fn holds<F: RunForge + ?Sized>(
    forge: &F,
    project: &str,
    head: &str,
    commit: &str,
) -> Result<bool, Failure> {
    Ok(head == commit || forge.merge_base(project, commit, head).await?.as_deref() == Some(commit))
}

/// The PR of the stack whose source is `branch` of `pr`'s project, as read and
/// as the forge has it now.
fn lower_of<'a>(
    inputs: &'a Inputs,
    changes: &'a BTreeMap<String, ChangeRequest>,
    pr: &PrInput,
    branch: &str,
) -> Option<(&'a PrInput, &'a ChangeRequest)> {
    let lower = inputs.prs.iter().find(|lower| {
        lower.reference != pr.reference
            && Some(lower.source_project.as_str()) == project_of(&pr.reference)
            && lower.source_branch == branch
    })?;
    Some((lower, changes.get(&lower.reference)?))
}

/// Whether `pr`'s target is still the branch of a lower PR of the stack that
/// is open and held, as read, what `pr` was read from. Its branch may have been
/// rebased since: its own head is held to its own reading.
async fn on_open_lower<F: RunForge + ?Sized>(
    forge: &F,
    inputs: &Inputs,
    changes: &BTreeMap<String, ChangeRequest>,
    pr: &PrInput,
    target: &str,
) -> Result<bool, Failure> {
    match lower_of(inputs, changes, pr, &pr.target) {
        Some((read, now))
            if target == pr.target && !read.merged && now.state == ChangeState::Open =>
        {
            let project = project_of(&pr.reference).unwrap_or_default();
            holds(forge, project, &read.head, &pr.base).await
        }
        _ => Ok(false),
    }
}

/// Whether lower PRs of the stack merged what `pr` was read on top of into
/// `target`, or into another while `pr` still targets the merged branch: each
/// held it as read, and merged its own change as read, rebased or not. One
/// read as merged must be the merge the forge still names. A merged branch still
/// targeted may have been reset since, so `revision`, the target as `pr` is held
/// to it, must hold the head that merged.
async fn merged_under<F: RunForge + ?Sized>(
    forge: &F,
    inputs: &Inputs,
    changes: &BTreeMap<String, ChangeRequest>,
    pr: &PrInput,
    (target, revision): (&str, &str),
) -> Result<bool, Failure> {
    let project = project_of(&pr.reference).unwrap_or_default();
    let mut branch = &pr.target;
    let mut commit = &pr.base;
    for _ in 1..inputs.prs.len() {
        let Some((read, now)) = lower_of(inputs, changes, pr, branch)
            .filter(|(_, now)| now.state == ChangeState::Merged)
        else {
            return Ok(false);
        };
        let (head, same) = if read.merged {
            (&now.head, read.same_merge(now))
        } else {
            let same = same_change(forge, &read.reference, &read.head, &now.head).await?;
            (&read.head, same)
        };
        if !same || !holds(forge, project, head, commit).await? {
            return Ok(false);
        }
        if pr.target == target {
            return holds(forge, project, revision, &now.head).await;
        }
        if now.base == target {
            return Ok(true);
        }
        branch = &now.base;
        commit = if read.merged {
            &read.merge_commit
        } else {
            &read.base
        };
    }
    Ok(false)
}

/// Whether `branch` is named for `issue`, as an owner names a step's:
/// `<number>-<name>`, after any `<prefix>/`.
#[must_use]
pub fn branch_of(branch: &str, issue: &str) -> bool {
    let name = branch.rsplit('/').next().unwrap_or_default();
    issue
        .rsplit_once('#')
        .and_then(|(_, number)| name.strip_prefix(number))
        .is_some_and(|rest| rest.starts_with('-'))
}

/// Whether `description`, the PR `reference`'s, says that it is of the step's
/// `issue`: `part of` or a closing word, then the issue.
#[must_use]
pub fn of_issue(reference: &str, description: &str, issue: &str) -> bool {
    const WORDS: [&str; 4] = ["clos", "fix", "resolv", "implement"];
    let project = project_of(reference);
    let (Some(home), Some((_, number))) = (project_of(issue), issue.rsplit_once('#')) else {
        return false;
    };
    let names = |word: &str| {
        let word = word.trim_end_matches(['.', ',', ';', ')']);
        word == issue
            || (project == Some(home) && word.strip_prefix('#') == Some(number))
            || (word.starts_with("https://")
                && ["issues", "-/issues", "-/work_items"]
                    .iter()
                    .any(|kind| word.ends_with(&format!("/{home}/{kind}/{number}"))))
    };
    let words: Vec<&str> = description.split_whitespace().collect();
    words.windows(2).enumerate().any(|(at, pair)| {
        let lead = pair[0].trim_end_matches(':').to_ascii_lowercase();
        let part = lead == "of" && at > 0 && words[at - 1].eq_ignore_ascii_case("part");
        names(pair[1]) && (part || WORDS.iter().any(|word| lead.starts_with(word)))
    })
}

fn digest(text: &str) -> String {
    let mut hex = crate::hex_lower(&Sha256::digest(text.as_bytes()));
    hex.truncate(12);
    hex
}

/// A reviewer's part of a round: its file and text. A retry and a substitute
/// fill the same part; a check's names the findings.
#[must_use]
pub fn assignment(inputs: &str, round: u32, reviewer: &str, findings: &[u32]) -> (String, String) {
    let findings: Vec<String> = findings.iter().map(u32::to_string).collect();
    (
        format!("inputs-{round}-{reviewer}.md"),
        format!(
            "inputs: {}\nreviewer: {reviewer}\nfindings: {}\n",
            digest(inputs),
            listed(&findings)
        ),
    )
}

/// One ended call: its file, named by its text, and the text. `by` is another
/// than `reviewer` for a substitute.
#[must_use]
pub fn ended_call(
    inputs: &str,
    (round, reviewer): (u32, &str),
    (by, attempt): (&str, u8),
    (start, end): (&str, &str),
    result: &str,
) -> (String, String) {
    let text = format!(
        "inputs: {}\nreviewer: {reviewer}\nby: {by}\nattempt: {attempt}\nstart: {start}\nend: {end}\nresult: {result}\n",
        digest(inputs)
    );
    (call_file(round, reviewer, (by, attempt), &text), text)
}

/// The [`ended_call`] of a call that found its answer in place at `at` and ran
/// no CLI (#9840): `cli: none` tells it from one whose CLI ended to find
/// another call's answer there.
#[must_use]
pub fn kept_call(
    inputs: &str,
    (round, reviewer): (u32, &str),
    (by, attempt): (&str, u8),
    at: &str,
) -> (String, String) {
    let call = (by, attempt);
    let (_, mut text) = ended_call(inputs, (round, reviewer), call, (at, at), "kept");
    text.push_str("cli: none\n");
    (call_file(round, reviewer, call, &text), text)
}

fn call_file(round: u32, reviewer: &str, (by, attempt): (&str, u8), text: &str) -> String {
    format!(
        "inputs-{round}-{reviewer}-{by}-{attempt}-{}.md",
        digest(text)
    )
}

/// What a file of this kind is, told by its name alone: its round, and the
/// words after it: none for a record, a part's reviewer, or an ended call's
/// reviewer, caller, attempt and digest.
fn named(name: &str) -> Option<(u32, Vec<&str>)> {
    let stem = name.strip_prefix("inputs-")?.strip_suffix(".md")?;
    let mut words = stem.split('-');
    let number = words.next()?;
    let round: u32 = number.parse().ok()?;
    (number == round.to_string()).then(|| (round, words.collect()))
}

/// Whether a file named `name` is a round's record, the one kind that names
/// the step's PRs, and no addition to it.
#[must_use]
pub fn is_record(name: &str) -> bool {
    named(name).is_some_and(|(_, words)| words.is_empty())
}

/// Whether `text`, a record of any step or form, has a line of the PR
/// `reference`.
#[must_use]
pub fn mentions(text: &str, reference: &str) -> bool {
    text.lines()
        .filter_map(|line| line.strip_prefix("pr: "))
        .any(|line| line.split('\t').next() == Some(reference))
}

/// Whether `text` is in the form of the addition named with `words`.
fn addition_in_form(words: &[&str], text: &str) -> bool {
    let is = |key: &str, word: &str| value(text, key) == Some(word);
    value(text, "inputs").is_some()
        && match words {
            [reviewer] => is("reviewer", reviewer) && value(text, "findings").is_some(),
            [reviewer, by, attempt, id] => {
                is("reviewer", reviewer)
                    && is("by", by)
                    && is("attempt", attempt)
                    && value(text, "result").is_some()
                    && digest(text) == *id
            }
            _ => false,
        }
}

/// Each ended call of round `round`.
pub fn ended(files: &Files, round: u32) -> impl Iterator<Item = Call<'_>> {
    all_ended(files).filter_map(move |(of, call)| (of == round).then_some(call))
}

/// Each ended call of any round, with its round.
pub fn all_ended(files: &Files) -> impl Iterator<Item = (u32, Call<'_>)> {
    files.iter().filter_map(|(name, text)| {
        let (round, words) = named(name)?;
        if words.len() != 4 || !addition_in_form(&words, text) {
            return None;
        }
        let record = files
            .get(&Inputs::file(round))
            .filter(|record| value(text, "inputs") == Some(digest(record).as_str()));
        let call = Call {
            role: record.and_then(|record| match value(record, "role")? {
                "after" => Some(Role::Check),
                role => Role::parse(role),
            }),
            reviewer: value(text, "reviewer")?,
            by: value(text, "by")?,
            attempt: value(text, "attempt")?,
            start: value(text, "start")?,
            end: value(text, "end"),
            status: value(text, "result")?,
            ran_none: value(text, "cli") == Some("none"),
        };
        Some((round, call))
    })
}

/// Each reviewer's part of round `round`: the reviewer, and the numbers of the
/// findings it was given as the file lists them, `-` for a review's.
pub fn parts(files: &Files, round: u32) -> impl Iterator<Item = (&str, &str)> {
    files.iter().filter_map(move |(name, text)| {
        let (of, words) = named(name)?;
        let whole = of == round && words.len() == 1 && addition_in_form(&words, text);
        whole.then_some((value(text, "reviewer")?, value(text, "findings")?))
    })
}

/// Take from `files` each addition to another record than its round's, or in
/// no addition's form: it counts for nothing. A line for each.
pub fn drop_strays(step: &str, files: &mut Files) -> Vec<String> {
    let stray = |(name, text): (&String, &String)| {
        let why = fault(step, name, text, files).filter(|_| name.matches('-').count() > 1)?;
        Some((name.clone(), format!("skipped {name}: {why}")))
    };
    let strays: Vec<(String, String)> = files.iter().filter_map(stray).collect();
    for (name, _) in &strays {
        files.remove(name);
    }
    strays.into_iter().map(|(_, line)| line).collect()
}

/// `step`'s records among its trusted files, by their names; a record quoted
/// in a file of another name is none.
pub fn records(step: &str, files: &Files) -> impl Iterator<Item = Inputs> {
    files.iter().filter_map(move |(name, text)| {
        let (_, words) = named(name)?;
        (words.is_empty() && fault(step, name, text, files).is_none())
            .then(|| Inputs::parse(text))?
    })
}

/// Why `text`, named `name`, is no evidence of `step`'s round.
///
/// Its name alone says what it must be: a record of its form, round and step,
/// or an addition to the round's record in `files`. `None` for a file of
/// another kind too.
#[must_use]
pub fn fault(step: &str, name: &str, text: &str, files: &Files) -> Option<&'static str> {
    const FORM: Option<&str> = Some("not in its file's form");
    if !name.starts_with("inputs-") {
        return None;
    }
    let Some((round, words)) = named(name) else {
        return FORM;
    };
    if words.is_empty() {
        return match Inputs::parse(text) {
            Some(inputs) if inputs.round == round => {
                (inputs.step != step).then_some("another step's record")
            }
            _ => FORM,
        };
    }
    if !addition_in_form(&words, text) {
        return FORM;
    }
    let record = files.get(&Inputs::file(round));
    (value(text, "inputs") != record.map(|record| digest(record)).as_deref())
        .then_some("of another record than its round's")
}

#[cfg(test)]
mod tests;
