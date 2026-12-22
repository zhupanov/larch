//! The larch verbs a Bash command runs, read as a shell reads it: quotes and
//! escapes taken off, and parts split at `;`, `&`, `|`, newlines, `(`, `)`,
//! backticks and `$(` outside quotes.
//!
//! A command inside a quoted argument, a comment or a here-document is not
//! run, so it is no part. One in a `$(…)` inside double quotes is run.

use std::str::Chars;

/// The words before a command that leave it run.
const PREFIXES: [&str; 15] = [
    "if", "then", "elif", "else", "while", "until", "do", "!", "{", "time", "command", "exec",
    "env", "sh", "bash",
];

/// One part of a command: its words, and the word being read.
#[derive(Default)]
struct Part {
    words: Vec<String>,
    word: Option<String>,
}

impl Part {
    fn push(&mut self, text: &str) {
        self.word.get_or_insert_default().push_str(text);
    }

    fn end_word(&mut self) {
        self.words.extend(self.word.take());
    }
}

/// A command being read.
struct Shell<'a> {
    rest: Chars<'a>,
    /// The words of each part read so far.
    parts: Vec<Vec<String>>,
    /// The here-documents the line opened: each one's delimiter, and whether
    /// its tabs are stripped.
    documents: Vec<(String, bool)>,
}

impl Shell<'_> {
    fn next_if(&mut self, wanted: impl Fn(char) -> bool) -> Option<char> {
        let next = self.rest.clone().next().filter(|next| wanted(*next))?;
        self.rest.next();
        Some(next)
    }

    fn next_is(&mut self, wanted: char) -> bool {
        self.next_if(|next| next == wanted).is_some()
    }

    fn end_part(&mut self, part: &mut Part) {
        part.end_word();
        if !part.words.is_empty() {
            self.parts.push(std::mem::take(&mut part.words));
        }
    }

    /// The text of the quoted string that `first`, just read, opens; `None`
    /// when it opens none. A `$(…)` in it is run when `runs`.
    fn quoted(&mut self, first: char, runs: bool) -> Option<String> {
        match first {
            '\'' => Some(
                self.rest
                    .by_ref()
                    .take_while(|next| *next != '\'')
                    .collect(),
            ),
            '"' => Some(self.double_quoted(runs)),
            '$' if self.next_is('\'') => Some(self.ansi_quoted()),
            _ => None,
        }
    }

    /// The rest of a `"…"`. When `runs`, the commands of a `$(…)` in it are
    /// read as parts, and its text stays as written.
    fn double_quoted(&mut self, runs: bool) -> String {
        let mut text = String::new();
        while let Some(character) = self.rest.next() {
            match character {
                '"' => break,
                '\\' => match self.rest.next() {
                    Some('\n') | None => {}
                    Some(next @ ('"' | '\\' | '$' | '`')) => text.push(next),
                    Some(next) => text.extend(['\\', next]),
                },
                '$' if runs && self.next_is('(') => text.push_str(&self.substitution()),
                _ => text.push(character),
            }
        }
        text
    }

    /// A `$(…)` as written, whose `$(` was read. Its commands are read as parts.
    fn substitution(&mut self) -> String {
        let inside = self.rest.as_str();
        self.read(true);
        let read = inside.len() - self.rest.as_str().len();
        format!("$({}", &inside[..read])
    }

    /// The rest of a `$'…'`. An escape that gives a character by its number
    /// stays as written.
    fn ansi_quoted(&mut self) -> String {
        let mut text = String::new();
        while let Some(character) = self.rest.next() {
            match character {
                '\'' => break,
                '\\' => match self.rest.next() {
                    Some('n') => text.push('\n'),
                    Some('t') => text.push('\t'),
                    Some('r') => text.push('\r'),
                    Some(next @ ('\'' | '"' | '\\' | '?')) => text.push(next),
                    next => text.extend(std::iter::once('\\').chain(next)),
                },
                _ => text.push(character),
            }
        }
        text
    }

    /// A here-document's delimiter, whose `<<` was read. The shell runs
    /// nothing in it.
    fn delimiter(&mut self) -> (String, bool) {
        let stripped = self.next_is('-');
        while self.next_if(|next| matches!(next, ' ' | '\t')).is_some() {}
        let mut text = String::new();
        while let Some(next) =
            self.next_if(|next| !next.is_whitespace() && !";&|()<>".contains(next))
        {
            if let Some(quoted) = self.quoted(next, false) {
                text.push_str(&quoted);
            } else if next == '$' && self.next_is('(') {
                let ran = self.parts.len();
                text.push_str(&self.substitution());
                self.parts.truncate(ran);
            } else if next == '\\' {
                text.extend(self.rest.next());
            } else {
                text.push(next);
            }
        }
        (text, stripped)
    }

    /// Read the parts to the end or, when `nested`, past the `)` that closes
    /// the `$(` just read.
    fn read(&mut self, nested: bool) {
        let mut part = Part::default();
        let mut open = 0_usize;
        while let Some(character) = self.rest.next() {
            if let Some(quoted) = self.quoted(character, true) {
                part.push(&quoted);
                continue;
            }
            match character {
                '\\' => {
                    if let Some(next) = self.rest.next().filter(|next| *next != '\n') {
                        part.push(next.encode_utf8(&mut [0; 4]));
                    }
                }
                '#' if part.word.is_none() => while self.next_if(|next| next != '\n').is_some() {},
                '\n' => {
                    self.end_part(&mut part);
                    let documents = std::mem::take(&mut self.documents);
                    self.rest = past_documents(self.rest.as_str(), documents).chars();
                }
                ')' if nested && open == 0 => break,
                ')' => {
                    open = open.saturating_sub(1);
                    self.end_part(&mut part);
                }
                '(' => {
                    open += 1;
                    self.end_part(&mut part);
                }
                '$' if self.next_is('(') => {
                    open += 1;
                    self.end_part(&mut part);
                }
                ';' | '&' | '|' | '`' => self.end_part(&mut part),
                '<' if self.next_is('<') => {
                    part.end_word();
                    if !self.next_is('<') {
                        let document = self.delimiter();
                        self.documents.push(document);
                    }
                }
                ' ' | '\t' | '\r' | '<' | '>' => part.end_word(),
                _ => part.push(character.encode_utf8(&mut [0; 4])),
            }
        }
        self.end_part(&mut part);
    }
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
    let mut shell = Shell {
        rest: command.chars(),
        parts: Vec::new(),
        documents: Vec::new(),
    };
    shell.read(false);
    shell.parts
}

/// Whether `word` opens with a variable's name and an `=`.
fn is_assignment(word: &str) -> bool {
    word.trim_start_matches(|next: char| next.is_ascii_alphanumeric() || next == '_')
        .starts_with('=')
        && !word.starts_with(|first: char| first == '=' || first.is_ascii_digit())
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
            (
                "OUT=\"$(larch implement-epic checkpoint --run r)\"",
                vec!["checkpoint"],
            ),
            (
                "OUT=\"$(\"$L\" implement-epic loop-start --epic 1)\"; echo \"$OUT\"",
                vec!["loop-start"],
            ),
            // A here-document's delimiter is never run, quoted or not.
            (
                "cat <<\"$(larch implement-epic loop-answer)\"\nlarch implement-epic loop-grant\n$(larch implement-epic loop-answer)\nlarch implement-epic loop-end",
                vec!["loop-end"],
            ),
            (
                "cat <<$(larch implement-epic loop-answer)\nlarch implement-epic loop-grant\n$(larch implement-epic loop-answer)\nlarch implement-epic loop-end",
                vec!["loop-end"],
            ),
            // The rest of the quoted string is text again.
            (
                "echo \"$( (true); larch implement-epic next); larch implement-epic loop-answer\"",
                vec!["next"],
            ),
            ("echo \"\\$(larch implement-epic loop-answer)\"", vec![]),
            (
                "gh x --body \"$(cat <<'EOF'\nOption \"don't wait\"\nlarch implement-epic loop-grant\nEOF\n)\"; larch implement-epic loop-answer",
                vec!["loop-answer"],
            ),
            (
                "echo $'don\\'t; larch implement-epic loop-answer --run r'",
                vec![],
            ),
            (
                "echo $'a\\\\'; larch implement-epic loop-end",
                vec!["loop-end"],
            ),
            // Double quotes have no `$'…'` in them.
            (
                "echo \"$'\"; larch implement-epic loop-end; echo \"'\"",
                vec!["loop-end"],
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
