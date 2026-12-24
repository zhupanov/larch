//! Chore steps (section 3, Chore steps): cleanup with no PR, run by the driver itself.
//!
//! The issue carries a `<!-- implement-epic:chore -->` line and one fenced
//! `chore` block. Every guard runs before any action, and any refusal means
//! nothing is done. Each action done leaves a marked comment on the step's
//! issue, so a rerun skips it; only markers by accounts with write access
//! count. The accounts behind the block need write access to the issue's
//! project and to every project it names ([`super::authority`]).

use super::forge::Comment;
use super::reformat::fenced_blocks;
use super::table::{is_issue_ref, project_of, reference_parts};

/// The line that marks an issue as a chore.
pub const CHORE_MARKER: &str = "<!-- implement-epic:chore -->";
/// The first line of a done marker comment.
pub const DONE_MARKER: &str = "<!-- implement-epic:chore:done -->";

/// One chore action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    ClosePr {
        pr: String,
        branch: String,
        draft: bool,
        note: String,
    },
    DeleteBranch {
        repo: String,
        branch: String,
    },
    CloseIssue {
        issue: String,
        note: String,
    },
}

impl Action {
    /// The action as its block line.
    #[must_use]
    pub fn line(&self) -> String {
        match self {
            Self::ClosePr {
                pr,
                branch,
                draft,
                note,
            } => {
                let state = if *draft { "draft" } else { "ready" };
                format!("close-pr {pr} {branch} {state} {note}")
                    .trim_end()
                    .to_owned()
            }
            Self::DeleteBranch { repo, branch } => format!("delete-branch {repo} {branch}"),
            Self::CloseIssue { issue, note } => {
                format!("close-issue {issue} {note}").trim_end().to_owned()
            }
        }
    }
}

fn is_branch(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('-')
        && !text.contains("..")
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._/-".contains(&byte))
}

fn parse_action(line: &str) -> Result<Action, String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let note = |from: usize| words.get(from..).unwrap_or_default().join(" ");
    match words.as_slice() {
        ["close-pr", pr, branch, state @ ("draft" | "ready"), ..]
            if super::table::is_change_ref(pr) && is_branch(branch) =>
        {
            Ok(Action::ClosePr {
                pr: (*pr).to_owned(),
                branch: (*branch).to_owned(),
                draft: *state == "draft",
                note: note(4),
            })
        }
        ["delete-branch", repo, branch]
            if reference_parts(&format!("{repo}#1"), '#').is_some() && is_branch(branch) =>
        {
            Ok(Action::DeleteBranch {
                repo: (*repo).to_owned(),
                branch: (*branch).to_owned(),
            })
        }
        ["close-issue", issue, ..] if is_issue_ref(issue) => Ok(Action::CloseIssue {
            issue: (*issue).to_owned(),
            note: note(2),
        }),
        _ => Err(format!("`{line}` is not a chore action")),
    }
}

/// Whether the issue body marks a chore.
#[must_use]
pub fn is_chore(issue_body: &str) -> bool {
    issue_body.lines().any(|line| line.trim() == CHORE_MARKER)
}

/// Read the chore block's actions.
///
/// # Errors
/// Refuses an unmarked issue, no block, two blocks, or a malformed line.
pub fn parse_block(issue_body: &str) -> Result<Vec<Action>, String> {
    if !is_chore(issue_body) {
        return Err("the issue carries no chore marker".to_owned());
    }
    match fenced_blocks(issue_body, "chore").as_slice() {
        [block] => {
            let actions: Vec<Action> = block
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(parse_action)
                .collect::<Result<_, _>>()?;
            if actions.is_empty() {
                Err("the chore block is empty".to_owned())
            } else {
                Ok(actions)
            }
        }
        [] => Err("no chore block".to_owned()),
        _ => Err("two chore blocks".to_owned()),
    }
}

/// What the forge reports about one action's target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Fact {
    Pr {
        open: bool,
        branch: String,
        draft: bool,
    },
    Branch {
        exists: bool,
        protected: bool,
        default: bool,
        /// Open PRs from the branch.
        open_prs: Vec<String>,
    },
    Issue {
        closed: bool,
    },
}

/// Check one action's guard. `own_issue` is the step's issue and `closing`
/// the PRs the block itself closes.
#[must_use]
pub fn guard(action: &Action, fact: &Fact, own_issue: &str, closing: &[String]) -> Option<String> {
    match (action, fact) {
        (
            Action::ClosePr { branch, draft, .. },
            Fact::Pr {
                open,
                branch: actual,
                draft: is_draft,
            },
        ) => {
            if !open {
                Some("the PR is not open".to_owned())
            } else if branch != actual {
                Some(format!("the PR is on `{actual}`"))
            } else if draft != is_draft {
                Some("the PR's draft state differs".to_owned())
            } else {
                None
            }
        }
        (
            Action::DeleteBranch { .. },
            Fact::Branch {
                exists,
                protected,
                default,
                open_prs,
            },
        ) => {
            if !exists {
                Some("the branch is missing".to_owned())
            } else if *protected || *default {
                Some("the branch is protected or the default".to_owned())
            } else {
                open_prs
                    .iter()
                    .find(|pr| !closing.contains(pr))
                    .map(|pr| format!("{pr} is open from the branch"))
            }
        }
        (Action::CloseIssue { issue, .. }, Fact::Issue { closed }) => {
            if issue == own_issue {
                Some("it is the step's own issue".to_owned())
            } else if *closed {
                Some("the issue is closed".to_owned())
            } else {
                None
            }
        }
        _ => Some("the forge reported another kind of item".to_owned()),
    }
}

/// The PRs a block's `close-pr` lines close.
#[must_use]
pub fn closing_prs(actions: &[Action]) -> Vec<String> {
    actions
        .iter()
        .filter_map(|action| match action {
            Action::ClosePr { pr, .. } => Some(pr.clone()),
            _ => None,
        })
        .collect()
}

/// The projects the actions act on, each once, in the block's order.
#[must_use]
pub fn target_projects(actions: &[Action]) -> Vec<String> {
    let mut projects: Vec<String> = Vec::new();
    for action in actions {
        let project = match action {
            Action::ClosePr { pr, .. } => project_of(pr),
            Action::DeleteBranch { repo, .. } => Some(repo.as_str()),
            Action::CloseIssue { issue, .. } => project_of(issue),
        };
        if let Some(project) = project
            && !projects.iter().any(|known| known == project)
        {
            projects.push(project.to_owned());
        }
    }
    projects
}

/// The done-marker comment for action `number`.
#[must_use]
pub fn done_comment(number: usize, action: &Action) -> String {
    format!("{DONE_MARKER}\n{number} {}\n", action.line())
}

/// The comments in a done marker's form that record one of the actions, each
/// with the action's number. Whether its author may record it is the
/// caller's to check.
#[must_use]
pub fn done_markers<'a>(comments: &'a [Comment], actions: &[Action]) -> Vec<(usize, &'a Comment)> {
    comments
        .iter()
        .filter_map(|comment| {
            let mut lines = comment.body.lines();
            if lines.next().map(str::trim) != Some(DONE_MARKER) {
                return None;
            }
            let (number, line) = lines.next()?.split_once(' ')?;
            let number = number.parse::<usize>().ok()?;
            let action = actions.get(number.wrapping_sub(1))?;
            (action.line() == line.trim()).then_some((number, comment))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = "Clean up.\n<!-- implement-epic:chore -->\n```chore\nclose-pr o/r#5 old-branch draft superseded\ndelete-branch o/r old-branch\nclose-issue o/r#9 duplicate of #3\n```\n";

    #[test]
    fn a_block_parses_into_actions() {
        let actions = parse_block(BODY).expect("actions");
        assert_eq!(actions.len(), 3);
        assert_eq!(
            actions[0].line(),
            "close-pr o/r#5 old-branch draft superseded"
        );
        assert_eq!(actions[2].line(), "close-issue o/r#9 duplicate of #3");
        assert_eq!(closing_prs(&actions), ["o/r#5"]);
        assert!(
            parse_block("```chore\nclose-issue o/r#9\n```\n").is_err(),
            "no marker"
        );
        assert!(parse_block(&format!("{CHORE_MARKER}\n")).is_err());
        assert!(parse_block(&format!("{BODY}```chore\nclose-issue o/r#9\n```\n")).is_err());
        assert!(parse_block(&format!("{CHORE_MARKER}\n```chore\n```\n")).is_err());
        for bad in [
            "close-pr o/r#5 b maybe",
            "delete-branch o/r ../x",
            "rm -rf /",
            "close-issue nope",
        ] {
            let body = format!("{CHORE_MARKER}\n```chore\n{bad}\n```\n");
            assert!(parse_block(&body).is_err(), "{bad}");
        }
    }

    #[test]
    fn guards_refuse_what_the_spec_names() {
        let actions = parse_block(BODY).expect("actions");
        let closing = closing_prs(&actions);
        let pr = |open, branch: &str, draft| Fact::Pr {
            open,
            branch: branch.to_owned(),
            draft,
        };
        assert_eq!(
            guard(
                &actions[0],
                &pr(true, "old-branch", true),
                "o/r#1",
                &closing
            ),
            None
        );
        assert!(
            guard(
                &actions[0],
                &pr(false, "old-branch", true),
                "o/r#1",
                &closing
            )
            .is_some()
        );
        assert!(guard(&actions[0], &pr(true, "other", true), "o/r#1", &closing).is_some());
        assert!(
            guard(
                &actions[0],
                &pr(true, "old-branch", false),
                "o/r#1",
                &closing
            )
            .is_some()
        );
    }

    #[test]
    fn branch_and_issue_guards_refuse_what_the_spec_names() {
        let actions = parse_block(BODY).expect("actions");
        let closing = closing_prs(&actions);
        let pr = |open, branch: &str, draft| Fact::Pr {
            open,
            branch: branch.to_owned(),
            draft,
        };
        let branch = |exists, protected, default, prs: &[&str]| Fact::Branch {
            exists,
            protected,
            default,
            open_prs: prs.iter().map(|s| (*s).to_owned()).collect(),
        };
        assert_eq!(
            guard(
                &actions[1],
                &branch(true, false, false, &["o/r#5"]),
                "o/r#1",
                &closing
            ),
            None
        );
        assert!(
            guard(
                &actions[1],
                &branch(true, false, false, &["o/r#6"]),
                "o/r#1",
                &closing
            )
            .is_some()
        );
        assert!(
            guard(
                &actions[1],
                &branch(false, false, false, &[]),
                "o/r#1",
                &closing
            )
            .is_some()
        );
        assert!(
            guard(
                &actions[1],
                &branch(true, true, false, &[]),
                "o/r#1",
                &closing
            )
            .is_some()
        );
        assert!(
            guard(
                &actions[2],
                &Fact::Issue { closed: false },
                "o/r#1",
                &closing
            )
            .is_none()
        );
        assert!(
            guard(
                &actions[2],
                &Fact::Issue { closed: true },
                "o/r#1",
                &closing
            )
            .is_some()
        );
        assert!(
            guard(
                &actions[2],
                &Fact::Issue { closed: false },
                "o/r#9",
                &closing
            )
            .is_some()
        );
        assert!(guard(&actions[2], &pr(true, "x", true), "o/r#1", &closing).is_some());
    }

    #[test]
    fn only_matching_markers_record_an_action() {
        let actions = parse_block(BODY).expect("actions");
        let comments: Vec<Comment> = [
            done_comment(1, &actions[0]),
            done_comment(3, &actions[1]),
            "other".to_owned(),
            format!("{DONE_MARKER}\nx y\n"),
            format!("{DONE_MARKER}\n"),
            done_comment(2, &actions[1]),
        ]
        .into_iter()
        .zip(1..)
        .map(|(body, id): (String, u32)| Comment {
            id: id.to_string(),
            author: "ann".to_owned(),
            author_id: "1".to_owned(),
            trusted: false,
            body,
            created_at: String::new(),
            system: false,
        })
        .collect();
        let found: Vec<(usize, &str)> = done_markers(&comments, &actions)
            .into_iter()
            .map(|(number, comment)| (number, comment.id.as_str()))
            .collect();
        assert_eq!(found, [(1, "1"), (2, "6")]);
    }

    #[test]
    fn target_projects_are_named_once() {
        let body = format!(
            "{CHORE_MARKER}\n```chore\nclose-pr g/a!5 b draft\ndelete-branch g/a b\nclose-issue g/s/c#9\n```\n"
        );
        let actions = parse_block(&body).expect("actions");
        assert_eq!(target_projects(&actions), ["g/a", "g/s/c"]);
    }
}
