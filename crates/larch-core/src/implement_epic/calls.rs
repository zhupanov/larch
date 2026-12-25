//! What a round's recorded reviewer calls show (#9765): who answered, and who
//! failed its retry.
//!
//! A call is recorded twice, as a row of the step's usage table and as the
//! round's `inputs-<n>-<reviewer>-<cli>-<attempt>-<digest>.md`. Either may be
//! missing, so both are read as one list, a reviewer's newest attempt last.

use super::checks::Files;
use super::cost::cli::{LOST, UsageRow};
use super::inputs;
use super::panel_pins::Role;
use std::collections::BTreeSet;

/// One ended call of a round.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Call<'a> {
    /// Its round's role; none when the round's record is not the call's own.
    pub role: Option<Role>,
    /// Whose part of the round it filled.
    pub reviewer: &'a str,
    /// Who ran it: another than `reviewer` for a substitute.
    pub by: &'a str,
    pub attempt: &'a str,
    pub start: &'a str,
    /// None when its record, of an earlier larch, names no end.
    pub end: Option<&'a str>,
    pub status: &'a str,
    /// Whether it found its answer in place and ran no CLI, as its record says
    /// (#9840). A `kept` one whose CLI ran may start and end in one second too.
    pub ran_none: bool,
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

    /// These and the review calls of round `round` in the usage table, but
    /// none that was lost: its row is a charge and says nothing of the review.
    #[must_use]
    pub fn with_reviews(mut self, rows: &'a [UsageRow], round: u32) -> Self {
        let named = round.to_string();
        let ran =
            |row: &&UsageRow| row.role == Role::Review && row.round == named && row.status != LOST;
        self.0.extend(rows.iter().filter(ran).map(|row| Call {
            role: Some(row.role),
            reviewer: row.reviewer.as_str(),
            by: row.reviewer.as_str(),
            attempt: &row.attempt,
            start: &row.start,
            end: Some(&row.end),
            status: &row.status,
            // A row is of a call that ran its CLI.
            ran_none: false,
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

    /// Times are whole seconds, and a call that ran no CLI is recorded only
    /// after the calls it read: of one second, it is the newest.
    fn newest(&self, reviewer: &str, by: &str) -> Option<&Call<'a>> {
        self.of(reviewer, by)
            .max_by_key(|call| (call.start, call.ran_none, call.attempt))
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

    /// Whether `by` answered `reviewer`'s part, and its newest call for it
    /// failed or stopped, which drops that answer. A `late` one is of a round
    /// that is over: its answer stays dropped.
    #[must_use]
    pub fn dropped(&self, reviewer: &str, by: &str) -> bool {
        self.newest(reviewer, by)
            .is_some_and(|call| matches!(call.status, "failed" | "stopped"))
            && self.of(reviewer, by).any(Call::answered)
    }

    /// When `by`'s newest call for `reviewer`'s part started.
    #[must_use]
    pub fn started(&self, reviewer: &str, by: &str) -> Option<&'a str> {
        self.newest(reviewer, by).map(|call| call.start)
    }

    /// When `by`'s newest call that answered `reviewer`'s part and ran its CLI
    /// started. One that ran none kept an earlier answer, and says nothing of
    /// when that one was asked for.
    #[must_use]
    pub fn answer_started(&self, reviewer: &str, by: &str) -> Option<&'a str> {
        self.of(reviewer, by)
            .filter(|call| call.answered() && !call.ran_none)
            .map(|call| call.start)
            .max()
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
            .map(|call| call.end.unwrap_or(call.start))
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

#[cfg(test)]
mod tests {
    use super::super::{cost::prices::Billing, panel_pins::Cli};
    use super::*;
    use crate::reviewer_panel::PanelUsage;

    const AT: &str = "2026-01-01T00:00:05Z";
    const LATER: &str = "2026-01-01T00:00:06Z";

    /// Codex's ended calls of round 1 for its own part, each its attempt, its
    /// start, its end and its result.
    fn ended(calls: &[(u8, &str, &str, &str)]) -> Files {
        calls
            .iter()
            .map(|(attempt, start, end, result)| {
                inputs::ended_call(
                    "record",
                    (1, "codex"),
                    ("codex", *attempt),
                    (start, end),
                    result,
                )
            })
            .collect()
    }

    fn row(attempt: &str, status: &str) -> UsageRow {
        UsageRow {
            step: "s1".to_owned(),
            role: Role::Review,
            round: "1".to_owned(),
            reviewer: Cli::Codex,
            attempt: attempt.to_owned(),
            model: "m".to_owned(),
            usage: PanelUsage::default(),
            whole: true,
            start: AT.to_owned(),
            end: LATER.to_owned(),
            status: status.to_owned(),
            billing: Billing::Metered,
        }
    }

    /// #9840: a kept call that ran no CLI is newer than a failure of the same
    /// second, of the same attempt or a later one, wherever each is recorded.
    #[test]
    fn a_kept_call_is_after_a_failure_of_the_same_second() {
        for failed in [1, 2] {
            let calls = [(1, AT, LATER, "ok"), (failed, AT, LATER, "failed")];
            let rows = [row("1", "ok"), row(&failed.to_string(), "failed")];
            let of_rows = ended(&calls[..1]);
            let of_files = ended(&calls);
            for before in [
                Calls::ended(&of_rows, 1).with_reviews(&rows, 1),
                Calls::ended(&of_files, 1).with_reviews(&rows, 1),
            ] {
                assert!(!before.stands("codex"), "attempt {failed}");
                assert!(before.dropped("codex", "codex"), "attempt {failed}");
            }
            let kept = inputs::kept_call("record", (1, "codex"), ("codex", 1), AT);
            let (mut of_rows, mut of_files) = (of_rows, of_files);
            for files in [&mut of_rows, &mut of_files] {
                files.insert(kept.0.clone(), kept.1.clone());
            }
            for after in [
                Calls::ended(&of_rows, 1).with_reviews(&rows, 1),
                Calls::ended(&of_files, 1),
                Calls::ended(&of_files, 1).with_reviews(&rows, 1),
            ] {
                assert!(after.stands("codex"), "attempt {failed}");
                assert!(!after.dropped("codex", "codex"), "attempt {failed}");
            }
        }
    }

    /// #9840: a kept call whose CLI ran and ended within its second is no
    /// newer than a later attempt that started in that second and failed.
    #[test]
    fn a_kept_call_that_ran_its_cli_is_before_a_failed_retry_of_the_same_second() {
        let files = ended(&[(1, AT, AT, "kept"), (2, AT, LATER, "failed")]);
        let mut kept = row("1", "kept");
        kept.end = AT.to_owned();
        let rows = [kept, row("2", "failed")];
        let none = Files::new();
        for calls in [
            Calls::ended(&files, 1),
            Calls::ended(&none, 1).with_reviews(&rows, 1),
            Calls::ended(&files, 1).with_reviews(&rows, 1),
        ] {
            assert!(!calls.stands("codex"));
            assert!(calls.dropped("codex", "codex"));
            assert_eq!(calls.answer_started("codex", "codex"), Some(AT));
        }
        // The call after them, which runs none, brings the answer back.
        let mut files = files;
        files.extend([inputs::kept_call("record", (1, "codex"), ("codex", 2), AT)]);
        assert!(
            Calls::ended(&files, 1)
                .with_reviews(&rows, 1)
                .stands("codex")
        );
    }

    /// #9840: only a newest call that failed or stopped drops an answer a kept
    /// call brings back.
    #[test]
    fn a_failed_or_stopped_call_drops_an_answer_and_a_late_one_does_not() {
        for (status, drops) in [("failed", true), ("stopped", true), ("late", false)] {
            let files = ended(&[(1, AT, LATER, "ok"), (2, LATER, LATER, status)]);
            let calls = Calls::ended(&files, 1);
            assert_eq!(calls.dropped("codex", "codex"), drops, "{status}");
            assert!(!calls.stands("codex"), "{status}");
            let alone = ended(&[(2, LATER, LATER, status)]);
            assert!(!Calls::ended(&alone, 1).dropped("codex", "codex"));
        }
    }
}
