//! `larch implement-epic record` and `stop-jobs` (#9174) against real
//! `bgjob` jobs: each job left running in the step directory is stopped by
//! its registry entry, one that ignores TERM is killed after the grace, one
//! that ended is left with no line, and another step's job is untouched
//! until the sweep. A refused hand-back stops them too. The step's review
//! files are written first, so the `reviewed` gate (#9191) lets `agreed` in.
#![cfg(unix)]

use crate::implement_epic_installation::hold_run;
use assert_cmd::Command as AssertCommand;
use std::{
    fs,
    path::PathBuf,
    thread::sleep,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const GRACE_S: u64 = 2;

/// A protocol-2 run with steps `s4` in review at PR 51 and `s5` todo, and a
/// private bgjob registry.
struct Sandbox {
    root: TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let sandbox = Self {
            root: TempDir::new().expect("sandbox"),
        };
        let run = sandbox.run();
        fs::create_dir_all(run.join("steps/s4")).expect("s4");
        fs::create_dir_all(run.join("steps/s5")).expect("s5");
        fs::create_dir_all(sandbox.path("registry")).expect("registry");
        fs::create_dir_all(sandbox.path("home")).expect("home");
        fs::write(run.join("epic"), "a/app#1\n").expect("epic");
        fs::write(run.join("session"), "1 20260101T000000Z\n").expect("session");
        fs::write(run.join("protocol"), "2\n").expect("protocol");
        fs::write(run.join("running"), "s4\n").expect("running");
        let header = "step\tkind\tissue\tblocked_by\tmerge_after\tstate\tmr\thead\treview\trounds\tblocking\tother\tcapped\tred_after\tnote\tdecided_alone";
        let state = format!(
            "{header}\ns4\tissue\ta/app#4\t-\t-\treview\ta/app#51\t{HEAD}\t-\t1\t0\t0\t0\t0\t-\t0\ns5\tissue\ta/app#5\t-\t-\ttodo\t-\t-\t-\t0\t0\t0\t0\t0\t-\t0\n"
        );
        fs::write(run.join("state.tsv"), state).expect("state");
        hold_run(sandbox.root.path(), "a/app#1");
        sandbox
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn run(&self) -> PathBuf {
        self.path("run")
    }

    /// A step directory, resolved as `bgjob start` needs it.
    fn step(&self, name: &str) -> PathBuf {
        fs::canonicalize(self.run().join("steps").join(name)).expect("step dir")
    }

    fn larch(&self) -> AssertCommand {
        let mut command = AssertCommand::cargo_bin("larch").expect("larch binary");
        command
            .env("HOME", self.path("home"))
            .env("CLAUDE_PLUGIN_ROOT", self.path("plugin"))
            .env("LARCH_BGJOB_REGISTRY_ROOT", self.path("registry"))
            .env("LARCH_TEST_BGJOB_DAEMON_POLL_INTERVAL_S", "0.1")
            .env("LARCH_TEST_BGJOB_OWNER_GRACE_S", "0.2")
            .env("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", GRACE_S.to_string())
            .env("LARCH_IMPLEMENT_EPIC_PROTOCOL", "2")
            .env_remove("IMPLEMENT_TMPDIR")
            .env_remove("LARCH_BGJOB_OWNER_PID")
            .env_remove("LARCH_CLAUDE_PID")
            .env_remove("CLAUDE_PID")
            .env_remove("LARCH_RUN_ID");
        command
    }

    /// Start `command` as the bgjob `job` under `step`'s directory and give
    /// its worker's process group.
    fn start(&self, step: &str, job: &str, command: &[&str]) -> i32 {
        let output = self
            .larch()
            .args(["bgjob", "start", "--step", job, "--tmpdir"])
            .arg(self.step(step))
            .args(["--budget-s", "300", "--owner-pid"])
            .arg(std::process::id().to_string())
            .arg("--")
            .args(command)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let stdout = String::from_utf8(output).expect("utf8");
        stdout
            .trim()
            .rsplit_once("PGID=")
            .and_then(|(_, pgid)| pgid.parse().ok())
            .unwrap_or_else(|| panic!("no PGID in {stdout:?}"))
    }

    fn verb(&self, arguments: &[&str]) -> Vec<String> {
        let output = self
            .larch()
            .args(["implement-epic"])
            .args(arguments)
            .arg("--run")
            .arg(self.run())
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        String::from_utf8(output)
            .expect("utf8")
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// A verb that exits 1: its stdout lines and its stderr.
    fn refused(&self, arguments: &[&str]) -> (Vec<String>, String) {
        let output = self
            .larch()
            .args(["implement-epic"])
            .args(arguments)
            .arg("--run")
            .arg(self.run())
            .assert()
            .code(1)
            .get_output()
            .clone();
        let stdout = String::from_utf8(output.stdout).expect("utf8");
        (
            stdout.lines().map(str::to_owned).collect(),
            String::from_utf8(output.stderr).expect("utf8"),
        )
    }

    /// A review of `step` at [`HEAD`] that the `reviewed` gate (#9191)
    /// passes before `agreed`: codex's first review, which found nothing, its
    /// triage, its session, and the compiled list.
    fn reviewed(&self, step: &str) {
        let dir = self.run().join("steps").join(step);
        for (name, text) in [
            (
                "findings-1-codex.md",
                format!("heads: {HEAD}\n\nresult: none\n"),
            ),
            (
                "triage-1.md",
                format!("heads: {HEAD}\nreviewers: codex\n"),
            ),
            ("findings-1.md", format!("heads: {HEAD}\n")),
            ("session-codex.md", "thread-0123456789\n".to_owned()),
        ] {
            fs::write(dir.join(name), text).expect("review file");
        }
    }

    fn step_log(&self, step: &str) -> String {
        fs::read_to_string(self.run().join("steps").join(step).join("log.md")).unwrap_or_default()
    }
}

/// Whether any process is in group `pgid`.
fn group_alive(pgid: i32) -> bool {
    nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pgid), None).is_ok()
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        sleep(Duration::from_millis(100));
    }
}

/// Acceptance 5 and 6: stopped at the record, killed after the grace, an
/// ended job with no line, another step's job untouched until the sweep,
/// and a sweep with nothing to stop prints nothing.
#[test]
fn jobs_left_running_are_stopped_at_the_record_and_by_the_sweep() {
    let sandbox = Sandbox::new();
    let sleeper = sandbox.start("s4", "sleeper", &["/bin/sleep", "120"]);
    let stubborn = sandbox.start(
        "s4",
        "stubborn",
        &["/bin/sh", "-c", "trap '' TERM; sleep 120"],
    );
    let ended = sandbox.start("s4", "ended", &["/bin/sh", "-c", "exit 0"]);
    let other = sandbox.start("s5", "other", &["/bin/sleep", "120"]);
    wait_until("the ended job's end", || !group_alive(ended));

    let handback = format!(
        "step: s4\nverdict: agreed\nmr: a/app#51\nhead: {HEAD}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: moderate the parser\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n"
    );
    fs::write(sandbox.run().join("steps/s4/handback.md"), handback).expect("handback");
    sandbox.reviewed("s4");
    let started = Instant::now();
    let lines = sandbox.verb(&["record", "--step", "s4"]);
    assert!(
        started.elapsed() >= Duration::from_secs(GRACE_S),
        "the stubborn job was killed before its grace"
    );
    assert_eq!(lines[0], "next agreed");
    let mut stopped = lines[1..].to_vec();
    stopped.sort();
    assert_eq!(stopped, ["stopped s4 sleeper", "stopped s4 stubborn"]);
    wait_until("the sleeper's end", || !group_alive(sleeper));
    wait_until("the stubborn job's end", || !group_alive(stubborn));
    assert!(group_alive(other), "another step's job was stopped");
    let log = sandbox.step_log("s4");
    for job in ["sleeper", "stubborn"] {
        assert!(
            log.contains(&format!(" note: stopped {job}: left running at the hand-back")),
            "{log}"
        );
    }
    assert!(!log.contains("stopped ended"), "{log}");

    // The replay stops nothing and prints its line alone.
    let replay = sandbox.verb(&["record", "--step", "s4"]);
    assert_eq!(replay.len(), 1, "{replay:?}");

    // The sweep: every step, then nothing left. It logs its own reason,
    // not the hand-back's (#9409).
    assert_eq!(sandbox.verb(&["stop-jobs"]), ["stopped s5 other"]);
    wait_until("the other job's end", || !group_alive(other));
    let swept = sandbox.step_log("s5");
    assert!(
        swept.contains(" note: stopped other: left running when the session ended"),
        "{swept}"
    );
    assert!(!swept.contains("at the hand-back"), "{swept}");
    assert_eq!(sandbox.verb(&["stop-jobs"]), Vec::<String>::new());
    assert_eq!(sandbox.verb(&["stop-jobs", "--step", "s4"]), Vec::<String>::new());
}

/// A refused hand-back still means the owner has returned: its jobs are
/// stopped, their lines on stdout before the refusal on stderr.
#[test]
fn jobs_left_running_are_stopped_at_a_refused_record() {
    let sandbox = Sandbox::new();
    let sleeper = sandbox.start("s5", "sleeper", &["/bin/sleep", "120"]);
    let handback = format!(
        "step: s5\nverdict: agreed\nmr: a/app#52\nhead: {HEAD}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: moderate the parser\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n"
    );
    fs::write(sandbox.run().join("steps/s5/handback.md"), handback).expect("handback");
    let (stopped, refusal) = sandbox.refused(&["record", "--step", "s5"]);
    assert_eq!(stopped, ["stopped s5 sleeper"]);
    assert_eq!(refusal.trim(), "refused `s5` cannot review from todo");
    wait_until("the sleeper's end", || !group_alive(sleeper));
    assert!(
        sandbox
            .step_log("s5")
            .contains(" note: stopped sleeper: left running at the hand-back")
    );
    assert_eq!(sandbox.verb(&["stop-jobs"]), Vec::<String>::new());
}

/// The sweep accounts for a reviewer's CLI in a process group of its own
/// (#9775), also by a row that records no stop grace, as an older larch wrote
/// it: the wrapper ends at the TERM, the CLI at the KILL.
#[test]
fn the_sweep_ends_a_group_the_wrapper_left_behind() {
    let sandbox = Sandbox::new();
    let file = sandbox.path("nested");
    let script = r#"perl -e 'setpgrp(0, 0); $SIG{TERM} = "IGNORE"; open(F, ">", $ARGV[0]); print F "$$\n"; close(F); sleep 120' "$0" & wait"#;
    let path = file.to_str().expect("utf8 path");
    let worker = sandbox.start("s4", "cli", &["/bin/sh", "-c", script, path]);
    let read = || fs::read_to_string(&file).unwrap_or_default();
    wait_until("the nested child", || read().ends_with('\n'));
    let nested: i32 = read().trim().parse().expect("PID");
    assert_ne!(nested, worker);
    let row = fs::read_dir(sandbox.path("registry"))
        .expect("registry")
        .filter_map(Result::ok)
        .find(|entry| entry.file_name().to_string_lossy().ends_with("-cli.env"))
        .expect("registry row");
    let row = fs::read_to_string(row.path()).expect("row");
    assert!(!row.contains("TEARDOWN_GRACE_MS"), "{row}");

    let started = Instant::now();
    assert_eq!(sandbox.verb(&["stop-jobs"]), ["stopped s4 cli"]);
    assert!(started.elapsed() >= Duration::from_secs(GRACE_S));
    assert!(!group_alive(nested) && !group_alive(worker));
}
