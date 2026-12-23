//! A voter's ballots of one round: their form, and the one check of it that
//! the panel makes of a reviewer's answer and the tally of every file.
//!
//! ```text
//! ## <m>. for <form>: <reason>
//! ## <m>. against: <reason>
//! ## <m>. amend: <reason>
//! fix: <the item as amended, in a line>
//! ```
//!
//! A carriage return is a blank wherever it stands, and a `fix:` line with
//! only blanks is none. A line of any other form is a reason's.

use super::{
    list::{Item, List},
    numbered,
    thread::out,
};
use crate::{
    audit_epic_run::panel::answer::{CLOSE, OPEN, check_head, is_heading},
    implement_epic::panel_answer::{between, clip, count},
};
use std::collections::BTreeSet;

/// What a voter says of one item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Choice {
    /// For the form of this letter.
    For(String),
    Against,
    /// The item as the voter would have it, in a line.
    Amend(String),
}

/// A voter's file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Vote {
    /// `none: <why>`: the voter is out of the round.
    Out,
    /// One ballot for each item of the thread, by the item's number.
    Cast(Vec<(u32, Choice)>),
}

/// The three kinds of ballot.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Kind<'a> {
    For(&'a str),
    Against,
    Amend,
}

impl<'a> Kind<'a> {
    /// The kind a ballot's text names alone, before its first colon.
    fn parse(text: &'a str) -> Option<Self> {
        match text.split_once(':')?.0 {
            "against" => Some(Self::Against),
            "amend" => Some(Self::Amend),
            named => {
                let form = named.strip_prefix("for ")?.trim();
                let word = !form.is_empty() && form.chars().all(char::is_alphanumeric);
                word.then_some(Self::For(form))
            }
        }
    }
}

/// A ballot as it was read: its item, its kind if it has one, and its `fix:`
/// lines that hold something.
struct Read<'a> {
    item: u32,
    kind: Option<Kind<'a>>,
    fixes: Vec<&'a str>,
}

/// The ballots of `lines`, and the faults of the lines that are in none.
fn read<'a>(lines: impl Iterator<Item = &'a str>) -> (Vec<Read<'a>>, Vec<String>) {
    let mut ballots: Vec<Read<'a>> = Vec::new();
    let mut faults = Vec::new();
    for line in lines.map(str::trim_end) {
        if is_heading(line) {
            match numbered(line, "## ") {
                Some((item, text)) => ballots.push(Read {
                    item,
                    kind: Kind::parse(text),
                    fixes: Vec::new(),
                }),
                None => faults.push(format!("a heading that is no ballot: {}", clip(line))),
            }
        } else if line.trim_start().starts_with("none:") {
            faults.push("a none: line among the ballots".to_owned());
        } else if let Some(fix) = line.strip_prefix("fix:").map(str::trim)
            && !fix.is_empty()
        {
            match ballots.last_mut() {
                Some(ballot) => ballot.fixes.push(fix),
                None => faults.push("a fix: line before any ballot".to_owned()),
            }
        }
    }
    (ballots, faults)
}

/// The choice `ballot` makes about `item`, or its faults.
fn choice(ballot: &Read<'_>, item: &Item) -> Result<Choice, Vec<String>> {
    let name = format!("item {}", ballot.item);
    let Some(kind) = ballot.kind else {
        return Err(vec![format!(
            "{name}: a ballot that is none of for <form>:, against: or amend:"
        )]);
    };
    let mut faults = Vec::new();
    if let Kind::For(form) = kind
        && item.form(form).is_none()
    {
        faults.push(format!("{name}: for {form}, a form the item has not"));
    }
    let misplaced = match kind {
        Kind::For(_) => Some("for"),
        Kind::Against => Some("against"),
        Kind::Amend => None,
    };
    match (misplaced, ballot.fixes.as_slice()) {
        (Some(_), []) | (None, [_]) => {}
        (Some(kind), _) => faults.push(format!(
            "{name}: a fix: line under its {kind} ballot, which is no amend"
        )),
        (None, []) => faults.push(format!("{name}: amend with no fix: line")),
        (None, _) => faults.push(format!("{name}: a second fix: line")),
    }
    if !faults.is_empty() {
        return Err(faults);
    }
    Ok(match kind {
        Kind::For(form) => Choice::For(form.to_owned()),
        Kind::Against => Choice::Against,
        Kind::Amend => Choice::Amend(ballot.fixes.concat()),
    })
}

/// The ballots read, checked against the items and forms of `thread`.
fn checked(
    (ballots, mut faults): (Vec<Read<'_>>, Vec<String>),
    thread: &List,
) -> Result<Vec<(u32, Choice)>, Vec<String>> {
    let mut choices = Vec::new();
    let mut seen = BTreeSet::new();
    let mut twice = BTreeSet::new();
    for ballot in &ballots {
        let number = ballot.item;
        let Some(item) = thread.item(number) else {
            faults.push(format!(
                "a ballot for item {number}, which the thread has not"
            ));
            continue;
        };
        if !seen.insert(number) && twice.insert(number) {
            faults.push(format!("two ballots for item {number}"));
        }
        match choice(ballot, item) {
            Ok(choice) => choices.push((number, choice)),
            Err(more) => faults.extend(more),
        }
    }
    faults.extend(
        thread
            .items
            .iter()
            .filter(|item| !seen.contains(&item.number))
            .map(|item| format!("no ballot for item {}", item.number)),
    );
    if faults.is_empty() {
        Ok(choices)
    } else {
        Err(faults)
    }
}

/// Read a voter's file of the round of `thread`.
///
/// # Errors
/// Names every fault of its ballots.
pub fn vote(text: &str, thread: &List) -> Result<Vote, Vec<String>> {
    let text = text.replace('\r', " ");
    match out(&text) {
        Some("") => Err(vec![
            "a none: line with no why: a voter out has none: <why> as its file's sole line"
                .to_owned(),
        ]),
        Some(_) => Ok(Vote::Out),
        None => checked(read(text.lines()), thread).map(Vote::Cast),
    }
}

/// `for: <a>   against: <b>   amend: <c>`.
fn vote_counts(line: &str) -> Option<[u32; 3]> {
    match line.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["for:", given, "against:", against, "amend:", amend] => {
            Some([count(given)?, count(against)?, count(amend)?])
        }
        _ => None,
    }
}

/// The text of the vote file a valid `answer` gives: the staged `head` whole,
/// then the ballots. Text before the first ballot and the counts are dropped.
///
/// # Errors
/// Names every fault of the form, separated by `; `.
pub fn vote_text(answer: &str, head: &str, shipped: bool, thread: &List) -> Result<String, String> {
    let answer = answer.replace('\r', " ");
    let lines = between(&answer, OPEN, CLOSE)?;
    check_head(lines[0], head, shipped)?;
    let Some((last, body)) = lines[1..].split_last() else {
        return Err("no counts line: the answer ends at its head line".to_owned());
    };
    let counts = vote_counts(last);
    // Without a counts line, the last line is the ballots' own.
    let body = if counts.is_some() { body } else { &lines[1..] };
    let read = read(body.iter().copied());
    let kinds = |is: fn(Kind<'_>) -> bool| {
        let of_kind = read.0.iter().filter(|ballot| ballot.kind.is_some_and(is));
        u32::try_from(of_kind.count()).unwrap_or(u32::MAX)
    };
    let cast = [
        kinds(|kind| matches!(kind, Kind::For(_))),
        kinds(|kind| kind == Kind::Against),
        kinds(|kind| kind == Kind::Amend),
    ];
    let mut faults = checked(read, thread).err().unwrap_or_default();
    match counts {
        Some(given) if given == cast => {}
        Some([given_for, given_against, given_amend]) => {
            let [cast_for, cast_against, cast_amend] = cast;
            faults.push(format!(
                "the counts say {given_for} for, {given_against} against and {given_amend} amend, the ballots {cast_for}, {cast_against} and {cast_amend}"
            ));
        }
        None => faults.push(format!(
            "no counts line: the answer's last line is `{}`, not `for: <a>   against: <b>   amend: <c>`",
            clip(last.trim_end())
        )),
    }
    if !faults.is_empty() {
        return Err(faults.join("; "));
    }
    let mut file = format!("head: {head}\n");
    for line in body.iter().skip_while(|line| !is_heading(line)) {
        file.push_str(line.trim_end());
        file.push('\n');
    }
    file.truncate(file.trim_end().len());
    file.push('\n');
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::{CLOSE, Choice, List, OPEN, Vote, vote, vote_text};

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    fn thread() -> List {
        List::parse(
            "# Round 2 of the vote\n\n## 1. Cut the poll\nprior: none\nform a: wait\nform b (codex, round 1): 180k\n\n## 3. Drain\nprior: none\nform a: drain\nballots in round 1:\n- codex: amend: late\n  fix: 180k\n",
        )
    }

    fn faults(text: &str) -> Vec<String> {
        vote(text, &thread()).expect_err(text)
    }

    #[test]
    fn a_ballot_of_each_kind_is_read_with_its_reason_over_lines() {
        let text = "head: 0123456\n\n## 1. for b: it holds\r\nat a: b too\r\n## 3. amend: late\r\n fix: a reason's\r\nfix: \r\nfix: drain: at 160k \r\n";
        assert_eq!(
            vote(text, &thread()),
            Ok(Vote::Cast(vec![
                (1, Choice::For("b".to_owned())),
                (3, Choice::Amend("drain: at 160k".to_owned())),
            ]))
        );
        assert_eq!(
            vote("## 3. against: no\n## 1. against: no\n", &thread()),
            Ok(Vote::Cast(vec![(3, Choice::Against), (1, Choice::Against)]))
        );
    }

    #[test]
    fn a_voter_out_has_its_reason_as_the_files_sole_line() {
        for text in ["none: timed out after 900s", "\r\n none: down\r\n\r\n"] {
            assert_eq!(vote(text, &thread()), Ok(Vote::Out), "{text:?}");
        }
        for text in ["none:", "none: \r\n", "none:\r\r\n\r\n"] {
            assert_eq!(
                faults(text),
                ["a none: line with no why: a voter out has none: <why> as its file's sole line"],
                "{text:?}"
            );
        }
    }

    #[test]
    fn every_fault_of_a_ballot_is_a_line_of_its_own() {
        let three = "## 3. against: no\n";
        for (one, want) in [
            (
                "## 1. for a: x\n## 2. for a: x\n",
                "a ballot for item 2, which the thread has not",
            ),
            (
                "## 1. for a: x\n## 1. against: x\n## 1. for a: x\n",
                "two ballots for item 1",
            ),
            ("", "no ballot for item 1"),
            ("## 1. for c: x\n", "item 1: for c, a form the item has not"),
            ("## 1. for B: x\n", "item 1: for B, a form the item has not"),
            ("## 1. amend: x\n", "item 1: amend with no fix: line"),
            (
                "## 1. amend: x\r\nfix: \r\n",
                "item 1: amend with no fix: line",
            ),
            (
                "## 1. amend: x\nfix: a\nfix: b\n",
                "item 1: a second fix: line",
            ),
            (
                "## 1. for a: x\nfix: y\n",
                "item 1: a fix: line under its for ballot, which is no amend",
            ),
            (
                "## 1. against: x\nfix: y\n",
                "item 1: a fix: line under its against ballot, which is no amend",
            ),
            ("fix: y\n## 1. for a: x\n", "a fix: line before any ballot"),
            (
                "## 1. for a: x\nnone: down\n",
                "a none: line among the ballots",
            ),
            (
                "## 1. for a: x\r\nnone:\r\n",
                "a none: line among the ballots",
            ),
            (
                "## 1. for a: x\n## Notes\n",
                "a heading that is no ballot: ## Notes",
            ),
        ] {
            assert_eq!(faults(&format!("{one}{three}")), [want], "{one:?}");
        }
        for kind in [
            "for a | amend: x",
            "for a, b: x",
            "for: x",
            "for a",
            "Against: x",
            "against | amend: x",
            "keep: x",
        ] {
            assert_eq!(
                faults(&format!("## 1. {kind}\n{three}")),
                ["item 1: a ballot that is none of for <form>:, against: or amend:"],
                "{kind}"
            );
        }
    }

    #[test]
    fn a_reviewers_answer_is_written_with_its_head_and_no_counts() {
        let answer = |body: &str| format!("Read.\r\n{OPEN}\r\n{body}\r\n{CLOSE}\r\n");
        let text = |body: &str| vote_text(&answer(body), HEAD, false, &thread());
        let ballots = "## 1. for b: it holds\r\n\r\n## 3. amend: late\r\nfix: 160k";
        assert_eq!(
            text(&format!(
                "head: 0123456\r\nMy vote.\r\n{ballots}\r\n\r\nfor: 1   against: 0   amend: 1"
            )),
            Ok(format!(
                "head: {HEAD}\n## 1. for b: it holds\n\n## 3. amend: late\nfix: 160k\n"
            ))
        );
        for (body, why) in [
            (
                format!("head: 0123456\n{ballots}\nfor: 2 against: 0 amend: 1"),
                "the counts say 2 for, 0 against and 1 amend, the ballots 1, 0 and 1",
            ),
            (
                format!("head: 0123456\n{ballots}"),
                "no counts line: the answer's last line is `fix: 160k`, not `for: <a>   against: <b>   amend: <c>`",
            ),
            (
                "head: 0123456\nnone: I can't\nfor: 0 against: 0 amend: 0".to_owned(),
                "a none: line among the ballots; no ballot for item 1; no ballot for item 3",
            ),
            (
                format!("head: 7654321\n{ballots}\nfor: 1 against: 0 amend: 1"),
                &format!("head 7654321 is not the staged one, {HEAD}"),
            ),
            (
                "head: 0123456".to_owned(),
                "no counts line: the answer ends at its head line",
            ),
        ] {
            assert_eq!(text(&body), Err(why.to_owned()));
        }
    }
}
