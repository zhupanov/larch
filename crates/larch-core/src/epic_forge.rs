//! The forge-neutral epic interface.
//!
//! [`EpicForge`] reads and changes epics the same way on GitHub and GitLab.
//! On GitHub an epic is a repository issue titled `[EPIC] <title>` (or a legacy
//! `[UMBRELLA]` form), its children are native sub-issues, and each child also
//! blocks the epic. On GitLab an epic is a group-level work item, its children
//! are reached through the hierarchy widget, and the epic is never blocked by
//! its leaves: the hierarchy plus the close guard [`require_closable`] (every
//! child closed) replaces GitHub's leaf-blocks-parent edges.
//!
//! The interface sits beneath the centralized issue-mutation owner. It has no
//! title or body edit: those writes keep going through that owner.

use crate::{
    DONE_PREFIX, GitHubOperationError, GitHubOperationErrorKind, GitHubRepositoryRef,
    IMPLEMENTING_PREFIX, ProcessCancellation, SafeText,
    forge::{EpicChildRef, EpicRef},
    gitlab::{GitLabError, GitLabErrorKind, GitLabProjectPath},
    is_controlling_umbrella_title,
    issue::EPIC_PREFIX,
};
use std::{error::Error, fmt, future::Future, pin::Pin};

/// Boxed future returned by every [`EpicForge`] operation.
pub type EpicForgeFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, EpicForgeError>> + Send + 'a>>;

/// The project larch runs in: a GitHub repository or a GitLab project.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ForgeProject {
    GitHub(GitHubRepositoryRef),
    GitLab(GitLabProjectPath),
}

impl fmt::Display for ForgeProject {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitHub(repository) => {
                write!(formatter, "{}/{}", repository.owner(), repository.name())
            }
            Self::GitLab(project) => project.fmt(formatter),
        }
    }
}

/// Whether an epic or one of its items is open.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ItemState {
    Open,
    Closed,
}

/// One epic as the forge stores it. `title` is the stored title, so a GitHub
/// epic keeps its `[EPIC]` prefix.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Epic {
    pub reference: EpicRef,
    pub title: String,
    pub body: String,
    pub state: ItemState,
}

/// An item that blocks a leaf, with its full project reference.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkedItem {
    pub reference: EpicChildRef,
    pub state: ItemState,
}

/// One leaf of an epic, with its blockers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EpicLeaf {
    pub reference: EpicChildRef,
    pub state: ItemState,
    /// Every item that blocks this leaf, open or closed.
    pub blockers: Vec<LinkedItem>,
}

/// An epic's direct children. larch never creates nested epics, so a nested
/// epic is only detected and reported here.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EpicChildren {
    pub leaves: Vec<EpicLeaf>,
    pub nested_epics: Vec<EpicRef>,
}

/// What a project's forge allows, read from the forge rather than its tier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EpicCapabilities {
    /// Epics can be created and read.
    pub epics: bool,
    /// Leaves can block one another.
    pub blocking_links: bool,
}

/// The outcome of an idempotent change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EpicMutation {
    /// The change was made and read back.
    Applied,
    /// Nothing needed changing.
    AlreadyInDesiredState,
}

/// What closed an item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ItemCloser {
    /// A merged pull request or merge request, by URL or global id.
    ChangeRequest { reference: String },
    /// A commit pushed to the default branch.
    Commit { sha: String },
    /// A person, or a cause the forge does not tie to a change.
    Other,
}

/// Typed epic operation failures.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EpicForgeErrorKind {
    /// larch refused the request before sending it, for example a reference
    /// on the other forge.
    InvalidInput,
    /// The item does not exist or the caller cannot see it.
    NotFound,
    /// The reference names an item that is not an epic.
    NotAnEpic,
    /// An epic has, or would get, a child epic. larch supports one level.
    NestedEpic,
    /// The close guard refused: the epic still has an open child.
    OpenChildren,
    /// The child already belongs to a different epic.
    ChildOfAnotherEpic,
    /// A GitLab project in a personal namespace has no group epics.
    PersonalNamespace,
    /// The forge does not offer epics or blocking links here.
    Unavailable,
    /// The credential is missing, invalid, or lacks a scope.
    Credential,
    Permission,
    RateLimited,
    Conflict,
    /// The forge rejected the request.
    Rejected,
    /// A write may have happened but its read-back did not prove it.
    Ambiguous,
    MalformedResponse,
    Transport,
    Cancelled,
}

impl EpicForgeErrorKind {
    const fn label(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid epic request",
            Self::NotFound => "epic item not found or no access",
            Self::NotAnEpic => "item is not an epic",
            Self::NestedEpic => "nested epics are not supported",
            Self::OpenChildren => "epic still has open children",
            Self::ChildOfAnotherEpic => "child already belongs to another epic",
            Self::PersonalNamespace => "project is in a personal namespace",
            Self::Unavailable => "epic feature is not available",
            Self::Credential => "forge credential error",
            Self::Permission => "forge permission denied",
            Self::RateLimited => "forge rate limit reached",
            Self::Conflict => "forge conflict",
            Self::Rejected => "forge rejected the epic request",
            Self::Ambiguous => "epic change could not be proven",
            Self::MalformedResponse => "malformed forge response",
            Self::Transport => "forge transport failure",
            Self::Cancelled => "epic operation cancelled",
        }
    }
}

/// Secret-free epic operation error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EpicForgeError {
    kind: EpicForgeErrorKind,
    detail: SafeText,
}

impl EpicForgeError {
    #[must_use]
    pub fn new(kind: EpicForgeErrorKind, detail: impl AsRef<str>) -> Self {
        Self {
            kind,
            detail: SafeText::from_untrusted(detail),
        }
    }

    #[must_use]
    pub const fn kind(&self) -> EpicForgeErrorKind {
        self.kind
    }

    #[must_use]
    pub fn detail(&self) -> &str {
        self.detail.as_str()
    }
}

impl fmt::Display for EpicForgeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.kind.label())?;
        if !self.detail.as_str().is_empty() {
            write!(formatter, ": {}", self.detail.as_str())?;
        }
        Ok(())
    }
}

impl Error for EpicForgeError {}

impl From<GitLabError> for EpicForgeError {
    fn from(error: GitLabError) -> Self {
        let kind = match error.kind() {
            GitLabErrorKind::Credential | GitLabErrorKind::InsufficientScope => {
                EpicForgeErrorKind::Credential
            }
            GitLabErrorKind::NotFoundOrNoAccess => EpicForgeErrorKind::NotFound,
            GitLabErrorKind::NoPermission => EpicForgeErrorKind::Permission,
            GitLabErrorKind::RateLimited => EpicForgeErrorKind::RateLimited,
            GitLabErrorKind::Conflict => EpicForgeErrorKind::Conflict,
            GitLabErrorKind::UnsupportedVersion | GitLabErrorKind::FeatureUnavailable => {
                EpicForgeErrorKind::Unavailable
            }
            GitLabErrorKind::PersonalNamespace => EpicForgeErrorKind::PersonalNamespace,
            GitLabErrorKind::InvalidInput => EpicForgeErrorKind::InvalidInput,
            GitLabErrorKind::Rejected
            | GitLabErrorKind::NotMergeable
            | GitLabErrorKind::HeadMismatch
            | GitLabErrorKind::MergeFailed => EpicForgeErrorKind::Rejected,
            GitLabErrorKind::MalformedResponse
            | GitLabErrorKind::LimitExceeded
            | GitLabErrorKind::OffOrigin => EpicForgeErrorKind::MalformedResponse,
            GitLabErrorKind::Transport | GitLabErrorKind::DeadlineExceeded => {
                EpicForgeErrorKind::Transport
            }
            GitLabErrorKind::Cancelled => EpicForgeErrorKind::Cancelled,
        };
        Self::new(kind, error.to_string())
    }
}

impl From<GitHubOperationError> for EpicForgeError {
    fn from(error: GitHubOperationError) -> Self {
        let kind = match error.kind() {
            GitHubOperationErrorKind::InvalidInput => EpicForgeErrorKind::InvalidInput,
            GitHubOperationErrorKind::Authentication => EpicForgeErrorKind::Credential,
            GitHubOperationErrorKind::Permission | GitHubOperationErrorKind::SsoRequired => {
                EpicForgeErrorKind::Permission
            }
            GitHubOperationErrorKind::NotFound => EpicForgeErrorKind::NotFound,
            GitHubOperationErrorKind::RateLimited => EpicForgeErrorKind::RateLimited,
            GitHubOperationErrorKind::MalformedResponse
            | GitHubOperationErrorKind::LimitExceeded => EpicForgeErrorKind::MalformedResponse,
            GitHubOperationErrorKind::Transport
            | GitHubOperationErrorKind::Unreachable
            | GitHubOperationErrorKind::DeadlineExceeded => EpicForgeErrorKind::Transport,
            GitHubOperationErrorKind::AmbiguousMutation => EpicForgeErrorKind::Ambiguous,
            GitHubOperationErrorKind::Cancelled => EpicForgeErrorKind::Cancelled,
        };
        Self::new(kind, error.to_string())
    }
}

/// One epic interface for GitHub and GitLab.
///
/// Adding a child, adding or removing a blocker, and closing are idempotent and
/// proven by a read-back. Creating an epic is not idempotent: a retry can make
/// a second epic, so a caller never retries it blindly. Every operation refuses
/// a reference or project on the other forge with `InvalidInput`.
pub trait EpicForge: Send + Sync {
    /// Report whether the project's forge offers epics and blocking links.
    fn capabilities<'a>(
        &'a self,
        project: &'a ForgeProject,
        cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, EpicCapabilities>;

    /// Read one epic. A reference to an item that is not an epic is `NotAnEpic`.
    fn read_epic<'a>(
        &'a self,
        epic: &'a EpicRef,
        cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, Epic>;

    /// List an epic's direct children with their state, blockers, and full
    /// project references, and report any nested epic.
    fn list_children<'a>(
        &'a self,
        epic: &'a EpicRef,
        cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, EpicChildren>;

    /// Create an open epic for the project. `title` carries no identity
    /// prefix: GitHub adds `[EPIC] `, GitLab adds none. On GitLab the epic
    /// lives in the project's parent group.
    fn create_epic<'a>(
        &'a self,
        project: &'a ForgeProject,
        title: &'a str,
        body: &'a str,
        cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, Epic>;

    /// Make `child` a direct child of `epic`. On GitHub the child also blocks
    /// the epic and must be in the epic's repository; on GitLab it does not
    /// block the epic and may be in any project.
    fn add_child<'a>(
        &'a self,
        epic: &'a EpicRef,
        child: &'a EpicChildRef,
        cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, EpicMutation>;

    /// Make `blocker` block `leaf`. On GitHub both must be in one repository.
    fn add_leaf_blocker<'a>(
        &'a self,
        leaf: &'a EpicChildRef,
        blocker: &'a EpicChildRef,
        cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, EpicMutation>;

    /// Stop `blocker` blocking `leaf`.
    fn remove_leaf_blocker<'a>(
        &'a self,
        leaf: &'a EpicChildRef,
        blocker: &'a EpicChildRef,
        cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, EpicMutation>;

    /// Close an epic once [`require_closable`] accepts its children.
    fn close_epic<'a>(
        &'a self,
        epic: &'a EpicRef,
        cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, EpicMutation>;

    /// Return what closed an item, or `None` while it is open.
    fn closed_by<'a>(
        &'a self,
        item: &'a EpicChildRef,
        cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, Option<ItemCloser>>;
}

/// Implement [`EpicForge`] by delegating to a forge adapter's inherent methods.
///
/// The methods are `probe`, `read`, `children`, `create`, `attach`,
/// `set_blocker` (`true` adds, `false` removes), `close`, and `closer`.
/// Each adapter keeps its own logic; only the boxing is shared.
#[macro_export]
macro_rules! impl_epic_forge {
    ($forge:ty) => {
        impl $crate::epic_forge::EpicForge for $forge {
            fn capabilities<'a>(
                &'a self,
                project: &'a $crate::epic_forge::ForgeProject,
                cancellation: &'a dyn $crate::ProcessCancellation,
            ) -> $crate::epic_forge::EpicForgeFuture<'a, $crate::epic_forge::EpicCapabilities>
            {
                Box::pin(self.probe(project, cancellation))
            }

            fn read_epic<'a>(
                &'a self,
                epic: &'a $crate::forge::EpicRef,
                cancellation: &'a dyn $crate::ProcessCancellation,
            ) -> $crate::epic_forge::EpicForgeFuture<'a, $crate::epic_forge::Epic> {
                Box::pin(self.read(epic, cancellation))
            }

            fn list_children<'a>(
                &'a self,
                epic: &'a $crate::forge::EpicRef,
                cancellation: &'a dyn $crate::ProcessCancellation,
            ) -> $crate::epic_forge::EpicForgeFuture<'a, $crate::epic_forge::EpicChildren> {
                Box::pin(self.children(epic, cancellation))
            }

            fn create_epic<'a>(
                &'a self,
                project: &'a $crate::epic_forge::ForgeProject,
                title: &'a str,
                body: &'a str,
                cancellation: &'a dyn $crate::ProcessCancellation,
            ) -> $crate::epic_forge::EpicForgeFuture<'a, $crate::epic_forge::Epic> {
                Box::pin(self.create(project, title, body, cancellation))
            }

            fn add_child<'a>(
                &'a self,
                epic: &'a $crate::forge::EpicRef,
                child: &'a $crate::forge::EpicChildRef,
                cancellation: &'a dyn $crate::ProcessCancellation,
            ) -> $crate::epic_forge::EpicForgeFuture<'a, $crate::epic_forge::EpicMutation> {
                Box::pin(self.attach(epic, child, cancellation))
            }

            fn add_leaf_blocker<'a>(
                &'a self,
                leaf: &'a $crate::forge::EpicChildRef,
                blocker: &'a $crate::forge::EpicChildRef,
                cancellation: &'a dyn $crate::ProcessCancellation,
            ) -> $crate::epic_forge::EpicForgeFuture<'a, $crate::epic_forge::EpicMutation> {
                Box::pin(self.set_blocker(leaf, blocker, true, cancellation))
            }

            fn remove_leaf_blocker<'a>(
                &'a self,
                leaf: &'a $crate::forge::EpicChildRef,
                blocker: &'a $crate::forge::EpicChildRef,
                cancellation: &'a dyn $crate::ProcessCancellation,
            ) -> $crate::epic_forge::EpicForgeFuture<'a, $crate::epic_forge::EpicMutation> {
                Box::pin(self.set_blocker(leaf, blocker, false, cancellation))
            }

            fn close_epic<'a>(
                &'a self,
                epic: &'a $crate::forge::EpicRef,
                cancellation: &'a dyn $crate::ProcessCancellation,
            ) -> $crate::epic_forge::EpicForgeFuture<'a, $crate::epic_forge::EpicMutation> {
                Box::pin(self.close(epic, cancellation))
            }

            fn closed_by<'a>(
                &'a self,
                item: &'a $crate::forge::EpicChildRef,
                cancellation: &'a dyn $crate::ProcessCancellation,
            ) -> $crate::epic_forge::EpicForgeFuture<
                'a,
                Option<$crate::epic_forge::ItemCloser>,
            > {
                Box::pin(self.closer(item, cancellation))
            }
        }
    };
}

/// The close guard: an epic closes only when it has no nested epic and every
/// leaf is closed.
///
/// # Errors
/// Returns `NestedEpic` or `OpenChildren` naming the offending children.
pub fn require_closable(children: &EpicChildren) -> Result<(), EpicForgeError> {
    if !children.nested_epics.is_empty() {
        return Err(EpicForgeError::new(
            EpicForgeErrorKind::NestedEpic,
            join(children.nested_epics.iter()),
        ));
    }
    let open: Vec<_> = children
        .leaves
        .iter()
        .filter(|leaf| leaf.state == ItemState::Open)
        .map(|leaf| &leaf.reference)
        .collect();
    if open.is_empty() {
        Ok(())
    } else {
        Err(EpicForgeError::new(
            EpicForgeErrorKind::OpenChildren,
            join(open.into_iter()),
        ))
    }
}

fn join<T: fmt::Display>(items: impl Iterator<Item = T>) -> String {
    items
        .map(|item| item.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Report whether a GitHub issue title marks an epic: `[EPIC] ` or a legacy
/// umbrella form, after an optional `[IMPLEMENTING] ` or `[DONE] ` prefix.
#[must_use]
pub fn is_github_epic_title(title: &str) -> bool {
    let bare = title
        .strip_prefix(IMPLEMENTING_PREFIX)
        .or_else(|| title.strip_prefix(DONE_PREFIX))
        .unwrap_or(title);
    bare.starts_with(EPIC_PREFIX) || is_controlling_umbrella_title(title)
}

/// Build the `InvalidInput` error for a reference or project on the other forge.
#[must_use]
pub fn wrong_forge(what: &impl fmt::Display) -> EpicForgeError {
    EpicForgeError::new(
        EpicForgeErrorKind::InvalidInput,
        format!("{what} is not on this forge"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gitlab::GitLabNamespacePath;

    fn leaf(text: &str, state: ItemState) -> EpicLeaf {
        EpicLeaf {
            reference: EpicChildRef::GitLab {
                project: GitLabProjectPath::parse(text).expect("project"),
                iid: 1,
            },
            state,
            blockers: Vec::new(),
        }
    }

    #[test]
    fn the_close_guard_refuses_open_leaves_and_nested_epics() {
        assert_eq!(require_closable(&EpicChildren::default()), Ok(()));
        let closed = EpicChildren {
            leaves: vec![leaf("g/p", ItemState::Closed)],
            nested_epics: Vec::new(),
        };
        assert_eq!(require_closable(&closed), Ok(()));
        let open = EpicChildren {
            leaves: vec![leaf("g/p", ItemState::Closed), leaf("g/q", ItemState::Open)],
            nested_epics: Vec::new(),
        };
        let error = require_closable(&open).expect_err("open leaf");
        assert_eq!(error.kind(), EpicForgeErrorKind::OpenChildren);
        assert_eq!(error.detail(), "g/q#1");
        let nested = EpicChildren {
            leaves: Vec::new(),
            nested_epics: vec![EpicRef::GitLab {
                group: GitLabNamespacePath::parse("g").expect("group"),
                iid: 3,
            }],
        };
        let error = require_closable(&nested).expect_err("nested epic");
        assert_eq!(error.kind(), EpicForgeErrorKind::NestedEpic);
        assert_eq!(error.to_string(), "nested epics are not supported: g&3");
    }

    #[test]
    fn github_epic_titles_accept_epic_and_legacy_umbrella_forms() {
        for title in [
            "[EPIC] Ship it",
            "[IMPLEMENTING] [EPIC] Ship it",
            "[DONE] [EPIC] Ship it",
            "[UMBRELLA] Ship it",
            "[IMPLEMENTING] [UMBRELLA] Ship it",
        ] {
            assert!(is_github_epic_title(title), "{title}");
        }
        for title in ["Ship it", "[LEAF OF 3] Ship it", "[EPIC]Ship it"] {
            assert!(!is_github_epic_title(title), "{title}");
        }
    }

    #[test]
    fn gitlab_errors_map_to_epic_error_kinds() {
        let cases = [
            (GitLabErrorKind::Credential, EpicForgeErrorKind::Credential),
            (
                GitLabErrorKind::InsufficientScope,
                EpicForgeErrorKind::Credential,
            ),
            (
                GitLabErrorKind::NotFoundOrNoAccess,
                EpicForgeErrorKind::NotFound,
            ),
            (
                GitLabErrorKind::NoPermission,
                EpicForgeErrorKind::Permission,
            ),
            (
                GitLabErrorKind::RateLimited,
                EpicForgeErrorKind::RateLimited,
            ),
            (GitLabErrorKind::Conflict, EpicForgeErrorKind::Conflict),
            (
                GitLabErrorKind::UnsupportedVersion,
                EpicForgeErrorKind::Unavailable,
            ),
            (
                GitLabErrorKind::FeatureUnavailable,
                EpicForgeErrorKind::Unavailable,
            ),
            (
                GitLabErrorKind::PersonalNamespace,
                EpicForgeErrorKind::PersonalNamespace,
            ),
            (
                GitLabErrorKind::InvalidInput,
                EpicForgeErrorKind::InvalidInput,
            ),
            (GitLabErrorKind::Rejected, EpicForgeErrorKind::Rejected),
            (GitLabErrorKind::NotMergeable, EpicForgeErrorKind::Rejected),
            (GitLabErrorKind::HeadMismatch, EpicForgeErrorKind::Rejected),
            (GitLabErrorKind::MergeFailed, EpicForgeErrorKind::Rejected),
            (
                GitLabErrorKind::MalformedResponse,
                EpicForgeErrorKind::MalformedResponse,
            ),
            (
                GitLabErrorKind::LimitExceeded,
                EpicForgeErrorKind::MalformedResponse,
            ),
            (
                GitLabErrorKind::OffOrigin,
                EpicForgeErrorKind::MalformedResponse,
            ),
            (GitLabErrorKind::Transport, EpicForgeErrorKind::Transport),
            (
                GitLabErrorKind::DeadlineExceeded,
                EpicForgeErrorKind::Transport,
            ),
            (GitLabErrorKind::Cancelled, EpicForgeErrorKind::Cancelled),
        ];
        for (gitlab, expected) in cases {
            let error = EpicForgeError::from(GitLabError::new(gitlab, None, "detail"));
            assert_eq!(error.kind(), expected, "{gitlab:?}");
            assert!(error.to_string().contains("detail"));
            assert_ne!(expected.label(), "");
        }
    }

    #[test]
    fn github_errors_map_to_epic_error_kinds() {
        let cases = [
            (
                GitHubOperationErrorKind::InvalidInput,
                EpicForgeErrorKind::InvalidInput,
            ),
            (
                GitHubOperationErrorKind::Authentication,
                EpicForgeErrorKind::Credential,
            ),
            (
                GitHubOperationErrorKind::Permission,
                EpicForgeErrorKind::Permission,
            ),
            (
                GitHubOperationErrorKind::SsoRequired,
                EpicForgeErrorKind::Permission,
            ),
            (
                GitHubOperationErrorKind::NotFound,
                EpicForgeErrorKind::NotFound,
            ),
            (
                GitHubOperationErrorKind::RateLimited,
                EpicForgeErrorKind::RateLimited,
            ),
            (
                GitHubOperationErrorKind::MalformedResponse,
                EpicForgeErrorKind::MalformedResponse,
            ),
            (
                GitHubOperationErrorKind::LimitExceeded,
                EpicForgeErrorKind::MalformedResponse,
            ),
            (
                GitHubOperationErrorKind::Transport,
                EpicForgeErrorKind::Transport,
            ),
            (
                GitHubOperationErrorKind::Unreachable,
                EpicForgeErrorKind::Transport,
            ),
            (
                GitHubOperationErrorKind::DeadlineExceeded,
                EpicForgeErrorKind::Transport,
            ),
            (
                GitHubOperationErrorKind::AmbiguousMutation,
                EpicForgeErrorKind::Ambiguous,
            ),
            (
                GitHubOperationErrorKind::Cancelled,
                EpicForgeErrorKind::Cancelled,
            ),
        ];
        for (github, expected) in cases {
            let error = EpicForgeError::from(GitHubOperationError::new(github, None, None, "x"));
            assert_eq!(error.kind(), expected, "{github:?}");
        }
        for kind in [
            EpicForgeErrorKind::NotAnEpic,
            EpicForgeErrorKind::ChildOfAnotherEpic,
        ] {
            assert_ne!(kind.label(), "");
        }
        assert_eq!(
            EpicForgeError::new(EpicForgeErrorKind::Ambiguous, "").to_string(),
            "epic change could not be proven"
        );
        let project = ForgeProject::GitHub(GitHubRepositoryRef::new("o", "r").expect("repo"));
        assert_eq!(project.to_string(), "o/r");
        assert_eq!(
            wrong_forge(&project).kind(),
            EpicForgeErrorKind::InvalidInput
        );
        let project = ForgeProject::GitLab(GitLabProjectPath::parse("g/p").expect("project"));
        assert_eq!(wrong_forge(&project).detail(), "g/p is not on this forge");
    }
}
