//! What an anomaly entry says about the issue it was filed as.

use crate::{
    forge::{EpicChildRef, Forge},
    gitlab::GitLabHost,
    implement_epic::{
        records::{Anomaly, parse_anomalies},
        table::is_issue_ref,
    },
};

/// The issue an anomaly was filed as.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FiledIssue {
    pub reference: String,
    /// The reference or the URL, as the record has it.
    pub written: String,
    /// The host of the URL the record gives; `None` for a bare reference,
    /// which names none.
    pub host: Option<String>,
}

/// The issue a word names: a reference, or an issue's URL on either forge,
/// written as its reference.
fn issue_named(word: &str) -> Option<FiledIssue> {
    let word = word
        .trim_start_matches(['(', '<', '`'])
        .trim_end_matches([')', '>', '`', '.', ',', ';', ':']);
    if is_issue_ref(word) {
        return Some(FiledIssue {
            reference: word.to_owned(),
            written: word.to_owned(),
            host: None,
        });
    }
    let url = word.split(['?']).next().unwrap_or(word);
    if let Ok(issue) = EpicChildRef::parse_web_url(url, &Forge::GitHub) {
        return Some(FiledIssue {
            reference: issue.to_string(),
            written: word.to_owned(),
            host: Some("github.com".to_owned()),
        });
    }
    let host = url.strip_prefix("https://")?.split('/').next()?;
    let host = GitLabHost::parse(host).ok()?;
    let forge = Forge::GitLab(host.clone());
    EpicChildRef::parse_web_url(url, &forge)
        .ok()
        .map(|issue| FiledIssue {
            reference: issue.to_string(),
            written: word.to_owned(),
            host: Some(host.to_string()),
        })
}

/// The issue one entry was filed as, if its record names one.
#[must_use]
pub fn filed_issue(anomaly: &Anomaly) -> Option<FiledIssue> {
    if anomaly.filed.starts_with('-') {
        return None;
    }
    anomaly.filed.split_whitespace().find_map(issue_named)
}

/// `anomalies.tsv`'s `filed`, `state` and `why` of one entry, `state` being
/// that of the issue it was filed as.
#[must_use]
pub fn filed_cells(anomaly: &Anomaly, state: &str) -> [String; 3] {
    let dash = || "-".to_owned();
    let value = anomaly.filed.as_str();
    if value.is_empty() {
        return ["?".to_owned(), dash(), "no Filed as: line".to_owned()];
    }
    if let Some(why) = value.strip_prefix('-') {
        return [dash(), dash(), why.trim().to_owned()];
    }
    filed_issue(anomaly).map_or_else(
        || {
            [
                "?".to_owned(),
                dash(),
                format!("Filed as: {value}, no issue named"),
            ]
        },
        |issue| [issue.reference, state.to_owned(), dash()],
    )
}

/// The words a session wrote before its first `A<n>.` entry, as entries `-1`,
/// `-2` and so on.
///
/// Each line is one, or each list item with the indented lines and the deeper
/// items under it. A `Filed as:` line belongs to the words above it.
#[must_use]
pub fn free_words(text: &str) -> Vec<Anomaly> {
    let mut entries: Vec<Anomaly> = Vec::new();
    // How far the last entry's list mark is indented, for a list item.
    let mut item: Option<usize> = None;
    let words = text
        .lines()
        .take_while(|line| parse_anomalies(line).0.is_empty())
        .filter(|line| !line.trim().is_empty());
    for line in words {
        let said = line.trim();
        let indent = line.len() - line.trim_start().len();
        let listed = ["- ", "* ", "+ "]
            .iter()
            .find_map(|mark| said.strip_prefix(mark));
        if let Some(last) = entries.last_mut() {
            if let Some(filed) = said.strip_prefix("Filed as:") {
                filed.trim().clone_into(&mut last.filed);
                continue;
            }
            let within = listed.is_none() || item.is_some_and(|item| indent > item);
            if indent > 0 && within {
                last.what.push(' ');
                last.what.push_str(said);
                continue;
            }
        }
        item = listed.map(|_| indent);
        entries.push(Anomaly {
            entry: format!("-{}", entries.len() + 1),
            what: listed.unwrap_or(said).trim().to_owned(),
            ..Anomaly::default()
        });
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::{Anomaly, filed_cells, free_words};

    #[test]
    fn free_words_are_a_row_a_line_or_list_item() {
        let text = "One line\nAnother\n\n- An item\n  goes on\n\n  and on\n  Filed as: acme/app#3\n* Last\nA1. first\nstray\n";
        let shown: Vec<[String; 3]> = free_words(text)
            .into_iter()
            .map(|entry| [entry.entry, entry.what, entry.filed])
            .collect();
        assert_eq!(
            shown,
            [
                ["-1", "One line", ""],
                ["-2", "Another", ""],
                ["-3", "An item goes on and on", "acme/app#3"],
                ["-4", "Last", ""],
            ]
        );
        assert_eq!(free_words("A1. first\nstray\n"), []);
    }

    #[test]
    fn indented_siblings_are_entries_of_their_own() {
        let shown = |text: &str| -> Vec<[String; 2]> {
            free_words(text)
                .into_iter()
                .map(|entry| [entry.what, entry.filed])
                .collect()
        };
        let items = "  - One\n    - its part\n    Filed as: acme/app#3\n  - Two\n    goes on\n    Filed as: acme/app#4\n";
        let own = [
            ["One - its part".to_owned(), "acme/app#3".to_owned()],
            ["Two goes on".to_owned(), "acme/app#4".to_owned()],
        ];
        assert_eq!(shown(items), own);
        let under_a_line = shown(&format!("Seen:\n{items}"));
        assert_eq!(under_a_line[0], ["Seen:", ""]);
        assert_eq!(under_a_line[1..], own);
    }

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
            assert_eq!(filed_cells(&anomaly, "?"), [filed, state, why], "{value}");
        }
    }
}
