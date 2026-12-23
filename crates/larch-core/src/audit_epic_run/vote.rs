//! The vote on an audit's list (#9238): the list the session merges from the
//! proposal and the reviews, and the thread the voters read in each round.
//!
//! * [`list`]: `list.md`'s grammar and its check.
//! * [`thread`]: `thread-<k>.md`, made from the list and the earlier rounds.

pub mod list;
pub mod thread;

use crate::implement_epic::panel_pins::Cli;

/// The merged list, which the session writes and the tally adds forms to.
pub const LIST_FILE: &str = "list.md";
/// What the vote decided.
pub const VOTED_FILE: &str = "voted.md";
/// The voter that is the audit's own session.
pub const SESSION: &str = "session";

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
