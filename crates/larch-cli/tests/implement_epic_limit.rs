//! The stderr of `loop-start` and `start-run` when they refuse `--limit`, of
//! `loop-end` when it refuses (#9795), and of `migrate` when it refuses (#9393): `emit` prints `refused` once,
//! before the reason.

use assert_cmd::Command as AssertCommand;
use tempfile::TempDir;

const EPIC: &str = "a/app#1";

/// Run `larch implement-epic <args>` in a new sandbox with no git checkout;
/// the exit code, stdout and stderr.
fn run(args: &[&str]) -> (Option<i32>, String, String) {
    run_in(&TempDir::new().expect("sandbox"), args)
}

/// Run `larch implement-epic <args>` in `sandbox`, its scratch directory.
fn run_in(sandbox: &TempDir, args: &[&str]) -> (Option<i32>, String, String) {
    let root = sandbox.path().display().to_string();
    let args = [args, &["--scratch", &root, "--epic", EPIC]].concat();
    run_alone(sandbox, &args)
}

/// Run `larch implement-epic <args>` in `sandbox`, with no other argument.
fn run_alone(sandbox: &TempDir, args: &[&str]) -> (Option<i32>, String, String) {
    let root = sandbox.path().display().to_string();
    let output = AssertCommand::cargo_bin("larch")
        .expect("larch binary")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &root)
        .env("TMPDIR", &root)
        .env("CLAUDE_PLUGIN_ROOT", &root)
        .current_dir(sandbox.path())
        .arg("implement-epic")
        .args(args)
        .output()
        .expect("run larch");
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn loop_start_refuses_a_limit_that_is_no_count_once() {
    assert_eq!(
        run(&["loop-start", "--limit", "two"]),
        (
            Some(1),
            "terminal\tlifecycle-failure\n".to_owned(),
            "refused --limit is two: want a number of steps, 1 or more\n".to_owned()
        )
    );
}

/// #9795: a refused `loop-end` ends the driver's invocation, so it names the
/// terminal command on stdout and says why on stderr.
#[test]
fn loop_end_refused_names_the_terminal_command() {
    let sandbox = TempDir::new().expect("sandbox");
    let looped = sandbox.path().join("loop");
    std::fs::create_dir(&looped).expect("loop");
    for (name, text) in [
        ("epic", "a/app#1\n"),
        ("protocol", "2\n"),
        ("sessions.tsv", "junk\n"),
    ] {
        std::fs::write(looped.join(name), text).expect("loop file");
    }
    let dir = looped.display().to_string();
    let (code, stdout, stderr) = run_alone(&sandbox, &["loop-end", "--loop", &dir]);
    assert_eq!(
        (code, stdout.as_str()),
        (Some(1), "terminal\tlifecycle-failure\n")
    );
    assert!(
        stderr.starts_with("refused ") && stderr.lines().count() == 1,
        "{stderr}"
    );
}

#[test]
fn start_run_refuses_a_limit_under_protocol_one_once() {
    // #9212: `start-run` without `--protocol 2` is refused whole.
    let (code, stdout, stderr) = run(&[
        "start-run",
        "--session",
        "1",
        "--limit",
        "2/20260102T030405Z",
    ]);
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(
        stderr.starts_with("refused protocol 1 was removed in larch ")
            && stderr.ends_with(
                ": hand back, record and checkpoint; the next /implement-epic migrates the epic\n"
            )
            && stderr.lines().count() == 1,
        "{stderr}"
    );
}

#[test]
fn start_run_refuses_a_limit_of_another_form_once() {
    assert_eq!(
        run(&[
            "start-run",
            "--session",
            "1",
            "--protocol",
            "2",
            "--limit",
            "2"
        ]),
        (
            Some(1),
            String::new(),
            "refused --limit is 2: want <n>/<since>\n".to_owned()
        )
    );
}

#[test]
fn migrate_refuses_a_running_version_58_loop_once() {
    let sandbox = TempDir::new().expect("sandbox");
    let old = sandbox.path().join("implement-epic").join("loop-a-app-1");
    std::fs::create_dir_all(&old).expect("old loop");
    std::fs::write(old.join("epic"), format!("{EPIC}\n")).expect("epic");
    // A session started and not handed back: the loop still runs.
    std::fs::write(old.join("sessions"), "1\n").expect("sessions");
    assert_eq!(
        run_in(&sandbox, &["migrate"]),
        (
            Some(1),
            String::new(),
            format!("refused migration: the version-58 loop of {EPIC} is still running\n")
        )
    );
}
