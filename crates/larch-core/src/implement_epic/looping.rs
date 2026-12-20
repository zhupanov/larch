//! The loop driver (section 7, The loop driver) and the session hand-back (section 1, The session agent).
//!
//! The loop driver keeps its context tiny: it runs one helper, reads its
//! output and one hand-back per session, and never reads a state table.

use super::table::{WaitingKind, WaitingRow};

/// A session's verdict.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionVerdict {
    Next,
    Done,
    Blocked,
    Tripwire,
    Denied,
    /// Protocol 2's limited run ended at its limit (#9161).
    Limit,
}

impl SessionVerdict {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "next" => Self::Next,
            "done" => Self::Done,
            "blocked" => Self::Blocked,
            "tripwire" => Self::Tripwire,
            "denied" => Self::Denied,
            "limit" => Self::Limit,
            _ => return None,
        })
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Next => "next",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Tripwire => "tripwire",
            Self::Denied => "denied",
            Self::Limit => "limit",
        }
    }
}

/// A validated session hand-back.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionHandback {
    pub session: u32,
    pub verdict: SessionVerdict,
    pub run: String,
    pub continuation: Option<String>,
    pub summary: Option<String>,
    pub why: String,
    /// The report after the key lines.
    pub report: String,
}

const KEYS: [&str; 6] = [
    "session",
    "verdict",
    "run",
    "continuation",
    "summary",
    "why",
];
/// A session hand-back is at most this many lines.
pub const HANDBACK_LINES: usize = 30;

/// Parse a session hand-back for session `n` as version 58 does: the six
/// key lines first, then the report. `limit` is no verdict of protocol 1.
///
/// # Errors
/// Names the first fault.
pub fn parse_session(text: &str, n: u32) -> Result<SessionHandback, String> {
    parse_session_for(text, n, 1)
}

/// Parse a session hand-back for session `n` of a loop of `protocol`:
/// protocol 2 also takes the verdict `limit` (#9161), whose continuation is
/// checked as a `next`'s.
///
/// # Errors
/// Names the first fault.
pub fn parse_session_for(text: &str, n: u32, protocol: u8) -> Result<SessionHandback, String> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() > HANDBACK_LINES {
        return Err(format!("{} lines, more than {HANDBACK_LINES}", lines.len()));
    }
    let mut values = Vec::new();
    for (index, key) in KEYS.iter().enumerate() {
        let line = lines.get(index).ok_or_else(|| format!("missing `{key}`"))?;
        let value = line
            .strip_prefix(&format!("{key}:"))
            .ok_or_else(|| format!("line {} is not `{key}: ...`", index + 1))?
            .trim();
        values.push(value);
    }
    if values[0].parse::<u32>().ok() != Some(n) {
        return Err(format!(
            "the hand-back is for session `{}`, not {n}",
            values[0]
        ));
    }
    let verdict = SessionVerdict::parse(values[1])
        .filter(|verdict| protocol == 2 || *verdict != SessionVerdict::Limit)
        .ok_or_else(|| format!("unknown verdict `{}`", values[1]))?;
    let path = |value: &str| (value != "none" && !value.is_empty()).then(|| value.to_owned());
    let handback = SessionHandback {
        session: n,
        verdict,
        run: values[2].to_owned(),
        continuation: path(values[3]),
        summary: path(values[4]),
        why: values[5].to_owned(),
        report: lines[KEYS.len()..].join("\n"),
    };
    if handback.run.is_empty() || handback.why.is_empty() {
        return Err("run and why must be set".to_owned());
    }
    match verdict {
        SessionVerdict::Done if handback.summary.is_none() => {
            Err("done needs a summary".to_owned())
        }
        SessionVerdict::Done => Ok(handback),
        _ if handback.continuation.is_none() => {
            Err(format!("{} needs a continuation", verdict.as_str()))
        }
        _ => Ok(handback),
    }
}

/// What `end` tells the loop driver.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum End {
    /// Loop with this continuation (a path, or `epic`).
    Start(String),
    /// The hand-back is missing or malformed: start one more session.
    Broken(String),
    /// A second malformed hand-back in a row.
    StopBroken,
    /// Put these questions to the operator, one at a time.
    Ask {
        why: String,
        questions: Vec<String>,
    },
    /// Stop with the verdict and why.
    Stop {
        verdict: SessionVerdict,
        why: String,
    },
    Done,
}

/// Decide `end` from a parse result and whether the previous session also broke.
#[must_use]
pub fn decide_end(
    parsed: Result<SessionHandback, String>,
    previous_broken: bool,
    waiting: &[WaitingRow],
) -> End {
    let handback = match parsed {
        Ok(handback) => handback,
        Err(_) if previous_broken => return End::StopBroken,
        Err(why) => return End::Broken(why),
    };
    match handback.verdict {
        SessionVerdict::Next => {
            End::Start(handback.continuation.unwrap_or_else(|| "epic".to_owned()))
        }
        SessionVerdict::Done => End::Done,
        SessionVerdict::Blocked => {
            let questions: Vec<String> = waiting
                .iter()
                .filter(|row| row.kind == WaitingKind::Question)
                .map(question_line)
                .collect();
            if questions.is_empty() {
                End::Stop {
                    verdict: SessionVerdict::Blocked,
                    why: handback.why,
                }
            } else {
                End::Ask {
                    why: handback.why,
                    questions,
                }
            }
        }
        verdict => End::Stop {
            verdict,
            why: handback.why,
        },
    }
}

/// One `question <ref> <holds> <question>` line.
#[must_use]
pub fn question_line(row: &WaitingRow) -> String {
    let holds = if row.holds.is_empty() {
        "-".to_owned()
    } else {
        row.holds.join(",")
    };
    format!("question {} {holds} {}", row.reference, row.why)
}

/// Protocol 2's `question\t<ref>\t<holds>\t<question>` line, the question
/// whole and unchanged, with any choices it names.
#[must_use]
pub fn tab_question_line(row: &WaitingRow) -> String {
    format!(
        "question\t{}\t{}\t{}",
        row.reference,
        super::operator_answers::holds_text(&row.holds),
        row.why
    )
}

/// Render `end`'s output lines.
#[must_use]
pub fn end_lines(end: &End, epic: &str, summary: Option<&str>) -> Vec<String> {
    let resume = format!("resume /implement-epic {epic}");
    match end {
        End::Start(continuation) => vec![format!("start {continuation}")],
        End::Broken(why) => vec![format!("start broken {}", super::table::one_line(why))],
        End::StopBroken => vec!["stop broken".to_owned(), resume],
        End::Ask { why, questions } => {
            let mut lines = vec![format!("ask blocked {why}")];
            lines.extend(questions.iter().cloned());
            lines.push(resume);
            lines
        }
        End::Stop { verdict, why } => vec![format!("stop {} {why}", verdict.as_str()), resume],
        End::Done => {
            let mut lines = vec!["done".to_owned()];
            lines.extend(summary.unwrap_or("").lines().map(str::to_owned));
            lines
        }
    }
}

/// Append one recorded answer to `answers.md`, verbatim.
#[must_use]
pub fn answer_entry(reference: &str, answer: &str) -> String {
    let mut entry = format!("## {reference}\n{answer}");
    if !entry.ends_with('\n') {
        entry.push('\n');
    }
    entry
}

/// Protocol 2's `answers.md` entry: the ref as a heading, the question as
/// the row asked it, and the answer verbatim.
#[must_use]
pub fn recorded_entry(reference: &str, question: &str, answer: &str) -> String {
    let mut entry = format!("#### {reference}\n\nQuestion: {question}\n\nAnswer: {answer}");
    if !entry.ends_with('\n') {
        entry.push('\n');
    }
    entry.push('\n');
    entry
}

/// `loop-end`'s `tripped` line after a tripwire stop (#9155).
///
/// Tab-separated: the run's kept trip, `tripped <limit> <which> <figure>` or
/// `tripped - unpriced: <reason>`; with none kept, read from the run's last
/// tripwire lines `last`, pricing nothing.
#[must_use]
pub fn tripped_line(kept: &str, last: &str) -> String {
    let kept = kept.lines().next().unwrap_or("").trim();
    if let Some(rest) = kept.strip_prefix("tripped ") {
        let (limit, rest) = rest.split_once(' ').unwrap_or((rest, ""));
        let rest = if rest.contains(':') {
            rest.to_owned()
        } else {
            rest.replace(' ', "\t")
        };
        return format!("tripped\t{limit}\t{rest}");
    }
    let verdict = last
        .lines()
        .rev()
        .find(|line| line.starts_with("tripwire "))
        .map(|line| line.split(' ').collect::<Vec<_>>());
    match verdict.as_deref() {
        Some(["tripwire", limit, "tripped", which, figure]) => {
            format!("tripped\t{limit}\t{which}\t{figure}")
        }
        Some(["tripwire", limit, "ok"]) => {
            format!("tripped\t{limit}\tunread: its figures are under the limit, as last priced")
        }
        Some(words) => format!("tripped\t-\tunread: {}", words[1..].join(" ")),
        None => "tripped\t-\tunread: the session's tripwire lines were never kept".to_owned(),
    }
}

/// `loop-end`'s `tripped` line when no run of session `n` is found.
#[must_use]
pub fn no_run_line(n: u32) -> String {
    format!("tripped\t-\tunread: no run of session {n}")
}

/// `loop-end`'s `raise` line: the command that sets a new limit for `run`.
///
/// The script under the plugin `root` and the run are single-quoted, and
/// `<dollars>` is left for the operator. With no root known the shell
/// expands `CLAUDE_PLUGIN_ROOT`.
#[must_use]
pub fn raise_line(root: Option<&str>, run: &str) -> String {
    let quote = |text: &str| format!("'{}'", text.replace('\'', "'\"'\"'"));
    let script = root.map_or_else(
        || "\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\"".to_owned(),
        |root| quote(&format!("{root}/scripts/larch.sh")),
    );
    format!(
        "raise\t{script} implement-epic tripwire --run {} --set <dollars>",
        quote(run)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handback(verdict: &str, continuation: &str, summary: &str) -> String {
        format!(
            "session: 2\nverdict: {verdict}\nrun: /r\ncontinuation: {continuation}\nsummary: {summary}\nwhy: because\nsteps: 3 done\n"
        )
    }

    fn question() -> WaitingRow {
        WaitingRow {
            kind: WaitingKind::Question,
            reference: "q1".to_owned(),
            holds: vec!["4".to_owned()],
            since: "t".to_owned(),
            why: "which api?".to_owned(),
        }
    }

    #[test]
    fn session_hand_backs_parse_and_refuse_faults() {
        let parsed = parse_session(&handback("next", "/r/continue.md", "none"), 2).expect("next");
        assert_eq!(parsed.continuation.as_deref(), Some("/r/continue.md"));
        assert_eq!(parsed.report, "steps: 3 done");
        assert!(parse_session(&handback("done", "none", "/r/summary.md"), 2).is_ok());
        for text in [
            handback("next", "/c", "none").replace("session: 2", "session: 3"),
            handback("odd", "/c", "none"),
            handback("next", "none", "none"),
            handback("done", "none", "none"),
            handback("next", "/c", "none").replace("run: /r", "run:"),
            "session: 2\n".to_owned(),
            "verdict: next\n".to_owned(),
            format!("{}{}", handback("next", "/c", "none"), "x\n".repeat(30)),
        ] {
            assert!(parse_session(&text, 2).is_err(), "{text}");
        }
    }

    #[test]
    fn limit_is_a_verdict_of_protocol_two_only() {
        let text = handback("limit", "/r/continue.md", "none");
        assert_eq!(
            parse_session(&text, 2).map(|parsed| parsed.verdict),
            Err("unknown verdict `limit`".to_owned())
        );
        let parsed = parse_session_for(&text, 2, 2).expect("limit");
        assert_eq!(parsed.verdict, SessionVerdict::Limit);
        assert_eq!(parsed.continuation.as_deref(), Some("/r/continue.md"));
        assert_eq!(
            parse_session_for(&handback("limit", "none", "none"), 2, 2),
            Err("limit needs a continuation".to_owned())
        );
    }

    #[test]
    fn end_decides_the_loop() {
        let next = parse_session(&handback("next", "/c", "none"), 2);
        assert_eq!(decide_end(next, false, &[]), End::Start("/c".to_owned()));
        assert_eq!(
            decide_end(Err("missing".to_owned()), false, &[]),
            End::Broken("missing".to_owned())
        );
        assert_eq!(
            decide_end(Err("missing".to_owned()), true, &[]),
            End::StopBroken
        );
        let blocked = parse_session(&handback("blocked", "/c", "none"), 2);
        let ask = decide_end(blocked.clone(), false, &[question()]);
        assert_eq!(
            end_lines(&ask, "o/r#1", None),
            [
                "ask blocked because",
                "question q1 4 which api?",
                "resume /implement-epic o/r#1"
            ]
        );
        assert_eq!(
            end_lines(&decide_end(blocked, false, &[]), "o/r#1", None),
            ["stop blocked because", "resume /implement-epic o/r#1"]
        );
        let trip = parse_session(&handback("tripwire", "/c", "none"), 2);
        assert_eq!(
            end_lines(&decide_end(trip, false, &[]), "e", None)[0],
            "stop tripwire because"
        );
        let done = parse_session(&handback("done", "none", "/s"), 2);
        assert_eq!(
            end_lines(&decide_end(done, false, &[]), "e", Some("FYI\nx")),
            ["done", "FYI", "x"]
        );
        assert_eq!(
            end_lines(&End::Broken("a\nb".to_owned()), "e", None),
            ["start broken a b"]
        );
        assert_eq!(end_lines(&End::StopBroken, "e", None).len(), 2);
        assert_eq!(answer_entry("q1", "go ahead"), "## q1\ngo ahead\n");
        assert_eq!(
            recorded_entry(
                "q3",
                "Merge acme/widgets#12 before s5? go ahead or hold",
                "Go ahead: merge it first."
            ),
            "#### q3\n\nQuestion: Merge acme/widgets#12 before s5? go ahead or hold\n\nAnswer: Go ahead: merge it first.\n\n"
        );
        assert_eq!(
            recorded_entry("q1", "x", "a\nb\n"),
            "#### q1\n\nQuestion: x\n\nAnswer: a\nb\n\n"
        );
        let mut asked = question();
        asked.why = "Pick  one: a, b or c?".to_owned();
        assert_eq!(
            tab_question_line(&asked),
            "question\tq1\t4\tPick  one: a, b or c?"
        );
        assert_eq!(SessionVerdict::Denied.as_str(), "denied");
    }

    #[test]
    fn the_tripped_line_reads_the_kept_trip_else_the_last_lines() {
        assert_eq!(
            tripped_line("tripped 20.00 finished 25.00\n", ""),
            "tripped\t20.00\tfinished\t25.00"
        );
        assert_eq!(
            tripped_line("tripped - unpriced: no price for x y\n", ""),
            "tripped\t-\tunpriced: no price for x y"
        );
        assert_eq!(
            tripped_line("", "spend 1.00\ntripwire 20.00 tripped started 30.00\n"),
            "tripped\t20.00\tstarted\t30.00"
        );
        assert_eq!(
            tripped_line("\n", "spend 1.00\ntripwire 20.00 ok\n"),
            "tripped\t20.00\tunread: its figures are under the limit, as last priced"
        );
        assert!(tripped_line("", "").starts_with("tripped\t-\tunread: "));
        assert_eq!(no_run_line(3), "tripped\t-\tunread: no run of session 3");
        assert_eq!(
            raise_line(Some("/p"), "/s/run it's"),
            "raise\t'/p/scripts/larch.sh' implement-epic tripwire --run '/s/run it'\"'\"'s' --set <dollars>"
        );
        assert!(
            raise_line(None, "/r")
                .starts_with("raise\t\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" ")
        );
    }
}
