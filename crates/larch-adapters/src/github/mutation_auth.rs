//! Live-mutation authorization gate for GitHub issue-graph mutations.
//!
//! This ports the Python `check_live_mutation_auth` boundary: operator mode
//! bypasses context-file validation, a test denial overrides session-inherited
//! authorization but not operator mode, and a session-backed call requires a
//! regular, non-symlink context file that sits directly under a canonical larch
//! session root and carries `LARCH_LIVE_MUTATION_OK=true` with a matching run id.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use larch_core::{allowed_session_roots, parse_allowlisted_env_line};

const AUTH_KEY: &str = "LARCH_LIVE_MUTATION_OK";
const RUN_ID_KEY: &str = "LARCH_RUN_ID";
/// Stable prefix on every refused live-mutation reason.
pub const LIVE_MUTATION_REFUSAL_PREFIX: &str = "unauthorized-mutation";
const NO_CONTEXT_REASON: &str = "unauthorized-mutation:no-context";
const ROOT_NOT_CANONICAL_REASON: &str = "unauthorized-mutation:root-not-canonical";
const CONTEXT_PARENT_MISMATCH_REASON: &str = "unauthorized-mutation:context-parent-mismatch";
const AUTH_FLAG_FALSE_REASON: &str = "unauthorized-mutation:auth-flag-false";
const RUN_ID_MISMATCH_REASON: &str = "unauthorized-mutation:run-id-mismatch";
const TEST_DENIED_REASON: &str = "unauthorized-mutation:test-denied";
const OPERATOR_REASON: &str = "operator";
const SESSION_REASON: &str = "session";
const MAX_RUN_ID: usize = 128;

/// Authorized live-mutation route.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiveMutationMode {
    Operator,
    Session,
}

/// Outcome of the live-mutation authorization gate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiveMutationDecision {
    /// Authorization succeeded through the named route.
    Authorized(LiveMutationMode),
    /// Authorization was refused with a stable reason.
    Refused(&'static str),
}

impl LiveMutationDecision {
    /// Whether the gate authorized the mutation.
    #[must_use]
    pub const fn is_authorized(self) -> bool {
        matches!(self, Self::Authorized(_))
    }

    /// Stable route or refusal reason string.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Authorized(LiveMutationMode::Operator) => OPERATOR_REASON,
            Self::Authorized(LiveMutationMode::Session) => SESSION_REASON,
            Self::Refused(reason) => reason,
        }
    }
}

/// Inputs to the live-mutation authorization gate.
pub struct LiveMutationRequest<'a> {
    /// Session context file that must carry the authorization key and run id.
    pub context_file: Option<&'a Path>,
    /// Direct operator invocation bypasses context-file validation.
    pub operator_mode: bool,
    /// Run identifier that must match the context file's run id.
    pub run_id: &'a str,
    /// Trusted canonical session root the context file must sit directly under.
    pub trusted_root: Option<&'a Path>,
    /// Test-only denial that overrides session-inherited authorization.
    pub test_deny: bool,
}

/// Authorize a live GitHub mutation.
#[must_use]
pub fn check_live_mutation_auth(request: &LiveMutationRequest<'_>) -> LiveMutationDecision {
    if request.operator_mode {
        return LiveMutationDecision::Authorized(LiveMutationMode::Operator);
    }
    if request.test_deny {
        return LiveMutationDecision::Refused(TEST_DENIED_REASON);
    }
    match authorize_session(request) {
        Ok(()) => LiveMutationDecision::Authorized(LiveMutationMode::Session),
        Err(reason) => LiveMutationDecision::Refused(reason),
    }
}

fn authorize_session(request: &LiveMutationRequest<'_>) -> Result<(), &'static str> {
    let Some(context) = request.context_file else {
        return Err(NO_CONTEXT_REASON);
    };
    let Some(root) = request.trusted_root else {
        return Err(ROOT_NOT_CANONICAL_REASON);
    };
    if !is_regular_file(context) {
        return Err(NO_CONTEXT_REASON);
    }
    if !is_canonical_mutation_session_root(root) {
        return Err(ROOT_NOT_CANONICAL_REASON);
    }
    if !context_parent_is_root(context, root) {
        return Err(CONTEXT_PARENT_MISMATCH_REASON);
    }
    let Some((auth_value, context_run_id)) = read_context(context) else {
        return Err(AUTH_FLAG_FALSE_REASON);
    };
    if auth_value != "true" {
        return Err(AUTH_FLAG_FALSE_REASON);
    }
    if !is_safe_run_id(&context_run_id) || request.run_id != context_run_id {
        return Err(RUN_ID_MISMATCH_REASON);
    }
    Ok(())
}

fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_file())
}

fn context_parent_is_root(context: &Path, root: &Path) -> bool {
    let Some(parent) = context.parent() else {
        return false;
    };
    match (parent.canonicalize(), root.canonicalize()) {
        (Ok(parent), Ok(root)) => parent == root,
        _ => false,
    }
}

fn is_canonical_mutation_session_root(root: &Path) -> bool {
    let Ok(resolved) = root.canonicalize() else {
        return false;
    };
    if !resolved.is_dir() {
        return false;
    }
    let Some(name) = resolved.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    is_session_dir_name(name)
        && allowlisted_roots()
            .iter()
            .any(|allowed| is_strictly_under(&resolved, allowed))
}

/// Session roots a canonical mutation session may sit under.
///
/// This is the shared `allowed_session_roots` set: the literal `/tmp` family
/// plus the cache-backed root derived from `XDG_CACHE_HOME` or `HOME`. `TMPDIR`
/// is deliberately not consulted — a caller-controlled temp root would widen
/// the trust boundary this gate exists to hold.
fn allowlisted_roots() -> Vec<PathBuf> {
    allowed_session_roots(
        env::var_os("XDG_CACHE_HOME").as_deref(),
        env::var_os("HOME").as_deref(),
    )
    .into_iter()
    .filter_map(|root| root.canonicalize().ok())
    .collect()
}

fn is_strictly_under(path: &Path, root: &Path) -> bool {
    path != root && path.starts_with(root)
}

fn is_session_dir_name(name: &str) -> bool {
    let suffix = name
        .strip_prefix("claude-design-")
        .or_else(|| name.strip_prefix("claude-implement-"));
    suffix.is_some_and(|rest| !rest.is_empty() && rest.bytes().all(is_identifier_byte))
}

fn is_safe_run_id(run_id: &str) -> bool {
    (1..=MAX_RUN_ID).contains(&run_id.len()) && run_id.bytes().all(is_identifier_byte)
}

const fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_')
}

fn read_context(path: &Path) -> Option<(String, String)> {
    let contents = fs::read_to_string(path).ok()?;
    let mut auth_value = String::new();
    let mut run_id = String::new();
    for line in contents.lines() {
        let Some((key, value)) =
            parse_allowlisted_env_line(line, &[AUTH_KEY, RUN_ID_KEY], None, true)
        else {
            continue;
        };
        match key.as_str() {
            AUTH_KEY => auth_value = value,
            RUN_ID_KEY => run_id = value,
            _ => {}
        }
    }
    Some((auth_value, run_id))
}

#[cfg(test)]
mod tests {
    use super::{
        LiveMutationDecision, LiveMutationMode, LiveMutationRequest, check_live_mutation_auth,
    };
    use larch_test_support::TestWorkspace;
    use std::path::{Path, PathBuf};

    fn session(workspace: &TestWorkspace, contents: &str) -> (PathBuf, PathBuf) {
        let root = workspace
            .create_dir("claude-implement-run1")
            .expect("session root");
        let context = workspace
            .write("claude-implement-run1/source-env.sh", contents)
            .expect("context file");
        (root, context)
    }

    fn request<'a>(
        context: Option<&'a Path>,
        root: Option<&'a Path>,
        run_id: &'a str,
    ) -> LiveMutationRequest<'a> {
        LiveMutationRequest {
            context_file: context,
            operator_mode: false,
            run_id,
            trusted_root: root,
            test_deny: false,
        }
    }

    #[test]
    fn operator_mode_authorizes_and_ignores_test_deny() {
        let decision = check_live_mutation_auth(&LiveMutationRequest {
            context_file: None,
            operator_mode: true,
            run_id: "",
            trusted_root: None,
            test_deny: true,
        });
        assert_eq!(
            decision,
            LiveMutationDecision::Authorized(LiveMutationMode::Operator)
        );
        assert_eq!(decision.reason(), "operator");
        assert!(decision.is_authorized());
    }

    #[test]
    fn test_deny_overrides_session_inherited_authorization() {
        let workspace = TestWorkspace::new().expect("workspace");
        let (root, context) = session(
            &workspace,
            "LARCH_LIVE_MUTATION_OK=true\nLARCH_RUN_ID=run1\n",
        );
        let mut input = request(Some(&context), Some(&root), "run1");
        input.test_deny = true;
        let decision = check_live_mutation_auth(&input);
        assert_eq!(
            decision,
            LiveMutationDecision::Refused("unauthorized-mutation:test-denied")
        );
    }

    #[test]
    fn session_backed_call_authorizes_with_matching_identity() {
        let workspace = TestWorkspace::new().expect("workspace");
        let (root, context) = session(
            &workspace,
            "export LARCH_LIVE_MUTATION_OK='true'\nLARCH_RUN_ID=\"run1\"\n",
        );
        let decision = check_live_mutation_auth(&request(Some(&context), Some(&root), "run1"));
        assert_eq!(
            decision,
            LiveMutationDecision::Authorized(LiveMutationMode::Session)
        );
        assert_eq!(decision.reason(), "session");
    }

    #[test]
    fn refuses_missing_context_and_wrong_authorization_value() {
        let workspace = TestWorkspace::new().expect("workspace");
        assert_eq!(
            check_live_mutation_auth(&request(None, None, "run1")),
            LiveMutationDecision::Refused("unauthorized-mutation:no-context")
        );
        let (root, context) = session(
            &workspace,
            "LARCH_LIVE_MUTATION_OK=false\nLARCH_RUN_ID=run1\n",
        );
        assert_eq!(
            check_live_mutation_auth(&request(Some(&context), Some(&root), "run1")),
            LiveMutationDecision::Refused("unauthorized-mutation:auth-flag-false")
        );
    }

    #[test]
    fn refuses_run_id_mismatch_and_unsafe_run_id() {
        let workspace = TestWorkspace::new().expect("workspace");
        let (root, context) = session(
            &workspace,
            "LARCH_LIVE_MUTATION_OK=true\nLARCH_RUN_ID=run1\n",
        );
        assert_eq!(
            check_live_mutation_auth(&request(Some(&context), Some(&root), "run2")),
            LiveMutationDecision::Refused("unauthorized-mutation:run-id-mismatch")
        );

        let unsafe_workspace = TestWorkspace::new().expect("workspace");
        let unsafe_root = unsafe_workspace
            .create_dir("claude-implement-run1")
            .expect("root");
        let unsafe_context = unsafe_workspace
            .write(
                "claude-implement-run1/source-env.sh",
                "LARCH_LIVE_MUTATION_OK=true\nLARCH_RUN_ID=bad id\n",
            )
            .expect("context");
        assert_eq!(
            check_live_mutation_auth(&request(
                Some(&unsafe_context),
                Some(&unsafe_root),
                "bad id"
            )),
            LiveMutationDecision::Refused("unauthorized-mutation:run-id-mismatch")
        );
    }

    #[test]
    fn refuses_non_canonical_root_and_indirect_context() {
        let workspace = TestWorkspace::new().expect("workspace");
        let wrong = workspace.create_dir("not-a-session").expect("wrong root");
        let context = workspace
            .write(
                "not-a-session/source-env.sh",
                "LARCH_LIVE_MUTATION_OK=true\nLARCH_RUN_ID=run1\n",
            )
            .expect("context");
        assert_eq!(
            check_live_mutation_auth(&request(Some(&context), Some(&wrong), "run1")),
            LiveMutationDecision::Refused("unauthorized-mutation:root-not-canonical")
        );

        let (root, _) = session(
            &workspace,
            "LARCH_LIVE_MUTATION_OK=true\nLARCH_RUN_ID=run1\n",
        );
        let nested = workspace
            .write(
                "claude-implement-run1/nested/source-env.sh",
                "LARCH_LIVE_MUTATION_OK=true\nLARCH_RUN_ID=run1\n",
            )
            .expect("nested context");
        assert_eq!(
            check_live_mutation_auth(&request(Some(&nested), Some(&root), "run1")),
            LiveMutationDecision::Refused("unauthorized-mutation:context-parent-mismatch")
        );
    }

    /// A correctly named, existing session root outside every allowlisted root
    /// is still refused, so containment is proven independently of the name rule.
    ///
    /// The fixture lives in a fresh directory under the workspace build
    /// directory or, when the checkout itself sits inside an allowlisted root
    /// (as every clone under the temp folder does), under `$HOME`. When no
    /// candidate can express "outside", the case says so on stderr instead of
    /// asserting what it did not test.
    #[test]
    fn refuses_a_canonically_named_root_outside_the_allowlist() {
        let allowlisted = super::allowlisted_roots();
        let mut candidates = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target")];
        candidates.extend(
            std::env::var_os("HOME")
                .filter(|home| !home.is_empty())
                .map(PathBuf::from),
        );
        let scratch = candidates.iter().find_map(|base| {
            std::fs::create_dir_all(base).ok()?;
            let scratch = tempfile::Builder::new()
                .prefix(".larch-mutation-auth-outside-")
                .tempdir_in(base)
                .ok()?;
            let resolved = scratch.path().canonicalize().ok()?;
            (!allowlisted.iter().any(|root| resolved.starts_with(root)))
                .then_some((scratch, resolved))
        });
        let Some((_scratch, resolved)) = scratch else {
            // Written straight to stderr, not through `eprintln!`, because
            // libtest captures `eprintln!` and drops it when the test passes.
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "refuses_a_canonically_named_root_outside_the_allowlist: skipped, no candidate \
                 directory {candidates:?} is writable outside the allowlisted session roots \
                 {allowlisted:?}, so the case cannot run"
            );
            return;
        };
        let outside = resolved.join("claude-implement-outside");
        std::fs::create_dir(&outside).expect("outside session root");
        let context = outside.join("source-env.sh");
        std::fs::write(&context, "LARCH_LIVE_MUTATION_OK=true\nLARCH_RUN_ID=run1\n")
            .expect("outside context file");

        assert_eq!(
            check_live_mutation_auth(&request(Some(&context), Some(&outside), "run1")),
            LiveMutationDecision::Refused("unauthorized-mutation:root-not-canonical")
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinked_context_file() {
        use std::os::unix::fs::symlink;

        let workspace = TestWorkspace::new().expect("workspace");
        let root = workspace.create_dir("claude-implement-run1").expect("root");
        let target = workspace
            .write(
                "target-env.sh",
                "LARCH_LIVE_MUTATION_OK=true\nLARCH_RUN_ID=run1\n",
            )
            .expect("target");
        let link = root.join("source-env.sh");
        symlink(&target, &link).expect("symlink");
        assert_eq!(
            check_live_mutation_auth(&request(Some(&link), Some(&root), "run1")),
            LiveMutationDecision::Refused("unauthorized-mutation:no-context")
        );
    }
}
