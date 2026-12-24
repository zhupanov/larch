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
//!
//! What a stop learns is stored before it signals ([`StopEvidence`]), so a
//! later stop can finish one that was cut short.

use super::stop_evidence::{StopEvidence, StopRecord};
use super::{
    ProcessIdentityHost, ProcessIdentityValidationPolicy, RecordedProcessIdentity, SignalRequest,
    TERMINATE_CONFIRM_TIMEOUT, TerminateSignal, TerminationResult, ValidationResult,
    collect_descendants, confirm_process_group_absent_within, read_process_identity,
    signal_group_and_descendants, signal_group_from_anchor, validate_process_identity_with_policy,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::Duration,
};

/// Delay between two looks at a job's process groups.
const JOB_GROUPS_POLL: Duration = Duration::from_millis(100);
/// Looks for a group started while the KILLs were sent.
const KILL_ROUNDS: usize = 3;
/// Looks in a row that find no group a signal may go to before a stop gives
/// up: one alone may have met a process that was just starting or ending.
const UNVERIFIED_LOOKS: usize = 3;
/// Why a stop its caller's time limit cut short is not over.
pub const STOP_TIME_LIMIT: &str = "stop-time-limit";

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
    /// Empty while the group is known but no member's identity could be
    /// bound to the job: it is then reported and never signaled.
    anchors: Vec<RecordedProcessIdentity>,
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
    /// The time from the first TERM to the KILL of whatever is left, once for
    /// the whole job, an earlier stop's TERM included.
    pub grace: Duration,
    /// The longest this call may take. Past it the stop returns
    /// [`STOP_TIME_LIMIT`], for a later one to go on.
    pub limit: Option<Duration>,
}

/// The process groups of one job, from its recorded worker and daemon and
/// from what earlier stops of it stored.
pub struct JobGroups<'a> {
    worker: &'a RecordedProcessIdentity,
    policy: ProcessIdentityValidationPolicy,
    daemon: &'a RecordedProcessIdentity,
    evidence: StopEvidence,
    /// Whether the stored evidence could not be read, so nothing is proven.
    unreadable: bool,
    groups: Vec<JobGroup>,
    /// The groups that had their TERM, by number.
    asked: BTreeSet<i32>,
    /// The wall clock of the first TERM an earlier stop stored, in
    /// milliseconds.
    earlier_term_ms: Option<u64>,
    /// When the one grace ends, once it runs.
    deadline: Option<Duration>,
    survivor: Option<i32>,
}

impl<'a> JobGroups<'a> {
    /// The groups of the job, whose stops store what they learn at
    /// `evidence_path`.
    #[must_use]
    pub fn new(
        worker: &'a RecordedProcessIdentity,
        policy: ProcessIdentityValidationPolicy,
        daemon: &'a RecordedProcessIdentity,
        evidence_path: PathBuf,
    ) -> Self {
        let evidence = StopEvidence::new(evidence_path, daemon);
        let stored = evidence.load();
        let mut job = Self {
            worker,
            policy,
            daemon,
            evidence,
            unreadable: stored.is_err(),
            groups: Vec::new(),
            asked: BTreeSet::new(),
            earlier_term_ms: None,
            deadline: None,
            survivor: None,
        };
        for record in stored.unwrap_or_default() {
            match record {
                StopRecord::Term { pgid, at_ms } => {
                    job.asked.insert(pgid);
                    job.earlier_term_ms =
                        Some(job.earlier_term_ms.map_or(at_ms, |first| first.min(at_ms)));
                }
                StopRecord::Member {
                    pgid,
                    sid,
                    identity,
                } => job.keep(pgid, sid, identity),
            }
        }
        job
    }

    /// A group the last look found alive, for the operator.
    #[must_use]
    pub const fn survivor(&self) -> Option<i32> {
        self.survivor
    }

    /// Whether any group of the job may still have a member. A failed look
    /// counts as yes.
    pub fn may_survive(&mut self, host: &dyn ProcessIdentityHost) -> bool {
        self.unreadable || self.look(host).is_none_or(|live| !live.is_empty())
    }

    /// Ask the job to stop, give all of it one grace, and kill what is left.
    ///
    /// The worker's group is asked first and alone, so a landing can clean up
    /// with its own forge calls and a reviewer's wrapper can end its CLI. A
    /// group that outlives the worker's is asked next, within the same grace,
    /// which starts at the first TERM. A stop that an earlier one began asks
    /// no group twice and has what is left of that one's grace. It returns as
    /// soon as nothing is left, or nothing that may be signaled. `tick` runs
    /// at each look.
    ///
    /// It proves nothing about the end: only [`Self::confirm_absent`] does.
    ///
    /// # Errors
    ///
    /// The reason a worker that may be there cannot be signaled safely, or
    /// [`STOP_TIME_LIMIT`].
    pub fn stop(
        &mut self,
        host: &dyn ProcessIdentityHost,
        request: &JobStopRequest<'_>,
        tick: &mut dyn FnMut(),
    ) -> Result<(), String> {
        if self.unreadable {
            return Err("stop-evidence-unreadable".to_owned());
        }
        let started = host.monotonic_now();
        let past_limit = |now: Duration| {
            request
                .limit
                .is_some_and(|limit| now >= started.saturating_add(limit))
        };
        // Look before the TERM: a wrapper that dies of it takes with it the
        // only link to a child that left the session.
        let mut live = loop {
            if let Some(live) = self.look(host) {
                break Some(live);
            }
            let now = host.monotonic_now();
            if past_limit(now) || now >= started.saturating_add(TERMINATE_CONFIRM_TIMEOUT) {
                return Err("process-table-probe-error".to_owned());
            }
            host.sleep(JOB_GROUPS_POLL);
        };
        self.deadline = self.earlier_term_ms.map(|first| {
            let spent = Duration::from_millis(wall_ms(host).saturating_sub(first));
            host.monotonic_now()
                .saturating_add(request.grace.saturating_sub(spent))
        });
        let mut worker = validate_process_identity_with_policy(host, self.worker, self.policy);
        if worker.ok && !self.asked.contains(&self.worker.pgid) {
            if !self.store_term(host, self.worker.pgid) {
                return Err("stop-evidence-not-stored".to_owned());
            }
            worker = self.ask_worker(host, request);
        }
        if !worker.ok && !worker.proves_gone(self.worker) {
            return Err(worker.reason);
        }
        let asking = host.monotonic_now();
        let mut unverified = 0;
        loop {
            tick();
            if let Some(live) = &live {
                if live.is_empty() {
                    return Ok(());
                }
                if live.iter().any(|group| group.verified) {
                    unverified = 0;
                } else {
                    unverified += 1;
                    if unverified == UNVERIFIED_LOOKS {
                        return Ok(());
                    }
                }
                let first = live
                    .iter()
                    .map(|group| group.pgid)
                    .find(|pgid| *pgid == self.worker.pgid);
                self.signal_groups(host, request, TerminateSignal::Term, first);
            }
            let now = host.monotonic_now();
            let deadline = self
                .deadline
                .unwrap_or_else(|| asking.saturating_add(request.grace));
            if now >= deadline {
                break;
            }
            if past_limit(now) {
                return Err(STOP_TIME_LIMIT.to_owned());
            }
            host.sleep(JOB_GROUPS_POLL);
            live = self.look(host);
        }
        if self.deadline.is_none() {
            // No group could be asked, so none has had its time.
            return Err("no-group-signaled".to_owned());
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
    /// confirmation time, or within `limit` when that is less.
    ///
    /// A direct parent reaps the worker first. A failed look, a live group and
    /// a group whose owner cannot be told are each a reason, never absence.
    pub fn confirm_absent(
        &mut self,
        host: &dyn ProcessIdentityHost,
        limit: Option<Duration>,
    ) -> TerminationResult {
        let timeout = limit.map_or(TERMINATE_CONFIRM_TIMEOUT, |limit| {
            limit.min(TERMINATE_CONFIRM_TIMEOUT)
        });
        let deadline = host.monotonic_now().saturating_add(timeout);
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
                confirm_process_group_absent_within(host, self.worker, self.policy, timeout)
            };
        if !result.terminated {
            self.survivor = Some(self.worker.pgid);
            return result;
        }
        if self.unreadable {
            result.terminated = false;
            "stop-evidence-unreadable".clone_into(&mut result.reason);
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

    /// Store that the group `pgid` is about to have its TERM.
    fn store_term(&self, host: &dyn ProcessIdentityHost, pgid: i32) -> bool {
        self.evidence.store(&StopRecord::Term {
            pgid,
            at_ms: wall_ms(host),
        })
    }

    /// Note a TERM that was sent. The first one starts the grace.
    fn note_term(&mut self, host: &dyn ProcessIdentityHost, pgid: i32, grace: Duration) {
        self.asked.insert(pgid);
        self.deadline
            .get_or_insert_with(|| host.monotonic_now().saturating_add(grace));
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
            self.note_term(host, self.worker.pgid, request.grace);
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
        for index in 0..self.groups.len() {
            let group = &self.groups[index];
            let pgid = group.pgid;
            let had = match signal {
                TerminateSignal::Term => self.asked.contains(&pgid),
                TerminateSignal::Kill => group.killed,
            };
            if had || group.anchors.is_empty() || only.is_some_and(|only| only != pgid) {
                continue;
            }
            if signal == TerminateSignal::Term && !self.store_term(host, pgid) {
                continue;
            }
            if signal_group_from_anchor(
                host,
                &group.anchors,
                signal,
                request.log_path,
                request.caller,
                request.reason,
            )
            .is_none()
            {
                continue;
            }
            sent = true;
            match signal {
                TerminateSignal::Term => self.note_term(host, pgid, request.grace),
                TerminateSignal::Kill => self.groups[index].killed = true,
            }
        }
        sent
    }

    /// Take one look at the process table: learn the job's groups and give
    /// those with a member. `None` when the table cannot be read.
    fn look(&mut self, host: &dyn ProcessIdentityHost) -> Option<Vec<LiveGroup>> {
        let rows = host.process_table()?;
        if let Some(row) = rows.iter().find(|row| is_alive(host, self.worker, row))
            && !self.is_recorded(host, row)
        {
            self.keep(row.pgid, row.sid, Some(self.worker.clone()));
        }
        let session = self.daemon.pgid;
        let owned = self.owned(host, &rows);
        let new: Vec<&ProcessRow> = rows
            .iter()
            .filter(|row| owned.contains(&row.pid) && !self.is_recorded(host, row))
            .collect();
        if !new.is_empty() {
            self.record(host, &new)?;
        }
        let proven = self.session_is_the_jobs(host, &rows);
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

    /// The PIDs in `rows` that recorded processes prove to be the job's work:
    /// those in its session, those in a verified group, and the descendants of
    /// both.
    fn owned(&self, host: &dyn ProcessIdentityHost, rows: &[ProcessRow]) -> BTreeSet<i32> {
        let proven = self.session_is_the_jobs(host, rows);
        let verified: Vec<&JobGroup> = self
            .groups
            .iter()
            .filter(|group| group.is_verified(host, rows))
            .collect();
        let mut owned: BTreeSet<i32> = rows
            .iter()
            .filter(|row| {
                proven && row.sid == self.daemon.pgid && self.is_of_the_work(row)
                    || verified.iter().any(|group| group.holds(row))
            })
            .map(|row| row.pid)
            .collect();
        loop {
            let before = owned.len();
            for row in rows {
                if owned.contains(&row.ppid) && self.is_of_the_work(row) {
                    owned.insert(row.pid);
                }
            }
            if owned.len() == before {
                return owned;
            }
        }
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

    /// Whether the process of `row` itself is recorded.
    fn is_recorded(&self, host: &dyn ProcessIdentityHost, row: &ProcessRow) -> bool {
        self.groups
            .iter()
            .filter(|group| group.holds(row))
            .flat_map(|group| &group.anchors)
            .any(|anchor| is_alive(host, anchor, row))
    }

    /// Keep and store the identities of the owned processes `new`. `None` when
    /// the process table cannot be read again.
    ///
    /// A PID can pass to another process between the look and the capture of
    /// its identity. So the table is read again after the capture, and an
    /// identity is kept only when what was recorded before still proves that
    /// process, alive before and after, to be the job's. A process that is
    /// still there without that proof leaves its group known and unverified.
    fn record(&mut self, host: &dyn ProcessIdentityHost, new: &[&ProcessRow]) -> Option<()> {
        let captured: Vec<Option<RecordedProcessIdentity>> = new
            .iter()
            .map(|row| {
                read_process_identity(host, row.pid, "")
                    .filter(|identity| identity.pgid == row.pgid)
            })
            .collect();
        let rows = host.process_table()?;
        let owned = self.owned(host, &rows);
        for (row, identity) in new.iter().zip(captured) {
            let Some(current) = rows.iter().find(|current| {
                current.pid == row.pid && current.pgid == row.pgid && current.sid == row.sid
            }) else {
                continue;
            };
            let bound = identity
                .filter(|identity| owned.contains(&row.pid) && is_alive(host, identity, current));
            let known = self.groups.iter().any(|group| group.holds(row));
            if bound.is_none() && known {
                continue;
            }
            // An identity that is not stored must not authorize a signal: a
            // later stop would not know what this one ended.
            let stored = self.evidence.store(&StopRecord::Member {
                pgid: row.pgid,
                sid: row.sid,
                identity: bound.clone(),
            });
            self.keep(row.pgid, row.sid, bound.filter(|_| stored));
        }
        Some(())
    }

    /// Know the group, with `identity` as proof when there is one.
    fn keep(&mut self, pgid: i32, sid: i32, identity: Option<RecordedProcessIdentity>) {
        if let Some(group) = self
            .groups
            .iter_mut()
            .find(|group| group.pgid == pgid && group.sid == sid)
        {
            group.anchors.extend(identity);
        } else {
            self.groups.push(JobGroup {
                pgid,
                sid,
                anchors: identity.into_iter().collect(),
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

/// The host's wall clock in milliseconds: the one clock two stops share.
fn wall_ms(host: &dyn ProcessIdentityHost) -> u64 {
    Duration::try_from_secs_f64(host.wall_time_secs())
        .ok()
        .and_then(|time| u64::try_from(time.as_millis()).ok())
        .unwrap_or_default()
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
    use super::{JobGroups, JobStopRequest, ProcessRow, STOP_TIME_LIMIT};
    use crate::{
        IdentityProbeOutput, ProcessBirthIdentity, ProcessBirthIdentityProbeOutput,
        ProcessIdentityHost, ProcessIdentityValidationPolicy, RecordedProcessIdentity,
        TerminateSignal,
    };
    use std::{
        cell::{Cell, OnceCell, RefCell},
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
        /// What one look at the table takes until the first signal.
        look_takes: Cell<Duration>,
        /// A process that gets its PID as soon as that PID's identity is
        /// probed, once.
        reuse: RefCell<Option<Process>>,
        evidence: OnceCell<tempfile::TempDir>,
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

        fn groups<'a>(
            &self,
            worker: &'a RecordedProcessIdentity,
            daemon: &'a RecordedProcessIdentity,
        ) -> JobGroups<'a> {
            let directory = self
                .evidence
                .get_or_init(|| tempfile::tempdir().expect("evidence"));
            JobGroups::new(
                worker,
                ProcessIdentityValidationPolicy::ExactCommand,
                daemon,
                directory.path().join("stop.jsonl"),
            )
        }

        /// Stop the job, for at most `limit`, and confirm it: the outcome's
        /// reason, `terminated` for a proven end.
        fn stop_within(
            &self,
            worker: &RecordedProcessIdentity,
            daemon: &RecordedProcessIdentity,
            limit: Option<Duration>,
        ) -> String {
            let mut groups = self.groups(worker, daemon);
            let stop = groups.stop(
                self,
                &JobStopRequest {
                    log_path: None,
                    caller: "test",
                    reason: "timeout",
                    grace: GRACE,
                    limit,
                },
                &mut || {},
            );
            if stop == Err(STOP_TIME_LIMIT.to_owned()) {
                return STOP_TIME_LIMIT.to_owned();
            }
            let result = groups.confirm_absent(self, None);
            assert_eq!(result.terminated, result.reason == "terminated");
            result.reason
        }

        fn stop(
            &self,
            worker: &RecordedProcessIdentity,
            daemon: &RecordedProcessIdentity,
        ) -> String {
            self.stop_within(worker, daemon, None)
        }
    }

    impl ProcessIdentityHost for Table {
        fn get_pgid(&self, pid: i32) -> Option<i32> {
            self.row(pid).map(|process| process.row.pgid)
        }
        fn probe_ps_identity(&self, pid: i32) -> IdentityProbeOutput {
            if let Some(next) = self.reuse.borrow_mut().take_if(|next| next.row.pid == pid) {
                self.remove(&[pid]);
                self.processes.borrow_mut().push(next);
            }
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
            self.look_takes.set(Duration::ZERO);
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
            self.now.get().as_secs_f64()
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
            self.now.set(self.now.get() + self.look_takes.get());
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
        let spent = table.now.get();
        assert!(spent < GRACE / 6, "waited {spent:?} for nothing");
    }

    #[test]
    fn a_pid_reused_between_the_look_and_the_capture_is_not_the_jobs() {
        // The CLI's PID passes to a stranger that leads its own session.
        let table = job(Some(0), None);
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        let mut stranger = process(CLI, 1, CLI, CLI, None);
        stranger.birth = 999;
        *table.reuse.borrow_mut() = Some(stranger);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(WORKER, Term)]);
        assert!(table.row(CLI).is_some());

        // The same for one known by its parent alone, so that the number of
        // its group and session is the stranger's too: reported, not signaled.
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table
            .processes
            .borrow_mut()
            .push(process(32, WRAPPER, 32, 32, None));
        let mut stranger = process(32, 1, 32, 32, None);
        stranger.birth = 999;
        *table.reuse.borrow_mut() = Some(stranger);
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:32");
        assert!(table.signaled().iter().all(|(pgid, _)| *pgid != 32));
        assert!(table.row(32).is_some());
    }

    #[test]
    fn a_stop_cut_short_after_its_term_is_finished_by_a_later_one() {
        let table = job(Some(0), None);
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        // One that left the session and ignores TERM too, its parent the
        // wrapper that the TERM ends.
        table
            .processes
            .borrow_mut()
            .push(process(32, WRAPPER, 32, 32, None));
        let cut = Some(Duration::from_secs(10));
        assert_eq!(table.stop_within(&worker, &daemon, cut), STOP_TIME_LIMIT);
        let asked = [(WORKER, Term), (CLI, Term), (32, Term)];
        assert_eq!(table.signaled(), asked);
        table.remove(&[SESSION, DAEMON, 40]);

        // Nothing recorded in the row is left. A stop with no time only looks.
        let none = Some(Duration::ZERO);
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        assert_eq!(table.stop_within(&worker, &daemon, none), STOP_TIME_LIMIT);
        assert_eq!(table.signaled(), asked);

        // The next one has what is left of the one grace, and asks no group
        // twice.
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled()[3..], [(CLI, Kill), (32, Kill)]);
        assert_eq!(table.signals.borrow()[3].2, GRACE.as_secs());
        assert!(!table.groups(&worker, &daemon).may_survive(&table));
    }

    #[test]
    fn evidence_that_cannot_be_kept_or_read_ends_no_job() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("stop.jsonl");
        std::fs::create_dir(&path).expect("unusable evidence");
        table.evidence.set(directory).expect("evidence");
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        assert_eq!(table.stop(&worker, &daemon), "process-group-still-live");
        assert_eq!(table.signaled(), []);
        table.remove(&[WORKER, WRAPPER, CLI]);
        assert_eq!(table.stop(&worker, &daemon), "stop-evidence-unreadable");
    }

    #[test]
    fn slow_looks_take_nothing_from_the_grace() {
        let table = job(Some(50), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.look_takes.set(Duration::from_secs(20));
        // The looks before the TERM alone take 40 of the 60 seconds.
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(WORKER, Term), (CLI, Term)]);
        assert!(table.signals.borrow()[0].2 >= 40, "the looks were quick");
    }

    #[test]
    fn a_failed_look_or_an_unverified_worker_is_no_absence() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        // What the TERM would leave behind is not known, so none is sent.
        table.unreadable.set(true);
        assert_eq!(table.stop(&worker, &daemon), "process-group-still-live");
        assert_eq!(table.signaled(), []);
        table.remove(&[WORKER, WRAPPER]);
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
