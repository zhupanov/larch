//! The form of a review's answer, and the review file written from it.

use super::SHIPPED_LINE;
use crate::implement_epic::panel_answer::{between, clip, count, plain};

/// The line an answer opens with.
pub const OPEN: &str = "<<<AUDIT-EPIC-RUN-ANSWER";
/// The line an answer closes with.
pub const CLOSE: &str = "AUDIT-EPIC-RUN-ANSWER>>>";
/// What a finding may be, each named alone.
const KINDS: [&str; 3] = ["bug", "quality", "cost"];
const NONE: &str = "result: none";

/// The text of the review file a valid `answer` gives: the staged `head`
/// whole, the [`SHIPPED_LINE`] when the tree was the `shipped` one, then the
/// findings. Text outside a finding is dropped.
///
/// # Errors
/// Names every fault of the form, separated by `; `.
pub fn review_text(answer: &str, head: &str, shipped: bool) -> Result<String, String> {
    let (body, last, counts) = split(answer, head, shipped, |last| {
        last.trim_end().strip_prefix("findings:").map(str::trim)
    })?;
    let mut faults = Vec::new();
    let headings: Vec<&str> = body
        .iter()
        .copied()
        .filter(|line| is_heading(line))
        .collect();
    for (index, line) in headings.iter().enumerate() {
        faults.extend(heading_fault(line, index + 1));
    }
    let none = body.iter().any(|line| line.trim() == NONE);
    if none && !headings.is_empty() {
        faults.push(format!("`{NONE}` beside a finding"));
    } else if !none && headings.is_empty() {
        faults.push(format!("no finding, and no line `{NONE}`"));
    }
    match counts {
        Some(given) if count(given).is_some_and(|n| usize::try_from(n) == Ok(headings.len())) => {}
        Some(given) => faults.push(format!(
            "the counts line says {} findings, the headings {}",
            clip(given),
            headings.len()
        )),
        None => faults.push(format!(
            "no counts line: the answer's last line is `{}`, not `findings: <n>`",
            clip(last)
        )),
    }
    if !faults.is_empty() {
        return Err(faults.join("; "));
    }
    let mut file = vec![format!("head: {head}")];
    if shipped {
        file.push(SHIPPED_LINE.to_owned());
    }
    let findings = body.iter().skip_while(|line| !is_heading(line));
    file.extend(findings.map(|line| (*line).to_owned()));
    let mut text = file.join("\n").trim_end().to_owned();
    text.push('\n');
    Ok(text)
}

/// The lines of `answer` after its head line and before its counts line, its
/// last line, and what `counts` reads in that one. Without a counts line, the
/// last line is the body's own.
pub(in crate::audit_epic_run) fn split<'a, C>(
    answer: &'a str,
    head: &str,
    shipped: bool,
    counts: impl FnOnce(&'a str) -> Option<C>,
) -> Result<(Vec<&'a str>, &'a str, Option<C>), String> {
    let mut body = between(answer, OPEN, CLOSE)?;
    check_head(body.remove(0), head, shipped)?;
    let Some(last) = body.last().copied() else {
        return Err("no counts line: the answer ends at its head line".to_owned());
    };
    let counts = counts(last);
    if counts.is_some() {
        body.pop();
    }
    Ok((body, last, counts))
}

/// A level-2 heading, which in an answer is always a finding's.
pub(in crate::audit_epic_run) fn is_heading(line: &str) -> bool {
    line == "##" || line.starts_with("## ")
}

fn check_head(line: &str, head: &str, shipped: bool) -> Result<(), String> {
    let Some(given) = line.strip_prefix("head:").map(str::trim) else {
        return Err(format!(
            "no head line: the answer's first line is `{}`",
            clip(line)
        ));
    };
    if given == head || (!shipped && given.len() >= 7 && head.starts_with(given)) {
        Ok(())
    } else {
        Err(format!(
            "head {} is not the staged one, {head}",
            clip(given)
        ))
    }
}

/// What is wrong with a finding's heading, `## <want>. <kind>: <text>`.
fn heading_fault(line: &str, want: usize) -> Option<String> {
    let parsed = line
        .strip_prefix("## ")
        .and_then(|rest| rest.split_once(". "))
        .and_then(|(number, rest)| Some((plain(number)?, rest)));
    let Some((number, rest)) = parsed else {
        return Some(format!("a heading that is no finding: `{}`", clip(line)));
    };
    if usize::try_from(number) != Ok(want) {
        return Some(format!("finding {number} is out of turn: want {want}"));
    }
    let kind = rest.split_once(':');
    match kind {
        Some((kind, text)) if KINDS.contains(&kind) => text
            .trim()
            .is_empty()
            .then(|| format!("finding {number} says nothing")),
        _ => Some(format!(
            "finding {number} is of no one kind (bug, quality, cost): `{}`",
            clip(line)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{CLOSE, OPEN, review_text};

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const SHIPPED: &str = "shipped:58.2.0:abcdef0123456789";

    fn answer(body: &str) -> String {
        format!("I read both skills.\n{OPEN}\n{body}\n{CLOSE}\nDone.\n")
    }

    #[test]
    fn a_review_keeps_the_whole_head_and_its_findings_alone() {
        let body = "\r\nhead: 0123456\r\n\r\n## 1. bug: it stalls\r\nwhere: a.rs:1\r\n\r\n## 2. cost: it polls\r\nfix: wait\r\n\r\nfindings: 2\r\n";
        let earlier = answer("head: 0123456\n## 1. bug: draft\nfindings: 1");
        assert_eq!(
            review_text(&format!("{earlier}{}", answer(body)), HEAD, false),
            Ok(format!(
                "head: {HEAD}\n## 1. bug: it stalls\nwhere: a.rs:1\n\n## 2. cost: it polls\nfix: wait\n"
            ))
        );
    }

    #[test]
    fn no_finding_is_the_head_line_alone() {
        let body = |head: &str| answer(&format!("head: {head}\nresult: none\nfindings: 0"));
        assert_eq!(
            review_text(&body(HEAD), HEAD, false),
            Ok(format!("head: {HEAD}\n"))
        );
        assert_eq!(
            review_text(&body(SHIPPED), SHIPPED, true),
            Ok(format!(
                "head: {SHIPPED}\nread: the shipped skill text; the Rust was not read\n"
            ))
        );
        // The shipped head is given whole, never as a prefix.
        assert!(review_text(&body("shipped:58.2.0"), SHIPPED, true).is_err());
    }

    #[test]
    fn every_break_of_the_form_is_named() {
        let head = "head: 0123456789";
        for (text, fault) in [
            ("no markers here".to_owned(), "no markers"),
            (answer(""), "an empty answer"),
            (answer("## 1. bug: x\nfindings: 1"), "no head line"),
            (
                answer("head: 012345\nresult: none\nfindings: 0"),
                "is not the staged one",
            ),
            (
                answer("head: 7654321\nresult: none\nfindings: 0"),
                "is not the staged one",
            ),
            (answer(head), "no counts line"),
            (answer(&format!("{head}\n## 1. bug: x")), "no counts line"),
            (
                answer(&format!("{head}\n## 1. bug: x\nfindings: 2")),
                "says 2 findings, the headings 1",
            ),
            (
                answer(&format!("{head}\n## 1. bug: x\nfindings: one")),
                "says one findings",
            ),
            (
                answer(&format!("{head}\n## 2. bug: x\nfindings: 1")),
                "finding 2 is out of turn: want 1",
            ),
            (
                answer(&format!("{head}\n## 1. bug | cost: x\nfindings: 1")),
                "of no one kind",
            ),
            (
                answer(&format!("{head}\n## 1. style: x\nfindings: 1")),
                "of no one kind",
            ),
            (
                answer(&format!("{head}\n## 1. bug:\nfindings: 1")),
                "says nothing",
            ),
            (
                answer(&format!("{head}\n## Notes\nfindings: 1")),
                "a heading that is no finding",
            ),
            (
                answer(&format!("{head}\n## 1. bug: x\nresult: none\nfindings: 1")),
                "beside a finding",
            ),
            (
                answer(&format!("{head}\nfindings: 0")),
                "no finding, and no line `result: none`",
            ),
        ] {
            let why = review_text(&text, HEAD, false).expect_err(&text);
            assert!(why.contains(fault), "{why:?} lacks {fault:?}");
        }
    }
}
