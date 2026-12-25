//! Reviewer sessions in a step (#9181): the pure decisions `review-cli`
//! takes under protocol 2, apart from the forge and the file system.
//!
//! A reviewer keeps one session for the whole step, its id on the first line
//! of `session-<cli>.md`; a session the CLI lost is replaced in
//! `session-<cli>-<g>.md`, and the last such file is the reviewer's session.
//! The step's session of a reviewer is the one the PR's first counting
//! comment of the file names. Each answer has a writer record,
//! `.<name>.writer`, holding `<cli> <session id>`; an answer whose record
//! names no session the PR holds is set aside, never posted.

/// Whether `id` is a session id: a letter or digit, then letters, digits,
/// `.`, `_`, `:` and `-`.
#[must_use]
pub fn is_session_id(id: &str) -> bool {
    let mut characters = id.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | ':' | '-')
        })
}

/// The session id on a session file's first line.
///
/// # Errors
/// Refuses a file whose first line holds no valid id.
pub fn session_id(file: &str, text: &str) -> Result<String, String> {
    let line = text.lines().next().unwrap_or_default().trim();
    if is_session_id(line) {
        Ok(line.to_owned())
    } else {
        Err(format!("{file} holds no session id on its first line"))
    }
}

/// Whether a session file is in its form: one session id and no other line.
///
/// The id has 8 characters or more and a digit, so a word such as `none` is
/// not taken for one.
#[must_use]
pub fn session_in_form(text: &str) -> bool {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let id = lines.next().unwrap_or_default().trim();
    is_session_id(id)
        && id.len() >= 8
        && id.bytes().any(|byte| byte.is_ascii_digit())
        && session_id("", text).is_ok()
        && lines.next().is_none()
}

/// The session file of `cli`'s generation `g`: `session-<cli>.md` for the
/// first, `session-<cli>-<g>.md` for each replacement.
#[must_use]
pub fn session_file(cli: &str, generation: u32) -> String {
    if generation == 0 {
        format!("session-{cli}.md")
    } else {
        format!("session-{cli}-{generation}.md")
    }
}

/// The generation of `name` if it is one of `cli`'s session files.
#[must_use]
pub fn generation(cli: &str, name: &str) -> Option<u32> {
    let stem = name
        .strip_suffix(".md")?
        .strip_prefix("session-")?
        .strip_prefix(cli)?;
    if stem.is_empty() {
        return Some(0);
    }
    let digits = stem.strip_prefix('-')?;
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|g| *g > 0)
}

/// `cli`'s last session file among `names`, which is its session.
#[must_use]
pub fn last_session_file<'a>(
    cli: &str,
    names: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    names
        .into_iter()
        .filter_map(|name| generation(cli, name))
        .max()
        .map(|g| session_file(cli, g))
}

/// The file a new session of `cli` is kept in: one past the last.
#[must_use]
pub fn next_session_file<'a>(cli: &str, names: impl IntoIterator<Item = &'a str>) -> String {
    let next = names
        .into_iter()
        .filter_map(|name| generation(cli, name))
        .max()
        .map_or(0, |g| g + 1);
    session_file(cli, next)
}

/// The mark a lost session of `cli` leaves: `.session-<cli>.lost`.
#[must_use]
pub fn lost_file(cli: &str) -> String {
    format!(".session-{cli}.lost")
}

/// The line attempt 2 prints when it starts a session in place of a lost
/// one.
#[must_use]
pub fn replaces_line(file: &str, new: &str, old: &str) -> String {
    format!("session {file} {new} replaces {old}")
}

/// The writer record of an answer `name`: `.<name>.writer`.
#[must_use]
pub fn writer_file(name: &str) -> String {
    format!(".{name}.writer")
}

/// The answer whose writer record is named `record`, if it is one's name.
#[must_use]
pub fn written_answer(record: &str) -> Option<&str> {
    record.strip_prefix('.')?.strip_suffix(".writer")
}

/// The second line of a writer record that says its answer is still to be
/// posted (#9525).
const OWED: &str = "owed";

/// Who wrote an answer: a reviewer's CLI and its session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Writer {
    pub cli: String,
    pub session: String,
}

impl Writer {
    #[must_use]
    pub fn new(cli: &str, session: &str) -> Self {
        Self {
            cli: cli.to_owned(),
            session: session.to_owned(),
        }
    }

    /// The record's text: `<cli> <session id>` and a newline.
    #[must_use]
    pub fn text(&self) -> String {
        format!("{} {}\n", self.cli, self.session)
    }

    /// The record's text when it also says that the answer is owed.
    #[must_use]
    pub fn owing_text(&self) -> String {
        format!("{}{OWED}\n", self.text())
    }

    /// The writer in a record that also says that the answer is owed.
    #[must_use]
    pub fn parse_owing(text: &str) -> Option<Self> {
        Self::parse(text).filter(|_| text.lines().nth(1) == Some(OWED))
    }

    /// A record's text read back; `None` for one in no valid form.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines().peekable();
        let line = lines.next()?;
        lines.next_if_eq(&OWED);
        if lines.any(|rest| !rest.trim().is_empty()) {
            return None;
        }
        let (cli, session) = line.split_once(' ')?;
        let cli_ok = !cli.is_empty() && cli.bytes().all(|b| b.is_ascii_lowercase());
        (cli_ok && is_session_id(session)).then(|| Self::new(cli, session))
    }
}

/// The record a syntax refusal of `cli`'s answer `name` leaves for its
/// retry: `.<name>.refused-<cli>`.
#[must_use]
pub fn refused_file(name: &str, cli: &str) -> String {
    format!(".{name}.refused-{cli}")
}

/// A refused answer's record: its session, its assignment's digest and the
/// checker's bounded correction, a line each (#9783).
#[must_use]
pub fn refused_text(session: &str, assignment: &str, correction: &str) -> String {
    format!("{session}\n{assignment}\n{correction}\n")
}

/// What the retry's prompt adds: the correction of `record`, only where it
/// is of this session and this assignment.
#[must_use]
pub fn retry_prompt(record: &str, session: &str, assignment: &str) -> Option<String> {
    let mut lines = record.lines();
    if lines.next() != Some(session) || lines.next() != Some(assignment) {
        return None;
    }
    let correction = lines.next().filter(|line| !line.is_empty())?;
    Some(format!(
        " The checker refused the form of your last answer to this brief: {correction}. Give the complete answer again, whole, in the brief's form."
    ))
}

/// The name an answer is set aside as: `.<name>.set-aside-<session>`, or
/// `unrecorded` where no session is named.
#[must_use]
pub fn set_aside_name(name: &str, session: Option<&str>) -> String {
    format!(".{name}.set-aside-{}", session.unwrap_or("unrecorded"))
}

/// What a resumed call given `--post` does after reading the PR's comments
/// of its session file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionChoice {
    /// The PR has no comment of it: post the local one and read it back.
    Post,
    /// The PR names the local session: resume it.
    Resume,
    /// The PR names another session: write it over the local file
    /// (`adopted <session file>`) and resume it.
    Adopt(String),
}

/// The choice of a resumed call: `pr` is the session the PR's first
/// counting comment names, if any.
#[must_use]
pub fn session_choice(local: &str, pr: Option<&str>) -> SessionChoice {
    match pr {
        None => SessionChoice::Post,
        Some(pr) if pr == local => SessionChoice::Resume,
        Some(pr) => SessionChoice::Adopt(pr.to_owned()),
    }
}

/// What becomes of an answer the PR has not yet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Disposition {
    /// It is the work of the PR's session: post it.
    Post,
    /// Rename it `new_name`, never post it, and print `line`.
    SetAside { new_name: String, line: String },
}

/// A reviewer's own call (no `--for`).
///
/// An answer at its path is posted when its writer names `reviewer`'s PR
/// session, or a substitute's session that `substitute` confirms against
/// the PR; else it is set aside.
///
/// `writer` is the answer's record; one with no record was given one by the
/// caller, as the session the file held before any adopt. `pr` is the
/// reviewer's session on the PR.
#[must_use]
pub fn own_disposition(
    file: &str,
    reviewer: &str,
    writer: &Writer,
    pr: &str,
    substitute: impl Fn(&str) -> Option<String>,
) -> Disposition {
    let posted = if writer.cli == reviewer {
        writer.session == pr
    } else {
        substitute(&writer.cli).is_some_and(|session| session == writer.session)
    };
    if posted {
        return Disposition::Post;
    }
    let new_name = set_aside_name(file, Some(&writer.session));
    let line = if writer.cli == reviewer {
        format!(
            "set aside {file} as {new_name}: session {} wrote it, the PR's is {pr}",
            writer.session
        )
    } else {
        format!(
            "set aside {file} as {new_name}: {}'s session {} wrote it, the PR's is {pr}",
            writer.cli, writer.session
        )
    };
    Disposition::SetAside { new_name, line }
}

/// A substitute's check (`--for <reviewer>`, run by `cli`).
///
/// An answer at the failed reviewer's path is posted only with a valid
/// record naming `cli`'s session on the PR, `pr`; every other answer is set
/// aside, and every answer when `cli` has no session yet.
#[must_use]
pub fn substitute_disposition(
    file: &str,
    cli: &str,
    reviewer: &str,
    writer: Option<&Writer>,
    pr: Option<&str>,
) -> Disposition {
    if let (Some(writer), Some(pr)) = (writer, pr)
        && writer.cli == cli
        && writer.session == pr
    {
        return Disposition::Post;
    }
    let new_name = set_aside_name(file, writer.map(|writer| writer.session.as_str()));
    let wrote = writer.map_or_else(
        || "an unrecorded session".to_owned(),
        |writer| format!("{}'s session {}", writer.cli, writer.session),
    );
    let line = format!(
        "set aside {file} as {new_name}: {wrote} wrote it, the PR's is {}, {cli}'s, whose check --for {reviewer} this is",
        pr.unwrap_or("none yet")
    );
    Disposition::SetAside { new_name, line }
}

#[cfg(test)]
mod tests;
