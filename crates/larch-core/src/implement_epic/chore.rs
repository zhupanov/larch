//! Chore steps (section 3, Chore steps): cleanup with no PR, run by the driver itself.
//!
//! The issue carries a `<!-- implement-epic:chore -->` line and one fenced
//! `chore` block. Every guard runs before any action, and any refusal means
//! no action is done by that run. Before an action its attempt is recorded in
//! a marked comment on the step's issue, and after it a done comment is, so a
//! rerun skips an action done and finishes one that was cut off; only markers
//! by accounts with write access count. The accounts behind the block need write access to the issue's
//! project and to every project it names ([`super::authority`]).

use super::forge::Comment;
use super::handback::recording::digest;
use super::reformat::fenced_blocks;
use super::table::{is_issue_ref, project_of, reference_parts};

/// The line that marks an issue as a chore.
pub const CHORE_MARKER: &str = "<!-- implement-epic:chore -->";
/// The first line of a done marker comment.
pub const DONE_MARKER: &str = "<!-- implement-epic:chore:done -->";
/// The first line of an attempt comment.
pub const ATTEMPT_MARKER: &str = "<!-- implement-epic:chore:attempt -->";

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
        merged: bool,
        branch: String,
        draft: bool,
    },
    Branch(BranchFact),
    Issue {
        closed: bool,
    },
}

/// What the forge reports about a branch and the open changes that need it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BranchFact {
    /// The commit at its tip; `None` when the branch is missing.
    pub tip: Option<String>,
    pub protected: bool,
    pub default: bool,
    /// Every open change from the branch, whatever project it targets.
    pub open_from: Vec<String>,
    /// Every open change that targets the branch.
    pub open_onto: Vec<String>,
}

impl BranchFact {
    /// Why the branch may not be deleted whatever its open changes.
    fn refusal(&self) -> Option<String> {
        match self.tip.as_deref() {
            None => Some("the branch is missing".to_owned()),
            Some("") => Some("the branch's tip could not be told".to_owned()),
            Some(_) if self.protected || self.default => {
                Some("the branch is protected or the default".to_owned())
            }
            Some(_) => None,
        }
    }

    /// Each open change that needs the branch, and how.
    fn open(&self) -> impl Iterator<Item = (&str, &str)> {
        let from = self.open_from.iter().map(|pr| (pr.as_str(), "from"));
        from.chain(self.open_onto.iter().map(|pr| (pr.as_str(), "onto")))
    }
}

/// Check the guard of the action at `index` before any action runs.
///
/// `own_issue` is the step's issue and `done` the numbers of the actions
/// already done. An open change that needs a branch the block deletes is
/// excused only by a `close-pr` line above the deletion that is still to run.
#[must_use]
pub fn guard(
    actions: &[Action],
    index: usize,
    fact: &Fact,
    own_issue: &str,
    done: &[usize],
) -> Option<String> {
    match (&actions[index], fact) {
        (
            Action::ClosePr { branch, draft, .. },
            Fact::Pr {
                open,
                branch: actual,
                draft: is_draft,
                ..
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
        (Action::DeleteBranch { .. }, Fact::Branch(found)) => found.refusal().or_else(|| {
            found
                .open()
                .find_map(|(pr, side)| uncovered(actions, index, done, pr, side))
        }),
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

/// Why the open change `pr` keeps the branch that the action at `index`
/// deletes; `None` when a pending action above it closes `pr`.
fn uncovered(
    actions: &[Action],
    index: usize,
    done: &[usize],
    pr: &str,
    side: &str,
) -> Option<String> {
    let closes: Vec<usize> = (1..)
        .zip(actions)
        .filter(|(_, action)| {
            matches!(action, Action::ClosePr { pr: closed, .. } if closed.eq_ignore_ascii_case(pr))
        })
        .map(|(number, _)| number)
        .collect();
    if closes
        .iter()
        .any(|number| *number <= index && !done.contains(number))
    {
        return None;
    }
    let why = match closes.first() {
        Some(number) if done.contains(number) => {
            format!(", though action {number} closed it: it was reopened")
        }
        Some(number) => format!(", and action {number} closes it only after the deletion"),
        None => String::new(),
    };
    Some(format!("{pr} is open {side} the branch{why}"))
}

/// Check a branch again right before its deletion: it is still at `tip`,
/// unprotected and not the default, and no open change needs it.
#[must_use]
pub fn deletion_guard(found: &BranchFact, tip: &str) -> Option<String> {
    found.refusal().or_else(|| {
        if found.tip.as_deref() != Some(tip) {
            return Some(moved(found, tip));
        }
        found
            .open()
            .next()
            .map(|(pr, side)| format!("{pr} is open {side} the branch"))
    })
}

fn moved(found: &BranchFact, tip: &str) -> String {
    let now = found.tip.as_deref().unwrap_or_default();
    format!("the branch's tip is {now} now, no longer {tip}")
}

/// Whether the forge shows the effect of `action`. It proves the action done
/// only next to a recorded attempt at it. A merged PR is no closed one.
#[must_use]
pub fn took_effect(action: &Action, fact: &Fact) -> bool {
    match (action, fact) {
        (
            Action::ClosePr { branch, .. },
            Fact::Pr {
                open,
                merged,
                branch: actual,
                ..
            },
        ) => !open && !merged && branch == actual,
        (Action::DeleteBranch { .. }, Fact::Branch(found)) => found.tip.is_none(),
        (Action::CloseIssue { .. }, Fact::Issue { closed }) => *closed,
        _ => false,
    }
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

/// The comment that records an attempt at action `number` of `step` before
/// it runs; a branch's `tip` is the one the attempt may delete.
#[must_use]
pub fn attempt_comment(step: &str, number: usize, action: &Action, tip: Option<&str>) -> String {
    let at = tip.map_or_else(String::new, |tip| format!("at {tip}\n"));
    format!("{ATTEMPT_MARKER}\n{step} {number} {}\n{at}", action.line())
}

/// The comments in an attempt's form that record one at an action of `step`,
/// each with the action's number.
///
/// The step, the number and the whole action
/// line are the attempt's, so a changed line has none. Whether its author may
/// record it is the caller's to check.
#[must_use]
pub fn attempts<'a>(
    comments: &'a [Comment],
    step: &str,
    actions: &[Action],
) -> Vec<(usize, &'a Comment)> {
    comments
        .iter()
        .filter_map(|comment| {
            let mut lines = comment.body.lines().map(str::trim);
            if lines.next() != Some(ATTEMPT_MARKER) {
                return None;
            }
            let (number, line) = lines
                .next()?
                .strip_prefix(step)?
                .strip_prefix(' ')?
                .split_once(' ')?;
            let number = number.parse::<usize>().ok()?;
            let action = actions.get(number.wrapping_sub(1))?;
            (action.line() == line).then_some((number, comment))
        })
        .collect()
}

/// Check a branch against the attempt `comment` that recorded its deletion:
/// one at another tip may have been made again since, so it is not deleted.
#[must_use]
pub fn attempt_guard(comment: &Comment, fact: &Fact) -> Option<String> {
    let Fact::Branch(found) = fact else {
        return None;
    };
    let tip = comment
        .body
        .lines()
        .find_map(|line| line.trim().strip_prefix("at "))
        .unwrap_or("unrecorded");
    (found.tip.as_deref() != Some(tip)).then(|| {
        format!(
            "{}; the branch may have been deleted and made again since the attempt in comment {}: delete that comment to have the branch deleted where it is",
            moved(found, tip),
            comment.id
        )
    })
}

/// The last line of the note an action leaves on what it closes. It names the
/// step's issue, the step and the action, whole line included, so a rerun
/// finds the note of this very action and no other.
#[must_use]
pub fn note_marker(issue: &str, step: &str, number: usize, action: &Action) -> String {
    let whole = digest(action.line().as_bytes());
    format!(
        "<!-- implement-epic:chore:note {issue} {step} {number} {} -->",
        &whole[..16]
    )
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

    fn pr(open: bool, branch: &str, draft: bool) -> Fact {
        Fact::Pr {
            open,
            merged: false,
            branch: branch.to_owned(),
            draft,
        }
    }

    fn branch(open_from: &[&str], open_onto: &[&str]) -> BranchFact {
        let owned = |prs: &[&str]| prs.iter().map(|pr| (*pr).to_owned()).collect();
        BranchFact {
            tip: Some("aaa".to_owned()),
            open_from: owned(open_from),
            open_onto: owned(open_onto),
            ..BranchFact::default()
        }
    }

    #[test]
    fn pr_and_issue_guards_refuse_what_the_spec_names() {
        let actions = parse_block(BODY).expect("actions");
        let closed = |closed| Fact::Issue { closed };
        for (index, fact, own, refused) in [
            (0, pr(true, "old-branch", true), "o/r#1", false),
            (0, pr(false, "old-branch", true), "o/r#1", true),
            (0, pr(true, "other", true), "o/r#1", true),
            (0, pr(true, "old-branch", false), "o/r#1", true),
            (2, closed(false), "o/r#1", false),
            (2, closed(true), "o/r#1", true),
            (2, closed(false), "o/r#9", true),
            (2, pr(true, "x", true), "o/r#1", true),
        ] {
            let why = guard(&actions, index, &fact, own, &[]);
            assert_eq!(why.is_some(), refused, "{index} {fact:?} {why:?}");
        }
    }

    #[test]
    fn a_branch_goes_only_when_every_open_change_is_closed_before() {
        let actions = parse_block(BODY).expect("actions");
        let check = |found: BranchFact, done: &[usize]| {
            guard(&actions, 1, &Fact::Branch(found), "o/r#1", done)
        };
        assert_eq!(check(branch(&["o/r#5"], &[]), &[]), None);
        assert_eq!(check(branch(&[], &["O/R#5"]), &[]), None);
        for (found, done, part) in [
            (
                branch(&["o/r#5", "o/r#6"], &[]),
                &[][..],
                "o/r#6 is open from",
            ),
            (branch(&["o/r#5"], &["o/r#7"]), &[], "o/r#7 is open onto"),
            (branch(&["o/r#5"], &[]), &[1], "it was reopened"),
            (BranchFact::default(), &[], "missing"),
        ] {
            let why = check(found, done).expect("refused");
            assert!(why.contains(part), "{why}");
        }
        for set in [
            |found: &mut BranchFact| found.protected = true,
            |found: &mut BranchFact| found.default = true,
            |found: &mut BranchFact| found.tip = Some(String::new()),
        ] {
            let mut found = branch(&[], &[]);
            set(&mut found);
            assert!(deletion_guard(&found, "aaa").is_some());
            assert!(check(found, &[]).is_some());
        }
        assert_eq!(deletion_guard(&branch(&[], &[]), "aaa"), None);
        for (found, tip) in [
            (branch(&[], &[]), "bbb"),
            (branch(&["o/r#5"], &[]), "aaa"),
            (branch(&[], &["o/r#5"]), "aaa"),
        ] {
            assert!(deletion_guard(&found, tip).is_some(), "{found:?}");
        }
        // A block that deletes first closes the PR too late.
        let late = [actions[1].clone(), actions[0].clone()];
        let found = Fact::Branch(branch(&["o/r#5"], &[]));
        let why = guard(&late, 0, &found, "o/r#1", &[]).expect("late");
        assert!(why.contains("only after the deletion"), "{why}");
    }

    #[test]
    fn an_effect_is_the_action_s_own() {
        let actions = parse_block(BODY).expect("actions");
        let mut merged = pr(false, "old-branch", true);
        assert!(took_effect(&actions[0], &merged));
        if let Fact::Pr { merged, .. } = &mut merged {
            *merged = true;
        }
        assert!(!took_effect(&actions[0], &merged));
        assert!(!took_effect(&actions[0], &pr(true, "old-branch", true)));
        assert!(!took_effect(&actions[0], &pr(false, "other", true)));
        assert!(took_effect(
            &actions[1],
            &Fact::Branch(BranchFact::default())
        ));
        assert!(!took_effect(&actions[1], &Fact::Branch(branch(&[], &[]))));
        assert!(took_effect(&actions[2], &Fact::Issue { closed: true }));
    }

    #[test]
    fn only_matching_markers_record_an_action() {
        let actions = parse_block(BODY).expect("actions");
        let comments = comments(&[
            done_comment(1, &actions[0]),
            done_comment(3, &actions[1]),
            "other".to_owned(),
            format!("{DONE_MARKER}\nx y\n"),
            format!("{DONE_MARKER}\n"),
            done_comment(2, &actions[1]),
        ]);
        assert_eq!(ids(done_markers(&comments, &actions)), [(1, "1"), (2, "6")]);
    }

    fn comments(bodies: &[String]) -> Vec<Comment> {
        (1..)
            .zip(bodies)
            .map(|(id, body): (u32, _)| Comment {
                id: id.to_string(),
                author: "ann".to_owned(),
                author_id: "1".to_owned(),
                trusted: false,
                body: body.clone(),
                created_at: String::new(),
                system: false,
            })
            .collect()
    }

    fn ids(found: Vec<(usize, &Comment)>) -> Vec<(usize, &str)> {
        found
            .into_iter()
            .map(|(number, comment)| (number, comment.id.as_str()))
            .collect()
    }

    #[test]
    fn an_attempt_is_bound_to_its_step_number_and_whole_line() {
        let actions = parse_block(BODY).expect("actions");
        let comments = comments(&[
            attempt_comment("s1", 1, &actions[0], None),
            attempt_comment("s1", 2, &actions[1], Some("aaa")),
            attempt_comment("s11", 3, &actions[2], None),
            attempt_comment("s1", 2, &actions[2], None),
            done_comment(3, &actions[2]),
        ]);
        assert_eq!(
            ids(attempts(&comments, "s1", &actions)),
            [(1, "1"), (2, "2")]
        );
        let changed = parse_block(&BODY.replace("superseded", "stale")).expect("actions");
        assert_eq!(ids(attempts(&comments, "s1", &changed)), [(2, "2")]);
        assert_ne!(
            note_marker("o/r#1", "s1", 1, &actions[0]),
            note_marker("o/r#1", "s1", 1, &changed[0])
        );

        let at = |tip: &str| {
            let mut found = branch(&[], &[]);
            found.tip = Some(tip.to_owned());
            attempt_guard(&comments[1], &Fact::Branch(found))
        };
        assert_eq!(at("aaa"), None);
        assert!(at("bbb").expect("moved").contains("comment 2"));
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
