//! GitLab credential acquisition through the authenticated GitLab CLI (`glab`).

use super::host::GitLabHost;
use crate::{
    ExternalProcessRunner, ExternalProgram, GitLabCliOperation, ProcessCancellation,
    ProcessErrorKind, ProcessRequest,
};
use std::{error::Error, fmt, num::NonZeroUsize, path::Path, time::Duration};

// The keyring may prompt on first use, so the lookup gets longer than `gh auth token`.
const TOKEN_TIMEOUT: Duration = Duration::from_secs(60);
const TOKEN_SHUTDOWN_GRACE: Duration = Duration::from_secs(1);
const TOKEN_OUTPUT_LIMIT: NonZeroUsize = NonZeroUsize::new(64 * 1024).unwrap();

/// Validated credential returned by `glab config get token --host <host>`.
///
/// This type deliberately does not implement `Debug` so derived diagnostics
/// cannot expose the credential.
#[derive(Clone, Eq, PartialEq)]
pub struct GitLabToken(String);

impl GitLabToken {
    /// Expose the credential only at the authenticated transport boundary.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

/// Reason GitLab credential acquisition failed before network access.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitLabTokenErrorKind {
    CliUnavailable,
    /// `glab` has no login for the host (it exits 0 with empty output).
    NotAuthenticated,
    Interrupted,
    InvalidOutput,
    InvalidWorkingDirectory,
}

/// Secret-free GitLab credential acquisition error naming the host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabTokenError {
    kind: GitLabTokenErrorKind,
    host: String,
}

impl GitLabTokenError {
    #[must_use]
    pub const fn kind(&self) -> GitLabTokenErrorKind {
        self.kind
    }

    fn new(kind: GitLabTokenErrorKind, host: &GitLabHost) -> Self {
        Self {
            kind,
            host: host.authority(),
        }
    }
}

impl fmt::Display for GitLabTokenError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let host = &self.host;
        match self.kind {
            GitLabTokenErrorKind::CliUnavailable => write!(
                formatter,
                "GitLab CLI (glab) is required; install glab and run `glab auth login --hostname {host}`"
            ),
            GitLabTokenErrorKind::NotAuthenticated => write!(
                formatter,
                "GitLab CLI is not logged in to {host}; run `glab auth login --hostname {host}`"
            ),
            GitLabTokenErrorKind::Interrupted => write!(
                formatter,
                "could not read the GitLab CLI credential for {host}; retry `glab config get token --host {host}`"
            ),
            GitLabTokenErrorKind::InvalidOutput => write!(
                formatter,
                "GitLab CLI returned an invalid credential for {host}; run `glab auth login --hostname {host}`"
            ),
            GitLabTokenErrorKind::InvalidWorkingDirectory => formatter
                .write_str("GitLab CLI credential lookup requires an absolute working directory"),
        }
    }
}

impl Error for GitLabTokenError {}

/// Read the sole GitLab credential through the closed `glab config get token` operation.
///
/// The runner's clean environment excludes `GITLAB_TOKEN`, `GITLAB_ACCESS_TOKEN`
/// and `OAUTH_TOKEN`, so a token only ever comes from a glab login for `host`.
///
/// # Errors
/// Returns a secret-free error when `glab` is absent, has no login for the host,
/// is interrupted, or returns malformed or truncated output.
pub async fn acquire_gitlab_token<R: ExternalProcessRunner + ?Sized>(
    runner: &R,
    working_directory: &Path,
    host: &GitLabHost,
    cancellation: &dyn ProcessCancellation,
) -> Result<GitLabToken, GitLabTokenError> {
    let request = ProcessRequest::new(
        ExternalProgram::GitLab(GitLabCliOperation::ConfigGetToken),
        [host.authority()],
        working_directory.to_path_buf(),
        TOKEN_TIMEOUT,
        TOKEN_SHUTDOWN_GRACE,
        TOKEN_OUTPUT_LIMIT,
    )
    .map_err(|_| GitLabTokenError::new(GitLabTokenErrorKind::InvalidWorkingDirectory, host))?;
    let output = runner.run(request, cancellation).await.map_err(|error| {
        let kind = match error.kind() {
            ProcessErrorKind::Cancelled | ProcessErrorKind::TimedOut => {
                GitLabTokenErrorKind::Interrupted
            }
            ProcessErrorKind::Spawn
            | ProcessErrorKind::Input
            | ProcessErrorKind::Wait
            | ProcessErrorKind::Capture
            | ProcessErrorKind::Termination => GitLabTokenErrorKind::CliUnavailable,
        };
        GitLabTokenError::new(kind, host)
    })?;
    if !output.status().success() {
        return Err(GitLabTokenError::new(
            GitLabTokenErrorKind::NotAuthenticated,
            host,
        ));
    }
    if output.stdout_truncated() || output.stderr_truncated() {
        return Err(GitLabTokenError::new(
            GitLabTokenErrorKind::InvalidOutput,
            host,
        ));
    }
    let raw = String::from_utf8(output.stdout().to_vec())
        .map_err(|_| GitLabTokenError::new(GitLabTokenErrorKind::InvalidOutput, host))?;
    let token = raw.trim();
    if token.is_empty() {
        return Err(GitLabTokenError::new(
            GitLabTokenErrorKind::NotAuthenticated,
            host,
        ));
    }
    if token.bytes().any(|byte| !byte.is_ascii_graphic()) {
        return Err(GitLabTokenError::new(
            GitLabTokenErrorKind::InvalidOutput,
            host,
        ));
    }
    Ok(GitLabToken(token.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ProcessError, ProcessFuture, ProcessOutput, ProcessStatus};
    use std::{
        future::{self, Future},
        sync::Mutex,
        task::{Context, Poll, Waker},
    };

    fn block_on<F: Future>(future: F) -> F::Output {
        let mut context = Context::from_waker(Waker::noop());
        let mut future = Box::pin(future);
        loop {
            match future.as_mut().poll(&mut context) {
                Poll::Ready(output) => return output,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    struct NeverCancelled;

    impl ProcessCancellation for NeverCancelled {
        fn is_cancelled(&self) -> bool {
            false
        }

        fn cancelled(&self) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(future::pending())
        }
    }

    struct FakeRunner {
        result: Mutex<Option<Result<ProcessOutput, ProcessError>>>,
        requests: Mutex<Vec<ProcessRequest>>,
    }

    impl FakeRunner {
        fn new(result: Result<ProcessOutput, ProcessError>) -> Self {
            Self {
                result: Mutex::new(Some(result)),
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl ExternalProcessRunner for FakeRunner {
        fn run<'a>(
            &'a self,
            request: ProcessRequest,
            _cancellation: &'a dyn ProcessCancellation,
        ) -> ProcessFuture<'a> {
            self.requests.lock().expect("request lock").push(request);
            let result = self
                .result
                .lock()
                .expect("result lock")
                .take()
                .expect("one fake result");
            Box::pin(async move { result })
        }
    }

    fn output(success: bool, stdout: &[u8], truncated: bool) -> ProcessOutput {
        ProcessOutput::new(
            ProcessStatus::new(success, Some(i32::from(!success))),
            stdout.to_vec(),
            Vec::new(),
            truncated,
            false,
        )
    }

    fn host() -> GitLabHost {
        GitLabHost::parse("gitlab.example.com:8443").expect("host")
    }

    fn acquire(
        result: Result<ProcessOutput, ProcessError>,
    ) -> Result<GitLabToken, GitLabTokenError> {
        let runner = FakeRunner::new(result);
        let cwd = std::env::current_dir().expect("cwd");
        block_on(acquire_gitlab_token(
            &runner,
            &cwd,
            &host(),
            &NeverCancelled,
        ))
    }

    #[test]
    fn token_lookup_uses_only_the_closed_glab_operation_for_the_named_host() {
        let runner = FakeRunner::new(Ok(output(true, b"glpat-opaque\n", false)));
        let cwd = std::env::current_dir().expect("cwd");
        let token = block_on(acquire_gitlab_token(
            &runner,
            &cwd,
            &host(),
            &NeverCancelled,
        ))
        .expect("token");

        assert_eq!(token.expose(), "glpat-opaque");
        let requests = runner.requests.into_inner().expect("requests");
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].program(),
            &ExternalProgram::GitLab(GitLabCliOperation::ConfigGetToken)
        );
        assert_eq!(requests[0].program().executable(), "glab");
        assert_eq!(requests[0].program().operation(), "gitlab.config-get-token");
        assert_ne!(requests[0].program().reason(), "");
        assert_eq!(
            requests[0].environment(),
            [] as [(crate::process::ChildEnvironment, std::ffi::OsString); 0]
        );
        let mut arguments = requests[0].arguments().to_vec();
        requests[0].program().append_fixed_arguments(&mut arguments);
        assert_eq!(
            arguments,
            [
                "config",
                "get",
                "token",
                "--host",
                "gitlab.example.com:8443"
            ]
            .map(std::ffi::OsString::from)
        );
    }

    #[test]
    fn empty_output_means_not_logged_in_to_the_host() {
        let error = acquire(Ok(output(true, b" \n", false)))
            .err()
            .expect("empty token must fail");
        assert_eq!(error.kind(), GitLabTokenErrorKind::NotAuthenticated);
        assert!(
            error
                .to_string()
                .contains("glab auth login --hostname gitlab.example.com:8443")
        );

        let error = acquire(Ok(output(false, b"", false)))
            .err()
            .expect("failed glab must fail");
        assert_eq!(error.kind(), GitLabTokenErrorKind::NotAuthenticated);
    }

    #[test]
    fn token_lookup_rejects_missing_cli_and_invalid_output() {
        let error = acquire(Err(ProcessError::new(
            ProcessErrorKind::Spawn,
            "raw process detail",
            None,
        )))
        .err()
        .expect("missing glab must fail");
        assert_eq!(error.kind(), GitLabTokenErrorKind::CliUnavailable);
        assert!(error.to_string().contains("install glab"));
        assert!(!error.to_string().contains("raw process detail"));

        let error = acquire(Err(ProcessError::new(
            ProcessErrorKind::TimedOut,
            "slow",
            None,
        )))
        .err()
        .expect("timeout must fail");
        assert_eq!(error.kind(), GitLabTokenErrorKind::Interrupted);

        for (stdout, truncated) in [
            (b"first\nsecond\n".as_slice(), false),
            (b"token".as_slice(), true),
            (b"\xff\xfe".as_slice(), false),
        ] {
            let error = acquire(Ok(output(true, stdout, truncated)))
                .err()
                .expect("invalid output must fail");
            assert_eq!(error.kind(), GitLabTokenErrorKind::InvalidOutput);
        }

        let runner = FakeRunner::new(Ok(output(true, b"unused", false)));
        let error = block_on(acquire_gitlab_token(
            &runner,
            Path::new("relative"),
            &host(),
            &NeverCancelled,
        ))
        .err()
        .expect("relative cwd must fail");
        assert_eq!(error.kind(), GitLabTokenErrorKind::InvalidWorkingDirectory);
        for kind in [
            GitLabTokenErrorKind::Interrupted,
            GitLabTokenErrorKind::InvalidOutput,
            GitLabTokenErrorKind::InvalidWorkingDirectory,
        ] {
            assert_ne!(GitLabTokenError::new(kind, &host()).to_string(), "");
        }
    }
}
