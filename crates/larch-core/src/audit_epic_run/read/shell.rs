//! What a Bash command runs, read as a shell reads it.
//!
//! Quotes and escapes are taken off, and parts split at `;`, `&`, `|`,
//! newlines, `(` and `)` outside quotes. A redirection's file is no word of
//! its part, and neither are an array's elements.
//!
//! The commands of a `$(…)`, of backticks and of a `<(…)` are parts of their
//! own, and the part around them goes on after them.
//!
//! A `case`'s patterns are no commands, and the `)` after one ends no subshell.
//!
//! A command inside a quoted argument, a comment or a here-document is not
//! run, so it is no part. One in a `$(…)` inside double quotes is run.

use std::{cmp::Reverse, collections::HashMap, str::Chars};

/// A part that was read. Where it began and its words ended is how much of the
/// command was left there.
struct Read {
    start: usize,
    words: Vec<String>,
    ends: Vec<usize>,
    /// How much of the command was left after the `;`, the `&&` or the newline
    /// that ended it; `None` when something else did.
    next: Option<usize>,
    /// How much of the command was left where the innermost subshell it is in
    /// ended; `None` in none.
    subshell: Option<usize>,
}

/// The shell's own words before a command that leave it run.
const RESERVED: [&str; 10] = [
    "if", "then", "elif", "else", "while", "until", "do", "!", "{", "time",
];
/// The commands that run the command after them.
const RUNNERS: [&str; 5] = ["command", "exec", "env", "sh", "bash"];

/// What is open around the part being read.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Open {
    /// A `(…)`, and how many parts were read before it.
    Subshell(usize),
    /// A `case` up to its `in`.
    Case,
    /// A `case` where a pattern, or its `esac`, comes next.
    Pattern,
    /// A `(…)` inside a pattern's word.
    Group,
    /// A `case` past the `)` of a pattern, whose commands are read.
    Branch,
}

/// One part of a command: its words, and the word being read.
#[derive(Default)]
struct Part {
    words: Vec<String>,
    /// How much of the command was left where each word ended.
    ends: Vec<usize>,
    /// Whether any of each word was quoted or escaped: no such word is one of
    /// the shell's own.
    quoted: Vec<bool>,
    word: Option<String>,
    /// Whether any of the word so far was quoted or escaped.
    word_quoted: bool,
    /// Whether the next word is a redirection's file.
    redirected: bool,
    /// How much of the command was left where the part began.
    start: Option<usize>,
    /// How much of the command was left after the word so far.
    left: usize,
    /// How many of its words [`Part::find_case`] has looked at.
    seen: usize,
}

impl Part {
    /// The word was read on from where `from` of the command was left to
    /// where `to` was.
    fn reach(&mut self, from: usize, to: usize) {
        self.start.get_or_insert(from);
        self.left = to;
    }

    fn push(&mut self, text: &str) {
        self.word.get_or_insert_default().push_str(text);
    }

    /// [`Self::push`], for text that was quoted or escaped.
    fn push_quoted(&mut self, text: &str) {
        self.push(text);
        self.word_quoted = true;
    }

    /// End the part, and add it to `parts` when it has a word.
    fn end(&mut self, parts: &mut Vec<Read>) {
        self.end_word();
        let part = std::mem::take(self);
        if !part.words.is_empty() {
            parts.push(Read {
                start: part.start.unwrap_or(0),
                words: part.words,
                ends: part.ends,
                next: None,
                subshell: None,
            });
        }
    }

    /// [`Self::end`], where the next command runs in the same shell: `left` of
    /// the command is left there.
    fn end_before(&mut self, left: usize, parts: &mut Vec<Read>) {
        let read = parts.len();
        self.end(parts);
        if let Some(part) = parts.get_mut(read) {
            part.next = Some(left);
        }
    }

    fn end_word(&mut self) {
        let quoted = std::mem::take(&mut self.word_quoted);
        if let Some(word) = self.word.take()
            && !std::mem::take(&mut self.redirected)
        {
            self.words.push(word);
            self.ends.push(self.left);
            self.quoted.push(quoted);
        }
    }

    /// Follow a `case` through the words read since the last call: open it at
    /// its `case`, go on to its patterns at its `in`, and close it at its
    /// `esac`. One that is quoted is a word like any other.
    fn find_case(&mut self, open: &mut Vec<Open>, parts: &mut Vec<Read>) {
        if self.words.len() == std::mem::replace(&mut self.seen, self.words.len()) {
            return;
        }
        let mut words = self
            .words
            .iter()
            .zip(&self.quoted)
            .map(|(word, quoted)| if *quoted { "" } else { word.as_str() })
            .skip_while(|word| RESERVED.contains(word));
        let first = words.next();
        match open.last() {
            Some(Open::Case) => {
                if words.nth(1) == Some("in") {
                    open.pop();
                    open.push(Open::Pattern);
                    self.end(parts);
                }
            }
            Some(Open::Pattern | Open::Branch) if first == Some("esac") => {
                open.pop();
            }
            Some(Open::Pattern | Open::Group) => {}
            _ => {
                if first == Some("case") && words.next().is_none() {
                    open.push(Open::Case);
                }
            }
        }
    }

    /// Whether `character` is all taken by a `case`'s pattern: a `(` before one
    /// or in it, or the `)` that ends either. A pattern's words are dropped.
    fn passes_pattern(&mut self, character: char, open: &mut Vec<Open>) -> bool {
        let Some(last @ (Open::Pattern | Open::Group)) = open.last().copied() else {
            // Closed before its `in`, it was no `case` of the shell's.
            open.pop_if(|last| character == ')' && *last == Open::Case);
            return false;
        };
        match character {
            ')' => {
                *self = Self::default();
                open.pop();
                if last == Open::Pattern {
                    open.push(Open::Branch);
                }
            }
            '(' => {
                if last == Open::Group || self.word.is_some() {
                    open.push(Open::Group);
                }
            }
            '|' | '\n' => {
                *self = Self::default();
                return false;
            }
            _ => return false,
        }
        true
    }

    /// A `<` or `>` was read: the digits right before it are its descriptor.
    fn redirect(&mut self) {
        self.word
            .take_if(|word| word.bytes().all(|byte| byte.is_ascii_digit()));
        self.end_word();
        self.redirected = true;
    }
}

/// A command being read.
struct Shell<'a> {
    rest: Chars<'a>,
    /// The parts read of the substitutions so far.
    substituted: Vec<Read>,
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
                '$' if runs && self.next_is('(') => text.push_str(&self.substitution(')')),
                _ => text.push(character),
            }
        }
        text
    }

    /// A substitution as written, but opened by `$(`, whose opening was read
    /// and which `close` ends. Its commands are read as parts.
    fn substitution(&mut self, close: char) -> String {
        let inside = self.rest.as_str();
        let mut parts = self.read(Some(close));
        end_subshell(&mut parts, self.rest.as_str().len());
        self.substituted.extend(parts);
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
                let ran = self.substituted.len();
                text.push_str(&self.substitution(')'));
                self.substituted.truncate(ran);
            } else if next == '\\' {
                text.extend(self.rest.next());
            } else {
                text.push(next);
            }
        }
        (text, stripped)
    }

    /// The parts up to the end or, in a substitution, past the `close` that
    /// ends it.
    fn read(&mut self, close: Option<char>) -> Vec<Read> {
        let mut parts = Vec::new();
        let mut part = Part::default();
        let mut open: Vec<Open> = Vec::new();
        loop {
            let left = self.rest.as_str().len();
            let Some(character) = self.rest.next() else {
                break;
            };
            if let Some(quoted) = self.quoted(character, true) {
                part.push_quoted(&quoted);
                part.reach(left, self.rest.as_str().len());
                continue;
            }
            // The words that open and close a `case` count only once ended.
            if " \t\r\n;&|)".contains(character)
                || (character == '(' && open.last() == Some(&Open::Case))
                || close == Some(character)
            {
                part.end_word();
                part.find_case(&mut open, &mut parts);
            }
            if part.passes_pattern(character, &mut open) {
                continue;
            }
            match character {
                '\\' => {
                    if let Some(next) = self.rest.next().filter(|next| *next != '\n') {
                        part.push_quoted(next.encode_utf8(&mut [0; 4]));
                    }
                }
                '#' if part.word.is_none() => while self.next_if(|next| next != '\n').is_some() {},
                '\n' => {
                    if open.last() != Some(&Open::Case) {
                        part.end_before(self.rest.as_str().len(), &mut parts);
                    }
                    let documents = std::mem::take(&mut self.documents);
                    self.rest = past_documents(self.rest.as_str(), documents).chars();
                }
                _ if close == Some(character) && open.is_empty() => break,
                ')' => {
                    part.end(&mut parts);
                    if let Some(Open::Subshell(before)) = open.pop() {
                        end_subshell(&mut parts[before..], self.rest.as_str().len());
                    }
                }
                // An array's elements are not run.
                '(' if part.word.as_ref().is_some_and(|word| word.ends_with('=')) => {
                    self.read(Some(')'));
                }
                '(' => {
                    part.end(&mut parts);
                    open.push(Open::Subshell(parts.len()));
                }
                '$' | '<' | '>' if self.next_is('(') => part.push(&self.substitution(')')),
                '`' => part.push(&self.substitution('`')),
                '&' if self.next_is('>') => {
                    part.end_word();
                    part.redirected = true;
                }
                ';' => {
                    part.end_before(self.rest.as_str().len(), &mut parts);
                    // `;;`, `;&` or `;;&`.
                    if open.last() == Some(&Open::Branch)
                        && self.next_if(|next| matches!(next, ';' | '&')).is_some()
                    {
                        self.next_is('&');
                        open.pop();
                        open.push(Open::Pattern);
                    }
                }
                '&' if self.next_is('&') => {
                    part.end_before(self.rest.as_str().len(), &mut parts);
                }
                '&' | '|' => part.end(&mut parts),
                '<' if self.next_is('<') => {
                    part.end_word();
                    if self.next_is('<') {
                        part.redirected = true;
                    } else {
                        let document = self.delimiter();
                        self.documents.push(document);
                    }
                }
                '<' | '>' => {
                    part.redirect();
                    self.next_if(|next| matches!(next, '&' | '|'));
                }
                ' ' | '\t' | '\r' => part.end_word(),
                _ => part.push(character.encode_utf8(&mut [0; 4])),
            }
            if part.word.is_some() {
                part.reach(left, self.rest.as_str().len());
            }
        }
        part.end(&mut parts);
        parts
    }
}

/// A subshell ended with `left` of the command left: `parts` were read in it,
/// some of them in a subshell of its own.
fn end_subshell(parts: &mut [Read], left: usize) {
    for part in parts {
        part.subshell.get_or_insert(left);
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

/// The parts of `command`, in the order they begin.
fn parts(command: &str) -> Vec<Read> {
    let mut shell = Shell {
        rest: command.chars(),
        substituted: Vec::new(),
        documents: Vec::new(),
    };
    let mut parts = shell.read(None);
    parts.append(&mut shell.substituted);
    parts.sort_by_key(|part| Reverse(part.start));
    parts
}

/// The variable `word` sets and its value, when it is an assignment.
fn assignment(word: &str) -> Option<(&str, &str)> {
    let rest = word.trim_start_matches(|next: char| next.is_ascii_alphanumeric() || next == '_');
    let name = &word[..word.len() - rest.len()];
    let value = rest.strip_prefix('=')?;
    (!name.is_empty() && !name.starts_with(|first: char| first.is_ascii_digit()))
        .then_some((name, value))
}

fn is_assignment(word: &str) -> bool {
    assignment(word).is_some()
}

/// A program a command runs: as written, or as the command set the variable it
/// is named by, and its arguments.
struct Program {
    path: String,
    arguments: Vec<String>,
}

impl Program {
    /// The file name of its path.
    fn name(&self) -> &str {
        base_name(&self.path)
    }

    /// Whether it is larch: `larch` or `larch.sh` after any path, or a
    /// variable set elsewhere with `implement-epic` after it, which nothing
    /// else has.
    fn is_larch(&self) -> bool {
        matches!(self.name(), "larch" | "larch.sh")
            || (self.path.starts_with('$')
                && self
                    .arguments
                    .first()
                    .is_some_and(|word| word == "implement-epic"))
    }

    /// Its first `count` arguments, up to one that is no subcommand.
    fn subcommands(&self, count: usize) -> impl Iterator<Item = &str> {
        self.arguments
            .iter()
            .map(String::as_str)
            .take(count)
            .take_while(|word| is_subcommand(word))
    }
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Whether `word` is lowercase letters, digits, `-` and `_`, a letter first.
fn is_subcommand(word: &str) -> bool {
    word.starts_with(|first: char| first.is_ascii_lowercase())
        && word
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte))
}

/// The variables a command set, as its parts are gone through in the order
/// they begin.
#[derive(Default)]
struct Variables<'a> {
    known: HashMap<&'a str, &'a str>,
    /// The assignments that may not be made yet, the next to be made at the
    /// end. The commands of a `$(…)` in one run before it is made.
    pending: Vec<Pending<'a>>,
    /// What the subshells that are open set, the last set at the end: how much
    /// of the command is left where the subshell ends, the variable, and the
    /// value it had before.
    inside: Vec<(usize, &'a str, Option<&'a str>)>,
}

/// An assignment that may not be made yet.
struct Pending<'a> {
    /// How much of the command is left where it is made.
    at: usize,
    name: &'a str,
    value: &'a str,
    /// [`Read::subshell`] of its part.
    subshell: Option<usize>,
}

impl<'a> Variables<'a> {
    /// Go on to `part`: make the assignments made before it begins, and note
    /// its own when it is nothing but assignments.
    fn enter(&mut self, part: &'a Read) {
        self.go_on_to(part.start);
        // `export` sets its variables once all its words are read.
        let (words, exported) = match part.words.split_first() {
            Some((first, rest)) if first == "export" => (rest, part.ends.last()),
            _ => (&part.words[..], None),
        };
        if words.iter().all(|word| is_assignment(word)) {
            let ends = &part.ends[part.ends.len() - words.len()..];
            let made = words.iter().zip(ends).filter_map(|(word, end)| {
                let (name, value) = assignment(word)?;
                Some(Pending {
                    at: *exported.unwrap_or(end),
                    name,
                    value,
                    subshell: part.subshell,
                })
            });
            self.pending.extend(made.rev());
        }
    }

    /// Go on to where `left` of the command is left: make the assignments made
    /// before it, and undo those of the subshells that ended before it.
    fn go_on_to(&mut self, left: usize) {
        loop {
            let ended = self.inside.last().map(|(end, ..)| *end);
            let made = self.pending.last().map(|next| next.at);
            if ended.max(made).is_none_or(|next| next < left) {
                return;
            }
            if ended >= made {
                if let Some((_, name, before)) = self.inside.pop() {
                    match before {
                        Some(value) => self.known.insert(name, value),
                        None => self.known.remove(name),
                    };
                }
            } else if let Some(next) = self.pending.pop() {
                let before = self.known.insert(next.name, next.value);
                if let Some(end) = next.subshell {
                    self.inside.push((end, next.name, before));
                }
            }
        }
    }

    /// `word`, or the value of the variable that is all of it, when it has
    /// one.
    fn resolved(&self, word: &'a str) -> &'a str {
        word.strip_prefix('$')
            .map(|name| {
                name.strip_prefix('{')
                    .and_then(|name| name.strip_suffix('}'))
                    .unwrap_or(name)
            })
            .and_then(|name| self.known.get(name).copied())
            .filter(|value| !value.is_empty())
            .unwrap_or(word)
    }
}

/// The programs `parts` run, past the words that leave a command run. A
/// variable has the value last set before the program.
fn programs(parts: &[Read]) -> Vec<Program> {
    let mut variables = Variables::default();
    parts
        .iter()
        .filter_map(|part| {
            variables.enter(part);
            let mut words = part.words.iter().skip_while(|word| {
                is_assignment(word)
                    || RESERVED.contains(&word.as_str())
                    || RUNNERS.contains(&word.as_str())
            });
            Some(Program {
                path: variables.resolved(words.next()?).to_owned(),
                arguments: words.cloned().collect(),
            })
        })
        .collect()
}

/// The verb of each `larch implement-epic <verb>` that `command` runs, in
/// order.
#[must_use]
pub fn epic_verbs(command: &str) -> Vec<String> {
    programs(&parts(command))
        .into_iter()
        .filter(Program::is_larch)
        .filter_map(|program| {
            let mut words = program.arguments.into_iter();
            (words.next()? == "implement-epic").then(|| words.next())?
        })
        .collect()
}

/// What `command` runs, as a kind and a name.
///
/// The first that applies: the first `larch` with its family and verb, the
/// first other `<name>.sh` with its subcommand, the command's first word, past
/// each leading `cd <dir>` that a `&&`, a `;` or a newline ends. A name is
/// never a path, and a word no command's name could be is `-`.
#[must_use]
pub fn ran(command: &str) -> (&'static str, String) {
    let parts = parts(command);
    let programs = programs(&parts);
    if let Some(larch) = programs.iter().find(|program| program.is_larch()) {
        let words: Vec<&str> = larch.subcommands(2).collect();
        return ("larch", words.join(" "));
    }
    let is_script = |program: &&Program| {
        let name = program.name();
        name.strip_suffix(".sh")
            .is_some_and(|stem| !stem.is_empty())
            && is_command_name(name)
    };
    if let Some(script) = programs.iter().find(is_script) {
        let words: Vec<&str> = std::iter::once(script.name())
            .chain(script.subcommands(1))
            .collect();
        return ("script", words.join(" "));
    }
    let name = first_word(&parts)
        .map(|word| base_name(word).to_owned())
        .filter(|name| is_command_name(name));
    ("command", name.unwrap_or_else(|| "-".to_owned()))
}

/// The first word `parts` run that is no assignment, past each leading `cd`
/// with another command after it in the same shell.
fn first_word(parts: &[Read]) -> Option<&str> {
    let mut variables = Variables::default();
    let mut first = None;
    // Where the command after a leading `cd` begins at the earliest: what its
    // directory substitutes is no such command.
    let mut after = usize::MAX;
    for part in parts {
        variables.enter(part);
        let Some(word) = part.words.iter().find(|word| !is_assignment(word)) else {
            continue;
        };
        if part.start > after {
            continue;
        }
        first = Some(variables.resolved(word));
        match part.next {
            Some(next) if word == "cd" => after = next,
            _ => break,
        }
    }
    first
}

/// Whether a command could be named `name`: no text of an argument is.
fn is_command_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.+:[]{}!$@~".contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::{epic_verbs, ran};

    #[test]
    fn a_command_is_named_by_what_it_runs() {
        for (command, kind, name) in [
            // larch, wherever the shell runs it.
            (
                "larch implement-epic log --run r",
                "larch",
                "implement-epic log",
            ),
            (
                "cd /x && A=1 bash /x/scripts/larch.sh pr create --title t",
                "larch",
                "pr create",
            ),
            (
                "L=\"/x y/larch.sh\"; \"$L\" bgjob start -- x.sh",
                "larch",
                "bgjob start",
            ),
            ("export L=/x/larch.sh\n${L} status", "larch", "status"),
            ("\"$L\" implement-epic wait", "larch", "implement-epic wait"),
            ("larch --help", "larch", ""),
            ("larch report /Users/me", "larch", "report"),
            (
                "./run.sh; larch implement-epic log",
                "larch",
                "implement-epic log",
            ),
            (
                "larch implement-epic log --text \"$(larch run-log list)\"",
                "larch",
                "implement-epic log",
            ),
            (">out 2>&1 larch run-log list", "larch", "run-log list"),
            // Another script.
            ("/x/scripts/check.sh lint --all", "script", "check.sh lint"),
            ("exec sh ./check.sh /Users/me", "script", "check.sh"),
            ("git status && bash check.sh Fix", "script", "check.sh"),
            // Anything else, by its first word.
            ("echo 'larch implement-epic log'", "command", "echo"),
            (
                "git commit -m \"ran\nlarch.sh pr create\"",
                "command",
                "git",
            ),
            ("git diff # larch.sh pr create", "command", "git"),
            ("# larch.sh pr create\ngit diff", "command", "git"),
            ("cat > f <<'EOF'\nlarch.sh pr create\nEOF", "command", "cat"),
            ("cat x/larch.sh check.sh", "command", "cat"),
            ("cargo test &> check.sh", "command", "cargo"),
            ("cargo test > check.sh 2>&1", "command", "cargo"),
            ("cat <<< check.sh", "command", "cat"),
            (
                "S=/Users/me; T=$(date) FOO=1 /usr/bin/git x",
                "command",
                "git",
            ),
            ("S=/Users/me\nA=1 /usr/bin/git x", "command", "git"),
            ("echo \"$(date)\"", "command", "echo"),
            ("bash -c 'larch implement-epic log'", "command", "bash"),
            ("'a secret' x", "command", "-"),
            ("S=/Users/me", "command", "-"),
            ("", "command", "-"),
        ] {
            assert_eq!(ran(command), (kind, name.to_owned()), "{command}");
        }
    }

    #[test]
    fn a_name_comes_through_substitutions_and_variables() {
        for (command, kind, name) in [
            // What follows a substitution is its command's, not a command.
            (
                "printf '%s\\n' $(date) 'larch.sh' private words",
                "command",
                "printf",
            ),
            ("printf `date` larch.sh private", "command", "printf"),
            ("diff <(date) larch.sh private", "command", "diff"),
            ("A=(larch.sh private) git x", "command", "git"),
            ("echo $(larch run-log list) x", "larch", "run-log list"),
            ("echo `larch run-log list` x", "larch", "run-log list"),
            ("cat <(larch run-log list)", "larch", "run-log list"),
            ("$(git root)/larch.sh pr create", "larch", "pr create"),
            // A variable has the value it was last given.
            (
                "P=echo && \"$P\" private words && P=larch",
                "command",
                "echo",
            ),
            (
                "P=echo; P=larch; $P run-log list; P=echo",
                "larch",
                "run-log list",
            ),
            // One set in a subshell ends with it.
            ("P=echo; X=$(P=larch); $P private words", "command", "echo"),
            ("P=echo; (P=larch); $P private words", "command", "echo"),
            (
                "P=echo; (P=larch; (P=cat); $P run-log list)",
                "larch",
                "run-log list",
            ),
            ("(P=larch); $P private words", "command", "$P"),
            // An assignment is made after the commands of its own `$(…)`.
            (
                "P=echo && P=$(\"$P\" private words)/larch.sh",
                "command",
                "echo",
            ),
            (
                "P=echo; P=\"$($P private words)/larch.sh\"; $P run-log list",
                "larch",
                "run-log list",
            ),
            ("P=larch OUT=$($P run-log list)", "larch", "run-log list"),
            ("P=echo; O=$($P private) P=larch", "command", "echo"),
            (
                "P=echo; export P=larch O=$($P private)",
                "command",
                "export",
            ),
            (
                "L=$(command -v larch); \"$L\" implement-epic log",
                "larch",
                "implement-epic log",
            ),
            (
                "export L=`which larch`; $L implement-epic log",
                "larch",
                "implement-epic log",
            ),
            (
                "L=; \"$L\" implement-epic log",
                "larch",
                "implement-epic log",
            ),
        ] {
            assert_eq!(ran(command), (kind, name.to_owned()), "{command}");
        }
    }

    #[test]
    fn a_case_pattern_ends_no_subshell() {
        for (command, kind, name) in [
            (
                "P=echo; (case x in x) P=larch ;; esac); $P private words",
                "command",
                "case",
            ),
            (
                "P=echo; X=$(case x in x) P=larch ;; esac); $P private words",
                "command",
                "case",
            ),
            (
                "P=echo; X=`case x in x) P=larch;; esac`; $P private words",
                "command",
                "case",
            ),
            (
                "P=echo; (case $1 in\n a | b) P=cat;;\n (@(c|d)) P=cat;& *) P=larch\nesac; :); $P private words",
                "command",
                "case",
            ),
            (
                "P=echo; (case a in x) case b\nin y) :;; esac;; z) P=larch; esac>/x); $P private words",
                "command",
                "case",
            ),
            (
                "P=echo; (case x in esac; P=larch); $P private words",
                "command",
                "case",
            ),
            (
                "case x in x) (P=cat); P=larch;; esac; $P run-log list",
                "larch",
                "run-log list",
            ),
            (
                "(echo case x) && larch run-log list",
                "larch",
                "run-log list",
            ),
            // A pattern is no command.
            (
                "case $1 in larch | larch.sh) git x;; esac",
                "command",
                "case",
            ),
        ] {
            assert_eq!(ran(command), (kind, name.to_owned()), "{command}");
        }
    }

    #[test]
    fn a_quoted_word_is_no_keyword_of_a_case() {
        for esac in [
            "'esac'", "\"esac\"", "$'esac'", "\\esac", "e\"sac\"", "esac''",
        ] {
            for command in [
                format!("P=echo; (case 'esac' in {esac}) P=larch ;; esac); $P private words"),
                format!("P=echo; X=$(case 'esac' in {esac}) P=larch ;; esac); $P private words"),
                format!("P=echo; (case x in x) {esac}; P=larch ;; esac); $P private words"),
            ] {
                assert_eq!(ran(&command), ("command", "case".to_owned()), "{command}");
            }
        }
        // It opens no `case` either, whose patterns would be no commands.
        for command in [
            "'case' x in; larch run-log list | cat",
            "c\\ase x in; larch run-log list | cat",
            "'time' case x in; larch run-log list | cat",
        ] {
            assert_eq!(
                ran(command),
                ("larch", "run-log list".to_owned()),
                "{command}"
            );
        }
    }

    #[test]
    fn a_leading_cd_gives_its_name_to_the_command_after_it() {
        for (command, name) in [
            ("cd /x && git status", "git"),
            ("cd /x; git status", "git"),
            ("cd /x\ngit status", "git"),
            ("A=1; cd /x && B=2 cd y && B=2 /usr/bin/git x", "git"),
            (
                "cd \"$(git rev-parse --show-toplevel)\" && cargo test",
                "cargo",
            ),
            ("P=cargo; cd /x && $P test", "cargo"),
            ("cd /x && (cargo test)", "cargo"),
            ("cd /x && 'a secret'", "-"),
            // No command runs after it in its shell.
            ("cd /x", "cd"),
            ("cd /x;", "cd"),
            ("cd /x && A=1", "cd"),
            ("cd /x || git status", "cd"),
            ("cd /x | git status", "cd"),
            ("cd /x & git status", "cd"),
            // One that isn't leading.
            ("git status; cd /x && cargo test", "git"),
        ] {
            assert_eq!(ran(command), ("command", name.to_owned()), "{command}");
        }
        assert_eq!(
            ran("cd /x && ./check.sh lint"),
            ("script", "check.sh lint".to_owned())
        );
    }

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
                "L=$(command -v larch); \"$L\" implement-epic log",
                vec!["log"],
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
