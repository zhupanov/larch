//! `voted.md`: every item of the vote, by what the rounds so far made of it.
//!
//! A decided item is frozen: it is shown as the thread of the round that
//! decided it has it, whatever the list says since. Any other is shown as the
//! list has it, the last round's amendments among its forms.

use super::{
    list::{Item, List},
    tally::Outcome,
};
use std::{collections::BTreeMap, fmt::Write as _};

/// What follows the voter line when the panel had no source to read.
const SHIPPED_LINE: &str = "The panel read the shipped skill text: the Rust was not read.";

/// One counted round.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Round {
    pub thread: List,
    pub outcomes: BTreeMap<u32, Outcome>,
}

/// The vote so far.
pub struct Voted<'a> {
    /// Every counted round, from the first.
    pub rounds: &'a [Round],
    pub list: &'a List,
    /// The most rounds the vote takes.
    pub cap: usize,
    /// Whether the panel read the shipped skill text, not the source.
    pub shipped: bool,
}

impl Voted<'_> {
    /// Each item of the first round with its outcome, the number of the round
    /// that gave it, and the item as that round's thread has it.
    fn items(&self) -> Vec<(&Item, &Outcome, usize)> {
        let items = self
            .rounds
            .iter()
            .take(1)
            .flat_map(|round| &round.thread.items);
        items
            .filter_map(|item| {
                let mut met = self.rounds.iter().zip(1..).filter_map(|(round, number)| {
                    let outcome = round.outcomes.get(&item.number)?;
                    Some((round.thread.item(item.number)?, outcome, number))
                });
                let first = met.next()?;
                Some(met.fold(
                    first,
                    |last, next| if last.1.is_decided() { last } else { next },
                ))
            })
            .collect()
    }

    /// How many items are included, discarded, and neither.
    #[must_use]
    pub fn counts(&self) -> [usize; 3] {
        let mut counts = [0; 3];
        for (_, outcome, _) in self.items() {
            counts[match outcome {
                Outcome::Included(_) => 0,
                Outcome::Discarded => 1,
                Outcome::Open | Outcome::Undecided => 2,
            }] += 1;
        }
        counts
    }

    /// The whole of `voted.md`.
    ///
    /// # Errors
    /// Refuses a list whose items are not the first round's.
    pub fn render(&self) -> Result<String, String> {
        let numbers = |list: &List| {
            list.items
                .iter()
                .map(|item| item.number)
                .collect::<Vec<_>>()
        };
        if self
            .rounds
            .first()
            .is_none_or(|first| numbers(&first.thread) != numbers(self.list))
        {
            return Err("list.md's items are not the ones thread-1.md has".to_owned());
        }
        let mut text = format!(
            "# The voted list\n\nVoted by codex, cursor, opus, fable and the audit's session, through round {} of {} at most: included at every voter but one for a form (3 at least), discarded at 2 against.\n",
            self.rounds.len(),
            self.cap
        );
        if self.shipped {
            let _ = writeln!(text, "{SHIPPED_LINE}");
        }
        let items = self.items();
        for (heading, belongs) in [
            (
                "## Included",
                (|outcome| matches!(outcome, Outcome::Included(_))) as fn(&Outcome) -> bool,
            ),
            ("## Discarded", |outcome| *outcome == Outcome::Discarded),
            ("## Undecided: for the person", |outcome| {
                *outcome == Outcome::Undecided
            }),
            ("## Still open", |outcome| *outcome == Outcome::Open),
        ] {
            let shown: Vec<String> = items
                .iter()
                .filter(|(_, outcome, _)| belongs(outcome))
                .map(|(item, outcome, round)| self.item(item, outcome, *round))
                .collect();
            if !shown.is_empty() {
                let _ = write!(text, "\n{heading}\n{}", shown.join("\n"));
            }
        }
        Ok(text)
    }

    /// One item: its outcome, where it came from, and its forms.
    fn item(&self, voted: &Item, outcome: &Outcome, round: usize) -> String {
        let listed = self.list.item(voted.number).unwrap_or(voted);
        let item = if outcome.is_decided() { voted } else { listed };
        let mut lines = vec![
            format!("### {}. {}", item.number, item.text),
            format!("{outcome} (round {round})"),
        ];
        // A thread holds no `from:` line.
        lines.extend(listed.from_lines());
        let form = match outcome {
            Outcome::Included(form) => item.form(form),
            _ => None,
        };
        lines.extend(
            item.thread_lines()
                .into_iter()
                .skip(1)
                .filter(|line| form.is_none_or(|form| line == form || !line.starts_with("form "))),
        );
        lines.join("\n") + "\n"
    }
}
