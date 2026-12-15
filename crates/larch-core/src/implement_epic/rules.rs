//! The operator's rules in the epic's description (#9160).
//!
//! `larch implement-epic rule` writes an operator's rule into the epic's
//! description in their words, quoted, with its date, its scope and the
//! question it answered. Rules gather under one `### The operator's rules`
//! heading outside every block larch writes, so a checkpoint never touches
//! them and a new session agent finds them in the epic alone.
//!
//! This is the pure half: the arguments' checks, the entry, the section
//! finder, whether the section already holds an entry, and the entry's
//! insertion. A fenced line is never read as a heading or a block mark.

use crate::text::{
    balanced_fence_line_indices, is_line_boundary, split_lines_keep_ends, split_text_lines,
    unclosed_fence_line,
};
use crate::{DescriptionWriter, check_shared_description_write, description_blocks};
use std::collections::BTreeSet;

/// The section's heading.
pub const HEADING: &str = "### The operator's rules";

/// The paragraph under a new section's heading.
pub const INTRO: &str = "The operator's rules for this run, each in their words, quoted, with its date, its scope and the question it answered, if any (`larch implement-epic rule`).";

/// Check a rule's date: `YYYY-MM-DD`, month `01` to `12`, day `01` to `31`.
///
/// # Errors
/// Names the date.
pub fn check_date(date: &str) -> Result<(), String> {
    let bytes = date.as_bytes();
    let number = |at: usize| {
        let (tens, ones) = (bytes[at], bytes[at + 1]);
        (tens.is_ascii_digit() && ones.is_ascii_digit()).then(|| (tens - b'0') * 10 + (ones - b'0'))
    };
    let shaped = bytes.len() == 10
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && number(5).is_some_and(|month| (1..=12).contains(&month))
        && number(8).is_some_and(|day| (1..=31).contains(&day));
    if shaped {
        Ok(())
    } else {
        Err(format!("the date `{date}` is no YYYY-MM-DD date"))
    }
}

/// Check a rule's scope: one line, not blank, with no tab and no `|` (the
/// state tables' cell rule).
///
/// # Errors
/// Says what the scope holds.
pub fn check_scope(scope: &str) -> Result<(), String> {
    if scope.trim().is_empty() {
        return Err("the scope is blank".to_owned());
    }
    if scope
        .chars()
        .any(|character| character == '\t' || character == '|' || is_line_boundary(character))
    {
        return Err("the scope must be one line with no tab and no `|`".to_owned());
    }
    Ok(())
}

/// Check the question a rule answered: `-`, or one word of ASCII letters,
/// digits, `_` and `-`.
///
/// # Errors
/// Names the question.
pub fn check_question(question: &str) -> Result<(), String> {
    let word = !question.is_empty()
        && question
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    if word {
        Ok(())
    } else {
        Err(format!(
            "the question `{question}` is neither `-` nor one word of letters, digits, `_` and `-`"
        ))
    }
}

/// A rule's lines, as given: its blank lines before the first line and after
/// the last are dropped, every other line is kept as it is.
///
/// # Errors
/// Refuses a rule with no line but blank ones.
pub fn rule_lines(text: &str) -> Result<Vec<&str>, String> {
    let lines = split_text_lines(text);
    let blank = |line: &&str| line.trim().is_empty();
    let first = lines
        .iter()
        .position(|line| !blank(line))
        .ok_or_else(|| "the rule has no line but blank ones".to_owned())?;
    let last = lines.iter().rposition(|line| !blank(line)).unwrap_or(first);
    Ok(lines[first..=last].to_vec())
}

/// A rule's entry, one item a line.
///
/// `(<date>, <scope>, answering <q>):` (or `(<date>, <scope>):` for question
/// `-`), a blank line, then each line of the rule after `> ` (an empty line
/// `>`), so that taking the quote off gives the rule back.
///
/// # Errors
/// Refuses an argument the checks above refuse.
pub fn entry(date: &str, scope: &str, question: &str, rule: &str) -> Result<Vec<String>, String> {
    check_date(date)?;
    check_scope(scope)?;
    check_question(question)?;
    let lines = rule_lines(rule)?;
    let answering = if question == "-" {
        String::new()
    } else {
        format!(", answering {question}")
    };
    let mut entry = vec![format!("({date}, {scope}{answering}):"), String::new()];
    entry.extend(lines.iter().map(|line| {
        if line.is_empty() {
            ">".to_owned()
        } else {
            format!("> {line}")
        }
    }));
    Ok(entry)
}

/// Whether `text` is an ATX heading of any level.
fn is_heading(text: &str) -> bool {
    let rest = text.trim_start_matches(' ');
    let hashes = rest.len() - rest.trim_start_matches('#').len();
    text.len() - rest.len() <= 3
        && (1..=6).contains(&hashes)
        && rest[hashes..]
            .chars()
            .next()
            .is_none_or(|character| character == ' ' || character == '\t')
}

/// Whether `text` is a line of a block quote.
fn is_quoted(text: &str) -> bool {
    text.trim_start().starts_with('>')
}

/// The list item `text` opens, if any: `-`, `+` or `*`, or up to nine
/// digits and `.` or `)`, then a space or a tab. Gives the digits (none for
/// a bullet) and the text after that space or tab.
fn list_item(text: &str) -> Option<(&str, &str)> {
    let rest = text.trim_start();
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let marker = match rest.as_bytes().get(digits) {
        Some(b'-' | b'+' | b'*') if digits == 0 => 1,
        Some(b'.' | b')') if (1..=9).contains(&digits) => digits + 1,
        _ => return None,
    };
    matches!(rest.as_bytes().get(marker), Some(b' ' | b'\t'))
        .then(|| (&rest[..digits], &rest[marker + 1..]))
}

/// Whether `text` opens a list item.
fn is_list_item(text: &str) -> bool {
    list_item(text).is_some()
}

/// Whether `text` opens a list item that can interrupt a paragraph: a
/// bullet, or an ordered item numbered 1, with some text after its marker,
/// indented less than four columns (more makes it continuation text).
fn interrupts_paragraph(text: &str) -> bool {
    !is_indented(text)
        && list_item(text).is_some_and(|(digits, after)| {
            (digits.is_empty() || digits.parse::<u32>() == Ok(1)) && !after.trim().is_empty()
        })
}

/// Whether `text` is indented four columns or more, as indented code is.
fn is_indented(text: &str) -> bool {
    text.starts_with("    ") || text.trim_start_matches(' ').starts_with('\t')
}

/// Whether `text` could underline a setext heading: up to three spaces, a
/// run of `=` or of `-`, then only spaces and tabs.
fn is_underline(text: &str) -> bool {
    let rest = text.trim_start_matches(' ');
    let mark = rest.trim_end_matches([' ', '\t']);
    text.len() - rest.len() <= 3
        && !mark.is_empty()
        && (mark.bytes().all(|byte| byte == b'=') || mark.bytes().all(|byte| byte == b'-'))
}

/// A description read for its rules section.
struct Layout<'a> {
    /// Its lines with their line ends, and without.
    lines: Vec<&'a str>,
    texts: Vec<&'a str>,
    /// Lines inside a fence, and every line from a fence still open on.
    hidden: BTreeSet<usize>,
    /// Lines of the blocks larch writes, their marks included.
    inside: BTreeSet<usize>,
    /// Those blocks' begin and end marks.
    marks: BTreeSet<usize>,
    /// The opener of a fence the description ends inside.
    open: Option<usize>,
    /// The first larch block other than `plan`, outside fences.
    first_block: Option<usize>,
}

impl<'a> Layout<'a> {
    fn read(body: &'a str) -> Result<Self, String> {
        let lines = split_lines_keep_ends(body);
        let texts = split_text_lines(body);
        let mut hidden = balanced_fence_line_indices(&lines);
        let open = unclosed_fence_line(&lines);
        if let Some(open) = open {
            hidden.extend(open..lines.len());
        }
        let blocks = description_blocks(body)
            .map_err(|why| format!("the epic's description can't take a rule: {why}"))?;
        let mut inside = BTreeSet::new();
        let mut marks = BTreeSet::new();
        for block in &blocks {
            inside.extend(block.start..=block.end);
            marks.extend([block.start, block.end]);
        }
        let first_block = blocks
            .iter()
            .filter(|block| block.name != "plan" && !hidden.contains(&block.start))
            .map(|block| block.start)
            .next();
        Ok(Self {
            lines,
            texts,
            hidden,
            inside,
            marks,
            open,
            first_block,
        })
    }

    /// Whether line `index` is the epic's own Markdown: outside fences and
    /// outside the blocks larch writes.
    fn visible(&self, index: usize) -> bool {
        !self.hidden.contains(&index) && !self.inside.contains(&index)
    }

    fn has_end(&self, index: usize) -> bool {
        self.lines[index].len() != self.texts[index].len()
    }

    /// Whether line `index` can start a paragraph: it can carry one on, and
    /// opens no list item.
    fn in_paragraph(&self, index: usize) -> bool {
        self.continues(index) && !is_list_item(self.texts[index])
    }

    /// Whether line `index` can carry a paragraph on: visible, not blank, not
    /// quoted, no ATX heading, no list item that can interrupt a paragraph.
    fn continues(&self, index: usize) -> bool {
        let text = self.texts[index];
        self.visible(index)
            && !text.trim().is_empty()
            && !is_quoted(text)
            && !is_heading(text)
            && !interrupts_paragraph(text)
    }

    /// Whether a setext heading begins at line `index`: a paragraph starts
    /// there, not indented as code, after a blank line, a heading or a line
    /// that is not the epic's own, and its lines run on to an underline.
    fn starts_setext(&self, index: usize) -> bool {
        let starts = index == 0
            || !self.visible(index - 1)
            || self.texts[index - 1].trim().is_empty()
            || is_heading(self.texts[index - 1]);
        if !starts || !self.in_paragraph(index) || is_indented(self.texts[index]) {
            return false;
        }
        for next in index + 1..self.lines.len() {
            if self.visible(next) && is_underline(self.texts[next]) {
                return true;
            }
            if !self.continues(next) {
                return false;
            }
        }
        false
    }

    /// The section: its heading's line, and the line it ends before (the
    /// next heading of any level, ATX or setext, the next block mark, a
    /// fence still open, or the end).
    fn section(&self) -> Option<(usize, usize)> {
        let heading = (0..self.lines.len()).find(|index| {
            self.visible(*index)
                && is_heading(self.texts[*index])
                && self.texts[*index].trim() == HEADING
        })?;
        let end = (heading + 1..self.lines.len())
            .find(|index| {
                self.marks.contains(index)
                    || self.open == Some(*index)
                    || (self.visible(*index) && is_heading(self.texts[*index]))
                    || self.starts_setext(*index)
            })
            .unwrap_or(self.lines.len());
        Some((heading, end))
    }

    /// Whether the section holds `entry` whole: its lines in a row, and no
    /// quoted line right after them.
    fn holds(&self, entry: &[String]) -> bool {
        let Some((heading, end)) = self.section() else {
            return false;
        };
        (heading + 1..end).any(|start| {
            let stop = start + entry.len();
            stop <= end
                && (start..stop)
                    .all(|index| self.visible(index) && self.texts[index] == entry[index - start])
                && self.texts.get(stop).is_none_or(|next| !is_quoted(next))
        })
    }

    /// The description with `text` put before line `at`, a blank line on
    /// each side of it; every other byte is kept, a last line with no line
    /// end included.
    fn splice(&self, at: usize, text: &str) -> String {
        let mut out = self.lines[..at].concat();
        if at > 0 {
            if !self.has_end(at - 1) {
                out.push('\n');
            }
            if !self.texts[at - 1].trim().is_empty() {
                out.push('\n');
            }
        }
        out.push_str(text);
        if at < self.lines.len() {
            out.push('\n');
            if !self.texts[at].trim().is_empty() {
                out.push('\n');
            }
            out.push_str(&self.lines[at..].concat());
        } else if at == 0 || self.has_end(at - 1) {
            out.push('\n');
        }
        out
    }
}

/// Whether the rules section of `body` already holds `entry` whole; a copy
/// elsewhere in the description is none.
///
/// # Errors
/// Refuses a description whose larch blocks are malformed.
pub fn holds(body: &str, entry: &[String]) -> Result<bool, String> {
    Ok(Layout::read(body)?.holds(entry))
}

/// Put `entry` into `body`.
///
/// It goes at the end of the rules section, or in a new section before the
/// first larch block other than `plan`, else before a fence the description
/// ends inside, else at the end.
///
/// # Errors
/// Refuses a description whose larch blocks are malformed, and a write that
/// breaks the shared description contract.
pub fn insert_entry(body: &str, entry: &[String]) -> Result<String, String> {
    let layout = Layout::read(body)?;
    let text = entry.join("\n");
    let updated = if let Some((heading, end)) = layout.section() {
        let last = (heading..end)
            .rev()
            .find(|index| !layout.texts[*index].trim().is_empty())
            .unwrap_or(heading);
        layout.splice(last + 1, &text)
    } else {
        let at = layout
            .first_block
            .or(layout.open)
            .unwrap_or(layout.lines.len());
        layout.splice(at, &format!("{HEADING}\n\n{INTRO}\n\n{text}"))
    };
    check_shared_description_write(body, &updated, DescriptionWriter::ImplementEpic)
        .map_err(|reason| format!("the body write is refused: {reason}"))?;
    Ok(updated)
}

#[cfg(test)]
mod tests;
