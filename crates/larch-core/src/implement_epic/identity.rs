//! Whether another head makes the change the panel reviewed (#9147, #9761).
//!
//! Protocol 2 compares complete trees by [`super::same::judge`], never a
//! forge's list of changed files or lines: [`first_same`] says where a PR's
//! commits are read and [`RunForge::first_same`] runs the comparison.
//! Protocol 1 keeps [`super::landing::same_change`].

use super::forge::{ChangeState, Failure, FailureKind, ForgeKind, RunForge};
use super::table::{project_of, reference_parts};

/// Where the change's intended target stands.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Target {
    /// An open PR's target branch.
    Branch(String),
    /// A merged PR's recorded base commit: its target holds the PR now.
    Commit(String),
}

/// Where a PR's complete Git objects are read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectSource {
    /// The target project's clone URL.
    pub url: String,
    /// The PR's head ref there, which a fork's PR has too.
    pub head_ref: String,
    pub target: Target,
}

/// Compares pairs of `(reviewed, candidate)` commits read from a source, each
/// by [`super::same::judge`], on one fetch: the index of the first pair whose
/// candidate makes the reviewed change.
pub type TreeJudge = fn(&ObjectSource, &[(String, String)]) -> Result<Option<usize>, String>;

/// A forge bound to no comparison: it can prove nothing.
///
/// # Errors
/// Always.
pub fn no_judge(_: &ObjectSource, _: &[(String, String)]) -> Result<Option<usize>, String> {
    Err("this forge has no tree comparison".to_owned())
}

/// `judge`'s answer as a forge's: a comparison that could not be made is a
/// failure.
pub fn judged(
    judge: TreeJudge,
    source: &ObjectSource,
    pairs: &[(String, String)],
) -> std::future::Ready<Result<Option<usize>, Failure>> {
    let answer = judge(source, pairs);
    std::future::ready(answer.map_err(|why| Failure::new(FailureKind::Other, why)))
}

/// The PR's head ref on its target project.
///
/// # Errors
/// A reference that is no PR of the forge.
pub fn head_ref(kind: ForgeKind, change: &str) -> Result<String, String> {
    let separator = if kind == ForgeKind::GitLab { '!' } else { '#' };
    let (_, number) = reference_parts(change, separator)
        .ok_or_else(|| format!("`{change}` is no PR of this forge"))?;
    Ok(match kind {
        ForgeKind::GitHub => format!("refs/pull/{number}/head"),
        ForgeKind::GitLab => format!("refs/merge-requests/{number}/head"),
    })
}

/// The index of the first `(reviewed, candidate)` pair of `change` whose
/// candidate makes the reviewed change. An equal pair needs no read.
///
/// # Errors
/// A comparison that could not be made: a forge failure, a merged change
/// with no recorded base commit, a missing object or an ambiguous base.
pub async fn first_same<F: RunForge + ?Sized>(
    forge: &F,
    change: &str,
    pairs: &[(String, String)],
) -> Result<Option<usize>, Failure> {
    let equal = pairs
        .iter()
        .position(|(reviewed, head)| reviewed.eq_ignore_ascii_case(head));
    if equal.is_some() || pairs.is_empty() {
        return Ok(equal);
    }
    let rejected = |why: String| Failure::new(FailureKind::Rejected, why);
    let project = project_of(change).ok_or_else(|| rejected(format!("`{change}` is no change")))?;
    let request = forge.read_change(change).await?;
    let target = if request.state == ChangeState::Merged {
        Target::Commit(request.base_commit.ok_or_else(|| {
            Failure::new(
                FailureKind::Other,
                format!("merged {change} has no recorded base commit"),
            )
        })?)
    } else {
        Target::Branch(request.base)
    };
    let source = ObjectSource {
        url: forge.settings(project).await?.clone_url,
        head_ref: head_ref(forge.kind(), change).map_err(rejected)?,
        target,
    };
    forge.first_same(&source, pairs).await
}

/// Whether `head` makes the change `change`'s `reviewed` head made.
///
/// # Errors
/// As [`first_same`].
pub async fn same_change<F: RunForge + ?Sized>(
    forge: &F,
    change: &str,
    reviewed: &str,
    head: &str,
) -> Result<bool, Failure> {
    let pair = [(reviewed.to_owned(), head.to_owned())];
    Ok(first_same(forge, change, &pair).await?.is_some())
}

/// One PR of a step, as the run recorded it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StepPr {
    pub change: String,
    /// The head the panel reviewed.
    pub reviewed: String,
}

/// A step's PRs, each with its reviewed head at the same place in `heads`.
#[must_use]
pub fn step_prs(prs: &[String], heads: &[String]) -> Vec<StepPr> {
    prs.iter()
        .zip(heads)
        .map(|(change, reviewed)| StepPr {
            change: change.clone(),
            reviewed: reviewed.clone(),
        })
        .collect()
}

/// What [`stack_change`] found.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StackResult {
    /// The head makes the reviewed change.
    Same,
    /// The head makes the change of this upper PR's reviewed head.
    Stacked(String),
    Differs,
}

/// Whether `pr`'s `head` makes its reviewed change, or the change of the
/// reviewed head of an upper PR of the step that stacked on it, merged in.
///
/// The chain starts at this PR's source `(project, branch, reviewed head)`.
/// A PR of the step the forge reads as merged, whose target
/// `(project, branch)` is the source of a PR in the chain, joins it when its
/// reviewed head contains that PR's reviewed head. Each joined PR's reviewed head is compared with `head`;
/// the first that matches gives `Stacked`. The other PRs' states are read
/// fresh on every call. A PR with no reviewed head (`-`) joins no chain.
///
/// # Errors
/// A forge failure, a merge base the forge can't give, or a comparison that
/// could not be made.
pub async fn stack_change<F: RunForge + ?Sized>(
    forge: &F,
    step: &[StepPr],
    pr: &str,
    reviewed: &str,
    head: &str,
) -> Result<StackResult, Failure> {
    if same_change(forge, pr, reviewed, head).await? {
        return Ok(StackResult::Same);
    }
    let this = forge.read_change(pr).await?;
    let mut chain = vec![(this.source_project, this.branch, reviewed.to_owned())];
    let mut merged = Vec::new();
    for item in step
        .iter()
        .filter(|item| item.change != pr && item.reviewed != "-")
    {
        let view = forge.read_change(&item.change).await?;
        if view.state == ChangeState::Merged {
            merged.push((item, view));
        }
    }
    let mut taken: Vec<&StepPr> = Vec::new();
    loop {
        let mut grew = false;
        for (item, view) in &merged {
            if taken.iter().any(|done| done.change == item.change) {
                continue;
            }
            let Some(project) = project_of(&item.change) else {
                continue;
            };
            let Some(lower) = chain
                .iter()
                .find(|(source, branch, _)| {
                    source.as_deref() == Some(project) && *branch == view.base
                })
                .map(|(_, _, lower)| lower.clone())
            else {
                continue;
            };
            let base = forge.merge_base(project, &lower, &item.reviewed).await?;
            // Both forges give none for a commit they can't show too.
            let base = base.ok_or_else(|| {
                let why = format!(
                    "the merge base of {lower} and {} can't be read from {project}",
                    item.reviewed
                );
                Failure::new(FailureKind::Other, why)
            })?;
            if base == lower {
                chain.push((
                    view.source_project.clone(),
                    view.branch.clone(),
                    item.reviewed.clone(),
                ));
                taken.push(item);
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    let pairs: Vec<(String, String)> = taken
        .iter()
        .map(|item| (item.reviewed.clone(), head.to_owned()))
        .collect();
    let index = first_same(forge, pr, &pairs).await?;
    Ok(index.map_or(StackResult::Differs, |index| {
        StackResult::Stacked(taken[index].change.clone())
    }))
}
