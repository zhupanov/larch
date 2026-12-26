//! What a vendor's process really gets, through the production runner: its
//! arguments, its environment and the login it reads. The vendors are scripts,
//! and each test runs in a process of its own, whose environment the runner
//! copies from.

use larch_adapters::{NoopProcessObserver, TokioProcessRunner, runtime::Cancellation};
use larch_core::{
    ExternalProcessRunner, ExternalProgram, ProcessError, ProcessOutput, ProcessRequest,
    VendorProgram,
};
use std::{
    env, fs,
    num::NonZeroUsize,
    os::unix::fs::{PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};

const ROOT: &str = "LARCH_TEST_ACCOUNTS_ROOT";
const LABELS: [&str; 2] = ["private", "corporate"];

/// Everything an operator's shell may hold that signs a vendor in otherwise.
const EXCLUDED: [&str; 9] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "CODEX_ACCESS_TOKEN",
    "CURSOR_API_KEY",
    "CURSOR_AUTH_TOKEN",
    "CURSOR_API_KEY_FILE",
    "CURSOR_AUTH_TOKEN_FILE",
];

/// Says whether the home it is given holds a login, as Cursor's `status`
/// does; any other call says its arguments, its environment and its login.
const CURSOR: &str = r#"#!/bin/sh
login="$HOME/.cursor/auth.json"
case "$*" in
*status*)
  echo "$*" >> "$TMPDIR/checks"
  if [ -f "$login" ]; then echo '{"isAuthenticated":true}'; else echo '{"isAuthenticated":false}'; fi
  exit 0 ;;
esac
echo "$*"; env; cat "$login"
"#;

/// Has no file store: whatever home it is given, someone is signed in.
const CURSOR_WITHOUT_STORE: &str = r#"#!/bin/sh
case "$*" in
*status*) echo '{"isAuthenticated":true}'; exit 0 ;;
esac
echo called >> "$TMPDIR/paid"
"#;

/// Renews its login where it finds it, as Codex does.
const CODEX: &str = r#"#!/bin/sh
echo "$*"; env; cat "$CODEX_HOME/auth.json"
echo '{"auth_mode":"chatgpt","tokens":{"refresh_token":"renewed"}}' > "$CODEX_HOME/auth.json"
"#;

const CLAUDE: &str = "#!/bin/sh\necho \"$*\"; env\n";

fn executable(path: &Path, script: &str) {
    // In place of the earlier file, as an update puts it.
    let _ = fs::remove_file(path);
    fs::write(path, script).expect("script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("mode");
}

fn operator() -> tempfile::TempDir {
    let home = tempfile::tempdir().expect("home");
    let root = home.path();
    let mut accounts = Vec::new();
    for label in LABELS {
        for directory in ["claude", "codex", "cursor/.cursor"] {
            fs::create_dir_all(root.join(label).join(directory)).expect("directory");
        }
        fs::write(
            root.join(label).join("codex/auth.json"),
            format!(r#"{{"auth_mode":"chatgpt","tokens":{{"refresh_token":"codex-{label}"}}}}"#),
        )
        .expect("codex login");
        fs::write(
            root.join(label).join("cursor/.cursor/auth.json"),
            format!(r#"{{"refreshToken":"cursor-{label}"}}"#),
        )
        .expect("cursor login");
        accounts.push(format!(
            "[accounts.{label}]\nclaude = \"~/{label}/claude\"\ncodex = {{ home = \"~/{label}/codex\" }}\ncursor = {{ home = \"~/{label}/cursor\" }}\n"
        ));
    }
    for directory in [".config/larch", ".cursor", ".codex", "bin", "tmp"] {
        fs::create_dir_all(root.join(directory)).expect("directory");
    }
    fs::write(root.join(".config/larch/larch.toml"), accounts.concat()).expect("accounts");
    fs::write(root.join(".cursor/auth.json"), "ordinary").expect("ordinary login");
    fs::write(root.join(".codex/auth.json"), "ordinary").expect("ordinary login");
    executable(&root.join("bin/cursor-agent"), CURSOR);
    executable(&root.join("bin/codex"), CODEX);
    executable(&root.join("bin/claude"), CLAUDE);
    // The Keychain's tool, which no managed launch may ask.
    executable(
        &root.join("bin/security"),
        "#!/bin/sh\necho asked >> \"$TMPDIR/keychain\"\nexit 1\n",
    );
    home
}

/// Run this file's `test` as an unattended larch process of `label`.
fn under(root: &Path, label: &str, test: &str) -> std::process::Child {
    let mut command = Command::new(env::current_exe().expect("test"));
    for name in ["CLAUDECODE", "CLAUDE_CONFIG_DIR", "CODEX_HOME"] {
        command.env_remove(name);
    }
    for name in EXCLUDED {
        command.env(name, "sentinel");
    }
    command
        .args([&format!("account_launches::{test}"), "--exact", "--nocapture"])
        .env("HOME", root)
        .env("TMPDIR", root.join("tmp"))
        .env("PATH", format!("{}:/usr/bin:/bin", root.join("bin").display()))
        .env("LARCH_ACCOUNT", label)
        .env(ROOT, root)
        .spawn()
        .expect("the test")
}

/// The operator's directory, in the process [`under`] started.
fn inside() -> Option<PathBuf> {
    env::var_os(ROOT).map(PathBuf::from)
}

fn passes(mut child: std::process::Child) {
    assert!(child.wait().expect("the test").success());
}

fn request(program: VendorProgram, arguments: &[&str]) -> ProcessRequest {
    ProcessRequest::new(
        ExternalProgram::Vendor(program),
        arguments.iter().copied(),
        env::temp_dir(),
        Duration::from_secs(30),
        Duration::from_secs(1),
        NonZeroUsize::new(64 * 1024).expect("limit"),
    )
    .expect("request")
}

async fn launch(program: VendorProgram, arguments: &[&str]) -> Result<ProcessOutput, ProcessError> {
    TokioProcessRunner::new(Arc::new(NoopProcessObserver))
        .run(request(program, arguments), &Cancellation::new())
        .await
}

async fn said(program: VendorProgram, arguments: &[&str]) -> String {
    let output = launch(program, arguments).await.expect("a launch");
    let text = String::from_utf8_lossy(output.stdout()).into_owned();
    assert!(!text.contains("sentinel"), "{text}");
    text
}

#[tokio::test(flavor = "multi_thread")]
async fn each_accounts_vendors_get_its_own_logins_at_once() {
    const HERE: &str = "each_accounts_vendors_get_its_own_logins_at_once";
    let Some(root) = inside() else {
        let home = operator();
        let children = LABELS.map(|label| under(home.path(), label, HERE));
        children.into_iter().for_each(passes);
        for ordinary in [".cursor/auth.json", ".codex/auth.json"] {
            let login = fs::read_to_string(home.path().join(ordinary)).expect("login");
            assert_eq!(login, "ordinary");
        }
        assert!(!home.path().join("tmp/keychain").exists());
        return;
    };
    let label = env::var("LARCH_ACCOUNT").expect("label");
    let own = root.join(&label);
    let calls: Vec<_> = (0..6)
        .map(|call| {
            tokio::spawn(async move {
                said(VendorProgram::Cursor, &["agent", "-p", &call.to_string()]).await
            })
        })
        .collect();
    for (number, call) in calls.into_iter().enumerate() {
        let text = call.await.expect("a call");
        assert!(text.starts_with(&format!("-p {number}\n")), "{text}");
        assert!(text.contains(&format!("cursor-{label}")), "{text}");
        assert!(text.contains(&format!("HOME={}\n", own.join("cursor").display())));
        assert!(text.contains("AGENT_CLI_CREDENTIAL_STORE=file\n"));
        assert!(!text.contains("CODEX_HOME="), "{text}");
    }
    let claude = said(VendorProgram::Claude, &["-p"]).await;
    assert!(claude.contains(&format!(
        "CLAUDE_CONFIG_DIR={}\n",
        own.join("claude").display()
    )));
    // Codex renews its login in the selected home, also through a launcher's
    // private home that links it, and the next call reads it there.
    let codex = said(VendorProgram::Codex, &["exec", "-"]).await;
    assert!(codex.contains(&format!("codex-{label}")), "{codex}");
    let private = own.join("private-home");
    fs::create_dir(&private).expect("private home");
    symlink(own.join("codex/auth.json"), private.join("auth.json")).expect("link");
    let linked = request(VendorProgram::Codex, &["exec", "-"])
        .with_environment(larch_core::ChildEnvironment::CodexHome, &private);
    let output = TokioProcessRunner::new(Arc::new(NoopProcessObserver))
        .run(linked, &Cancellation::new())
        .await
        .expect("a launch");
    assert!(String::from_utf8_lossy(output.stdout()).contains("renewed"));
    assert!(private.join("auth.json").is_symlink());
}

#[tokio::test]
async fn an_updated_cursor_is_checked_again_and_one_without_the_store_never_called() {
    const HERE: &str =
        "an_updated_cursor_is_checked_again_and_one_without_the_store_never_called";
    let Some(root) = inside() else {
        let home = operator();
        passes(under(home.path(), "private", HERE));
        return;
    };
    let checks = || {
        fs::read_to_string(root.join("tmp/checks"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    // One check in a home with a sample login, one in an empty home.
    said(VendorProgram::Cursor, &["agent", "-p"]).await;
    said(VendorProgram::Cursor, &["agent", "-p"]).await;
    assert_eq!(checks(), 2);
    let agent = root.join("bin/cursor-agent");
    executable(&agent, &format!("{CURSOR}# updated\n"));
    said(VendorProgram::Cursor, &["agent", "-p"]).await;
    assert_eq!(checks(), 4);

    executable(&agent, CURSOR_WITHOUT_STORE);
    for _ in 0..2 {
        let error = launch(VendorProgram::Cursor, &["agent", "-p"])
            .await
            .expect_err("no store")
            .to_string();
        assert!(error.contains("update cursor"), "{error}");
        assert!(!error.contains(&*root.to_string_lossy()), "{error}");
    }
    assert!(!root.join("tmp/paid").exists());
    executable(&agent, "#!/bin/sh\nexit 1\n");
    launch(VendorProgram::Cursor, &["agent", "-p"])
        .await
        .expect_err("an answer that proves nothing");
}
