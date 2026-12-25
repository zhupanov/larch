//! Black-box lifecycle tests for admission state that must survive later configuration drift.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use larch_adapters::run_lifecycle::{LifecycleHomes, StartRequest, start};
use larch_core::resolve_run_log_storage;
use tempfile::TempDir;

fn git(repo: &Path, arguments: &[&str]) {
    let status = Command::new("git")
        .args(arguments)
        .current_dir(repo)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("git should run");
    assert!(status.success(), "git {arguments:?} failed");
}

struct Harness {
    _temp: TempDir,
    root: PathBuf,
    repo: PathBuf,
}

impl Harness {
    fn new() -> Self {
        Self::with_origin("https://github.com/acme/client.git")
    }

    fn with_origin(origin: &str) -> Self {
        let temp = TempDir::new().expect("tempdir");
        let root = temp.path().canonicalize().expect("canonical tempdir");
        let repo = root.join("repo");
        fs::create_dir(&repo).expect("repo directory");
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["remote", "add", "origin", origin]);
        Self {
            _temp: temp,
            root,
            repo,
        }
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_larch"));
        command
            .args(arguments)
            .env("HOME", self.root.join("home"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env_remove("LARCH_LOGS_URI")
            .env_remove("LARCH_STORAGE_BASE_URI")
            .current_dir(&self.repo);
        command
    }

    fn run(&self, arguments: &[&str]) -> Output {
        self.command(arguments).output().expect("larch should run")
    }
}

fn output_value(output: &Output, key: &str) -> String {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{key}=")))
        .unwrap_or_else(|| panic!("missing {key} in stdout"))
        .to_owned()
}

#[test]
fn a_gitlab_origin_session_starts_writes_its_run_log_and_finishes() {
    // An SSH port on the GitLab `origin` is the SSH daemon's; the run log is
    // still named for the project, and no GitLab or GitHub request is made.
    let harness = Harness::with_origin("ssh://git@gitlab.example.com:2222/group/sub/project.git");
    let repo = harness.repo.to_str().expect("UTF-8 repo path");
    let tmp = harness.root.join("tmp");
    fs::create_dir_all(&tmp).expect("tmp");
    let gitlab = |arguments: &[&str]| {
        harness
            .command(arguments)
            .env("LARCH_GITLAB_HOST", "gitlab.example.com")
            .env("PATH", "/usr/bin:/bin")
            .env("TMPDIR", &tmp)
            .env_remove("REPO")
            .env_remove("REPO_UNAVAILABLE")
            .output()
            .expect("larch should run")
    };

    let setup = gitlab(&["session", "setup", "--prefix", "claude-gitlab", "--skip-preflight"]);
    assert!(
        setup.status.success(),
        "setup failed: {}",
        String::from_utf8_lossy(&setup.stderr)
    );
    assert_eq!(
        output_value(&setup, "REPO"),
        "gitlab.example.com/group/sub/project"
    );
    assert_eq!(output_value(&setup, "REPO_UNAVAILABLE"), "false");

    let started = gitlab(&[
        "run-log",
        "lifecycle-start",
        "--repo-root",
        repo,
        "--skill",
        "review",
        "--run-id",
        "gitlab-session",
    ]);
    assert!(
        started.status.success(),
        "start failed: {}",
        String::from_utf8_lossy(&started.stderr)
    );
    assert_eq!(output_value(&started, "CLIENT_REPO"), "project");
    assert_eq!(output_value(&started, "LIFECYCLE_STARTED"), "true");
    let run_dir = PathBuf::from(output_value(&started, "RUN_DIR"));
    assert!(run_dir.join("manifest.json").is_file());
    fs::write(run_dir.join("transcript.md"), "GitLab session\n").expect("run log entry");

    let finished = gitlab(&[
        "run-log",
        "lifecycle-finalize",
        "--repo-root",
        repo,
        "--skill",
        "review",
        "--run-id",
        "gitlab-session",
    ]);
    assert!(
        finished.status.success(),
        "finalize failed: {}",
        String::from_utf8_lossy(&finished.stderr)
    );
    assert_eq!(output_value(&finished, "OUTCOME"), "success");
    assert_eq!(output_value(&finished, "LIFECYCLE_TERMINALIZED"), "true");
    assert!(!run_dir.exists());

    // A credential-bearing HTTPS `origin` stays refused.
    let leaky = Harness::with_origin("https://user:secret@gitlab.example.com:8443/group/project.git");
    let refused = leaky
        .command(&[
            "run-log",
            "lifecycle-start",
            "--repo-root",
            leaky.repo.to_str().expect("UTF-8 repo path"),
            "--skill",
            "review",
            "--run-id",
            "gitlab-leaky",
        ])
        .env("LARCH_GITLAB_HOST", "gitlab.example.com:8443")
        .output()
        .expect("larch should run");
    assert_eq!(refused.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&refused.stderr).contains("secret"));
}

#[test]
fn disabled_run_terminalizes_after_configuration_becomes_malformed() {
    let harness = Harness::new();
    let repo = harness.repo.to_str().expect("UTF-8 repo path");
    let started = harness.run(&[
        "run-log",
        "lifecycle-start",
        "--repo-root",
        repo,
        "--skill",
        "review",
        "--run-id",
        "disabled-before-malformed",
    ]);
    assert!(
        started.status.success(),
        "start failed: {}",
        String::from_utf8_lossy(&started.stderr)
    );
    let context_file = PathBuf::from(output_value(&started, "CONTEXT_FILE"));
    let run_dir = PathBuf::from(output_value(&started, "RUN_DIR"));
    assert!(context_file.is_file());
    assert!(run_dir.is_dir());
    let stdout = String::from_utf8_lossy(&started.stdout);
    assert!(stdout.contains("RUN_LOG_STORAGE=disabled\n"));
    assert!(stdout.contains("LIFECYCLE_STARTED=true\n"));

    fs::write(harness.repo.join("tools-config.toml"), "[larch\n").expect("malformed configuration");
    let finished = harness.run(&[
        "run-log",
        "lifecycle-finalize",
        "--repo-root",
        repo,
        "--skill",
        "review",
        "--run-id",
        "disabled-before-malformed",
    ]);
    assert!(
        finished.status.success(),
        "finalize failed: {}",
        String::from_utf8_lossy(&finished.stderr)
    );
    let stdout = String::from_utf8_lossy(&finished.stdout);
    assert!(stdout.contains("RUN_LOG_PUBLICATION=skipped-disabled\n"));
    assert!(stdout.contains("LIFECYCLE_FLUSHED=false\n"));
    assert!(stdout.contains("LIFECYCLE_TERMINALIZED=true\n"));
    assert!(!context_file.exists());
    assert!(!run_dir.exists());
}

#[test]
fn standalone_publication_and_sync_preserve_disabled_and_parser_contracts() {
    let harness = Harness::new();
    let repo = harness.repo.to_str().expect("UTF-8 repo path");
    let staging = harness.root.join("staging");
    fs::create_dir_all(&staging).expect("staging should create");
    fs::write(staging.join("private.txt"), "unchanged\n").expect("staging should write");
    let publish = harness.run(&[
        "run-log",
        "publish",
        "--repo-root",
        repo,
        "--skill",
        "review",
        "--run-id",
        "disabled-standalone",
        "--staging-root",
        staging.to_str().expect("UTF-8 staging path"),
    ]);
    assert!(publish.status.success());
    for (key, expected) in [
        ("RUN_LOG_STORAGE", "disabled"),
        ("STORAGE_PREFLIGHT", "skipped-disabled"),
        ("RUN_LOG_PUBLICATION", "skipped-disabled"),
        ("SECRET_SCRUB_VIOLATIONS", "0"),
        ("PUBLISH_OK", "true"),
    ] {
        assert_eq!(output_value(&publish, key), expected);
    }
    assert_eq!(
        fs::read_to_string(staging.join("private.txt")).unwrap(),
        "unchanged\n"
    );
    assert!(!harness.root.join("state/larch/run-log-pending").exists());
    assert!(!harness.root.join("cache/larch/run-logs").exists());
    let sync = harness.run(&["run-log", "sync", "--repo-root", repo]);
    assert!(sync.status.success());
    for (key, expected) in [
        ("RUN_LOG_STORAGE", "disabled"),
        ("CORPUS_ROOT", ""),
        ("LISTED_ARCHIVES", "0"),
        ("INVENTORY_SHA256", ""),
        ("PRESENT_RUNS", "0"),
        ("DOWNLOADED_RUNS", "0"),
        ("REPAIRED_RUNS", "0"),
        ("SYNC_OK", "true"),
    ] {
        assert_eq!(output_value(&sync, key), expected);
    }
    assert!(!harness.root.join("cache/larch/run-logs").exists());
    for count in ["-1", "+1"] {
        let invalid = harness.run(&[
            "run-log",
            "publish",
            "--repo-root",
            repo,
            "--skill",
            "review",
            "--run-id",
            "invalid-count",
            "--pre-scrub-violations",
            count,
        ]);
        assert_eq!(invalid.status.code(), Some(2));
        assert!(
            String::from_utf8_lossy(&invalid.stderr)
                .contains("--pre-scrub-violations must be a non-negative integer")
        );
        assert_eq!(invalid.stdout, [] as [u8; 0]);
    }
    let help = harness.run(&["run-log", "publish", "--help"]);
    assert!(help.status.success());
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(help.contains("[--pre-scrub-violations PRE_SCRUB_VIOLATIONS]"));
    assert!(help.contains("options:\n  -h, --help            show this help message and exit"));
    let missing = harness.run(&["run-log", "publish", "--repo-root", repo]);
    assert_eq!(missing.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&missing.stderr)
            .contains("the following arguments are required: --skill, --run-id")
    );
}
#[test]
fn disabled_standalone_commands_skip_relative_xdg_homes() {
    let harness = Harness::new();
    let repo = harness.repo.to_str().expect("UTF-8 repo path");
    for arguments in [
        vec![
            "run-log",
            "publish",
            "--repo-root",
            repo,
            "--skill",
            "review",
            "--run-id",
            "disabled-relative-home",
        ],
        vec!["run-log", "sync", "--repo-root", repo],
    ] {
        let output = harness
            .command(&arguments)
            .env("XDG_STATE_HOME", "relative-state")
            .env("XDG_CACHE_HOME", "relative-cache")
            .output()
            .expect("disabled command should run");
        assert!(output.status.success());
        assert_eq!(output_value(&output, "RUN_LOG_STORAGE"), "disabled");
    }
}
#[test]
fn standalone_commands_fail_closed_before_provider_or_repository_mutation() {
    let harness = Harness::new();
    let repo = harness.repo.to_str().expect("UTF-8 repo path");
    for arguments in [
        vec![
            "run-log",
            "publish",
            "--repo-root",
            repo,
            "--skill",
            "review",
            "--run-id",
            "configured-provider",
        ],
        vec!["run-log", "sync", "--repo-root", repo],
    ] {
        let output = harness
            .command(&arguments)
            .env("LARCH_STORAGE_BASE_URI", "r2://bucket/testing")
            .env("LARCH_R2_ACCOUNT_ID", "")
            .env("LARCH_R2_ENDPOINT", "")
            .output()
            .expect("configured command should run");
        assert_eq!(output.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&output.stderr).contains("r2"));
    }
    let missing = harness.root.join("missing-repository");
    let missing = missing.to_str().expect("UTF-8 missing repository path");
    for arguments in [
        vec![
            "run-log",
            "publish",
            "--repo-root",
            missing,
            "--skill",
            "review",
            "--run-id",
            "missing-repository",
        ],
        vec!["run-log", "sync", "--repo-root", missing],
        vec!["run-log", "sync", "--unexpected"],
    ] {
        let output = harness.run(&arguments);
        assert_eq!(output.status.code(), Some(2));
    }
    assert!(harness.run(&["run-log", "sync", "--help"]).status.success());
    assert!(harness.run(&["run-log", "sync"]).status.success());
}
#[test]
fn persisted_context_rehydrates_in_a_later_process_without_shell_state() {
    let harness = Harness::new();
    let repo = harness.repo.to_str().expect("UTF-8 repo path");
    let started = harness.run(&[
        "run-log",
        "lifecycle-start",
        "--repo-root",
        repo,
        "--skill",
        "review",
        "--run-id",
        "rehydrated-process",
    ]);
    assert!(
        started.status.success(),
        "start failed: {}",
        String::from_utf8_lossy(&started.stderr)
    );
    let context_file = output_value(&started, "CONTEXT_FILE");
    let run_dir = output_value(&started, "RUN_DIR");

    let rehydrated = harness.run(&[
        "run-log",
        "lifecycle-start",
        "--repo-root",
        repo,
        "--skill",
        "review",
        "--run-id",
        "rehydrated-process",
        "--rehydrate",
    ]);
    assert!(
        rehydrated.status.success(),
        "rehydration failed: {}",
        String::from_utf8_lossy(&rehydrated.stderr)
    );
    assert_eq!(output_value(&rehydrated, "CONTEXT_FILE"), context_file);
    assert_eq!(output_value(&rehydrated, "RUN_DIR"), run_dir);
    assert_eq!(output_value(&rehydrated, "LIFECYCLE_STARTED"), "true");
    assert_eq!(
        output_value(&rehydrated, "STORAGE_PREFLIGHT"),
        "skipped-disabled"
    );
}

#[test]
fn lifecycle_start_adopts_parentless_run_log_init_manifest() {
    let harness = Harness::new();
    let repo = harness.repo.to_str().expect("UTF-8 repo path");
    let parent = harness.run(&[
        "run-log",
        "lifecycle-start",
        "--repo-root",
        repo,
        "--skill",
        "design",
        "--run-id",
        "init-parent",
    ]);
    assert!(
        parent.status.success(),
        "parent start failed: {}",
        String::from_utf8_lossy(&parent.stderr)
    );
    let parent_context = output_value(&parent, "CONTEXT_FILE");
    let log_root = harness.root.join("child-run-logs");
    let log_root = log_root.to_str().expect("UTF-8 log root");
    let initialized = harness.run(&[
        "run-log",
        "init",
        "--log-root",
        log_root,
        "--skill",
        "review",
        "--run-id",
        "init-child",
        "--issue",
        "8490",
    ]);
    assert!(
        initialized.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&initialized.stderr)
    );

    let adopted = harness.run(&[
        "run-log",
        "lifecycle-start",
        "--repo-root",
        repo,
        "--log-root",
        log_root,
        "--skill",
        "review",
        "--run-id",
        "init-child",
        "--issue",
        "8490",
        "--lifecycle-parent-context",
        &parent_context,
        "--adopt-existing",
    ]);
    assert!(
        adopted.status.success(),
        "adoption failed: {}",
        String::from_utf8_lossy(&adopted.stderr)
    );
    let manifest: serde_json::Value = serde_json::from_slice(
        &fs::read(Path::new(log_root).join("review/init-child/manifest.json"))
            .expect("manifest should read"),
    )
    .expect("manifest should decode");
    assert_eq!(manifest["parent_skill"], "design");
    assert_eq!(manifest["parent_run_id"], "init-parent");
}

#[test]
fn lifecycle_start_rejects_invalid_arguments_and_missing_state() {
    let harness = Harness::new();
    let repo = harness.repo.to_str().expect("UTF-8 repo path");

    let invalid_rehydrate = harness.run(&[
        "run-log",
        "lifecycle-start",
        "--repo-root",
        repo,
        "--skill",
        "review",
        "--run-id",
        "invalid-rehydrate",
        "--issue",
        "8077",
        "--rehydrate",
    ]);
    assert!(!invalid_rehydrate.status.success());
    assert!(
        String::from_utf8_lossy(&invalid_rehydrate.stderr).contains("--rehydrate requires only")
    );

    let missing_rehydrate = harness.run(&[
        "run-log",
        "lifecycle-start",
        "--repo-root",
        repo,
        "--skill",
        "review",
        "--run-id",
        "missing-rehydrate",
        "--rehydrate",
    ]);
    assert!(!missing_rehydrate.status.success());
    assert!(
        String::from_utf8_lossy(&missing_rehydrate.stderr)
            .contains("lifecycle context is missing or unsafe")
    );

    let invalid_issue = harness.run(&[
        "run-log",
        "lifecycle-start",
        "--repo-root",
        repo,
        "--skill",
        "review",
        "--run-id",
        "invalid-issue",
        "--issue",
        "80x77",
    ]);
    assert!(!invalid_issue.status.success());
    assert!(String::from_utf8_lossy(&invalid_issue.stderr).contains("invalid issue"));

    let missing_repo = harness.root.join("missing-repository");
    let missing_repo = missing_repo.to_str().expect("UTF-8 missing path");
    let resolution_failure = harness.run(&[
        "run-log",
        "lifecycle-start",
        "--repo-root",
        missing_repo,
        "--skill",
        "review",
    ]);
    assert!(!resolution_failure.status.success());
}

#[test]
fn lifecycle_finalize_failures_preserve_closed_cli_envelopes() {
    let harness = Harness::new();
    let repo = harness.repo.to_str().expect("UTF-8 repo path");

    let missing_terminal = harness.run(&[
        "run-log",
        "lifecycle-finalize",
        "--repo-root",
        repo,
        "--skill",
        "review",
        "--run-id",
        "missing-terminal",
    ]);
    assert!(!missing_terminal.status.success());
    assert_eq!(
        String::from_utf8_lossy(&missing_terminal.stdout),
        "OUTCOME=success\nRUN_LOG_PUBLICATION=failed\nLIFECYCLE_FLUSHED=false\nLIFECYCLE_TERMINALIZED=false\n"
    );

    let started = harness.run(&[
        "run-log",
        "lifecycle-start",
        "--repo-root",
        repo,
        "--skill",
        "review",
        "--run-id",
        "terminal-drift",
    ]);
    assert!(started.status.success());
    let manifest_path = PathBuf::from(output_value(&started, "RUN_DIR")).join("manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).expect("manifest bytes"))
            .expect("manifest");
    manifest["lifecycle_schema_version"] = serde_json::json!(999);
    fs::write(
        &manifest_path,
        serde_json::to_vec(&manifest).expect("manifest encoding"),
    )
    .expect("manifest drift");
    let terminal_failure = harness.run(&[
        "run-log",
        "lifecycle-finalize",
        "--repo-root",
        repo,
        "--skill",
        "review",
        "--run-id",
        "terminal-drift",
    ]);
    assert!(!terminal_failure.status.success());
    assert_eq!(
        String::from_utf8_lossy(&terminal_failure.stdout),
        "OUTCOME=success\nRUN_LOG_PUBLICATION=failed\nLIFECYCLE_FLUSHED=false\nLIFECYCLE_TERMINALIZED=false\n"
    );
}

/// #9795 acceptance 3: each terminal command records its own outcome, once,
/// with storage disabled; with it enabled, a failed publication still names
/// the invocation's outcome and leaves the run to be published again.
#[test]
fn each_terminal_command_names_its_outcome_with_storage_on_and_off() {
    let harness = Harness::new();
    let repo = harness.repo.to_str().expect("UTF-8 repo path");
    let call = |verb: &str, run_id: &str, enabled: bool| {
        let mut command = harness.command(&[
            "run-log",
            verb,
            "--repo-root",
            repo,
            "--skill",
            "implement-epic",
            "--run-id",
            run_id,
        ]);
        if enabled {
            command
                .env("LARCH_STORAGE_BASE_URI", "gs://bucket")
                .env("GOOGLE_APPLICATION_CREDENTIALS", "/missing/adc.json");
        }
        command.output().expect("larch should run")
    };
    let stdout = |output: &Output| String::from_utf8_lossy(&output.stdout).into_owned();
    let failed = |outcome: &str| {
        format!(
            "OUTCOME={outcome}\nRUN_LOG_PUBLICATION=failed\nLIFECYCLE_FLUSHED=false\nLIFECYCLE_TERMINALIZED=false\n"
        )
    };
    // A refused start starts nothing, so no terminal command follows it.
    let refused = call("lifecycle-start", "refused", true);
    assert!(!refused.status.success());
    assert_eq!(stdout(&refused), "");

    let homes = LifecycleHomes {
        state: harness.root.join("state"),
        cache: harness.root.join("cache"),
    };
    let environment = HashMap::from([(
        "LARCH_STORAGE_BASE_URI".to_owned(),
        "gs://bucket".to_owned(),
    )]);
    let origin = "https://github.com/acme/client.git";
    let enabled = resolve_run_log_storage(&harness.repo, &environment, origin).expect("enabled");
    for (verb, outcome) in [
        ("lifecycle-finalize", "success"),
        ("lifecycle-failure", "failure"),
        ("lifecycle-cancel", "cancelled"),
        ("lifecycle-early-return", "early-return"),
    ] {
        let local = format!("{outcome}-local");
        assert!(call("lifecycle-start", &local, false).status.success());
        let ended = call(verb, &local, false);
        assert!(ended.status.success());
        assert_eq!(output_value(&ended, "OUTCOME"), outcome);
        assert_eq!(
            output_value(&ended, "RUN_LOG_PUBLICATION"),
            "skipped-disabled"
        );
        assert_eq!(output_value(&ended, "LIFECYCLE_TERMINALIZED"), "true");
        let again = call(verb, &local, false);
        assert!(!again.status.success(), "an invocation ends once");
        assert_eq!(stdout(&again), failed(outcome));

        let remote = format!("{outcome}-remote");
        let started = start(&StartRequest {
            repo_root: &harness.repo,
            resolution: &enabled,
            local_resolution: &enabled,
            homes: &homes,
            environment: &environment,
            skill: "implement-epic",
            run_id: Some(&remote),
            log_root: None,
            parent_skill: "",
            parent_run_id: "",
            parent_context: None,
            issue: "",
            adopt_existing: false,
        })
        .expect("enabled start");
        let ended = call(verb, &remote, true);
        assert!(!ended.status.success());
        assert_eq!(stdout(&ended), failed(outcome));
        assert!(started.context_file.is_file() && started.context.run_dir.is_dir());
    }
}
