//! Real-process regression harness for `bgjob start`, `wait`, `status`, and `reap`.
//!
//! Replaces the retired `scripts/test-bgjob.sh` shell harness: the commands are
//! Rust-owned after #8063, so their transport coverage runs where the verified
//! binary is already built.

#![cfg(unix)]

use assert_cmd::Command as AssertCommand;
use larch_adapters::SystemProcessIdentityHost;
use larch_core::{
    ENV_TEST_BGJOB_PHASE_BARRIER_DIR, ENV_TEST_BGJOB_STARTUP_ACK_TIMEOUT_S, KvDocument,
    ParseOptions, ProcessBirthIdentity, ProcessIdentityHost, RecordedProcessIdentity,
    RegistryEntry, RenderOptions, collect_process_group_members_checked, identity_to_json,
    read_entry, read_process_identity, result_env_path, write_entry_at,
};
use predicates::prelude::PredicateBooleanExt as _;
use std::{
    fs,
    os::unix::fs::{PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::TempDir;

const POLL: Duration = Duration::from_millis(100);
const DEADLINE: Duration = Duration::from_secs(20);

struct Sandbox {
    root: TempDir,
    children: Vec<Child>,
    /// The phase barriers of the jobs to come, once [`Sandbox::hold_budget`] is
    /// called.
    barriers: Option<PathBuf>,
}

impl Sandbox {
    fn new() -> Self {
        Self {
            root: TempDir::new().expect("sandbox"),
            children: Vec::new(),
            barriers: None,
        }
    }

    fn registry(&self) -> PathBuf {
        let path = self.root.path().join("registry");
        fs::create_dir_all(&path).expect("registry root");
        path
    }

    fn session(&self, step: &str) -> PathBuf {
        let path = self.root.path().join(step);
        fs::create_dir_all(&path).expect("session tmpdir");
        path
    }

    /// Keep each daemon started from here on from judging its budget until
    /// [`Sandbox::release_budget`]. Without this, a short budget can end on a
    /// loaded machine before the job's command has done anything, and the test
    /// has no kill to look at.
    fn hold_budget(&mut self) {
        let barriers = self.session("barriers");
        fs::write(barriers.join("before-worker-reap.armed"), "").expect("arm barrier");
        self.barriers = Some(barriers);
    }

    fn release_budget(&self) {
        let barriers = self.barriers.as_ref().expect("a held budget");
        fs::write(barriers.join("before-worker-reap.release"), "").expect("release barrier");
    }

    fn larch(&self) -> AssertCommand {
        let mut command = AssertCommand::cargo_bin("larch").expect("larch binary");
        command
            .env("LARCH_BGJOB_REGISTRY_ROOT", self.registry())
            .env("LARCH_TEST_BGJOB_OWNER_GRACE_S", "0.2")
            .env("LARCH_TEST_BGJOB_DAEMON_POLL_INTERVAL_S", "0.1")
            .env_remove("IMPLEMENT_TMPDIR")
            .env_remove("LARCH_BGJOB_OWNER_PID")
            .env_remove("LARCH_CLAUDE_PID")
            .env_remove("CLAUDE_PID")
            .env_remove("LARCH_RUN_ID")
            .env_remove(ENV_TEST_BGJOB_PHASE_BARRIER_DIR)
            .env_remove(ENV_TEST_BGJOB_STARTUP_ACK_TIMEOUT_S);
        if let Some(barriers) = &self.barriers {
            command.env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, barriers);
        }
        command
    }

    /// Start a tracked owner or stale-process fixture.
    fn sleeper(&mut self) -> i32 {
        let child = Command::new("/bin/sleep")
            .arg("60")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("sleeper");
        let pid = i32::try_from(child.id()).expect("pid fits i32");
        self.children.push(child);
        pid
    }
}

fn raw_larch(sandbox: &Sandbox) -> Command {
    let mut command = Command::new(assert_cmd::cargo::cargo_bin("larch"));
    command
        .env("LARCH_BGJOB_REGISTRY_ROOT", sandbox.registry())
        .env("LARCH_TEST_BGJOB_OWNER_GRACE_S", "0.2")
        .env("LARCH_TEST_BGJOB_DAEMON_POLL_INTERVAL_S", "0.1")
        .env_remove("IMPLEMENT_TMPDIR")
        .env_remove("LARCH_BGJOB_OWNER_PID")
        .env_remove("LARCH_CLAUDE_PID")
        .env_remove("CLAUDE_PID")
        .env_remove("LARCH_RUN_ID")
        .env_remove(ENV_TEST_BGJOB_PHASE_BARRIER_DIR)
        .env_remove(ENV_TEST_BGJOB_STARTUP_ACK_TIMEOUT_S)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
        // A test that failed while it held a budget has left its job running.
        if let Some(barriers) = &self.barriers {
            let _ = fs::write(barriers.join("before-worker-reap.release"), "");
            let deadline = Instant::now() + DEADLINE;
            while has_job_row(&self.root.path().join("registry")) && Instant::now() < deadline {
                sleep(POLL);
            }
        }
    }
}

/// Whether a job is still in `registry`.
fn has_job_row(registry: &Path) -> bool {
    fs::read_dir(registry).is_ok_and(|entries| {
        entries
            .filter_map(Result::ok)
            .any(|entry| entry.path().extension().is_some_and(|end| end == "env"))
    })
}

fn started_pgid(stdout: &str, step: &str) -> i32 {
    let expected = format!("BGJOB_STATUS=STARTED STEP={step} PGID=");
    let line = stdout.strip_suffix('\n').unwrap_or(stdout);
    assert!(
        !line.contains('\n'),
        "start printed more than one line: {stdout:?}"
    );
    let pgid = line
        .strip_prefix(&expected)
        .unwrap_or_else(|| panic!("unexpected start stdout: {stdout:?}"));
    pgid.parse().expect("numeric pgid")
}

fn start(
    sandbox: &Sandbox,
    step: &str,
    tmpdir: &Path,
    budget_s: &str,
    owner_pid: i32,
    command: &[&str],
) -> String {
    let output = sandbox
        .larch()
        .args(["bgjob", "start", "--step", step])
        .arg("--tmpdir")
        .arg(tmpdir)
        .args([
            "--budget-s",
            budget_s,
            "--owner-pid",
            &owner_pid.to_string(),
            "--",
        ])
        .args(command)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(output).expect("utf8 start stdout")
}

fn wait_once(sandbox: &Sandbox, step: &str, tmpdir: &Path, max_wait_s: &str) -> String {
    let output = sandbox
        .larch()
        .args(["bgjob", "wait", "--step", step])
        .arg("--tmpdir")
        .arg(tmpdir)
        .args(["--max-wait-s", max_wait_s, "--poll-interval-s", "0.1"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(output).expect("utf8 wait stdout")
}

fn wait_with_run_id(sandbox: &Sandbox, step: &str, tmpdir: &Path, run_id: &str) -> String {
    let output = sandbox
        .larch()
        .args(["bgjob", "wait", "--step", step])
        .arg("--tmpdir")
        .arg(tmpdir)
        .args([
            "--run-id",
            run_id,
            "--max-wait-s",
            "1",
            "--poll-interval-s",
            "0.1",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(output).expect("utf8 retryable wait stdout")
}

/// Poll `bgjob wait` until it stops reporting `WAIT`.
fn wait_until_settled(sandbox: &Sandbox, step: &str, tmpdir: &Path) -> String {
    let deadline = Instant::now() + DEADLINE;
    let mut last = String::new();
    while Instant::now() < deadline {
        last = wait_once(sandbox, step, tmpdir, "1");
        if !last.contains("BGJOB_STATUS=WAIT") {
            return last;
        }
    }
    panic!("bgjob wait never settled for {step}: {last:?}");
}

/// Observe terminal publication without creating the foreground wait lease.
fn wait_until_settled_without_lease(sandbox: &Sandbox, step: &str, tmpdir: &Path) -> String {
    let result = result_env_path(tmpdir, step).expect("result path");
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline {
        if result.is_file() {
            return wait_once(sandbox, step, tmpdir, "1");
        }
        sleep(POLL);
    }
    panic!("bgjob result never appeared for {step}");
}

fn registry_row(sandbox: &Sandbox, step: &str) -> PathBuf {
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline {
        let found = fs::read_dir(sandbox.registry())
            .expect("registry root")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(&format!("-{step}.env")))
            });
        if let Some(path) = found {
            return path;
        }
        sleep(POLL);
    }
    panic!("no registry row for {step}");
}

fn recovery_lease_path(row: &Path) -> PathBuf {
    let parent = row.parent().expect("registry parent");
    let name = row.file_name().expect("registry name").to_string_lossy();
    parent.join(format!(".{name}.recovery"))
}

fn age_recovery_lease(path: &Path) {
    let file = fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("recovery lease");
    let old = SystemTime::now() - Duration::from_secs(10);
    file.set_times(fs::FileTimes::new().set_modified(old))
        .expect("age recovery lease");
}

fn reap_process(sandbox: &Sandbox) -> Command {
    let mut command = Command::new(assert_cmd::cargo::cargo_bin("larch"));
    command
        .args(["bgjob", "reap"])
        .env("LARCH_BGJOB_REGISTRY_ROOT", sandbox.registry())
        .env("LARCH_TEST_BGJOB_OWNER_GRACE_S", "0.2")
        .env("LARCH_TEST_BGJOB_DAEMON_POLL_INTERVAL_S", "0.1")
        .env_remove("IMPLEMENT_TMPDIR")
        .env_remove("LARCH_BGJOB_OWNER_PID")
        .env_remove("LARCH_CLAUDE_PID")
        .env_remove("CLAUDE_PID")
        .env_remove("LARCH_RUN_ID")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn pid_is_live(pid: i32) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

fn group_is_live(pgid: i32) -> bool {
    let host = SystemProcessIdentityHost::new();
    if host.get_pgid(pgid) == Some(pgid) && !host.process_is_zombie(pgid) {
        return true;
    }
    // An unavailable group probe is not evidence that the group is gone.
    collect_process_group_members_checked(&host, pgid).map_or_else(
        || nix::sys::signal::kill(nix::unistd::Pid::from_raw(-pgid), None).is_ok(),
        |members| !members.is_empty(),
    )
}

fn assert_group_gone(pgid: i32, context: &str) {
    let deadline = Instant::now() + DEADLINE;
    while group_is_live(pgid) && Instant::now() < deadline {
        sleep(POLL);
    }
    assert!(
        !group_is_live(pgid),
        "{context} left process group {pgid} alive"
    );
}

fn wait_for_file(path: &Path, context: &str) {
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline {
        if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
            return;
        }
        sleep(POLL);
    }
    panic!("timed out waiting for {context}: {}", path.display());
}

#[test]
fn write_merge_result_env_writes_rows_and_copies_validated_source() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("writer");
    let direct = tmpdir.join("nested/direct.env");
    sandbox
        .larch()
        .args(["bgjob", "write-merge-result-env"])
        .arg("--path")
        .arg(&direct)
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args(["--row", "STATUS=done", "--row", "ROUND=3"])
        .assert()
        .success()
        .stdout("")
        .stderr("");
    assert_eq!(
        fs::read_to_string(&direct).expect("direct merge env"),
        "STATUS=done\nROUND=3\n"
    );
    assert_eq!(
        fs::metadata(&direct)
            .expect("direct merge metadata")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    let source = tmpdir.join("source.env");
    fs::write(
        &source,
        "NEXT_ACTION=step3b\nSTATUS=old\nignored\nSTATUS=complete\nLOOP_STATUS=complete\n",
    )
    .expect("source env");
    let copied = tmpdir.join("copied.env");
    sandbox
        .larch()
        .args(["bgjob", "write-merge-result-env"])
        .arg("--path")
        .arg(&copied)
        .arg("--tmpdir")
        .arg(&tmpdir)
        .arg("--source")
        .arg(&source)
        .args([
            "--require-key",
            "NEXT_ACTION",
            "--require-any-key",
            "STEP3_REVIEW_LOOP_STATUS",
            "--require-any-key",
            "LOOP_STATUS",
        ])
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(copied).expect("copied merge env"),
        "NEXT_ACTION=step3b\nSTATUS=complete\nLOOP_STATUS=complete\n"
    );
}

#[test]
fn write_merge_result_env_rejects_malformed_inputs_before_mutation() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("writer-rejections");
    let destination = tmpdir.join("merge.env");
    let source = tmpdir.join("source.env");

    let invalid_parent = tmpdir.join("invalid-parent");
    sandbox
        .larch()
        .args(["bgjob", "write-merge-result-env"])
        .arg("--path")
        .arg(invalid_parent.join("merge.env"))
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args(["--row", "STATUS=bad\nvalue"])
        .assert()
        .code(2)
        .stderr(predicates::str::contains("invalid-row"));
    assert!(!invalid_parent.exists());

    fs::write(&source, "NEXT_ACTION=step3b\r\nLOOP_STATUS=complete\r\n")
        .expect("CR source");
    sandbox
        .larch()
        .args(["bgjob", "write-merge-result-env"])
        .arg("--path")
        .arg(&destination)
        .arg("--tmpdir")
        .arg(&tmpdir)
        .arg("--source")
        .arg(&source)
        .assert()
        .code(1)
        .stderr(predicates::str::contains("carriage return"));

    fs::write(&source, "NEXT_ACTION=step3b\n").expect("incomplete source");
    sandbox
        .larch()
        .args(["bgjob", "write-merge-result-env"])
        .arg("--path")
        .arg(&destination)
        .arg("--tmpdir")
        .arg(&tmpdir)
        .arg("--source")
        .arg(&source)
        .args(["--require-any-key", "LOOP_STATUS"])
        .assert()
        .code(1)
        .stderr(predicates::str::contains("missing one of LOOP_STATUS"));

    fs::remove_file(&source).expect("remove source");
    let canonical_source = source
        .parent()
        .expect("source parent")
        .canonicalize()
        .expect("canonical source parent")
        .join(source.file_name().expect("source name"));
    sandbox
        .larch()
        .args(["bgjob", "write-merge-result-env"])
        .arg("--path")
        .arg(&destination)
        .arg("--tmpdir")
        .arg(&tmpdir)
        .arg("--source")
        .arg(&source)
        .assert()
        .code(1)
        .stderr(predicates::str::contains(format!(
            "merge result source is missing: {}",
            canonical_source.display()
        )))
        .stderr(predicates::str::contains("source is unsafe").not());
}

#[test]
fn write_merge_result_env_rejects_unsafe_paths() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("writer-unsafe-paths");
    let destination = tmpdir.join("merge.env");
    let source = tmpdir.join("source.env");
    fs::write(&source, "NEXT_ACTION=step3b\nLOOP_STATUS=complete\n")
        .expect("safe source");
    let source_link = tmpdir.join("source-link.env");
    symlink(&source, &source_link).expect("source symlink");
    sandbox
        .larch()
        .args(["bgjob", "write-merge-result-env"])
        .arg("--path")
        .arg(&destination)
        .arg("--tmpdir")
        .arg(&tmpdir)
        .arg("--source")
        .arg(&source_link)
        .assert()
        .code(1);

    let outside = sandbox.root.path().join("outside.env");
    sandbox
        .larch()
        .args(["bgjob", "write-merge-result-env"])
        .arg("--path")
        .arg(&outside)
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args(["--row", "STATUS=bad"])
        .assert()
        .code(1);
    assert!(!outside.exists());

    let target = tmpdir.join("target.env");
    fs::write(&target, "ORIGINAL=true\n").expect("symlink target");
    symlink(&target, &destination).expect("destination symlink");
    sandbox
        .larch()
        .args(["bgjob", "write-merge-result-env"])
        .arg("--path")
        .arg(&destination)
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args(["--row", "STATUS=bad"])
        .assert()
        .code(1);
    assert_eq!(
        fs::read_to_string(target).expect("untouched symlink target"),
        "ORIGINAL=true\n"
    );

    let real_parent = tmpdir.join("real-parent");
    fs::create_dir(&real_parent).expect("real parent");
    let linked_parent = tmpdir.join("linked-parent");
    symlink(&real_parent, &linked_parent).expect("parent symlink");
    sandbox
        .larch()
        .args(["bgjob", "write-merge-result-env"])
        .arg("--path")
        .arg(linked_parent.join("merge.env"))
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args(["--row", "STATUS=bad"])
        .assert()
        .code(1);
    assert!(!real_parent.join("merge.env").exists());
}

fn phase_process_pid(path: &Path) -> i32 {
    fs::read_to_string(path)
        .expect("phase barrier payload")
        .strip_prefix("PID=")
        .and_then(|text| text.strip_suffix('\n'))
        .and_then(|text| text.parse().ok())
        .expect("phase barrier pid")
}

fn direct_child_pid(parent: i32, context: &str) -> i32 {
    let deadline = Instant::now() + DEADLINE;
    let host = SystemProcessIdentityHost::new();
    while Instant::now() < deadline {
        if let Some(pid) = host.pgrep_children(parent).into_iter().next() {
            return pid;
        }
        sleep(POLL);
    }
    panic!("timed out waiting for {context} child of {parent}");
}

fn epoch_now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("epoch")
            .as_secs(),
    )
    .expect("epoch fits i64")
}

#[test]
fn start_prints_one_line_and_wait_reports_the_child_result() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("start-check");
    let stdout = start(
        &sandbox,
        "start-check",
        &tmpdir,
        "20",
        std::process::id().try_into().expect("pid"),
        &["/bin/sh", "-c", "echo hello from child"],
    );
    assert!(started_pgid(&stdout, "start-check") > 0);

    let settled = wait_until_settled(&sandbox, "start-check", &tmpdir);
    assert!(settled.contains("BGJOB_STATUS=DONE"), "{settled:?}");
    assert!(settled.contains("BGJOB_RC=0"), "{settled:?}");
    assert!(settled.contains("STEP=start-check"), "{settled:?}");
    let log = fs::read_to_string(tmpdir.join("bgjob/start-check.stdout.log")).expect("stdout log");
    assert!(log.contains("hello from child"), "{log:?}");
    let result = fs::read_to_string(tmpdir.join("bgjob/start-check.result.env"))
        .expect("completed result envelope");
    let document =
        KvDocument::parse(&result, ParseOptions::environment()).expect("result KEY=value envelope");
    assert_eq!(
        document
            .render(RenderOptions::wire())
            .expect("canonical result envelope"),
        result,
        "result envelope has non-canonical bytes: {result:?}"
    );
    let keys = document
        .rows()
        .iter()
        .map(larch_core::KvRow::key)
        .collect::<Vec<_>>();
    assert_eq!(
        keys,
        ["BGJOB_RC", "BGJOB_ELAPSED_S", "STEP"],
        "result envelope key set drifted: {result:?}"
    );
    let completion = fs::read_to_string(tmpdir.join("bgjob/start-check.completion.env"))
        .expect("no-sentinel completion descriptor");
    assert!(completion.contains("STATE=COMMITTED\n"), "{completion:?}");
    assert!(completion.contains("SENTINEL_COUNT=0\n"), "{completion:?}");

    // A completed job leaves no registry row, so `reap` has nothing to remove.
    sandbox
        .larch()
        .args(["bgjob", "reap"])
        .assert()
        .success()
        .stdout("BGJOB_REAPED=0\n");
}

#[test]
fn start_and_adapt_reject_an_unresolved_bare_worker_program() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("missing-bare-program");
    let missing = "larch-worker-program-that-does-not-exist";
    for (verb, step) in [("start", "missing-start"), ("adapt", "missing-adapt")] {
        sandbox
            .larch()
            .args(["bgjob", verb, "--step", step])
            .arg("--tmpdir")
            .arg(&tmpdir)
            .args(["--budget-s", "20", "--", missing])
            .env("PATH", "/bin:/usr/bin")
            .assert()
            .code(2)
            .stdout(format!(
                "BGJOB_ERROR=worker-program-not-found PROGRAM={missing}\n"
            ));
    }
    assert!(!tmpdir.join("bgjob").exists());
}

#[test]
fn worker_spawn_failure_is_preserved_in_the_step_stderr_log() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("spawn-failure-log");
    let missing = tmpdir.join("missing-worker-program");
    let missing_text = missing.to_str().expect("utf8 missing program");
    let stdout = start(
        &sandbox,
        "spawn-failure-log",
        &tmpdir,
        "20",
        std::process::id().try_into().expect("pid"),
        &[missing_text],
    );
    assert!(started_pgid(&stdout, "spawn-failure-log") > 0);

    let settled = wait_until_settled(&sandbox, "spawn-failure-log", &tmpdir);
    assert!(settled.contains("BGJOB_RC=2\n"), "{settled:?}");
    let stderr = fs::read_to_string(tmpdir.join("bgjob/spawn-failure-log.stderr.log"))
        .expect("spawn diagnostic log");
    assert!(
        stderr.contains("bgjob worker: failed to spawn"),
        "{stderr:?}"
    );
    assert!(stderr.contains(missing_text), "{stderr:?}");
}

#[test]
fn adapt_retries_a_failed_completed_result_on_the_next_fresh_call() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("adapt-failed-result-retry");
    let marker = tmpdir.join("attempts.log");
    let plugin_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root");
    let owner_pid = std::process::id().to_string();
    let launch = || {
        let output = raw_larch(&sandbox)
            .args([
                "bgjob",
                "adapt",
                "--step",
                "adapt-failed-result-retry",
            ])
            .arg("--tmpdir")
            .arg(&tmpdir)
            .args([
                "--budget-s",
                "20",
                "--owner-pid",
                &owner_pid,
                "--input-fingerprint",
                "same-input",
                "--",
            ])
            .args([
                "/bin/sh",
                "-c",
                "printf 'run\\n' >> \"$1\"; exit 2",
                "adapt-retry-worker",
            ])
            .arg(&marker)
            .env("CLAUDE_PLUGIN_ROOT", &plugin_root)
            .output()
            .expect("adapter launch");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).expect("utf8 adapter stdout")
    };

    let first = launch();
    assert!(started_pgid(&first, "adapt-failed-result-retry") > 0);
    let first_result = wait_until_settled(&sandbox, "adapt-failed-result-retry", &tmpdir);
    assert!(first_result.contains("BGJOB_RC=2\n"), "{first_result:?}");

    let second = launch();
    assert!(started_pgid(&second, "adapt-failed-result-retry") > 0);
    let second_result = wait_until_settled(&sandbox, "adapt-failed-result-retry", &tmpdir);
    assert!(second_result.contains("BGJOB_RC=2\n"), "{second_result:?}");
    assert_eq!(
        fs::read_to_string(marker).expect("attempt marker"),
        "run\nrun\n"
    );
}

#[test]
fn direct_start_rejects_unsafe_merge_result_envs_before_launch() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("direct-merge");
    let owner_pid = std::process::id().to_string();
    let outside = tempfile::tempdir().expect("outside directory");
    let leaf_target = outside.path().join("leaf-target.env");
    fs::write(&leaf_target, "CUSTOM=outside\n").expect("leaf target");
    let leaf_link = tmpdir.join("leaf-link.env");
    symlink(&leaf_target, &leaf_link).expect("leaf symlink");
    let ancestor_target = outside.path().join("ancestor");
    fs::create_dir(&ancestor_target).expect("ancestor target");
    let ancestor_link = tmpdir.join("ancestor-link");
    symlink(&ancestor_target, &ancestor_link).expect("ancestor symlink");
    let directory_merge = tmpdir.join("directory-merge");
    fs::create_dir(&directory_merge).expect("directory merge path");

    for (case, merge) in [
        ("relative", PathBuf::from("relative.env")),
        ("outside", outside.path().join("outside.env")),
        ("leaf-link", leaf_link),
        ("ancestor-link", ancestor_link.join("merge.env")),
        ("directory", directory_merge),
    ] {
        let step = format!("direct-{case}");
        let marker = sandbox.root.path().join(format!("{case}.ran"));
        let output = raw_larch(&sandbox)
            .args(["bgjob", "start", "--step", &step])
            .arg("--tmpdir")
            .arg(&tmpdir)
            .args([
                "--budget-s",
                "20",
                "--owner-pid",
                &owner_pid,
                "--merge-result-env",
            ])
            .arg(&merge)
            .args(["--", "/bin/sh", "-c", "touch \"$1\"", "sh"])
            .arg(&marker)
            .output()
            .expect("direct invalid start");
        assert_eq!(output.status.code(), Some(2), "{case}: {output:?}");
        assert!(
            !marker.exists(),
            "{case} merge path launched its child before validation"
        );
    }
}

#[test]
fn direct_start_preserves_valid_merge_result_rows() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("direct-merge");
    let owner_pid = std::process::id().to_string();
    let valid_merge = tmpdir.join("valid-merge.env");
    let started = raw_larch(&sandbox)
        .args(["bgjob", "start", "--step", "direct-valid"])
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args([
            "--budget-s",
            "20",
            "--owner-pid",
            &owner_pid,
            "--merge-result-env",
        ])
        .arg(&valid_merge)
        .args([
            "--",
            "/bin/sh",
            "-c",
            "printf 'CUSTOM=kept\\n' > \"$1\"",
            "sh",
        ])
        .arg(&valid_merge)
        .output()
        .expect("direct valid start");
    assert!(started.status.success(), "{started:?}");
    assert!(
        started_pgid(
            &String::from_utf8(started.stdout).expect("valid start stdout"),
            "direct-valid"
        ) > 0
    );
    let settled = wait_until_settled(&sandbox, "direct-valid", &tmpdir);
    assert!(settled.contains("BGJOB_STATUS=DONE"), "{settled:?}");
    let result = fs::read_to_string(tmpdir.join("bgjob/direct-valid.result.env"))
        .expect("valid merged result");
    let document =
        KvDocument::parse(&result, ParseOptions::environment()).expect("merged envelope");
    assert_eq!(
        document
            .rows()
            .iter()
            .map(larch_core::KvRow::key)
            .collect::<Vec<_>>(),
        ["BGJOB_RC", "BGJOB_ELAPSED_S", "STEP", "CUSTOM"],
        "merge row order changed: {result:?}"
    );
    assert!(
        result.ends_with("STEP=direct-valid\nCUSTOM=kept\n"),
        "{result:?}"
    );
}

#[test]
fn direct_start_revalidates_raced_merge_result_env() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("direct-merge");
    let owner_pid = std::process::id().to_string();
    let outside = tempfile::tempdir().expect("outside directory");
    let raced_merge = tmpdir.join("raced-merge.env");
    let ready = tmpdir.join("merge-ready");
    let release = tmpdir.join("merge-release");
    let started = raw_larch(&sandbox)
        .args(["bgjob", "start", "--step", "direct-raced"])
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args([
            "--budget-s",
            "20",
            "--owner-pid",
            &owner_pid,
            "--merge-result-env",
        ])
        .arg(&raced_merge)
        .args([
            "--",
            "/bin/sh",
            "-c",
            "printf 'CUSTOM=raced\\n' > \"$1\"; : > \"$2\"; while [ ! -f \"$3\" ]; do sleep 0.05; done",
            "sh",
        ])
        .args([&raced_merge, &ready, &release])
        .output()
        .expect("direct raced start");
    assert!(started.status.success(), "{started:?}");
    wait_for_file(&ready, "merge writer readiness");
    fs::remove_file(&raced_merge).expect("replace merge leaf");
    let raced_target = outside.path().join("raced-target.env");
    fs::write(&raced_target, "CUSTOM=outside\n").expect("raced target");
    symlink(&raced_target, &raced_merge).expect("replace merge with symlink");
    fs::write(&release, "").expect("release merge child");

    let settled = wait_until_settled(&sandbox, "direct-raced", &tmpdir);
    assert!(
        settled.contains("BGJOB_STATUS=DEAD"),
        "unsafe merge replacement became terminal: {settled:?}"
    );
    assert!(
        !tmpdir.join("bgjob/direct-raced.result.env").exists(),
        "unsafe merge replacement published a result"
    );
}

#[test]
fn completion_publication_crashes_recover_to_whole_output_sets() {
    for (index, phase) in [
        "before-completion-intent",
        "after-completion-stage",
        "after-completion-intent",
        "before-result-publication",
        "after-result-publication",
        "before-sentinel-0-publication",
        "after-sentinel-0-publication",
        "before-sentinel-1-publication",
        "after-sentinel-1-publication",
        "before-completion-commit",
        "after-completion-commit",
    ]
    .iter()
    .enumerate()
    {
        let sandbox = Sandbox::new();
        let step = format!("completion-phase-{index}");
        let tmpdir = sandbox.session(&step);
        let phases = sandbox.root.path().join("completion-phases");
        fs::create_dir_all(&phases).expect("phase directory");
        fs::write(phases.join(format!("{phase}.armed")), "").expect("arm completion phase");
        let first = tmpdir.join("first.sentinel");
        let second = tmpdir.join("second.sentinel");
        let owner_pid = std::process::id().to_string();
        let started = raw_larch(&sandbox)
            .args(["bgjob", "start", "--step", &step])
            .arg("--tmpdir")
            .arg(&tmpdir)
            .args(["--budget-s", "20", "--owner-pid", &owner_pid, "--sentinel"])
            .arg(&first)
            .arg("--sentinel")
            .arg(&second)
            .args(["--", "/bin/sh", "-c", "exit 0"])
            .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &phases)
            .output()
            .expect("start completion phase job");
        assert!(started.status.success(), "{phase}: {started:?}");
        let row = registry_row(&sandbox, &step);
        let reached = phases.join(format!("{phase}.reached"));
        wait_for_file(&reached, phase);
        let daemon = phase_process_pid(&reached);
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(daemon),
            nix::sys::signal::Signal::SIGKILL,
        )
        .expect("kill completion daemon");

        let settled = wait_until_settled(&sandbox, &step, &tmpdir);
        let result = tmpdir.join("bgjob").join(format!("{step}.result.env"));
        assert!(
            settled.contains("BGJOB_STATUS=DONE"),
            "{phase}: {settled:?}"
        );
        assert!(settled.contains("BGJOB_RC=0"), "{phase}: {settled:?}");
        let text = fs::read_to_string(&result).expect("recovered result envelope");
        let document =
            KvDocument::parse(&text, ParseOptions::environment()).expect("recovered envelope");
        assert_eq!(
            document
                .rows()
                .iter()
                .map(larch_core::KvRow::key)
                .collect::<Vec<_>>(),
            ["BGJOB_RC", "BGJOB_ELAPSED_S", "STEP"],
            "{phase}: result row order changed: {text:?}"
        );
        assert!(first.is_file(), "{phase} omitted the first sentinel");
        assert!(second.is_file(), "{phase} omitted the second sentinel");
        sandbox.larch().args(["bgjob", "reap"]).assert().success();
        assert!(!row.exists(), "{phase} retained its registry row");
    }
}

#[test]
fn sentinel_publication_failure_retains_a_recoverable_transaction() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("sentinel-retry");
    let first = tmpdir.join("first.sentinel");
    let blocked = tmpdir.join("blocked.sentinel");
    fs::create_dir(&blocked).expect("blocked sentinel directory");
    let owner_pid = std::process::id().to_string();
    let started = raw_larch(&sandbox)
        .args(["bgjob", "start", "--step", "sentinel-retry"])
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args(["--budget-s", "20", "--owner-pid", &owner_pid, "--sentinel"])
        .arg(&first)
        .arg("--sentinel")
        .arg(&blocked)
        .args(["--", "/bin/sh", "-c", "exit 0"])
        .output()
        .expect("start blocked sentinel job");
    assert!(started.status.success(), "{started:?}");
    let row = registry_row(&sandbox, "sentinel-retry");
    let deadline = Instant::now() + DEADLINE;
    let retryable = loop {
        let output = wait_once(&sandbox, "sentinel-retry", &tmpdir, "1");
        if output.contains("BGJOB_RECOVERY=retryable") {
            break output;
        }
        assert!(
            output.contains("BGJOB_STATUS=WAIT"),
            "sentinel publication became unexpectedly terminal: {output:?}"
        );
        assert!(
            Instant::now() < deadline,
            "sentinel failure did not become retryable"
        );
    };
    assert!(
        !retryable.contains("BGJOB_STATUS=DONE"),
        "partial output became terminal: {retryable:?}"
    );
    assert!(
        tmpdir.join("bgjob/sentinel-retry.result.env").is_file(),
        "the transaction did not preserve its staged result publication"
    );
    assert!(first.is_file(), "the first sentinel was not published");
    assert!(
        blocked.is_dir(),
        "the failing sentinel path was unexpectedly replaced"
    );
    assert!(
        row.exists(),
        "failed publication discarded durable recovery state"
    );

    fs::remove_dir(&blocked).expect("unblock sentinel path");
    let settled = wait_until_settled(&sandbox, "sentinel-retry", &tmpdir);
    assert!(
        settled.contains("BGJOB_STATUS=DONE") && settled.contains("BGJOB_RC=0"),
        "recovery did not converge after the I/O failure cleared: {settled:?}"
    );
    assert!(first.is_file(), "recovery lost the first sentinel");
    assert!(
        blocked.is_file(),
        "recovery did not publish the blocked sentinel"
    );
    assert!(
        !row.exists(),
        "recovery retained its completed registry row"
    );
}

#[test]
fn result_publication_failure_retains_a_recoverable_transaction() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("result-retry");
    let phases = sandbox.root.path().join("result-retry-phases");
    fs::create_dir_all(&phases).expect("phase directory");
    fs::write(phases.join("before-result-publication.armed"), "").expect("arm result barrier");
    let sentinel = tmpdir.join("done.sentinel");
    let owner_pid = std::process::id().to_string();
    let started = raw_larch(&sandbox)
        .args(["bgjob", "start", "--step", "result-retry"])
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args(["--budget-s", "20", "--owner-pid", &owner_pid, "--sentinel"])
        .arg(&sentinel)
        .args(["--", "/bin/sh", "-c", "exit 0"])
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &phases)
        .output()
        .expect("start blocked result job");
    assert!(started.status.success(), "{started:?}");
    let row = registry_row(&sandbox, "result-retry");
    wait_for_file(
        &phases.join("before-result-publication.reached"),
        "result publication barrier",
    );
    let result = tmpdir.join("bgjob/result-retry.result.env");
    fs::create_dir(&result).expect("block result path with directory");
    fs::write(phases.join("before-result-publication.release"), "")
        .expect("release result barrier");

    let deadline = Instant::now() + DEADLINE;
    let retryable = loop {
        let output = wait_once(&sandbox, "result-retry", &tmpdir, "1");
        if output.contains("BGJOB_RECOVERY=retryable") {
            break output;
        }
        assert!(
            output.contains("BGJOB_STATUS=WAIT"),
            "result publication became unexpectedly terminal: {output:?}"
        );
        assert!(
            Instant::now() < deadline,
            "result failure did not become retryable"
        );
    };
    assert!(
        !retryable.contains("BGJOB_STATUS=DONE"),
        "failed result publication became terminal: {retryable:?}"
    );
    assert!(
        result.is_dir(),
        "the blocked result path was unexpectedly replaced"
    );
    assert!(
        !sentinel.exists(),
        "a sentinel escaped before the result publication succeeded"
    );
    assert!(
        row.exists(),
        "failed result publication discarded recovery state"
    );

    fs::remove_dir(&result).expect("unblock result path");
    let settled = wait_until_settled(&sandbox, "result-retry", &tmpdir);
    assert!(
        settled.contains("BGJOB_STATUS=DONE") && settled.contains("BGJOB_RC=0"),
        "result recovery did not converge: {settled:?}"
    );
    assert!(
        result.is_file(),
        "recovery did not publish the result envelope"
    );
    assert!(sentinel.is_file(), "recovery did not publish its sentinel");
    assert!(
        !row.exists(),
        "recovery retained its completed registry row"
    );
}

#[test]
fn budget_expiry_reports_timeout_and_kills_the_child_group() {
    let mut sandbox = Sandbox::new();
    sandbox.hold_budget();
    let tmpdir = sandbox.session("budget-expiry");
    let file = tmpdir.join("written");
    let stdout = start(
        &sandbox,
        "budget-expiry",
        &tmpdir,
        "1",
        std::process::id().try_into().expect("pid"),
        &[
            "/bin/sh",
            "-c",
            "echo $$ > \"$0\"; while true; do sleep 1; done",
            file.to_str().expect("path"),
        ],
    );
    let pgid = started_pgid(&stdout, "budget-expiry");
    let row = registry_row(&sandbox, "budget-expiry");
    let child_pid = read_entry(&row).expect("registry entry").child.pid;
    let command_pid = written_pid(&file);
    assert!(pid_is_live(command_pid) && pid_is_live(child_pid));
    sandbox.release_budget();

    let settled = wait_until_settled(&sandbox, "budget-expiry", &tmpdir);
    assert!(settled.contains("BGJOB_STATUS=DONE"), "{settled:?}");
    assert!(settled.contains("BGJOB_RC=timeout"), "{settled:?}");
    assert_eq!(pgid, child_pid, "the job child leads its own process group");

    let deadline = Instant::now() + DEADLINE;
    while pid_is_live(child_pid) && Instant::now() < deadline {
        sleep(POLL);
    }
    assert!(
        !pid_is_live(child_pid),
        "timeout left child {child_pid} alive"
    );
    assert_group_gone(pgid, "timeout");
    assert!(!pid_is_live(command_pid), "timeout left the command alive");
}

#[test]
fn budget_expiry_kills_a_child_that_execs_a_different_program() {
    let mut sandbox = Sandbox::new();
    sandbox.hold_budget();
    let tmpdir = sandbox.session("budget-exec");
    let file = tmpdir.join("written");
    let stdout = start(
        &sandbox,
        "budget-exec",
        &tmpdir,
        "3",
        std::process::id().try_into().expect("pid"),
        &[
            "/bin/sh",
            "-c",
            "sleep 1; echo $$ > \"$0\"; exec sleep 60",
            file.to_str().expect("path"),
        ],
    );
    let pgid = started_pgid(&stdout, "budget-exec");
    let row = registry_row(&sandbox, "budget-exec");
    let child = read_entry(&row).expect("registry entry").child;
    assert!(
        child.birth_identity.is_some(),
        "missing durable birth identity"
    );
    assert!(
        child.command_signature.contains("bgjob start"),
        "the registry did not capture the persistent worker: {child:?}"
    );
    assert!(
        !read_entry(&row).expect("registry entry").child_allows_exec,
        "the persistent worker must remain an exact identity"
    );
    let child_pid = child.pid;
    let command_pid = written_pid(&file);
    wait_for_program(command_pid, "sleep");
    sandbox.release_budget();

    let settled = wait_until_settled(&sandbox, "budget-exec", &tmpdir);
    assert!(settled.contains("BGJOB_STATUS=DONE"), "{settled:?}");
    assert!(settled.contains("BGJOB_RC=timeout"), "{settled:?}");
    assert!(
        !pid_is_live(child_pid),
        "timeout left exec child {child_pid} alive"
    );
    assert_group_gone(pgid, "timeout after exec");
    assert!(!pid_is_live(command_pid), "timeout left the command alive");
    assert!(!row.exists(), "timeout retained the registry row");
}

#[test]
fn a_target_leader_can_exit_while_a_term_resistant_descendant_remains_owned() {
    let mut sandbox = Sandbox::new();
    sandbox.hold_budget();
    let tmpdir = sandbox.session("leaderless-target");
    let file = tmpdir.join("written");
    let stdout = start(
        &sandbox,
        "leaderless-target",
        &tmpdir,
        "1",
        std::process::id().try_into().expect("pid"),
        &[
            "/bin/sh",
            "-c",
            "sh -c 'trap \"\" TERM; echo $$ > \"$0\"; while true; do sleep 1; done' \"$0\" & exit 0",
            file.to_str().expect("path"),
        ],
    );
    let pgid = started_pgid(&stdout, "leaderless-target");
    let row = registry_row(&sandbox, "leaderless-target");
    let entry = read_entry(&row).expect("registry entry");
    assert!(
        entry.child.command_signature.contains("bgjob start"),
        "the durable group leader must be the persistent worker: {entry:?}"
    );
    assert_eq!(entry.teardown_grace_ms, None, "only epic jobs record one");
    let descendant = written_pid(&file);
    assert_eq!(
        SystemProcessIdentityHost::new().get_pgid(descendant),
        Some(pgid)
    );
    sandbox.release_budget();

    let settled = wait_until_settled(&sandbox, "leaderless-target", &tmpdir);
    assert!(settled.contains("BGJOB_STATUS=DONE"), "{settled:?}");
    assert!(settled.contains("BGJOB_RC=timeout"), "{settled:?}");
    assert_group_gone(pgid, "leaderless target descendant");
    assert!(!pid_is_live(descendant), "timeout left the descendant alive");
    assert!(!row.exists(), "leaderless target retained the registry row");
}

/// A script's child in a process group of its own that ignores TERM, as a
/// reviewer's CLI may: it writes its PID to `$2` once it does. It lives as long
/// as that file, so it ends with the sandbox, or after ten minutes should the
/// test itself be killed.
const NESTED: &str = r#"perl -e 'setpgrp(0, 0); $SIG{TERM} = "IGNORE"; open(F, ">", $ARGV[0]); print F "$$\n"; close(F); for (1 .. 600) { last unless -e $ARGV[0]; sleep 1 }' "$2" & "#;

/// Start `script` as an epic landing with a stop grace of `grace_s`, and
/// `$2` a file it may write: its registry row and that file. A stand-in for
/// larch's entry point runs it, since only that makes a job an epic's.
fn start_landing(
    sandbox: &Sandbox,
    step: &str,
    grace_s: &str,
    budget_s: &str,
    owner_pid: i32,
    script: &str,
) -> (PathBuf, PathBuf) {
    let tmpdir = sandbox.session(step);
    let file = tmpdir.join("written");
    let entry_point = tmpdir.join("larch.sh");
    fs::write(&entry_point, format!("#!/bin/sh\nshift\n{script}\n")).expect("entry point");
    fs::set_permissions(&entry_point, fs::Permissions::from_mode(0o755)).expect("executable");
    sandbox
        .larch()
        .env("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", grace_s)
        .args(["bgjob", "start", "--step", step, "--tmpdir"])
        .arg(&tmpdir)
        .args(["--budget-s", budget_s, "--owner-pid"])
        .arg(owner_pid.to_string())
        .arg("--")
        .arg(&entry_point)
        .args(["implement-epic", "land"])
        .arg(&file)
        .assert()
        .success();
    (registry_row(sandbox, step), file)
}

fn written_pid(path: &Path) -> i32 {
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline {
        if let Ok(text) = fs::read_to_string(path)
            && let Some(pid) = text.strip_suffix('\n').and_then(|pid| pid.parse().ok())
        {
            return pid;
        }
        sleep(POLL);
    }
    panic!("no PID in {}", path.display());
}

/// Wait until `pid` runs the program `name`.
fn wait_for_program(pid: i32, name: &str) {
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline {
        let output = Command::new("ps")
            .args(["-o", "comm=", "-p", &pid.to_string()])
            .output()
            .expect("ps");
        if Path::new(String::from_utf8_lossy(&output.stdout).trim()).ends_with(name) {
            return;
        }
        sleep(POLL);
    }
    panic!("{pid} never ran {name}");
}

/// Wait for the result of `step`, which must not be there while the group
/// `nested` has a member.
fn assert_no_result_before_the_end_of(tmpdir: &Path, step: &str, nested: i32) {
    let result = result_env_path(tmpdir, step).expect("result path");
    let deadline = Instant::now() + DEADLINE;
    loop {
        let reported = result.is_file();
        let live = group_is_live(nested);
        assert!(!(reported && live), "{step} ended with {nested} alive");
        if reported {
            return;
        }
        assert!(Instant::now() < deadline, "{step} never ended");
        sleep(POLL);
    }
}

#[test]
fn an_epic_jobs_timeout_waits_for_a_separately_grouped_child() {
    let mut sandbox = Sandbox::new();
    sandbox.hold_budget();
    let step = "epic-timeout";
    let owner = std::process::id().try_into().expect("pid");
    // The wrapper ends at the TERM and leaves the child behind.
    let script = format!("{NESTED} wait");
    let (row, file) = start_landing(&sandbox, step, "3", "2", owner, &script);
    let entry = read_entry(&row).expect("registry entry");
    assert_eq!(entry.teardown_grace_ms, Some(3000));
    let nested = written_pid(&file);
    assert_ne!(nested, entry.child.pgid);
    assert_eq!(
        SystemProcessIdentityHost::new().get_pgid(nested),
        Some(nested)
    );
    sandbox.release_budget();

    let tmpdir = sandbox.session(step);
    assert_no_result_before_the_end_of(&tmpdir, step, nested);
    let settled = wait_until_settled(&sandbox, step, &tmpdir);
    assert!(settled.contains("BGJOB_RC=timeout"), "{settled:?}");
    assert_group_gone(entry.child.pgid, "epic timeout");
    assert!(!row.exists(), "a proven end retained the registry row");
}

#[test]
fn an_orphaned_epic_job_ends_a_child_whose_wrapper_was_killed_first() {
    let mut sandbox = Sandbox::new();
    let step = "epic-orphan";
    let owner = sandbox.sleeper();
    // A second command keeps the job running once the wrapper is gone.
    let script = format!("{NESTED} sleep 120 & wait");
    let (row, file) = start_landing(&sandbox, step, "1", "60", owner, &script);
    let nested = written_pid(&file);
    let wrapper = SystemProcessIdentityHost::new()
        .parent_of(nested)
        .expect("wrapper");
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(wrapper),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill the wrapper");
    let owner = &mut sandbox.children[0];
    owner.kill().expect("kill owner");
    owner.wait().expect("reap owner");

    let tmpdir = sandbox.session(step);
    assert_no_result_before_the_end_of(&tmpdir, step, nested);
    let settled = wait_until_settled(&sandbox, step, &tmpdir);
    assert!(settled.contains("BGJOB_RC=orphaned"), "{settled:?}");
    assert!(!row.exists(), "a proven end retained the registry row");
}

fn kill_daemon(entry: &RegistryEntry) {
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(entry.daemon.pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill daemon");
    let deadline = Instant::now() + DEADLINE;
    while pid_is_live(entry.daemon.pid) && Instant::now() < deadline {
        sleep(POLL);
    }
    assert!(!pid_is_live(entry.daemon.pid), "daemon did not exit");
}

/// Wait once, for `limit_s`, on a job whose grace is far from over: the chunk
/// ends at its limit, leaves the recovery to the next and reports no end.
fn assert_chunk_leaves_the_recovery(sandbox: &Sandbox, step: &str, limit_s: &str, nested: i32) {
    let out = wait_once(sandbox, step, &sandbox.session(step), limit_s);
    assert!(out.contains("BGJOB_STATUS=WAIT"), "{out}");
    assert!(out.contains("BGJOB_RECOVERY=retryable"), "{out}");
    assert!(out.contains("stop-time-limit"), "{out}");
    assert!(group_is_live(nested), "{nested} ended within the grace");
}

#[test]
fn a_dead_daemons_epic_job_is_recovered_only_once_its_nested_child_is_gone() {
    let sandbox = Sandbox::new();
    let step = "epic-dead-daemon";
    let owner = std::process::id().try_into().expect("pid");
    let script = format!("{NESTED} wait");
    // The grace outlasts every wait below, so the child lives until the test
    // ends the grace.
    let (row, file) = start_landing(&sandbox, step, "600", "60", owner, &script);
    let entry = read_entry(&row).expect("registry entry");
    let nested = written_pid(&file);
    kill_daemon(&entry);
    // On a loaded machine a short chunk can end before it sent its TERM.
    let ended = ["1", "4", "16", "64"].into_iter().any(|limit_s| {
        assert_chunk_leaves_the_recovery(&sandbox, step, limit_s, nested);
        !group_is_live(entry.child.pgid)
    });
    assert!(ended, "no chunk ended the worker");
    // The TERM has ended the wrapper and the worker, so from here on a chunk
    // knows the child by what an earlier one stored alone.
    assert_chunk_leaves_the_recovery(&sandbox, step, "1", nested);

    // With the grace over, the recovery itself kills the child, and only then
    // reports the end. The row must still be there for it.
    let mut entry = read_entry(&row).expect("the row a chunk left");
    entry.teardown_grace_ms = Some(0);
    write_entry_at(&entry, Some(&sandbox.registry())).expect("row with no grace left");
    let settled = wait_once(&sandbox, step, &sandbox.session(step), "64");
    assert!(settled.contains("BGJOB_STATUS=DEAD"), "{settled}");
    assert!(!group_is_live(nested), "{step} ended with {nested} alive");
    assert!(settled.contains("daemon-dead-recovered"), "{settled}");
    // The kill can land in a heartbeat, whose temporary file then stays.
    let cut_short = format!(".tmp.{}.", entry.daemon.pid);
    let left: Vec<_> = fs::read_dir(sandbox.registry())
        .expect("registry")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .filter(|name| !name.to_string_lossy().ends_with(".lock"))
        .filter(|name| !name.to_string_lossy().contains(&cut_short))
        .collect();
    assert!(left.is_empty(), "the end left {left:?}");
}

/// A row of a larch that recorded no grace is still an epic job's, by the
/// command line of its worker.
#[test]
fn an_older_epic_row_is_recovered_only_once_its_nested_child_is_gone() {
    let sandbox = Sandbox::new();
    let step = "epic-older-row";
    let owner = std::process::id().try_into().expect("pid");
    let script = format!("{NESTED} wait");
    let (row, file) = start_landing(&sandbox, step, "60", "60", owner, &script);
    let mut entry = read_entry(&row).expect("registry entry");
    let nested = written_pid(&file);
    kill_daemon(&entry);
    entry.teardown_grace_ms = None;
    write_entry_at(&entry, Some(&sandbox.registry())).expect("older row");
    let text = fs::read_to_string(&row).expect("row");
    assert!(!text.contains("TEARDOWN_GRACE_MS"), "{text}");

    // A result that an older daemon published does not hide the child.
    let tmpdir = sandbox.session(step);
    let result = result_env_path(&tmpdir, step).expect("result path");
    let published = format!("BGJOB_RC=timeout\nBGJOB_ELAPSED_S=1\nSTEP={step}\n");
    nix::sys::signal::killpg(
        nix::unistd::Pid::from_raw(entry.child.pgid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill the worker");
    assert_group_gone(entry.child.pgid, "older worker");
    fs::write(&result, &published).expect("older result");
    let out = wait_once(&sandbox, step, &tmpdir, "3");
    assert!(out.contains("BGJOB_STATUS=WAIT"), "{out}");
    assert!(out.contains("BGJOB_RECOVERY=retryable"), "{out}");
    assert!(row.exists() && group_is_live(nested));
    for _ in 0..2 {
        sandbox
            .larch()
            .args(["bgjob", "reap"])
            .assert()
            .code(2)
            .stdout(predicates::str::contains(format!(
                "process-group-unverified:{nested}"
            )));
        assert!(row.exists() && group_is_live(nested));
        // And the same with no result.
        let _ = fs::remove_file(&result);
    }
    let diagnostics = fs::read_to_string(&entry.stderr_log).expect("stderr log");
    for branch in ["reap-completed-result", "reap-daemon-dead"] {
        assert!(diagnostics.contains(branch), "{diagnostics}");
    }
    nix::sys::signal::killpg(
        nix::unistd::Pid::from_raw(nested),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill the child");
    assert_group_gone(nested, "older child");
    fs::write(&result, &published).expect("older result");
    let out = wait_once(&sandbox, step, &tmpdir, "30");
    assert!(out.contains("BGJOB_STATUS=DONE"), "{out}");
    assert!(!row.exists(), "a proven end retained the registry row");
}

/// The session start's reap is held a few seconds at most, and a later one
/// goes on with the grace the first began.
#[test]
fn a_limited_reap_leaves_a_slow_epic_job_to_a_later_one() {
    let sandbox = Sandbox::new();
    let step = "epic-limited-reap";
    let owner = std::process::id().try_into().expect("pid");
    let script = format!("{NESTED} wait");
    let (row, file) = start_landing(&sandbox, step, "6", "60", owner, &script);
    let entry = read_entry(&row).expect("registry entry");
    let nested = written_pid(&file);
    kill_daemon(&entry);
    let started = Instant::now();
    sandbox
        .larch()
        .args(["bgjob", "reap", "--max-s", "1"])
        .assert()
        .code(2)
        .stdout(predicates::str::contains("BGJOB_DIAG=stop-time-limit"));
    let took = started.elapsed();
    assert!(took < Duration::from_secs(5), "the reap took {took:?}");
    assert!(row.exists() && group_is_live(nested));
    sandbox
        .larch()
        .args(["bgjob", "reap"])
        .assert()
        .success()
        .stdout("BGJOB_REAPED=1\n");
    assert!(!row.exists() && !group_is_live(nested));
}

/// The restore outlasts the two seconds other jobs get, and the job ends with
/// it: `wait_until_settled` gives up long before the full grace.
#[test]
fn an_epic_landing_restores_within_its_grace_and_ends_at_once() {
    let mut sandbox = Sandbox::new();
    sandbox.hold_budget();
    let step = "epic-restore";
    let owner = std::process::id().try_into().expect("pid");
    let script = "trap 'sleep 3; echo restored >\"$2\"; exit 0' TERM; : >\"$2.ready\"; while :; do sleep 0.2; done";
    let (_, file) = start_landing(&sandbox, step, "60", "1", owner, script);
    wait_for_file(&file.with_extension("ready"), "the landing's trap");
    sandbox.release_budget();
    let settled = wait_until_settled(&sandbox, step, &sandbox.session(step));
    assert!(settled.contains("BGJOB_RC=timeout"), "{settled:?}");
    assert_eq!(
        fs::read_to_string(file).expect("the restore was cut short"),
        "restored\n"
    );
}

#[test]
fn an_unacknowledged_start_is_bounded_and_recovers_its_durable_worker() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("ack-timeout");
    let phases = sandbox.root.path().join("ack-timeout-phases");
    fs::create_dir_all(&phases).expect("phase directory");
    // Hold the launcher's timeout until the daemon is registered and blocked.
    // Otherwise a slow daemon start loses to the timeout, and the launcher
    // kills it before the barrier. The timeout is short to keep that visible.
    for phase in ["before-acknowledgement", "before-acknowledgement-wait"] {
        fs::write(phases.join(format!("{phase}.armed")), "").expect("arm barrier");
    }
    let mut launcher = raw_larch(&sandbox);
    launcher
        .args(["bgjob", "start", "--step", "ack-timeout"])
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args([
            "--budget-s",
            "60",
            "--owner-pid",
            &std::process::id().to_string(),
            "--",
            "/bin/sh",
            "-c",
            "exec sleep 60",
        ])
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &phases)
        .env(ENV_TEST_BGJOB_STARTUP_ACK_TIMEOUT_S, "0.01");
    let launcher = launcher.spawn().expect("start launcher");
    wait_for_file(
        &phases.join("before-acknowledgement.reached"),
        "acknowledgement barrier",
    );
    let row = registry_row(&sandbox, "ack-timeout");
    let entry = read_entry(&row).expect("durable registry entry before acknowledgement");
    let marker =
        fs::read_to_string(tmpdir.join("bgjob/ack-timeout.startup.env")).expect("startup marker");
    assert!(
        marker.contains("STARTUP_PHASE=registry-published\n"),
        "{marker:?}"
    );
    assert!(marker.contains("CHILD_BIRTH_IDENTITY="), "{marker:?}");

    fs::write(phases.join("before-acknowledgement-wait.release"), "").expect("release launcher");
    let output = launcher.wait_with_output().expect("bounded launcher exit");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(output.stdout, b"BGJOB_ERROR=daemon-start-failed\n");
    assert_group_gone(entry.child.pgid, "unacknowledged start");
    assert!(
        !row.exists(),
        "unacknowledged start retained its registry row"
    );
    assert!(
        !tmpdir.join("bgjob/ack-timeout.startup.env").exists(),
        "unacknowledged start retained its startup marker"
    );
}

#[test]
fn daemon_crashes_at_every_startup_phase_without_stranding_its_worker_group() {
    for phase in [
        "after-child-spawn",
        "after-identity-capture",
        "after-registry-publication",
        "after-startup-marker",
        "before-acknowledgement",
        "after-acknowledgement",
    ] {
        let sandbox = Sandbox::new();
        let step = format!(
            "phase-{}",
            phase.trim_start_matches("after-").replace('-', "")
        );
        let tmpdir = sandbox.session(&step);
        let phases = sandbox.root.path().join("phases");
        fs::create_dir_all(&phases).expect("phase directory");
        fs::write(phases.join(format!("{phase}.armed")), "").expect("arm barrier");
        let mut launcher = raw_larch(&sandbox);
        launcher
            .args(["bgjob", "start", "--step", &step])
            .arg("--tmpdir")
            .arg(&tmpdir)
            .args([
                "--budget-s",
                "60",
                "--owner-pid",
                &std::process::id().to_string(),
                "--",
                "/bin/sh",
                "-c",
                "exec sleep 60",
            ])
            .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &phases);
        let launcher = launcher.spawn().expect("start launcher");
        let reached = phases.join(format!("{phase}.reached"));
        wait_for_file(&reached, phase);
        let daemon = phase_process_pid(&reached);
        let worker = direct_child_pid(daemon, phase);
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(daemon),
            nix::sys::signal::Signal::SIGKILL,
        )
        .expect("kill blocked daemon");

        let output = launcher.wait_with_output().expect("launcher exit");
        if phase == "after-acknowledgement" {
            assert!(output.status.success(), "{phase}: {output:?}");
            assert!(String::from_utf8_lossy(&output.stdout).contains("BGJOB_STATUS=STARTED"));
            let settled = wait_until_settled(&sandbox, &step, &tmpdir);
            assert!(
                settled.contains("BGJOB_STATUS=DEAD"),
                "{phase}: {settled:?}"
            );
        } else {
            assert_eq!(output.status.code(), Some(2), "{phase}: {output:?}");
            assert_eq!(output.stdout, b"BGJOB_ERROR=daemon-start-failed\n");
        }
        assert_group_gone(worker, phase);
        assert!(
            !tmpdir
                .join("bgjob")
                .join(format!("{step}.startup.env"))
                .exists(),
            "{phase} retained a startup marker"
        );
        let retained = fs::read_dir(sandbox.registry())
            .expect("registry root")
            .filter_map(Result::ok)
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .ends_with(&format!("-{step}.env"))
            });
        assert!(!retained, "{phase} retained a registry row");
    }
}

#[test]
fn daemon_internal_failure_reports_its_exit_code_before_dead_recovery() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("daemon-exit");
    let phases = sandbox.root.path().join("daemon-exit-phases");
    fs::create_dir_all(&phases).expect("phase directory");
    fs::write(phases.join("after-acknowledgement.armed"), "").expect("arm barrier");
    let started = raw_larch(&sandbox)
        .args(["bgjob", "start", "--step", "daemon-exit"])
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args([
            "--budget-s",
            "60",
            "--owner-pid",
            &std::process::id().to_string(),
            "--",
            "/bin/sh",
            "-c",
            "exec sleep 60",
        ])
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &phases)
        .output()
        .expect("start daemon-exit job");
    assert!(started.status.success(), "{started:?}");
    let reached = phases.join("after-acknowledgement.reached");
    wait_for_file(&reached, "after acknowledgement barrier");
    fs::create_dir(phases.join("after-acknowledgement.release")).expect("unsafe release fixture");

    let settled = wait_until_settled(&sandbox, "daemon-exit", &tmpdir);
    assert!(settled.contains("BGJOB_STATUS=DEAD"), "{settled:?}");
    assert!(settled.contains("DAEMON_EXIT=2\n"), "{settled:?}");
    assert!(settled.contains("DAEMON_SIGNAL=\n"), "{settled:?}");
}

#[test]
fn concurrent_adapters_rejoin_the_one_startup_record_before_acknowledgement() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("concurrent-adapt");
    let phases = sandbox.root.path().join("concurrent-adapt-phases");
    fs::create_dir_all(&phases).expect("phase directory");
    fs::write(phases.join("before-acknowledgement.armed"), "").expect("arm barrier");
    let plugin_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root");
    let owner_pid = std::process::id().to_string();
    let mut first = raw_larch(&sandbox);
    first
        .args(["bgjob", "adapt", "--step", "concurrent-adapt"])
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args(["--budget-s", "60", "--owner-pid"])
        .arg(&owner_pid)
        .args(["--", "/bin/sh", "-c", "while true; do sleep 1; done"])
        .env("CLAUDE_PLUGIN_ROOT", &plugin_root)
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &phases);
    let first = first.spawn().expect("first adapter");
    wait_for_file(
        &phases.join("before-acknowledgement.reached"),
        "first adapter acknowledgement barrier",
    );
    let row = registry_row(&sandbox, "concurrent-adapt");
    let mut second = raw_larch(&sandbox);
    second
        .args(["bgjob", "adapt", "--step", "concurrent-adapt"])
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args(["--budget-s", "60", "--owner-pid"])
        .arg(&owner_pid)
        .args(["--", "/bin/sh", "-c", "while true; do sleep 1; done"])
        .env("CLAUDE_PLUGIN_ROOT", &plugin_root)
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &phases);
    let mut second = second.spawn().expect("second adapter");
    assert!(
        second.try_wait().expect("second adapter status").is_none(),
        "the second adapter bypassed the in-flight decision lock"
    );

    fs::write(phases.join("before-acknowledgement.release"), "").expect("release barrier");
    let first = first.wait_with_output().expect("first adapter output");
    let second = second.wait_with_output().expect("second adapter output");
    assert!(first.status.success(), "{first:?}");
    assert!(second.status.success(), "{second:?}");
    let first = String::from_utf8(first.stdout).expect("first stdout");
    let second = String::from_utf8(second.stdout).expect("second stdout");
    let first_pgid = started_pgid(&first, "concurrent-adapt");
    assert_eq!(
        started_pgid(&second, "concurrent-adapt"),
        first_pgid,
        "concurrent adapters started distinct jobs: {first:?} vs {second:?}"
    );

    let entry = read_entry(&row).expect("one shared registry row");
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(entry.daemon.pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill shared daemon");
    let recovered = wait_until_settled(&sandbox, "concurrent-adapt", &tmpdir);
    assert!(recovered.contains("BGJOB_STATUS=DEAD"), "{recovered:?}");
    assert_group_gone(first_pgid, "concurrent adapters cleanup");
    assert!(!row.exists(), "shared adapter row remained after recovery");
}

#[test]
fn clear_stall_retains_a_live_checks_registry_row_when_the_owner_is_gone() {
    let mut sandbox = Sandbox::new();
    let tmpdir = sandbox.session("clear-stall-live");
    fs::write(
        tmpdir.join("ship-pr-state.sh"),
        "STALL_TRACKING=true\nSTALL_STEP=3\n",
    )
    .expect("stall state");
    let owner_pid = sandbox.sleeper();
    let output = raw_larch(&sandbox)
        .args(["bgjob", "start", "--step", "implement-step3-checks"])
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args(["--budget-s", "60", "--owner-pid"])
        .arg(owner_pid.to_string())
        .args(["--", "/bin/sh", "-c", "exec sleep 60"])
        .env("LARCH_TEST_BGJOB_OWNER_GRACE_S", "60")
        .output()
        .expect("checks start");
    assert!(output.status.success(), "{output:?}");
    let row = registry_row(&sandbox, "implement-step3-checks");
    let entry = read_entry(&row).expect("checks registry entry");
    let owner = sandbox
        .children
        .iter_mut()
        .find(|child| i32::try_from(child.id()).expect("pid") == owner_pid)
        .expect("owner child");
    owner.kill().expect("kill owner");
    owner.wait().expect("reap owner");

    sandbox
        .larch()
        .args(["stall-recovery", "--implement-tmpdir"])
        .arg(&tmpdir)
        .arg("clear-stall")
        .assert()
        .code(1)
        .stdout("CLEARED=false\n");
    assert!(
        row.exists(),
        "clear-stall stripped a live checks registry row"
    );
    assert_eq!(
        fs::read_to_string(tmpdir.join("ship-pr-state.sh")).expect("unchanged stall state"),
        "STALL_TRACKING=true\nSTALL_STEP=3\n"
    );
    assert!(
        !tmpdir.join("stall-recovery-clear.transaction.env").exists(),
        "failed bgjob recovery started a state-clear transaction"
    );

    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(entry.daemon.pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill checks daemon");
    let recovered = wait_until_settled(&sandbox, "implement-step3-checks", &tmpdir);
    assert!(recovered.contains("BGJOB_STATUS=DEAD"), "{recovered:?}");
    assert_group_gone(entry.child.pgid, "clear-stall checks cleanup");
}

#[test]
fn owner_death_reports_orphaned() {
    let mut sandbox = Sandbox::new();
    let tmpdir = sandbox.session("owner-death");
    let owner_pid = sandbox.sleeper();
    let stdout = start(
        &sandbox,
        "owner-death",
        &tmpdir,
        "60",
        owner_pid,
        &["/bin/sh", "-c", "exec sleep 60"],
    );
    assert!(started_pgid(&stdout, "owner-death") > 0);

    let owner = sandbox
        .children
        .iter_mut()
        .find(|child| i32::try_from(child.id()).expect("pid") == owner_pid)
        .expect("owner child");
    owner.kill().expect("kill owner");
    owner.wait().expect("reap owner");

    // Observe publication directly so this test does not create the active
    // foreground wait lease whose behavior the next test covers (#8639).
    let settled = wait_until_settled_without_lease(&sandbox, "owner-death", &tmpdir);
    assert!(settled.contains("BGJOB_STATUS=DONE"), "{settled:?}");
    assert!(settled.contains("BGJOB_RC=orphaned"), "{settled:?}");
    assert_group_gone(started_pgid(&stdout, "owner-death"), "owner death");
}

#[test]
fn active_wait_lease_keeps_job_alive_after_owner_death() {
    let mut sandbox = Sandbox::new();
    let tmpdir = sandbox.session("wait-lease-keeps");
    let owner_pid = sandbox.sleeper();
    let stdout = start(
        &sandbox,
        "wait-lease-keeps",
        &tmpdir,
        "60",
        owner_pid,
        &["/bin/sh", "-c", "exec sleep 2"],
    );
    assert!(started_pgid(&stdout, "wait-lease-keeps") > 0);

    let owner = sandbox
        .children
        .iter_mut()
        .find(|child| i32::try_from(child.id()).expect("pid") == owner_pid)
        .expect("owner child");
    owner.kill().expect("kill owner");
    owner.wait().expect("reap owner");

    // Continuous wait refreshes the lease so the ephemeral owner cannot orphan
    // a still-polled child (#8639).
    let settled = wait_until_settled(&sandbox, "wait-lease-keeps", &tmpdir);
    assert!(settled.contains("BGJOB_STATUS=DONE"), "{settled:?}");
    assert!(settled.contains("BGJOB_RC=0"), "{settled:?}");
    assert!(
        !settled.contains("BGJOB_RC=orphaned"),
        "active wait still orphaned: {settled:?}"
    );
}

#[test]
fn an_externally_killed_daemon_recovers_its_child_before_reporting_dead() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("external-kill");
    let stdout = start(
        &sandbox,
        "external-kill",
        &tmpdir,
        "60",
        std::process::id().try_into().expect("pid"),
        &[
            "/bin/sh",
            "-c",
            "printf 'child stdout evidence\\n'; printf 'child stderr evidence\\n' >&2; while true; do sleep 1; done",
        ],
    );
    assert!(started_pgid(&stdout, "external-kill") > 0);

    let row = registry_row(&sandbox, "external-kill");
    let entry = read_entry(&row).expect("registry entry");
    let evidence_deadline = Instant::now() + DEADLINE;
    while Instant::now() < evidence_deadline
        && (!fs::read_to_string(&entry.stdout_log)
            .unwrap_or_default()
            .contains("child stdout evidence")
            || !fs::read_to_string(&entry.stderr_log)
                .unwrap_or_default()
                .contains("child stderr evidence"))
    {
        sleep(Duration::from_millis(10));
    }
    assert!(
        fs::read_to_string(&entry.stdout_log)
            .expect("stdout log")
            .contains("child stdout evidence")
    );
    assert!(
        fs::read_to_string(&entry.stderr_log)
            .expect("stderr log")
            .contains("child stderr evidence")
    );
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(entry.daemon.pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill daemon");

    let deadline = Instant::now() + DEADLINE;
    let mut settled = String::new();
    while Instant::now() < deadline {
        settled = wait_once(&sandbox, "external-kill", &tmpdir, "1");
        if settled.contains("BGJOB_STATUS=DEAD") {
            break;
        }
    }
    assert!(settled.contains("BGJOB_STATUS=DEAD"), "{settled:?}");
    assert!(
        settled.contains("BGJOB_DIAG=daemon-dead-recovered"),
        "{settled:?}"
    );
    assert!(settled.contains("DAEMON_EXIT=\n"), "{settled:?}");
    assert!(settled.contains("DAEMON_SIGNAL=9\n"), "{settled:?}");
    assert!(
        settled.contains("STDOUT_TAIL=child stdout evidence\\n"),
        "{settled:?}"
    );
    assert!(
        settled.contains("STDERR_TAIL=child stderr evidence\\n"),
        "{settled:?}"
    );
    assert!(!pid_is_live(entry.child.pid), "recovery left child alive");
    assert_group_gone(entry.child.pgid, "external daemon death");
    assert!(!row.exists(), "recovery retained the registry row");
    assert!(
        !tmpdir.join("bgjob/external-kill.result.env").exists(),
        "recovery left a partial result envelope"
    );
}

#[test]
fn dead_recovery_ignores_termination_evidence_for_a_different_daemon_pid() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("mismatched-daemon-status");
    let stdout = start(
        &sandbox,
        "mismatched-daemon-status",
        &tmpdir,
        "60",
        std::process::id().try_into().expect("pid"),
        &["/bin/sh", "-c", "exec sleep 60"],
    );
    assert!(started_pgid(&stdout, "mismatched-daemon-status") > 0);

    let row = registry_row(&sandbox, "mismatched-daemon-status");
    let entry = read_entry(&row).expect("registry entry");
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(entry.daemon.pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill daemon");

    let status_path = tmpdir.join("bgjob/mismatched-daemon-status.daemon-status.env");
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline
        && !fs::read_to_string(&status_path)
            .unwrap_or_default()
            .contains("DAEMON_STATE=TERMINATED\n")
    {
        sleep(Duration::from_millis(10));
    }
    assert!(
        fs::read_to_string(&status_path)
            .expect("daemon status")
            .contains("DAEMON_STATE=TERMINATED\n")
    );
    let mismatched_pid = entry.daemon.pid.checked_add(1).expect("different pid");
    fs::write(
        &status_path,
        format!(
            "DAEMON_STATE=TERMINATED\nDAEMON_PID={mismatched_pid}\nDAEMON_EXIT=7\nDAEMON_SIGNAL=\n"
        ),
    )
    .expect("replace daemon status with stale evidence");

    let settled = wait_until_settled(&sandbox, "mismatched-daemon-status", &tmpdir);
    assert!(settled.contains("BGJOB_STATUS=DEAD"), "{settled:?}");
    assert!(settled.contains("DAEMON_EXIT=\n"), "{settled:?}");
    assert!(settled.contains("DAEMON_SIGNAL=\n"), "{settled:?}");
    assert_group_gone(entry.child.pgid, "mismatched daemon status");
    assert!(!row.exists(), "recovery retained the registry row");
}

#[test]
fn dead_missing_pid_wait_returns_dead_without_a_process_panic() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("missing-pid-dead");
    let log_dir = tmpdir.join("bgjob");
    fs::create_dir_all(&log_dir).expect("bgjob logs");
    let missing = RecordedProcessIdentity {
        pid: i32::MAX,
        pgid: i32::MAX,
        start_time: "missing".to_owned(),
        birth_identity: Some(ProcessBirthIdentity::Darwin {
            seconds: 1,
            microseconds: 1,
        }),
        command_signature: "missing".to_owned(),
        expected_signature: String::new(),
    };
    let entry = RegistryEntry {
        step: "missing-pid-dead".to_owned(),
        run_id: "missing-pid-run".to_owned(),
        tmpdir: tmpdir.clone(),
        log_dir: log_dir.clone(),
        clone_path: std::env::current_dir().expect("cwd"),
        daemon: missing.clone(),
        child: missing,
        child_allows_exec: false,
        owner: None,
        start_epoch: epoch_now(),
        heartbeat_epoch: epoch_now(),
        budget_s: 60,
        teardown_grace_ms: None,
        stdout_log: log_dir.join("missing-pid-dead.stdout.log"),
        stderr_log: log_dir.join("missing-pid-dead.stderr.log"),
        result_env: tmpdir.join("bgjob/missing-pid-dead.result.env"),
        recovery_inputs_recorded: false,
        merge_result_env: None,
        terminal_stdout_key: None,
        sentinel_paths: Vec::new(),
    };
    fs::write(&entry.stdout_log, "").expect("stdout log");
    fs::write(&entry.stderr_log, "").expect("stderr log");
    fs::write(
        tmpdir.join("bgjob/missing-pid-dead.worker-status.env"),
        "WORKER_RC=0\nSTEP=missing-pid-dead\n",
    )
    .expect("legacy worker witness");
    let row = write_entry_at(&entry, Some(&sandbox.registry())).expect("registry row");

    let output = raw_larch(&sandbox)
        .args(["bgjob", "wait", "--step", "missing-pid-dead"])
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args(["--run-id", "missing-pid-run", "--max-wait-s", "1"])
        .output()
        .expect("wait missing pid");

    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stderr, b"");
    assert_eq!(
        output.stdout,
        b"BGJOB_STATUS=DEAD\nBGJOB_DIAG=daemon-dead-recovered\nSTDERR_TAIL=\nDAEMON_EXIT=\nDAEMON_SIGNAL=\nSTDOUT_TAIL=\n"
    );
    assert!(
        !row.exists(),
        "missing-pid recovery retained the registry row"
    );
    assert!(
        !entry.result_env.exists(),
        "legacy worker witness published an incomplete result"
    );
}

#[test]
fn dead_daemon_recovers_the_completed_workers_terminal_stdout_envelope() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("terminal-envelope");
    let phases = sandbox.root.path().join("terminal-envelope-phases");
    fs::create_dir_all(&phases).expect("phase directory");
    fs::write(phases.join("before-worker-reap.armed"), "").expect("arm worker reap phase");
    let merge = tmpdir.join("bgjob/terminal-envelope.merge.env");
    fs::create_dir_all(merge.parent().expect("merge parent")).expect("merge parent");
    fs::write(
        &merge,
        "PERSISTED=from-merge\nLOOP_STATUS=from-stale-merge\n",
    )
    .expect("merge env");
    let sentinel = tmpdir.join("terminal-envelope.done");
    let owner_pid = std::process::id().to_string();
    let started = raw_larch(&sandbox)
        .args(["bgjob", "start", "--step", "terminal-envelope"])
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args([
            "--budget-s",
            "20",
            "--owner-pid",
            &owner_pid,
            "--merge-result-env",
        ])
        .arg(&merge)
        .arg("--sentinel")
        .arg(&sentinel)
        .args([
            "--terminal-stdout-key",
            "NEXT_ACTION",
            "--",
            "/bin/sh",
            "-c",
            "printf 'NEXT_ACTION=main-agent-edit\\nLOOP_STATUS=complete\\n'",
        ])
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &phases)
        .output()
        .expect("start terminal envelope job");
    assert!(started.status.success(), "{started:?}");
    let row = registry_row(&sandbox, "terminal-envelope");
    let reached = phases.join("before-worker-reap.reached");
    wait_for_file(&reached, "worker reap barrier");
    let worker_status = tmpdir.join("bgjob/terminal-envelope.worker-status.env");
    wait_for_file(&worker_status, "worker completion witness");
    let daemon = phase_process_pid(&reached);
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(daemon),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill paused daemon");

    let settled = wait_until_settled(&sandbox, "terminal-envelope", &tmpdir);
    assert!(settled.contains("BGJOB_STATUS=DONE"), "{settled:?}");
    assert!(settled.contains("BGJOB_RC=0"), "{settled:?}");
    assert!(
        settled.contains("NEXT_ACTION=main-agent-edit"),
        "{settled:?}"
    );
    assert!(settled.contains("LOOP_STATUS=complete"), "{settled:?}");
    let result = fs::read_to_string(tmpdir.join("bgjob/terminal-envelope.result.env"))
        .expect("recovered terminal result");
    assert!(
        result.contains("NEXT_ACTION=main-agent-edit\n"),
        "{result:?}"
    );
    assert!(result.contains("LOOP_STATUS=complete\n"), "{result:?}");
    assert!(
        !result.contains("LOOP_STATUS=from-stale-merge\n"),
        "terminal stdout did not replace stale merge state: {result:?}"
    );
    assert!(result.contains("PERSISTED=from-merge\n"), "{result:?}");
    assert_eq!(
        fs::read_to_string(&merge).expect("merge env"),
        "PERSISTED=from-merge\nLOOP_STATUS=from-stale-merge\n"
    );
    assert!(sentinel.is_file(), "terminal recovery omitted its sentinel");
    assert!(!row.exists(), "terminal recovery retained the registry row");
}

#[test]
fn dead_daemon_retains_a_completed_worker_when_the_terminal_marker_is_missing() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("terminal-marker-missing");
    let phases = sandbox.root.path().join("terminal-marker-missing-phases");
    fs::create_dir_all(&phases).expect("phase directory");
    fs::write(phases.join("before-worker-reap.armed"), "").expect("arm worker reap phase");
    let owner_pid = std::process::id().to_string();
    let started = raw_larch(&sandbox)
        .args(["bgjob", "start", "--step", "terminal-marker-missing"])
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args([
            "--budget-s",
            "20",
            "--owner-pid",
            &owner_pid,
            "--terminal-stdout-key",
            "NEXT_ACTION",
            "--",
            "/bin/sh",
            "-c",
            "printf 'LOOP_STATUS=complete\\n'",
        ])
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &phases)
        .output()
        .expect("start terminal marker job");
    assert!(started.status.success(), "{started:?}");
    let row = registry_row(&sandbox, "terminal-marker-missing");
    let reached = phases.join("before-worker-reap.reached");
    wait_for_file(&reached, "worker reap barrier");
    wait_for_file(
        &tmpdir.join("bgjob/terminal-marker-missing.worker-status.env"),
        "worker completion witness",
    );
    let daemon = phase_process_pid(&reached);
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(daemon),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill paused daemon");

    let deadline = Instant::now() + DEADLINE;
    let retryable = loop {
        let output = wait_once(&sandbox, "terminal-marker-missing", &tmpdir, "1");
        if output.contains("BGJOB_RECOVERY=retryable") {
            break output;
        }
        assert!(
            output.contains("BGJOB_STATUS=WAIT"),
            "marker loss became terminal: {output:?}"
        );
        assert!(
            Instant::now() < deadline,
            "marker loss did not become retryable"
        );
    };
    assert!(
        retryable.contains("terminal-stdout-marker-missing"),
        "marker failure was not diagnosed: {retryable:?}"
    );
    assert!(row.exists(), "marker loss discarded durable recovery state");
    assert!(
        !tmpdir
            .join("bgjob/terminal-marker-missing.result.env")
            .exists(),
        "marker loss published an incomplete result"
    );
}

#[test]
fn reap_recovers_an_externally_killed_daemons_child_group() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("reap-daemon-dead");
    let stdout = start(
        &sandbox,
        "reap-daemon-dead",
        &tmpdir,
        "60",
        std::process::id().try_into().expect("pid"),
        &["/bin/sh", "-c", "exec sleep 60"],
    );
    assert!(started_pgid(&stdout, "reap-daemon-dead") > 0);
    let row = registry_row(&sandbox, "reap-daemon-dead");
    let entry = read_entry(&row).expect("registry entry");
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(entry.daemon.pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill daemon");
    let deadline = Instant::now() + DEADLINE;
    while pid_is_live(entry.daemon.pid) && Instant::now() < deadline {
        sleep(POLL);
    }
    assert!(!pid_is_live(entry.daemon.pid), "daemon did not exit");

    sandbox
        .larch()
        .args(["bgjob", "reap"])
        .assert()
        .success()
        .stdout("BGJOB_REAPED=1\n");
    assert_group_gone(entry.child.pgid, "reap after external daemon death");
    assert!(!row.exists(), "reap retained the recovered registry row");
    assert!(
        !entry.result_env.exists(),
        "reap recovery left a partial result envelope"
    );
}

#[test]
fn reap_retries_a_stale_malformed_recovery_lease_without_stranding_the_child_group() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("reap-malformed-lease");
    let stdout = start(
        &sandbox,
        "reap-malformed-lease",
        &tmpdir,
        "60",
        std::process::id().try_into().expect("pid"),
        &["/bin/sh", "-c", "exec sleep 60"],
    );
    assert!(started_pgid(&stdout, "reap-malformed-lease") > 0);
    let row = registry_row(&sandbox, "reap-malformed-lease");
    let entry = read_entry(&row).expect("registry entry");
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(entry.daemon.pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill daemon");
    let deadline = Instant::now() + DEADLINE;
    while pid_is_live(entry.daemon.pid) && Instant::now() < deadline {
        sleep(POLL);
    }
    assert!(!pid_is_live(entry.daemon.pid), "daemon did not exit");

    let lease = recovery_lease_path(&row);
    fs::write(&lease, "{\"pid\":").expect("malformed recovery lease");
    sandbox
        .larch()
        .args(["bgjob", "reap"])
        .assert()
        .success()
        .stdout("BGJOB_REAPED=0\n");
    assert!(
        row.exists(),
        "fresh malformed lease discarded the registry row"
    );
    assert!(
        pid_is_live(entry.child.pid),
        "fresh malformed lease killed the child"
    );
    assert!(
        lease.exists(),
        "fresh malformed lease was not retained for retry"
    );

    age_recovery_lease(&lease);
    sandbox
        .larch()
        .args(["bgjob", "reap"])
        .assert()
        .success()
        .stdout("BGJOB_REAPED=1\n");
    assert_group_gone(entry.child.pgid, "stale malformed recovery lease");
    assert!(!row.exists(), "reap retained the recovered registry row");
    assert!(
        !lease.exists(),
        "reap retained the reconciled recovery lease"
    );
}

#[test]
fn reap_recovers_after_the_live_recovery_claimant_is_killed() {
    let mut sandbox = Sandbox::new();
    let tmpdir = sandbox.session("reap-killed-claimant");
    let stdout = start(
        &sandbox,
        "reap-killed-claimant",
        &tmpdir,
        "60",
        std::process::id().try_into().expect("pid"),
        &["/bin/sh", "-c", "exec sleep 60"],
    );
    assert!(started_pgid(&stdout, "reap-killed-claimant") > 0);
    let row = registry_row(&sandbox, "reap-killed-claimant");
    let entry = read_entry(&row).expect("registry entry");
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(entry.daemon.pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill daemon");
    let deadline = Instant::now() + DEADLINE;
    while pid_is_live(entry.daemon.pid) && Instant::now() < deadline {
        sleep(POLL);
    }
    assert!(!pid_is_live(entry.daemon.pid), "daemon did not exit");

    let claimant_pid = sandbox.sleeper();
    let host = SystemProcessIdentityHost::new();
    let claimant = read_process_identity(&host, claimant_pid, "").expect("claimant identity");
    let lease = recovery_lease_path(&row);
    fs::write(&lease, identity_to_json(&claimant, None)).expect("recovery lease");
    sandbox
        .larch()
        .args(["bgjob", "reap"])
        .assert()
        .success()
        .stdout("BGJOB_REAPED=0\n");
    assert!(
        row.exists(),
        "live claimant did not retain the registry row"
    );
    assert!(
        pid_is_live(entry.child.pid),
        "live claimant allowed child teardown"
    );

    let claimant_child = sandbox
        .children
        .iter_mut()
        .find(|child| i32::try_from(child.id()).expect("pid") == claimant_pid)
        .expect("claimant child");
    claimant_child.kill().expect("kill claimant");
    claimant_child.wait().expect("reap claimant");

    sandbox
        .larch()
        .args(["bgjob", "reap"])
        .assert()
        .success()
        .stdout("BGJOB_REAPED=1\n");
    assert_group_gone(entry.child.pgid, "killed recovery claimant");
    assert!(
        !row.exists(),
        "reap retained the registry row after claimant death"
    );
    assert!(!lease.exists(), "reap retained the dead claimant lease");
}

#[test]
fn concurrent_reapers_leave_exactly_one_recovery_owner() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("concurrent-reapers");
    let stdout = start(
        &sandbox,
        "concurrent-reapers",
        &tmpdir,
        "60",
        std::process::id().try_into().expect("pid"),
        &[
            "/bin/sh",
            "-c",
            "trap '' TERM; while true; do sleep 1; done",
        ],
    );
    assert!(started_pgid(&stdout, "concurrent-reapers") > 0);
    let row = registry_row(&sandbox, "concurrent-reapers");
    let entry = read_entry(&row).expect("registry entry");
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(entry.daemon.pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill daemon");
    let deadline = Instant::now() + DEADLINE;
    while pid_is_live(entry.daemon.pid) && Instant::now() < deadline {
        sleep(POLL);
    }
    assert!(!pid_is_live(entry.daemon.pid), "daemon did not exit");

    let first = reap_process(&sandbox).spawn().expect("first reaper");
    let second = reap_process(&sandbox).spawn().expect("second reaper");
    let first = first.wait_with_output().expect("first reaper output");
    let second = second.wait_with_output().expect("second reaper output");
    assert!(first.status.success(), "first reaper failed: {first:?}");
    assert!(second.status.success(), "second reaper failed: {second:?}");
    let reaped = [first.stdout, second.stdout]
        .into_iter()
        .filter(|stdout| stdout == b"BGJOB_REAPED=1\n")
        .count();
    assert_eq!(reaped, 1, "concurrent reapers did not elect one owner");
    assert_group_gone(entry.child.pgid, "concurrent recovery");
    assert!(
        !row.exists(),
        "concurrent recovery retained the registry row"
    );
}

#[test]
fn status_reports_a_live_registry_row_and_rejects_unsafe_steps() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("status-check");
    let stdout = start(
        &sandbox,
        "status-check",
        &tmpdir,
        "60",
        std::process::id().try_into().expect("pid"),
        &["/bin/sh", "-c", "while true; do sleep 1; done"],
    );
    assert!(started_pgid(&stdout, "status-check") > 0);
    let row = registry_row(&sandbox, "status-check");

    let reported = String::from_utf8(
        sandbox
            .larch()
            .args(["bgjob", "status"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .expect("utf8 status stdout");
    assert!(
        reported.contains("BGJOB_STATUS=REGISTRY STEP=status-check"),
        "{reported:?}"
    );

    for step in ["../bad", "bad/step", "bad\\step", "BAD"] {
        sandbox
            .larch()
            .args(["bgjob", "start", "--step", step])
            .arg("--tmpdir")
            .arg(&tmpdir)
            .args(["--budget-s", "1", "--", "/bin/echo", "hi"])
            .assert()
            .code(2)
            .stdout(predicates::str::starts_with("BGJOB_ERROR="));
    }

    let entry = read_entry(&row).expect("registry entry");
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(entry.daemon.pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill daemon");
    let recovered = wait_until_settled(&sandbox, "status-check", &tmpdir);
    assert!(recovered.contains("BGJOB_STATUS=DEAD"), "{recovered:?}");
    assert!(
        !pid_is_live(entry.child.pid),
        "recovery left status child alive"
    );
    assert!(!row.exists(), "recovery retained status registry row");
}

#[test]
fn the_registry_row_records_the_named_clone_path_or_the_launch_directory() {
    let sandbox = Sandbox::new();
    let launch_dir = sandbox.session("launch-dir");
    let step_dir = sandbox.session("step-dir");
    let owner_pid = std::process::id().to_string();
    for (step, clone_path) in [("named-clone", Some(&step_dir)), ("launch-clone", None)] {
        let tmpdir = sandbox.session(step);
        let mut command = sandbox.larch();
        command
            .current_dir(&launch_dir)
            .args(["bgjob", "start", "--step", step])
            .arg("--tmpdir")
            .arg(&tmpdir)
            .args(["--budget-s", "20", "--owner-pid", &owner_pid]);
        if let Some(path) = clone_path {
            command.arg("--clone-path").arg(path);
        }
        let output = command
            .args(["--", "/bin/sh", "-c", "sleep 2"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let stdout = String::from_utf8(output).expect("utf8 start stdout");
        assert!(started_pgid(&stdout, step) > 0);

        let entry = read_entry(&registry_row(&sandbox, step)).expect("registry entry");
        let expected = clone_path.unwrap_or(&launch_dir).canonicalize().expect("canonical dir");
        assert_eq!(entry.clone_path, expected, "CLONE_PATH of {step}");

        let settled = wait_until_settled(&sandbox, step, &tmpdir);
        assert!(settled.contains("BGJOB_STATUS=DONE"), "{settled:?}");
    }
}

/// The identity a PID's earlier process would have left behind.
fn with_another_birth(mut identity: RecordedProcessIdentity) -> RecordedProcessIdentity {
    identity.birth_identity = Some(match identity.birth_identity.expect("birth identity") {
        ProcessBirthIdentity::Darwin {
            seconds,
            microseconds,
        } => ProcessBirthIdentity::Darwin {
            seconds,
            microseconds: (microseconds + 1) % 1_000_000,
        },
        ProcessBirthIdentity::Linux {
            boot_id,
            start_ticks,
        } => ProcessBirthIdentity::Linux {
            boot_id,
            start_ticks: start_ticks.saturating_add(1),
        },
    });
    identity
}

#[test]
fn reap_retains_an_expired_row_when_its_child_birth_identity_is_stale() {
    let mut sandbox = Sandbox::new();
    let tmpdir = sandbox.session("reap-recycled");
    let log_dir = tmpdir.join("bgjob");
    fs::create_dir_all(&log_dir).expect("bgjob dir");
    let host = SystemProcessIdentityHost::new();
    let daemon_pid = sandbox.sleeper();
    let recycled_pid = sandbox.sleeper();
    let capture = |pid: i32| -> RecordedProcessIdentity {
        let deadline = Instant::now() + DEADLINE;
        loop {
            if let Some(identity) = read_process_identity(&host, pid, "") {
                return identity;
            }
            assert!(Instant::now() < deadline, "no identity for pid {pid}");
            sleep(POLL);
        }
    };
    let stale_child = with_another_birth(capture(recycled_pid));
    let stale_daemon = with_another_birth(capture(daemon_pid));

    let entry = RegistryEntry {
        step: "reap-recycled".to_owned(),
        run_id: "reap-run".to_owned(),
        tmpdir,
        log_dir: log_dir.clone(),
        clone_path: std::env::current_dir().expect("cwd"),
        daemon: stale_daemon,
        child: stale_child,
        child_allows_exec: false,
        owner: None,
        start_epoch: epoch_now() - 10,
        heartbeat_epoch: epoch_now() - 10,
        budget_s: 1,
        teardown_grace_ms: None,
        stdout_log: log_dir.join("reap-recycled.stdout.log"),
        stderr_log: log_dir.join("reap-recycled.stderr.log"),
        result_env: log_dir.join("reap-recycled.result.env"),
        recovery_inputs_recorded: false,
        merge_result_env: None,
        terminal_stdout_key: None,
        sentinel_paths: Vec::new(),
    };
    for log in [&entry.stdout_log, &entry.stderr_log] {
        fs::write(log, "").expect("log file");
    }
    let row = write_entry_at(&entry, Some(&sandbox.registry())).expect("registry row");

    sandbox
        .larch()
        .args(["bgjob", "reap"])
        .assert()
        .code(2)
        .stdout(predicates::str::contains("BGJOB_RECOVERY_FAILED=1\n"));

    assert!(row.exists(), "reap discarded an unrecoverable registry row");
    assert!(
        pid_is_live(recycled_pid),
        "reap signalled the recycled pid {recycled_pid}"
    );
    let diagnostic = fs::read_to_string(&entry.stderr_log).expect("teardown diagnostic");
    assert!(
        diagnostic.contains("BGJOB_TEARDOWN_REASON=process-birth-identity-mismatch"),
        "reap did not retain a useful stale-identity diagnostic: {diagnostic:?}"
    );
    let waited = wait_with_run_id(&sandbox, "reap-recycled", &entry.tmpdir, "reap-run");
    assert!(waited.contains("BGJOB_STATUS=WAIT"), "{waited:?}");
    assert!(waited.contains("BGJOB_RECOVERY=retryable"), "{waited:?}");
    assert!(
        !waited.contains("BGJOB_STATUS=DEAD"),
        "unproven recovery became terminal: {waited:?}"
    );

    fs::write(
        &entry.result_env,
        "BGJOB_RC=0\nBGJOB_ELAPSED_S=0\nSTEP=reap-recycled\n",
    )
    .expect("completed envelope");
    sandbox
        .larch()
        .args(["bgjob", "reap"])
        .assert()
        .code(2)
        .stdout(predicates::str::contains("BGJOB_RECOVERY_FAILED=1\n"));
    assert!(
        row.exists(),
        "reap discarded a completed row without proving its group absent"
    );
}

#[test]
fn a_cancelled_wait_leaves_the_daemon_and_its_result_intact() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("cancel-wait");
    let stdout = start(
        &sandbox,
        "cancel-wait",
        &tmpdir,
        "60",
        std::process::id().try_into().expect("pid"),
        &["/bin/sh", "-c", "sleep 2"],
    );
    assert!(started_pgid(&stdout, "cancel-wait") > 0);
    let row = registry_row(&sandbox, "cancel-wait");

    let mut waiter = Command::new(assert_cmd::cargo::cargo_bin("larch"))
        .args(["bgjob", "wait", "--step", "cancel-wait"])
        .arg("--tmpdir")
        .arg(&tmpdir)
        .args(["--max-wait-s", "200", "--poll-interval-s", "0.1"])
        .env("LARCH_BGJOB_REGISTRY_ROOT", sandbox.registry())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("wait process");
    sleep(POLL);
    waiter.kill().expect("cancel the wait");
    waiter.wait().expect("reap the cancelled wait");

    // The daemon owns completion, so the cancelled wait leaves no partial
    // result behind and the next wait still observes the whole envelope.
    let settled = wait_until_settled(&sandbox, "cancel-wait", &tmpdir);
    assert!(settled.contains("BGJOB_STATUS=DONE"), "{settled:?}");
    assert!(settled.contains("BGJOB_RC=0"), "{settled:?}");
    let result =
        fs::read_to_string(tmpdir.join("bgjob/cancel-wait.result.env")).expect("result env");
    assert!(result.ends_with("STEP=cancel-wait\n"), "{result:?}");
    assert!(
        !row.exists(),
        "the finished daemon left its registry row behind"
    );
}
