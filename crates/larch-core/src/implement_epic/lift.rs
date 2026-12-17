//! An issue's approvals-lift section (#9201): the marked section that says
//! the issue's PR may merge without the approval its project requires, the
//! filing marker that must follow it, and the predicate that says whether a
//! PR's project honours it.
//!
//! A marker alone proves nothing, since anyone who can edit an issue can
//! paste one. A section is honoured only when the issue's author and every
//! account that ever edited its body are at `Maintain` or above in the PR's
//! project: such accounts could change the approval rules anyway.

use super::forge::{AccessTier, Account, ForgeKind, Owed, Requirement, RunForge};

/// The lift section's own marker, its last line.
pub const LIFT_MARKER: &str = "<!-- larch:approvals-lift -->";

/// The skills that may write a filing marker.
pub const FILING_SKILLS: [&str; 3] = ["issue", "epic", "implement-epic"];

/// The heading that opens the section.
pub const HEADING: &str = "## Merging without an approval";

/// The forge's sentence: how the merge without an approval is made there.
#[must_use]
pub const fn forge_sentence(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => {
            "It is merged by an admin merge of that PR at that head; nothing in the repository's settings changes."
        }
        ForgeKind::GitLab => {
            "The requirement's settings are lifted for that merge, then restored and read back; if a run is stopped in that window, the next run restores them."
        }
    }
}

/// The section for a project whose requirement on `branch` is `lift <owed>`.
#[must_use]
pub fn section(kind: ForgeKind, branch: &str, owed: &[Owed]) -> String {
    let what = owed
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "{HEADING}\n\nThis project requires an approval to merge into `{branch}`: {what}.\n\n\
         The run that merges this issue's PR may merge it without one, for that merge alone, \
         once the PR is green and reviewed to agreement, at its agreed head.\n{}\n\n{LIFT_MARKER}\n",
        forge_sentence(kind)
    )
}

/// The one-line note for a project whose requirement is `kept <why>`.
#[must_use]
pub fn kept_note(why: &str) -> String {
    format!(
        "Its PR needs a person's approval to merge: larch keeps this project's requirement ({why}).\n"
    )
}

/// What `lift-section` prints for a requirement on `branch`: nothing for
/// `none`, the kept note, or the section.
#[must_use]
pub fn text_for(kind: ForgeKind, branch: &str, requirement: &Requirement) -> String {
    match requirement {
        Requirement::None => String::new(),
        Requirement::Kept(why) => kept_note(&why.to_string()),
        Requirement::Lift(owed) => section(kind, branch, owed),
    }
}

/// The filing marker `<!-- larch:filed-by <skill> <run> <key> -->`; `None`
/// when the skill is not one that files, or `run` or `key` is not a single
/// token.
#[must_use]
pub fn filed_by(skill: &str, run: &str, key: &str) -> Option<String> {
    let token = |value: &str| !value.is_empty() && !value.chars().any(char::is_whitespace);
    (FILING_SKILLS.contains(&skill) && token(run) && token(key))
        .then(|| format!("<!-- larch:filed-by {skill} {run} {key} -->"))
}

/// Whether `line` is a filing marker.
fn is_filing_marker(line: &str) -> bool {
    let Some(inner) = line
        .trim_end_matches('\r')
        .strip_prefix("<!-- larch:filed-by ")
        .and_then(|rest| rest.strip_suffix(" -->"))
    else {
        return false;
    };
    let parts: Vec<&str> = inner.split(' ').collect();
    matches!(parts.as_slice(), [skill, run, key]
        if FILING_SKILLS.contains(skill) && !run.is_empty() && !key.is_empty())
}

/// Why a body's markers do not hold, or `None` when they do: the body has
/// the lift marker, and a filing marker line after the first one.
#[must_use]
pub fn markers_missing(issue: &str, body: &str) -> Option<String> {
    let Some(at) = body.find(LIFT_MARKER) else {
        return Some(format!("{issue} has no approvals-lift section"));
    };
    let after = &body[at + LIFT_MARKER.len()..];
    if after.lines().skip(1).any(is_filing_marker) {
        None
    } else {
        Some(format!(
            "{issue}'s approvals-lift section has no filing marker after it"
        ))
    }
}

/// Whether an issue's lift section is honoured for a PR in `pr_project`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Honoured {
    Honoured,
    NotHonoured(String),
}

impl std::fmt::Display for Honoured {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Honoured => formatter.write_str("honoured"),
            Self::NotHonoured(why) => write!(formatter, "not honoured: {why}"),
        }
    }
}

/// Whether `account` is at `Maintain` or above in `project`; `Err` names
/// the read that failed.
async fn maintains(forge: &dyn RunForge, project: &str, account: &Account) -> Result<bool, String> {
    forge
        .access_level(project, account)
        .await
        .map(|tier| tier >= AccessTier::Maintain)
        .map_err(|_| format!("can't read {}'s access in {project}", account.login))
}

/// Read `issue` live and say whether its lift section is honoured for a PR
/// in `pr_project`: the markers hold, and the author and every editor of
/// the body are at `Maintain` or above in `pr_project`. Any read that fails
/// is `not honoured`.
pub async fn lift_section_honoured(
    forge: &dyn RunForge,
    issue: &str,
    pr_project: &str,
) -> Honoured {
    match check(forge, issue, pr_project).await {
        Ok(()) => Honoured::Honoured,
        Err(why) => Honoured::NotHonoured(why),
    }
}

async fn check(forge: &dyn RunForge, issue: &str, pr_project: &str) -> Result<(), String> {
    let view = forge
        .read_issue(issue)
        .await
        .map_err(|_| format!("can't read {issue}"))?;
    if let Some(why) = markers_missing(issue, &view.body) {
        return Err(why);
    }
    let author = view
        .author
        .ok_or_else(|| format!("can't read {issue}'s author"))?;
    if !maintains(forge, pr_project, &author).await? {
        return Err(format!(
            "{issue}'s author, {}, is below Maintain in {pr_project}",
            author.login
        ));
    }
    let editors = forge
        .issue_editors(issue)
        .await
        .map_err(|_| format!("can't read {issue}'s edit history"))?;
    for editor in editors {
        if !maintains(forge, pr_project, &editor).await? {
            return Err(format!(
                "{issue}'s description was changed by {}, below Maintain in {pr_project}",
                editor.login
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
