//! Pure GitLab rules: version support, draft titles, quick-action safety,
//! status selection, and head-pipeline matching.

use super::model::{GitLabMergeRequestVersion, GitLabPipeline, GitLabStatus};
use std::{error::Error, fmt};

/// The minimum supported GitLab: work-item epics are generally available from 18.1.
pub const MINIMUM_GITLAB_VERSION: (u32, u32) = (18, 1);

/// A parsed `GET version` answer such as `18.1.2-ee`.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct GitLabVersion {
    pub major: u32,
    pub minor: u32,
}

impl GitLabVersion {
    /// Parse the leading `major.minor` of a GitLab version string.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.trim().split(['.', '-', '+']);
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        Some(Self { major, minor })
    }

    /// Return whether this version is at least [`MINIMUM_GITLAB_VERSION`].
    #[must_use]
    pub const fn is_supported(self) -> bool {
        self.major > MINIMUM_GITLAB_VERSION.0
            || (self.major == MINIMUM_GITLAB_VERSION.0 && self.minor >= MINIMUM_GITLAB_VERSION.1)
    }
}

const DRAFT_PREFIXES: [&str; 3] = ["draft:", "[draft]", "(draft)"];

/// Return whether a merge request title marks a draft (`Draft:`, `[Draft]`, `(Draft)`, any case).
#[must_use]
pub fn is_draft_title(title: &str) -> bool {
    draft_prefix_len(title).is_some()
}

/// Return the title without its draft prefix, as marking the merge request ready would.
#[must_use]
pub fn ready_title(title: &str) -> &str {
    draft_prefix_len(title).map_or(title, |length| title[length..].trim_start())
}

fn draft_prefix_len(title: &str) -> Option<usize> {
    let trimmed = title.trim_start();
    let offset = title.len() - trimmed.len();
    DRAFT_PREFIXES.iter().find_map(|prefix| {
        trimmed
            .get(..prefix.len())
            .filter(|head| head.eq_ignore_ascii_case(prefix))
            .map(|_| offset + prefix.len())
    })
}

/// Return the 1-based number of the first line that starts a quick action
/// (`/merge`, `/close`, ...) outside a code fence, if any.
///
/// GitLab executes such a line in a note or description, so larch never posts one.
#[must_use]
pub fn unfenced_quick_action_line(body: &str) -> Option<usize> {
    let mut fence: Option<(u8, usize)> = None;
    for (index, line) in body.lines().enumerate() {
        let trimmed = line.trim_start();
        // A fence indented four or more columns is an indented code line, not a fence.
        let fence_line = (line.len() - trimmed.len() < 4)
            .then(|| fence_marker(trimmed))
            .flatten();
        if let Some((marker, length)) = fence_line {
            match fence {
                None => fence = Some((marker, length)),
                Some((open, open_length))
                    if open == marker
                        && length >= open_length
                        && trimmed[length..].trim().is_empty() =>
                {
                    fence = None;
                }
                Some(_) => {}
            }
            continue;
        }
        if fence.is_none() && trimmed.starts_with('/') {
            return Some(index + 1);
        }
    }
    None
}

/// Wrap text larch did not write in a code fence longer than any fence inside it,
/// so none of its lines can run as a quick action.
#[must_use]
pub fn fence_untrusted(text: &str) -> String {
    let longest = text
        .lines()
        .filter_map(|line| fence_marker(line.trim_start()))
        .filter(|(marker, _)| *marker == b'`')
        .map(|(_, length)| length)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let body = text.strip_suffix('\n').unwrap_or(text);
    format!("{fence}text\n{body}\n{fence}")
}

fn fence_marker(line: &str) -> Option<(u8, usize)> {
    let marker = *line.as_bytes().first()?;
    if marker != b'`' && marker != b'~' {
        return None;
    }
    let length = line.bytes().take_while(|byte| *byte == marker).count();
    (length >= 3).then_some((marker, length))
}

/// A configured status name matched no status the group lists.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabStatusNotFound {
    pub wanted: String,
    pub found: Vec<String>,
}

impl fmt::Display for GitLabStatusNotFound {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "GitLab status `{}` is not defined; the group lists: {}",
            self.wanted,
            self.found.join(", ")
        )
    }
}

impl Error for GitLabStatusNotFound {}

/// Select a configured status by name, ignoring case. Groups can replace the
/// default statuses, so names come from configuration, never fixed constants.
///
/// # Errors
/// Names every status found when none matches.
pub fn select_status<'a>(
    statuses: &'a [GitLabStatus],
    wanted: &str,
) -> Result<&'a GitLabStatus, GitLabStatusNotFound> {
    statuses
        .iter()
        .find(|status| status.name.eq_ignore_ascii_case(wanted.trim()))
        .ok_or_else(|| GitLabStatusNotFound {
            wanted: wanted.trim().to_owned(),
            found: statuses.iter().map(|status| status.name.clone()).collect(),
        })
}

/// Where a project's CI configuration comes from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitLabCiConfigSource {
    /// A file in the repository; a pipeline comes only when it exists at the commit.
    RepositoryFile(String),
    /// A remote or other-project configuration, or Auto DevOps: CI is always configured.
    External,
}

impl GitLabCiConfigSource {
    /// Classify `ci_config_path` (empty means `.gitlab-ci.yml`) and Auto DevOps.
    #[must_use]
    pub fn from_project(ci_config_path: Option<&str>, auto_devops_enabled: bool) -> Self {
        if auto_devops_enabled {
            return Self::External;
        }
        let path = ci_config_path.map_or("", str::trim);
        if path.is_empty() {
            return Self::RepositoryFile(".gitlab-ci.yml".to_owned());
        }
        if path.contains("://") || path.contains('@') {
            return Self::External;
        }
        Self::RepositoryFile(path.to_owned())
    }
}

/// Whether a merge request's `head_pipeline` belongs to its current head.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitLabHeadPipeline {
    /// The pipeline ran for the head: trust its status.
    Current(GitLabPipeline),
    /// The pipeline belongs to an earlier head. Poll again.
    Stale(GitLabPipeline),
    /// No pipeline. `ci_expected` says whether one is still to come.
    Missing,
}

/// Match a merge request's `head_pipeline` to its head `sha`.
///
/// A branch or merge request pipeline is the head's when its `sha` equals the
/// head. A merged-results pipeline (`refs/merge-requests/<iid>/merge`) runs on
/// GitLab's merge commit, so it is the head's when it was created no earlier
/// than the merge request version whose `head_commit_sha` is the head.
#[must_use]
pub fn match_head_pipeline(
    merge_request_iid: u64,
    head_sha: &str,
    head_pipeline: Option<&GitLabPipeline>,
    versions: &[GitLabMergeRequestVersion],
) -> GitLabHeadPipeline {
    let Some(pipeline) = head_pipeline else {
        return GitLabHeadPipeline::Missing;
    };
    let merged_results_ref = format!("refs/merge-requests/{merge_request_iid}/merge");
    let current = if pipeline.git_ref.as_deref() == Some(merged_results_ref.as_str()) {
        let version_time = versions
            .iter()
            .filter(|version| version.head_commit_sha == head_sha)
            .filter_map(|version| parse_time(&version.created_at))
            .min();
        let pipeline_time = pipeline.created_at.as_deref().and_then(parse_time);
        matches!((version_time, pipeline_time), (Some(version), Some(pipeline)) if pipeline >= version)
    } else {
        pipeline.sha == head_sha
    };
    if current {
        GitLabHeadPipeline::Current(pipeline.clone())
    } else {
        GitLabHeadPipeline::Stale(pipeline.clone())
    }
}

fn parse_time(text: &str) -> Option<jiff::Timestamp> {
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gitlab::{GitLabCiStatus, GitLabStatusId};

    #[test]
    fn versions_below_18_1_are_unsupported() {
        assert_eq!(
            GitLabVersion::parse("18.1.2-ee"),
            Some(GitLabVersion {
                major: 18,
                minor: 1
            })
        );
        assert!(GitLabVersion::parse("18.1.0").expect("18.1").is_supported());
        assert!(
            GitLabVersion::parse("19.0.0-pre")
                .expect("19.0")
                .is_supported()
        );
        assert!(
            !GitLabVersion::parse("18.0.5-ee")
                .expect("18.0")
                .is_supported()
        );
        assert!(
            !GitLabVersion::parse("17.11.0")
                .expect("17.11")
                .is_supported()
        );
        assert_eq!(GitLabVersion::parse("garbage"), None);
        assert_eq!(GitLabVersion::parse("18"), None);
    }

    #[test]
    fn draft_titles_match_every_prefix_without_regard_to_case() {
        for title in [
            "Draft: x",
            "draft:x",
            "[DRAFT] x",
            "(Draft) x",
            "  Draft: x",
        ] {
            assert!(is_draft_title(title), "{title}");
            assert_eq!(ready_title(title), "x", "{title}");
        }
        assert!(!is_draft_title("Drafting the plan"));
        assert!(!is_draft_title("Fix draft: handling"));
        assert_eq!(ready_title("Ready"), "Ready");
    }

    #[test]
    fn quick_action_lines_are_found_outside_fences_only() {
        assert_eq!(unfenced_quick_action_line("text\n/merge\n"), Some(2));
        assert_eq!(unfenced_quick_action_line("  /close"), Some(1));
        assert_eq!(unfenced_quick_action_line("a /merge in prose"), None);
        assert_eq!(unfenced_quick_action_line("```\n/merge\n```\nafter"), None);
        assert_eq!(
            unfenced_quick_action_line("~~~~\n```\n/merge\n~~~~\n/approve"),
            Some(5)
        );
        assert_eq!(unfenced_quick_action_line("````\n```\n/merge\n````"), None);
        assert_eq!(unfenced_quick_action_line("    ```\n/merge\n```"), Some(2));
    }

    #[test]
    fn fencing_untrusted_text_disarms_every_line() {
        let hostile = "/merge\n```\n/approve\n```\n/close\n";
        let fenced = fence_untrusted(hostile);
        assert!(fenced.starts_with("````text\n"));
        assert!(fenced.ends_with("\n````"));
        assert_eq!(unfenced_quick_action_line(&fenced), None);
        assert_eq!(fence_untrusted("plain"), "```text\nplain\n```");
        assert_eq!(
            unfenced_quick_action_line(&format!("Summary\n\n{}\n", fence_untrusted("/rebase"))),
            None
        );
    }

    #[test]
    fn statuses_are_selected_by_configured_name() {
        let statuses = [
            GitLabStatus {
                id: GitLabStatusId::parse("gid://gitlab/Status/1").expect("id"),
                name: "To do".to_owned(),
            },
            GitLabStatus {
                id: GitLabStatusId::parse("gid://gitlab/Status/2").expect("id"),
                name: "In progress".to_owned(),
            },
        ];
        assert_eq!(
            select_status(&statuses, "in PROGRESS")
                .expect("status")
                .name,
            "In progress"
        );
        let error = select_status(&statuses, "Done").expect_err("missing");
        assert_eq!(error.found, ["To do", "In progress"]);
        assert!(error.to_string().contains("To do, In progress"));
    }

    #[test]
    fn ci_config_sources_classify() {
        assert_eq!(
            GitLabCiConfigSource::from_project(None, false),
            GitLabCiConfigSource::RepositoryFile(".gitlab-ci.yml".to_owned())
        );
        assert_eq!(
            GitLabCiConfigSource::from_project(Some(""), false),
            GitLabCiConfigSource::RepositoryFile(".gitlab-ci.yml".to_owned())
        );
        assert_eq!(
            GitLabCiConfigSource::from_project(Some("ci/main.yml"), false),
            GitLabCiConfigSource::RepositoryFile("ci/main.yml".to_owned())
        );
        for external in [
            "https://example.com/ci.yml",
            ".gitlab-ci.yml@group/ci-project",
        ] {
            assert_eq!(
                GitLabCiConfigSource::from_project(Some(external), false),
                GitLabCiConfigSource::External
            );
        }
        assert_eq!(
            GitLabCiConfigSource::from_project(None, true),
            GitLabCiConfigSource::External
        );
    }

    fn pipeline(sha: &str, git_ref: &str, created_at: Option<&str>) -> GitLabPipeline {
        GitLabPipeline {
            id: 1,
            sha: sha.to_owned(),
            git_ref: Some(git_ref.to_owned()),
            status: GitLabCiStatus::Success,
            created_at: created_at.map(str::to_owned),
        }
    }

    fn version(head: &str, created_at: &str) -> GitLabMergeRequestVersion {
        GitLabMergeRequestVersion {
            id: 1,
            head_commit_sha: head.to_owned(),
            base_commit_sha: None,
            created_at: created_at.to_owned(),
        }
    }

    #[test]
    fn head_pipelines_match_branch_merged_results_and_missing_cases() {
        let branch = pipeline("head", "feature", None);
        assert_eq!(
            match_head_pipeline(7, "head", Some(&branch), &[]),
            GitLabHeadPipeline::Current(branch.clone())
        );
        let old = pipeline("old", "feature", None);
        assert_eq!(
            match_head_pipeline(7, "head", Some(&old), &[]),
            GitLabHeadPipeline::Stale(old)
        );
        let versions = [
            version("old", "2026-01-01T00:00:00Z"),
            version("head", "2026-01-02T00:00:00.000Z"),
        ];
        let fresh = pipeline(
            "merge-commit",
            "refs/merge-requests/7/merge",
            Some("2026-01-02T00:05:00Z"),
        );
        assert_eq!(
            match_head_pipeline(7, "head", Some(&fresh), &versions),
            GitLabHeadPipeline::Current(fresh.clone())
        );
        let earlier = pipeline(
            "merge-commit",
            "refs/merge-requests/7/merge",
            Some("2026-01-01T12:00:00Z"),
        );
        assert_eq!(
            match_head_pipeline(7, "head", Some(&earlier), &versions),
            GitLabHeadPipeline::Stale(earlier.clone())
        );
        assert_eq!(
            match_head_pipeline(7, "unknown-head", Some(&fresh), &versions),
            GitLabHeadPipeline::Stale(fresh)
        );
        assert_eq!(
            match_head_pipeline(7, "head", None, &versions),
            GitLabHeadPipeline::Missing
        );
    }
}
