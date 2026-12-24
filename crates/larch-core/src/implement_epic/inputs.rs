//! What a review round was asked and what it read (#9764).
//!
//! `inputs-<n>.md` binds round `n`, before its first paid call, to its PRs,
//! heads, diff bases, targets and path limits; the first one posted is the
//! round's. Each reviewer's part is an addition of its own,
//! `inputs-<n>-<reviewer>.md`, and so is each ended call,
//! `inputs-<n>-<reviewer>-<cli>-<attempt>-<digest>.md`. A line of another key
//! is a later larch's and is passed over.

use super::checks::Files;
use super::forge::{ChangeRequest, ChangeState, Failure, RunForge};
use super::reviewed::readings;
use super::rounds::after_of;
use super::table::project_of;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The role of a round only votes ran in: it read no change whole.
pub const PANEL: &str = "panel";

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
    pub target_revision: String,
    pub merge_commit: String,
}

impl PrInput {
    /// `change` as staged with `head` and diff base `base`.
    #[must_use]
    pub fn of(change: &ChangeRequest, head: Option<&str>, base: Option<&str>) -> Self {
        let or_dash = |text: Option<&str>| text.unwrap_or("-").to_owned();
        Self {
            reference: change.reference.clone(),
            merged: change.state == ChangeState::Merged,
            head: or_dash(head),
            base: or_dash(base),
            source_project: or_dash(change.source_project.as_deref()),
            source_branch: change.branch.clone(),
            target: change.base.clone(),
            target_revision: or_dash(change.base_commit.as_deref()),
            merge_commit: or_dash(change.merge_commit.as_deref()),
        }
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

    fn parse(text: &str) -> Option<Self> {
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
    /// The reviewers the step's risk asks for; none when it has no risk.
    pub panel: Vec<String>,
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
        let mut text = format!(
            "step: {}\nround: {}\nrole: {}\nsource: {source}\npanel: {}\npaths: {}\nbefore: {}\n",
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

    /// What `other`, a call's own inputs, reads otherwise than this round;
    /// `None` when they agree. A target's tip may move meanwhile: the diff
    /// base is what a call reads. A vote has no role or start of its own.
    #[must_use]
    pub fn differs(&self, other: &Self) -> Option<String> {
        let refs = |inputs: &Self| -> Vec<String> {
            inputs.prs.iter().map(|pr| pr.reference.clone()).collect()
        };
        if refs(self) != refs(other) {
            return Some(format!(
                "the PRs {}, not {}",
                refs(self).join(","),
                refs(other).join(",")
            ));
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

/// The newest record of a round, `round` or before, that read the change.
///
/// # Errors
/// As [`of_round`].
pub fn newest(files: &Files, round: u32) -> Result<Option<Inputs>, String> {
    for round in (1..=round).rev() {
        if let Some(inputs) = of_round(files, round)?.filter(|inputs| inputs.role != PANEL) {
            return Ok(Some(inputs));
        }
    }
    Ok(None)
}

/// The one set of heads round `round` read, by its record and every
/// reviewer's file; `None` when nothing read it.
///
/// # Errors
/// Readings that contradict each other or the record.
pub fn read_in(files: &Files, round: u32, prs: usize) -> Result<Option<Vec<String>>, String> {
    let record = of_round(files, round)?.filter(|inputs| inputs.role != PANEL);
    let mut read = record
        .filter(|inputs| inputs.prs.len() == prs)
        .map(|inputs| (Inputs::file(round), inputs.heads()));
    let mut answered = false;
    for (name, heads) in readings(files, round, prs) {
        answered = true;
        match &read {
            Some((first, had)) if !same_heads(had, &heads) => {
                return Err(format!(
                    "round {round}'s readings disagree: {first} read {}, {name} {}",
                    had.join(","),
                    heads.join(",")
                ));
            }
            Some(_) => {}
            None => read = Some((name, heads)),
        }
    }
    Ok(read.filter(|_| answered).map(|(_, heads)| heads))
}

fn same_heads(one: &[String], other: &[String]) -> bool {
    one.len() == other.len()
        && one
            .iter()
            .zip(other)
            .all(|(one, other)| one.eq_ignore_ascii_case(other))
}

/// The heads a check in round `round` of `source`'s findings starts from.
///
/// After agreement the agreed ones a landing's or conflict's file holds, else
/// the last ones a review or check read by then, so nothing pushed since goes
/// unread. `None` when no file tells.
///
/// # Errors
/// As [`read_in`].
pub fn starting(
    files: &Files,
    round: u32,
    source: u32,
    prs: usize,
) -> Result<Option<Vec<String>>, String> {
    let after = files.get(&format!("after-{round}.md"));
    if after.and_then(|text| after_of(text)) == Some(source)
        && let Some(heads) = files
            .get(&format!("findings-{source}.md"))
            .and_then(|text| super::reviewed::heads_of(text, prs))
    {
        return Ok(Some(heads));
    }
    for round in (1..=source).rev() {
        if let Some(heads) = read_in(files, round, prs)? {
            return Ok(Some(heads));
        }
    }
    Ok(None)
}

/// The first open PR of `inputs` whose target changed since in a way that can
/// bring in commits the round did not read; `changes` are the PRs as the
/// forge has them now.
///
/// A new target is accepted when the merge base is the one read from, or when
/// the old one was a lower PR of this stack that merged, holding that base,
/// into the new one.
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
        if now.base == pr.target {
            continue;
        }
        let project = project_of(&pr.reference).unwrap_or_default();
        let current = now.merge_base_head.as_deref() == Some(now.head.as_str());
        let base = match &now.merge_base {
            Some(base) if current => Some(base.clone()),
            _ => {
                let target = now.base_commit.as_deref().unwrap_or(&now.base);
                forge.merge_base(project, target, &now.head).await?
            }
        };
        if base.as_deref() != Some(pr.base.as_str())
            && !merged_under(forge, inputs, changes, pr, &now.base).await?
        {
            return Ok(Some(pr.reference.clone()));
        }
    }
    Ok(None)
}

/// Whether lower PRs of the stack merged `pr`'s diff base into `target`.
async fn merged_under<F: RunForge + ?Sized>(
    forge: &F,
    inputs: &Inputs,
    changes: &BTreeMap<String, ChangeRequest>,
    pr: &PrInput,
    target: &str,
) -> Result<bool, Failure> {
    let project = project_of(&pr.reference).unwrap_or_default();
    let mut branch = pr.target.clone();
    let mut commit = pr.base.clone();
    for _ in 1..inputs.prs.len() {
        let Some(lower) = inputs
            .prs
            .iter()
            .find(|lower| {
                lower.reference != pr.reference
                    && lower.source_project == project
                    && lower.source_branch == branch
            })
            .and_then(|lower| changes.get(&lower.reference))
            .filter(|lower| lower.state == ChangeState::Merged)
        else {
            return Ok(false);
        };
        let base = forge.merge_base(project, &commit, &lower.head).await?;
        if base.as_deref() != Some(commit.as_str()) {
            return Ok(false);
        }
        if lower.base == target {
            return Ok(true);
        }
        let Some(merge) = &lower.merge_commit else {
            return Ok(false);
        };
        branch.clone_from(&lower.base);
        commit.clone_from(merge);
    }
    Ok(false)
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
    start: &str,
    result: &str,
) -> (String, String) {
    let text = format!(
        "inputs: {}\nreviewer: {reviewer}\nby: {by}\nattempt: {attempt}\nstart: {start}\nresult: {result}\n",
        digest(inputs)
    );
    let name = format!(
        "inputs-{round}-{reviewer}-{by}-{attempt}-{}.md",
        digest(&text)
    );
    (name, text)
}

/// Whether `text` is what a file named `name` of this kind holds: a record of
/// its round, a part of its reviewer, or a call of its digest.
#[must_use]
pub fn in_form(name: &str, text: &str) -> bool {
    let Some(stem) = name
        .strip_prefix("inputs-")
        .and_then(|rest| rest.strip_suffix(".md"))
    else {
        return false;
    };
    let parts: Vec<&str> = stem.split('-').collect();
    match parts.as_slice() {
        [round] => {
            Inputs::parse(text).is_some_and(|inputs| Some(inputs.round) == round.parse().ok())
        }
        [_, reviewer] => {
            value(text, "reviewer") == Some(*reviewer)
                && value(text, "inputs").is_some()
                && value(text, "findings").is_some()
        }
        [_, reviewer, by, attempt, id] => {
            value(text, "reviewer") == Some(*reviewer)
                && value(text, "by") == Some(*by)
                && value(text, "attempt") == Some(*attempt)
                && value(text, "result").is_some()
                && digest(text) == *id
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests;
