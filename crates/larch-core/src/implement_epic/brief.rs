//! Briefs (sections 1 and 3): fill a template into a file, refuse
//! text that asks for a rebase or a force-push, and lint the shipped briefs.
//!
//! A brief is passed by file: the Agent call's whole prompt is one line that
//! points at it, so the starter never carries the brief's text.

use super::reformat::may_limit;
use std::collections::BTreeMap;

/// The sentence every brief, the skill, and the session brief carry (section 3, Waiting without turns).
pub const NO_DECISION_SENTENCE: &str = "Messages that carry no decision get no tool call and no read: wait notices, the end of a background command whose output you already read, and statuses you read before.";
/// The sentence every brief whose agent writes a report file carries.
pub const HEREDOC_SENTENCE: &str = "Write every report file with a shell heredoc, because the Write tool refuses subagent report files.";
/// The sentence every brief whose agent runs local commands carries.
pub const TIMEOUT_SENTENCE: &str = "Run each local command in the foreground with the Bash tool's `timeout` parameter set to 170000; there is no `timeout` command on macOS.";
/// The sentence every level-4 brief carries, since each worker works in a clone.
///
/// An Agent-tool agent's Bash calls each start in the session's directory, the
/// operator's own checkout, so a build there writes and tests the wrong tree.
pub const CLONE_CALL_SENTENCE: &str = "Each Bash call starts in the session's directory, not the clone, so start every call that builds, tests, lints, runs git or gh, or runs the repo's scripts with `cd {{clone}} &&` and never run one where a call starts; build output stays in the clone, with `CARGO_TARGET_DIR` unset or set to `{{clone}}/target`.";
/// The words every level-4 brief says itself: it starts no agent.
pub const NO_AGENT_WORDS: &str = "You have no Agent tool";
/// The opening of the owner's and the fixer's list of the long commands
/// each runs as jobs.
const LONG_COMMANDS: &str = "Each long command (";
/// The opening of a fixer's report of a failed clone, which the loop driver
/// relays through the session agent to the owner (#9442).
const CLONE_FAILED: &str = "clone failed: fixer-";

/// The reasons an owner with a predecessor may be started for.
pub const OWNER_REASONS: [&str; 8] = [
    "more", "stale", "stuck", "answered", "conflict", "red", "session", "other",
];

/// The roles a brief can be written for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Session,
    Owner,
    Implementer,
    Reviewer,
    /// Protocol 2's discussion vote, a reviewer CLI's brief (#9192).
    Discuss,
    Fixer,
    Checker,
    Skill,
}

impl Role {
    /// Parse a role name.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "session" => Self::Session,
            "owner" | "own" => Self::Owner,
            "implementer" | "implement" => Self::Implementer,
            "reviewer" | "review" => Self::Reviewer,
            "discuss" => Self::Discuss,
            "fixer" | "fix" => Self::Fixer,
            "checker" | "check" => Self::Checker,
            "skill" | "skill-step" => Self::Skill,
            _ => return None,
        })
    }

    /// The role's word in an agent description.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Owner => "own",
            Self::Implementer => "implement",
            Self::Reviewer => "review",
            Self::Discuss => "discuss",
            Self::Fixer => "fix",
            Self::Checker => "check",
            Self::Skill => "skill",
        }
    }

    /// Level-4 workers have no Agent tool.
    #[must_use]
    pub const fn is_worker(self) -> bool {
        matches!(
            self,
            Self::Implementer | Self::Reviewer | Self::Fixer | Self::Checker
        )
    }

    /// Protocol 2: whether the role's brief is a reviewer CLI's, handed to
    /// `review-cli --brief` (#9192).
    #[must_use]
    pub const fn is_panel(self) -> bool {
        matches!(self, Self::Reviewer | Self::Discuss | Self::Checker)
    }

    /// Whether the role writes report files.
    #[must_use]
    pub const fn writes_reports(self) -> bool {
        !matches!(self, Self::Session)
    }

    /// Whether the role runs local commands under the Bash timeout.
    #[must_use]
    pub const fn runs_commands(self) -> bool {
        matches!(
            self,
            Self::Session | Self::Owner | Self::Implementer | Self::Fixer | Self::Skill
        )
    }
}

/// An agent's description: `<step> <role>`, then a number after the first.
#[must_use]
pub fn description(step: &str, role: Role, number: u32) -> String {
    if number > 1 {
        format!("{step} {} {number}", role.word())
    } else {
        format!("{step} {}", role.word())
    }
}

/// Helper names that contain a rebase word but ask for nothing.
const EXEMPT: [&str; 3] = ["need_rebase", "rebase_merge", "rebase-merge"];
/// Words that ask for a history rewrite.
const FORBIDDEN: [&str; 5] = ["rebas", "force-push", "force push", "push -f", "--force"];

/// Words that, anywhere in the sentence of a named rebase, ask for one or
/// name where it goes (#9370).
const ASKING: [&str; 13] = [
    "do", "run", "perform", "need", "needs", "needed", "require", "requires", "required", "want",
    "wants", "please", "onto",
];
/// Words that also ask on a `Fix:` line, where they name the branch a rebase
/// would rewrite (#9370).
const BRANCHES: [&str; 5] = ["main", "master", "branch", "branches", "pr"];
/// Words that may directly follow a one-word code span naming a rebase (#9370).
const CALLS: [&str; 2] = ["call", "calls"];

/// Refuse text that asks for a rebase or a force-push, in any case. A word
/// that names a file path (`is_path`) is not judged (#9302), nor is a rebase
/// that is only named (`named_rebases`, #9370).
///
/// A Fix line ([`fix_line`]), and the lines after it up to a blank line or a
/// heading, is where a review asks for changes, so fewer rebases count as
/// named there. A paragraph, the lines up to a blank line or a heading, is
/// judged as one text, so a sentence runs on across a line break (#9377). A
/// line that opens with the Fix phrase ([`fix_opens`]) also starts a sentence
/// (#9379).
///
/// # Errors
/// Names the word found.
pub fn refuse_rewrite(text: &str) -> Result<(), String> {
    let mut fix = false;
    let mut judged = Vec::new();
    let mut paragraph: Vec<(String, bool, bool)> = Vec::new();
    for line in text.lines() {
        let heading = line.trim_start().starts_with('#');
        if line.trim().is_empty() || heading {
            fix = false;
            judged.extend(named_rebases(&paragraph));
            paragraph.clear();
        }
        let starts = fix_opens(line);
        fix |= fix_line(line);
        let kept = line
            .split_whitespace()
            .filter(|word| !is_path(word))
            .collect::<Vec<_>>()
            .join(" ");
        paragraph.push((kept, fix, starts));
        if heading {
            judged.extend(named_rebases(&paragraph));
            paragraph.clear();
        }
    }
    judged.extend(named_rebases(&paragraph));
    let mut lower = judged.join("\n").to_ascii_lowercase();
    for exempt in EXEMPT {
        lower = lower.replace(exempt, " ");
    }
    FORBIDDEN
        .iter()
        .find(|word| lower.contains(**word))
        .map_or(Ok(()), |word| {
            Err(format!("the text asks for a history rewrite (`{word}`)"))
        })
}

/// Whether `word` names a file, such as `crates/x/push_rebase.rs:12`.
///
/// After trimming, it holds only path characters (ASCII letters, digits,
/// `/`, `.`, `_`, `-`, `:`), a `/` whose last part holds a `.`, and no
/// leading `-`. So `rebase/force-push`, `--force-with-lease=origin/v1.2` and
/// a word joined to a path such as `[rebase](docs/x.md)` are still judged.
fn is_path(word: &str) -> bool {
    let word = word
        .trim_start_matches(['`', '(', '[', '"', '\'', '<', '*'])
        .trim_end_matches(['`', ')', ']', '"', '\'', '>', '*', ',', '.', ':', ';']);
    !word.starts_with('-')
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | ':'))
        && word
            .rsplit_once('/')
            .is_some_and(|(_, name)| name.contains('.'))
}

/// A line's words and code spans, in order.
enum Token<'a> {
    Word(&'a str),
    Span(&'a str),
}

/// `word` without the quotes, brackets and punctuation around it.
fn bare(word: &str) -> &str {
    word.trim_start_matches(['(', '"', '\'', '*'])
        .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '"', '\'', '*'])
}

/// Whether `tokens[at]` is a word that, bare, is one of `list`.
fn word_in(tokens: &[Token], at: Option<usize>, list: &[&str]) -> bool {
    matches!(at.and_then(|at| tokens.get(at)), Some(Token::Word(word))
        if list.iter().any(|item| bare(word).eq_ignore_ascii_case(item)))
}

/// Whether `line` is a Fix line: it holds the word `Fix:` (also `**Fix:**`),
/// or it opens with the Fix phrase ([`fix_opens`]).
fn fix_line(line: &str) -> bool {
    line.split(|c: char| c.is_whitespace() || c == '`')
        .any(|word| word.replace(['*', '_'], "").eq_ignore_ascii_case("fix:"))
        || fix_opens(line)
}

/// Whether `line` opens with the Fix phrase: after list marks and emphasis,
/// it starts with the word `Fix`, optionally followed by words, then a
/// separator (#9377), as in `Fix: ...`, `Fix it: ...` or `Fix -- ...`. Only
/// such a line starts a sentence, not one holding `Fix:` partway along
/// (#9379). A separator is `:` or an em dash right after `Fix`, also
/// glued to the next word (`Fix:the ...`), a word ending in `:` or an em
/// dash, or a standalone `-`, `--` or em dash, so a colon or em dash inside a
/// word, as in `brief.rs:12`, is none (#9379).
fn fix_opens(line: &str) -> bool {
    let line = line.replace(['*', '_', '`'], "");
    let line = line.trim_start_matches(|c: char| {
        c.is_whitespace() || c.is_ascii_digit() || matches!(c, '-' | '+' | '>' | '.' | ')')
    });
    let Some(rest) = line
        .get(..3)
        .filter(|word| word.eq_ignore_ascii_case("fix"))
        .map(|_| &line[3..])
    else {
        return false;
    };
    !rest.starts_with(char::is_alphanumeric)
        && (rest.starts_with([':', '\u{2014}'])
            || rest
                .split_whitespace()
                .any(|word| word.ends_with([':', '\u{2014}']) || matches!(word, "-" | "--")))
}

/// The lines of a paragraph, each with whether it is on a Fix line and
/// whether it opens with the Fix phrase ([`fix_opens`]), with every rebase
/// that is only named left out (#9370): the bare word `rebase` as
/// `the <word> rebase` ([`named_noun`]) and a code span that only names it
/// ([`named_span`]). Neither is left out when its sentence holds an asking
/// word ([`asked`]). On a Fix line only a span of `<placeholders>` after
/// `that` is left out.
fn named_rebases(lines: &[(String, bool, bool)]) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut on_line = Vec::new();
    for (number, (line, _, _)) in lines.iter().enumerate() {
        let parts: Vec<&str> = line.split('`').collect();
        for (index, part) in parts.iter().enumerate() {
            if index % 2 == 1 && index + 1 < parts.len() {
                tokens.push(Token::Span(part));
                on_line.push(number);
            } else {
                for word in part.split_whitespace() {
                    tokens.push(Token::Word(word));
                    on_line.push(number);
                }
            }
        }
    }
    // A token ends its sentence when it ends in `.`, `!` or `?`, or when the
    // next token is on a later line and a line opening with the Fix phrase
    // starts after it (#9379).
    let ends: Vec<bool> = tokens
        .iter()
        .enumerate()
        .map(|(at, token)| {
            matches!(token, Token::Word(word)
                if word.trim_end_matches([')', '"', '\'', '*']).ends_with(['.', '!', '?']))
                || on_line.get(at + 1).is_some_and(|next| {
                    lines[on_line[at] + 1..=*next]
                        .iter()
                        .any(|(_, _, starts)| *starts)
                })
        })
        .collect();
    let mut kept = vec![Vec::new(); lines.len()];
    for (index, token) in tokens.iter().enumerate() {
        let fix = lines[on_line[index]].1;
        let named = match *token {
            Token::Word(word) => {
                !fix && bare(word).eq_ignore_ascii_case("rebase") && named_noun(&tokens, index)
            }
            Token::Span(span) => named_span(&tokens, index, span, fix),
        };
        if named && !asked(&tokens, &on_line, &ends, index, fix) {
            continue;
        }
        kept[on_line[index]].push(match *token {
            Token::Word(word) => word.to_owned(),
            Token::Span(span) => format!("`{span}`"),
        });
    }
    kept.into_iter().map(|words| words.join(" ")).collect()
}

/// Whether the code span `span` at `tokens[index]` only names a rebase: its
/// first word is `rebase`, and either every other word is a `<placeholder>`
/// and the span directly follows `that` (`` assert that `rebase <pr> <head>`
/// appears ``), or, off a `Fix:` line, it is that one word directly followed
/// by `call` or `calls` (`` a `rebase` call ``).
fn named_span(tokens: &[Token], index: usize, span: &str, fix: bool) -> bool {
    let mut words = span.split_whitespace();
    if !words
        .next()
        .is_some_and(|first| first.eq_ignore_ascii_case("rebase"))
    {
        return false;
    }
    let rest: Vec<&str> = words.collect();
    if rest.is_empty() {
        return !fix && word_in(tokens, Some(index + 1), &CALLS);
    }
    rest.iter()
        .all(|word| word.len() > 2 && word.starts_with('<') && word.ends_with('>'))
        && word_in(tokens, index.checked_sub(1), &["that"])
}

/// Whether the bare word at `tokens[index]` ends `the <word> rebase`, with one
/// plain word (letters and `-`) between, as in `the typed rebase`.
fn named_noun(tokens: &[Token], index: usize) -> bool {
    let plain = matches!(index.checked_sub(1).and_then(|at| tokens.get(at)), Some(Token::Word(word))
        if !word.starts_with('-') && word.chars().all(|c| c.is_ascii_alphabetic() || c == '-'));
    plain && word_in(tokens, index.checked_sub(2), &["the"])
}

/// Whether another token of the sentence holding `tokens[index]` holds an
/// asking word ([`ASKING`], and on a Fix line [`BRANCHES`], after trimming
/// punctuation and a trailing `'s`) or a branch under `origin/`. A sentence
/// ends at a token `ends` marks, and runs on across a line break of its
/// paragraph. When `tokens[index]` ends its sentence, the next sentence is
/// read too, and when it ends its line (`on_line` holds each token's line),
/// the next line is (#9377).
fn asked(tokens: &[Token], on_line: &[usize], ends: &[bool], index: usize, fix: bool) -> bool {
    let sentence_end = |from: usize| {
        ends[from..]
            .iter()
            .position(|end| *end)
            .map_or(tokens.len(), |at| from + at + 1)
    };
    let start = ends[..index]
        .iter()
        .rposition(|end| *end)
        .map_or(0, |at| at + 1);
    let mut end = sentence_end(if ends[index] { index + 1 } else { index });
    let line = on_line[index];
    if on_line.get(index + 1) != Some(&line) {
        end = on_line
            .iter()
            .rposition(|other| *other == line + 1)
            .map_or(end, |at| end.max(at + 1));
    }
    (start..end).filter(|at| *at != index).any(|at| {
        let (Token::Word(text) | Token::Span(text)) = &tokens[at];
        text.split_whitespace().any(|word| {
            let word = word
                .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '/')
                .to_ascii_lowercase();
            let word = word.strip_suffix("'s").unwrap_or(&word);
            ASKING.contains(&word)
                || (fix && BRANCHES.contains(&word))
                || word.starts_with("origin/")
        })
    })
}

/// [`refuse_rewrite`] for the value filled in as `key`.
///
/// A findings file's `heads:` and `read:` lines before its first numbered heading list the commits
/// and files a review read, not a request, so they are not judged (#9302).
///
/// # Errors
/// Names the key and the word found.
pub fn refuse_rewrite_in(key: &str, text: &str) -> Result<(), String> {
    let judged = if key == "findings" {
        let mut preamble = true;
        text.lines()
            .filter(|line| {
                preamble &= super::answers::numbered(line).is_none();
                !(preamble && (line.starts_with("heads:") || line.starts_with("read:")))
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        text.to_owned()
    };
    refuse_rewrite(&judged).map_err(|error| format!("{key}: {error}"))
}

/// The `size: <words>` line `brief --size` puts first in `{{context}}`:
/// the plan's own words, one line with no tab and no `|`.
///
/// # Errors
/// Refuses empty words, more than one line, a tab, or a `|`.
pub fn size_line(words: &str) -> Result<String, String> {
    let words = words.trim();
    if words.is_empty() || words.contains(['\n', '\r', '\t', '|']) {
        return Err(format!(
            "--size must be one non-empty line with no tab and no `|`: {words:?}"
        ));
    }
    Ok(format!("size: {words}"))
}

/// Count the owners a step's `log.md` records (`own <n>:` lines).
#[must_use]
pub fn owners_logged(log: &str) -> u32 {
    let count = log
        .lines()
        .filter(|line| {
            line.split_once(' ')
                .and_then(|(_, rest)| rest.split_once(' '))
                .is_some_and(|(_, rest)| rest.starts_with("own "))
        })
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

// ---- protocol 2: reasons, the next phase, and start lines -------------

/// The number of an owner's brief file: `brief-own.md` is 1,
/// `brief-own-<n>.md` is `n`.
#[must_use]
pub fn owner_brief_number(name: &str) -> Option<u32> {
    if name == "brief-own.md" {
        return Some(1);
    }
    let digits = name.strip_prefix("brief-own-")?.strip_suffix(".md")?;
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

/// Whether a step's `log.md` holds a line other than the operator's
/// questions and answers (`ask` and `answer`).
#[must_use]
pub fn logged_work(log: &str) -> bool {
    log.lines()
        .filter(|line| !line.trim().is_empty())
        .any(|line| {
            let phase = line
                .strip_prefix("- ")
                .and_then(|rest| rest.split_once(' '))
                .and_then(|(_, rest)| rest.split_once(": "))
                .map(|(phase, _)| phase);
            !matches!(phase, Some("ask" | "answer"))
        })
}

/// The highest owner number a step's log and its owner briefs record:
/// version 58's `own <n>:` lines, protocol 2's `note: own <n>:` lines, and
/// the briefs' own numbers.
#[must_use]
pub fn owners_seen(log: &str, briefs: &[u32]) -> u32 {
    let noted = log
        .lines()
        .filter_map(|line| {
            let text = line
                .strip_prefix("- ")?
                .split_once(' ')?
                .1
                .strip_prefix("note: ")?;
            super::timeline::parse("note", text).ok()?
        })
        .filter_map(|text| match text {
            super::timeline::Text::Own(own) => Some(own.number),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let briefed = briefs.iter().copied().max().unwrap_or(0);
    owners_logged(log).max(noted).max(briefed)
}

/// Protocol 2 (#9175): the tier of a step's newest `context` reading logged
/// after its newest `own <k>:` line (version 58's line or protocol 2's note),
/// or `None` when no reading follows it.
#[must_use]
pub fn reading_since_owner(log: &str) -> Option<super::timeline::Tier> {
    let mut tier = None;
    for line in log.lines() {
        let Some((_, rest)) = line
            .strip_prefix("- ")
            .and_then(|rest| rest.split_once(' '))
        else {
            continue;
        };
        if rest.starts_with("own ") {
            tier = None;
        } else if let Some(text) = rest.strip_prefix("note: ") {
            match super::timeline::parse("note", text) {
                Ok(Some(super::timeline::Text::Own(_))) => tier = None,
                Ok(Some(super::timeline::Text::Context(reading))) => tier = Some(reading.tier),
                _ => {}
            }
        }
    }
    tier
}

/// Protocol 2's `--why`: `<word>[ <free words>]`, the word one of
/// [`OWNER_REASONS`]. The reason, whole and made one line, or `None` when
/// none is given and none is needed.
///
/// # Errors
/// Refuses a word followed by a colon (naming the form to write), an
/// unknown word, and no reason for an owner with a predecessor.
pub fn owner_reason_v2(why: Option<&str>, predecessor: bool) -> Result<Option<String>, String> {
    let Some(why) = why else {
        return if predecessor {
            Err("this step has a predecessor: pass --why <reason>".to_owned())
        } else {
            Ok(None)
        };
    };
    let why = super::table::one_line(why);
    let why = why.trim();
    let end = why.find([' ', ':']).unwrap_or(why.len());
    let (word, rest) = why.split_at(end);
    if !OWNER_REASONS.contains(&word) {
        return Err(format!(
            "unknown owner reason `{word}`: the reasons are {}",
            OWNER_REASONS.join(" ")
        ));
    }
    if let Some(after) = rest.strip_prefix(':') {
        let after = after.trim();
        let rest = if after.is_empty() {
            String::new()
        } else {
            format!(" {after}")
        };
        return Err(format!("write the word alone: --why {word}{rest}"));
    }
    Ok(Some(why.to_owned()))
}

/// What a round in review does next.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RoundWork {
    Triage,
    Fix,
    Check,
}

impl RoundWork {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Triage => "triage",
            Self::Fix => "fix",
            Self::Check => "check",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [Self::Triage, Self::Fix, Self::Check]
            .into_iter()
            .find(|work| work.as_str() == text)
    }
}

/// The phase a successor starts at, as its predecessor names it in `next:`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Phase {
    /// `implement <the part of the implementation left>`.
    Implement(String),
    /// `first review`.
    FirstReview,
    /// `round <n> <triage|fix|check>`.
    Round(u32, RoundWork),
}

impl std::fmt::Display for Phase {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Implement(left) => write!(out, "implement {left}"),
            Self::FirstReview => write!(out, "first review"),
            Self::Round(round, work) => write!(out, "round {round} {}", work.as_str()),
        }
    }
}

impl Phase {
    /// A phase with no advice: `first review` or `round <n> <work>`, the
    /// round digits above 0 once leading zeros are dropped.
    fn parse_bare(text: &str) -> Option<Self> {
        match text.split(' ').collect::<Vec<_>>().as_slice() {
            ["first", "review"] => Some(Self::FirstReview),
            ["round", digits, work] => {
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let round = digits.trim_start_matches('0');
                let round = if round.is_empty() {
                    0
                } else {
                    round.parse().ok()?
                };
                (round > 0)
                    .then(|| RoundWork::parse(work).map(|work| Self::Round(round, work)))
                    .flatten()
            }
            _ => None,
        }
    }
}

/// A `next:` value: the phase and its advice.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NextPhase {
    pub phase: Phase,
    pub advice: Option<String>,
}

impl NextPhase {
    /// Parse a `next:` value. `implement`'s text is taken whole. Any other
    /// phase may carry advice, ` (<advice>)` or `: <advice>`: the phase ends
    /// at whichever separator comes first, the advice is not blank, and the
    /// parenthesis must close.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Some(left) = text.strip_prefix("implement ") {
            let left = left.trim();
            return (!left.is_empty()).then(|| Self {
                phase: Phase::Implement(left.to_owned()),
                advice: None,
            });
        }
        let cut = [" (", ": "]
            .into_iter()
            .filter_map(|separator| text.find(separator).map(|at| (at, separator)))
            .min_by_key(|(at, _)| *at);
        let Some((at, separator)) = cut else {
            return Phase::parse_bare(text).map(|phase| Self {
                phase,
                advice: None,
            });
        };
        let phase = Phase::parse_bare(&text[..at])?;
        let rest = &text[at + separator.len()..];
        let advice = if separator == " (" {
            rest.strip_suffix(')')?
        } else {
            rest
        };
        let advice = advice.trim();
        (!advice.is_empty()).then(|| Self {
            phase,
            advice: Some(advice.to_owned()),
        })
    }

    /// The `next-phase` file: the phase on line 1, the advice, if any, on line 2.
    #[must_use]
    pub fn render_file(&self) -> String {
        self.advice.as_ref().map_or_else(
            || format!("{}\n", self.phase),
            |advice| format!("{}\n{advice}\n", self.phase),
        )
    }

    /// Read a `next-phase` file back.
    ///
    /// # Errors
    /// Names a line 1 that is no phase, a phase line that carries its own
    /// advice, and a third line.
    pub fn parse_file(text: &str) -> Result<Self, String> {
        let mut lines = text.lines();
        let first = lines.next().unwrap_or_default();
        let advice = lines.next().map(str::trim).filter(|line| !line.is_empty());
        if lines.any(|line| !line.trim().is_empty()) {
            return Err("next-phase holds more than two lines".to_owned());
        }
        let parsed = Self::parse(first)
            .filter(|parsed| parsed.advice.is_none())
            .ok_or_else(|| format!("next-phase: `{first}` is no phase"))?;
        Ok(Self {
            phase: parsed.phase,
            advice: advice.map(str::to_owned),
        })
    }

    /// The successor's start line: `prs` and `heads` are the step's row's,
    /// `dir` its step directory.
    #[must_use]
    pub fn start_line(&self, dir: &str, prs: &[String], heads: &[String]) -> String {
        let joined = |items: &[String]| {
            if items.is_empty() {
                "-".to_owned()
            } else {
                items.join(",")
            }
        };
        let (pr, head) = (joined(prs), joined(heads));
        let line = match &self.phase {
            Phase::Implement(left) if prs.is_empty() => format!(
                "Your predecessor handed back more while implementing, with this left: {left}. Go on from its work: look on the forge for an open PR of the issue and its branch, and go on at that branch, its What is left and git log read first; with none, as for a new step."
            ),
            Phase::Implement(left) => format!(
                "Your predecessor handed back more while implementing, with this left: {left}. Go on from its work: in its clone, or a new one, at the branches of PR {pr} (clone --prs), its description's What is left and git log read first; implement what is left."
            ),
            Phase::FirstReview => format!(
                "Your predecessor handed back more with the implementation done, before the first review: PR {pr} at {head} is ready. Wait for its CI where your log has no green CI line for that head, set its risk where your log has no risk line, then the first review."
            ),
            Phase::Round(round, work) => {
                let next = match work {
                    RoundWork::Triage => "its triage next, from its first missing file: a missing reviewer's findings first (only the missing reviewers' calls)".to_owned(),
                    RoundWork::Fix => format!(
                        "its fix next, on {dir}/findings-{round}.md: a fix pushed with no answers file is answered from the branch's commits; then its answers and its CI, then the check still due: this round's for a review's or a check's findings; for a red CI round, which has no check of its own, the last other round's, or with none the first review; after agreement, a red CI's or a conflict's round gets its one check"
                    ),
                    RoundWork::Check => format!(
                        "its check next, of the fixes answered in {dir}/answers-{round}.md: its CI at that head where your log has no green CI line for it, then the check"
                    ),
                };
                format!(
                    "The step is in review, at round {round}, {next}: your predecessor handed back more there. Its files are in {dir}, PR {pr} at {head}."
                )
            }
        };
        match &self.advice {
            Some(advice) => format!("{line} Its advice: {advice}"),
            None => line,
        }
    }
}

/// Fill every `{{key}}` placeholder of `template`. Every placeholder must have
/// a value and every value must be used; values named in `checked` must not
/// ask for a rewrite.
///
/// # Errors
/// Names a missing or unused value, or a refused text.
pub fn fill(
    template: &str,
    values: &BTreeMap<String, String>,
    checked: &[&str],
) -> Result<String, String> {
    for key in checked {
        if let Some(value) = values.get(*key) {
            refuse_rewrite_in(key, value)?;
        }
    }
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    let mut used = std::collections::BTreeSet::new();
    while let Some(start) = rest.find("{{") {
        output.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after
            .find("}}")
            .ok_or_else(|| "an unclosed `{{` placeholder".to_owned())?;
        let key = after[..end].trim();
        let value = values
            .get(key)
            .ok_or_else(|| format!("no value for `{{{{{key}}}}}`"))?;
        output.push_str(value);
        used.insert(key.to_owned());
        rest = &after[end + 2..];
    }
    output.push_str(rest);
    if let Some(unused) = values.keys().find(|key| !used.contains(*key)) {
        return Err(format!("the template has no `{{{{{unused}}}}}`"));
    }
    Ok(output)
}

/// The variable the shipped briefs write their `larch.sh` commands with.
pub const PLUGIN_ROOT: &str = "${CLAUDE_PLUGIN_ROOT}";

/// Refuse a plugin root that would break a brief's `<root>/scripts/larch.sh`
/// command out of one shell word, quoted or not: one holding anything but
/// ASCII letters, digits, and `/._-+@~:`.
///
/// # Errors
/// Names the root.
pub fn check_root(root: &str) -> Result<(), String> {
    if !root
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+@~:".contains(c))
    {
        return Err(format!(
            "the plugin root `{root}` holds a character other than ASCII letters, digits, and `/._-+@~:`: a brief cannot use it as one shell word"
        ));
    }
    Ok(())
}

/// Replace every [`PLUGIN_ROOT`] of a protocol-2 brief template with the
/// absolute plugin `root`, since its agents' Bash has no such variable.
///
/// # Errors
/// As [`check_root`].
pub fn fill_root(text: &str, root: &str) -> Result<String, String> {
    check_root(root)?;
    Ok(text.replace(PLUGIN_ROOT, root))
}

/// Lint a shipped template filled under protocol 2: it holds no [`PLUGIN_ROOT`].
#[must_use]
pub fn lint_filled(text: &str) -> Vec<String> {
    if text.contains(PLUGIN_ROOT) {
        vec![format!("a filled protocol-2 brief holds `{PLUGIN_ROOT}`")]
    } else {
        Vec::new()
    }
}

/// The one-line Agent prompt that points at a brief file.
#[must_use]
pub fn prompt_line(brief_path: &str) -> String {
    format!("Read the brief at {brief_path} in full and follow it exactly.")
}

/// The brief file a prompt of [`prompt_line`]'s points at.
#[must_use]
pub fn prompted_brief(prompt: &str) -> Option<&str> {
    prompt.lines().find_map(|line| {
        line.trim()
            .strip_prefix("Read the brief at ")?
            .strip_suffix(" in full and follow it exactly.")
    })
}

/// Words that tell an agent to start another one.
const SPAWN_WORDS: [&str; 6] = [
    "agent tool",
    "start an agent",
    "launch an agent",
    "spawn an agent",
    "start a subagent",
    "spawn a subagent",
];

/// Lint one brief or skill file (section 3, The waiting list). Returns every violation.
#[must_use]
pub fn lint(role: Role, text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !flat.contains(NO_DECISION_SENTENCE) {
        problems.push("missing the no-decision-message sentence".to_owned());
    }
    if role.writes_reports() && !flat.contains(HEREDOC_SENTENCE) {
        problems.push("missing the heredoc sentence".to_owned());
    }
    if role.runs_commands() && !flat.contains(TIMEOUT_SENTENCE) {
        problems.push("missing the Bash timeout sentence".to_owned());
    }
    if role.is_worker() {
        if !flat.contains(CLONE_CALL_SENTENCE) {
            problems.push("missing the clone-call sentence".to_owned());
        }
        if !flat.contains(NO_AGENT_WORDS) {
            problems.push("a level-4 brief must say `You have no Agent tool`".to_owned());
        }
        let lower = flat.to_ascii_lowercase();
        let lower = lower.replace("you have no agent tool", " ");
        problems.extend(
            SPAWN_WORDS
                .iter()
                .filter(|word| lower.contains(**word))
                .map(|word| format!("a level-4 brief says `{word}`")),
        );
    }
    problems
}

// ---- protocol 2: the owner's brief and the lint over `references/v2/` (#9207)

/// The keys of protocol 2's owner hand-back, in the order its brief's form
/// gives them.
pub const HANDBACK_KEYS: [&str; 22] = [
    "step",
    "verdict",
    "mr",
    "head",
    "merged",
    "landing",
    "approvals",
    "done_by",
    "red_after",
    "risk",
    "reviewers",
    "contested",
    "settled",
    "rounds",
    "blocking",
    "other",
    "capped",
    "decided_alone",
    "escalate",
    "found",
    "next",
    "left",
];

/// The verbs that write the state tables, which only the session agent
/// runs: an owner's brief names none of them.
pub const STATE_VERBS: [&str; 15] = [
    "add",
    "checkpoint",
    "continuation",
    "draft",
    "finish",
    "land-record",
    "move",
    "record",
    "reformat-record",
    "reopen",
    "set",
    "skill-record",
    "split",
    "step",
    "waiting-settle",
];

/// Programs other than larch's verbs that a brief's code spans run.
const PROGRAMS: [&str; 8] = ["bgjob", "cargo", "cd", "gh", "git", "glab", "kill", "make"];

/// Whether `word` has a verb's shape: lower-case letters, digits and `-`,
/// starting with a letter.
fn verb_shaped(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_lowercase())
        && word
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// The verbs a brief names.
///
/// They are each word after `implement-epic ` (not the skill's name
/// `/implement-epic`), and the first word of each code span whose next word
/// is a `--` flag (`` `ci-wait --run <run>` ``), other programs
/// ([`PROGRAMS`]) left out.
#[must_use]
pub fn verbs_named(text: &str) -> Vec<String> {
    let mut verbs = Vec::new();
    for (at, _) in text.match_indices("implement-epic ") {
        if text[..at].ends_with('/') {
            continue;
        }
        let word: String = text[at + "implement-epic ".len()..]
            .chars()
            .take_while(|c| !c.is_whitespace() && *c != '`')
            .collect();
        if verb_shaped(&word) {
            verbs.push(word);
        }
    }
    let parts: Vec<&str> = text.split('`').collect();
    for (index, part) in parts.iter().enumerate() {
        if index % 2 == 0 || index + 1 == parts.len() {
            continue;
        }
        let mut words = part.split_whitespace();
        if let (Some(first), Some(second)) = (words.next(), words.next())
            && second.starts_with("--")
            && verb_shaped(first)
            && !PROGRAMS.contains(&first)
        {
            verbs.push(first.to_owned());
        }
    }
    verbs
}

/// The verbs `bgjob` has too. A code span that runs one names its program,
/// `implement-epic wait` or `bgjob wait`: a bare `wait --run …` reads as
/// either, and `bgjob wait` refuses `--run` (#9437).
const SHARED_VERBS: [&str; 1] = ["wait"];

/// The verb check of a protocol-2 brief.
///
/// Every verb it names is one of `known` (what `larch implement-epic --help`
/// lists), a code span that runs a verb `bgjob` has too ([`SHARED_VERBS`])
/// names its program, and an owner's brief names no verb that writes the
/// state tables ([`STATE_VERBS`]).
#[must_use]
pub fn check_verbs(role: Role, text: &str, known: &[&str]) -> Vec<String> {
    let mut problems = Vec::new();
    let parts: Vec<&str> = text.split('`').collect();
    for (index, span) in parts.iter().enumerate() {
        if index % 2 == 0 || index + 1 == parts.len() {
            continue;
        }
        let words = span_words(span);
        if let [first, second, ..] = words.as_slice()
            && SHARED_VERBS.contains(&first.as_str())
            && second.starts_with("--")
        {
            // `--run` and `--job` are `implement-epic wait`'s; `bgjob wait`
            // refuses them, so it is no fix for such a span.
            let ours = words
                .iter()
                .any(|word| matches!(word.split('=').next(), Some("--run" | "--job")));
            let problem = if ours {
                format!("`{span}` names no program: write `implement-epic {first}`")
            } else {
                format!(
                    "`{span}` names no program: write `implement-epic {first}` or `bgjob {first}`"
                )
            };
            if !problems.contains(&problem) {
                problems.push(problem);
            }
        }
    }
    for verb in verbs_named(text) {
        let problem = if !known.contains(&verb.as_str()) {
            format!(
                "names `implement-epic {verb}`, which `larch implement-epic --help` doesn't list"
            )
        } else if role == Role::Owner && STATE_VERBS.contains(&verb.as_str()) {
            format!("an owner's brief names `{verb}`, which writes the state tables")
        } else {
            continue;
        };
        if !problems.contains(&problem) {
            problems.push(problem);
        }
    }
    problems
}

/// The flags the `bgjob` commands of a brief name (#9208). `bgjob` parses
/// its own arguments, so no clap definition lists them; `--tmpdir` is here
/// because it falls back to `IMPLEMENT_TMPDIR`, which no agent of a run has.
const BGJOB_REQUIRED: [(&str, &[&str]); 2] = [
    ("start", &["--step", "--tmpdir", "--budget-s"]),
    ("wait", &["--step", "--tmpdir"]),
];

/// The command line larch's scripts are run by: no agent of a run has
/// `larch.sh` on its `PATH`.
const LARCH_SH: &str = "${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh";

/// A code span's words as a shell would pass them, near enough: a
/// double- or single-quoted string, and a placeholder `<...>` with its
/// spaces, is one word, and the quotes are dropped; outside quotes a `\`
/// passes the next character as it is, so `'\''` is a `'` in a
/// single-quoted word.
fn span_words(span: &str) -> Vec<String> {
    shell_words(span).0
}

/// A code span's words ([`span_words`]) up to a shell comment: the first
/// word that starts with a `#` outside quotes, so a quoted `'#9435'` is a
/// word and an unquoted `#9435` is not.
fn command_words(span: &str) -> Vec<String> {
    let (mut words, comment) = shell_words(span);
    if let Some(at) = comment {
        words.truncate(at);
    }
    words
}

/// A code span's words ([`span_words`]) and the index of the first that
/// starts with a `#` outside quotes, if one does.
fn shell_words(span: &str) -> (Vec<String>, Option<usize>) {
    let mut words = Vec::new();
    let mut comment = None;
    let mut word = String::new();
    let (mut quoted, mut single, mut angled, mut escaped) = (false, false, false, false);
    for c in span.chars() {
        if escaped {
            escaped = false;
            word.push(c);
            continue;
        }
        match c {
            '\\' if !quoted && !single => escaped = true,
            '"' if !single => quoted = !quoted,
            '\'' if !quoted => single = !single,
            '<' if !quoted && !single => {
                angled = true;
                word.push(c);
            }
            '>' if !quoted && !single => {
                angled = false;
                word.push(c);
            }
            c if c.is_whitespace() && !quoted && !single && !angled => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            '#' if !quoted && !single && word.is_empty() => {
                comment.get_or_insert(words.len());
                word.push(c);
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    (words, comment)
}

/// What a code span runs: `implement-epic` or `bgjob`, the verb, and the
/// arguments after it (a `bgjob` job's own command left out).
///
/// The verb is the word after `implement-epic` or `bgjob`, or else the
/// span's first word when no other program's; the span runs it only when
/// the next word is a `--` flag. A span that names a verb with no flag
/// (`` `record` ``, a `next` line such as `` `land <step>` ``) runs nothing.
fn span_command(span: &str) -> Option<(&'static str, String, Vec<String>)> {
    words_command(&command_words(span))
}

/// What a command's words run, as [`span_command`] reads a span's.
fn words_command(words: &[String]) -> Option<(&'static str, String, Vec<String>)> {
    let (program, at) = match words
        .iter()
        .position(|word| word == "implement-epic" || word == "bgjob")
    {
        Some(at) if words[at] == "bgjob" => ("bgjob", at + 1),
        Some(at) => ("implement-epic", at + 1),
        None => ("implement-epic", 0),
    };
    let (verb, rest) = words.get(at..)?.split_first()?;
    let runs = verb_shaped(verb)
        && (at > 0 || !PROGRAMS.contains(&verb.as_str()))
        && rest.first().is_some_and(|word| word.starts_with("--"));
    let arguments = rest.iter().take_while(|word| *word != "--").cloned();
    runs.then(|| (program, verb.clone(), arguments.collect()))
}

/// The argument check of a protocol-2 brief (#9208).
///
/// Each code span that runs a command ([`span_command`]) runs one its
/// agent can run as written. `larch.sh` is named by its whole path
/// ([`LARCH_SH`]). A `bgjob` command names the flags [`BGJOB_REQUIRED`]
/// lists for it. An `implement-epic` verb's arguments are given to `parse`
/// (the verb and its words), which says why the verb refuses them, if it
/// does.
#[must_use]
pub fn check_arguments(
    text: &str,
    parse: impl Fn(&str, &[String]) -> Result<(), String>,
) -> Vec<String> {
    let mut problems = Vec::new();
    let parts: Vec<&str> = text.split('`').collect();
    for (index, span) in parts.iter().enumerate() {
        if index % 2 == 0 || index + 1 == parts.len() {
            continue;
        }
        if span.contains("larch.sh") && !span.contains(LARCH_SH) {
            problems.push(format!(
                "`{span}` runs `larch.sh` by a name no agent's `PATH` holds: write `\"{LARCH_SH}\"`"
            ));
        }
        let Some((program, verb, arguments)) = span_command(span) else {
            continue;
        };
        if program == "bgjob" {
            let flags = BGJOB_REQUIRED
                .iter()
                .find(|(name, _)| *name == verb)
                .map_or(&[][..], |(_, flags)| *flags);
            for flag in flags {
                let named = arguments
                    .iter()
                    .any(|word| word.split('=').next() == Some(*flag));
                if !named {
                    problems.push(format!(
                        "`{span}` runs `bgjob {verb}` without its required `{flag}`"
                    ));
                }
            }
        } else if let Err(why) = parse(&verb, &arguments) {
            problems.push(format!("`{span}` runs `{verb}` {why}"));
        }
    }
    problems
}

/// A full SHA an example's `<head>` or `<full SHA>` stands for.
const SAMPLE_SHA: &str = "0123456789abcdef0123456789abcdef01234567";

/// `text` with each `<...>` placeholder filled as an agent fills it, by its
/// name: a full SHA for a head, a SHA or a commit, a whole number for `<n>`,
/// else a word (`<PR>` is `acme`, which no verb takes for a PR).
fn sample(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open..].find('>').map(|close| open + close) else {
            break;
        };
        out.push_str(&rest[..open]);
        let name = rest[open + 1..close].to_ascii_lowercase();
        out.push_str(
            if ["head", "sha", "commit"]
                .iter()
                .any(|word| name.contains(word))
            {
                SAMPLE_SHA
            } else if name == "n" {
                "12"
            } else {
                "acme"
            },
        );
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// The value a span's words give `flag`, as `--flag value` or `--flag=value`.
fn flag_value<'a>(words: &'a [String], flag: &str) -> Option<&'a str> {
    words.iter().enumerate().find_map(|(at, word)| {
        if word == flag {
            words.get(at + 1).map(String::as_str)
        } else {
            word.strip_prefix(flag)?.strip_prefix('=')
        }
    })
}

/// The PR-form check of a protocol-2 brief (#9436).
///
/// Each example of `ci-wait --pr` and of a `wait` log text, its
/// placeholders filled as an agent fills them ([`sample`]), writes the PR in
/// a form the verb takes, a reference with its project, never a bare number
/// or a bare `<PR>`.
///
/// The examples are a span running `ci-wait` or `log --phase wait`, itself
/// or as the job of a `bgjob start` (the command after its `--`), a span
/// `wait <PR> <head>` (a log text), and the span after `` `wait` ( `` (the
/// phase list's form). An example whose `--pr` or `--text` has no value
/// fails too: [`span_command`] cuts an unquoted word starting `#` as a
/// comment, as a shell does, which leaves the flag empty. A quoted
/// `'#9435'` is the flag's value, checked as any other.
#[must_use]
pub fn check_pr_forms(text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let parts: Vec<&str> = text.split('`').collect();
    let wait_text = |span: &str, example: &str, problems: &mut Vec<String>| {
        if let Err(why) = super::timeline::check(2, "wait", &sample(example)) {
            problems.push(format!(
                "`{span}` writes a `wait` text `log` refuses: {why}; write `<owner>/<repo>#<n> <head>`"
            ));
        }
    };
    for (index, span) in parts.iter().enumerate() {
        if index % 2 == 0 || index + 1 == parts.len() {
            continue;
        }
        if let Some(command) = span_command(span) {
            let mut commands = vec![command];
            if commands[0].0 == "bgjob" && commands[0].1 == "start" {
                let words = command_words(span);
                if let Some(at) = words.iter().position(|word| word == "--")
                    && let Some(job) = words_command(&words[at + 1..])
                {
                    commands.push(job);
                }
            }
            for (_, verb, arguments) in commands {
                if verb == "ci-wait" {
                    match flag_value(&arguments, "--pr") {
                        Some(pr) if super::table::project_of(&sample(pr)).is_some() => {}
                        Some(pr) => problems.push(format!(
                            "`{span}` gives `ci-wait --pr` `{pr}`, which it refuses as no PR: write `<owner>/<repo>#<n>`"
                        )),
                        None => problems.push(format!(
                            "`{span}` gives `ci-wait --pr` no PR it takes: write `<owner>/<repo>#<n>`"
                        )),
                    }
                }
                if verb == "log" && flag_value(&arguments, "--phase") == Some("wait") {
                    match flag_value(&arguments, "--text") {
                        Some(example) => wait_text(span, example, &mut problems),
                        None => problems.push(format!(
                            "`{span}` gives a `wait` log no text it takes: write `<owner>/<repo>#<n> <head>`"
                        )),
                    }
                }
            }
            continue;
        }
        let words = span_words(span);
        if words.len() == 3 && words[0] == "wait" && !words[1].starts_with("--") {
            wait_text(span, &format!("{} {}", words[1], words[2]), &mut problems);
        } else if index >= 2 && parts[index - 2] == "wait" && parts[index - 1].trim() == "(" {
            wait_text(span, span, &mut problems);
        }
    }
    problems
}

/// A brief's clauses, lower case: each paragraph made one line, then cut
/// after each `.`, `;` or `:` that a space follows.
fn clauses(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for paragraph in text.split("\n\n") {
        let flat = paragraph
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        let bytes = flat.as_bytes();
        let mut start = 0;
        for (at, byte) in bytes.iter().enumerate() {
            if matches!(byte, b'.' | b';' | b':') && bytes.get(at + 1) == Some(&b' ') {
                out.push(flat[start..at].to_owned());
                start = at + 1;
            }
        }
        out.push(flat[start..].to_owned());
    }
    out
}

/// The clauses about `TaskStop` or the background that the shipped session
/// and owner briefs may say, lower case, as [`clauses`] cuts them (#9208).
/// Every other clause that names `TaskStop`, or a wait or a run in the
/// background, fails [`lint_v2`]: no `no` or `not` in it excuses it, so
/// rewording one of these sentences means rewording it here too.
const ALLOWED_CLAUSES: [&str; 5] = [
    // session.md
    "never stop an agent with taskstop",
    "`--clone-path` keeps the job's registry row off the operator checkout, so the job does not deny `run_in_background` to the run's other agents",
    "while agents work, wait only with `watch --run $run` in the foreground (bash `timeout` 170000), never in the background and never by ending your turn",
    "then, once no background command runs, the end-of-session sweep",
    // owner.md
    "the harness refuses the session agent a taskstop of an owner, so you stop yourself",
];

/// Whether a clause is one of [`ALLOWED_CLAUSES`], a list item's `- ` and a
/// paragraph's last `.` aside.
fn allowed(clause: &str) -> bool {
    let clause = clause.trim();
    let clause = clause.strip_prefix("- ").unwrap_or(clause);
    let clause = clause.strip_suffix('.').unwrap_or(clause);
    ALLOWED_CLAUSES.contains(&clause)
}

/// Whether a clause says no: it holds `never`, `not`, `no` or `refuses`.
fn negated(clause: &str) -> bool {
    clause
        .split(|c: char| !c.is_ascii_alphabetic())
        .any(|word| matches!(word, "never" | "not" | "no" | "refuses"))
}

/// The role a file under `references/v2/` is linted as, from its name's
/// stem: a role's name. The loop driver's text moved into `SKILL.md`
/// (#9211), which is linted as a session's.
#[must_use]
pub fn v2_role(stem: &str) -> Option<Role> {
    Role::parse(stem)
}

/// Lint a protocol-2 brief shipped under `references/v2/` as `role`.
///
/// It is the section-21 lint ([`lint`]) and rule 23 of #9207. The owner's
/// brief carries the clone-call sentence, since the owner works in a clone
/// too; no session agent's or owner's brief tells its agent to stop an owner
/// or an agent by `TaskStop`; and the owner waits for its fixer on the
/// hand-back file (`await-file`), never on the Agent call, and runs `clone`
/// as a job among its long commands (#9438), as the fixer runs its
/// `git clone` (#9442). A fixer's failed clone is reported as
/// `clone failed: fixer-<n>.md: <why>`, and the loop driver's, the session
/// agent's and the owner's texts each name that report, so it reaches the
/// owner (#9442). No session agent's brief tells it to wait in the
/// background (#9208).
#[must_use]
pub fn lint_v2(role: Role, text: &str) -> Vec<String> {
    let mut problems = lint(role, text);
    problems.extend(check_pr_forms(text));
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if role == Role::Owner && !flat.contains(CLONE_CALL_SENTENCE) {
        problems.push("missing the clone-call sentence".to_owned());
    }
    if matches!(role, Role::Session | Role::Owner) {
        for clause in clauses(text) {
            if clause.contains("taskstop") && !allowed(&clause) {
                problems.push(format!("tells its agent to stop by TaskStop: `{clause}`"));
            }
        }
    }
    // #9208: a subagent's background commands end with its turn, so the
    // session agent waits only in the foreground.
    if role == Role::Session {
        for clause in clauses(&text.replace(NO_DECISION_SENTENCE, "")) {
            let words: Vec<&str> = clause.split(|c: char| !c.is_ascii_alphabetic()).collect();
            // Running a command in the background is waiting there too.
            let waits = words.iter().any(|word| {
                matches!(
                    *word,
                    "wait" | "waits" | "waited" | "waiting" | "run" | "runs" | "running"
                )
            });
            if waits && words.contains(&"background") && !allowed(&clause) {
                problems.push(format!(
                    "tells the session agent to wait in the background: `{clause}`"
                ));
            }
        }
    }
    // #9438, #9442: a clone of a large repository takes past the 170 s
    // foreground bound, so the owner's `clone` and the fixer's `git clone`
    // are among the long commands each runs as a job.
    let clone = match role {
        Role::Owner => Some(("owner", "`clone`")),
        Role::Fixer => Some(("fixer", "`git clone`")),
        _ => None,
    };
    if let Some((who, clone)) = clone {
        let long = flat
            .split_once(LONG_COMMANDS)
            .and_then(|(_, rest)| rest.split_once(')'))
            .map(|(list, _)| list);
        if !long.is_some_and(|list| list.contains(clone)) {
            problems.push(format!("the {who} runs {clone} with no job"));
        }
    }
    // #9442: a fixer whose clone failed ends with no hand-back file, and
    // its report reaches only the loop driver, so each text on the way to
    // the owner names it.
    let who = match role {
        Role::Session => Some("session agent"),
        Role::Owner => Some("owner"),
        Role::Fixer => Some("fixer"),
        _ => None,
    };
    if let Some(who) = who
        && !flat.contains(CLONE_FAILED)
    {
        problems.push(format!("the {who} has no route for `{CLONE_FAILED}<n>.md`"));
    }
    if role == Role::Owner {
        if !text.contains("await-file") {
            problems.push("the owner waits for its fixer with no `await-file`".to_owned());
        }
        for clause in clauses(text) {
            let waits = clause
                .split(|c: char| !c.is_ascii_alphabetic())
                .any(|word| matches!(word, "wait" | "waits" | "waited" | "waiting"));
            if clause.contains("agent call") && waits && !negated(&clause) {
                problems.push(format!("waits on the fixer's Agent call: `{clause}`"));
            }
        }
    }
    problems
}

// ---- protocol 2: the reviewers' and the fixer's briefs (#9192) ---------

/// The answer form `references/v2/review.md` carries verbatim.
pub const REVIEW_FORM: &str = "<<<IMPLEMENT-EPIC-ANSWER
heads: <the lines of heads, comma-separated>
## 1. blocking: <what is wrong, in one line>
<file>:<line>
<why it is wrong>
Fix: <the change that fixes it>
## 2. not blocking: <what is wrong, in one line>
<file>:<line>
<why it is wrong>
Fix: <the change that fixes it>
blocking: 1   not blocking: 1
IMPLEMENT-EPIC-ANSWER>>>";

/// The answer form `references/v2/discuss.md` carries verbatim.
pub const VOTE_FORM: &str = "<<<IMPLEMENT-EPIC-ANSWER
heads: <the lines of heads, comma-separated>
## 1. keep: <why the base fix is right>
severity: blocking
## 2. drop: <why the finding is wrong, or not worth a round>
severity: not blocking
## 3. amend 3b: <why that fix is better>
severity: blocking
## 4. amend new: <why no listed fix will do>
severity: not blocking
fix: <your fix>
keep: 1   drop: 1   amend: 2
IMPLEMENT-EPIC-ANSWER>>>";

/// The answer form `references/v2/check.md` carries verbatim, `{{round}}`
/// the round of the findings checked.
pub const CHECK_FORM: &str = "<<<IMPLEMENT-EPIC-ANSWER
heads: <the lines of heads, comma-separated>
settled: 1,3
later: 4
## 2. blocking: <what the fix still leaves short> (open after round {{round}})
<file>:<line>
<why the fix does not do what was settled>
Fix: <the change still needed>
## 7. not blocking: <what the fix broke> (new)
<file>:<line>
<why it is wrong>
Fix: <the change that fixes it>
blocking: 1   not blocking: 1
IMPLEMENT-EPIC-ANSWER>>>";

/// A panel role's answer form.
#[must_use]
pub const fn answer_form(role: Role) -> Option<&'static str> {
    match role {
        Role::Reviewer => Some(REVIEW_FORM),
        Role::Discuss => Some(VOTE_FORM),
        Role::Checker => Some(CHECK_FORM),
        _ => None,
    }
}

/// Lint a protocol-2 reviewer CLI's brief: it asks for no agent, and it
/// carries the answer markers and its role's answer form verbatim.
#[must_use]
pub fn lint_panel(role: Role, text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(form) = answer_form(role) else {
        return vec![format!("`{}` is no reviewer CLI's role", role.word())];
    };
    let lower = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    problems.extend(
        SPAWN_WORDS
            .iter()
            .filter(|word| lower.contains(**word))
            .map(|word| format!("a reviewer CLI's brief says `{word}`")),
    );
    for marker in [super::panel_answer::OPEN, super::panel_answer::CLOSE] {
        if !text.lines().any(|line| line == marker) {
            problems.push(format!("missing the answer marker line `{marker}`"));
        }
    }
    if !text.contains(form) {
        problems.push(format!("missing the {} answer form", role.word()));
    }
    problems
}

/// A reviewer CLI's brief's description: `<step> <role> <reviewer>`.
#[must_use]
pub fn panel_description(step: &str, role: Role, reviewer: &str) -> String {
    format!("{step} {} {reviewer}", role.word())
}

/// Protocol 2's `{{note_line}}` of a reviewer's or fixer's brief.
///
/// A new paragraph `**The step's note**: <note>` (`-` for none), then the
/// owner's context made one line as sentences after it, or nothing with no
/// note and no context.
#[must_use]
pub fn panel_note_line(note: &str, context: Option<&str>) -> String {
    let note = super::table::one_line(note);
    let context = context.map_or_else(String::new, super::table::one_line);
    let (note, context) = (note.trim(), context.trim());
    if note.is_empty() && context.is_empty() {
        return String::new();
    }
    let mut line = format!(
        "\n\n**The step's note**: {}",
        if note.is_empty() { "-" } else { note }
    );
    if !context.is_empty() {
        let stop = if line.ends_with(['.', '!', '?']) {
            " "
        } else {
            ". "
        };
        line.push_str(stop);
        line.push_str(context);
    }
    line
}

/// One PR of `{{pr_lines}}`: its branch, its target branch and its head,
/// `-` for a merged one.
#[must_use]
pub fn pr_line(pr: &str, branch: &str, target: &str, head: Option<&str>) -> String {
    let (branch, target) = (
        super::table::one_line(branch),
        super::table::one_line(target),
    );
    let at = head.map_or_else(|| "-, merged".to_owned(), str::to_owned);
    format!("- {pr}: branch `{branch}` into `{target}` at {at}")
}

/// What a review's or a check's brief says of a proved path limit.
pub const REFORMAT_PANEL: &str = "**Reformat**: a recheck showed that the PR is its issue's formatters' output but for the paths below. Where `diff-<i>.stat` is staged, `diff-<i>.patch` holds those paths alone, and the rest, proved to be the formatters' at this head, only as counts in it: judge those paths, and no one reads the rest. A fix patch is always whole: judge all of it. With no such file the diffs are whole: judge the whole change.";

/// What the fixer's brief says of a proved path limit.
pub const REFORMAT_FIX: &str = "**Reformat**: a recheck showed that the PR is its issue's formatters' output but for the paths below. Beyond the formatters, read and change only those paths: a change elsewhere ends the limit, and the panel then reads the whole PR. A conflict in any other path takes the default branch's side (`git checkout --theirs -- <path>`); then run the formatters the issue's `reformat` block names, as they are, and commit their output unread, apart from your own change. Never run `git diff` or `git show` on the rest, and never read it.";

/// `{{reformat_line}}`: a new paragraph of the paths rule and its `paths`.
///
/// They are what the step's rechecks found beyond the formatters. Nothing when the note
/// says another fallback or there are none: the step's own instructions are
/// then an ordinary issue's.
#[must_use]
pub fn reformat_line(role: Role, note: &str, paths: &[String]) -> String {
    let text = match role {
        Role::Reviewer | Role::Checker => REFORMAT_PANEL,
        Role::Fixer => REFORMAT_FIX,
        _ => return String::new(),
    };
    if paths.is_empty() || !may_limit(note) {
        return String::new();
    }
    format!("\n\n{text} The paths: `{}`.", paths.join("`, `"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn templates_fill_completely() {
        let filled = fill(
            "step {{step}} of {{ epic }}.",
            &values(&[("step", "7b"), ("epic", "o/r#1")]),
            &[],
        );
        assert_eq!(filled.as_deref(), Ok("step 7b of o/r#1."));
        assert!(fill("{{step}}", &values(&[]), &[]).is_err());
        assert!(fill("{{step", &values(&[("step", "x")]), &[]).is_err());
        assert!(fill("x", &values(&[("step", "x")]), &[]).is_err());
    }

    #[test]
    fn rewrite_words_are_refused_in_checked_values() {
        for text in [
            "please Rebase onto main",
            "it was rebased",
            "REBASING is fine",
            "force-push it",
            "Force push it",
            "git push -f",
            "git push --force-with-lease",
        ] {
            assert!(refuse_rewrite(text).is_err(), "{text}");
            let filled = fill("{{context}}", &values(&[("context", text)]), &["context"]);
            assert!(filled.is_err(), "{text}");
        }
        assert_eq!(
            refuse_rewrite("status need_rebase; method rebase_merge"),
            Ok(())
        );
        assert_eq!(
            fill("{{x}}", &values(&[("x", "rebase")]), &[]).as_deref(),
            Ok("rebase")
        );
    }

    // #9302: a findings file lists every file its review read, so a file
    // path that holds a rewrite word must not refuse the fixer's brief.
    #[test]
    fn paths_and_review_lines_are_not_rewrite_requests() {
        let findings = "heads: abcdef1,1234567\n\
            read: crates/larch-cli/src/push_rebase.rs REBASE.md\n\n\
            ## 1. blocking: a gap\n\
            `skills/implement/references/rebase-checkpoint-routing.md:12` (see crates/a/push_rebase.rs).\n";
        assert_eq!(refuse_rewrite_in("findings", findings), Ok(()));
        let filled = fill(
            "{{findings}}",
            &values(&[("findings", findings)]),
            &["findings"],
        );
        assert!(filled.is_ok(), "{filled:?}");
        // The `read:` line is exempt only in a findings file's preamble, and
        // a bare file name is no path.
        assert!(refuse_rewrite_in("context", "read: REBASE.md").is_err());
        assert!(refuse_rewrite_in("findings", "## 1. blocking: a\nread: REBASE.md\n").is_err());
        // #9363: a `## Summary` line is text, so the preamble runs to the
        // first numbered heading.
        assert_eq!(
            refuse_rewrite_in(
                "findings",
                "## Summary\nheads: abcdef1\nread: REBASE.md\n## 1. blocking: a\n"
            ),
            Ok(())
        );
        let error = refuse_rewrite_in(
            "findings",
            "heads: abcdef1\nread: a.rs\nPlease rebase it.\n",
        );
        assert_eq!(
            error,
            Err("findings: the text asks for a history rewrite (`rebas`)".to_owned())
        );
        for text in [
            "do a rebase/force-push",
            "rebase onto origin/main",
            "git push --force-with-lease=origin/v1.2",
            "git push -f origin/v1.2",
            "see https://example.com/rebase",
            "Please [rebase](docs/workflow.md) the branch.",
            "Fix: rebase(origin/v1.2) first.",
            "Then rebase,origin/v1.2 and push.",
        ] {
            assert!(refuse_rewrite(text).is_err(), "{text}");
        }
    }

    // #9370: findings that name the forge's rebase, in a review of the code
    // that calls it, ask for no rewrite and must reach the fixer.
    #[test]
    fn named_rebases_are_not_rewrite_requests() {
        let findings = "heads: abcdef1\nread: crates/a.rs\n\n\
            ## 2. blocking: semi-linear merges skip the typed rebase\n\
            on GitLab, `need_rebase` in a semi-linear project never gets the typed rebase\n\n\
            ## 9. blocking: order untested\n\
            The test never asserts that a `rebase` call came before the merge-in.\n\
            Fix: assert that `rebase <pr> <head>` appears in `calls()` before the merge-in.\n";
        assert_eq!(refuse_rewrite_in("findings", findings), Ok(()));
        let filled = fill(
            "{{findings}}",
            &values(&[("findings", findings)]),
            &["findings"],
        );
        assert!(filled.is_ok(), "{filled:?}");
        for text in [
            "on GitLab, `need_rebase` in a semi-linear project never gets the typed rebase",
            "never asserts that a `rebase` call came before the merge-in",
            "assert that `rebase <pr> <head>` appears in `calls()` before the merge-in",
            "The PR's test never asserts that a `rebase` call came before the merge-in.",
            "on main, the typed rebase is skipped",
            "Fix: assert that `rebase <pr> <head>` appears in `calls()` before the merge-in.",
            "**Fix:** check that `Rebase <pr> <head>` runs first.",
            "Fix: a test.\n\non main, the typed rebase is skipped",
        ] {
            assert_eq!(refuse_rewrite(text), Ok(()), "{text}");
        }
        for text in [
            "rebase onto origin/main",
            "Please rebase it.",
            "do a rebase/force-push",
            "do a rebase",
            "Please do the typed rebase.",
            "the branch needs a rebase",
            "a rebase is needed",
            "the rebase onto main",
            "never gets the typed rebase. Rebase it.",
            "Fix: `git rebase origin/main`",
            "Fix: `git pull --rebase` first.",
            "Fix: `gh pr update-branch --rebase`",
            "Fix: `rebase onto main`",
            "run `rebase <pr> <head>`",
            "the typed rebase, then `--force`",
            "the --rebase flag",
            "an unclosed `rebase onto main",
            "Fix: `rebase origin/main`",
            "Fix: `rebase` the branch on main.",
            "Fix: a rebase of the branch onto main.",
            "Fix: give the branch a rebase before landing.",
            "the helper was `rebased`",
            "`rebasing` it first",
            "Fix: `rebase` it.",
            "Fix: `Rebase` it, then merge.",
            "Fix: `rebase` first.",
            "Fix: resolve the conflict with a rebase.",
            "Fix: give it a rebase before landing.",
            "Fix: `rebase`",
            "Fix:`rebase` call",
            "Fix: `rebase <pr> <head>`",
            "Fix: call `rebase <pr> <head>` first.",
            "Fix: make sure that `rebase <pr> <head>` runs on main.",
            "Fix: a `rebase` call before the merge-in.",
            "Fix: the typed rebase, then merge.",
            "**Fix**: the typed rebase.",
            "- fix: The typed rebase.",
            "Fix: resolve the conflict\nwith the typed rebase.",
            "`rebase` it.",
            "`rebase`.",
            "Resolve the conflict with a rebase.",
            "Give it a rebase before landing.",
            "A rebase replays commits as new ones.",
            "the rebase call",
            "Call `rebase <pr> <head>` first.",
            "the typed rebase onto the target",
        ] {
            assert!(refuse_rewrite(text).is_err(), "{text}");
            let wrapped = format!("## 1. blocking: a\n{text}\n");
            assert!(refuse_rewrite_in("findings", &wrapped).is_err(), "{text}");
        }
    }

    // #9377: a Fix line may have words before its `:` or use a dash, and a
    // request may run over a line break or into the next sentence.
    #[test]
    fn fix_lines_and_split_requests_are_refused() {
        for text in [
            "Fix it: the usual rebase.",
            "Fix -- the usual rebase.",
            "Please give the PR\nthe usual rebase.",
            "the typed rebase. Do it.",
            "Fix - the usual rebase.",
            "Fix\u{2014}the usual rebase.",
            "1. Fix the order: the usual rebase.",
            "the typed rebase\nwould help. Please.",
            "it never gets the typed rebase\nso do it",
        ] {
            assert!(refuse_rewrite(text).is_err(), "{text}");
            let wrapped = format!("## 1. blocking: a\n{text}\n");
            assert!(refuse_rewrite_in("findings", &wrapped).is_err(), "{text}");
        }
        for text in [
            "on GitLab, it never gets\nthe typed rebase",
            "the typed rebase is skipped.\nThe test misses it.",
            "the typed rebase.\n\nDo it.",
            "Fixtures: the typed rebase is skipped",
        ] {
            assert_eq!(refuse_rewrite(text), Ok(()), "{text}");
        }
    }

    // #9379: a colon inside a word ends no Fix phrase, and a line that opens
    // with the Fix phrase starts a sentence, so a why line with no final
    // period does not run into it.
    #[test]
    fn path_lines_and_why_lines_are_not_fix_requests() {
        for text in [
            "Fix the parse in brief.rs:12 so the typed rebase is skipped.",
            "Fix the parse in `brief.rs:12` so the typed rebase is skipped.",
            "Fix the parse so the typed rebase is skipped (a\u{2014}b).",
            "The test does not run the merge-in\n\
             Fix: assert that `rebase <pr> <head>` appears in `calls()` before the merge-in.",
            "The test does not run the merge-in\n\
             Fix the order: assert that `rebase <pr> <head>` appears first.",
        ] {
            assert_eq!(refuse_rewrite(text), Ok(()), "{text}");
            let wrapped = format!("## 1. blocking: a\n{text}\n");
            assert_eq!(refuse_rewrite_in("findings", &wrapped), Ok(()), "{text}");
        }
        for text in [
            "Fix:the usual rebase.",
            "Fix:now the usual rebase.",
            "Fix\u{2014}now the usual rebase.",
            "Fix the order:\nthe usual rebase.",
            "Fix the parse in brief.rs:12 -- the usual rebase.",
            "Fix the order\u{2014} the usual rebase.",
            "Fix the order \u{2014} the usual rebase.",
            "Please run\nFix: the typed rebase.",
            "the typed rebase\nFix: do it.",
            "Please give the PR\nthe usual rebase.",
            "Please run that\n`rebase <pr> <head>`. Fix: see 2.",
        ] {
            assert!(refuse_rewrite(text).is_err(), "{text}");
            let wrapped = format!("## 1. blocking: a\n{text}\n");
            assert!(refuse_rewrite_in("findings", &wrapped).is_err(), "{text}");
        }
    }

    #[test]
    fn owners_logged_descriptions_and_prompt_lines() {
        let log = "- t start: x\n- t own 1: new\n";
        assert_eq!(owners_logged(log), 1);
        assert_eq!(description("7b", Role::Owner, 2), "7b own 2");
        assert_eq!(description("7b", Role::Fixer, 1), "7b fix");
        assert!(prompt_line("/x/brief.md").contains("/x/brief.md"));
    }

    #[test]
    fn protocol_two_reasons_take_a_word_then_free_words() {
        assert_eq!(
            owner_reason_v2(Some("more context 251000"), true),
            Ok(Some("more context 251000".to_owned()))
        );
        assert_eq!(
            owner_reason_v2(Some("stale"), false),
            Ok(Some("stale".to_owned()))
        );
        assert_eq!(owner_reason_v2(None, false), Ok(None));
        assert_eq!(
            owner_reason_v2(None, true),
            Err("this step has a predecessor: pass --why <reason>".to_owned())
        );
        assert_eq!(
            owner_reason_v2(Some("other: x"), true),
            Err("write the word alone: --why other x".to_owned())
        );
        assert_eq!(
            owner_reason_v2(Some("more:"), true),
            Err("write the word alone: --why more".to_owned())
        );
        for bad in ["bored", "", "More", "morex"] {
            assert!(
                owner_reason_v2(Some(bad), true)
                    .is_err_and(|why| why.starts_with("unknown owner reason")),
                "{bad}"
            );
        }
    }

    #[test]
    fn owners_are_counted_from_the_log_and_the_briefs() {
        assert_eq!(owner_brief_number("brief-own.md"), Some(1));
        assert_eq!(owner_brief_number("brief-own-3.md"), Some(3));
        for other in [
            "brief-own-.md",
            "brief-own-x.md",
            "brief-implement.md",
            "brief-own-2.md.tmp",
        ] {
            assert_eq!(owner_brief_number(other), None, "{other}");
        }
        let log = "- t own 1: new\n- t note: own 4: more context 251000\n";
        assert_eq!(owners_seen(log, &[]), 4);
        assert_eq!(owners_seen("", &[1, 2]), 2);
        assert_eq!(owners_seen("- t note: own x: more\n", &[]), 0);
        // #9175: the newest reading since the newest owner's line.
        assert_eq!(reading_since_owner(""), None);
        let fixer =
            "- t note: context go-on 1 1: s4 own\n- t note: context fixer 150000 1: s4 own\n";
        assert_eq!(
            reading_since_owner(fixer),
            Some(super::super::timeline::Tier::Fixer)
        );
        assert_eq!(
            reading_since_owner(&format!("{fixer}- t note: own 2: more\n")),
            None
        );
        assert_eq!(
            reading_since_owner(&format!("{fixer}- t own 2: more\n")),
            None,
            "version 58's own line"
        );
        assert_eq!(
            reading_since_owner(&format!(
                "{fixer}- t note: own 2: more\n- t note: context go-on 9 1: s4 own 2\n"
            )),
            Some(super::super::timeline::Tier::GoOn)
        );
        assert!(!logged_work(""));
        assert!(!logged_work(
            "- t ask: q1 holds s4: why?\n- t answer: q1 holds s4: yes\n"
        ));
        assert!(logged_work(
            "- t ask: q1 holds s4: why?\n- t start: s4 own\n"
        ));
    }

    fn next(text: &str) -> Option<String> {
        NextPhase::parse(text).map(|next| next.render_file())
    }

    #[test]
    fn every_next_phase_form_parses_with_each_advice_form() {
        assert_eq!(next("first review").as_deref(), Some("first review\n"));
        assert_eq!(
            next("first review (CI was green)").as_deref(),
            Some("first review\nCI was green\n")
        );
        assert_eq!(
            next("first review: CI was green").as_deref(),
            Some("first review\nCI was green\n")
        );
        for work in ["triage", "fix", "check"] {
            assert_eq!(
                next(&format!("round 2 {work}")),
                Some(format!("round 2 {work}\n"))
            );
            assert_eq!(
                next(&format!("round 2 {work} (start at finding 2)")),
                Some(format!("round 2 {work}\nstart at finding 2\n"))
            );
            assert_eq!(
                next(&format!("round 2 {work}: start at finding 2")),
                Some(format!("round 2 {work}\nstart at finding 2\n"))
            );
        }
        // The first separator ends the phase.
        assert_eq!(
            next("round 1 fix: see (b)").as_deref(),
            Some("round 1 fix\nsee (b)\n")
        );
        assert_eq!(
            next("round 1 fix (a: b)").as_deref(),
            Some("round 1 fix\na: b\n")
        );
        assert_eq!(next("round 03 fix").as_deref(), Some("round 3 fix\n"));
        assert_eq!(
            NextPhase::parse("implement the parser (and its tests): then docs"),
            Some(NextPhase {
                phase: Phase::Implement("the parser (and its tests): then docs".to_owned()),
                advice: None
            })
        );
        for refused in [
            "round 0 fix",
            "round 00 fix",
            "round x check",
            "round -1 fix",
            "round 1 review",
            "review",
            "first review (unclosed",
            "first review (a) b",
            "first review ( )",
            "first review: ",
            "first review:x",
            "implement",
            "implement   ",
            "",
            "-",
        ] {
            assert_eq!(NextPhase::parse(refused), None, "{refused}");
        }
    }

    #[test]
    fn the_next_phase_file_round_trips() {
        for text in [
            "round 3 fix (start at finding 2)",
            "implement the docs",
            "first review",
        ] {
            let parsed = NextPhase::parse(text).expect("phase");
            assert_eq!(NextPhase::parse_file(&parsed.render_file()), Ok(parsed));
        }
        assert!(NextPhase::parse_file("round 3 fix (x)\n").is_err());
        assert!(NextPhase::parse_file("round 3 fix\nx\ny\n").is_err());
        assert!(NextPhase::parse_file("").is_err());
    }

    #[test]
    fn each_phase_has_its_start_line() {
        let prs = ["o/r#5".to_owned()];
        let heads = ["a".repeat(40)];
        let line = |text: &str, prs: &[String]| {
            NextPhase::parse(text)
                .expect("phase")
                .start_line("/d", prs, &heads)
        };
        assert_eq!(
            line("implement the docs", &prs),
            "Your predecessor handed back more while implementing, with this left: the docs. Go on from its work: in its clone, or a new one, at the branches of PR o/r#5 (clone --prs), its description's What is left and git log read first; implement what is left."
        );
        assert!(
            line("implement the docs", &[])
                .ends_with("Go on from its work: look on the forge for an open PR of the issue and its branch, and go on at that branch, its What is left and git log read first; with none, as for a new step.")
        );
        assert_eq!(
            line("first review: CI is slow", &prs),
            format!(
                "Your predecessor handed back more with the implementation done, before the first review: PR o/r#5 at {} is ready. Wait for its CI where your log has no green CI line for that head, set its risk where your log has no risk line, then the first review. Its advice: CI is slow",
                heads[0]
            )
        );
        let triage = line("round 2 triage", &prs);
        assert!(
            triage.starts_with("The step is in review, at round 2, its triage next, from its first missing file: a missing reviewer's findings first (only the missing reviewers' calls): your predecessor handed back more there."),
            "{triage}"
        );
        assert!(triage.ends_with(&format!("Its files are in /d, PR o/r#5 at {}.", heads[0])));
        let fix = line("round 2 fix (start at finding 2)", &prs);
        assert!(
            fix.starts_with("The step is in review, at round 2, its fix next, on /d/findings-2.md: a fix pushed with no answers file is answered from the branch's commits;"),
            "{fix}"
        );
        assert!(fix.contains("after agreement, a red CI's or a conflict's round gets its one check: your predecessor handed back more there."));
        assert!(fix.ends_with(" Its advice: start at finding 2"));
        let check = line("round 2 check", &prs);
        assert!(
            check.starts_with("The step is in review, at round 2, its check next, of the fixes answered in /d/answers-2.md: its CI at that head where your log has no green CI line for it, then the check: your predecessor"),
            "{check}"
        );
    }

    /// The shipped skill and briefs, with the role each is linted as.
    const SHIPPED: [(Role, &str, &str); 5] = [
        (
            Role::Session,
            "SKILL.md",
            include_str!("../../../../skills/implement-epic/SKILL.md"),
        ),
        (
            Role::Session,
            "v2/session.md",
            include_str!("../../../../skills/implement-epic/references/v2/session.md"),
        ),
        (
            Role::Owner,
            "v2/owner.md",
            include_str!("../../../../skills/implement-epic/references/v2/owner.md"),
        ),
        (
            Role::Fixer,
            "v2/fix.md",
            include_str!("../../../../skills/implement-epic/references/v2/fix.md"),
        ),
        (
            Role::Skill,
            "v2/skill-step.md",
            include_str!("../../../../skills/implement-epic/references/v2/skill-step.md"),
        ),
    ];

    #[test]
    fn the_shipped_skill_and_briefs_pass_the_section_21_lint() {
        for (role, name, text) in SHIPPED {
            // #9207: a protocol-2 brief takes the lint over `references/v2/`,
            // and so does `SKILL.md`, protocol 2's loop driver since #9211.
            let lint_of = lint_v2;
            assert_eq!(lint_of(role, text), Vec::<String>::new(), "{name}");
            if role.is_worker() {
                let spawning = format!("{text}\nWhen stuck, spawn an agent to help.");
                assert_eq!(
                    lint_of(role, &spawning).len(),
                    1,
                    "{name} must fail when it spawns"
                );
            }
            let stripped = text.replace(NO_DECISION_SENTENCE, "");
            assert!(
                lint_of(role, &stripped).len() == 1,
                "{name} must fail without the sentence"
            );
            // #9329: protocol 2's owner works in a clone, as a worker does.
            if role.is_worker() || name == "v2/owner.md" {
                let stripped = text.replace(CLONE_CALL_SENTENCE, "");
                assert_ne!(stripped, text, "{name}");
                assert_eq!(
                    lint_of(role, &stripped),
                    vec!["missing the clone-call sentence".to_owned()],
                    "{name} must fail without the clone-call sentence"
                );
            }
        }
    }

    /// #9212 acceptance 4: the brief each protocol-2 role fills. Every file
    /// under `skills/implement-epic/references/` is one of them, each of
    /// them is there, none is one of version 58's removed briefs, and every
    /// brief path the skill and the protocol-2 briefs name is in the list.
    #[test]
    fn every_file_under_references_is_a_brief_a_protocol_two_role_fills() {
        const FILLS: [(&str, &str); 7] = [
            ("session", "v2/session.md"),
            ("owner", "v2/owner.md"),
            ("review", "v2/review.md"),
            ("discuss", "v2/discuss.md"),
            ("check", "v2/check.md"),
            ("fix", "v2/fix.md"),
            ("skill", "v2/skill-step.md"),
        ];
        const REMOVED: [&str; 8] = [
            "session.md",
            "owner.md",
            "implementer.md",
            "reviewer.md",
            "fixer.md",
            "checker.md",
            "skill-step.md",
            "v1/driver.md",
        ];
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../skills/implement-epic/references");
        let mut found = Vec::new();
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).expect("references") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    let name = path.strip_prefix(&root).expect("under references");
                    found.push(name.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        found.sort();
        let mut filled: Vec<String> = FILLS.iter().map(|(_, file)| (*file).to_owned()).collect();
        filled.sort();
        assert_eq!(
            found, filled,
            "a file under references/ no protocol-2 role fills"
        );
        for (role, file) in FILLS {
            assert!(!REMOVED.contains(&file), "{role} fills removed {file}");
        }
        for (_, name, text) in SHIPPED {
            for (at, _) in text.match_indices("implement-epic/references/") {
                let rest = &text[at + "implement-epic/references/".len()..];
                let end = rest.find(".md").expect("a brief path ends in .md") + 3;
                let file = &rest[..end];
                assert!(filled.iter().any(|f| f == file), "{name} names {file}");
            }
        }
    }

    /// #9175: every protocol-2 brief shipped under `references/v2/` is linted
    /// by the role its name gives (`fix.md` a fixer, a level-4 worker), so a
    /// worker's brief there that asks for an agent fails.
    #[test]
    fn every_shipped_protocol_two_brief_passes_its_roles_lint() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../skills/implement-epic/references/v2");
        for entry in std::fs::read_dir(&dir).expect("v2 briefs") {
            let path = entry.expect("entry").path();
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            let Some(stem) = name.strip_suffix(".md") else {
                continue;
            };
            let role = v2_role(stem).unwrap_or_else(|| panic!("v2/{name} names no role"));
            let text = std::fs::read_to_string(&path).expect("brief");
            if role.is_panel() {
                // #9192: a reviewer CLI's brief, linted for its answer form.
                assert_eq!(lint_panel(role, &text), Vec::<String>::new(), "v2/{name}");
                let spawning = format!("{text}\nWhen stuck, spawn an agent to help.");
                assert_eq!(lint_panel(role, &spawning).len(), 1, "v2/{name}");
                continue;
            }
            assert_eq!(lint_v2(role, &text), Vec::<String>::new(), "v2/{name}");
            if role.is_worker() {
                let spawning = format!("{text}\nWhen stuck, spawn an agent to help.");
                assert_eq!(
                    lint(role, &spawning).len(),
                    1,
                    "v2/{name} must fail when it spawns"
                );
            }
        }
        assert_eq!(lint(Role::Fixer, "Then start an agent.").len(), 6);
    }

    const OWNER: &str = include_str!("../../../../skills/implement-epic/references/v2/owner.md");
    const SESSION: &str =
        include_str!("../../../../skills/implement-epic/references/v2/session.md");
    const FIXER: &str = include_str!("../../../../skills/implement-epic/references/v2/fix.md");
    const DRIVER: &str = include_str!("../../../../skills/implement-epic/SKILL.md");

    /// #9209 acceptance 6, #9211 acceptance 6: the loop driver's text, in
    /// `SKILL.md` since the switch, passes the lint over `references/v2/` as
    /// a session's, and a copy fails that stops a session agent by
    /// `TaskStop`, or lacks the no-decision or the timeout sentence.
    #[test]
    fn the_driver_text_passes_the_v2_lint_and_a_bad_copy_fails() {
        assert_eq!(v2_role("driver"), None);
        assert_eq!(v2_role("owner"), Some(Role::Owner));
        assert_eq!(v2_role("bogus"), None);
        assert_eq!(lint_v2(Role::Session, DRIVER), Vec::<String>::new());
        assert!(!DRIVER.to_ascii_lowercase().contains("taskstop"));
        let stopping =
            format!("{DRIVER}\nWhen a session runs long, stop its session agent with TaskStop.\n");
        let problems = lint_v2(Role::Session, &stopping);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("TaskStop"), "{problems:?}");
        assert_eq!(
            lint_v2(Role::Session, &DRIVER.replace(NO_DECISION_SENTENCE, "")),
            vec!["missing the no-decision-message sentence".to_owned()]
        );
        assert_eq!(
            lint_v2(Role::Session, &DRIVER.replace(TIMEOUT_SENTENCE, "")),
            vec!["missing the Bash timeout sentence".to_owned()]
        );
    }

    /// #9207 acceptance 3: the lint over `references/v2/` fails a `TaskStop`
    /// of an owner, a fixer's brief that starts an agent, a wait on the
    /// fixer's Agent call and a missing heredoc sentence, and passes the
    /// shipped briefs.
    #[test]
    fn the_v2_lint_fails_each_bad_copy() {
        assert_eq!(lint_v2(Role::Owner, OWNER), Vec::<String>::new());
        assert_eq!(lint_v2(Role::Session, SESSION), Vec::<String>::new());
        assert_eq!(lint_v2(Role::Fixer, FIXER), Vec::<String>::new());
        for (role, text) in [(Role::Owner, OWNER), (Role::Session, SESSION)] {
            let stopping = format!("{text}\nWhen it is late, stop the owner (TaskStop).\n");
            let problems = lint_v2(role, &stopping);
            assert_eq!(problems.len(), 1, "{role:?}: {problems:?}");
            assert!(problems[0].contains("TaskStop"), "{problems:?}");
        }
        let spawning = format!("{FIXER}\nWhen stuck, start an agent to help.\n");
        assert_eq!(
            lint_v2(Role::Fixer, &spawning),
            vec!["a level-4 brief says `start an agent`".to_owned()]
        );
        let waiting = format!("{OWNER}\nThen wait for the fixer's Agent call to return.\n");
        let problems = lint_v2(Role::Owner, &waiting);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("Agent call"), "{problems:?}");
        assert_eq!(
            lint_v2(Role::Owner, &OWNER.replace("await-file", "a wait")),
            vec!["the owner waits for its fixer with no `await-file`".to_owned()]
        );
        // #9438: `clone` left out of the long commands, or the list gone.
        let foreground = OWNER.replacen("(`clone`, ", "(", 1);
        assert_ne!(foreground, OWNER);
        assert_eq!(
            lint_v2(Role::Owner, &foreground),
            vec!["the owner runs `clone` with no job".to_owned()]
        );
        assert_eq!(
            lint_v2(Role::Owner, &OWNER.replace(LONG_COMMANDS, "Each command (")),
            vec!["the owner runs `clone` with no job".to_owned()]
        );
        // #9442: the fixer's `git clone` left out of its long commands, or
        // the list gone.
        let foreground = FIXER.replacen("(your `git clone` of", "(your clone of", 1);
        assert_ne!(foreground, FIXER);
        assert_eq!(
            lint_v2(Role::Fixer, &foreground),
            vec!["the fixer runs `git clone` with no job".to_owned()]
        );
        assert_eq!(
            lint_v2(Role::Fixer, &FIXER.replace(LONG_COMMANDS, "Each command (")),
            vec!["the fixer runs `git clone` with no job".to_owned()]
        );
        // #9442: a text on the way from the fixer to its owner that drops
        // the fixer's `clone failed:` report.
        for (role, who, text) in [
            (Role::Session, "session agent", DRIVER),
            (Role::Session, "session agent", SESSION),
            (Role::Owner, "owner", OWNER),
            (Role::Fixer, "fixer", FIXER),
        ] {
            let dropped = text.replace(CLONE_FAILED, "clone failed: ");
            assert_ne!(dropped, text, "{role:?}");
            assert_eq!(
                lint_v2(role, &dropped),
                vec![format!("the {who} has no route for `{CLONE_FAILED}<n>.md`")],
                "{role:?}"
            );
        }
        for (role, text) in [(Role::Owner, OWNER), (Role::Fixer, FIXER)] {
            assert_eq!(
                lint_v2(role, &text.replace(HEREDOC_SENTENCE, "")),
                vec!["missing the heredoc sentence".to_owned()],
                "{role:?}"
            );
        }
    }

    /// #9207 acceptance 2: the verb check, on a small list of known verbs.
    #[test]
    fn the_verb_check_names_unknown_and_state_verbs() {
        let known = ["ci-wait", "log", "set", "step"];
        let text = "In /implement-epic session 2, run `\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" implement-epic log --run r`, \
            then `ci-wait --run r`, `git merge --abort`, `bgjob wait --step j` and `more`.";
        assert_eq!(verbs_named(text), vec!["log", "ci-wait"]);
        assert_eq!(check_verbs(Role::Owner, text, &known), Vec::<String>::new());
        assert_eq!(
            check_verbs(Role::Owner, "`implement-epic no-such-verb`", &known),
            vec!["names `implement-epic no-such-verb`, which `larch implement-epic --help` doesn't list".to_owned()]
        );
        for verb in ["set", "step"] {
            let text = format!("Then `{verb} --run r`.");
            assert_eq!(
                check_verbs(Role::Owner, &text, &known),
                vec![format!(
                    "an owner's brief names `{verb}`, which writes the state tables"
                )]
            );
            assert_eq!(
                check_verbs(Role::Session, &text, &known),
                Vec::<String>::new()
            );
        }
        // #9437: a bare `wait` span names no program; a named one passes.
        let known = ["wait"];
        let bare = "then `wait --run r --step s --job j`";
        for role in [Role::Owner, Role::Session] {
            assert_eq!(
                check_verbs(role, bare, &known),
                vec![
                    "`wait --run r --step s --job j` names no program: write `implement-epic wait`"
                        .to_owned()
                ]
            );
        }
        assert_eq!(
            check_verbs(Role::Session, "then `wait --step j --tmpdir d`", &known),
            vec![
                "`wait --step j --tmpdir d` names no program: write `implement-epic wait` or `bgjob wait`"
                    .to_owned()
            ]
        );
        let named = "then `\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" implement-epic wait --run r --step s --job j`, \
            `bgjob wait --step j --tmpdir d`, and log `wait <PR> <head>`";
        assert_eq!(
            check_verbs(Role::Owner, named, &known),
            Vec::<String>::new()
        );
    }

    /// A stand-in for clap in [`check_arguments`]'s tests: each verb's
    /// required flags, and `step`'s two positionals.
    fn parse_like(verb: &str, words: &[String]) -> Result<(), String> {
        let flags: &[&str] = match verb {
            "land-record" => &["--run", "--step", "--file"],
            "post-merge" => &["--run", "--project", "--commit"],
            "land" | "step" => &["--run"],
            _ => &[],
        };
        for flag in flags {
            if !words
                .iter()
                .any(|word| word.split('=').next() == Some(*flag))
            {
                return Err(format!("without its required `{flag}`"));
            }
        }
        let positionals = words
            .iter()
            .enumerate()
            .filter(|(at, word)| {
                !word.starts_with("--") && (*at == 0 || !words[at - 1].starts_with("--"))
            })
            .count();
        if verb == "step" && positionals < 2 {
            return Err("without its required `<STEP>`".to_owned());
        }
        Ok(())
    }

    /// #9208: the argument check fails a span that runs a verb its parser
    /// refuses, in either form, a `bgjob` command without a flag it needs,
    /// and `larch.sh` by its bare name; it passes a `next` line or a bare
    /// verb, which run nothing, and keeps a placeholder or a quoted string
    /// one word.
    #[test]
    fn the_argument_check_names_a_missing_required_argument() {
        let check = |text: &str| check_arguments(text, parse_like);
        let good = "Run `land-record --run $RUN --step <step> --file <step dir>/out`, then \
            `post-merge --run=r --project <p> --commit <c>` for each `landed <p> <c>`; \
            `land <step>` is a `next` line, `land-record` a verb named, \
            `step --run $RUN review \"<a step>\"` a move, and \
            `\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" implement-epic land --run r --step s` a run, \
            as are `LARCH_CLAUDE_PID=\"$PPID\" \"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" bgjob start \
            --step <job> --tmpdir <step dir> --budget-s 7500 -- \"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" \
            implement-epic land --run r` and `bgjob wait --step <job> --tmpdir=<step dir>`.";
        assert_eq!(check(good), Vec::<String>::new());
        // A single-quoted note, a `'` in it written `'\''`, is one word.
        assert_eq!(
            span_words("set --run r s4 'note=a; b'\\''s \"c\"'"),
            ["set", "--run", "r", "s4", "note=a; b's \"c\""]
        );
        assert_eq!(
            check("Then `land-record --run $RUN --file <f>`."),
            vec![
                "`land-record --run $RUN --file <f>` runs `land-record` without its required `--step`"
                    .to_owned()
            ]
        );
        assert_eq!(
            check("`post-merge --run r` and `implement-epic land --step s`"),
            vec![
                "`post-merge --run r` runs `post-merge` without its required `--project`"
                    .to_owned(),
                "`implement-epic land --step s` runs `land` without its required `--run`"
                    .to_owned(),
            ]
        );
        assert_eq!(
            check("`step --run $RUN <step>`"),
            vec!["`step --run $RUN <step>` runs `step` without its required `<STEP>`".to_owned()]
        );
        assert_eq!(
            check("`larch.sh bgjob wait --max-wait-s 150` and `git merge --abort`"),
            vec![
                "`larch.sh bgjob wait --max-wait-s 150` runs `larch.sh` by a name no agent's `PATH` holds: write `\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\"`".to_owned(),
                "`larch.sh bgjob wait --max-wait-s 150` runs `bgjob wait` without its required `--step`"
                    .to_owned(),
                "`larch.sh bgjob wait --max-wait-s 150` runs `bgjob wait` without its required `--tmpdir`"
                    .to_owned(),
            ]
        );
        assert_eq!(
            check("`bgjob start --step j --tmpdir d -- make --budget-s 1`"),
            vec![
                "`bgjob start --step j --tmpdir d -- make --budget-s 1` runs `bgjob start` without its required `--budget-s`"
                    .to_owned()
            ]
        );
    }

    /// #9436: the owner brief's examples of `ci-wait --pr` and of a `wait`
    /// log text write the PR with its project, and a copy that writes `<PR>`
    /// or a bare number in any of them fails the v2 lint, as `ci-wait` and
    /// `log` refuse it.
    #[test]
    fn the_pr_form_check_fails_a_bare_pr_in_ci_wait_or_a_wait_text() {
        assert_eq!(check_pr_forms(OWNER), Vec::<String>::new());
        let ci = "ci-wait --run {{run}} --pr <owner>/<repo>#<n> --head <full SHA>";
        let logged = "`wait <owner>/<repo>#<n> <head>`";
        let listed = "`wait` (`<owner>/<repo>#<n> <head>`)";
        for span in [ci, logged, listed] {
            assert!(OWNER.contains(span), "{span}");
        }
        for bad in ["<PR>", "9435"] {
            for span in [ci, logged, listed] {
                let copy = OWNER.replacen(span, &span.replace("<owner>/<repo>#<n>", bad), 1);
                let problems = lint_v2(Role::Owner, &copy);
                assert_eq!(problems.len(), 1, "{span} with {bad}: {problems:?}");
            }
        }
        assert_eq!(
            check_pr_forms(
                "`log --run r --step s --phase wait --text '<group>/<project>!<n> <head>'` \
                 then `ci-wait --run r --pr=<group>/<project>!<n> --head <head>`"
            ),
            Vec::<String>::new()
        );
        assert_eq!(
            check_pr_forms(
                "`log --run r --step s --phase wait --text '9435 <head>'` \
                 then `ci-wait --run r --pr=9435 --head <head>`"
            ),
            vec![
                "`log --run r --step s --phase wait --text '9435 <head>'` writes a `wait` text \
                 `log` refuses: a `wait` text reads `<PR> <head>, the head 40 hex digits`; \
                 write `<owner>/<repo>#<n> <head>`"
                    .to_owned(),
                "`ci-wait --run r --pr=9435 --head <head>` gives `ci-wait --pr` `9435`, which it \
                 refuses as no PR: write `<owner>/<repo>#<n>`"
                    .to_owned(),
            ]
        );
        // A `ci-wait` run as a `bgjob start` job is checked after its `--`.
        let wrapped = "`LARCH_CLAUDE_PID=\"$PPID\" \"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" bgjob \
             start --step green-1 --tmpdir {{step_dir}} --budget-s 7500 -- \
             \"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" implement-epic ci-wait --run {{run}} \
             --pr 9435 --head <full SHA>`";
        let problems = lint_v2(Role::Owner, &format!("{OWNER}\n{wrapped}\n"));
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("`9435`"), "{problems:?}");
        assert_eq!(
            check_pr_forms(&wrapped.replace("9435", "<owner>/<repo>#<n>")),
            Vec::<String>::new()
        );
        // An unquoted `#9435` is cut as a comment, so its flag has no value.
        for commented in [
            "`ci-wait --run {{run}} --pr #9435 --head <full SHA>`",
            "`log --run {{run}} --step {{step}} --phase wait --text #9435 <head>`",
        ] {
            let problems = lint_v2(Role::Owner, &format!("{OWNER}\n{commented}\n"));
            assert_eq!(problems.len(), 1, "{commented}: {problems:?}");
            assert!(
                problems[0].contains(" it takes: "),
                "{commented}: {problems:?}"
            );
        }
        // A quoted `'#9435'` is the flag's value, whichever flag comes
        // first, and the verb refuses it.
        for (quoted, refusal) in [
            (
                "`ci-wait --run {{run}} --pr '#9435' --head <full SHA>`",
                "`#9435`, which it refuses as no PR",
            ),
            (
                "`log --run {{run}} --step {{step}} --phase wait --text '#9435 <head>'`",
                "writes a `wait` text `log` refuses",
            ),
            (
                "`log --run r --step s --text '#9435 <head>' --phase wait`",
                "writes a `wait` text `log` refuses",
            ),
        ] {
            let problems = lint_v2(Role::Owner, &format!("{OWNER}\n{quoted}\n"));
            assert_eq!(problems.len(), 1, "{quoted}: {problems:?}");
            assert!(problems[0].contains(refusal), "{quoted}: {problems:?}");
        }
    }

    /// #9208 acceptance 2 and rule 21: the session agent's lint fails a copy
    /// that stops an owner by `TaskStop`, or waits or runs a command in the
    /// background, whatever `no`, `not` or modifier it holds: only the
    /// clauses the shipped briefs say ([`ALLOWED_CLAUSES`]) pass.
    #[test]
    fn the_session_lint_fails_a_taskstop_or_a_background_wait() {
        assert_eq!(lint_v2(Role::Session, SESSION), Vec::<String>::new());
        for bad in [
            "When it is late, stop that owner with TaskStop.",
            "Run watch in the background and wait for its notice.",
            "Wait for the owners in the background.",
            "If no hand-back arrives, stop that owner with TaskStop.",
            "If no owner answers, wait in the background.",
            "If no owner answers, preferably wait in the background.",
            "Run watch in the background.",
            "Wait for the owner, preferably in the background.",
            "Do not poll, wait in the background.",
            // A negated sentence the briefs don't ship fails too.
            "Wait in the foreground, never in the background.",
            "Never stop the owner, even with TaskStop.",
        ] {
            let problems = lint_v2(Role::Session, &format!("{SESSION}\n{bad}\n"));
            assert_eq!(problems.len(), 1, "{bad}: {problems:?}");
        }
        // Each allowed clause passes as its own sentence or list item.
        for good in ALLOWED_CLAUSES {
            let text = format!("{SESSION}\n\n- {good}.\n");
            assert_eq!(
                lint_v2(Role::Session, &text),
                Vec::<String>::new(),
                "{good}"
            );
        }
    }

    /// #9658: the owner's work ends with its hand-back file, and the session
    /// agent starts a successor, lands the step, or ends the session only after the
    /// owner's call has returned, its hand-back recorded or refused, so no two
    /// owners work in one clone. A recorded hand-back is not recorded again: a
    /// changed one is moved aside, so no later session finds it `ahead`.
    #[test]
    fn a_recorded_owner_ends_before_its_successor_starts() {
        assert!(OWNER.contains(
            "The hand-back file is the last thing you write, and no work on the step follows it."
        ));
        for sentence in [
            "- A successor starts only after the last owner's Agent call has returned (",
            "- `land <step>`: *Landing what no owner landed*, only after the last owner's Agent call has returned (",
            "A hand-back, recorded or refused, doesn't show that its owner has stopped",
            "So start a successor, and land an `agreed` step, only after the owner's Agent call has returned:",
            "The hand-back recorded stands. A `handback.md` changed after its record is an anomaly (`anomaly`): don't record it again",
            "Move it aside with `mv <step dir>/handback.md <step dir>/handback-changed.md`, so that no later session records it as `ahead`",
            "add a question row holding the step that names the difference and `<step dir>/handback-changed.md`",
            "`blocked no review of <head>: <why>`: take the step off the running list with `step --run $RUN give-up <step>`, so `watch` stops reporting its hand-back, then, once its owner's call has returned (",
            "- Verdicts (one that ends the session does so only once every owner's Agent call has returned, *End*):",
            "and wait for every owner's Agent call to return (*End*)",
            "Whatever the verdict, the session ends only once every owner's Agent call has returned, its hand-back recorded, refused or missing, except an owner whose step a stop question holds.",
        ] {
            assert!(SESSION.contains(sentence), "{sentence}");
        }
    }

    /// #9777: a watch that finds a broken session's agent quiet leads back to
    /// `next`, whose verdict then ends the session for the operator's answer.
    #[test]
    fn a_question_recovery_asks_leads_back_to_next() {
        assert!(SESSION.contains(
            "run `recover --run $RUN` first, then `next --run $RUN` when it printed anything but the `recovering ...` lines you last read"
        ));
    }

    /// #9207 acceptance 6: the owner's hand-back form has the keys `record`
    /// reads, in rule 21's order, `mr` written with its project, and notes
    /// as log lines.
    #[test]
    fn the_owner_brief_hands_back_rule_21s_keys_in_order() {
        let form = OWNER
            .split("## Hand-back")
            .nth(1)
            .and_then(|rest| rest.split("```text\n").nth(1))
            .and_then(|rest| rest.split("```").next())
            .expect("the hand-back form");
        let keys: Vec<&str> = form
            .lines()
            .filter_map(|line| line.split_once(": ").map(|(key, _)| key))
            .collect();
        assert_eq!(keys, HANDBACK_KEYS);
        let mut read: Vec<&str> = super::super::handback::v2::SINGLE_KEYS
            .iter()
            .chain(super::super::handback::v2::REPEATED_KEYS.iter())
            .copied()
            .collect();
        read.sort_unstable();
        let mut given = HANDBACK_KEYS.to_vec();
        given.sort_unstable();
        assert_eq!(given, read);
        assert!(
            form.contains(
                "\nmr: <the step's PRs in order, each with its project (<owner>/<repo>#<n>;"
            ),
            "{form}"
        );
        assert!(OWNER.contains("Notes are log lines (`log --phase note`), never hand-back lines."));
    }

    #[test]
    fn protocol_two_fills_the_plugin_root_into_every_command() {
        let root = "/tmp/x/larch/58.1.0";
        let mut literal = 0;
        for (_, name, text) in SHIPPED {
            if text.contains(PLUGIN_ROOT) {
                literal += 1;
                assert_eq!(lint_filled(text).len(), 1, "{name}");
            }
            let filled = fill_root(text, root).expect("fill");
            assert_eq!(lint_filled(&filled), Vec::<String>::new(), "{name}");
        }
        assert!(
            literal >= 3,
            "SKILL.md and the v2 session, owner, fix and skill-step briefs hold the literal"
        );
        assert_eq!(
            fill_root(
                "`\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" implement-epic land`",
                root
            )
            .as_deref(),
            Ok("`\"/tmp/x/larch/58.1.0/scripts/larch.sh\" implement-epic land`")
        );
        for bad in [
            "/tmp/x\"y",
            "/tmp/$x",
            "/tmp/`x`",
            "/tmp/x\\y",
            "/tmp/x\ny",
            "/tmp/x\ry",
            "/tmp/x y",
            "/tmp/x'y",
        ] {
            let error = fill_root(PLUGIN_ROOT, bad).expect_err(bad);
            assert!(error.contains(bad), "{error}");
        }
    }

    /// The page the shipped briefs cite by section number.
    const PAGE: &str = include_str!("../../../../docs/implement-epic.md");

    /// The section numbers a text cites: `section 8`, `(section 5);`, and
    /// each number of `sections 3 to 21`.
    fn cited_sections(text: &str) -> Vec<String> {
        let number = |word: &str| {
            let word = word.trim_end_matches(|c: char| !c.is_ascii_digit());
            (!word.is_empty() && word.chars().all(|c| c.is_ascii_digit() || c == '.'))
                .then(|| word.to_owned())
        };
        let words: Vec<&str> = text.split_whitespace().collect();
        let mut cited = Vec::new();
        for (at, word) in words.iter().enumerate() {
            let word = word.trim_start_matches(|c: char| !c.is_ascii_alphabetic());
            let Some(first) = words.get(at + 1).and_then(|next| number(next)) else {
                continue;
            };
            if word.eq_ignore_ascii_case("section") {
                cited.push(first);
            } else if word.eq_ignore_ascii_case("sections") {
                let last = (words.get(at + 2) == Some(&"to"))
                    .then(|| words.get(at + 3).and_then(|next| number(next)))
                    .flatten();
                match (first.parse::<u32>(), last.map(|last| last.parse::<u32>())) {
                    (Ok(from), Some(Ok(to))) => cited.extend((from..=to).map(|n| n.to_string())),
                    _ => cited.push(first),
                }
            }
        }
        cited
    }

    /// Every cited section with no heading `<n>. ` or `<n> ` in the page.
    fn missing_sections(page: &str, text: &str) -> Vec<String> {
        let headings: Vec<&str> = page
            .lines()
            .filter(|line| line.starts_with('#'))
            .map(|line| line.trim_start_matches('#').trim_start())
            .collect();
        cited_sections(text)
            .into_iter()
            .filter(|n| {
                !headings.iter().any(|heading| {
                    heading.starts_with(&format!("{n}. ")) || heading.starts_with(&format!("{n} "))
                })
            })
            .collect()
    }

    #[test]
    fn every_section_the_shipped_skill_and_briefs_cite_is_in_the_page() {
        let mut cited = 0;
        for (_, name, text) in SHIPPED {
            cited += cited_sections(text).len();
            assert_eq!(missing_sections(PAGE, text), Vec::<String>::new(), "{name}");
        }
        assert!(cited >= 2, "the shipped files cite sections 1 to 9 and 7");
        let without_7 = PAGE.replace("## 7. The loop driver", "## The loop driver");
        assert_ne!(without_7, PAGE);
        for (_, name, text) in SHIPPED {
            if name == "SKILL.md" {
                assert_eq!(missing_sections(&without_7, text), vec!["7"], "{name}");
            }
        }
        assert_eq!(
            cited_sections("(section 5); section 4.5, sections 3 to 5 and section 19."),
            vec!["5", "4.5", "3", "4", "5", "19"]
        );
    }

    #[test]
    fn the_lint_passes_good_briefs_and_fails_bad_ones() {
        let good = format!(
            "{NO_DECISION_SENTENCE}\n{HEREDOC_SENTENCE}\n{TIMEOUT_SENTENCE}\n{CLONE_CALL_SENTENCE}\nYou have no Agent tool."
        );
        assert_eq!(lint(Role::Implementer, &good).len(), 0);
        assert_eq!(lint(Role::Owner, &good).len(), 0);
        assert_eq!(lint(Role::Reviewer, "nothing").len(), 4);
        assert_eq!(lint(Role::Session, "nothing").len(), 2);
        let spawning = format!("{good}\nThen spawn an agent to check it, using the Agent tool.");
        assert_eq!(lint(Role::Checker, &spawning).len(), 2);
        assert!(
            lint(Role::Owner, &spawning).is_empty(),
            "owners may start agents"
        );
        for name in [
            "session",
            "owner",
            "implementer",
            "reviewer",
            "fixer",
            "checker",
            "skill",
        ] {
            assert!(Role::parse(name).is_some());
        }
        assert!(Role::parse("bogus").is_none());
    }

    /// The protocol-2 briefs of #9192: the three reviewer CLIs' and the
    /// fixer's.
    const PANEL: [(Role, &str); 3] = [
        (
            Role::Reviewer,
            include_str!("../../../../skills/implement-epic/references/v2/review.md"),
        ),
        (
            Role::Discuss,
            include_str!("../../../../skills/implement-epic/references/v2/discuss.md"),
        ),
        (
            Role::Checker,
            include_str!("../../../../skills/implement-epic/references/v2/check.md"),
        ),
    ];
    const FIX: &str = include_str!("../../../../skills/implement-epic/references/v2/fix.md");

    #[test]
    fn the_protocol_two_briefs_pass_their_lint_and_a_bad_copy_fails() {
        for (role, text) in PANEL {
            assert_eq!(lint_panel(role, text), Vec::<String>::new(), "{role:?}");
            let asking = format!("{text}\nUse the Agent tool to check it.");
            assert_eq!(
                lint_panel(role, &asking),
                vec!["a reviewer CLI's brief says `agent tool`".to_owned()]
            );
            let form = answer_form(role).expect("form");
            let loose = text.replace(form, &form.replace("blocking: 1", "blocking: one"));
            let loose = loose.replace(form, &form.replace("keep: 1", "keep: one"));
            assert_eq!(
                lint_panel(role, &loose),
                vec![format!("missing the {} answer form", role.word())],
                "{role:?}"
            );
            let unmarked = text.replace(panel_answer_close(), "");
            assert!(lint_panel(role, &unmarked).len() >= 2, "{role:?}");
        }
        assert_eq!(lint(Role::Fixer, FIX), Vec::<String>::new());
        for (sentence, problem) in [
            (
                NO_DECISION_SENTENCE,
                "missing the no-decision-message sentence",
            ),
            (HEREDOC_SENTENCE, "missing the heredoc sentence"),
            (TIMEOUT_SENTENCE, "missing the Bash timeout sentence"),
            (CLONE_CALL_SENTENCE, "missing the clone-call sentence"),
            (
                NO_AGENT_WORDS,
                "a level-4 brief must say `You have no Agent tool`",
            ),
        ] {
            assert!(FIX.contains(sentence), "{sentence}");
            assert_eq!(
                lint(Role::Fixer, &FIX.replace(sentence, "")),
                vec![problem.to_owned()]
            );
        }
        let spawning = format!("{FIX}\nWhen stuck, spawn a subagent.");
        assert_eq!(
            lint(Role::Fixer, &spawning),
            vec!["a level-4 brief says `spawn a subagent`".to_owned()]
        );
    }

    fn panel_answer_close() -> &'static str {
        super::super::panel_answer::CLOSE
    }

    /// Acceptance 3: each CLI brief's answer form, copied into an answer with
    /// the staged heads, passes `review-cli`'s check for its role.
    #[test]
    fn each_cli_briefs_answer_form_passes_review_clis_check() {
        use super::super::panel_answer::{
            CLOSE, CheckGround, Grammar, OPEN, VoteGround, file_text,
        };
        let head = "c".repeat(40);
        let heads = vec![Some(head.clone()), None];
        let thread = "## 1. a\nfix 1a (codex-1): x\n## 2. b\nfix 2a (codex-2): y\n\
            ## 3. c\nfix 3a (codex-3): z\nfix 3b (cursor-1): w\n## 4. d\nfix 4a (codex-4): v\n";
        let findings = "heads: x\n## 1. blocking: a\n## 2. blocking: b\n## 3. blocking: c\n\
            ## 4. not blocking: d\n";
        let vote = |_: u32, _: &str| None;
        for (role, text) in PANEL {
            let open = text.find(OPEN).expect("open");
            let close = text.find(CLOSE).expect("close") + CLOSE.len();
            let form = &text[open..close];
            assert_eq!(Some(form), answer_form(role), "{role:?}");
            let answer = form
                .replace("{{round}}", "2")
                .lines()
                .map(|line| {
                    if line.starts_with("heads:") {
                        format!("heads: {},-", &head[..7])
                    } else {
                        line.to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            let grammar = match role {
                Role::Reviewer => Grammar::Review,
                Role::Discuss => Grammar::Vote(VoteGround {
                    round: 1,
                    thread,
                    vote: &vote,
                }),
                _ => Grammar::Check(CheckGround {
                    findings,
                    highest: 6,
                    checked_by: None,
                }),
            };
            let written = file_text(&answer, &heads, &grammar);
            assert!(written.is_ok(), "{role:?}: {written:?}");
        }
    }

    #[test]
    fn the_note_pr_and_reformat_lines_of_a_protocol_two_brief() {
        assert_eq!(panel_note_line("", None), "");
        assert_eq!(panel_note_line(" ", Some("\n")), "");
        assert_eq!(
            panel_note_line("never merged", None),
            "\n\n**The step's note**: never merged"
        );
        assert_eq!(
            panel_note_line("x", Some("main moved.\nThe job lint is slow.\n")),
            "\n\n**The step's note**: x. main moved. The job lint is slow."
        );
        assert_eq!(
            panel_note_line("", Some("It stacks on o/r#4.")),
            "\n\n**The step's note**: -. It stacks on o/r#4."
        );
        assert_eq!(
            pr_line("o/r#5", "b", "main", Some("abc")),
            "- o/r#5: branch `b` into `main` at abc"
        );
        assert_eq!(
            pr_line("g/p!5", "b", "main", None),
            "- g/p!5: branch `b` into `main` at -, merged"
        );
        let paths = ["a".to_owned(), "b".to_owned()];
        assert_eq!(reformat_line(Role::Reviewer, "left: x", &paths), "");
        assert_eq!(
            reformat_line(Role::Reviewer, "reformat failed: red CI", &paths),
            ""
        );
        assert_eq!(
            reformat_line(Role::Reviewer, "reformat: check differs in a", &[]),
            ""
        );
        assert_eq!(
            reformat_line(Role::Checker, "reformat paths: a, b", &paths),
            format!("\n\n{REFORMAT_PANEL} The paths: `a`, `b`.")
        );
        assert_eq!(
            reformat_line(Role::Fixer, "reformat: check differs in a, b", &paths),
            format!("\n\n{REFORMAT_FIX} The paths: `a`, `b`.")
        );
        assert_eq!(
            reformat_line(Role::Discuss, "reformat paths: a, b", &paths),
            ""
        );
        assert_eq!(
            panel_description("s4", Role::Discuss, "codex"),
            "s4 discuss codex"
        );
        assert_eq!(Role::parse("discuss"), Some(Role::Discuss));
        assert!(Role::Discuss.is_panel() && !Role::Discuss.is_worker());
        assert!(!Role::Fixer.is_panel());
    }
}
