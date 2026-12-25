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
use super::staging::is_full_id;
use super::table::{is_issue_ref, project_of, reference_parts};
use crate::SafeText;
use std::collections::BTreeMap;

/// The line that marks an issue as a chore.
pub const CHORE_MARKER: &str = "<!-- implement-epic:chore -->";
/// The first line of a done comment of an earlier version, whose second line
/// is the action's number and line.
const OLD_DONE_MARKER: &str = "<!-- implement-epic:chore:done -->";
/// How the first line of an attempt comment starts.
const ATTEMPT_PREFIX: &str = "<!-- implement-epic:chore:attempt";
/// The hex digits of a SHA-256.
const DIGEST: usize = 64;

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

    /// The action's line for a reader, with secrets and local paths redacted.
    /// Nothing matches it.
    #[must_use]
    pub fn safe_line(&self) -> SafeText {
        SafeText::from_untrusted(self.line())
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
            Some(tip) if !is_full_id(tip) => Some("the branch's tip could not be told".to_owned()),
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

/// The first line of a comment of `kind` about action `number`.
///
/// It names the action by a digest of `scope`, the number and the whole block
/// line, which is all a rerun matches. The digest is not the line itself, so
/// the outbound redaction, which may change the line's note, leaves it alone.
fn marker(kind: &str, scope: &str, number: usize, action: &Action, at: &str) -> String {
    let whole = digest(format!("{scope}\n{number}\n{}", action.line()).as_bytes());
    format!(
        "<!-- implement-epic:chore:{kind} {number} {}{at} -->",
        &whole[..DIGEST]
    )
}

/// The first line of the comment that records action `number` of `step` as
/// done.
#[must_use]
pub fn done_marker(step: &str, number: usize, action: &Action) -> String {
    marker("done", step, number, action, "")
}

/// The first line of the comment that records an attempt at action `number`
/// of `step` before it runs; a branch's `tip` is the one the attempt may
/// delete.
#[must_use]
pub fn attempt_marker(step: &str, number: usize, action: &Action, tip: Option<&str>) -> String {
    let at = tip.map_or_else(String::new, |tip| format!(" at {tip}"));
    marker("attempt", step, number, action, &at)
}

/// The first line of the note an action leaves on what it closes. It names
/// the step's issue too, so a rerun finds the note of this very action.
#[must_use]
pub fn note_marker(issue: &str, step: &str, number: usize, action: &Action) -> String {
    marker("note", &format!("{issue} {step}"), number, action, "")
}

/// What a record says under its marker, for a reader.
#[must_use]
pub fn record_text(step: &str, number: usize, action: &Action) -> String {
    format!("{step} {number} {}\n", action.safe_line())
}

/// The first line of a comment's body.
#[must_use]
pub fn first_line(body: &str) -> &str {
    body.lines().next().unwrap_or_default().trim()
}

/// The comments that record one of the actions of `step` as done, each with
/// the action's number.
///
/// One of an earlier version names no step and holds the exact line. Whether its author may record it is the caller's to check.
#[must_use]
pub fn done_markers<'a>(
    comments: &'a [Comment],
    step: &str,
    actions: &[Action],
) -> Vec<(usize, &'a Comment)> {
    comments
        .iter()
        .filter_map(|comment| {
            let first = first_line(&comment.body);
            if first == OLD_DONE_MARKER {
                let (number, line) = comment.body.lines().nth(1)?.split_once(' ')?;
                let number = number.parse::<usize>().ok()?;
                let action = actions.get(number.wrapping_sub(1))?;
                return (action.line() == line.trim()).then_some((number, comment));
            }
            (1..)
                .zip(actions)
                .find(|(number, action)| done_marker(step, *number, action) == first)
                .map(|(number, _)| (number, comment))
        })
        .collect()
}

/// What an attempt comment records.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Attempt {
    /// A whole record: the tip a deletion may delete, none for another action.
    Whole(Option<String>),
    /// A record that is not whole: it proves nothing, and the action may have
    /// been tried.
    Malformed,
}

/// The comments in an attempt's form that may record one at an action of
/// `step`, each with the action's number, or 0 for a malformed one that does
/// not tell its action.
///
/// A whole record of another step or of a changed line is left out. Whether
/// its author may record it is the caller's to check.
#[must_use]
pub fn attempts<'a>(
    comments: &'a [Comment],
    step: &str,
    actions: &[Action],
) -> Vec<((usize, Attempt), &'a Comment)> {
    comments
        .iter()
        .filter_map(|comment| {
            let first = first_line(&comment.body);
            let rest = first.strip_prefix(ATTEMPT_PREFIX)?;
            let words: Vec<&str> = rest.split_whitespace().collect();
            let own = (1..).zip(actions).find(|(number, action)| {
                let whole = attempt_marker(step, *number, action, None);
                whole
                    .split(' ')
                    .nth(3)
                    .is_some_and(|key| words.contains(&key))
            });
            let (key, tip) = match words.as_slice() {
                [_, key, "-->"] => (*key, None),
                [_, key, "at", tip, "-->"] if is_full_id(tip) => (*key, Some(*tip)),
                _ => ("", None),
            };
            let Some((number, action)) = own else {
                // A whole digest is another step's or line's; a cut one may be
                // any action's.
                let whole = key.len() == DIGEST && is_full_id(key);
                return (!whole).then_some(((0, Attempt::Malformed), comment));
            };
            let whole = tip.is_some() == matches!(action, Action::DeleteBranch { .. })
                && attempt_marker(step, number, action, tip) == first;
            let attempt = if whole {
                Attempt::Whole(tip.map(str::to_owned))
            } else {
                Attempt::Malformed
            };
            Some(((number, attempt), comment))
        })
        .collect()
}

/// The attempt at action `number` among those that count, with the tip it
/// recorded.
///
/// # Errors
/// Why the records don't tell: one is malformed, or two differ.
pub fn attempt_of<'a>(
    counted: &BTreeMap<(usize, Attempt), &'a Comment>,
    number: usize,
) -> Result<Option<(Option<String>, &'a Comment)>, String> {
    let malformed = |number| counted.get(&(number, Attempt::Malformed));
    if let Some(comment) = malformed(number).or_else(|| malformed(0)) {
        return Err(format!(
            "comment {} is a malformed record of an attempt: whether an earlier run did this action is uncertain; delete that comment once it is known",
            comment.id
        ));
    }
    let mut own = counted.iter().filter_map(|((of, attempt), comment)| {
        let Attempt::Whole(tip) = attempt else {
            return None;
        };
        (*of == number).then(|| (tip.clone(), *comment))
    });
    let first = own.next();
    if let (Some((_, one)), Some((_, other))) = (&first, own.next()) {
        return Err(format!(
            "comments {} and {} record attempts at different tips of the branch: delete the one that is wrong",
            one.id, other.id
        ));
    }
    Ok(first)
}

/// Check a branch against the attempt, recorded at `tip` in comment `id`, to
/// delete it: at another tip it may have been made again since, so it is not
/// deleted.
#[must_use]
pub fn attempt_guard(id: &str, tip: &str, fact: &Fact) -> Option<String> {
    let Fact::Branch(found) = fact else {
        return None;
    };
    (found.tip.as_deref() != Some(tip)).then(|| {
        format!(
            "{}; the branch may have been deleted and made again since the attempt in comment {id}: delete that comment to have the branch deleted where it is",
            moved(found, tip)
        )
    })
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

    /// A branch's tip, and another commit.
    const TIP: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn branch(open_from: &[&str], open_onto: &[&str]) -> BranchFact {
        let owned = |prs: &[&str]| prs.iter().map(|pr| (*pr).to_owned()).collect();
        BranchFact {
            tip: Some(TIP.to_owned()),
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
            assert!(deletion_guard(&found, TIP).is_some());
            assert!(check(found, &[]).is_some());
        }
        assert_eq!(deletion_guard(&branch(&[], &[]), TIP), None);
        for (found, tip) in [
            (branch(&[], &[]), OTHER),
            (branch(&["o/r#5"], &[]), TIP),
            (branch(&[], &["o/r#5"]), TIP),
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

    fn done(step: &str, number: usize, action: &Action) -> String {
        let text = record_text(step, number, action);
        format!("{}\n{text}", done_marker(step, number, action))
    }

    #[test]
    fn only_matching_markers_record_an_action() {
        let actions = parse_block(BODY).expect("actions");
        let old = |text: &str| format!("{OLD_DONE_MARKER}\n{text}\n");
        let comments = comments(&[
            done("s1", 1, &actions[0]),
            done("s1", 3, &actions[1]),
            "other".to_owned(),
            old("x y"),
            old(""),
            done("s1", 2, &actions[1]),
            done("s2", 3, &actions[2]),
            // An earlier version's: no step, and the exact line.
            old("3 close-issue o/r#9 duplicate of #3"),
            old("3 close-issue o/r#9 duplicate"),
            old("2 close-issue o/r#9 duplicate of #3"),
        ]);
        assert_eq!(
            ids(done_markers(&comments, "s1", &actions)),
            [(1, "1"), (2, "6"), (3, "8")]
        );
    }

    #[test]
    fn a_record_shows_no_secret_and_its_marker_survives_the_redaction() {
        let secret = format!("ghp_{}", "a1".repeat(20));
        let body = BODY.replace("superseded", &format!("leaked {secret}"));
        let actions = parse_block(&body).expect("actions");
        let text = done("s1", 1, &actions[0]);
        assert!(!text.contains(&secret), "{text}");
        let kept = crate::redact_issue_text_outbound(&text).expect("redacted");
        let comments = comments(&[kept]);
        assert_eq!(ids(done_markers(&comments, "s1", &actions)), [(1, "1")]);
        // Two notes that are redacted alike are still two actions.
        let other = parse_block(&body.replace("a1a1", "b2b2")).expect("actions");
        assert_eq!(ids(done_markers(&comments, "s1", &other)), Vec::new());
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
            attempt_marker("s1", 1, &actions[0], None),
            attempt_marker("s1", 2, &actions[1], Some(TIP)),
            attempt_marker("s11", 3, &actions[2], None),
            attempt_marker("s1", 2, &actions[2], None),
            done("s1", 3, &actions[2]),
        ]);
        let tip = || Attempt::Whole(Some(TIP.to_owned()));
        let found = |actions: &[Action]| -> Vec<((usize, Attempt), String)> {
            let found = attempts(&comments, "s1", actions).into_iter();
            found
                .map(|(key, comment)| (key, comment.id.clone()))
                .collect()
        };
        assert_eq!(
            found(&actions),
            [
                ((1, Attempt::Whole(None)), "1".to_owned()),
                ((2, tip()), "2".to_owned())
            ]
        );
        let changed = parse_block(&BODY.replace("superseded", "stale")).expect("actions");
        assert_eq!(found(&changed), [((2, tip()), "2".to_owned())]);
        assert_ne!(
            note_marker("o/r#1", "s1", 1, &actions[0]),
            note_marker("o/r#1", "s1", 1, &changed[0])
        );

        let at = |tip: &str| {
            let mut found = branch(&[], &[]);
            found.tip = Some(tip.to_owned());
            attempt_guard("2", TIP, &Fact::Branch(found))
        };
        assert_eq!(at(TIP), None);
        assert!(at(OTHER).expect("moved").contains("comment 2"));
    }

    /// `marker` with its digest cut to 40 digits.
    fn cut_digest(marker: &str) -> String {
        let key = marker.split(' ').nth(3).expect("digest");
        marker.replace(key, &key[..40])
    }

    #[test]
    fn an_attempt_that_is_not_whole_or_not_the_only_one_proves_nothing() {
        let actions = parse_block(BODY).expect("actions");
        let of = |bodies: &[String], number: usize| {
            let comments = comments(bodies);
            let counted = attempts(&comments, "s1", &actions).into_iter().collect();
            attempt_of(&counted, number).map(|found| found.map(|(tip, _)| tip))
        };
        let whole = attempt_marker("s1", 2, &actions[1], Some(TIP));
        let twice = [whole.clone(), whole.clone()];
        assert_eq!(of(&twice, 2), Ok(Some(Some(TIP.to_owned()))));
        assert_eq!(of(&twice, 1), Ok(None));
        for bad in [
            attempt_marker("s1", 2, &actions[1], None),
            attempt_marker("s1", 2, &actions[1], Some("aaa")),
            whole.replace(" -->", ""),
            whole.replace("attempt 2 ", "attempt 3 "),
        ] {
            let why = of(std::slice::from_ref(&bad), 2).expect_err(&bad);
            assert!(why.contains("comment 1 is a malformed record"), "{why}");
            assert_eq!(of(&[bad], 1), Ok(None));
        }
        // One that names no action may be any action's, as may one whose
        // digest is cut to the length of a commit id.
        let bare = format!("{ATTEMPT_PREFIX} -->\ns1 2 delete-branch o/r old-branch");
        let cut = cut_digest(&whole);
        for number in [1, 2, 3] {
            of(std::slice::from_ref(&bare), number).expect_err("bare");
            of(std::slice::from_ref(&cut), number).expect_err("cut");
        }
        let other = attempt_marker("s1", 2, &actions[1], Some(OTHER));
        let why = of(&[whole, other], 2).expect_err("conflict");
        assert!(why.contains("different tips"), "{why}");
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
