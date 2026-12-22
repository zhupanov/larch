//! What an anomaly entry says about the issue it was filed as.

use crate::{
    forge::{EpicChildRef, Forge},
    gitlab::GitLabHost,
    implement_epic::{audit::Anomaly, table::is_issue_ref},
};

/// The issue a word names: a reference, or an issue's URL on either forge,
/// written as its reference.
fn issue_named(word: &str) -> Option<String> {
    let word = word
        .trim_start_matches(['(', '<', '`'])
        .trim_end_matches([')', '>', '`', '.', ',', ';', ':']);
    if is_issue_ref(word) {
        return Some(word.to_owned());
    }
    let url = word.split(['?']).next().unwrap_or(word);
    if let Ok(issue) = EpicChildRef::parse_web_url(url, &Forge::GitHub) {
        return Some(issue.to_string());
    }
    let host = url.strip_prefix("https://")?.split('/').next()?;
    let forge = Forge::GitLab(GitLabHost::parse(host).ok()?);
    EpicChildRef::parse_web_url(url, &forge)
        .ok()
        .map(|issue| issue.to_string())
}

/// `anomalies.tsv`'s `filed`, `state` and `why` of one entry.
#[must_use]
pub fn filed_cells(anomaly: &Anomaly) -> [String; 3] {
    let dash = || "-".to_owned();
    let value = anomaly.filed.as_str();
    if value.is_empty() {
        return ["?".to_owned(), dash(), "no Filed as: line".to_owned()];
    }
    if let Some(why) = value.strip_prefix('-') {
        return [dash(), dash(), why.trim().to_owned()];
    }
    value.split_whitespace().find_map(issue_named).map_or_else(
        || {
            [
                "?".to_owned(),
                dash(),
                format!("Filed as: {value}, no issue named"),
            ]
        },
        |issue| [issue, "?".to_owned(), dash()],
    )
}

#[cfg(test)]
mod tests {
    use super::{Anomaly, filed_cells};

    #[test]
    fn each_filed_value_gives_its_issue_or_why() {
        for (value, filed, state, why) in [
            ("acme/app#12", "acme/app#12", "?", "-"),
            ("acme/sub/app#7 (again)", "acme/sub/app#7", "?", "-"),
            (
                "https://github.com/acme/app/issues/12",
                "acme/app#12",
                "?",
                "-",
            ),
            (
                "https://gitlab.example.com/acme/sub/app/-/issues/7.",
                "acme/sub/app#7",
                "?",
                "-",
            ),
            (
                "- SKILL_BUGS_REPO is not set",
                "-",
                "-",
                "SKILL_BUGS_REPO is not set",
            ),
            ("-", "-", "-", ""),
            ("", "?", "-", "no Filed as: line"),
            ("later", "?", "-", "Filed as: later, no issue named"),
        ] {
            let anomaly = Anomaly {
                filed: value.to_owned(),
                ..Anomaly::default()
            };
            assert_eq!(filed_cells(&anomaly), [filed, state, why], "{value}");
        }
    }
}
