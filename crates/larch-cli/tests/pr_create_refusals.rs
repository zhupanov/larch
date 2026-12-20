//! Black-box coverage for the two `pr create` refusals that never try a push
//! (#9388). Each keeps `PR_STATUS=push_failed` on stdout and names its reason
//! on stderr. Run outside any repository, both name the missing repository
//! (#9432).

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command as StdCommand, Output},
};

use assert_cmd::Command;
use tempfile::TempDir;

fn git(cwd: &Path, args: &[&str]) {
    let status = StdCommand::new("git")
        .args(args)
        .current_dir(cwd)
        .status()
        .expect("git should run");
    assert!(status.success(), "git {args:?} failed");
}

/// A clean clone on `main` with one commit, and a body file outside it.
fn clone_and_body(root: &Path) -> (PathBuf, PathBuf) {
    let repo = root.join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/owner/repo.git",
        ],
    );
    fs::write(repo.join("file.txt"), "base\n").expect("write file");
    git(&repo, &["add", "file.txt"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let body = root.join("body.md");
    fs::write(&body, "Body\n").expect("write body");
    (repo, body)
}

fn pr_create(repo: &Path, body: &Path, extra: &[&str]) -> Output {
    Command::cargo_bin("larch")
        .expect("larch binary should build")
        .args(["pr", "create", "--repo", "owner/repo", "--title", "T"])
        .arg("--body-file")
        .arg(body)
        .args(extra)
        .current_dir(repo)
        .env_remove("IMPLEMENT_TMPDIR")
        .env_remove("SHIP_PR_STATE_FILE")
        .write_stdin("")
        .output()
        .expect("run larch")
}

#[test]
fn a_branch_other_than_the_checked_out_one_names_both_branches_and_the_clone() {
    let temp = TempDir::new().expect("tempdir");
    let (repo, body) = clone_and_body(temp.path());
    let output = pr_create(&repo, &body, &["--branch", "feature/elsewhere"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stdout}{stderr}");
    assert!(stdout.contains("PR_STATUS=push_failed\n"), "{stdout}");
    assert_eq!(
        stderr,
        "create-pr.sh: --branch feature/elsewhere is not the current directory's branch \
         (main); run pr create inside the clone that has feature/elsewhere checked out\n"
    );
}

#[test]
fn a_dirty_worktree_says_it_has_uncommitted_changes() {
    let temp = TempDir::new().expect("tempdir");
    let (repo, body) = clone_and_body(temp.path());
    fs::write(repo.join("file.txt"), "changed\n").expect("dirty the worktree");
    let output = pr_create(&repo, &body, &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stdout}{stderr}");
    assert!(stdout.contains("PR_STATUS=push_failed\n"), "{stdout}");
    assert_eq!(
        stderr,
        "create-pr.sh: the worktree has uncommitted changes; commit or remove them, \
         then run pr create again\n"
    );
}

#[test]
fn a_detached_head_shows_as_no_branch() {
    let temp = TempDir::new().expect("tempdir");
    let (repo, body) = clone_and_body(temp.path());
    git(&repo, &["checkout", "-q", "--detach"]);
    let output = pr_create(&repo, &body, &["--branch", "feature/elsewhere"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stdout}{stderr}");
    assert!(stdout.contains("PR_STATUS=push_failed\n"), "{stdout}");
    assert_eq!(
        stderr,
        "create-pr.sh: --branch feature/elsewhere is not the current directory's branch \
         (no branch); run pr create inside the clone that has feature/elsewhere checked out\n"
    );
}

/// A directory in no repository, and a body file beside it.
fn no_repository_and_body(root: &Path) -> (PathBuf, PathBuf) {
    let dir = root.join("not-a-repo");
    fs::create_dir_all(&dir).expect("create directory");
    let body = root.join("body.md");
    fs::write(&body, "Body\n").expect("write body");
    (dir, body)
}

fn assert_names_the_missing_repository(stderr: &str) {
    assert!(stderr.starts_with("create-pr.sh: "), "{stderr}");
    assert!(
        stderr.ends_with(
            " is not inside a git repository; run pr create inside the clone that has the \
             branch checked out\n"
        ),
        "{stderr}"
    );
    assert!(!stderr.contains("detached HEAD"), "{stderr}");
}

#[test]
fn outside_a_repository_names_the_missing_repository_not_a_detached_head() {
    let temp = TempDir::new().expect("tempdir");
    let (dir, body) = no_repository_and_body(temp.path());
    let output = pr_create(&dir, &body, &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stdout}{stderr}");
    assert_eq!(stdout, "");
    assert_names_the_missing_repository(&stderr);
}

#[test]
fn outside_a_repository_with_a_branch_names_the_missing_repository() {
    let temp = TempDir::new().expect("tempdir");
    let (dir, body) = no_repository_and_body(temp.path());
    let output = pr_create(&dir, &body, &["--branch", "feature/elsewhere"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stdout}{stderr}");
    assert!(stdout.contains("PR_STATUS=push_failed\n"), "{stdout}");
    assert_names_the_missing_repository(&stderr);
}
