//! One owner for running a command's GitLab work, the GitLab twin of
//! [`crate::github_service`].
//!
//! A command ported to GitLab first asks [`gitlab_origin`] whether the
//! `origin` remote is on GitLab. When it is, the command runs its operation on
//! the GitLab issue-mutation owner through [`with_gitlab_owner`], which builds
//! the single GitLab client from the `glab` credential for that host and reads
//! the lifecycle status and label names from the environment.

use crate::github_service::{ServiceFailure, service_setup};
use larch_adapters::{
    TokioProcessRunner,
    forge::{GitLabOrigin, resolve_gitlab_origin},
    gitlab::{GitLabClient, GitLabIssueMutationOwner},
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::gitlab::{
    GitLabLifecycleConfig, GitLabNamespacePath, GitLabProjectPath, GitLabReference,
    GitLabTransportPolicy, parse_iid,
};
use std::{env, path::Path, sync::Arc, thread};

/// Return the GitLab `origin` of the repository at `working_directory`.
///
/// `None` means the command keeps its GitHub path, whose own guard refuses a
/// GitLab `origin` it cannot prove. The lookup runs on its own thread so a
/// caller inside a runtime never nests one.
#[must_use]
pub fn gitlab_origin(working_directory: &Path) -> Option<GitLabOrigin> {
    thread::scope(|scope| {
        scope
            .spawn(|| {
                let runtime = LarchRuntime::new().ok()?;
                runtime.block_on(async {
                    resolve_gitlab_origin(
                        &TokioProcessRunner::default(),
                        working_directory,
                        &Cancellation::new(),
                    )
                    .await
                    .ok()
                    .flatten()
                })
            })
            .join()
            .ok()
            .flatten()
    })
}

/// Return the GitLab `origin` of the current directory's repository.
#[must_use]
pub fn current_gitlab_origin() -> Option<GitLabOrigin> {
    env::current_dir()
        .ok()
        .and_then(|directory| gitlab_origin(&directory))
}

/// Resolve `--issue` on GitLab: a bare iid names an issue in the `origin`
/// project, `group/project#iid` an issue elsewhere, and `group&iid` an epic.
///
/// # Errors
/// Returns `()` for any other text.
pub fn gitlab_item(
    text: &str,
    project: &GitLabProjectPath,
) -> Result<(GitLabNamespacePath, u64), ()> {
    if text.bytes().all(|byte| byte.is_ascii_digit()) {
        let iid = parse_iid(text).map_err(drop)?;
        let namespace = GitLabNamespacePath::parse(project.as_str()).map_err(drop)?;
        return Ok((namespace, iid));
    }
    match GitLabReference::parse(text).map_err(drop)? {
        GitLabReference::Issue { project, iid } => GitLabNamespacePath::parse(project.as_str())
            .map(|namespace| (namespace, iid))
            .map_err(drop),
        GitLabReference::Epic { group, iid } => Ok((group, iid)),
        _ => Err(()),
    }
}

/// Run one operation on the GitLab issue-mutation owner for `origin`.
///
/// # Errors
/// Returns [`ServiceFailure::Setup`] when the runtime, the lifecycle settings,
/// the credential, or the client cannot be built, and
/// [`ServiceFailure::Operation`] when the operation fails.
pub fn with_gitlab_owner<T>(
    origin: &GitLabOrigin,
    operation: impl AsyncFnOnce(&GitLabIssueMutationOwner<'_>, &Cancellation) -> Result<T, String>,
) -> Result<T, ServiceFailure> {
    let lifecycle = GitLabLifecycleConfig::from_lookup(|name| env::var(name).ok())
        .map_err(|error| ServiceFailure::Setup(error.to_string()))?;
    let (working_directory, runtime) = service_setup()?;
    runtime.block_on(async {
        let cancellation = Cancellation::new();
        let client = GitLabClient::connect_with_glab(
            Arc::new(TokioProcessRunner::default()),
            &working_directory,
            GitLabTransportPolicy::for_host(origin.host.clone()),
            &cancellation,
        )
        .await
        .map_err(|error| ServiceFailure::Setup(error.to_string()))?;
        let owner = GitLabIssueMutationOwner::new(&client, lifecycle);
        operation(&owner, &cancellation)
            .await
            .map_err(ServiceFailure::Operation)
    })
}

#[cfg(test)]
mod tests {
    use super::{current_gitlab_origin, gitlab_item, gitlab_origin};
    use larch_core::gitlab::GitLabProjectPath;

    #[test]
    fn an_issue_argument_names_an_issue_or_an_epic_on_gitlab() {
        let project = GitLabProjectPath::parse("group/sub/project").expect("project");
        let item = |text: &str| {
            gitlab_item(text, &project).map(|(namespace, iid)| (namespace.to_string(), iid))
        };
        assert_eq!(item("7"), Ok((String::from("group/sub/project"), 7)));
        assert_eq!(item("other/repo#3"), Ok((String::from("other/repo"), 3)));
        assert_eq!(item("group&5"), Ok((String::from("group"), 5)));
        for refused in ["0", "", "group/project!4", "-1", "x", "group&0"] {
            assert_eq!(item(refused), Err(()), "{refused:?}");
        }
    }

    #[test]
    fn a_directory_outside_a_gitlab_repository_has_no_gitlab_origin() {
        let directory = tempfile::tempdir().expect("directory");
        assert_eq!(gitlab_origin(directory.path()), None);
        assert_eq!(current_gitlab_origin(), None);
    }
}
