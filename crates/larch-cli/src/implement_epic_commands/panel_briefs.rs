//! Protocol 2's reviewers' and fixer's briefs (#9192): what `brief` adds for
//! `--role review|discuss|check`, a reviewer CLI's brief that the owner hands
//! to `review-cli --brief`, and for the fixer past the limit.
//!
//! A reviewer CLI's brief is described `<step> <role> <reviewer>` and written
//! to `brief-<role>-<reviewer>-<round>.md`. Each of these briefs gets the
//! issue's URL and one line per PR (branch, target branch and head, `-` for
//! a merged one) from the forge, the step's note line, left out with no note
//! and no context, and under a path limit a recheck proved the paths rule.

use super::{BriefArgs, Run, binding::with_forge, restricting};
use larch_core::implement_epic::{
    brief::{self, Role},
    clone::parse_prs,
    forge::{ChangeRequest, ChangeState, Issue},
    panel_pins::Cli,
    rounds,
    table::Step,
};
use std::{collections::BTreeMap, path::Path};

/// What a protocol-2 reviewer's or fixer's brief adds to the built-ins.
#[derive(Default)]
pub(super) struct Panel {
    /// A reviewer CLI's description, `<step> <role> <reviewer>`.
    pub description: Option<String>,
    /// A reviewer CLI's brief's file name in the step directory.
    pub file: Option<String>,
    /// Values that take the built-ins' place, or add to them.
    pub values: BTreeMap<&'static str, String>,
    /// The PRs the brief lists, as the forge has them.
    pub changes: Vec<ChangeRequest>,
}

/// The extras of a protocol-2 brief for `role`, none for any other brief.
///
/// # Errors
/// Refuses `--role discuss` under protocol 1, `--reviewer` outside a protocol-2 review, discussion or check;
/// such a brief without `--reviewer` or `--number`, or with a reviewer that
/// is no panel CLI; a discussion with no thread; a check whose round is not
/// reserved yet; and a step with no issue or no PR, or one the forge cannot
/// read.
pub(super) fn panel(
    args: &BriefArgs,
    (run, step): (&Run, &Step),
    (dir, names): (&Path, &[String]),
    (role, protocol): (Role, u8),
    template: &str,
    context: Option<&str>,
    set: &BTreeMap<String, String>,
) -> Result<Panel, String> {
    if role == Role::Discuss && protocol != 2 {
        return Err("brief --role discuss is protocol 2's".to_owned());
    }
    let ours = protocol == 2 && (role.is_panel() || role == Role::Fixer);
    if args.reviewer.is_some() && !(ours && role.is_panel()) {
        return Err(
            "brief --reviewer is protocol 2's, for --role review, discuss or check".to_owned(),
        );
    }
    if !ours {
        return Ok(Panel::default());
    }
    let mut values = BTreeMap::new();
    let (description, file) = if role.is_panel() {
        let word = role.word();
        let reviewer = args
            .reviewer
            .as_deref()
            .ok_or_else(|| format!("a protocol-2 {word} brief needs --reviewer <cli>"))?;
        if Cli::parse(reviewer).is_none() {
            return Err(format!(
                "--reviewer `{reviewer}` is none of codex, cursor, opus and fable"
            ));
        }
        let number = args
            .number
            .ok_or_else(|| format!("a protocol-2 {word} brief needs --number <round>"))?;
        let (round, file_round) = match role {
            Role::Discuss => {
                let round = format!("{number}-{}", discussion_round(dir, number)?);
                (round.clone(), round)
            }
            Role::Checker => {
                let next = check_round(names, number)?;
                values.insert("next", next.to_string());
                (number.to_string(), next.to_string())
            }
            _ => (number.to_string(), number.to_string()),
        };
        values.insert("round", round);
        (
            Some(brief::panel_description(&args.step, role, reviewer)),
            Some(format!("brief-{word}-{reviewer}-{file_round}.md")),
        )
    } else {
        (None, None)
    };
    values.insert("note_line", brief::panel_note_line(&step.note, context));
    let mut paths = Vec::new();
    let changes = if template.contains("{{pr_lines}}") || template.contains("{{issue_url}}") {
        let (issue, lines, read) = forge_lines(run, step, set.get("prs").map(String::as_str))?;
        values.insert("issue_url", issue.url);
        values.insert("pr_lines", lines);
        let fixes = (role == Role::Fixer).then_some(args.number.unwrap_or(1));
        paths = restricting::limit(dir, &step.name, (&issue.body, &read), fixes)?;
        read
    } else {
        Vec::new()
    };
    values.insert(
        "reformat_line",
        brief::reformat_line(role, &step.note, &paths),
    );
    Ok(Panel {
        description,
        file,
        values,
        changes,
    })
}

/// The discussion round `k` of review round `number`: 2 once the owner has
/// written its thread `discuss-<n>-2.md`, else 1 with `discuss-<n>-1.md`.
///
/// # Errors
/// Refuses a round with no thread.
fn discussion_round(dir: &Path, number: u32) -> Result<u32, String> {
    for k in [2, 1] {
        if dir.join(format!("discuss-{number}-{k}.md")).is_file() {
            return Ok(k);
        }
    }
    Err(format!(
        "write the thread {} before a vote's brief",
        dir.join(format!("discuss-{number}-1.md")).display()
    ))
}

/// A check's own round: the step's largest round file or reservation, which
/// the owner reserves with `round-review` (or `round`, after agreement)
/// before the brief.
///
/// # Errors
/// Refuses one not past the round of the findings checked.
fn check_round(names: &[String], number: u32) -> Result<u32, String> {
    let reserved = rounds::next_round_any(names.iter().map(String::as_str)).saturating_sub(1);
    if reserved > number {
        Ok(reserved)
    } else {
        Err(format!(
            "reserve the check's round with round-review before its brief: no round past {number} is reserved"
        ))
    }
}

/// The step's issue's URL, read from the forge: protocol 2's owner brief's
/// `{{issue_url}}` (#9207).
///
/// # Errors
/// Refuses a step with no issue, and an issue the forge cannot read.
pub(super) fn issue_url(run: &Run, step: &Step) -> Result<String, String> {
    let issue = step
        .issue
        .clone()
        .ok_or_else(|| format!("step {} has no issue", step.name))?;
    with_forge(&run.epic(), async |forge, _| {
        Ok(forge
            .read_issue(&issue)
            .await
            .map_err(|error| format!("cannot read {issue}: {error}"))?
            .url)
    })
}

/// The issue, `{{pr_lines}}` and the PRs, read from the forge: they are
/// `--set prs`'s, else the step's.
///
/// # Errors
/// Refuses a step with no issue or no PR, a malformed `--set prs`, and an
/// issue or PR the forge cannot read.
fn forge_lines(
    run: &Run,
    step: &Step,
    set: Option<&str>,
) -> Result<(Issue, String, Vec<ChangeRequest>), String> {
    let issue = step
        .issue
        .clone()
        .ok_or_else(|| format!("step {} has no issue", step.name))?;
    with_forge(&run.epic(), async |forge, _| {
        let prs = match set {
            Some(text) => parse_prs(text, forge.kind())?,
            None => step.mr.clone(),
        };
        if prs.is_empty() {
            return Err(format!(
                "step {} lists no PR: pass --set prs=<PR>[,<PR>...]",
                step.name
            ));
        }
        let issue = forge
            .read_issue(&issue)
            .await
            .map_err(|error| format!("cannot read {issue}: {error}"))?;
        let mut lines = Vec::with_capacity(prs.len());
        let mut changes = Vec::with_capacity(prs.len());
        for pr in &prs {
            let change = forge
                .read_change(pr)
                .await
                .map_err(|error| format!("cannot read {pr}: {error}"))?;
            let head = (change.state != ChangeState::Merged).then_some(change.head.as_str());
            lines.push(brief::pr_line(pr, &change.branch, &change.base, head));
            changes.push(change);
        }
        Ok((issue, lines.join("\n"), changes))
    })
}
