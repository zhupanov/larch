//! The vote on an audit's list: the list the session merges from the proposal
//! and the reviews, and the thread the voters read in each round (#9238), their
//! ballots and the tally (#9239).
//!
//! * [`list`]: `list.md`'s grammar and its check.
//! * [`thread`]: `thread-<k>.md`, made from the list and the earlier rounds.
//! * [`ballot`]: the form of a voter's ballots and its check.
//! * [`tally`]: a round's count, `tally-<k>.md`, and the amendments it adds.
//! * [`voted`]: `voted.md`, what every round so far decided.

pub mod ballot;
pub mod list;
pub mod tally;
pub mod thread;
pub mod voted;

use super::{decisions::above_zero, settings};
use crate::implement_epic::panel_pins::Cli;

/// The merged list, which the session writes and the tally adds forms to.
pub const LIST_FILE: &str = "list.md";
/// What the vote decided.
pub const VOTED_FILE: &str = "voted.md";
/// The voter that is the audit's own session.
pub const SESSION: &str = "session";

/// The setting of the most rounds a vote takes, after the settings' prefix.
pub const ROUNDS_SETTING: &str = "VOTE_ROUNDS";
const DEFAULT_ROUNDS: usize = 3;

/// The most rounds a vote takes.
///
/// # Errors
/// Names the setting when it is no whole number above 0.
pub fn round_cap(lookup: impl Fn(&str) -> Option<String>) -> Result<usize, String> {
    settings::read(
        lookup,
        ROUNDS_SETTING,
        DEFAULT_ROUNDS,
        "a whole number above 0",
        above_zero,
    )
}

/// `voted.md` when there was nothing to vote on.
pub const NOTHING_VOTED: &str =
    "# The voted list\n\nNone: the proposal proposes no change, and no review found anything.\n";

/// Every voter, in the order they are shown everywhere.
pub fn voters() -> impl Iterator<Item = &'static str> {
    Cli::ALL.into_iter().map(Cli::as_str).chain([SESSION])
}

/// The number and text of a heading `<mark><n>. <text>`, its text not empty.
fn numbered<'a>(line: &'a str, mark: &str) -> Option<(u32, &'a str)> {
    let (number, text) = line.strip_prefix(mark)?.split_once(". ")?;
    let text = text.trim();
    let digits = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
    (digits && !text.is_empty())
        .then(|| number.parse().ok())
        .flatten()
        .map(|number| (number, text))
}
