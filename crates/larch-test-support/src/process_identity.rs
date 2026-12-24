use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
    time::Duration,
};

use larch_core::{
    IdentityProbeOutput, ProcessBirthIdentity, ProcessBirthIdentityProbeOutput,
    ProcessIdentityHost, RecordedProcessIdentity, RegistryEntry, TerminateSignal, epoch_now,
    result_env_path,
};

const START_TIME: &str = "Fri Jul 3 17:01:02 2026";
const CURRENT_PID: i32 = 1;

/// The daemon's PID in [`fake_registry_entry`].
pub const FAKE_DAEMON_PID: i32 = 11;
/// The child's PID in [`fake_registry_entry`].
pub const FAKE_CHILD_PID: i32 = 12;

/// How one process in a [`FakeProcessHost`] answers a probe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FakeProcess {
    /// It runs and matches [`FakeProcessHost::identity`].
    Live,
    /// It runs, but its `ps` probe times out.
    Unanswered,
    /// Its PID now belongs to a process with another birth identity.
    Recycled,
    /// [`Self::Recycled`], but only its first `ps` probe is answered.
    RecycledOnce,
}

/// An in-memory process table. A PID it does not hold has no process, each
/// process leads a group of its own, and a signal ends the whole group.
pub struct FakeProcessHost {
    processes: RefCell<BTreeMap<i32, FakeProcess>>,
    answered: RefCell<BTreeSet<i32>>,
    signals: RefCell<Vec<(i32, TerminateSignal)>>,
    now: Cell<Duration>,
    probe_takes: Cell<Duration>,
    probes_until: Cell<Option<Duration>>,
}

impl FakeProcessHost {
    /// Hold `processes` and the live current process.
    #[must_use]
    pub fn new(processes: &[(i32, FakeProcess)]) -> Self {
        let mut table: BTreeMap<_, _> = processes.iter().copied().collect();
        table.insert(CURRENT_PID, FakeProcess::Live);
        Self {
            processes: RefCell::new(table),
            answered: RefCell::default(),
            signals: RefCell::default(),
            now: Cell::default(),
            probe_takes: Cell::default(),
            probes_until: Cell::default(),
        }
    }

    /// Have each `ps` probe take `duration`.
    pub fn slow_probes(&self, duration: Duration) {
        self.probe_takes.set(duration);
    }

    /// The identity recorded for `pid` while it ran.
    #[must_use]
    pub fn identity(pid: i32) -> RecordedProcessIdentity {
        RecordedProcessIdentity {
            pid,
            pgid: pid,
            start_time: START_TIME.to_owned(),
            birth_identity: Some(birth_identity(pid, 1)),
            command_signature: "worker".to_owned(),
            expected_signature: String::new(),
        }
    }

    /// Every group signal sent, in order.
    #[must_use]
    pub fn signals(&self) -> Vec<(i32, TerminateSignal)> {
        self.signals.borrow().clone()
    }

    fn process(&self, pid: i32) -> Option<FakeProcess> {
        self.processes.borrow().get(&pid).copied()
    }
}

/// The registry row of an unfinished job of `step` under `tmpdir`, whose
/// daemon and child are [`FAKE_DAEMON_PID`] and [`FAKE_CHILD_PID`].
///
/// # Panics
///
/// Panics when the job's directory cannot be created or named.
#[must_use]
pub fn fake_registry_entry(tmpdir: &Path, run_id: &str, step: &str) -> RegistryEntry {
    let tmpdir = fs::canonicalize(tmpdir).expect("job tmpdir");
    let log_dir = tmpdir.join("bgjob");
    fs::create_dir_all(&log_dir).expect("bgjob directory");
    let now = epoch_now();
    RegistryEntry {
        step: step.to_owned(),
        run_id: run_id.to_owned(),
        result_env: result_env_path(&tmpdir, step).expect("result path"),
        stdout_log: log_dir.join(format!("{step}.stdout.log")),
        stderr_log: log_dir.join(format!("{step}.stderr.log")),
        tmpdir,
        log_dir,
        clone_path: env::current_dir().expect("current directory"),
        daemon: FakeProcessHost::identity(FAKE_DAEMON_PID),
        child: FakeProcessHost::identity(FAKE_CHILD_PID),
        child_allows_exec: false,
        owner: None,
        start_epoch: now,
        heartbeat_epoch: now,
        budget_s: 60,
        teardown_grace_ms: None,
        recovery_inputs_recorded: true,
        merge_result_env: None,
        terminal_stdout_key: None,
        sentinel_paths: Vec::new(),
    }
}

fn birth_identity(pid: i32, seconds: u64) -> ProcessBirthIdentity {
    ProcessBirthIdentity::Darwin {
        seconds,
        microseconds: u64::try_from(pid).unwrap_or_default(),
    }
}

impl ProcessIdentityHost for FakeProcessHost {
    fn get_pgid(&self, pid: i32) -> Option<i32> {
        self.process(pid).map(|_| pid)
    }

    fn probe_ps_identity(&self, pid: i32) -> IdentityProbeOutput {
        let end = self.now.get() + self.probe_takes.get();
        let until = self.probes_until.get().unwrap_or(Duration::MAX);
        self.now.set(end.min(until.max(self.now.get())));
        if end > until {
            return IdentityProbeOutput::Timeout;
        }
        match self.process(pid) {
            None => IdentityProbeOutput::Missing,
            Some(FakeProcess::Unanswered) => IdentityProbeOutput::Timeout,
            Some(FakeProcess::RecycledOnce) if !self.answered.borrow_mut().insert(pid) => {
                IdentityProbeOutput::Timeout
            }
            Some(FakeProcess::Live | FakeProcess::Recycled | FakeProcess::RecycledOnce) => {
                IdentityProbeOutput::Stdout(format!("{START_TIME} worker"))
            }
        }
    }

    fn probe_process_birth_identity(&self, pid: i32) -> ProcessBirthIdentityProbeOutput {
        match self.process(pid) {
            None => ProcessBirthIdentityProbeOutput::Missing,
            Some(FakeProcess::Recycled | FakeProcess::RecycledOnce) => {
                ProcessBirthIdentityProbeOutput::Identity(birth_identity(pid, 2))
            }
            Some(FakeProcess::Live | FakeProcess::Unanswered) => {
                ProcessBirthIdentityProbeOutput::Identity(birth_identity(pid, 1))
            }
        }
    }

    fn pgrep_children(&self, _pid: i32) -> Vec<i32> {
        Vec::new()
    }

    fn pgrep_group(&self, pgid: i32) -> Vec<i32> {
        self.process(pgid).map(|_| pgid).into_iter().collect()
    }

    fn signal_process(&self, _pid: i32, _signal: TerminateSignal) -> bool {
        false
    }

    fn signal_group(&self, pgid: i32, signal: TerminateSignal) -> bool {
        self.signals.borrow_mut().push((pgid, signal));
        self.processes.borrow_mut().remove(&pgid).is_some()
    }

    fn sleep(&self, duration: Duration) {
        self.now.set(self.now.get() + duration);
    }

    fn monotonic_now(&self) -> Duration {
        self.now.get()
    }

    fn wall_time_secs(&self) -> f64 {
        self.now.get().as_secs_f64()
    }

    fn bound_probes(&self, until: Option<Duration>) -> Option<Duration> {
        self.probes_until.replace(until)
    }

    fn current_pid(&self) -> i32 {
        CURRENT_PID
    }

    fn parent_pid(&self) -> i32 {
        0
    }

    fn parent_of(&self, _pid: i32) -> Option<i32> {
        None
    }

    fn list_processes(&self) -> Vec<(i32, String)> {
        Vec::new()
    }

    fn resolve_path(&self, path: &str) -> String {
        path.to_owned()
    }

    fn append_kill_log_line(&self, _path: &Path, _line: &str) {}

    fn write_identity_file(&self, _path: &Path, _text: &str) -> Result<(), String> {
        Ok(())
    }

    fn read_identity_file(&self, _path: &Path) -> Option<String> {
        None
    }

    fn remove_file(&self, _path: &Path) {}

    fn is_regular_file(&self, _path: &Path) -> bool {
        false
    }

    fn file_mtime_ns(&self, _path: &Path) -> Option<u64> {
        None
    }

    fn read_text_lossy(&self, _path: &Path) -> Option<String> {
        None
    }
}
