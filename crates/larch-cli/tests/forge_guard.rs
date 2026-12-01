//! Black-box coverage for the unsupported-forge guard.
//!
//! On a GitLab `origin`, one skill command per forge command family stops with
//! the unsupported-forge error before larch asks `gh` for a credential, so no
//! forge state can be read or mutated. A GitHub `origin` is never refused. The
//! plan-block, named-block, and block-issue families, the `/issue` verbs of
//! the issue family, and the `/epic` and `/audit-epic` verbs that run on
//! GitLab are ported: they select GitLab instead.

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
        "audit-epic",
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
    &["clarify", "state"],
    &["combine-issues", "fetch"],
    &["complete-umbrella", "ship-leaf"],
    &["debate", "init"],
    &["decompose", "prepare"],
    &["deps", "fetch"],
    &["design", "step0-parse"],
    &["diagrams", "upsert"],
    &["difficulty", "sync-labels"],
    &["epic", "prepare"],
    &["execution-issues", "flush"],
    &["final-report", "write"],
    &["forked-repo", "setup"],
    &["gh", "resolve-repo"],
    &["implement", "preflight"],
    &["implement-finalize", "teardown"],
    &["issue", "state"],
    &["learn-from-bugs", "prepare"],
    &["merge", "pr"],
    &["oos", "file"],
    &["plan", "validate"],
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
        for arguments in [["issue", "state"], ["epic", "prepare"]] {
            let output = run(&arguments, &repository, &tools, None);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!stderr.contains("unsupported forge"), "{origin} {arguments:?}: {stderr}");
        }
    }
}

#[test]
fn issue_and_block_issue_commands_select_gitlab_instead_of_refusing() {
    let repository = repository_with_origin(GITLAB_ORIGIN);
    let tools = tools(false);
    let login = "glab auth login --hostname gitlab.example.com";
    let cases: &[(&[&str], i32, &str)] = &[
        (&["issue", "resolve-repo"], 0, "group/project\n"),
        (&["issue", "create-one", "--title", "T", "--operator-invoked"], 2, login),
        (
            &["issue", "create-one", "--title", "T", "--repo", "owner/repo", "--operator-invoked"],
            2,
            "does not name the GitLab origin project group/project",
        ),
        (&["issue", "probe-blocker", "--number", "1"], 1, login),
        (
            &["issue", "add-blocked-by", "--client-issue", "2", "--blocker-issue", "1", "--operator-invoked"],
            2,
            login,
        ),
        (&["issue", "cleanup-failed", "--issue-number", "2"], 0, login),
        (&["block-issue", "add-blocked-by", "2", "1", "--operator-invoked"], 7, login),
    ];
    for (arguments, code, expected) in cases {
        let output = run(arguments, &repository, &tools, Some("gitlab.example.com"));
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("unsupported forge"), "{arguments:?}: {stderr}");
        assert_eq!(output.status.code(), Some(*code), "{arguments:?}: {stdout}{stderr}");
        assert!(
            stdout.contains(expected) || stderr.contains(expected),
            "{arguments:?}: {stdout}{stderr}"
        );
    }
    let list = run(
        &["issue", "list-issues"],
        &repository,
        &tools,
        Some("gitlab.example.com"),
    );
    assert_eq!(list.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&list.stdout), "LIST_STATUS=failed\n");
    assert!(
        String::from_utf8_lossy(&list.stderr)
            .contains("GitLab client unavailable for project group/project")
    );
    assert!(!gh_was_called(&tools));
}

#[test]
fn the_gitlab_epic_commands_select_gitlab_instead_of_refusing() {
    let repository = repository_with_origin(GITLAB_ORIGIN);
    let tools = tools(false);
    let output_path = repository.root().join("snapshot.json");
    let output_path = output_path.to_str().expect("utf-8 path");
    let output = run(
        &["epic", "gitlab-prepare", "--issue", "1", "--output", output_path],
        &repository,
        &tools,
        Some("gitlab.example.com"),
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("unsupported forge"), "{stderr}");
    assert_eq!(output.status.code(), Some(2), "{stdout}{stderr}");
    assert!(stdout.contains("REASON=forge-unavailable"), "{stdout}");
    assert!(
        stderr.contains("glab auth login --hostname gitlab.example.com"),
        "{stderr}"
    );
    assert!(!gh_was_called(&tools));
}

#[test]
fn plan_and_named_block_commands_select_gitlab_instead_of_refusing() {
    let repository = repository_with_origin(GITLAB_ORIGIN);
    let tools = tools(false);
    let output_file = repository.root().join("plan.md");
    let content_file = repository.root().join("content.md");
    fs::write(&content_file, "Plan\n").expect("content");
    let output_path = output_file.to_str().expect("path");
    let content_path = content_file.to_str().expect("path");
    for arguments in [
        vec!["plan-block", "read", "--issue", "3", "--output", output_path],
        vec!["plan-block", "read", "--issue", "group&5", "--output", output_path],
        vec![
            "named-block", "write", "--marker", "plan", "--issue", "group/project#3",
            "--content-file", content_path,
        ],
        vec!["plan-block", "write", "--issue", "3", "--content-file", content_path],
    ] {
        let output = run(&arguments, &repository, &tools, Some("gitlab.example.com"));
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("unsupported forge"), "{arguments:?}: {stderr}");
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {stdout}{stderr}");
        assert!(stdout.contains("FAILED=true\n"), "{arguments:?}: {stdout}");
        assert!(
            stdout.contains("glab auth login --hostname gitlab.example.com"),
            "{arguments:?}: {stdout}"
        );
        assert!(!gh_was_called(&tools), "{arguments:?} asked gh for a token");
    }
    assert_eq!(fs::read_to_string(&output_file).expect("plan artifact"), "");

    let repo = run(
        &["plan-block", "read", "--issue", "3", "--output", output_path, "--repo", "owner/repo"],
        &repository,
        &tools,
        Some("gitlab.example.com"),
    );
    assert_eq!(repo.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&repo.stdout).contains("ERROR=invalid-repo"));
    let issue = run(
        &["named-block", "write", "--marker", "plan", "--issue", "group/project!3", "--delete"],
        &repository,
        &tools,
        Some("gitlab.example.com"),
    );
    assert_eq!(issue.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&issue.stderr).contains("GitLab `group/project#iid`"));
    assert!(!gh_was_called(&tools));
}

#[test]
fn the_gitlab_audit_epic_commands_select_gitlab_instead_of_refusing() {
    let repository = repository_with_origin(GITLAB_ORIGIN);
    let tools = tools(false);
    let parse = run(
        &["audit-epic", "parse", "--arguments", "group&5"],
        &repository,
        &tools,
        Some("gitlab.example.com"),
    );
    assert_eq!(parse.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&parse.stdout),
        "AUDIT_EPIC=group&5\nAUDIT_FORGE=gitlab\n"
    );
    let snapshot = run(
        &[
            "audit-epic", "gitlab-snapshot", "--epic", "group&5", "--repo-root", "/nonexistent",
            "--output-root", "/nonexistent", "--output", "/nonexistent/snapshot.json",
            "--worktree", "/nonexistent/worktree",
        ],
        &repository,
        &tools,
        Some("gitlab.example.com"),
    );
    let stderr = String::from_utf8_lossy(&snapshot.stderr);
    assert!(!stderr.contains("unsupported forge"), "{stderr}");
    assert_eq!(snapshot.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("--repo-root must exist"), "{stderr}");
    assert!(!gh_was_called(&tools));
}
