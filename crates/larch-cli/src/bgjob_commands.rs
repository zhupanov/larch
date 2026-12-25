//! Rust-owned background-job daemon lifecycle and merge-result publication.
//!
//! `start` validates its request, then re-executes this same binary as a
//! detached supervisor. The supervisor directly reaps a gated daemon monitor;
//! the monitor owns the child process group, durable registry row, and completed
//! result envelope. `wait` is the only foreground reader of that envelope.
//! Runtime budgets and wake grace use the monitor's monotonic clock. Registry
//! heartbeat and foreground wait-lease TTLs use wall-clock epochs because they
//! cross process boundaries.

use crate::argparse_compat::{split_inline_option, take_option_value, utf8_arguments};
use larch_adapters::{
    SystemProcessIdentityHost,
    bgjob_recovery::{
        BgjobRecoveryOutcome, RecoveryRequest, append_teardown_diagnostic_at, open_verified_log,
        read_completed_result, read_result, recover_abandoned_entry, remove_result_residue,
    },
};
use larch_core::{
    BGJOB_DAEMON_EXIT_KEY, BGJOB_DAEMON_SIGNAL_KEY, BGJOB_LOG_TAIL_BYTES, BGJOB_RC_ORPHANED,
    BGJOB_RC_TIMEOUT, BGJOB_STATUS_DEAD, BGJOB_STATUS_DONE, BGJOB_STATUS_KEY, BGJOB_STATUS_STARTED,
    BGJOB_STATUS_WAIT, BGJOB_STDERR_TAIL_KEY, BGJOB_STDOUT_TAIL_KEY, BGJOB_WAIT_DEFAULT_CHUNK_S,
    BGJOB_WAIT_HARD_DEADLINE_GRACE_S, BGJOB_WAIT_LEASE_TTL_S, BGJOB_WAIT_MAX_CHUNK_S, BgjobError,
    DaemonStatus, DaemonTermination, ENV_BGJOB_CAFFEINATE, JobSpec, JobStopRequest,
    MonitorLivenessState, OwnerIdentity, ParseOptions, ProcessBirthIdentity, ProcessIdentityHost,
    ProcessIdentityValidationPolicy, RecordedProcessIdentity, RegistryEntry, ValidationResult,
    bgjob_dir, check_monitor_liveness, checked_dir, child_liveness, clear_completion_residue,
    collect_process_group_members_checked, confirm_process_group_absent, daemon_liveness,
    daemon_poll_interval_s, daemon_status_path, daemon_status_rows, ensure_under, entry_stop_grace,
    epic_stop_grace_from_env, epoch_now, finish_completion_transaction, is_epic_command,
    iter_entries, iter_entries_at, job_groups, log_paths, log_tail_bytes, merge_rows, ordered_rows,
    orphan_diagnostic, owner_grace_s, owner_pid_candidate, parse_daemon_status,
    parse_single_kv_row, phase_barrier, prepare_completion_transaction, private_atomic_write,
    read_confined_regular_tail, read_confined_result_env, read_entry, read_for_at,
    read_merge_result_env, read_process_identity, refresh_wait_lease, registry_path, render_rows,
    resolve_run_id, result_env_path, result_rows, startup_ack_timeout_s, startup_env_path,
    startup_in_progress, startup_rows, terminate_validated_process_group_with_policy, unlink_entry,
    validate_merge_result_env, validate_run_id, validate_slug, validate_terminal_stdout_key,
    validate_timing_overrides, wait_lease_is_fresh_at, worker_status_path, write_entry,
    write_entry_at, write_merge_result_env as write_merge_result_env_file,
};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::{Pid, getpgid, setsid},
};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, BufRead as _, BufReader, Write as _},
    os::unix::{
        fs::PermissionsExt as _,
        process::{CommandExt as _, ExitStatusExt as _},
    },
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, ExitCode, Stdio},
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
const IDENTITY_CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);
const IDENTITY_CAPTURE_SLEEP: Duration = Duration::from_millis(50);
const CHILD_REAP_TIMEOUT: Duration = Duration::from_secs(5);
const DAEMON_STATUS_READ_GRACE: Duration = Duration::from_secs(1);
const DAEMON_STATUS_READ_POLL: Duration = Duration::from_millis(10);
const MIN_POLL_SLEEP: f64 = 0.05;
const DAEMON_CALLER: &str = "bgjob-daemon";
const REAP_CALLER: &str = "bgjob-reap";
const RECOVERY_CALLER: &str = "bgjob-recovery";
const WORKER_GATE: &str = "START\n";
const DAEMON_GATE: &str = "START\n";

struct SpawnedWorker {
    child: Child,
    gate: Option<ChildStdin>,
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
            "usage: bgjob start --step STEP [--tmpdir PATH] --budget-s SECONDS [--clone-path DIR] [--terminal-stdout-key KEY] [options] -- COMMAND...",
        );
    }
    let parsed = match parse_start(arguments) {
        Ok(parsed) => parsed,
        Err(token) => return error(&token),
    };
    if env::var_os(ENV_DAEMON_ROLE).is_some() {
        // The daemon owns the acknowledgement pipe, so it never prints
        // diagnostics: a post-acknowledgement write would race a closed reader.
        return build_spec(&parsed, inherited_owner())
            .map_err(|error| one_line(&error))
            .and_then(|spec| {
                if env::var_os(ENV_DAEMON_MONITOR_ROLE).is_some() {
                    await_daemon_gate().and_then(|()| daemon_body(&spec))
                } else {
                    daemon_supervisor_body(&spec)
                }
            })
            .map_or_else(|_| ExitCode::from(2), |()| ExitCode::SUCCESS);
    }
    match launch(&parsed) {
        Ok(output) => {
            print!("{output}");
            ExitCode::SUCCESS
        }
        Err(message) => error(&message),
    }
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
    wait_output_at(arguments, None)
}

/// [`wait_output`] reading the job's registry row under `registry_root`,
/// or under the configured root when it is `None`.
pub fn wait_output_at(arguments: &[OsString], registry_root: Option<&Path>) -> (String, u8) {
    let failed = |detail: &str| (format!("BGJOB_ERROR={detail}\n"), 2);
    let parsed = match parse_wait(arguments) {
        Ok(parsed) => parsed,
        Err(token) => return failed(token),
    };
    if parsed.max_wait_s > BGJOB_WAIT_MAX_CHUNK_S {
        return failed(&format!("max-wait-too-large MAX={BGJOB_WAIT_MAX_CHUNK_S}"));
    }
    match wait_once(&SystemProcessIdentityHost::new(), &parsed, registry_root) {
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

/// Print one row per durable registry entry with its child liveness.
pub fn status(arguments: &[OsString]) -> ExitCode {
    if requests_help(arguments) {
        return help("usage: bgjob status");
    }
    let host = SystemProcessIdentityHost::new();
    let mut output = String::new();
    for (path, entry) in iter_entries() {
        let row = match entry {
            None => format!("BGJOB_STATUS=INVALID REGISTRY={}\n", path.display()),
            Some(entry) => {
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

/// Remove finished, unreadable, and recoverably abandoned registry entries.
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
    let (count, mut failures) =
        reap_entries(&SystemProcessIdentityHost::new(), iter_entries(), limit);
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
            ("BGJOB_DIAG".to_owned(), failures.remove(0)),
        ])
    );
    ExitCode::from(2)
}

/// Reap `entries`: the count of rows removed, and why each other row whose
/// daemon is not live was kept. Every probe ends within `limit`, and past it no
/// further row is looked at.
fn reap_entries(
    host: &dyn ProcessIdentityHost,
    entries: Vec<(PathBuf, Option<RegistryEntry>)>,
    limit: Option<Duration>,
) -> (u64, Vec<String>) {
    let until = limit.map(|limit| host.monotonic_now().saturating_add(limit));
    host.bound_probes(until);
    let mut count = 0_u64;
    let mut failures = Vec::new();
    for (path, entry) in entries {
        if until.is_some_and(|until| host.monotonic_now() >= until) {
            failures.push("reap-time-limit".to_owned());
            break;
        }
        let Some(entry) = entry else {
            // A malformed row may be the last durable record for work whose
            // identity cannot be decoded. Never discard it merely because
            // this consumer cannot parse it.
            failures.push("registry-invalid".to_owned());
            continue;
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
            failures.push(recovery_diag(&daemon.reason));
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
                failures.push(recovery_diag(&reason));
            }
            BgjobRecoveryOutcome::Busy => {}
        }
    }
    (count, failures)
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
pub fn spawn_daemon(spec: &JobSpec, extra_env: &[(String, String)]) -> Result<String, String> {
    validate_timing_overrides().map_err(|error| one_line(&error))?;
    let executable = env::current_exe().map_err(|error| one_line(&error))?;
    let mut command = Command::new(executable); // lint-subprocess-via-runner: ok the daemon must outlive this process, so it cannot be a runner-owned child
    command
        .args(daemon_arguments(spec))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (key, value) in extra_env {
        command.env(key, value);
    }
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
            teardown_unacknowledged_daemon(&mut child, spec, failure.reader.take());
            return Err("daemon-start-failed".to_owned());
        }
    };
    if pgid
        .parse::<i32>()
        .ok()
        .as_ref()
        .is_none_or(|value| *value <= 0)
    {
        teardown_unacknowledged_daemon(&mut child, spec, None);
        return Err("daemon-start-failed".to_owned());
    }
    Ok(format!(
        "{BGJOB_STATUS_KEY}={BGJOB_STATUS_STARTED} STEP={} PGID={pgid}\n",
        spec.step
    ))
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
    spec: &JobSpec,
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
    let Ok(registry) = registry_path(&spec.run_id, &spec.step, None) else {
        return;
    };
    let Some(entry) = read_entry(&registry) else {
        return;
    };
    let host = SystemProcessIdentityHost::new();
    let _ = recover_abandoned_entry(
        &host,
        &registry,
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
    let owner = owner_identity_from_env(&parsed.owner_pid).map_err(|error| one_line(&error))?;
    let spec = build_spec(parsed, owner).map_err(|error| one_line(&error))?;
    spawn_daemon(&spec, &[])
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
    let recorded = read_process_identity(&host, pid, "").ok_or_else(missing)?;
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
    if parsed.tmpdir.is_empty() {
        parsed.tmpdir = env_string(ENV_IMPLEMENT_TMPDIR);
    }
    if parsed.tmpdir.is_empty() {
        return Err("missing-tmpdir".to_owned());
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

fn daemon_supervisor_body(spec: &JobSpec) -> Result<(), String> {
    // Detach from the launching session so the job outlives its orchestrator
    // shell. This direct parent stays alive only to reap the daemon monitor and
    // persist its exit code or signal for a later foreground recovery.
    setsid().map_err(|error| one_line(&error))?;
    let root = bgjob_dir(&spec.tmpdir).map_err(|error| one_line(&error))?;
    fs::create_dir_all(&root).map_err(|error| one_line(&error))?;
    let status_path =
        daemon_status_path(&spec.tmpdir, &spec.step).map_err(|error| one_line(&error))?;
    let mut daemon = spawn_daemon_monitor(spec).map_err(|error| one_line(&error))?;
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

fn spawn_daemon_monitor(spec: &JobSpec) -> std::io::Result<SpawnedDaemonMonitor> {
    let executable = env::current_exe()?;
    let mut command = Command::new(executable); // lint-subprocess-via-runner: ok the detached supervisor must directly reap its daemon monitor
    command
        .args(daemon_arguments(spec))
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::null())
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
    private_atomic_write(
        path,
        &render_rows(&daemon_status_rows(DaemonStatus::Terminated(termination))),
        root,
    )
    .map_err(|error| one_line(&error))
}

fn daemon_body(spec: &JobSpec) -> Result<(), String> {
    // Capture the persistent worker leader before releasing its private gate.
    let host = SystemProcessIdentityHost::new();
    fs::create_dir_all(&spec.log_dir).map_err(|error| one_line(&error))?;
    let root = bgjob_dir(&spec.tmpdir).map_err(|error| one_line(&error))?;
    fs::create_dir_all(&root).map_err(|error| one_line(&error))?;
    clear_completion_residue(&spec.tmpdir, &spec.step).map_err(|error| one_line(&error))?;
    let worker_status =
        worker_status_path(&spec.tmpdir, &spec.step).map_err(|error| one_line(&error))?;
    let _ = remove_result_residue(&worker_status);
    let stdout_log = spec.log_dir.join(format!("{}.stdout.log", spec.step));
    let stderr_log = spec.log_dir.join(format!("{}.stderr.log", spec.step));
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
        kill_and_reap(&host, &mut worker.child, None);
        return Err(one_line(&error));
    }
    let (child_identity, mut entry, registry) =
        match register_startup(&host, spec, &mut worker.child, &stdout_log, &stderr_log) {
            Ok(startup) => startup,
            Err(error) => {
                // Before a row exists the gate prevents the worker from starting
                // the requested command. Reap the worker's dedicated group before
                // reporting a failed launch.
                kill_and_reap(&host, &mut worker.child, None);
                return Err(error);
            }
        };
    // Later failures leave this durable row claimable by a waiter or reaper.
    phase_barrier("after-registry-publication").map_err(|error| one_line(&error))?;
    let startup = match write_startup_marker(spec, &child_identity, &registry) {
        Ok(startup) => startup,
        Err(error) => {
            return teardown_registered_startup(
                &host,
                spec,
                &mut worker.child,
                &child_identity,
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
            &child_identity,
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
            &child_identity,
            &registry,
            Some(&startup),
            &error,
        );
    }
    phase_barrier("after-acknowledgement").map_err(|error| one_line(&error))?;
    let _ = fs::remove_file(&startup);
    match monitor(
        spec,
        &mut worker.child,
        &child_identity,
        &mut entry,
        &registry,
        &host,
    ) {
        Ok(()) => Ok(()),
        Err(message) => {
            // Registration succeeded before the gate opened. A later error
            // leaves its complete durable row for the shared recovery owner.
            Err(message)
        }
    }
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
    child: &mut Child,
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
        kill_and_reap(host, child, Some(&child_identity));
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
    let registry = match write_entry(&entry) {
        Ok(path) => path,
        Err(failure) => {
            kill_and_reap(host, child, Some(&child_identity));
            return Err(one_line(&failure));
        }
    };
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

fn kill_and_reap(
    host: &SystemProcessIdentityHost,
    child: &mut Child,
    identity: Option<&RecordedProcessIdentity>,
) {
    match identity {
        Some(identity) => {
            let validation = terminate_validated_process_group_with_policy(
                host,
                identity,
                ProcessIdentityValidationPolicy::ExactCommand,
                None,
                DAEMON_CALLER,
                "startup-failed",
            );
            if !validation.ok {
                kill_direct_child_group(child);
            }
        }
        None => kill_direct_child_group(child),
    }
    reap_child(child, CHILD_REAP_TIMEOUT);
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
    let mut command = Command::new(executable); // lint-subprocess-via-runner: ok the detached worker intentionally owns the long-running job process group
    command
        .args(["bgjob", "start"])
        .args(&spec.command)
        .stdin(Stdio::piped())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .env_remove(ENV_DAEMON_ROLE)
        .env_remove(ENV_DAEMON_MONITOR_ROLE)
        .env_remove(ENV_DAEMON_OWNER)
        .env(ENV_WORKER_ROLE, "1")
        .env(ENV_WORKER_TMPDIR, &spec.tmpdir)
        .env(ENV_WORKER_STEP, &spec.step);
    command.process_group(0);
    let mut child = command.spawn()?;
    let gate = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("worker gate unavailable"))?;
    Ok(SpawnedWorker {
        child,
        gate: Some(gate),
    })
}

fn release_worker(worker: &mut SpawnedWorker) -> Result<(), String> {
    let Some(mut gate) = worker.gate.take() else {
        return Err("worker-gate-unavailable".to_owned());
    };
    gate.write_all(WORKER_GATE.as_bytes())
        .and_then(|()| gate.flush())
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
    child_identity: &RecordedProcessIdentity,
    registry: &Path,
    startup: Option<&Path>,
    reason: &str,
) -> Result<(), String> {
    let teardown = terminate_and_confirm_child(
        host,
        child,
        child_identity,
        ProcessIdentityValidationPolicy::ExactCommand,
        &TeardownRequest {
            log_dir: &spec.log_dir,
            step: &spec.step,
            reason: "startup-failed",
            caller: DAEMON_CALLER,
        },
    );
    match teardown {
        Ok(()) => {
            unlink_entry(registry);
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
    let mut requested = Command::new(&launch.program); // lint-subprocess-via-runner: ok the durable worker owns the requested long-running child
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
    child: &mut Child,
    child_identity: &RecordedProcessIdentity,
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
    let budget = Duration::from_secs(u64::try_from(spec.budget_s.max(0)).unwrap_or(u64::MAX));
    let mut monitor_state = MonitorLivenessState::new(host);
    let (terminal, elapsed) = loop {
        let step =
            check_monitor_liveness(host, spec.owner.recorded.as_ref(), monitor_state, grace_s);
        monitor_state = step.state;
        let elapsed = step.elapsed;
        refresh_registry_heartbeat(entry, registry, step.wall_time_s)?;
        // Test-only phase barriers can stop the daemon after its worker
        // becomes a zombie but before this direct parent reaps it. That is
        // the real missing-pid recovery window `wait` must handle without a
        // process panic or a silent terminal-envelope loss.
        phase_barrier("before-worker-reap").map_err(|error| one_line(&error))?;
        match child.try_wait() {
            Ok(Some(status)) => {
                phase_barrier("after-leader-exit").map_err(|error| one_line(&error))?;
                break (
                    MonitorTerminal::Exited(worker_result_token(spec, status)),
                    elapsed,
                );
            }
            Ok(None) => {}
            Err(error) => break (MonitorTerminal::WaitError(one_line(&error)), elapsed),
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
                host.sleep(poll);
                continue;
            }
            append_orphan_diagnostic(spec, validation, step.owner_failure_count);
            break (MonitorTerminal::Teardown(BGJOB_RC_ORPHANED), elapsed);
        }
        host.sleep(poll);
    };
    let (rc_token, teardown_reason) = match terminal {
        MonitorTerminal::Exited(rc) => (rc, "child-exited"),
        MonitorTerminal::Teardown(reason) => (reason.to_owned(), reason),
        MonitorTerminal::WaitError(reason) => {
            append_teardown_diagnostic(spec, "child-wait-error", &reason);
            ("2".to_owned(), "child-wait-error")
        }
    };
    let elapsed_s = i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX);
    let request = TeardownRequest {
        log_dir: &spec.log_dir,
        step: &spec.step,
        reason: teardown_reason,
        caller: DAEMON_CALLER,
    };
    let ended = match entry.teardown_grace_ms {
        Some(grace) => end_epic_job(
            host,
            child,
            entry,
            registry,
            &request,
            Duration::from_millis(grace),
        ),
        None => terminate_and_confirm_child(
            host,
            child,
            child_identity,
            ProcessIdentityValidationPolicy::ExactCommand,
            &request,
        ),
    };
    if let Err(reason) = ended {
        append_teardown_diagnostic(spec, teardown_reason, &reason);
        // Retain the registry and omit a terminal result: daemon-death
        // recovery can retry from the durable identity instead of claiming a
        // timed-out/orphaned group is gone when it is not.
        return Ok(());
    }
    write_result(spec, &rc_token, elapsed_s)?;
    if let Ok(path) = worker_status_path(&spec.tmpdir, &spec.step) {
        let _ = remove_result_residue(&path);
    }
    unlink_entry(registry);
    Ok(())
}

fn refresh_registry_heartbeat(
    entry: &mut RegistryEntry,
    registry: &Path,
    wall_time_s: f64,
) -> Result<(), String> {
    entry.heartbeat_epoch = wall_epoch(wall_time_s)?;
    let root = registry
        .parent()
        .ok_or_else(|| "registry-path-has-no-parent".to_owned())?;
    let written = write_entry_at(entry, Some(root)).map_err(|error| one_line(&error))?;
    if written != registry {
        return Err("registry-heartbeat-path-mismatch".to_owned());
    }
    Ok(())
}

enum MonitorTerminal {
    Exited(String),
    Teardown(&'static str),
    WaitError(String),
}

struct TeardownRequest<'a> {
    log_dir: &'a Path,
    step: &'a str,
    reason: &'a str,
    caller: &'a str,
}

fn terminate_and_confirm_child(
    host: &SystemProcessIdentityHost,
    child: &mut Child,
    child_identity: &RecordedProcessIdentity,
    policy: ProcessIdentityValidationPolicy,
    request: &TeardownRequest<'_>,
) -> Result<(), String> {
    let kill_log = request
        .log_dir
        .join(format!("{}.kill.log.jsonl", request.step));
    let validation = terminate_validated_process_group_with_policy(
        host,
        child_identity,
        policy,
        Some(&kill_log),
        request.caller,
        request.reason,
    );
    if !validation.ok && validation.reason != "missing-pid" {
        return Err(validation.reason);
    }
    // Reap the direct worker before proving the group absent; Linux otherwise
    // retains its zombie in the numeric group.
    reap_child(child, CHILD_REAP_TIMEOUT);
    let confirmation = confirm_process_group_absent(host, child_identity, policy);
    if confirmation.terminated {
        Ok(())
    } else {
        Err(confirmation.reason)
    }
}

/// End every process group of an epic job within one grace, and prove it.
///
/// The heartbeat goes on meanwhile, so the row does not read as stale. A
/// heartbeat that cannot be written stops nothing.
fn end_epic_job(
    host: &SystemProcessIdentityHost,
    child: &mut Child,
    entry: &RegistryEntry,
    registry: &Path,
    request: &TeardownRequest<'_>,
    grace: Duration,
) -> Result<(), String> {
    let kill_log = request
        .log_dir
        .join(format!("{}.kill.log.jsonl", request.step));
    let mut row = entry.clone();
    let mut job = job_groups(entry, registry);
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
        },
    )?;
    reap_child(child, CHILD_REAP_TIMEOUT);
    let confirmation = job.confirm_absent(host, None);
    if confirmation.terminated {
        Ok(())
    } else {
        Err(confirmation.reason)
    }
}

fn reap_child(child: &mut Child, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) => thread::sleep(IDENTITY_CAPTURE_SLEEP),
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
    let _ = fs::create_dir_all(&spec.log_dir);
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
    let now = Instant::now();
    let chunk = Duration::from_secs(u64::try_from(parsed.max_wait_s.max(0)).unwrap_or_default());
    let deadline = now + chunk;
    let hard_deadline = deadline + Duration::from_secs(BGJOB_WAIT_HARD_DEADLINE_GRACE_S);
    let on_host_clock = |at: Instant| {
        Some(
            host.monotonic_now()
                .saturating_add(at.saturating_duration_since(Instant::now())),
        )
    };
    // The first look at the daemon has the hard deadline, so that a wait of no
    // seconds still sees one that is dead. Each later one ends with the wait.
    let mut probes_until = hard_deadline;
    loop {
        host.bound_probes(on_host_clock(probes_until));
        probes_until = deadline;
        if Instant::now() >= hard_deadline {
            return Err("hard-deadline".to_owned());
        }
        // Refresh before every poll so an ephemeral start-time owner cannot
        // orphan a job the orchestrator is still waiting on (#8639).
        refresh_wait_lease(&tmpdir, &step).map_err(|error| one_line(&error))?;
        let completed = read_completed_result(&tmpdir, &result_path, &step);
        let row = read_for_at(&tmpdir, &step, run_id.as_deref(), registry_root);
        // A daemon ends its job before it publishes the result, but one of an
        // older larch did not see every group of an epic job. While such a row
        // is left without a live daemon, only its recovery proves the end.
        let is_epic = row.as_ref().is_ok_and(|(_, entry)| {
            entry
                .as_ref()
                .is_some_and(|entry| !matches!(entry_stop_grace(entry), Ok(None)))
        });
        if let Some(rows) = &completed
            && !is_epic
        {
            return Ok(done_rows(rows));
        }
        let (registry, entry) = row.map_err(|error| one_line(&error))?;
        let Some(entry) = entry else {
            // `None` means the daemon published its registry row while the
            // startup marker was being watched, so re-read it next iteration.
            // The sleep keeps that re-read a poll rather than a hot spin.
            if let Some(output) =
                missing_registry(&tmpdir, &result_path, &registry, parsed, &step, deadline)
            {
                return Ok(output);
            }
            thread::sleep(poll_sleep(parsed.poll_interval_s, deadline));
            continue;
        };
        // A daemon that could not be checked is waited for like a live one.
        let daemon = daemon_liveness(host, &entry);
        if let Some(rows) = &completed
            && daemon.live
        {
            return Ok(done_rows(rows));
        }
        if daemon.gone {
            // The daemon writes its result before exiting; re-read once so a
            // completion observed between the two reads is not reported dead.
            // Recovery reads an epic job's.
            if !is_epic && let Some(rows) = read_completed_result(&tmpdir, &result_path, &step) {
                return Ok(done_rows(&rows));
            }
            // An epic job's stop may be cut short: a later wait goes on with
            // it. Any other job's is as short as the time past the wait.
            let until = on_host_clock(if is_epic { deadline } else { hard_deadline });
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
                BgjobRecoveryOutcome::Recovered => {
                    let evidence = dead_daemon_evidence(&entry);
                    return Ok(dead_rows(&[
                        ("BGJOB_DIAG", "daemon-dead-recovered"),
                        (BGJOB_STDERR_TAIL_KEY, evidence.stderr_tail.as_str()),
                        (BGJOB_DAEMON_EXIT_KEY, evidence.daemon_exit.as_str()),
                        (BGJOB_DAEMON_SIGNAL_KEY, evidence.daemon_signal.as_str()),
                        (BGJOB_STDOUT_TAIL_KEY, evidence.stdout_tail.as_str()),
                    ]));
                }
                BgjobRecoveryOutcome::Failed(reason) => {
                    let evidence = dead_daemon_evidence(&entry);
                    return Ok(retryable_recovery_rows(
                        parsed.max_wait_s,
                        &recovery_diag(&reason),
                        &evidence,
                    ));
                }
                BgjobRecoveryOutcome::Gone => {
                    // Another cleaner may have finished or a normal result
                    // may have appeared. Re-enter through the result read
                    // rather than publishing a terminal state.
                    thread::sleep(poll_sleep(parsed.poll_interval_s, deadline));
                    continue;
                }
                // Recovery remains unresolved, which only the deadline ends.
                BgjobRecoveryOutcome::Busy | BgjobRecoveryOutcome::Unverified(_) => {}
            }
        }
        if Instant::now() >= deadline {
            return Ok(wait_rows(parsed.max_wait_s));
        }
        thread::sleep(poll_sleep(parsed.poll_interval_s, deadline));
    }
}

fn missing_registry(
    tmpdir: &Path,
    result_path: &Path,
    registry: &Path,
    parsed: &WaitArguments,
    step: &str,
    deadline: Instant,
) -> Option<String> {
    if let Some(rows) = read_completed_result(tmpdir, result_path, step) {
        return Some(done_rows(&rows));
    }
    while startup_marker_live(tmpdir, step) {
        if Instant::now() >= deadline {
            return Some(wait_rows(parsed.max_wait_s));
        }
        thread::sleep(poll_sleep(parsed.poll_interval_s, deadline));
    }
    // The daemon drops its startup marker only after a durable successor
    // exists, so re-read both before reporting an unrecoverable daemon.
    if let Some(rows) = read_completed_result(tmpdir, result_path, step) {
        return Some(done_rows(&rows));
    }
    if read_entry(registry).is_some() {
        return None;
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

fn poll_sleep(poll_interval_s: f64, deadline: Instant) -> Duration {
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .as_secs_f64();
    Duration::from_secs_f64(poll_interval_s.min(remaining).max(MIN_POLL_SLEEP))
}

fn dead_daemon_evidence(entry: &RegistryEntry) -> DeadDaemonEvidence {
    let (daemon_exit, daemon_signal) = daemon_termination_evidence(entry);
    DeadDaemonEvidence {
        daemon_exit,
        daemon_signal,
        stdout_tail: child_log_tail(entry, &entry.stdout_log, "stdout log is unsafe"),
        stderr_tail: child_log_tail(entry, &entry.stderr_log, "stderr log is unsafe"),
    }
}

fn daemon_termination_evidence(entry: &RegistryEntry) -> (String, String) {
    let Ok(path) = daemon_status_path(&entry.tmpdir, &entry.step) else {
        return (String::new(), String::new());
    };
    let deadline = Instant::now() + DAEMON_STATUS_READ_GRACE;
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
                if pid == entry.daemon.pid && Instant::now() < deadline =>
            {
                thread::sleep(DAEMON_STATUS_READ_POLL);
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
}

/// The registered jobs whose tmpdir is `tmpdir` and which are not proven gone.
fn left_under(tmpdir: &Path, registry_root: &Path) -> Vec<(PathBuf, RegistryEntry)> {
    let target = fs::canonicalize(tmpdir).unwrap_or_else(|_| tmpdir.to_path_buf());
    let host = SystemProcessIdentityHost::new();
    iter_entries_at(registry_root)
        .into_iter()
        .filter_map(|(path, entry)| Some((path, entry?)))
        .filter(|(_, entry)| {
            fs::canonicalize(&entry.tmpdir).unwrap_or_else(|_| entry.tmpdir.clone()) == target
        })
        .filter(|(path, entry)| {
            !child_liveness(&host, entry).gone || job_groups(entry, path).may_survive(&host)
        })
        .collect()
}

/// Why the registry can't show every job of `tmpdir` (#9777): it is there but
/// can't be read, or a registration that may be of `tmpdir` can't be.
fn unread_under(tmpdir: &Path, registry_root: &Path) -> Option<String> {
    let unread = |path: &Path, why: &str| Some(format!("{}: {why}", path.display()));
    let entries = match fs::read_dir(registry_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => return unread(registry_root, &error.to_string()),
    };
    for entry in entries {
        let path = match entry {
            Ok(entry) => entry.path(),
            Err(error) => return unread(registry_root, &error.to_string()),
        };
        if path.extension().is_none_or(|extension| extension != "env") {
            continue;
        }
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_file() || read_entry(&path).is_some() => continue,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return unread(&path, &error.to_string()),
        }
        match fs::read_to_string(&path) {
            Ok(text) if names_elsewhere(&text, tmpdir) => {}
            Ok(_) => return unread(&path, "not a job's registration"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return unread(&path, &error.to_string()),
        }
    }
    None
}

/// Whether a registration that doesn't parse still says it is another
/// directory's than `tmpdir`: its `TMPDIR` row is whole and names one that is
/// there, or one that is gone, whose rows outlive it.
fn names_elsewhere(text: &str, tmpdir: &Path) -> bool {
    let named = text
        .split_inclusive('\n')
        .filter_map(|line| line.strip_suffix('\n'))
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .find_map(|line| line.strip_prefix("TMPDIR="))
        .map(Path::new)
        .filter(|named| named.is_absolute() && *named != tmpdir);
    match named.map(fs::canonicalize) {
        Some(Ok(named)) => {
            named.is_dir() && fs::canonicalize(tmpdir).is_ok_and(|tmpdir| tmpdir != named)
        }
        Some(Err(error)) => error.kind() == io::ErrorKind::NotFound,
        None => false,
    }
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
    let jobs = thread::scope(|scope| scope.spawn(|| left_under(tmpdir, registry_root)).join())
        .expect("the job probes")
        .into_iter()
        .map(|(_, entry)| (entry.step, entry.child.pid))
        .collect();
    (jobs, unread_under(tmpdir, registry_root))
}

/// Stop every registered job whose tmpdir is `tmpdir` and which is not proven
/// gone, by its registry entry alone, never by a name or a pattern: TERM to
/// the job's process group, then to a group it leaves behind, KILL to what is
/// left of them all `grace` after the first TERM.
/// The entries are read under `registry_root`.
///
/// The jobs are stopped side by side, so the whole stop waits at most
/// `grace` plus the group-absence check, however many jobs there are. A
/// job that ended before is left as it ended and named nowhere. Each other
/// job is named by its bgjob step, in registry order.
#[must_use]
pub fn stop_jobs_under(
    tmpdir: &Path,
    registry_root: &Path,
    grace: Duration,
    caller: &str,
    reason: &str,
) -> Vec<(String, JobStop)> {
    let running = left_under(tmpdir, registry_root);
    thread::scope(|scope| {
        let stops: Vec<_> = running
            .iter()
            .map(|(path, entry)| {
                scope.spawn(move || stop_entry(path, entry, grace, caller, reason))
            })
            .collect();
        running
            .iter()
            .zip(stops)
            .map(|((_, entry), stop)| {
                let outcome = stop.join().unwrap_or(JobStop::Unanswered(entry.child.pid));
                (entry.step.clone(), outcome)
            })
            .collect()
    })
}

/// Stop one registered job by its entry's child identity, logging each
/// signal in the job's kill log.
fn stop_entry(
    registry: &Path,
    entry: &RegistryEntry,
    grace: Duration,
    caller: &str,
    reason: &str,
) -> JobStop {
    let host = SystemProcessIdentityHost::new();
    let kill_log = entry.log_dir.join(format!("{}.kill.log.jsonl", entry.step));
    let mut job = job_groups(entry, registry);
    // A worker that could not be signaled is not absent below either.
    let _ = job.stop(
        &host,
        &JobStopRequest {
            log_path: Some(&kill_log),
            caller,
            reason,
            grace,
            until: None,
        },
        &mut || {},
    );
    if job.confirm_absent(&host, None).terminated {
        JobStop::Stopped
    } else {
        JobStop::Unanswered(job.survivor().unwrap_or(entry.child.pid))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CAFFEINATE_PATH, MIN_POLL_SLEEP, StartArguments, WaitArguments, build_spec,
        daemon_arguments, dead_rows, done_rows, finish_start, inherited_owner, one_line,
        open_verified_log, owner_from_rows, owner_rows, parse_start, parse_wait,
        parse_write_merge_result_env, poll_sleep, read_completed_result, read_merge_text,
        read_result, reap_entries, remove_result_residue, validate_worker_program_with_path,
        wait_once, wait_rows, wall_epoch, worker_command_for, write_result,
    };
    use larch_core::{
        BGJOB_ELAPSED_KEY, BGJOB_RC_KEY, BGJOB_WAIT_DEFAULT_CHUNK_S, BGJOB_WAIT_MAX_CHUNK_S,
        BgjobError, JobSpec, OwnerIdentity, ProcessBirthIdentity, ProcessIdentityHost as _,
        RecordedProcessIdentity, iter_entries_at, ordered_rows, render_rows,
        validate_merge_result_env, write_entry_at,
    };
    use larch_test_support::{
        FAKE_CHILD_PID, FAKE_DAEMON_PID,
        FakeProcess::{self, Live, Recycled, RecycledOnce, Unanswered},
        FakeProcessHost, fake_registry_entry,
    };
    use std::{
        env,
        ffi::{OsStr, OsString},
        fs,
        path::{Path, PathBuf},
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
    fn reap_keeps_and_reports_a_daemon_it_could_not_check() {
        let reap = |daemon| {
            let root = tempfile::tempdir().expect("job root");
            let (host, registry, row) = job_with_daemon(root.path(), daemon);
            let reaped = reap_entries(&host, iter_entries_at(&registry), None);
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
            reap_entries(&host, iter_entries_at(&registry), Some(Duration::ZERO)),
            (0, vec!["reap-time-limit".to_owned()])
        );
        assert!(row.exists() && host.signals().is_empty());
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
        // Too little is left for the time between a TERM and the KILL, so no
        // child is signaled, and the last row is not looked at.
        host.slow_probes(Duration::from_millis(700));
        let stop = "stop-time-limit".to_owned();
        assert_eq!(
            reap_entries(&host, iter_entries_at(&registry), Some(limit)),
            (
                0,
                vec![
                    stop.clone(),
                    stop.clone(),
                    stop,
                    "reap-time-limit".to_owned()
                ]
            )
        );
        assert_eq!((host.monotonic_now(), host.signals()), (limit, vec![]));

        // With time enough the first row's job is ended, and no other begun.
        let (host, ..) = job_with_daemon(root.path(), None);
        let (count, _) = reap_entries(&host, iter_entries_at(&registry), Some(limit));
        assert!(count > 0 && host.monotonic_now() <= limit);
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
            (poll_sleep(1.0, Instant::now()).as_secs_f64() - MIN_POLL_SLEEP).abs() < f64::EPSILON
        );
        assert_eq!(
            poll_sleep(0.5, Instant::now() + Duration::from_secs(30)),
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
