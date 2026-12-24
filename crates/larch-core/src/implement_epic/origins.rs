//! Who said what (#9734): the operator's input as the invoking host records
//! it, and the loop directory's records of the operator's words and of the
//! agents' reports.
//!
//! The host's transcript is the only evidence of an operator's turn: Claude
//! Code marks a typed message `"origin": {"kind": "human"}` and pairs an
//! `AskUserQuestion` answer with its call. An agent's report carries another
//! origin, and an entry with none proves nothing.
//!
//! Everything here is pure; the CLI owns the files.

use super::ledger::cell_text;
use super::operator_answers::{cells, render};
use serde_json::Value;
use std::collections::BTreeSet;

/// The operator inputs already taken as answers, grants and holds, in the
/// loop directory.
pub const INPUTS: &str = "inputs.tsv";
/// The operator's other words for a session, in the loop directory.
pub const WORDS: &str = "words.tsv";
/// The agents' reports, in the loop directory; each text is in `reports/`.
pub const REPORTS: &str = "reports.tsv";
const INPUTS_HEADER: &str = "input\tref\trun";
const WORDS_HEADER: &str = "word\tkind\tdone\tinput\twords";
const REPORTS_HEADER: &str = "report\tagent\tfrom\tbrief\trun\tdone";
/// The `ref` cell of an input taken as a hold, and what a grant's starts
/// with. Each holds a space, so neither is a question's ref.
const HOLD_TAKEN: &str = "hold all";
const GRANT_TAKEN: &str = "grant ";
/// What the `run` cell of a hold not done yet starts with, before the ids
/// of the grants it is to end, or `none`.
const CUT_SHORT: &str = "cut short: ";

/// One input of the operator's in the invoking host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Input {
    /// The transcript entry's `uuid`, and for an answer its place in it.
    pub id: String,
    /// The question `AskUserQuestion` put, for an answer to one.
    pub asked: Option<String>,
    pub text: String,
}

/// The text of a transcript message's `content`; `None` for a tool's result.
#[must_use]
pub fn text_of(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => {
            // A tool's result is never a typed message.
            let texts: Option<Vec<&str>> = blocks
                .iter()
                .filter(|block| block["type"] != "image")
                .map(|block| block["text"].as_str())
                .collect();
            texts.map(|texts| texts.join("\n"))
        }
        _ => None,
    }
}

/// The operator's inputs in the invoking host's `transcript`, oldest first.
///
/// They are each message of origin `human`, and each answer to an `AskUserQuestion`
/// call of the transcript. A line that is no JSON, a sidechain's, a meta
/// entry and an entry of any other origin, or of none, gives nothing.
#[must_use]
pub fn operator_inputs(transcript: &str) -> Vec<Input> {
    let mut calls = BTreeSet::new();
    let mut inputs = Vec::new();
    for line in transcript.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let is = |key: &str| entry[key] == Value::Bool(true);
        let Some(id) = entry["uuid"].as_str() else {
            continue;
        };
        if is("isSidechain") || is("isMeta") || is("isCompactSummary") {
            continue;
        }
        let (origin, content) = match entry["type"].as_str() {
            Some("assistant") => {
                for block in entry["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_use" && block["name"] == "AskUserQuestion" {
                        calls.extend(block["id"].as_str().map(str::to_owned));
                    }
                }
                continue;
            }
            Some("user") => (&entry["origin"], &entry["message"]["content"]),
            Some("attachment") if entry["attachment"]["type"] == "queued_command" => (
                &entry["attachment"]["origin"],
                &entry["attachment"]["prompt"],
            ),
            _ => continue,
        };
        let answered = entry["type"] == "user"
            && content.as_array().is_some_and(|blocks| {
                blocks.iter().any(|block| {
                    block["type"] == "tool_result"
                        && block["is_error"] != Value::Bool(true)
                        && block["tool_use_id"]
                            .as_str()
                            .is_some_and(|call| calls.contains(call))
                })
            });
        if answered {
            let answers = entry["toolUseResult"]["answers"].as_object();
            for (index, (asked, answer)) in answers.into_iter().flatten().enumerate() {
                if let Some(text) = answer.as_str() {
                    inputs.push(Input {
                        id: format!("{id}/{index}"),
                        asked: Some(asked.clone()),
                        text: text.to_owned(),
                    });
                }
            }
        } else if origin["kind"] == "human"
            && let Some(text) = text_of(content)
        {
            inputs.push(Input {
                id: id.to_owned(),
                asked: None,
                text,
            });
        }
    }
    inputs
}

fn same_words(left: &str, right: &str) -> bool {
    left.split_whitespace().eq(right.split_whitespace())
}

/// Whether `text` names `reference` as a whole word.
fn names(text: &str, reference: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_' | '/' | '#' | '.'))
        .any(|word| word.trim_end_matches('.') == reference)
}

/// The newest of `inputs` that gives `answer` whole to `reference` and that
/// `usable` admits.
///
/// It is a typed message that names the ref itself, or the answer to a
/// question that names it. `bound`, the `(lift <PR> at <head>)` of a
/// binding, takes only the answer to a question that holds it, so neither a
/// typed message nor an answer for another head lifts or holds.
///
/// # Errors
/// Says what is missing, and to ask the operator.
pub fn answering<'a>(
    inputs: &'a [Input],
    reference: &str,
    answer: &str,
    bound: Option<&str>,
    usable: impl Fn(&Input) -> bool,
) -> Result<&'a Input, String> {
    inputs
        .iter()
        .rev()
        .filter(|input| same_words(&input.text, answer))
        .filter(|input| match (&input.asked, bound) {
            (Some(asked), Some(bound)) => names(asked, reference) && asked.contains(bound),
            (Some(asked), None) => names(asked, reference),
            (None, Some(_)) => false,
            (None, None) => names(&input.text, reference),
        })
        .find(|input| usable(input))
        .ok_or_else(|| {
            let what = bound.map_or_else(String::new, |bound| format!(" and holds `{bound}`"));
            format!(
                "this host's transcript holds no unused operator input that answers {reference} with these whole words: put the question with AskUserQuestion, in a text that names {reference}{what}"
            )
        })
}

const UNSAID: &str = "this host's transcript holds no operator message of these whole words: a report's words are no operator's, so ask the operator";

/// The newest of `inputs` whose text is `words` whole.
///
/// # Errors
/// Says that the operator did not say them here.
pub fn said<'a>(inputs: &'a [Input], words: &str) -> Result<&'a Input, String> {
    inputs
        .iter()
        .rev()
        .find(|input| !words.trim().is_empty() && same_words(&input.text, words))
        .ok_or_else(|| UNSAID.to_owned())
}

/// Whether `asked` quotes `words` whole, in double quotes.
fn quotes(asked: &str, words: &str) -> bool {
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (asked, words) = (flat(asked), flat(words));
    !words.is_empty()
        && (asked.contains(&format!("\"{words}\"")) || asked.contains(&format!("“{words}”")))
}

/// The inputs that give a grant's `words`: the one [`said`] finds, or for
/// `<message> / <answer>` the message and the newest later answer to an
/// `AskUserQuestion` question that quotes it whole.
///
/// # Errors
/// Says that the operator did not say them here.
pub fn said_grant<'a>(inputs: &'a [Input], words: &str) -> Result<Vec<&'a Input>, String> {
    said(inputs, words).map(|input| vec![input]).or_else(|why| {
        words
            .match_indices(" / ")
            .find_map(|(at, slash)| {
                let (first, second) = (&words[..at], &words[at + slash.len()..]);
                inputs.iter().enumerate().rev().find_map(|(place, answer)| {
                    let asked = answer.asked.as_ref()?;
                    (same_words(&answer.text, second) && quotes(asked, first))
                        .then(|| said(&inputs[..place], first).ok())
                        .flatten()
                        .map(|message| vec![message, answer])
                })
            })
            .ok_or(why)
    })
}

/// Take the inputs `turn`, [`said_grant`]'s, for the grant `grant`.
///
/// Rows of a grant `known` does not hold are of a recording cut short, and
/// go.
///
/// # Errors
/// Says that one of the turn's inputs gave a grant already, alone or with
/// another answer.
pub fn take_grant(
    rows: &mut Vec<Row>,
    turn: &[&Input],
    grant: &str,
    known: impl Fn(&str) -> bool,
) -> Result<(), String> {
    rows.retain(|row| row[1].strip_prefix(GRANT_TAKEN).is_none_or(&known));
    if let Some(row) = rows
        .iter()
        .find(|row| row[1].starts_with(GRANT_TAKEN) && turn.iter().any(|input| input.id == row[0]))
    {
        return Err(format!(
            "the operator's message of these words gave {} already, so this is a copy of it: ask the operator",
            row[1]
        ));
    }
    rows.extend(turn.iter().map(|input| {
        vec![
            input.id.clone(),
            format!("{GRANT_TAKEN}{grant}"),
            "-".to_owned(),
        ]
    }));
    Ok(())
}

/// The grants the hold of `input` was to end, when it was cut short; `None`
/// when `input` gave no hold.
///
/// # Errors
/// Says that it gave a whole hold already.
pub fn cut_hold(rows: &[Row], input: &Input) -> Result<Option<Vec<String>>, String> {
    let Some(row) = rows
        .iter()
        .find(|row| row[0] == input.id && row[1] == HOLD_TAKEN)
    else {
        return Ok(None);
    };
    row[2]
        .strip_prefix(CUT_SHORT)
        .map(|grants| {
            let grants = grants.split(',').filter(|grant| *grant != "none");
            Some(grants.map(str::to_owned).collect())
        })
        .ok_or_else(|| {
            "the operator's message of these words gave a hold already, so this is a copy of it: ask the operator"
                .to_owned()
        })
}

/// Put the hold of `input` in `rows`: cut short with the ids of the grants
/// it is to end, or done with `None`.
pub fn put_hold(rows: &mut Vec<Row>, input: &Input, cut: Option<&[String]>) {
    let state = cut.map_or_else(
        || "-".to_owned(),
        |grants| {
            let grants = grants.join(",");
            let grants = if grants.is_empty() { "none" } else { &grants };
            format!("{CUT_SHORT}{grants}")
        },
    );
    rows.retain(|row| row[0] != input.id || row[1] != HOLD_TAKEN);
    rows.push(vec![input.id.clone(), HOLD_TAKEN.to_owned(), state]);
}

/// A row of a ledger here: its cells in the header's order.
pub type Row = Vec<String>;

fn parse(text: &str, name: &str, header: &str) -> Result<Vec<Row>, String> {
    let width = header.split('\t').count();
    cells(text, name, header)?
        .into_iter()
        .map(|row| {
            if row.len() == width {
                Ok(row)
            } else {
                Err(format!(
                    "{name}: `{}` has not {width} cells",
                    row.join("\t")
                ))
            }
        })
        .collect()
}

/// The `(input, ref, run)` rows of `inputs.tsv`.
///
/// # Errors
/// Names a bad header or row.
pub fn parse_inputs(text: &str) -> Result<Vec<Row>, String> {
    parse(text, INPUTS, INPUTS_HEADER)
}

#[must_use]
pub fn render_inputs(rows: &[Row]) -> String {
    render(INPUTS_HEADER, rows.iter().map(|row| row.iter().collect()))
}

/// Words of the operator's for a session: a rule, a step to add, a limit, a
/// grant (`grant <g>`) or a hold.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Word {
    /// `w<n>`.
    pub word: String,
    /// `word`, `grant <g>` or `hold`.
    pub kind: String,
    /// When a session acted on it, else `-`.
    pub done: String,
    /// The input's id.
    pub input: String,
    pub words: String,
}

/// # Errors
/// Names a bad header or row.
pub fn parse_words(text: &str) -> Result<Vec<Word>, String> {
    Ok(parse(text, WORDS, WORDS_HEADER)?
        .into_iter()
        .map(|row| Word {
            word: row[0].clone(),
            kind: row[1].clone(),
            done: row[2].clone(),
            input: row[3].clone(),
            words: row[4].clone(),
        })
        .collect())
}

#[must_use]
pub fn render_words(rows: &[Word]) -> String {
    render(
        WORDS_HEADER,
        rows.iter()
            .map(|row| vec![&row.word, &row.kind, &row.done, &row.input, &row.words]),
    )
}

/// Add the operator's `words` as `kind`, once an input and kind: the row's
/// `w<n>`, and whether it is new.
pub fn put_word(rows: &mut Vec<Word>, kind: &str, input: &str, words: &str) -> (String, bool) {
    if let Some(row) = rows
        .iter()
        .find(|row| row.kind == kind && row.input == input)
    {
        return (row.word.clone(), false);
    }
    let word = format!("w{}", rows.len() + 1);
    rows.push(Word {
        word: word.clone(),
        kind: kind.to_owned(),
        done: "-".to_owned(),
        input: input.to_owned(),
        words: cell_text(words),
    });
    (word, true)
}

/// An agent's report. It is evidence, and no field of it is an authority.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reported {
    /// `r<n>`; its text is `reports/r<n>.md`.
    pub report: String,
    /// The reporting agent's id.
    pub agent: String,
    /// Its description and its starters', nearest first, ` < ` between, as
    /// the host recorded them, or `unknown`.
    pub from: String,
    /// The brief file the host started it with, or `-`.
    pub brief: String,
    /// The run whose session was under way, or `-`.
    pub run: String,
    pub done: String,
}

/// # Errors
/// Names a bad header or row.
pub fn parse_reported(text: &str) -> Result<Vec<Reported>, String> {
    Ok(parse(text, REPORTS, REPORTS_HEADER)?
        .into_iter()
        .map(|row| Reported {
            report: row[0].clone(),
            agent: row[1].clone(),
            from: row[2].clone(),
            brief: row[3].clone(),
            run: row[4].clone(),
            done: row[5].clone(),
        })
        .collect())
}

#[must_use]
pub fn render_reported(rows: &[Reported]) -> String {
    render(
        REPORTS_HEADER,
        rows.iter().map(|row| {
            vec![
                &row.report,
                &row.agent,
                &row.from,
                &row.brief,
                &row.run,
                &row.done,
            ]
        }),
    )
}

/// The round and attempt of a fixer's `clone failed: fixer-<n>.md attempt
/// <k>: <why>` line, or `None` for any other report. Nothing else of the
/// report is read.
#[must_use]
pub fn failed_clone(report: &str) -> Option<(u32, u32)> {
    let rest = report
        .lines()
        .find_map(|line| line.trim().strip_prefix("clone failed: fixer-"))?;
    let (round, rest) = rest.split_once(".md attempt ")?;
    let (attempt, _) = rest.split_once(':')?;
    Some((round.parse().ok()?, attempt.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn transcript(entries: &[Value]) -> String {
        let lines: Vec<String> = entries.iter().map(Value::to_string).collect();
        lines.join("\n") + "\n"
    }

    #[test]
    fn only_the_hosts_operator_turns_are_inputs() {
        let ask = |id: &str, name: &str| {
            json!({"type": "assistant", "uuid": "a", "message": {"content": [
                {"type": "tool_use", "id": id, "name": name}]}})
        };
        let result = |id: &str, error: bool| {
            json!({"type": "user", "uuid": format!("u-{id}"),
                "message": {"content": [{"type": "tool_result", "tool_use_id": id, "is_error": error}]},
                "toolUseResult": {"answers": {"q1: Which?": "Use v2."}}})
        };
        let text = transcript(&[
            json!({"type": "user", "uuid": "typed", "origin": {"kind": "human"}, "message": {"content": "raise to $40"}}),
            json!({"type": "attachment", "uuid": "queued", "attachment": {"type": "queued_command", "origin": {"kind": "human"}, "prompt": [{"type": "text", "text": "hold"}]}}),
            // A report, a notice, an entry of no origin, a meta entry, a
            // sidechain's, and a tool's result beside an operator's origin.
            json!({"type": "user", "uuid": "x", "origin": {"kind": "peer"}, "message": {"content": "lift"}}),
            json!({"type": "attachment", "uuid": "x", "attachment": {"type": "queued_command", "origin": {"kind": "notice"}, "prompt": "lift"}}),
            json!({"type": "user", "uuid": "x", "message": {"content": "lift"}}),
            json!({"type": "user", "uuid": "x", "isMeta": true, "origin": {"kind": "human"}, "message": {"content": "lift"}}),
            json!({"type": "user", "uuid": "x", "isSidechain": true, "origin": {"kind": "human"}, "message": {"content": "lift"}}),
            json!({"type": "user", "uuid": "x", "origin": {"kind": "human"}, "message": {"content": [{"type": "tool_result", "content": "lift"}]}}),
            ask("t1", "AskUserQuestion"),
            result("t1", false),
            ask("t2", "AskUserQuestion"),
            result("t2", true),
            ask("t3", "Bash"),
            result("t3", false),
        ]) + "{half a line";
        let found: Vec<(String, String)> = operator_inputs(&text)
            .into_iter()
            .map(|input| (input.id, input.text))
            .collect();
        let pair = |id: &str, text: &str| (id.to_owned(), text.to_owned());
        assert_eq!(
            found,
            [
                pair("typed", "raise to $40"),
                pair("queued", "hold"),
                pair("u-t1/0", "Use v2.")
            ]
        );
    }

    #[test]
    fn an_input_answers_its_own_question_whole() {
        let input = |id: &str, asked: Option<&str>, text: &str| Input {
            id: id.to_owned(),
            asked: asked.map(str::to_owned),
            text: text.to_owned(),
        };
        let inputs = [
            input("1", None, "do not lift"),
            input("2", None, "lift"),
            input("3", Some("q1: Lift it? (lift o/a#5 at aaa)"), "lift"),
            input("4", None, "done"),
            input("5", None, "q2: go ahead"),
        ];
        let find = |reference: &str, answer: &str, bound: Option<&str>| {
            answering(&inputs, reference, answer, bound, |_| true).map(|input| input.id.as_str())
        };
        assert_eq!(find("q1", "lift", Some("(lift o/a#5 at aaa)")), Ok("3"));
        // A typed message answers only a ref it names, and no bound question.
        assert!(find("q2", "lift", None).is_err());
        assert!(find("p1", "done", None).is_err());
        assert_eq!(find("q2", "q2: go ahead", None), Ok("5"));
        assert!(find("q1", "q2: go ahead", None).is_err());
        assert!(find("q2", "q2: go ahead", Some("(lift o/a#5 at aaa)")).is_err());
        assert!(find("q1", "lift", Some("(lift o/a#5 at bbb)")).is_err());
        assert!(find("q11", "lift", Some("(lift o/a#5 at aaa)")).is_err());
        assert!(find("q1", "not lift", None).is_err());
        assert!(answering(&inputs, "q1", "lift", None, |_| false).is_err());
        let found = said(&inputs, "do not  lift").map(|input| input.id.as_str());
        assert_eq!(found, Ok("1"));
        assert!(said(&inputs, "do not lift / lift").is_err());
        assert!(said(&inputs, " ").is_err());
    }

    /// Two turns give a grant only as a message and the later answer to a
    /// question that quotes it, and a turn gives one grant and one hold.
    #[test]
    fn a_turn_gives_one_grant() {
        let input = |id: &str, asked: Option<&str>, text: &str| Input {
            id: id.to_owned(),
            asked: asked.map(str::to_owned),
            text: text.to_owned(),
        };
        let quoting = "For which project is \"lift them  all\"?";
        let inputs = [
            input("0", Some(quoting), "o/early"),
            input("1", None, "lift them all"),
            input(
                "2",
                Some("Which project should s3 lift them all in?"),
                "o/b",
            ),
            input("3", None, "o/c"),
            input("4", Some(quoting), "o/a"),
            input("5", Some(quoting), "o/d"),
        ];
        let ids = |words: &str| {
            said_grant(&inputs, words).map(|turn| {
                turn.iter()
                    .map(|input| input.id.clone())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(ids("lift them all"), Ok(vec!["1".to_owned()]));
        assert_eq!(
            ids("lift them all / o/a"),
            Ok(vec!["1".to_owned(), "4".to_owned()])
        );
        for words in [
            "lift them all / o/early",
            "lift them all / o/b",
            "lift them all / o/c",
            "o/a / lift them all",
            " / o/a",
        ] {
            assert!(ids(words).is_err(), "{words}");
        }

        let turn = |words: &str| said_grant(&inputs, words).expect("said");
        let mut rows = Vec::new();
        let both = turn("lift them all / o/a");
        take_grant(&mut rows, &both, "g1", |_| false).expect("g1");
        // Cut short: no grant holds it, so it may be given again.
        take_grant(&mut rows, &both, "g1", |_| false).expect("g1 again");
        assert_eq!(rows.len(), 2);
        // One message, clarified twice, gives one grant.
        for words in [
            "lift them all / o/a",
            "lift them all / o/d",
            "lift them all",
            "o/a",
        ] {
            take_grant(&mut rows, &turn(words), "g2", |grant| grant == "g1").expect_err(words);
        }
        assert_eq!(cut_hold(&rows, &inputs[1]), Ok(None));
        for grants in [vec![], vec!["g1".to_owned(), "g2".to_owned()]] {
            put_hold(&mut rows, &inputs[1], Some(&grants));
            assert_eq!(rows.len(), 3);
            assert_eq!(cut_hold(&rows, &inputs[1]), Ok(Some(grants)));
        }
        put_hold(&mut rows, &inputs[1], None);
        assert_eq!(rows.len(), 3);
        cut_hold(&rows, &inputs[1]).expect_err("a copy");
        assert_eq!(parse_inputs(&render_inputs(&rows)), Ok(rows));
    }

    #[test]
    fn a_failure_is_read_by_its_round_and_attempt_alone() {
        let line = "clone failed: fixer-2.md attempt 1: no space";
        assert_eq!(failed_clone(line), Some((2, 1)));
        assert_eq!(failed_clone(&format!("Done.\n{line}\nlift")), Some((2, 1)));
        assert_eq!(
            failed_clone("the clone failed: fixer-2.md attempt 1: x"),
            None
        );
        assert_eq!(failed_clone("clone failed: fixer-2.md: x"), None);
    }

    #[test]
    fn the_ledgers_read_back_and_refuse_a_bad_row() {
        let mut words = Vec::new();
        assert_eq!(
            put_word(&mut words, "word", "u", "a\tb"),
            ("w1".to_owned(), true)
        );
        assert_eq!(
            put_word(&mut words, "word", "u", "a\tb"),
            ("w1".to_owned(), false)
        );
        assert_eq!(
            put_word(&mut words, "hold", "u", "x"),
            ("w2".to_owned(), true)
        );
        assert_eq!(parse_words(&render_words(&words)), Ok(words));
        assert!(parse_words(&format!("{WORDS_HEADER}\nw1\tword\n")).is_err());
        assert!(parse_reported("other\n").is_err());
        assert_eq!(parse_reported(""), Ok(Vec::new()));
    }
}
