//! `thread-<k>.md`: what every voter of round `k` reads.
//!
//! Round 1 shows every item of the list. A later round shows the items the
//! tally before it left open, each with the ballots of every earlier round.

use super::{list::Item, numbered};
use std::{collections::BTreeSet, fmt::Write as _};

/// A round's thread.
#[must_use]
pub fn thread_file(round: usize) -> String {
    format!("thread-{round}.md")
}

/// A round's tally.
#[must_use]
pub fn tally_file(round: usize) -> String {
    format!("tally-{round}.md")
}

/// One voter's ballots in a round.
#[must_use]
pub fn vote_file(round: usize, voter: &str) -> String {
    format!("vote-{round}-{voter}.md")
}

/// Whether `name` is some voter's file of `round`.
#[must_use]
pub fn is_vote_of(name: &str, round: usize) -> bool {
    name.strip_prefix(&format!("vote-{round}-"))
        .and_then(|rest| rest.strip_suffix(".md"))
        .is_some()
}

/// The items a tally marks `## <m>. open: <item>`.
#[must_use]
pub fn open_items(tally: &str) -> BTreeSet<u32> {
    tally
        .lines()
        .filter_map(|line| numbered(line, "## "))
        .filter(|(_, outcome)| outcome.starts_with("open: "))
        .map(|(number, _)| number)
        .collect()
}

/// How many items a thread holds.
#[must_use]
pub fn item_count(thread: &str) -> usize {
    thread
        .lines()
        .filter(|line| numbered(line, "## ").is_some())
        .count()
}

/// The vote files of one earlier round.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Votes {
    pub round: usize,
    /// Each voter with a file, in the voters' order, and the file's text.
    pub files: Vec<(&'static str, String)>,
}

/// Why a voter is out: its file's only line that isn't blank is `none: <why>`.
pub(super) fn out(vote: &str) -> Option<&str> {
    let mut lines = vote.lines().map(str::trim).filter(|line| !line.is_empty());
    let why = lines.next()?.strip_prefix("none:")?.trim();
    lines.next().is_none().then_some(why)
}

/// The lines a thread shows of `voter`'s ballot for `item`, if it has one.
fn ballot(voter: &str, vote: &str, item: u32) -> Vec<String> {
    if let Some(why) = out(vote) {
        return vec![format!("- {voter}: {why} (no vote)")];
    }
    let mut lines = vote.lines().map(str::trim_end);
    let Some(heading) = lines.find_map(|line| {
        numbered(line, "## ").and_then(|(number, text)| (number == item).then_some(text))
    }) else {
        return Vec::new();
    };
    let mut shown = vec![format!("- {voter}: {heading}")];
    if heading.starts_with("amend:") {
        shown.extend(
            lines
                .take_while(|line| !line.starts_with("## "))
                .find(|line| {
                    line.strip_prefix("fix:")
                        .is_some_and(|fix| !fix.trim().is_empty())
                })
                .map(|fix| format!("  {fix}")),
        );
    }
    shown
}

/// The thread of `round` over `items`, with the votes of the rounds before it.
#[must_use]
pub fn render(round: usize, items: &[&Item], earlier: &[Votes]) -> String {
    let mut text = format!("# Round {round} of the vote\n");
    for item in items {
        let mut lines = item.thread_lines();
        for votes in earlier {
            lines.push(format!("ballots in round {}:", votes.round));
            lines.extend(
                votes
                    .files
                    .iter()
                    .flat_map(|(voter, vote)| ballot(voter, vote, item.number)),
            );
        }
        let _ = write!(text, "\n{}\n", lines.join("\n"));
    }
    text
}
