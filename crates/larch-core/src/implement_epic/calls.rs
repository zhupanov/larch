//! What a round's recorded reviewer calls show (#9765): who answered, and who
//! failed its retry.
//!
//! A call is recorded twice, as a row of the step's usage table and as the
//! round's `inputs-<n>-<reviewer>-<cli>-<attempt>-<digest>.md`. Either may be
//! missing, so both are read as one list, a reviewer's newest attempt last.

use super::checks::Files;
use super::cost::cli::UsageRow;
use super::inputs;
use super::panel_pins::Role;
use std::collections::BTreeSet;

/// One ended call of a round.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Call<'a> {
    /// Whose part of the round it filled.
    pub reviewer: &'a str,
    /// Who ran it: another than `reviewer` for a substitute.
    pub by: &'a str,
    pub attempt: &'a str,
    pub start: &'a str,
    pub end: &'a str,
    pub status: &'a str,
}

impl Call<'_> {
    fn answered(&self) -> bool {
        matches!(self.status, "ok" | "kept")
    }
}

/// The ended calls of one round.
#[derive(Clone, Debug, Default)]
pub struct Calls<'a>(Vec<Call<'a>>);

impl<'a> Calls<'a> {
    /// Round `round`'s ended-call files.
    #[must_use]
    pub fn ended(files: &'a Files, round: u32) -> Self {
        Self(inputs::ended(files, round).collect())
    }

    /// These and the review calls of round `round` in the usage table.
    #[must_use]
    pub fn with_reviews(mut self, rows: &'a [UsageRow], round: u32) -> Self {
        let named = round.to_string();
        let ran = |row: &&UsageRow| row.role == Role::Review && row.round == named;
        self.0.extend(rows.iter().filter(ran).map(|row| Call {
            reviewer: row.reviewer.as_str(),
            by: row.reviewer.as_str(),
            attempt: &row.attempt,
            start: &row.start,
            end: &row.end,
            status: &row.status,
        }));
        self
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn of(&self, reviewer: &str, by: &str) -> impl Iterator<Item = &Call<'a>> {
        self.0
            .iter()
            .filter(move |call| call.reviewer == reviewer && call.by == by)
    }

    fn newest(&self, reviewer: &str, by: &str) -> Option<&Call<'a>> {
        self.of(reviewer, by)
            .max_by_key(|call| (call.start, call.attempt))
    }

    /// Whether `by`'s newest call for `reviewer`'s part answered; `None` when
    /// no call of it is recorded.
    #[must_use]
    pub fn answered(&self, reviewer: &str, by: &str) -> Option<bool> {
        self.newest(reviewer, by).map(Call::answered)
    }

    /// Whether a file of `reviewer`'s review is still its answer: no newer call
    /// of it failed. One with no recorded call is.
    #[must_use]
    pub fn stands(&self, reviewer: &str) -> bool {
        self.answered(reviewer, reviewer) != Some(false)
    }

    /// Whether `by` answered `reviewer`'s part, and a newer call of it that
    /// did not answer drops that answer.
    #[must_use]
    pub fn dropped(&self, reviewer: &str, by: &str) -> bool {
        self.answered(reviewer, by) == Some(false) && self.of(reviewer, by).any(Call::answered)
    }

    /// When `by`'s newest call for `reviewer`'s part started.
    #[must_use]
    pub fn started(&self, reviewer: &str, by: &str) -> Option<&'a str> {
        self.newest(reviewer, by).map(|call| call.start)
    }

    /// When `by` had failed `reviewer`'s part after its retry; `None` when it
    /// did not.
    #[must_use]
    pub fn failed(&self, reviewer: &str, by: &str) -> Option<&'a str> {
        let retried = self
            .of(reviewer, by)
            .any(|call| call.attempt == "2" && call.status == "failed");
        self.newest(reviewer, by)
            .filter(|call| retried && !call.answered())
            .map(|call| call.end)
    }

    /// The reviewers whose own newest call answered.
    #[must_use]
    pub fn answering(&self) -> BTreeSet<&'a str> {
        self.0
            .iter()
            .map(|call| call.reviewer)
            .filter(|reviewer| self.answered(reviewer, reviewer) == Some(true))
            .collect()
    }
}
