//! Every launcher under a managed account: whatever command starts a vendor,
//! the vendor gets the selected account's login and no other credential.
//!
//! The vendors are one script under each vendor's names, which records what it
//! was given. The operator's shell holds every competing credential.

#![cfg(unix)]

use std::{
    env, fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::Command,
};

use assert_cmd::Command as AssertCommand;
use tempfile::TempDir;

const LABELS: [&str; 2] = ["private", "corporate"];

/// Everything an operator's shell may hold that signs a vendor in otherwise.
const EXCLUDED: [&str; 11] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "CODEX_ACCESS_TOKEN",
    "CURSOR_API_KEY",
    "CURSOR_AUTH_TOKEN",
    "CURSOR_API_KEY_FILE",
    "CURSOR_AUTH_TOKEN_FILE",
    "CURSOR_AUTH_TOKEN_COMMAND",
];

/// Records its name, arguments, environment and login in a file of its own,
/// then answers as each vendor's launcher expects.
const VENDOR: &str = r#"#!/bin/sh
root='@ROOT@'
name=${0##*/}
case "$name" in codex) login="$CODEX_HOME/auth.json" ;; *) login="$HOME/.cursor/auth.json" ;; esac
case "$CLAUDE_CONFIG_DIR $login" in */corporate/*) who=2 ;; *) who=1 ;; esac
if [ -f "$root/who" ]; then who=$(cat "$root/who"); fi
case "$name $*" in
cursor*" --version")
  echo 2026.12
  exit 0 ;;
cursor*"status --format json")
  if [ -f "$login" ]; then
    echo '{"isAuthenticated":true,"userInfo":{"userId":'$who',"email":"ada@b.c"}}'
  else
    echo '{"isAuthenticated":false}'
  fi
  exit 0 ;;
"claude auth status --json")
  echo '{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","email":"'$who'@b.c","orgId":"o"}'
  exit 0 ;;
codex*" app-server")
  # A process that ends before it reads its input breaks its writer's pipe.
  for message in 0 1 2; do read -r line; done
  echo '{"id":1,"result":{"account":{"type":"chatgpt","email":"'$who'@b.c","planType":"pro"}}}'
  exit 0 ;;
esac
cat > /dev/null
{
  echo "name=$name"
  for argument in "$@"; do printf 'argument=%s\n' "$argument"; done
  env
  if [ "$name" != claude ]; then printf 'login='; cat "$login"; fi
} > "$root/calls/$$"
output=""
previous=""
for argument in "$@"; do
  if [ "$previous" = --output-last-message ]; then output=$argument; fi
  previous=$argument
done
if [ -n "$output" ]; then echo 'an answer' > "$output"; fi
echo '{"result":"an answer","usage":{}}'
"#;

struct Operator {
    _root: TempDir,
    root: PathBuf,
}

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("directory");
    fs::write(path, contents).expect("file");
}

fn executable(path: &Path, script: &str) {
    write(path, script);
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("mode");
}

fn git(repository: &Path, arguments: &[&str]) {
    let done = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(arguments)
        .current_dir(repository)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git");
    assert!(done.status.success(), "git {arguments:?}");
}

impl Operator {
    fn new() -> Self {
        // `/tmp`: the plugin root's validator refuses some temporary roots.
        let directory = TempDir::new_in("/tmp").expect("root");
        let root = fs::canonicalize(directory.path()).expect("canonical root");
        let mut accounts = Vec::new();
        for label in LABELS {
            let own = root.join(label);
            fs::create_dir_all(own.join("claude")).expect("claude");
            write(
                &own.join("codex/auth.json"),
                &format!(r#"{{"auth_mode":"chatgpt","tokens":{{"refresh_token":"codex-{label}"}}}}"#),
            );
            write(
                &own.join("cursor/.cursor/auth.json"),
                &format!(r#"{{"refreshToken":"cursor-{label}"}}"#),
            );
            accounts.push(format!(
                "[accounts.{label}]\nclaude = \"~/{label}/claude\"\ncodex = {{ home = \"~/{label}/codex\" }}\ncursor = {{ home = \"~/{label}/cursor\" }}\n"
            ));
        }
        write(&root.join(".config/larch/larch.toml"), &accounts.concat());
        for ordinary in [".codex/auth.json", ".cursor/auth.json"] {
            write(&root.join(ordinary), "ordinary");
        }
        let vendor = VENDOR.replace("@ROOT@", &root.display().to_string());
        for name in ["claude", "codex", "cursor", "cursor-agent"] {
            executable(&root.join("bin").join(name), &vendor);
        }
        // The Keychain's tool, which no managed launch may ask.
        executable(
            &root.join("bin/security"),
            &format!("#!/bin/sh\necho asked >> '{}/keychain'\nexit 1\n", root.display()),
        );
        // A larch command started by another one enters here.
        executable(
            &root.join("plugin/scripts/larch.sh"),
            &format!("#!/bin/sh\nexec '{}' \"$@\"\n", env!("CARGO_BIN_EXE_larch")),
        );
        for directory in ["calls", "tmp", "work", "design"] {
            fs::create_dir_all(root.join(directory)).expect("directory");
        }
        write(&root.join("repo/a.txt"), "one\n");
        git(&root.join("repo"), &["init", "-q", "-b", "main"]);
        git(&root.join("repo"), &["add", "."]);
        git(&root.join("repo"), &["commit", "-q", "-m", "base"]);
        write(&root.join("work/prompt.txt"), "say something\n");
        write(&root.join("design/prompt.txt"), "draft a plan\n");
        write(
            &root.join("work/agent.md"),
            "---\ndescription: x\n---\nsystem prompt body\n",
        );
        Self {
            _root: directory,
            root,
        }
    }

    /// Run one larch command as an unattended process of `label`. In an
    /// argument, `@` is the operator's directory.
    fn run(&self, label: &str, arguments: &str) -> std::process::Output {
        self.command(label, arguments).output().expect("a run")
    }

    fn command(&self, label: &str, arguments: &str) -> AssertCommand {
        let mut command = AssertCommand::cargo_bin("larch").expect("larch");
        command.env_clear();
        for name in EXCLUDED {
            command.env(name, "sentinel");
        }
        command
            .env("HOME", &self.root)
            .env("USER", "larch-test")
            .env("TMPDIR", self.root.join("tmp"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root.join("bin").display()),
            )
            .env("LARCH_ACCOUNT", label)
            .env("LARCH_EXTERNAL_STARTUP_LOCK_DELAY", "0")
            .env("CLAUDE_PLUGIN_ROOT", self.root.join("plugin"))
            .env("CLAUDE_PROJECT_DIR", self.root.join("repo"))
            .env("WAIT_FOR_REVIEWERS_POLL_INTERVAL", "1")
            .current_dir(self.root.join("repo"))
            .args(
                arguments
                    .split_whitespace()
                    .map(|part| part.replace('@', &self.root.display().to_string())),
            );
        command
    }

    /// [`Self::command`] of an operator with no accounts and no exported key.
    fn unconfigured(&self, arguments: &str) -> AssertCommand {
        let _ = fs::remove_file(self.root.join(".config/larch/larch.toml"));
        let mut command = self.command("", arguments);
        command.env_remove("LARCH_ACCOUNT");
        for name in EXCLUDED {
            command.env_remove(name);
        }
        command
    }

    /// Run `command`, which must start no vendor and say `words`.
    fn refuses(&self, command: &mut AssertCommand, words: &str) {
        let output = command.output().expect("a run");
        let mut said = String::from_utf8_lossy(&output.stderr).into_owned();
        said.push_str(&String::from_utf8_lossy(&output.stdout));
        let report = self.root.join("work/out.txt.diag");
        said.push_str(&fs::read_to_string(report).unwrap_or_default());
        assert!(!output.status.success(), "{said}");
        assert!(said.contains(words), "{said}");
        assert_eq!(self.calls(), Vec::<String>::new());
    }

    /// What the vendors were given since the last call of this.
    fn calls(&self) -> Vec<String> {
        fs::read_dir(self.root.join("calls"))
            .expect("calls")
            .map(|entry| {
                let path = entry.expect("entry").path();
                let call = fs::read_to_string(&path).expect("call");
                fs::remove_file(path).expect("removed");
                call
            })
            .collect()
    }

    /// Run a command that starts `vendor`, and check what the vendor got.
    fn launches(&self, vendor: &str, argument: &str, arguments: &str) {
        for label in LABELS {
            let output = self.run(label, arguments);
            let calls = self.calls();
            assert!(
                !calls.is_empty(),
                "{arguments}: no launch: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            for call in calls {
                self.check(label, vendor, argument, &call);
            }
        }
    }

    fn check(&self, label: &str, vendor: &str, argument: &str, call: &str) {
        let has = |line: &str| call.lines().any(|found| found == line);
        let own = self.root.join(label);
        assert!(call.starts_with(&format!("name={vendor}")), "{call}");
        assert!(has(&format!("argument={argument}")), "{argument}: {call}");
        assert!(!call.contains("sentinel"), "{call}");
        assert!(!call.contains("ordinary"), "{call}");
        match vendor {
            "claude" => {
                let home = own.join("claude");
                assert!(has(&format!("CLAUDE_CONFIG_DIR={}", home.display())), "{call}");
            }
            "codex" => assert!(call.contains(&format!("codex-{label}")), "{call}"),
            _ => {
                assert!(call.contains(&format!("cursor-{label}")), "{call}");
                assert!(has(&format!("HOME={}", own.join("cursor").display())), "{call}");
                assert!(has("AGENT_CLI_CREDENTIAL_STORE=file"), "{call}");
            }
        }
        // No vendor is told where another one's login is.
        if vendor != "codex" {
            assert!(!call.contains("\nCODEX_HOME="), "{call}");
        }
        if vendor != "claude" {
            assert!(!call.contains("\nCLAUDE_CONFIG_DIR="), "{call}");
        }
    }
}

impl Drop for Operator {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        assert!(!self.root.join("keychain").exists(), "the Keychain was asked");
        for ordinary in [".codex/auth.json", ".cursor/auth.json"] {
            let login = fs::read_to_string(self.root.join(ordinary)).expect("login");
            assert_eq!(login, "ordinary");
        }
    }
}

const REVIEWS: &str = "--output @/work/out.txt --timeout 30";

#[test]
fn reviews_and_general_execution() {
    let operator = Operator::new();
    for (vendor, argument) in [("codex", "exec"), ("cursor", "-p")] {
        operator.launches(
            vendor,
            argument,
            &format!("agent launch-review --tool {vendor} {REVIEWS} --prompt review"),
        );
        operator.launches(
            vendor,
            argument,
            &format!(
                "agent run-negotiation-round --tool {vendor} --prompt-file @/work/prompt.txt --output @/work/out.txt --workspace @/repo"
            ),
        );
    }
    for (vendor, command) in [
        ("codex", "codex exec hello"),
        ("cursor", "cursor agent hello"),
        ("claude", "claude hello"),
    ] {
        operator.launches(
            vendor,
            "hello",
            &format!("agent run-external-agent --tool {vendor} {REVIEWS} --capture-stdout -- {command}"),
        );
    }
    operator.launches(
        "codex",
        "exec",
        &format!("agent launch-codex-exec {REVIEWS} --prompt work --workdir @/repo"),
    );
    operator.launches(
        "claude",
        "--output-format",
        &format!("agent launch-claude-review {REVIEWS} --prompt review"),
    );
    operator.launches(
        "claude",
        "--output-format",
        "agent launch-claude-subprocess --prompt-file @/work/prompt.txt --output-file @/work/out.txt --timeout 30",
    );
}

#[test]
fn implementers_drafters_and_repairs() {
    let operator = Operator::new();
    for (vendor, argument) in [("codex", "exec"), ("cursor", "-p")] {
        operator.launches(
            vendor,
            argument,
            &format!(
                "agent launch-{vendor}-implement --transcript-path @/work/transcript.txt --sidecar-log @/impl.log --manifest-path @/work/manifest.json --qa-pending-path @/work/qa.json --scout-manifest-path @/work/scout.json --plan-file @/work/prompt.txt --feature-file @/work/prompt.txt --agent-prompt @/work/agent.md --timeout 30"
            ),
        );
    }
    for (vendor, argument) in [("codex", "exec"), ("cursor", "-p"), ("claude", "--output-format")] {
        operator.launches(
            vendor,
            argument,
            &format!(
                "agent launch-{vendor}-ci --role fix {REVIEWS} --run-id run-1 --repo owner/repo"
            ),
        );
    }
    for (vendor, argument, model) in [
        ("codex", "exec", ""),
        ("claude", "--output-format", "--model claude-test"),
    ] {
        operator.launches(
            vendor,
            argument,
            &format!(
                "agent launch-{vendor}-drafter {model} --prompt-file @/design/prompt.txt --output-file @/design/status.txt --timeout 30 --design-tmpdir @/design --repo-root @/repo"
            ),
        );
    }
    for kind in ["lint", "review"] {
        operator.launches(
            "claude",
            "--output-format",
            &format!(
                "agent launch-claude-{kind}-fix --prompt-body-file @/work/prompt.txt {REVIEWS}"
            ),
        );
    }
}

/// Panels, debate, triage and collection start their vendors through another
/// larch command, which must keep the account.
#[test]
fn a_launch_through_another_command_keeps_the_account() {
    let operator = Operator::new();
    let work = operator.root.join("work");
    for (vendor, argument) in [("codex", "exec"), ("cursor", "-p")] {
        write(
            &work.join("slots.ndjson"),
            &format!(
                "{{\"slot\":\"one\",\"tool\":\"{vendor}\",\"output\":\"{0}/slot.txt\",\"prompt_file\":\"{0}/prompt.txt\"}}\n",
                work.display()
            ),
        );
        operator.launches(
            vendor,
            argument,
            "agent dispatch-waterfall --slots-file @/work/slots.ndjson --codex-present true --cursor-present true --mode description --timeout 30 --no-fallback",
        );
    }
    write(&work.join("retried.txt.done"), "0\n");
    write(&work.join("retried.txt.prompt"), "prompt body\n");
    write(
        &work.join("retried.txt.meta"),
        &format!(
            "TOOL=codex\nTIMEOUT=30\nOUTER_LAUNCHER=agent launch-codex-exec\nOUTER_LAUNCHER_KIND=codex-exec\nOUTER_LAUNCHER_PROMPT_FILE={0}/retried.txt.prompt\nOUTER_LAUNCHER_WORKDIR={0}\nOUTER_LAUNCHER_SANDBOX=read-only\nOUTER_LAUNCHER_WITH_EFFORT=true\nOUTER_LAUNCHER_USAGE_LABEL=design-scout\nOUTER_LAUNCHER_TIMING_KIND=codex-scout\n",
            work.display()
        ),
    );
    let output = operator.run("private", "agent collect-results --timeout 5 @/work/retried.txt");
    let calls = operator.calls();
    assert_eq!(calls.len(), 1, "{output:?}");
    operator.check("private", "codex", "exec", &calls[0]);
}

/// The commands that start a vendor themselves, not through a launcher's verb.
#[test]
fn repairs_and_evaluations_in_process() {
    let operator = Operator::new();
    let references = "skills/research/references";
    let ours = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(references);
    for name in ["eval-set.md", "eval-baseline.json"] {
        let text = fs::read_to_string(ours.join(name)).expect("the evaluation's file");
        write(&operator.root.join("plugin").join(references).join(name), &text);
    }
    operator.launches("claude", "-p", "eval research --id where-defined-rebase-push --work-dir @/work/eval");

    // Cursor repairs only where no other vendor is installed.
    for name in ["claude", "codex"] {
        fs::remove_file(operator.root.join("bin").join(name)).expect("removed");
    }
    let work = operator.root.join("work");
    write(
        &work.join("findings.md"),
        "### FINDING_1: update a.txt\n- **Suggested revision**: update it.\n",
    );
    let session = "CLAUDE_BINARY_FOUND=false\nCODEX_BINARY_FOUND=false\nCURSOR_BINARY_FOUND=true\n";
    write(&work.join("session-env.sh"), session);
    fs::create_dir_all(work.join("review")).expect("review");
    operator.launches(
        "cursor",
        "-p",
        "review-and-fix apply-findings --findings-file @/work/findings.md --review-tmpdir @/work/review --session-env-path @/work/session-env.sh",
    );
    let implement = operator.root.join(".cache/larch/sessions/claude-implement-accounts");
    write(&implement.join("session-env.sh"), session);
    write(&implement.join("checks.log"), "a.txt:1: MD038 failure\n");
    operator.launches(
        "cursor",
        "-p",
        "checks lint-fix --tmpdir @/.cache/larch/sessions/claude-implement-accounts --site step5 --checks-log @/.cache/larch/sessions/claude-implement-accounts/checks.log --repo-root @/repo",
    );
}

#[test]
fn reviewer_probes() {
    let operator = Operator::new();
    for label in LABELS {
        let output = operator.run(label, "agent check-reviewers");
        let calls = operator.calls();
        for (vendor, argument) in [("codex", "exec"), ("cursor", "-p")] {
            let own: Vec<_> = calls
                .iter()
                .filter(|call| call.starts_with(&format!("name={vendor}")))
                .collect();
            assert!(
                !own.is_empty(),
                "{vendor}: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            for call in own {
 operator.check(label, vendor, argument, call);
}
        }
    }
}

const GENERAL: &str = "--output @/work/out.txt --timeout 30 --capture-stdout --";

#[test]
fn a_launch_that_could_sign_in_otherwise_is_refused() {
    let operator = Operator::new();
    let codex = format!("agent run-external-agent --tool codex {GENERAL} codex exec hello");
    let cursor = format!("agent run-external-agent --tool cursor {GENERAL} cursor agent");
    for option in ["-e http://127.0.0.1:9", "-ehttp://127.0.0.1:9", "--endpoint=x"] {
        let mut command = operator.command("private", &format!("{cursor} {option} hello"));
        operator.refuses(&mut command, "selects another sign-in");
    }
    let mut command = operator.command("private", &codex);
    operator.refuses(command.env_remove("HOME"), "HOME");
    let mut command = operator.command("private", &codex);
    operator.refuses(command.env("HOME", "relative"), "HOME");
    let mut command = operator.command("private", &codex);
    let another = command.env("LARCH_ACCOUNTS_DOCUMENT", "another version");
    operator.refuses(another, "changed after this command");

    // The same call under the login it was confirmed with, then another's.
    operator.launches("codex", "hello", &codex);
    write(&operator.root.join("who"), "9");
    write(
        &operator.root.join("private/codex/auth.json"),
        r#"{"auth_mode":"chatgpt","tokens":{"refresh_token":"another"}}"#,
    );
    let mut command = operator.command("private", &codex);
    operator.refuses(&mut command, "identity-mismatch");
}

#[test]
fn without_accounts_general_execution_keeps_the_chosen_codex_home() {
    let operator = Operator::new();
    let chosen = operator.root.join("private/codex");
    let codex = format!("agent run-external-agent --tool codex {GENERAL} codex exec hello");
    let mut command = operator.unconfigured(&codex);
    command.env("CODEX_HOME", &chosen).output().expect("a run");
    let calls = operator.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].contains(&format!("\nCODEX_HOME={}\n", chosen.display())), "{}", calls[0]);
}

#[test]
fn a_rotated_key_ends_a_probes_verdict() {
    let operator = Operator::new();
    let probes = |key: &str| {
        let mut command = operator.unconfigured("agent check-reviewers --skip-cursor-probe");
        command.env("OPENAI_API_KEY", key).output().expect("a run");
        operator.calls().len()
    };
    assert_eq!([probes("one"), probes("one"), probes("two")], [1, 0, 1]);
}

#[test]
fn a_standalone_cursor_agent_is_found_under_an_account_alone() {
    let operator = Operator::new();
    fs::remove_file(operator.root.join("bin/cursor")).expect("removed");
    let found = |output: std::process::Output| {
        String::from_utf8_lossy(&output.stdout).contains("CURSOR_PRESENT=true")
    };
    let probe = "agent check-reviewers --skip-codex-probe";
    assert!(found(operator.run("private", probe)));
    let launch = format!("agent launch-review --tool cursor {REVIEWS} --prompt review");
    operator.calls();
    operator.launches("cursor-agent", "-p", &launch);
    let output = operator.unconfigured(probe).output().expect("a run");
    assert!(!found(output));
}
