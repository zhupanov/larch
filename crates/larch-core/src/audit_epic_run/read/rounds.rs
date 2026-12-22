//! Which of a step's round files `rounds` copies.

use crate::implement_epic::{
    forge::Comment,
    rounds::{IdComment, MarkedComment, parse_comment, restore, select_by},
};
use std::collections::BTreeMap;

/// The protocol a step ran under: 2 when a protocol-2 session logged it, else
/// 1 when a version-58 session did, else the state block's.
///
/// `sessions` and `timeline` are `sessions.tsv` and `timeline.tsv`.
#[must_use]
pub fn step_protocol(step: &str, sessions: &str, timeline: &str, state: u8) -> u8 {
    let cells = |line: &'_ str| -> (String, String) {
        let mut cells = line.split('\t');
        let mut next = || cells.next().unwrap_or("").to_owned();
        (next(), next())
    };
    let protocols: BTreeMap<String, String> = sessions.lines().skip(1).map(cells).collect();
    timeline
        .lines()
        .skip(1)
        .map(cells)
        .filter(|(_, label)| label == step)
        .filter_map(|(session, _)| protocols.get(&session)?.parse().ok())
        .max()
        .unwrap_or(state)
}

/// One round file, and the comment it was chosen from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoundFile {
    pub name: String,
    pub comment: String,
    pub content: String,
}

/// What [`choose`] chose.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Chosen {
    /// By name.
    pub files: Vec<RoundFile>,
    /// Why each of the step's other marked comments was passed over.
    pub ignored: Vec<String>,
}

/// Choose the round files of a step from the comments of its PRs, the first
/// PR's first.
///
/// A protocol-1 step takes the latest of each name by an account with write
/// access; a protocol-2 step takes, by `/implement-epic`'s own rule for each
/// file, only what one of the run's `accounts` posted.
#[must_use]
pub fn choose(step: &str, protocol: u8, comments: Vec<Comment>, accounts: &[&str]) -> Chosen {
    if protocol != 2 {
        return choose_latest(step, comments);
    }
    let comments: Vec<IdComment> = comments.into_iter().map(IdComment::from).collect();
    let selection = select_by(step, &comments, accounts);
    let prefix = format!("<!-- implement-epic:{step}:");
    let malformed = comments
        .iter()
        .filter(|comment| {
            comment.body.starts_with(&prefix) && parse_comment(step, &comment.body).is_none()
        })
        .map(|comment| format!("malformed round-file comment by {}", comment.author));
    Chosen {
        ignored: selection
            .skipped
            .iter()
            .map(|why| why.strip_prefix("skipped ").unwrap_or(why).to_owned())
            .chain(malformed)
            .collect(),
        files: round_files(selection.files, &selection.chosen),
    }
}

/// Protocol 1's choice. [`restore`] says nothing of a comment that a later
/// one of its name replaced, so those are listed here.
fn choose_latest(step: &str, comments: Vec<Comment>) -> Chosen {
    let trusted: Vec<(String, String)> = comments
        .iter()
        .filter(|comment| comment.trusted)
        .filter_map(|comment| {
            parse_comment(step, &comment.body).map(|(file, _)| (file, comment.id.clone()))
        })
        .collect();
    let latest: BTreeMap<String, String> = trusted.iter().cloned().collect();
    let marked: Vec<MarkedComment> = comments.into_iter().map(MarkedComment::from).collect();
    let restored = restore(step, &marked, &[]);
    Chosen {
        ignored: restored
            .ignored
            .into_iter()
            .chain(
                trusted
                    .iter()
                    .filter(|(file, id)| latest.get(file) != Some(id))
                    .map(|(file, id)| {
                        format!("{file} comment {id}: a later comment of the name counts")
                    }),
            )
            .collect(),
        files: round_files(restored.files, &latest),
    }
}

fn round_files(
    files: BTreeMap<String, String>,
    comments: &BTreeMap<String, String>,
) -> Vec<RoundFile> {
    files
        .into_iter()
        .map(|(name, content)| RoundFile {
            comment: comments.get(&name).cloned().unwrap_or_default(),
            name,
            content,
        })
        .collect()
}
