//! The timeline's grammar (#9154): the phases a step's `log.md` takes, the
//! fixed forms of their texts and of the notes an audit reads, and the
//! reader of a session's timeline comment.
//!
//! `docs/implement-epic.md` (section Timeline) is the one place these rules
//! are written down, and this module is the one place they are coded: every
//! larch writer formats a fixed form with its type here, every reader parses
//! with it, and `log` checks a `(phase, text)` pair with [`check`]. A form
//! added later is added here, with its test.
//!
//! Under protocol 1 `log` takes version 58's eleven phases and any text.

use super::{
    brief::{OWNER_REASONS, Role, description},
    ci::CiVerdict,
    is_token, parse_utc,
    table::{one_line, reference_parts},
    utc_seconds,
};
use crate::fluff_analysis::parse_ascii_digits as number;
use std::fmt;

mod notes;
pub use notes::{
    CheckState, CheckedEntry, CheckedNote, Disposition, FindingsItem, FindingsNote, PanelNote,
};

/// Version 58's phases (protocol 1).
pub const PHASES_1: [&str; 11] = [
    "start", "handback", "wait", "pipeline", "escalate", "agreed", "merged", "end", "note", "ask",
    "answer",
];

/// Protocol 2's phases.
pub const PHASES_2: [&str; 17] = [
    "start", "handback", "wait", "pipeline", "risk", "review", "triage", "discuss", "settled",
    "decided", "escalate", "agreed", "merged", "end", "note", "ask", "answer",
];

/// One log line: `- <YYYY-MM-DDTHH:MM:SSZ> <phase>: <text>`, the text made
/// one line with tabs as spaces.
#[must_use]
pub fn line(now: &str, phase: &str, text: &str) -> String {
    format!("- {now} {phase}: {}", one_line(text))
}

/// A text with a fixed form: its type formats it (`Display`) and parses it.
pub trait Form: Sized + fmt::Display {
    /// The form, as an error names it.
    const FORM: &'static str;

    /// Parse a text of this form; `None` when it breaks the form.
    fn parse(text: &str) -> Option<Self>;
}

/// The typed value of a text with a fixed form.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Text {
    Start(Start),
    Wait(Wait),
    Pipeline(Pipeline),
    Risk(Risk),
    Review(Review),
    Triage(Triage),
    Discuss(Discuss),
    Settled(Settled),
    Decided(Decided),
    Agreed(Agreed),
    Merged(Merged),
    Ask(Ask),
    Answer(Answer),
    Pushed(Pushed),
    Ran(Ran),
    Context(Context),
    Own(Own),
    Landing(LandingNote),
    Rows(RowsNote),
    Findings(FindingsNote),
    Panel(PanelNote),
    Checked(CheckedNote),
    Conflict(super::conflict_round::ConflictNote),
}

fn read<T: Form>(claim: &str, text: &str, wrap: fn(T) -> Text) -> Result<Option<Text>, String> {
    T::parse(text)
        .map(|value| Some(wrap(value)))
        .ok_or_else(|| format!("{claim} reads `{}`", T::FORM))
}

/// The note prefixes that claim a fixed form.
pub const NOTE_PREFIXES: [&str; 10] = [
    "pushed ",
    "ran ",
    "context ",
    "own ",
    "landing: ",
    "rows: ",
    "findings ",
    "panel ",
    "checked ",
    "conflict ",
];

/// Parse a `(phase, text)` pair by protocol 2's rules: the typed value of a
/// fixed form, `None` for free text or a phase with none.
///
/// # Errors
/// Names the form a text that claims one and breaks it should follow.
pub fn parse(phase: &str, text: &str) -> Result<Option<Text>, String> {
    let claim = format!("a `{phase}` text");
    match phase {
        "start" => read(&claim, text, Text::Start),
        "wait" => read(&claim, text, Text::Wait),
        "pipeline" => read(&claim, text, Text::Pipeline),
        "risk" => read(&claim, text, Text::Risk),
        "review" => read(&claim, text, Text::Review),
        "triage" => read(&claim, text, Text::Triage),
        "discuss" => read(&claim, text, Text::Discuss),
        "settled" => read(&claim, text, Text::Settled),
        "decided" => read(&claim, text, Text::Decided),
        "agreed" => read(&claim, text, Text::Agreed),
        "merged" => read(&claim, text, Text::Merged),
        "ask" => read(&claim, text, Text::Ask),
        "answer" => read(&claim, text, Text::Answer),
        "note" => parse_note(text),
        _ => Ok(None),
    }
}

fn parse_note(text: &str) -> Result<Option<Text>, String> {
    let Some(prefix) = NOTE_PREFIXES
        .iter()
        .find(|prefix| text.starts_with(**prefix))
    else {
        return Ok(None);
    };
    let claim = format!("a `note` starting `{}`", prefix.trim_end());
    match *prefix {
        "pushed " => read(&claim, text, Text::Pushed),
        "ran " => read(&claim, text, Text::Ran),
        "context " => read(&claim, text, Text::Context),
        "own " => read(&claim, text, Text::Own),
        "landing: " => read(&claim, text, Text::Landing),
        "rows: " => read(&claim, text, Text::Rows),
        "findings " => read(&claim, text, Text::Findings),
        "panel " => read(&claim, text, Text::Panel),
        "conflict " => read(&claim, text, Text::Conflict),
        _ => read(&claim, text, Text::Checked),
    }
}

/// Check a `(phase, text)` pair for `log` under `protocol`: the phase is one
/// of [`PHASES_1`] or [`PHASES_2`]; under protocol 2 the text is not empty once made one line,
/// and a text that claims a fixed form follows it.
///
/// # Errors
/// Refuses an unknown phase (under protocol 2 naming the phases), or names
/// the form a text breaks.
pub fn check(protocol: u8, phase: &str, text: &str) -> Result<Option<Text>, String> {
    if protocol != 2 {
        // Version 58's refusal, word for word.
        return if PHASES_1.contains(&phase) {
            Ok(None)
        } else {
            Err(format!("unknown phase `{phase}`"))
        };
    }
    if !PHASES_2.contains(&phase) {
        return Err(format!(
            "unknown phase `{phase}`: the phases are {}",
            PHASES_2.join(" ")
        ));
    }
    let text = one_line(text);
    if text.is_empty() {
        return Err(format!("a `{phase}` text is empty"));
    }
    parse(phase, &text)
}

// ---- pieces -------------------------------------------------------------

/// A non-empty text with no whitespace.
fn word(text: &str) -> Option<String> {
    (!text.is_empty() && !text.contains(char::is_whitespace)).then(|| text.to_owned())
}

/// A non-empty free text.
fn free(text: &str) -> Option<String> {
    (!text.trim().is_empty()).then(|| text.to_owned())
}

/// Whether `text` is a full commit SHA: 40 hex digits.
#[must_use]
pub fn is_full_sha(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn sha(text: &str) -> Option<String> {
    is_full_sha(text).then(|| text.to_owned())
}

/// A PR reference as larch writes it for the forge: `group/project#<n>` or
/// `group/project!<n>`.
fn pr(text: &str) -> Option<String> {
    (reference_parts(text, '#').is_some() || reference_parts(text, '!').is_some())
        .then(|| text.to_owned())
}

/// A project path: two or more `/`-separated tokens.
fn project(text: &str) -> Option<String> {
    let segments: Vec<&str> = text.split('/').collect();
    (segments.len() >= 2 && segments.iter().all(|segment| is_token(segment)))
        .then(|| text.to_owned())
}

/// UTC to the second, `YYYY-MM-DDTHH:MM:SSZ`.
fn time(text: &str) -> Option<String> {
    parse_utc(text)
        .filter(|seconds| utc_seconds(*seconds) == text)
        .map(|_| text.to_owned())
}

/// A comma-separated list of one or more items.
fn list<T>(text: &str, item: impl Fn(&str) -> Option<T>) -> Option<Vec<T>> {
    text.split(',').map(item).collect()
}

/// A comma-separated list, or `-` for none.
fn list_or_none<T>(text: &str, item: impl Fn(&str) -> Option<T>) -> Option<Vec<T>> {
    if text == "-" {
        Some(Vec::new())
    } else {
        list(text, item)
    }
}

fn join<T: fmt::Display>(items: &[T]) -> String {
    if items.is_empty() {
        return "-".to_owned();
    }
    items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// A step name.
fn step(text: &str) -> Option<String> {
    is_token(text).then(|| text.to_owned())
}

/// Split `text` at literal pieces: `pieces[0]` is its prefix, each later
/// piece follows one field, and an empty last piece lets the last field run
/// to the end. Each field ends at the first occurrence of the next piece.
fn fields<'a>(text: &'a str, pieces: &[&str]) -> Option<Vec<&'a str>> {
    let (first, rest_pieces) = pieces.split_first()?;
    let mut rest = text.strip_prefix(first)?;
    let mut out = Vec::new();
    for piece in rest_pieces {
        if piece.is_empty() {
            out.push(rest);
            rest = "";
        } else {
            let (field, after) = rest.split_once(piece)?;
            out.push(field);
            rest = after;
        }
    }
    rest.is_empty().then_some(out)
}

/// Each field of `fields` with the same pieces, or `None`.
macro_rules! take {
    ($text:expr, [$($piece:expr),+ $(,)?], |$($name:ident),+| $body:expr) => {{
        let parts = fields($text, &[$($piece),+])?;
        let mut parts = parts.into_iter();
        $(let $name = parts.next()?;)+
        $body
    }};
}

// ---- phase forms --------------------------------------------------------

/// `start`: the agent's description, `<step> <role>[ <n>]` (`s4 own 2`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Start {
    pub step: String,
    pub role: Role,
    /// 1 when the description names no number.
    pub number: u32,
}

impl fmt::Display for Start {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&description(&self.step, self.role, self.number))
    }
}

impl Form for Start {
    const FORM: &'static str = "<step> <role>[ <n>]";

    fn parse(text: &str) -> Option<Self> {
        let words: Vec<&str> = text.split(' ').collect();
        let (name, role, number) = match words.as_slice() {
            [name, role] => (*name, *role, 1),
            [name, role, n] => (*name, *role, number::<u32>(n).filter(|n| *n > 1)?),
            _ => return None,
        };
        let role = Role::parse(role).filter(|parsed| parsed.word() == role)?;
        Some(Self {
            step: step(name)?,
            role,
            number,
        })
    }
}

/// `wait`: a CI wait starting on a head, `<PR> <head>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Wait {
    pub pr: String,
    pub head: String,
}

impl fmt::Display for Wait {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{} {}", self.pr, self.head)
    }
}

impl Form for Wait {
    const FORM: &'static str = "<PR> <head>, the head 40 hex digits";

    fn parse(text: &str) -> Option<Self> {
        take!(text, ["", " ", ""], |pr_text, head| Some(Self {
            pr: pr(pr_text)?,
            head: sha(head)?,
        }))
    }
}

/// A CI wait's first line, as `ci-wait` prints it, for a wait that found CI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CiLine {
    /// Green, red or manual.
    pub verdict: CiVerdict,
    pub status: String,
    pub url: String,
    /// `None`, written `-`, when the forge reports no duration.
    pub seconds: Option<u64>,
}

/// `pipeline`: `<verdict> <status> <url> <seconds or -> <head>`, or
/// `none - - - <head>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pipeline {
    /// `None` when the wait found no CI.
    pub ci: Option<CiLine>,
    pub head: String,
}

impl fmt::Display for Pipeline {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.ci {
            Some(ci) => write!(
                out,
                "{} {} {} {} {}",
                ci.verdict.as_str(),
                ci.status,
                ci.url,
                ci.seconds
                    .map_or_else(|| "-".to_owned(), |seconds| seconds.to_string()),
                self.head
            ),
            None => write!(out, "none - - - {}", self.head),
        }
    }
}

impl Form for Pipeline {
    const FORM: &'static str =
        "<green|red|manual> <status> <url> <seconds or -> <head> or none - - - <head>";

    fn parse(text: &str) -> Option<Self> {
        let words: Vec<&str> = text.split(' ').collect();
        let [verdict, status, url, seconds, head] = words.as_slice() else {
            return None;
        };
        let head = sha(head)?;
        if *verdict == "none" {
            return (*status == "-" && *url == "-" && *seconds == "-")
                .then_some(Self { ci: None, head });
        }
        let verdict = match *verdict {
            "green" => CiVerdict::Green,
            "red" => CiVerdict::Red,
            "manual" => CiVerdict::Manual,
            _ => return None,
        };
        Some(Self {
            ci: Some(CiLine {
                verdict,
                status: word(status)?,
                url: word(url)?,
                seconds: if *seconds == "-" {
                    None
                } else {
                    Some(number(seconds)?)
                },
            }),
            head,
        })
    }
}

/// A step's risk level, in order: `risky` is above `hard`, above
/// `moderate`, above `easy`.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Level {
    Easy,
    Moderate,
    Hard,
    Risky,
}

impl Level {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Easy => "easy",
            Self::Moderate => "moderate",
            Self::Hard => "hard",
            Self::Risky => "risky",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Easy, Self::Moderate, Self::Hard, Self::Risky]
            .into_iter()
            .find(|level| level.as_str() == text)
    }
}

/// `risk`: `<easy|moderate|hard|risky> <reason>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Risk {
    pub level: Level,
    pub reason: String,
}

impl fmt::Display for Risk {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{} {}", self.level.as_str(), self.reason)
    }
}

impl Form for Risk {
    const FORM: &'static str = "<easy|moderate|hard|risky> <reason>";

    fn parse(text: &str) -> Option<Self> {
        take!(text, ["", " ", ""], |level, reason| Some(Self {
            level: Level::parse(level)?,
            reason: free(reason)?,
        }))
    }
}

/// A reviewer's command-line tool.
pub use super::panel_pins::Cli;

/// A panel seat: a CLI, or a stand-in written `<stand-in> for <cli>`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Seat {
    pub cli: Cli,
    /// The CLI it stands in for.
    pub stands_for: Option<Cli>,
}

impl fmt::Display for Seat {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.stands_for {
            Some(other) => write!(out, "{} for {}", self.cli.as_str(), other.as_str()),
            None => out.write_str(self.cli.as_str()),
        }
    }
}

impl Seat {
    fn parse(text: &str) -> Option<Self> {
        match text.split_once(" for ") {
            Some((cli, other)) => Some(Self {
                cli: Cli::parse(cli)?,
                stands_for: Some(Cli::parse(other)?),
            }),
            None => Some(Self {
                cli: Cli::parse(text)?,
                stands_for: None,
            }),
        }
    }
}

/// `review`: `<round> ran <clis> failed <clis or ->`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Review {
    pub round: u32,
    pub ran: Vec<Seat>,
    pub failed: Vec<Seat>,
}

impl fmt::Display for Review {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "{} ran {} failed {}",
            self.round,
            join(&self.ran),
            join(&self.failed)
        )
    }
}

impl Form for Review {
    const FORM: &'static str = "<round> ran <clis> failed <clis or ->";

    fn parse(text: &str) -> Option<Self> {
        take!(text, ["", " ran ", " failed ", ""], |round, ran, failed| {
            Some(Self {
                round: number(round)?,
                ran: list(ran, Seat::parse)?,
                failed: list_or_none(failed, Seat::parse)?,
            })
        })
    }
}

/// `triage`: `<round> accepted <n> contested <n>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Triage {
    pub round: u32,
    pub accepted: u32,
    pub contested: u32,
}

impl fmt::Display for Triage {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "{} accepted {} contested {}",
            self.round, self.accepted, self.contested
        )
    }
}

impl Form for Triage {
    const FORM: &'static str = "<round> accepted <n> contested <n>";

    fn parse(text: &str) -> Option<Self> {
        take!(
            text,
            ["", " accepted ", " contested ", ""],
            |round, accepted, contested| Some(Self {
                round: number(round)?,
                accepted: number(accepted)?,
                contested: number(contested)?,
            })
        )
    }
}

/// `discuss`: `<round>-<k> parties <parties>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Discuss {
    pub round: u32,
    pub k: u32,
    pub parties: Vec<String>,
}

impl fmt::Display for Discuss {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "{}-{} parties {}",
            self.round,
            self.k,
            self.parties.join(",")
        )
    }
}

impl Form for Discuss {
    const FORM: &'static str = "<round>-<k> parties <parties>";

    fn parse(text: &str) -> Option<Self> {
        take!(text, ["", "-", " parties ", ""], |round, k, parties| {
            Some(Self {
                round: number(round)?,
                k: number(k)?,
                parties: list(parties, step)?,
            })
        })
    }
}

/// `settled`: the settle command's `settled` line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Settled {
    pub accepted: u32,
    pub agreed: u32,
    pub majority: u32,
    pub tie: u32,
    pub dropped: u32,
    pub open: u32,
}

impl fmt::Display for Settled {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "settled accepted {} agreed {} majority {} tie {} dropped {} open {}",
            self.accepted, self.agreed, self.majority, self.tie, self.dropped, self.open
        )
    }
}

impl Form for Settled {
    const FORM: &'static str =
        "settled accepted <a> agreed <g> majority <j> tie <t> dropped <d> open <o>";

    fn parse(text: &str) -> Option<Self> {
        take!(
            text,
            [
                "settled accepted ",
                " agreed ",
                " majority ",
                " tie ",
                " dropped ",
                " open ",
                ""
            ],
            |accepted, agreed, majority, tie, dropped, open| Some(Self {
                accepted: number(accepted)?,
                agreed: number(agreed)?,
                majority: number(majority)?,
                tie: number(tie)?,
                dropped: number(dropped)?,
                open: number(open)?,
            })
        )
    }
}

/// `decided`: `<round> <finding number> <why>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Decided {
    pub round: u32,
    pub finding: u32,
    pub why: String,
}

impl fmt::Display for Decided {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{} {} {}", self.round, self.finding, self.why)
    }
}

impl Form for Decided {
    const FORM: &'static str = "<round> <finding number> <why>";

    fn parse(text: &str) -> Option<Self> {
        take!(text, ["", " ", " ", ""], |round, finding, why| Some(Self {
            round: number(round)?,
            finding: number(finding)?,
            why: free(why)?,
        }))
    }
}

/// `agreed`: `<heads> rounds <n> blocking <n> other <n> capped <n>
/// decided_alone <n>`, heads comma-separated in the step's PR order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Agreed {
    pub heads: Vec<String>,
    pub rounds: u32,
    pub blocking: u32,
    pub other: u32,
    pub capped: u32,
    pub decided_alone: u32,
}

impl fmt::Display for Agreed {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "{} rounds {} blocking {} other {} capped {} decided_alone {}",
            self.heads.join(","),
            self.rounds,
            self.blocking,
            self.other,
            self.capped,
            self.decided_alone
        )
    }
}

impl Form for Agreed {
    const FORM: &'static str =
        "<heads> rounds <n> blocking <n> other <n> capped <n> decided_alone <n>";

    fn parse(text: &str) -> Option<Self> {
        take!(
            text,
            [
                "",
                " rounds ",
                " blocking ",
                " other ",
                " capped ",
                " decided_alone ",
                ""
            ],
            |heads, rounds, blocking, other, capped, alone| Some(Self {
                heads: list(heads, sha)?,
                rounds: number(rounds)?,
                blocking: number(blocking)?,
                other: number(other)?,
                capped: number(capped)?,
                decided_alone: number(alone)?,
            })
        )
    }
}

/// `merged`: `<PR> <merge commit>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Merged {
    pub pr: String,
    pub commit: String,
}

impl fmt::Display for Merged {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{} {}", self.pr, self.commit)
    }
}

impl Form for Merged {
    const FORM: &'static str = "<PR> <merge commit>, the commit 40 hex digits";

    fn parse(text: &str) -> Option<Self> {
        take!(text, ["", " ", ""], |pr_text, commit| Some(Self {
            pr: pr(pr_text)?,
            commit: sha(commit)?,
        }))
    }
}

/// A question's `q<n>`.
fn question(text: &str) -> Option<u32> {
    number(text.strip_prefix('q')?)
}

/// `<q> holds <steps or ->`.
fn held(text: &str) -> Option<(u32, Vec<String>)> {
    take!(text, ["", " holds ", ""], |q, holds| Some((
        question(q)?,
        list_or_none(holds, step)?
    )))
}

/// `ask`: `<q> holds <steps or ->: <question>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Ask {
    pub question: u32,
    pub holds: Vec<String>,
    pub text: String,
}

impl fmt::Display for Ask {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "q{} holds {}: {}",
            self.question,
            join(&self.holds),
            self.text
        )
    }
}

impl Form for Ask {
    const FORM: &'static str = "<q> holds <steps or ->: <question>";

    fn parse(text: &str) -> Option<Self> {
        let (head, asked) = text.split_once(": ")?;
        let (question, holds) = held(head)?;
        Some(Self {
            question,
            holds,
            text: free(asked)?,
        })
    }
}

/// `answer`: `<q> holds <steps or ->`, then `; lifts <PR> at <head>` when
/// the settle lifted a PR's approval, then `: <answer>` when one was recorded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Answer {
    pub question: u32,
    pub holds: Vec<String>,
    /// The PR and head whose approval the settle lifted.
    pub lifts: Option<(String, String)>,
    pub answer: Option<String>,
}

impl fmt::Display for Answer {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "q{} holds {}", self.question, join(&self.holds))?;
        if let Some((pr, head)) = &self.lifts {
            write!(out, "; lifts {pr} at {head}")?;
        }
        if let Some(answer) = &self.answer {
            write!(out, ": {answer}")?;
        }
        Ok(())
    }
}

impl Form for Answer {
    const FORM: &'static str = "<q> holds <steps or ->[; lifts <PR> at <head>][: <answer>]";

    fn parse(text: &str) -> Option<Self> {
        let (head, answer) = match text.split_once(": ") {
            Some((head, answer)) => (head, Some(free(answer)?)),
            None => (text, None),
        };
        let (held_text, lifts) = match head.split_once("; lifts ") {
            Some((held_text, lift)) => {
                let (pr_text, at) = lift.split_once(" at ")?;
                (held_text, Some((pr(pr_text)?, sha(at)?)))
            }
            None => (head, None),
        };
        let (question, holds) = held(held_text)?;
        Some(Self {
            question,
            holds,
            lifts,
            answer,
        })
    }
}

// ---- note forms ---------------------------------------------------------

/// `pushed <sha>: <what>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pushed {
    pub commit: String,
    pub what: String,
}

impl fmt::Display for Pushed {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "pushed {}: {}", self.commit, self.what)
    }
}

impl Form for Pushed {
    const FORM: &'static str = "pushed <sha>: <what>, the sha 40 hex digits";

    fn parse(text: &str) -> Option<Self> {
        take!(text, ["pushed ", ": ", ""], |commit, what| Some(Self {
            commit: sha(commit)?,
            what: free(what)?,
        }))
    }
}

/// `ran <target>: <result>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Ran {
    pub target: String,
    pub result: String,
}

impl fmt::Display for Ran {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "ran {}: {}", self.target, self.result)
    }
}

impl Form for Ran {
    const FORM: &'static str = "ran <target>: <result>";

    fn parse(text: &str) -> Option<Self> {
        take!(text, ["ran ", ": ", ""], |target, result| Some(Self {
            target: free(target)?,
            result: free(result)?,
        }))
    }
}

/// A context reading's tier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tier {
    GoOn,
    Fixer,
    HandBack,
}

impl Tier {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GoOn => "go-on",
            Self::Fixer => "fixer",
            Self::HandBack => "hand-back",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::GoOn, Self::Fixer, Self::HandBack]
            .into_iter()
            .find(|tier| tier.as_str() == text)
    }
}

/// `context <go-on|fixer|hand-back> <tokens> <requests>: <description>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Context {
    pub tier: Tier,
    pub tokens: u64,
    pub requests: u64,
    pub description: String,
}

impl fmt::Display for Context {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "context {} {} {}: {}",
            self.tier.as_str(),
            self.tokens,
            self.requests,
            self.description
        )
    }
}

impl Form for Context {
    const FORM: &'static str = "context <go-on|fixer|hand-back> <tokens> <requests>: <description>";

    fn parse(text: &str) -> Option<Self> {
        take!(
            text,
            ["context ", " ", " ", ": ", ""],
            |tier, tokens, requests, what| Some(Self {
                tier: Tier::parse(tier)?,
                tokens: number(tokens)?,
                requests: number(requests)?,
                description: free(what)?,
            })
        )
    }
}

/// `own <n>: <reason>`, the reason starting with one of [`OWNER_REASONS`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Own {
    pub number: u32,
    pub reason: String,
}

impl Own {
    /// The reason's first word.
    #[must_use]
    pub fn why(&self) -> &str {
        self.reason.split(' ').next().unwrap_or_default()
    }
}

impl fmt::Display for Own {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "own {}: {}", self.number, self.reason)
    }
}

impl Form for Own {
    const FORM: &'static str = "own <n>: <reason>, the reason starting more, stale, stuck, answered, conflict, red, session or other";

    fn parse(text: &str) -> Option<Self> {
        take!(text, ["own ", ": ", ""], |owner, reason| {
            let first = reason.split(' ').next().unwrap_or_default();
            if !OWNER_REASONS.contains(&first) {
                return None;
            }
            Some(Self {
                number: number(owner)?,
                reason: reason.to_owned(),
            })
        })
    }
}

/// Who asks for a landing lock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Waiter {
    Owner,
    Reformat,
    Driver,
}

impl Waiter {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Reformat => "reformat",
            Self::Driver => "driver",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Owner, Self::Reformat, Self::Driver]
            .into_iter()
            .find(|waiter| waiter.as_str() == text)
    }
}

/// A lock's holder: `<step> of <epic>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Holder {
    pub step: String,
    pub epic: String,
}

impl Holder {
    /// The holder a lock file's line `<pid> <step> of <epic>` names.
    #[must_use]
    pub fn of_lock_line(line: &str) -> Option<Self> {
        let (_, rest) = super::holder::shown(line).split_once(' ')?;
        Self::parse(rest)
    }

    /// The holder `<step> of <epic>` names.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (name, epic) = text.split_once(" of ")?;
        Some(Self {
            step: step(name)?,
            epic: word(epic).filter(|epic| !epic.contains(','))?,
        })
    }
}

impl fmt::Display for Holder {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{} of {}", self.step, self.epic)
    }
}

/// One lock request's identity: its project, waiter, asking time and process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RequestKey {
    pub project: String,
    pub waiter: Waiter,
    pub asked: String,
    pub pid: u32,
}

/// Why a waiter gave a lock request up.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Stop {
    /// `stopped by HUP|INT|TERM`.
    Signal(String),
    /// `exit <status>`.
    Exit(i32),
    /// `queue timeout`: the wait's limit ran out.
    Timeout,
}

impl fmt::Display for Stop {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Signal(signal) => write!(out, "stopped by {signal}"),
            Self::Exit(status) => write!(out, "exit {status}"),
            Self::Timeout => out.write_str("queue timeout"),
        }
    }
}

impl Stop {
    fn parse(text: &str) -> Option<Self> {
        if let Some(signal) = text.strip_prefix("stopped by ") {
            return ["HUP", "INT", "TERM"]
                .contains(&signal)
                .then(|| Self::Signal(signal.to_owned()));
        }
        if text == "queue timeout" {
            return Some(Self::Timeout);
        }
        let status = text.strip_prefix("exit ")?;
        let digits = status.strip_prefix('-').unwrap_or(status);
        number::<i64>(digits)?;
        status.parse().ok().map(Self::Exit)
    }
}

/// A landing's note (`landing: ...`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LandingNote {
    /// `asks for the lock of <project> as <waiter>, asked <time>, process <pid>`.
    Asks(RequestKey),
    /// `waits for the lock of <project>, held by <step> of <epic>[, behind
    /// the ticket of <step> of <epic>]`.
    Waits {
        project: String,
        holder: Holder,
        behind: Option<Holder>,
    },
    /// `still waits for the lock of <project>, held by <step> of <epic>[,
    /// behind the ticket of <step> of <epic>], after <n>s`.
    StillWaits {
        project: String,
        holder: Holder,
        behind: Option<Holder>,
        seconds: u64,
    },
    /// `takes the lock of <project> as <waiter>, asked <time>, process <pid>, after <n>s`.
    Takes { key: RequestKey, seconds: u64 },
    /// `gives up the lock of ... after <n>s: <stop>`.
    GivesUp {
        key: RequestKey,
        seconds: u64,
        stop: Stop,
    },
    /// `takes over the lock of <project> from <step> of <epic>, whose process <pid> is gone`.
    TakesOver {
        project: String,
        holder: Holder,
        pid: u32,
    },
    /// `passes over the ticket of <step> of <epic> for the lock of <project>, whose process <pid> is gone`.
    PassesOver {
        project: String,
        holder: Holder,
        pid: u32,
    },
    /// `finds its ticket for the lock of <project> gone, and takes another`.
    TicketGone { project: String },
    /// `ends conflict <PR>: <why>`.
    Conflict { pr: String, why: String },
}

impl LandingNote {
    /// The project whose lock the note is about.
    #[must_use]
    pub fn project(&self) -> Option<&str> {
        match self {
            Self::Asks(key) | Self::Takes { key, .. } | Self::GivesUp { key, .. } => {
                Some(&key.project)
            }
            Self::Waits { project, .. }
            | Self::StillWaits { project, .. }
            | Self::TakesOver { project, .. }
            | Self::PassesOver { project, .. }
            | Self::TicketGone { project } => Some(project),
            Self::Conflict { .. } => None,
        }
    }

    const fn key(&self) -> Option<&RequestKey> {
        match self {
            Self::Asks(key) | Self::Takes { key, .. } | Self::GivesUp { key, .. } => Some(key),
            _ => None,
        }
    }
}

fn request(key: &RequestKey) -> String {
    format!(
        "{} as {}, asked {}, process {}",
        key.project,
        key.waiter.as_str(),
        key.asked,
        key.pid
    )
}

impl fmt::Display for LandingNote {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("landing: ")?;
        match self {
            Self::Asks(key) => write!(out, "asks for the lock of {}", request(key)),
            Self::Waits {
                project,
                holder,
                behind,
            } => write!(
                out,
                "waits for the lock of {project}, held by {}",
                held_by(holder, behind.as_ref())
            ),
            Self::StillWaits {
                project,
                holder,
                behind,
                seconds,
            } => write!(
                out,
                "still waits for the lock of {project}, held by {}, after {seconds}s",
                held_by(holder, behind.as_ref())
            ),
            Self::Takes { key, seconds } => {
                write!(out, "takes the lock of {}, after {seconds}s", request(key))
            }
            Self::GivesUp { key, seconds, stop } => write!(
                out,
                "gives up the lock of {}, after {seconds}s: {stop}",
                request(key)
            ),
            Self::TakesOver {
                project,
                holder,
                pid,
            } => write!(
                out,
                "takes over the lock of {project} from {holder}, whose process {pid} is gone"
            ),
            Self::PassesOver {
                project,
                holder,
                pid,
            } => write!(
                out,
                "passes over the ticket of {holder} for the lock of {project}, whose process {pid} is gone"
            ),
            Self::TicketGone { project } => write!(
                out,
                "finds its ticket for the lock of {project} gone, and takes another"
            ),
            Self::Conflict { pr, why } => write!(out, "ends conflict {pr}: {why}"),
        }
    }
}

const BEHIND: &str = ", behind the ticket of ";

/// A wait's `held by` text: the holder, and the ticket it waits behind.
fn held_by(holder: &Holder, behind: Option<&Holder>) -> String {
    behind.map_or_else(
        || holder.to_string(),
        |ticket| format!("{holder}{BEHIND}{ticket}"),
    )
}

fn parse_held(text: &str) -> Option<(Holder, Option<Holder>)> {
    match text.split_once(BEHIND) {
        Some((holder, ticket)) => Some((Holder::parse(holder)?, Some(Holder::parse(ticket)?))),
        None => Some((Holder::parse(text)?, None)),
    }
}

fn key(project_text: &str, waiter: &str, asked: &str, pid: &str) -> Option<RequestKey> {
    Some(RequestKey {
        project: project(project_text)?,
        waiter: Waiter::parse(waiter)?,
        asked: time(asked)?,
        pid: number(pid)?,
    })
}

const REQUEST: [&str; 3] = [" as ", ", asked ", ", process "];

fn parse_landing(text: &str) -> Option<LandingNote> {
    let [as_, asked, process] = REQUEST;
    let rest = text.strip_prefix("landing: ")?;
    if rest.starts_with("asks ") {
        return take!(
            rest,
            ["asks for the lock of ", as_, asked, process, ""],
            |p, w, t, pid| Some(LandingNote::Asks(key(p, w, t, pid)?))
        );
    }
    if rest.starts_with("waits ") {
        return take!(
            rest,
            ["waits for the lock of ", ", held by ", ""],
            |p, h| {
                let (holder, behind) = parse_held(h)?;
                Some(LandingNote::Waits {
                    project: project(p)?,
                    holder,
                    behind,
                })
            }
        );
    }
    if rest.starts_with("still ") {
        return take!(
            rest,
            [
                "still waits for the lock of ",
                ", held by ",
                ", after ",
                "s"
            ],
            |p, h, n| {
                let (holder, behind) = parse_held(h)?;
                Some(LandingNote::StillWaits {
                    project: project(p)?,
                    holder,
                    behind,
                    seconds: number(n)?,
                })
            }
        );
    }
    parse_landing_end(rest)
}

fn parse_landing_end(rest: &str) -> Option<LandingNote> {
    let [as_, asked, process] = REQUEST;
    if rest.starts_with("takes the ") {
        return take!(
            rest,
            ["takes the lock of ", as_, asked, process, ", after ", "s"],
            |p, w, t, pid, n| Some(LandingNote::Takes {
                key: key(p, w, t, pid)?,
                seconds: number(n)?,
            })
        );
    }
    if rest.starts_with("gives ") {
        return take!(
            rest,
            [
                "gives up the lock of ",
                as_,
                asked,
                process,
                ", after ",
                "s: ",
                ""
            ],
            |p, w, t, pid, n, stop| Some(LandingNote::GivesUp {
                key: key(p, w, t, pid)?,
                seconds: number(n)?,
                stop: Stop::parse(stop)?,
            })
        );
    }
    if rest.starts_with("takes over ") {
        return take!(
            rest,
            [
                "takes over the lock of ",
                " from ",
                ", whose process ",
                " is gone"
            ],
            |p, h, pid| Some(LandingNote::TakesOver {
                project: project(p)?,
                holder: Holder::parse(h)?,
                pid: number(pid)?,
            })
        );
    }
    if rest.starts_with("passes ") {
        return take!(
            rest,
            [
                "passes over the ticket of ",
                " for the lock of ",
                ", whose process ",
                " is gone"
            ],
            |h, p, pid| Some(LandingNote::PassesOver {
                project: project(p)?,
                holder: Holder::parse(h)?,
                pid: number(pid)?,
            })
        );
    }
    if rest.starts_with("finds ") {
        return take!(
            rest,
            [
                "finds its ticket for the lock of ",
                " gone, and takes another"
            ],
            |p| Some(LandingNote::TicketGone {
                project: project(p)?
            })
        );
    }
    take!(rest, ["ends conflict ", ": ", ""], |p, why| Some(
        LandingNote::Conflict {
            pr: pr(p)?,
            why: free(why)?,
        }
    ))
}

impl Form for LandingNote {
    const FORM: &'static str = "landing: asks for the lock of <project> as <owner|reformat|driver>, asked <time>, process <pid> | landing: waits for the lock of <project>, held by <step> of <epic>[, behind the ticket of <step> of <epic>] | landing: still waits for the lock of <project>, held by <step> of <epic>[, behind the ticket of <step> of <epic>], after <n>s | landing: takes the lock of <project> as <waiter>, asked <time>, process <pid>, after <n>s | landing: gives up the lock of <project> as <waiter>, asked <time>, process <pid>, after <n>s: <stopped by HUP|INT|TERM, exit <status> or queue timeout> | landing: takes over the lock of <project> from <step> of <epic>, whose process <pid> is gone | landing: passes over the ticket of <step> of <epic> for the lock of <project>, whose process <pid> is gone | landing: finds its ticket for the lock of <project> gone, and takes another | landing: ends conflict <PR>: <why>";

    fn parse(text: &str) -> Option<Self> {
        parse_landing(text)
    }
}

/// One lock request and the notes that belong to it, in log order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LockRequest {
    pub key: RequestKey,
    pub notes: Vec<LandingNote>,
}

impl LockRequest {
    /// Whether the request has ended (taken or given up).
    #[must_use]
    pub fn ended(&self) -> bool {
        self.notes.iter().any(|note| {
            matches!(
                note,
                LandingNote::Takes { .. } | LandingNote::GivesUp { .. }
            )
        })
    }
}

/// Pair one step's lock notes into requests.
///
/// The ask, take and give-up notes of one request share its project, waiter, asking time and process, so a
/// retry in the same second is another request; a wait or take-over note
/// belongs to the latest unended request of its project.
#[must_use]
pub fn lock_requests(notes: &[LandingNote]) -> Vec<LockRequest> {
    let mut requests: Vec<LockRequest> = Vec::new();
    for note in notes {
        if let Some(key) = note.key() {
            if let Some(found) = requests.iter_mut().find(|request| &request.key == key) {
                found.notes.push(note.clone());
            } else {
                requests.push(LockRequest {
                    key: key.clone(),
                    notes: vec![note.clone()],
                });
            }
            continue;
        }
        let Some(project) = note.project() else {
            continue;
        };
        if let Some(open) = requests
            .iter_mut()
            .rev()
            .find(|request| request.key.project == project && !request.ended())
        {
            open.notes.push(note.clone());
        }
    }
    requests
}

/// Percent-encode a path for a `rows:` note: `%` as `%25`, space `%20`, tab
/// `%09`, `;` `%3B`, and a path that is `-` alone `%2D`.
#[must_use]
pub fn encode_path(path: &str) -> String {
    if path == "-" {
        return "%2D".to_owned();
    }
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        match c {
            '%' => out.push_str("%25"),
            ' ' => out.push_str("%20"),
            '\t' => out.push_str("%09"),
            ';' => out.push_str("%3B"),
            _ => out.push(c),
        }
    }
    out
}

/// Decode a path [`encode_path`] wrote; `None` for any other text.
#[must_use]
pub fn decode_path(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        let code = rest.get(at + 1..at + 3)?;
        out.push(match code {
            "25" => '%',
            "20" => ' ',
            "09" => '\t',
            "3B" => ';',
            "2D" => '-',
            _ => return None,
        });
        rest = &rest[at + 3..];
    }
    out.push_str(rest);
    (!out.is_empty() && encode_path(&out) == text).then_some(out)
}

/// A `rows:` note: `rows: clean; merged <paths or ->` or
/// `rows: conflicts <paths>; merged <paths or ->`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RowsNote {
    /// The paths left in conflict; none for `clean`.
    pub conflicts: Vec<String>,
    pub merged: Vec<String>,
}

fn paths(items: &[String]) -> String {
    if items.is_empty() {
        return "-".to_owned();
    }
    items
        .iter()
        .map(|path| encode_path(path))
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_paths(text: &str) -> Option<Vec<String>> {
    if text == "-" {
        return Some(Vec::new());
    }
    text.split(' ').map(decode_path).collect()
}

impl fmt::Display for RowsNote {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.conflicts.is_empty() {
            write!(out, "rows: clean; merged {}", paths(&self.merged))
        } else {
            write!(
                out,
                "rows: conflicts {}; merged {}",
                paths(&self.conflicts),
                paths(&self.merged)
            )
        }
    }
}

impl Form for RowsNote {
    const FORM: &'static str =
        "rows: clean; merged <paths or -> or rows: conflicts <paths>; merged <paths or ->";

    fn parse(text: &str) -> Option<Self> {
        if let Some(merged) = text.strip_prefix("rows: clean; merged ") {
            return Some(Self {
                conflicts: Vec::new(),
                merged: parse_paths(merged)?,
            });
        }
        take!(
            text,
            ["rows: conflicts ", "; merged ", ""],
            |left, merged| {
                let conflicts = parse_paths(left).filter(|paths| !paths.is_empty())?;
                Some(Self {
                    conflicts,
                    merged: parse_paths(merged)?,
                })
            }
        )
    }
}

// ---- the timeline comment's reader --------------------------------------

/// One timeline line: `- <UTC time> <phase>: <text>` under a `### <label>`
/// heading (`run`, or a step name).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub label: String,
    /// Unix seconds.
    pub time: i64,
    pub phase: String,
    pub text: String,
}

impl Entry {
    /// The owner number of a protocol-1 `own <n>: <reason>` line.
    #[must_use]
    pub fn owner(&self) -> Option<u32> {
        self.phase.strip_prefix("own ")?.parse().ok()
    }

    /// The typed value of the line's text by protocol 2's rules.
    ///
    /// # Errors
    /// Names the form a text that claims one and breaks it should follow.
    pub fn form(&self) -> Result<Option<Text>, String> {
        parse(&self.phase, &self.text)
    }
}

/// Parse a joined timeline into its entries and the lines of no log form
/// (faults).
///
/// A heading of more than one word opens a section of another
/// kind (`### skill steps`), whose lines are passed over to the next heading.
#[must_use]
pub fn parse_timeline(text: &str) -> (Vec<Entry>, Vec<String>) {
    parse_timeline_with(text, |_| true)
}

/// [`parse_timeline`] for a session of `protocol`: a line of a phase outside
/// protocol 2's fixed set is bad under protocol 2.
#[must_use]
pub fn parse_timeline_for(text: &str, protocol: u8) -> (Vec<Entry>, Vec<String>) {
    parse_timeline_with(text, |phase| protocol != 2 || PHASES_2.contains(&phase))
}

fn parse_timeline_with(text: &str, known: impl Fn(&str) -> bool) -> (Vec<Entry>, Vec<String>) {
    let mut entries = Vec::new();
    let mut bad = Vec::new();
    let mut label: Option<String> = None;
    let mut other = false;
    for line in text.lines() {
        if let Some(heading) = line.strip_prefix("### ") {
            let heading = heading.trim();
            other = heading.contains(char::is_whitespace);
            label = Some(heading.to_owned());
            continue;
        }
        if other || line.trim().is_empty() {
            continue;
        }
        let parsed = label.as_ref().and_then(|label| {
            let rest = line.strip_prefix("- ")?;
            let (time, rest) = rest.split_once(' ')?;
            let (phase, text) = rest.split_once(": ").filter(|(phase, _)| known(phase))?;
            Some(Entry {
                label: label.clone(),
                time: super::parse_utc(time)?,
                phase: phase.to_owned(),
                text: text.to_owned(),
            })
        });
        match parsed {
            Some(entry) => entries.push(entry),
            None => bad.push(line.to_owned()),
        }
    }
    (entries, bad)
}

#[cfg(test)]
mod tests;
