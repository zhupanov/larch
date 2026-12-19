//! Protocol 2's questions and answers ledger (#9159).
//!
//! The loop directory's `asked.tsv` holds the questions the last end kept
//! for the operator, and `answered.tsv` each answer recorded with the run
//! and question it answers.
//!
//! Every function here is pure; the CLI owns the files and the ledger lock.

use super::ledger::cell_text;
use super::looping::recorded_entry;
use super::table::{WaitingKind, WaitingRow};
use std::fmt::Write as _;

/// The questions the last `loop-end` kept, in the loop directory.
pub const ASKED: &str = "asked.tsv";
/// Every recorded answer, in the loop directory.
pub const ANSWERED: &str = "answered.tsv";
/// The loop's ledger lock, in the loop directory.
pub const LEDGER_LOCK: &str = "ledger.lock";
pub const ASKED_HEADER: &str = "ref\tholds\tquestion\trun";
pub const ANSWERED_HEADER: &str = "run\tref\tgrant\tpr\thead\tused\tanswer\tquestion";

/// One row of `asked.tsv`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Asked {
    pub reference: String,
    /// The held steps, comma-separated, or `-`.
    pub holds: String,
    /// The question as the row asks it.
    pub question: String,
    /// The run directory that asked it.
    pub run: String,
}

/// Whether the operator answers a waiting row of `kind`: a question, or a
/// person step, which is done on the operator's word (#9408).
#[must_use]
pub const fn answerable(kind: WaitingKind) -> bool {
    matches!(kind, WaitingKind::Question | WaitingKind::Person)
}

/// The question and person rows of `rows`, asked by the run directory
/// `run`.
#[must_use]
pub fn asked_rows(rows: &[WaitingRow], run: &str) -> Vec<Asked> {
    rows.iter()
        .filter(|row| answerable(row.kind))
        .map(|row| Asked {
            reference: row.reference.clone(),
            holds: holds_text(&row.holds),
            question: row.why.clone(),
            run: run.to_owned(),
        })
        .collect()
}

/// Held steps as a cell: comma-separated, or `-` for none.
#[must_use]
pub fn holds_text(holds: &[String]) -> String {
    if holds.is_empty() {
        "-".to_owned()
    } else {
        holds.join(",")
    }
}

/// Render `asked.tsv`.
#[must_use]
pub fn render_asked(rows: &[Asked]) -> String {
    render(
        ASKED_HEADER,
        rows.iter()
            .map(|row| vec![&row.reference, &row.holds, &row.question, &row.run]),
    )
}

/// Read `asked.tsv`; empty text holds no row.
///
/// # Errors
/// Refuses another header or a row of another width.
pub fn parse_asked(text: &str) -> Result<Vec<Asked>, String> {
    cells(text, ASKED, ASKED_HEADER)?
        .into_iter()
        .map(|cells| match &cells[..] {
            [reference, holds, question, run] => Ok(Asked {
                reference: reference.clone(),
                holds: holds.clone(),
                question: question.clone(),
                run: run.clone(),
            }),
            _ => Err(width(ASKED, 4, &cells)),
        })
        .collect()
}

/// One row of `answered.tsv`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Answered {
    /// The run directory that asked the question.
    pub run: String,
    pub reference: String,
    /// `lift` or `hold` for a lift question; `-` otherwise.
    pub grant: String,
    pub pr: String,
    pub head: String,
    /// `-` while the answer is open; the settle's time once it is used.
    pub used: String,
    pub answer: String,
    pub question: String,
}

impl Answered {
    /// An open answer of an ordinary question, its cells on one line.
    #[must_use]
    pub fn new(run: &str, reference: &str, answer: &str, question: &str) -> Self {
        Self {
            run: run.to_owned(),
            reference: reference.to_owned(),
            grant: "-".to_owned(),
            pr: "-".to_owned(),
            head: "-".to_owned(),
            used: "-".to_owned(),
            answer: cell_text(answer),
            question: cell_text(question),
        }
    }

    #[must_use]
    pub fn open(&self) -> bool {
        self.used == "-"
    }
}

/// Render `answered.tsv`.
#[must_use]
pub fn render_answered(rows: &[Answered]) -> String {
    render(
        ANSWERED_HEADER,
        rows.iter().map(|row| {
            vec![
                &row.run,
                &row.reference,
                &row.grant,
                &row.pr,
                &row.head,
                &row.used,
                &row.answer,
                &row.question,
            ]
        }),
    )
}

/// Read `answered.tsv`; empty text holds no row.
///
/// # Errors
/// Refuses another header or a row of another width.
pub fn parse_answered(text: &str) -> Result<Vec<Answered>, String> {
    cells(text, ANSWERED, ANSWERED_HEADER)?
        .into_iter()
        .map(|cells| match &cells[..] {
            [run, reference, grant, pr, head, used, answer, question] => Ok(Answered {
                run: run.clone(),
                reference: reference.clone(),
                grant: grant.clone(),
                pr: pr.clone(),
                head: head.clone(),
                used: used.clone(),
                answer: answer.clone(),
                question: question.clone(),
            }),
            _ => Err(width(ANSWERED, 8, &cells)),
        })
        .collect()
}

/// Whether `reference`, asked by `run`, has an answer still open.
#[must_use]
pub fn answered_already(rows: &[Answered], run: &str, reference: &str) -> bool {
    rows.iter()
        .any(|row| row.open() && row.run == run && row.reference == reference)
}

/// The answer a settle of the question row `reference` asking `question`
/// takes: the newest open one with that ref and that question, whatever
/// run asked it.
#[must_use]
pub fn answer_for(rows: &[Answered], reference: &str, question: &str) -> Option<usize> {
    let question = cell_text(question);
    rows.iter()
        .rposition(|row| row.open() && row.reference == reference && row.question == question)
}

/// Whether `answers.md`'s `text` already holds an entry for `reference`.
#[must_use]
pub fn in_answers_md(text: &str, reference: &str) -> bool {
    let heading = format!("#### {reference}");
    text.lines().any(|line| line.trim_end() == heading)
}

/// The `answers.md` entries a `loop-end` adds for the questions it keeps.
///
/// One per open answer recorded mid-session to a kept question of the run
/// that asked it, when `answers` (the text of `answers.md`) has no
/// `#### <ref>` entry for it yet. The next start then names the
/// operator's words.
#[must_use]
pub fn carried_entries(rows: &[Answered], kept: &[Asked], answers: &str) -> String {
    let mut carried = String::new();
    for row in rows.iter().filter(|row| row.open()) {
        let is_kept = kept
            .iter()
            .any(|asked| asked.run == row.run && asked.reference == row.reference);
        if is_kept && !in_answers_md(&format!("{answers}{carried}"), &row.reference) {
            carried.push_str(&recorded_entry(&row.reference, &row.question, &row.answer));
        }
    }
    carried
}

/// The loop's lift bindings (#9202), in the loop directory.
pub const BOUND: &str = "bound.tsv";
pub const BOUND_HEADER: &str = "run\tref\tpr\thead\twhy\tused";

/// One row of `bound.tsv`: the question `reference`, asked by `run`, bound
/// to the PR `pr` at its agreed head `head`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bound {
    pub run: String,
    pub reference: String,
    pub pr: String,
    pub head: String,
    pub why: String,
    /// `-` while the binding is open; the settle's time once it is used.
    pub used: String,
}

impl Bound {
    #[must_use]
    pub fn open(&self) -> bool {
        self.used == "-"
    }
}

/// Render `bound.tsv`.
#[must_use]
pub fn render_bound(rows: &[Bound]) -> String {
    render(
        BOUND_HEADER,
        rows.iter().map(|row| {
            vec![
                &row.run,
                &row.reference,
                &row.pr,
                &row.head,
                &row.why,
                &row.used,
            ]
        }),
    )
}

/// Read `bound.tsv`; empty text holds no row.
///
/// # Errors
/// Refuses another header or a row of another width.
pub fn parse_bound(text: &str) -> Result<Vec<Bound>, String> {
    cells(text, BOUND, BOUND_HEADER)?
        .into_iter()
        .map(|cells| match &cells[..] {
            [run, reference, pr, head, why, used] => Ok(Bound {
                run: run.clone(),
                reference: reference.clone(),
                pr: pr.clone(),
                head: head.clone(),
                why: why.clone(),
                used: used.clone(),
            }),
            _ => Err(width(BOUND, 6, &cells)),
        })
        .collect()
}

/// The open binding of the question `reference` asking `question`, whatever
/// run asked it: a question a later session restores from the epic keeps
/// the binding of the run that first asked it.
#[must_use]
pub fn binding_of<'a>(rows: &'a [Bound], reference: &str, question: &str) -> Option<&'a Bound> {
    let question = cell_text(question);
    rows.iter()
        .rposition(|row| row.open() && row.reference == reference && row.why == question)
        .map(|index| &rows[index])
}

/// Whether the operator's `answer` is exactly `lift`: any case, surrounding
/// spaces trimmed, one closing `.` or `!` allowed. Anything else is a hold.
#[must_use]
pub fn says_lift(answer: &str) -> bool {
    let trimmed = answer.trim();
    let word = trimmed
        .strip_suffix('.')
        .or_else(|| trimmed.strip_suffix('!'))
        .unwrap_or(trimmed);
    word.eq_ignore_ascii_case("lift")
}

/// The grant a bound question's answer records: `lift` only when the
/// driver asked for one with `--grant lift` and the words say exactly
/// `lift`; `hold` otherwise.
#[must_use]
pub fn grant_of(asked_lift: bool, answer: &str) -> &'static str {
    if asked_lift && says_lift(answer) {
        "lift"
    } else {
        "hold"
    }
}

/// The why suffix that binds a question to `pr` at `head` (#9202).
#[must_use]
pub fn lift_suffix(pr: &str, head: &str) -> String {
    format!(" (lift {pr} at {head})")
}

/// The why suffix of a question asked again after a conflict round's carry
/// record `carry` (in `file`) said `not carried`.
#[must_use]
pub fn not_carried_suffix(carry: &Carry, file: &str) -> String {
    format!(
        "; not carried from {}: {}; carry: {file}",
        carry.from,
        carry.not_carried.as_deref().unwrap_or("-")
    )
}

/// Whether a binding's `why` carries [`not_carried_suffix`]: the operator
/// was asked again because a lift did not carry, so only their answer
/// settles it (#9203).
#[must_use]
pub fn says_not_carried(why: &str) -> bool {
    why.contains("; not carried from ")
}

/// A run's own bindings, `<run>/bound`: `<q>\t<PR>\t<head>` a line.
pub const RUN_BOUND: &str = "bound";

/// The `<run>/bound` line of `reference` bound to `pr` at `head`.
#[must_use]
pub fn run_bound_line(reference: &str, pr: &str, head: &str) -> String {
    format!("{reference}\t{pr}\t{head}\n")
}

/// Whether `<run>/bound`'s `text` already binds `reference`.
#[must_use]
pub fn run_binds(text: &str, reference: &str) -> bool {
    text.lines()
        .any(|line| line.split('\t').next() == Some(reference))
}

/// A run's lifts, `<run>/lifts` (#9202): `<PR>\t<head>\t<q>` a line, one a PR.
///
/// A lift taken on the operator's standing grant adds `\t<g>` (#9203). Only
/// `waiting-settle --lift` writes it, and only this run reads it.
pub const LIFTS: &str = "lifts";

/// One `lifts` row: the operator's answer to `question`, or their standing
/// grant `grant`, lifted `pr` at `head`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Lift {
    pub pr: String,
    pub head: String,
    pub question: String,
    /// The standing grant `g<k>` the lift was taken on; `None` for an answer.
    pub grant: Option<String>,
}

/// Read a `lifts` file.
///
/// # Errors
/// Refuses a line of another form.
pub fn parse_lifts(text: &str) -> Result<Vec<Lift>, String> {
    text.lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let cells: Vec<&str> = line.split('\t').collect();
            let (row, grant) = match cells[..] {
                [pr, head, question] => ([pr, head, question], None),
                [pr, head, question, grant] if super::grants::grant_number(grant).is_some() => {
                    ([pr, head, question], Some(grant.to_owned()))
                }
                _ => {
                    return Err(format!(
                        "{LIFTS}: `{line}` is not `<PR>\t<head>\t<q>[\t<g>]`"
                    ));
                }
            };
            let [pr, head, question] = row;
            if pr.is_empty()
                || !super::timeline::is_full_sha(head)
                || super::waiting::question_number(question).is_none()
            {
                return Err(format!(
                    "{LIFTS}: `{line}` is not `<PR>\t<head>\t<q>[\t<g>]`"
                ));
            }
            Ok(Lift {
                pr: pr.to_owned(),
                head: head.to_owned(),
                question: question.to_owned(),
                grant,
            })
        })
        .collect()
}

/// Render a `lifts` file.
#[must_use]
pub fn render_lifts(rows: &[Lift]) -> String {
    let mut text = String::new();
    for row in rows {
        let _ = write!(text, "{}\t{}\t{}", row.pr, row.head, row.question);
        if let Some(grant) = &row.grant {
            let _ = write!(text, "\t{grant}");
        }
        text.push('\n');
    }
    text
}

/// The `lifts` row a landing honours for `pr` at `head`.
///
/// That is the PR's row at that head, or at a bound head that `same_change`
/// says makes the change `head` makes (a forge rebase). A head from a new
/// review lifts nothing.
#[must_use]
pub fn lift_for<'a>(
    rows: &'a [Lift],
    pr: &str,
    head: &str,
    same_change: impl Fn(&str) -> bool,
) -> Option<&'a Lift> {
    rows.iter()
        .find(|row| row.pr == pr)
        .filter(|row| row.head == head || same_change(&row.head))
}

/// Put `lift` into `rows`, replacing an earlier row for its PR.
pub fn put_lift(rows: &mut Vec<Lift>, lift: Lift) {
    rows.retain(|row| row.pr != lift.pr);
    rows.push(lift);
}

/// The first line of a carry record `carry-<i>.txt` (#9202):
/// `carry <PR> <from> <to>: carried` or `...: not carried: <why>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Carry {
    pub pr: String,
    pub from: String,
    pub to: String,
    /// Why the lift does not carry; `None` when it carried.
    pub not_carried: Option<String>,
}

impl std::fmt::Display for Carry {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "carry {} {} {}: ", self.pr, self.from, self.to)?;
        match &self.not_carried {
            None => out.write_str("carried"),
            Some(why) => write!(out, "not carried: {why}"),
        }
    }
}

impl Carry {
    /// Read a carry record's first line; `None` for any other text.
    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        let (head, verdict) = line.strip_prefix("carry ")?.split_once(": ")?;
        let words: Vec<&str> = head.split(' ').collect();
        let [pr, from, to] = words[..] else {
            return None;
        };
        let full = super::timeline::is_full_sha;
        if pr.is_empty() || !full(from) || !full(to) {
            return None;
        }
        let not_carried = match verdict {
            "carried" => None,
            other => Some(other.strip_prefix("not carried: ")?.to_owned()),
        };
        Some(Self {
            pr: pr.to_owned(),
            from: from.to_owned(),
            to: to.to_owned(),
            not_carried,
        })
    }
}

/// Why a recorded answer can't lift `pr` for the question it answers,
/// bound by `bound`; `None` when it lifts.
#[must_use]
pub fn lift_refusal(answer: &Answered, bound: &Bound, pr: &str) -> Option<String> {
    if bound.pr != pr {
        return Some(format!(
            "{} is bound to {}, not {pr}",
            bound.reference, bound.pr
        ));
    }
    if answer.grant != "lift" {
        return Some(format!(
            "the answer recorded for {} is a hold, not a lift",
            bound.reference
        ));
    }
    if answer.pr != bound.pr || answer.head != bound.head {
        return Some(format!(
            "the answer recorded for {} lifts {} at {}, not the binding's {} at {}",
            bound.reference, answer.pr, answer.head, bound.pr, bound.head
        ));
    }
    None
}

/// Render a table: `header`, then each row's cells on one line.
pub(super) fn render<'a>(header: &str, rows: impl Iterator<Item = Vec<&'a String>>) -> String {
    let mut text = format!("{header}\n");
    for row in rows {
        let cells: Vec<String> = row.into_iter().map(|cell| cell_text(cell)).collect();
        let _ = writeln!(text, "{}", cells.join("\t"));
    }
    text
}

/// The rows of the table `name` read from `text`, after its `header`.
pub(super) fn cells(text: &str, name: &str, header: &str) -> Result<Vec<Vec<String>>, String> {
    let mut lines = text.lines();
    match lines.next() {
        None => return Ok(Vec::new()),
        Some(line) if line == header => {}
        Some(other) => return Err(format!("{name}: `{other}` is not its header")),
    }
    Ok(lines
        .filter(|line| !line.is_empty())
        .map(|line| line.split('\t').map(str::to_owned).collect())
        .collect())
}

fn width(name: &str, count: usize, cells: &[String]) -> String {
    format!("{name}: `{}` has not {count} cells", cells.join("\t"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(kind: WaitingKind, reference: &str, holds: &[&str], why: &str) -> WaitingRow {
        WaitingRow {
            kind,
            reference: reference.to_owned(),
            holds: holds.iter().map(|step| (*step).to_owned()).collect(),
            since: "t".to_owned(),
            why: why.to_owned(),
        }
    }

    /// Acceptance 2: only the word `lift`, asked for, lifts.
    #[test]
    fn only_lift_asked_for_lifts() {
        for words in ["lift", "LIFT.", " Lift! ", "lift!"] {
            assert_eq!(grant_of(true, words), "lift", "{words}");
            assert_eq!(grant_of(false, words), "hold", "{words}");
        }
        for words in [
            "Lift only after I confirm",
            "lift it",
            "Lift? No, hold.",
            "lift..",
            "lift.!",
            "",
            "hold",
        ] {
            assert_eq!(grant_of(true, words), "hold", "{words}");
        }
    }

    #[test]
    fn lifts_keep_one_row_a_pr() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let mut rows = parse_lifts(&format!("o/r#5\t{a}\tq1\n")).expect("lifts");
        put_lift(
            &mut rows,
            Lift {
                pr: "o/r#5".to_owned(),
                head: b.clone(),
                question: "q2".to_owned(),
                grant: None,
            },
        );
        assert_eq!(render_lifts(&rows), format!("o/r#5\t{b}\tq2\n"));
        assert!(parse_lifts("o/r#5\tabc\tq1\n").is_err());
        assert!(parse_lifts(&format!("o/r#5\t{a}\tx\n")).is_err());
        let granted = format!("o/r#5\t{a}\tq1\tg2\n");
        let rows = parse_lifts(&granted).expect("granted lift");
        assert_eq!(rows[0].grant.as_deref(), Some("g2"));
        assert_eq!(render_lifts(&rows), granted);
        assert!(parse_lifts(&format!("o/r#5\t{a}\tq1\tx\n")).is_err());
    }

    #[test]
    fn a_lift_covers_its_head_and_the_same_change() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let rows = parse_lifts(&format!("o/r#5\t{a}\tq1\n")).expect("lifts");
        assert_eq!(lift_for(&rows, "o/r#5", &a, |_| false), Some(&rows[0]));
        assert_eq!(
            lift_for(&rows, "o/r#5", &b, |bound| bound == a),
            Some(&rows[0])
        );
        assert_eq!(lift_for(&rows, "o/r#5", &b, |_| false), None);
        assert_eq!(lift_for(&rows, "o/r#6", &a, |_| true), None);
    }

    #[test]
    fn carry_lines_round_trip() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        for line in [
            format!("carry g/p!5 {a} {b}: carried"),
            format!("carry g/p!5 {a} {b}: not carried: a PR commit changed: 1:  abc ! 1:  def x"),
        ] {
            let carry = Carry::parse(&line).expect("carry");
            assert_eq!(carry.to_string(), line);
        }
        assert!(Carry::parse(&format!("carry g/p!5 {a} {b}: maybe")).is_none());
        assert!(Carry::parse(&format!("carry g/p!5 abc {b}: carried")).is_none());
        let carry = Carry::parse(&format!("carry g/p!5 {a} {b}: not carried: why")).expect("c");
        assert_eq!(
            not_carried_suffix(&carry, "/r/carry-1.txt"),
            format!("; not carried from {a}: why; carry: /r/carry-1.txt")
        );
    }

    #[test]
    fn only_a_lift_at_the_binding_lifts() {
        let a = "a".repeat(40);
        let bound = Bound {
            run: "/r".to_owned(),
            reference: "q1".to_owned(),
            pr: "o/r#5".to_owned(),
            head: a.clone(),
            why: "Lift?".to_owned(),
            used: "-".to_owned(),
        };
        let mut answer = Answered::new("/r", "q1", "lift", "Lift?");
        answer.grant = "lift".to_owned();
        answer.pr = "o/r#5".to_owned();
        answer.head = a;
        assert_eq!(lift_refusal(&answer, &bound, "o/r#5"), None);
        assert!(lift_refusal(&answer, &bound, "o/r#6").is_some());
        let mut held = answer.clone();
        held.grant = "hold".to_owned();
        assert!(lift_refusal(&held, &bound, "o/r#5").is_some());
        let mut moved = answer;
        moved.head = "b".repeat(40);
        assert!(lift_refusal(&moved, &bound, "o/r#5").is_some());
    }

    #[test]
    fn bindings_round_trip_and_are_found_open() {
        let rows = vec![
            Bound {
                run: "/r".to_owned(),
                reference: "q1".to_owned(),
                pr: "o/r#5".to_owned(),
                head: "a".repeat(40),
                why: "Lift?".to_owned(),
                used: "2026-01-01T00:00:00Z".to_owned(),
            },
            Bound {
                run: "/r".to_owned(),
                reference: "q1".to_owned(),
                pr: "o/r#5".to_owned(),
                head: "b".repeat(40),
                why: "Lift?".to_owned(),
                used: "-".to_owned(),
            },
        ];
        let text = render_bound(&rows);
        assert!(text.starts_with(&format!("{BOUND_HEADER}\n")), "{text}");
        assert_eq!(parse_bound(&text), Ok(rows.clone()));
        assert_eq!(binding_of(&rows, "q1", "Lift?"), Some(&rows[1]));
        assert_eq!(binding_of(&rows, "q1", "Other?"), None);
        assert_eq!(binding_of(&rows, "q2", "Lift?"), None);
        assert!(parse_bound("run\tref\n").is_err());
        assert!(parse_bound(&format!("{BOUND_HEADER}\na\tb\n")).is_err());
    }

    #[test]
    fn asked_keeps_each_question_and_person_row_and_its_run() {
        let rows = [
            row(WaitingKind::Question, "q1", &[], "Which  way?"),
            row(WaitingKind::Approval, "o/r#5", &["s2"], "review"),
            row(
                WaitingKind::Question,
                "q2",
                &["s4", "s5"],
                "Merge it? go ahead or hold",
            ),
            row(WaitingKind::Person, "p1", &["s6"], "Sign it."),
        ];
        let asked = asked_rows(&rows, "/r/1");
        let text = render_asked(&asked);
        assert_eq!(
            text,
            format!(
                "{ASKED_HEADER}\nq1\t-\tWhich  way?\t/r/1\nq2\ts4,s5\tMerge it? go ahead or hold\t/r/1\np1\ts6\tSign it.\t/r/1\n"
            )
        );
        assert_eq!(parse_asked(&text), Ok(asked));
        assert_eq!(parse_asked(""), Ok(Vec::new()));
        assert!(parse_asked("ref\tholds\n").is_err());
        assert!(parse_asked(&format!("{ASKED_HEADER}\nq1\t-\n")).is_err());
    }

    #[test]
    fn answers_are_one_line_cells_and_settle_by_question() {
        let mut rows = vec![
            Answered::new("/r/1", "q3", "Go ahead:\tmerge\nit first.", "Merge it?"),
            Answered::new("/r/1", "q4", "hold", "Wait?"),
        ];
        assert_eq!(rows[0].answer, "Go ahead: merge it first.");
        let text = render_answered(&rows);
        assert!(text.starts_with(&format!(
            "{ANSWERED_HEADER}\n/r/1\tq3\t-\t-\t-\t-\tGo ahead"
        )));
        assert_eq!(parse_answered(&text), Ok(rows.clone()));
        assert!(answered_already(&rows, "/r/1", "q3"));
        assert!(!answered_already(&rows, "/r/2", "q3"));
        assert_eq!(answer_for(&rows, "q3", "Merge it?"), Some(0));
        assert_eq!(answer_for(&rows, "q3", "Another question?"), None);
        rows[0].used = "2026-01-02T03:04:05Z".to_owned();
        assert!(!answered_already(&rows, "/r/1", "q3"));
        assert_eq!(answer_for(&rows, "q3", "Merge it?"), None);
        rows.push(Answered::new("/r/2", "q3", "later", "Merge it?"));
        rows.push(Answered::new("/r/3", "q3", "newest", "Merge it?"));
        assert_eq!(answer_for(&rows, "q3", "Merge it?"), Some(3));
        assert!(parse_answered("run\n").is_err());
    }

    #[test]
    fn a_kept_questions_open_answer_is_carried_once() {
        let kept = asked_rows(
            &[
                row(WaitingKind::Question, "q3", &[], "Merge it?"),
                row(WaitingKind::Question, "q4", &[], "Wait?"),
            ],
            "/r/1",
        );
        let mut rows = vec![
            Answered::new("/r/1", "q3", "Go ahead.", "Merge it?"),
            Answered::new("/r/1", "q4", "Hold.", "Wait?"),
            Answered::new("/r/0", "q5", "Old.", "Other?"),
        ];
        rows[1].used = "t".to_owned();
        let carried = carried_entries(&rows, &kept, "");
        assert_eq!(
            carried,
            "#### q3\n\nQuestion: Merge it?\n\nAnswer: Go ahead.\n\n"
        );
        assert_eq!(carried_entries(&rows, &kept, &carried), "");
        assert_eq!(carried_entries(&rows, &asked_rows(&[], "/r/1"), ""), "");
    }

    #[test]
    fn answers_md_entries_are_found_by_heading() {
        let text = "#### q3\n\nQuestion: x\n\nAnswer: #### q4\n\n";
        assert!(in_answers_md(text, "q3"));
        assert!(!in_answers_md(text, "q4"));
        assert!(!in_answers_md("## q3\ngo\n", "q3"));
    }
}
