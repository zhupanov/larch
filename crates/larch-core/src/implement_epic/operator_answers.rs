//! Protocol 2's questions and answers ledger (#9159).
//!
//! The loop directory's `asked.tsv` holds the questions the last end kept
//! for the operator, and `answered.tsv` each answer recorded with the run
//! and question it answers.
//!
//! Every function here is pure; the CLI owns the files and the ledger lock.

use super::ledger::cell_text;
use super::table::{WaitingKind, WaitingRow, list, project_of};
use super::timeline::is_full_sha;
use super::waiting::question_number;
use crate::redact_issue_description_outbound;
use std::fmt::Write as _;

/// The questions the last `loop-end` kept, in the loop directory.
pub const ASKED: &str = "asked.tsv";
/// Every recorded answer, in the loop directory.
pub const ANSWERED: &str = "answered.tsv";
/// The loop's ledger lock, in the loop directory.
pub const LEDGER_LOCK: &str = "ledger.lock";
pub const ASKED_HEADER: &str = "ref\tholds\tquestion\trun\tkind";
/// The header an earlier larch wrote: its rows name no kind.
pub const ASKED_HEADER_60: &str = "ref\tholds\tquestion\trun";
pub const ANSWERED_HEADER: &str =
    "run\tref\tgrant\tpr\thead\tused\tanswer\tquestion\tsince\tscope\twords";
/// The header an earlier larch wrote: its rows name no asking and no words.
pub const ANSWERED_HEADER_60: &str = "run\tref\tgrant\tpr\thead\tused\tanswer\tquestion";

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
    /// The row's kind; `None` in an earlier larch's file.
    pub kind: Option<WaitingKind>,
}

impl Asked {
    /// The rows of `issued` that this one's run listed in its words.
    fn own<'a>(&self, issued: &'a [Issued]) -> Vec<&'a Issued> {
        let question = cell_text(&self.question);
        issued
            .iter()
            .filter(|own| {
                own.reference == self.reference
                    && own.run == self.run
                    && shown_as(&own.question, &question)
                    && self.kind.is_none_or(|kind| own.kind == kind)
            })
            .collect()
    }

    /// The waiting row this names, in its words, as its run listed it in
    /// `issued` with the same scope.
    #[must_use]
    pub fn row_in(&self, issued: &[Issued]) -> Option<WaitingRow> {
        let theirs = self.own(issued);
        let scope = scope(theirs.last()?.kind, &list(&self.holds));
        let own = theirs
            .iter()
            .rfind(|own| self::scope(own.kind, &own.holds) == scope)?;
        let mut row = own.row();
        row.why = cell_text(&self.question);
        Some(row)
    }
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
            kind: Some(row.kind),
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

/// What an answer to a row covers, beside its words: its kind, and for a
/// question the steps it holds, in order. What a person row holds follows its
/// step's note, and its answer releases none of it.
#[must_use]
pub fn scope(kind: WaitingKind, holds: &[String]) -> String {
    if kind != WaitingKind::Question {
        return kind.as_str().to_owned();
    }
    let mut holds = holds.to_vec();
    holds.sort_unstable();
    format!("{} {}", kind.as_str(), holds_text(&holds))
}

/// `text` as one cell that [`from_cell`] gives back whole.
fn to_cell(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

/// The text [`to_cell`] made `cell` of.
fn from_cell(cell: &str) -> String {
    let mut text = String::new();
    let mut chars = cell.chars();
    while let Some(next) = chars.next() {
        text.push(match next {
            '\\' => match chars.next() {
                Some('t') => '\t',
                Some('n') => '\n',
                Some('r') => '\r',
                other => other.unwrap_or(next),
            },
            next => next,
        });
    }
    text
}

/// Render `asked.tsv`.
#[must_use]
pub fn render_asked(rows: &[Asked]) -> String {
    let kinds: Vec<String> = rows
        .iter()
        .map(|row| {
            row.kind
                .map_or_else(|| "-".to_owned(), |kind| kind.as_str().to_owned())
        })
        .collect();
    render(
        ASKED_HEADER,
        rows.iter()
            .zip(&kinds)
            .map(|(row, kind)| vec![&row.reference, &row.holds, &row.question, &row.run, kind]),
    )
}

/// Read `asked.tsv`; empty text holds no row.
///
/// # Errors
/// Refuses another header, a row of another width, or a kind the operator
/// doesn't answer.
pub fn parse_asked(text: &str) -> Result<Vec<Asked>, String> {
    let row = |cells: &[String], kind: Option<WaitingKind>| match cells {
        [reference, holds, question, run] => Some(Asked {
            reference: reference.clone(),
            holds: holds.clone(),
            question: question.clone(),
            run: run.clone(),
            kind,
        }),
        _ => None,
    };
    if text.lines().next() == Some(ASKED_HEADER_60) {
        return parsed(text, ASKED, ASKED_HEADER_60, |cells| row(cells, None));
    }
    parsed(text, ASKED, ASKED_HEADER, |cells| match cells {
        [first @ .., kind] if kind == "-" => row(first, None),
        [first @ .., kind] => {
            let kind = WaitingKind::parse(kind).filter(|kind| answerable(*kind))?;
            row(first, Some(kind))
        }
        [] => None,
    })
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
    /// The answer on one line.
    pub answer: String,
    pub question: String,
    /// When the question it answers was asked; `-` when not recorded.
    pub since: String,
    /// The question's [`scope`]; `-` when not recorded.
    pub scope: String,
    /// The answer as given, by [`to_cell`]; `-` when not recorded.
    words: String,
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
            since: "-".to_owned(),
            scope: "-".to_owned(),
            words: to_cell(answer),
        }
    }

    /// The answer as the operator gave it, or on one line when an earlier
    /// larch recorded it.
    #[must_use]
    pub fn words(&self) -> String {
        if self.words == "-" {
            self.answer.clone()
        } else {
            from_cell(&self.words)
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
                &row.since,
                &row.scope,
                &row.words,
            ]
        }),
    )
}

/// Read `answered.tsv`, an earlier larch's too; empty text holds no row.
///
/// # Errors
/// Refuses another header, a row of another width, an empty cell, a grant
/// that its PR, head or answer contradicts, or words that are not the answer.
pub fn parse_answered(text: &str) -> Result<Vec<Answered>, String> {
    let row = |cells: &[String], [since, scope, words]: [&String; 3]| match cells {
        [run, reference, grant, pr, head, used, answer, question]
            if all_given(&[run, reference, used, answer, question, since, scope, words])
                && answer_agrees(grant, pr, head, answer)
                && (words == "-" || cell_text(&from_cell(words)) == *answer) =>
        {
            Some(Answered {
                run: run.clone(),
                reference: reference.clone(),
                grant: grant.clone(),
                pr: pr.clone(),
                head: head.clone(),
                used: used.clone(),
                answer: answer.clone(),
                question: question.clone(),
                since: since.clone(),
                scope: scope.clone(),
                words: words.clone(),
            })
        }
        _ => None,
    };
    if text.lines().next() == Some(ANSWERED_HEADER_60) {
        let none = "-".to_owned();
        return parsed(text, ANSWERED, ANSWERED_HEADER_60, |cells| {
            row(cells, [&none, &none, &none])
        });
    }
    parsed(text, ANSWERED, ANSWERED_HEADER, |cells| match cells {
        [first @ .., since, scope, words] => row(first, [since, scope, words]),
        _ => None,
    })
}

/// Whether an `answered.tsv` row's `grant` agrees with its other cells: `lift`
/// and `hold` name a PR and its full head, `lift` only in the words that
/// lift, and an ordinary answer names neither.
fn answer_agrees(grant: &str, pr: &str, head: &str, answer: &str) -> bool {
    match grant {
        "-" => pr == "-" && head == "-",
        "lift" => at_head(pr, head) && says_lift(answer),
        "hold" => at_head(pr, head),
        _ => false,
    }
}

/// Whether `answers.md`'s `text` already holds an entry for `reference`.
#[must_use]
pub fn in_answers_md(text: &str, reference: &str) -> bool {
    let heading = format!("#### {reference}");
    text.lines().any(|line| line.trim_end() == heading)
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
/// Refuses another header, a row of another width, an empty cell, or a row of
/// no PR at a full head.
pub fn parse_bound(text: &str) -> Result<Vec<Bound>, String> {
    parsed(text, BOUND, BOUND_HEADER, |cells| match cells {
        [run, reference, pr, head, why, used]
            if all_given(&[run, reference, why, used]) && at_head(pr, head) =>
        {
            Some(Bound {
                run: run.clone(),
                reference: reference.clone(),
                pr: pr.clone(),
                head: head.clone(),
                why: why.clone(),
                used: used.clone(),
            })
        }
        _ => None,
    })
}

/// Whether the operator's `answer` is exactly `lift`: any case, surrounding
/// spaces trimmed, one closing `.` or `!` allowed. Anything else is a hold.
#[must_use]
pub fn says_lift(answer: &str) -> bool {
    says(answer, "lift")
}

/// The words that allow one more post of a file whose post is not confirmed
/// (#9525).
pub const POST_AGAIN: &str = "post again";

/// Whether the operator's `answer` is exactly [`POST_AGAIN`], as
/// [`says_lift`] reads its word. Anything else allows no post.
#[must_use]
pub fn says_post_again(answer: &str) -> bool {
    says(answer, POST_AGAIN)
}

fn says(answer: &str, words: &str) -> bool {
    let trimmed = answer.trim();
    let word = trimmed
        .strip_suffix('.')
        .or_else(|| trimmed.strip_suffix('!'))
        .unwrap_or(trimmed);
    word.eq_ignore_ascii_case(words)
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
        .enumerate()
        .map(|(index, line)| {
            let malformed = || {
                let line_number = index + 1;
                format!("{LIFTS}: line {line_number}: `{line}` is not `<PR>\t<head>\t<q>[\t<g>]`")
            };
            let cells: Vec<&str> = line.split('\t').collect();
            let (row, grant) = match cells[..] {
                [pr, head, question] => ([pr, head, question], None),
                [pr, head, question, grant] if super::grants::grant_number(grant).is_some() => {
                    ([pr, head, question], Some(grant.to_owned()))
                }
                _ => return Err(malformed()),
            };
            let [pr, head, question] = row;
            if !at_head(pr, head) || super::waiting::question_number(question).is_none() {
                return Err(malformed());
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

/// Put `lift` into `rows`, replacing an earlier row for its PR.
pub(super) fn put_lift(rows: &mut Vec<Lift>, lift: Lift) {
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
        if pr.is_empty() || !is_full_sha(from) || !is_full_sha(to) {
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

/// Every question the epic's runs issued (#9782), in the loop directory. A
/// row stays once the question is settled, so no later one takes its ref.
pub const ISSUED: &str = "questions.tsv";
pub const ISSUED_HEADER: &str = "ref\tsince\tkind\tholds\trun\tquestion";

/// One row of `questions.tsv`: `run` listed the row `reference`.
///
/// It was asked at `since`. The first row of a question names the run
/// that issued it; a question of an earlier larch has one for each run found
/// to list it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Issued {
    pub reference: String,
    pub since: String,
    pub kind: WaitingKind,
    pub holds: Vec<String>,
    pub run: String,
    pub question: String,
}

impl Issued {
    /// `row` as `run` lists it.
    #[must_use]
    pub fn new(run: &str, row: &WaitingRow) -> Self {
        Self {
            reference: row.reference.clone(),
            since: row.since.clone(),
            kind: row.kind,
            holds: row.holds.clone(),
            run: run.to_owned(),
            question: cell_text(&row.why),
        }
    }

    /// The row as it was listed.
    #[must_use]
    pub fn row(&self) -> WaitingRow {
        WaitingRow {
            kind: self.kind,
            reference: self.reference.clone(),
            holds: self.holds.clone(),
            since: self.since.clone(),
            why: self.question.clone(),
        }
    }

    /// Whether the epic shows this asking as `row`: its ref, time and
    /// [`scope`], and its words as they are or redacted.
    #[must_use]
    pub fn shows(&self, row: &WaitingRow) -> bool {
        self.reference == row.reference
            && self.since == row.since
            && scope(self.kind, &self.holds) == scope(row.kind, &row.holds)
            && shown_as(&self.question, &cell_text(&row.why))
    }
}

/// Render `questions.tsv`.
#[must_use]
pub fn render_issued(rows: &[Issued]) -> String {
    let cells: Vec<[String; 2]> = rows
        .iter()
        .map(|row| [row.kind.as_str().to_owned(), holds_text(&row.holds)])
        .collect();
    render(
        ISSUED_HEADER,
        rows.iter().zip(&cells).map(|(row, [kind, holds])| {
            vec![
                &row.reference,
                &row.since,
                kind,
                holds,
                &row.run,
                &row.question,
            ]
        }),
    )
}

/// Read `questions.tsv`; empty text holds no row.
///
/// # Errors
/// Refuses another header, a row of another width, an empty cell, or a kind
/// the operator doesn't answer.
pub fn parse_issued(text: &str) -> Result<Vec<Issued>, String> {
    parsed(text, ISSUED, ISSUED_HEADER, |cells| match cells {
        [reference, since, kind, holds, run, question]
            if all_given(&[reference, since, holds, run, question]) =>
        {
            Some(Issued {
                reference: reference.clone(),
                since: since.clone(),
                kind: WaitingKind::parse(kind).filter(|kind| answerable(*kind))?,
                holds: list(holds),
                run: run.clone(),
                question: question.clone(),
            })
        }
        _ => None,
    })
}

/// Whether the epic shows the words `kept` as `shown`: as they are, or with a
/// local path or a secret redacted (#9870).
#[must_use]
pub fn shown_as(kept: &str, shown: &str) -> bool {
    kept == shown || redact_issue_description_outbound(kept).is_ok_and(|public| public == shown)
}

/// One asking of a question or person row.
///
/// It is its ref, wording and [`scope`], when it was asked, and the runs that
/// listed it. A session that takes the row over keeps all of them. Another
/// row of the same ref and wording is another occurrence, and no answer or
/// binding of one is the other's.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Occurrence {
    pub reference: String,
    pub question: String,
    /// `-` when nothing establishes it.
    pub since: String,
    pub scope: String,
    /// The issuing run first; never empty.
    runs: Vec<String>,
    /// The other words recorded for it: as it was asked, or as the epic shows
    /// that redacted. More than one are of questions the epic shows as it
    /// shows this one: nothing tells which is this occurrence's, so none is.
    others: Vec<String>,
}

impl Occurrence {
    /// The occurrence of `row` that `issued` holds, else `None`. The words a
    /// question was asked in and those the epic shows redacted are one
    /// question's. When the epic shows two questions so, a `row` in those
    /// words is neither, and one in its own words is only that one.
    #[must_use]
    pub fn of(issued: &[Issued], row: &WaitingRow) -> Option<Self> {
        let question = cell_text(&row.why);
        let mut shown = row.clone();
        shown.why =
            redact_issue_description_outbound(&question).unwrap_or_else(|_| question.clone());
        let mut theirs: Vec<&Issued> = issued.iter().filter(|own| own.shows(&shown)).collect();
        let mut others: Vec<String> = Vec::new();
        for own in &theirs {
            if own.question != question && !others.contains(&own.question) {
                others.push(own.question.clone());
            }
        }
        let private = question != shown.why;
        let unlike = others.iter().filter(|own| **own != shown.why).count();
        if unlike + usize::from(private) > 1 {
            theirs.retain(|own| own.question == question);
            if private {
                others.clear();
            }
        }
        let runs: Vec<String> = theirs.iter().map(|own| own.run.clone()).collect();
        (!runs.is_empty()).then(|| Self {
            reference: row.reference.clone(),
            question,
            since: row.since.clone(),
            scope: scope(row.kind, &row.holds),
            runs,
            others,
        })
    }

    /// The occurrence that `asked` names by its run. Without one in `issued`
    /// only what that very run was told is its own, and when `issued` has the
    /// question with another scope, not even that: its run is then `unknown`.
    /// A kind that `asked` lacks is the issued one's, else what its ref says.
    #[must_use]
    pub fn asked(issued: &[Issued], asked: &Asked, unknown: &str) -> Self {
        let question = cell_text(&asked.question);
        let theirs = asked.own(issued);
        let issued_as = theirs.last().map(|own| own.kind);
        let kind = asked.kind.or(issued_as).unwrap_or_else(|| {
            if question_number(&asked.reference).is_some() {
                WaitingKind::Question
            } else {
                WaitingKind::Person
            }
        });
        let scope = scope(kind, &list(&asked.holds));
        asked
            .row_in(issued)
            .and_then(|row| Self::of(issued, &row))
            .unwrap_or_else(|| Self {
                reference: asked.reference.clone(),
                question,
                since: "-".to_owned(),
                scope,
                runs: vec![if theirs.is_empty() {
                    asked.run.clone()
                } else {
                    unknown.to_owned()
                }],
                others: Vec::new(),
            })
    }

    /// The run that issued the question.
    #[must_use]
    pub fn origin(&self) -> &str {
        &self.runs[0]
    }

    /// The runs that listed it, the issuing one first.
    #[must_use]
    pub fn runs(&self) -> &[String] {
        &self.runs
    }

    /// Whether a ledger row of `run`, `reference` and `question` is of this
    /// occurrence. The words alone never show it.
    #[must_use]
    pub fn is(&self, run: &str, reference: &str, question: &str) -> bool {
        self.asks(reference, question) && self.runs.iter().any(|own| own == run)
    }

    /// Whether `answer` was given to this occurrence. One that records the
    /// asking it answers must agree with it. One that doesn't, and was used
    /// before this was asked, went to an earlier asking of the same run.
    #[must_use]
    pub fn answered(&self, answer: &Answered) -> bool {
        self.is(&answer.run, &answer.reference, &answer.question)
            && (answer.scope == "-" || answer.scope == self.scope)
            && if answer.since == "-" {
                answer.open() || answer.used >= self.since
            } else {
                self.since == "-" || answer.since == self.since
            }
    }

    /// Whether a row has this occurrence's ref and wording, whoever's it is.
    #[must_use]
    pub fn asks(&self, reference: &str, question: &str) -> bool {
        self.may_ask(reference, question) && (self.question == question || self.others.len() == 1)
    }

    /// Whether `question` is the words it was asked in, as far as recorded:
    /// what the epic shows redacted is not.
    #[must_use]
    pub fn worded(&self, question: &str) -> bool {
        match &self.others[..] {
            [other] if shown_as(other, &self.question) => other == question,
            [] | [_] => self.question == question,
            _ => false,
        }
    }

    /// Whether a row has this occurrence's ref and words that may be its own,
    /// whether or not anything shows that they are.
    #[must_use]
    pub fn may_ask(&self, reference: &str, question: &str) -> bool {
        self.reference == reference
            && (self.question == question || self.others.iter().any(|own| own == question))
    }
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

/// Whether every one of a row's required `cells` holds something.
pub(super) fn all_given(cells: &[&String]) -> bool {
    cells.iter().all(|cell| !cell.trim().is_empty())
}

/// Whether `pr` names a project's PR and `head` is a full commit id.
pub(super) fn at_head(pr: &str, head: &str) -> bool {
    project_of(pr).is_some() && is_full_sha(head)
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
        .map(|line| line.split('\t').map(str::to_owned).collect())
        .collect())
}

/// The table `name` read from `text`, each row by `row`.
///
/// # Errors
/// Refuses another header, and names the first line that is no row.
pub(super) fn parsed<T>(
    text: &str,
    name: &str,
    header: &str,
    row: impl Fn(&[String]) -> Option<T>,
) -> Result<Vec<T>, String> {
    cells(text, name, header)?
        .iter()
        .enumerate()
        .map(|(index, cells)| {
            row(cells).ok_or_else(|| {
                format!(
                    "{name}: line {} is not a row of `{}`",
                    index + 2,
                    header.replace('\t', " ")
                )
            })
        })
        .collect()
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

    #[test]
    fn only_the_words_asked_for_allow_another_post() {
        for words in ["post again", "Post Again.", " post again! "] {
            assert!(says_post_again(words), "{words}");
        }
        for words in ["", "again", "do not post again", "post again.!", "lift"] {
            assert!(!says_post_again(words), "{words}");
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
        assert_eq!(parse_bound(&text), Ok(rows));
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
                "{ASKED_HEADER}\nq1\t-\tWhich  way?\t/r/1\tquestion\nq2\ts4,s5\tMerge it? go ahead or hold\t/r/1\tquestion\np1\ts6\tSign it.\t/r/1\tperson\n"
            )
        );
        assert_eq!(parse_asked(&text), Ok(asked));
        assert_eq!(parse_asked(""), Ok(Vec::new()));
        assert!(parse_asked("ref\tholds\n").is_err());
        assert!(parse_asked(&format!("{ASKED_HEADER}\nq1\t-\n")).is_err());
    }

    #[test]
    fn answers_are_one_line_cells() {
        let rows = vec![
            Answered::new("/r/1", "q3", "Go ahead:\tmerge\nit first.", "Merge it?"),
            Answered::new("/r/1", "q4", "hold", "Wait?"),
        ];
        assert_eq!(rows[0].answer, "Go ahead: merge it first.");
        let text = render_answered(&rows);
        assert!(text.starts_with(&format!(
            "{ANSWERED_HEADER}\n/r/1\tq3\t-\t-\t-\t-\tGo ahead"
        )));
        assert_eq!(parse_answered(&text), Ok(rows));
        assert!(parse_answered("run\n").is_err());
    }

    #[test]
    fn an_answer_keeps_its_words_and_an_earlier_ledger_is_read() {
        let given = "Go ahead:\tmerge\r\n\nit \\n first.\n";
        let row = Answered::new("/r/1", "q3", given, "Merge it?");
        let text = render_answered(std::slice::from_ref(&row));
        assert_eq!(text.lines().count(), 2, "{text}");
        let read = parse_answered(&text).expect("answered");
        assert_eq!(read[0].words(), given);
        assert!(parse_answered(&text.replace("Go ahead:\\t", "Hold:\\t")).is_err());
        let old = format!("{ANSWERED_HEADER_60}\n/r/1\tq3\t-\t-\t-\t-\tGo on.\tWhy?\n");
        let read = parse_answered(&old).expect("an earlier larch's");
        assert_eq!(read[0].words(), "Go on.");
        assert_eq!((&*read[0].since, &*read[0].scope), ("-", "-"));
        assert_eq!(parse_answered(&render_answered(&read)), Ok(read));
        assert!(parse_answered(&old.replace(ANSWERED_HEADER_60, ANSWERED_HEADER)).is_err());
    }

    #[test]
    fn an_occurrence_is_its_ref_its_time_its_scope_and_the_runs_that_listed_it() {
        let listed = |since: &str, holds: &[&str]| {
            let mut row = row(WaitingKind::Question, "q1", holds, "Go\ton?");
            row.since = since.to_owned();
            row
        };
        let rows = [
            Issued::new("/r/1", &listed("t1", &["a", "b"])),
            Issued::new("/r/2", &listed("t1", &["a", "b"])),
            Issued::new("/r/3", &listed("t2", &[])),
        ];
        assert_eq!(parse_issued(&render_issued(&rows)), Ok(rows.to_vec()));
        for bad in [
            "q1\t\tquestion\t-\t/r\tWhy?",
            "q1\tt\tapproval\t-\t/r\tWhy?",
        ] {
            assert!(parse_issued(&format!("{ISSUED_HEADER}\n{bad}\n")).is_err());
        }
        let first = Occurrence::of(&rows, &listed("t1", &["b", "a"])).expect("the first");
        assert_eq!(first.origin(), "/r/1");
        assert!(first.is("/r/2", "q1", "Go on?"));
        assert!(!first.is("/r/3", "q1", "Go on?"), "asked again");
        assert!(!first.is("/r/2", "q1", "Go on"));
        assert_eq!(Occurrence::of(&rows, &listed("t3", &["a", "b"])), None);
        assert_eq!(Occurrence::of(&rows, &listed("t1", &["a"])), None);
        let asked = |run: &str, holds: &str| {
            let asked = Asked {
                reference: "q1".to_owned(),
                holds: holds.to_owned(),
                question: "Go on?".to_owned(),
                run: run.to_owned(),
                kind: None,
            };
            Occurrence::asked(&rows, &asked, "/loop")
        };
        assert_eq!(asked("/r/2", "a,b"), first);
        let unknown = asked("/r/9", "a,b");
        assert!(unknown.is("/r/9", "q1", "Go on?") && !unknown.is("/r/1", "q1", "Go on?"));
        assert_eq!(asked("/r/2", "a,b,c").origin(), "/loop", "another scope");

        let answer = |since: &str, scope: &str, used: &str| {
            let mut answer = Answered::new("/r/1", "q1", "Yes", "Go on?");
            (answer.since, answer.scope) = (since.to_owned(), scope.to_owned());
            used.clone_into(&mut answer.used);
            answer
        };
        for (since, scope, used, own) in [
            ("t1", "question a,b", "-", true),
            ("t0", "question a,b", "-", false),
            ("t1", "question a", "-", false),
            ("-", "-", "-", true),
            ("-", "-", "t0", false),
            ("-", "-", "t2", true),
        ] {
            assert_eq!(
                first.answered(&answer(since, scope, used)),
                own,
                "{since} {used}"
            );
        }
    }

    #[test]
    fn an_occurrence_shown_redacted_is_the_one_question_it_can_be() {
        let listed = |file: &str| {
            row(
                WaitingKind::Question,
                "q1",
                &["a"],
                &format!("Read /Users/sam/{file}?"),
            )
        };
        let (one, two) = (listed("one.md"), listed("two.md"));
        let public = redact_issue_description_outbound(&one.why).expect("public");
        assert!(public != one.why && shown_as(&two.why, &public));
        assert!(!shown_as(&one.why, &two.why) && !shown_as(&public, &one.why));
        let mut shown = one.clone();
        shown.why.clone_from(&public);
        let own = Issued::new("/r/1", &one);
        let known = Occurrence::of(std::slice::from_ref(&own), &shown).expect("known");
        assert!(known.is("/r/1", "q1", &one.why) && known.is("/r/1", "q1", &public));
        assert!(!known.may_ask("q1", &two.why) && !known.may_ask("q2", &one.why));
        assert!(known.worded(&one.why) && !known.worded(&public));

        // A run that read it from the epic recorded it as shown.
        let both = [own.clone(), Issued::new("/r/3", &shown)];
        for row in [&one, &shown] {
            let known = Occurrence::of(&both, row).expect("one question");
            assert_eq!(known.runs(), ["/r/1", "/r/3"]);
            assert!(known.asks("q1", &one.why) && known.asks("q1", &public));
            assert!(known.worded(&one.why) && !known.worded(&public));
        }
        assert_eq!(Occurrence::of(&both, &two), None, "another question");
        let shown_only = Occurrence::of(&both[1..], &shown).expect("as shown");
        assert!(shown_only.worded(&public));

        let mut rows = vec![own, Issued::new("/r/2", &two)];
        assert_eq!(Occurrence::of(&rows, &shown), None, "either one");
        rows.push(Issued::new("/r/3", &shown));
        let either = Occurrence::of(&rows, &shown).expect("as shown");
        assert_eq!(either.runs(), ["/r/3"]);
        for why in [&one.why, &two.why] {
            assert!(either.may_ask("q1", why) && !either.asks("q1", why));
            assert!(!either.worded(why));
        }
        let exact = Occurrence::of(&rows, &two).expect("its own words");
        assert_eq!(exact.runs(), ["/r/2"]);
        assert!(!exact.may_ask("q1", &one.why) && !exact.may_ask("q1", &public));
    }

    #[test]
    fn answers_md_entries_are_found_by_heading() {
        let text = "#### q3\n\nQuestion: x\n\nAnswer: #### q4\n\n";
        assert!(in_answers_md(text, "q3"));
        assert!(!in_answers_md(text, "q4"));
        assert!(!in_answers_md("## q3\ngo\n", "q3"));
    }
}
