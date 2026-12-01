//! Black-box coverage for the unsupported-forge guard.
//!
//! On a GitLab `origin`, one skill command per forge command family stops with
//! the unsupported-forge error before larch asks `gh` for a credential, so no
//! forge state can be read or mutated. A GitHub `origin` is never refused.

use assert_cmd::Command;
use larch_test_support::{GitFixture, GitRepository, GitRepositoryBuilder};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};
use tempfile::TempDir;

const GITLAB_ORIGIN: &str = "git@gitlab.example.com:group/project.git";
const REFUSAL: &str = "ERROR=unsupported forge: ";

/// One command a skill runs, for every command family that reads or mutates
/// forge state.
const FAMILIES: &[&[&str]] = &[
    &["admission", "gate"],
    &["analyze-bugs", "prefetch"],
    &["analyze-issues", "fetch"],
    &["audit-runs", "preflight"],
    &[
        "audit-umbrella",
        "snapshot",
        "--repository",
        "group/project",
        "--issue",
        "1",
        "--repo-root",
        "/nonexistent",
        "--output-root",
        "/nonexistent",
        "--output",
        "/nonexistent/snapshot.json",
        "--worktree",
        "/nonexistent/worktree",
    ],
    &["blocker", "all-open"],
    &["block-issue", "add-blocked-by"],
    &["clarify", "state"],
    &["combine-issues", "fetch"],
    &["complete-umbrella", "ship-leaf"],
    &["debate", "init"],
    &["decompose", "prepare"],
    &["deps", "fetch"],
    &["design", "step0-parse"],
    &["diagrams", "upsert"],
    &["difficulty", "sync-labels"],
    &["execution-issues", "flush"],
    &["final-report", "write"],
    &["forked-repo", "setup"],
    &["gh", "resolve-repo"],
    &["implement", "preflight"],
    &["implement-finalize", "teardown"],
    &["issue", "state"],
    &["learn-from-bugs", "prepare"],
    &["merge", "pr"],
    &["named-block", "write"],
    &["oos", "file"],
    &["plan", "validate"],
    &["plan-block", "read"],
    &["plan-receipt", "refresh"],
    &["pr", "create"],
    &["push", "branch"],
    &["rejected-analysis", "prepare"],
    &["report-tokens", "analyze"],
    &["ship", "pr"],
    &["stall-recovery", "classify"],
    &["tracking", "post-issue"],
    &["tracking-issue", "read"],
    &["triage", "inspect"],
    &["umbrella", "prepare"],
    &["voter-calibration", "snapshot"],
];

fn repository_with_origin(url: &str) -> GitRepository {
    let repository = GitRepositoryBuilder::new(GitFixture::Unborn)
        .build()
        .expect("fixture repository");
    let output = repository
        .git(["remote", "add", "origin", url])
        .expect("add origin");
    assert!(output.success(), "git remote add origin {url}");
    repository
}

/// A `bin` directory whose `gh` records each call and has no login, plus an
/// optional `glab` that reports a login for every host.
fn tools(glab_login: bool) -> TempDir {
    let directory = tempfile::tempdir().expect("tool directory");
    write_tool(
        &directory.path().join("gh"),
        "#!/bin/sh\ntouch \"$0.called\"\nexit 1\n",
    );
    if glab_login {
        write_tool(
            &directory.path().join("glab"),
            "#!/bin/sh\nprintf '%s\\n' 'glpat-opaque'\n",
        );
    }
    directory
}

fn write_tool(path: &Path, script: &str) {
    fs::write(path, script).expect("write tool");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("tool mode");
}

fn run(
    arguments: &[&str],
    repository: &GitRepository,
    tools: &TempDir,
    gitlab_host: Option<&str>,
) -> std::process::Output {
    let mut command = Command::cargo_bin("larch").expect("larch binary");
    command
        .args(arguments)
        .current_dir(repository.root())
        .env("PATH", format!("{}:/usr/bin:/bin", tools.path().display()))
        .env_remove("LARCH_GITLAB_HOST")
        .write_stdin("");
    if let Some(host) = gitlab_host {
        command.env("LARCH_GITLAB_HOST", host);
    }
    command.output().expect("run larch")
}

fn gh_was_called(tools: &TempDir) -> bool {
    tools.path().join("gh.called").exists()
}

#[test]
fn every_forge_family_stops_on_a_gitlab_origin_before_any_github_call() {
    let repository = repository_with_origin(GITLAB_ORIGIN);
    let tools = tools(false);
    for arguments in FAMILIES {
        let output = run(arguments, &repository, &tools, Some("gitlab.example.com"));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {stderr}");
        assert!(stderr.starts_with(REFUSAL), "{arguments:?}: {stderr}");
        assert!(
            stderr.contains("gitlab.example.com"),
            "{arguments:?}: {stderr}"
        );
        assert!(output.stdout.is_empty(), "{arguments:?}");
        assert!(!gh_was_called(&tools), "{arguments:?} asked gh for a token");
    }
}

#[test]
fn a_glab_login_marks_the_origin_as_gitlab_without_the_explicit_setting() {
    let repository = repository_with_origin(GITLAB_ORIGIN);
    let tools = tools(true);
    let output = run(&["issue", "state"], &repository, &tools, None);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with(REFUSAL), "{stderr}");
    assert!(!gh_was_called(&tools));
}

#[test]
fn github_and_unknown_origins_keep_the_github_path() {
    let tools = tools(false);
    for origin in [
        "git@github.com:owner/repo.git",
        "https://github.com/owner/repo.git",
        GITLAB_ORIGIN,
    ] {
        let repository = repository_with_origin(origin);
        for arguments in [["issue", "state"], ["umbrella", "prepare"]] {
            let output = run(&arguments, &repository, &tools, None);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!stderr.contains("unsupported forge"), "{origin} {arguments:?}: {stderr}");
        }
    }
}
