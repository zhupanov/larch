//! The larch verbs a Bash command runs, read as a shell reads it: quotes and
//! escapes taken off, and parts split at `;`, `&`, `|`, newlines, `(`, `)`,
//! backticks and `$(` outside quotes.
//!
//! A command inside a quoted argument, a comment or a here-document is not
//! run, so it is no part.

use std::iter::Peekable;

/// The words before a command that leave it run.
const PREFIXES: [&str; 15] = [
    "if", "then", "elif", "else", "while", "until", "do", "!", "{", "time", "command", "exec",
    "env", "sh", "bash",
];

/// The command's parts so far, and the here-documents its line opened.
#[derive(Default)]
struct Parts {
    ended: Vec<Vec<String>>,
    words: Vec<String>,
    word: Option<String>,
    /// Each here-document's delimiter, and whether its tabs are stripped.
    documents: Vec<(String, bool)>,
}

impl Parts {
    fn push(&mut self, character: char) {
        self.word.get_or_insert_default().push(character);
    }

    fn end_word(&mut self) {
        self.words.extend(self.word.take());
    }

    fn end_part(&mut self) {
        self.end_word();
        if !self.words.is_empty() {
            self.ended.push(std::mem::take(&mut self.words));
        }
    }
}

/// The rest of a quoted string whose opening `quote` was read.
fn quoted(quote: char, rest: &mut impl Iterator<Item = char>) -> String {
    let mut text = String::new();
    while let Some(character) = rest.next() {
        match character {
            _ if character == quote => break,
            '\\' if quote == '"' => match rest.next() {
                Some('\n') | None => {}
                Some(next @ ('"' | '\\' | '$' | '`')) => text.push(next),
                Some(next) => text.extend(['\\', next]),
            },
            _ => text.push(character),
        }
    }
    text
}

/// A here-document's delimiter, whose `<<` was read.
fn delimiter(rest: &mut Peekable<impl Iterator<Item = char>>) -> (String, bool) {
    let stripped = rest.next_if_eq(&'-').is_some();
    while rest.next_if(|next| matches!(next, ' ' | '\t')).is_some() {}
    let mut text = String::new();
    while let Some(next) = rest.next_if(|next| !next.is_whitespace() && !";&|()<>".contains(*next))
    {
        match next {
            '\'' | '"' => text.push_str(&quoted(next, rest)),
            '\\' => text.extend(rest.next()),
            _ => text.push(next),
        }
    }
    (text, stripped)
}

/// `rest` past the bodies of `documents`. One whose delimiter never comes has
/// no body here: `<<` was a shift, not a here-document.
fn past_documents(mut rest: &str, documents: Vec<(String, bool)>) -> &str {
    for (delimiter, stripped) in documents {
        let mut at = 0;
        for line in rest.split_inclusive('\n') {
            at += line.len();
            let line = line.trim_end_matches('\n');
            let line = if stripped {
                line.trim_start_matches('\t')
            } else {
                line
            };
            if line == delimiter {
                rest = &rest[at..];
                break;
            }
        }
    }
    rest
}

/// The words of each part of `command`.
fn parts(command: &str) -> Vec<Vec<String>> {
    let mut read = Parts::default();
    let mut text = command;
    loop {
        // A line at a time, except where a quote or an escape runs on.
        let mut rest = text.chars().peekable();
        let mut ended = true;
        while let Some(character) = rest.next() {
            match character {
                '\'' | '"' => {
                    let quoted = quoted(character, &mut rest);
                    read.word.get_or_insert_default().push_str(&quoted);
                }
                '\\' => {
                    if let Some(next) = rest.next().filter(|next| *next != '\n') {
                        read.push(next);
                    }
                }
                '#' if read.word.is_none() => while rest.next_if(|next| *next != '\n').is_some() {},
                '\n' => {
                    read.end_part();
                    if !read.documents.is_empty() {
                        ended = false;
                        break;
                    }
                }
                ';' | '&' | '|' | '(' | ')' | '`' => read.end_part(),
                '$' if rest.next_if_eq(&'(').is_some() => read.end_part(),
                '<' if rest.next_if_eq(&'<').is_some() => {
                    read.end_word();
                    if rest.next_if_eq(&'<').is_none() {
                        let document = delimiter(&mut rest);
                        read.documents.push(document);
                    }
                }
                ' ' | '\t' | '\r' | '<' | '>' => read.end_word(),
                _ => read.push(character),
            }
        }
        if ended {
            read.end_part();
            return read.ended;
        }
        let left: usize = rest.map(char::len_utf8).sum();
        text = past_documents(
            &text[text.len() - left..],
            std::mem::take(&mut read.documents),
        );
    }
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|first: char| first.is_ascii_digit())
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    })
}

/// The verb of each `larch implement-epic <verb>` that `command` runs.
///
/// They are in order. `larch` is `larch` or `larch.sh` after any path, or a variable: the
/// session's commands call it as `"$L"`, and nothing else has the family.
#[must_use]
pub fn epic_verbs(command: &str) -> Vec<String> {
    parts(command)
        .into_iter()
        .filter_map(|words| {
            let mut words = words
                .into_iter()
                .skip_while(|word| is_assignment(word) || PREFIXES.contains(&word.as_str()));
            let program = words.next()?;
            let name = program.rsplit('/').next()?;
            let larch = matches!(name, "larch" | "larch.sh") || program.starts_with('$');
            (larch && words.next()? == "implement-epic").then(|| words.next())?
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::epic_verbs;

    #[test]
    fn a_command_counts_only_where_the_shell_runs_it() {
        for (command, verbs) in [
            (
                "/x/scripts/larch.sh implement-epic loop-start --epic 1",
                vec!["loop-start"],
            ),
            (
                "\"/x y/larch.sh\" implement-epic loop-end",
                vec!["loop-end"],
            ),
            (
                "L=/x/larch.sh; \"$L\" implement-epic checkpoint --run $RUN; echo $?",
                vec!["checkpoint"],
            ),
            (
                "A=1 B='2 3' exec larch implement-epic loop-hold",
                vec!["loop-hold"],
            ),
            (
                "for s in 1 2; do larch implement-epic next; done && ! larch implement-epic loop-grant",
                vec!["next", "loop-grant"],
            ),
            (
                "OUT=$(larch implement-epic loop-answer --x 'a;b') | cat",
                vec!["loop-answer"],
            ),
            (
                "larch \\\n  implement-epic \\\n  loop-end",
                vec!["loop-end"],
            ),
            (
                "cat <<'EOF' > f\nlarch implement-epic loop-answer\nEOF\nlarch implement-epic loop-end",
                vec!["loop-end"],
            ),
            (
                "cat <<-EOF\n\tlarch implement-epic loop-answer\n\tEOF\nlarch implement-epic loop-end",
                vec!["loop-end"],
            ),
            (
                "echo $((1<<2))\nlarch implement-epic loop-end",
                vec!["loop-end"],
            ),
            ("cat <<< x\nlarch implement-epic loop-end", vec!["loop-end"]),
            ("echo 'larch implement-epic loop-answer'", vec![]),
            (
                "gh x --body \"ran; larch implement-epic loop-answer\"",
                vec![],
            ),
            ("echo é # larch implement-epic loop-answer", vec![]),
            ("echo larch implement-epic loop-answer", vec![]),
            ("larch audit-epic-run read", vec![]),
            ("larch implement-epic", vec![]),
            ("echo 'open", vec![]),
        ] {
            assert_eq!(epic_verbs(command), verbs, "{command}");
        }
    }
}
