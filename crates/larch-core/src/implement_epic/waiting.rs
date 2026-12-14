//! The waiting list and questions (section 21).
//!
//! A question is a row, never a dialog: the run goes on with everything the
//! question does not hold. Adding a ref already listed keeps the existing
//! row, and a question takes the next `q<n>`: one more than any the run
//! directory gave or the list holds.

use super::table::{WaitingKind, WaitingRow, one_line};

/// A timeline line to append to one step's `log.md` (`-` is the run's own log).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LogLine {
    pub step: String,
    pub line: String,
}

/// One owner-log line: `- <UTC ISO-8601> <phase>: <text>`.
#[must_use]
pub fn log_line(now: &str, phase: &str, text: &str) -> String {
    format!("- {now} {phase}: {}", one_line(text))
}

/// The number of a `q<n>` ref.
#[must_use]
pub fn question_number(reference: &str) -> Option<u32> {
    reference.strip_prefix('q')?.parse().ok()
}

/// What adding a row did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Added {
    /// The row's ref (a question's new `q<n>`).
    pub reference: String,
    /// Whether a new row was added.
    pub added: bool,
    pub logs: Vec<LogLine>,
}

/// Add a row. For a question, `reference` is ignored and the next `q<n>` is
/// used; `given` is the largest question number the run directory gave.
///
/// # Errors
/// Refuses an empty ref for a non-question.
pub fn add(
    rows: &mut Vec<WaitingRow>,
    kind: WaitingKind,
    reference: &str,
    holds: &[String],
    why: &str,
    now: &str,
    given: u32,
) -> Result<Added, String> {
    let reference = if kind == WaitingKind::Question {
        let listed = rows
            .iter()
            .filter_map(|row| question_number(&row.reference))
            .max()
            .unwrap_or(0);
        format!("q{}", listed.max(given) + 1)
    } else {
        if reference.is_empty() || reference.contains(char::is_whitespace) {
            return Err("a waiting row needs a ref".to_owned());
        }
        reference.to_owned()
    };
    if rows.iter().any(|row| row.reference == reference) {
        return Ok(Added {
            reference,
            added: false,
            logs: Vec::new(),
        });
    }
    let why = one_line(why);
    let logs = add_logs(kind, &reference, holds, &why, now);
    rows.push(WaitingRow {
        kind,
        reference: reference.clone(),
        holds: holds.to_vec(),
        since: now.to_owned(),
        why,
    });
    Ok(Added {
        reference,
        added: true,
        logs,
    })
}

fn add_logs(
    kind: WaitingKind,
    reference: &str,
    holds: &[String],
    why: &str,
    now: &str,
) -> Vec<LogLine> {
    match kind {
        WaitingKind::Question => vec![LogLine {
            step: holds.first().cloned().unwrap_or_else(|| "-".to_owned()),
            line: log_line(now, "ask", &format!("{reference}: {why}")),
        }],
        WaitingKind::Decision | WaitingKind::Person => holds
            .iter()
            .map(|step| LogLine {
                step: step.clone(),
                line: log_line(now, "escalate", &format!("held for {reference}: {why}")),
            })
            .collect(),
        WaitingKind::Approval | WaitingKind::Author => Vec::new(),
    }
}

/// Settle a row: remove it, logging a question's `answer` where it was asked.
///
/// # Errors
/// Names a ref that is not listed.
pub fn settle(
    rows: &mut Vec<WaitingRow>,
    reference: &str,
    answer: &str,
    now: &str,
) -> Result<(WaitingRow, Vec<LogLine>), String> {
    let index = rows
        .iter()
        .position(|row| row.reference == reference)
        .ok_or_else(|| format!("`{reference}` is not on the waiting list"))?;
    let row = rows.remove(index);
    let logs = if row.kind == WaitingKind::Question {
        vec![LogLine {
            step: row.holds.first().cloned().unwrap_or_else(|| "-".to_owned()),
            line: log_line(now, "answer", &format!("{reference}: {answer}")),
        }]
    } else {
        Vec::new()
    };
    Ok((row, logs))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holds(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn questions_number_past_what_the_run_gave_and_the_list_holds() {
        let mut rows = Vec::new();
        let first = add(
            &mut rows,
            WaitingKind::Question,
            "",
            &holds(&["2"]),
            "which\nway",
            "t",
            0,
        )
        .expect("q");
        assert_eq!(first.reference, "q1");
        assert_eq!(first.logs[0].step, "2");
        assert_eq!(first.logs[0].line, "- t ask: q1: which way");
        let second = add(&mut rows, WaitingKind::Question, "", &[], "x", "t", 5).expect("q");
        assert_eq!(second.reference, "q6");
        assert_eq!(second.logs[0].step, "-");
        let third = add(&mut rows, WaitingKind::Question, "", &[], "y", "t", 0).expect("q");
        assert_eq!(third.reference, "q7");
    }

    #[test]
    fn a_listed_ref_keeps_its_row_and_holds_log_escalations() {
        let mut rows = Vec::new();
        let added = add(
            &mut rows,
            WaitingKind::Decision,
            "o/r#5",
            &holds(&["a", "b"]),
            "api",
            "t",
            0,
        )
        .expect("add");
        assert_eq!(added.logs.len(), 2);
        assert_eq!(added.logs[1].line, "- t escalate: held for o/r#5: api");
        let again = add(
            &mut rows,
            WaitingKind::Decision,
            "o/r#5",
            &[],
            "other",
            "u",
            0,
        )
        .expect("again");
        assert!(!again.added);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].since, "t");
        assert!(add(&mut rows, WaitingKind::Approval, "", &[], "x", "t", 0).is_err());
        let approval =
            add(&mut rows, WaitingKind::Approval, "o/r#9", &[], "x", "t", 0).expect("approval");
        assert_eq!(approval.logs.len(), 0);
    }

    #[test]
    fn settling_logs_a_question_answer() {
        let mut rows = Vec::new();
        add(
            &mut rows,
            WaitingKind::Question,
            "",
            &holds(&["3"]),
            "why",
            "t",
            0,
        )
        .expect("q");
        let (row, logs) = settle(&mut rows, "q1", "go ahead", "u").expect("settle");
        assert_eq!(row.reference, "q1");
        assert_eq!(logs[0].line, "- u answer: q1: go ahead");
        assert_eq!(rows.len(), 0);
        assert!(settle(&mut rows, "q1", "x", "u").is_err());
        add(&mut rows, WaitingKind::Person, "p9", &[], "sign", "t", 0).expect("person");
        assert_eq!(settle(&mut rows, "p9", "", "u").expect("settle").1.len(), 0);
        assert_eq!(question_number("q12"), Some(12));
        assert_eq!(question_number("o/r#1"), None);
    }
}
