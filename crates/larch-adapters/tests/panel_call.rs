//! Fake-CLI coverage for one review panel call (#9177, acceptance 7 to 9),
//! and the installed Cursor's ask-mode resume (acceptance 10).

use larch_adapters::{
    process::TokioProcessRunner,
    runtime::{Cancellation, LarchRuntime},
    vendor_reviewers::{PanelCall, PanelCallResult, run_panel_call},
};
use larch_core::{
    ChildEnvironment, CursorCredential, ExternalProcessRunner, ExternalProgram, GitCliOperation,
    KvDocument, ParseOptions, ProcessRequest, VendorSessionHandle, cursor_child_environment,
    implement_epic::{
        panel_pins::Cli,
        settings::{ProbeLimits, cli_limits},
    },
    reviewer_panel::{NO_ANSWER_TEXT, Outcome, PanelUsage},
};
use larch_test_support::{run_to_limit, run_without_time, write_program};
use std::{
    ffi::OsString,
    fs,
    num::NonZeroUsize,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const TURN: &str = r#"{"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":4,"output_tokens":3}}"#;
const CHAT: &str = "62455177-16ee-4324-b2cf-32e9af7a640a";
const THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";

fn fake(bin: &Path, name: &str, body: &str) {
    fs::create_dir_all(bin).expect("bin");
    write_program(&bin.join(name), &format!("#!/bin/sh\n{body}\n"));
}

fn limits(seconds: &str, grace: &str) -> ProbeLimits {
    cli_limits(|key| match key {
        "LARCH_IMPLEMENT_EPIC_CLI_SECONDS" => Some(seconds.to_owned()),
        "LARCH_IMPLEMENT_EPIC_GRACE_SECONDS" => Some(grace.to_owned()),
        _ => None,
    })
    .expect("limits")
}

/// The process id a fake wrote to `pid_file`, once its whole line is there.
fn recorded(pid_file: &Path) -> Option<i32> {
    let text = fs::read_to_string(pid_file).ok()?;
    text.strip_suffix('\n')?.parse().ok()
}

/// Whether the process recorded in `pid_file` runs. A process that was never
/// recorded is no dead one.
fn alive(pid_file: &Path) -> bool {
    let pid = recorded(pid_file)
        .unwrap_or_else(|| panic!("no process recorded in {}", pid_file.display()));
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

/// One call of the fake `cli` in `dir/bin`, with a decoy of it behind.
fn call(
    dir: &Path,
    cli: Cli,
    limits: &ProbeLimits,
    cancellation: &Cancellation,
) -> (PanelCallResult, Duration) {
    call_with(dir, cli, None, None, limits, cancellation)
}

/// [`call`] with the effort (the pinned one when `None`) and the session to
/// resume.
fn call_with(
    dir: &Path,
    cli: Cli,
    effort: Option<&str>,
    session: Option<&VendorSessionHandle>,
    limits: &ProbeLimits,
    cancellation: &Cancellation,
) -> (PanelCallResult, Duration) {
    call_by(dir, cli, effort, session, limits, |request| {
        run(request, cancellation)
    })
}

/// [`call_with`], its request made by `make`.
fn call_by<T>(
    dir: &Path,
    cli: Cli,
    effort: Option<&str>,
    session: Option<&VendorSessionHandle>,
    limits: &ProbeLimits,
    make: impl FnOnce(&PanelCall<'_>) -> T,
) -> T {
    let (name, model, pinned) = match cli {
        Cli::Codex => ("codex", "gpt-5.5", "high"),
        Cli::Cursor => ("cursor", "composer-2.5", "-"),
        _ => ("claude", "claude-opus-4-7", "high"),
    };
    let bin = dir.join("bin");
    let decoy = dir.join("decoy");
    fake(&decoy, name, "echo decoy reached >&2; exit 9");
    let out = dir.join("out");
    fs::create_dir_all(&out).expect("out");
    let path = format!("{}:{}:/usr/bin:/bin", bin.display(), decoy.display());
    let environment = [(ChildEnvironment::Path, OsString::from(path))];
    let request = PanelCall {
        cli,
        model,
        effort: effort.unwrap_or(pinned),
        workdir: dir,
        prompt: "review",
        session,
        limits,
        output_dir: &out,
        environment: &environment,
        codex_env_key: false,
        codex_route: larch_core::accounts::AccountRoute::Login,
        codex_baseline: PanelUsage::default(),
    };
    make(&request)
}

fn run(request: &PanelCall<'_>, cancellation: &Cancellation) -> (PanelCallResult, Duration) {
    let runtime = LarchRuntime::current_thread().expect("runtime");
    let runner = TokioProcessRunner::default();
    let started = Instant::now();
    let result = runtime
        .block_on(run_panel_call(&runner, request, cancellation))
        .expect("call runs");
    (result, started.elapsed())
}

/// The lines a fake wrote to `file`.
fn lines(file: &Path) -> Vec<String> {
    fs::read_to_string(file)
        .expect("recorded")
        .lines()
        .map(str::to_owned)
        .collect()
}

fn wait_gone(pid_file: &Path) -> bool {
    // Only ends a test that hangs. The system collects a killed process that
    // has lost its parent, which takes a while on a busy machine.
    let started = Instant::now();
    while alive(pid_file) {
        if started.elapsed() > Duration::from_secs(60) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// A fake Cursor: `create-chat` prints `created`; a resume of the chat in
/// ask mode prints `result`.
fn fake_cursor(dir: &Path, created: &str, result: &str) {
    let body = format!(
        r#"if [ "$2" = create-chat ]; then echo '{created}'; exit 0; fi
case " $* " in *" --resume {CHAT} --mode ask "*) ;; *) echo "bad argv: $*" >&2; exit 3;; esac
echo '{result}'"#
    );
    fake(&dir.join("bin"), "cursor", &body);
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
    fake(&dir.join("bin"), "codex", &body);
    let runner = TokioProcessRunner::default();
    let cancellation = Cancellation::new();
    // The CLI's exit alone ends the call: neither its time limit nor the grace
    // can pass, and no pause of larch's either.
    let result = call_by(&dir, Cli::Codex, None, None, &limits("30", "0.2"), |request| {
        run_without_time(run_panel_call(&runner, request, &cancellation))
    })
    .expect("call runs");
    assert_eq!(result.outcome, Outcome::Answered);
    assert_eq!(result.answer, "the answer");
    assert_eq!(
        result.session_id.as_deref(),
        Some("0199a213-81c0-7800-8aa1-bbab2a035a53")
    );
    assert_eq!(
        (
            result.usage.input,
            result.usage.cache_read,
            result.usage.output
        ),
        (12, 8, 6)
    );
    assert!(dir.join("out/call.stdout").is_file());
    assert!(!result.stdout_truncated);
}

#[test]
fn a_codex_stream_past_the_bound_says_its_usage_may_be_short() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    // Command output in item events passes the 4 MiB bound before the
    // turn.completed event.
    let body = format!(
        r#"while [ $# -gt 0 ]; do [ "$1" = --output-last-message ] && out="$2"; shift; done
cat >/dev/null
printf 'the answer\n' > "$out"
echo '{{"type":"thread.started","thread_id":"{THREAD}"}}'
head -c 5000000 /dev/zero | tr '\0' x
echo
echo '{TURN}'"#
    );
    fake(&dir.join("bin"), "codex", &body);
    let (result, _elapsed) = call(&dir, Cli::Codex, &limits("30", "0.2"), &Cancellation::new());
    assert_eq!(result.outcome, Outcome::Answered, "{result:?}");
    assert!(result.stdout_truncated);
    assert!(result.usage.is_zero());
}

#[test]
fn cursor_call_resumes_the_bare_chat_id_create_chat_prints() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    let result = format!(
        r#"{{"type":"result","subtype":"success","is_error":false,"result":"the answer","session_id":"{CHAT}","usage":{{"inputTokens":9,"outputTokens":2}}}}"#
    );
    fake_cursor(&dir, CHAT, &result);
    let (result, _elapsed) = call(&dir, Cli::Cursor, &limits("30", "0.2"), &Cancellation::new());
    assert_eq!(result.outcome, Outcome::Answered, "{result:?}");
    assert_eq!(result.answer, "the answer");
    assert_eq!(result.session_id.as_deref(), Some(CHAT));
    assert_eq!((result.usage.input, result.usage.output), (9, 2));
}

#[test]
fn answered_call_ends_what_its_cli_left_behind() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    // Like Cursor's worker-server: a child that ignores TERM, outlives the
    // CLI's exit 0 and holds none of its pipes.
    let body = format!(
        r#"if [ "$2" = create-chat ]; then echo '{CHAT}'; exit 0; fi
sh -c 'trap "" TERM; : > deaf; sleep 600' </dev/null >/dev/null 2>&1 &
echo $! > {left}
until [ -e deaf ]; do sleep 0.01; done
echo '{{"type":"result","subtype":"success","is_error":false,"result":"the answer","session_id":"{CHAT}"}}'"#,
        left = dir.join("left.pid").display(),
    );
    fake(&dir.join("bin"), "cursor", &body);
    let (result, elapsed) = call(&dir, Cli::Cursor, &limits("600", "0.2"), &Cancellation::new());
    assert_eq!(result.outcome, Outcome::Answered, "{result:?}");
    // Well before the child's sleep or the call's limit ends it.
    assert!(elapsed < Duration::from_secs(300), "took {elapsed:?}");
    assert!(wait_gone(&dir.join("left.pid")), "the left-behind child lives");
}

#[test]
fn a_left_behind_child_that_holds_a_pipe_never_times_out_an_answer() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    // A TERM-deaf child that keeps the CLI's standard output and error open.
    let body = format!(
        r#"if [ "$2" = create-chat ]; then echo '{CHAT}'; exit 0; fi
sh -c 'trap "" TERM; : > deaf; sleep 600' </dev/null &
echo $! > {left}
until [ -e deaf ]; do sleep 0.01; done
echo '{{"type":"result","subtype":"success","is_error":false,"result":"the answer","session_id":"{CHAT}"}}'"#,
        left = dir.join("left.pid").display(),
    );
    fake(&dir.join("bin"), "cursor", &body);
    let (result, elapsed) = call(&dir, Cli::Cursor, &limits("600", "0.2"), &Cancellation::new());
    assert_eq!(result.outcome, Outcome::Answered, "{result:?}");
    assert_eq!(result.answer, "the answer");
    // Well before the child's sleep or the call's limit ends it.
    assert!(elapsed < Duration::from_secs(300), "took {elapsed:?}");
    assert!(wait_gone(&dir.join("left.pid")), "the left-behind child lives");
}

#[test]
fn cursor_create_chat_that_prints_no_id_is_no_session() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    fake_cursor(&dir, "Loading", "unreached");
    let (result, _elapsed) = call(&dir, Cli::Cursor, &limits("30", "0.2"), &Cancellation::new());
    assert_eq!(result.outcome, Outcome::NoSession, "{result:?}");
    assert!(!dir.join("out/call.stdout").exists(), "the chat was resumed");
}

#[test]
fn an_empty_successful_answer_is_not_answered() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    // Seen from the installed Cursor: subtype success, tokens spent, no text.
    let result = format!(
        r#"{{"type":"result","subtype":"success","is_error":false,"result":"","session_id":"{CHAT}","usage":{{"inputTokens":888,"outputTokens":83}}}}"#
    );
    fake_cursor(&dir, CHAT, &result);
    let (result, _elapsed) = call(&dir, Cli::Cursor, &limits("30", "0.2"), &Cancellation::new());
    assert_eq!(
        result.outcome,
        Outcome::Failed {
            status: Some(0),
            detail: NO_ANSWER_TEXT.to_owned(),
        }
    );
    assert!(result.outcome.earns_retry());
    assert!(!result.outcome.starts_new_session());
    assert_eq!(result.session_id.as_deref(), Some(CHAT));
    assert_eq!((result.usage.input, result.usage.output), (888, 83));
}

#[test]
fn timed_out_call_kills_its_tree() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    let body = format!(
        "trap '' TERM\nsh -c 'trap \"\" TERM; sleep 600' &\necho $! > {child}\necho $$ > {parent}\nsleep 600",
        child = dir.join("child.pid").display(),
        parent = dir.join("parent.pid").display(),
    );
    fake(&dir.join("bin"), "codex", &body);
    let limits = limits("0.5", "0.2");
    let runner = TokioProcessRunner::default();
    let cancellation = Cancellation::new();
    let pids = ["parent.pid", "child.pid"].map(|name| dir.join(name));
    let started = Instant::now();
    // The limit passes once both processes are recorded, and not before.
    let result = call_by(&dir, Cli::Codex, None, None, &limits, |request| {
        run_to_limit(
            Duration::from_millis(500),
            move || pids.iter().all(|pid| recorded(pid).is_some()),
            run_panel_call(&runner, request, &cancellation),
        )
    })
    .expect("call runs");
    assert_eq!(result.outcome.reason(), "timed out after 0.5s");
    // Well before the sleeps end on their own.
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(300), "took {elapsed:?}");
    assert!(wait_gone(&dir.join("parent.pid")), "the CLI lives");
    assert!(wait_gone(&dir.join("child.pid")), "its child lives");
}

#[test]
fn stopped_call_counts_reported_turns_and_kills_its_tree() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    let reported = dir.join("reported");
    // The late child holds none of the CLI's pipes: one that did would be ended
    // at the call's time limit even when KILL had missed it.
    let body = format!(
        "trap 'sleep 600 </dev/null >/dev/null 2>&1 & echo $! > {late}' TERM\nsleep 600 &\necho $! > {child}\necho $$ > {parent}\necho '{TURN}'\n: > {reported}\nwhile :; do sleep 1; done",
        late = dir.join("late.pid").display(),
        child = dir.join("child.pid").display(),
        parent = dir.join("parent.pid").display(),
        reported = reported.display(),
    );
    fake(&dir.join("bin"), "codex", &body);
    let limits = limits("30", "0.5");
    let runner = TokioProcessRunner::default();
    let cancellation = Cancellation::new();
    let stopper = cancellation.clone();
    let late = dir.join("late.pid");
    let started = Instant::now();
    // Stop once the fake has reported its turn. The grace between TERM and
    // KILL passes once the trap has recorded its late child, and not before.
    let result = call_by(&dir, Cli::Codex, None, None, &limits, |request| {
        run_to_limit(
            Duration::from_millis(500),
            move || {
                if reported.exists() {
                    stopper.cancel();
                }
                recorded(&late).is_some()
            },
            run_panel_call(&runner, request, &cancellation),
        )
    })
    .expect("call runs");
    assert_eq!(result.outcome, Outcome::Stopped);
    assert_eq!((result.usage.input, result.usage.output), (6, 3));
    for pid in ["parent.pid", "child.pid", "late.pid"] {
        assert!(wait_gone(&dir.join(pid)), "{pid} lives");
    }
    // Well before the late child's sleep ends on its own.
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(300), "took {elapsed:?}");
}

/// Ends the process recorded in the file, which no call ends.
struct Ends(PathBuf);

impl Drop for Ends {
    fn drop(&mut self) {
        if let Some(pid) = recorded(&self.0) {
            let pid = nix::unistd::Pid::from_raw(pid);
            let _ = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL);
        }
    }
}

/// A process outside the call's reach holds its output open for good. The turn
/// that was reported before the stop, or the time limit, counts all the same,
/// and the usage is said to be one that may be short.
#[test]
fn a_call_whose_output_stays_open_counts_its_reported_turns() {
    for stops in [true, false] {
        let temp = tempfile::tempdir().expect("temp");
        let dir = temp.path().canonicalize().expect("canonical");
        let holder = Ends(dir.join("holder.pid"));
        // Written once the holder has lost its parent, and so is out of reach.
        let apart = dir.join("apart.pid");
        let body = format!(
            "echo '{TURN}'\n/usr/bin/perl -MPOSIX -e 'fork and exit; POSIX::setsid() > 0 or die; open(F, \">{holder}\") or die; print F \"$$\\n\"; close F; sleep 600' </dev/null\nwhile ! test -s '{holder}'; do sleep 0.02; done\necho $$ >'{apart}'\nwhile :; do sleep 1; done",
            holder = holder.0.display(),
            apart = apart.display(),
        );
        fake(&dir.join("bin"), "codex", &body);
        let limits = limits("30", "0.05");
        let runner = TokioProcessRunner::default();
        let cancellation = Cancellation::new();
        let (stopper, pid) = (cancellation.clone(), apart);
        let result = call_by(&dir, Cli::Codex, None, None, &limits, |request| {
            run_to_limit(
                Duration::from_secs(30),
                move || {
                    let is_up = recorded(&pid).is_some();
                    if is_up && stops {
                        stopper.cancel();
                    }
                    is_up
                },
                run_panel_call(&runner, request, &cancellation),
            )
        })
        .expect("call runs");
        assert!(alive(&holder.0), "nothing held the output");
        assert_eq!(result.outcome == Outcome::Stopped, stops, "{result:?}");
        assert_eq!((result.usage.input, result.usage.output), (6, 3));
        assert!(!result.usage_whole, "{result:?}");
    }
}

#[test]
fn an_earlier_calls_last_message_is_never_this_calls_answer() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    fs::create_dir_all(dir.join("out")).expect("out");
    fs::write(dir.join("out/last-message.txt"), "a stale answer").expect("stale");
    // Ends well but writes no last message.
    let body = format!(
        r#"cat >/dev/null
echo '{{"type":"thread.started","thread_id":"{THREAD}"}}'
echo '{TURN}'"#
    );
    fake(&dir.join("bin"), "codex", &body);
    let (result, _elapsed) = call(&dir, Cli::Codex, &limits("30", "0.2"), &Cancellation::new());
    assert_eq!(
        result.outcome,
        Outcome::Failed {
            status: Some(0),
            detail: NO_ANSWER_TEXT.to_owned(),
        }
    );
    assert_eq!(result.answer, "");
}

/// A fake Codex that answers and reports thread `thread`.
fn fake_codex_answer(dir: &Path, thread: &str) {
    let body = format!(
        r#"while [ $# -gt 0 ]; do [ "$1" = --output-last-message ] && out="$2"; shift; done
cat >/dev/null
printf 'the answer\n' > "$out"
echo '{{"type":"thread.started","thread_id":"{thread}"}}'
echo '{TURN}'"#
    );
    fake(&dir.join("bin"), "codex", &body);
}

#[test]
fn a_codex_resume_that_reports_another_thread_is_other_session() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    fake_codex_answer(&dir, "0199a213-81c0-7800-8aa1-000000000000");
    let thread = VendorSessionHandle::create("codex", THREAD).expect("thread");
    let resume = |dir: &Path| {
        call_with(
            dir,
            Cli::Codex,
            None,
            Some(&thread),
            &limits("30", "0.2"),
            &Cancellation::new(),
        )
        .0
    };
    assert_eq!(resume(&dir).outcome, Outcome::OtherSession);
    // A resume that reports its own thread is answered.
    fake_codex_answer(&dir, THREAD);
    let same = resume(&dir);
    assert_eq!(same.outcome, Outcome::Answered, "{same:?}");
    assert_eq!(same.session_id.as_deref(), Some(THREAD));
}

/// A fake Codex that fails its turn the way `--json` mode does: the error on
/// standard output, nothing on standard error, exit 1.
fn fake_codex_turn_failed(dir: &Path, message: &str) {
    let body = format!(
        r#"cat >/dev/null
echo '{{"type":"item.completed","item":{{"id":"item_0","type":"error","message":"a config warning"}}}}'
echo '{{"type":"error","message":"{message}"}}'
echo '{{"type":"turn.failed","error":{{"message":"{message}"}}}}'
exit 1"#
    );
    fake(&dir.join("bin"), "codex", &body);
}

#[test]
fn a_codex_resume_that_hits_a_rate_limit_keeps_its_session() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    fake_codex_turn_failed(&dir, "exceeded retry limit, last status: 429 Too Many Requests");
    let thread = VendorSessionHandle::create("codex", THREAD).expect("thread");
    let (result, _elapsed) = call_with(
        &dir,
        Cli::Codex,
        None,
        Some(&thread),
        &limits("30", "0.2"),
        &Cancellation::new(),
    );
    assert_eq!(result.outcome, Outcome::RateLimited, "{result:?}");
    assert!(!result.outcome.starts_new_session());
}

/// #9794: only a Codex that never started a turn, or was turned away from it,
/// is proven to have spent nothing.
#[test]
fn a_failed_codex_call_spent_nothing_only_before_its_turn() {
    let started = r#"echo '{"type":"turn.started"}'"#;
    let limited = r#"echo '{"type":"turn.failed","error":{"message":"429 Too Many Requests"}}'"#;
    let zeros = r#"echo '{"type":"turn.completed","usage":{"input_tokens":0,"output_tokens":0}}'"#;
    for (body, whole, total) in [
        ("exit 1".to_owned(), true, false),
        ("kill -9 $$".to_owned(), false, true),
        (format!("{started}\nkill -9 $$"), false, true),
        (format!("{started}\nexit 1"), false, true),
        (format!("{started}\n{limited}\nexit 1"), true, false),
        (format!("{started}\n{zeros}\nexit 1"), true, true),
    ] {
        let temp = tempfile::tempdir().expect("temp");
        let dir = temp.path().canonicalize().expect("canonical");
        fake(&dir.join("bin"), "codex", &format!("cat >/dev/null\n{body}"));
        let thread = VendorSessionHandle::create("codex", THREAD).expect("thread");
        let (result, _elapsed) = call_with(
            &dir,
            Cli::Codex,
            None,
            Some(&thread),
            &limits("30", "0.2"),
            &Cancellation::new(),
        );
        assert!(result.usage.is_zero(), "{body}: {result:?}");
        assert_eq!(result.usage_whole, whole, "{body}: {result:?}");
        // A total of zero is an observation only where one was reported.
        assert_eq!(result.codex_total.is_some(), total, "{body}: {result:?}");
    }
}

#[test]
fn a_failed_codex_first_call_says_why() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    fake_codex_turn_failed(&dir, "The model gpt-5.5 does not exist or you do not have access");
    let (result, _elapsed) = call(&dir, Cli::Codex, &limits("30", "0.2"), &Cancellation::new());
    assert_eq!(
        result.outcome,
        Outcome::Failed {
            status: Some(1),
            detail: "The model gpt-5.5 does not exist or you do not have access".to_owned(),
        }
    );
}

/// #9400: a Cursor ask that exits 1 with no output, in the chat its
/// `create-chat` just made, is a failed call; resuming a chat, it is one too,
/// for nothing says the session is lost (#9783).
#[test]
fn a_cursor_call_failing_with_no_output_keeps_its_session() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    fake(
        &dir.join("bin"),
        "cursor",
        &format!("if [ \"$2\" = create-chat ]; then echo '{CHAT}'; exit 0; fi\nexit 1"),
    );
    let limits = limits("30", "0.2");
    let (first, _elapsed) = call(&dir, Cli::Cursor, &limits, &Cancellation::new());
    assert_eq!(
        first.outcome,
        Outcome::Failed {
            status: Some(1),
            detail: String::new(),
        },
        "{first:?}"
    );
    assert_eq!(first.outcome.reason(), "exit 1");
    assert!(!first.outcome.starts_new_session());
    assert_eq!(first.session_id.as_deref(), Some(CHAT));

    let chat = VendorSessionHandle::create("cursor", CHAT).expect("chat");
    let (resumed, _elapsed) = call_with(
        &dir,
        Cli::Cursor,
        None,
        Some(&chat),
        &limits,
        &Cancellation::new(),
    );
    assert_eq!(resumed.outcome, first.outcome, "{resumed:?}");
}

/// #9783: a JSON error result says its session is lost, an answer of the
/// same text does not.
#[test]
fn only_an_error_result_loses_its_session() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    let limits = limits("30", "0.2");
    for (cli, name, vendor, id) in [
        (Cli::Cursor, "cursor", "cursor", "chat-123"),
        (Cli::Opus, "claude", "claude", CLAUDE_SESSION),
    ] {
        let session = VendorSessionHandle::create(vendor, id).expect("session");
        for (is_error, exit, lost) in [(true, 0, true), (true, 1, true), (false, 1, false)] {
            let body = format!(
                r#"cat >/dev/null
echo '{{"type":"result","is_error":{is_error},"result":"chat not found","session_id":"{id}"}}'
exit {exit}"#
            );
            fake(&dir.join("bin"), name, &body);
            let (result, _elapsed) = call_with(
                &dir,
                cli,
                None,
                Some(&session),
                &limits,
                &Cancellation::new(),
            );
            let outcome = &result.outcome;
            assert_eq!(*outcome == Outcome::SessionLost, lost, "{name}: {result:?}");
            assert_ne!(*outcome, Outcome::Answered, "{name}: {result:?}");
        }
    }
}

const CLAUDE_SESSION: &str = "4f1c2a3b-5d6e-4f70-8a9b-0c1d2e3f4a5b";

/// A fake `claude` that records its argv, standard input and working
/// directory, then runs `then`.
fn fake_claude(dir: &Path, then: &str) {
    let body = format!(
        "printf '%s\\n' \"$@\" > {argv}\ncat > {stdin}\npwd -P > {cwd}\n{then}",
        argv = dir.join("argv").display(),
        stdin = dir.join("stdin").display(),
        cwd = dir.join("cwd").display(),
    );
    fake(&dir.join("bin"), "claude", &body);
}

fn claude_result(session: &str) -> String {
    format!(
        r#"echo '{{"type":"result","subtype":"success","is_error":false,"result":"the answer","session_id":"{session}","usage":{{"input_tokens":5,"cache_read_input_tokens":7,"cache_creation_input_tokens":4,"cache_creation":{{"ephemeral_1h_input_tokens":3}},"output_tokens":2}}}}'"#
    )
}

fn claude_call(dir: &Path, session: Option<&VendorSessionHandle>) -> PanelCallResult {
    call_with(
        dir,
        Cli::Opus,
        None,
        session,
        &limits("30", "0.2"),
        &Cancellation::new(),
    )
    .0
}

#[test]
fn an_opus_first_call_reads_its_prompt_and_reports_its_session() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    fake_claude(&dir, &claude_result(CLAUDE_SESSION));
    let result = claude_call(&dir, None);
    assert_eq!(result.outcome, Outcome::Answered, "{result:?}");
    assert_eq!(result.answer, "the answer");
    assert_eq!(result.session_id.as_deref(), Some(CLAUDE_SESSION));
    assert_eq!(
        result.usage,
        PanelUsage {
            input: 5,
            cache_read: 7,
            cache_write: 4,
            cache_write_1h: 3,
            output: 2,
            reasoning: 0,
        }
    );
    let workdir = dir.display().to_string();
    assert_eq!(
        lines(&dir.join("argv")),
        [
            "-p",
            "--output-format",
            "json",
            "--model",
            "claude-opus-4-7",
            "--effort",
            "high",
            "--restricted",
            "--strict-mcp-config",
            "--tools",
            "Read,Grep,Glob",
            "--permission-mode",
            "dontAsk",
            "--add-dir",
            &workdir,
        ]
    );
    assert_eq!(fs::read_to_string(dir.join("stdin")).expect("stdin"), "review");
    assert_eq!(lines(&dir.join("cwd")), [workdir]);
}

#[test]
fn an_opus_resume_that_reports_another_session_is_other_session() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    fake_claude(&dir, &claude_result("5f1c2a3b-5d6e-4f70-8a9b-0c1d2e3f4a5b"));
    let session = VendorSessionHandle::create("claude", CLAUDE_SESSION).expect("session");
    let result = claude_call(&dir, Some(&session));
    assert_eq!(result.outcome, Outcome::OtherSession, "{result:?}");
    assert_eq!(lines(&dir.join("argv"))[15..], ["--resume", CLAUDE_SESSION]);
}

#[test]
fn an_opus_resume_of_a_missing_conversation_is_session_lost() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    fake_claude(
        &dir,
        &format!("echo 'No conversation found with session ID: {CLAUDE_SESSION}' >&2\nexit 1"),
    );
    let session = VendorSessionHandle::create("claude", CLAUDE_SESSION).expect("session");
    let result = claude_call(&dir, Some(&session));
    assert_eq!(result.outcome, Outcome::SessionLost, "{result:?}");
    assert!(result.outcome.starts_new_session());
}

#[test]
fn an_opus_call_that_reports_no_usable_session_is_no_session() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    fake_claude(&dir, &claude_result("not-a-uuid"));
    let first = claude_call(&dir, None);
    assert_eq!(first.outcome, Outcome::NoSession, "{first:?}");
    let session = VendorSessionHandle::create("claude", CLAUDE_SESSION).expect("session");
    let resumed = claude_call(&dir, Some(&session));
    assert_eq!(resumed.outcome, Outcome::NoSession, "{resumed:?}");
}

#[test]
fn a_codex_call_with_no_effort_passes_no_effort_flag() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    fake_codex_answer(&dir, THREAD);
    let body = fs::read_to_string(dir.join("bin/codex.text")).expect("fake");
    let recorded = body.replacen(
        "#!/bin/sh\n",
        &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\n", dir.join("argv").display()),
        1,
    );
    fs::write(dir.join("bin/codex.text"), recorded).expect("record argv");
    let (result, _elapsed) = call_with(
        &dir,
        Cli::Codex,
        Some("-"),
        None,
        &limits("30", "0.2"),
        &Cancellation::new(),
    );
    assert_eq!(result.outcome, Outcome::Answered, "{result:?}");
    let workdir = dir.display().to_string();
    let last = dir.join("out/last-message.txt").display().to_string();
    assert_eq!(
        lines(&dir.join("argv")),
        [
            "exec",
            "--sandbox",
            "read-only",
            "-C",
            &workdir,
            "-m",
            "gpt-5.5",
            "--output-last-message",
            &last,
            "--json",
            "--",
            "-",
        ]
    );
}

#[test]
fn a_cli_that_cannot_start_fails_and_keeps_its_session() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    let out = dir.join("out");
    fs::create_dir_all(&out).expect("out");
    // No `codex` anywhere on `PATH`, so the runner cannot spawn it.
    let environment = [(ChildEnvironment::Path, dir.join("empty").into_os_string())];
    let thread = VendorSessionHandle::create("codex", THREAD).expect("thread");
    let limits = limits("30", "0.2");
    let request = PanelCall {
        cli: Cli::Codex,
        model: "gpt-5.5",
        effort: "high",
        workdir: &dir,
        prompt: "review",
        session: Some(&thread),
        limits: &limits,
        output_dir: &out,
        environment: &environment,
        codex_env_key: false,
        codex_route: larch_core::accounts::AccountRoute::Login,
        codex_baseline: PanelUsage::default(),
    };
    let (result, _elapsed) = run(&request, &Cancellation::new());
    assert_eq!(result.outcome.as_str(), "failed", "{result:?}");
    assert!(!result.outcome.starts_new_session());
    let reason = result.outcome.reason();
    assert!(reason.contains("spawn") && !reason.contains("signal"), "{reason}");
}

/// #9785: whatever the caller gives, each CLI's process gets the allowed
/// variables and its own key alone, while an unrelated Git call keeps the
/// SSH agent of this process. A key a CLI repeats is masked in its answer
/// and raw output.
const fn route_by(key: bool) -> larch_core::accounts::AccountRoute {
    if key {
        larch_core::accounts::AccountRoute::ApiKey
    } else {
        larch_core::accounts::AccountRoute::Login
    }
}

#[test]
fn a_reviewers_process_has_only_its_own_key() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    let (bin, out) = (dir.join("bin"), dir.join("out"));
    fs::create_dir_all(&out).expect("out");
    let dump = format!("env >> '{}'\n", dir.join("env").display());
    let echo = r#"cat >/dev/null
while [ $# -gt 0 ]; do [ "$1" = --output-last-message ] && out="$2"; shift; done
echo "it is $OPENAI_API_KEY" > "$out"
echo "$OPENAI_API_KEY" >&2"#;
    fake(&bin, "codex", &format!("{dump}{echo}\necho '{TURN}'"));
    fake(&bin, "claude", &format!("{dump}{}", claude_result(CLAUDE_SESSION)));
    fake_cursor(&dir, CHAT, "none");
    let cursor = larch_test_support::program_text(&bin.join("cursor"));
    fake(&bin, "cursor", &format!("{dump}{cursor}"));
    fake(&bin, "git", &dump);
    let path = OsString::from(format!("{}:/usr/bin:/bin", bin.display()));
    let environment = [
        (ChildEnvironment::Path, path.clone()),
        (ChildEnvironment::Home, dir.clone().into_os_string()),
        (ChildEnvironment::OpenAiApiKey, OsString::from("sentinel-openai")),
        (ChildEnvironment::CursorApiKey, OsString::from("sentinel-cursor")),
        (ChildEnvironment::SshAuthSock, OsString::from("sentinel-given")),
    ];
    let environment = environment.as_slice();
    let had = || {
        let text = fs::read_to_string(dir.join("env")).expect("recorded");
        let document = KvDocument::parse(&text, ParseOptions::legacy()).expect("variables");
        let names: std::collections::BTreeSet<String> = document
            .rows()
            .iter()
            .map(|row| row.key().to_owned())
            .filter(|name| {
                !["PWD", "OLDPWD", "SHLVL", "_", "__CF_USER_TEXT_ENCODING"].contains(&name.as_str())
            })
            .collect();
        fs::remove_file(dir.join("env")).expect("taken");
        names.into_iter().collect::<Vec<_>>()
    };
    let limits = limits("30", "0.2");
    let request = |cli, codex_env_key, environment| PanelCall {
        cli,
        model: "gpt-5.5",
        effort: "high",
        workdir: &dir,
        prompt: "review",
        session: None,
        limits: &limits,
        output_dir: &out,
        environment,
        codex_env_key,
        codex_route: route_by(codex_env_key),
        codex_baseline: PanelUsage::default(),
    };
    let base = ["HOME", "NO_OPEN_BROWSER", "PATH"];
    for (cli, codex_env_key, key) in [
        (Cli::Codex, true, Some("OPENAI_API_KEY")),
        (Cli::Codex, false, None),
        (Cli::Cursor, true, Some("CURSOR_API_KEY")),
        (Cli::Opus, true, None),
        (Cli::Fable, true, None),
    ] {
        let (result, _) = run(&request(cli, codex_env_key, environment), &Cancellation::new());
        let claude = matches!(cli, Cli::Opus | Cli::Fable);
        let lifetime = claude.then_some("CLAUDE_CODE_PROMPT_CACHE_TTL");
        let mut want: Vec<&str> = base.into_iter().chain(key).chain(lifetime).collect();
        want.sort_unstable();
        assert_eq!(had(), want, "{cli:?} {result:?}");
        assert_eq!(result.auth.method(), key.unwrap_or("its own login"));
        if cli == Cli::Codex && codex_env_key {
            assert_eq!(result.answer, "it is <REDACTED-TOKEN>");
            for file in ["last-message.txt", "call.stderr"] {
                let text = fs::read_to_string(out.join(file)).expect("raw output");
                assert!(!text.contains("sentinel"), "{file}: {text}");
            }
        }
    }

    // A key chosen and not given is refused, by its name, before any call.
    let runtime = LarchRuntime::current_thread().expect("runtime");
    let runner = TokioProcessRunner::default();
    let keyless = request(Cli::Codex, true, &environment[..2]);
    let refused = runtime
        .block_on(run_panel_call(&runner, &keyless, &Cancellation::new()))
        .expect_err("no key");
    assert!(refused.0.contains("OPENAI_API_KEY"), "{}", refused.0);
    assert!(!dir.join("env").exists(), "a process started");

    let limit = Duration::from_secs(30);
    let git = ProcessRequest::new(
        ExternalProgram::Git(GitCliOperation::Version),
        std::iter::empty::<&str>(),
        dir.clone(),
        limit,
        limit,
        NonZeroUsize::MIN,
    )
    .expect("request")
    .with_environment(ChildEnvironment::Path, path);
    runtime
        .block_on(runner.run(git, &Cancellation::new()))
        .expect("git");
    let kept = had().contains(&"SSH_AUTH_SOCK".to_owned());
    assert_eq!(kept, std::env::var_os("SSH_AUTH_SOCK").is_some());
}

/// One call of the fake `cli` in `dir/bin` that logs in by `key`.
fn call_keyed(dir: &Path, cli: Cli, key: &str) -> PanelCallResult {
    resume_keyed(dir, cli, key, None).expect("call runs")
}

/// [`call_keyed`], resuming `session`; a refused call says why.
fn resume_keyed(
    dir: &Path,
    cli: Cli,
    key: &str,
    session: Option<&VendorSessionHandle>,
) -> Result<PanelCallResult, String> {
    let limits = limits("30", "0.2");
    let path = format!("{}:/usr/bin:/bin", dir.join("bin").display());
    let environment = [
        (ChildEnvironment::Path, OsString::from(path)),
        (ChildEnvironment::OpenAiApiKey, OsString::from(key)),
        (ChildEnvironment::CursorApiKey, OsString::from(key)),
    ];
    call_by(dir, cli, None, session, &limits, |request| {
        let request = PanelCall {
            environment: &environment,
            codex_env_key: true,
            codex_route: larch_core::accounts::AccountRoute::ApiKey,
            codex_baseline: PanelUsage {
                input: 5,
                ..PanelUsage::default()
            },
            ..*request
        };
        let runtime = LarchRuntime::current_thread().expect("runtime");
        let runner = TokioProcessRunner::default();
        let cancellation = Cancellation::new();
        runtime
            .block_on(run_panel_call(&runner, &request, &cancellation))
            .map_err(|refused| refused.0)
    })
}

/// #9785: a JSON-escaped key is masked in the decoded answer, error text and
/// chat id, and in the raw output, and a key that is also a protocol field's
/// text leaves the protocol whole.
#[test]
fn a_json_escaped_key_is_masked_and_the_protocol_kept() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    let raw = |name: &str| fs::read_to_string(dir.join("out").join(name)).expect("raw output");
    let cursor = |created: &str| {
        let body = format!(
            r#"if [ "$2" = create-chat ]; then printf '%s\n' '{created}'; exit 0; fi
printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"result":"the key is \u0073uccess","session_id":"{CHAT}","usage":{{"inputTokens":9,"outputTokens":2}}}}'"#
        );
        fake(&dir.join("bin"), "cursor", &body);
    };
    cursor(CHAT);
    let result = call_keyed(&dir, Cli::Cursor, "success");
    assert_eq!(result.outcome, Outcome::Answered, "{result:?}");
    assert_eq!(result.answer, "the key is <REDACTED-TOKEN>");
    assert_eq!((result.usage.input, result.usage.output), (9, 2));
    let kept = raw("call.stdout");
    assert!(kept.contains("the key is <REDACTED-TOKEN>"), "{kept}");
    assert!(!kept.contains("uccess"), "{kept}");

    cursor(r#"{"chatId":"\u0073uccess"}"#);
    let result = call_keyed(&dir, Cli::Cursor, "success");
    assert_eq!(result.outcome, Outcome::NoSession, "{result:?}");
    assert_eq!(result.session_id, None);
    let kept = raw("create-chat.stdout");
    assert!(!kept.contains("uccess"), "{kept}");

    let body = r#"cat >/dev/null
printf '%s\n' '{"type":"turn.failed","error":{"message":"HTTP 500 for \u0073entinel-openai"}}'
exit 1"#;
    fake(&dir.join("bin"), "codex", body);
    let result = call_keyed(&dir, Cli::Codex, "sentinel-openai");
    assert_eq!(result.outcome.reason(), "exit 1: HTTP 500 for <REDACTED-TOKEN>");
    let kept = raw("call.stdout");
    assert!(!kept.contains("entinel-openai"), "{kept}");

    // The CLI writes the key's tab as `\t`.
    let body = format!(
        r#"[ "$2" = create-chat ] && echo {CHAT} && exit 0
printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"result":"it is sentinel\tcursor","session_id":"{CHAT}"}}'"#
    );
    fake(&dir.join("bin"), "cursor", &body);
    let result = call_keyed(&dir, Cli::Cursor, "sentinel\tcursor");
    assert_eq!(result.outcome, Outcome::Answered, "{result:?}");
    assert_eq!(result.answer, "it is <REDACTED-TOKEN>");
    let kept = raw("call.stdout");
    assert!(kept.contains("it is <REDACTED-TOKEN>"), "{kept}");
    assert!(!kept.contains("sentinel"), "{kept}");
}

/// #9785: a thread id is kept, printed and posted, so one that holds the key
/// is no session, whether or not the CLI escaped it. A resume that reports
/// one ran in another session and counts against no thread, and one of a
/// session whose id holds the key never starts.
#[test]
fn a_codex_thread_id_that_holds_the_key_is_no_session() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    let escaped = format!(r"\u0030{}", &THREAD[1..]);
    for id in [THREAD, escaped.as_str()] {
        let body = format!(
            r#"while [ $# -gt 0 ]; do [ "$1" = --output-last-message ] && out="$2"; shift; done
cat >/dev/null
echo answered > "$out"
printf '%s\n' '{{"type":"thread.started","thread_id":"{id}"}}'
printf '%s\n' '{TURN}'"#
        );
        fake(&dir.join("bin"), "codex", &body);
        let result = call_keyed(&dir, Cli::Codex, THREAD);
        assert_eq!(result.outcome, Outcome::NoSession, "{result:?}");
        assert_eq!((&result.session_id, &result.codex_thread), (&None, &None));
        assert_eq!(result.usage.output, 3);
        assert!(!format!("{result:?}").contains(&THREAD[1..]), "{result:?}");
        let kept = fs::read_to_string(dir.join("out/call.stdout")).expect("raw output");
        assert!(!kept.contains(&THREAD[1..]), "{kept}");

        let other = VendorSessionHandle::create("codex", CHAT).expect("handle");
        let resumed = resume_keyed(&dir, Cli::Codex, THREAD, Some(&other)).expect("call runs");
        assert_eq!(resumed.outcome, Outcome::OtherSession, "{resumed:?}");
        assert_eq!(resumed.session_id.as_deref(), Some(CHAT));
        assert_eq!((&resumed.codex_thread, resumed.codex_total), (&None, None));
        assert_eq!(resumed.usage, result.usage);
        assert!(!format!("{resumed:?}").contains(&THREAD[1..]), "{resumed:?}");
    }

    for (cli, name) in [(Cli::Codex, "codex"), (Cli::Cursor, "cursor")] {
        fake(&dir.join("bin"), name, &format!("touch '{}'", dir.join("ran").display()));
        let keyed = VendorSessionHandle::create(name, THREAD).expect("handle");
        let refused = resume_keyed(&dir, cli, THREAD, Some(&keyed)).expect_err("refused");
        assert_eq!(refused, "the id of the session to resume holds the call's key");
        assert!(!dir.join("ran").exists(), "{name} ran");
    }
}

/// #9785: Codex's own answer file never keeps the key. One that cannot be
/// written over is removed, and one that can be neither fails the call.
#[test]
fn an_answer_file_that_keeps_the_key_fails_its_call() {
    let masked = "it is <REDACTED-TOKEN>";
    for (file_mode, dir_mode, outcome, answer) in [
        ("400", 0o700, Some(Outcome::Answered), masked),
        ("400", 0o500, None, ""),
        ("000", 0o500, None, ""),
    ] {
        let temp = tempfile::tempdir().expect("temp");
        let dir = temp.path().canonicalize().expect("canonical");
        let out = dir.join("out");
        let body = format!(
            r#"while [ $# -gt 0 ]; do [ "$1" = --output-last-message ] && out="$2"; shift; done
cat >/dev/null
echo "it is $OPENAI_API_KEY" > "$out"
chmod {file_mode} "$out"
chmod {dir_mode:o} '{}'
echo '{{"type":"thread.started","thread_id":"{THREAD}"}}'
echo '{TURN}'"#,
            out.display()
        );
        fake(&dir.join("bin"), "codex", &body);
        let result = call_keyed(&dir, Cli::Codex, "sentinel-openai");
        fs::set_permissions(&out, fs::Permissions::from_mode(0o700)).expect("chmod");
        assert_eq!(result.answer, answer, "{result:?}");
        assert_eq!(out.join("last-message.txt").exists(), outcome.is_none());
        if let Some(outcome) = outcome {
            assert_eq!(result.outcome, outcome);
        } else {
            let reason = result.outcome.reason();
            assert!(reason.contains("may hold the call's key"), "{reason}");
            assert!(matches!(result.outcome, Outcome::Failed { .. }));
        }
    }
}

/// [`a_reviewers_process_has_only_its_own_key`] in a process that has an SSH
/// agent and other credentials.
#[test]
fn a_reviewers_process_has_no_ssh_agent_or_forge_credential() {
    let (_, module) = module_path!().split_once("::").expect("a module");
    let test = format!("{module}::a_reviewers_process_has_only_its_own_key");
    let output = std::process::Command::new(std::env::current_exe().expect("test executable")) // lint-subprocess-via-runner: ok test-only child
        .args([test.as_str(), "--exact"])
        .envs([
            ("SSH_AUTH_SOCK", "/tmp/sentinel-agent"),
            ("SSH_AGENT_PID", "4242"),
            ("GH_TOKEN", "sentinel-forge"),
            ("GITLAB_TOKEN", "sentinel-forge"),
            ("ANTHROPIC_API_KEY", "sentinel-anthropic"),
            ("BASH_ENV", "/dev/null"),
            ("SHELL", "/bin/sentinel-shell"),
        ])
        .output()
        .expect("the test");
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{said}");
    assert!(said.contains(" 1 passed"), "{said}");
}

/// Acceptance 10: a resumed ask-mode chat keeps its history. A live-smoke
/// test against the installed Cursor under the operator's own login: ignored
/// by default, it runs only with `LARCH_LIVE_CURSOR=1`, and once opted in it
/// fails where Cursor or its login is missing.
#[test]
#[ignore = "requires LARCH_LIVE_CURSOR=1, an installed cursor and its login"]
fn installed_cursor_ask_mode_resume_keeps_history() {
    if std::env::var("LARCH_LIVE_CURSOR").as_deref() != Ok("1") {
        return;
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    assert!(
        std::env::split_paths(&path).any(|dir| dir.join("cursor").is_file()),
        "cursor is not installed on PATH"
    );
    let home = std::env::var_os("HOME").expect("HOME is set");
    let temp = tempfile::tempdir().expect("temp");
    let dir = temp.path().canonicalize().expect("canonical");
    // The operator's own Cursor login and configuration: under a private
    // `CURSOR_CONFIG_DIR`, `create-chat` prints its id and never exits. A
    // usable `CURSOR_API_KEY` goes to the child, as the review panel's
    // `call_environment` (larch-cli `implement_epic_commands/review_cli.rs`)
    // passes it through.
    let credential = std::env::var("CURSOR_API_KEY")
        .ok()
        .as_deref()
        .and_then(CursorCredential::parse);
    let mut environment = cursor_child_environment(credential.as_ref());
    environment.push((ChildEnvironment::Path, path));
    environment.push((ChildEnvironment::Home, home));
    let model = std::env::var("LARCH_LIVE_CURSOR_MODEL");
    let model = model.unwrap_or_else(|_| "composer-2.5".to_owned());
    let limits = limits("300", "2");
    let runtime = LarchRuntime::current_thread().expect("runtime");
    let runner = TokioProcessRunner::default();
    let ask = |prompt: &str, chat: Option<&VendorSessionHandle>, out: &str| {
        let out = dir.join(out);
        fs::create_dir_all(&out).expect("out");
        let request = PanelCall {
            cli: Cli::Cursor,
            model: &model,
            effort: "-",
            workdir: &dir,
            prompt,
            session: chat,
            limits: &limits,
            output_dir: &out,
            environment: &environment,
            codex_env_key: false,
            codex_route: larch_core::accounts::AccountRoute::Login,
            codex_baseline: PanelUsage::default(),
        };
        let once = || {
            runtime
                .block_on(run_panel_call(&runner, &request, &Cancellation::new()))
                .expect("call runs")
        };
        // The callers' one retry (rule 9): attempt 2 resumes the same chat
        // when the installed Cursor answers a resume with no text.
        let result = once();
        if result.outcome.earns_retry() && !result.outcome.starts_new_session() {
            eprintln!("retrying once after {:?}", result.outcome);
            return once();
        }
        result
    };
    let first = ask(
        "Remember the word marigold. Reply with only the word OK.",
        None,
        "first",
    );
    assert_ne!(
        first.outcome,
        Outcome::NotLoggedIn,
        "{}: {first:?}",
        if credential.is_some() {
            "CURSOR_API_KEY was rejected"
        } else {
            "cursor is not logged in"
        }
    );
    assert_eq!(first.outcome, Outcome::Answered, "{first:?}");
    let chat = VendorSessionHandle::create("cursor", first.session_id.as_deref().expect("chat"))
        .expect("chat handle");
    // Asked for one word, Composer 2.5 often (10 of 36 tries, #9341) ends
    // its turn after thinking "marigold" and writes no text: exit 0, tokens
    // spent, an empty `result`. Asked for a sentence it answered 36 of 36.
    let second = ask(
        "Which word did I ask you to remember? Reply with one short sentence that names it.",
        Some(&chat),
        "second",
    );
    assert_eq!(second.outcome, Outcome::Answered, "{second:?}");
    assert!(
        second.answer.to_lowercase().contains("marigold"),
        "{second:?}"
    );
}
