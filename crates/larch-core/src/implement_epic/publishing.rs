//! Which files of a step are public round files (#9786).
//!
//! Their names, by the exact grammar of each kind, and what each must hold.
//! Every post and every file taken from a PR passes here, so a brief, a log or
//! a hand-back is none.

use super::{
    answers,
    checks::{self, Files},
    cost::cli::{parse_total, total_file_name},
    handback::compiled,
    inputs,
    panel_answer::{thread_in_form, vote_in_form},
    panel_pins::{Cli, Role},
    panel_sessions::{generation, session_in_form},
    reviewed, rounds, settle,
    staging::is_full_id,
    table::is_change_ref,
};
use std::collections::BTreeSet;

/// A public round file, told by its name alone, with its round.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Findings(u32),
    /// One reviewer's findings or check.
    Reviewer(u32, Cli),
    Triage(u32),
    /// A discussion round's thread: its round, then which discussion.
    Thread(u32, u32),
    /// A party's vote: its round, then which discussion.
    Vote(u32, u32),
    Outage(u32, u32),
    Answers(u32),
    /// The owner's decisions before a fixer's round.
    Decisions(u32),
    /// Findings the owner decided alone.
    Decided(u32),
    After(u32),
    Exhausted(u32),
    Session,
    /// A Codex thread's total.
    Usage(u32),
    /// A round's record, or an addition to it.
    Inputs(u32),
}

/// A discussion's number: a round has two at most.
fn discussion(text: &str) -> Option<u32> {
    settle::number(text).filter(|k| *k <= 2)
}

impl Kind {
    /// The kind `name` names; `None` for a name of no round file.
    #[must_use]
    pub fn of(name: &str) -> Option<Self> {
        let stem = name.strip_suffix(".md")?;
        let words: Vec<&str> = stem.split('-').collect();
        let number = settle::number;
        Some(match words.as_slice() {
            ["findings", n] => Self::Findings(number(n)?),
            ["findings", n, cli] => Self::Reviewer(number(n)?, Cli::parse(cli)?),
            ["triage", n] => Self::Triage(number(n)?),
            ["discuss", n, k] => Self::Thread(number(n)?, discussion(k)?),
            ["vote", n, k, party] => {
                let k = discussion(k)?;
                if *party != settle::OWNER {
                    Cli::parse(party)?;
                }
                Self::Vote(number(n)?, k)
            }
            ["outage", n, k] => Self::Outage(number(n)?, discussion(k)?),
            ["answers", n] => Self::Answers(number(n)?),
            ["decisions", n] => Self::Decisions(number(n)?),
            ["decided", n] => Self::Decided(number(n)?),
            ["after", n] => Self::After(number(n)?),
            ["exhausted", n] => Self::Exhausted(number(n)?),
            ["session", ..] => {
                Cli::ALL
                    .into_iter()
                    .find_map(|cli| generation(cli.as_str(), name))?;
                Self::Session
            }
            ["usage", role, n, rest @ ..] => {
                let rest = if Role::parse(role)? == Role::Discuss {
                    let (k, rest) = rest.split_first()?;
                    discussion(k)?;
                    rest
                } else {
                    rest
                };
                let digest = match rest {
                    ["codex", "1" | "2", digest] => digest,
                    ["codex", "1" | "2", "for", cli, digest] => {
                        Cli::parse(cli)?;
                        digest
                    }
                    _ => return None,
                };
                is_digest(digest).then_some(Self::Usage(number(n)?))?
            }
            ["inputs", n, rest @ ..] => {
                match rest {
                    [] => {}
                    [cli] => {
                        Cli::parse(cli)?;
                    }
                    [cli, by, "1" | "2", digest] if is_digest(digest) => {
                        Cli::parse(cli)?;
                        Cli::parse(by)?;
                    }
                    _ => return None,
                }
                Self::Inputs(number(n)?)
            }
            _ => return None,
        })
    }

    /// What a refusal calls it.
    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::Findings(_) => "list of findings",
            Self::Reviewer(..) => "reviewer's findings",
            Self::Triage(_) => "triage",
            Self::Thread(..) => "discussion thread",
            Self::Vote(..) => "vote",
            Self::Outage(..) => "panel outage",
            Self::Answers(_) => "answers file",
            Self::Decisions(_) => "decisions file",
            Self::Decided(_) => "file of findings decided alone",
            Self::After(_) => "mark of the check after agreement",
            Self::Exhausted(_) => "record of a check no reviewer could make",
            Self::Session => "reviewer session",
            Self::Usage(_) => "Codex total",
            Self::Inputs(_) => "round's inputs",
        }
    }

    /// The round it is of; `None` for a session, which is the step's.
    #[must_use]
    pub const fn round(self) -> Option<u32> {
        match self {
            Self::Session => None,
            Self::Findings(n)
            | Self::Reviewer(n, _)
            | Self::Triage(n)
            | Self::Thread(n, _)
            | Self::Vote(n, _)
            | Self::Outage(n, _)
            | Self::Answers(n)
            | Self::Decisions(n)
            | Self::Decided(n)
            | Self::After(n)
            | Self::Exhausted(n)
            | Self::Usage(n)
            | Self::Inputs(n) => Some(n),
        }
    }
}

/// The digest a file's name ends with: 12 lowercase hex digits.
fn is_digest(text: &str) -> bool {
    text.len() == 12
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

/// The lines of `text` that are not blank.
fn filled(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter(|line| !line.trim().is_empty())
}

/// Whether `text` is `<key>: <n>` alone, `n` a round before `round`.
fn marks(text: &str, key: &str, round: u32) -> bool {
    let mut lines = filled(text);
    let marked = lines
        .next()
        .and_then(|line| settle::number(line.strip_prefix(key)?.strip_prefix(": ")?.trim_end()));
    marked.is_some_and(|marked| marked < round) && lines.next().is_none()
}

/// The PR of each `fix:` line of `text`, a round's decisions alone; `None` for
/// a text in another form. Each decision is `## <m>. <why>`, `<m>` a new number,
/// with the last fix the forge showed under it (`fix: <full commit id> <PR>`)
/// or, from an older larch, none.
fn decided_fixes(text: &str) -> Option<Vec<&str>> {
    let mut decided = BTreeSet::new();
    let mut fixes = Vec::new();
    // Whether the line before is a decision's, which may take a fix.
    let mut heading = false;
    for line in filled(text) {
        if let Some(fix) = line.strip_prefix("fix: ") {
            let (id, pr) = fix.trim_end().split_once(' ')?;
            if !heading || !is_full_id(id) || !is_change_ref(pr) {
                return None;
            }
            fixes.push(pr);
            heading = false;
        } else {
            let (m, why) = line.strip_prefix("## ")?.split_once(". ")?;
            if !decided.insert(settle::number(m)?) || why.trim().is_empty() {
                return None;
            }
            heading = true;
        }
    }
    (!decided.is_empty()).then_some(fixes)
}

/// The open items and the parties of discussion `k`'s outage, as `text` tells
/// it: `settle`'s `outage <k> fix`, the items' numbers, and why each party's
/// call failed, a line each. `None` for a text in another form.
fn outage_of(text: &str, k: u32) -> Option<(BTreeSet<u32>, Vec<&str>)> {
    let mut lines = filled(text).map(str::trim_end);
    if lines.next()? != format!("outage {k} fix") {
        return None;
    }
    let items = lines.next()?.strip_prefix("items: ")?.split(',');
    let items = items.map(|item| settle::number(item.trim()));
    let items = items.collect::<Option<BTreeSet<u32>>>()?;
    let party = |line| {
        let (party, _) = str::split_once(line, ": ")?;
        Cli::parse(party).map(|_| party)
    };
    let parties = lines.map(party).collect::<Option<Vec<&str>>>()?;
    (!parties.is_empty()).then_some((items, parties))
}

/// Whether `text` is in the form of a file named `name`, by the two alone: how
/// a comment of it on a PR is judged. An addition to a round's inputs is held
/// to its record by [`inputs::fault`].
#[must_use]
pub fn in_form(name: &str, text: &str) -> bool {
    Kind::of(name).is_some_and(|kind| match kind {
        Kind::Findings(_) => rounds::findings_in_form(text),
        Kind::Reviewer(..) => rounds::reviewer_findings_in_form(text),
        Kind::Triage(round) => settle::triage_in_form(round, text),
        Kind::Thread(..) => thread_in_form(text),
        Kind::Vote(..) => vote_in_form(text),
        Kind::Outage(_, k) => outage_of(text, k).is_some(),
        Kind::Answers(_) => answers::answers_in_form(text),
        Kind::Decisions(_) => answers::decisions_in_form(text),
        Kind::Decided(_) => decided_fixes(text).is_some(),
        Kind::After(round) => marks(text, "after", round),
        Kind::Exhausted(round) => marks(text, "exhausted", round),
        Kind::Session => session_in_form(text),
        Kind::Usage(_) => total_named(name, text),
        Kind::Inputs(_) => true,
    })
}

/// Whether `text` is the total its name's digest is of.
fn total_named(name: &str, text: &str) -> bool {
    let line = text.trim_end_matches('\n');
    // The digest ends every name, whatever the call.
    let of = total_file_name(Role::Review, "1", 1, None, line);
    parse_total(text).is_some() && of.rsplit('-').next() == name.rsplit('-').next()
}

/// Whether `text` may be posted as the `name` of `step`, whose PRs are `prs`:
/// its form, and what the step's own `files`, it among them, say of its round.
/// The kind's own checker decides where there is one.
///
/// # Errors
/// Names the file, its kind and which rule it breaks, never its text.
pub fn check(
    (step, prs): (&str, &[String]),
    name: &str,
    text: &str,
    files: &Files,
    migrated: bool,
) -> Result<(), String> {
    let no = |why: &str| Err(format!("{name} was not posted: {why}"));
    let Some(kind) = Kind::of(name) else {
        return no(if name.starts_with("triage-") {
            "a triage is named `triage-<n>.md`, <n> a round's number with no leading zero"
        } else {
            "its name is no public round file's"
        });
    };
    if let Kind::Triage(round) = kind {
        return settle::check_triage(round, files, migrated).or_else(|faults| {
            no(&format!(
                "it has {} fault{}, which `settle --dir <the step directory> --round {round}` lists",
                faults.len(),
                if faults.len() == 1 { "" } else { "s" }
            ))
        });
    }
    if !in_form(name, text) {
        return no(&format!(
            "it does not hold what a {} of its name must",
            kind.words()
        ));
    }
    let fits = match kind {
        Kind::Findings(round) => list_fits(round, text, files, migrated),
        Kind::Thread(round, _) | Kind::Vote(round, _) | Kind::Outage(round, _) => {
            !files.contains_key(&format!("triage-{round}.md"))
                || discussed(kind, name, text, files, migrated)
        }
        Kind::Answers(round) => files
            .get(&format!("findings-{round}.md"))
            .is_some_and(|list| answers::answers_of(text, list)),
        Kind::Decisions(round) => files
            .get(&format!("findings-{round}.md"))
            .is_some_and(|list| answers::check_decisions(text, list).is_ok()),
        Kind::Decided(_) => decided_fixes(text)
            .is_some_and(|fixes| fixes.iter().all(|fix| prs.iter().any(|pr| pr == fix))),
        // What `checks after` and `checks exhausted` would write now.
        Kind::After(round) => rounds::after_of(text).is_some_and(|of| {
            checks::after(of, round, &[Cli::Codex.as_str().to_owned()], files).is_ok()
        }),
        Kind::Exhausted(round) => reviewed::exhausted_of(text)
            .is_some_and(|of| checks::exhausted(of, round, files).is_ok()),
        Kind::Inputs(_) => inputs::fault(step, name, text, files).is_none(),
        Kind::Reviewer(round, cli) => return answer_fits(step, name, text, (round, cli), files),
        Kind::Triage(_) | Kind::Session | Kind::Usage(_) => true,
    };
    if fits {
        Ok(())
    } else {
        no(&format!(
            "the step's other files do not bear out this {}",
            kind.words()
        ))
    }
}

/// Whether a thread, a vote or an outage is one that the triage of its round,
/// and the votes there, call for.
fn discussed(kind: Kind, name: &str, text: &str, files: &Files, migrated: bool) -> bool {
    match kind {
        Kind::Thread(round, k) => settle::discusses(round, k, &settle::numbered(text), files),
        Kind::Vote(round, k) => name
            .strip_suffix(".md")
            .and_then(|stem| stem.rsplit_once('-'))
            .is_some_and(|(_, party)| settle::takes_vote(round, k, party, files)),
        Kind::Outage(round, k) => outage_of(text, k).is_some_and(|(items, parties)| {
            settle::is_outage(round, k, (&items, &parties), files, migrated)
        }),
        _ => false,
    }
}

/// Whether `text` is what a review of the change gives: a numbered finding, or
/// `result: none`.
fn is_review(text: &str) -> bool {
    !rounds::is_check(text)
        && (text.lines().any(|line| line.starts_with("## "))
            || text.lines().any(|line| line.trim() == "result: none"))
}

/// Hold `cli`'s file of round `round` to what the round asked: a review's
/// findings or a check's dispositions, by its record's role, at its heads and
/// of a reviewer the record's own part names. A round of an older larch has no
/// record, and takes either.
fn answer_fits(
    step: &str,
    name: &str,
    text: &str,
    (round, cli): (u32, Cli),
    files: &Files,
) -> Result<(), String> {
    let no = |why: &str| Err(format!("{name} was not posted: {why}"));
    let record = inputs::of_round(files, round)?;
    let role = record.as_ref().map(|record| record.role.as_str());
    let is_check = checks::check_in_form(cli.as_str(), text);
    let fits = match role {
        Some(inputs::REVIEW) => is_review(text),
        Some(_) => is_check,
        None => is_review(text) || is_check,
    };
    if !fits {
        return no("it holds neither the findings nor the result its round asked for");
    }
    if checks::checked_by(text).is_some_and(|by| Cli::parse(by).is_none()) {
        return no("its `checked by:` line names no reviewer");
    }
    if let Some(record) = record {
        let mut own = files.clone();
        inputs::drop_strays(step, &mut own);
        if !inputs::parts(&own, round).any(|(reviewer, _)| reviewer == cli.as_str()) {
            return no(&format!("round {round} asked nothing of {}", cli.as_str()));
        }
        if reviewed::heads_line(text) != Some(record.heads()) {
            return no(&format!("it read other heads than round {round}'s"));
        }
    }
    Ok(())
}

/// Whether `text` is round `round`'s list: a review's as its triage and votes
/// settled, or a check's as its checkers' files make it. With no triage, no
/// record and no check in it, it is a red pipeline's or a conflict's findings,
/// or a `migrated` step's list of version 58.
fn list_fits(round: u32, text: &str, files: &Files, migrated: bool) -> bool {
    if files.contains_key(&format!("triage-{round}.md")) {
        return compiled::check(round, files, migrated).is_ok();
    }
    match inputs::of_round(files, round) {
        // Its reviewers' findings have no list before their triage.
        Ok(Some(record)) if record.role == inputs::REVIEW => false,
        Ok(None)
            if !rounds::is_check(text)
                && rounds::after_of(text).is_none()
                && !files.contains_key(&format!("after-{round}.md"))
                && checks::present(files, round).is_empty() =>
        {
            checks::generated(text)
                || (migrated
                    && text
                        .lines()
                        .any(|line| rounds::finding_heading(line).is_some()))
        }
        Ok(_) => checks::verify(round, files).is_ok(),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests;
