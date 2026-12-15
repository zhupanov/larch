//! GitLab domain types shared by the GitLab adapter and its consumers.
//!
//! This module owns the credential lookup, host selection, transport policy,
//! addressing, resource DTOs, and pure GitLab rules. It holds no REST path,
//! GraphQL document, or concrete client: those stay in `larch-adapters`.

mod auth;
mod host;
mod lifecycle;
mod model;
mod reference;
mod rules;

pub use auth::{GitLabToken, GitLabTokenError, GitLabTokenErrorKind, acquire_gitlab_token};
pub use host::{GitLabHost, GitLabHostError, GitLabRemote};
pub use lifecycle::{GitLabLifecycle, GitLabLifecycleConfig, GitLabLifecycleError};
pub use model::{
    GitLabAccessLevel, GitLabApprovals, GitLabApprover, GitLabBranch, GitLabBranchAccess,
    GitLabBridge, GitLabCiStatus, GitLabCloser, GitLabCommit, GitLabCommitId,
    GitLabCommitMergeRequest, GitLabCommitRef, GitLabCompare, GitLabDetailedMergeStatus,
    GitLabDiff, GitLabDiffRefs, GitLabDownstreamPipeline, GitLabEpicCapabilities,
    GitLabFailureClass, GitLabFailureReason, GitLabIssue, GitLabIssueLinkType, GitLabJob,
    GitLabLabel, GitLabLinkedIssue, GitLabLinkedWorkItem, GitLabMember, GitLabMergeMethod,
    GitLabMergeRequest, GitLabMergeRequestVersion, GitLabMergeStatusClass, GitLabNamespaceKind,
    GitLabNote, GitLabPipeline, GitLabProject, GitLabProjectNamespace, GitLabProtectedBranch,
    GitLabRepositoryFile, GitLabResourceId, GitLabSquashOption, GitLabState, GitLabStateEvent,
    GitLabStateEventInput, GitLabStatus, GitLabUser, GitLabWorkItem, GitLabWorkItemChild,
    GitLabWorkItemState, GitLabWorkItemType, GitLabWorkItemUpdate, classify_failure_reason,
};
pub use reference::{
    GitLabLabelId, GitLabNamespacePath, GitLabProjectPath, GitLabReference, GitLabReferenceError,
    GitLabStatusId, GitLabWorkItemId, merge_request_global_id, parse_iid,
};
pub use rules::{
    GitLabCiConfigSource, GitLabHeadPipeline, GitLabStatusNotFound, GitLabVersion,
    MINIMUM_GITLAB_VERSION, branch_pipeline, default_branch_candidates, escape_quick_actions,
    fence_untrusted, match_head_pipeline, runs_on_merge_commit, select_status,
    unfenced_quick_action_line,
};

use crate::SafeText;
use std::{error::Error, fmt, time::Duration};

/// Immutable transport policy for one GitLab instance.
///
/// It admits exactly one origin: `https`, the resolved host, and its port.
/// Every redirect and pagination continuation must stay on that origin.
/// Version 1 supports neither a relative URL root nor a separate API host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabTransportPolicy {
    host: GitLabHost,
    connect_timeout: Duration,
    request_timeout: Duration,
    body_bytes: usize,
    pages: usize,
    items: usize,
    read_retries: u32,
    max_retry_wait: Duration,
}

impl GitLabTransportPolicy {
    /// Reviewed policy for one GitLab host.
    #[must_use]
    pub const fn for_host(host: GitLabHost) -> Self {
        Self {
            host,
            connect_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(60),
            body_bytes: 8 * 1024 * 1024,
            pages: 50,
            items: 5_000,
            read_retries: 3,
            max_retry_wait: Duration::from_secs(60),
        }
    }

    #[must_use]
    pub const fn host(&self) -> &GitLabHost {
        &self.host
    }

    /// The single approved origin, `https://host[:port]`.
    #[must_use]
    pub fn https_origin(&self) -> String {
        self.host.https_origin()
    }

    #[must_use]
    pub const fn connect_timeout(&self) -> Duration {
        self.connect_timeout
    }

    /// Deadline for one request, including its response body.
    #[must_use]
    pub const fn request_timeout(&self) -> Duration {
        self.request_timeout
    }

    /// Largest accepted response body.
    #[must_use]
    pub const fn body_bytes(&self) -> usize {
        self.body_bytes
    }

    /// Most pages one paged read follows.
    #[must_use]
    pub const fn pages(&self) -> usize {
        self.pages
    }

    /// Most rows one paged read returns.
    #[must_use]
    pub const fn items(&self) -> usize {
        self.items
    }

    /// Most times a rate-limited idempotent read is retried.
    #[must_use]
    pub const fn read_retries(&self) -> u32 {
        self.read_retries
    }

    /// Longest `Retry-After` larch waits out; a longer one fails as rate limited.
    #[must_use]
    pub const fn max_retry_wait(&self) -> Duration {
        self.max_retry_wait
    }
}

/// Typed GitLab failure classes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitLabErrorKind {
    /// No usable credential. The detail names `glab auth login --hostname <host>`.
    Credential,
    /// The token lacks a scope (403 `insufficient_scope`). The detail names the scope.
    InsufficientScope,
    /// 404: GitLab hides what the caller cannot see, so this is never a bare "not found".
    NotFoundOrNoAccess,
    /// The credential is valid but may not do this (403, or 401 from `PUT .../merge`).
    NoPermission,
    /// 429. `retry_after` carries the server's wait when it sent one.
    RateLimited,
    /// 409, or a write that conflicts with the resource's state.
    Conflict,
    /// The instance is older than the minimum supported GitLab.
    UnsupportedVersion,
    /// The project sits in a user's personal namespace, which holds no group epics.
    PersonalNamespace,
    /// The group does not offer the feature (epics or blocking links) to this caller.
    FeatureUnavailable,
    /// Merge refused for now (405): read `detailed_merge_status`.
    NotMergeable,
    /// Merge refused because `sha` is no longer the head (409).
    HeadMismatch,
    /// The merge itself failed (422), for example on a conflict.
    MergeFailed,
    /// larch refused the request before sending it, or GitLab answered 400.
    InvalidInput,
    /// GitLab rejected the request: 422, GraphQL `errors`, or a mutation's own `errors`.
    Rejected,
    MalformedResponse,
    /// A response or a paged read exceeded the transport policy's bounds.
    LimitExceeded,
    /// A redirect or continuation left the approved origin.
    OffOrigin,
    Transport,
    Cancelled,
    DeadlineExceeded,
}

impl GitLabErrorKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Credential => "GitLab credential error",
            Self::InsufficientScope => "GitLab token scope is insufficient",
            Self::NotFoundOrNoAccess => "GitLab resource not found or no access",
            Self::NoPermission => "GitLab permission denied",
            Self::RateLimited => "GitLab rate limit reached",
            Self::Conflict => "GitLab conflict",
            Self::UnsupportedVersion => "unsupported GitLab version",
            Self::PersonalNamespace => "GitLab project is in a personal namespace",
            Self::FeatureUnavailable => "GitLab feature is not available",
            Self::NotMergeable => "GitLab merge request is not mergeable now",
            Self::HeadMismatch => "GitLab merge request head changed",
            Self::MergeFailed => "GitLab merge failed",
            Self::InvalidInput => "invalid GitLab request",
            Self::Rejected => "GitLab rejected the request",
            Self::MalformedResponse => "malformed GitLab response",
            Self::LimitExceeded => "GitLab response exceeded the transport limits",
            Self::OffOrigin => "GitLab URL left the approved origin",
            Self::Transport => "GitLab transport failure",
            Self::Cancelled => "GitLab operation cancelled",
            Self::DeadlineExceeded => "GitLab operation deadline exceeded",
        }
    }
}

/// Secret-free GitLab operation error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabError {
    kind: GitLabErrorKind,
    status: Option<u16>,
    retry_after: Option<Duration>,
    detail: SafeText,
}

impl GitLabError {
    /// Build an error. `detail` is redacted again here as a last line of defense.
    #[must_use]
    pub fn new(kind: GitLabErrorKind, status: Option<u16>, detail: impl AsRef<str>) -> Self {
        Self {
            kind,
            status,
            retry_after: None,
            detail: SafeText::from_untrusted(detail),
        }
    }

    /// Attach the server's `Retry-After` wait.
    #[must_use]
    pub const fn with_retry_after(mut self, retry_after: Option<Duration>) -> Self {
        self.retry_after = retry_after;
        self
    }

    #[must_use]
    pub const fn kind(&self) -> GitLabErrorKind {
        self.kind
    }

    #[must_use]
    pub const fn status(&self) -> Option<u16> {
        self.status
    }

    #[must_use]
    pub const fn retry_after(&self) -> Option<Duration> {
        self.retry_after
    }

    #[must_use]
    pub fn detail(&self) -> &str {
        self.detail.as_str()
    }

    /// Return whether the operator must fix the credential (login or scope).
    #[must_use]
    pub const fn is_credential(&self) -> bool {
        matches!(
            self.kind,
            GitLabErrorKind::Credential | GitLabErrorKind::InsufficientScope
        )
    }
}

impl fmt::Display for GitLabError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.kind.label())?;
        if let Some(status) = self.status {
            write!(formatter, " (HTTP {status})")?;
        }
        if !self.detail.as_str().is_empty() {
            write!(formatter, ": {}", self.detail.as_str())?;
        }
        Ok(())
    }
}

impl Error for GitLabError {}

impl From<GitLabTokenError> for GitLabError {
    fn from(error: GitLabTokenError) -> Self {
        Self::new(GitLabErrorKind::Credential, None, error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_admits_one_https_origin_with_fixed_bounds() {
        let policy = GitLabTransportPolicy::for_host(
            GitLabHost::parse("gitlab.example.com:8443").expect("host"),
        );
        assert_eq!(policy.https_origin(), "https://gitlab.example.com:8443");
        assert_eq!(policy.host().name(), "gitlab.example.com");
        assert_eq!(policy.connect_timeout(), Duration::from_secs(10));
        assert_eq!(policy.request_timeout(), Duration::from_secs(60));
        assert_eq!(policy.body_bytes(), 8 * 1024 * 1024);
        assert_eq!(policy.pages(), 50);
        assert_eq!(policy.items(), 5_000);
        assert_eq!(policy.read_retries(), 3);
        assert_eq!(policy.max_retry_wait(), Duration::from_secs(60));
    }

    #[test]
    fn errors_are_typed_and_display_their_class() {
        let error = GitLabError::new(GitLabErrorKind::RateLimited, Some(429), "slow down")
            .with_retry_after(Some(Duration::from_secs(7)));
        assert_eq!(error.kind(), GitLabErrorKind::RateLimited);
        assert_eq!(error.status(), Some(429));
        assert_eq!(error.retry_after(), Some(Duration::from_secs(7)));
        assert_eq!(error.detail(), "slow down");
        assert_eq!(
            error.to_string(),
            "GitLab rate limit reached (HTTP 429): slow down"
        );
        assert!(!error.is_credential());
        assert!(
            GitLabError::new(GitLabErrorKind::InsufficientScope, Some(403), "").is_credential()
        );
        assert_eq!(
            GitLabError::new(GitLabErrorKind::Cancelled, None, "").to_string(),
            "GitLab operation cancelled"
        );
        for kind in [
            GitLabErrorKind::Credential,
            GitLabErrorKind::NotFoundOrNoAccess,
            GitLabErrorKind::NoPermission,
            GitLabErrorKind::Conflict,
            GitLabErrorKind::UnsupportedVersion,
            GitLabErrorKind::PersonalNamespace,
            GitLabErrorKind::FeatureUnavailable,
            GitLabErrorKind::NotMergeable,
            GitLabErrorKind::HeadMismatch,
            GitLabErrorKind::MergeFailed,
            GitLabErrorKind::InvalidInput,
            GitLabErrorKind::Rejected,
            GitLabErrorKind::MalformedResponse,
            GitLabErrorKind::LimitExceeded,
            GitLabErrorKind::OffOrigin,
            GitLabErrorKind::Transport,
            GitLabErrorKind::DeadlineExceeded,
        ] {
            assert_ne!(kind.label(), "");
        }
        assert!(
            GitLabError::new(GitLabErrorKind::NotFoundOrNoAccess, Some(404), "")
                .to_string()
                .contains("not found or no access")
        );
    }
}
