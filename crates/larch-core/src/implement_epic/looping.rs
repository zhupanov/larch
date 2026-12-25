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

/// `loop-end`'s explanation of the tripwire's stop (#9155, #9795).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TripExplained {
    /// Tab-separated: the run's kept trip,
    /// `tripped <limit> <which> <figure>` or `tripped - unpriced: <reason>`,
    /// else `tripped - unread: <why>`; then an `explained` line that says what
    /// it means.
    pub lines: Vec<String>,
    /// Whether a higher limit may help: a monetary trip with a known limit.
    pub raise: bool,
}

/// Explain the stop from the run's kept trip alone: a later pricing is never
/// taken for its cause, so with none kept the `last` lines are only named.
/// `kept` is the record's text, `Ok(None)` when there is none.
#[must_use]
pub fn explain_trip(kept: Result<Option<&str>, &str>, last: &str) -> TripExplained {
    let unread = |why: &str| TripExplained {
        lines: vec![
            format!("tripped\t-\tunread: {}", super::table::one_line(why)),
            "explained\tthe stop can't be explained, so no new limit is offered".to_owned(),
        ],
        raise: false,
    };
    let record = match kept {
        Err(why) => return unread(why),
        Ok(None) => {
            let last = last.lines().rfind(|line| line.starts_with("tripwire "));
            return unread(&last.map_or_else(
                || "the session kept no trip and no pricing".to_owned(),
                |last| {
                    format!("the session kept no trip; its last pricing, which may be later, says `{last}`")
                },
            ));
        }
        Ok(Some(record)) => record,
    };
    let first = record.lines().next().unwrap_or("").trim();
    if let Some(why) = first.strip_prefix("tripped - unpriced: ") {
        return TripExplained {
            lines: vec![
                format!("tripped\t-\tunpriced: {why}"),
                format!(
                    "explained\tthe session could not be priced: {why}. Supply what that names, then resume; a higher limit does not help"
                ),
            ],
            raise: false,
        };
    }
    let Some([limit, which, figure]) = super::cost::kept_trip(first) else {
        return unread(&format!("the kept trip says `{first}`"));
    };
    let rest: Vec<String> = record.lines().skip(1).map(str::to_owned).collect();
    let missing: Vec<String> = rest
        .iter()
        .filter(|line| super::cost::parse_missing_line(line).is_some())
        .cloned()
        .collect();
    let at_least = if missing.is_empty() { "" } else { "at least " };
    let across = format!(
        "cost {at_least}${figure} in total across the run's sessions, over the ${limit} limit of each child issue and work item; a new session keeps these charges"
    );
    let kind = rest
        .iter()
        .find_map(|line| line.strip_prefix(super::cost::KEPT_KIND));
    let what = match (kind, which) {
        (Some("skills"), _) => format!(
            "the average cost of this session's skill steps was {at_least}${figure}, over the ${limit} limit"
        ),
        (Some("average"), _) => format!(
            "the average cost of a {which} step was {at_least}${figure}, over the ${limit} limit, as an earlier larch judged it"
        ),
        (None, "skills" | "finished" | "started") => format!(
            "the cause is ambiguous: the average cost of {which} steps, or child step {which} itself, was {at_least}${figure}, over the ${limit} limit, and this record of an earlier larch does not say which"
        ),
        (_, work) if super::work::is_item(work) => format!("work item {work} {across}"),
        (_, child) => format!("child step {child} {across}"),
    };
    let evidence = if !missing.is_empty() {
        format!(
            "that pricing could not count: {}",
            super::cost::shown_missing(&missing)
        )
    } else if rest.iter().any(|line| line == super::cost::KEPT_WHOLE) {
        "that pricing lacked nothing".to_owned()
    } else {
        "the record does not say whether that pricing lacked anything".to_owned()
    };
    TripExplained {
        lines: vec![
            format!("tripped\t{limit}\t{which}\t{figure}"),
            format!("explained\t{what}; {evidence}"),
        ],
        raise: true,
    }
}

/// How an invocation of the loop ended, as the shared run lifecycle records
/// it (#9795).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Terminal {
    Done,
    /// The run's limit is used up, or the run waits for a person.
    EarlyReturn,
    Cancelled,
    Failed,
}

impl Terminal {
    /// How `loop-end`'s `lines` end the invocation, `None` when another
    /// session follows. `waits` says whether a `blocked` end waits for a
    /// person and no failure caused it. An `ask` ends the invocation only
    /// when none of its questions gets an answer.
    #[must_use]
    pub fn of(lines: &[String], waits: bool) -> Option<Self> {
        let first = lines.first().map_or("", String::as_str);
        let mut words = first.split(['\t', ' ']);
        Some(match (words.next(), words.next()) {
            (Some("start"), _) => return None,
            (Some("done"), _) => Self::Done,
            (Some("limit"), _) => Self::EarlyReturn,
            (Some("stop"), Some("cancelled")) => Self::Cancelled,
            (Some("ask"), _) | (Some("stop"), Some("blocked")) if waits => Self::EarlyReturn,
            _ => Self::Failed,
        })
    }

    /// The line that names the `run-log` command the driver runs once.
    #[must_use]
    pub fn line(self) -> String {
        let command = match self {
            Self::Done => "lifecycle-finalize",
            Self::EarlyReturn => "lifecycle-early-return",
            Self::Cancelled => "lifecycle-cancel",
            Self::Failed => "lifecycle-failure",
        };
        format!("terminal\t{command}")
    }
}

/// How a session agent opens the `why` of a `blocked` hand-back that an
/// unrecovered failure caused (#9795).
pub const FAILED: &str = "failed: ";

/// `loop-end`'s `tripped` line when no run of session `n` is found.
#[must_use]
pub fn no_run_line(n: u32) -> String {
    format!("tripped\t-\tunread: no run of session {n}")
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

/// `larch.sh` under the plugin `root`, single-quoted; with no root known the
/// shell expands `CLAUDE_PLUGIN_ROOT`.
fn script(root: Option<&str>) -> String {
    root.map_or_else(
        || "\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\"".to_owned(),
        |root| quote(&format!("{root}/scripts/larch.sh")),
    )
}

/// `loop-end`'s `raise` line: the command that sets a new limit for `run`,
/// `<dollars>` left for the operator.
#[must_use]
pub fn raise_line(root: Option<&str>, run: &str) -> String {
    format!(
        "raise\t{} implement-epic tripwire --run {} --set <dollars>",
        script(root),
        quote(run)
    )
}

/// `loop-end`'s `restore` line: the command that puts back the approvals an
/// interrupted lift left off.
#[must_use]
pub fn restore_line(root: Option<&str>) -> String {
    format!("restore\t{} implement-epic approvals restore", script(root))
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
    fn a_trip_is_explained_from_its_kept_record_alone() {
        let kept = |record: &str| explain_trip(Ok(Some(record)), "tripwire 9.00 tripped s9 10.00");
        for (record, tripped, said) in [
            (
                "tripped 20.00 s4 25.00\nkind step\nmissing s4 s4 own: 1 request\n",
                "tripped\t20.00\ts4\t25.00",
                "child step s4 cost at least $25.00 in total across the run's sessions, over the $20.00 limit of each child issue and work item; a new session keeps these charges; that pricing could not count: s4 own: 1 request",
            ),
            (
                "tripped 20.00 @q6 25.00\nwhole\n",
                "tripped\t20.00\t@q6\t25.00",
                "work item @q6 cost $25.00 in total across the run's sessions, over the $20.00 limit of each child issue and work item; a new session keeps these charges; that pricing lacked nothing",
            ),
            (
                "tripped 20.00 skills 25.00\nkind skills\nwhole\n",
                "tripped\t20.00\tskills\t25.00",
                "the average cost of this session's skill steps was $25.00, over the $20.00 limit; that pricing lacked nothing",
            ),
            (
                "tripped 20.00 finished 25.00\n",
                "tripped\t20.00\tfinished\t25.00",
                "the cause is ambiguous: the average cost of finished steps, or child step finished itself, was $25.00, over the $20.00 limit, and this record of an earlier larch does not say which; the record does not say whether that pricing lacked anything",
            ),
            (
                "tripped 20.00 finished 25.00\nkind average\nwhole\n",
                "tripped\t20.00\tfinished\t25.00",
                "the average cost of a finished step was $25.00, over the $20.00 limit, as an earlier larch judged it; that pricing lacked nothing",
            ),
        ] {
            let explained = explain_trip(Ok(Some(record)), "");
            assert_eq!(explained.lines, [tripped, &format!("explained\t{said}")]);
            assert!(explained.raise);
            assert_eq!(kept(record), explained, "a later pricing changes nothing");
        }
        let unpriced = kept("tripped - unpriced: no price for x y\n");
        assert_eq!(unpriced.lines[0], "tripped\t-\tunpriced: no price for x y");
        assert!(unpriced.lines[1].ends_with("a higher limit does not help"));
        assert!(!unpriced.raise);
        for (record, why) in [
            (Ok(Some("\n")), "the kept trip says ``"),
            (
                Ok(Some("tripped - unread")),
                "the kept trip says `tripped - unread`",
            ),
            (
                Ok(Some("tripped 20.00 s4 ?")),
                "the kept trip says `tripped 20.00 s4 ?`",
            ),
            // A figure that is not over its limit is no trip.
            (
                Ok(Some("tripped 20.00 s4 20.00\nkind step\nwhole\n")),
                "the kept trip says `tripped 20.00 s4 20.00`",
            ),
            (
                Ok(Some("tripped 20.00 s1 10.00")),
                "the kept trip says `tripped 20.00 s1 10.00`",
            ),
            (Err("tripped: denied"), "tripped: denied"),
            (
                Ok(None),
                "the session kept no trip; its last pricing, which may be later, says `tripwire 9.00 tripped s9 10.00`",
            ),
        ] {
            let explained = explain_trip(record, "tripwire 9.00 tripped s9 10.00\n");
            assert_eq!(explained.lines[0], format!("tripped\t-\tunread: {why}"));
            assert!(!explained.raise);
        }
    }

    /// A child step may be named as an average is: the record keeps which of
    /// the two tripped, at the first judging and when judged again.
    #[test]
    fn a_child_named_as_an_average_is_told_from_it() {
        use super::super::cost::{kept_trip_record, rejudge};
        for name in ["skills", "finished", "started"] {
            let lines = |steps: &str, skills: &str| -> Vec<String> {
                let lines = [
                    "finished 0 -",
                    "started 1 25.00",
                    &format!("skills 3 {skills}"),
                    steps,
                    "tripwire 1.00 ok",
                ];
                lines.map(str::to_owned).to_vec()
            };
            let told = |steps: &str, skills: &str| {
                let trip = rejudge(&lines(steps, skills), 2_000).expect("figures");
                let record = kept_trip_record(&trip.lines).expect("a trip");
                let explained = explain_trip(Ok(Some(&record)), "");
                assert!(explained.raise);
                explained.lines[1].clone()
            };
            let child = told(&format!("steps 1 {name} 25.00"), "30.00");
            assert!(
                child.starts_with(&format!("explained\tchild step {name} cost $25.00 ")),
                "{child}"
            );
            let average = told(&format!("steps 1 {name} 20.00"), "30.00");
            assert!(
                average.starts_with(
                    "explained\tthe average cost of this session's skill steps was $30.00"
                ),
                "{average}"
            );
            let earlier = format!("tripped 20.00 {name} 25.00\n");
            let earlier = explain_trip(Ok(Some(&earlier)), "").lines;
            assert!(
                earlier[1].starts_with("explained\tthe cause is ambiguous: "),
                "{earlier:?}"
            );
        }
    }

    #[test]
    fn each_end_has_its_one_terminal_command() {
        for (first, waits, command) in [
            ("start\t/c", true, None),
            ("start\tbroken\tx", false, None),
            ("done", false, Some("lifecycle-finalize")),
            ("limit\t2\tx", false, Some("lifecycle-early-return")),
            ("ask\tblocked\tx", true, Some("lifecycle-early-return")),
            ("ask\tblocked\tx", false, Some("lifecycle-failure")),
            ("stop\tblocked\tx", true, Some("lifecycle-early-return")),
            ("stop blocked x", false, Some("lifecycle-failure")),
            ("stop\tcancelled\tx", false, Some("lifecycle-cancel")),
            ("stop\ttripwire\tx", true, Some("lifecycle-failure")),
            ("stop\tdenied\tx", true, Some("lifecycle-failure")),
            ("stop\tlimit\tx", true, Some("lifecycle-failure")),
            ("stop broken", true, Some("lifecycle-failure")),
        ] {
            assert_eq!(
                Terminal::of(&[first.to_owned()], waits).map(Terminal::line),
                command.map(|command| format!("terminal\t{command}")),
                "{first}"
            );
        }
    }

    #[test]
    fn the_commands_of_a_stop_are_quoted() {
        assert_eq!(
            restore_line(Some("/p")),
            "restore\t'/p/scripts/larch.sh' implement-epic approvals restore"
        );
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
