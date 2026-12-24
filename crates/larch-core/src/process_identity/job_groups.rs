//! Every process group of one background job, stopped and proven gone (#9775).
//!
//! A job's worker leads one process group, but a command it runs can start its
//! own: a reviewer's CLI does. The daemon's supervisor calls `setsid`, so the
//! daemon, the worker and everything below them share one session, whose id is
//! the daemon's process group. No other process can join that session, and its
//! id is not handed out again while it has a member. While a recorded process
//! of the job is still in it, the session therefore names the job's groups even
//! once the wrapper that started them is gone. A descendant that left the
//! session is found through its parent while that parent lives.

use super::{
    ProcessIdentityHost, ProcessIdentityValidationPolicy, RecordedProcessIdentity, SignalRequest,
    TERMINATE_CONFIRM_TIMEOUT, TerminateSignal, TerminationResult, ValidationResult,
    collect_descendants, confirm_process_group_absent, read_process_identity,
    signal_group_and_descendants, signal_group_from_anchor, validate_process_identity_with_policy,
};
use std::{collections::BTreeSet, path::Path, time::Duration};

/// Delay between two looks at a job's process groups.
const JOB_GROUPS_POLL: Duration = Duration::from_millis(100);
/// Looks for a group started while the KILLs were sent.
const KILL_ROUNDS: usize = 3;

/// One live process, as one `ps` answer and the kernel's session id give it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessRow {
    pub pid: i32,
    pub ppid: i32,
    pub pgid: i32,
    pub sid: i32,
}

/// A group of the job and the members that tie it to the job.
struct JobGroup {
    pgid: i32,
    /// The session the group belongs to. A group never changes session, so
    /// the same number in another session is another, later group.
    sid: i32,
    anchors: Vec<RecordedProcessIdentity>,
    asked: bool,
    killed: bool,
}

/// A group of the job that still has a member.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct LiveGroup {
    pgid: i32,
    /// Whether a recorded member still proves the group is the job's.
    verified: bool,
}

/// How to stop a job: its overall grace, its kill log and who asks.
pub struct JobStopRequest<'a> {
    pub log_path: Option<&'a Path>,
    pub caller: &'a str,
    pub reason: &'a str,
    /// The time from the TERM to the KILL of whatever is left, once for the
    /// whole job.
    pub grace: Duration,
}

/// The process groups of one job, from its recorded worker and daemon.
pub struct JobGroups<'a> {
    worker: &'a RecordedProcessIdentity,
    policy: ProcessIdentityValidationPolicy,
    daemon: &'a RecordedProcessIdentity,
    groups: Vec<JobGroup>,
    survivor: Option<i32>,
}

impl<'a> JobGroups<'a> {
    #[must_use]
    pub const fn new(
        worker: &'a RecordedProcessIdentity,
        policy: ProcessIdentityValidationPolicy,
        daemon: &'a RecordedProcessIdentity,
    ) -> Self {
        Self {
            worker,
            policy,
            daemon,
            groups: Vec::new(),
            survivor: None,
        }
    }

    /// A group the last look found alive, for the operator.
    #[must_use]
    pub const fn survivor(&self) -> Option<i32> {
        self.survivor
    }

    /// Whether any group of the job may still have a member. A failed look
    /// counts as yes.
    pub fn may_survive(&mut self, host: &dyn ProcessIdentityHost) -> bool {
        self.look(host).is_none_or(|live| !live.is_empty())
    }

    /// Ask the job to stop, give all of it one grace, and kill what is left.
    ///
    /// The worker's group is asked first and alone, so a landing can restore
    /// approvals with its own forge calls and a reviewer's wrapper can end its
    /// CLI. A group that outlives the worker's is asked next, within the same
    /// grace. It returns as soon as nothing is left. `tick` runs at each look.
    ///
    /// It proves nothing about the end: only [`Self::confirm_absent`] does.
    ///
    /// # Errors
    ///
    /// The reason a worker that may be there cannot be signaled safely.
    pub fn stop(
        &mut self,
        host: &dyn ProcessIdentityHost,
        request: &JobStopRequest<'_>,
        tick: &mut dyn FnMut(),
    ) -> Result<(), String> {
        let deadline = host.monotonic_now().saturating_add(request.grace);
        // Look before the TERM: a wrapper that dies of it takes with it the
        // only link to a child that left the session.
        let mut live = self.look(host);
        let mut worker = validate_process_identity_with_policy(host, self.worker, self.policy);
        if worker.ok {
            worker = self.ask_worker(host, request);
        }
        if !worker.ok && !worker.proves_gone(self.worker) {
            return Err(worker.reason);
        }
        loop {
            tick();
            if let Some(live) = &live {
                if live.is_empty() {
                    return Ok(());
                }
                let first = live
                    .iter()
                    .map(|group| group.pgid)
                    .find(|pgid| *pgid == self.worker.pgid);
                self.signal_groups(host, request, TerminateSignal::Term, first);
            }
            if host.monotonic_now() >= deadline {
                break;
            }
            host.sleep(JOB_GROUPS_POLL);
            live = self.look(host);
        }
        for _ in 0..KILL_ROUNDS {
            if !self.signal_groups(host, request, TerminateSignal::Kill, None) {
                break;
            }
            let _ = self.look(host);
        }
        Ok(())
    }

    /// Prove that no group of the job has a member left, within the usual
    /// confirmation time.
    ///
    /// A direct parent reaps the worker first. A failed look, a live group and
    /// a group whose owner cannot be told are each a reason, never absence.
    pub fn confirm_absent(&mut self, host: &dyn ProcessIdentityHost) -> TerminationResult {
        let deadline = host
            .monotonic_now()
            .saturating_add(TERMINATE_CONFIRM_TIMEOUT);
        let validation = validate_process_identity_with_policy(host, self.worker, self.policy);
        let mut result =
            if validation.reason != "missing-pid" && validation.proves_gone(self.worker) {
                // Another process has the worker's PID, so its number names
                // another group too.
                TerminationResult {
                    terminated: true,
                    reason: "terminated".to_owned(),
                    validation,
                }
            } else {
                confirm_process_group_absent(host, self.worker, self.policy)
            };
        if !result.terminated {
            self.survivor = Some(self.worker.pgid);
            return result;
        }
        loop {
            let reason = match self.look(host) {
                None => "process-table-probe-error".to_owned(),
                Some(live) => match live.first() {
                    None => return result,
                    Some(group) if group.verified => {
                        format!("process-group-still-live:{}", group.pgid)
                    }
                    Some(group) => format!("process-group-unverified:{}", group.pgid),
                },
            };
            if host.monotonic_now() >= deadline {
                result.terminated = false;
                result.reason = reason;
                return result;
            }
            host.sleep(JOB_GROUPS_POLL);
        }
    }

    /// TERM to the worker's group, bound to the worker's own identity.
    fn ask_worker(
        &mut self,
        host: &dyn ProcessIdentityHost,
        request: &JobStopRequest<'_>,
    ) -> ValidationResult {
        let descendants = collect_descendants(host, self.worker.pid);
        let validation = signal_group_and_descendants(
            host,
            &SignalRequest {
                log_path: request.log_path,
                recorded: self.worker,
                descendants: &descendants,
                command: &self.worker.command_signature,
                signal: TerminateSignal::Term,
                caller: request.caller,
                reason: request.reason,
            },
            self.policy,
        );
        if validation.ok {
            for group in &mut self.groups {
                group.asked |= group.pgid == self.worker.pgid;
            }
        }
        validation
    }

    /// Send `signal` to each known group that has not had it, or to `only`
    /// that one, when a recorded member still proves the group is the job's.
    /// Whether any was sent.
    fn signal_groups(
        &mut self,
        host: &dyn ProcessIdentityHost,
        request: &JobStopRequest<'_>,
        signal: TerminateSignal,
        only: Option<i32>,
    ) -> bool {
        let mut sent = false;
        for group in self
            .groups
            .iter_mut()
            .filter(|group| only.is_none_or(|pgid| group.pgid == pgid))
        {
            let had = match signal {
                TerminateSignal::Term => &mut group.asked,
                TerminateSignal::Kill => &mut group.killed,
            };
            if !*had
                && signal_group_from_anchor(
                    host,
                    &group.anchors,
                    signal,
                    request.log_path,
                    request.caller,
                    request.reason,
                )
                .is_some()
            {
                *had = true;
                sent = true;
            }
        }
        sent
    }

    /// Take one look at the process table: learn the job's groups and give
    /// those with a member. `None` when the table cannot be read.
    fn look(&mut self, host: &dyn ProcessIdentityHost) -> Option<Vec<LiveGroup>> {
        let rows = host.process_table()?;
        if self.groups.is_empty()
            && let Some(row) = rows.iter().find(|row| is_alive(host, self.worker, row))
        {
            self.groups.push(JobGroup {
                pgid: row.pgid,
                sid: row.sid,
                anchors: vec![self.worker.clone()],
                asked: false,
                killed: false,
            });
        }
        let session = self.daemon.pgid;
        let proven = self.session_is_the_jobs(host, &rows);
        let mut owned: BTreeSet<i32> = rows
            .iter()
            .filter(|row| {
                proven && row.sid == session && self.is_of_the_work(row)
                    || self
                        .groups
                        .iter()
                        .any(|group| group.holds(row) && group.is_verified(host, &rows))
            })
            .map(|row| row.pid)
            .collect();
        loop {
            let before = owned.len();
            for row in &rows {
                if owned.contains(&row.ppid) && self.is_of_the_work(row) {
                    owned.insert(row.pid);
                }
            }
            if owned.len() == before {
                break;
            }
        }
        for row in rows.iter().filter(|row| owned.contains(&row.pid)) {
            self.record(host, row);
        }
        let mut live: Vec<LiveGroup> = self
            .groups
            .iter()
            .filter(|group| rows.iter().any(|row| group.holds(row)))
            .map(|group| LiveGroup {
                pgid: group.pgid,
                verified: group.is_verified(host, &rows),
            })
            .collect();
        // With no recorded process left in it, the session's number proves
        // nothing: a group in it may be the job's or a later process's.
        if !proven {
            for row in rows
                .iter()
                .filter(|row| row.sid == session && self.is_of_the_work(row))
            {
                if live.iter().all(|group| group.pgid != row.pgid) {
                    live.push(LiveGroup {
                        pgid: row.pgid,
                        verified: false,
                    });
                }
            }
        }
        self.survivor = live.first().map(|group| group.pgid);
        Some(live)
    }

    /// Whether a recorded process of the job is still in the daemon's session.
    fn session_is_the_jobs(&self, host: &dyn ProcessIdentityHost, rows: &[ProcessRow]) -> bool {
        rows.iter()
            .filter(|row| row.sid == self.daemon.pgid)
            .any(|row| {
                std::iter::once(self.daemon)
                    .chain(std::iter::once(self.worker))
                    .chain(self.groups.iter().flat_map(|group| &group.anchors))
                    .any(|recorded| is_alive(host, recorded, row))
            })
    }

    /// Whether a process of the job's session is part of its work: neither the
    /// supervisor or the daemon, nor a probe the daemon runs.
    const fn is_of_the_work(&self, row: &ProcessRow) -> bool {
        row.pid == self.worker.pid
            || (row.pid != self.daemon.pid
                && row.ppid != self.daemon.pid
                && row.pgid != self.daemon.pgid)
    }

    /// Keep the identity of one member of an owned group.
    fn record(&mut self, host: &dyn ProcessIdentityHost, row: &ProcessRow) {
        let known = self.groups.iter().position(|group| group.holds(row));
        if known.is_some_and(|index| {
            self.groups[index]
                .anchors
                .iter()
                .any(|anchor| is_alive(host, anchor, row))
        }) {
            return;
        }
        let anchor =
            read_process_identity(host, row.pid, "").filter(|identity| identity.pgid == row.pgid);
        if let Some(index) = known {
            self.groups[index].anchors.extend(anchor);
        } else {
            self.groups.push(JobGroup {
                pgid: row.pgid,
                sid: row.sid,
                anchors: anchor.into_iter().collect(),
                asked: false,
                killed: false,
            });
        }
    }
}

impl JobGroup {
    const fn holds(&self, row: &ProcessRow) -> bool {
        row.pgid == self.pgid && row.sid == self.sid
    }

    fn is_verified(&self, host: &dyn ProcessIdentityHost, rows: &[ProcessRow]) -> bool {
        rows.iter().filter(|row| self.holds(row)).any(|row| {
            self.anchors
                .iter()
                .any(|anchor| is_alive(host, anchor, row))
        })
    }
}

/// Whether `row` is the recorded process: its PID, its group and its birth.
fn is_alive(
    host: &dyn ProcessIdentityHost,
    recorded: &RecordedProcessIdentity,
    row: &ProcessRow,
) -> bool {
    recorded.pid == row.pid
        && recorded.pgid == row.pgid
        && recorded.birth_identity.as_ref().is_some_and(|birth| {
            super::read_birth_identity(host, row.pid).is_ok_and(|current| current == *birth)
        })
}

#[cfg(test)]
mod tests {
    use super::{JobGroups, JobStopRequest, ProcessRow};
    use crate::{
        IdentityProbeOutput, ProcessBirthIdentity, ProcessBirthIdentityProbeOutput,
        ProcessIdentityHost, ProcessIdentityValidationPolicy, RecordedProcessIdentity,
        TerminateSignal,
    };
    use std::{
        cell::{Cell, RefCell},
        path::Path,
        time::Duration,
    };

    /// The supervisor's session and group, the daemon in it, the worker, the
    /// wrapper in the worker's group and the reviewer's CLI in its own.
    const SESSION: i32 = 10;
    const DAEMON: i32 = 11;
    const WORKER: i32 = 20;
    const WRAPPER: i32 = 21;
    const CLI: i32 = 30;
    const GRACE: Duration = Duration::from_secs(60);

    #[derive(Clone)]
    struct Process {
        row: ProcessRow,
        birth: u64,
        /// Seconds from its group's TERM to its end; `None` ignores TERM.
        ends_after: Option<u64>,
        ends_at: Option<Duration>,
    }

    /// A process table that answers signals on a clock only `sleep` moves.
    #[derive(Default)]
    struct Table {
        processes: RefCell<Vec<Process>>,
        now: Cell<Duration>,
        signals: RefCell<Vec<(i32, TerminateSignal, u64)>>,
        /// Processes that start at a time.
        arrivals: RefCell<Vec<(Duration, Process)>>,
        unreadable: Cell<bool>,
    }

    fn process(pid: i32, parent: i32, group: i32, sid: i32, ends_after: Option<u64>) -> Process {
        Process {
            row: ProcessRow {
                pid,
                ppid: parent,
                pgid: group,
                sid,
            },
            birth: u64::try_from(pid).expect("pid"),
            ends_after,
            ends_at: None,
        }
    }

    /// A running job, its wrapper and its CLI ending as given on a TERM.
    fn job(wrapper: Option<u64>, cli: Option<u64>) -> Table {
        let table = Table::default();
        table.processes.borrow_mut().extend([
            process(SESSION, 1, SESSION, SESSION, None),
            process(DAEMON, SESSION, SESSION, SESSION, None),
            process(WORKER, DAEMON, WORKER, SESSION, Some(0)),
            process(WRAPPER, WORKER, WORKER, SESSION, wrapper),
            process(CLI, WRAPPER, CLI, SESSION, cli),
            // A probe of the daemon's, and a stranger.
            process(40, DAEMON, 40, SESSION, None),
            process(50, 1, 50, 50, None),
        ]);
        table
    }

    impl Table {
        fn row(&self, pid: i32) -> Option<Process> {
            self.processes
                .borrow()
                .iter()
                .find(|process| process.row.pid == pid)
                .cloned()
        }

        fn end(&self, gone: impl Fn(&Process) -> bool) {
            let mut processes = self.processes.borrow_mut();
            let ended: Vec<i32> = processes
                .iter()
                .filter(|process| gone(process))
                .map(|process| process.row.pid)
                .collect();
            processes.retain(|process| !ended.contains(&process.row.pid));
            for process in processes.iter_mut() {
                if ended.contains(&process.row.ppid) {
                    process.row.ppid = 1;
                }
            }
        }

        fn remove(&self, pids: &[i32]) {
            self.end(|process| pids.contains(&process.row.pid));
        }

        fn signaled(&self) -> Vec<(i32, TerminateSignal)> {
            self.signals
                .borrow()
                .iter()
                .map(|(pgid, signal, _)| (*pgid, *signal))
                .collect()
        }

        fn identity(&self, pid: i32) -> RecordedProcessIdentity {
            crate::read_process_identity(self, pid, "").expect("identity")
        }

        /// Stop the job and confirm it: the outcome's reason, `terminated`
        /// for a proven end.
        fn stop(
            &self,
            worker: &RecordedProcessIdentity,
            daemon: &RecordedProcessIdentity,
        ) -> String {
            let mut groups = JobGroups::new(
                worker,
                ProcessIdentityValidationPolicy::ExactCommand,
                daemon,
            );
            let _ = groups.stop(
                self,
                &JobStopRequest {
                    log_path: None,
                    caller: "test",
                    reason: "timeout",
                    grace: GRACE,
                },
                &mut || {},
            );
            let result = groups.confirm_absent(self);
            assert_eq!(result.terminated, result.reason == "terminated");
            result.reason
        }
    }

    impl ProcessIdentityHost for Table {
        fn get_pgid(&self, pid: i32) -> Option<i32> {
            self.row(pid).map(|process| process.row.pgid)
        }
        fn probe_ps_identity(&self, pid: i32) -> IdentityProbeOutput {
            self.row(pid).map_or(IdentityProbeOutput::Missing, |_| {
                IdentityProbeOutput::Stdout(format!("Fri Jul  3 17:01:02 2026 job {pid}\n"))
            })
        }
        fn probe_process_birth_identity(&self, pid: i32) -> ProcessBirthIdentityProbeOutput {
            self.row(pid)
                .map_or(ProcessBirthIdentityProbeOutput::Missing, |process| {
                    ProcessBirthIdentityProbeOutput::Identity(ProcessBirthIdentity::Darwin {
                        seconds: 1,
                        microseconds: process.birth,
                    })
                })
        }
        fn pgrep_children(&self, _pid: i32) -> Vec<i32> {
            Vec::new()
        }
        fn pgrep_group(&self, pgid: i32) -> Vec<i32> {
            self.processes
                .borrow()
                .iter()
                .filter(|process| process.row.pgid == pgid)
                .map(|process| process.row.pid)
                .collect()
        }
        fn signal_process(&self, _pid: i32, _signal: TerminateSignal) -> bool {
            panic!("no single process is signaled")
        }
        fn signal_group(&self, pgid: i32, signal: TerminateSignal) -> bool {
            let now = self.now.get();
            self.signals
                .borrow_mut()
                .push((pgid, signal, now.as_secs()));
            if signal == TerminateSignal::Term {
                for process in self.processes.borrow_mut().iter_mut() {
                    if process.row.pgid == pgid && process.ends_at.is_none() {
                        process.ends_at = process
                            .ends_after
                            .map(|seconds| now + Duration::from_secs(seconds));
                    }
                }
            }
            self.end(|process| {
                process.row.pgid == pgid && signal == TerminateSignal::Kill
                    || process.ends_at.is_some_and(|end| end <= now)
            });
            true
        }
        fn sleep(&self, duration: Duration) {
            let now = self.now.get() + duration;
            self.now.set(now);
            self.arrivals.borrow_mut().retain(|(at, process)| {
                if *at <= now {
                    self.processes.borrow_mut().push(process.clone());
                }
                *at > now
            });
            self.end(|process| process.ends_at.is_some_and(|end| end <= now));
        }
        fn monotonic_now(&self) -> Duration {
            self.now.get()
        }
        fn wall_time_secs(&self) -> f64 {
            0.0
        }
        fn current_pid(&self) -> i32 {
            DAEMON
        }
        fn parent_pid(&self) -> i32 {
            SESSION
        }
        fn parent_of(&self, pid: i32) -> Option<i32> {
            self.row(pid).map(|process| process.row.ppid)
        }
        fn process_table(&self) -> Option<Vec<ProcessRow>> {
            (!self.unreadable.get()).then(|| {
                self.processes
                    .borrow()
                    .iter()
                    .map(|process| process.row)
                    .collect()
            })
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

    use TerminateSignal::{Kill, Term};

    #[test]
    fn a_wrapper_gets_the_grace_to_end_its_own_cli() {
        let table = job(Some(5), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        // The wrapper ends its CLI at 4 s, with no signal of the job's.
        table.processes.borrow_mut()[4].ends_at = Some(Duration::from_secs(4));
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(WORKER, Term)]);
        assert!(table.now.get() < Duration::from_secs(6), "a fixed delay");
    }

    #[test]
    fn a_cli_that_outlives_its_wrapper_shares_the_one_grace() {
        let table = job(Some(3), None);
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(WORKER, Term), (CLI, Term), (CLI, Kill)]);
        assert_eq!(table.signals.borrow()[2].2, GRACE.as_secs());
        for pid in [SESSION, DAEMON, 40, 50] {
            assert!(table.row(pid).is_some(), "{pid} is not the job's work");
        }
    }

    #[test]
    fn a_wrapper_gone_before_the_stop_leaves_its_cli_accounted_for() {
        let table = job(None, Some(1));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.remove(&[WORKER, WRAPPER]);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(CLI, Term)]);

        // The same with the worker's PID, and so its group's, another's now.
        let table = job(None, None);
        table.remove(&[WORKER, WRAPPER]);
        let mut stranger = process(WORKER, 1, WORKER, 50, None);
        stranger.birth = 999;
        table.processes.borrow_mut().push(stranger);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(CLI, Term), (CLI, Kill)]);
        assert!(table.row(WORKER).is_some());
    }

    #[test]
    fn a_reviewer_started_during_the_stop_is_ended_too() {
        let table = job(None, Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.arrivals.borrow_mut().extend([
            (
                Duration::from_secs(7),
                process(31, WRAPPER, 31, SESSION, None),
            ),
            // One that left the session, known by its parent alone.
            (Duration::from_secs(8), process(32, 31, 32, 32, None)),
        ]);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        let signaled = table.signaled();
        for pgid in [WORKER, 31, 32] {
            assert!(signaled.contains(&(pgid, Kill)), "{pgid}: {signaled:?}");
        }
        assert!(table.row(31).is_none() && table.row(32).is_none());
    }

    #[test]
    fn a_session_no_recorded_process_is_in_is_reported_and_never_signaled() {
        let table = job(None, None);
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.remove(&[SESSION, DAEMON, WORKER, WRAPPER, 40]);
        assert_eq!(
            table.stop(&worker, &daemon),
            format!("process-group-unverified:{CLI}")
        );
        assert_eq!(table.signaled(), []);
    }

    #[test]
    fn a_failed_look_or_an_unverified_worker_is_no_absence() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.unreadable.set(true);
        assert_eq!(table.stop(&worker, &daemon), "process-table-probe-error");

        let table = job(Some(0), Some(0));
        let mut other = worker;
        other.command_signature = "another command".to_owned();
        assert_eq!(table.stop(&other, &daemon), "command-mismatch");
        assert_eq!(table.signaled(), []);
    }

    #[test]
    fn a_worker_with_no_daemon_left_is_still_stopped_with_its_cli() {
        let table = job(Some(1), Some(2));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.remove(&[SESSION, DAEMON, 40]);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(WORKER, Term), (CLI, Term)]);
    }
}
