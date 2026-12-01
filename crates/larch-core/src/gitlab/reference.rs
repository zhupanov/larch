//! GitLab addressing: namespace and project paths, references, web URLs, and global ids.

use super::host::GitLabHost;
use std::{error::Error, fmt};

const WORK_ITEM_GID_PREFIX: &str = "gid://gitlab/WorkItem/";
const MERGE_REQUEST_GID_PREFIX: &str = "gid://gitlab/MergeRequest/";
const GID_PREFIX: &str = "gid://gitlab/";

/// Why a GitLab path, reference, URL, or global id was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitLabReferenceError {
    InvalidPath,
    InvalidIid,
    InvalidGlobalId,
    Unrecognized,
    ForeignHost,
}

impl fmt::Display for GitLabReferenceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidPath => "GitLab namespace or project path is invalid",
            Self::InvalidIid => "GitLab iid must be a positive integer",
            Self::InvalidGlobalId => "GitLab global id is invalid",
            Self::Unrecognized => {
                "text is not a GitLab issue, merge request, epic, or work item reference"
            }
            Self::ForeignHost => "GitLab URL names a different host than the selected GitLab host",
        })
    }
}

impl Error for GitLabReferenceError {}

/// A group or project full path such as `group/sub/project` (one or more segments).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct GitLabNamespacePath(String);

impl GitLabNamespacePath {
    /// Parse a full path of one or more segments.
    ///
    /// # Errors
    /// Rejects empty, dot, or non-path segments.
    pub fn parse(path: &str) -> Result<Self, GitLabReferenceError> {
        if path.split('/').all(valid_segment) {
            Ok(Self(path.to_owned()))
        } else {
            Err(GitLabReferenceError::InvalidPath)
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Return the top-level group, the path's first segment.
    #[must_use]
    pub fn top_level_group(&self) -> Self {
        Self(self.0.split('/').next().unwrap_or(&self.0).to_owned())
    }
}

impl fmt::Display for GitLabNamespacePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A project full path: a namespace plus the project, at any subgroup depth.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct GitLabProjectPath(GitLabNamespacePath);

impl GitLabProjectPath {
    /// Parse `group/project` or `group/sub/.../project`.
    ///
    /// # Errors
    /// Rejects a single segment and any invalid segment.
    pub fn parse(path: &str) -> Result<Self, GitLabReferenceError> {
        if !path.contains('/') {
            return Err(GitLabReferenceError::InvalidPath);
        }
        GitLabNamespacePath::parse(path).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Return the project's full path as a namespace path (GraphQL `fullPath`).
    #[must_use]
    pub const fn as_namespace(&self) -> &GitLabNamespacePath {
        &self.0
    }

    /// Return the project's top-level group.
    #[must_use]
    pub fn top_level_group(&self) -> GitLabNamespacePath {
        self.0.top_level_group()
    }
}

impl fmt::Display for GitLabProjectPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A parsed GitLab reference or web URL.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitLabReference {
    /// `group/project#34` or `.../-/issues/34`.
    Issue {
        project: GitLabProjectPath,
        iid: u64,
    },
    /// `group/project!12` or `.../-/merge_requests/12`.
    MergeRequest {
        project: GitLabProjectPath,
        iid: u64,
    },
    /// `group/sub&5` or `/groups/group/sub/-/epics/5`.
    Epic {
        group: GitLabNamespacePath,
        iid: u64,
    },
    /// `<project>/-/work_items/7`.
    WorkItem {
        namespace: GitLabNamespacePath,
        iid: u64,
    },
    /// `/groups/<group>/-/work_items/7`, the web form of a group-level epic.
    GroupWorkItem {
        group: GitLabNamespacePath,
        iid: u64,
    },
}

impl GitLabReference {
    /// Parse a full reference: `project#iid`, `project!iid`, or `group&iid`.
    ///
    /// # Errors
    /// Rejects unrecognized text, invalid paths, and non-positive iids.
    pub fn parse(text: &str) -> Result<Self, GitLabReferenceError> {
        let text = text.trim();
        if let Some((project, iid)) = text.rsplit_once('#') {
            return Ok(Self::Issue {
                project: GitLabProjectPath::parse(project)?,
                iid: parse_iid(iid)?,
            });
        }
        if let Some((project, iid)) = text.rsplit_once('!') {
            return Ok(Self::MergeRequest {
                project: GitLabProjectPath::parse(project)?,
                iid: parse_iid(iid)?,
            });
        }
        if let Some((group, iid)) = text.rsplit_once('&') {
            return Ok(Self::Epic {
                group: GitLabNamespacePath::parse(group)?,
                iid: parse_iid(iid)?,
            });
        }
        Err(GitLabReferenceError::Unrecognized)
    }

    /// Parse an issue, merge request, epic, or work item web URL on `host`.
    ///
    /// # Errors
    /// Rejects non-HTTPS URLs, other hosts, and unrecognized paths.
    pub fn parse_web_url(url: &str, host: &GitLabHost) -> Result<Self, GitLabReferenceError> {
        let rest = url
            .trim()
            .strip_prefix("https://")
            .ok_or(GitLabReferenceError::Unrecognized)?;
        let rest = rest.split(['?', '#']).next().unwrap_or(rest);
        let (authority, path) = rest
            .split_once('/')
            .ok_or(GitLabReferenceError::Unrecognized)?;
        let authority =
            GitLabHost::parse(authority).map_err(|_| GitLabReferenceError::ForeignHost)?;
        if &authority != host {
            return Err(GitLabReferenceError::ForeignHost);
        }
        let path = path.trim_end_matches('/');
        let (owner, tail) = path
            .split_once("/-/")
            .ok_or(GitLabReferenceError::Unrecognized)?;
        let (kind, iid) = tail
            .split_once('/')
            .ok_or(GitLabReferenceError::Unrecognized)?;
        let iid = parse_iid(iid)?;
        match (owner.strip_prefix("groups/"), kind) {
            (Some(group), "epics") => Ok(Self::Epic {
                group: GitLabNamespacePath::parse(group)?,
                iid,
            }),
            (Some(group), "work_items") => Ok(Self::GroupWorkItem {
                group: GitLabNamespacePath::parse(group)?,
                iid,
            }),
            (None, "issues") => Ok(Self::Issue {
                project: GitLabProjectPath::parse(owner)?,
                iid,
            }),
            (None, "merge_requests") => Ok(Self::MergeRequest {
                project: GitLabProjectPath::parse(owner)?,
                iid,
            }),
            (None, "work_items") => Ok(Self::WorkItem {
                namespace: GitLabNamespacePath::parse(owner)?,
                iid,
            }),
            _ => Err(GitLabReferenceError::Unrecognized),
        }
    }
}

/// A work item global id, `gid://gitlab/WorkItem/<n>`.
///
/// An epic's legacy `gid://gitlab/Epic/<n>` is a different number and is never accepted here.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct GitLabWorkItemId(u64);

impl GitLabWorkItemId {
    /// Parse `gid://gitlab/WorkItem/<n>`.
    ///
    /// # Errors
    /// Rejects every other global id shape.
    pub fn parse(text: &str) -> Result<Self, GitLabReferenceError> {
        text.strip_prefix(WORK_ITEM_GID_PREFIX)
            .and_then(|number| parse_iid(number).ok())
            .map(Self)
            .ok_or(GitLabReferenceError::InvalidGlobalId)
    }

    #[must_use]
    pub const fn number(self) -> u64 {
        self.0
    }
}

impl fmt::Display for GitLabWorkItemId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{WORK_ITEM_GID_PREFIX}{}", self.0)
    }
}

/// A work item status global id, as listed by the top-level group.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct GitLabStatusId(String);

impl GitLabStatusId {
    /// Parse any `gid://gitlab/...` status id.
    ///
    /// # Errors
    /// Rejects text that is not a GitLab global id.
    pub fn parse(text: &str) -> Result<Self, GitLabReferenceError> {
        global_id(text).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A project or group label global id, such as `gid://gitlab/ProjectLabel/3`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct GitLabLabelId(String);

impl GitLabLabelId {
    /// Parse any `gid://gitlab/...` label id.
    ///
    /// # Errors
    /// Rejects text that is not a GitLab global id.
    pub fn parse(text: &str) -> Result<Self, GitLabReferenceError> {
        global_id(text).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Accept any `gid://gitlab/<class>/<id>` text of printable ASCII.
fn global_id(text: &str) -> Result<String, GitLabReferenceError> {
    let valid = text
        .strip_prefix(GID_PREFIX)
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_graphic()));
    if valid {
        Ok(text.to_owned())
    } else {
        Err(GitLabReferenceError::InvalidGlobalId)
    }
}

/// Return a merge request's GraphQL global id from its REST `id` (not its `iid`).
#[must_use]
pub fn merge_request_global_id(id: u64) -> String {
    format!("{MERGE_REQUEST_GID_PREFIX}{id}")
}

/// Parse a positive per-namespace `iid`.
///
/// # Errors
/// Rejects zero, signs, and non-digits.
pub fn parse_iid(text: &str) -> Result<u64, GitLabReferenceError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(GitLabReferenceError::InvalidIid);
    }
    text.parse::<u64>()
        .ok()
        .filter(|iid| *iid > 0)
        .ok_or(GitLabReferenceError::InvalidIid)
}

fn valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment != "-"
        && !segment.starts_with('-')
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> GitLabHost {
        GitLabHost::parse("gitlab.example.com").expect("host")
    }

    #[test]
    fn paths_validate_segments_and_find_the_top_level_group() {
        let project = GitLabProjectPath::parse("group/sub/project").expect("project");
        assert_eq!(project.as_str(), "group/sub/project");
        assert_eq!(project.to_string(), "group/sub/project");
        assert_eq!(project.top_level_group().as_str(), "group");
        assert_eq!(project.as_namespace().as_str(), "group/sub/project");
        let group = GitLabNamespacePath::parse("group").expect("group");
        assert_eq!(group.top_level_group(), group);
        assert_eq!(group.to_string(), "group");
        for invalid in [
            "project",
            "group//project",
            "group/../x",
            "group/-/x",
            "g/p q",
        ] {
            assert_eq!(
                GitLabProjectPath::parse(invalid),
                Err(GitLabReferenceError::InvalidPath),
                "{invalid}"
            );
        }
    }

    #[test]
    fn references_parse_issue_merge_request_and_epic_forms() {
        assert_eq!(
            GitLabReference::parse("group/sub/project#34"),
            Ok(GitLabReference::Issue {
                project: GitLabProjectPath::parse("group/sub/project").expect("project"),
                iid: 34
            })
        );
        assert_eq!(
            GitLabReference::parse("group/project!12"),
            Ok(GitLabReference::MergeRequest {
                project: GitLabProjectPath::parse("group/project").expect("project"),
                iid: 12
            })
        );
        assert_eq!(
            GitLabReference::parse("group/sub&5"),
            Ok(GitLabReference::Epic {
                group: GitLabNamespacePath::parse("group/sub").expect("group"),
                iid: 5
            })
        );
        assert_eq!(
            GitLabReference::parse("group/project#0"),
            Err(GitLabReferenceError::InvalidIid)
        );
        assert_eq!(
            GitLabReference::parse("project#3"),
            Err(GitLabReferenceError::InvalidPath)
        );
        assert_eq!(
            GitLabReference::parse("group/project"),
            Err(GitLabReferenceError::Unrecognized)
        );
    }

    #[test]
    fn web_urls_parse_on_the_selected_host_only() {
        let host = host();
        let cases = [
            (
                "https://gitlab.example.com/group/sub/project/-/issues/34",
                "issue",
            ),
            (
                "https://gitlab.example.com/group/project/-/merge_requests/12?tab=diffs",
                "merge_request",
            ),
            (
                "https://gitlab.example.com/groups/group/sub/-/epics/5#note_1",
                "epic",
            ),
            (
                "https://gitlab.example.com/group/project/-/work_items/7/",
                "work_item",
            ),
            (
                "https://gitlab.example.com/groups/group/-/work_items/8",
                "group_work_item",
            ),
        ];
        for (url, kind) in cases {
            let parsed = GitLabReference::parse_web_url(url, &host).expect(url);
            let actual = match parsed {
                GitLabReference::Issue { .. } => "issue",
                GitLabReference::MergeRequest { .. } => "merge_request",
                GitLabReference::Epic { .. } => "epic",
                GitLabReference::WorkItem { .. } => "work_item",
                GitLabReference::GroupWorkItem { .. } => "group_work_item",
            };
            assert_eq!(actual, kind, "{url}");
        }
        assert_eq!(
            GitLabReference::parse_web_url("https://gitlab.com/group/project/-/issues/1", &host),
            Err(GitLabReferenceError::ForeignHost)
        );
        assert_eq!(
            GitLabReference::parse_web_url("https://user@x/group/project/-/issues/1", &host),
            Err(GitLabReferenceError::ForeignHost)
        );
        for unrecognized in [
            "http://gitlab.example.com/group/project/-/issues/1",
            "https://gitlab.example.com",
            "https://gitlab.example.com/group/project/issues/1",
            "https://gitlab.example.com/group/project/-/pipelines/1",
            "https://gitlab.example.com/groups/group/-/issues/1",
            "https://gitlab.example.com/group/project/-/issues",
        ] {
            assert!(
                GitLabReference::parse_web_url(unrecognized, &host).is_err(),
                "{unrecognized}"
            );
        }
    }

    #[test]
    fn global_ids_round_trip_and_reject_other_types() {
        let id = GitLabWorkItemId::parse("gid://gitlab/WorkItem/42").expect("work item id");
        assert_eq!(id.number(), 42);
        assert_eq!(id.to_string(), "gid://gitlab/WorkItem/42");
        for invalid in ["gid://gitlab/Epic/42", "gid://gitlab/WorkItem/", "42"] {
            assert_eq!(
                GitLabWorkItemId::parse(invalid),
                Err(GitLabReferenceError::InvalidGlobalId)
            );
        }
        assert_eq!(
            merge_request_global_id(901),
            "gid://gitlab/MergeRequest/901"
        );
        let status =
            GitLabStatusId::parse("gid://gitlab/WorkItems::Statuses::Status/3").expect("status id");
        assert_eq!(
            status.as_str(),
            "gid://gitlab/WorkItems::Statuses::Status/3"
        );
        assert_eq!(
            GitLabStatusId::parse("gid://gitlab/"),
            Err(GitLabReferenceError::InvalidGlobalId)
        );
        let label = GitLabLabelId::parse("gid://gitlab/GroupLabel/7").expect("label id");
        assert_eq!(label.as_str(), "gid://gitlab/GroupLabel/7");
        assert_eq!(
            GitLabLabelId::parse("gid://gitlab/Group Label/7"),
            Err(GitLabReferenceError::InvalidGlobalId)
        );
        assert_eq!(parse_iid("+1"), Err(GitLabReferenceError::InvalidIid));
        for error in [
            GitLabReferenceError::InvalidPath,
            GitLabReferenceError::InvalidIid,
            GitLabReferenceError::InvalidGlobalId,
            GitLabReferenceError::Unrecognized,
            GitLabReferenceError::ForeignHost,
        ] {
            assert_ne!(error.to_string(), "");
        }
    }
}
