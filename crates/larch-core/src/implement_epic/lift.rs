//! An issue's approvals-lift section (#9201).
//!
//! The marked section says the issue's PR may merge without the approval its
//! project requires; the filing marker must follow it; and the predicate
//! says whether a PR's project honours it.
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

/// How the `kept` note opens, before its reason.
const KEPT_OPENING: &str =
    "Its PR needs a person's approval to merge: larch keeps this project's requirement (";

/// The one-line note for a project whose requirement is `kept <why>`.
#[must_use]
pub fn kept_note(why: &str) -> String {
    format!("{KEPT_OPENING}{why}).\n")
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

/// What `/issue --approvals-lift` and `/epic --approvals-lift` add to each
/// issue they file, read back from `lift-section`'s output: nothing for
/// `none`, the one-line note for `kept`, the section for `lift`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Addition {
    None,
    Kept(String),
    Lift(String),
}

impl Addition {
    /// Read `lift-section`'s output.
    ///
    /// # Errors
    /// Text that is none of the three outputs.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.trim().is_empty() {
            return Ok(Self::None);
        }
        let text = text.trim_end_matches('\n');
        if text.starts_with(HEADING)
            && text.ends_with(LIFT_MARKER)
            && text.matches(LIFT_MARKER).count() == 1
        {
            return Ok(Self::Lift(text.to_owned()));
        }
        if !text.contains('\n') && text.starts_with(KEPT_OPENING) && text.ends_with(").") {
            return Ok(Self::Kept(text.to_owned()));
        }
        Err("the approvals-lift text is not `lift-section` output".to_owned())
    }

    /// The requirement it came from: `none`, `kept` or `lift`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Kept(_) => "kept",
            Self::Lift(_) => "lift",
        }
    }

    /// What follows a body that `skill`'s filing `run` files as item `key`:
    /// the note, or the section and its filing marker; `None` for `none`.
    ///
    /// # Errors
    /// A `run` or `key` that is not a single token.
    pub fn tail(&self, skill: &str, run: &str, key: &str) -> Result<Option<String>, String> {
        match self {
            Self::None => Ok(None),
            Self::Kept(note) => Ok(Some(note.clone())),
            Self::Lift(section) => filed_by(skill, run, key)
                .map(|marker| Some(format!("{section}\n{marker}")))
                .ok_or_else(|| format!("`{run}` or `{key}` is no single token")),
        }
    }

    /// `body`, then a blank line and the [`Addition::tail`], with no trailing
    /// newline; `body` unchanged for `none`.
    ///
    /// # Errors
    /// As [`Addition::tail`].
    pub fn apply(&self, body: &str, skill: &str, run: &str, key: &str) -> Result<String, String> {
        Ok(self.tail(skill, run, key)?.map_or_else(
            || body.to_owned(),
            |tail| format!("{}\n\n{tail}", body.trim_end_matches('\n')),
        ))
    }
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

/// Whether `issue`'s lift section, read live, is honoured for a PR in `pr_project`.
///
/// It is when the markers hold, and the author and every editor of the body
/// are at `Maintain` or above in `pr_project`. Any read that fails is `not
/// honoured`.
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
