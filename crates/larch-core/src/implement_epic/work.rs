//! Work the operator orders outside steps (#9184), under protocol 2.
//!
//! Such work (rewriting issues, a question put to the panel until it
//! agrees) is keyed by the operator's question it answers, `q<n>`, and
//! lives in `<run>/steps/@q<n>/`: the `@` can't begin a step's name, so its
//! files never mix with a step's. Its agents are described `<qref> <role>`
//! and charged to item `@<qref>`; its reviewers are CLI calls whose answer
//! is `result: agreed` or numbered open points, at most [`ROUND_CAP`]
//! rounds, after which the points still open go back to the operator.
//!
//! The pure half: names, descriptions, the answer's grammar, the agreement
//! rule and the cap's question. The CLI owns the files and the calls.

use super::panel_answer::{Fault, between_markers, quoted};
use super::table::one_line;
use std::fmt::Write as _;

/// The most rounds a work's panel runs: the step's review-round cap,
/// [`super::caps::REVIEW_CAP`].
pub const ROUND_CAP: u32 = 3;

/// The work directory's file holding how it ended: `agreed <n>` or
/// `capped <n> <question>`; no further call starts once it is there.
pub const RESULT_FILE: &str = "result";

/// The work directory's file holding how many rows of its `cli-usage.tsv`
/// the last checkpoint priced.
pub const PRICED_FILE: &str = "priced-rows";

/// The work directory's file naming each call whose usage row could not be
/// written, one line each: the checkpoint stops on it as unpriced. Not a
/// step's `unrecorded`, a hand-back `record` left half made.
pub const UNRECORDED_FILE: &str = "unrecorded-calls";

/// The work directory's file a call holds while it runs.
///
/// It is taken before the call stages and given back once its usage row,
/// or its [`UNRECORDED_FILE`] line, is written: `<pid> round <n> <cli>
/// attempt <a>`. No further call or agent starts while it is there, and one
/// whose process is gone is a call unpriced.
pub const CALLING_FILE: &str = "calling";

/// An agreed answer's one line.
pub const AGREED: &str = "result: agreed";

/// The step roles a work agent may not take, so a step's agent is never
/// read as the work's.
const STEP_ROLES: [&str; 6] = ["session", "own", "implement", "fix", "check", "skill"];

/// The loop driver's role, which a work agent may not take either: no row
/// of that role counts toward a limit (`cost::may_count`), so a work agent
/// of that role would escape the work's own (#9354).
const LOOP_ROLE: &str = "loop";

/// The role `cost::classify` gives an agent it cannot classify, which a work
/// agent may not take either: `cost::charge_sub_agents` charges every row of
/// that role to its nearest starter, so a work agent of that role would be
/// charged to the starter's limit, not the work's (#9354).
const UNCLASSIFIED_ROLE: &str = "other";

/// The most characters of a work role.
const ROLE_MAX: usize = 24;

/// Whether `text` is a question's ref: `q` and a whole number with no
/// leading zero.
#[must_use]
pub fn is_qref(text: &str) -> bool {
    text.strip_prefix('q').is_some_and(|number| {
        !number.is_empty()
            && !number.starts_with('0')
            && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// The work's key and directory name: `@<qref>`.
#[must_use]
pub fn key(qref: &str) -> String {
    format!("@{qref}")
}

/// The question a work key names: `q6` of `@q6`.
#[must_use]
pub fn qref_of(key: &str) -> Option<&str> {
    key.strip_prefix('@').filter(|qref| is_qref(qref))
}

/// The item of paid work on an earlier question whose ref was used again
/// (#9782): `@<qref>:<when it was asked>`. A run that reads it charges
/// nothing of its own to it.
#[must_use]
pub fn earlier_key(key: &str, since: &str) -> String {
    format!("{key}:{since}")
}

/// Whether `text` is a work key, `@<qref>`.
#[must_use]
pub fn is_key(text: &str) -> bool {
    qref_of(text).is_some()
}

/// Whether a cost row's `item` is a work's, or an earlier question's
/// ([`earlier_key`]).
#[must_use]
pub fn is_item(item: &str) -> bool {
    is_key(item.split_once(':').map_or(item, |(key, _)| key))
}

/// Check a work agent's role: a lowercase word (`review`, `rewrite`),
/// letters and `-`, none of a step's roles, the loop driver's, nor the
/// unclassified agent's.
///
/// # Errors
/// Names the role and why it is refused.
pub fn check_role(role: &str) -> Result<(), String> {
    let shaped = role.len() <= ROLE_MAX
        && role
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase())
        && role
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'-');
    if !shaped {
        return Err(format!(
            "--role `{role}` is no work role: a lowercase word of letters and `-`, at most {ROLE_MAX} characters"
        ));
    }
    if STEP_ROLES.contains(&role) {
        return Err(format!(
            "--role `{role}` is a step's role, never the work's"
        ));
    }
    if role == LOOP_ROLE {
        return Err(format!(
            "--role `{role}` is the loop driver's role, never the work's"
        ));
    }
    if role == UNCLASSIFIED_ROLE {
        return Err(format!(
            "--role `{role}` is an unclassified agent's role, never the work's"
        ));
    }
    Ok(())
}

/// A work agent's description: `<qref> <role>`, then its number after the
/// first.
#[must_use]
pub fn description(qref: &str, role: &str, number: u32) -> String {
    if number > 1 {
        format!("{qref} {role} {number}")
    } else {
        format!("{qref} {role}")
    }
}

/// A work agent's description read back: its question, role and number.
#[must_use]
pub fn parse_description(description: &str) -> Option<(&str, &str, u32)> {
    let words: Vec<&str> = description.split(' ').collect();
    let (qref, role, number) = match words.as_slice() {
        [qref, role] => (*qref, *role, 1),
        [qref, role, number]
            if !number.starts_with('0') && number.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            (*qref, *role, number.parse().ok()?)
        }
        _ => return None,
    };
    (is_qref(qref) && check_role(role).is_ok() && number >= 1).then_some((qref, role, number))
}

/// Whether `<qref> <role>` also describes a step's agent: `qref` is a step
/// of `steps` and `role` one of a step's agents' roles
/// ([`super::cost::ROLES`]), as step `q6`'s reviewer is `q6 review`.
#[must_use]
pub fn is_step_agent(qref: &str, role: &str, steps: &[String]) -> bool {
    super::cost::ROLES.contains(&role) && steps.iter().any(|step| step == qref)
}

/// A work agent's description read back under a state table of `steps`:
/// as [`parse_description`], but a description a step's agent also has
/// ([`is_step_agent`]) stays the step's.
#[must_use]
pub fn parse_description_in<'a>(
    description: &'a str,
    steps: &[String],
) -> Option<(&'a str, &'a str, u32)> {
    parse_description(description).filter(|(qref, role, _)| !is_step_agent(qref, role, steps))
}

/// The suffix of a numbered agent's files: none for the first.
fn suffix(number: u32) -> String {
    if number > 1 {
        format!("-{number}")
    } else {
        String::new()
    }
}

/// A work agent's brief: `<role>-brief.md`, `<role>-brief-<n>.md` for a
/// successor.
#[must_use]
pub fn brief_name(role: &str, number: u32) -> String {
    format!("{role}-brief{}.md", suffix(number))
}

/// A work agent's hand-back file: `<role>-handback[-<n>].md`.
#[must_use]
pub fn handback_name(role: &str, number: u32) -> String {
    format!("{role}-handback{}.md", suffix(number))
}

/// A work agent's file of what is left, written at the hand-back limit:
/// `<role>-left[-<n>].md`.
#[must_use]
pub fn left_name(role: &str, number: u32) -> String {
    format!("{role}-left{}.md", suffix(number))
}

/// A successor's line naming its predecessor's hand-back and its file of
/// what is left; empty for a first agent.
#[must_use]
pub fn predecessor_line(qref: &str, role: &str, number: u32, dir: &str) -> String {
    if number <= 1 {
        return String::new();
    }
    let before = number - 1;
    format!(
        "**Your predecessor**: `{}` handed back `more`. Its hand-back is {dir}/{} and what it left is {dir}/{}; go on from that file.",
        description(qref, role, before),
        handback_name(role, before),
        left_name(role, before)
    )
}

/// A reviewer's answer file of a round: `answer-<n>-<cli>.md`.
#[must_use]
pub fn answer_name(round: u32, cli: &str) -> String {
    format!("answer-{round}-{cli}.md")
}

/// The name of a call's assignment, `stage-<n>-<cli>-<attempt>`: each
/// invocation's staging directory adds its `-call<k>`.
#[must_use]
pub fn stage_name(round: u32, cli: &str, attempt: u8) -> String {
    format!("stage-{round}-{cli}-{attempt}")
}

/// The one-line prompt of a work's reviewer call.
#[must_use]
pub fn prompt(stage: &str) -> String {
    format!(
        "Read {stage}/brief.md first, and do what it says. What it names is in {stage}/, beside it: read only those, write no file, run no gh or glab, and give your answer between the markers the brief gives."
    )
}

/// A reviewer's position in a round.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Position {
    Agreed,
    /// The points it holds open, in order.
    Open(Vec<String>),
    /// Out after its retry: it counts for no one.
    Out,
}

/// Read an answer between the panel's markers: `result: agreed` alone, or
/// one or more `## <i>. open: <point>` lines numbered from 1, blank lines
/// between them allowed, nothing else.
///
/// # Errors
/// Names the markers' fault or the first line out of form.
pub fn parse_answer(answer: &str) -> Result<Position, Fault> {
    between_markers(answer)
        .and_then(|lines| parse_lines(&lines))
        .map_err(Fault::new)
}

/// Read an answer file the CLI wrote: the lines [`answer_text`] gives.
///
/// # Errors
/// As [`parse_answer`], for the file's own lines.
pub fn parse_file(text: &str) -> Result<Position, String> {
    let lines: Vec<&str> = text.lines().collect();
    parse_lines(&lines).map_err(|why| Fault::new(why).to_string())
}

fn parse_lines(lines: &[&str]) -> Result<Position, String> {
    let lines: Vec<&str> = lines
        .iter()
        .map(|line| line.trim_end())
        .filter(|line| !line.is_empty())
        .collect();
    if lines == [AGREED] {
        return Ok(Position::Agreed);
    }
    if lines.is_empty() {
        return Err("an empty answer".to_owned());
    }
    let mut points = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let wanted = format!("## {}. open: ", index + 1);
        let point = line
            .strip_prefix(&wanted)
            .map(str::trim)
            .filter(|point| !point.is_empty())
            .ok_or_else(|| {
                format!(
                    "`{}` is neither `{AGREED}` alone nor `{wanted}<point>`",
                    quoted(line)
                )
            })?;
        points.push(point.to_owned());
    }
    Ok(Position::Open(points))
}

/// The answer file's text: its lines as [`parse_file`] reads them; a
/// reviewer out has no file, so none.
#[must_use]
pub fn answer_text(position: &Position) -> String {
    match position {
        Position::Agreed => format!("{AGREED}\n"),
        Position::Out => String::new(),
        Position::Open(points) => {
            let mut text = String::new();
            for (index, point) in points.iter().enumerate() {
                let _ = writeln!(text, "## {}. open: {point}", index + 1);
            }
            text
        }
    }
}

/// How many reviewers' agreement ends the work, by the operator's rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rule {
    All,
    AllButOne,
    Majority,
}

impl Rule {
    /// Parse `all`, `all-but-one` or `majority`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "all" => Self::All,
            "all-but-one" => Self::AllButOne,
            "majority" => Self::Majority,
            _ => return None,
        })
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::AllButOne => "all-but-one",
            Self::Majority => "majority",
        }
    }
}

/// Whether a round's positions agree by `rule`: a reviewer out counts for
/// no one, the rule is applied to those who answered, and at least one of
/// them agreed.
#[must_use]
pub fn agreed(rule: Rule, positions: &[Position]) -> bool {
    let answered = positions
        .iter()
        .filter(|position| **position != Position::Out)
        .count();
    let agreeing = positions
        .iter()
        .filter(|position| **position == Position::Agreed)
        .count();
    agreeing >= 1
        && match rule {
            Rule::All => agreeing == answered,
            Rule::AllButOne => agreeing + 1 >= answered,
            Rule::Majority => agreeing * 2 > answered,
        }
}

/// The question the points still open at the cap go back as: one line,
/// each point with each reviewer's position on it.
#[must_use]
pub fn cap_question(key: &str, round: u32, positions: &[(String, Position)]) -> String {
    let stand: Vec<String> = positions
        .iter()
        .map(|(cli, position)| match position {
            Position::Agreed => format!("{cli} agreed"),
            Position::Out => format!("{cli} out"),
            Position::Open(points) => format!("{cli} holds {} open", points.len()),
        })
        .collect();
    let mut points = Vec::new();
    for (cli, position) in positions {
        if let Position::Open(open) = position {
            for (index, point) in open.iter().enumerate() {
                let others: Vec<String> = positions
                    .iter()
                    .filter(|(other, _)| other != cli)
                    .map(|(other, position)| {
                        let word = match position {
                            Position::Agreed => "agreed",
                            Position::Out => "out",
                            Position::Open(_) => "has its own points open",
                        };
                        format!("{other} {word}")
                    })
                    .collect();
                let others = if others.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", others.join(", "))
                };
                points.push(format!("{cli} {}. {point}{others}", index + 1));
            }
        }
    }
    one_line(&format!(
        "work {key} not agreed after round {round} of {ROUND_CAP} ({}); points still open: {}",
        stand.join(", "),
        points.join("; ")
    ))
}

#[cfg(test)]
mod tests;
