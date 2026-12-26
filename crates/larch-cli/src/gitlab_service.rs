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
#[cfg(test)]
use std::cell::RefCell;
use std::{env, path::Path, sync::Arc, thread};

#[cfg(test)]
std::thread_local! {
    /// Per-test substitute for the `origin` remote and the GitLab it names:
    /// the origin and the loopback base URL a fake GitLab listens on.
    static TEST_GITLAB: RefCell<Option<(GitLabOrigin, String)>> = const { RefCell::new(None) };
    /// Per-test lifecycle settings, read in place of the environment.
    static TEST_LIFECYCLE: RefCell<Option<Vec<(&'static str, &'static str)>>> =
        const { RefCell::new(None) };
}

/// Run one command-unit-test action with only `settings` as the lifecycle
/// settings [`with_gitlab_owner`] reads.
#[cfg(test)]
pub fn with_test_lifecycle<T>(
    settings: &[(&'static str, &'static str)],
    action: impl FnOnce() -> T,
) -> T {
    let _ = TEST_LIFECYCLE.replace(Some(settings.to_vec()));
    let outcome = action();
    let _ = TEST_LIFECYCLE.replace(None);
    outcome
}

/// Read one lifecycle setting.
fn lifecycle_setting(name: &str) -> Option<String> {
    #[cfg(test)]
    if let Some(settings) = TEST_LIFECYCLE.with(|slot| slot.borrow().clone()) {
        return settings
            .iter()
            .find(|(setting, _)| *setting == name)
            .map(|(_, value)| (*value).to_owned());
    }
    env::var(name).ok()
}

/// Run one command-unit-test action against a loopback GitLab at `base_url`,
/// as if `origin` were on GitLab.
#[cfg(test)]
pub fn with_test_gitlab<T>(origin: GitLabOrigin, base_url: &str, action: impl FnOnce() -> T) -> T {
    TEST_GITLAB.with(|slot| {
        assert!(
            slot.replace(Some((origin, base_url.to_owned()))).is_none(),
            "a command test cannot nest GitLab substitutes"
        );
        let outcome = action();
        let _ = slot.replace(None);
        outcome
    })
}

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
    #[cfg(test)]
    if let Some((origin, _)) = TEST_GITLAB.with(|slot| slot.borrow().clone()) {
        return Some(origin);
    }
    env::current_dir()
        .ok()
        .and_then(|directory| gitlab_origin(&directory))
}

/// Check that a `--repo` value names the `origin` project, as `issue
/// resolve-repo` prints it. An empty value names it implicitly.
///
/// # Errors
/// Returns a refusal naming both projects for any other value.
pub fn require_origin_project(origin: &GitLabOrigin, repo: &str) -> Result<(), String> {
    if repo.is_empty() || repo == origin.project.as_str() {
        Ok(())
    } else {
        Err(format!(
            "--repo {repo} does not name the GitLab origin project {}",
            origin.project
        ))
    }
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
    let lifecycle = GitLabLifecycleConfig::from_lookup(lifecycle_setting)
        .map_err(|error| ServiceFailure::Setup(error.to_string()))?;
    with_gitlab_client(origin, async |client, cancellation| {
        operation(
            &GitLabIssueMutationOwner::new(client, lifecycle),
            cancellation,
        )
        .await
    })
}

/// Run one `/issue` operation that reads and writes no lifecycle state on the
/// GitLab issue-mutation owner: filing, or a link on an issue the same batch
/// just filed ([`DependencyTargetCheck::OwnTarget`]).
///
/// The lifecycle settings are not consulted, so a malformed one does not stop
/// it. A dependency write that checks its target needs the configured names and
/// goes through [`with_gitlab_owner`].
///
/// [`DependencyTargetCheck::OwnTarget`]: larch_adapters::github::DependencyTargetCheck::OwnTarget
///
/// # Errors
/// As [`with_gitlab_owner`], without the lifecycle-settings refusal.
pub fn with_gitlab_filing<T>(
    origin: &GitLabOrigin,
    operation: impl AsyncFnOnce(&GitLabIssueMutationOwner<'_>, &Cancellation) -> Result<T, String>,
) -> Result<T, ServiceFailure> {
    with_gitlab_client(origin, async |client, cancellation| {
        let owner = GitLabIssueMutationOwner::new(client, GitLabLifecycleConfig::default());
        operation(&owner, cancellation).await
    })
}

/// Run one operation on the single GitLab client for `origin`'s host.
pub fn with_gitlab_client<T>(
    origin: &GitLabOrigin,
    operation: impl AsyncFnOnce(&GitLabClient, &Cancellation) -> Result<T, String>,
) -> Result<T, ServiceFailure> {
    let (working_directory, runtime) = service_setup()?;
    runtime.block_on(async {
        let cancellation = Cancellation::new();
        let policy = GitLabTransportPolicy::for_host(origin.host.clone());
        #[cfg(test)]
        if let Some((_, base_url)) = TEST_GITLAB.with(|slot| slot.borrow().clone()) {
            let client = test_client(&base_url, &working_directory, policy).await?;
            return operation(&client, &cancellation)
                .await
                .map_err(ServiceFailure::Operation);
        }
        let client = GitLabClient::connect_with_glab(
            Arc::new(TokioProcessRunner::default()),
            &working_directory,
            policy,
            &cancellation,
        )
        .await
        .map_err(|error| ServiceFailure::Setup(error.to_string()))?;
        operation(&client, &cancellation)
            .await
            .map_err(ServiceFailure::Operation)
    })
}

/// Build a client for the loopback GitLab a command test substituted.
#[cfg(test)]
async fn test_client(
    base_url: &str,
    working_directory: &Path,
    policy: GitLabTransportPolicy,
) -> Result<GitLabClient, ServiceFailure> {
    use larch_test_support::{FakeProcessRunner, ProcessOutputBuilder};
    let runner = FakeProcessRunner::new([Ok(ProcessOutputBuilder::success()
        .stdout(b"glpat-command\n".to_vec())
        .build())]);
    let source = larch_adapters::gitlab::GlabCredentialSource::new(
        Arc::new(runner),
        working_directory,
        policy.host().clone(),
    );
    GitLabClient::for_test(base_url, Box::new(source), policy)
        .await
        .map_err(|error| ServiceFailure::Setup(error.to_string()))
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
