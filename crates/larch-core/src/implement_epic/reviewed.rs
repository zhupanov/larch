//! The `reviewed` gate under protocol 2 (#9191): whether an issue step's
//! review ran and agreed to the heads it is about to land.
//!
//! [`judge`] reads only the step's trusted round files it is given, by name,
//! and its `cli-usage.tsv`, plus the forge where a landed head is not one a
//! review or check read. First every one of rules 4 to 7 must hold: a first
//! review ran and a call made it, the latest review round is settled, every
//! blocking finding of the last round file has an allowed disposition, and
//! every check after agreement ended; and a full review ran and every list is
//! the one its evidence makes ([`super::agreement`]). Then the heads are accepted: read by
//! the newest review or check that read them, or making the same change; on
//! a capped step, or past its rounds after agreement, each PR is held to its
//! last fix instead of the head read, and a merge of the target resolved by
//! hand past the last reading is held until a reviewer reads it (#9910).

use super::calls::Calls;
use super::caps::{self, LastFix, REVIEW_CAP};
use super::checks::Files;
use super::cost::cli::{UsageRow, parse_usage};
use super::finding_origin;
use super::forge::{ChangeRequest, ChangeState, Failure, FailureKind, RunForge};
use super::identity::{StackResult, StepPr, first_same, same_change, stack_change};
use super::inputs::{self, Inputs};
use super::panel_pins::{Cli, Role};
use super::panel_sessions::generation;
use super::reformat::{Recheck, instructions, parse_block, rechecks};
use super::rounds::{after_of, cap_rounds, finding_heading, is_check, review_rounds};
use super::staging::is_full_id;
use super::table::{StepKind, project_of};
use std::{collections::BTreeMap, fmt::Write as _};

/// The shortest fix sha that names a commit.
const SHORTEST_SHA: usize = 7;

/// The step the gate judges.
#[derive(Clone, Copy, Debug)]
pub struct Step<'a> {
    pub name: &'a str,
    pub kind: StepKind,
    /// The step's trusted round files by name: those this run wrote, and
    /// those fetched from its PRs as the run's own account's comments.
    pub files: &'a Files,
    /// The step's `cli-usage.tsv`, when it has one.
    pub usage: Option<&'a str>,
    /// The step's PRs in the state's order.
    pub prs: &'a [String],
    /// The heads to land, one per PR: a full SHA, or `-` for a merged PR,
    /// whose head the forge gives.
    pub heads: &'a [String],
    /// The step was migrated from protocol 1 (#9141): its version-58 rounds
    /// count toward its cap of review rounds, never as a review that ran.
    pub migrated: bool,
    /// The step's [`super::agreement::RECHECK_FILE`], when it has one.
    pub recheck: Option<&'a str>,
    /// The step's issue, whose block a reformat's recheck ran.
    pub issue: Option<&'a str>,
}

impl Step<'_> {
    /// The rows of the step's usage table, none without one.
    ///
    /// # Errors
    /// A table of another form.
    pub(super) fn rows(&self) -> Result<Vec<UsageRow>, String> {
        let rows = self.usage.map(|text| parse_usage("cli-usage.tsv", text));
        Ok(rows.transpose()?.unwrap_or_default())
    }
}

/// The gate's answer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Verdict {
    /// Reviewed, and how.
    Reviewed(String),
    /// Not reviewed: the head not read, or the step's heads, and why.
    Blocked { head: String, why: String },
}

impl Verdict {
    /// The verdict's line: `reviewed <step> <how>` or
    /// `blocked no review of <head>: <why>`, tab-separated.
    #[must_use]
    pub fn line(&self, step: &str) -> String {
        match self {
            Self::Reviewed(how) => format!("reviewed\t{step}\t{how}"),
            Self::Blocked { head, why } => format!("blocked\tno review of {head}: {why}"),
        }
    }
}

/// Judge `step`. A forge read that fails, or answers no usable list, is an
/// error: the gate never guesses.
///
/// # Errors
/// The forge's failure.
pub async fn judge<F: RunForge + ?Sized>(forge: &F, step: &Step<'_>) -> Result<Verdict, Failure> {
    if let Some(verdict) = kind_verdict(step.kind) {
        return Ok(verdict);
    }
    if step.kind == StepKind::Reformat {
        return rechecked(forge, step).await;
    }
    let heads = landing_heads(forge, step).await?;
    let local = match stage(step, &heads) {
        Stage::Done(verdict) => return Ok(verdict),
        Stage::Forge(local) => *local,
    };
    let mut gate = Gate {
        forge,
        step,
        heads,
        changes: BTreeMap::new(),
    };
    gate.accept(&local).await
}

/// Verify a finding's last fix for `decide`: the PR it repairs, and its full id.
///
/// `step`'s heads are its PRs' current ones, each `-` read from the forge.
///
/// # Errors
/// A forge read that failed. The inner error names why the fix is no evidence.
pub async fn verify_fix<F: RunForge + ?Sized>(
    forge: &F,
    step: &Step<'_>,
    fix: &LastFix,
) -> Result<Result<(String, String), String>, Failure> {
    let mut gate = Gate {
        forge,
        step,
        heads: landing_heads(forge, step).await?,
        changes: BTreeMap::new(),
    };
    let found = gate.repair(fix).await?;
    Ok(found.map(|(index, id)| (id, step.prs[index].clone())))
}

/// A merge of a PR's target whose result is not what git makes of it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HandMerge {
    pub id: String,
    /// Its parent of the PR's own.
    pub parent: String,
    /// The target's commit it merged.
    pub target: String,
}

/// A PR's merges resolved by hand that no reviewer has read, the oldest first.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Resolution {
    /// The PR's place among the step's.
    pub index: usize,
    pub merges: Vec<HandMerge>,
}

impl Resolution {
    /// What the gate and the check of answers say of it.
    #[must_use]
    pub fn why(&self, pr: &str) -> String {
        let ids: Vec<&str> = self.merges.iter().map(|merge| merge.id.as_str()).collect();
        format!(
            "{} merges the target of {pr} into it resolved by hand, and no reviewer has read that: reserve a round and run `resolution` on it, then its one check",
            ids.join(",")
        )
    }
}

/// The unread resolutions that alone keep `step`'s heads from landing (#9910).
///
/// # Errors
/// A forge read that failed. The inner error is what else blocks the step.
pub async fn resolutions<F: RunForge + ?Sized>(
    forge: &F,
    step: &Step<'_>,
) -> Result<Result<Vec<Resolution>, String>, Failure> {
    let local = match Local::read(step) {
        Ok(local) => local,
        Err(why) => return Ok(Err(why)),
    };
    let mut gate = Gate {
        forge,
        step,
        heads: landing_heads(forge, step).await?,
        changes: BTreeMap::new(),
    };
    let held = gate.checked(&local).await?;
    Ok(held.map(|held| held.unread).map_err(|(_, why)| why))
}

/// What the landing would refuse of the answers of round `round`, among
/// `step`'s files, at its PRs' current heads (#9910): the faults, then the
/// resolutions a reviewer has yet to read, which are no fault.
///
/// An answer names the commit that makes the fix, never a merge of the target,
/// but for a conflict or a failed job, which such a merge can be the fix of.
/// Past the caps, where no check reads the fix, the last commit named must make
/// the change of the PR's head too, except in a round of conflicts alone that no
/// check wrote, whose check is still to come.
///
/// # Errors
/// A forge read that failed.
pub async fn answered_heads<F: RunForge + ?Sized>(
    forge: &F,
    step: &Step<'_>,
    round: u32,
) -> Result<(Vec<String>, Vec<Resolution>), Failure> {
    let files = step.files;
    let file = format!("answers-{round}.md");
    let text = files.get(&format!("findings-{round}.md"));
    let list = text.map_or_default(|text| findings(text));
    let conflict =
        |(number, _, heading, _): &(u32, bool, &str, Vec<&str>)| conflict_form(heading, *number);
    // A check's own list, a new conflict in it too, gets no further check.
    let checked = text.is_some_and(|text| is_check(text) || after_of(text).is_some());
    let to_check = !checked && !list.is_empty() && list.iter().all(conflict);
    let merged: Vec<u32> = list
        .iter()
        .filter(|item| conflict(item) || job_form(before_open(item.2), item.0))
        .map(|(number, ..)| *number)
        .collect();
    let mut gate = Gate {
        forge,
        step,
        heads: landing_heads(forge, step).await?,
        changes: BTreeMap::new(),
    };
    let mut faults = Vec::new();
    let text = files.get(&file).map_or("", String::as_str);
    for (number, rest) in text.lines().filter_map(numbered) {
        let Some(sha) = rest.strip_prefix("fixed in ").map(first_word) else {
            continue;
        };
        if merged.contains(&number) || !names_commit(&sha) {
            continue;
        }
        let fix = Fix {
            round,
            file: file.clone(),
            id: String::new(),
        };
        match gate.bind(&fix, &sha.to_ascii_lowercase()).await? {
            Err(why) => faults.push(why),
            Ok((index, id)) => {
                let pr = &step.prs[index];
                let project = project_of(pr).unwrap_or_default();
                if gate.target_parent(pr, project, &id).await?.is_some() {
                    faults.push(format!(
                        "finding {number}: {id} merges the target of {pr} into it: name the commit that makes the fix"
                    ));
                }
            }
        }
    }
    if !faults.is_empty() {
        return Ok((faults, Vec::new()));
    }
    let names: Vec<String> = files.keys().cloned().collect();
    let capped =
        cap_rounds(&names, |name| files.get(name).cloned(), step.migrated).len() >= REVIEW_CAP;
    let past_after = Local::after_ended(files, &names).is_ok_and(|(past, _)| past);
    let rows = step.rows().unwrap_or_default();
    // With a check to come, or nothing read, the landing holds no fix to a head.
    let Some(read) = Local::read_heads(files, &rows, round, step.prs.len())
        .ok()
        .filter(|_| (capped || past_after) && !to_check)
    else {
        return Ok((faults, Vec::new()));
    };
    let seen = Local::seen(files, &rows, step.prs.len()).unwrap_or_else(|| read.2.clone());
    let held = gate
        .hold(&Reading {
            unchecked: true,
            read: &read,
            seen: &seen,
        })
        .await?;
    Ok(match held {
        Ok(held) => (faults, held.unread),
        Err((_, why)) => (
            vec![format!(
                "{why}: name the last commit of the fix, the one the head makes"
            )],
            Vec::new(),
        ),
    })
}

/// `step`'s heads, a `-` read from the forge.
async fn landing_heads<F: RunForge + ?Sized>(
    forge: &F,
    step: &Step<'_>,
) -> Result<Vec<String>, Failure> {
    let mut heads = Vec::with_capacity(step.heads.len());
    for (pr, head) in step.prs.iter().zip(step.heads) {
        if head == "-" {
            heads.push(forge.read_change(pr).await?.head);
        } else {
            heads.push(head.clone());
        }
    }
    Ok(heads)
}

/// The verdict when the step's files alone decide it, with no forge read.
///
/// That is another kind of step, a rule of 4 to 7 that blocks, or every head
/// the one the newest reading round read on a step neither capped nor past
/// its rounds after agreement. `None` when the forge must be read.
#[must_use]
pub fn judge_local(step: &Step<'_>) -> Option<Verdict> {
    if let Some(verdict) = kind_verdict(step.kind) {
        return Some(verdict);
    }
    if step.kind == StepKind::Reformat || step.heads.iter().any(|head| head == "-") {
        return None;
    }
    match stage(step, step.heads) {
        Stage::Done(verdict) => Some(verdict),
        Stage::Forge(_) => None,
    }
}

/// Rule 3: a step of another kind asks no review.
fn kind_verdict(kind: StepKind) -> Option<Verdict> {
    match kind {
        StepKind::Issue | StepKind::Reformat => None,
        kind => Some(Verdict::Reviewed(format!(
            "a {} step, which asks no review",
            kind.as_str()
        ))),
    }
}

/// A reformat step lands on its recheck alone (#9789): one that found its one
/// PR's head to be the formatters' tree, by the block the issue holds now,
/// from the PR's merge base and onto its target. A head a base update made
/// passes when it makes that head's change, from that merge base or a later
/// one. A PR already merged at the agreed head passes as it is: a block keeps
/// nothing out, and the landing only records it.
async fn rechecked<F: RunForge + ?Sized>(forge: &F, step: &Step<'_>) -> Result<Verdict, Failure> {
    let ([pr], [given], Some(issue)) = (step.prs, step.heads, step.issue) else {
        return Ok(Verdict::Blocked {
            head: step.heads.join(","),
            why: "a reformat step has one issue and one PR".to_owned(),
        });
    };
    let change = forge.read_change(pr).await?;
    if change.state == ChangeState::Merged && change.head.eq_ignore_ascii_case(given) {
        return Ok(Verdict::Reviewed(
            "a reformat step: its PR is merged at the agreed head".to_owned(),
        ));
    }
    let head = if given == "-" { &change.head } else { given };
    let blocked = |why: &str| {
        Ok(Verdict::Blocked {
            head: head.clone(),
            why: format!("{why}: run `reformat-check` and `reformat-record` on the step again"),
        })
    };
    let record = step.recheck.unwrap_or("");
    let matches: Vec<_> = rechecks(record, step.name, pr)
        .filter(|recheck| recheck.paths.is_empty())
        .collect();
    let same = |recheck: &&Recheck| recheck.head.eq_ignore_ascii_case(head);
    let Some(recheck) = matches.iter().find(same).or_else(|| matches.first()) else {
        return blocked("no recheck shows that it is the formatters' output");
    };
    let body = forge.read_issue(issue).await?.body;
    if parse_block(&body).map(|commands| instructions(&commands)) != Ok(recheck.commands.clone()) {
        return blocked("the issue's `reformat` block is not the one its recheck ran");
    }
    if change.base != recheck.target {
        return blocked("the PR's target is not the one its recheck read");
    }
    // A merged PR's merge base says nothing any more.
    if change.state != ChangeState::Merged && !based(forge, pr, &change, recheck).await? {
        return blocked("the PR's merge base is not the one its recheck started from");
    }
    if same(&recheck) {
        return Ok(Verdict::Reviewed(
            "a reformat step: its own recheck is its gate".to_owned(),
        ));
    }
    if same_change(forge, pr, &recheck.head, head).await? {
        return Ok(Verdict::Reviewed(format!(
            "a reformat step: its head makes the change its recheck found at {}",
            recheck.head
        )));
    }
    blocked(&format!(
        "its recheck was at {}, whose change this head doesn't make",
        recheck.head
    ))
}

/// Whether the merge base of the PR's own head is the one `recheck` started
/// from or, at another head than the recheck's, one that descends from it, as
/// a base update leaves: a target taken back past it brings its commits into
/// the change.
async fn based<F: RunForge + ?Sized>(
    forge: &F,
    pr: &str,
    change: &ChangeRequest,
    recheck: &Recheck,
) -> Result<bool, Failure> {
    let project = project_of(pr).unwrap_or_default();
    let base = if change.merge_base_head.as_ref() == Some(&change.head) {
        change.merge_base.clone()
    } else {
        forge
            .merge_base(project, &change.base, &change.head)
            .await?
    };
    let Some(base) = base else {
        return Ok(false);
    };
    if base.eq_ignore_ascii_case(&recheck.base) {
        return Ok(true);
    }
    if change.head.eq_ignore_ascii_case(&recheck.head) {
        return Ok(false);
    }
    let common = forge.merge_base(project, &recheck.base, &base).await?;
    Ok(common.is_some_and(|common| common.eq_ignore_ascii_case(&recheck.base)))
}

/// Where the files leave the gate.
enum Stage {
    Done(Verdict),
    Forge(Box<Local>),
}

/// Rules 4 to 7 on the files, and rule 8 where each head is the one read.
fn stage(step: &Step<'_>, heads: &[String]) -> Stage {
    let local = match Local::read(step) {
        Ok(local) => local,
        Err(why) => {
            return Stage::Done(Verdict::Blocked {
                head: heads.join(","),
                why,
            });
        }
    };
    let read = !(local.capped || local.past_after)
        && heads.len() == local.read.2.len()
        && heads
            .iter()
            .zip(&local.read.2)
            .all(|(head, read)| head.eq_ignore_ascii_case(read));
    let verified = local
        .decisions
        .iter()
        .any(|decision| decision.fix.is_some());
    if read && local.inputs.is_none() && !verified {
        let note = Decision::note(&local.decisions);
        return Stage::Done(Verdict::Reviewed(format!("{READ}{note}")));
    }
    Stage::Forge(Box::new(local))
}

/// How a step whose heads a review or check read passes.
const READ: &str = "its heads read by a review or check, nothing blocking open";

/// What rules 4 to 7 found, for rules 8 to 11.
#[derive(Debug)]
struct Local {
    capped: bool,
    /// Past the step's rounds after agreement: an after-agreement check
    /// merged or recorded exhausted.
    past_after: bool,
    /// The after-agreement record whose fix is the last fix, unread.
    unread: Option<String>,
    /// The newest round that read heads, its file, and the heads it read.
    read: (u32, String, Vec<String>),
    /// The heads a reviewer or checker read last, a conflict's own left out.
    seen: Vec<String>,
    /// What the newest round that read heads was asked, `None` for a round
    /// of an earlier larch.
    inputs: Option<Inputs>,
    /// The owner's decisions that close a blocking finding of the last list.
    decisions: Vec<Decision>,
}

/// What the heads to land are held to.
#[derive(Clone, Copy)]
struct Reading<'a> {
    /// Capped or past the rounds after agreement: the last fix counts, unread.
    unchecked: bool,
    read: &'a (u32, String, Vec<String>),
    seen: &'a [String],
}

/// Heads that make the change they are held to.
struct Held {
    /// Some head is not the very one it is held to.
    moved: bool,
    unread: Vec<Resolution>,
}

/// A decision of the owner's alone, in `decided-<round>.md`.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Decision {
    round: u32,
    number: u32,
    /// The fix its `fix:` line names, `None` for one of an earlier larch.
    fix: Option<String>,
}

impl Decision {
    /// Every decision of the step, the newest round's first.
    fn all(files: &Files) -> Vec<Self> {
        let mut rounds: Vec<(u32, &String)> = files
            .iter()
            .filter_map(|(name, text)| Some((numbered_file(name, "decided")?, text)))
            .collect();
        rounds.sort_unstable_by_key(|(round, _)| std::cmp::Reverse(*round));
        let mut all: Vec<Self> = Vec::new();
        for (round, text) in rounds {
            let from = all.len();
            for line in text.lines() {
                if let Some((number, _)) = numbered(line) {
                    all.push(Self {
                        round,
                        number,
                        fix: None,
                    });
                } else if let Some(fix) = line.strip_prefix("fix:")
                    && let Some(last) = all[from..].last_mut()
                {
                    last.fix.get_or_insert_with(|| fix.trim().to_owned());
                }
            }
        }
        all
    }

    /// The newest decision that closes finding `number` of round `last`'s
    /// list: one made on that list, or on a finding of the same origins.
    fn closing(files: &Files, last: u32, number: u32) -> Option<Self> {
        let origins = finding_origin::of(files, last, number);
        Self::all(files).into_iter().find(|decision| {
            if decision.round == last {
                return decision.number == number;
            }
            let of = finding_origin::of(files, decision.round, decision.number);
            matches!((&origins, of), (Some(open), Some(of)) if open.is_subset(&of))
        })
    }

    /// What the verdict says of the decisions whose last fix nothing verified.
    fn note(decisions: &[Self]) -> String {
        let mut note = String::new();
        for decision in decisions.iter().filter(|decision| decision.fix.is_none()) {
            let _ = write!(
                note,
                "; finding {} was decided in round {} by an earlier larch, its last fix not verified",
                decision.number, decision.round
            );
        }
        note
    }
}

/// A round number written in digits alone.
fn round_number(number: &str) -> Option<u32> {
    (!number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| number.parse().ok())
        .flatten()
}

/// The number of a compiled or merged `findings-<n>.md`.
#[must_use]
pub fn list_round(name: &str) -> Option<u32> {
    round_number(name.strip_prefix("findings-")?.strip_suffix(".md")?)
}

/// The round and reviewer of a reviewer's `findings-<n>-<reviewer>.md`.
#[must_use]
pub fn reviewer_file(name: &str) -> Option<(u32, &str)> {
    let rest = name.strip_prefix("findings-")?.strip_suffix(".md")?;
    let (number, reviewer) = rest.split_once('-')?;
    let round = round_number(number).filter(|_| !reviewer.is_empty())?;
    Some((round, reviewer))
}

fn reviewer_round(name: &str) -> Option<u32> {
    reviewer_file(name).map(|(round, _)| round)
}

/// The number of a `<kind>-<n>.md`.
pub(super) fn numbered_file(name: &str, kind: &str) -> Option<u32> {
    round_number(
        name.strip_prefix(kind)?
            .strip_prefix('-')?
            .strip_suffix(".md")?,
    )
}

/// The lines of a file before its first numbered finding heading.
fn preamble(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .take_while(|line| finding_heading(line).is_none())
}

/// The round an `exhausted-<m>.md` names: its `exhausted: <n>` line.
pub(super) fn exhausted_of(text: &str) -> Option<u32> {
    preamble(text).find_map(|line| line.strip_prefix("exhausted:")?.trim().parse().ok())
}

/// A file's one `heads:` line before its first finding: full commit ids, and
/// `-` for a merged PR's. `None` for none, two, or one of another form.
#[must_use]
pub fn heads_line(text: &str) -> Option<Vec<String>> {
    let mut lines = preamble(text).filter_map(|line| line.strip_prefix("heads:"));
    let line = lines.next().filter(|_| lines.next().is_none())?;
    let heads: Vec<String> = line.split(',').map(|head| head.trim().to_owned()).collect();
    let whole = |head: &String| head == "-" || is_full_id(&head.to_ascii_lowercase());
    heads.iter().all(whole).then_some(heads)
}

/// Whether a file gives its heads twice before its first finding, which
/// [`heads_line`] refuses.
#[must_use]
pub fn two_heads_lines(text: &str) -> bool {
    preamble(text)
        .filter(|line| line.starts_with("heads:"))
        .nth(1)
        .is_some()
}

/// [`heads_line`] of one head per PR.
#[must_use]
pub fn heads_of(text: &str, prs: usize) -> Option<Vec<String>> {
    heads_line(text).filter(|heads| heads.len() == prs)
}

/// The round `name` answers, holding `text`: a reviewer's file's, or a check's
/// merged file's.
fn answered(name: &str, text: &str) -> Option<u32> {
    reviewer_round(name)
        .or_else(|| list_round(name).filter(|_| is_check(text) || after_of(text).is_some()))
}

/// Each reviewer's and check's file of round `round`.
pub fn answers(files: &Files, round: u32) -> impl Iterator<Item = (&str, &str)> {
    files
        .iter()
        .map(|(name, text)| (name.as_str(), text.as_str()))
        .filter(move |(name, text)| answered(name, text) == Some(round))
}

/// Each finding of a findings file: its number, whether it blocks, its
/// heading, and the lines under it.
fn findings(text: &str) -> Vec<(u32, bool, &str, Vec<&str>)> {
    let mut items: Vec<(u32, bool, &str, Vec<&str>)> = Vec::new();
    for line in text.lines() {
        if let Some((number, blocking)) = finding_heading(line) {
            items.push((number, blocking, line, Vec::new()));
        } else if line.starts_with("## ") {
            // Any other heading ends the finding's section.
            items.push((0, false, line, Vec::new()));
        } else if let Some(last) = items.last_mut() {
            last.3.push(line);
        }
    }
    items.retain(|item| item.0 > 0);
    items
}

/// `## <m>. blocking: the job <name> failed`, exactly.
fn job_form(heading: &str, number: u32) -> bool {
    heading
        .strip_prefix(&format!("## {number}. blocking: the job "))
        .and_then(|rest| rest.strip_suffix(" failed"))
        .is_some_and(|name| !name.trim().is_empty())
}

/// A heading without the `(open after round <r>)` a check that held it open added.
fn before_open(heading: &str) -> &str {
    heading
        .split_once(" (open after round ")
        .map_or(heading, |(before, _)| before)
}

/// `## <m>. blocking: a conflict with …`.
fn conflict_form(heading: &str, number: u32) -> bool {
    heading.starts_with(&format!("## {number}. blocking: a conflict with "))
}

/// An answer to finding `number` in an answers file.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Answer {
    Fixed(String),
    Disputed,
    Other,
}

fn numbered(line: &str) -> Option<(u32, &str)> {
    let (number, rest) = line.strip_prefix("## ")?.split_once(". ")?;
    Some((number.parse().ok()?, rest))
}

/// The sha of a `fixed in <sha>` answer: its first word.
pub(super) fn first_word(text: &str) -> String {
    text.split(|character: char| character.is_whitespace() || character == ':')
        .next()
        .unwrap_or("")
        .to_owned()
}

/// Whether a sha is long enough, and hex, to name a commit.
pub(super) fn names_commit(sha: &str) -> bool {
    sha.len() >= SHORTEST_SHA && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn answer(text: &str, number: u32) -> Option<Answer> {
    text.lines().find_map(|line| {
        let (found, rest) = numbered(line)?;
        let disputed = rest.trim_end() == "disputed"
            || rest
                .strip_prefix("disputed")
                .is_some_and(|tail| tail.starts_with([':', ' ']));
        (found == number).then(|| match rest.strip_prefix("fixed in ") {
            Some(sha) => Answer::Fixed(first_word(sha)),
            None if disputed => Answer::Disputed,
            None => Answer::Other,
        })
    })
}

/// Every `## <m>. fixed in <sha>` of an answers file, in order.
fn fixes_of(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(numbered)
        .filter_map(|(_, rest)| rest.strip_prefix("fixed in "))
        .map(first_word)
        .collect()
}

impl Local {
    fn reading(&self) -> Reading<'_> {
        Reading {
            unchecked: self.capped || self.past_after,
            read: &self.read,
            seen: &self.seen,
        }
    }

    /// The heads a reviewer or checker read last.
    fn seen(files: &Files, rows: &[UsageRow], prs: usize) -> Option<Vec<String>> {
        // No round 0: no conflict's file stands in for a reading.
        Self::read_heads(files, rows, 0, prs)
            .ok()
            .map(|read| read.2)
    }

    /// Rules 4 to 7, then the heads the newest reading round read.
    fn read(step: &Step<'_>) -> Result<Self, String> {
        let files = step.files;
        let names: Vec<String> = files.keys().cloned().collect();
        let text = |name: &str| files.get(name).map(String::as_str);
        // Rule 4: a first review ran, and a call made it.
        let ran = review_rounds(&names, |name| files.get(name).cloned());
        let Some(&newest) = ran.last() else {
            let after = names.iter().any(|name| {
                numbered_file(name, "after").is_some()
                    || (list_round(name).is_some() && text(name).and_then(after_of).is_some())
            });
            return Err(if after {
                "no review round ran: only the check after agreement, which is no review".to_owned()
            } else {
                "no review round ran: no reviewer's findings-<n>-<reviewer>.md and no check's findings-<n>.md".to_owned()
            });
        };
        Self::call_made(step, &names)?;
        // Rule 5: the latest ordinary round is settled.
        if !files.contains_key(&format!("findings-{newest}.md")) {
            return Err(format!(
                "round {newest}'s review or check has no findings-{newest}.md, its compiled or merged list"
            ));
        }
        // Rule 7: every check after agreement ended.
        let (past_after, exhausted) = Self::after_ended(files, &names)?;
        // Rule 6: every blocking finding of the last round file has an
        // allowed disposition.
        let capped =
            cap_rounds(&names, |name| files.get(name).cloned(), step.migrated).len() >= REVIEW_CAP;
        let last = names
            .iter()
            .filter_map(|name| list_round(name))
            .max()
            .unwrap_or(newest);
        let (unread_fix, mut decisions) =
            Self::dispositions(files, &names, last, capped, past_after)?;
        // A later round's list hides no decision: each keeps its last fix.
        for decision in Decision::all(files) {
            if decision.fix.is_some() && !decisions.contains(&decision) {
                decisions.push(decision);
            }
        }
        let unread = exhausted.or_else(|| {
            unread_fix
                .then(|| format!("findings-{last}.md"))
                .filter(|name| text(name).and_then(after_of).is_some())
        });
        // Rule 8 and 11: the heads the newest reading round read.
        let rows = step.rows()?;
        let read = Self::read_heads(files, &rows, last, step.prs.len());
        // Every answer from the round read on says one set of heads.
        let mut rounds: Vec<u32> = files
            .iter()
            .filter_map(|(name, text)| answered(name, text))
            .collect();
        rounds.sort_unstable();
        rounds.dedup();
        let newest = read.as_ref().map_or(0, |read| read.0);
        let from = rounds.iter().rposition(|round| *round <= newest);
        for round in &rounds[from.unwrap_or(0)..] {
            inputs::read_in(files, *round, step.prs)?;
        }
        super::agreement::prove(step)?;
        let read = read?;
        let seen = Self::seen(files, &rows, step.prs.len()).unwrap_or_else(|| read.2.clone());
        let inputs = inputs::newest(files, read.0, step.prs)?;
        if let Some(inputs) = inputs.as_ref().filter(|inputs| inputs.step != step.name) {
            return Err(format!(
                "{} is step {}'s",
                Inputs::file(inputs.round),
                inputs.step
            ));
        }
        Ok(Self {
            capped,
            past_after,
            unread,
            read,
            seen,
            inputs,
            decisions,
        })
    }

    /// Rule 4's call: a review that either record of its calls says answered, or
    /// with no review row, a reviewer's session file.
    fn call_made(step: &Step<'_>, names: &[String]) -> Result<(), String> {
        let rows = step
            .rows()
            .map_err(|why| format!("no review call recorded: {why}"))?;
        if !super::agreement::answered_reviews(step.files, &rows)?.is_empty() {
            return Ok(());
        }
        let reviews: Vec<&str> = rows
            .iter()
            .filter(|row| row.role == Role::Review)
            .map(|row| row.status.as_str())
            .collect();
        if reviews.is_empty() {
            let session = names.iter().any(|name| {
                Cli::ALL
                    .iter()
                    .any(|cli| generation(cli.as_str(), name).is_some())
            });
            if !session {
                return Err(
                    "no review call recorded: no review row in cli-usage.tsv and no reviewer's session file"
                        .to_owned(),
                );
            }
        } else if !reviews
            .iter()
            .any(|status| matches!(*status, "ok" | "kept"))
        {
            return Err(format!(
                "no review call recorded: cli-usage.tsv's review calls ended {}, none ok or kept",
                reviews.join(",")
            ));
        }
        Ok(())
    }

    /// Rule 7: each `after-<m>.md` ended in a merged `findings-<m>.md` or an
    /// `exhausted-<m>.md` naming its round. Whether the step is past its
    /// rounds after agreement, and the newest exhausted record.
    fn after_ended(files: &Files, names: &[String]) -> Result<(bool, Option<String>), String> {
        let mut past = names.iter().any(|name| {
            list_round(name).is_some() && files.get(name).and_then(|text| after_of(text)).is_some()
        });
        let mut exhausted = None;
        for name in names {
            let Some(m) = numbered_file(name, "after") else {
                continue;
            };
            let Some(n) = after_of(&files[name]) else {
                return Err(format!("{name} names no round it checks"));
            };
            if files.contains_key(&format!("findings-{m}.md")) {
                continue;
            }
            if names.iter().any(|other| reviewer_round(other) == Some(m)) {
                return Err(format!(
                    "{name}'s check of round {n} has a checker's file and no findings-{m}.md"
                ));
            }
            let record = format!("exhausted-{m}.md");
            if files.get(&record).and_then(|text| exhausted_of(text)) == Some(n) {
                past = true;
                exhausted = Some(record);
                continue;
            }
            return Err(format!(
                "{name}'s check of round {n} was begun and not ended: no findings-{m}.md and no {record} naming round {n}"
            ));
        }
        Ok((past, exhausted))
    }

    /// Whether round `round`'s file is a conflict's with no check begun: no
    /// triage, no reviewer's file and no after-agreement check of it, and
    /// every finding a conflict's.
    fn conflict_unchecked(files: &Files, names: &[String], round: u32) -> bool {
        let Some(text) = files.get(&format!("findings-{round}.md")) else {
            return false;
        };
        let items = findings(text);
        !items.is_empty()
            && items
                .iter()
                .all(|(number, blocking, heading, _)| *blocking && conflict_form(heading, *number))
            && !files.contains_key(&format!("triage-{round}.md"))
            && !names.iter().any(|name| reviewer_round(name) == Some(round))
            && !names.iter().any(|name| {
                numbered_file(name, "after").is_some() && after_of(&files[name]) == Some(round)
            })
    }

    /// Rule 6 on `findings-<last>.md`. Whether a blocking finding was left
    /// to a fix with no check after it, and the decisions that close one.
    fn dispositions(
        files: &Files,
        names: &[String],
        last: u32,
        capped: bool,
        past_after: bool,
    ) -> Result<(bool, Vec<Decision>), String> {
        let name = format!("findings-{last}.md");
        let mut decisions = Vec::new();
        let Some(text) = files.get(&name) else {
            return Ok((false, decisions));
        };
        let after = after_of(text);
        let ordinary_check = is_check(text) && after.is_none();
        let conflict = Self::conflict_unchecked(files, names, last);
        let at_cap = (capped && !ordinary_check) || past_after || conflict;
        // A check after agreement holds its round's fix open: only a new
        // fix, in its own answers file, answers it.
        let answers_name = format!("answers-{last}.md");
        let answers = files.get(&answers_name);
        let mut unread = false;
        for (number, blocking, heading, section) in findings(text) {
            if !blocking {
                continue;
            }
            if let Some(decision) = Decision::closing(files, last, number) {
                decisions.push(decision);
                continue;
            }
            let given = answers.and_then(|text| answer(text, number));
            let settled = section.iter().any(|line| line.starts_with("settled:"));
            if job_form(heading, number) && !settled && given == Some(Answer::Disputed) {
                continue;
            }
            let blocks = format!("finding {number} of {name} blocks");
            if ordinary_check {
                return Err(format!(
                    "{blocks}, and no decided-{last}.md decides it: a check's open finding is decided or it blocks, even answered fixed"
                ));
            }
            match given {
                Some(Answer::Fixed(_)) if at_cap => unread = true,
                Some(Answer::Fixed(_)) => {
                    return Err(format!(
                        "{blocks}, and its fix in {answers_name} has no check: within the step's review rounds a fix is checked"
                    ));
                }
                Some(Answer::Disputed) => {
                    return Err(format!(
                        "{blocks}, and {answers_name} disputes it: only a red job's finding in the job form, with no settled: line, may be disputed"
                    ));
                }
                _ if at_cap => {
                    return Err(format!(
                        "{blocks}, and nothing decides it or answers it fixed in {answers_name}"
                    ));
                }
                _ => {
                    return Err(format!(
                        "{blocks}, and nothing decides it, and no check settled its fix"
                    ));
                }
            }
        }
        Ok((unread, decisions))
    }

    /// The newest round whose reviewer or check file has a `heads:` line of
    /// one head per PR, a review's only while no newer call of its reviewer
    /// failed; a conflict's round past it with no check begun gives
    /// its own file's heads, the agreed ones it resolved.
    fn read_heads(
        files: &Files,
        rows: &[UsageRow],
        last: u32,
        prs: usize,
    ) -> Result<(u32, String, Vec<String>), String> {
        let mut read: Option<(u32, String, Vec<String>)> = None;
        let failed = |round, reviewer: &str| {
            let calls = Calls::ended(files, round).with_reviews(rows, round);
            !calls.stands(reviewer)
        };
        for (name, text) in files {
            let round = match (reviewer_file(name), list_round(name)) {
                // A substitute's check fills the part of one whose calls failed.
                (Some((round, reviewer)), _) if !is_check(text) && failed(round, reviewer) => {
                    continue;
                }
                (Some((round, _)), _) => round,
                (None, Some(round)) if is_check(text) || after_of(text).is_some() => round,
                _ => continue,
            };
            let Some(heads) = heads_of(text, prs) else {
                continue;
            };
            // The check's merged file before its checkers' files.
            let better = read.as_ref().is_none_or(|(have, file, _)| {
                round > *have
                    || (round == *have && list_round(name).is_some() && list_round(file).is_none())
            });
            if better {
                read = Some((round, name.clone(), heads));
            }
        }
        let names: Vec<String> = files.keys().cloned().collect();
        if Self::conflict_unchecked(files, &names, last)
            && read.as_ref().is_none_or(|(round, _, _)| last > *round)
        {
            let name = format!("findings-{last}.md");
            if let Some(heads) = heads_of(&files[&name], prs) {
                read = Some((last, name, heads));
            }
        }
        read.ok_or_else(|| {
            format!(
                "no review or check read the step's heads: no reviewer's or check's file has a heads: line of {prs} heads"
            )
        })
    }
}

/// One fix of an answers file.
#[derive(Clone, Debug)]
struct Fix {
    round: u32,
    file: String,
    id: String,
}

/// The gate's forge work.
struct Gate<'a, F: RunForge + ?Sized> {
    forge: &'a F,
    step: &'a Step<'a>,
    /// The heads to land, a merged PR's read from the forge.
    heads: Vec<String>,
    changes: BTreeMap<String, ChangeRequest>,
}

impl<F: RunForge + ?Sized> Gate<'_, F> {
    fn blocked(&self, why: String) -> Verdict {
        Verdict::Blocked {
            head: self.heads.join(","),
            why,
        }
    }

    async fn change(&mut self, pr: &str) -> Result<ChangeRequest, Failure> {
        if let Some(change) = self.changes.get(pr) {
            return Ok(change.clone());
        }
        let change = self.forge.read_change(pr).await?;
        self.changes.insert(pr.to_owned(), change.clone());
        Ok(change)
    }

    /// A PR read as merged, or landed as `-`, that is not the merged PR read,
    /// or one retargeted since its reading.
    async fn unread_target(&mut self, local: &Local) -> Result<Option<(String, String)>, Failure> {
        let prs = self.step.prs;
        for (index, pr) in prs.iter().enumerate() {
            let dash = local.read.2[index] == "-";
            if !dash && self.step.heads[index] != "-" {
                continue;
            }
            let change = self.change(pr).await?;
            if change.state != ChangeState::Merged {
                return Ok(Some((self.heads.join(","), format!("{pr} is not merged"))));
            }
            let read = local.inputs.as_ref().map(|inputs| &inputs.prs[index]);
            if let Some(read) = read.filter(|read| read.merged && !read.same_merge(&change)) {
                let why = format!(
                    "{pr} was read as merged at {}, and the forge has {}",
                    read.merge_commit,
                    change.merge_commit.as_deref().unwrap_or("no merge commit")
                );
                return Ok(Some((self.heads.join(","), why)));
            }
        }
        let Some(inputs) = &local.inputs else {
            return Ok(None);
        };
        for pr in prs {
            self.change(pr).await?;
        }
        let moved = inputs::retargeted(self.forge, inputs, &self.changes).await?;
        Ok(moved.map(|pr| {
            let index = prs.iter().position(|item| *item == pr).unwrap_or_default();
            (self.heads[index].clone(), format!("{pr} retargeted"))
        }))
    }

    /// The targets and the owner's decisions, then the heads: what else than
    /// an unread resolution blocks the step is the inner error, as [`Self::hold`]'s.
    async fn checked(&mut self, local: &Local) -> Result<Result<Held, (String, String)>, Failure> {
        if let Some(blocked) = self.unread_target(local).await? {
            return Ok(Err(blocked));
        }
        for decision in &local.decisions {
            if let Err(why) = self.decided(decision).await? {
                return Ok(Err((self.heads.join(","), why)));
            }
        }
        self.hold(&local.reading()).await
    }

    /// Rules 8 to 11.
    async fn accept(&mut self, local: &Local) -> Result<Verdict, Failure> {
        let read_file = &local.read.1;
        let prs = self.step.prs;
        let held = match self.checked(local).await? {
            Ok(held) => held,
            Err((head, why)) => return Ok(Verdict::Blocked { head, why }),
        };
        if !held.unread.is_empty() {
            let whys: Vec<String> = held
                .unread
                .iter()
                .map(|item| item.why(&prs[item.index]))
                .collect();
            return Ok(self.blocked(whys.join("; ")));
        }
        let how = match &local.unread {
            Some(record) => {
                format!("past its review rounds after agreement ({record}): its last fix unchecked")
            }
            None if local.capped => format!("its {REVIEW_CAP} review rounds ran, the cap"),
            None if held.moved => format!("its heads make the change of those {read_file} read"),
            None => READ.to_owned(),
        };
        let note = Decision::note(&local.decisions);
        Ok(Verdict::Reviewed(format!("{how}{note}")))
    }

    /// Rules 8 to 11 on the heads: whether each makes the change it is held
    /// to, and what a merge of the target resolved by hand leaves unread. The
    /// inner error is the head that doesn't, or the step's heads, and why.
    async fn hold(
        &mut self,
        reading: &Reading<'_>,
    ) -> Result<Result<Held, (String, String)>, Failure> {
        let (read_round, read_file, read_heads) = reading.read;
        let prs = self.step.prs;
        let mut targets: Vec<(String, String, bool)> = read_heads
            .iter()
            .map(|head| (head.clone(), read_file.clone(), false))
            .collect();
        if reading.unchecked {
            let fixes = match self.fixes(*read_round) {
                Ok(fixes) => fixes,
                Err(why) => return Ok(Err((self.heads.join(","), why))),
            };
            let mut bound: Vec<Vec<Fix>> = vec![Vec::new(); prs.len()];
            for (fix, sha) in fixes {
                match self.bind(&fix, &sha).await? {
                    Ok((index, id)) => bound[index].push(Fix { id, ..fix }),
                    Err(why) => return Ok(Err((self.heads.join(","), why))),
                }
            }
            for (index, fixes) in bound.iter().enumerate() {
                if fixes.is_empty() {
                    continue;
                }
                match self.last_fix(&prs[index], fixes).await? {
                    Some(last) => targets[index] = (last.id.clone(), last.file.clone(), true),
                    None => {
                        return Ok(Err((
                            self.heads.join(","),
                            format!(
                                "no fix of {} holds every other: {}",
                                prs[index],
                                fixes
                                    .iter()
                                    .map(|fix| fix.id.as_str())
                                    .collect::<Vec<_>>()
                                    .join(",")
                            ),
                        )));
                    }
                }
            }
        }
        let step_prs: Vec<StepPr> = prs
            .iter()
            .zip(&targets)
            .map(|(pr, (target, _, _))| StepPr {
                change: pr.clone(),
                reviewed: target.clone(),
            })
            .collect();
        let mut moved = false;
        for (index, pr) in prs.iter().enumerate() {
            let (target, file, fixed) = &targets[index];
            let landed = self.heads[index].clone();
            if target == "-" || landed.eq_ignore_ascii_case(target) {
                continue;
            }
            moved = true;
            let same = if prs.len() == 1 {
                same_change(self.forge, pr, target, &landed).await?
            } else {
                stack_change(self.forge, &step_prs, pr, target, &landed).await?
                    != StackResult::Differs
            };
            let same = same || (reading.unchecked && self.merged_onto(pr, target, &landed).await?);
            if !same {
                let stack = if prs.len() > 1 {
                    ", nor that of a stack's PR merged into it"
                } else {
                    ""
                };
                let why = if *fixed {
                    format!(
                        "{file} fixed {pr} at {target}, the last fix, whose change {landed} doesn't make{stack}: a push after the last fix"
                    )
                } else {
                    format!(
                        "{file} read {pr} at {target}, whose change {landed} doesn't make{stack}"
                    )
                };
                return Ok(Err((landed, why)));
            }
        }
        let mut unread = Vec::new();
        if reading.unchecked {
            for (index, seen) in reading.seen.iter().enumerate() {
                // Holding a merged PR's keeps nothing out, and no check reads it.
                if seen == "-" || self.change(&prs[index]).await?.state == ChangeState::Merged {
                    continue;
                }
                let merges = self.hand_merges(index, seen).await?;
                if !merges.is_empty() {
                    unread.push(Resolution { index, merges });
                }
            }
        }
        Ok(Ok(Held { moved, unread }))
    }

    /// The target merge that commit `id` of `own` is: its one parent of the
    /// PR's own (the first where the target holds them all), and the other.
    async fn target_merge(
        &self,
        project: &str,
        own: &[String],
        id: &str,
    ) -> Result<Option<HandMerge>, Failure> {
        let parents = self.forge.commit(project, id).await?.parents;
        let [first, second] = parents.as_slice() else {
            return Ok(None);
        };
        let (parent, target) = match (own.contains(first), own.contains(second)) {
            (true, true) => return Ok(None),
            (false, true) => (second, first),
            _ => (first, second),
        };
        Ok(Some(HandMerge {
            id: id.to_owned(),
            parent: parent.clone(),
            target: target.clone(),
        }))
    }

    /// Whether `head` is `target`'s change with nothing past it but merges of
    /// the PR's target, however resolved.
    async fn merged_onto(&mut self, pr: &str, target: &str, head: &str) -> Result<bool, Failure> {
        let project = project_of(pr).unwrap_or_default();
        let from = self.base_of(pr).await?;
        let own = self.forge.commits_between(project, &from, head).await?;
        let mut at = head.to_owned();
        while own.contains(&at)
            && let Some(merge) = self.target_merge(project, &own, &at).await?
        {
            if same_change(self.forge, pr, target, &merge.parent).await? {
                return Ok(true);
            }
            at = merge.parent;
        }
        Ok(false)
    }

    /// The merges of PR `index`'s target past `seen`, the head last read,
    /// whose result is not what git makes, the oldest first.
    async fn hand_merges(&mut self, index: usize, seen: &str) -> Result<Vec<HandMerge>, Failure> {
        let pr = &self.step.prs[index];
        let head = self.heads[index].clone();
        if head.eq_ignore_ascii_case(seen) {
            return Ok(Vec::new());
        }
        let project = project_of(pr).unwrap_or_default();
        let from = self.base_of(pr).await?;
        let own = self.forge.commits_between(project, &from, &head).await?;
        let past = self.forge.commits_between(project, seen, &head).await?;
        let mut merges: Vec<HandMerge> = Vec::new();
        for id in own.iter().filter(|id| past.contains(id)) {
            let Some(merge) = self.target_merge(project, &own, id).await? else {
                continue;
            };
            if same_change(self.forge, pr, &merge.parent, id).await? {
                continue;
            }
            let mut at = merges.len();
            for (place, other) in merges.iter().enumerate() {
                if self.within(project, id, &other.id).await? {
                    at = place;
                    break;
                }
            }
            merges.insert(at, merge);
        }
        Ok(merges)
    }

    /// Hold a decision to its last fix: the one its files still give, in the
    /// repair of its PR, and in the head to land.
    async fn decided(&mut self, decision: &Decision) -> Result<Result<(), String>, Failure> {
        let Some(recorded) = &decision.fix else {
            return Ok(Ok(()));
        };
        let (round, number) = (decision.round, decision.number);
        let name = format!("decided-{round}.md");
        let step = self.step;
        let fix = match caps::last_fix(step.files, round, number, step.migrated) {
            Ok(fix) => fix,
            Err(why) => return Ok(Err(format!("{name} decides finding {number}, and {why}"))),
        };
        let (index, id) = match self.repair(&fix).await? {
            Ok(found) => found,
            Err(why) => return Ok(Err(format!("{name} decides finding {number}, and {why}"))),
        };
        if *recorded != format!("{id} {}", step.prs[index]) {
            return Ok(Err(format!(
                "{name} decides finding {number} by the fix {recorded}, and answers-{}.md gives {id}",
                fix.round
            )));
        }
        Ok(Ok(()))
    }

    /// The PR and full id of a finding's last fix: a commit of that PR past
    /// the head the finding was kept at, in the head to land and in the one
    /// its check read, and no merge of the target alone.
    async fn repair(&mut self, last: &LastFix) -> Result<Result<(usize, String), String>, Failure> {
        let prs = self.step.prs;
        let file = format!("answers-{}.md", last.round);
        let checked = last.checked.as_ref();
        if last.before.len() != prs.len() || checked.is_some_and(|heads| heads.len() != prs.len()) {
            return Ok(Err(format!(
                "the rounds of the fix of {file} read other PRs than the step's"
            )));
        }
        let record = match inputs::of_round(self.step.files, last.round) {
            Ok(record) => record,
            Err(why) => return Ok(Err(why)),
        };
        if let Some(why) = record.and_then(|record| record.asked_of(prs).err()) {
            return Ok(Err(why));
        }
        let of = |id: &str| Fix {
            round: last.round,
            file: file.clone(),
            id: id.to_owned(),
        };
        let (index, id) = match self.bind(&of(""), &last.sha).await? {
            Ok(found) => found,
            Err(why) => return Ok(Err(why)),
        };
        let pr = &prs[index];
        let project = project_of(pr).unwrap_or_default().to_owned();
        let fault = |why: &str| Ok(Err(format!("fix {id} of {file} {why}")));
        let landed = self.heads[index].clone();
        // A merged PR's commits may be in its target: its head's history tells.
        let its = if self.change(pr).await?.state == ChangeState::Merged {
            self.within(&project, &id, &landed).await?
        } else {
            let from = self.base_of(pr).await?;
            let commits = self.forge.commits_between(&project, &from, &landed).await?;
            commits.contains(&id)
        };
        let fix = of(&id);
        if !its && !self.holds(pr, &project, &of(&landed), &fix).await? {
            return fault(&format!("is no commit of {pr} at {landed}"));
        }
        let before = &last.before[index];
        if before == "-" {
            return fault(&format!("is of {pr}, merged before the finding was kept"));
        }
        // Its change under another commit id was there as much.
        if self.within(&project, &id, before).await?
            || self.repeats(pr, &project, before, &id).await?
        {
            return fault(&format!(
                "was in {pr} at {before} already, where the finding was kept"
            ));
        }
        if self.merges_alone(pr, &project, &id).await? {
            return fault(&format!(
                "only merges the target of {pr} into it, which repairs nothing: name the commit that makes the fix"
            ));
        }
        if let Some(checked) = checked.map(|heads| &heads[index])
            && checked != "-"
            && !self.within(&project, &id, checked).await?
            && !self.holds(pr, &project, &of(checked), &fix).await?
        {
            return fault(&format!("was not in {checked}, which its check read"));
        }
        Ok(Ok((index, id)))
    }

    /// Whether commit `id` only merges the PR's target into it: such a merge
    /// whose parent of the PR's own makes its change too.
    async fn merges_alone(&mut self, pr: &str, project: &str, id: &str) -> Result<bool, Failure> {
        match self.target_parent(pr, project, id).await? {
            Some(parent) => same_change(self.forge, pr, &parent, id).await,
            None => Ok(false),
        }
    }

    /// The parent of the PR's own of a merge `id` of its target, however
    /// resolved: the one parent that the target lacks, first or not, or the
    /// first where the target holds them all. `None` for any other commit.
    async fn target_parent(
        &mut self,
        pr: &str,
        project: &str,
        id: &str,
    ) -> Result<Option<String>, Failure> {
        let parents = self.forge.commit(project, id).await?.parents;
        if parents.len() < 2 {
            return Ok(None);
        }
        let from = self.base_of(pr).await?;
        let commits = self.forge.commits_between(project, &from, id).await?;
        let mut own = parents.iter().filter(|parent| commits.contains(parent));
        Ok(match (own.next(), own.next()) {
            (Some(parent), None) => Some(parent.clone()),
            (None, _) => Some(parents[0].clone()),
            _ => None,
        })
    }

    /// Whether commit `id` is `head` or in its history.
    async fn within(&self, project: &str, id: &str, head: &str) -> Result<bool, Failure> {
        let base = self.forge.merge_base(project, id, head).await?;
        Ok(id == head || base.as_deref() == Some(id))
    }

    /// What a PR's commits are counted from: its target, or a merged one's
    /// recorded base.
    async fn base_of(&mut self, pr: &str) -> Result<String, Failure> {
        let change = self.change(pr).await?;
        if change.state == ChangeState::Merged {
            return change.base_commit.ok_or_else(|| {
                Failure::new(
                    FailureKind::Other,
                    format!("merged {pr} has no recorded base commit"),
                )
            });
        }
        Ok(change.base)
    }

    /// Rule 10's fixes: each `fixed in <sha>` of every `answers-<k>.md` with
    /// `k` at or past the newest read round, a sha named twice once, by the
    /// first file. A sha too short to name a commit refuses.
    fn fixes(&self, read_round: u32) -> Result<Vec<(Fix, String)>, String> {
        let mut rounds: Vec<(u32, &String)> = self
            .step
            .files
            .keys()
            .filter_map(|name| numbered_file(name, "answers").map(|round| (round, name)))
            .filter(|(round, _)| *round >= read_round)
            .collect();
        rounds.sort();
        let mut seen: Vec<String> = Vec::new();
        let mut fixes = Vec::new();
        for (round, file) in rounds {
            for sha in fixes_of(&self.step.files[file]) {
                // Compared as text, never as numbers.
                let sha = sha.to_ascii_lowercase();
                if seen.contains(&sha) {
                    continue;
                }
                if !names_commit(&sha) {
                    return Err(format!(
                        "fix {sha} of {file} is no sha of {SHORTEST_SHA} or more hex characters: its commit can't be told"
                    ));
                }
                seen.push(sha.clone());
                fixes.push((
                    Fix {
                        round,
                        file: file.clone(),
                        id: String::new(),
                    },
                    sha,
                ));
            }
        }
        Ok(fixes)
    }

    /// Bind a fix to its PR, and its sha to the forge's full id: a step of
    /// one PR, that PR; else of the step's PRs the forge lists for the
    /// commit, the one no other sits under.
    async fn bind(
        &mut self,
        fix: &Fix,
        sha: &str,
    ) -> Result<Result<(usize, String), String>, Failure> {
        let prs = self.step.prs;
        let mut projects: Vec<&str> = Vec::new();
        for pr in prs {
            if let Some(project) = project_of(pr)
                && !projects.contains(&project)
            {
                projects.push(project);
            }
        }
        let mut id = None;
        let mut listed: Vec<usize> = Vec::new();
        for project in projects {
            let commit = match self.forge.commit(project, sha).await {
                Ok(commit) => commit,
                Err(failure) if failure.kind == FailureKind::NotFound => continue,
                Err(failure) => return Err(failure),
            };
            if !commit.id.to_ascii_lowercase().starts_with(sha) {
                return Err(Failure::new(
                    FailureKind::Other,
                    format!("the forge answered commit {} for {sha}", commit.id),
                ));
            }
            if prs.len() == 1 {
                return Ok(Ok((0, commit.id)));
            }
            let changes = self.forge.commit_changes(project, &commit.id).await?;
            for (index, pr) in prs.iter().enumerate() {
                if changes.contains(pr) && !listed.contains(&index) {
                    listed.push(index);
                }
            }
            id.get_or_insert(commit.id);
        }
        let file = &fix.file;
        let Some(id) = id else {
            return Ok(Err(format!(
                "fix {sha} of {file}: its PR can't be told: no project of the step has the commit"
            )));
        };
        let mut lowest = Vec::new();
        for &index in &listed {
            let this = self.change(&prs[index]).await?;
            let project = project_of(&prs[index]);
            let mut under = false;
            for &other in &listed {
                if other == index {
                    continue;
                }
                // Its target project and branch is another's source project
                // and branch, never by branch names alone.
                let that = self.change(&prs[other]).await?;
                if that.source_project.as_deref() == project && that.branch == this.base {
                    under = true;
                }
            }
            if !under {
                lowest.push(index);
            }
        }
        Ok(match lowest.as_slice() {
            [index] => Ok((*index, id)),
            [] => Err(format!(
                "fix {sha} of {file}: its PR can't be told: the forge lists none of the step's PRs for {id}"
            )),
            several => Err(format!(
                "fix {sha} of {file}: its PR can't be told: it is in {}, none under the others",
                several
                    .iter()
                    .map(|index| prs[*index].as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            )),
        })
    }

    /// A PR's last fix: the one every other is an ancestor of, or that a
    /// later round's fix holds rebased unchanged.
    async fn last_fix<'f>(
        &mut self,
        pr: &str,
        fixes: &'f [Fix],
    ) -> Result<Option<&'f Fix>, Failure> {
        let project = project_of(pr).unwrap_or_default().to_owned();
        'candidates: for last in fixes.iter().rev() {
            for other in fixes {
                if other.id == last.id {
                    continue;
                }
                let base = self.forge.merge_base(&project, &other.id, &last.id).await?;
                if base.as_deref() == Some(other.id.as_str()) {
                    continue;
                }
                if last.round > other.round && self.holds(pr, &project, last, other).await? {
                    continue;
                }
                continue 'candidates;
            }
            return Ok(Some(last));
        }
        Ok(None)
    }

    /// Whether `later`'s history holds `earlier` rebased unchanged: a commit
    /// that makes `earlier`'s change, on a parent that makes the change of
    /// `earlier`'s parent. A commit with no parent is never the same.
    async fn holds(
        &mut self,
        pr: &str,
        project: &str,
        later: &Fix,
        earlier: &Fix,
    ) -> Result<bool, Failure> {
        let from = self.base_of(pr).await?;
        let commits = self
            .forge
            .commits_between(project, &from, &later.id)
            .await?;
        let pairs = commits
            .into_iter()
            .map(|commit| (earlier.id.clone(), commit))
            .collect();
        self.rebased(pr, project, pairs).await
    }

    /// Whether commit `id` is one of the PR's commits up to `head` rebased
    /// unchanged. The comparison reads a rebase forward only, onto a newer
    /// target, so each commit is compared both ways: either of the two may
    /// stand on the newer one.
    async fn repeats(
        &mut self,
        pr: &str,
        project: &str,
        head: &str,
        id: &str,
    ) -> Result<bool, Failure> {
        let from = self.base_of(pr).await?;
        let commits = self.forge.commits_between(project, &from, head).await?;
        let id = id.to_owned();
        let onto = commits.iter().map(|commit| (commit.clone(), id.clone()));
        let back = commits.iter().map(|commit| (id.clone(), commit.clone()));
        self.rebased(pr, project, onto.chain(back).collect()).await
    }

    /// Whether some pair's second commit is its first rebased unchanged: it
    /// makes the first's change, on a parent that makes the change of the
    /// first's parent.
    async fn rebased(
        &self,
        pr: &str,
        project: &str,
        mut pairs: Vec<(String, String)>,
    ) -> Result<bool, Failure> {
        while let Some(index) = first_same(self.forge, pr, &pairs).await? {
            let (first, second) = &pairs[index];
            let under = self.forge.commit(project, first).await?.parents;
            let beneath = self.forge.commit(project, second).await?.parents;
            if let (Some(under), Some(beneath)) = (under.first(), beneath.first())
                && same_change(self.forge, pr, under, beneath).await?
            {
                return Ok(true);
            }
            pairs.drain(..=index);
        }
        Ok(false)
    }
}
