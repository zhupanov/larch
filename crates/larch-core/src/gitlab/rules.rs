//! Pure GitLab rules: version support, quick-action safety, status
//! selection, and head-pipeline matching.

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

/// Return the 1-based number of the first line that starts a quick action
/// (`/merge`, `/close`, ...) outside a code fence, if any.
///
/// GitLab executes such a line in a note or description, so larch never posts one.
#[must_use]
pub fn unfenced_quick_action_line(body: &str) -> Option<usize> {
    let mut fence: Option<(u8, usize)> = None;
    // After an HTML block or a `>>>` blockquote, a later fence may belong to
    // that container, so no further opener is trusted.
    let mut trust_openers = true;
    for (index, line) in markdown_lines(body).enumerate() {
        // Only up to three ASCII spaces may indent a closing fence. A tab, four
        // spaces, or other whitespace makes the line something else.
        let spaces = line.bytes().take_while(|byte| *byte == b' ').count();
        let rest = &line[spaces..];
        let fence_line = (spaces < 4).then(|| fence_marker(rest)).flatten();
        match (fence, fence_line) {
            // Trust an opener only at column 0: no container block that needs a
            // prefix or indentation (a list item, a quote) can hold it. A
            // backtick fence's info string must not contain a backtick.
            (None, Some((marker, length)))
                if trust_openers
                    && spaces == 0
                    && (marker != b'`' || !rest[length..].contains('`')) =>
            {
                fence = Some((marker, length));
                continue;
            }
            (Some((open, open_length)), Some((marker, length)))
                if open == marker
                    && length >= open_length
                    && rest[length..]
                        .trim_matches(|character| character == ' ' || character == '\t')
                        .is_empty() =>
            {
                fence = None;
                continue;
            }
            _ => {}
        }
        if fence.is_none() {
            let trimmed = line.trim_start();
            if trimmed.starts_with('/') {
                return Some(index + 1);
            }
            // An HTML comment that opens and closes on one line is a finished
            // HTML block (CommonMark type 2 ends on the line holding `-->`),
            // so a later fence is a real fence. larch's own block markers
            // (`<!-- larch:plan:start -->`) are such lines.
            let finished_comment = trimmed
                .strip_prefix("<!--")
                .is_some_and(|rest| rest.contains("-->") || rest.starts_with('>'));
            if (trimmed.starts_with('<') && !finished_comment) || trimmed.starts_with(">>>") {
                trust_openers = false;
            }
        }
    }
    None
}

/// Escape every line [`unfenced_quick_action_line`] finds by putting a
/// backslash before its leading `/`.
///
/// GitLab runs no quick action from `\/close`, and Markdown renders `\/` as
/// `/`, so a description larch files keeps its text, such as a path or a stack
/// trace line, without running anything.
#[must_use]
pub fn escape_quick_actions(body: &str) -> String {
    let mut text = body.to_owned();
    // Each pass escapes one more line, so the line count bounds the loop.
    for _ in 0..=markdown_lines(body).count() {
        let Some(line) = unfenced_quick_action_line(&text) else {
            break;
        };
        let Some(slash) = line_start(&text, line)
            .and_then(|start| text[start..].find('/').map(|offset| start + offset))
        else {
            break;
        };
        text.insert(slash, '\\');
    }
    text
}

/// Return the byte offset where 1-based line `number` starts, splitting lines
/// as [`markdown_lines`] does.
fn line_start(text: &str, number: usize) -> Option<usize> {
    let mut start = 0;
    for _ in 1..number {
        let end = start + text[start..].find(['\r', '\n'])?;
        start = if text[end..].starts_with("\r\n") {
            end + 2
        } else {
            end + 1
        };
    }
    Some(start)
}

/// Split on every Markdown line ending: `\r\n`, `\n`, or a bare `\r`.
fn markdown_lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(text);
    std::iter::from_fn(move || {
        let current = rest?;
        let Some(end) = current.find(['\r', '\n']) else {
            rest = None;
            return Some(current);
        };
        let skip = if current[end..].starts_with("\r\n") {
            2
        } else {
            1
        };
        rest = Some(&current[end + skip..]).filter(|next| !next.is_empty());
        Some(&current[..end])
    })
}

/// Wrap text larch did not write in a code fence longer than any fence inside it,
/// so none of its lines can run as a quick action.
#[must_use]
pub fn fence_untrusted(text: &str) -> String {
    // Longer than any backtick run anywhere, so no line of the text can close it.
    let longest = text
        .split(|character| character != '`')
        .map(str::len)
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
    /// No pipeline. The adapter's `GitLabHeadPipelineState::ci_expected`
    /// says whether one is still to come.
    Missing,
}

/// Match a merge request's `head_pipeline` to its head `sha`.
///
/// A branch or merge request pipeline is the head's when its `sha` equals the
/// head. A merged-results (`refs/merge-requests/<iid>/merge`) or merge-train
/// (`refs/merge-requests/<iid>/train`) pipeline runs on a GitLab merge commit,
/// so it is the head's when it was created no earlier than the merge request
/// version whose `head_commit_sha` is the head.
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
    let current = if runs_on_merge_commit(merge_request_iid, pipeline) {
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

/// Return whether the pipeline runs on a GitLab merge commit rather than the
/// head: a merged-results or merge-train pipeline.
#[must_use]
pub fn runs_on_merge_commit(merge_request_iid: u64, pipeline: &GitLabPipeline) -> bool {
    let prefix = format!("refs/merge-requests/{merge_request_iid}/");
    pipeline
        .git_ref
        .as_deref()
        .and_then(|git_ref| git_ref.strip_prefix(&prefix))
        .is_some_and(|kind| matches!(kind, "merge" | "train"))
}

/// The pipelines of a commit that may be its default branch's own, newest first.
///
/// Those whose ref is `branch`, none started by a merge request (`post-merge`
/// under protocol 2, rule 2). A ref names a branch or a tag, so each is read
/// again and taken only when its own `tag` is `false`.
#[must_use]
pub fn default_branch_candidates(pipelines: &[GitLabPipeline], branch: &str) -> Vec<u64> {
    let mut ids: Vec<u64> = pipelines
        .iter()
        .filter(|pipeline| pipeline.git_ref.as_deref() == Some(branch))
        .filter(|pipeline| pipeline.source.as_deref() != Some("merge_request_event"))
        .map(|pipeline| pipeline.id)
        .collect();
    ids.sort_unstable_by(|left, right| right.cmp(left));
    ids
}

/// Whether a pipeline read on its own is a branch's, not a tag's.
#[must_use]
pub fn branch_pipeline(pipeline: &GitLabPipeline) -> bool {
    pipeline.tag == Some(false)
}

fn parse_time(text: &str) -> Option<jiff::Timestamp> {
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gitlab::{GitLabCiStatus, GitLabStatusId};

    #[test]
    fn quick_action_lines_are_escaped_and_everything_else_is_kept() {
        let body = "Trace:\n/usr/lib/libc.so\r\n  /close\r/merge now\n```\n/kept\n```\n";
        let escaped = escape_quick_actions(body);
        assert_eq!(
            escaped,
            "Trace:\n\\/usr/lib/libc.so\r\n  \\/close\r\\/merge now\n```\n/kept\n```\n"
        );
        assert_eq!(unfenced_quick_action_line(&escaped), None);
        assert_eq!(escape_quick_actions("plain"), "plain");
        assert_eq!(escape_quick_actions(""), "");
    }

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
        // A one-line HTML comment, like larch's block markers, ends its HTML
        // block, so the fence after it still disarms a slash line.
        let plan = "Intro\n<!-- larch:plan:start -->\n```rust\n// a comment\n```\n<!-- larch:plan:end -->\n";
        assert_eq!(unfenced_quick_action_line(plan), None);
        assert_eq!(
            unfenced_quick_action_line("<!-- open\n```\n-->\n/merge\n```"),
            Some(4)
        );
        for bypass in [
            "```a`b\n/merge\n```",
            "\t```\n/merge\n```",
            "\u{a0}```\n/merge\n```",
            "\u{3000}```\n/merge\n```",
            "ok\r/merge",
        ] {
            assert_eq!(unfenced_quick_action_line(bypass), Some(2), "{bypass:?}");
        }
        for (container, line) in [
            ("- x\n  ```\n/merge\n  ```", 3),
            ("<div>\n```\n\n/merge", 4),
            ("<pre>\n\n```\n</pre>\n/merge\n```", 5),
            (">>>\n```\n>>>\n/merge\n```", 4),
            // Only spaces or tabs may follow a closing fence.
            ("```\n```\u{a0}\n```\n/merge\n```", 4),
            ("```\n```\u{3000}\n```\n/merge\n```", 4),
        ] {
            assert_eq!(
                unfenced_quick_action_line(container),
                Some(line),
                "{container:?}"
            );
        }
        assert_eq!(unfenced_quick_action_line("- x\n```\n/merge\n```"), None);
        assert_eq!(
            unfenced_quick_action_line("ok\r\n```\r\n/merge\r\n```"),
            None
        );
        assert_eq!(unfenced_quick_action_line(""), None);
    }

    #[test]
    fn fencing_untrusted_text_disarms_every_line() {
        let hostile = "/merge\n```\n/approve\n```\n/close\n";
        let fenced = fence_untrusted(hostile);
        assert!(fenced.starts_with("````text\n"));
        assert!(fenced.ends_with("\n````"));
        assert_eq!(unfenced_quick_action_line(&fenced), None);
        assert_eq!(fence_untrusted("plain"), "```text\nplain\n```");
        let carriage = fence_untrusted("x\r`````\r/merge");
        assert!(carriage.starts_with("``````text\n"));
        assert_eq!(unfenced_quick_action_line(&carriage), None);
        assert_eq!(
            unfenced_quick_action_line(&fence_untrusted("inline `a``b` ```\n/close")),
            None
        );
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
            project_id: None,
            duration: None,
            web_url: None,
            source: None,
            tag: None,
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
        let train = pipeline(
            "train-commit",
            "refs/merge-requests/7/train",
            Some("2026-01-02T00:05:00Z"),
        );
        assert!(runs_on_merge_commit(7, &train));
        assert_eq!(
            match_head_pipeline(7, "head", Some(&train), &versions),
            GitLabHeadPipeline::Current(train)
        );
        let detached = pipeline("head", "refs/merge-requests/7/head", None);
        assert!(!runs_on_merge_commit(7, &detached));
        assert!(!runs_on_merge_commit(
            8,
            &pipeline("m", "refs/merge-requests/7/merge", None)
        ));
    }

    #[test]
    fn default_branch_candidates_skip_other_refs_and_merge_requests() {
        let row = |id: u64, git_ref: &str, source: Option<&str>| GitLabPipeline {
            id,
            source: source.map(str::to_owned),
            ..pipeline("c", git_ref, None)
        };
        let rows = [
            row(3, "main", Some("push")),
            row(9, "main", Some("merge_request_event")),
            row(7, "main", None),
            row(8, "refs/merge-requests/4/head", Some("push")),
            row(5, "v1", Some("push")),
        ];
        assert_eq!(default_branch_candidates(&rows, "main"), vec![7, 3]);
        assert_eq!(default_branch_candidates(&rows, "trunk"), Vec::<u64>::new());
        let mut read = rows[0].clone();
        assert!(!branch_pipeline(&read));
        read.tag = Some(true);
        assert!(!branch_pipeline(&read));
        read.tag = Some(false);
        assert!(branch_pipeline(&read));
    }
}
