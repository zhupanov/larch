//! `clone`: a fresh clone of a step for one agent (#9169).
//!
//! The pure half: which PRs a step has, which project and branch the clone
//! takes, which other branches it fetches, and the lines it prints. The CLI
//! reads the PRs through the forge, claims the directory, and runs git.

use super::forge::{ChangeRequest, ChangeState, ForgeKind};
use super::table::{project_of, reference_parts};

/// Parse `--prs`: comma-separated change references of this forge
/// (`acme/widgets#12` on GitHub, `acme/widgets!12` on GitLab).
///
/// # Errors
/// Refuses the first item that is no change reference.
pub fn parse_prs(text: &str, kind: ForgeKind) -> Result<Vec<String>, String> {
    let separator = match kind {
        ForgeKind::GitHub => '#',
        ForgeKind::GitLab => '!',
    };
    text.split(',')
        .map(str::trim)
        .map(|item| {
            if reference_parts(item, separator).is_some() {
                Ok(item.to_owned())
            } else {
                Err(format!("`{item}` is no {} change reference", kind.as_str()))
            }
        })
        .collect()
}

/// A branch a clone fetches as a local branch of the same name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fetch {
    /// The project the branch is read from: its PR's source project.
    pub project: String,
    /// The branch.
    pub branch: String,
}

/// What a clone of a step takes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Plan {
    /// The project whose clone URL is cloned.
    pub project: String,
    /// The branch checked out; `None` means the project's default branch.
    pub checkout: Option<String>,
    /// The other branches fetched: one of `project` tracks `origin`, one of
    /// another project is read from that project's clone URL, untracked.
    pub fetch: Vec<Fetch>,
}

/// Plan a step's clone.
///
/// `changes` are the step's PRs as read, in order; `branch` is `--branch`,
/// used only when no PR is unmerged. An unmerged PR's branch is read from its
/// source project, the fork for a fork PR. The project is the last unmerged
/// PR's source project, else the last PR's, else the issue's. A PR closed
/// without merging counts as unmerged.
///
/// # Errors
/// Refuses a PR whose source branch the forge does not name, an unmerged PR
/// whose source project it does not name (a deleted fork), a reference with
/// no project, and one branch name in two projects, which a clone cannot hold
/// as two local branches.
pub fn plan(issue: &str, changes: &[ChangeRequest], branch: Option<&str>) -> Result<Plan, String> {
    if let Some(change) = changes
        .iter()
        .find(|change| change.branch.trim().is_empty())
    {
        return Err(format!(
            "the forge names no source branch for {}",
            change.reference
        ));
    }
    let open: Vec<(&ChangeRequest, &str)> = changes
        .iter()
        .filter(|change| change.state != ChangeState::Merged)
        .map(|change| {
            change
                .source_project
                .as_deref()
                .map(|project| (change, project))
                .ok_or_else(|| {
                    format!(
                        "the forge names no source project for {}, as for a deleted fork",
                        change.reference
                    )
                })
        })
        .collect::<Result<_, _>>()?;
    let project = if let Some((_, project)) = open.last() {
        (*project).to_owned()
    } else {
        let anchor = changes
            .last()
            .map_or(issue, |change| change.reference.as_str());
        project_of(anchor)
            .ok_or_else(|| format!("`{anchor}` names no project"))?
            .to_owned()
    };
    let checkout = open
        .last()
        .map(|(change, _)| change.branch.clone())
        .or_else(|| branch.map(str::to_owned));
    let mut held: Vec<Fetch> = checkout
        .iter()
        .map(|branch| Fetch {
            project: project.clone(),
            branch: branch.clone(),
        })
        .collect();
    let mut fetch: Vec<Fetch> = Vec::new();
    for (change, source) in &open[..open.len().saturating_sub(1)] {
        let wanted = Fetch {
            project: (*source).to_owned(),
            branch: change.branch.clone(),
        };
        if let Some(other) = held.iter().find(|held| held.branch == wanted.branch) {
            if other.project != wanted.project {
                return Err(format!(
                    "branch {} is in both {} and {}, and a clone holds one",
                    wanted.branch, other.project, wanted.project
                ));
            }
            continue;
        }
        held.push(wanted.clone());
        fetch.push(wanted);
    }
    Ok(Plan {
        project,
        checkout,
        fetch,
    })
}

/// The name of a step's `n`th clone directory.
#[must_use]
pub fn clone_name(step: &str, number: u32) -> String {
    format!("{step}-{number}")
}

/// The first output line: the clone's directory and the commit checked out.
#[must_use]
pub fn cloned_line(directory: &str, commit: &str) -> String {
    format!("cloned\t{directory}\t{commit}")
}

/// One PR's output line; `head` is the clone's head of its branch, `None`
/// for a merged PR.
#[must_use]
pub fn pr_line(pr: &str, change: &ChangeRequest, head: Option<&str>) -> String {
    format!(
        "pr\t{pr}\t{}\t{}\t{}",
        change.branch,
        change.base,
        head.unwrap_or("-")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::forge::Mergeability;

    fn change(reference: &str, state: ChangeState, branch: &str, base: &str) -> ChangeRequest {
        ChangeRequest {
            reference: reference.to_owned(),
            state,
            head: "abc1234".to_owned(),
            branch: branch.to_owned(),
            base: base.to_owned(),
            base_commit: None,
            draft: false,
            merge_commit: None,
            squash_commit: None,
            url: String::new(),
            global_id: None,
            mergeable: Mergeability::Clean,
            stale_base: false,
            behind: false,
            queue: false,
            merge_base: None,
            merge_base_head: None,
            title: String::new(),
            description: String::new(),
            squash: None,
            squash_on_merge: None,
            checking: false,
            not_ready: false,
            source_project: project_of(reference).map(str::to_owned),
        }
    }

    fn from(source: Option<&str>, change: ChangeRequest) -> ChangeRequest {
        ChangeRequest {
            source_project: source.map(str::to_owned),
            ..change
        }
    }

    #[test]
    fn prs_must_be_change_references_of_the_forge() {
        assert_eq!(
            parse_prs("acme/widgets#12, acme/widgets#13", ForgeKind::GitHub),
            Ok(vec![
                "acme/widgets#12".to_owned(),
                "acme/widgets#13".to_owned()
            ])
        );
        assert_eq!(
            parse_prs("g/p!4", ForgeKind::GitLab),
            Ok(vec!["g/p!4".to_owned()])
        );
        assert!(parse_prs("acme/widgets!12", ForgeKind::GitHub).is_err());
        assert!(parse_prs("g/p#4", ForgeKind::GitLab).is_err());
        assert!(parse_prs("12", ForgeKind::GitHub).is_err());
        assert!(parse_prs("a/b#1,", ForgeKind::GitHub).is_err());
    }

    #[test]
    fn a_stack_checks_out_its_last_open_branch_and_fetches_the_rest() {
        let changes = [
            change("a/app#12", ChangeState::Open, "fmt", "main"),
            change("a/app#13", ChangeState::Open, "stack", "fmt"),
        ];
        let plan = plan("a/app#5", &changes, Some("ignored")).expect("plan");
        assert_eq!(plan.project, "a/app");
        assert_eq!(plan.checkout.as_deref(), Some("stack"));
        assert_eq!(
            plan.fetch,
            vec![Fetch {
                project: "a/app".to_owned(),
                branch: "fmt".to_owned()
            }]
        );
    }

    #[test]
    fn a_branch_is_fetched_from_its_own_project() {
        let changes = [
            change("a/lib#3", ChangeState::Open, "x", "main"),
            change("a/app#4", ChangeState::Open, "y", "main"),
        ];
        let split = plan("a/app#5", &changes, None).expect("plan");
        assert_eq!(split.project, "a/app");
        assert_eq!(
            split.fetch,
            vec![Fetch {
                project: "a/lib".to_owned(),
                branch: "x".to_owned()
            }]
        );
        let clash = [
            change("a/lib#3", ChangeState::Open, "y", "main"),
            change("a/app#4", ChangeState::Open, "y", "main"),
        ];
        assert_eq!(
            plan("a/app#5", &clash, None),
            Err("branch y is in both a/app and a/lib, and a clone holds one".to_owned())
        );
    }

    #[test]
    fn merged_prs_are_never_fetched() {
        let changes = [
            change("a/app#12", ChangeState::Merged, "fmt", "main"),
            change("a/lib#13", ChangeState::Closed, "stack", "main"),
        ];
        let plan = plan("a/app#5", &changes, None).expect("plan");
        assert_eq!(plan.project, "a/lib");
        assert_eq!(plan.checkout.as_deref(), Some("stack"));
        assert_eq!(plan.fetch, Vec::<Fetch>::new());
    }

    #[test]
    fn with_every_pr_merged_or_none_the_default_or_named_branch() {
        let merged = [change("a/lib#12", ChangeState::Merged, "fmt", "main")];
        let plan_merged = plan("a/app#5", &merged, None).expect("plan");
        assert_eq!(plan_merged.project, "a/lib");
        assert_eq!(plan_merged.checkout, None);
        let none = plan("a/app#5", &[], Some("topic")).expect("plan");
        assert_eq!(none.project, "a/app");
        assert_eq!(none.checkout.as_deref(), Some("topic"));
    }

    #[test]
    fn a_pr_with_no_branch_is_refused() {
        let changes = [change("a/app#12", ChangeState::Open, " ", "main")];
        assert_eq!(
            plan("a/app#5", &changes, None),
            Err("the forge names no source branch for a/app#12".to_owned())
        );
    }

    #[test]
    fn a_fork_prs_branch_is_read_from_the_fork() {
        let changes = [
            from(
                Some("fork/lib"),
                change("a/lib#3", ChangeState::Open, "fmt", "main"),
            ),
            from(
                Some("fork/app"),
                change("a/app#4", ChangeState::Open, "main", "main"),
            ),
        ];
        let plan = plan("a/app#5", &changes, None).expect("plan");
        assert_eq!(plan.project, "fork/app");
        assert_eq!(plan.checkout.as_deref(), Some("main"));
        assert_eq!(
            plan.fetch,
            vec![Fetch {
                project: "fork/lib".to_owned(),
                branch: "fmt".to_owned()
            }]
        );
    }

    #[test]
    fn an_unmerged_pr_with_no_source_project_is_refused() {
        let gone = from(None, change("a/app#12", ChangeState::Closed, "x", "main"));
        assert_eq!(
            plan("a/app#5", std::slice::from_ref(&gone), None),
            Err("the forge names no source project for a/app#12, as for a deleted fork".to_owned())
        );
        let merged = ChangeRequest {
            state: ChangeState::Merged,
            ..gone
        };
        assert_eq!(
            plan("a/app#5", &[merged], None).expect("plan").project,
            "a/app"
        );
    }

    #[test]
    fn lines_are_tab_separated() {
        assert_eq!(cloned_line("/r un/x", "abc"), "cloned\t/r un/x\tabc");
        let merged = change("a/app#12", ChangeState::Merged, "fmt", "main");
        assert_eq!(
            pr_line("a/app#12", &merged, None),
            "pr\ta/app#12\tfmt\tmain\t-"
        );
        assert_eq!(clone_name("7b", 2), "7b-2");
    }
}
