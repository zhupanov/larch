//! Whose text a run acts on: who may ask for a scripted step (section 3,
//! Who may ask), and whose epic comments count.
//!
//! A `reformat` or `chore` block runs with the operator's rights, so the
//! accounts behind it, the issue's author and its last editor, each need write
//! access to every project the block acts on. Only the forge's own answer
//! about an account shows that; an answer that fails shows nothing.
//!
//! The epic's per-session comments are the run's records, and a checkpoint
//! deletes its old overflow parts, so on GitHub each counts by the same
//! answer about its author.

use super::{
    forge::{
        AccessTier, Account, Comment, Failure, FailureKind, ForgeKind, IssueText, LastEditor,
        RunForge, is_github_login,
    },
    records::marked_name,
    table::project_of,
};
use std::collections::BTreeMap;

/// The comments of `epic`, its per-session comments trusted by their
/// authors' access ([`check_writers`]).
///
/// # Errors
/// Fails when the comments, or a session comment's author's access, can't
/// be read.
pub async fn session_comments(forge: &dyn RunForge, epic: &str) -> Result<Vec<Comment>, String> {
    let mut comments = forge
        .comments(epic)
        .await
        .map_err(|error| error.to_string())?;
    check_writers(forge, epic, &mut comments, |comment| {
        marked_name(&comment.body).is_some()
    })
    .await?;
    Ok(comments)
}

/// Trust a comment that `counts` on GitHub only when its author can write to
/// the repository of `target`, each author's access read once.
///
/// An author with no login, or one GitHub doesn't know, is no writer. A
/// comment that doesn't count stays untrusted, with no read about its author.
/// GitLab's `trusted` is already the run account's or a member's access.
///
/// # Errors
/// Refuses when an author's access can't be read: a comment left out would
/// silently drop its records.
pub async fn check_writers(
    forge: &dyn RunForge,
    target: &str,
    comments: &mut [Comment],
    counts: impl Fn(&Comment) -> bool + Send + Sync,
) -> Result<(), String> {
    if forge.kind() != ForgeKind::GitHub {
        return Ok(());
    }
    let project = project_of(target).ok_or_else(|| format!("`{target}` names no repository"))?;
    let mut checked: BTreeMap<(String, String), bool> = BTreeMap::new();
    for comment in comments {
        comment.trusted = false;
        if !counts(comment) || !is_github_login(&comment.author) {
            continue;
        }
        let key = (comment.author_id.clone(), comment.author.clone());
        if let Some(writes) = checked.get(&key) {
            comment.trusted = *writes;
            continue;
        }
        let account = Account {
            id: comment.author_id.clone(),
            login: comment.author.clone(),
        };
        comment.trusted = match forge.access_level(project, &account).await {
            Ok(tier) => tier >= AccessTier::Write,
            Err(error) if error.kind == FailureKind::NotFound => false,
            Err(error) => {
                return Err(format!(
                    "{}'s access to {project} can't be read: {error}",
                    comment.author
                ));
            }
        };
        checked.insert(key, comment.trusted);
    }
    Ok(())
}

/// The accounts behind an issue's text, each once with its part in it, and
/// what the forge does not name.
#[must_use]
pub fn writers(text: &IssueText) -> (Vec<(&'static str, &Account)>, Vec<String>) {
    let mut accounts = Vec::new();
    let mut missing = Vec::new();
    match &text.author {
        Some(author) => accounts.push(("the author", author)),
        None => missing.push("the forge names no account for the author".to_owned()),
    }
    match &text.editor {
        LastEditor::Never => {}
        LastEditor::Unnamed => {
            missing.push("the forge names no account for the last editor".to_owned());
        }
        LastEditor::Account(editor) => match accounts.first_mut() {
            Some((role, author)) if author.id == editor.id => *role = "the author and last editor",
            _ => accounts.push(("the last editor", editor)),
        },
    }
    (accounts, missing)
}

/// Why `account` may not ask for work in `project`, given its access there as
/// read; `None` when it can write.
#[must_use]
pub fn shortfall(
    role: &str,
    account: &Account,
    project: &str,
    access: &Result<AccessTier, Failure>,
) -> Option<String> {
    let who = format!("{role} `{}` (id {})", account.login, account.id);
    match access {
        Ok(tier) if *tier >= AccessTier::Write => None,
        Ok(AccessTier::None) => Some(format!("{who} has no access to {project}")),
        Ok(_) => Some(format!("{who} has read access only to {project}")),
        Err(why) => Some(format!(
            "{who}: access to {project} could not be read ({why})"
        )),
    }
}

/// The question that holds a step whose block may not run.
#[must_use]
pub fn question(issue: &str, projects: &[String], shortfalls: &[String]) -> String {
    let text = format!(
        "{issue}'s block did not run, for want of write access: {}. Answering yes does not \
         authorize it: the command checks again and runs nothing. Either have an account with \
         write access to {} (Developer or above on GitLab) file the block in a new issue, last \
         edited by such an account, and replace the step with one on that issue; or have the \
         access named above granted or made readable and let the step run again; or abandon the \
         step",
        shortfalls.join("; "),
        projects.join(", "),
    );
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::forge::FailureKind;

    fn named(id: &str) -> Account {
        Account {
            id: id.to_owned(),
            login: format!("user{id}"),
        }
    }

    fn text(author: Option<Account>, editor: LastEditor) -> IssueText {
        IssueText {
            body: String::new(),
            author,
            editor,
        }
    }

    #[test]
    fn the_author_and_the_last_editor_stand_behind_a_text() {
        let (ann, bob) = (named("1"), named("2"));
        for (editor, expected) in [
            (LastEditor::Never, vec![("the author", &ann)]),
            (
                LastEditor::Account(ann.clone()),
                vec![("the author and last editor", &ann)],
            ),
            (
                LastEditor::Account(bob.clone()),
                vec![("the author", &ann), ("the last editor", &bob)],
            ),
        ] {
            let text = text(Some(ann.clone()), editor);
            assert_eq!(writers(&text), (expected, Vec::new()));
        }
        let nobody = text(None, LastEditor::Unnamed);
        let (accounts, missing) = writers(&nobody);
        assert_eq!(accounts, Vec::new());
        assert_eq!(missing.len(), 2, "{missing:?}");
    }

    #[test]
    fn only_a_read_write_access_is_enough() {
        let ann = named("1");
        let lacks = |access| shortfall("the author", &ann, "o/r", &access);
        for tier in [AccessTier::Write, AccessTier::Maintain, AccessTier::Admin] {
            assert_eq!(lacks(Ok(tier)), None);
        }
        assert_eq!(
            lacks(Ok(AccessTier::Read)).as_deref(),
            Some("the author `user1` (id 1) has read access only to o/r")
        );
        assert!(lacks(Ok(AccessTier::None)).is_some());
        let failed = lacks(Err(Failure::new(FailureKind::Other, "a 502"))).expect("unread");
        assert!(
            failed.contains("could not be read") && failed.contains("a 502"),
            "{failed}"
        );
    }
}
