//! `found` under protocol 2 (#9206): what a run finds is filed against a
//! step or `none`, with labels, blockers, a merge order and a step name; its
//! found row records the date, and a child-limit refusal is marked once.

use super::{
    FoundArgs, Outcome, Run, Verb, approvals::lift_text, checkpoint::unadopt, steps::question_reads,
};
use larch_core::implement_epic::{
    forge::{FailureKind, ForgeKind, RunForge},
    found::{
        FoundKind, NewStep, check_against, check_cell, check_new_step, filed_row, labels_for,
        new_step, step_name,
    },
    lift::{Honoured, LIFT_MARKER, filed_by, lift_section_honoured},
    ops::add_step,
    sync::NotChild,
    table::{ADOPT_CHILD_LIMIT, StateTable, Step, WaitingKind, list, project_of},
    utc_now,
};

/// What the checks before filing settled.
struct Checked {
    against: String,
    new: NewStep,
    /// The issue to comment on: `--issue`, or a retry's step's issue.
    target: Option<String>,
}

/// File or comment, add the step, write the found row, and adopt the issue.
/// The exit status is 0 once the issue is filed, even when adoption failed.
///
/// # Errors
/// Refuses, filing nothing, what the checks refuse; fails on a forge error
/// before the issue is filed.
pub async fn file_found(
    forge: &dyn RunForge,
    run: &Run,
    args: &FoundArgs,
    kind: FoundKind,
    body: &str,
) -> Verb {
    let mut table = run.table()?;
    let checked = check(forge, &table, args, kind).await?;
    // A person step's row is written after the issue and the step.
    if kind == FoundKind::Person {
        question_reads(run)?;
    }
    let (line, issue) = file(forge, run, args, kind, body, checked.target.as_deref()).await?;
    let mut lines = vec![line];
    if let Some(step) = table.sharing(&issue).first() {
        lines.push(format!("already\t{}\t{}", step.name, step.state));
    } else {
        let name = match &checked.new.name {
            Some(name) => name.clone(),
            None => step_name(kind, &issue, &table)?,
        };
        add_step(
            &mut table,
            new_step(kind, Some(&issue), &name, &checked.new),
            true,
        )?;
        run.save_table(&table)?;
        if kind == FoundKind::Person {
            hold(run, &name, args)?;
        }
        lines.push(format!("added\t{name}"));
    }
    let mut rows = run.found()?;
    if !rows.iter().any(|row| row.issue == issue) {
        let date = utc_now().chars().take(10).collect::<String>();
        rows.push(filed_row(&issue, &args.step, &checked.against, &date));
        run.save_found(&rows)?;
    }
    lines.extend(adopt(forge, run, &issue, &args.step).await?);
    Ok(Outcome::ok(lines))
}

/// The checks before anything is filed, each a refusal that files nothing.
async fn check(
    forge: &dyn RunForge,
    table: &StateTable,
    args: &FoundArgs,
    kind: FoundKind,
) -> Result<Checked, String> {
    if args.bug_of.is_some() {
        return Err("`--bug-of` is protocol 1's; protocol 2 takes `--against`".to_owned());
    }
    for (option, value) in [
        ("kind", Some(&args.kind)),
        ("step", Some(&args.step)),
        ("project", Some(&args.project)),
        ("title", Some(&args.title)),
        ("against", args.against.as_ref()),
        ("labels", args.labels.as_ref()),
        ("name", args.name.as_ref()),
        ("blocked-by", args.blocked_by.as_ref()),
        ("merge-after", args.merge_after.as_ref()),
        ("holds", args.holds.as_ref()),
    ] {
        if let Some(value) = value {
            check_cell(option, value)?;
        }
    }
    let against = check_against(args.against.as_deref(), table)?;
    if args.step != "-" && table.get(&args.step).is_none() {
        return Err(format!("no step `{}`", args.step));
    }
    let new = NewStep {
        name: args.name.clone(),
        blocked_by: list(args.blocked_by.as_deref().unwrap_or("-")),
        merge_after: list(args.merge_after.as_deref().unwrap_or("-")),
    };
    check_new_step(kind, &new, table)?;
    let mut target = match args.issue {
        Some(number) => Some(named_issue(forge, args, number).await?),
        None => None,
    };
    if let Some(step) = args.name.as_deref().and_then(|name| table.get(name)) {
        let retried = retried_issue(forge, step, args).await?.ok_or_else(|| {
            format!(
                "`--name` `{}` is already a step, and its issue is no open issue of `{}` titled `--title`",
                step.name, args.project
            )
        })?;
        if target.as_ref().is_some_and(|issue| *issue != retried) {
            return Err(format!(
                "`--issue` names another issue than step `{}`'s {retried}",
                step.name
            ));
        }
        target = Some(retried);
    }
    Ok(Checked {
        against,
        new,
        target,
    })
}

/// `--issue <number>`: an open issue of `--project` titled exactly `--title`.
async fn named_issue(
    forge: &dyn RunForge,
    args: &FoundArgs,
    number: u64,
) -> Result<String, String> {
    let reference = format!("{}#{number}", args.project);
    let issue = forge
        .read_issue(&reference)
        .await
        .map_err(|error| format!("`--issue` {reference}: {error}"))?;
    if !issue.open {
        return Err(format!("`--issue` {reference} is closed"));
    }
    if issue.title != args.title {
        return Err(format!("`--issue` {reference} is not titled `--title`"));
    }
    Ok(reference)
}

/// A retry: `step`'s issue, when it is in `--project`, open, and titled
/// exactly `--title`, read from the forge.
async fn retried_issue(
    forge: &dyn RunForge,
    step: &Step,
    args: &FoundArgs,
) -> Result<Option<String>, String> {
    let Some(reference) = step
        .issue
        .as_deref()
        .filter(|issue| project_of(issue) == Some(args.project.as_str()))
    else {
        return Ok(None);
    };
    let issue = forge
        .read_issue(reference)
        .await
        .map_err(|error| format!("step `{}`'s {reference}: {error}", step.name))?;
    Ok((issue.open && issue.title == args.title).then(|| reference.to_owned()))
}

/// Comment on `target`, or on an open issue of `--project` titled exactly
/// `--title`, else file a new issue with the labels. Returns the first line
/// and the issue.
async fn file(
    forge: &dyn RunForge,
    run: &Run,
    args: &FoundArgs,
    kind: FoundKind,
    body: &str,
    target: Option<&str>,
) -> Result<(String, String), String> {
    let target = match target {
        Some(issue) => Some(issue.to_owned()),
        None => forge
            .find_open_issue(&args.project, &args.title)
            .await
            .map_err(|error| error.to_string())?,
    };
    if let Some(issue) = target {
        let id = forge
            .post_comment(&issue, body)
            .await
            .map_err(|error| error.to_string())?;
        let anchor = match forge.kind() {
            ForgeKind::GitHub => format!("#issuecomment-{id}"),
            ForgeKind::GitLab => format!("#note_{id}"),
        };
        let url = issue_url(forge, &issue).await;
        let url = if url == "-" { url } else { url + &anchor };
        return Ok((format!("commented\t{issue}\t{url}"), issue));
    }
    let labels = labels_for(kind, &list(args.labels.as_deref().unwrap_or("-")));
    let (body, note) = lift_body(forge, &run.epic(), &args.step, &args.project, body).await;
    if let Some(note) = note {
        eprintln!("{note}");
    }
    let issue = forge
        .create_issue(&args.project, &args.title, &body, &labels)
        .await
        .map_err(|error| error.to_string())?;
    let url = issue_url(forge, &issue).await;
    Ok((format!("filed\t{issue}\t{url}"), issue))
}

/// The body of a new issue `found` files in `project` (#9201): `body`, a
/// blank line, the approvals-lift section and its filing marker, when the
/// project's requirement is `lift` and some child of `epic` in `project` is
/// honoured for a PR there; else `body` as given. The note is the stderr
/// line for a body filed as given when the requirement is neither `none`
/// nor `kept`: no honoured child, or a failed read.
pub(super) async fn lift_body(
    forge: &dyn RunForge,
    epic: &str,
    step: &str,
    project: &str,
    body: &str,
) -> (String, Option<String>) {
    let as_given = |why: String| {
        (
            body.to_owned(),
            Some(format!(
                "found: no approvals-lift section in the new issue: {why}"
            )),
        )
    };
    let section = match lift_text(forge, project).await {
        Ok(text) if text.contains(LIFT_MARKER) => text,
        Ok(_) => return (body.to_owned(), None),
        Err(why) => return as_given(why),
    };
    let Some(marker) = filed_by("implement-epic", epic, step) else {
        return as_given(format!("`{epic}` or `{step}` is no single token"));
    };
    let Ok(children) = forge.epic_children(epic).await else {
        return as_given(format!("can't read {epic}'s children"));
    };
    for child in children
        .iter()
        .filter(|child| project_of(&child.reference) == Some(project))
    {
        if lift_section_honoured(forge, &child.reference, project).await == Honoured::Honoured {
            let body = format!("{}\n\n{section}{marker}\n", body.trim_end_matches('\n'));
            return (body, None);
        }
    }
    as_given(format!(
        "no child of {epic} in {project} carries an honoured approvals-lift section"
    ))
}

/// The issue's page, or `-` when it cannot be read: the issue is filed, so a
/// failed read never fails `found`.
async fn issue_url(forge: &dyn RunForge, issue: &str) -> String {
    forge
        .read_issue(issue)
        .await
        .map_or_else(|_| "-".to_owned(), |issue| issue.url)
}

/// Put a person step on the waiting list, holding `--holds`.
fn hold(run: &Run, name: &str, args: &FoundArgs) -> Result<(), String> {
    let holds = list(args.holds.as_deref().unwrap_or("-"));
    super::waitlist::add_row(run, WaitingKind::Person, name, &holds, &args.title).map(drop)
}

/// Make the issue a child of the epic, clearing an earlier child-limit
/// mark. A child-limit or another-parent refusal of an issue that is already
/// a child counts as adoption (#9473). A child-limit refusal of one that is
/// no child yet marks `adopt` and the epic once; any other failure leaves
/// `adopt` at `-` for child sync to try again, and asks nothing.
///
/// # Errors
/// Fails when the found rows cannot be read or saved.
pub(super) async fn adopt(
    forge: &dyn RunForge,
    run: &Run,
    issue: &str,
    found_in: &str,
) -> Result<Option<String>, String> {
    let epic = run.epic();
    let why = match forge.add_child(&epic, issue).await {
        Ok(()) => return adopted(run, issue).map(|()| None),
        Err(why) if NotChild::of(why.kind).is_some() => match a_child(forge, &epic, issue).await {
            Ok(true) => return adopted(run, issue).map(|()| None),
            Ok(false) if why.kind == FailureKind::ChildLimit => {
                match unadopt(forge, run, &epic, issue, NotChild::ChildLimit).await? {
                    None => return Ok(Some(format!("adopt\t{issue}\t{ADOPT_CHILD_LIMIT}"))),
                    Some(error) => error,
                }
            }
            Ok(false) => why.to_string(),
            Err(error) => error,
        },
        Err(why) => why.to_string(),
    };
    Ok(Some(format!(
        "differs\t{found_in}\t{issue}\tnot adopted: {why}"
    )))
}

/// Clear the child-limit mark of `issue`'s found row, which an earlier
/// `found` set, now that the issue is a child.
fn adopted(run: &Run, issue: &str) -> Result<(), String> {
    let mut found = run.found()?;
    let mut changed = false;
    for row in found
        .iter_mut()
        .filter(|row| row.issue == issue && row.child_limit)
    {
        row.child_limit = false;
        changed = true;
    }
    if changed {
        run.save_found(&found)
    } else {
        Ok(())
    }
}

/// Whether `issue` is already a child of `epic`, which a forge may refuse
/// to add twice.
pub(super) async fn a_child(forge: &dyn RunForge, epic: &str, issue: &str) -> Result<bool, String> {
    Ok(forge
        .epic_children(epic)
        .await
        .map_err(|error| error.to_string())?
        .iter()
        .any(|child| child.reference == issue))
}
