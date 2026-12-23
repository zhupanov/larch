//! The questions put to the operator, and the steps they and an escalation
//! held, as the epic's whole timeline tells them.

use super::run::{RUN_LABEL, Row, Run, cell};
use crate::{
    audit_epic_run::read::TIMELINE_FILE,
    implement_epic::{
        parse_utc,
        timeline::{Answer, Text, parse},
    },
};
use std::collections::BTreeMap;

/// One asking of a question, whose ref a later session can use again.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Asking {
    /// `q<n>`.
    pub question: String,
    /// The session whose timeline comment holds the `ask`.
    pub logged_by: String,
    pub time: i64,
    pub holds: Vec<String>,
    pub text: String,
    pub answered: Option<Answered>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Answered {
    /// The session whose timeline comment holds the `answer`.
    pub logged_by: String,
    pub time: i64,
    pub answer: Answer,
}

/// A step held: from an escalation or a question until it could go on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hold {
    pub step: String,
    /// The session whose timeline comment holds the line it began at.
    pub logged_by: String,
    pub from: i64,
    /// `None` while it is held.
    pub till: Option<i64>,
}

impl Hold {
    /// Whether the step was held at any moment from `from` to `till`.
    #[must_use]
    pub fn is_in(&self, from: i64, till: i64) -> bool {
        (self.from < till || self.from <= from) && self.till.is_none_or(|end| end > from)
    }
}

/// The askings and the holds of the epic, both by when they began.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Questions {
    /// Whether the epic has a timeline line at all.
    pub has_timeline: bool,
    pub askings: Vec<Asking>,
    pub holds: Vec<Hold>,
}

/// A hold under way: its place among the holds, and the askings still open
/// that hold the step.
struct Open {
    hold: usize,
    askings: Vec<usize>,
}

struct Reader {
    questions: Questions,
    /// The held steps.
    open: BTreeMap<String, Open>,
}

impl Reader {
    fn line(&mut self, time: i64, [session, label, phase, text]: [&str; 4]) {
        let step = (label != RUN_LABEL).then_some(label);
        match (phase, step) {
            ("ask", _) => {
                let Ok(Some(Text::Ask(ask))) = parse(phase, text) else {
                    return;
                };
                let asking = self.questions.askings.len();
                for held in &ask.holds {
                    self.hold(held, session, time).askings.push(asking);
                }
                self.questions.askings.push(Asking {
                    question: format!("q{}", ask.question),
                    logged_by: session.to_owned(),
                    time,
                    holds: ask.holds,
                    text: ask.text,
                    answered: None,
                });
            }
            ("answer", _) => {
                if let Ok(Some(Text::Answer(answer))) = parse(phase, text) {
                    self.answer(answer, session, time);
                }
            }
            (_, None) => {}
            ("escalate", Some(step)) => {
                self.hold(step, session, time);
            }
            ("end", Some(step)) if text.starts_with("escalate") => {
                self.hold(step, session, time);
            }
            // An owner started again; protocol 1's phase `own <n>` is below.
            ("note", Some(step)) => {
                if matches!(parse(phase, text), Ok(Some(Text::Own(_)))) {
                    self.free(step, time);
                }
            }
            (_, Some(step)) => self.free(step, time),
        }
    }

    /// `step` is held from here on, if it isn't already.
    fn hold(&mut self, step: &str, session: &str, time: i64) -> &mut Open {
        let holds = &mut self.questions.holds;
        self.open.entry(step.to_owned()).or_insert_with(|| {
            holds.push(Hold {
                step: step.to_owned(),
                logged_by: session.to_owned(),
                from: time,
                till: None,
            });
            Open {
                hold: holds.len() - 1,
                askings: Vec::new(),
            }
        })
    }

    fn free(&mut self, step: &str, time: i64) {
        if let Some(open) = self.open.remove(step) {
            self.questions.holds[open.hold].till = Some(time);
        }
    }

    fn answer(&mut self, answer: Answer, session: &str, time: i64) {
        let question = format!("q{}", answer.question);
        let asking = self
            .questions
            .askings
            .iter()
            .rposition(|asking| asking.question == question && asking.answered.is_none());
        // The steps the answer frees unless another question holds them: those
        // its asking holds, and those it names itself, since the asking may be
        // in a comment that is gone.
        let named: Vec<String> = self
            .open
            .iter_mut()
            .filter_map(|(step, open)| {
                let before = open.askings.len();
                open.askings.retain(|one| Some(*one) != asking);
                let held = before > open.askings.len() || answer.holds.contains(step);
                (held && open.askings.is_empty()).then(|| step.clone())
            })
            .collect();
        for step in named {
            self.free(&step, time);
        }
        if let Some(asking) = asking {
            self.questions.askings[asking].answered = Some(Answered {
                logged_by: session.to_owned(),
                time,
                answer,
            });
        }
    }
}

impl Questions {
    /// Of every line of the epic, whichever sessions `run` was cut to.
    #[must_use]
    pub fn of(run: &Run) -> Self {
        Self::read(run.whole(TIMELINE_FILE))
    }

    fn read(rows: &[Row]) -> Self {
        let mut lines: Vec<[&str; 4]> = Vec::new();
        let mut times = Vec::new();
        for row in rows {
            if let Some(time) = parse_utc(cell(row, "time")) {
                times.push((time, lines.len()));
                lines.push(["session", "label", "phase", "text"].map(|name| cell(row, name)));
            }
        }
        // Lines of one second keep the order they were recorded in.
        times.sort_unstable();
        let mut reader = Reader {
            questions: Self {
                has_timeline: !rows.is_empty(),
                ..Self::default()
            },
            open: BTreeMap::new(),
        };
        for (time, line) in times {
            reader.line(time, lines[line]);
        }
        reader.questions
    }
}

#[cfg(test)]
mod tests {
    use super::{Hold, Questions, Row};

    /// The timeline of `lines`, each a step, a phase and a text, a second
    /// apart.
    fn read(lines: &[[&str; 3]]) -> Questions {
        let rows: Vec<Row> = (0..)
            .zip(lines)
            .map(|(second, [label, phase, text])| {
                let time = crate::implement_epic::utc_seconds(second);
                [
                    ("session", "k"),
                    ("label", *label),
                    ("time", time.as_str()),
                    ("phase", *phase),
                    ("text", *text),
                ]
                .map(|(name, cell)| (name.to_owned(), cell.to_owned()))
                .into()
            })
            .collect();
        Questions::read(&rows)
    }

    /// Each hold's step, start and end.
    fn holds(lines: &[[&str; 3]]) -> Vec<(String, i64, Option<i64>)> {
        read(lines)
            .holds
            .into_iter()
            .map(|hold| (hold.step, hold.from, hold.till))
            .collect()
    }

    #[test]
    fn a_step_two_questions_hold_is_free_once_both_are_answered() {
        let held = holds(&[
            ["s1", "ask", "q1 holds s1,s2: a?"],
            ["s1", "ask", "q2 holds s1: b?"],
            ["s1", "answer", "q1 holds s1,s2: yes"],
            ["s1", "note", "context is short"],
            ["s1", "answer", "q2 holds s1"],
        ]);
        let both = [("s1".to_owned(), 0, Some(4)), ("s2".to_owned(), 0, Some(2))];
        assert_eq!(held, both);
    }

    #[test]
    fn a_hold_ends_at_a_new_owner_or_any_line_of_the_step_but_a_note() {
        for (phase, text) in [
            ("note", "own 2: answered"),
            ("own 2", "answered"),
            ("start", "s1 own 2"),
            ("answer", "q7 holds s1: go on"),
        ] {
            let held = holds(&[
                ["s1", "end", "escalate stuck: why"],
                ["s1", "escalate", "held for acme/app#4: why"],
                ["s1", "note", "still held"],
                ["s2", "start", "s2 own"],
                ["s1", phase, text],
            ]);
            assert_eq!(held, [("s1".to_owned(), 0, Some(4))], "{phase}");
        }
        let ended = holds(&[["s1", "end", "agreed"], ["run", "escalate", "why"]]);
        assert_eq!(ended, []);
    }

    #[test]
    fn an_answer_settles_the_latest_open_asking_of_its_ref() {
        let questions = read(&[
            ["run", "ask", "q1 holds -: a?"],
            ["run", "ask", "q1 holds -: b?"],
            ["run", "answer", "q1 holds -: b"],
            ["run", "answer", "q2 holds -: none asked"],
            ["run", "ask", "q1 holds -: c?"],
            ["run", "answer", "q1 holds -: c"],
        ]);
        let answered: Vec<Option<i64>> = questions
            .askings
            .iter()
            .map(|asking| asking.answered.as_ref().map(|answered| answered.time))
            .collect();
        assert_eq!(answered, [None, Some(2), Some(5)]);
    }

    #[test]
    fn a_hold_is_in_a_gap_that_has_a_moment_of_it() {
        let hold = |from, till| Hold {
            step: "s1".to_owned(),
            logged_by: "k".to_owned(),
            from,
            till,
        };
        for (from, till, is_in) in [
            (0, None, true),
            (0, Some(10), false),
            (0, Some(11), true),
            (19, None, true),
            (20, None, false),
        ] {
            assert_eq!(hold(from, till).is_in(10, 20), is_in, "{from} {till:?}");
        }
        assert!(hold(10, None).is_in(10, 10), "a gap of no length");
    }
}
