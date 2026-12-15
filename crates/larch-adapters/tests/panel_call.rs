//! Fake-CLI coverage for one review panel call (#9177, acceptance 7 to 9).

use larch_adapters::{
    process::TokioProcessRunner,
    runtime::{Cancellation, LarchRuntime},
    vendor_reviewers::{PanelCall, run_panel_call},
};
use larch_core::{
    ChildEnvironment,
    implement_epic::{
        panel_pins::Cli,
        settings::{ProbeLimits, cli_limits},
    },
    reviewer_panel::{Outcome, PanelUsage},
};
use std::{
    ffi::OsString,
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, Instant},
};

const TURN: &str = r#"{"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":4,"output_tokens":3}}"#;

fn fake(bin: &Path, body: &str) {
    fs::create_dir_all(bin).expect("bin");
    let path = bin.join("codex");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write fake");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

fn limits(seconds: &str, grace: &str) -> ProbeLimits {
    cli_limits(|key| match key {
        "LARCH_IMPLEMENT_EPIC_CLI_SECONDS" => Some(seconds.to_owned()),
        "LARCH_IMPLEMENT_EPIC_GRACE_SECONDS" => Some(grace.to_owned()),
        _ => None,
    })
    .expect("limits")
}

fn alive(pid_file: &Path) -> bool {
    let Ok(text) = fs::read_to_string(pid_file) else {
        return false;
    };
    let pid: i32 = text.trim().parse().expect("pid");
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

fn call(dir: &Path, limits: &ProbeLimits, cancellation: &Cancellation) -> (larch_adapters::vendor_reviewers::PanelCallResult, Duration) {
    let bin = dir.join("bin");
    let decoy = dir.join("decoy");
    fake(&decoy, "echo decoy reached >&2; exit 9");
    let out = dir.join("out");
    fs::create_dir_all(&out).expect("out");
    let path = format!("{}:{}:/usr/bin:/bin", bin.display(), decoy.display());
    let environment = [(ChildEnvironment::Path, OsString::from(path))];
    let request = PanelCall {
        cli: Cli::Codex,
        model: "gpt-5.5",
        effort: "high",
        workdir: dir,
        prompt: "review",
        session: None,
        limits,
        output_dir: &out,
        environment: &environment,
        codex_env_key: false,
        codex_baseline: PanelUsage::default(),
    };
    let runtime = LarchRuntime::current_thread().expect("runtime");
    let runner = TokioProcessRunner::default();
    let started = Instant::now();
    let result = runtime
        .block_on(run_panel_call(&runner, &request, cancellation))
        .expect("call runs");
    (result, started.elapsed())
}

fn wait_gone(pid_file: &Path) -> bool {
    for _ in 0..50 {
        if !alive(pid_file) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn answered_call_ends_with_its_cli() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    let body = format!(
        r#"while [ $# -gt 0 ]; do [ "$1" = --output-last-message ] && out="$2"; shift; done
cat >/dev/null
printf 'the answer\n' > "$out"
echo '{{"type":"thread.started","thread_id":"0199a213-81c0-7800-8aa1-bbab2a035a53"}}'
echo '{TURN}'
echo '{TURN}'"#
    );
    fake(&dir.join("bin"), &body);
    let (result, elapsed) = call(&dir, &limits("30", "0.2"), &Cancellation::new());
    assert_eq!(result.outcome, Outcome::Answered);
    assert_eq!(result.answer, "the answer");
    assert_eq!(result.session_id.as_deref(), Some("0199a213-81c0-7800-8aa1-bbab2a035a53"));
    assert_eq!((result.usage.input, result.usage.cache_read, result.usage.output), (12, 8, 6));
    assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
    assert!(dir.join("out/call.stdout").is_file());
}

#[test]
fn timed_out_call_kills_its_tree() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    let body = format!(
        "trap '' TERM\nsh -c 'trap \"\" TERM; sleep 30' &\necho $! > {child}\necho $$ > {parent}\nsleep 30",
        child = dir.join("child.pid").display(),
        parent = dir.join("parent.pid").display(),
    );
    fake(&dir.join("bin"), &body);
    let (result, elapsed) = call(&dir, &limits("0.5", "0.2"), &Cancellation::new());
    assert_eq!(result.outcome.reason(), "timed out after 0.5s");
    assert!(elapsed < Duration::from_secs(10), "took {elapsed:?}");
    assert!(wait_gone(&dir.join("parent.pid")), "the CLI lives");
    assert!(wait_gone(&dir.join("child.pid")), "its child lives");
}

#[test]
fn stopped_call_counts_reported_turns_and_kills_its_tree() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    let body = format!(
        "trap 'sleep 30 & echo $! > {late}' TERM\nsleep 30 &\necho $! > {child}\necho $$ > {parent}\necho '{TURN}'\nwhile :; do sleep 1; done",
        late = dir.join("late.pid").display(),
        child = dir.join("child.pid").display(),
        parent = dir.join("parent.pid").display(),
    );
    fake(&dir.join("bin"), &body);
    let cancellation = Cancellation::new();
    let stopper = cancellation.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        stopper.cancel();
    });
    let (result, _elapsed) = call(&dir, &limits("30", "0.5"), &cancellation);
    assert_eq!(result.outcome, Outcome::Stopped);
    assert_eq!((result.usage.input, result.usage.output), (6, 3));
    for pid in ["parent.pid", "child.pid", "late.pid"] {
        assert!(wait_gone(&dir.join(pid)), "{pid} lives");
    }
}
