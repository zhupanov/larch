//! Tokio-backed execution for the closed external-process port.

#[cfg(unix)]
use crate::process_identity::OwnedProcessTree;
use crate::runtime::{Cancellation, ChildProcess, ChildWait, shutdown_child};
use crate::{
    SecureTempDir, TemporaryRoot,
    account_health::{confirm_login, is_inspection},
    accounts::{self, PreparedLaunch, PrivateRecord},
    atomic_write_utf8_in,
    filesystem::ConfinedPath,
    logging::JsonlJournal,
    open_confined_read,
};
#[cfg(unix)]
use larch_core::TerminateSignal;
use larch_core::{
    BusinessClock, ChildEnvironment, ExternalProcessRunner, ExternalProgram, HostUtilityProgram,
    JournalRecord, ProcessCancellation, ProcessError, ProcessErrorKind, ProcessEvent,
    ProcessEventKind, ProcessFuture, ProcessObserver, ProcessOutput, ProcessRequest, ProcessStatus,
    RunId, VendorProgram, account_vendor,
    accounts::{AccountCapability, Operator},
    env as larch_env,
};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Write},
    num::NonZeroUsize,
    path::Path,
    process::{ExitStatus, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
    task::{AbortHandle, JoinHandle},
    time,
};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;

impl ProcessCancellation for Cancellation {
    fn is_cancelled(&self) -> bool {
        self.is_cancelled()
    }

    fn cancelled(&self) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.cancelled())
    }
}

use std::future::Future;

/// Observation sink used when composition does not configure a process journal.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopProcessObserver;

impl ProcessObserver for NoopProcessObserver {
    fn observe(&self, _event: ProcessEvent) {}
}

/// Best-effort JSONL process observer. It records only closed labels and counts.
pub struct ProcessJournalObserver<Writer, Clock> {
    journal: Mutex<JsonlJournal<Writer>>,
    run_id: RunId,
    clock: Clock,
    dropped_records: AtomicUsize,
}

impl<Writer, Clock> ProcessJournalObserver<Writer, Clock>
where
    Writer: Write,
{
    /// Bind a run-scoped journal and its injected business clock.
    #[must_use]
    pub const fn new(writer: Writer, run_id: RunId, clock: Clock) -> Self {
        Self {
            journal: Mutex::new(JsonlJournal::new(writer)),
            run_id,
            clock,
            dropped_records: AtomicUsize::new(0),
        }
    }

    /// Return the number of records dropped after validation, locking, or I/O failure.
    #[must_use]
    pub fn dropped_records(&self) -> usize {
        self.dropped_records.load(Ordering::Relaxed)
    }
}

impl<Writer, Clock> ProcessObserver for ProcessJournalObserver<Writer, Clock>
where
    Writer: Write + Send,
    Clock: BusinessClock + Send + Sync,
{
    fn observe(&self, event: ProcessEvent) {
        let exit_code = event
            .exit_code()
            .map_or_else(|| "none".to_owned(), |code| code.to_string());
        let fields = [
            ("kind", event_kind(event.kind()).to_owned()),
            ("operation", event.operation().to_owned()),
            ("exit_code", exit_code),
            ("stdout_bytes", event.stdout_bytes().to_string()),
            ("stderr_bytes", event.stderr_bytes().to_string()),
        ];
        let record = JournalRecord::new(
            self.clock.now(),
            self.run_id.clone(),
            "external-process",
            fields.iter().map(|(key, value)| (*key, value.as_str())),
        );
        let written = record.ok().and_then(|record| {
            self.journal
                .lock()
                .ok()
                .and_then(|mut journal| journal.append(&record).ok())
        });
        if written.is_none() {
            self.dropped_records.fetch_add(1, Ordering::Relaxed);
        }
    }
}

const fn event_kind(kind: ProcessEventKind) -> &'static str {
    match kind {
        ProcessEventKind::Started => "started",
        ProcessEventKind::Exited => "exited",
        ProcessEventKind::Cancelled => "cancelled",
        ProcessEventKind::TimedOut => "timed-out",
        ProcessEventKind::Failed => "failed",
    }
}

/// Production process runner. The observer receives only bounded counts and closed labels.
pub struct TokioProcessRunner {
    observer: Arc<dyn ProcessObserver>,
}

/// Standard-input routing for a file-routed external process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProcessStdinRouting {
    /// Pass an immediate EOF to the child.
    Null,
    /// Keep the invoking process's standard input connected to the child.
    Inherit,
    /// Read the child's standard input from a confined regular file.
    File(ConfinedPath),
}

/// Standard-output and standard-error routing for a file-routed external process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProcessOutputRouting {
    /// Send both streams to one file, preserving their shared descriptor semantics.
    Combined(ConfinedPath),
    /// Send stdout and stderr to separate files.
    Separate {
        stdout: ConfinedPath,
        stderr: ConfinedPath,
    },
    /// Route each stream independently; an unset stream stays attached.
    Streams {
        stdout: Option<ConfinedPath>,
        stderr: Option<ConfinedPath>,
    },
    /// Leave both streams attached to the invoking process.
    Inherit,
}

/// File-descriptor routing for a process whose output must remain available while it runs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcessFileRouting {
    stdin: ProcessStdinRouting,
    output: ProcessOutputRouting,
}

impl ProcessFileRouting {
    /// Route combined stdout and stderr to `path` with a null standard input.
    #[must_use]
    pub const fn combined(path: ConfinedPath) -> Self {
        Self {
            stdin: ProcessStdinRouting::Null,
            output: ProcessOutputRouting::Combined(path),
        }
    }

    /// Route stdout and stderr to separate files with a null standard input.
    #[must_use]
    pub const fn separate(stdout: ConfinedPath, stderr: ConfinedPath) -> Self {
        Self {
            stdin: ProcessStdinRouting::Null,
            output: ProcessOutputRouting::Separate { stdout, stderr },
        }
    }

    /// Route each output stream independently with a null standard input.
    ///
    /// An unset stream stays attached to the invoking process, which keeps a
    /// launcher that only redirects one stream from silently swallowing the
    /// other.
    #[must_use]
    pub const fn streams(stdout: Option<ConfinedPath>, stderr: Option<ConfinedPath>) -> Self {
        Self {
            stdin: ProcessStdinRouting::Null,
            output: ProcessOutputRouting::Streams { stdout, stderr },
        }
    }

    /// Inherit both output streams with a null standard input.
    #[must_use]
    pub const fn inherit_output() -> Self {
        Self {
            stdin: ProcessStdinRouting::Null,
            output: ProcessOutputRouting::Inherit,
        }
    }

    /// Replace the standard-input routing.
    #[must_use]
    pub fn with_stdin(mut self, stdin: ProcessStdinRouting) -> Self {
        self.stdin = stdin;
        self
    }

    /// Return the configured standard-input routing.
    #[must_use]
    pub const fn stdin(&self) -> &ProcessStdinRouting {
        &self.stdin
    }

    /// Return the configured standard-output routing.
    #[must_use]
    pub const fn output(&self) -> &ProcessOutputRouting {
        &self.output
    }
}

impl TokioProcessRunner {
    /// Bind the structured process-observation sink.
    #[must_use]
    pub fn new(observer: Arc<dyn ProcessObserver>) -> Self {
        Self { observer }
    }

    fn observe(
        &self,
        kind: ProcessEventKind,
        request: &ProcessRequest,
        output: Option<&ProcessOutput>,
    ) {
        let (exit_code, stdout_bytes, stderr_bytes) = output.map_or((None, 0, 0), |output| {
            (
                output.status().code(),
                output.stdout().len(),
                output.stderr().len(),
            )
        });
        self.observer.observe(ProcessEvent::new(
            kind,
            request.program().operation(),
            exit_code,
            stdout_bytes,
            stderr_bytes,
        ));
    }

    async fn run_owned(
        &self,
        request: ProcessRequest,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<ProcessOutput, ProcessError> {
        if cancellation.is_cancelled() {
            self.observe(ProcessEventKind::Cancelled, &request, None);
            return Err(ProcessError::new(
                ProcessErrorKind::Cancelled,
                "external process cancelled before spawn",
                None,
            ));
        }
        let launch = self.admit(&request, cancellation).await?;
        self.run_prepared(request, &launch, cancellation).await
    }

    /// Decide the child's sign-in. Every spawn of a request passes here.
    async fn admit(
        &self,
        request: &ProcessRequest,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<PreparedLaunch, ProcessError> {
        let refuse = |why: String| {
            self.observe(ProcessEventKind::Failed, request, None);
            ProcessError::new(ProcessErrorKind::Spawn, why, None)
        };
        let mut launch = accounts::prepare_launch(request).map_err(refuse)?;
        if let (Some(vendor), Some(capability), Some(executable)) =
            (launch.vendor, &launch.capability, &launch.executable)
        {
            self.prove_store(request, vendor, capability, executable, cancellation)
                .await
                .map_err(|why| {
                    refuse(format!(
                        "the installed {vendor} can't be shown to keep this account's login apart: {why}; update {vendor}, then try again"
                    ))
                })?;
        }
        if let (Some(decision), ExternalProgram::Vendor(program)) =
            (launch.decision.take(), request.program())
            && !is_inspection(request, *program)
        {
            // The question itself passes here once more, and goes no deeper.
            Box::pin(confirm_login(self, decision, *program, cancellation))
                .await
                .map_err(refuse)?;
        }
        Ok(launch)
    }

    /// Prove, for each new or updated executable, that it reads its login
    /// from the file store of the home it is given. The check runs in empty
    /// homes, reaches no service and asks no model. The version is asked each
    /// time, since a launcher can stay as it is while what it starts changes.
    async fn prove_store(
        &self,
        request: &ProcessRequest,
        vendor: &str,
        capability: &AccountCapability,
        executable: &Path,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(), String> {
        let ExternalProgram::Vendor(program) = *request.program() else {
            return Ok(());
        };
        let identity = accounts::executable_identity(executable)
            .map_err(|_| "its executable can't be read".to_owned())?;
        let record = PrivateRecord::proved_store(vendor).map_err(|error| error.to_string())?;
        let check = StoreCheck {
            program,
            capability,
            executable,
        };
        let observed = self.version_apart(check, cancellation).await?;
        let proved = format!("{identity}\n{observed}");
        if record.proves(&proved) {
            return Ok(());
        }
        let refuse = |why: &str| format!("version {observed} {why}");
        let adapter = account_vendor(program);
        let mut readings = Vec::new();
        for with_sample in [true, false] {
            let printed = self
                .ask_apart(check, &capability.arguments, with_sample, cancellation)
                .await
                .map_err(|why| refuse(&why))?;
            readings.push(adapter.read_inspection(&printed));
        }
        if !AccountCapability::proved_by(&readings[0], &readings[1]) {
            return Err(refuse("did not use the file store it was given"));
        }
        // An update during the check proves nothing of what runs next.
        if self.version_apart(check, cancellation).await.as_ref() != Ok(&observed)
            || accounts::executable_identity(executable).ok().as_ref() != Some(&identity)
        {
            return Err(refuse("was updated during the check"));
        }
        record.write(&proved).map_err(|error| error.to_string())
    }

    /// The version a checked executable says it is, in an empty home.
    async fn version_apart(
        &self,
        check: StoreCheck<'_>,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<String, String> {
        let arguments = &check.capability.version_arguments;
        let printed = self
            .ask_apart(check, arguments, false, cancellation)
            .await?;
        shown_version(&printed).ok_or_else(|| "it does not say its version".to_owned())
    }

    /// What a checked executable prints for `arguments` in a new empty home,
    /// which holds the capability's sample login when `with_sample`.
    async fn ask_apart(
        &self,
        StoreCheck {
            program,
            capability,
            executable,
        }: StoreCheck<'_>,
        arguments: &[&'static str],
        with_sample: bool,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<String, String> {
        let root =
            TemporaryRoot::resolve(Some(&env::temp_dir())).map_err(|error| error.to_string())?;
        let home = SecureTempDir::create(&root, "larch-account-check-")
            .map_err(|error| error.to_string())?;
        if with_sample {
            let sample = home.path().join(capability.sample_path);
            if let Some(parent) = sample.parent() {
                root.ensure_directory(parent)
                    .map_err(|error| error.to_string())?;
            }
            atomic_write_utf8_in(&root, &sample, &capability.sample, true, 0o600)
                .map_err(|error| error.to_string())?;
        }
        let check = ProcessRequest::new(
            ExternalProgram::Vendor(program),
            arguments.iter().copied(),
            home.path().to_path_buf(),
            capability.timeout,
            Duration::from_secs(1),
            NonZeroUsize::new(64 * 1024).unwrap_or(NonZeroUsize::MIN),
        )
        .map_err(|error| error.to_string())?
        .with_environment(ChildEnvironment::NoOpenBrowser, "1");
        let operator = Operator {
            home: home.path(),
            variable: &|_| None,
            is_file: &|_| false,
        };
        let launch = PreparedLaunch {
            set: account_vendor(program).managed_environment(home.path(), operator),
            executable: Some(executable.to_path_buf()),
            ..PreparedLaunch::default()
        };
        let output = self
            .run_prepared(check, &launch, cancellation)
            .await
            .map_err(|error| error.to_string())?;
        Ok(String::from_utf8_lossy(output.stdout()).into_owned())
    }

    async fn run_prepared(
        &self,
        request: ProcessRequest,
        launch: &PreparedLaunch,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<ProcessOutput, ProcessError> {
        self.observe(ProcessEventKind::Started, &request, None);
        let mut child = match spawn_child(&request, launch) {
            Ok(child) => child,
            Err(error) => {
                self.observe(ProcessEventKind::Failed, &request, None);
                return Err(process_io_error(
                    ProcessErrorKind::Spawn,
                    "cannot spawn external process",
                    &error,
                ));
            }
        };
        let deadline = time::Instant::now() + request.timeout();
        let streams = match Captures::start(&mut child, &request) {
            Ok(streams) => streams,
            Err(error) => {
                let cleanup = shutdown_child(&mut child, request.shutdown_grace()).await;
                self.observe(ProcessEventKind::Failed, &request, None);
                return cleanup.map_or_else(
                    |cleanup_error| {
                        Err(process_io_error(
                            ProcessErrorKind::Termination,
                            "cannot clean up external process after pipe setup failure",
                            &cleanup_error,
                        ))
                    },
                    |_status| Err(error),
                );
            }
        };
        let wait = wait_for_child(&mut child, &request, cancellation).await;
        let (status, mut interrupted) = match wait {
            Ok(result) => result,
            Err(error) => {
                streams.abort().await;
                self.observe(ProcessEventKind::Failed, &request, None);
                return Err(error);
            }
        };
        // Reap before draining, so a left-behind process that holds a pipe
        // cannot keep the call open; the capture tasks keep what it wrote.
        if interrupted.is_none() && request.reaps_group_on_exit() {
            reap_left_behind(&mut child, request.shutdown_grace()).await;
        }
        let (finished, cut_off) = finish_streams(&mut child, streams, &request, deadline).await;
        if cut_off {
            interrupted = interrupted.or(Some(ProcessErrorKind::TimedOut));
        }
        let captured_pair = match finished {
            Ok(captured) => captured,
            Err(error) => {
                let event = if cut_off {
                    ProcessEventKind::TimedOut
                } else {
                    ProcessEventKind::Failed
                };
                self.observe(event, &request, None);
                return Err(error);
            }
        };
        let output = ProcessOutput::new(
            ProcessStatus::new(status.success(), status.code()),
            captured_pair.stdout.bytes,
            captured_pair.stderr.bytes,
            captured_pair.stdout.truncated,
            captured_pair.stderr.truncated,
        );
        if let Some(kind) = interrupted {
            let event = match kind {
                ProcessErrorKind::Cancelled => ProcessEventKind::Cancelled,
                ProcessErrorKind::TimedOut => ProcessEventKind::TimedOut,
                _ => ProcessEventKind::Failed,
            };
            self.observe(event, &request, Some(&output));
            return Err(ProcessError::new(
                kind,
                interruption_message(kind),
                Some(output),
            ));
        }
        self.observe(ProcessEventKind::Exited, &request, Some(&output));
        Ok(output)
    }

    async fn run_with_files_owned(
        &self,
        request: ProcessRequest,
        cancellation: &dyn ProcessCancellation,
        routing: ProcessFileRouting,
    ) -> Result<ProcessOutput, ProcessError> {
        if cancellation.is_cancelled() {
            self.observe(ProcessEventKind::Cancelled, &request, None);
            return Err(ProcessError::new(
                ProcessErrorKind::Cancelled,
                "external process cancelled before spawn",
                None,
            ));
        }
        let launch = self.admit(&request, cancellation).await?;
        self.observe(ProcessEventKind::Started, &request, None);
        let mut child = match spawn_child_with_files(&request, &launch, &routing) {
            Ok(child) => child,
            Err(error) => {
                self.observe(ProcessEventKind::Failed, &request, None);
                return Err(process_io_error(
                    ProcessErrorKind::Spawn,
                    "cannot spawn external process",
                    &error,
                ));
            }
        };
        let (status, interrupted) = match wait_for_child(&mut child, &request, cancellation).await {
            Ok(result) => result,
            Err(error) => {
                self.observe(ProcessEventKind::Failed, &request, None);
                return Err(error);
            }
        };
        if interrupted.is_none() && request.reaps_group_on_exit() {
            reap_left_behind(&mut child, request.shutdown_grace()).await;
        }
        // File-routed output deliberately remains on disk. Keeping it out of this
        // bounded in-memory carrier lets policy watchers inspect long-running
        // streams without reopening an arbitrary spawn path.
        let output = ProcessOutput::new(
            ProcessStatus::new(status.success(), status.code()),
            Vec::new(),
            Vec::new(),
            false,
            false,
        );
        if let Some(kind) = interrupted {
            let event = match kind {
                ProcessErrorKind::Cancelled => ProcessEventKind::Cancelled,
                ProcessErrorKind::TimedOut => ProcessEventKind::TimedOut,
                _ => ProcessEventKind::Failed,
            };
            self.observe(event, &request, Some(&output));
            return Err(ProcessError::new(
                kind,
                interruption_message(kind),
                Some(output),
            ));
        }
        self.observe(ProcessEventKind::Exited, &request, Some(&output));
        Ok(output)
    }

    /// Run a typed process with its streams routed directly to files or inherited
    /// descriptors.
    ///
    /// The normal bounded [`ExternalProcessRunner`] surface remains the default.
    /// This narrow variant exists for vendor launchers that need a durable stream
    /// while the child is still alive, such as a bounded policy-rejection watcher.
    pub fn run_with_files<'a>(
        &'a self,
        request: ProcessRequest,
        cancellation: &'a dyn ProcessCancellation,
        routing: ProcessFileRouting,
    ) -> ProcessFuture<'a> {
        Box::pin(self.run_with_files_owned(request, cancellation, routing))
    }
}

impl Default for TokioProcessRunner {
    fn default() -> Self {
        Self::new(Arc::new(NoopProcessObserver))
    }
}

/// Result of the bounded host open-file probe used by Git index-lock recovery.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenFileHolderStatus {
    Held,
    Absent,
    Unverifiable,
}

/// Read the command name of one process identifier for an audit record.
///
/// Whitespace runs collapse to `_` so the name stays one field in a
/// space-separated record. Returns `None` when the probe fails or the process is
/// gone, which callers render as the unknown marker rather than failing.
pub async fn probe_process_command_name<R: ExternalProcessRunner>(
    runner: &R,
    process_id: u32,
    working_directory: &Path,
    cancellation: &dyn ProcessCancellation,
) -> Option<String> {
    let request = ProcessRequest::new(
        ExternalProgram::HostUtility(HostUtilityProgram::Ps),
        [
            OsString::from("-o"),
            OsString::from("comm="),
            OsString::from("-p"),
            OsString::from(process_id.to_string()),
        ],
        working_directory.to_path_buf(),
        Duration::from_secs(3),
        Duration::from_secs(1),
        NonZeroUsize::new(16 * 1024).unwrap_or(NonZeroUsize::MIN),
    )
    .ok()?;
    let output = runner.run(request, cancellation).await.ok()?;
    let name = std::str::from_utf8(output.stdout())
        .ok()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("_");
    (!name.is_empty()).then_some(name)
}

/// Determine whether another process has one absolute file path open.
pub async fn probe_open_file_holder<R: ExternalProcessRunner>(
    runner: &R,
    path: &Path,
    working_directory: &Path,
    cancellation: &dyn ProcessCancellation,
) -> OpenFileHolderStatus {
    if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
        return OpenFileHolderStatus::Unverifiable;
    }
    let request = ProcessRequest::new(
        ExternalProgram::HostUtility(HostUtilityProgram::Lsof),
        [OsString::from("-t"), OsString::from("--"), path.into()],
        working_directory.to_path_buf(),
        Duration::from_secs(3),
        Duration::from_secs(1),
        NonZeroUsize::new(16 * 1024).unwrap_or(NonZeroUsize::MIN),
    );
    let Ok(request) = request else {
        return OpenFileHolderStatus::Unverifiable;
    };
    let Ok(output) = runner.run(request, cancellation).await else {
        return OpenFileHolderStatus::Unverifiable;
    };
    if !output.status().success() {
        return if output.stdout().is_empty() && output.stderr().is_empty() {
            OpenFileHolderStatus::Absent
        } else {
            OpenFileHolderStatus::Unverifiable
        };
    }
    let current = std::process::id();
    let mut saw_pid = false;
    for line in output.stdout().split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let Ok(text) = std::str::from_utf8(line) else {
            return OpenFileHolderStatus::Unverifiable;
        };
        let Ok(pid) = text.parse::<u32>() else {
            return OpenFileHolderStatus::Unverifiable;
        };
        saw_pid = true;
        if pid != current {
            return OpenFileHolderStatus::Held;
        }
    }
    if saw_pid {
        OpenFileHolderStatus::Absent
    } else {
        OpenFileHolderStatus::Unverifiable
    }
}

/// The working directory of every other process this account can see, read
/// from `/proc` where it exists and from `lsof -d cwd` otherwise. `None` when
/// they cannot be read, so a caller that deletes fails closed.
///
/// A failed lsof scan is tried once more, because a loaded host can make one
/// scan fail.
pub async fn probe_working_directories<R: ExternalProcessRunner>(
    runner: &R,
    working_directory: &Path,
    cancellation: &dyn ProcessCancellation,
) -> Option<Vec<std::path::PathBuf>> {
    if Path::new("/proc/self/cwd").exists() {
        return procfs_working_directories();
    }
    lsof_working_directories(runner, working_directory, cancellation).await
}

/// The working directories from `lsof -d cwd`, with one retry after a failed
/// scan.
async fn lsof_working_directories<R: ExternalProcessRunner>(
    runner: &R,
    working_directory: &Path,
    cancellation: &dyn ProcessCancellation,
) -> Option<Vec<std::path::PathBuf>> {
    let request = ProcessRequest::new(
        ExternalProgram::HostUtility(HostUtilityProgram::Lsof),
        ["-n", "-P", "-w", "-d", "cwd", "-F", "pn"].map(OsString::from),
        working_directory.to_path_buf(),
        Duration::from_secs(20),
        Duration::from_secs(1),
        NonZeroUsize::new(16 * 1024 * 1024).unwrap_or(NonZeroUsize::MIN),
    )
    .ok()?;
    for _ in 0..2 {
        if cancellation.is_cancelled() {
            return None;
        }
        if let Ok(output) = runner.run(request.clone(), cancellation).await
            && let Some(paths) = lsof_output_working_directories(&output)
        {
            return Some(paths);
        }
    }
    None
}

/// The working directories in one finished lsof scan. macOS lsof can exit
/// non-zero after a complete listing, for example when a process exits
/// mid-scan, so an exit code counts only when no record parses. A scan killed
/// by a signal or cut short by the capture limit never counts.
fn lsof_output_working_directories(output: &ProcessOutput) -> Option<Vec<std::path::PathBuf>> {
    if output.stdout_truncated() || output.status().code().is_none() {
        return None;
    }
    parse_lsof_working_directories(output.stdout(), std::process::id())
}

/// Parse `lsof -F pn` records: a `p<pid>` line, then `n<path>` lines.
fn parse_lsof_working_directories(stdout: &[u8], own: u32) -> Option<Vec<std::path::PathBuf>> {
    let mut paths = Vec::new();
    let mut pid = None;
    for line in stdout.split(|byte| *byte == b'\n') {
        match line.split_first() {
            Some((b'p', rest)) => pid = Some(std::str::from_utf8(rest).ok()?.parse::<u32>().ok()?),
            Some((b'n', rest)) if pid.is_some_and(|pid| pid != own) => {
                paths.push(std::path::PathBuf::from(
                    String::from_utf8_lossy(rest).into_owned(),
                ));
            }
            _ => {}
        }
    }
    pid.map(|_| paths)
}

/// Read `/proc/<pid>/cwd` of every other process. A process that exited, or
/// one of another account (permission denied), is skipped.
fn procfs_working_directories() -> Option<Vec<std::path::PathBuf>> {
    let own = std::process::id().to_string();
    let mut paths = Vec::new();
    for entry in std::fs::read_dir("/proc").ok()? {
        let name = entry.ok()?.file_name();
        let name = name.to_string_lossy();
        if name == own || !name.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        match std::fs::read_link(format!("/proc/{name}/cwd")) {
            Ok(path) => paths.push(path),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) => {}
            Err(_) => return None,
        }
    }
    Some(paths)
}

impl ExternalProcessRunner for TokioProcessRunner {
    fn run<'a>(
        &'a self,
        request: ProcessRequest,
        cancellation: &'a dyn ProcessCancellation,
    ) -> ProcessFuture<'a> {
        Box::pin(self.run_owned(request, cancellation))
    }
}

/// One executable whose credential store is checked.
#[derive(Clone, Copy)]
struct StoreCheck<'a> {
    program: VendorProgram,
    capability: &'a AccountCapability,
    executable: &'a Path,
}

/// The version an executable printed, short and plain enough for a message.
fn shown_version(printed: &str) -> Option<String> {
    let line = printed
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    Some(
        line.chars()
            .filter(|character| character.is_ascii_graphic() || *character == ' ')
            .take(64)
            .collect::<String>(),
    )
    .filter(|version| !version.is_empty())
}

fn spawn_child(request: &ProcessRequest, launch: &PreparedLaunch) -> io::Result<OwnedChild> {
    let mut command = Command::new(launched_executable(request, launch));
    let mut arguments: Vec<OsString> = launched_arguments(request, launch).to_vec();
    request.program().append_fixed_arguments(&mut arguments);
    command
        .args(arguments)
        .current_dir(request.working_directory())
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    copy_allowed_environment(&mut command, request);
    apply_account(&mut command, launch);
    #[cfg(unix)]
    command.process_group(0);
    let child = command.spawn()?; // lint-subprocess-via-runner: ok shared process runner is the sole product owner
    OwnedChild::new(child)
}

fn spawn_child_with_files(
    request: &ProcessRequest,
    launch: &PreparedLaunch,
    routing: &ProcessFileRouting,
) -> io::Result<OwnedChild> {
    let mut command = Command::new(launched_executable(request, launch));
    let mut arguments: Vec<OsString> = launched_arguments(request, launch).to_vec();
    request.program().append_fixed_arguments(&mut arguments);
    command
        .args(arguments)
        .current_dir(request.working_directory())
        .env_clear()
        .stdin(input_stdio(routing.stdin())?)
        .kill_on_drop(true);
    let (stdout, stderr) = output_stdio(routing.output())?;
    command.stdout(stdout).stderr(stderr);
    copy_allowed_environment(&mut command, request);
    apply_account(&mut command, launch);
    #[cfg(unix)]
    command.process_group(0);
    let child = command.spawn()?; // lint-subprocess-via-runner: ok shared process runner is the sole product owner
    OwnedChild::new(child)
}

/// Spawn one `cargo` call of the release build, as the leader of its own
/// process group.
///
/// [`ProcessRequest`] cannot carry it: it takes only typed
/// [`ChildEnvironment`] names and closed programs, while this build passes
/// free-form names and sends its output to stderr.
/// [`crate::runtime::shutdown_child`] stops the returned child with every
/// process below it.
///
/// # Errors
///
/// Returns an operating-system error when `cargo` cannot start.
pub fn spawn_release_cargo(
    directory: &Path,
    arguments: &[&str],
    environment: &[(OsString, OsString)],
) -> io::Result<impl ChildProcess<Exit = ExitStatus> + 'static> {
    let mut command = Command::new("cargo");
    command
        .args(arguments)
        .current_dir(directory)
        .env_clear()
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(io::stderr())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let child = command.spawn()?; // lint-subprocess-via-runner: ok shared process runner is the sole product owner
    OwnedChild::new(child)
}

fn input_stdio(routing: &ProcessStdinRouting) -> io::Result<Stdio> {
    match routing {
        ProcessStdinRouting::Null => Ok(Stdio::null()),
        ProcessStdinRouting::Inherit => Ok(Stdio::inherit()),
        ProcessStdinRouting::File(path) => open_confined_read(path)
            .map(Stdio::from)
            .map_err(|error| io::Error::other(error.to_string())),
    }
}

fn output_stdio(routing: &ProcessOutputRouting) -> io::Result<(Stdio, Stdio)> {
    match routing {
        ProcessOutputRouting::Combined(path) => {
            let output = open_output_file(path)?;
            let stderr = output.try_clone()?;
            Ok((Stdio::from(output), Stdio::from(stderr)))
        }
        ProcessOutputRouting::Separate { stdout, stderr } => Ok((
            Stdio::from(open_output_file(stdout)?),
            Stdio::from(open_output_file(stderr)?),
        )),
        ProcessOutputRouting::Streams { stdout, stderr } => Ok((
            optional_output_stdio(stdout.as_ref())?,
            optional_output_stdio(stderr.as_ref())?,
        )),
        ProcessOutputRouting::Inherit => Ok((Stdio::inherit(), Stdio::inherit())),
    }
}

fn optional_output_stdio(path: Option<&ConfinedPath>) -> io::Result<Stdio> {
    path.map_or_else(
        || Ok(Stdio::inherit()),
        |path| open_output_file(path).map(Stdio::from),
    )
}

fn open_output_file(path: &ConfinedPath) -> io::Result<File> {
    path.revalidate()
        .map_err(|error| io::Error::other(error.to_string()))?;
    let mut options = File::options();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    options.mode(0o600).custom_flags(nix::libc::O_NOFOLLOW);
    options.open(path.path())
}

fn copy_allowed_environment(command: &mut Command, request: &ProcessRequest) {
    if !request.has_given_environment_only() {
        inherit_environment(command, request);
    }
    for (key, value) in request.environment() {
        command.env(key.name(), value);
    }
}

fn launched_executable<'a>(request: &'a ProcessRequest, launch: &'a PreparedLaunch) -> &'a OsStr {
    launch
        .executable
        .as_deref()
        .map_or_else(|| request.program().executable(), Path::as_os_str)
}

fn launched_arguments<'a>(request: &'a ProcessRequest, launch: &PreparedLaunch) -> &'a [OsString] {
    &request.arguments()[usize::from(launch.skip_first_argument)..]
}

/// The account's variables come last, so no launcher's own can stand.
fn apply_account(command: &mut Command, launch: &PreparedLaunch) {
    for name in &launch.remove {
        command.env_remove(name);
    }
    for (name, value) in &launch.set {
        command.env(name, value);
    }
}

fn inherit_environment(command: &mut Command, request: &ProcessRequest) {
    for key in ChildEnvironment::production() {
        if let Some(value) = env::var_os(key.name()) {
            command.env(key.name(), value);
        }
    }
    // Credential CLIs keep only their configuration selectors. glab reads
    // GITLAB_TOKEN, GITLAB_ACCESS_TOKEN, and OAUTH_TOKEN before its own login, and
    // the cleared environment keeps them out so only the glab login answers.
    let config_selectors: &[(ChildEnvironment, &str)] = match request.program() {
        ExternalProgram::GitHub(_) => &[
            (ChildEnvironment::GhConfigDir, larch_env::GH_CONFIG_DIR),
            (ChildEnvironment::XdgConfigHome, larch_env::XDG_CONFIG_HOME),
        ],
        ExternalProgram::GitLab(_) => &[
            (ChildEnvironment::GlabConfigDir, larch_env::GLAB_CONFIG_DIR),
            (ChildEnvironment::XdgConfigHome, larch_env::XDG_CONFIG_HOME),
        ],
        _ => &[],
    };
    for (key, name) in config_selectors {
        if let Some(value) = env::var_os(name) {
            command.env(key.name(), value);
        }
    }
}

struct OwnedChild {
    child: Child,
    #[cfg(unix)]
    process_tree: OwnedProcessTree,
}

impl OwnedChild {
    fn new(child: Child) -> io::Result<Self> {
        #[cfg(unix)]
        let process_id = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .ok_or_else(|| io::Error::other("spawned child has no process group identity"))?;
        Ok(Self {
            child,
            #[cfg(unix)]
            process_tree: OwnedProcessTree::new(process_id),
        })
    }

    const fn stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    const fn stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    const fn stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr.take()
    }
}

impl ChildProcess for OwnedChild {
    type Exit = ExitStatus;

    fn request_shutdown(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        let result = self.process_tree.signal(TerminateSignal::Term);
        #[cfg(not(unix))]
        let result = self.child.start_kill();
        result
    }

    fn force_kill(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        let result = self.process_tree.signal(TerminateSignal::Kill);
        #[cfg(not(unix))]
        let result = self.child.start_kill();
        result
    }

    fn wait(&mut self) -> ChildWait<'_, Self::Exit> {
        Box::pin(self.child.wait())
    }
}

async fn wait_for_child(
    child: &mut OwnedChild,
    request: &ProcessRequest,
    cancellation: &dyn ProcessCancellation,
) -> Result<(ExitStatus, Option<ProcessErrorKind>), ProcessError> {
    enum WaitResult {
        Exited(io::Result<ExitStatus>),
        Interrupted(ProcessErrorKind),
    }
    let result = tokio::select! {
        biased;
        () = cancellation.cancelled() => WaitResult::Interrupted(ProcessErrorKind::Cancelled),
        () = time::sleep(request.timeout()) => WaitResult::Interrupted(ProcessErrorKind::TimedOut),
        status = child.wait() => WaitResult::Exited(status),
    };
    match result {
        WaitResult::Exited(Ok(status)) => Ok((status, None)),
        WaitResult::Exited(Err(wait_error)) => {
            shutdown_child(child, request.shutdown_grace())
                .await
                .map_err(|cleanup_error| {
                    process_io_error(
                        ProcessErrorKind::Termination,
                        "cannot clean up external process after wait failure",
                        &cleanup_error,
                    )
                })?;
            Err(process_io_error(
                ProcessErrorKind::Wait,
                "cannot wait for external process",
                &wait_error,
            ))
        }
        WaitResult::Interrupted(kind) => shutdown_child(child, request.shutdown_grace())
            .await
            .map(|status| (status, Some(kind)))
            .map_err(|error| {
                process_io_error(
                    ProcessErrorKind::Termination,
                    "cannot terminate external process group",
                    &error,
                )
            }),
    }
}

struct CapturedStream {
    bytes: Vec<u8>,
    truncated: bool,
}

struct CapturedPair {
    stdout: CapturedStream,
    stderr: CapturedStream,
}

struct Captures {
    stdin: JoinHandle<io::Result<()>>,
    stdout: JoinHandle<io::Result<CapturedStream>>,
    stderr: JoinHandle<io::Result<CapturedStream>>,
}

impl Captures {
    fn start(child: &mut OwnedChild, request: &ProcessRequest) -> Result<Self, ProcessError> {
        let stdin = child.stdin().ok_or_else(|| missing_pipe("stdin"))?;
        let stdout = child.stdout().ok_or_else(|| missing_pipe("stdout"))?;
        let stderr = child.stderr().ok_or_else(|| missing_pipe("stderr"))?;
        let input = request.stdin().to_vec();
        let open = request.stdin_open();
        let limit = request.output_limit().get();
        Ok(Self {
            stdin: tokio::spawn(write_input(stdin, input, open)),
            stdout: tokio::spawn(capture_stream(stdout, limit)),
            stderr: tokio::spawn(capture_stream(stderr, limit)),
        })
    }

    async fn finish(self) -> Result<CapturedPair, ProcessError> {
        join_input(self.stdin).await?;
        let stdout = join_capture(self.stdout, "stdout").await?;
        let stderr = join_capture(self.stderr, "stderr").await?;
        Ok(CapturedPair { stdout, stderr })
    }

    async fn abort(self) {
        self.stdin.abort();
        self.stdout.abort();
        self.stderr.abort();
        let _results = tokio::join!(self.stdin, self.stdout, self.stderr);
    }

    fn abort_handles(&self) -> [AbortHandle; 3] {
        [
            self.stdin.abort_handle(),
            self.stdout.abort_handle(),
            self.stderr.abort_handle(),
        ]
    }
}

/// Wait for the child's pipes to close, at most until `deadline`.
///
/// A process the leader left behind can hold a pipe open after the leader
/// exits, so the deadline bounds this wait too. Past it the leader's process
/// group, which lives while any member does, gets TERM, then KILL after the
/// grace. Pipes still open after one more grace are abandoned. The flag says
/// whether the deadline cut the wait off.
async fn finish_streams(
    child: &mut OwnedChild,
    streams: Captures,
    request: &ProcessRequest,
    deadline: time::Instant,
) -> (Result<CapturedPair, ProcessError>, bool) {
    let aborts = streams.abort_handles();
    let finish = streams.finish();
    tokio::pin!(finish);
    if let Ok(finished) = time::timeout_at(deadline, &mut finish).await {
        return (finished, false);
    }
    // Signals are best effort: the bounded waits below decide the outcome.
    let _term = child.request_shutdown();
    let graceful = time::timeout(request.shutdown_grace(), &mut finish).await;
    let _kill = child.force_kill();
    if let Ok(finished) = graceful {
        return (finished, true);
    }
    if let Ok(finished) = time::timeout(request.shutdown_grace(), &mut finish).await {
        return (finished, true);
    }
    for abort in aborts {
        abort.abort();
    }
    (
        Err(ProcessError::new(
            ProcessErrorKind::TimedOut,
            interruption_message(ProcessErrorKind::TimedOut),
            None,
        )),
        true,
    )
}

/// How often [`reap_left_behind`] checks whether the group has emptied.
#[cfg(unix)]
const REAP_POLL: Duration = Duration::from_millis(20);

/// End what a normally exited leader left in its process group: TERM, up to
/// `grace` for the group to empty, then KILL. Best effort, like the cleanup
/// in [`finish_streams`].
async fn reap_left_behind(child: &mut OwnedChild, grace: Duration) {
    #[cfg(unix)]
    {
        if !child.process_tree.root_group_exists() {
            return;
        }
        let _term = child.request_shutdown();
        let deadline = time::Instant::now() + grace;
        while child.process_tree.root_group_exists() && time::Instant::now() < deadline {
            time::sleep(REAP_POLL).await;
        }
        // Once the group has emptied its number is free for reuse, so KILL
        // only a group that still exists.
        if child.process_tree.root_group_exists() {
            let _kill = child.force_kill();
        }
    }
    #[cfg(not(unix))]
    let _unused = (child, grace);
}

async fn write_input(mut stdin: ChildStdin, input: Vec<u8>, open: Duration) -> io::Result<()> {
    stdin.write_all(&input).await?;
    if !open.is_zero() {
        tokio::time::sleep(open).await;
    }
    stdin.shutdown().await
}

async fn capture_stream(
    mut stream: impl AsyncRead + Unpin,
    limit: usize,
) -> io::Result<CapturedStream> {
    let mut bytes = Vec::with_capacity(limit.min(8 * 1024));
    let mut buffer = [0_u8; 8 * 1024];
    let mut truncated = false;
    loop {
        let read = stream.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        let remaining = limit.saturating_sub(bytes.len());
        let keep = read.min(remaining);
        bytes.extend_from_slice(&buffer[..keep]);
        truncated |= keep != read;
    }
    Ok(CapturedStream { bytes, truncated })
}

async fn join_input(handle: JoinHandle<io::Result<()>>) -> Result<(), ProcessError> {
    handle
        .await
        .map_err(|error| {
            ProcessError::new(
                ProcessErrorKind::Input,
                format!("external process stdin task failed: {error}"),
                None,
            )
        })?
        .map_err(|error| {
            process_io_error(
                ProcessErrorKind::Input,
                "cannot write external process stdin",
                &error,
            )
        })
}

async fn join_capture(
    handle: JoinHandle<io::Result<CapturedStream>>,
    stream: &str,
) -> Result<CapturedStream, ProcessError> {
    handle
        .await
        .map_err(|error| {
            ProcessError::new(
                ProcessErrorKind::Capture,
                format!("external process {stream} task failed: {error}"),
                None,
            )
        })?
        .map_err(|error| {
            process_io_error(
                ProcessErrorKind::Capture,
                &format!("cannot capture external process {stream}"),
                &error,
            )
        })
}

fn missing_pipe(stream: &str) -> ProcessError {
    ProcessError::new(
        ProcessErrorKind::Spawn,
        format!("external process {stream} pipe is unavailable"),
        None,
    )
}

fn process_io_error(kind: ProcessErrorKind, context: &str, error: &io::Error) -> ProcessError {
    ProcessError::new(kind, format!("{context}: {error}"), None)
}

const fn interruption_message(kind: ProcessErrorKind) -> &'static str {
    match kind {
        ProcessErrorKind::Cancelled => "external process cancelled",
        ProcessErrorKind::TimedOut => "external process timed out",
        _ => "external process failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::LarchRuntime;
    use larch_core::{
        ExternalProgram, GitCliOperation, GitHubCliOperation, GitLabCliOperation,
        HostUtilityProgram, ProcessRequest, ProcessRequestError, ScannerProgram, VendorProgram,
    };
    use larch_test_support::{FakeProcessRunner, NeverCancelled, ProcessOutputBuilder, TestClock};
    use std::{
        num::NonZeroUsize,
        sync::Mutex,
        time::{Duration, SystemTime},
    };

    #[derive(Default)]
    struct RecordingObserver(Mutex<Vec<ProcessEvent>>);

    impl ProcessObserver for RecordingObserver {
        fn observe(&self, event: ProcessEvent) {
            self.0.lock().expect("observer lock").push(event);
        }
    }

    fn request(limit: usize) -> Result<ProcessRequest, ProcessRequestError> {
        ProcessRequest::new(
            ExternalProgram::Git(GitCliOperation::Version),
            std::iter::empty::<&str>(),
            std::env::current_dir().expect("cwd"),
            Duration::from_secs(5),
            Duration::from_millis(10),
            NonZeroUsize::new(limit).expect("non-zero limit"),
        )
    }

    #[test]
    fn captures_approved_git_output_and_structured_observations() {
        let runtime = LarchRuntime::new().expect("runtime");
        let observer = Arc::new(RecordingObserver::default());
        let runner = TokioProcessRunner::new(observer.clone());
        let output = runtime
            .block_on(runner.run(request(4096).expect("request"), &Cancellation::new()))
            .expect("Git version should run");

        assert!(output.status().success());
        assert!(String::from_utf8_lossy(output.stdout()).starts_with("git version "));
        assert_eq!(output.stderr(), [] as [u8; 0]);
        let event_kinds = {
            let events = observer.0.lock().expect("observer lock");
            (
                events.first().map(|event| event.kind()),
                events.last().map(|event| event.kind()),
            )
        };
        assert_eq!(event_kinds.0, Some(ProcessEventKind::Started));
        assert_eq!(event_kinds.1, Some(ProcessEventKind::Exited));
    }

    #[test]
    fn cancellation_before_spawn_does_not_launch_the_child() {
        let runtime = LarchRuntime::new().expect("runtime");
        let cancellation = Cancellation::new();
        cancellation.cancel();
        let error = runtime
            .block_on(
                TokioProcessRunner::default().run(request(1024).expect("request"), &cancellation),
            )
            .expect_err("cancelled request should fail");
        assert_eq!(error.kind(), ProcessErrorKind::Cancelled);
        assert!(error.output().is_none());
    }

    #[test]
    fn output_capture_is_bounded_while_the_pipe_is_fully_drained() {
        let runtime = LarchRuntime::new().expect("runtime");
        let output = runtime
            .block_on(
                TokioProcessRunner::default()
                    .run(request(4).expect("request"), &Cancellation::new()),
            )
            .expect("Git version should exit");
        assert_eq!(output.stdout().len(), 4);
        assert!(output.stdout_truncated());
    }

    #[test]
    fn executable_allowlist_contains_only_approved_typed_processes() {
        let allowed = [
            ExternalProgram::Vendor(VendorProgram::Claude),
            ExternalProgram::Vendor(VendorProgram::Codex),
            ExternalProgram::Vendor(VendorProgram::Cursor),
            ExternalProgram::Scanner(ScannerProgram::gitleaks("/tmp/gitleaks")),
            ExternalProgram::Git(GitCliOperation::Version),
            ExternalProgram::GitHub(GitHubCliOperation::AuthToken),
            ExternalProgram::GitLab(GitLabCliOperation::ConfigGetToken),
            ExternalProgram::HostUtility(HostUtilityProgram::Lsof),
        ];
        assert_eq!(allowed.len(), 8);
        assert!(allowed.iter().all(|program| !program.reason().is_empty()));
        assert!(
            allowed
                .iter()
                .any(|program| matches!(program.executable().to_str(), Some("gh")))
        );
        assert!(
            !allowed
                .iter()
                .any(|program| matches!(program.executable().to_str(), Some("gcloud")))
        );
        let inherited: Vec<&str> = ChildEnvironment::production()
            .map(ChildEnvironment::name)
            .collect();
        assert!(!inherited.contains(&"LARCH_GH_TOKEN"));
        assert!(!inherited.contains(&"GH_TOKEN"));
        assert!(!inherited.contains(&"GITHUB_TOKEN"));
        assert!(!inherited.contains(&"GITLAB_TOKEN"));
        assert!(!inherited.contains(&"GITLAB_ACCESS_TOKEN"));
        assert!(!inherited.contains(&"OAUTH_TOKEN"));
        assert!(
            allowed
                .iter()
                .any(|program| matches!(program.executable().to_str(), Some("glab")))
        );
        assert!(!inherited.contains(&"GOOGLE_APPLICATION_CREDENTIALS"));
        assert!(!inherited.contains(&"OPENAI_API_KEY"));
        assert!(!inherited.contains(&"CURSOR_CONFIG_DIR"));
    }

    #[test]
    fn open_file_probe_is_typed_and_fails_closed() {
        let runtime = LarchRuntime::new().expect("runtime");
        let cwd = std::env::current_dir().expect("cwd");
        let path = cwd.join("index.lock");
        let other_pid = std::process::id().saturating_add(1);
        let runner = FakeProcessRunner::new([
            Ok(ProcessOutputBuilder::success()
                .stdout(format!("{other_pid}\n").into_bytes())
                .build()),
            Ok(ProcessOutputBuilder::failure(1).build()),
            Ok(ProcessOutputBuilder::failure(1)
                .stderr(b"probe warning".to_vec())
                .build()),
        ]);

        let held = runtime.block_on(probe_open_file_holder(
            &runner,
            &path,
            &cwd,
            &NeverCancelled,
        ));
        let absent = runtime.block_on(probe_open_file_holder(
            &runner,
            &path,
            &cwd,
            &NeverCancelled,
        ));
        let unverifiable = runtime.block_on(probe_open_file_holder(
            &runner,
            &path,
            &cwd,
            &NeverCancelled,
        ));

        assert_eq!(held, OpenFileHolderStatus::Held);
        assert_eq!(absent, OpenFileHolderStatus::Absent);
        assert_eq!(unverifiable, OpenFileHolderStatus::Unverifiable);
        let requests = runner.requests();
        assert_eq!(requests[0].program().operation(), "host.open-file-probe");
        assert_eq!(requests[0].arguments()[..2], ["-t", "--"]);
    }

    #[test]
    fn working_directory_records_skip_this_process_and_fail_closed() {
        let stdout = b"p10\nfcwd\nn/a/clone\np11\nfcwd\nn/own\np12\nfcwd\nn/b\n";
        assert_eq!(
            parse_lsof_working_directories(stdout, 11),
            Some(vec!["/a/clone".into(), "/b".into()])
        );
        assert_eq!(parse_lsof_working_directories(b"", 11), None);
        assert_eq!(parse_lsof_working_directories(b"pten\nn/a\n", 11), None);
        let runtime = LarchRuntime::new().expect("runtime");
        let cwd = std::env::current_dir().expect("cwd");
        let runner = FakeProcessRunner::new([
            Ok(ProcessOutputBuilder::success()
                .stdout(b"p10\nn/a/clone\n".to_vec())
                .build()),
            Ok(ProcessOutputBuilder::failure(1)
                .stdout(b"p10\nn/a/clone\n".to_vec())
                .build()),
            Ok(ProcessOutputBuilder::failure(1)
                .stderr(b"lsof: can't read process table".to_vec())
                .build()),
            Ok(ProcessOutputBuilder::success()
                .stdout(b"p10\nn/b\n".to_vec())
                .build()),
            Ok(ProcessOutputBuilder::failure(1).build()),
            Err(ProcessError::new(
                ProcessErrorKind::TimedOut,
                "lsof timed out",
                None,
            )),
            Ok(ProcessOutput::new(
                ProcessStatus::new(false, None),
                b"p10\nn/a/clone\n".to_vec(),
                Vec::new(),
                false,
                false,
            )),
            Ok(ProcessOutputBuilder::success()
                .stdout(b"p10\nn/a/clone\n".to_vec())
                .truncated(true, false)
                .build()),
        ]);
        let probe = || runtime.block_on(lsof_working_directories(&runner, &cwd, &NeverCancelled));
        assert_eq!(probe(), Some(vec!["/a/clone".into()]));
        assert_eq!(
            probe(),
            Some(vec!["/a/clone".into()]),
            "non-zero exit, full list"
        );
        assert_eq!(probe(), Some(vec!["/b".into()]), "retried after no records");
        assert_eq!(probe(), None, "no records twice");
        assert_eq!(probe(), None, "killed by a signal, then truncated");
        assert_eq!(runner.requests().len(), 8);
        assert_eq!(
            runner.requests()[0].program().operation(),
            "host.open-file-probe"
        );
        if Path::new("/proc/self/cwd").exists() {
            let found = runtime
                .block_on(probe_working_directories(
                    &FakeProcessRunner::new([]),
                    &cwd,
                    &NeverCancelled,
                ))
                .expect("procfs");
            assert!(found.iter().all(|path| path.is_absolute()));
        }
    }

    #[test]
    fn process_journal_records_only_closed_fields_and_counts() {
        let observer = ProcessJournalObserver::new(
            Vec::new(),
            RunId::parse("run-process").expect("run ID"),
            TestClock::new(SystemTime::UNIX_EPOCH),
        );
        observer.observe(ProcessEvent::new(
            ProcessEventKind::Exited,
            "vendor.codex",
            Some(0),
            12,
            3,
        ));

        assert_eq!(observer.dropped_records(), 0);
        let bytes = observer
            .journal
            .into_inner()
            .expect("journal lock")
            .into_inner();
        let line = String::from_utf8(bytes).expect("JSONL UTF-8");
        assert!(line.contains(r#""event":"external-process""#));
        assert!(line.contains(r#""operation":"vendor.codex""#));
        assert!(line.contains(r#""stdout_bytes":"12""#));
    }
}
