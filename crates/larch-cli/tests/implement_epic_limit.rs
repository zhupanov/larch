//! The stderr of `loop-start` and `start-run` when they refuse `--limit`
//! (#9393): `emit` prints `refused` once, before the reason.

use assert_cmd::Command as AssertCommand;
use tempfile::TempDir;

const EPIC: &str = "a/app#1";

/// Run `larch implement-epic <args>` in a sandbox with no git checkout; the
/// exit code, stdout and stderr.
fn run(args: &[&str]) -> (Option<i32>, String, String) {
    let sandbox = TempDir::new().expect("sandbox");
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
        .args(["--scratch", &root, "--epic", EPIC])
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
            String::new(),
            "refused --limit is two: want a number of steps, 1 or more\n".to_owned()
        )
    );
}

#[test]
fn start_run_refuses_a_limit_under_protocol_one_once() {
    assert_eq!(
        run(&["start-run", "--session", "1", "--limit", "2/20260102T030405Z"]),
        (
            Some(1),
            String::new(),
            "refused --limit needs protocol 2\n".to_owned()
        )
    );
}

#[test]
fn start_run_refuses_a_limit_of_another_form_once() {
    assert_eq!(
        run(&["start-run", "--session", "1", "--protocol", "2", "--limit", "2"]),
        (
            Some(1),
            String::new(),
            "refused --limit is 2: want <n>/<since>\n".to_owned()
        )
    );
}
