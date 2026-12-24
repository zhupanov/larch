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

    /// Whether `by`'s newest call for `reviewer`'s part answered; `None` when
    /// no call of it is recorded.
    #[must_use]
    pub fn answered(&self, reviewer: &str, by: &str) -> Option<bool> {
        self.of(reviewer, by)
            .max_by_key(|call| (call.start, call.attempt))
            .map(Call::answered)
    }

    /// Whether calls of `reviewer` for its own part are recorded and none of
    /// them answered.
    #[must_use]
    pub fn all_failed(&self, reviewer: &str) -> bool {
        let mut calls = self.of(reviewer, reviewer).peekable();
        calls.peek().is_some() && !calls.any(Call::answered)
    }

    /// Whether `by` failed `reviewer`'s part after its retry.
    #[must_use]
    pub fn failed(&self, reviewer: &str, by: &str) -> bool {
        self.answered(reviewer, by) == Some(false)
            && self
                .of(reviewer, by)
                .any(|call| call.attempt == "2" && call.status == "failed")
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
