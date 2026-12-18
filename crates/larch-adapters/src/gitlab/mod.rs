//! The single concrete GitLab client and the typed operations built on it.
//!
//! `GitLabClient` talks HTTPS to one GitLab instance's REST API v4 and GraphQL
//! API over `reqwest`. Its only credential is the token `glab` holds for the
//! host, read through the closed core process operation. REST paths, GraphQL
//! documents, and the HTTP client never leave this module: callers see typed
//! operations, `larch_core::gitlab` DTOs, and `GitLabError`.

mod epic_forge;
mod graphql;
mod issue_mutation;
mod rest;
mod run_forge;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod tests;

pub use epic_forge::GitLabEpicForge;
pub use graphql::GitLabWorkItemNote;
pub use issue_mutation::{
    GitLabIssueCreateRequest, GitLabIssueMutationOwner, GitLabMutationRequest,
    GitLabMutationSnapshot, VerifiedLifecycle,
};
pub use rest::{
    GitLabHeadPipelineState, GitLabIssueCreate, GitLabIssuePage, GitLabIssueUpdate,
    GitLabMergeOptions, GitLabMergeRequestCreate, GitLabMergeStatusWait, GitLabPipelineStart,
    GitLabPoll, GitLabRebaseOutcome,
};
pub use run_forge::{GitLabRunForge, LiftWallClock};

use larch_core::{
    ExternalProcessRunner, ProcessCancellation, RuntimeRedactor,
    forge::{LIST_PAGE_SIZES, smaller_page_size},
    gitlab::{
        GitLabError, GitLabErrorKind, GitLabHost, GitLabToken, GitLabTokenError,
        GitLabTransportPolicy, GitLabVersion, MINIMUM_GITLAB_VERSION, acquire_gitlab_token,
        unfenced_quick_action_line,
    },
};
use reqwest::{Method, StatusCode, header::HeaderMap};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{
    fmt::Write as _,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use url::Url;

const REST_ROOT: &str = "/api/v4/";
const GRAPHQL_PATH: &str = "/api/graphql";
const USER_AGENT: &str = "larch";
const PER_PAGE: &str = "100";
const MAX_REDIRECTS: usize = 3;
const MAX_DETAIL_BYTES: usize = 512;

/// Boxed credential future returned by [`GitLabCredentialSource::read`].
pub type GitLabCredentialFuture<'a> =
    Pin<Box<dyn Future<Output = Result<GitLabToken, GitLabTokenError>> + Send + 'a>>;

/// Where the client reads its token, on construction and again after a 401.
pub trait GitLabCredentialSource: Send + Sync {
    fn read<'a>(&'a self, cancellation: &'a dyn ProcessCancellation) -> GitLabCredentialFuture<'a>;
}

/// The only production credential source: `glab config get token --host <host>`.
pub struct GlabCredentialSource {
    runner: Arc<dyn ExternalProcessRunner>,
    working_directory: PathBuf,
    host: GitLabHost,
}

impl GlabCredentialSource {
    #[must_use]
    pub fn new(
        runner: Arc<dyn ExternalProcessRunner>,
        working_directory: &Path,
        host: GitLabHost,
    ) -> Self {
        Self {
            runner,
            working_directory: working_directory.to_path_buf(),
            host,
        }
    }
}

impl GitLabCredentialSource for GlabCredentialSource {
    fn read<'a>(&'a self, cancellation: &'a dyn ProcessCancellation) -> GitLabCredentialFuture<'a> {
        Box::pin(acquire_gitlab_token(
            self.runner.as_ref(),
            &self.working_directory,
            &self.host,
            cancellation,
        ))
    }
}

/// Whether a request is safe to repeat after a rate limit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Idempotency {
    Read,
    Write,
}

struct Request {
    method: Method,
    url: Url,
    body: Option<Value>,
    idempotency: Idempotency,
}

impl Request {
    const fn read(url: Url) -> Self {
        Self {
            method: Method::GET,
            url,
            body: None,
            idempotency: Idempotency::Read,
        }
    }
}

struct Response {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

/// One authenticated client for one GitLab instance.
///
/// The token is held privately, registered with the redactor, and sent only as
/// `Authorization: Bearer` to the policy's single HTTPS origin.
pub struct GitLabClient {
    http: reqwest::Client,
    policy: GitLabTransportPolicy,
    origin: Url,
    source: Box<dyn GitLabCredentialSource>,
    // Deliberately a bare String behind a lock: never Debug, never logged.
    token: Mutex<String>,
    redactor: Mutex<RuntimeRedactor>,
    /// Serializes this client's issue mutations, as the GitHub runtime does.
    mutation_lock: tokio::sync::Mutex<()>,
}

impl GitLabClient {
    /// Read the glab token for the policy's host, build the client, and require
    /// a supported GitLab version.
    ///
    /// # Errors
    /// Returns a credential error naming `glab auth login --hostname <host>`,
    /// an unsupported-version error, or a transport error.
    pub async fn connect_with_glab(
        runner: Arc<dyn ExternalProcessRunner>,
        working_directory: &Path,
        policy: GitLabTransportPolicy,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Self, GitLabError> {
        let source = GlabCredentialSource::new(runner, working_directory, policy.host().clone());
        Self::connect(Box::new(source), policy, cancellation).await
    }

    /// Build a client from any credential source and require a supported version.
    ///
    /// # Errors
    /// As [`Self::connect_with_glab`].
    pub async fn connect(
        source: Box<dyn GitLabCredentialSource>,
        policy: GitLabTransportPolicy,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Self, GitLabError> {
        let origin = Url::parse(&policy.https_origin()).map_err(|_| {
            GitLabError::new(
                GitLabErrorKind::InvalidInput,
                None,
                "GitLab origin is invalid",
            )
        })?;
        let client = Self::build(source, policy, origin, cancellation).await?;
        client.require_supported_version(cancellation).await?;
        Ok(client)
    }

    async fn build(
        source: Box<dyn GitLabCredentialSource>,
        policy: GitLabTransportPolicy,
        origin: Url,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Self, GitLabError> {
        let token = source.read(cancellation).await?;
        let mut redactor = RuntimeRedactor::default();
        redactor.register_exact_secret(token.expose().to_owned());
        let redirect_origin = origin.origin();
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                if attempt.previous().len() > MAX_REDIRECTS
                    || attempt.url().origin() != redirect_origin
                {
                    attempt.stop()
                } else {
                    attempt.follow()
                }
            }))
            .https_only(origin.scheme() == "https")
            .connect_timeout(policy.connect_timeout())
            .timeout(policy.request_timeout())
            .user_agent(USER_AGENT)
            .build()
            .map_err(|_| {
                GitLabError::new(
                    GitLabErrorKind::Transport,
                    None,
                    "cannot build the GitLab HTTP client",
                )
            })?;
        Ok(Self {
            http,
            policy,
            origin,
            source,
            token: Mutex::new(token.expose().to_owned()),
            redactor: Mutex::new(redactor),
            mutation_lock: tokio::sync::Mutex::new(()),
        })
    }

    /// Build a client against a loopback fake server without the version check.
    ///
    /// # Errors
    /// Returns the credential source's error.
    ///
    /// # Panics
    /// Panics when `base` is not a URL.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub async fn for_test(
        base: &str,
        source: Box<dyn GitLabCredentialSource>,
        policy: GitLabTransportPolicy,
    ) -> Result<Self, GitLabError> {
        let origin = Url::parse(base).expect("test origin");
        Self::build(source, policy, origin, &crate::runtime::Cancellation::new()).await
    }

    /// Return the transport policy this client enforces.
    #[must_use]
    pub const fn policy(&self) -> &GitLabTransportPolicy {
        &self.policy
    }

    /// Remove the runtime token and standard secret families from a diagnostic.
    #[must_use]
    pub fn redact(&self, text: &str) -> String {
        self.redactor.lock().map_or_else(
            |_| String::new(),
            |redactor| redactor.safe_text(text).as_str().to_owned(),
        )
    }

    /// Read `GET version` and fail when the instance is older than 18.1.
    ///
    /// # Errors
    /// Returns [`GitLabErrorKind::UnsupportedVersion`] for an old instance.
    pub async fn require_supported_version(
        &self,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabVersion, GitLabError> {
        #[derive(serde::Deserialize)]
        struct VersionBody {
            version: String,
        }
        let body: VersionBody = self.get_json(&["version"], &[], cancellation).await?;
        let version = GitLabVersion::parse(&body.version).ok_or_else(|| {
            GitLabError::new(
                GitLabErrorKind::MalformedResponse,
                None,
                "GitLab returned an unreadable version",
            )
        })?;
        if !version.is_supported() {
            let (major, minor) = MINIMUM_GITLAB_VERSION;
            return Err(GitLabError::new(
                GitLabErrorKind::UnsupportedVersion,
                None,
                format!(
                    "{} runs GitLab {}.{}; larch needs GitLab {major}.{minor} or later",
                    self.policy.host(),
                    version.major,
                    version.minor
                ),
            ));
        }
        Ok(version)
    }

    fn current_token(&self) -> String {
        self.token
            .lock()
            .map_or_else(|_| String::new(), |token| token.clone())
    }

    fn login_hint(&self) -> String {
        format!(
            "run `glab auth login --hostname {}`",
            self.policy.host().authority()
        )
    }

    /// Build a REST URL from path segments, each fully percent-encoded.
    fn rest_url(&self, segments: &[&str], query: &[(&str, &str)]) -> Url {
        let mut path = String::from(REST_ROOT);
        for (index, segment) in segments.iter().enumerate() {
            if index > 0 {
                path.push('/');
            }
            path.push_str(&encode_segment(segment));
        }
        let mut url = self.origin.clone();
        url.set_path(&path);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        url
    }

    async fn send_once(
        &self,
        request: &Request,
        token: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Response, GitLabError> {
        let mut builder = self
            .http
            .request(request.method.clone(), request.url.clone())
            .bearer_auth(token)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(body) = &request.body {
            builder = builder.json(body);
        }
        let limit = self.policy.body_bytes();
        let exchange = async {
            let mut response = builder
                .send()
                .await
                .map_err(|error| self.transport(&error))?;
            let status = response.status();
            let headers = response.headers().clone();
            let mut body = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|error| self.transport(&error))?
            {
                if body.len() + chunk.len() > limit {
                    return Err(GitLabError::new(
                        GitLabErrorKind::LimitExceeded,
                        Some(status.as_u16()),
                        format!("response body exceeds {limit} bytes"),
                    ));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(Response {
                status,
                headers,
                body,
            })
        };
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(GitLabError::new(GitLabErrorKind::Cancelled, None, "")),
            result = exchange => result,
        }
    }

    fn transport(&self, error: &reqwest::Error) -> GitLabError {
        let kind = if error.is_timeout() {
            GitLabErrorKind::DeadlineExceeded
        } else {
            GitLabErrorKind::Transport
        };
        GitLabError::new(kind, None, self.redact(&error.to_string()))
    }

    /// Send a request, re-reading the token once after a 401 and retrying a
    /// rate-limited read. Every other status is returned for typed mapping.
    async fn execute(
        &self,
        request: &Request,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Response, GitLabError> {
        let mut rate_limited_reads = 0;
        let mut reread_token = false;
        loop {
            let token = self.current_token();
            let response = self.send_once(request, &token, cancellation).await?;
            match response.status {
                StatusCode::UNAUTHORIZED => {
                    if !reread_token {
                        reread_token = true;
                        if self.refresh_token(&token, cancellation).await? {
                            continue;
                        }
                    }
                    return self.after_unauthorized(response, cancellation).await;
                }
                StatusCode::TOO_MANY_REQUESTS
                    if request.idempotency == Idempotency::Read
                        && rate_limited_reads < self.policy.read_retries() =>
                {
                    let wait = retry_after(&response.headers)
                        .unwrap_or_else(|| Duration::from_secs(1 << rate_limited_reads));
                    if wait > self.policy.max_retry_wait() {
                        return Ok(response);
                    }
                    rate_limited_reads += 1;
                    tokio::select! {
                        biased;
                        () = cancellation.cancelled() => {
                            return Err(GitLabError::new(GitLabErrorKind::Cancelled, None, ""));
                        }
                        () = tokio::time::sleep(wait) => {}
                    }
                }
                _ => return Ok(response),
            }
        }
    }

    /// Re-read the token. Return whether it changed (glab may have refreshed an
    /// expired OAuth token).
    async fn refresh_token(
        &self,
        previous: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<bool, GitLabError> {
        let token = self.source.read(cancellation).await?;
        if token.expose() == previous {
            return Ok(false);
        }
        if let Ok(mut redactor) = self.redactor.lock() {
            redactor.register_exact_secret(token.expose().to_owned());
        }
        if let Ok(mut current) = self.token.lock() {
            token.expose().clone_into(&mut current);
        }
        Ok(true)
    }

    /// A 401 survived a token re-read. `GET user` tells a bad token from an
    /// endpoint that answers 401 for "no permission" (`PUT .../merge`).
    async fn after_unauthorized(
        &self,
        response: Response,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Response, GitLabError> {
        let token = self.current_token();
        let probe = Request::read(self.rest_url(&["user"], &[]));
        let user = self.send_once(&probe, &token, cancellation).await?;
        if user.status.is_success() {
            return Ok(response);
        }
        if user.status == StatusCode::UNAUTHORIZED {
            return Err(GitLabError::new(
                GitLabErrorKind::Credential,
                Some(401),
                format!(
                    "GitLab rejected the glab token for {}; {}",
                    self.policy.host(),
                    self.login_hint()
                ),
            ));
        }
        Err(self.status_error(&user))
    }

    /// Map a non-success response to a typed error.
    fn status_error(&self, response: &Response) -> GitLabError {
        let status = response.status.as_u16();
        let detail = self.response_detail(&response.body);
        let kind = match response.status {
            status if status.is_redirection() => {
                return GitLabError::new(
                    GitLabErrorKind::OffOrigin,
                    Some(status.as_u16()),
                    "redirect left the approved GitLab origin or exceeded the redirect limit",
                );
            }
            StatusCode::UNAUTHORIZED => GitLabErrorKind::NoPermission,
            StatusCode::FORBIDDEN => {
                if let Some(scope) = insufficient_scope(&response.headers, &response.body) {
                    return GitLabError::new(
                        GitLabErrorKind::InsufficientScope,
                        Some(status),
                        format!(
                            "the glab token for {} lacks the `{scope}` scope; {} with that scope",
                            self.policy.host(),
                            self.login_hint()
                        ),
                    );
                }
                GitLabErrorKind::NoPermission
            }
            StatusCode::NOT_FOUND => GitLabErrorKind::NotFoundOrNoAccess,
            StatusCode::CONFLICT => GitLabErrorKind::Conflict,
            StatusCode::TOO_MANY_REQUESTS => {
                return GitLabError::new(GitLabErrorKind::RateLimited, Some(status), detail)
                    .with_retry_after(retry_after(&response.headers));
            }
            StatusCode::BAD_REQUEST => GitLabErrorKind::InvalidInput,
            status if status.is_server_error() => GitLabErrorKind::Transport,
            _ => GitLabErrorKind::Rejected,
        };
        GitLabError::new(kind, Some(status), detail)
    }

    fn response_detail(&self, body: &[u8]) -> String {
        let text = serde_json::from_slice::<Value>(body).ok().map_or_else(
            || String::from_utf8_lossy(body).into_owned(),
            |value| {
                ["message", "error_description", "error"]
                    .iter()
                    .find_map(|key| value.get(key).filter(|field| !field.is_null()))
                    .map_or_else(String::new, |field| {
                        field
                            .as_str()
                            .map_or_else(|| field.to_string(), str::to_owned)
                    })
            },
        );
        let mut text = self.redact(text.trim());
        if text.len() > MAX_DETAIL_BYTES {
            let mut end = MAX_DETAIL_BYTES;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        text
    }

    async fn checked(
        &self,
        request: &Request,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Response, GitLabError> {
        let response = self.execute(request, cancellation).await?;
        if response.status.is_success() {
            Ok(response)
        } else {
            Err(self.status_error(&response))
        }
    }

    fn parse<T: DeserializeOwned>(&self, body: &[u8]) -> Result<T, GitLabError> {
        serde_json::from_slice(body).map_err(|error| {
            GitLabError::new(
                GitLabErrorKind::MalformedResponse,
                None,
                self.redact(&error.to_string()),
            )
        })
    }

    async fn get_json<T: DeserializeOwned>(
        &self,
        segments: &[&str],
        query: &[(&str, &str)],
        cancellation: &dyn ProcessCancellation,
    ) -> Result<T, GitLabError> {
        let request = Request::read(self.rest_url(segments, query));
        let response = self.checked(&request, cancellation).await?;
        self.parse(&response.body)
    }

    async fn write_json<T: DeserializeOwned>(
        &self,
        method: Method,
        segments: &[&str],
        body: Option<Value>,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<T, GitLabError> {
        let response = self.write(method, segments, body, cancellation).await?;
        if response.status.is_success() {
            self.parse(&response.body)
        } else {
            Err(self.status_error(&response))
        }
    }

    /// Send a write and return the raw response for operation-specific mapping.
    async fn write(
        &self,
        method: Method,
        segments: &[&str],
        body: Option<Value>,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Response, GitLabError> {
        let request = Request {
            method,
            url: self.rest_url(segments, &[]),
            body,
            idempotency: Idempotency::Write,
        };
        self.execute(&request, cancellation).await
    }

    /// Follow REST pages through `Link` or `x-next-page`, within the policy's
    /// bounds. A page past the body limit is asked again in smaller numbered
    /// pages ([`LIST_PAGE_SIZES`]), down to one row a page; the rest of the
    /// read keeps the smaller size.
    async fn get_paged<T: DeserializeOwned>(
        &self,
        segments: &[&str],
        query: &[(&str, &str)],
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<T>, GitLabError> {
        let numbered = |size: usize, page: usize| {
            let (size, page) = (size.to_string(), page.to_string());
            let mut pairs = query.to_vec();
            pairs.push(("per_page", &size));
            pairs.push(("page", &page));
            self.rest_url(segments, &pairs)
        };
        let mut first = query.to_vec();
        first.push(("per_page", PER_PAGE));
        let mut url = self.rest_url(segments, &first);
        let mut size = LIST_PAGE_SIZES[0];
        let mut items = Vec::new();
        // The pages read so far, counted in pages of 100.
        let mut read = 0;
        while read < self.policy.pages() * LIST_PAGE_SIZES[0] {
            let response = match self
                .checked(&Request::read(url.clone()), cancellation)
                .await
            {
                Err(error) if error.kind() == GitLabErrorKind::LimitExceeded => {
                    size = smaller_page_size(size).ok_or_else(|| {
                        limit_exceeded(&format!(
                            "{}: row {} alone passes the {}-byte response limit",
                            url.path(),
                            items.len() + 1,
                            self.policy.body_bytes()
                        ))
                    })?;
                    url = numbered(size, items.len() / size + 1);
                    continue;
                }
                response => response?,
            };
            let rows: Vec<T> = self.parse(&response.body)?;
            items.extend(rows);
            if items.len() > self.policy.items() {
                return Err(limit_exceeded("paged read returned too many rows"));
            }
            read += size;
            match self.next_page(&response.headers, &url)? {
                Some(next) if size == LIST_PAGE_SIZES[0] => url = next,
                Some(_) => url = numbered(size, items.len() / size + 1),
                None => return Ok(items),
            }
        }
        Err(limit_exceeded("paged read exceeded the page limit"))
    }

    fn next_page(&self, headers: &HeaderMap, current: &Url) -> Result<Option<Url>, GitLabError> {
        if let Some(link) = next_link(headers) {
            let next = current.join(&link).map_err(|_| {
                GitLabError::new(
                    GitLabErrorKind::MalformedResponse,
                    None,
                    "GitLab pagination link is malformed",
                )
            })?;
            if next.origin() != self.origin.origin() {
                return Err(GitLabError::new(
                    GitLabErrorKind::OffOrigin,
                    None,
                    "GitLab pagination link left the approved origin",
                ));
            }
            return Ok(Some(next));
        }
        let Some(page) = header_text(headers, "x-next-page").filter(|page| !page.is_empty()) else {
            return Ok(None);
        };
        if !page.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(GitLabError::new(
                GitLabErrorKind::MalformedResponse,
                None,
                "GitLab x-next-page header is malformed",
            ));
        }
        let mut next = current.clone();
        let pairs: Vec<(String, String)> = current
            .query_pairs()
            .filter(|(key, _)| key != "page")
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        next.query_pairs_mut()
            .clear()
            .extend_pairs(pairs)
            .append_pair("page", page);
        Ok(Some(next))
    }
}

/// Refuse a description or note with a line that would run as a quick action.
fn guard_body(text: &str) -> Result<(), GitLabError> {
    unfenced_quick_action_line(text).map_or(Ok(()), |line| {
        Err(GitLabError::new(
            GitLabErrorKind::InvalidInput,
            None,
            format!(
                "line {line} starts a GitLab quick action outside a code fence; fence text larch did not write"
            ),
        ))
    })
}

fn limit_exceeded(detail: &str) -> GitLabError {
    GitLabError::new(GitLabErrorKind::LimitExceeded, None, detail)
}

fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok().map(str::trim)
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    header_text(headers, "retry-after")?
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

fn next_link(headers: &HeaderMap) -> Option<String> {
    header_text(headers, "link")?.split(',').find_map(|part| {
        let (target, params) = part.split_once(';')?;
        let is_next = params
            .split(';')
            .any(|param| param.trim().replace(' ', "") == "rel=\"next\"");
        let target = target.trim().strip_prefix('<')?.strip_suffix('>')?;
        is_next.then(|| target.to_owned())
    })
}

/// Return the missing scope when a 403 is GitLab's `insufficient_scope`.
fn insufficient_scope(headers: &HeaderMap, body: &[u8]) -> Option<String> {
    let body: Option<Value> = serde_json::from_slice(body).ok();
    let from_body = body.as_ref().and_then(|value| {
        (value.get("error")?.as_str()? == "insufficient_scope").then(|| {
            value
                .get("scope")
                .and_then(Value::as_str)
                .unwrap_or("api")
                .to_owned()
        })
    });
    from_body.or_else(|| {
        let challenge = header_text(headers, "www-authenticate")?;
        challenge.contains("insufficient_scope").then(|| {
            challenge
                .split("scope=\"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .filter(|scope| !scope.is_empty())
                .unwrap_or("api")
                .to_owned()
        })
    })
}

/// Percent-encode one path segment: everything but ASCII letters, digits, `-`, `_`, and `~`.
fn encode_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}
