//! Which of a step's round files `rounds` copies.

use crate::implement_epic::{
    forge::Comment,
    rounds::{IdComment, MarkedComment, Restore, parse_comment, restore, select_by},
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

/// Choose the round files of a step from the comments of its PRs, the first
/// PR's first.
///
/// A protocol-1 step takes the latest of each name by an account with write
/// access; a protocol-2 step takes, by `/implement-epic`'s own rule for each
/// file, only what one of the run's `accounts` posted. A file in `present`
/// is never chosen.
#[must_use]
pub fn choose(
    step: &str,
    protocol: u8,
    comments: Vec<Comment>,
    accounts: &[&str],
    present: &[String],
) -> Restore {
    if protocol != 2 {
        let marked: Vec<MarkedComment> = comments.into_iter().map(MarkedComment::from).collect();
        return restore(step, &marked, present);
    }
    let comments: Vec<IdComment> = comments.into_iter().map(IdComment::from).collect();
    let mut selection = select_by(step, &comments, accounts);
    selection.files.retain(|file, _| !present.contains(file));
    let prefix = format!("<!-- implement-epic:{step}:");
    let malformed = comments
        .iter()
        .filter(|comment| {
            comment.body.starts_with(&prefix) && parse_comment(step, &comment.body).is_none()
        })
        .map(|comment| format!("malformed round-file comment by {}", comment.author));
    Restore {
        files: selection.files,
        ignored: selection
            .skipped
            .into_iter()
            .map(|why| why.strip_prefix("skipped ").unwrap_or(&why).to_owned())
            .chain(malformed)
            .collect(),
    }
}
