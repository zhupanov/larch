//! One round's count.
//!
//! The model never counts. An item is included when every
//! voter but one is for one form, and at least three are; it is discarded at
//! two against; and it is voted again otherwise, until the last round.

use super::{
    ballot::Choice,
    list::{Amendment, List},
    numbered,
};
use std::{
    collections::BTreeMap,
    fmt::{self, Write as _},
};

/// The fewest voters a round is counted with, and the fewest for a form that
/// include it.
pub const QUORUM: usize = 3;
/// How many ballots against discard an item.
const DISCARD: usize = 2;

/// What a round made of an item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// Included in the form of this letter.
    Included(String),
    Discarded,
    /// To be voted again.
    Open,
    /// Open after the last round: for the person.
    Undecided,
}

impl fmt::Display for Outcome {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Included(form) => write!(formatter, "included form {form}"),
            Self::Discarded => formatter.write_str("discarded"),
            Self::Open => formatter.write_str("open"),
            Self::Undecided => formatter.write_str("undecided"),
        }
    }
}

impl Outcome {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "discarded" => Self::Discarded,
            "open" => Self::Open,
            "undecided" => Self::Undecided,
            _ => Self::Included(text.strip_prefix("included form ")?.to_owned()),
        })
    }

    /// Whether no later round votes on the item.
    #[must_use]
    pub const fn is_decided(&self) -> bool {
        matches!(self, Self::Included(_) | Self::Discarded)
    }
}

/// The number and outcome of each item of a written tally, in its order.
#[must_use]
pub fn outcomes(tally: &str) -> Vec<(u32, Outcome)> {
    tally
        .lines()
        .filter_map(|line| numbered(line, "## "))
        .filter_map(|(number, text)| Some((number, Outcome::parse(text.split_once(": ")?.0)?)))
        .collect()
}

/// One item's count.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Counted {
    number: u32,
    text: String,
    outcome: Outcome,
    /// The ballots for each form, in the order first voted for.
    forms: Vec<(String, usize)>,
    against: usize,
    /// The texts of its amend ballots, each with the voters who gave it.
    amendments: Vec<Amendment>,
}

/// A round's count.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tally {
    round: usize,
    voters: Vec<&'static str>,
    items: Vec<Counted>,
}

/// How many ballots for one form include an item, with `voters` voting.
fn need(voters: usize) -> usize {
    voters.saturating_sub(1).max(QUORUM)
}

impl Tally {
    /// Count the ballots of `votes`, the voters in their order, on every item
    /// of the round's `thread`. In the `last` round no item stays open.
    #[must_use]
    pub fn count(
        round: usize,
        last: bool,
        thread: &List,
        votes: &[(&'static str, Vec<(u32, Choice)>)],
    ) -> Self {
        let need = need(votes.len());
        let items = thread
            .items
            .iter()
            .map(|item| {
                let mut counted = Counted {
                    number: item.number,
                    text: item.text.clone(),
                    outcome: if last {
                        Outcome::Undecided
                    } else {
                        Outcome::Open
                    },
                    forms: Vec::new(),
                    against: 0,
                    amendments: Vec::new(),
                };
                for (voter, ballots) in votes {
                    for (_, choice) in ballots.iter().filter(|(number, _)| *number == item.number) {
                        counted.add(voter, choice);
                    }
                }
                if let Some((form, _)) = counted.forms.iter().find(|(_, count)| *count >= need) {
                    counted.outcome = Outcome::Included(form.clone());
                } else if counted.against >= DISCARD {
                    counted.outcome = Outcome::Discarded;
                }
                counted
            })
            .collect();
        Self {
            round,
            voters: votes.iter().map(|(voter, _)| *voter).collect(),
            items,
        }
    }

    /// `tally-<k>.md`.
    #[must_use]
    pub fn render(&self) -> String {
        let mut text = format!(
            "# Round {} of the vote: {} voters ({}), {} for one form to include, {DISCARD} against to discard\n",
            self.round,
            self.voters.len(),
            self.voters.join(", "),
            need(self.voters.len())
        );
        for item in &self.items {
            let forms: Vec<String> = item
                .forms
                .iter()
                .map(|(form, count)| format!("{form} {count}"))
                .collect();
            let forms = if forms.is_empty() {
                "none".to_owned()
            } else {
                forms.join(", ")
            };
            let amend: usize = item.amendments.iter().map(|new| new.voters.len()).sum();
            let _ = write!(
                text,
                "\n## {}. {}: {}\nfor: {forms}   against: {}   amend: {amend}\n",
                item.number, item.outcome, item.text, item.against
            );
        }
        text
    }

    /// A line for each item, `<m> <outcome>`.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.items
            .iter()
            .map(|item| format!("{} {}", item.number, item.outcome))
            .collect()
    }

    /// Each item's outcome, by its number.
    #[must_use]
    pub fn outcomes(&self) -> BTreeMap<u32, Outcome> {
        self.items
            .iter()
            .map(|item| (item.number, item.outcome.clone()))
            .collect()
    }

    /// Whether an item is to be voted again.
    #[must_use]
    pub fn leaves_open(&self) -> bool {
        self.items.iter().any(|item| item.outcome == Outcome::Open)
    }

    /// The amendments of each item the round didn't decide.
    #[must_use]
    pub fn amendments(&self) -> BTreeMap<u32, Vec<Amendment>> {
        self.items
            .iter()
            .filter(|item| !item.outcome.is_decided() && !item.amendments.is_empty())
            .map(|item| (item.number, item.amendments.clone()))
            .collect()
    }
}

impl Counted {
    fn add(&mut self, voter: &'static str, choice: &Choice) {
        match choice {
            Choice::Against => self.against += 1,
            Choice::For(form) => match self.forms.iter_mut().find(|(voted, _)| voted == form) {
                Some((_, count)) => *count += 1,
                None => self.forms.push((form.clone(), 1)),
            },
            Choice::Amend(text) => match self.amendments.iter_mut().find(|new| new.text == *text) {
                Some(new) => new.voters.push(voter),
                None => self.amendments.push(Amendment {
                    voters: vec![voter],
                    text: text.clone(),
                }),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Choice, List, Outcome, Tally, outcomes};

    const VOTERS: [&str; 5] = ["codex", "cursor", "opus", "fable", "session"];

    /// The outcome of one item with these ballots, `x` against, `!` an amend,
    /// a letter for a form.
    fn outcome(ballots: &str, last: bool) -> Outcome {
        let votes: Vec<_> = VOTERS
            .into_iter()
            .zip(ballots.chars())
            .map(|(voter, ballot)| {
                let choice = match ballot {
                    'x' => Choice::Against,
                    '!' => Choice::Amend("other".to_owned()),
                    form => Choice::For(form.to_string()),
                };
                (voter, vec![(1, choice)])
            })
            .collect();
        let tally = Tally::count(1, last, &List::parse("## 1. An item: big\n"), &votes);
        let outcome = tally.outcomes()[&1].clone();
        assert_eq!(outcomes(&tally.render()), [(1, outcome.clone())]);
        outcome
    }

    #[test]
    fn every_voter_but_one_includes_never_below_three_and_two_against_discard() {
        let included = Outcome::Included("a".to_owned());
        for (ballots, want) in [
            ("aaaaa", &included),
            ("aaaax", &included),
            ("aaaa!", &included),
            ("aaabb", &Outcome::Open),
            ("aaaxx", &Outcome::Discarded),
            ("aaa!x", &Outcome::Open),
            ("aaax", &included),
            ("aabb", &Outcome::Open),
            ("aaxx", &Outcome::Discarded),
            ("aaa", &included),
            ("aax", &Outcome::Open),
            ("axx", &Outcome::Discarded),
        ] {
            assert_eq!(outcome(ballots, false), *want, "{ballots}");
        }
        assert_eq!(outcome("aaabb", true), Outcome::Undecided);
        assert_eq!(outcome("aaaxx", true), Outcome::Discarded);
    }
}
