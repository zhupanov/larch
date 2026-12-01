//! Forge selection for the repository larch runs in.
//!
//! The `origin` remote comes from the gix read port, the explicit GitLab host
//! from `LARCH_GITLAB_HOST`, and a glab login from the closed
//! `glab config get token` operation. The decision itself is
//! [`larch_core::forge::resolve_forge`].

use crate::GixRepository;
use larch_core::{
    ExternalProcessRunner, ProcessCancellation, RepositoryRead, env as larch_env,
    forge::{Forge, ForgeError, ForgeGuardError, guard_github_only, resolve_forge},
    gitlab::{GitLabHost, GitLabProjectPath, GitLabRemote, acquire_gitlab_token},
};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Guard decisions this process already made, by working directory, so the
/// command-family guard and each GitHub client share one `glab` lookup.
static GUARD_DECISIONS: Mutex<Vec<(PathBuf, Result<(), ForgeGuardError>)>> = Mutex::new(Vec::new());

/// Select the forge from the `origin` remote of the repository at `working_directory`.
///
/// # Errors
/// Returns the typed [`ForgeError`] when `origin` is missing, malformed, or on
/// a host that is neither github.com nor a known GitLab host.
pub async fn resolve_origin_forge<R: ExternalProcessRunner + ?Sized>(
    runner: &R,
    working_directory: &Path,
    cancellation: &dyn ProcessCancellation,
) -> Result<Forge, ForgeError> {
    resolve_origin_forge_with(
        |name| std::env::var(name).ok(),
        runner,
        working_directory,
        cancellation,
    )
    .await
}

/// A GitLab `origin`: the API host larch talks to and the project path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabOrigin {
    pub host: GitLabHost,
    pub project: GitLabProjectPath,
}

impl GitLabOrigin {
    /// The repository identity a session records: the host, then the project path.
    #[must_use]
    pub fn identity(&self) -> String {
        format!("{}/{}", self.host.authority(), self.project)
    }
}

/// Return the GitLab host and project of `origin` when [`resolve_origin_forge`]
/// selects GitLab, and `None` for a GitHub `origin`.
///
/// # Errors
/// Returns the typed [`ForgeError`] of the forge selection, and
/// `InvalidOrigin` when a GitLab `origin` names no project path.
pub async fn resolve_gitlab_origin<R: ExternalProcessRunner + ?Sized>(
    runner: &R,
    working_directory: &Path,
    cancellation: &dyn ProcessCancellation,
) -> Result<Option<GitLabOrigin>, ForgeError> {
    gitlab_origin_with(
        |name| std::env::var(name).ok(),
        runner,
        working_directory,
        cancellation,
    )
    .await
}

/// [`resolve_gitlab_origin`] with an injected environment lookup.
async fn gitlab_origin_with<R: ExternalProcessRunner + ?Sized>(
    lookup: impl Fn(&str) -> Option<String>,
    runner: &R,
    working_directory: &Path,
    cancellation: &dyn ProcessCancellation,
) -> Result<Option<GitLabOrigin>, ForgeError> {
    let Forge::GitLab(host) =
        resolve_origin_forge_with(lookup, runner, working_directory, cancellation).await?
    else {
        return Ok(None);
    };
    let remote = origin_url(working_directory)
        .and_then(|url| GitLabRemote::parse(&url).ok())
        .ok_or(ForgeError::InvalidOrigin)?;
    Ok(Some(GitLabOrigin {
        host,
        project: remote.project().clone(),
    }))
}

/// Refuse a GitLab `origin` for a command that is not yet ported to GitLab.
///
/// Every GitHub client is built behind this guard, so a command that reads or
/// mutates forge state stops before any request. The policy is
/// [`guard_github_only`]. A command ported to GitLab selects its forge with
/// [`resolve_origin_forge`] and never builds a GitHub client for a GitLab
/// `origin`. The decision is made once per working directory and process.
///
/// # Errors
/// Returns [`ForgeGuardError`] when `origin` is on GitLab or
/// `LARCH_GITLAB_HOST` is malformed.
pub async fn refuse_unported_forge<R: ExternalProcessRunner + ?Sized>(
    runner: &R,
    working_directory: &Path,
    cancellation: &dyn ProcessCancellation,
) -> Result<(), ForgeGuardError> {
    let cached = GUARD_DECISIONS.lock().ok().and_then(|decisions| {
        decisions
            .iter()
            .find(|(directory, _)| directory == working_directory)
            .map(|(_, decision)| decision.clone())
    });
    if let Some(decision) = cached {
        return decision;
    }
    let decision = refuse_unported_forge_with(
        |name| std::env::var(name).ok(),
        runner,
        working_directory,
        cancellation,
    )
    .await;
    if let Ok(mut decisions) = GUARD_DECISIONS.lock() {
        decisions.push((working_directory.to_path_buf(), decision.clone()));
    }
    decision
}

/// [`refuse_unported_forge`] with an injected environment lookup.
async fn refuse_unported_forge_with<R: ExternalProcessRunner + ?Sized>(
    lookup: impl Fn(&str) -> Option<String>,
    runner: &R,
    working_directory: &Path,
    cancellation: &dyn ProcessCancellation,
) -> Result<(), ForgeGuardError> {
    guard_github_only(
        resolve_origin_forge_with(lookup, runner, working_directory, cancellation).await,
    )
}

/// [`resolve_origin_forge`] with an injected environment lookup.
async fn resolve_origin_forge_with<R: ExternalProcessRunner + ?Sized>(
    lookup: impl Fn(&str) -> Option<String>,
    runner: &R,
    working_directory: &Path,
    cancellation: &dyn ProcessCancellation,
) -> Result<Forge, ForgeError> {
    let origin_url = origin_url(working_directory);
    let explicit = lookup(larch_env::LARCH_GITLAB_HOST);
    resolve_forge(
        origin_url.as_deref(),
        explicit.as_deref(),
        |host| async move {
            acquire_gitlab_token(runner, working_directory, &host, cancellation)
                .await
                .is_ok()
        },
    )
    .await
}

/// Return the `origin` fetch URL of the repository containing `working_directory`.
fn origin_url(working_directory: &Path) -> Option<String> {
    GixRepository::discover(working_directory)
        .ok()?
        .remotes()
        .ok()?
        .into_iter()
        .find(|remote| remote.name == b"origin")?
        .fetch_url
        .and_then(|url| String::from_utf8(url).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use larch_core::{
        ExternalProgram, GitLabCliOperation, ProcessError, ProcessFuture, ProcessOutput,
        ProcessRequest, ProcessStatus, gitlab::GitLabHost,
    };
    use larch_test_support::{GitFixture, GitRepositoryBuilder};
    use std::{
        future::{self, Future},
        pin::Pin,
        sync::Mutex,
        task::{Context, Poll, Waker},
    };

    fn block_on<F: Future>(future: F) -> F::Output {
        let mut context = Context::from_waker(Waker::noop());
        let mut future = Box::pin(future);
        loop {
            if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
                return output;
            }
        }
    }

    struct NeverCancelled;

    impl ProcessCancellation for NeverCancelled {
        fn is_cancelled(&self) -> bool {
            false
        }

        fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(future::pending())
        }
    }

    /// Answers every glab token lookup with `stdout` and records each request.
    struct GlabRunner {
        stdout: &'static [u8],
        requests: Mutex<Vec<ProcessRequest>>,
    }

    impl GlabRunner {
        const fn new(stdout: &'static [u8]) -> Self {
            Self {
                stdout,
                requests: Mutex::new(Vec::new()),
            }
        }

        fn programs(&self) -> Vec<ExternalProgram> {
            self.requests
                .lock()
                .expect("requests")
                .iter()
                .map(|request| request.program().clone())
                .collect()
        }
    }

    impl ExternalProcessRunner for GlabRunner {
        fn run<'a>(
            &'a self,
            request: ProcessRequest,
            _cancellation: &'a dyn ProcessCancellation,
        ) -> ProcessFuture<'a> {
            let program = request.program().clone();
            self.requests.lock().expect("requests").push(request);
            let result: Result<ProcessOutput, ProcessError> =
                if program == ExternalProgram::GitLab(GitLabCliOperation::ConfigGetToken) {
                    Ok(ProcessOutput::new(
                        ProcessStatus::new(true, Some(0)),
                        self.stdout.to_vec(),
                        Vec::new(),
                        false,
                        false,
                    ))
                } else {
                    panic!("unexpected process {program:?}")
                };
            Box::pin(async move { result })
        }
    }

    /// Build a fixture repository whose `origin` is `url`, or none.
    fn repository_with_origin(url: Option<&str>) -> larch_test_support::GitRepository {
        let repository = GitRepositoryBuilder::new(GitFixture::Unborn)
            .build()
            .expect("fixture repository");
        if let Some(url) = url {
            let output = repository
                .git(["remote", "add", "origin", url])
                .expect("add origin");
            assert!(output.success(), "git remote add origin");
        }
        repository
    }

    fn no_setting(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn the_forge_comes_from_the_origin_remote() {
        let runner = GlabRunner::new(b"");
        let github = repository_with_origin(Some("git@github.com:owner/repo.git"));
        assert_eq!(
            block_on(resolve_origin_forge(
                &runner,
                github.root(),
                &NeverCancelled
            )),
            Ok(Forge::GitHub)
        );

        let gitlab = repository_with_origin(Some("git@gitlab.example.com:group/project.git"));
        let setting = |name: &str| {
            assert_eq!(name, larch_env::LARCH_GITLAB_HOST);
            Some("gitlab.example.com".to_owned())
        };
        assert_eq!(
            block_on(resolve_origin_forge_with(
                setting,
                &runner,
                gitlab.root(),
                &NeverCancelled
            )),
            Ok(Forge::GitLab(
                GitLabHost::parse("gitlab.example.com").expect("host")
            ))
        );
        assert_eq!(runner.programs(), Vec::new());

        assert_eq!(
            block_on(resolve_origin_forge_with(
                no_setting,
                &runner,
                gitlab.root(),
                &NeverCancelled
            )),
            Err(ForgeError::UnknownHost(
                GitLabHost::parse("gitlab.example.com").expect("host")
            ))
        );
        assert_eq!(
            runner.programs(),
            [ExternalProgram::GitLab(GitLabCliOperation::ConfigGetToken)]
        );

        let none = repository_with_origin(None);
        assert_eq!(
            block_on(resolve_origin_forge_with(
                no_setting,
                &runner,
                none.root(),
                &NeverCancelled
            )),
            Err(ForgeError::MissingOrigin)
        );
    }

    #[test]
    fn a_gitlab_origin_names_its_api_host_and_project_path() {
        let runner = GlabRunner::new(b"");
        let gitlab = repository_with_origin(Some(
            "ssh://git@gitlab.example.com:2222/group/sub/project.git",
        ));
        let setting = |_: &str| Some("gitlab.example.com:8443".to_owned());
        let origin = block_on(gitlab_origin_with(
            setting,
            &runner,
            gitlab.root(),
            &NeverCancelled,
        ))
        .expect("forge")
        .expect("GitLab origin");
        assert_eq!(origin.project.as_str(), "group/sub/project");
        assert_eq!(
            origin.identity(),
            "gitlab.example.com:8443/group/sub/project"
        );

        let github = repository_with_origin(Some("git@github.com:owner/repo.git"));
        assert_eq!(
            block_on(gitlab_origin_with(
                no_setting,
                &runner,
                github.root(),
                &NeverCancelled
            )),
            Ok(None)
        );
        let none = repository_with_origin(None);
        assert_eq!(
            block_on(resolve_gitlab_origin(&runner, none.root(), &NeverCancelled)),
            Err(ForgeError::MissingOrigin)
        );
    }

    #[test]
    fn a_glab_login_makes_the_origin_gitlab() {
        let runner = GlabRunner::new(b"glpat-opaque\n");
        let gitlab = repository_with_origin(Some("https://gitlab.example.com/group/project.git"));
        assert_eq!(
            block_on(resolve_origin_forge_with(
                no_setting,
                &runner,
                gitlab.root(),
                &NeverCancelled
            )),
            Ok(Forge::GitLab(
                GitLabHost::parse("gitlab.example.com").expect("host")
            ))
        );
    }

    #[test]
    fn the_guard_refuses_only_a_gitlab_origin() {
        let runner = GlabRunner::new(b"glpat-opaque\n");
        let gitlab = repository_with_origin(Some("git@gitlab.example.com:group/project.git"));
        let error = block_on(refuse_unported_forge_with(
            no_setting,
            &runner,
            gitlab.root(),
            &NeverCancelled,
        ))
        .expect_err("GitLab origin");
        assert!(matches!(error, ForgeGuardError::Unsupported(_)));
        let malformed = |_: &str| Some("https://gitlab.example.com".to_owned());
        assert_eq!(
            block_on(refuse_unported_forge_with(
                malformed,
                &runner,
                gitlab.root(),
                &NeverCancelled
            )),
            Err(ForgeGuardError::Setting(ForgeError::InvalidGitLabHost))
        );

        let unknown = GlabRunner::new(b"");
        for origin in [
            Some("git@github.com:owner/repo.git"),
            Some("git@github-work:owner/repo.git"),
            Some("/srv/git/repo.git"),
            None,
        ] {
            let repository = repository_with_origin(origin);
            assert_eq!(
                block_on(refuse_unported_forge(
                    &unknown,
                    repository.root(),
                    &NeverCancelled
                )),
                Ok(()),
                "{origin:?}"
            );
        }
    }

    #[test]
    fn no_github_client_is_built_for_a_gitlab_origin() {
        // The runner answers only glab; a `gh auth token` request would panic.
        let runner = GlabRunner::new(b"glpat-opaque\n");
        let gitlab = repository_with_origin(Some("git@gitlab.example.com:group/project.git"));
        let error = block_on(crate::github::OctocrabGitHubService::from_gh(
            &runner,
            gitlab.root(),
            &NeverCancelled,
        ))
        .err()
        .expect("GitLab origin must be refused");
        assert!(matches!(
            error,
            crate::github::GitHubClientError::UnsupportedForge(_)
        ));
        assert!(error.to_string().starts_with("unsupported forge: "));
        assert_eq!(
            runner.programs(),
            [ExternalProgram::GitLab(GitLabCliOperation::ConfigGetToken)]
        );
        // The decision is reused, so a second client asks glab nothing more.
        assert!(
            block_on(crate::github::OctocrabGitHubService::from_gh(
                &runner,
                gitlab.root(),
                &NeverCancelled,
            ))
            .is_err()
        );
        assert_eq!(runner.programs().len(), 1);
    }
}
