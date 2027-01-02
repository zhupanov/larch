//! The reviewers' records in comments, and their way back (#9550).
//!
//! A comment holds one record whole, under a marker that names the review and
//! the file. What a session on another machine needs of a review comes back
//! from the comments alone: every answer, and every conversation with its
//! sessions, attempts and usage. The replies as the programs gave them, the
//! files staged for a call and the programs' own sessions stay on the machine.

use super::{
    call::{CallId, Duty},
    checked::Checked,
    confirmed::Confirmed,
    conversation::{Conversation, ConversationId, review_of},
    evidence::{AnswerFile, Findings, parse_unit, unit_name, worker},
    record::{Record, RecordRef, read, take, write},
    subject::{Assignment, Digest, ItemId, Party, Place, Revision, Unit, WHOLE},
    verdict::Verdicts,
};
use crate::{
    implement_epic::{
        epic_snapshot::is_kept_private,
        panel_answer::{Fault, no_key_mark},
        rounds::{IdComment, frame, longest_backtick_run, order_key, unframe},
        settings::limits,
        sorting::record::is_private,
        table::{epic_digest, epic_mark, run_slug},
    },
    redact_issue_text_outbound,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Write as _},
};

/// What the file name of a conversation begins with.
const CONVERSATION: &str = "conversation-";
/// What the name of a comment with several files begins with.
const BUNDLE: &str = "bundle-";
/// What the line before each file of a bundle begins with. No line of a record does.
const EACH: &str = "%% ";
/// What the name of a file by its path in the step's directory begins with.
const AT: &str = "at:";
/// What the name of a file whose text is kept private begins with.
const WITHHELD: &str = "withheld:";

/// The fields that name something of the caller's: a subject, a step, a check,
/// a pull request, a project or an assignment, or an item by one of them, or a run's
/// directory. A name can look like a key, and a changed one names something else.
pub(super) const NAMES: [&str; 12] = [
    "subject",
    "step",
    "check",
    "of",
    "assignment",
    "item",
    "id",
    "project",
    "defect",
    "first",
    "pr",
    "run",
];

/// The fields besides [`NAMES`] that name what a repository has: its files and branches.
/// larch reads these from git and the forge itself. In a reviewer's answer such a field is
/// a text like any other.
const OF_REPOSITORY: [&str; 6] = ["path", "paths", "name", "branch", "source", "target"];

/// `record` with every text in it in its public form. Names stay as they are.
///
/// This is taken once, when an answer is read and before anything is kept or
/// refers to it: the file and the comment then hold the same text, and a
/// reference resolves alike in both.
///
/// # Errors
/// A text whose secrets can't be taken out, such as one with the BEGIN mark of
/// a private key: redacting would cut it there. And what [`Record::check`]
/// refuses.
pub fn public<T: Record>(record: &T) -> Result<T, Fault> {
    record.check().map_err(Fault::new)?;
    let failed = |error: serde_json::Error| Fault::new(error.to_string());
    let mut value = serde_json::to_value(record).map_err(failed)?;
    scrub(&mut value)?;
    serde_json::from_value(value).map_err(failed)
}

fn scrub(value: &mut Value) -> Result<(), Fault> {
    match value {
        Value::String(text) => {
            no_key_mark(text)?;
            *text = redact_issue_text_outbound(text)
                .map_err(|_| Fault::new("a secret in it can't be taken out".to_owned()))?;
            Ok(())
        }
        Value::Array(items) => items.iter_mut().try_for_each(scrub),
        Value::Object(fields) => (fields.iter_mut())
            .filter(|(name, value)| !(value.is_string() && NAMES.contains(&name.as_str())))
            .try_for_each(|(_, value)| scrub(value)),
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
    }
}

/// A record that is the answer of a reviewer.
pub trait Answer: Record + Clone + PartialEq + Send + Sync {
    /// The one file that holds it.
    fn file(&self) -> AnswerFile;

    /// The attempts that gave it.
    fn calls(&self) -> &[CallId];

    /// What it was given about, where the record tells.
    fn revisions(&self) -> &[Revision];

    /// The records that it can't be read without.
    fn needs(&self) -> Vec<&RecordRef> {
        Vec::new()
    }

    /// Whether it counts in the place of `earlier`.
    fn extends(&self, _earlier: &Self) -> bool {
        false
    }

    /// Those of its kind in `restored`.
    fn among(restored: &Restored) -> &BTreeMap<AnswerFile, Self>;
}

impl Answer for Findings {
    fn file(&self) -> AnswerFile {
        AnswerFile::of(&self.call)
    }

    fn calls(&self) -> &[CallId] {
        std::slice::from_ref(&self.call)
    }

    fn revisions(&self) -> &[Revision] {
        &self.revisions
    }

    fn among(restored: &Restored) -> &BTreeMap<AnswerFile, Self> {
        &restored.findings
    }
}

impl Answer for Checked {
    fn file(&self) -> AnswerFile {
        AnswerFile::of(&self.call)
    }

    fn calls(&self) -> &[CallId] {
        std::slice::from_ref(&self.call)
    }

    fn needs(&self) -> Vec<&RecordRef> {
        vec![&self.repairs]
    }

    fn revisions(&self) -> &[Revision] {
        &self.revisions
    }

    fn among(restored: &Restored) -> &BTreeMap<AnswerFile, Self> {
        &restored.checks
    }
}

impl Answer for Confirmed {
    /// That of its own duty, also where another call was asked for it too.
    fn file(&self) -> AnswerFile {
        AnswerFile {
            duty: Duty::Confirm,
            ..AnswerFile::of(&self.call)
        }
    }

    fn calls(&self) -> &[CallId] {
        std::slice::from_ref(&self.call)
    }

    fn revisions(&self) -> &[Revision] {
        &self.revisions
    }

    /// A call for it alone is made where the word given beside another call no longer
    /// holds, so its answer takes that one's place.
    fn extends(&self, earlier: &Self) -> bool {
        self.call.duty == Duty::Confirm && earlier.call.duty != Duty::Confirm
    }

    fn among(restored: &Restored) -> &BTreeMap<AnswerFile, Self> {
        &restored.confirmed
    }
}

impl Answer for Verdicts {
    fn file(&self) -> AnswerFile {
        AnswerFile::of(&self.call)
    }

    fn calls(&self) -> &[CallId] {
        std::slice::from_ref(&self.call)
    }

    fn needs(&self) -> Vec<&RecordRef> {
        std::iter::once(&self.claims).chain(&self.shown).collect()
    }

    fn revisions(&self) -> &[Revision] {
        &[]
    }

    fn among(restored: &Restored) -> &BTreeMap<AnswerFile, Self> {
        &restored.verdicts
    }
}

/// The file of a role's conversation on one assignment:
/// `conversation-<role>[.<assignment>].md`.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ConversationFile {
    pub role: Party,
    pub assignment: Assignment,
}

impl ConversationFile {
    /// Read a name back; `None` for a name of any other form.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        let whose = name.strip_prefix(CONVERSATION)?.strip_suffix(".md")?;
        let (role, assignment) = whose.split_once('.').unwrap_or((whose, WHOLE));
        let file = Self {
            role: worker(role)?,
            assignment: Assignment::new(assignment).ok()?,
        };
        (file.to_string() == name).then_some(file)
    }
}

impl fmt::Display for ConversationFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{CONVERSATION}{}", self.role)?;
        if self.assignment.as_str() != WHOLE {
            write!(f, ".{}", self.assignment)?;
        }
        f.write_str(".md")
    }
}

/// The marker line of the comment that holds the file `name` of the review
/// `unit`. Names that look like a key are spelled as in the record.
#[must_use]
pub fn marker(unit: &Unit, name: &str) -> String {
    let line = |names: &str| format!("<!-- implement-epic:{names} -->");
    let names = format!("{}:{name}", unit_name(unit));
    let plain = line(&names);
    if is_public(&plain) {
        plain
    } else {
        line(&escaped(&names))
    }
}

/// Whether the forge takes nothing out of `text`.
fn is_public(text: &str) -> bool {
    redact_issue_text_outbound(text).is_ok_and(|kept| kept == text)
}

/// Read a [`marker`] back: the review, and the name of a file, with
/// `:<k>/<n>:<digest>` after it where the comment holds part `k` of `n`.
#[must_use]
pub fn parse_marker(line: &str) -> Option<(Unit, String)> {
    let line = plain(line);
    let (unit, name) = line
        .strip_prefix("<!-- implement-epic:")?
        .strip_suffix(" -->")?
        .split_once(':')?;
    Some((parse_unit(unit)?, name.to_owned()))
}

/// The answer that `text`, the content of `file`, holds: that of `place` alone,
/// whichever attempt gave it.
///
/// # Errors
/// What can't be read, and another record.
pub fn read_answer<T: Answer>(place: &Place, file: &AnswerFile, text: &str) -> Result<T, String> {
    let answer: T = take(&file.to_string(), text).map_err(|fault| fault.to_string())?;
    let id = answer.id();
    if answer.file() == *file && id.as_ref() == place {
        Ok(answer)
    } else {
        Err(format!("{file} is another record, {id}"))
    }
}

/// The comments that hold `text`, the content of the file `name` of `unit`: one,
/// or several where it is longer than a comment may be. The forge takes secrets
/// out of a comment by itself, so what it would change isn't posted, nor what it
/// would change in the whole: a secret that two parts share shows in neither.
fn comments(unit: &Unit, name: &str, what: &str, text: &str) -> Result<Vec<String>, String> {
    framed(unit, name, what, (text, &spelled(text)?))
}

/// [`comments`] of a text that is spelled as `shown` there.
fn framed(
    unit: &Unit,
    name: &str,
    what: &str,
    (text, shown): (&str, &str),
) -> Result<Vec<String>, String> {
    let whole = frame(&marker(unit, name), what, shown, "\n");
    let mut are_public = is_public(&whole);
    let bodies = if whole.len() <= limits::COMMENT_SPLIT {
        vec![whole]
    } else {
        let digest = short(text);
        let part = |k: usize, n: usize, text: &str| {
            let marker = marker(unit, &format!("{name}:{k}/{n}:{digest}"));
            frame(&marker, what, text, "\n")
        };
        let budget = limits::COMMENT_SPLIT - part(99_999, 99_999, "").len();
        let mut chunks = Vec::new();
        let mut rest = shown;
        while !rest.is_empty() {
            let mut cut = rest.floor_char_boundary(budget);
            // Both fences are longer than the longest run of backticks in it.
            loop {
                let needed = cut + 2 * (longest_backtick_run(&rest[..cut]) + 3);
                if needed <= budget {
                    break;
                }
                cut = rest.floor_char_boundary(cut - (needed - budget).div_ceil(3));
            }
            let (chunk, after) = rest.split_at(cut);
            // The reader takes this line's end off again.
            chunks.push(format!("{chunk}\n"));
            rest = after;
        }
        let n = chunks.len();
        (chunks.iter().enumerate())
            .map(|(at, chunk)| part(at + 1, n, chunk))
            .collect()
    };
    are_public &= bodies.iter().all(|body| is_public(body));
    if are_public {
        Ok(bodies)
    } else {
        Err(format!(
            "{name} is not in its public form: it was not posted"
        ))
    }
}

/// The start of the digest of `text`.
fn short(text: &str) -> String {
    Digest::of(text).as_str()[..16].to_owned()
}

/// `text`, a record's, with each name in it that redacting would change spelled
/// otherwise in JSON. It is read as before.
pub(super) fn spelled(text: &str) -> Result<String, String> {
    fn names<'a>(value: &'a Value, found: &mut BTreeSet<&'a str>) {
        match value {
            Value::Array(items) => items.iter().for_each(|item| names(item, found)),
            Value::Object(fields) => {
                for (field, value) in fields {
                    let field = field.as_str();
                    let of_repository = OF_REPOSITORY.contains(&field);
                    match value {
                        Value::String(name) if of_repository || NAMES.contains(&field) => {
                            found.insert(name);
                        }
                        Value::Array(all) if of_repository => {
                            found.extend(all.iter().filter_map(Value::as_str));
                        }
                        _ => names(value, found),
                    }
                }
            }
            _ => {}
        }
    }
    let value: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let mut found = BTreeSet::new();
    names(&value, &mut found);
    let mut shown = text.to_owned();
    for name in found {
        let literal = serde_json::to_string(name).map_err(|error| error.to_string())?;
        if !is_public(&literal) {
            shown = shown.replace(&literal, &format!("\"{}\"", escaped(name)));
        }
    }
    if plain(&shown) == text {
        Ok(shown)
    } else {
        Err("it can't be spelled for a comment".to_owned())
    }
}

/// `name` as [`spelled`] writes it, with an escape for each character that a key can
/// have. JSON as records are written has none for such a character: a text's own
/// backslash is two there. Every other character stays as it is written there.
fn escaped(name: &str) -> String {
    name.chars().fold(String::new(), |mut text, character| {
        if character.is_ascii_graphic() && !matches!(character, '"' | '\\') {
            let _ = write!(text, "\\u{:04x}", u32::from(character));
        } else {
            let own = Value::from(character.to_string()).to_string();
            text.push_str(&own[1..own.len() - 1]);
        }
        text
    })
}

/// What [`escaped`] wrote at the start of `text`, one ASCII character of a name.
fn unescaped(text: &str) -> Option<char> {
    let code = text.strip_prefix("\\u00")?.get(..2)?;
    let byte = u8::from_str_radix(code, 16).ok()?;
    byte.is_ascii_graphic().then(|| char::from(byte))
}

fn plain(shown: &str) -> String {
    let mut text = String::with_capacity(shown.len());
    let mut rest = shown;
    while let Some(at) = rest.find('\\') {
        text.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(character) = unescaped(rest) {
            text.push(character);
            rest = &rest[6..];
        } else {
            let escape = rest.chars().take(2).map(char::len_utf8).sum();
            text.push_str(&rest[..escape]);
            rest = &rest[escape..];
        }
    }
    text + rest
}

/// The comments that hold `answer`.
///
/// # Errors
/// What [`Record::check`] refuses, and an answer not in its [`public`] form,
/// which would come back as another.
pub fn answer_comments<T: Answer>(answer: &T) -> Result<Vec<String>, String> {
    let file = answer.file();
    if public(answer).map_err(|fault| fault.to_string())? != *answer {
        return Err(format!(
            "{file} is not in its public form: it was not posted"
        ));
    }
    let what = match file.duty {
        Duty::Search => "Findings",
        Duty::Position | Duty::Discuss => "Verdicts",
        Duty::Check => "Check of the repairs by",
        Duty::Confirm => "Confirmation of the demanded checks by",
    };
    let of = if matches!(file.duty, Duty::Check | Duty::Confirm) {
        ""
    } else {
        "of "
    };
    let whose = (file.stands_for.as_ref()).map_or_else(
        || file.reviewer.to_string(),
        |role| format!("{} for {role}", file.reviewer),
    );
    let id = answer.id();
    let place = id.as_ref();
    let what = format!("{what} {of}{whose} in round {}", place.round);
    let name = file.to_string();
    comments(&place.unit, &name, &what, &write(answer)?)
}

/// `conversation` as its comment holds it.
///
/// # Errors
/// As [`public`].
pub fn shown(conversation: &Conversation) -> Result<Conversation, Fault> {
    public(&conversation.without_output())
}

/// The comments that hold `conversation` as [`shown`]. It is posted again as
/// the conversation goes on.
///
/// # Errors
/// As [`public`].
pub fn conversation_comments(conversation: &Conversation) -> Result<Vec<String>, String> {
    let shown = shown(conversation).map_err(|fault| fault.to_string())?;
    let id = &shown.id;
    let file = ConversationFile {
        role: id.reviewer.clone(),
        assignment: id.assignment.clone(),
    };
    comments(
        &id.as_ref().unit,
        &file.to_string(),
        &format!(
            "The conversation of {}, {} calls",
            id.reviewer,
            shown.calls.len()
        ),
        &write(&shown)?,
    )
}

/// `text`, a record's of a review of the epic `subject`, as a comment in `project` holds it.
///
/// There [`epic_mark`] names the epic, also where a run's name begins with it. Names and
/// digests are those of `text`, which [`restore`] gives back.
#[must_use]
pub fn told_in(text: &str, subject: &str, project: &str) -> String {
    let mark = epic_mark(subject, project);
    if mark == subject {
        return text.to_owned();
    }
    let (of_run, marked) = run_names(subject);
    text.replace(&format!("\"{subject}\""), &format!("\"{mark}\""))
        .replace(&of_run, &marked)
}

/// What the field with the name of a run of the epic `subject` begins with in a record as
/// [`write`] has it, and what it does where the epic has its digest.
fn run_names(subject: &str) -> (String, String) {
    // A later review of the epic has its number behind the name.
    let name = subject.split(',').next().unwrap_or_default();
    let start = |name: &str| format!("\"run\": \"{name}-");
    (start(&run_slug(name)), start(&epic_digest(name)))
}

/// The comments in `project` that hold `record`, one that answers refer to, such as a
/// round's claims or its repairs, and its name.
///
/// # Errors
/// As [`answer_comments`].
pub fn record_comments<T: Record>(
    record: &T,
    project: &str,
) -> Result<(RecordRef, Vec<String>), String> {
    let text = write(record)?;
    let name = RecordRef::of(record, &text);
    let what = format!("Record {} of round {}", name.record, name.place.round);
    let text = told_in(&text, &name.place.subject, project);
    let comments = comments(&name.place.unit, &name.file(), &what, &text)?;
    Ok((name, comments))
}

/// One file of a review, as its comments hold it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Posted {
    /// That of an answer or a conversation, [`Posted::at`], or that of a file that is
    /// kept private.
    pub name: String,
    pub text: String,
}

impl Posted {
    /// A file by its path in the step's directory.
    #[must_use]
    pub fn at(path: &str, text: String) -> Self {
        Self {
            name: format!("{AT}{path}"),
            text,
        }
    }

    /// The round that it is of, `None` for a conversation.
    fn round(&self) -> Option<u8> {
        match self.name.strip_prefix(AT) {
            Some(path) => path
                .strip_prefix("review-")?
                .split_once('/')?
                .0
                .parse()
                .ok(),
            None => AnswerFile::parse(&self.name).map(|file| file.round),
        }
    }
}

/// `files` as everyone may read them.
///
/// From the first round on in which something said of
/// a claim or an item is about security, or may be, each record is only named, with the
/// numbers of these: another record can tell of it in other words. Those for which
/// `silent` holds have no words of a claim.
///
/// # Errors
/// One that is no JSON.
pub fn for_everyone(
    files: Vec<Posted>,
    silent: &dyn Fn(&Posted) -> bool,
) -> Result<Vec<Posted>, String> {
    let mut found = Vec::new();
    for file in &files {
        let mut claims = BTreeSet::new();
        if !silent(file) {
            let value: Value =
                serde_json::from_str(&file.text).map_err(|why| format!("{}: {why}", file.name))?;
            private_in(&value, &mut claims);
        }
        found.push(claims);
    }
    let first = (files.iter().zip(&found))
        .filter(|(_, claims)| !claims.is_empty())
        .filter_map(|(file, _)| file.round())
        .min();
    let Some(first) = first else {
        return Ok(files);
    };
    let all: BTreeSet<String> = found.iter().flatten().cloned().collect();
    let shown = files.into_iter().zip(found).map(|(file, own)| {
        if silent(&file) || file.round().is_none_or(|round| round < first) {
            return Ok(file);
        }
        let claims = if own.is_empty() { &all } else { &own };
        Ok(Posted {
            name: format!("{WITHHELD}{}", file.name),
            text: serde_json::to_string(claims).map_err(|why| why.to_string())? + "\n",
        })
    });
    shown.collect()
}

/// `files` of a review that is kept private: each is only named, but for those for which
/// `silent` holds, as with [`for_everyone`].
#[must_use]
pub fn named_alone(files: Vec<Posted>, silent: &dyn Fn(&Posted) -> bool) -> Vec<Posted> {
    let shown = files.into_iter().map(|file| {
        if silent(&file) {
            return file;
        }
        Posted {
            name: format!("{WITHHELD}{}", file.name),
            text: "[]\n".to_owned(),
        }
    });
    shown.collect()
}

/// Every text in `value`, but for the names of reviews and commits.
fn said_in(value: &Value, said: &mut Vec<String>) {
    match value {
        Value::String(text) => said.push(text.clone()),
        Value::Array(all) => all.iter().for_each(|it| said_in(it, said)),
        Value::Object(all) => (all.iter())
            .filter(|(name, _)| !matches!(name.as_str(), "place" | "revisions" | "call" | "calls"))
            .for_each(|(_, it)| said_in(it, said)),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// Whether what `record` says is about security, or may be.
pub(crate) fn is_sensitive(record: &impl serde::Serialize) -> bool {
    // One that can't be read is told to nobody.
    serde_json::to_value(record).map_or(true, |value| {
        let mut said = Vec::new();
        said_in(&value, &mut said);
        is_private(&said.join("\n"), [])
    })
}

/// Whether what `record` says of a claim, an item or a finding, or in a reviewer's
/// judgment without one, is about security, or may be.
#[must_use]
pub fn tells_private(record: &impl serde::Serialize) -> bool {
    let mut claims = BTreeSet::new();
    serde_json::to_value(record).map_or(true, |value| {
        private_in(&value, &mut claims);
        !claims.is_empty()
    })
}

/// What a record calls the claim, the item or the finding that `value` tells of.
fn told_of(value: &serde_json::Map<String, Value>) -> Option<String> {
    let text = |name: &str| value.get(name).and_then(Value::as_str);
    let item = (value.get("cause"))
        .and_then(|cause| cause.get("item"))
        .and_then(Value::as_str);
    let own = text("id").or_else(|| text("item"));
    // `claim` is that of one which was joined to another.
    if let Some(name) = own.or_else(|| text("claim")).or(item) {
        return Some(name.to_owned());
    }
    text("title")?;
    Some((value.get("number")).map_or_else(
        || "a new claim".to_owned(),
        |number| format!("finding {number}"),
    ))
}

/// Whether `value` is a claim that came of what is kept on this machine.
fn is_kept(value: &serde_json::Map<String, Value>) -> bool {
    let carried = value.get("carried").and_then(Value::as_array);
    let mut carried = carried.into_iter().flatten().filter_map(Value::as_str);
    value.get("kept") == Some(&Value::Bool(true))
        || carried.any(|it| ItemId::new(it).is_ok_and(|it| is_kept_private(&it)))
}

/// Whether `value` is a reviewer's judgment on what has no name among the claims, and
/// about security: on a failed job, a conflict, a demanded check or an obligation. What
/// was judged is named by others, so only the reviewer's own words count.
fn judged_in_private(value: &serde_json::Map<String, Value>) -> bool {
    let unseen = value.get("result").and_then(|it| it.get("no"));
    let own = ["done", "holds"].iter().any(|it| value.contains_key(*it));
    (own.then(|| value.get("why")).flatten())
        .or(unseen)
        .is_some_and(is_sensitive)
}

/// The claims, items and findings in `value` that are about security, and `a check` for
/// a judgment that names none.
fn private_in(value: &Value, claims: &mut BTreeSet<String>) {
    match value {
        Value::Array(all) => all.iter().for_each(|it| private_in(it, claims)),
        Value::Object(all) => {
            if let Some(name) = told_of(all) {
                if is_sensitive(value) || is_kept(all) {
                    claims.insert(name);
                }
            } else if is_kept(all) {
                // What said a known claim again has that claim's reference alone.
                let of = all.get("claim").and_then(|it| it.get("claim"));
                let name = of.and_then(Value::as_str).unwrap_or("a claim");
                claims.insert(name.to_owned());
            } else if judged_in_private(all) {
                claims.insert("a check".to_owned());
            }
            // The judge's word on a group, and the owner's on what was due, name nothing
            // themselves.
            let list = |name: &str| all.get(name).and_then(Value::as_array);
            if let (Some(group), Some(outcome)) = (list("claims"), all.get("outcome"))
                && is_sensitive(outcome)
            {
                let names = group.iter().filter_map(Value::as_str);
                claims.extend(names.map(str::to_owned));
            }
            if let (Some(due), Some(answers)) = (list("due"), list("answers")) {
                let told = due.iter().zip(answers).filter(|(_, it)| is_sensitive(it));
                claims.extend(told.map(|(due, _)| {
                    (due.as_object().and_then(told_of)).unwrap_or_else(|| "a repair".to_owned())
                }));
            }
            all.values().for_each(|it| private_in(it, claims));
        }
        _ => {}
    }
}

/// Whether the comment `body` holds several files of a review.
#[must_use]
pub fn is_bundle(body: &str) -> bool {
    let marked = body.lines().next().map(str::trim_end);
    let marked = marked.and_then(parse_marker);
    marked.is_some_and(|(_, name)| name.starts_with(BUNDLE))
}

/// Every file of the child review of `step` that `comments` by one of `accounts` hold:
/// its name as that of a round file, the comment, and the newest text of the name. Then
/// why each other one doesn't count.
#[must_use]
pub fn round_files(
    step: &str,
    comments: &[IdComment],
    accounts: &[&str],
) -> (BTreeMap<String, (String, String)>, Vec<String>) {
    let (mut files, mut skipped) = (BTreeMap::new(), Vec::new());
    let own = |one: &Held<'_>| matches!(&one.unit, Unit::Child { step: own } if own == step);
    for one in held(comments, accounts).into_iter().filter(own) {
        match one.text {
            Ok(text) => {
                let name = one.name.strip_prefix(AT).unwrap_or(&one.name);
                let bare = (name.strip_suffix(".json")).or_else(|| name.strip_suffix(".md"));
                let name = bare.unwrap_or(name).replace(['/', ':'], "-") + ".md";
                files.insert(name, (one.id.to_owned(), text));
            }
            Err(why) => skipped.push(format!("{} comment {}: {why}", one.name, one.id)),
        }
    }
    (files, skipped)
}

/// The comments that hold `files` together: one, or several where they are longer than
/// a comment may be, and then all of them count or none.
///
/// # Errors
/// As [`answer_comments`].
pub fn bundle_comments(unit: &Unit, files: &[Posted]) -> Result<Vec<String>, String> {
    let (mut text, mut shown) = (String::new(), String::new());
    for file in files {
        let line = format!("{EACH}{}\n", file.name);
        let own = spelled(&file.text).map_err(|why| format!("{}: {why}", file.name))?;
        text.push_str(&(line.clone() + &file.text));
        shown.push_str(&(line + &own));
    }
    let names: Vec<&str> = files.iter().map(|it| it.name.as_str()).collect();
    let what = format!("Records of the review: {}", names.join(", "));
    let name = format!("{BUNDLE}{}.md", short(&text));
    if plain(&shown) != text {
        return Err(format!("{name} can't be spelled for a comment"));
    }
    framed(unit, &name, &what, (&text, &shown))
}

/// The files that the comment `one` holds: itself, or those of a bundle.
fn unbundled<'a>(one: Held<'a>, held: &mut Vec<Held<'a>>) {
    if !one.name.starts_with(BUNDLE) {
        held.push(one);
        return;
    }
    let text = match &one.text {
        Ok(text) if one.name == format!("{BUNDLE}{}.md", short(text)) => text,
        Ok(_) => {
            let why = "its text is not the one that its name tells".to_owned();
            held.push(Held {
                text: Err(why),
                ..one
            });
            return;
        }
        Err(_) => {
            held.push(one);
            return;
        }
    };
    let mut files: Vec<Held<'a>> = Vec::new();
    for line in text.split_inclusive('\n') {
        if let Some(name) = line.strip_prefix(EACH) {
            files.push(Held {
                id: one.id,
                unit: one.unit.clone(),
                name: name.trim_end().to_owned(),
                text: Ok(String::new()),
            });
        } else if let Some(Held { text: Ok(text), .. }) = files.last_mut() {
            text.push_str(line);
        }
    }
    held.extend(files);
}

/// What a review's comments hold.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Restored {
    /// Of each file, the record of the first comment that counts.
    pub findings: BTreeMap<AnswerFile, Findings>,
    pub checks: BTreeMap<AnswerFile, Checked>,
    pub confirmed: BTreeMap<AnswerFile, Confirmed>,
    pub verdicts: BTreeMap<AnswerFile, Verdicts>,
    /// Of each conversation, the record that goes on from every other one.
    pub conversations: BTreeMap<ConversationFile, Conversation>,
    /// Why each other comment of the review doesn't count.
    pub skipped: Vec<String>,
    /// The text of each other record, by [`RecordRef::file`].
    pub records: BTreeMap<String, String>,
    /// The newest text of each file by its path in the step's directory.
    pub files: BTreeMap<String, String>,
    /// The names of the files that only the machine that ran the review has, each with
    /// the claims in it that are kept private.
    pub withheld: BTreeMap<String, BTreeSet<String>>,
}

/// A file as comments hold it.
struct Held<'a> {
    /// The comment that ends it.
    id: &'a str,
    unit: Unit,
    name: String,
    text: Result<String, String>,
}

/// The files that `comments` hold, in the order in which they became whole.
fn held<'a>(comments: &'a [IdComment], accounts: &[&str]) -> Vec<Held<'a>> {
    let mut ordered: Vec<(usize, &IdComment)> = comments.iter().enumerate().collect();
    ordered.sort_by_key(|(index, comment)| order_key(*index, &comment.id));
    let mut held = Vec::new();
    let mut open: BTreeMap<String, Open<'_>> = BTreeMap::new();
    for (_, comment) in ordered {
        let Some((unit, marked)) = (comment.body.lines().next())
            .map(str::trim_end)
            .and_then(parse_marker)
        else {
            continue;
        };
        let id = comment.id.as_str();
        let text = content(comment, accounts);
        let (name, part) = marked.split_once(':').unwrap_or((&marked, ""));
        let name = name.to_owned();
        if part.is_empty() {
            let text = text.map(|text| plain(&text));
            held.push(Held {
                id,
                unit,
                name,
                text,
            });
            continue;
        }
        let of = part.split_once(':').and_then(|(numbers, digest)| {
            let (k, n) = numbers.split_once('/')?;
            let (k, n): (usize, usize) = (k.parse().ok()?, n.parse().ok()?);
            (1..=n).contains(&k).then_some((k, n, digest))
        });
        let (Some((k, n, digest)), Ok(text)) = (of, &text) else {
            let text = text.and_then(|_| Err("its marker names no part".to_owned()));
            held.push(Held {
                id,
                unit,
                name,
                text,
            });
            continue;
        };
        let key = format!("{}:{name}:{n}:{digest}", unit_name(&unit));
        let one = open.entry(key).or_insert_with(|| Open {
            id,
            unit,
            name,
            n,
            parts: BTreeMap::new(),
        });
        let text = text.strip_suffix('\n').unwrap_or(text);
        one.parts.entry(k).or_insert_with(|| text.to_owned());
        if one.parts.len() == n && !one.parts.contains_key(&0) {
            let whole = plain(&one.parts.values().map(String::as_str).collect::<String>());
            let text = if short(&whole) == digest {
                Ok(whole)
            } else {
                Err("its parts are not those of one text".to_owned())
            };
            held.push(Held {
                id,
                unit: one.unit.clone(),
                name: one.name.clone(),
                text,
            });
            // A later one is the same again.
            one.parts.insert(0, String::new());
        }
    }
    held.extend(
        (open.into_values())
            .filter(|one| !one.parts.contains_key(&0))
            .map(|one| {
                let missing = (1..=one.n).find(|k| !one.parts.contains_key(k));
                let k = missing.unwrap_or_default();
                Held {
                    text: Err(format!("part {k} of {} is missing", one.n)),
                    id: one.id,
                    unit: one.unit,
                    name: one.name,
                }
            }),
    );
    let mut files = Vec::new();
    for one in held {
        unbundled(one, &mut files);
    }
    files
}

/// A file of which not every part was seen.
struct Open<'a> {
    id: &'a str,
    unit: Unit,
    name: String,
    n: usize,
    parts: BTreeMap<usize, String>,
}

/// The reviews of which `comments` by one of `accounts` hold a file.
#[must_use]
pub fn units(comments: &[IdComment], accounts: &[&str]) -> Vec<Unit> {
    let mut all: Vec<Unit> = Vec::new();
    for one in held(comments, accounts) {
        if one.text.is_ok() && !all.contains(&one.unit) {
            all.push(one.unit);
        }
    }
    all
}

/// Read the answers in the review `unit` of `subject`, and the conversations
/// they were given in, back from `comments`, those of its pull request or issue.
///
/// As under protocol 2, only what the run's own `accounts` wrote counts, and
/// the first readable comment of an answer does, or a later one that has more
/// parts of the same. An answer counts only if the reviewer's conversation is
/// there and took it, which that of a replaced attempt never is. A comment that
/// is there and doesn't count is told, so that a missing answer never passes for
/// one that found nothing.
#[must_use]
pub fn restore(subject: &str, unit: &Unit, comments: &[IdComment], accounts: &[&str]) -> Restored {
    let mut restored = Restored::default();
    let place = Place {
        subject: subject.to_owned(),
        unit: unit.clone(),
        round: 1,
    };
    let review = review_of(&place);
    let mut held = held(comments, accounts);
    // Each has the name that this machine's records have: see `told_in`.
    let (marked, own) = (epic_digest(subject), format!("\"{subject}\""));
    let (of_run, marked_run) = run_names(subject);
    for one in &mut held {
        if let Ok(text) = &mut one.text {
            *text = (text.replace(&format!("\"{marked}\""), &own)).replace(&marked_run, &of_run);
        }
    }
    // Which attempts were replaced, the conversations say.
    for one in held.iter().filter(|one| one.unit == review.unit) {
        let Some(file) = ConversationFile::parse(&one.name) else {
            continue;
        };
        let id = ConversationId::new(&place, &file.role, &file.assignment);
        let found = one.text.clone().and_then(|text| {
            read::<Conversation>(&one.name, Some(&text), &id)
                .map_err(|fault| fault.to_string())?
                .ok_or_else(|| "it is empty".to_owned())
        });
        let taken = found.and_then(|found| match restored.conversations.get(&file) {
            Some(kept) if kept.goes_on_from(&found) => Ok(()),
            Some(kept) if !found.goes_on_from(kept) => {
                Err("another one doesn't go on from it, nor it from that".to_owned())
            }
            _ => {
                restored.conversations.insert(file, found);
                Ok(())
            }
        });
        if let Err(why) = taken {
            restored.skip(one, &why);
        }
    }
    // The check of a cycle's repairs refers to records of the cycle.
    let is_record = |one: &Held<'_>| one.name.starts_with("review-");
    let of_review =
        |one: &&Held<'_>| one.unit == *unit || one.unit == review.unit && is_record(one);
    for one in held.iter().filter(of_review) {
        let Some(file) = AnswerFile::parse(&one.name) else {
            if let Some(path) = one.name.strip_prefix(AT) {
                match &one.text {
                    Ok(text) => {
                        restored.files.insert(path.to_owned(), text.clone());
                    }
                    Err(why) => restored.skip(one, why),
                }
            } else if let Some(name) = one.name.strip_prefix(WITHHELD)
                && let Ok(text) = &one.text
            {
                let claims = serde_json::from_str(text).unwrap_or_default();
                restored.withheld.insert(name.to_owned(), claims);
            } else if is_record(one)
                && let Err(why) = restored.record(one)
            {
                restored.skip(one, &why);
            }
            continue;
        };
        let place = Place {
            round: file.round,
            ..place.clone()
        };
        let text = one.text.clone();
        let taken = match file.duty {
            Duty::Search => text.and_then(|text| {
                let answer = restored.answer(&place, &file, &text)?;
                first(&mut restored.findings, file, answer)
            }),
            Duty::Check => text.and_then(|text| {
                let answer = restored.answer(&place, &file, &text)?;
                first(&mut restored.checks, file, answer)
            }),
            Duty::Confirm => text.and_then(|text| {
                let answer = restored.answer(&place, &file, &text)?;
                first(&mut restored.confirmed, file, answer)
            }),
            Duty::Position | Duty::Discuss => text.and_then(|text| {
                let answer = restored.answer(&place, &file, &text)?;
                first(&mut restored.verdicts, file, answer)
            }),
        };
        if let Err(why) = taken {
            restored.skip(one, &why);
        }
    }
    restored
}

/// The text that `comment` holds, when it is one of the run's own `accounts`.
fn content(comment: &IdComment, accounts: &[&str]) -> Result<String, String> {
    if accounts.contains(&comment.author.as_str()) {
        unframe(&comment.body).ok_or_else(|| "its text is cut".to_owned())
    } else {
        Err(format!(
            "by {}, not the run's own account {}",
            comment.author,
            accounts.join(" or ")
        ))
    }
}

/// Whether a file is there, `None` where another one is.
type Has = Result<Option<bool>, String>;

fn first<T: Answer>(
    kept: &mut BTreeMap<AnswerFile, T>,
    file: AnswerFile,
    answer: T,
) -> Result<(), String> {
    if (kept.get(&file)).is_some_and(|earlier| !answer.extends(earlier)) {
        return Err("an earlier comment of the name counts".to_owned());
    }
    kept.insert(file, answer);
    Ok(())
}

impl Restored {
    /// The answer that `call` gave, or gave a part of, as text.
    #[must_use]
    pub fn text(&self, call: &CallId) -> Option<String> {
        fn of<T: Answer>(answers: &BTreeMap<AnswerFile, T>, call: &CallId) -> Option<String> {
            let answer = answers.values().find(|it| it.calls().contains(call))?;
            write(answer).ok()
        }
        of(&self.findings, call)
            .or_else(|| of(&self.checks, call))
            .or_else(|| of(&self.confirmed, call))
            .or_else(|| of(&self.verdicts, call))
    }

    /// Whether `file` is there, or what goes on from it, with nothing left to post.
    ///
    /// # Errors
    /// Another one counts there, which doesn't go on from this one nor it from that.
    pub fn has(&self, file: &Posted) -> Result<bool, String> {
        fn of<T: Answer>(there: &BTreeMap<AnswerFile, T>, name: &AnswerFile, text: &str) -> Has {
            let Some(there) = there.get(name) else {
                return Ok(Some(false));
            };
            let here: T = take(&name.to_string(), text).map_err(|fault| fault.to_string())?;
            Ok(if here == *there || there.extends(&here) {
                Some(true)
            } else if here.extends(there) {
                Some(false)
            } else {
                None
            })
        }
        let Posted { name, text } = file;
        let found = if let Some(path) = name.strip_prefix(AT) {
            Some(self.files.get(path) == Some(text))
        } else if let Some(name) = name.strip_prefix(WITHHELD) {
            Some(self.withheld.contains_key(name))
        } else if let Some(whose) = ConversationFile::parse(name) {
            match self.conversations.get(&whose) {
                None => Some(false),
                Some(there) => {
                    let here: Conversation = take(name, text).map_err(|fault| fault.to_string())?;
                    if there.goes_on_from(&here) {
                        Some(true)
                    } else {
                        here.goes_on_from(there).then_some(false)
                    }
                }
            }
        } else {
            let answer = AnswerFile::parse(name).ok_or_else(|| format!("{name} is no file"))?;
            match answer.duty {
                Duty::Search => of(&self.findings, &answer, text)?,
                Duty::Check => of(&self.checks, &answer, text)?,
                Duty::Confirm => of(&self.confirmed, &answer, text)?,
                Duty::Position | Duty::Discuss => of(&self.verdicts, &answer, text)?,
            }
        };
        found.ok_or_else(|| format!("another {name} is there, and this one doesn't go on from it"))
    }

    /// Whether the record that `name` refers to is there, unchanged.
    #[must_use]
    pub fn holds(&self, name: &RecordRef) -> bool {
        let digest = |text: &String| Digest::of(text) == name.digest;
        let mut verdicts = self.verdicts.values().filter_map(|it| write(it).ok());
        self.records.get(&name.file()).is_some_and(digest) || verdicts.any(|text| digest(&text))
    }

    /// Take one that is no answer. Its name is one that [`RecordRef::file`] can give, and
    /// has its digest.
    fn record(&mut self, one: &Held<'_>) -> Result<(), String> {
        let is_own = |it: u8| it.is_ascii_lowercase() || it.is_ascii_digit() || it == b'-';
        let stem = one.name.strip_suffix(".md").unwrap_or_default();
        if stem.is_empty() || !stem.bytes().all(is_own) {
            return Err("larch writes no such name".to_owned());
        }
        let text = one.text.clone()?;
        if !one.name.ends_with(&format!("-{}.md", short(&text))) {
            return Err("its text is not the one that its name tells".to_owned());
        }
        self.records.insert(one.name.clone(), text);
        Ok(())
    }

    fn skip(&mut self, one: &Held<'_>, why: &str) {
        let (name, id) = (&one.name, one.id);
        (self.skipped).push(format!("skipped {name} comment {id}: {why}"));
    }

    /// The answer that `text` holds: that of `file` at `place` alone.
    fn answer<T: Answer>(&self, place: &Place, file: &AnswerFile, text: &str) -> Result<T, String> {
        let answer: T = read_answer(place, file, text)?;
        self.counts(&answer)?;
        Ok(answer)
    }

    /// Whether `answer` counts here: its conversation is there
    /// and took it.
    ///
    /// # Errors
    /// Why it doesn't.
    fn counts<T: Answer>(&self, answer: &T) -> Result<(), String> {
        for call in answer.calls() {
            let id = ConversationId::of(call);
            let whose = ConversationFile {
                role: id.reviewer,
                assignment: id.assignment,
            };
            match self.conversations.get(&whose) {
                Some(conversation) => conversation.takes(call)?,
                None => {
                    return Err(format!(
                        "{whose} is not there, which tells whether it counts"
                    ));
                }
            }
        }
        Ok(())
    }
}
