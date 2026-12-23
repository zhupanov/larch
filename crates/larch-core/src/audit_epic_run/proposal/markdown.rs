//! What a reader of a Markdown file sees of it: its lines without comments,
//! those in a code fence told apart, and the code spans of its text.

use crate::text::fence_marker;

/// A line with its HTML comments taken out.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Line {
    pub text: String,
    /// In a code fence, the fence's own two lines included.
    pub fenced: bool,
}

impl Line {
    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }

    /// Its level and text, when it is a heading.
    pub fn heading(&self) -> Option<(usize, &str)> {
        if self.fenced {
            return None;
        }
        let line = self.text.trim_end();
        let level = line.len() - line.trim_start_matches('#').len();
        let text = line[level..].strip_prefix(' ')?;
        (1..=6).contains(&level).then(|| (level, text.trim()))
    }

    /// Its text after the mark, when it is an item of an outermost list.
    pub fn bullet(&self) -> Option<&str> {
        if self.fenced {
            return None;
        }
        after_list_mark(&self.text)
    }

    /// Whether it ends the block above it: a code span never runs past it.
    fn starts_block(&self) -> bool {
        let text = self.text.trim_start();
        self.is_blank()
            || self.fenced
            || self.heading().is_some()
            || is_table_row(text)
            || after_list_mark(text).is_some()
    }
}

/// The text after the list mark that `text` starts with.
fn after_list_mark(text: &str) -> Option<&str> {
    let unnumbered = text.trim_start_matches(|c: char| c.is_ascii_digit());
    let marks: &[&str] = if unnumbered.len() < text.len() {
        &[". ", ") "]
    } else {
        &["- ", "* ", "+ "]
    };
    marks.iter().find_map(|mark| unnumbered.strip_prefix(mark))
}

/// `line` without its first `depth` block quote marks, when it has them.
fn unquoted(line: &str, depth: usize) -> Option<&str> {
    (0..depth).try_fold(line, |line, _| line.trim_start().strip_prefix('>'))
}

fn is_table_row(text: &str) -> bool {
    text.trim_start().starts_with('|')
}

/// How many bytes `text` starts with that are backticks.
fn ticks(text: &str) -> usize {
    text.len() - text.trim_start_matches('`').len()
}

/// The bytes of the code span `text` starts with, its fences included.
fn span_len(text: &str) -> Option<usize> {
    let open = ticks(text);
    if open == 0 {
        return None;
    }
    let mut at = open;
    loop {
        at += text[at..].find('`')?;
        let run = ticks(&text[at..]);
        at += run;
        if run == open {
            return Some(at);
        }
    }
}

/// The first line of `text`.
fn first_line(text: &str) -> &str {
    text.split('\n').next().unwrap_or(text)
}

/// The bytes of the code fence `text` starts with, up to its last line's end.
/// A fence that never closes, or not in the block quote it opens in, fences
/// nothing.
fn fence_len(text: &str) -> Option<usize> {
    let opener = first_line(text);
    let mut depth = 0;
    let mut inner = opener;
    while let Some(rest) = unquoted(inner, 1) {
        inner = rest;
        depth += 1;
    }
    let (mark, length, info) = fence_marker(inner.trim())?;
    if mark == '`' && info.contains('`') {
        return None;
    }
    let mut at = opener.len();
    while at < text.len() {
        let line = first_line(&text[at + 1..]);
        at += 1 + line.len();
        if fence_marker(unquoted(line, depth)?.trim()).is_some_and(|(closer, long, rest)| {
            closer == mark && long >= length && rest.trim().is_empty()
        }) {
            return Some(at);
        }
    }
    None
}

/// The bytes of `text` up to the end of its block; `text` starts in a line.
fn block_len(text: &str) -> usize {
    let mut at = first_line(text).len();
    while at < text.len() {
        let next = &text[at + 1..];
        let line = Line {
            text: first_line(next).to_owned(),
            fenced: false,
        };
        if line.starts_block() || fence_len(next).is_some() {
            break;
        }
        at += 1 + line.text.len();
    }
    at
}

/// The lines of `text` as a reader sees them.
///
/// A comment's mark in a code span or a fence is text, as a fence in a comment
/// is a comment. A comment that never ends is no comment.
pub fn visible(text: &str) -> Vec<Line> {
    let text = text.replace("\r\n", "\n");
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut at = 0;
    let mut line_start = true;
    while at < text.len() {
        let rest = &text[at..];
        if line_start && let Some(length) = fence_len(rest) {
            lines.extend(rest[..length].split('\n').map(|text| Line {
                text: text.to_owned(),
                fenced: true,
            }));
            at += (length + 1).min(rest.len());
            continue;
        }
        line_start = false;
        let copied = if rest.starts_with('\n') {
            lines.push(Line {
                text: std::mem::take(&mut line),
                fenced: false,
            });
            line_start = true;
            at += 1;
            continue;
        } else if rest.starts_with("\\`") || rest.starts_with("\\\\") {
            2
        } else if rest.starts_with('`') {
            let block = &rest[..block_len(rest)];
            span_len(block).unwrap_or_else(|| ticks(rest))
        } else if let Some(end) = rest
            .starts_with("<!--")
            .then(|| rest[2..].find("-->"))
            .flatten()
        {
            // The lines a comment covers stay, empty.
            let length = 2 + end + 3;
            for _ in rest[..length].matches('\n') {
                lines.push(Line {
                    text: std::mem::take(&mut line),
                    fenced: false,
                });
            }
            at += length;
            continue;
        } else {
            rest.chars().next().map_or(1, char::len_utf8)
        };
        for (index, part) in rest[..copied].split('\n').enumerate() {
            if index > 0 {
                lines.push(Line {
                    text: std::mem::take(&mut line),
                    fenced: false,
                });
            }
            line.push_str(part);
        }
        at += copied;
    }
    if !line.is_empty() {
        lines.push(Line {
            text: line,
            fenced: false,
        });
    }
    lines
}

/// The blocks of `lines` outside code fences, each on one line.
pub fn blocks(lines: &[Line]) -> Vec<String> {
    let mut blocks: Vec<String> = Vec::new();
    // Whether the last block goes on.
    let mut open = false;
    for line in lines {
        if line.is_blank() || line.fenced {
            open = false;
            continue;
        }
        let text = line.text.trim();
        match blocks.last_mut() {
            Some(block) if open && !line.starts_block() => {
                block.push(' ');
                block.push_str(text);
            }
            _ if is_table_row(text) => blocks.push(text.replace("\\|", "|")),
            _ => blocks.push(text.to_owned()),
        }
        open = line.heading().is_none() && !is_table_row(text);
    }
    blocks
}

/// The code span `text` starts with: what it holds, and the text after it.
pub fn leading_span(text: &str) -> Option<(&str, &str)> {
    let length = span_len(text)?;
    let fence = ticks(text);
    let held = &text[fence..length - fence];
    let held = held
        .strip_prefix(' ')
        .and_then(|held| held.strip_suffix(' '))
        .filter(|held| !held.trim().is_empty())
        .unwrap_or(held);
    Some((held, &text[length..]))
}

/// A piece of a block.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Piece<'a> {
    /// Text outside code spans, and the whole block from it on.
    Text(&'a str, &'a str),
    /// What a code span holds, and the block after it.
    Code(&'a str, &'a str),
}

/// The text and the code spans of `block`, in order.
pub fn pieces(block: &str) -> Vec<Piece<'_>> {
    let mut pieces = Vec::new();
    let mut text = block;
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        if let Some((held, after)) = leading_span(rest) {
            pieces.push(Piece::Text(&text[..at], text));
            pieces.push(Piece::Code(held, after));
            text = after;
            at = 0;
        } else if rest.starts_with("\\`") || rest.starts_with("\\\\") {
            at += 2;
        } else {
            at += ticks(rest).max(rest.chars().next().map_or(1, char::len_utf8));
        }
    }
    pieces.push(Piece::Text(text, text));
    pieces
}

#[cfg(test)]
mod tests {
    use super::{Piece, blocks, pieces, visible};

    fn shown(text: &str) -> Vec<(String, bool)> {
        visible(text)
            .into_iter()
            .map(|line| (line.text, line.fenced))
            .collect()
    }

    #[test]
    fn comments_go_and_fences_are_told_apart() {
        let text = "a <!-- b --> c\n```text\n<!-- d\n```\ne <!-- f\n```\ng --> h\n~~~\nopen\n";
        let expected = [
            ("a  c", false),
            ("```text", true),
            ("<!-- d", true),
            ("```", true),
            ("e ", false),
            ("", false),
            (" h", false),
            ("~~~", false),
            ("open", false),
        ];
        assert_eq!(
            shown(text),
            expected.map(|(text, fenced)| (text.to_owned(), fenced))
        );
        assert_eq!(shown("a\r\n\r\nb").len(), 3);
    }

    #[test]
    fn a_fence_ends_in_the_block_quote_it_opens_in() {
        let fenced = |text| -> Vec<bool> { shown(text).iter().map(|line| line.1).collect() };
        assert_eq!(fenced("> ~~~text\n> a\n>~~~\nb"), [true, true, true, false]);
        assert_eq!(fenced("> > ```\n> > a\n> > ```"), [true; 3]);
        // The quote's end leaves its fence open; the next fence is another.
        assert_eq!(
            fenced("> ~~~\n> a\n~~~\nb\n~~~\nc"),
            [false, false, true, true, true, false]
        );
        // A quoted mark is text of a fence outside the quote.
        assert_eq!(
            fenced("~~~\n> ~~~\na\n~~~\nb"),
            [true, true, true, true, false]
        );
    }

    #[test]
    fn a_comments_mark_in_a_code_span_is_text() {
        let text = "`<!-- a` b\n`c\n<!-- d` e --> f\n";
        assert_eq!(blocks(&visible(text)), ["`<!-- a` b `c <!-- d` e --> f"]);
        // A backtick that opens no span in its item hides no comment.
        assert_eq!(
            blocks(&visible("- a ` b\n- <!-- c --> d `\n")),
            ["- a ` b", "-  d `"].map(str::to_owned)
        );
        assert_eq!(shown("a <!-- b"), [("a <!-- b".to_owned(), false)]);
    }

    #[test]
    fn a_block_is_one_line_up_to_the_next() {
        let text = "# h\na\n  b\n- c\n  d\n1. e\n\n| f \\| g |\n| h |\n```\ni\n```\nj\n";
        assert_eq!(
            blocks(&visible(text)),
            ["# h", "a b", "- c d", "1. e", "| f | g |", "| h |", "j"]
        );
    }

    #[test]
    fn a_blocks_code_spans_are_read_by_their_fences() {
        let held = |block| -> Vec<String> {
            pieces(block)
                .into_iter()
                .filter_map(|piece| match piece {
                    Piece::Code(held, _) => Some(held.to_owned()),
                    Piece::Text(..) => None,
                })
                .collect()
        };
        assert_eq!(held("`a` `` b`c `` \\`d` e ``` f"), ["a", "b`c"]);
        assert_eq!(held("é `` ` `` ` `"), ["`", " "]);
    }
}
