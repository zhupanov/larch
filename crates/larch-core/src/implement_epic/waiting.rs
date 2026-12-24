//! The waiting list and questions (section 3, The waiting list).
//!
//! A question is a row, never a dialog: the run goes on with everything the
//! question does not hold. Adding a ref already listed keeps the existing
//! row, and a question takes the next `q<n>`: one more than any the run
//! directory gave or the list holds. Protocol 2's [`add_two`] also retries a
//! question's failed add under its ref, and lets an approval row gain holds
//! or become an author row.

use super::table::{StateTable, StepKind, WaitingKind, WaitingRow, one_line};
use super::timeline::{Answer, Ask};

/// A timeline line to append to one step's `log.md` (`-` is the run's own log).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LogLine {
    pub step: String,
    pub line: String,
}

/// One owner-log line: `- <UTC ISO-8601> <phase>: <text>`.
#[must_use]
pub fn log_line(now: &str, phase: &str, text: &str) -> String {
    super::timeline::line(now, phase, text)
}

/// The number of a `q<n>` ref.
#[must_use]
pub fn question_number(reference: &str) -> Option<u32> {
    reference.strip_prefix('q')?.parse().ok()
}

/// What a person step's note begins the steps it holds with.
const NOTE_HOLDS: &str = "holds: ";

/// The steps a person step's `note` records that it holds (#9773): its part
/// `holds: <steps or ->`, the note's parts split at `; `. `None` when the
/// note records nothing.
#[must_use]
pub fn person_holds(note: &str) -> Option<Vec<&str>> {
    let steps = note
        .split("; ")
        .find_map(|part| part.strip_prefix(NOTE_HOLDS))?;
    Some(
        steps
            .split(',')
            .map(str::trim)
            .filter(|step| !step.is_empty() && *step != "-")
            .collect(),
    )
}

/// `note` recording that its person step holds `holds`, or `holds: -` for
/// none, in place of what it recorded before; its other parts stay.
#[must_use]
pub fn note_holding(note: &str, holds: &[String]) -> String {
    let mut parts: Vec<String> = note
        .split("; ")
        .filter(|part| !part.is_empty() && !part.starts_with(NOTE_HOLDS))
        .map(str::to_owned)
        .collect();
    let steps = if holds.is_empty() {
        "-".to_owned()
    } else {
        holds.join(",")
    };
    parts.push(format!("{NOTE_HOLDS}{steps}"));
    parts.join("; ")
}

/// Whether `log`, a step's timeline, says the step was held for `person`.
#[must_use]
pub fn logged_held_for(log: &str, person: &str) -> bool {
    let held = format!("escalate: held for {person}: ");
    log.lines()
        .filter_map(logged)
        .any(|text| text.starts_with(&held))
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

/// Protocol 2's settle (#9159): remove the row, logging a question's
/// `answer` where it was asked as `<q> holds <steps or ->`, then
/// `: <answer>` only when the operator's answer was recorded.
///
/// The line goes under the first held step the run still has (`has`), else
/// the run's log.
///
/// # Errors
/// Names a ref that is not listed, or a question's ref that is not `q<n>`.
pub fn settle_recorded(
    rows: &mut Vec<WaitingRow>,
    reference: &str,
    answer: Option<&str>,
    now: &str,
    has: &dyn Fn(&str) -> bool,
) -> Result<(WaitingRow, Vec<LogLine>), String> {
    settle_lifting(rows, reference, answer, None, now, has)
}

/// [`settle_recorded`] for a question whose settle lifts `lifts` (a PR and
/// its head, #9202): its line is `<q> holds <steps>; lifts <PR> at <head>`,
/// then `: <answer>`.
///
/// # Errors
/// As [`settle_recorded`].
pub fn settle_lifting(
    rows: &mut Vec<WaitingRow>,
    reference: &str,
    answer: Option<&str>,
    lifts: Option<(String, String)>,
    now: &str,
    has: &dyn Fn(&str) -> bool,
) -> Result<(WaitingRow, Vec<LogLine>), String> {
    let index = rows
        .iter()
        .position(|row| row.reference == reference)
        .ok_or_else(|| format!("`{reference}` is not on the waiting list"))?;
    let question = match rows[index].kind {
        WaitingKind::Question => Some(
            question_number(reference)
                .ok_or_else(|| format!("`{reference}` is not a question's `q<n>`"))?,
        ),
        _ => None,
    };
    let row = rows.remove(index);
    let logs = if let Some(question) = question {
        let text = Answer {
            question,
            holds: row.holds.clone(),
            lifts,
            answer: answer.map(str::to_owned),
        };
        vec![LogLine {
            step: log_step(&row.holds, has),
            line: log_line(now, "answer", &text.to_string()),
        }]
    } else {
        Vec::new()
    };
    Ok((row, logs))
}

/// Where protocol 2 logs a row's ask and answer: the first step it holds
/// that the run still has, else the run's own log (`-`).
#[must_use]
pub fn log_step(holds: &[String], has: &dyn Fn(&str) -> bool) -> String {
    holds
        .iter()
        .find(|step| has(step))
        .cloned()
        .unwrap_or_else(|| "-".to_owned())
}

/// What protocol 2's add did to the list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    /// A new row.
    Added,
    /// A question added again after an add that wrote its row: only its
    /// `ask` line may still be missing.
    Retried,
    /// An approval row gained holds and a new why, or became an author row;
    /// or a person row gained holds, keeping its why, which an answer names.
    Changed,
    /// The listed row stays as it was.
    Kept,
}

/// One protocol-2 add.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    pub kind: WaitingKind,
    /// The ref; for a question, the `q<n>` of an add to retry, else empty
    /// or `-` for the next `q<n>`.
    pub reference: &'a str,
    pub holds: &'a [String],
    pub why: &'a str,
    pub now: &'a str,
    /// The largest question number the run directory gave or settled.
    pub given: u32,
    /// The question refs whose adds the run directory recorded.
    pub recorded: &'a [String],
}

/// What protocol 2's add did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AddedTwo {
    pub reference: String,
    pub change: Change,
    /// The row as listed afterwards.
    pub row: WaitingRow,
    /// The lines to log; a retry's `ask` is logged only where the log lacks
    /// it (see [`logged_asking`]).
    pub logs: Vec<LogLine>,
}

/// Protocol 2's add (#9166).
///
/// A question whose `q<n>` is listed with the same holds and why, and whose
/// add the run recorded, is a retry; any other listed `q<n>` is kept;
/// otherwise a question takes the next `q<n>`. An approval row added again
/// gains the new holds after its own and the new why, keeping `since`; an
/// author add for a PR listed as `approval` turns that row into the author
/// row the same way. A person row gains the new holds and keeps its why; its
/// lines are given again, for the caller to log where they are missing. Any
/// other listed ref is kept. `has` says whether the run has a step.
///
/// # Errors
/// Refuses an empty ref for a non-question.
pub fn add_two(
    rows: &mut Vec<WaitingRow>,
    request: &Request<'_>,
    has: &dyn Fn(&str) -> bool,
) -> Result<AddedTwo, String> {
    let why = one_line(request.why);
    let kind = request.kind;
    let reference = if kind == WaitingKind::Question {
        if let Some(row) = rows
            .iter()
            .find(|row| row.kind == kind && row.reference == request.reference)
        {
            let retry = row.holds == request.holds
                && row.why == why
                && request.recorded.contains(&row.reference);
            return Ok(AddedTwo {
                reference: row.reference.clone(),
                change: if retry { Change::Retried } else { Change::Kept },
                row: row.clone(),
                logs: if retry {
                    add_logs_two(row, request.now, has)
                } else {
                    Vec::new()
                },
            });
        }
        let listed = rows
            .iter()
            .filter_map(|row| question_number(&row.reference))
            .max()
            .unwrap_or(0);
        format!("q{}", listed.max(request.given) + 1)
    } else {
        if request.reference.is_empty() || request.reference.contains(char::is_whitespace) {
            return Err("a waiting row needs a ref".to_owned());
        }
        request.reference.to_owned()
    };
    if let Some(row) = rows
        .iter_mut()
        .find(|row| row.reference == reference && row.kind == kind && kind == WaitingKind::Person)
    {
        let before = row.holds.len();
        for step in request.holds {
            if !row.holds.contains(step) {
                row.holds.push(step.clone());
            }
        }
        return Ok(AddedTwo {
            reference,
            change: if row.holds.len() > before {
                Change::Changed
            } else {
                Change::Kept
            },
            row: row.clone(),
            logs: add_logs_two(row, request.now, has),
        });
    }
    if let Some(row) = rows.iter_mut().find(|row| row.reference == reference) {
        let gains = row.kind == WaitingKind::Approval
            && matches!(kind, WaitingKind::Approval | WaitingKind::Author);
        if gains {
            for step in request.holds {
                if !row.holds.contains(step) {
                    row.holds.push(step.clone());
                }
            }
            row.kind = kind;
            row.why = why;
        }
        return Ok(AddedTwo {
            reference,
            change: if gains { Change::Changed } else { Change::Kept },
            row: row.clone(),
            logs: Vec::new(),
        });
    }
    let row = WaitingRow {
        kind,
        reference: reference.clone(),
        holds: request.holds.to_vec(),
        since: request.now.to_owned(),
        why,
    };
    let logs = add_logs_two(&row, request.now, has);
    rows.push(row.clone());
    Ok(AddedTwo {
        reference,
        change: Change::Added,
        row,
        logs,
    })
}

/// Protocol 2's add lines: a question's `ask: <q> holds <holds>: <why>`
/// under its log step; a decision's or person's `escalate: held for <ref>:
/// <why>` under each held step but a person row's own.
fn add_logs_two(row: &WaitingRow, now: &str, has: &dyn Fn(&str) -> bool) -> Vec<LogLine> {
    match row.kind {
        WaitingKind::Question => question_number(&row.reference)
            .map(|question| LogLine {
                step: log_step(&row.holds, has),
                line: log_line(
                    now,
                    "ask",
                    &Ask {
                        question,
                        holds: row.holds.clone(),
                        text: row.why.clone(),
                    }
                    .to_string(),
                ),
            })
            .into_iter()
            .collect(),
        WaitingKind::Decision | WaitingKind::Person => row
            .holds
            .iter()
            .filter(|step| !(row.kind == WaitingKind::Person && **step == row.reference))
            .map(|step| LogLine {
                step: step.clone(),
                line: log_line(
                    now,
                    "escalate",
                    &format!("held for {}: {}", row.reference, row.why),
                ),
            })
            .collect(),
        WaitingKind::Approval | WaitingKind::Author => Vec::new(),
    }
}

/// The `<phase>: <text>` of a log line `- <time> <phase>: <text>`.
fn logged(line: &str) -> Option<&str> {
    line.strip_prefix("- ")?
        .split_once(' ')
        .map(|(_, rest)| rest)
}

/// Whether `log` has `line`'s `<phase>: <text>` at any time.
#[must_use]
pub fn has_logged(log: &str, line: &str) -> bool {
    logged(line).is_some_and(|wanted| log.lines().filter_map(logged).any(|text| text == wanted))
}

/// Whether `log` has `line`'s `<phase>: <text>` at `since` or later.
#[must_use]
pub fn logged_since(log: &str, since: &str, line: &str) -> bool {
    let entry = |line: &'_ str| -> Option<(String, String)> {
        let (time, text) = line.strip_prefix("- ")?.split_once(' ')?;
        Some((time.to_owned(), text.to_owned()))
    };
    entry(line).is_some_and(|(_, wanted)| {
        log.lines()
            .filter_map(entry)
            .any(|(time, text)| time.as_str() >= since && text == wanted)
    })
}

/// Whether a retried add of the row listed as `reference` since `since` owes
/// `log` no `line`: the log has it since then, or has the `answer` of a
/// settle under way, which no `ask` may follow.
#[must_use]
pub fn logged_asking(log: &str, since: &str, reference: &str, line: &str) -> bool {
    let answer = format!("answer: {reference} holds ");
    logged_since(log, since, line)
        || log
            .lines()
            .filter_map(|line| line.strip_prefix("- ")?.split_once(' '))
            .any(|(time, text)| time >= since && text.starts_with(&answer))
}

/// Protocol 2's one-line summary of the list: `waitlist <rows> <refs>`,
/// the refs comma-separated in list order, or `-` for none.
#[must_use]
pub fn waitlist_line(rows: &[WaitingRow]) -> String {
    let refs: Vec<&str> = rows.iter().map(|row| row.reference.as_str()).collect();
    let refs = if refs.is_empty() {
        "-".to_owned()
    } else {
        refs.join(",")
    };
    format!("waitlist {} {refs}", rows.len())
}

/// Write `merged` into each skill step's `head` at `pr`'s place in its `mr`;
/// whether any cell changed.
///
/// It runs once that PR's approval row settles `merged`. A `head` that is
/// `-` as a whole is left alone: its PRs are an earlier attempt's,
/// unconfirmed.
pub fn merged_into_heads(table: &mut StateTable, pr: &str) -> bool {
    let mut changed = false;
    for step in table
        .steps
        .iter_mut()
        .filter(|step| step.kind == StepKind::Skill && !step.head.is_empty())
    {
        for (at, listed) in step.mr.iter().enumerate() {
            if listed == pr
                && let Some(head) = step.head.get_mut(at)
                && head != "merged"
            {
                "merged".clone_into(head);
                changed = true;
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::super::timeline::Form as _;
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

        add(
            &mut rows,
            WaitingKind::Question,
            "",
            &holds(&["s4", "s5"]),
            "merge?",
            "t",
            1,
        )
        .expect("q");
        let (_, logs) = settle_recorded(
            &mut rows,
            "q2",
            Some("Go ahead: merge it first."),
            "u",
            &|_| true,
        )
        .expect("q2");
        assert_eq!(logs[0].step, "s4");
        assert_eq!(
            logs[0].line,
            "- u answer: q2 holds s4,s5: Go ahead: merge it first."
        );
        let text = logs[0].line.strip_prefix("- u answer: ").expect("answer");
        assert_eq!(
            Answer::parse(text),
            Some(Answer {
                question: 2,
                holds: holds(&["s4", "s5"]),
                lifts: None,
                answer: Some("Go ahead: merge it first.".to_owned()),
            })
        );
        add(&mut rows, WaitingKind::Question, "", &[], "why?", "t", 2).expect("q");
        let (_, logs) = settle_recorded(&mut rows, "q3", None, "u", &|_| true).expect("q3");
        assert_eq!(
            (logs[0].step.as_str(), logs[0].line.as_str()),
            ("-", "- u answer: q3 holds -")
        );
        assert!(settle_recorded(&mut rows, "q3", None, "u", &|_| true).is_err());
        assert_eq!(question_number("o/r#1"), None);
    }

    fn request<'a>(
        kind: WaitingKind,
        reference: &'a str,
        holds: &'a [String],
        why: &'a str,
        recorded: &'a [String],
    ) -> Request<'a> {
        Request {
            kind,
            reference,
            holds,
            why,
            now: "t",
            given: 3,
            recorded,
        }
    }

    #[test]
    fn a_question_added_again_keeps_its_ref_and_logs_only_what_is_missing() {
        let mut rows = Vec::new();
        let s2 = holds(&["s2"]);
        let none = Vec::new();
        let first = add_two(
            &mut rows,
            &request(WaitingKind::Question, "-", &s2, "which way?", &none),
            &|_| true,
        )
        .expect("q");
        assert_eq!(
            (first.reference.as_str(), first.change),
            ("q4", Change::Added)
        );
        assert_eq!(first.logs[0].step, "s2");
        assert_eq!(first.logs[0].line, "- t ask: q4 holds s2: which way?");

        // The add failed after its row: the retry under the recorded ref
        // logs the ask again unless the log has it since the row was added,
        // or a settle under way logged its answer.
        let recorded = vec!["q4".to_owned()];
        let retry = add_two(
            &mut rows,
            &request(WaitingKind::Question, "q4", &s2, "which way?", &recorded),
            &|_| true,
        )
        .expect("retry");
        assert_eq!((retry.change, rows.len()), (Change::Retried, 1));
        assert_eq!(retry.logs[0].line, "- t ask: q4 holds s2: which way?");
        let ask = "- b ask: q4 holds s2: which way?\n";
        let answer = "- c answer: q4 holds s2: yes\n";
        let owed = |log: &str, since| !logged_asking(log, since, "q4", &retry.logs[0].line);
        assert!(!owed(ask, "b"));
        assert!(!owed(&format!("{ask}{answer}"), "b"));
        assert!(!owed(answer, "b"));
        assert!(owed("", "b"));
        assert!(owed("- c answer: q40 holds s2: yes\n", "b"));
        assert!(owed(&format!("{ask}{answer}"), "d"), "an earlier asking");

        // Another why, an unrecorded add, or other holds keep the row.
        for (why, recorded, held) in [
            ("other", &recorded, &s2),
            ("which way?", &none, &s2),
            ("which way?", &recorded, &holds(&["s2", "s3"])),
        ] {
            let kept = add_two(
                &mut rows,
                &request(WaitingKind::Question, "q4", held, why, recorded),
                &|_| true,
            )
            .expect("kept");
            assert_eq!((kept.change, kept.logs.len()), (Change::Kept, 0));
        }
        assert_eq!(rows.len(), 1);

        // A question holding `-`, or only steps the run no longer has, is
        // logged in the run's own log.
        let gone = add_two(
            &mut rows,
            &request(WaitingKind::Question, "", &s2, "x", &none),
            &|_| false,
        )
        .expect("q5");
        assert_eq!(
            (gone.reference.as_str(), gone.logs[0].step.as_str()),
            ("q5", "-")
        );
    }

    #[test]
    fn an_approval_row_gains_holds_and_becomes_an_author_row() {
        let mut rows = Vec::new();
        let none = Vec::new();
        let s3 = holds(&["s3"]);
        add_two(
            &mut rows,
            &request(WaitingKind::Approval, "o/r#12", &s3, "review", &none),
            &|_| true,
        )
        .expect("approval");
        let gained = add_two(
            &mut rows,
            &Request {
                now: "u",
                ..request(
                    WaitingKind::Approval,
                    "o/r#12",
                    &holds(&["s6", "s3"]),
                    "behind",
                    &none,
                )
            },
            &|_| true,
        )
        .expect("again");
        assert_eq!(gained.change, Change::Changed);
        assert_eq!(
            (
                rows[0].holds.clone(),
                rows[0].why.as_str(),
                rows[0].since.as_str()
            ),
            (holds(&["s3", "s6"]), "behind", "t")
        );
        let author = add_two(
            &mut rows,
            &request(
                WaitingKind::Author,
                "o/r#12",
                &holds(&["s5"]),
                "theirs",
                &none,
            ),
            &|_| true,
        )
        .expect("author");
        assert_eq!(author.change, Change::Changed);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].kind, rows[0].holds.clone(), rows[0].since.as_str()),
            (WaitingKind::Author, holds(&["s3", "s6", "s5"]), "t")
        );
        // An author row is kept by any later add of its PR.
        let kept = add_two(
            &mut rows,
            &request(WaitingKind::Approval, "o/r#12", &holds(&["s7"]), "x", &none),
            &|_| true,
        )
        .expect("kept");
        assert_eq!((kept.change, rows[0].holds.len()), (Change::Kept, 3));
    }

    #[test]
    fn escalations_skip_a_person_rows_own_step() {
        let mut rows = Vec::new();
        let none = Vec::new();
        let person = add_two(
            &mut rows,
            &request(
                WaitingKind::Person,
                "p1",
                &holds(&["p1", "s2"]),
                "sign",
                &none,
            ),
            &|_| true,
        )
        .expect("person");
        assert_eq!(person.logs.len(), 1);
        assert_eq!(
            (person.logs[0].step.as_str(), person.logs[0].line.as_str()),
            ("s2", "- t escalate: held for p1: sign")
        );
    }

    #[test]
    fn the_waitlist_line_and_skill_heads() {
        let row = |reference: &str| WaitingRow {
            kind: WaitingKind::Question,
            reference: reference.to_owned(),
            holds: Vec::new(),
            since: "t".to_owned(),
            why: "w".to_owned(),
        };
        assert_eq!(waitlist_line(&[]), "waitlist 0 -");
        assert_eq!(
            waitlist_line(&[row("q1"), row("acme/widgets#12")]),
            "waitlist 2 q1,acme/widgets#12"
        );

        let mut table = StateTable::default();
        let mut step = super::super::table::Step::new("k", StepKind::Skill, None);
        step.mr = holds(&["acme/widgets#40", "acme/gadgets#41"]);
        step.head = holds(&["-", "open"]);
        table.steps.push(step.clone());
        step.name = "l".to_owned();
        step.head = Vec::new();
        table.steps.push(step);
        assert!(merged_into_heads(&mut table, "acme/widgets#40"));
        assert_eq!(table.steps[0].head, holds(&["merged", "open"]));
        assert_eq!(table.steps[1].head, Vec::<String>::new());
        assert!(!merged_into_heads(&mut table, "acme/widgets#40"));
    }
}
