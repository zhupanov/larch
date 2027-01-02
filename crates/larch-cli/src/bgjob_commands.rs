//! Rust-owned background-job daemon lifecycle and merge-result publication.
//!
//! `start` validates its request, then re-executes this same binary as a
//! detached supervisor. The supervisor directly reaps a gated daemon monitor;
//! the monitor owns the child process group, durable registry row, and completed
//! result envelope. `wait` is the only foreground reader of that envelope.
//! Runtime budgets and wake grace use the monitor's monotonic clock. Registry
//! heartbeat and foreground wait-lease TTLs use wall-clock epochs because they
//! cross process boundaries.

use crate::child_credentials::{Needs, without_credentials};
use crate::{
    argparse_compat::{split_inline_option, take_option_value, utf8_arguments},
    implement_epic_commands::bindings::process_host,
    programs::{handed_on, joined},
};
use larch_adapters::{
    SystemProcessIdentityHost,
    accounts::process_account_decision,
    bgjob_recovery::{
        BgjobRecoveryOutcome, RecoveryRequest, append_teardown_diagnostic_at, open_verified_log,
        read_completed_result, read_result, recover_abandoned_entry, recover_claimed_slot,
        remove_result_residue,
    },
    remove_session_tmpdir,
    session_jobs::{RegisteredJobs, canonical, jobs_in},
};
use larch_core::{
    BGJOB_DAEMON_EXIT_KEY, BGJOB_DAEMON_SIGNAL_KEY, BGJOB_LOG_TAIL_BYTES, BGJOB_RC_KEY,
    BGJOB_RC_ORPHANED, BGJOB_RC_STOPPED, BGJOB_RC_TIMEOUT, BGJOB_STATUS_DEAD, BGJOB_STATUS_DONE,
    BGJOB_STATUS_KEY, BGJOB_STATUS_STARTED, BGJOB_STATUS_WAIT, BGJOB_STDERR_TAIL_KEY,
    BGJOB_STDOUT_TAIL_KEY, BGJOB_UNLINK_FAILED, BGJOB_WAIT_DEFAULT_CHUNK_S,
    BGJOB_WAIT_HARD_DEADLINE_GRACE_S, BGJOB_WAIT_LEASE_TTL_S, BGJOB_WAIT_MAX_CHUNK_S, BgjobError,
    DaemonStatus, DaemonTermination, ENV_BGJOB_CAFFEINATE, EVIDENCE_NOT_STORED, JobSpec,
    JobStopRequest, LaunchGate, MonitorLivenessState, OwnerIdentity, PROBE_ATTEMPTS, ParseOptions,
    ProcessBirthIdentity, ProcessIdentityHost, RecordedProcessIdentity, RegistryEntry, RegistryRow,
    RegistryScan, SlotLock, StrandedEntry, ValidationResult, accounts::LARCH_ACCOUNT_SELECTED_ENV,
    bgjob_dir, check_monitor_liveness, checked_dir, child_liveness, clear_completion_residue,
    collect_process_group_members_checked, daemon_liveness, daemon_poll_interval_s,
    daemon_status_path, daemon_status_rows, ensure_under, entry_stop_grace,
    epic_stop_grace_from_env, epoch_now, finish_completion_transaction, is_epic_command,
    is_same_job, job_budget, job_groups, log_paths, log_tail_bytes, merge_rows, ordered_rows,
    ordinary_stop_grace, orphan_diagnostic, owner_grace_s, owner_pid_candidate,
    parse_daemon_status, parse_single_kv_row, patience, phase_barrier,
    prepare_completion_transaction, private_atomic_write, read_confined_regular_tail,
    read_confined_result_env, read_for_at, read_live_process_identity, read_merge_result_env,
    read_process_identity, read_row, refresh_wait_lease, registry_path, registry_root, render_rows,
    request_stop, resolve_run_id, result_env_path, result_rows, scan_registry,
    startup_ack_timeout_s, startup_env_path, startup_in_progress, startup_rows, stop_is_requested,
    unlink_entry, validate_merge_result_env, validate_run_id, validate_slug,
    validate_terminal_stdout_key, validate_timing_overrides, wait_lease_is_fresh_at,
    worker_status_path, write_entry, write_merge_result_env as write_merge_result_env_file,
};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::{Pid, dup2_stderr, dup2_stdin, getpgid, setsid},
};
use std::{
    cell::Cell,
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{BufRead as _, BufReader, ErrorKind, Read as _, Write as _},
    os::{
        fd::{AsFd, OwnedFd},
        unix::{
            fs::PermissionsExt as _,
            net::UnixStream,
            process::{CommandExt as _, ExitStatusExt as _},
        },
    },
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, ExitCode, Stdio},
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

/// Marks a re-executed process in the detached daemon topology.
const ENV_DAEMON_ROLE: &str = "LARCH_BGJOB_DAEMON_ROLE";
/// Marks the supervised process that owns the existing daemon monitor loop.
const ENV_DAEMON_MONITOR_ROLE: &str = "LARCH_BGJOB_DAEMON_MONITOR_ROLE";
/// Carries the owner identity the launching process already captured.
const ENV_DAEMON_OWNER: &str = "LARCH_BGJOB_DAEMON_OWNER";
/// Marks the worker gated until the daemon publishes its durable registry row.
const ENV_WORKER_ROLE: &str = "LARCH_BGJOB_WORKER_ROLE";
/// Owned session directory passed only to the internal worker.
const ENV_WORKER_TMPDIR: &str = "LARCH_BGJOB_WORKER_TMPDIR";
/// Stable workflow step passed only to the internal worker.
const ENV_WORKER_STEP: &str = "LARCH_BGJOB_WORKER_STEP";
/// Names the job to the command it runs, as `<tmpdir>/<step>` (#9780).
pub const ENV_JOB: &str = "LARCH_BGJOB_JOB";
/// Session temporary directory consulted when `--tmpdir` is omitted.
const ENV_IMPLEMENT_TMPDIR: &str = "IMPLEMENT_TMPDIR";
const CAFFEINATE_PATH: &str = "/usr/bin/caffeinate";
/// Room for more than one `ps` call that passes its own 5 s limit.
const IDENTITY_CAPTURE_TIMEOUT: Duration = Duration::from_secs(15);
const IDENTITY_CAPTURE_SLEEP: Duration = Duration::from_millis(50);
const CHILD_REAP_TIMEOUT: Duration = Duration::from_secs(5);
const DAEMON_STATUS_READ_GRACE: Duration = Duration::from_secs(1);
const DAEMON_STATUS_READ_POLL: Duration = Duration::from_millis(10);
/// Between two looks at a worker that is about to end.
const WORKER_END_POLL: Duration = Duration::from_millis(5);
/// Between two looks of a pausing daemon for a request to stop its job.
const STOP_LOOK: Duration = Duration::from_millis(250);
const MIN_POLL_SLEEP: f64 = 0.05;
/// Between two looks of a pausing wait at the job's result, which start nothing.
const RESULT_POLL: Duration = Duration::from_millis(50);
const STOP_POLL: Duration = Duration::from_millis(100);
const DAEMON_CALLER: &str = "bgjob-daemon";
const REAP_CALLER: &str = "bgjob-reap";
const RECOVERY_CALLER: &str = "bgjob-recovery";
const STOP_CALLER: &str = "bgjob-stop";
/// What a stop waits beyond the job's grace, for the look at the slot and the
/// proof that the job is gone.
const STOP_CONFIRM_TIME: Duration = Duration::from_secs(30);
/// How long a stop looks again at a job it could not verify.
const STOP_VERIFY_TIME: Duration = Duration::from_secs(10);
const STATUS_STOPPED: &str = "STOPPED";
const STATUS_ENDED: &str = "ENDED";
const WORKER_GATE: &str = "START\n";
const DAEMON_GATE: &str = "START\n";
/// Why a daemon that lost its slot ends its job and publishes nothing.
const DISPLACED: &str = "registry-displaced";
const HEARTBEAT_FAILED: &str = "heartbeat-failed";

struct SpawnedWorker {
    child: Child,
    /// The daemon's end of the worker's stdin. It opens the worker's gate, and
    /// reads as ended once the worker is gone.
    gate: UnixStream,
}

/// Pause for `limit`, or until the worker at the other end of `gate` is gone, or
/// a look finds that the job's stop is `asked` for.
///
/// The kernel closes a worker's files a moment before it can be reaped, so one
/// whose files are closed already gets a short pause. macOS then also refuses
/// the time limit.
fn pause_for_end(
    host: &dyn ProcessIdentityHost,
    gate: &mut UnixStream,
    limit: Duration,
    asked: &dyn Fn() -> bool,
) {
    let began = Instant::now();
    loop {
        let left = limit.saturating_sub(began.elapsed());
        if left.is_zero() {
            return;
        }
        if gate.set_read_timeout(Some(left.min(STOP_LOOK))).is_err() {
            break;
        }
        match gate.read(&mut [0]) {
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            _ => break,
        }
        if began.elapsed() < limit && asked() {
            return;
        }
    }
    host.sleep(limit.min(WORKER_END_POLL));
}

struct SpawnedDaemonMonitor {
    child: Child,
    gate: Option<ChildStdin>,
}

#[derive(Debug, Default)]
struct DeadDaemonEvidence {
    daemon_exit: String,
    daemon_signal: String,
    stdout_tail: String,
    stderr_tail: String,
}

struct AcknowledgementFailure {
    reader: Option<std::thread::JoinHandle<()>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct WorkerCommand {
    program: OsString,
    arguments: Vec<OsString>,
}

#[derive(Clone, Debug, Default)]
struct StartArguments {
    step: String,
    tmpdir: String,
    run_id: String,
    budget_s: Option<i64>,
    log_dir: String,
    owner_pid: String,
    clone_path: String,
    sentinels: Vec<String>,
    merge_result_env: String,
    /// Empty the merge-result envelope once the slot is free.
    reset_merge_result_env: bool,
    /// Make the job's directory, its name starting so, in place of `--tmpdir`.
    new_tmpdir: String,
    terminal_stdout_key: String,
    command: Vec<String>,
}

#[derive(Clone, Debug)]
struct WaitArguments {
    step: String,
    tmpdir: String,
    run_id: String,
    max_wait_s: i64,
    poll_interval_s: f64,
}

#[derive(Clone, Debug, Default)]
struct StopArguments {
    step: String,
    tmpdir: String,
    run_id: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct WriteMergeResultEnvArguments {
    path: String,
    tmpdir: String,
    source: String,
    rows: Vec<(String, String)>,
    required_keys: Vec<String>,
    required_any_keys: Vec<String>,
}

impl Default for WaitArguments {
    fn default() -> Self {
        Self {
            step: String::new(),
            tmpdir: String::new(),
            run_id: String::new(),
            max_wait_s: BGJOB_WAIT_DEFAULT_CHUNK_S,
            poll_interval_s: 1.0,
        }
    }
}

/// Launch a detached background job, or run the detached monitor loop.
pub fn start(arguments: &[OsString]) -> ExitCode {
    if env::var_os(ENV_WORKER_ROLE).is_some() {
        return worker(arguments);
    }
    if requests_help(arguments) {
        return help(
            "usage: bgjob start --step STEP [--tmpdir PATH | --new-tmpdir PREFIX] --budget-s SECONDS [--clone-path DIR] [--merge-result-env PATH [--reset-merge-result-env]] [--terminal-stdout-key KEY] [options] -- COMMAND...",
        );
    }
    let parsed = match parse_start(arguments) {
        Ok(parsed) => parsed,
        Err(token) => return error(&token),
    };
    if env::var_os(ENV_DAEMON_ROLE).is_some() {
        // The daemon owns the acknowledgement pipe, so it never prints
        // diagnostics: a post-acknowledgement write would race a closed reader.
        return enter_launch()
            .and_then(|gate| {
                let spec =
                    build_spec(&parsed, inherited_owner()).map_err(|error| one_line(&error))?;
                if env::var_os(ENV_DAEMON_MONITOR_ROLE).is_some() {
                    await_daemon_gate().and_then(|()| daemon_body(&spec, gate))
                } else {
                    daemon_supervisor_body(&spec, gate)
                }
            })
            .map_or_else(|_| ExitCode::from(2), |()| ExitCode::SUCCESS);
    }
    match launch_in_new_tmpdir(parsed, launch, remove_session_tmpdir) {
        Ok(output) => {
            print!("{output}");
            ExitCode::SUCCESS
        }
        Err(message) => error(&message),
    }
}

/// Launch the job `arguments` ask for, as [`start`] does, and give its
/// `STARTED` line instead of printing it.
///
/// # Errors
///
/// Arguments not in their form, and a job that could not be launched.
pub fn start_output(arguments: &[OsString]) -> Result<String, String> {
    launch_in_new_tmpdir(parse_start(arguments)?, launch, remove_session_tmpdir)
}

/// Launch, in a directory made for the job when `--new-tmpdir` asks for one.
/// Its `BGJOB_TMPDIR` row comes first. After a failed launch `remove` takes the
/// directory away, unless a job that may live is still registered in it.
fn launch_in_new_tmpdir(
    mut parsed: StartArguments,
    launch: impl FnOnce(&StartArguments) -> Result<String, String>,
    remove: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<String, String> {
    if parsed.new_tmpdir.is_empty() {
        return launch(&parsed);
    }
    let made = tempfile::Builder::new()
        .prefix(&format!("{}-", parsed.new_tmpdir))
        .tempdir()
        .map_err(|error| one_line(&error))?;
    made.path()
        .to_str()
        .ok_or("invalid-argument-encoding")?
        .clone_into(&mut parsed.tmpdir);
    let made = made.keep();
    let output = launch(&parsed).inspect_err(|_| {
        if let Err(why) = remove(&made) {
            eprintln!("bgjob: {why}");
        }
    })?;
    Ok(format!("BGJOB_TMPDIR={}\n{output}", parsed.tmpdir))
}

/// Report the completed result, a chunk timeout, or an unrecoverable daemon.
pub fn wait(arguments: &[OsString]) -> ExitCode {
    if requests_help(arguments) {
        return help("usage: bgjob wait --step STEP [--tmpdir PATH] [--max-wait-s SECONDS]");
    }
    let (output, code) = wait_output(arguments);
    print!("{output}");
    ExitCode::from(code)
}

/// One `bgjob wait` as it prints: its stdout and its exit code.
pub fn wait_output(arguments: &[OsString]) -> (String, u8) {
    wait_output_at(
        &|| Rc::new(SystemProcessIdentityHost::new()),
        arguments,
        None,
    )
}

/// [`wait_output`] reading the job's registry row under `registry_root`,
/// or under the configured root when it is `None`. `host` makes the
/// processes and the clock of the wait, once its arguments are found good.
pub fn wait_output_at(
    host: &dyn Fn() -> Rc<dyn ProcessIdentityHost>,
    arguments: &[OsString],
    registry_root: Option<&Path>,
) -> (String, u8) {
    let failed = |detail: &str| (format!("BGJOB_ERROR={detail}\n"), 2);
    let parsed = match parse_wait(arguments) {
        Ok(parsed) => parsed,
        Err(token) => return failed(token),
    };
    if parsed.max_wait_s > BGJOB_WAIT_MAX_CHUNK_S {
        return failed(&format!("max-wait-too-large MAX={BGJOB_WAIT_MAX_CHUNK_S}"));
    }
    match wait_once(&*host(), &parsed, registry_root) {
        Ok(output) => (output, 0),
        Err(message) => failed(&message),
    }
}

/// Write or copy one session-confined merge-result envelope.
pub fn write_merge_result_env(arguments: &[OsString]) -> ExitCode {
    if requests_help(arguments) {
        return help(
            "usage: bgjob write-merge-result-env --path PATH --tmpdir DIR (--row KEY=VALUE ... | --source PATH [--require-key KEY ...] [--require-any-key KEY ...])",
        );
    }
    let parsed = match parse_write_merge_result_env(arguments) {
        Ok(parsed) => parsed,
        Err(detail) => return write_merge_result_env_error(detail, 2),
    };
    match write_merge_result_env_body(&parsed) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => write_merge_result_env_error(&one_line(&error), 1),
    }
}

fn write_merge_result_env_body(arguments: &WriteMergeResultEnvArguments) -> Result<(), BgjobError> {
    let tmpdir = checked_dir(Path::new(&arguments.tmpdir), "tmpdir", true)?;
    let rows = if arguments.source.is_empty() {
        arguments.rows.clone()
    } else {
        let source = validate_merge_result_env(Path::new(&arguments.source), &tmpdir)?;
        match fs::symlink_metadata(&source) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(BgjobError::Invalid(format!(
                    "merge result source is missing: {}",
                    source.display()
                )));
            }
            Err(error) => return Err(BgjobError::Io(error.to_string())),
        }
        let (bytes, _) = read_confined_regular_tail(
            &source,
            &tmpdir,
            u64::MAX,
            "merge result source is unsafe",
        )?;
        if bytes.contains(&b'\r') {
            return Err(BgjobError::Invalid(
                "merge result source contains a carriage return".to_owned(),
            ));
        }
        let text = String::from_utf8_lossy(&bytes);
        let rows = ordered_rows(&text);
        for key in &arguments.required_keys {
            if !rows
                .iter()
                .any(|(candidate, value)| candidate == key && !value.is_empty())
            {
                return Err(BgjobError::Invalid(format!(
                    "merge result source is missing {key}"
                )));
            }
        }
        if !arguments.required_any_keys.is_empty()
            && !arguments.required_any_keys.iter().any(|key| {
                rows.iter()
                    .any(|(candidate, value)| candidate == key && !value.is_empty())
            })
        {
            return Err(BgjobError::Invalid(format!(
                "merge result source is missing one of {}",
                arguments.required_any_keys.join(", ")
            )));
        }
        rows
    };
    write_merge_result_env_file(Path::new(&arguments.path), &tmpdir, rows.as_slice())
}

/// Stop the job of one step and wait for its end.
///
/// `STOPPED` and `ENDED` both exit 0 and mean that the job is gone; `ENDED`
/// says that it ended by itself. Any other end is an error with exit 2.
pub fn stop(arguments: &[OsString]) -> ExitCode {
    if requests_help(arguments) {
        return help("usage: bgjob stop --step STEP [--tmpdir PATH] [--run-id ID]");
    }
    let stopped = parse_stop(arguments)
        .map_err(ToOwned::to_owned)
        .and_then(|parsed| stop_once(&SystemProcessIdentityHost::new(), &parsed));
    match stopped {
        Ok(output) => {
            print!("{output}");
            ExitCode::SUCCESS
        }
        Err(message) => error(&message),
    }
}

/// Ask for the stop, then see it through.
///
/// A live daemon ends its own job, so its result and its row stay the work of
/// one process. Only when the daemon is dead is the job ended from here, by the
/// recovery a wait would run.
fn stop_once(host: &dyn ProcessIdentityHost, parsed: &StopArguments) -> Result<String, String> {
    let step = validate_slug(&parsed.step, "step").map_err(|error| one_line(&error))?;
    let explicit = match parsed.run_id.as_str() {
        "" => String::new(),
        raw => validate_run_id(raw).map_err(|error| one_line(&error))?,
    };
    let tmpdir =
        checked_dir(Path::new(&parsed.tmpdir), "tmpdir", true).map_err(|error| one_line(&error))?;
    let clone_path = env::current_dir().map_err(|error| one_line(&error))?;
    let run_id = resolve_run_id(&explicit, &tmpdir, &clone_path);
    let (registry, _) =
        read_for_at(&tmpdir, &step, Some(&run_id), None).map_err(|error| one_line(&error))?;
    let mut deadline = Instant::now() + STOP_CONFIRM_TIME;
    // A start under way holds the slot until its row is written.
    let slot = loop {
        match SlotLock::try_acquire(&registry).map_err(|error| one_line(&error))? {
            Some(slot) => break slot,
            None if Instant::now() >= deadline => return Err("slot-busy".to_owned()),
            None => thread::sleep(STOP_POLL),
        }
    };
    let result = result_env_path(&tmpdir, &step).map_err(|error| one_line(&error))?;
    let entry = match slot.row() {
        RegistryRow::Present(entry) => entry,
        RegistryRow::Missing => {
            return read_completed_result(&tmpdir, &result, &step)
                .map(|rows| ended_rows(&step, &rows))
                .ok_or_else(|| "no-such-job".to_owned());
        }
        RegistryRow::Unreadable => return Err("job-unverifiable".to_owned()),
    };
    // The row's file name joins run id and step with a hyphen, so another pair
    // can have the same one.
    if entry.step != step || entry.run_id != run_id {
        return Err("job-of-another-step".to_owned());
    }
    // One run id can serve several session directories.
    if canonical(&entry.tmpdir) != canonical(&tmpdir) {
        return Err("job-of-another-tmpdir".to_owned());
    }
    if is_own_job(&entry) {
        return Err("own-job".to_owned());
    }
    // An earlier stop of this worker was cut short, or its daemon still ends
    // the job: the worker may be gone by now, and the stop goes on.
    let asked = stop_is_requested(&entry).map_err(|error| one_line(&error))?;
    let verified_by = Instant::now() + patience(STOP_VERIFY_TIME);
    loop {
        let child = child_liveness(host, &entry);
        // A group that outlived its worker is as good a proof of the job.
        if asked || child.live || job_groups(&entry, &registry).has_verified_survivor(host) {
            break;
        }
        if child.gone && !job_groups(&entry, &registry).may_survive(host) {
            let rows = read_completed_result(&tmpdir, &result, &step).unwrap_or_default();
            return Ok(ended_rows(&step, &rows));
        }
        // A failed probe says nothing about the job, so look again.
        if Instant::now() >= verified_by {
            return Err("job-unverifiable".to_owned());
        }
        thread::sleep(STOP_POLL);
    }
    let grace = entry_stop_grace(&entry)?.unwrap_or_else(ordinary_stop_grace);
    if !asked {
        request_stop(&entry).map_err(|error| one_line(&error))?;
    }
    drop(slot);
    deadline = Instant::now() + grace + STOP_CONFIRM_TIME;
    let mut unproven = "time-limit".to_owned();
    loop {
        match read_row(&registry) {
            RegistryRow::Present(current) if is_same_job(&current, &entry) => {}
            RegistryRow::Unreadable => {}
            // The row goes last, so the result is there by now.
            RegistryRow::Missing | RegistryRow::Present(_) => {
                return read_completed_result(&tmpdir, &result, &step)
                    .map(|rows| ended_rows(&step, &rows))
                    .ok_or_else(|| "stop-unconfirmed REASON=no-result".to_owned());
            }
        }
        if daemon_liveness(host, &entry).gone {
            let left = deadline.saturating_duration_since(Instant::now());
            let request = RecoveryRequest {
                caller: STOP_CALLER,
                context: BGJOB_RC_STOPPED,
                until: Some(host.monotonic_now().saturating_add(left)),
            };
            if let BgjobRecoveryOutcome::Failed(reason) =
                recover_abandoned_entry(host, &registry, &entry, request)
            {
                unproven = recovery_diag(&reason);
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("stop-unconfirmed REASON={unproven}"));
        }
        // The daemon removes the row at the job's end, or changes it, and to see that
        // takes no program.
        let look = Instant::now() + STOP_POLL;
        while Instant::now() < look {
            thread::sleep(WORKER_END_POLL);
            match read_row(&registry) {
                RegistryRow::Present(current) if is_same_job(&current, &entry) => {}
                RegistryRow::Unreadable => {}
                RegistryRow::Missing | RegistryRow::Present(_) => break,
            }
        }
    }
}

/// What a stop prints for a job that is gone, with the job's own result rows.
fn ended_rows(step: &str, rows: &[(String, String)]) -> String {
    let stopped = rows
        .iter()
        .any(|(key, value)| key == BGJOB_RC_KEY && value == BGJOB_RC_STOPPED);
    let status = if stopped {
        STATUS_STOPPED
    } else {
        STATUS_ENDED
    };
    let mut out = vec![(BGJOB_STATUS_KEY.to_owned(), status.to_owned())];
    if rows.is_empty() {
        out.push(("STEP".to_owned(), step.to_owned()));
    }
    out.extend(rows.iter().cloned());
    render_rows(&out)
}

/// Print one row per durable registry entry with its child liveness.
pub fn status(arguments: &[OsString]) -> ExitCode {
    if requests_help(arguments) {
        return help("usage: bgjob status");
    }
    let scan = match registry_root() {
        Ok(root) => scan_registry(&root),
        Err(failure) => return error(&recovery_diag(&one_line(&failure))),
    };
    let host = SystemProcessIdentityHost::new();
    let mut output = String::new();
    let invalid = |path: &Path| format!("BGJOB_STATUS=INVALID REGISTRY={}\n", path.display());
    for (registry, _) in &scan.unlisted {
        output.push_str(&invalid(registry));
    }
    for (path, row) in scan.rows {
        let row = match row {
            RegistryRow::Missing => continue,
            RegistryRow::Unreadable => invalid(&path),
            RegistryRow::Present(entry) => {
                let live = child_liveness(&host, &entry);
                format!(
                    "BGJOB_STATUS=REGISTRY STEP={} RUN_ID={} LIVE={} REASON={}\n",
                    entry.step, entry.run_id, live.live, live.reason
                )
            }
        };
        output.push_str(&row);
    }
    print!("{output}");
    ExitCode::SUCCESS
}

/// A row that a reap kept though no live daemon has it.
#[derive(Debug, Eq, PartialEq)]
struct KeptRow {
    reason: String,
    /// For the operator: the row, why it stays and what helps. `None` when the
    /// time ran out before the next row was looked at.
    told: Option<String>,
}

impl KeptRow {
    fn telling(reason: &str, path: &Path, why: &str, remedy: &str) -> Self {
        let told = format!("{}: {why}; {remedy}", path.display());
        Self {
            reason: reason.to_owned(),
            told: Some(one_line(&told)),
        }
    }

    /// The row of a job whose end `reason` leaves unproven.
    fn unproven(reason: &str, path: &Path) -> Self {
        let reason = recovery_diag(reason);
        let why = format!("the end of its job is not proven ({reason})");
        Self::telling(&reason, path, &why, "run `larch.sh bgjob reap` again")
    }
}

/// Remove finished and recoverably abandoned registry entries, and those whose
/// session directory is gone with every process of their job.
///
/// `--max-s` bounds the whole call, for a caller with a timeout of its own: a
/// row it leaves is a later call's.
pub fn reap(arguments: &[OsString]) -> ExitCode {
    if requests_help(arguments) {
        return help("usage: bgjob reap [--max-s SECONDS]");
    }
    let limit = match arguments {
        [] => None,
        [option, value] if option == "--max-s" => {
            let Some(seconds) = value.to_str().and_then(|value| value.parse().ok()) else {
                return error("invalid-max-s");
            };
            Some(Duration::from_secs(seconds))
        }
        _ => return error("unknown-argument"),
    };
    // A registry that can't be trusted is no empty one.
    let scan = match registry_root() {
        Ok(root) => scan_registry(&root),
        Err(failure) => return error(&recovery_diag(&one_line(&failure))),
    };
    let (count, failures) = reap_entries(&SystemProcessIdentityHost::new(), scan, limit);
    if failures.is_empty() {
        println!("BGJOB_REAPED={count}");
        return ExitCode::SUCCESS;
    }
    print!(
        "{}",
        render_rows(&[
            ("BGJOB_REAPED".to_owned(), count.to_string()),
            (
                "BGJOB_RECOVERY_FAILED".to_owned(),
                failures.len().to_string()
            ),
            ("BGJOB_DIAG".to_owned(), failures[0].reason.clone()),
        ])
    );
    for told in failures.into_iter().filter_map(|kept| kept.told) {
        println!("BGJOB_KEPT={told}");
    }
    ExitCode::from(2)
}

/// Reap the rows of `scan`: the count of those removed, and why each other row
/// whose daemon is not live was kept, or some weren't listed. Every probe ends
/// within `limit`, and past it no further row is looked at.
fn reap_entries(
    host: &dyn ProcessIdentityHost,
    scan: RegistryScan,
    limit: Option<Duration>,
) -> (u64, Vec<KeptRow>) {
    let until = limit.map(|limit| host.monotonic_now().saturating_add(limit));
    host.bound_probes(until);
    let mut count = 0_u64;
    let unlisted = |(registry, why): &(PathBuf, String)| {
        let why = format!("not every row could be listed ({why})");
        let remedy = "repair the directory, then run `larch.sh bgjob reap` again";
        KeptRow::telling("registry-unlisted", registry, &why, remedy)
    };
    let mut failures: Vec<KeptRow> = scan.unlisted.iter().map(unlisted).collect();
    for (path, row) in scan.rows {
        if until.is_some_and(|until| host.monotonic_now() >= until) {
            failures.push(KeptRow {
                reason: "reap-time-limit".to_owned(),
                told: None,
            });
            break;
        }
        let entry = match row {
            RegistryRow::Present(entry) => entry,
            RegistryRow::Missing => continue,
            RegistryRow::Unreadable => {
                match reap_unread(host, &path, until) {
                    Ok(true) => count += 1,
                    Ok(false) => {}
                    Err(kept) => failures.push(kept),
                }
                continue;
            }
        };
        let daemon = daemon_liveness(host, &entry);
        // A live daemon is the sole normal owner of its child and timeout
        // path, and unlinks its own completed row. Reap recovers only after
        // the daemon has died, which avoids racing a healthy daemon's result
        // publication and unlink.
        if daemon.live {
            continue;
        }
        // A daemon that could not be checked may be healthy. Keep its row and
        // say so.
        if !daemon.gone {
            failures.push(KeptRow::unproven(&daemon.reason, &path));
            continue;
        }
        let completed =
            read_completed_result(&entry.tmpdir, &entry.result_env, &entry.step).is_some();
        // Recovery verifies the group before either keeping a terminal
        // envelope or removing the row for safe teardown.
        let context = if completed {
            "reap-completed-result"
        } else {
            "reap-daemon-dead"
        };
        let request = RecoveryRequest {
            caller: REAP_CALLER,
            context,
            until,
        };
        match recover_abandoned_entry(host, &path, &entry, request) {
            BgjobRecoveryOutcome::Recovered | BgjobRecoveryOutcome::Gone => count += 1,
            BgjobRecoveryOutcome::Failed(reason) | BgjobRecoveryOutcome::Unverified(reason) => {
                failures.push(KeptRow::unproven(&reason, &path));
            }
            BgjobRecoveryOutcome::Busy => {}
        }
    }
    (count, failures)
}

/// Remove the row at `path`, which [`read_entry`] can't read, when only its
/// session directory is missing and its daemon and every process group of its
/// job are proven gone. Nothing is signaled. `false` means that the row isn't
/// this call's: it went, or another process has its slot.
///
/// # Errors
///
/// Why the row stays. It may be the last durable record of work that still runs.
fn reap_unread(
    host: &dyn ProcessIdentityHost,
    path: &Path,
    until: Option<Duration>,
) -> Result<bool, KeptRow> {
    let unreadable = |why: &str| {
        let remedy = "run `larch.sh bgjob reap` of the larch that wrote it, or remove the file \
                      once nothing of its job runs";
        Err(KeptRow::telling("registry-invalid", path, why, remedy))
    };
    let slot = match SlotLock::try_acquire(path) {
        Ok(Some(slot)) => slot,
        Ok(None) => return Ok(false),
        Err(error) => return unreadable(&one_line(&error)),
    };
    let Some(entry) = StrandedEntry::read(path) else {
        return match slot.row() {
            RegistryRow::Missing => Ok(false),
            _ => unreadable("this larch can't read the row"),
        };
    };
    let daemon = entry.daemon_liveness(host);
    let doubt = if daemon.gone {
        let groups = entry.groups(path).confirm_absent(host, until);
        (!groups.terminated).then_some(groups.reason)
    } else {
        Some(format!("daemon {}: {}", entry.daemon.pid, daemon.reason))
    };
    if let Some(doubt) = doubt {
        return Err(KeptRow::telling(
            "registry-session-gone",
            path,
            &format!(
                "its session directory is gone, and its job, process group {}, is not proven \
                 gone ({})",
                entry.child.pgid,
                recovery_diag(&doubt)
            ),
            "once nothing of the job runs, run `larch.sh bgjob reap` again",
        ));
    }
    match unlink_entry(path) {
        Ok(()) => Ok(true),
        Err(error) => Err(KeptRow::telling(
            BGJOB_UNLINK_FAILED,
            path,
            &format!("its job is gone, but the row can't be removed ({error})"),
            "make it removable, then run `larch.sh bgjob reap` again",
        )),
    }
}

/// Launch the detached daemon for `spec` and return its `STARTED` stdout line.
///
/// `extra_env` is applied to the daemon and therefore to the job child, which
/// is how a rehydrated session environment reaches the launched command.
///
/// # Errors
///
/// Returns a one-line failure message when the daemon cannot be launched or
/// never acknowledges its child.
///
/// The daemon goes on holding the claim of `slot` until it has acknowledged,
/// also when this process ends first.
pub fn spawn_daemon(
    spec: &JobSpec,
    extra_env: &[(String, String)],
    slot: &SlotLock,
) -> Result<String, String> {
    validate_timing_overrides().map_err(|error| one_line(&error))?;
    let executable = daemon_executable().map_err(|error| one_line(&error))?;
    let mut command = without_credentials(Command::new(executable), Needs::NestedLarch); // lint-subprocess-via-runner: ok the daemon must outlive this process, so it cannot be a runner-owned child
    command
        .args(daemon_arguments(spec))
        .stdin(Stdio::from(slot.share().map_err(|error| one_line(&error))?))
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (key, value) in extra_env {
        command.env(key, value);
    }
    command.env(LARCH_ACCOUNT_SELECTED_ENV, submitted_account());
    // Rehydration is job input, never authority to select an internal role.
    command
        .env(ENV_DAEMON_ROLE, "1")
        .env_remove(ENV_DAEMON_MONITOR_ROLE)
        .env_remove(ENV_WORKER_ROLE)
        .env_remove(ENV_WORKER_TMPDIR)
        .env_remove(ENV_WORKER_STEP);
    if let Some(owner) = spec.owner.recorded.as_ref() {
        command.env(ENV_DAEMON_OWNER, render_rows(&owner_rows(owner)));
    } else {
        command.env_remove(ENV_DAEMON_OWNER);
    }
    // The daemon inherits this process group so its own `setsid` can succeed;
    // a spawn-time process group would make it a leader and block detachment.
    let mut child = command.spawn().map_err(|error| one_line(&error))?;
    let timeout = Duration::from_secs_f64(
        startup_ack_timeout_s()
            .map_err(|error| one_line(&error))?
            .max(0.0),
    );
    let pgid = match read_acknowledgement(&mut child, timeout) {
        Ok(pgid) => pgid,
        Err(mut failure) => {
            teardown_unacknowledged_daemon(&mut child, slot, failure.reader.take());
            return Err("daemon-start-failed".to_owned());
        }
    };
    if pgid
        .parse::<i32>()
        .ok()
        .as_ref()
        .is_none_or(|value| *value <= 0)
    {
        teardown_unacknowledged_daemon(&mut child, slot, None);
        return Err("daemon-start-failed".to_owned());
    }
    Ok(format!(
        "{BGJOB_STATUS_KEY}={BGJOB_STATUS_STARTED} STEP={} PGID={pgid}\n",
        spec.step
    ))
}

/// What holds each command of a job to the account the job was submitted
/// under. Without a decision no account matches it, whatever changes until the
/// job starts.
fn submitted_account() -> String {
    process_account_decision().map_or_else(|_| "undecided".to_owned(), |made| made.mark())
}

/// This executable, which a daemon runs again.
fn daemon_executable() -> std::io::Result<PathBuf> {
    // A unit test's executable has no commands: its test names a stand-in.
    #[cfg(test)]
    if let Some(stand_in) = env::var_os("LARCH_TEST_BGJOB_DAEMON_EXECUTABLE") {
        return Ok(stand_in.into());
    }
    env::current_exe()
}

fn read_acknowledgement(
    child: &mut Child,
    timeout: Duration,
) -> Result<String, AcknowledgementFailure> {
    let Some(stdout) = child.stdout.take() else {
        return Err(AcknowledgementFailure { reader: None });
    };
    // Lets a test hold the timeout until the daemon reaches a startup phase.
    if phase_barrier("before-acknowledgement-wait").is_err() {
        return Err(AcknowledgementFailure { reader: None });
    }
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(stdout)
            .read_line(&mut line)
            .ok()
            .map(|_| line);
        let _ = sender.send(result);
    });
    let Some(line) = receiver.recv_timeout(timeout).ok().flatten() else {
        return Err(AcknowledgementFailure {
            reader: Some(reader),
        });
    };
    if reader.join().is_err() {
        return Err(AcknowledgementFailure { reader: None });
    }
    let parts: Vec<&str> = line.split_whitespace().collect();
    let [child_pid, pgid] = parts.as_slice() else {
        return Err(AcknowledgementFailure { reader: None });
    };
    if child_pid
        .parse::<i32>()
        .ok()
        .as_ref()
        .is_none_or(|value| *value <= 0)
        || pgid
            .parse::<i32>()
            .ok()
            .as_ref()
            .is_none_or(|value| *value <= 0)
    {
        return Err(AcknowledgementFailure { reader: None });
    }
    Ok((*pgid).to_owned())
}

fn teardown_unacknowledged_daemon(
    daemon: &mut Child,
    slot: &SlotLock,
    reader: Option<std::thread::JoinHandle<()>>,
) {
    // Once the supervisor has detached, its inherited process group also
    // contains the gated daemon monitor. Before `setsid` succeeds this falls
    // back to the direct child, so it never signals the launcher's own group.
    kill_direct_child_group(daemon);
    let _ = daemon.wait();
    if let Some(reader) = reader {
        let _ = reader.join();
    }
    let RegistryRow::Present(entry) = slot.row() else {
        return;
    };
    let host = SystemProcessIdentityHost::new();
    let _ = recover_claimed_slot(
        &host,
        slot,
        &entry,
        RecoveryRequest {
            caller: RECOVERY_CALLER,
            context: "startup-acknowledgement-failed",
            until: None,
        },
    );
}

fn daemon_arguments(spec: &JobSpec) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = vec![
        "bgjob".into(),
        "start".into(),
        "--step".into(),
        spec.step.clone().into(),
        "--tmpdir".into(),
        spec.tmpdir.clone().into(),
        "--run-id".into(),
        spec.run_id.clone().into(),
        "--budget-s".into(),
        spec.budget_s.to_string().into(),
        "--log-dir".into(),
        spec.log_dir.clone().into(),
        "--clone-path".into(),
        spec.clone_path.clone().into(),
    ];
    for sentinel in &spec.sentinel_paths {
        arguments.push("--sentinel".into());
        arguments.push(sentinel.clone().into());
    }
    if let Some(merge) = spec.merge_result_env.as_ref() {
        arguments.push("--merge-result-env".into());
        arguments.push(merge.clone().into());
    }
    if let Some(key) = spec.terminal_stdout_key.as_ref() {
        arguments.push("--terminal-stdout-key".into());
        arguments.push(key.clone().into());
    }
    arguments.push("--".into());
    arguments.extend(spec.command.iter().map(Into::into));
    arguments
}

fn launch(parsed: &StartArguments) -> Result<String, String> {
    // Held until the daemon has acknowledged, which it does with its row written.
    let _gate = enter_launch()?;
    let owner = owner_identity_from_env(&parsed.owner_pid).map_err(|error| one_line(&error))?;
    let spec = build_spec(parsed, owner).map_err(|error| one_line(&error))?;
    phase_barrier("launch-preparation").map_err(|error| one_line(&error))?;
    let registry =
        registry_path(&spec.run_id, &spec.step, None).map_err(|error| one_line(&error))?;
    let slot = SlotLock::acquire(&registry).map_err(|error| one_line(&error))?;
    free_slot(&slot)?;
    if parsed.reset_merge_result_env
        && let Some(path) = &spec.merge_result_env
    {
        fs::write(path, "").map_err(|error| one_line(&error))?;
    }
    spawn_daemon(&spec, &[], &slot)
}

/// Keep every session directory from being removed while the result is held.
///
/// A launch takes it before it looks at a path of its session or makes one, so
/// a directory that is gone by then is refused and not made again. A daemon's
/// supervisor takes it for its last write, which comes after the job's row is
/// gone.
///
/// # Errors
///
/// Returns a one-line message when the registry is unusable or the wait for a
/// removal under way fails.
pub fn enter_launch() -> Result<LaunchGate, String> {
    registry_root()
        .and_then(|root| LaunchGate::launch(&root))
        .map_err(|error| one_line(&error))
}

/// Make sure that no job is left in the claimed slot. A row whose job is proven
/// gone is removed; every other one is refused and kept.
fn free_slot(slot: &SlotLock) -> Result<(), String> {
    let entry = match slot.row() {
        RegistryRow::Missing => return Ok(()),
        RegistryRow::Unreadable => return Err("slot-unverifiable".to_owned()),
        RegistryRow::Present(entry) => entry,
    };
    let host = SystemProcessIdentityHost::new();
    let (daemon, child) = (
        daemon_liveness(&host, &entry),
        child_liveness(&host, &entry),
    );
    if daemon.live || child.live {
        return Err("slot-occupied".to_owned());
    }
    if !daemon.gone || !child.gone || job_groups(&entry, slot.registry()).may_survive(&host) {
        return Err("slot-unverifiable".to_owned());
    }
    unlink_entry(slot.registry()).map_err(|_| "slot-clear-failed".to_owned())
}

fn inherited_owner() -> OwnerIdentity {
    OwnerIdentity {
        recorded: owner_from_rows(&env::var(ENV_DAEMON_OWNER).unwrap_or_default()),
    }
}

fn owner_from_rows(text: &str) -> Option<RecordedProcessIdentity> {
    let rows = ordered_rows(text);
    let value = |key: &str| {
        rows.iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, value)| value.clone())
    };
    Some(RecordedProcessIdentity {
        pid: value("PID")?.parse().ok()?,
        pgid: value("PGID")?.parse().ok()?,
        start_time: value("START_TIME")?,
        birth_identity: value("BIRTH_IDENTITY")
            .and_then(|value| ProcessBirthIdentity::parse_wire_value(&value)),
        command_signature: value("COMMAND")?,
        expected_signature: value("EXPECTED").unwrap_or_default(),
    })
}

fn owner_rows(owner: &RecordedProcessIdentity) -> Vec<(String, String)> {
    vec![
        ("PID".to_owned(), owner.pid.to_string()),
        ("PGID".to_owned(), owner.pgid.to_string()),
        ("START_TIME".to_owned(), owner.start_time.clone()),
        (
            "BIRTH_IDENTITY".to_owned(),
            owner
                .birth_identity
                .as_ref()
                .map_or_else(String::new, ProcessBirthIdentity::wire_value),
        ),
        ("COMMAND".to_owned(), owner.command_signature.clone()),
        ("EXPECTED".to_owned(), owner.expected_signature.clone()),
    ]
}

fn owner_identity_from_env(explicit: &str) -> Result<OwnerIdentity, BgjobError> {
    let candidate = owner_pid_candidate(explicit).ok_or_else(|| {
        BgjobError::Invalid(
            "could not capture process identity for owner pid: missing session owner pid"
                .to_owned(),
        )
    })?;
    let missing = || {
        BgjobError::Invalid(format!(
            "could not capture process identity for owner pid {candidate}"
        ))
    };
    let pid = candidate
        .parse::<i32>()
        .ok()
        .filter(|pid| *pid > 0)
        .ok_or_else(missing)?;
    let host = SystemProcessIdentityHost::new();
    let recorded = read_live_process_identity(&host, pid, "").ok_or_else(missing)?;
    Ok(OwnerIdentity {
        recorded: Some(recorded),
    })
}

fn build_spec(parsed: &StartArguments, owner: OwnerIdentity) -> Result<JobSpec, BgjobError> {
    let step = validate_slug(&parsed.step, "step")?;
    let tmpdir = checked_dir(Path::new(&parsed.tmpdir), "tmpdir", true)?;
    let clone_path = match parsed.clone_path.as_str() {
        "" => env::current_dir().map_err(|error| BgjobError::Io(error.to_string()))?,
        raw => checked_dir(Path::new(raw), "clone-path", true)?,
    };
    let run_id = resolve_run_id(&parsed.run_id, &tmpdir, &clone_path);
    let log_dir_argument = (!parsed.log_dir.is_empty()).then(|| PathBuf::from(&parsed.log_dir));
    let (log_dir, _, _) = log_paths(&tmpdir, log_dir_argument.as_deref(), &step)?;
    let sentinel_paths = parsed
        .sentinels
        .iter()
        .map(|raw| ensure_under(Path::new(raw), &tmpdir, "sentinel"))
        .collect::<Result<Vec<_>, _>>()?;
    let merge_result_env = match parsed.merge_result_env.as_str() {
        "" => None,
        raw => Some(validate_merge_result_env(Path::new(raw), &tmpdir)?),
    };
    let terminal_stdout_key = match parsed.terminal_stdout_key.as_str() {
        "" => None,
        raw => Some(validate_terminal_stdout_key(raw)?),
    };
    Ok(JobSpec {
        step,
        tmpdir,
        log_dir,
        budget_s: parsed.budget_s.unwrap_or_default(),
        command: parsed.command.clone(),
        run_id,
        clone_path,
        owner,
        sentinel_paths,
        merge_result_env,
        terminal_stdout_key,
        initial_merge_rows: Vec::new(),
    })
}

/// Return whether the caller asked for usage before the command separator.
fn requests_help(arguments: &[OsString]) -> bool {
    arguments
        .iter()
        .take_while(|argument| argument.as_os_str() != "--")
        .any(|argument| argument == "-h" || argument == "--help")
}

fn help(usage: &str) -> ExitCode {
    println!("{usage}");
    ExitCode::SUCCESS
}

fn one_line(error: &(impl ToString + ?Sized)) -> String {
    error.to_string().replace(['\n', '\r'], " ")
}

fn wall_epoch(wall_time_s: f64) -> Result<i64, String> {
    let duration =
        Duration::try_from_secs_f64(wall_time_s).map_err(|_| "invalid-wall-clock".to_owned())?;
    i64::try_from(duration.as_secs()).map_err(|_| "invalid-wall-clock".to_owned())
}

fn error(detail: &str) -> ExitCode {
    println!("BGJOB_ERROR={detail}");
    ExitCode::from(2)
}

fn write_merge_result_env_error(detail: &str, code: u8) -> ExitCode {
    eprintln!("bgjob write-merge-result-env: {detail}");
    ExitCode::from(code)
}

pub fn validate_worker_program(command: &[String]) -> Result<(), String> {
    validate_worker_program_with_path(command, env::var_os("PATH").as_deref())
}

fn validate_worker_program_with_path(
    command: &[String],
    path: Option<&OsStr>,
) -> Result<(), String> {
    let Some(program) = command.first() else {
        return Err("missing-command".to_owned());
    };
    if program.contains('/') || worker_program_on_path(program, path) {
        return Ok(());
    }
    Err(format!(
        "worker-program-not-found PROGRAM={}",
        one_line(program)
    ))
}

fn worker_program_on_path(program: &str, path: Option<&OsStr>) -> bool {
    path.is_some_and(|path| {
        env::split_paths(path)
            .map(|directory| directory.join(program))
            .any(|candidate| {
                fs::metadata(candidate).is_ok_and(|metadata| {
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                })
            })
    })
}

fn parse_start(arguments: &[OsString]) -> Result<StartArguments, String> {
    let values = utf8_arguments(arguments, "invalid-argument-encoding")?;
    let mut parsed = StartArguments::default();
    let mut index = 0;
    while index < values.len() {
        let value = &values[index];
        if value == "--" {
            parsed.command.extend_from_slice(&values[index + 1..]);
            break;
        }
        if !value.starts_with('-') {
            parsed.command.extend_from_slice(&values[index..]);
            break;
        }
        let (name, inline) = split_inline_option(value);
        match name {
            "--step" => {
                parsed.step =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
            }
            "--tmpdir" => {
                parsed.tmpdir =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
            }
            "--run-id" => {
                parsed.run_id =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
            }
            "--log-dir" => {
                parsed.log_dir =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
            }
            "--owner-pid" => {
                parsed.owner_pid =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
            }
            "--clone-path" => {
                parsed.clone_path =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
            }
            "--merge-result-env" => {
                parsed.merge_result_env =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
            }
            "--reset-merge-result-env" if inline.is_none() => {
                parsed.reset_merge_result_env = true;
            }
            "--new-tmpdir" => {
                parsed.new_tmpdir =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
                validate_slug(&parsed.new_tmpdir, "new-tmpdir")
                    .map_err(|_| "invalid-new-tmpdir")?;
            }
            "--terminal-stdout-key" => {
                parsed.terminal_stdout_key =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
            }
            "--sentinel" => parsed.sentinels.push(take_option_value(
                &values,
                &mut index,
                inline,
                "missing-option-argument",
            )?),
            "--budget-s" => {
                let raw =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
                parsed.budget_s = Some(raw.parse::<i64>().map_err(|_| "invalid-budget")?);
            }
            _ => return Err("unrecognized-argument".to_owned()),
        }
        index += 1;
    }
    finish_start(parsed)
}

fn finish_start(mut parsed: StartArguments) -> Result<StartArguments, String> {
    if parsed.command.is_empty() {
        return Err("missing-command".to_owned());
    }
    match parsed.budget_s {
        None => return Err("missing-budget".to_owned()),
        Some(budget) if budget <= 0 => return Err("invalid-budget".to_owned()),
        Some(_) => {}
    }
    if parsed.reset_merge_result_env && parsed.merge_result_env.is_empty() {
        return Err("missing-merge-result-env".to_owned());
    }
    if parsed.new_tmpdir.is_empty() {
        if parsed.tmpdir.is_empty() {
            parsed.tmpdir = env_string(ENV_IMPLEMENT_TMPDIR);
        }
        if parsed.tmpdir.is_empty() {
            return Err("missing-tmpdir".to_owned());
        }
    } else if !parsed.tmpdir.is_empty() {
        return Err("tmpdir-given-twice".to_owned());
    }
    validate_worker_program(&parsed.command)?;
    Ok(parsed)
}

fn parse_wait(arguments: &[OsString]) -> Result<WaitArguments, &'static str> {
    let values = utf8_arguments(arguments, "invalid-argument-encoding")?;
    let mut parsed = WaitArguments::default();
    let mut index = 0;
    while index < values.len() {
        let (name, inline) = split_inline_option(&values[index]);
        match name {
            "--step" => {
                parsed.step =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
            }
            "--tmpdir" => {
                parsed.tmpdir =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
            }
            "--run-id" => {
                parsed.run_id =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
            }
            "--max-wait-s" => {
                let raw =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
                let value = raw.parse::<i64>().map_err(|_| "invalid-max-wait")?;
                if !(0..=BGJOB_WAIT_MAX_CHUNK_S).contains(&value) {
                    return Err("invalid-max-wait");
                }
                parsed.max_wait_s = value;
            }
            "--poll-interval-s" => {
                let raw =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
                parsed.poll_interval_s = raw.parse::<f64>().map_err(|_| "invalid-poll-interval")?;
            }
            _ => return Err("unrecognized-argument"),
        }
        index += 1;
    }
    if parsed.step.is_empty() {
        return Err("missing-step");
    }
    if parsed.tmpdir.is_empty() {
        parsed.tmpdir = env_string(ENV_IMPLEMENT_TMPDIR);
    }
    if parsed.tmpdir.is_empty() {
        return Err("missing-tmpdir");
    }
    Ok(parsed)
}

fn parse_stop(arguments: &[OsString]) -> Result<StopArguments, &'static str> {
    let values = utf8_arguments(arguments, "invalid-argument-encoding")?;
    let mut parsed = StopArguments::default();
    let mut index = 0;
    while index < values.len() {
        let (name, inline) = split_inline_option(&values[index]);
        let target = match name {
            "--step" => &mut parsed.step,
            "--tmpdir" => &mut parsed.tmpdir,
            "--run-id" => &mut parsed.run_id,
            _ => return Err("unrecognized-argument"),
        };
        *target = take_option_value(&values, &mut index, inline, "missing-option-argument")?;
        index += 1;
    }
    if parsed.step.is_empty() {
        return Err("missing-step");
    }
    if parsed.tmpdir.is_empty() {
        parsed.tmpdir = env_string(ENV_IMPLEMENT_TMPDIR);
    }
    if parsed.tmpdir.is_empty() {
        return Err("missing-tmpdir");
    }
    Ok(parsed)
}

fn parse_write_merge_result_env(
    arguments: &[OsString],
) -> Result<WriteMergeResultEnvArguments, &'static str> {
    let values = utf8_arguments(arguments, "invalid-argument-encoding")?;
    let mut parsed = WriteMergeResultEnvArguments::default();
    let mut index = 0;
    while index < values.len() {
        let (name, inline) = split_inline_option(&values[index]);
        match name {
            "--path" => {
                parsed.path =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
            }
            "--tmpdir" => {
                parsed.tmpdir =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
            }
            "--source" => {
                parsed.source =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
            }
            "--row" => {
                let raw =
                    take_option_value(&values, &mut index, inline, "missing-option-argument")?;
                let row = parse_single_kv_row(&raw, ParseOptions::legacy()).ok_or("invalid-row")?;
                parsed
                    .rows
                    .push((row.key().to_owned(), row.value().to_owned()));
            }
            "--require-key" => parsed.required_keys.push(take_option_value(
                &values,
                &mut index,
                inline,
                "missing-option-argument",
            )?),
            "--require-any-key" => parsed.required_any_keys.push(take_option_value(
                &values,
                &mut index,
                inline,
                "missing-option-argument",
            )?),
            _ => return Err("unrecognized-argument"),
        }
        index += 1;
    }
    if parsed.path.is_empty() {
        return Err("missing-path");
    }
    if parsed.tmpdir.is_empty() {
        return Err("missing-tmpdir");
    }
    if parsed.source.is_empty() == parsed.rows.is_empty() {
        return Err("require-exactly-one-of-source-or-row");
    }
    if parsed.source.is_empty()
        && (!parsed.required_keys.is_empty() || !parsed.required_any_keys.is_empty())
    {
        return Err("source-requirement-without-source");
    }
    Ok(parsed)
}

fn env_string(name: &str) -> String {
    env::var(name).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Daemon role
// ---------------------------------------------------------------------------

fn daemon_supervisor_body(spec: &JobSpec, gate: LaunchGate) -> Result<(), String> {
    // Detach from the launching session so the job outlives its orchestrator
    // shell. This direct parent stays alive only to reap the daemon monitor and
    // persist its exit code or signal for a later foreground recovery.
    setsid().map_err(|error| one_line(&error))?;
    let slot = inherited_slot(spec, std::io::stdin())?;
    dup2_stdin(null_device()?).map_err(|error| one_line(&error))?;
    let root = bgjob_dir(&spec.tmpdir).map_err(|error| one_line(&error))?;
    fs::create_dir_all(&root).map_err(|error| one_line(&error))?;
    let status_path =
        daemon_status_path(&spec.tmpdir, &spec.step).map_err(|error| one_line(&error))?;
    let mut daemon = spawn_daemon_monitor(spec, &slot).map_err(|error| one_line(&error))?;
    let daemon_pid = match i32::try_from(daemon.child.id()) {
        Ok(pid) => pid,
        Err(error) => {
            let _ = daemon.child.kill();
            let _ = daemon.child.wait();
            return Err(one_line(&error));
        }
    };
    if let Err(error) = private_atomic_write(
        &status_path,
        &render_rows(&daemon_status_rows(DaemonStatus::Pending {
            pid: daemon_pid,
        })),
        &root,
    ) {
        let _ = daemon.child.kill();
        let _ = daemon.child.wait();
        return Err(one_line(&error));
    }
    // From here on the monitor alone holds the claim.
    drop((slot, gate));
    if let Err(error) = release_daemon_monitor(&mut daemon) {
        let _ = daemon.child.kill();
        let status = daemon
            .child
            .wait()
            .map_err(|wait_error| one_line(&wait_error))?;
        write_daemon_termination(&status_path, &root, daemon_pid, status)?;
        return Err(error);
    }
    let status = daemon.child.wait().map_err(|error| one_line(&error))?;
    write_daemon_termination(&status_path, &root, daemon_pid, status)
}

/// The slot's claim, which the launching process handed down as `stream`.
fn inherited_slot(spec: &JobSpec, stream: impl AsFd) -> Result<SlotLock, String> {
    let file = stream
        .as_fd()
        .try_clone_to_owned()
        .map(File::from)
        .map_err(|error| one_line(&error))?;
    let registry =
        registry_path(&spec.run_id, &spec.step, None).map_err(|error| one_line(&error))?;
    SlotLock::inherited(file, &registry).map_err(|error| one_line(&error))
}

fn null_device() -> Result<File, String> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")
        .map_err(|error| one_line(&error))
}

fn spawn_daemon_monitor(spec: &JobSpec, slot: &SlotLock) -> std::io::Result<SpawnedDaemonMonitor> {
    let executable = env::current_exe()?;
    let mut command = without_credentials(Command::new(executable), Needs::NestedLarch); // lint-subprocess-via-runner: ok the detached supervisor must directly reap its daemon monitor
    command
        .args(daemon_arguments(spec))
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        // The gate has its stdin, so the claim comes down as its stderr.
        .stderr(Stdio::from(slot.share()?))
        .env(ENV_DAEMON_ROLE, "1")
        .env(ENV_DAEMON_MONITOR_ROLE, "1")
        .env_remove(ENV_WORKER_ROLE)
        .env_remove(ENV_WORKER_TMPDIR)
        .env_remove(ENV_WORKER_STEP);
    let mut child = command.spawn()?;
    let Some(gate) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(std::io::Error::other("daemon monitor gate unavailable"));
    };
    Ok(SpawnedDaemonMonitor {
        child,
        gate: Some(gate),
    })
}

fn release_daemon_monitor(daemon: &mut SpawnedDaemonMonitor) -> Result<(), String> {
    let Some(mut gate) = daemon.gate.take() else {
        return Err("daemon-monitor-gate-unavailable".to_owned());
    };
    gate.write_all(DAEMON_GATE.as_bytes())
        .and_then(|()| gate.flush())
        .map_err(|error| one_line(&error))
}

fn await_daemon_gate() -> Result<(), String> {
    let mut gate = String::new();
    BufReader::new(std::io::stdin())
        .read_line(&mut gate)
        .map_err(|error| one_line(&error))?;
    if gate == DAEMON_GATE {
        Ok(())
    } else {
        Err("daemon-monitor-gate-not-released".to_owned())
    }
}

fn write_daemon_termination(
    path: &Path,
    root: &Path,
    pid: i32,
    status: std::process::ExitStatus,
) -> Result<(), String> {
    let termination = match (status.code(), status.signal()) {
        (Some(exit), None) => DaemonTermination {
            pid,
            exit: Some(exit),
            signal: None,
        },
        (None, Some(signal)) => DaemonTermination {
            pid,
            exit: None,
            signal: Some(signal),
        },
        _ => return Err("daemon-monitor-termination-unavailable".to_owned()),
    };
    phase_barrier("before-daemon-termination").map_err(|error| one_line(&error))?;
    if !root.is_dir() {
        return Ok(());
    }
    phase_barrier("before-termination-gate").map_err(|error| one_line(&error))?;
    // The monitor has removed the row by now unless it failed, so only the gate
    // keeps a removal of the session directory from running at the same time.
    let _gate = enter_launch()?;
    private_atomic_write(
        path,
        &render_rows(&daemon_status_rows(DaemonStatus::Terminated(termination))),
        root,
    )
    .map_err(|error| one_line(&error))
}

fn daemon_body(spec: &JobSpec, gate: LaunchGate) -> Result<(), String> {
    // Capture the persistent worker leader before releasing its private gate.
    let host = SystemProcessIdentityHost::new();
    let slot = inherited_slot(spec, std::io::stderr())?;
    dup2_stderr(null_device()?).map_err(|error| one_line(&error))?;
    fs::create_dir_all(&spec.log_dir).map_err(|error| one_line(&error))?;
    let root = bgjob_dir(&spec.tmpdir).map_err(|error| one_line(&error))?;
    fs::create_dir_all(&root).map_err(|error| one_line(&error))?;
    clear_completion_residue(&spec.tmpdir, &spec.step).map_err(|error| one_line(&error))?;
    let worker_status =
        worker_status_path(&spec.tmpdir, &spec.step).map_err(|error| one_line(&error))?;
    let _ = remove_result_residue(&worker_status);
    let stdout_log = spec.log_dir.join(format!("{}.stdout.log", spec.step));
    let stderr_log = spec.log_dir.join(format!("{}.stderr.log", spec.step));
    set_aside_logs(&spec.log_dir, &spec.step).map_err(|error| one_line(&error))?;
    let stdout_handle =
        open_verified_log(&stdout_log, &spec.log_dir).map_err(|error| one_line(&error))?;
    let stderr_handle =
        open_verified_log(&stderr_log, &spec.log_dir).map_err(|error| one_line(&error))?;
    let mut worker =
        spawn_job(spec, stdout_handle, stderr_handle).map_err(|error| one_line(&error))?;
    if let Err(error) = phase_barrier("after-child-spawn") {
        // The gate has not opened, so this direct child handle is still the
        // only process that can own the group. Reap it before reporting the
        // interrupted pre-registry phase.
        kill_and_reap(worker.child);
        return Err(one_line(&error));
    }
    let (child_identity, mut entry, registry) =
        match register_startup(&host, spec, &worker.child, &stdout_log, &stderr_log) {
            Ok(startup) => startup,
            Err(error) => {
                // Before a row exists the gate prevents the worker from starting
                // the requested command. Reap the worker's dedicated group before
                // reporting a failed launch.
                kill_and_reap(worker.child);
                return Err(error);
            }
        };
    // The row now keeps the session directory.
    drop(gate);
    // Later failures leave this durable row claimable by a waiter or reaper.
    phase_barrier("after-registry-publication").map_err(|error| one_line(&error))?;
    let startup = match write_startup_marker(spec, &child_identity, &registry) {
        Ok(startup) => startup,
        Err(error) => {
            return teardown_registered_startup(
                &host,
                spec,
                &mut worker.child,
                &entry,
                &registry,
                None,
                &one_line(&error),
            );
        }
    };
    phase_barrier("after-startup-marker").map_err(|error| one_line(&error))?;
    if let Err(error) = release_worker(&mut worker) {
        return teardown_registered_startup(
            &host,
            spec,
            &mut worker.child,
            &entry,
            &registry,
            Some(&startup),
            &error,
        );
    }
    if let Err(error) = acknowledge_start(&worker.child) {
        return teardown_registered_startup(
            &host,
            spec,
            &mut worker.child,
            &entry,
            &registry,
            Some(&startup),
            &error,
        );
    }
    phase_barrier("after-acknowledgement").map_err(|error| one_line(&error))?;
    let _ = fs::remove_file(&startup);
    drop(slot);
    match monitor(spec, &mut worker, &mut entry, &registry, &host) {
        Ok(()) => Ok(()),
        Err(message) => {
            // Registration succeeded before the gate opened. A later error
            // leaves its complete durable row for the shared recovery owner.
            Err(message)
        }
    }
}

/// Move the logs of the step's last start to `<step>.<stream>.<n>.log`, with the
/// first `n` that neither stream has, so that this start begins empty ones.
///
/// Only a regular file is moved: anything else is refused when the log opens.
fn set_aside_logs(log_dir: &Path, step: &str) -> std::io::Result<()> {
    const STREAMS: [&str; 2] = ["stdout", "stderr"];
    let last: Vec<_> = STREAMS
        .into_iter()
        .map(|stream| (stream, log_dir.join(format!("{step}.{stream}.log"))))
        .filter(|(_, path)| fs::symlink_metadata(path).is_ok_and(|found| found.is_file()))
        .collect();
    if last.is_empty() {
        return Ok(());
    }
    let mut number = 1_u64;
    let kept = |stream: &str, number: u64| log_dir.join(format!("{step}.{stream}.{number}.log"));
    while STREAMS
        .iter()
        .any(|stream| fs::symlink_metadata(kept(stream, number)).is_ok())
    {
        number += 1;
    }
    for (stream, path) in last {
        fs::rename(path, kept(stream, number))?;
    }
    Ok(())
}

/// The stop grace a job's row records: an epic landing has cleanup to finish
/// and a reviewer call a CLI to end. Every other job has none.
fn teardown_grace_ms(command: &[String]) -> Result<Option<u64>, String> {
    if !is_epic_command(command) {
        return Ok(None);
    }
    let grace = epic_stop_grace_from_env()?;
    Ok(Some(u64::try_from(grace.as_millis()).unwrap_or(u64::MAX)))
}

fn register_startup(
    host: &SystemProcessIdentityHost,
    spec: &JobSpec,
    child: &Child,
    stdout_log: &Path,
    stderr_log: &Path,
) -> Result<(RecordedProcessIdentity, RegistryEntry, PathBuf), String> {
    let child_pid = i32::try_from(child.id()).map_err(|error| one_line(&error))?;
    let Some(child_identity) = capture_identity(host, child_pid, "") else {
        return Err(format!(
            "could not capture process identity for pid {child_pid}"
        ));
    };
    let daemon_pid = i32::try_from(std::process::id()).map_err(|error| one_line(&error))?;
    let Some(daemon_identity) = capture_identity(host, daemon_pid, "") else {
        return Err("could not capture daemon process identity".to_owned());
    };
    phase_barrier("after-identity-capture").map_err(|error| one_line(&error))?;
    let start_epoch = wall_epoch(host.wall_time_secs())?;
    let entry = RegistryEntry {
        step: spec.step.clone(),
        run_id: spec.run_id.clone(),
        tmpdir: spec.tmpdir.clone(),
        log_dir: spec.log_dir.clone(),
        clone_path: spec.clone_path.clone(),
        daemon: daemon_identity,
        child: child_identity.clone(),
        // The worker itself never execs: it remains the durable group leader
        // while the requested command and all group descendants run.
        child_allows_exec: false,
        owner: spec.owner.recorded.clone(),
        start_epoch,
        heartbeat_epoch: start_epoch,
        budget_s: spec.budget_s,
        teardown_grace_ms: teardown_grace_ms(&spec.command)?,
        stdout_log: stdout_log.to_path_buf(),
        stderr_log: stderr_log.to_path_buf(),
        result_env: result_env_path(&spec.tmpdir, &spec.step).map_err(|error| one_line(&error))?,
        recovery_inputs_recorded: true,
        merge_result_env: spec.merge_result_env.clone(),
        terminal_stdout_key: spec.terminal_stdout_key.clone(),
        sentinel_paths: spec.sentinel_paths.clone(),
    };
    let registry = write_entry(&entry).map_err(|failure| one_line(&failure))?;
    Ok((child_identity, entry, registry))
}

/// Render one finished child's result code the way the Python owner did.
fn exit_token(status: std::process::ExitStatus) -> String {
    status
        .code()
        .or_else(|| status.signal().map(|signal| -signal))
        .unwrap_or_default()
        .to_string()
}

/// End a worker that no row records yet. It takes the child, so a failed
/// startup can't clean up the same one twice (#9936).
fn kill_and_reap(mut child: Child) {
    kill_direct_child_group(&mut child);
    reap_child(&mut child, CHILD_REAP_TIMEOUT);
}

/// Kill the dedicated process group of a child we still own directly.
///
/// This is limited to startup failures before a durable identity can be
/// recorded. `spawn_job` creates this group with the child's own PID, and the
/// unreaped `Child` handle prevents PID reuse while the direct cleanup runs.
fn kill_direct_child_group(child: &mut Child) {
    let Ok(child_pid) = i32::try_from(child.id()) else {
        let _ = child.kill();
        return;
    };
    // Lets a test count the cleanups of one child.
    let _ = phase_barrier(&format!("kill-child-group-{child_pid}"));
    let group = getpgid(Some(Pid::from_raw(child_pid)))
        .ok()
        .map(Pid::as_raw)
        .filter(|pgid| *pgid == child_pid);
    if let Some(group) = group {
        let group = Pid::from_raw(group);
        let _ = killpg(group, Signal::SIGTERM);
        thread::sleep(IDENTITY_CAPTURE_SLEEP);
        let _ = killpg(group, Signal::SIGKILL);
    } else {
        let _ = child.kill();
    }
}

fn spawn_job(spec: &JobSpec, stdout: File, stderr: File) -> std::io::Result<SpawnedWorker> {
    let executable = env::current_exe()?;
    let (gate, theirs) = UnixStream::pair()?;
    let mut command = without_credentials(Command::new(executable), Needs::NestedLarch); // lint-subprocess-via-runner: ok the detached worker intentionally owns the long-running job process group
    command
        .args(["bgjob", "start"])
        .args(&spec.command)
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .env_remove(ENV_DAEMON_ROLE)
        .env_remove(ENV_DAEMON_MONITOR_ROLE)
        .env_remove(ENV_DAEMON_OWNER)
        .env(ENV_WORKER_ROLE, "1")
        .env(ENV_WORKER_TMPDIR, &spec.tmpdir)
        .env(ENV_WORKER_STEP, &spec.step);
    command.process_group(0);
    let child = command.spawn()?;
    Ok(SpawnedWorker { child, gate })
}

fn release_worker(worker: &mut SpawnedWorker) -> Result<(), String> {
    worker
        .gate
        .write_all(WORKER_GATE.as_bytes())
        .map_err(|error| one_line(&error))
}

fn acknowledge_start(child: &Child) -> Result<(), String> {
    let child_pid = i32::try_from(child.id()).map_err(|error| one_line(&error))?;
    let pgid = getpgid(Some(Pid::from_raw(child_pid))).map_err(|error| one_line(&error))?;
    phase_barrier("before-acknowledgement").map_err(|error| one_line(&error))?;
    let mut stdout = std::io::stdout();
    stdout
        .write_all(format!("{child_pid} {pgid}\n").as_bytes())
        .and_then(|()| stdout.flush())
        .map_err(|error| one_line(&error))?;
    Ok(())
}

fn write_startup_marker(
    spec: &JobSpec,
    child: &RecordedProcessIdentity,
    registry: &Path,
) -> Result<PathBuf, BgjobError> {
    let startup = startup_env_path(&spec.tmpdir, &spec.step)?;
    let root = bgjob_dir(&spec.tmpdir)?;
    let mut rows = startup_rows(&spec.step, epoch_now());
    rows.extend([
        ("RUN_ID".to_owned(), spec.run_id.clone()),
        ("STARTUP_PHASE".to_owned(), "registry-published".to_owned()),
        ("CHILD_PID".to_owned(), child.pid.to_string()),
        ("CHILD_PGID".to_owned(), child.pgid.to_string()),
        ("CHILD_START_TIME".to_owned(), child.start_time.clone()),
        (
            "CHILD_BIRTH_IDENTITY".to_owned(),
            child
                .birth_identity
                .as_ref()
                .map_or_else(String::new, larch_core::ProcessBirthIdentity::wire_value),
        ),
        ("REGISTRY".to_owned(), registry.display().to_string()),
    ]);
    private_atomic_write(&startup, &render_rows(&rows), &root)?;
    Ok(startup)
}

fn teardown_registered_startup(
    host: &SystemProcessIdentityHost,
    spec: &JobSpec,
    child: &mut Child,
    entry: &RegistryEntry,
    registry: &Path,
    startup: Option<&Path>,
    reason: &str,
) -> Result<(), String> {
    let teardown = end_job(
        host,
        child,
        entry,
        registry,
        &TeardownRequest {
            log_dir: &spec.log_dir,
            step: &spec.step,
            reason: "startup-failed",
            caller: DAEMON_CALLER,
        },
    );
    match teardown {
        Ok(()) => {
            if let Err(error) = unlink_entry(registry) {
                append_teardown_diagnostic(spec, BGJOB_UNLINK_FAILED, &one_line(&error));
            }
            if let Some(startup) = startup {
                let _ = fs::remove_file(startup);
            }
        }
        Err(teardown_reason) => {
            append_teardown_diagnostic(spec, "startup-failed", &teardown_reason);
        }
    }
    Err(reason.to_owned())
}

fn worker(arguments: &[OsString]) -> ExitCode {
    worker_body(arguments).map_or_else(
        |_| ExitCode::from(2),
        |rc| {
            rc.parse::<u8>()
                .map_or_else(|_| ExitCode::from(2), ExitCode::from)
        },
    )
}

fn worker_body(arguments: &[OsString]) -> Result<String, String> {
    let command = utf8_arguments(arguments, "invalid-worker-command").map_err(ToOwned::to_owned)?;
    let (program, arguments) = command
        .split_first()
        .ok_or_else(|| "missing-worker-command".to_owned())?;
    let tmpdir = PathBuf::from(env::var(ENV_WORKER_TMPDIR).map_err(|_| "missing-worker-tmpdir")?);
    let step = env::var(ENV_WORKER_STEP).map_err(|_| "missing-worker-step")?;
    let status_path = worker_status_path(&tmpdir, &step).map_err(|error| one_line(&error))?;
    let root = bgjob_dir(&tmpdir).map_err(|error| one_line(&error))?;

    // The daemon holds the write end until it has captured this persistent
    // leader and atomically published the registry row. An EOF means the
    // daemon died before that point, so the worker exits without launching
    // application work.
    let mut gate = String::new();
    BufReader::new(std::io::stdin())
        .read_line(&mut gate)
        .map_err(|error| one_line(&error))?;
    if gate != WORKER_GATE {
        return Err("worker-gate-not-released".to_owned());
    }

    let launch = worker_command(program, arguments);
    let mut requested = without_credentials(Command::new(&launch.program), Needs::NestedLarch); // lint-subprocess-via-runner: ok the durable worker owns the requested long-running child
    requested
        .args(&launch.arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .env(ENV_JOB, tmpdir.join(&step))
        .env_remove(ENV_DAEMON_ROLE)
        .env_remove(ENV_DAEMON_MONITOR_ROLE)
        .env_remove(ENV_DAEMON_OWNER)
        .env_remove(ENV_WORKER_ROLE)
        .env_remove(ENV_WORKER_TMPDIR)
        .env_remove(ENV_WORKER_STEP);
    let exit_status = match requested.spawn() {
        Ok(mut child) => child.wait().map_err(|error| one_line(&error))?,
        Err(error) => {
            eprintln!(
                "bgjob worker: failed to spawn {}: {}",
                launch.program.to_string_lossy(),
                one_line(&error)
            );
            write_worker_status(&status_path, &root, &step, "2")?;
            return Ok("2".to_owned());
        }
    };
    let rc = exit_token(exit_status);
    wait_for_worker_group()?;
    write_worker_status(&status_path, &root, &step, &rc)?;
    Ok(rc)
}

fn worker_command(program: &str, arguments: &[String]) -> WorkerCommand {
    worker_command_for(
        program,
        arguments,
        cfg!(target_os = "macos"),
        env::var(ENV_BGJOB_CAFFEINATE).as_deref() == Ok("true"),
        Path::new(CAFFEINATE_PATH).is_file(),
    )
}

fn worker_command_for(
    program: &str,
    arguments: &[String],
    darwin: bool,
    caffeinate_enabled: bool,
    caffeinate_available: bool,
) -> WorkerCommand {
    if darwin && caffeinate_enabled && caffeinate_available {
        let mut wrapped_arguments = Vec::with_capacity(arguments.len().saturating_add(2));
        wrapped_arguments.extend([OsString::from("-i"), OsString::from(program)]);
        wrapped_arguments.extend(arguments.iter().map(OsString::from));
        return WorkerCommand {
            program: OsString::from(CAFFEINATE_PATH),
            arguments: wrapped_arguments,
        };
    }
    WorkerCommand {
        program: OsString::from(program),
        arguments: arguments.iter().map(OsString::from).collect(),
    }
}

fn write_worker_status(path: &Path, root: &Path, step: &str, rc: &str) -> Result<(), String> {
    let rows = [
        ("WORKER_RC".to_owned(), rc.to_owned()),
        ("STEP".to_owned(), step.to_owned()),
    ];
    private_atomic_write(path, &render_rows(&rows), root).map_err(|error| one_line(&error))
}

fn wait_for_worker_group() -> Result<(), String> {
    let pid = i32::try_from(std::process::id()).map_err(|error| one_line(&error))?;
    let group_id = getpgid(Some(Pid::from_raw(pid)))
        .map_err(|error| one_line(&error))?
        .as_raw();
    let host = SystemProcessIdentityHost::new();
    loop {
        if let Some(members) = collect_process_group_members_checked(&host, group_id)
            && members.iter().all(|member| *member == pid)
            && host.get_pgid(pid) == Some(group_id)
        {
            return Ok(());
        }
        // A failed probe is not evidence that descendants are gone. Staying
        // alive leaves the recorded group leader available to the daemon's
        // bounded budget/orphan teardown path.
        thread::sleep(IDENTITY_CAPTURE_SLEEP);
    }
}

fn worker_result_token(spec: &JobSpec, status: std::process::ExitStatus) -> String {
    let Ok(path) = worker_status_path(&spec.tmpdir, &spec.step) else {
        return exit_token(status);
    };
    let Some(rows) = read_result(&path) else {
        return exit_token(status);
    };
    let value = |key: &str| {
        rows.iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, value)| value.as_str())
    };
    match (value("WORKER_RC"), value("STEP")) {
        (Some(rc), Some(step)) if !rc.is_empty() && step == spec.step => rc.to_owned(),
        _ => exit_token(status),
    }
}

fn monitor(
    spec: &JobSpec,
    worker: &mut SpawnedWorker,
    entry: &mut RegistryEntry,
    registry: &Path,
    host: &SystemProcessIdentityHost,
) -> Result<(), String> {
    let grace_s = owner_grace_s().map_err(|error| one_line(&error))?;
    let poll = Duration::from_secs_f64(
        daemon_poll_interval_s()
            .map_err(|error| one_line(&error))?
            .max(0.0),
    );
    let budget = job_budget(spec.budget_s);
    // A request that can't be read is left to the loop's own look, which ends the job.
    let is_asked = |entry: &RegistryEntry| matches!(stop_is_requested(entry), Ok(true));
    let mut monitor_state = MonitorLivenessState::new(host);
    let mut is_written = true;
    let (terminal, elapsed) = loop {
        let step =
            check_monitor_liveness(host, spec.owner.recorded.as_ref(), monitor_state, grace_s);
        monitor_state = step.state;
        let elapsed = step.elapsed;
        let heartbeat = refresh_registry_heartbeat(entry, registry, step.wall_time_s);
        if let Some(terminal) = end_after_heartbeat(spec, heartbeat, &mut is_written) {
            break (terminal, elapsed);
        }
        // Test-only phase barriers can stop the daemon after its worker
        // becomes a zombie but before this direct parent reaps it. That is
        // the real missing-pid recovery window `wait` must handle without a
        // process panic or a silent terminal-envelope loss.
        phase_barrier("before-worker-reap").map_err(|error| one_line(&error))?;
        match worker.child.try_wait() {
            Ok(Some(status)) => {
                phase_barrier("after-leader-exit").map_err(|error| one_line(&error))?;
                break (
                    MonitorTerminal::Exited(worker_result_token(spec, status)),
                    elapsed,
                );
            }
            Ok(None) => {}
            Err(error) => {
                break (
                    MonitorTerminal::Failed("child-wait-error", one_line(&error)),
                    elapsed,
                );
            }
        }
        match stop_is_requested(entry) {
            Ok(false) => {}
            Ok(true) => break (MonitorTerminal::Teardown(BGJOB_RC_STOPPED), elapsed),
            Err(error) => {
                break (
                    MonitorTerminal::Failed("stop-request-unreadable", one_line(&error)),
                    elapsed,
                );
            }
        }
        if elapsed >= budget {
            break (MonitorTerminal::Teardown(BGJOB_RC_TIMEOUT), elapsed);
        }
        if let (true, Some(validation)) = (step.orphaned, step.validation.as_ref()) {
            // An active foreground wait refreshes a lease under the session
            // tmpdir. Keep the child alive while that lease is fresh so an
            // ephemeral start-shell owner (#8639) cannot orphan a still-waited
            // job. When wait stops, the lease ages out and orphaning resumes.
            if wait_lease_is_fresh_at(
                &spec.tmpdir,
                &spec.step,
                BGJOB_WAIT_LEASE_TTL_S,
                step.wall_time_s,
            ) {
                let _ = phase_barrier("orphan-kept-by-lease");
                pause_for_end(host, &mut worker.gate, poll, &|| is_asked(entry));
                continue;
            }
            append_orphan_diagnostic(spec, validation, step.owner_failure_count);
            break (MonitorTerminal::Teardown(BGJOB_RC_ORPHANED), elapsed);
        }
        pause_for_end(host, &mut worker.gate, poll, &|| is_asked(entry));
    };
    let (rc_token, teardown_reason) = match terminal {
        MonitorTerminal::Exited(rc) => (rc, "child-exited"),
        MonitorTerminal::Teardown(reason) => (reason.to_owned(), reason),
        MonitorTerminal::Failed(context, reason) => {
            append_teardown_diagnostic(spec, context, &reason);
            ("2".to_owned(), context)
        }
        MonitorTerminal::Displaced => (String::new(), DISPLACED),
    };
    let elapsed_s = i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX);
    let request = TeardownRequest {
        log_dir: &spec.log_dir,
        step: &spec.step,
        reason: teardown_reason,
        caller: DAEMON_CALLER,
    };
    let ended = end_job(host, &mut worker.child, entry, registry, &request);
    if let Err(reason) = ended {
        append_teardown_diagnostic(spec, teardown_reason, &reason);
        // Retain the registry and omit a terminal result: daemon-death
        // recovery can retry from the durable identity instead of claiming a
        // timed-out/orphaned group is gone when it is not.
        return Ok(());
    }
    // The claim makes the look at the row's owner, the publication and the
    // removal one step for a start or a recovery of the same slot.
    let slot = SlotLock::acquire(registry).map_err(|error| one_line(&error))?;
    if teardown_reason == DISPLACED || !slot.is_held_by(entry) {
        return Err(DISPLACED.to_owned());
    }
    write_result(spec, &rc_token, elapsed_s)?;
    if let Ok(path) = worker_status_path(&spec.tmpdir, &spec.step) {
        let _ = remove_result_residue(&path);
    }
    if let Err(error) = unlink_entry(registry) {
        append_teardown_diagnostic(spec, BGJOB_UNLINK_FAILED, &one_line(&error));
    }
    Ok(())
}

/// What one look at a job's row did for its heartbeat.
enum Heartbeat {
    Renewed,
    /// Another process holds the slot right now: it is left for the next look.
    SlotBusy,
    /// The row is still this job's, but couldn't be written, for this reason.
    Unwritten(String),
    /// The row is no longer this job's.
    Displaced,
}

/// Renew the row's heartbeat while the row is still this job's.
///
/// # Errors
///
/// Nothing shows that the row is still this job's.
fn refresh_registry_heartbeat(
    entry: &mut RegistryEntry,
    registry: &Path,
    wall_time_s: f64,
) -> Result<Heartbeat, String> {
    let Some(slot) = SlotLock::try_acquire(registry).map_err(|error| one_line(&error))? else {
        return Ok(Heartbeat::SlotBusy);
    };
    phase_barrier("heartbeat-claimed").map_err(|error| one_line(&error))?;
    if !slot.is_held_by(entry) {
        return Ok(Heartbeat::Displaced);
    }
    phase_barrier("heartbeat-checked").map_err(|error| one_line(&error))?;
    entry.heartbeat_epoch = wall_epoch(wall_time_s)?;
    match slot.rewrite_row(entry) {
        Ok(()) => Ok(Heartbeat::Renewed),
        Err(error) if slot.still_claims(entry) => Ok(Heartbeat::Unwritten(one_line(&error))),
        Err(error) => Err(one_line(&error)),
    }
}

/// Why the job must end after this look at its row, if it must. A write that
/// failed is noted when `is_written` says that the last one had not: the job is
/// well and still this daemon's, which alone keeps its budget, and the next look
/// writes again.
fn end_after_heartbeat(
    spec: &JobSpec,
    heartbeat: Result<Heartbeat, String>,
    is_written: &mut bool,
) -> Option<MonitorTerminal> {
    match heartbeat {
        Ok(Heartbeat::Renewed) => *is_written = true,
        Ok(Heartbeat::SlotBusy) => {}
        Ok(Heartbeat::Unwritten(reason)) => {
            if std::mem::take(is_written) {
                append_teardown_diagnostic(spec, HEARTBEAT_FAILED, &reason);
            }
        }
        Ok(Heartbeat::Displaced) => return Some(MonitorTerminal::Displaced),
        Err(reason) => return Some(MonitorTerminal::Failed(HEARTBEAT_FAILED, reason)),
    }
    None
}

enum MonitorTerminal {
    Exited(String),
    Teardown(&'static str),
    /// The job can no longer be watched: what failed, and why.
    Failed(&'static str, String),
    /// The slot's row is no longer this job's: it ends and touches neither the
    /// row nor the results.
    Displaced,
}

struct TeardownRequest<'a> {
    log_dir: &'a Path,
    step: &'a str,
    reason: &'a str,
    caller: &'a str,
}

/// The time a job of this larch has between its TERM and the KILL: its row
/// always records one it has beyond the ordinary.
fn stop_grace(entry: &RegistryEntry) -> Duration {
    entry
        .teardown_grace_ms
        .map_or_else(ordinary_stop_grace, Duration::from_millis)
}

/// End every process group of a job within its one grace, and prove it.
///
/// The heartbeat goes on meanwhile, so the row does not read as stale. A
/// heartbeat that cannot be written stops nothing.
fn end_job(
    host: &SystemProcessIdentityHost,
    child: &mut Child,
    entry: &RegistryEntry,
    registry: &Path,
    request: &TeardownRequest<'_>,
) -> Result<(), String> {
    let kill_log = request
        .log_dir
        .join(format!("{}.kill.log.jsonl", request.step));
    let grace = stop_grace(entry);
    // A stop stores its evidence in the registry before it signals. With the
    // registry gone it would signal nothing, and no recovery would ever find
    // the job.
    let _ = registry_root();
    let mut row = entry.clone();
    let remake = || {
        let _ = registry_root();
    };
    let mut job = job_groups(entry, registry);
    job.remake_place_with(&remake);
    // Lets a test take the registry away after the look above.
    let _ = phase_barrier("before-stop");
    let mut end = || {
        job.stop(
            host,
            &JobStopRequest {
                log_path: Some(&kill_log),
                caller: request.caller,
                reason: request.reason,
                grace,
                until: None,
            },
            &mut || {
                let _ = refresh_registry_heartbeat(&mut row, registry, host.wall_time_secs());
                // Lets a test end this daemon between its TERM and its KILL.
                let _ = phase_barrier("after-term");
            },
        )?;
        reap_child(child, CHILD_REAP_TIMEOUT);
        let confirmation = job.confirm_absent(host, None);
        if confirmation.terminated {
            Ok(())
        } else {
            Err(confirmation.reason)
        }
    };
    let mut is_noted = false;
    loop {
        match end() {
            // The registry went since the look above, or takes no write. Without
            // this daemon nobody would end the job, so it tries until it can
            // store what it needs. The same groups go on with what they learned
            // and whom they asked.
            Err(reason) if reason == EVIDENCE_NOT_STORED => {
                if !std::mem::replace(&mut is_noted, true) {
                    append_teardown_diagnostic_at(
                        request.log_dir,
                        request.step,
                        request.reason,
                        &reason,
                    );
                }
                thread::sleep(STOP_LOOK);
                let _ = registry_root();
            }
            ended => return ended,
        }
    }
}

fn reap_child(child: &mut Child, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) => thread::sleep(WORKER_END_POLL),
        }
    }
}

fn capture_identity(
    host: &SystemProcessIdentityHost,
    pid: i32,
    expected: &str,
) -> Option<RecordedProcessIdentity> {
    let deadline = Instant::now() + IDENTITY_CAPTURE_TIMEOUT;
    loop {
        if let Some(identity) = read_process_identity(host, pid, expected) {
            return Some(identity);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(IDENTITY_CAPTURE_SLEEP);
    }
}

fn write_result(spec: &JobSpec, rc: &str, elapsed_s: i64) -> Result<(), String> {
    let merged = spec
        .merge_result_env
        .as_deref()
        .map(|path| read_merge_text(path, &spec.tmpdir))
        .transpose()?
        .map_or_else(Vec::new, |text| merge_rows(&text));
    let rows = result_rows(&spec.step, rc, elapsed_s, &merged).map_err(|error| one_line(&error))?;
    let transaction = prepare_completion_transaction(
        &spec.tmpdir,
        &spec.step,
        &spec.sentinel_paths,
        &render_rows(&rows),
    )
    .map_err(|error| one_line(&error))?;
    finish_completion_transaction(&transaction).map_err(|error| one_line(&error))
}

fn read_merge_text(path: &Path, tmpdir: &Path) -> Result<String, String> {
    read_merge_result_env(path, tmpdir).map_err(|error| one_line(&error))
}

fn append_orphan_diagnostic(spec: &JobSpec, validation: &ValidationResult, failure_count: u32) {
    let stderr_log = spec.log_dir.join(format!("{}.stderr.log", spec.step));
    let text = orphan_diagnostic(spec.owner.recorded.as_ref(), validation, failure_count);
    if let Ok(mut handle) = open_verified_log(&stderr_log, &spec.log_dir) {
        let _ = handle.write_all(text.as_bytes());
    }
}

fn append_teardown_diagnostic(spec: &JobSpec, context: &str, reason: &str) {
    append_teardown_diagnostic_at(&spec.log_dir, &spec.step, context, reason);
}

// ---------------------------------------------------------------------------
// Foreground wait
// ---------------------------------------------------------------------------

fn wait_once(
    host: &dyn ProcessIdentityHost,
    parsed: &WaitArguments,
    registry_root: Option<&Path>,
) -> Result<String, String> {
    let step = validate_slug(&parsed.step, "step").map_err(|error| one_line(&error))?;
    let run_id = match parsed.run_id.as_str() {
        "" => None,
        raw => Some(validate_run_id(raw).map_err(|error| one_line(&error))?),
    };
    let tmpdir = PathBuf::from(&parsed.tmpdir);
    let result_path = result_env_path(&tmpdir, &step).map_err(|error| one_line(&error))?;
    // Every limit and pause is on the host's clock, which a test moves.
    let chunk = Duration::from_secs(u64::try_from(parsed.max_wait_s.max(0)).unwrap_or_default());
    let deadline = host.monotonic_now().saturating_add(chunk);
    let hard_deadline =
        deadline.saturating_add(Duration::from_secs(BGJOB_WAIT_HARD_DEADLINE_GRACE_S));
    let result = || read_completed_result(&tmpdir, &result_path, &step);
    let told = Cell::new(false);
    let pause = || {
        pause_for_result(host, deadline, parsed.poll_interval_s, &told, &result);
    };
    // The first look at the daemon has the hard deadline, so that a wait of no
    // seconds still sees one that is dead. Each later one ends with the wait.
    let mut probes_until = hard_deadline;
    // The job this wait is for, once it saw its row.
    let mut joined: Option<Box<RegistryEntry>> = None;
    loop {
        host.bound_probes(Some(probes_until));
        probes_until = deadline;
        if host.monotonic_now() >= hard_deadline {
            return Err("hard-deadline".to_owned());
        }
        // Refresh before every poll so an ephemeral start-time owner cannot
        // orphan a job the orchestrator is still waiting on (#8639).
        refresh_wait_lease(&tmpdir, &step).map_err(|error| one_line(&error))?;
        let completed = result();
        let (registry, row) = read_for_at(&tmpdir, &step, run_id.as_deref(), registry_root)
            .map_err(|error| one_line(&error))?;
        let entry = match row {
            RegistryRow::Present(entry) => entry,
            RegistryRow::Missing => {
                // `None` means the daemon published its registry row while the
                // startup marker was being watched, so re-read it next iteration.
                // The sleep keeps that re-read a poll rather than a hot spin.
                let expired = || host.monotonic_now() >= deadline;
                if let Some(output) = missing_registry(
                    &tmpdir,
                    &result_path,
                    &registry,
                    parsed,
                    &step,
                    (&expired, &pause),
                ) {
                    return Ok(output);
                }
                pause();
                continue;
            }
            // A row that can't be read may be of a job that still runs, so
            // neither a result nor a dead daemon ends the wait.
            RegistryRow::Unreadable => {
                if host.monotonic_now() >= deadline {
                    return Ok(retryable_recovery_rows(
                        parsed.max_wait_s,
                        "registry-row-unreadable",
                        &DeadDaemonEvidence::default(),
                    ));
                }
                pause();
                continue;
            }
        };
        // The step's job was stopped and started again between two polls. What
        // the new one comes to says nothing about the job waited for.
        if !is_same_job(joined.get_or_insert_with(|| entry.clone()), &entry) {
            return Ok(dead_rows(&[("BGJOB_DIAG", "job-replaced")]));
        }
        // A daemon ends its job before it publishes the result, but one of an
        // older larch did not see every group of its job. While a row is left
        // without a live daemon, only its recovery proves the end.
        let is_epic = !matches!(entry_stop_grace(&entry), Ok(None));
        // A daemon that could not be checked is waited for like a live one.
        let daemon = daemon_liveness(host, &entry);
        if let (Some(rows), true) = (&completed, daemon.live) {
            return Ok(done_rows(rows));
        }
        if daemon.gone {
            // A stop may be cut short: a later wait goes on with it. An
            // ordinary job's grace fits in the time past the wait.
            let until = Some(if is_epic { deadline } else { hard_deadline });
            match recover_abandoned_entry(
                host,
                &registry,
                &entry,
                RecoveryRequest {
                    caller: RECOVERY_CALLER,
                    context: "daemon-dead-wait",
                    until,
                },
            ) {
                BgjobRecoveryOutcome::Recovered => return Ok(recovered_rows(host, &entry)),
                BgjobRecoveryOutcome::Failed(reason) => {
                    let evidence = dead_daemon_evidence(host, &entry);
                    return Ok(retryable_recovery_rows(
                        parsed.max_wait_s,
                        &recovery_diag(&reason),
                        &evidence,
                    ));
                }
                BgjobRecoveryOutcome::Gone => {
                    // Another cleaner may have finished or a normal result
                    // may have appeared. Re-enter through the result read
                    // rather than publishing a terminal state. The row left
                    // since the last look, so a result counts anew.
                    told.set(false);
                    pause();
                    continue;
                }
                // Recovery remains unresolved, which only the deadline ends.
                BgjobRecoveryOutcome::Busy | BgjobRecoveryOutcome::Unverified(_) => {}
            }
        }
        if host.monotonic_now() >= deadline {
            return Ok(wait_rows(parsed.max_wait_s));
        }
        pause();
    }
}

fn missing_registry(
    tmpdir: &Path,
    result_path: &Path,
    registry: &Path,
    parsed: &WaitArguments,
    step: &str,
    (expired, pause): (&dyn Fn() -> bool, &dyn Fn()),
) -> Option<String> {
    // The caller saw that there is no row, so a result shows the job's end.
    if let Some(rows) = read_completed_result(tmpdir, result_path, step) {
        return Some(done_rows(&rows));
    }
    while startup_marker_live(tmpdir, step) {
        if expired() {
            return Some(wait_rows(parsed.max_wait_s));
        }
        pause();
    }
    // The daemon drops its startup marker only after a durable successor
    // exists, so re-read both before reporting an unrecoverable daemon. A row
    // that is there, also one that can't be read, is the caller's to judge.
    if read_row(registry) != RegistryRow::Missing {
        return None;
    }
    if let Some(rows) = read_completed_result(tmpdir, result_path, step) {
        return Some(done_rows(&rows));
    }
    Some(dead_rows(&[
        ("BGJOB_DIAG", "missing-registry"),
        ("REGISTRY", &registry.display().to_string()),
    ]))
}

fn startup_marker_live(tmpdir: &Path, step: &str) -> bool {
    let Ok(path) = startup_env_path(tmpdir, step) else {
        return false;
    };
    let Some(rows) = read_result(&path) else {
        return false;
    };
    startup_in_progress(&rows, step, epoch_now())
}

/// Sleep until the next look, or until the completed result is there. That ends one
/// pause alone, which `told` keeps: a wait that goes on needs something else to
/// change.
fn pause_for_result<T>(
    host: &dyn ProcessIdentityHost,
    deadline: Duration,
    poll_interval_s: f64,
    told: &Cell<bool>,
    result: &dyn Fn() -> Option<T>,
) {
    let now = host.monotonic_now();
    let until = now + poll_sleep(poll_interval_s, deadline.saturating_sub(now));
    loop {
        let left = until.saturating_sub(host.monotonic_now());
        if left.is_zero() {
            return;
        }
        if told.get() {
            return host.sleep(left);
        }
        if result().is_some() {
            return told.set(true);
        }
        host.sleep(left.min(RESULT_POLL));
    }
}

fn poll_sleep(poll_interval_s: f64, left: Duration) -> Duration {
    Duration::from_secs_f64(poll_interval_s.min(left.as_secs_f64()).max(MIN_POLL_SLEEP))
}

fn dead_daemon_evidence(
    host: &dyn ProcessIdentityHost,
    entry: &RegistryEntry,
) -> DeadDaemonEvidence {
    let (daemon_exit, daemon_signal) = daemon_termination_evidence(host, entry);
    DeadDaemonEvidence {
        daemon_exit,
        daemon_signal,
        stdout_tail: child_log_tail(entry, &entry.stdout_log, "stdout log is unsafe"),
        stderr_tail: child_log_tail(entry, &entry.stderr_log, "stderr log is unsafe"),
    }
}

fn daemon_termination_evidence(
    host: &dyn ProcessIdentityHost,
    entry: &RegistryEntry,
) -> (String, String) {
    let Ok(path) = daemon_status_path(&entry.tmpdir, &entry.step) else {
        return (String::new(), String::new());
    };
    let deadline = host
        .monotonic_now()
        .saturating_add(DAEMON_STATUS_READ_GRACE);
    loop {
        let status = read_confined_result_env(&path, &entry.tmpdir)
            .ok()
            .flatten()
            .and_then(|text| parse_daemon_status(&text));
        match status {
            Some(DaemonStatus::Terminated(termination)) if termination.pid == entry.daemon.pid => {
                return (
                    termination
                        .exit
                        .map_or_else(String::new, |value| value.to_string()),
                    termination
                        .signal
                        .map_or_else(String::new, |value| value.to_string()),
                );
            }
            Some(DaemonStatus::Pending { pid })
                if pid == entry.daemon.pid && host.monotonic_now() < deadline =>
            {
                host.sleep(DAEMON_STATUS_READ_POLL);
            }
            _ => return (String::new(), String::new()),
        }
    }
}

fn child_log_tail(entry: &RegistryEntry, path: &Path, message: &str) -> String {
    let byte_limit = u64::try_from(BGJOB_LOG_TAIL_BYTES.saturating_add(1)).unwrap_or(u64::MAX);
    read_confined_regular_tail(path, &entry.log_dir, byte_limit, message).map_or_default(
        |(bytes, earlier_omitted)| {
            log_tail_bytes(
                &bytes,
                earlier_omitted || bytes.len() > BGJOB_LOG_TAIL_BYTES,
            )
        },
    )
}

/// What a wait reports of a job whose daemon died, once its end is proven.
fn recovered_rows(host: &dyn ProcessIdentityHost, entry: &RegistryEntry) -> String {
    let evidence = dead_daemon_evidence(host, entry);
    dead_rows(&[
        ("BGJOB_DIAG", "daemon-dead-recovered"),
        (BGJOB_STDERR_TAIL_KEY, evidence.stderr_tail.as_str()),
        (BGJOB_DAEMON_EXIT_KEY, evidence.daemon_exit.as_str()),
        (BGJOB_DAEMON_SIGNAL_KEY, evidence.daemon_signal.as_str()),
        (BGJOB_STDOUT_TAIL_KEY, evidence.stdout_tail.as_str()),
    ])
}

fn done_rows(rows: &[(String, String)]) -> String {
    let mut out = vec![(BGJOB_STATUS_KEY.to_owned(), BGJOB_STATUS_DONE.to_owned())];
    out.extend(rows.iter().cloned());
    render_rows(&out)
}

fn dead_rows(rows: &[(&str, &str)]) -> String {
    let mut out = vec![(BGJOB_STATUS_KEY.to_owned(), BGJOB_STATUS_DEAD.to_owned())];
    out.extend(
        rows.iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
    );
    render_rows(&out)
}

fn wait_rows(max_wait_s: i64) -> String {
    render_rows(&[
        (BGJOB_STATUS_KEY.to_owned(), BGJOB_STATUS_WAIT.to_owned()),
        ("ELAPSED_S".to_owned(), max_wait_s.to_string()),
    ])
}

/// Report a recovery that still owns a durable row without falsely making it
/// terminal. Callers repeat their ordinary wait; a later recovery claimant can
/// either prove the process group absent or publish the normal result.
fn retryable_recovery_rows(max_wait_s: i64, reason: &str, evidence: &DeadDaemonEvidence) -> String {
    render_rows(&[
        (BGJOB_STATUS_KEY.to_owned(), BGJOB_STATUS_WAIT.to_owned()),
        ("ELAPSED_S".to_owned(), max_wait_s.to_string()),
        ("BGJOB_RECOVERY".to_owned(), "retryable".to_owned()),
        ("BGJOB_DIAG".to_owned(), reason.to_owned()),
        (
            BGJOB_STDERR_TAIL_KEY.to_owned(),
            evidence.stderr_tail.clone(),
        ),
        (
            BGJOB_DAEMON_EXIT_KEY.to_owned(),
            evidence.daemon_exit.clone(),
        ),
        (
            BGJOB_DAEMON_SIGNAL_KEY.to_owned(),
            evidence.daemon_signal.clone(),
        ),
        (
            BGJOB_STDOUT_TAIL_KEY.to_owned(),
            evidence.stdout_tail.clone(),
        ),
    ])
}

fn recovery_diag(reason: &str) -> String {
    larch_core::redact_outbound(&one_line(reason))
}

/// What stopping one registered job came to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JobStop {
    /// Every process group of it is gone: it ended on the TERM, or on the KILL.
    Stopped,
    /// A process group of it outlived the KILL, or could not be checked: that
    /// group's number, the worker's PID for the worker's own, for the operator.
    Unanswered(i32),
    /// Its grace can't be told, for this reason, so nothing was signaled.
    NotAsked(String),
    /// What may be a job of the directory too: the path of a registration, or of
    /// the registry, that can't be read, and why. Nothing was signaled for it.
    Unread(String),
}

/// The name under which a stop tells of [`JobStop::Unread`], since the step of
/// such a job can't be told.
pub const UNREAD_JOB: &str = "unread";

/// The registered jobs whose tmpdir is `tmpdir` and which are not proven gone,
/// and what the same look at the registry could not resolve.
fn left_under(tmpdir: &Path, registry_root: &Path) -> RegisteredJobs {
    let target = canonical(tmpdir);
    let host = process_host();
    let mut found = jobs_in(tmpdir, registry_root);
    found.jobs.retain(|(path, entry)| {
        canonical(&entry.tmpdir) == target
            && (!child_liveness(&*host, entry).gone || job_groups(entry, path).may_survive(&*host))
    });
    found
}

/// Whether this process runs in the job of `entry`.
pub fn is_own_job(entry: &RegistryEntry) -> bool {
    env::var_os(ENV_JOB).is_some_and(|job| Path::new(&job) == entry.tmpdir.join(&entry.step))
}

/// Each job left under `tmpdir`, by its bgjob step and pid, and why there may
/// be more, when the registry can't be read whole; signals nothing.
/// The probes run on a thread of their own, since a caller may be on a
/// runtime and they make another.
///
/// # Panics
/// When a probe does.
#[must_use]
pub fn jobs_left_under(
    tmpdir: &Path,
    registry_root: &Path,
) -> (Vec<(String, i32)>, Option<String>) {
    let (entries, unread) = entries_left_under(tmpdir, registry_root);
    let jobs = entries
        .into_iter()
        .map(|entry| (entry.step, entry.child.pid))
        .collect();
    (jobs, unread)
}

/// [`jobs_left_under`], each job as its whole registry entry.
///
/// # Panics
/// When a probe does.
#[must_use]
pub fn entries_left_under(
    tmpdir: &Path,
    registry_root: &Path,
) -> (Vec<RegistryEntry>, Option<String>) {
    let probes = handed_on(|| left_under(tmpdir, registry_root));
    let found = joined(
        thread::scope(|scope| scope.spawn(probes).join()),
        "a job probe",
    )
    .expect("the job probes");
    let unread = found.unread();
    let entries = found.jobs.into_iter().map(|(_, entry)| entry).collect();
    (entries, unread)
}

/// Stop every registered job whose tmpdir is `tmpdir` and which is not proven
/// gone, by its registry entry alone, never by a name or a pattern: TERM to
/// the job's process group, then to a group it leaves behind, KILL to what is
/// left of them all `grace` after the first TERM, or with `None` the grace each
/// job has. A job whose grace can't be told is not signaled. The job this
/// process runs in is left alone.
/// The entries are read under `registry_root`.
///
/// The jobs are stopped side by side, so the whole stop waits at most
/// `grace` plus the group-absence check, however many jobs there are. Where a
/// process probe fails, as under heavy load, a job's stop and its check are
/// made up to [`PROBE_ATTEMPTS`] times, all within the one grace. A
/// job that ended before is left as it ended and named nowhere. Each other
/// job is named by its bgjob step, in registry order. After them comes what the
/// same look could not resolve, as [`JobStop::Unread`]: a caller must take it for
/// a job that may still run.
#[must_use]
pub fn stop_jobs_under(
    tmpdir: &Path,
    registry_root: &Path,
    grace: Option<Duration>,
    caller: &str,
    reason: &str,
) -> Vec<(String, JobStop)> {
    stop_jobs_under_but(tmpdir, registry_root, grace, (caller, reason), &|_| false)
}

/// [`stop_jobs_under`], but for the jobs that `spares` names.
#[must_use]
pub fn stop_jobs_under_but(
    tmpdir: &Path,
    registry_root: &Path,
    grace: Option<Duration>,
    (caller, reason): (&str, &str),
    spares: &dyn Fn(&RegistryEntry) -> bool,
) -> Vec<(String, JobStop)> {
    let found = left_under(tmpdir, registry_root);
    let mut running = found.jobs;
    running.retain(|(_, entry)| !is_own_job(entry) && !spares(entry));
    let mut stopped: Vec<_> = thread::scope(|scope| {
        let stops: Vec<_> = running
            .iter()
            .map(|(path, entry)| {
                scope.spawn(handed_on(move || {
                    let grace = match grace.map_or_else(|| entry_stop_grace(entry), |g| Ok(Some(g)))
                    {
                        Ok(grace) => grace.unwrap_or_else(ordinary_stop_grace),
                        Err(why) => return JobStop::NotAsked(why),
                    };
                    stop_entry(path, entry, grace, caller, reason)
                }))
            })
            .collect();
        running
            .iter()
            .zip(stops)
            .map(|((_, entry), stop)| {
                let outcome = joined(stop.join(), "a job's stop")
                    .unwrap_or(JobStop::Unanswered(entry.child.pid));
                (entry.step.clone(), outcome)
            })
            .collect()
    });
    stopped.extend(found.unresolved.into_iter().map(|(path, why)| {
        let why = one_line(&format!("{}: {why}", path.display()));
        (UNREAD_JOB.to_owned(), JobStop::Unread(why))
    }));
    stopped
}

/// Stop one registered job by its entry's child identity, logging each
/// signal in the job's kill log. Under heavy load a process probe can fail,
/// which proves neither the stop nor its failure, so the stop goes on from
/// where it was, a few times at most. It asks no group twice, and gives the
/// job no new grace.
fn stop_entry(
    registry: &Path,
    entry: &RegistryEntry,
    grace: Duration,
    caller: &str,
    reason: &str,
) -> JobStop {
    stop_entry_with(&*process_host(), registry, entry, grace, caller, reason)
}

fn stop_entry_with(
    host: &dyn ProcessIdentityHost,
    registry: &Path,
    entry: &RegistryEntry,
    grace: Duration,
    caller: &str,
    reason: &str,
) -> JobStop {
    let kill_log = entry.log_dir.join(format!("{}.kill.log.jsonl", entry.step));
    let mut survivor = entry.child.pid;
    for _ in 0..PROBE_ATTEMPTS {
        let mut job = job_groups(entry, registry);
        // A worker that could not be signaled is not absent below either.
        let _ = job.stop(
            host,
            &JobStopRequest {
                log_path: Some(&kill_log),
                caller,
                reason,
                grace,
                until: None,
            },
            &mut || {},
        );
        let absent = job.confirm_absent(host, None);
        if absent.terminated {
            return JobStop::Stopped;
        }
        survivor = job.survivor().unwrap_or(entry.child.pid);
    }
    JobStop::Unanswered(survivor)
}

#[cfg(test)]
mod tests {
    use super::{
        CAFFEINATE_PATH, JobStop, MIN_POLL_SLEEP, RESULT_POLL, STOP_LOOK, StartArguments,
        WORKER_END_POLL, WaitArguments, build_spec, daemon_arguments, dead_rows, done_rows,
        finish_start, inherited_owner, jobs_left_under, kill_and_reap, one_line, open_verified_log,
        owner_from_rows, owner_rows, parse_start, parse_wait, parse_write_merge_result_env,
        pause_for_end, pause_for_result, poll_sleep, read_completed_result, read_merge_text,
        read_result, reap_entries, remove_result_residue, stop_entry_with,
        validate_worker_program_with_path, wait_once, wait_output_at, wait_rows, wall_epoch,
        worker_command_for, write_result,
    };
    use crate::implement_epic_commands::bindings::set_test_processes;
    use larch_core::{
        BGJOB_ELAPSED_KEY, BGJOB_RC_KEY, BGJOB_WAIT_DEFAULT_CHUNK_S, BGJOB_WAIT_MAX_CHUNK_S,
        BgjobError, JobSpec, OwnerIdentity, ProcessBirthIdentity, ProcessIdentityHost as _,
        RecordedProcessIdentity, ordered_rows, read_entry, render_rows, scan_registry,
        validate_merge_result_env, write_entry_at,
    };
    use larch_test_support::{
        FAKE_CHILD_PID, FAKE_DAEMON_PID,
        FakeProcess::{self, Live, Recycled, RecycledOnce, Unanswered},
        FakeProcessHost, FakeProcesses, fake_registry_entry,
    };
    use nix::{sys::signal::killpg, unistd::Pid};
    use std::{
        cell::Cell,
        env,
        ffi::{OsStr, OsString},
        fs,
        os::unix::{fs::PermissionsExt as _, net::UnixStream, process::CommandExt as _},
        path::{Path, PathBuf},
        process::{Child, Command},
        sync::Arc,
        time::{Duration, Instant},
    };

    fn owner() -> RecordedProcessIdentity {
        RecordedProcessIdentity {
            pid: 4321,
            pgid: 4321,
            start_time: "Fri Jul 3 17:01:02 2026".to_owned(),
            birth_identity: Some(ProcessBirthIdentity::Darwin {
                seconds: 1,
                microseconds: 4321,
            }),
            command_signature: "claude --resume".to_owned(),
            expected_signature: String::new(),
        }
    }

    fn spec(tmpdir: &Path) -> JobSpec {
        JobSpec {
            step: "demo-step".to_owned(),
            tmpdir: tmpdir.to_path_buf(),
            log_dir: tmpdir.join("bgjob"),
            budget_s: 10,
            command: vec!["/bin/echo".to_owned(), "hello".to_owned()],
            run_id: "run-1".to_owned(),
            clone_path: tmpdir.to_path_buf(),
            owner: OwnerIdentity {
                recorded: Some(owner()),
            },
            sentinel_paths: Vec::new(),
            merge_result_env: None,
            terminal_stdout_key: None,
            initial_merge_rows: Vec::new(),
        }
    }

    fn arguments(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    /// A registry holding one job with a live child, its daemon in `daemon`'s
    /// state (`None` for no process).
    fn job_with_daemon(
        root: &Path,
        daemon: Option<FakeProcess>,
    ) -> (FakeProcessHost, PathBuf, PathBuf) {
        let registry = root.join("registry");
        let entry = fake_registry_entry(root, "run-1", "demo-step");
        let row = write_entry_at(&entry, Some(&registry)).expect("registry row");
        let mut processes = vec![(FAKE_CHILD_PID, Live)];
        processes.extend(daemon.map(|state| (FAKE_DAEMON_PID, state)));
        (FakeProcessHost::new(&processes), registry, row)
    }

    #[test]
    fn wait_recovers_only_a_daemon_proven_gone() {
        let wait = |daemon| {
            let root = tempfile::tempdir().expect("job root");
            let (host, registry, row) = job_with_daemon(root.path(), daemon);
            let parsed = WaitArguments {
                step: "demo-step".to_owned(),
                tmpdir: root.path().display().to_string(),
                run_id: "run-1".to_owned(),
                max_wait_s: 0,
                ..WaitArguments::default()
            };
            let output = wait_once(&host, &parsed, Some(&registry)).expect("wait");
            (output, row.exists(), host.signals().len())
        };
        for daemon in [Unanswered, RecycledOnce] {
            assert_eq!(wait(Some(daemon)), (wait_rows(0), true, 0), "{daemon:?}");
        }
        for daemon in [None, Some(Recycled)] {
            let (output, kept, signals) = wait(daemon);
            assert!(
                output.starts_with("BGJOB_STATUS=DEAD\nBGJOB_DIAG=daemon-dead-recovered\n"),
                "{daemon:?}: {output}"
            );
            assert_eq!((kept, signals), (false, 1), "{daemon:?}");
        }
    }

    #[test]
    fn wait_refuses_its_arguments_before_it_makes_a_host() {
        let host = || panic!("a host was made");
        let too_long = (BGJOB_WAIT_MAX_CHUNK_S + 1).to_string();
        for (words, why) in [
            (vec!["--step"], "BGJOB_ERROR="),
            (
                vec!["--step", "s", "--max-wait-s", &too_long],
                "BGJOB_ERROR=invalid-max-wait",
            ),
        ] {
            let (output, code) = wait_output_at(&host, &arguments(&words), None);
            assert!(output.starts_with(why), "{output}");
            assert_eq!(code, 2);
        }
    }

    /// A wait polls a live job to its limit, by the host's clock, and not past
    /// it.
    #[test]
    fn wait_on_a_live_job_ends_at_its_limit() {
        let root = tempfile::tempdir().expect("job root");
        let (host, registry, row) = job_with_daemon(root.path(), Some(Live));
        let limit = 10;
        let parsed = WaitArguments {
            step: "demo-step".to_owned(),
            tmpdir: root.path().display().to_string(),
            run_id: "run-1".to_owned(),
            max_wait_s: limit,
            ..WaitArguments::default()
        };
        let output = wait_once(&host, &parsed, Some(&registry)).expect("wait");
        assert_eq!(output, wait_rows(limit));
        assert_eq!(host.monotonic_now(), Duration::from_secs(10));
        assert!(row.exists() && host.signals().is_empty());
    }

    /// A result ends one pause, also one that came between the wait's look and
    /// its pause (#10263). Reading it costs time, which is no reason to go past
    /// the limit.
    #[test]
    fn a_completed_result_ends_one_pause() {
        let limit = Duration::from_secs(600);
        let read = Duration::from_millis(3);
        for (complete_from, heard) in [
            (Duration::ZERO, read),
            (Duration::from_millis(60), (RESULT_POLL + read) * 2 + read),
            (Duration::MAX, limit),
        ] {
            let host = FakeProcessHost::new(&[]);
            let told = Cell::new(false);
            let result = || {
                host.sleep(read);
                (host.monotonic_now() >= complete_from).then_some(())
            };
            pause_for_result(&host, Duration::MAX, 600.0, &told, &result);
            let took = host.monotonic_now();
            assert!(
                took >= heard && took <= heard + read,
                "{complete_from:?} {took:?}"
            );
            pause_for_result(&host, Duration::MAX, 600.0, &told, &result);
            let next = host.monotonic_now().saturating_sub(took);
            assert!(
                next >= limit && next <= limit + read,
                "{complete_from:?} {next:?}"
            );
        }
    }

    /// The daemon's pause ends with its worker, which is then about to be
    /// reaped (#10263), and at a request to stop the job.
    #[test]
    fn the_daemons_pause_ends_with_the_worker() {
        let host = FakeProcessHost::new(&[]);
        let (mut gate, worker) = UnixStream::pair().expect("gate");
        let (began, limit) = (Instant::now(), Duration::from_millis(5));
        pause_for_end(&host, &mut gate, limit, &|| false);
        assert!(began.elapsed() >= limit, "the worker lives");
        // A request to stop the job ends it too, long before the limit (#10323).
        let (began, looks) = (Instant::now(), Cell::new(0));
        pause_for_end(&host, &mut gate, Duration::from_secs(600), &|| {
            looks.set(looks.get() + 1);
            looks.get() == 2
        });
        assert_eq!(looks.get(), 2);
        assert!(
            STOP_LOOK <= Duration::from_millis(250),
            "a stop is heard soon"
        );
        assert!(
            began.elapsed() >= STOP_LOOK * 2,
            "it pauses between two looks"
        );
        assert!(began.elapsed() < Duration::from_secs(300), "asked to stop");
        assert_eq!(host.monotonic_now(), Duration::ZERO);
        drop(worker);
        for looks in 1..=2 {
            pause_for_end(&host, &mut gate, Duration::from_secs(600), &|| false);
            assert_eq!(host.monotonic_now(), WORKER_END_POLL * looks);
        }
    }

    /// #10074: probes that pass their time limit under heavy load neither keep
    /// a job from its stop nor have a stopped one named as unanswered.
    #[test]
    fn a_stop_goes_on_past_failed_probes() {
        for failing in [1, 2, 6] {
            let root = tempfile::tempdir().expect("job root");
            let (host, _, row) = job_with_daemon(root.path(), None);
            let entry = read_entry(&row).expect("row");
            host.fail_probes(failing);
            let grace = Duration::from_secs(2);
            let stopped = stop_entry_with(&host, &row, &entry, grace, "test", "test");
            assert!(
                matches!(stopped, JobStop::Stopped),
                "{failing} {:?}",
                host.signals()
            );
            assert_eq!(host.signals().len(), 1, "{failing}");
        }
        // One whose probes all fail is never said to have stopped.
        let root = tempfile::tempdir().expect("job root");
        let (host, _, row) = job_with_daemon(root.path(), None);
        let entry = read_entry(&row).expect("row");
        host.fail_probes(u32::MAX);
        let stopped = stop_entry_with(&host, &row, &entry, Duration::from_secs(2), "test", "test");
        assert!(matches!(stopped, JobStop::Unanswered(FAKE_CHILD_PID)));
        assert_eq!(host.signals(), []);
    }

    #[test]
    fn wait_ends_on_no_row_it_cannot_read() {
        for published in [false, true] {
            let root = tempfile::tempdir().expect("job root");
            let (host, registry, row) = job_with_daemon(root.path(), None);
            if published {
                let result = read_entry(&row).expect("row").result_env;
                fs::create_dir_all(result.parent().expect("bgjob dir")).expect("bgjob dir");
                fs::write(&result, "BGJOB_RC=0\nBGJOB_ELAPSED_S=1\nSTEP=demo-step\n")
                    .expect("result");
            }
            fs::write(&row, "torn").expect("a torn row");
            let parsed = WaitArguments {
                step: "demo-step".to_owned(),
                tmpdir: root.path().display().to_string(),
                run_id: "run-1".to_owned(),
                max_wait_s: 0,
                ..WaitArguments::default()
            };
            let output = wait_once(&host, &parsed, Some(&registry)).expect("wait");
            assert!(
                output.starts_with("BGJOB_STATUS=WAIT\n")
                    && output.contains("BGJOB_RECOVERY=retryable\n")
                    && output.contains("BGJOB_DIAG=registry-row-unreadable\n"),
                "{output}"
            );
            assert_eq!(host.signals().len(), 0);
            // Only a row that is proven absent leaves the end to the result.
            fs::remove_file(&row).expect("no row");
            let output = wait_once(&host, &parsed, Some(&registry)).expect("wait");
            let end = if published { "DONE" } else { "DEAD" };
            assert!(
                output.starts_with(&format!("BGJOB_STATUS={end}\n")),
                "{output}"
            );
        }
    }

    fn file_name(row: &Path) -> &str {
        row.file_name().and_then(OsStr::to_str).expect("row name")
    }

    /// Reap `registry`: the rows removed, and the reasons of those kept.
    fn reap_all(
        host: &FakeProcessHost,
        registry: &Path,
        limit: Option<Duration>,
    ) -> (u64, Vec<String>) {
        let (count, kept) = reap_entries(host, scan_registry(registry), limit);
        (count, kept.into_iter().map(|kept| kept.reason).collect())
    }

    /// The row of a job whose session directory went is removed with no signal,
    /// and only when neither its daemon nor its worker may be there.
    #[test]
    fn a_row_without_its_session_stays_while_its_job_is_not_proven_gone() {
        for (processes, reaped) in [
            (&[][..], 1),
            (
                &[(FAKE_DAEMON_PID, Recycled), (FAKE_CHILD_PID, Recycled)],
                1,
            ),
            (&[(FAKE_CHILD_PID, Live)], 0),
            (&[(FAKE_CHILD_PID, Unanswered)], 0),
            (&[(FAKE_DAEMON_PID, Live)], 0),
            (&[(FAKE_DAEMON_PID, Unanswered)], 0),
        ] {
            let root = tempfile::tempdir().expect("root");
            let (registry, session) = (root.path().join("registry"), root.path().join("session"));
            fs::create_dir(&session).expect("session");
            let entry = fake_registry_entry(&session, "run-1", "stranded");
            let row = write_entry_at(&entry, Some(&registry)).expect("row");
            fs::remove_dir_all(&session).expect("no session");
            let host = FakeProcessHost::new(processes);
            let (count, kept) = reap_entries(&host, scan_registry(&registry), None);
            assert_eq!(
                (count, kept.len()),
                (reaped, usize::from(reaped == 0)),
                "{processes:?}"
            );
            assert_eq!(row.exists(), reaped == 0, "{processes:?}");
            assert!(host.signals().is_empty(), "{processes:?}");
            for kept in kept {
                let told = kept.told.expect("what the operator is told");
                assert!(told.contains(file_name(&row)), "{told}");
                assert!(told.contains("session directory is gone"), "{told}");
                assert!(told.contains("bgjob reap"), "{told}");
            }
        }
    }

    /// A row that reap may remove and can't is kept, and told of.
    #[cfg(unix)]
    #[test]
    fn reap_counts_no_row_that_it_could_not_remove() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = tempfile::tempdir().expect("root");
        let (registry, session) = (root.path().join("registry"), root.path().join("session"));
        fs::create_dir(&session).expect("session");
        let entry = fake_registry_entry(&session, "run-1", "stranded");
        let row = write_entry_at(&entry, Some(&registry)).expect("row");
        drop(super::SlotLock::try_acquire(&row).expect("the slot's lock file"));
        fs::remove_dir_all(&session).expect("no session");
        let mode = |mode| fs::set_permissions(&registry, fs::Permissions::from_mode(mode));
        mode(0o500).expect("a registry that lets nothing go");
        let (count, kept) =
            reap_entries(&FakeProcessHost::new(&[]), scan_registry(&registry), None);
        mode(0o700).expect("mode");
        assert!(row.exists());
        assert_eq!((count, kept.len()), (0, 1));
        let told = kept[0].told.as_deref().expect("what the operator is told");
        assert!(told.contains(file_name(&row)), "{told}");
        assert!(told.contains("bgjob reap"), "{told}");
    }

    #[cfg(unix)]
    #[test]
    fn reap_tells_of_a_registry_that_it_could_not_list() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = tempfile::tempdir().expect("root");
        let (host, registry, _) = job_with_daemon(root.path(), None);
        let mode = |mode| fs::set_permissions(&registry, fs::Permissions::from_mode(mode));
        mode(0o300).expect("no listing");
        let reaped = reap_all(&host, &registry, None);
        mode(0o700).expect("mode");
        assert_eq!(reaped, (0, vec!["registry-unlisted".to_owned()]));
    }

    /// Any other row that can't be read says nothing certain of its processes.
    #[test]
    fn reap_keeps_and_names_a_row_it_cannot_read() {
        let root = tempfile::tempdir().expect("root");
        let (host, registry, row) = job_with_daemon(root.path(), None);
        let text = fs::read_to_string(&row).expect("row");
        let newer = text.replace("RECOVERY_INPUTS_VERSION=1\n", "RECOVERY_INPUTS_VERSION=2\n");
        assert_ne!(text, newer);
        fs::write(&row, newer).expect("a later larch's row");
        let (count, kept) = reap_entries(&host, scan_registry(&registry), None);
        assert_eq!((count, kept.len()), (0, 1));
        assert_eq!(kept[0].reason, "registry-invalid");
        let told = kept[0].told.as_deref().expect("what the operator is told");
        assert!(told.contains(file_name(&row)), "{told}");
        assert!(row.exists() && host.signals().is_empty());
    }

    #[test]
    fn reap_keeps_and_reports_a_daemon_it_could_not_check() {
        let reap = |daemon| {
            let root = tempfile::tempdir().expect("job root");
            let (host, registry, row) = job_with_daemon(root.path(), daemon);
            let reaped = reap_all(&host, &registry, None);
            (reaped, row.exists(), host.signals().len())
        };
        for daemon in [Unanswered, RecycledOnce] {
            assert_eq!(
                reap(Some(daemon)),
                ((0, vec!["identity-probe-timeout".to_owned()]), true, 0),
                "{daemon:?}"
            );
        }
        assert_eq!(reap(Some(Live)), ((0, Vec::new()), true, 0));
        for daemon in [None, Some(Recycled)] {
            assert_eq!(reap(daemon), ((1, Vec::new()), false, 1), "{daemon:?}");
        }
        // Past its time a reap starts no recovery and says so.
        let root = tempfile::tempdir().expect("job root");
        let (host, registry, row) = job_with_daemon(root.path(), None);
        assert_eq!(
            reap_all(&host, &registry, Some(Duration::ZERO)),
            (0, vec!["reap-time-limit".to_owned()])
        );
        assert!(row.exists() && host.signals().is_empty());
    }

    /// A second cleanup could signal another group that has the PID by then, so
    /// the first one takes the child and none is left to clean up (#9936).
    #[test]
    fn a_failed_startup_can_clean_up_its_worker_only_once() {
        let _starts = larch_unit_test_starts::starting_programs();
        let clean_up: fn(Child) = kill_and_reap;
        let worker = Command::new("/bin/sleep") // lint-subprocess-via-runner: ok the worker that the cleanup under test takes
            .arg("60")
            .process_group(0)
            .spawn()
            .expect("worker");
        let group = Pid::from_raw(i32::try_from(worker.id()).expect("PID"));
        clean_up(worker);
        assert_eq!(killpg(group, None), Err(nix::errno::Errno::ESRCH));
    }

    #[test]
    fn a_limited_reap_ends_within_its_time_whatever_its_rows_take() {
        let root = tempfile::tempdir().expect("job root");
        let (host, registry, _) = job_with_daemon(root.path(), None);
        for step in ["second", "third", "fourth"] {
            let entry = fake_registry_entry(root.path(), "run-1", step);
            write_entry_at(&entry, Some(&registry)).expect("registry row");
        }
        let limit = Duration::from_secs(3);
        // The time ends in the second row's stop, and the last row is not looked
        // at. A stop that is cut short has stored how far it came.
        host.slow_probes(Duration::from_millis(700));
        let stop = "stop-time-limit".to_owned();
        assert_eq!(
            reap_all(&host, &registry, Some(limit)),
            (1, vec![stop, "reap-time-limit".to_owned()])
        );
        assert_eq!(host.monotonic_now(), limit);
        assert_eq!(host.signals().len(), 1, "{:?}", host.signals());

        // With time enough the first row's job is ended, and no other begun.
        let (host, ..) = job_with_daemon(root.path(), None);
        let (count, _) = reap_all(&host, &registry, Some(limit));
        assert!(count > 0 && host.monotonic_now() <= limit);
    }

    /// Nobody can read the one row while the rows are read, and everybody once the
    /// other row's job is looked at.
    #[test]
    fn a_row_that_can_be_read_too_late_is_still_told() {
        let root = tempfile::tempdir().expect("root");
        let (registry, session) = (root.path().join("registry"), root.path().join("session"));
        fs::create_dir(&session).expect("session");
        let row = |step| {
            let entry = fake_registry_entry(&session, "run-1", step);
            write_entry_at(&entry, Some(&registry)).expect("row")
        };
        let (late, _) = (row("late"), row("seen"));
        let mode = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("mode");
        };
        mode(&late, 0o000);
        let processes = Arc::new(FakeProcesses::holding_job());
        processes.at_next_probe({
            let late = late.clone();
            move || fs::set_permissions(late, fs::Permissions::from_mode(0o600)).expect("mode")
        });
        set_test_processes(Some(Arc::clone(&processes)));
        let (jobs, unread) = jobs_left_under(&session, &registry);
        assert_eq!(jobs, [("seen".to_owned(), FAKE_CHILD_PID)]);
        let unread = unread.expect("the row that could not be read");
        assert!(unread.contains(file_name(&late)), "{unread}");

        // Read in time, it is a job as the other is.
        let (jobs, unread) = jobs_left_under(&session, &registry);
        set_test_processes(None);
        assert_eq!((jobs.len(), unread), (2, None));
    }

    #[test]
    fn a_job_gets_a_directory_of_its_own_only_when_it_starts() {
        let line = |extra: &[&str]| {
            let head = ["--step", "s", "--budget-s", "5"];
            let all = head.iter().chain(extra).chain(&["--", "/bin/echo"]);
            parse_start(&all.map(OsString::from).collect::<Vec<_>>())
        };
        for (extra, token) in [
            (&["--new-tmpdir", "a/b"][..], "invalid-new-tmpdir"),
            (&["--new-tmpdir", ""], "invalid-new-tmpdir"),
            (
                &["--new-tmpdir", "a", "--tmpdir", "/t"],
                "tmpdir-given-twice",
            ),
            (
                &["--tmpdir", "/t", "--reset-merge-result-env"],
                "missing-merge-result-env",
            ),
        ] {
            assert_eq!(line(extra).expect_err("refused"), token);
        }
        let parsed = || line(&["--new-tmpdir", "larch-test-job"]).expect("a usable line");
        let registry = tempfile::tempdir().expect("registry");
        let mut made = std::path::PathBuf::new();
        let mut run = |outcome: Result<String, String>| {
            let launch = |parsed: &StartArguments| {
                made = parsed.tmpdir.clone().into();
                assert!(made.is_dir());
                outcome
            };
            super::launch_in_new_tmpdir(parsed(), launch, |made| {
                larch_adapters::remove_session_tmpdir_in(made, registry.path())
            })
            .map(|output| (output, made.clone()))
            .map_err(|error| (error, made.clone()))
        };
        let (error, gone) = run(Err("daemon-start-failed".to_owned())).expect_err("failed");
        assert_eq!(error, "daemon-start-failed");
        assert!(!gone.exists(), "a failed launch leaves no directory");
        let (output, kept) = run(Ok("STARTED\n".to_owned())).expect("started");
        assert_eq!(
            output,
            format!("BGJOB_TMPDIR={}\nSTARTED\n", kept.display())
        );
        std::fs::remove_dir(kept).expect("the kept directory");

        // A row that can't be read may be of the job that did not answer.
        std::fs::write(registry.path().join("run-s.env"), "torn").expect("row");
        let (error, kept) = run(Err("daemon-start-failed".to_owned())).expect_err("failed");
        assert_eq!(error, "daemon-start-failed");
        std::fs::remove_dir(kept).expect("the directory of a job that may live");
    }

    #[test]
    fn start_arguments_require_a_command_a_budget_and_a_tmpdir() {
        let parsed = parse_start(&arguments(&[
            "--step",
            "demo-step",
            "--tmpdir=/tmp/session",
            "--budget-s",
            "30",
            "--sentinel",
            "/tmp/session/done",
            "--merge-result-env",
            "/tmp/session/merge.env",
            "--terminal-stdout-key",
            "NEXT_ACTION",
            "--",
            "/bin/echo",
            "--flagged",
        ]))
        .expect("parsed start arguments");
        assert_eq!(parsed.step, "demo-step");
        assert_eq!(parsed.tmpdir, "/tmp/session");
        assert_eq!(parsed.budget_s, Some(30));
        assert_eq!(parsed.sentinels, ["/tmp/session/done"]);
        assert_eq!(parsed.terminal_stdout_key, "NEXT_ACTION");
        assert_eq!(parsed.command, ["/bin/echo", "--flagged"]);

        assert_eq!(
            parse_start(&arguments(&[
                "--step",
                "s",
                "--tmpdir",
                "/tmp",
                "--budget-s",
                "1"
            ]))
            .expect_err("missing command"),
            "missing-command"
        );
        assert_eq!(
            parse_start(&arguments(&[
                "--step",
                "s",
                "--tmpdir",
                "/tmp",
                "--",
                "/bin/echo"
            ]))
            .expect_err("missing budget"),
            "missing-budget"
        );
        assert_eq!(
            parse_start(&arguments(&[
                "--step",
                "s",
                "--tmpdir",
                "/tmp",
                "--budget-s",
                "0",
                "--",
                "/bin/echo"
            ]))
            .expect_err("invalid budget"),
            "invalid-budget"
        );
        assert_eq!(
            parse_start(&arguments(&["--unknown", "x", "--", "/bin/echo"]))
                .expect_err("unknown option"),
            "unrecognized-argument"
        );
        assert_eq!(
            parse_start(&arguments(&["--step"])).expect_err("dangling option"),
            "missing-option-argument"
        );
        assert_eq!(
            finish_start(StartArguments {
                command: vec!["/bin/echo".to_owned()],
                budget_s: Some(1),
                ..StartArguments::default()
            })
            .map_or_else(|error| error, |parsed| parsed.tmpdir),
            std::env::var("IMPLEMENT_TMPDIR").unwrap_or_else(|_| "missing-tmpdir".to_owned())
        );
        assert!(
            validate_worker_program_with_path(
                &["sh".to_owned()],
                Some(OsStr::new("/bin:/usr/bin"))
            )
            .is_ok()
        );
        assert_eq!(
            validate_worker_program_with_path(
                &["larch-missing-worker-program".to_owned()],
                Some(OsStr::new("/bin:/usr/bin"))
            )
            .expect_err("missing bare program"),
            "worker-program-not-found PROGRAM=larch-missing-worker-program"
        );
        assert!(
            validate_worker_program_with_path(&["./missing".to_owned()], None).is_ok(),
            "a path-bearing program is diagnosed by the worker spawn"
        );
    }

    #[test]
    fn merge_result_writer_arguments_require_one_input_mode() {
        let rows = parse_write_merge_result_env(&arguments(&[
            "--path",
            "/tmp/session/result.env",
            "--tmpdir=/tmp/session",
            "--row",
            "STATUS=complete=final",
        ]))
        .expect("row arguments");
        assert_eq!(
            rows.rows,
            [("STATUS".to_owned(), "complete=final".to_owned())]
        );

        let source = parse_write_merge_result_env(&arguments(&[
            "--path=/tmp/session/result.env",
            "--tmpdir",
            "/tmp/session",
            "--source",
            "/tmp/session/source.env",
            "--require-key",
            "NEXT_ACTION",
            "--require-any-key",
            "LOOP_STATUS",
        ]))
        .expect("source arguments");
        assert_eq!(source.required_keys, ["NEXT_ACTION"]);
        assert_eq!(source.required_any_keys, ["LOOP_STATUS"]);

        assert_eq!(
            parse_write_merge_result_env(&arguments(&[
                "--path",
                "/tmp/session/result.env",
                "--tmpdir",
                "/tmp/session",
            ]))
            .expect_err("missing input mode"),
            "require-exactly-one-of-source-or-row"
        );
        assert_eq!(
            parse_write_merge_result_env(&arguments(&[
                "--path",
                "/tmp/session/result.env",
                "--tmpdir",
                "/tmp/session",
                "--row",
                "STATUS=done",
                "--source",
                "/tmp/session/source.env",
            ]))
            .expect_err("conflicting input modes"),
            "require-exactly-one-of-source-or-row"
        );
    }

    #[test]
    fn wait_arguments_default_to_the_default_chunk_and_require_a_step() {
        let parsed = parse_wait(&arguments(&[
            "--step",
            "demo-step",
            "--tmpdir",
            "/tmp/session",
            "--run-id",
            "run-1",
            "--poll-interval-s",
            "0.1",
        ]))
        .expect("parsed wait arguments");
        assert_eq!(parsed.max_wait_s, BGJOB_WAIT_DEFAULT_CHUNK_S);
        assert!((parsed.poll_interval_s - 0.1).abs() < f64::EPSILON);
        assert_eq!(
            parse_wait(&arguments(&["--tmpdir", "/tmp"])).expect_err("missing step"),
            "missing-step"
        );
        assert_eq!(
            parse_wait(&arguments(&[
                "--step",
                "s",
                "--tmpdir",
                "/tmp",
                "--max-wait-s",
                "x"
            ]))
            .expect_err("bad chunk"),
            "invalid-max-wait"
        );
        assert_eq!(
            parse_wait(&arguments(&[
                "--step",
                "s",
                "--tmpdir",
                "/tmp",
                "--poll-interval-s",
                "x"
            ]))
            .expect_err("bad interval"),
            "invalid-poll-interval"
        );
        let long = parse_wait(&arguments(&[
            "--step",
            "leaf",
            "--tmpdir",
            "/tmp/session",
            "--max-wait-s",
            "7200",
        ]))
        .expect("long wait");
        assert_eq!(long.max_wait_s, BGJOB_WAIT_MAX_CHUNK_S);
        assert_eq!(
            parse_wait(&arguments(&[
                "--step",
                "leaf",
                "--tmpdir",
                "/tmp/session",
                "--max-wait-s",
                "7201"
            ]))
            .expect_err("above max"),
            "invalid-max-wait"
        );
    }

    #[test]
    fn owner_identity_round_trips_through_the_daemon_environment() {
        let rows = render_rows(&owner_rows(&owner()));
        assert!(rows.contains("BIRTH_IDENTITY=darwin:1:4321\n"));
        assert_eq!(owner_from_rows(&rows), Some(owner()));
        assert!(
            owner_from_rows(&rows.replace("BIRTH_IDENTITY=darwin:1:4321\n", ""))
                .expect("legacy owner")
                .birth_identity
                .is_none()
        );
        assert_eq!(owner_from_rows("PID=nope\nPGID=1\n"), None);
        assert_eq!(owner_from_rows("PID=1\n"), None);
        assert_eq!(owner_from_rows(""), None);
        assert!(inherited_owner().recorded.is_none());
    }

    #[test]
    fn daemon_arguments_replay_the_validated_launch_request() {
        let sandbox = tempfile::tempdir().expect("tempdir");
        let mut job = spec(sandbox.path());
        job.sentinel_paths = vec![sandbox.path().join("done")];
        job.merge_result_env = Some(sandbox.path().join("merge.env"));
        job.terminal_stdout_key = Some("NEXT_ACTION".to_owned());
        let rendered: Vec<String> = daemon_arguments(&job)
            .into_iter()
            .map(|value| value.to_string_lossy().into_owned())
            .collect();
        assert_eq!(&rendered[..4], ["bgjob", "start", "--step", "demo-step"]);
        assert!(rendered.contains(&"--sentinel".to_owned()));
        assert!(rendered.contains(&"--merge-result-env".to_owned()));
        assert!(rendered.contains(&"--terminal-stdout-key".to_owned()));
        let separator = rendered
            .iter()
            .position(|value| value == "--")
            .expect("command separator");
        assert_eq!(&rendered[separator + 1..], ["/bin/echo", "hello"]);
        assert!(!daemon_arguments(&job).contains(&OsString::from("--owner-pid")));
    }

    #[test]
    fn clone_path_names_the_registry_key_and_defaults_to_the_launch_directory() {
        let sandbox = tempfile::tempdir().expect("tempdir");
        let tmpdir = sandbox.path().canonicalize().expect("tmpdir");
        let step_dir = tmpdir.join("steps").join("s1");
        fs::create_dir_all(&step_dir).expect("step dir");
        let launch = |extra: &[&str]| {
            let tmpdir = tmpdir.display().to_string();
            let mut values = vec![
                "--step",
                "demo-step",
                "--tmpdir",
                &tmpdir,
                "--budget-s",
                "5",
            ];
            values.extend_from_slice(extra);
            values.extend_from_slice(&["--", "/bin/echo", "hello"]);
            let parsed = parse_start(&arguments(&values)).expect("parsed start arguments");
            build_spec(&parsed, OwnerIdentity { recorded: None })
        };

        let step = step_dir.display().to_string();
        let named = launch(&["--clone-path", &step]).expect("spec with clone path");
        assert_eq!(named.clone_path, step_dir);
        let replayed: Vec<String> = daemon_arguments(&named)
            .into_iter()
            .map(|value| value.to_string_lossy().into_owned())
            .collect();
        let at = replayed
            .iter()
            .position(|value| value == "--clone-path")
            .expect("replayed clone path");
        assert_eq!(replayed[at + 1], step);

        let unnamed = launch(&[]).expect("spec without clone path");
        assert_eq!(unnamed.clone_path, env::current_dir().expect("cwd"));

        let missing = tmpdir.join("missing").display().to_string();
        assert!(launch(&["--clone-path", &missing]).is_err());
    }

    #[test]
    fn caffeinate_wrap_is_darwin_only_opt_in_and_availability_gated() {
        let arguments = ["hello".to_owned()];
        for (darwin, enabled, available) in [
            (false, true, true),
            (true, false, true),
            (true, true, false),
        ] {
            let command = worker_command_for("/bin/echo", &arguments, darwin, enabled, available);
            assert_eq!(command.program, OsString::from("/bin/echo"));
            assert_eq!(command.arguments, [OsString::from("hello")]);
        }

        let wrapped = worker_command_for("/bin/echo", &arguments, true, true, true);
        assert_eq!(wrapped.program, OsString::from(CAFFEINATE_PATH));
        assert_eq!(
            wrapped.arguments,
            [
                OsString::from("-i"),
                OsString::from("/bin/echo"),
                OsString::from("hello"),
            ]
        );
        assert_eq!(wall_epoch(42.9), Ok(42));
        assert!(wall_epoch(f64::NAN).is_err());
    }

    #[test]
    fn result_writing_merges_child_rows_and_keeps_daemon_authority() {
        let sandbox = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(sandbox.path().join("bgjob")).expect("bgjob dir");
        let merge = sandbox.path().join("merge.env");
        fs::write(&merge, "BGJOB_RC=9\nCUSTOM=ok\n").expect("merge env");
        let mut job = spec(sandbox.path());
        job.merge_result_env = Some(merge.clone());
        job.sentinel_paths = vec![sandbox.path().join("done.sentinel")];

        write_result(&job, "0", 7).expect("write result");
        let result = sandbox.path().join("bgjob/demo-step.result.env");
        let rows = ordered_rows(&fs::read_to_string(&result).expect("result text"));
        assert_eq!(
            rows,
            [
                (BGJOB_RC_KEY.to_owned(), "0".to_owned()),
                (BGJOB_ELAPSED_KEY.to_owned(), "7".to_owned()),
                ("STEP".to_owned(), "demo-step".to_owned()),
                ("CUSTOM".to_owned(), "ok".to_owned()),
            ]
        );
        assert!(sandbox.path().join("done.sentinel").is_file());
        assert_eq!(read_result(&result), Some(rows));
        assert!(read_completed_result(sandbox.path(), &result, "demo-step").is_some());
        assert_eq!(read_result(&sandbox.path().join("bgjob/absent.env")), None);
        fs::write(&result, "BGJOB_RC=0\n").expect("partial result");
        assert!(
            read_completed_result(sandbox.path(), &result, "demo-step").is_none(),
            "a partial result must not claim a terminal completion"
        );
        remove_result_residue(&result).expect("remove partial result");
        assert!(!result.exists());

        fs::write(&merge, "CUSTOM=carriage\r\n").expect("cr merge env");
        assert_eq!(read_merge_text(&merge, sandbox.path()), Ok(String::new()));
        assert_eq!(
            read_merge_text(&sandbox.path().join("absent.env"), sandbox.path()),
            Ok(String::new())
        );
    }

    #[test]
    fn wire_rows_and_path_guards_match_the_published_contract() {
        let sandbox = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            done_rows(&[("BGJOB_RC".to_owned(), "0".to_owned())]),
            "BGJOB_STATUS=DONE\nBGJOB_RC=0\n"
        );
        assert_eq!(
            dead_rows(&[("BGJOB_DIAG", "missing-registry")]),
            "BGJOB_STATUS=DEAD\nBGJOB_DIAG=missing-registry\n"
        );
        assert_eq!(wait_rows(270), "BGJOB_STATUS=WAIT\nELAPSED_S=270\n");
        assert!(
            (poll_sleep(1.0, Duration::ZERO).as_secs_f64() - MIN_POLL_SLEEP).abs() < f64::EPSILON
        );
        assert_eq!(
            poll_sleep(0.5, Duration::from_secs(30)),
            Duration::from_secs_f64(0.5)
        );
        assert_eq!(
            validate_merge_result_env(&sandbox.path().join("merge.env"), sandbox.path())
                .expect("plain merge env"),
            sandbox
                .path()
                .canonicalize()
                .expect("canonical sandbox")
                .join("merge.env")
        );
        assert_eq!(
            one_line(&BgjobError::Invalid("two\nlines".to_owned())),
            "two lines"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_merge_envelopes_and_log_files_are_rejected() {
        use std::os::unix::fs::symlink;

        let sandbox = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside");
        let target = outside.path().join("merge.env");
        fs::write(&target, "OUTCOME=continue\n").expect("target");
        let link = sandbox.path().join("merge.env");
        symlink(&target, &link).expect("merge symlink");
        assert!(validate_merge_result_env(&link, sandbox.path()).is_err());

        let parent_link = sandbox.path().join("parent");
        symlink(outside.path(), &parent_link).expect("parent symlink");
        assert!(validate_merge_result_env(&parent_link.join("merge.env"), sandbox.path()).is_err());

        let log_dir = sandbox.path().join("logs");
        fs::create_dir(&log_dir).expect("log dir");
        let log_target = outside.path().join("demo-step.stdout.log");
        fs::write(&log_target, "").expect("log target");
        let log_link = log_dir.join("demo-step.stdout.log");
        symlink(&log_target, &log_link).expect("log symlink");
        assert!(open_verified_log(&log_link, &log_dir).is_err());
        assert!(open_verified_log(&log_dir.join("fresh.log"), &log_dir).is_ok());
        assert!(
            open_verified_log(&log_dir.join("fresh.log"), &PathBuf::from("/missing-root")).is_err()
        );
    }

    #[test]
    fn wait_arguments_carry_their_defaults() {
        let parsed = WaitArguments::default();
        assert_eq!(parsed.max_wait_s, BGJOB_WAIT_DEFAULT_CHUNK_S);
        assert!((parsed.poll_interval_s - 1.0).abs() < f64::EPSILON);
    }
}
