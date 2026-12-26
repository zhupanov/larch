//! CI on one commit, the landing, its recording, and the post-merge check
//! (section 6, CI, locks, landing and post-merge).

use super::{
    CiWaitArgs, LandArgs, LandRecordArgs, Outcome, PostMergeArgs, Run, Verb,
    authorizing::{Authorized, authorize},
    binding::{Pace, with_forge},
    gating::{gated_wait, gated_wait_after},
    land_check::{check_one, ci_line},
    locks::{self, Taken, lock_dir, started, take, try_lock, unlock},
    read_file,
    recording::{CheckedResult, StateLock},
    reviewing,
    scripted::{GitWorkspace, MergeInFailure, Workspace, await_head, merge_target_in},
    steps::{question_reads, step_status},
    unfinished,
};
use larch_core::hex_lower;
use larch_core::implement_epic::{
    ci::{self, CiVerdict, Decision},
    ci_absence::Evidence,
    elsewhere::{self, Elsewhere, Standing, merged_at},
    forge::{
        Approvals, Authorization, ChangeRequest, ChangeState, DefaultCi, Failure, FailureKind,
        ForgeKind, Gate, LiftMerge, LiftReport, LiftRequest, MergeResult, Mergeability, RebaseWait,
        Recovery, RepoSettings, Review, ReviewKind, RunForge, RunFuture, StillAuthorized,
        UpdateResult,
    },
    handback::{
        recording::{approval_line, digest},
        unfinished::LandingEffects,
    },
    holder,
    identity::{StackResult, stack_change, step_prs},
    landing::{
        AfterRebase, BringUp, Checked, KeptSquash, MergeCall, Outcome as Landing, SENT_SECONDS,
        SETTLE_POLL_SECONDS, SentMerge, Settle, Ticket, after_rebase, ahead, bring_up, check_given,
        kept_commit_merged, kept_commit_methods, kept_commit_project, kept_commit_squash,
        kept_commit_squash_step, landing_project, lift_log_note, lock_line, lock_name, lock_pid,
        may_lift, merge_methods, printed_lift_lines, same_change, settle, settle_merge,
        ticket_holder, ticket_line, tickets_name, wants_approvals,
    },
    last_line,
    lift::{self, left, lift_settings},
    ops::{Effect, Op, apply, write_heads},
    reviewed::Verdict,
    scheduler,
    settings::{MergeMethod, Settings, limits},
    table::{Step, StepKind, StepState, one_line, project_of},
    timeline::{self, Holder, LandingNote, RequestKey, Stop, Waiter},
    utc_now, utc_seconds, waiting,
};
use sha2::{Digest as _, Sha256};
use std::fmt::Write as _;
use std::io::Write as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
};

/// A step's merge sent whose outcome no landing has learned yet.
pub(super) const MERGE_SENT: &str = "merge-sent.tsv";

/// Re-read a change until the forge has settled its mergeability, within
/// the merge-status wait (GitHub reports `unknown` briefly after a push).
///
/// # Errors
/// A forge read that failed.
pub async fn settled_mergeability(
    forge: &dyn RunForge,
    pace: &Pace,
    pr: &str,
) -> Result<ChangeRequest, String> {
    let start = pace.now();
    loop {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        let waited = u64::try_from(pace.now() - start).unwrap_or(0);
        if change.mergeable != Mergeability::Pending || waited >= limits::MERGE_STATUS_SECONDS {
            return Ok(change);
        }
        pace.sleep(limits::LOCK_POLL_SECONDS).await;
    }
}

/// Settle a change's merge status under protocol 2: read it, read its
/// approvals while one is owed and none is known to be left, and ask for a
/// recheck each poll the rule says, until the rule settles it.
///
/// # Errors
/// A forge read that failed.
pub async fn settle_change(
    forge: &dyn RunForge,
    pace: &Pace,
    pr: &str,
    marked_ready: bool,
) -> Result<(ChangeRequest, Settle), String> {
    let start = pace.now();
    let mut approvals: Option<Approvals> = None;
    loop {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        if wants_approvals(&change, approvals.as_ref()) {
            approvals = Some(
                forge
                    .approvals_state(pr)
                    .await
                    .map_err(|error| error.to_string())?,
            );
        }
        let waited = u64::try_from(pace.now() - start).unwrap_or(0);
        match settle(
            pr,
            forge.kind(),
            &change,
            approvals.as_ref(),
            marked_ready,
            waited,
        ) {
            Settle::Again { recheck } => {
                if recheck {
                    forge
                        .recheck_mergeability(pr)
                        .await
                        .map_err(|error| error.to_string())?;
                }
                pace.sleep(SETTLE_POLL_SECONDS).await;
            }
            settled => return Ok((change, settled)),
        }
    }
}

/// The result of waiting for CI on one commit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CiResult {
    pub verdict: CiVerdict,
    pub lines: Vec<String>,
    /// The optional checks, by id, a protocol-2 wait stopped waiting for.
    pub waived: BTreeSet<String>,
    /// What showed a protocol-2 wait on GitHub no CI.
    pub absence: Option<Evidence>,
}

/// How a wait or a landing says that checks which should come did not (#9771).
pub(super) const CI_UNSTARTED: &str = "CI never started";

/// What ended a CI wait without a verdict.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CiStopKind {
    /// The PR's head is no longer the one waited on.
    MovedHead,
    Closed,
    /// A forge read failed.
    Read,
    /// The wait's limit passed.
    TimedOut,
    /// The input or a forge write was refused, or a write failed.
    Refused,
    /// Checks that should come never registered (GitHub, #9771).
    Unstarted,
    /// What the target requires can't be read (GitHub, #9771).
    Unread,
}

/// A CI wait that ended without a verdict; read as text, it is `why`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CiStop {
    pub kind: CiStopKind,
    pub why: String,
    /// The head, the target and the evidence of [`CiStopKind::Unstarted`].
    pub shown: String,
}

impl CiStop {
    pub(super) const fn new(kind: CiStopKind, why: String) -> Self {
        Self {
            kind,
            why,
            shown: String::new(),
        }
    }

    fn read(error: &larch_core::implement_epic::forge::Failure) -> Self {
        Self::new(CiStopKind::Read, error.to_string())
    }

    /// The reason a scripted step falls back for.
    pub(super) fn reason(&self) -> String {
        let kind = match self.kind {
            CiStopKind::MovedHead => "moved head",
            CiStopKind::Closed => "closed PR",
            CiStopKind::Read => "failed CI read",
            CiStopKind::TimedOut => "CI timeout",
            CiStopKind::Refused | CiStopKind::Unstarted => "failed CI wait",
            CiStopKind::Unread => "unread requirement",
        };
        format!("{kind}: {}", self.why)
    }
}

impl std::ops::Deref for CiStop {
    type Target = str;

    fn deref(&self) -> &str {
        &self.why
    }
}

impl std::fmt::Display for CiStop {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.why)
    }
}

impl From<CiStop> for String {
    fn from(stop: CiStop) -> Self {
        stop.why
    }
}

pub(super) fn fetch_related(path: &str) -> bool {
    path == ".gitmodules"
        || path == ".lfsconfig"
        || path == ".gitattributes"
        || path.starts_with(".githooks/")
}

/// Wait for CI on `head` of `pr` (section 6, Wait for CI on one commit): a 30 s poll and a 2 h limit.
/// A retry the forge holds back because the job's run is still going is
/// asked again at the next poll, no retry spent.
///
/// # Errors
/// Fails when the PR's head is no longer `head`, the PR is closed, the
/// forge refuses a retry for any other reason, or the limit passes.
pub async fn ci_wait(
    forge: &dyn RunForge,
    pace: &Pace,
    pr: &str,
    head: &str,
) -> Result<CiResult, CiStop> {
    let project = project_of(pr)
        .ok_or_else(|| CiStop::new(CiStopKind::Refused, format!("`{pr}` is no PR")))?
        .to_owned();
    let requires_checks = forge
        .requires_checks(&project)
        .await
        .map_err(|error| CiStop::read(&error))?;
    let start = pace.now();
    let mut retries: BTreeMap<String, u32> = BTreeMap::new();
    let mut rerun = Vec::new();
    loop {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| CiStop::read(&error))?;
        if change.state == ChangeState::Closed {
            return Err(CiStop::new(CiStopKind::Closed, format!("{pr} is closed")));
        }
        if change.state == ChangeState::Open && change.head != head {
            return Err(CiStop::new(
                CiStopKind::MovedHead,
                format!("{pr}'s head is no longer {head}"),
            ));
        }
        let checks = forge
            .checks(&project, head)
            .await
            .map_err(|error| CiStop::read(&error))?;
        let elapsed = u64::try_from(pace.now() - start).unwrap_or(0);
        match ci::decide(&checks, &retries, elapsed, requires_checks) {
            Decision::Final(verdict) => {
                let base = if verdict == CiVerdict::Green {
                    forge
                        .base_durations(&project, &change.base)
                        .await
                        .unwrap_or_default()
                } else {
                    BTreeMap::new()
                };
                let diff = forge
                    .diff(&project, &change.base, head)
                    .await
                    .unwrap_or_default();
                let fetch_changed = diff.keys().any(|path| fetch_related(path));
                let lines = ci::render(verdict, &checks, &rerun, &base, &change.url, fetch_changed);
                return Ok(CiResult {
                    verdict,
                    lines,
                    waived: BTreeSet::new(),
                    absence: None,
                });
            }
            Decision::Retry(jobs) => {
                for job in jobs {
                    match forge.retry_job(&project, &job.job).await {
                        Ok(_) => {
                            *retries.entry(job.label()).or_default() += 1;
                            rerun.push(job);
                        }
                        // Asked again at the next poll, no retry spent.
                        Err(error) if error.kind == FailureKind::StillRunning => {
                            eprintln!("{}", ci::rerun_held_line(&job, &error));
                        }
                        Err(error) => {
                            return Err(CiStop::new(CiStopKind::Refused, error.to_string()));
                        }
                    }
                }
            }
            Decision::Wait => {}
        }
        if elapsed >= limits::CI_LIMIT_SECONDS {
            return Err(CiStop::new(
                CiStopKind::TimedOut,
                format!(
                    "CI on {head} did not finish within {} s",
                    limits::CI_LIMIT_SECONDS
                ),
            ));
        }
        pace.sleep(limits::CI_POLL_SECONDS).await;
    }
}

/// Ask a forge read again after a failure (protocol 2's patient reads):
/// every failure but not-found is asked again after the poll, the pause cut
/// to what is left before `limit_at`, up to 5 tries in all. Each failure
/// asked again is said on stderr and kept in `notes`. Writes never come here.
///
/// # Errors
/// The forge's error on not-found, on the fifth failure, or with no time left.
pub(super) async fn patient<'f, T>(
    pace: &Pace,
    limit_at: i64,
    what: &str,
    notes: &mut Vec<String>,
    mut read: impl FnMut() -> RunFuture<'f, T>,
) -> Result<T, String> {
    let mut tries = 0;
    loop {
        let error = match read().await {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        tries += 1;
        let pause = u64::try_from(limit_at - pace.now())
            .unwrap_or(0)
            .min(limits::CI_POLL_SECONDS);
        let missing = matches!(
            error.kind,
            FailureKind::NotFound | FailureKind::RelatedNotFound
        );
        if missing || tries >= limits::CI_READ_TRIES || pause == 0 {
            return Err(error.to_string());
        }
        let line = format!(
            "GET {what} failed, asked again in {pause}s ({tries} of {}): {error}",
            limits::CI_READ_TRIES
        );
        eprintln!("{line}");
        notes.push(line);
        pace.sleep(pause).await;
    }
}

/// The CI wait a run of `protocol` uses: protocol 2's gated wait, or
/// version 58's wait on the head's checks.
///
/// # Errors
/// The wait's failure.
pub async fn ci_wait_for(
    forge: &dyn RunForge,
    pace: &Pace,
    protocol: u8,
    pr: &str,
    head: &str,
    start: bool,
) -> Result<CiResult, CiStop> {
    if protocol == 2 {
        gated_wait(forge, pace, pr, head, start, &mut Vec::new()).await
    } else {
        ci_wait(forge, pace, pr, head).await
    }
}

pub fn ci_wait_verb(args: &CiWaitArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let protocol = run.protocol()?;
    if args.start && protocol != 2 {
        return Err("--start needs a protocol-2 run; this run is protocol 1".to_owned());
    }
    with_forge(&run.epic(), async |forge, pace| {
        let result = ci_wait_for(forge, pace, protocol, &args.pr, &args.head, args.start).await?;
        Ok(Outcome::ok(result.lines))
    })
}

/// Hold the machine-wide lock of one repository under protocol 1, logging
/// version 58's `wait: landing lock held by ...` every 5 minutes while
/// waiting. No ticket is taken: the lock goes to whichever landing polls
/// first.
async fn acquire_v58(
    pace: &Pace,
    run: &Run,
    step: &str,
    path: &Path,
    line: &str,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let mut noted = pace.now();
    while !try_lock(path, line)? {
        if pace.now() - noted >= i64::try_from(limits::LOCK_NOTE_SECONDS).unwrap_or(300) {
            noted = pace.now();
            let holder = fs::read_to_string(path).unwrap_or_default();
            run.log(
                step,
                &waiting::log_line(
                    &utc_now(),
                    "wait",
                    &format!("landing lock held by {}", holder::shown(&holder)),
                ),
            )?;
        }
        pace.sleep(limits::LOCK_POLL_SECONDS).await;
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    static TEST_PID: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    static TEST_STOP: std::cell::RefCell<Option<std::sync::Arc<std::sync::Mutex<Option<&'static str>>>>> =
        const { std::cell::RefCell::new(None) };
    static TEST_POLL_MILLIS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static TEST_ENDLESS_QUEUE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Land this thread's steps as process `pid`, so one test runs several
/// landings of one project.
#[cfg(test)]
pub fn set_test_pid(pid: Option<u32>) {
    TEST_PID.with(|slot| slot.set(pid));
}

/// Stop this thread's waiting landings by the signal `stop` names, once set.
#[cfg(test)]
pub fn set_test_stop(stop: Option<std::sync::Arc<std::sync::Mutex<Option<&'static str>>>>) {
    TEST_STOP.with(|slot| *slot.borrow_mut() = stop);
}

/// Make each of this thread's lock polls also take `millis` of real time.
#[cfg(test)]
pub fn set_test_poll_millis(millis: u64) {
    TEST_POLL_MILLIS.with(|slot| slot.set(millis));
}

/// Let this thread's landings wait for a lock without a limit: a fake clock
/// runs past it before another thread of the test has let the lock go.
#[cfg(test)]
pub fn set_test_endless_queue(endless: bool) {
    TEST_ENDLESS_QUEUE.with(|slot| slot.set(endless));
}

/// How long a landing waits for its project's lock.
#[cfg(not(test))]
const fn queue_seconds() -> u64 {
    limits::LANDING_QUEUE_SECONDS
}

#[cfg(test)]
fn queue_seconds() -> u64 {
    if TEST_ENDLESS_QUEUE.with(std::cell::Cell::get) {
        u64::MAX
    } else {
        limits::LANDING_QUEUE_SECONDS
    }
}

/// The landing's process: its pid names its locks and its ticket.
fn own_pid() -> u32 {
    #[cfg(test)]
    if let Some(pid) = TEST_PID.with(std::cell::Cell::get) {
        return pid;
    }
    std::process::id()
}

/// What stops a protocol-2 landing: `HUP`, `INT` or `TERM`.
enum Stops {
    #[cfg_attr(test, allow(dead_code))] // tests catch no signal
    Signals {
        hangup: tokio::signal::unix::Signal,
        interrupt: tokio::signal::unix::Signal,
        terminate: tokio::signal::unix::Signal,
    },
    #[cfg(test)]
    Test(std::sync::Arc<std::sync::Mutex<Option<&'static str>>>),
    Never,
}

impl Stops {
    /// Catch the stop signals from here on; none when they cannot be caught.
    /// Tests catch none and read the stop `set_test_stop` gives instead.
    fn catch() -> Self {
        #[cfg(test)]
        {
            TEST_STOP
                .with(|slot| slot.borrow().clone())
                .map_or(Self::Never, Self::Test)
        }
        #[cfg(not(test))]
        {
            use tokio::signal::unix::{SignalKind, signal};
            match (
                signal(SignalKind::hangup()),
                signal(SignalKind::interrupt()),
                signal(SignalKind::terminate()),
            ) {
                (Ok(hangup), Ok(interrupt), Ok(terminate)) => Self::Signals {
                    hangup,
                    interrupt,
                    terminate,
                },
                _ => Self::Never,
            }
        }
    }

    /// The signal that stops the landing, when it comes. A test's stop is
    /// read whenever the landing's task runs.
    async fn next(&mut self) -> &'static str {
        match self {
            Self::Signals {
                hangup,
                interrupt,
                terminate,
            } => {
                tokio::select! {
                    _ = hangup.recv() => "HUP",
                    _ = interrupt.recv() => "INT",
                    _ = terminate.recv() => "TERM",
                }
            }
            #[cfg(test)]
            Self::Test(stop) => {
                std::future::poll_fn(|_| {
                    stop.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .map_or(Poll::Pending, Poll::Ready)
                })
                .await
            }
            Self::Never => std::future::pending().await,
        }
    }

    /// The signal that has come, asked without waiting.
    fn arrived(&mut self) -> Option<&'static str> {
        let next = std::pin::pin!(tokio::task::unconstrained(self.next()));
        match next.poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(signal) => Some(signal),
            Poll::Pending => None,
        }
    }

    /// Sleep one lock poll, of `seconds`; the signal that came meanwhile, if
    /// one did.
    async fn pause(&mut self, pace: &Pace, seconds: u64) -> Option<&'static str> {
        #[cfg(test)]
        {
            let millis = TEST_POLL_MILLIS.with(std::cell::Cell::get);
            if millis > 0 {
                std::thread::sleep(std::time::Duration::from_millis(millis));
            }
            if let Self::Test(stop) = self {
                pace.sleep(seconds).await;
                return *stop
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
        tokio::select! {
            () = pace.sleep(seconds) => None,
            signal = self.next() => Some(signal),
        }
    }
}

/// A stop signal while a landing holds its project's lock (#9774). It drops
/// the landing at its next wait, except while a lift or a recovery may have
/// changed an approval setting: the landing then ends itself once the
/// settings are restored or their record is kept.
struct Halt {
    /// This landing's own look at the signals, beside `land_locked`'s wait.
    stops: Mutex<Stops>,
    seen: Mutex<Option<&'static str>>,
    shielded: AtomicBool,
}

impl Halt {
    const fn new(stops: Stops) -> Self {
        Self {
            stops: Mutex::new(stops),
            seen: Mutex::new(None),
            shielded: AtomicBool::new(false),
        }
    }

    fn shield(&self, on: bool) {
        self.shielded.store(on, Ordering::SeqCst);
    }

    /// `Err` once a stop signal has come, asked without waiting.
    fn check(&self) -> Result<(), String> {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if seen.is_none() {
            *seen = self
                .stops
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .arrived();
        }
        seen.map_or(Ok(()), |signal| Err(format!("stopped by {signal}")))
    }
}

/// A lock request under protocol 2: who asks, for which lock, and how.
struct Request<'a> {
    step: &'a str,
    epic: &'a str,
    run_dir: &'a Path,
    project: &'a str,
    lock: &'a Path,
    /// The queue's directory beside the lock.
    tickets: &'a Path,
    line: &'a str,
    pid: u32,
    waiter: Waiter,
}

/// A ticket this landing put in its project's queue, removed when dropped:
/// on the take, and on any end while waiting.
struct Placed {
    path: std::path::PathBuf,
}

impl Drop for Placed {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Put `ticket` in the queue `dir`, whole: written to a file of this
/// landing's own, then renamed into place.
fn place(dir: &Path, ticket: Ticket, line: &str) -> Result<Placed, String> {
    let name = ticket.name();
    let temporary = dir.join(format!(".{name}.new-{}", uuid::Uuid::new_v4().simple()));
    fs::write(&temporary, line).map_err(|error| format!("{}: {error}", temporary.display()))?;
    let path = dir.join(&name);
    if let Err(error) = fs::rename(&temporary, &path) {
        let _ = fs::remove_file(&temporary);
        return Err(format!(
            "the landing queue can't be written: {}: {error}",
            path.display()
        ));
    }
    Ok(Placed { path })
}

/// The tickets in the queue `dir`. A queue that can't be listed is asked
/// again, up to 5 tries, and never read as empty.
fn queue(dir: &Path) -> Result<Vec<Ticket>, String> {
    let mut last = String::new();
    for _ in 0..5 {
        let listed = fs::create_dir_all(dir).and_then(|()| fs::read_dir(dir));
        match listed {
            Ok(entries) => {
                return Ok(entries
                    .filter_map(Result::ok)
                    .filter_map(|entry| Ticket::parse(&entry.file_name().to_string_lossy()))
                    .collect());
            }
            Err(error) => last = error.to_string(),
        }
    }
    Err(format!(
        "the landing queue {} can't be listed after 5 tries: {last}",
        dir.display()
    ))
}

/// The ticket asked at `seconds` by `pid`. A clock that can't be read
/// names no ticket.
fn ticket_at(seconds: i64, pid: u32) -> Result<Ticket, String> {
    let asked = u64::try_from(seconds)
        .map_err(|_| format!("the clock can't be read ({seconds}): no ticket is named"))?;
    Ok(Ticket { asked, pid })
}

/// How a wait in the queue ended.
enum Waited {
    Taken,
    Stopped(&'static str),
    /// The wait's limit ran out.
    TimedOut,
}

/// The line of the ticket `request` waits with.
fn own_ticket(request: &Request<'_>) -> String {
    let run_dir = request.run_dir.display().to_string();
    let line = ticket_line(request.pid, request.step, request.epic, &run_dir);
    started(request.pid, &line)
}

/// A ticket's line, and whether its landing may still wait. A ticket that
/// can't be read is judged by the pid in its name.
fn waiting_ticket(dir: &Path, ticket: Ticket) -> (String, bool) {
    let text = fs::read_to_string(dir.join(ticket.name())).unwrap_or_default();
    let held = if holder::pid(&text) == Some(ticket.pid) {
        locks::held(&text)
    } else {
        locks::held(&format!("{}\n", ticket.pid))
    };
    (text, held)
}

/// Hold the machine-wide lock of one repository under protocol 2, in the
/// order the landings asked for it: `asks` before the first try, a ticket in
/// the queue while it must wait, the `waits` note when it starts and a
/// `still waits` note every 5 minutes, and `takes` or `gives up` at the end.
/// A `wait` line always means CI. Returns whether it holds the lock: `false`
/// after [`limits::LANDING_QUEUE_SECONDS`] without it, its ticket removed.
async fn acquire(
    pace: &Pace,
    run: &Run,
    request: &Request<'_>,
    stops: &mut Stops,
) -> Result<bool, String> {
    let asked = pace.now();
    let key = RequestKey {
        project: request.project.to_owned(),
        waiter: request.waiter,
        asked: utc_seconds(asked),
        pid: request.pid,
    };
    let note = |note: LandingNote| {
        run.log(
            request.step,
            &timeline::line(&utc_now(), "note", &note.to_string()),
        )
    };
    note(LandingNote::Asks(key.clone()))?;
    let waited = wait_in_turn(pace, request, asked, stops, &note).await;
    let seconds = u64::try_from(pace.now() - asked).unwrap_or(0);
    // An error after the take lets the lock go: `unlock` removes it only
    // while it holds this landing's own line.
    match waited {
        Ok(Waited::Taken) => note(LandingNote::Takes { key, seconds })
            .map(|()| true)
            .inspect_err(|_| unlock(request.lock, request.line)),
        Ok(Waited::TimedOut) => note(LandingNote::GivesUp {
            key,
            seconds,
            stop: Stop::Timeout,
        })
        .map(|()| false),
        Ok(Waited::Stopped(signal)) => {
            note(LandingNote::GivesUp {
                key,
                seconds,
                stop: Stop::Signal(signal.to_owned()),
            })?;
            Err(format!("stopped by {signal}"))
        }
        Err(why) => {
            unlock(request.lock, request.line);
            let _ = note(LandingNote::GivesUp {
                key,
                seconds,
                stop: Stop::Exit(1),
            });
            Err(why)
        }
    }
}

/// Try once to take the lock for the ticket `own`, with no ticket ahead of
/// it. Reading the queue and the take itself both spend the wait, so the
/// limit is looked at right before the take and after it: `None` once
/// nothing is `left`, the lock let go.
fn take_turn(
    request: &Request<'_>,
    own: Ticket,
    left: &impl Fn() -> u64,
) -> Result<Option<Taken>, String> {
    if left() == 0 {
        return Ok(None);
    }
    let taken = take(request.lock, request.line)?;
    if taken == Taken::No {
        return Ok(Some(taken));
    }
    // A ticket that came before this one while the queue was read and the
    // lock taken keeps its turn: the lock is let go again.
    let dir = request.tickets;
    let overtaken = ahead(&queue(dir)?, own)
        .iter()
        .any(|ticket| waiting_ticket(dir, *ticket).1);
    let late = left() == 0;
    if overtaken || late {
        unlock(request.lock, request.line);
    }
    Ok(if late {
        None
    } else if overtaken {
        Some(Taken::No)
    } else {
        Some(taken)
    })
}

async fn wait_in_turn(
    pace: &Pace,
    request: &Request<'_>,
    asked: i64,
    stops: &mut Stops,
    note: &(dyn Fn(LandingNote) -> Result<(), String> + Sync),
) -> Result<Waited, String> {
    let project = request.project;
    let dir = request.tickets;
    let ticket_text = own_ticket(request);
    let mut own = ticket_at(asked, request.pid)?;
    let mut placed: Option<Placed> = None;
    let mut noted = asked;
    let mut waits_noted = false;
    let left = || {
        let waited = u64::try_from(pace.now() - asked).unwrap_or(0);
        queue_seconds().saturating_sub(waited)
    };
    loop {
        // At the top of every pass, the one that asks for a new ticket too.
        if left() == 0 {
            return Ok(Waited::TimedOut);
        }
        let tickets = queue(dir)?;
        if placed.is_some() && !tickets.contains(&own) {
            note(LandingNote::TicketGone {
                project: project.to_owned(),
            })?;
            own = ticket_at(pace.now(), request.pid)?;
            placed = Some(place(dir, own, &ticket_text)?);
            continue;
        }
        let mut behind = None;
        for other in ahead(&tickets, own) {
            let path = dir.join(other.name());
            let (text, held) = waiting_ticket(dir, other);
            let holder = ticket_holder(&text).and_then(Holder::parse);
            if held {
                behind = behind.or(Some(holder));
            } else if fs::read_to_string(&path).unwrap_or_default() == text
                && fs::remove_file(&path).is_ok()
                && let Some(holder) = holder
            {
                note(LandingNote::PassesOver {
                    project: project.to_owned(),
                    holder,
                    pid: other.pid,
                })?;
            }
        }
        if behind.is_none() {
            let Some(taken) = take_turn(request, own, &left)? else {
                return Ok(Waited::TimedOut);
            };
            if taken != Taken::No {
                if let Taken::Over(dead) = taken
                    && let (Some(holder), Some(pid)) =
                        (Holder::of_lock_line(&dead), lock_pid(&dead))
                {
                    note(LandingNote::TakesOver {
                        project: project.to_owned(),
                        holder,
                        pid,
                    })?;
                }
                return Ok(Waited::Taken);
            }
        }
        if placed.is_none() {
            placed = Some(place(dir, own, &ticket_text)?);
        }
        let holder = Holder::of_lock_line(&fs::read_to_string(request.lock).unwrap_or_default());
        let note_due =
            pace.now() - noted >= i64::try_from(limits::LOCK_NOTE_SECONDS).unwrap_or(300);
        let behind = behind.flatten();
        let wait = match holder {
            Some(holder) if !waits_noted => Some(LandingNote::Waits {
                project: project.to_owned(),
                holder,
                behind,
            }),
            Some(holder) if note_due => Some(LandingNote::StillWaits {
                project: project.to_owned(),
                holder,
                behind,
                seconds: u64::try_from(pace.now() - asked).unwrap_or(0),
            }),
            _ => None,
        };
        if let Some(wait) = wait {
            noted = pace.now();
            waits_noted = true;
            note(wait)?;
        }
        let poll = limits::LOCK_POLL_SECONDS.min(left());
        if let Some(signal) = stops.pause(pace, poll).await {
            return Ok(Waited::Stopped(signal));
        }
    }
}

/// One landing's context.
struct Lander<'a> {
    forge: &'a dyn RunForge,
    pace: &'a Pace,
    run: &'a Run,
    workspace: &'a dyn Workspace,
    step: Step,
    /// The step's row as the landing first read it.
    row: &'a Step,
    settings: Settings,
    red: Vec<String>,
    /// The run's protocol: 2 takes the protocol-2 forge calls (rule 11).
    protocol: u8,
    /// Whether an owed approval may be lifted (#9204): protocol 2, and an
    /// `issue` or `reformat` step.
    lifts: bool,
    /// What was read before the project's lock.
    pre: Before,
    /// The `approvals` lines of the lifts made, printed before the heads.
    approvals: Vec<String>,
    halt: &'a Halt,
}

/// What a landing reads of its PRs before the project's lock.
#[derive(Default)]
struct Before {
    /// Each PR's authorization and the head it was read at: the first lift
    /// pass at that head uses it.
    lifts: BTreeMap<String, (String, Authorized)>,
    /// Each PR's target, read before the `reviewed` gate judged it.
    targets: BTreeMap<String, String>,
}

/// Why the landing of the step read as `row` may not go on, by the table as
/// it is now (protocol 2): the step changed, or a step it waits for is no
/// longer free.
fn held(run: &Run, row: &Step) -> Result<Option<Landing>, String> {
    let table = run.table()?;
    if table.protocol != 2 {
        return Ok(None);
    }
    let same = |now: &&Step| now.state == row.state && now.mr == row.mr && now.head == row.head;
    let why = table.get(&row.name).filter(same).map_or_else(
        || Some("the step changed".to_owned()),
        |now| scheduler::unmet(&table, now),
    );
    Ok(why.map(Landing::Blocked))
}

/// Whether `change` is still the one a merge was decided for: open, marked
/// ready, at `head`, into `target`, by a merge queue or not.
fn unchanged(change: &ChangeRequest, head: &str, target: Option<&str>, queue: bool) -> bool {
    change.state == ChangeState::Open
        && !change.draft
        && change.head == head
        && Some(change.base.as_str()) == target
        && change.queue == queue
}

/// The pass's end for an approval `pr` still owes: `review-required <PR>
/// <why>`.
fn required(attempt: &Attempt, why: String) -> Next {
    Next::Done(Some(Landing::ReviewRequired {
        pr: attempt.pr.clone(),
        why,
    }))
}

/// Whether what authorizes a lift now is still `authorization`, else why not.
fn still_by(now: Authorized, authorization: &Authorization) -> Result<(), String> {
    match now {
        Authorized::Yes(now) if now == *authorization => Ok(()),
        Authorized::Yes(now) => Err(format!(
            "now authorized by {} {} instead",
            now.kind.as_str(),
            now.reference
        )),
        Authorized::No(why) => Err(why),
        Authorized::NotCarried(record) => Err(format!("not carried: {record}")),
    }
}

/// The pass's end when `pr`, its base or its CI can't be read just before a
/// merge: nothing shows that the head is still fresh.
fn unread_again(pr: &str, why: &str) -> Next {
    Next::Done(Some(Landing::Blocked(format!(
        "{pr} can't be read again before its merge: {why}"
    ))))
}

/// One PR's landing state.
struct Attempt {
    pr: String,
    expected: String,
    agreed: String,
    merge_commit: Option<String>,
    /// Whether this landing, or an earlier one it checks, sent a merge of it.
    sent: bool,
    /// The target the `reviewed` gate last passed.
    target: Option<String>,
    /// The head's CI verdict, green or none, as this landing last waited for
    /// it.
    settled: Option<(String, CiVerdict)>,
    /// The optional checks that wait stopped waiting for, by id.
    waived: BTreeSet<String>,
    /// What showed that wait no CI (GitHub), good for its head and target.
    absence: Option<Evidence>,
    /// The first read found the base stale: bringing it in is no advance.
    stale_start: Option<bool>,
    /// The advances of the target brought in.
    advances: u32,
    /// The methods the forge refused a lift's merge by.
    refused: Vec<MergeMethod>,
}

/// What a lift is sent on: the PR, its head and target, the optional checks
/// its CI wait left out, and what showed that wait no CI.
type LiftFacts<'a> = (
    &'a str,
    &'a str,
    Option<&'a str>,
    &'a BTreeSet<String>,
    Option<&'a Evidence>,
);

enum Next {
    Again,
    /// The base was brought in and its CI settled: no try is used up.
    BroughtIn,
    /// The PR merged at another head than this landing's: judge that one.
    Elsewhere,
    Done(Option<Landing>),
}

impl Lander<'_> {
    fn log(&self, phase: &str, text: &str) -> Result<(), String> {
        self.run
            .log(&self.step.name, &waiting::log_line(&utc_now(), phase, text))
    }

    /// The `merged` line, `<PR> <merge commit>` under both protocols.
    fn log_merged(&self, pr: &str, commit: &str) -> Result<(), String> {
        let merged = timeline::Merged {
            pr: pr.to_owned(),
            commit: commit.to_owned(),
        };
        self.log("merged", &merged.to_string())
    }

    async fn same_change(
        &self,
        project: &str,
        base: &str,
        left: &str,
        right: &str,
    ) -> Result<bool, String> {
        let left = self
            .forge
            .diff(project, base, left)
            .await
            .map_err(|error| error.to_string())?;
        let right = self
            .forge
            .diff(project, base, right)
            .await
            .map_err(|error| error.to_string())?;
        Ok(same_change(&left, &right))
    }

    /// Wait for CI on the expected head; `Some` ends the pass. Under protocol
    /// 2 a head that moved meanwhile is judged by the next pass.
    async fn ci_settled(
        &mut self,
        attempt: &mut Attempt,
        allow_none: bool,
    ) -> Result<Option<Next>, String> {
        let protocol = self.run.protocol()?;
        let text = if protocol == 2 {
            timeline::Wait {
                pr: attempt.pr.clone(),
                head: attempt.expected.clone(),
            }
            .to_string()
        } else {
            format!("CI on {} {}", attempt.pr, attempt.expected)
        };
        self.log("wait", &text)?;
        // Under protocol 2 a landing always starts CI a configured head lacks.
        let (pr, head) = (attempt.pr.as_str(), attempt.expected.as_str());
        let result = if protocol == 2 {
            let prior = attempt.absence.as_ref();
            let notes = &mut Vec::new();
            gated_wait_after(self.forge, self.pace, (pr, head), true, prior, notes).await
        } else {
            ci_wait(self.forge, self.pace, pr, head).await
        };
        let result = match result {
            Err(stop)
                if protocol == 2
                    && matches!(stop.kind, CiStopKind::MovedHead | CiStopKind::Closed) =>
            {
                return Ok(Some(Next::Again));
            }
            Err(stop) if matches!(stop.kind, CiStopKind::Unstarted | CiStopKind::Unread) => {
                if stop.kind == CiStopKind::Unstarted {
                    self.red.push(format!("unstarted {pr} {}", stop.shown));
                }
                return Ok(Some(Next::Done(Some(Landing::Blocked(stop.why)))));
            }
            result => result?,
        };
        attempt.waived.clone_from(&result.waived);
        attempt.absence.clone_from(&result.absence);
        let end = match result.verdict {
            CiVerdict::Green | CiVerdict::None
                if allow_none || result.verdict == CiVerdict::Green =>
            {
                attempt.settled = Some((attempt.expected.clone(), result.verdict));
                return Ok(None);
            }
            CiVerdict::None => Landing::ReviewRequired {
                pr: attempt.pr.clone(),
                why: "no CI and the repo does not merge without checks".to_owned(),
            },
            CiVerdict::Conflict => {
                conflict(attempt, "the forge reports a conflict during the CI wait")
            }
            verdict => {
                let first = result.lines.first().cloned().unwrap_or_default();
                let mut words = first.split(' ').skip(1);
                let status = if verdict == CiVerdict::Manual {
                    "manual"
                } else {
                    words.next().unwrap_or("failed")
                };
                let url = first.split(' ').nth(2).unwrap_or("-").to_owned();
                self.red.extend(result.lines.into_iter().skip(1));
                Landing::Red {
                    pr: attempt.pr.clone(),
                    status: status.to_owned(),
                    url,
                }
            }
        };
        Ok(Some(Next::Done(Some(end))))
    }

    /// Whether the CI this landing waited for is still settled the same way
    /// at the expected head, read once. No CI stands only while the project,
    /// its settings read again too, merges without checks.
    async fn ci_stands(&self, attempt: &Attempt) -> Result<bool, String> {
        let Some((head, verdict)) = &attempt.settled else {
            return Ok(false);
        };
        let gate = self
            .forge
            .gating_ci(&attempt.pr, &attempt.expected)
            .await
            .map_err(|error| error.to_string())?;
        let project = project_of(&attempt.pr).unwrap_or_default();
        let repo = self
            .forge
            .settings(project)
            .await
            .map_err(|error| error.to_string())?;
        let (checks, unshown, present) = match &gate {
            Gate::Ours {
                checks, unshown, ..
            } => (
                ci::waive(checks, &attempt.waived, false),
                unshown,
                ci::given(checks),
            ),
            Gate::Absent(unshown) => (Vec::new(), unshown, BTreeSet::new()),
            Gate::NotYet | Gate::NoHead => return Ok(false),
        };
        let now = if checks.is_empty() {
            CiVerdict::None
        } else {
            match ci::decide(&checks, &BTreeMap::new(), 0, false) {
                Decision::Final(now) => now,
                _ => return Ok(false),
            }
        };
        let target = attempt.target.as_deref().unwrap_or_default();
        let shown = self.forge.kind() != ForgeKind::GitHub
            || attempt.absence.as_ref().is_some_and(|evidence| {
                evidence.is_of(&attempt.expected, target) && evidence.saw(unshown, &present)
            });
        let allowed = now != CiVerdict::None || (repo.merge_without_checks && shown);
        Ok(*head == attempt.expected && now == *verdict && allowed)
    }

    /// Read again, just before a merge or an enqueue, what it was decided on
    /// (protocol 2): the head's CI, then the PR, then the table. `None` sends
    /// it. A target that advanced is brought in; whatever else changed is the
    /// next pass's to judge. A PR in a merge queue's care needs no fresh base.
    async fn still(&mut self, attempt: &mut Attempt, queue: bool) -> Result<Option<Next>, String> {
        if self.protocol != 2 {
            return Ok(None);
        }
        let mut waited = false;
        let change = loop {
            match self.ci_stands(attempt).await {
                Ok(true) => {}
                Ok(false) => {
                    attempt.settled = None;
                    return Ok(Some(Next::Again));
                }
                Err(why) => return Ok(Some(unread_again(&attempt.pr, &why))),
            }
            let change = match self.forge.read_change(&attempt.pr).await {
                Ok(change) => change,
                Err(why) => return Ok(Some(unread_again(&attempt.pr, &why.to_string()))),
            };
            if !unchanged(&change, &attempt.expected, attempt.target.as_deref(), queue) {
                return Ok(Some(Next::Again));
            }
            if waited || (change.mergeable != Mergeability::Pending && !change.checking) {
                break change;
            }
            // The forge computes the status again, as after the target
            // advanced: wait for it, then read everything once more.
            waited = true;
            if let Err(why) = settled_mergeability(self.forge, self.pace, &attempt.pr).await {
                return Ok(Some(unread_again(&attempt.pr, &why)));
            }
        };
        match change.mergeable {
            Mergeability::Clean | Mergeability::Behind if queue => {}
            Mergeability::Clean if !change.behind => {}
            Mergeability::Clean | Mergeability::Behind => {
                return self.bring_up(attempt, &change).await.map(Some);
            }
            _ => return Ok(Some(Next::Again)),
        }
        if let Some(end) = self.regate_reformat().await {
            return Ok(Some(Next::Done(Some(end))));
        }
        Ok(held(self.run, self.row)?.map(|end| Next::Done(Some(end))))
    }

    async fn bring_base_in(
        &mut self,
        attempt: &mut Attempt,
        change_base: &str,
        branch: &str,
    ) -> Result<Next, String> {
        let project = project_of(&attempt.pr).unwrap_or_default().to_owned();
        let may_rebase = !self.step.keeps_commits() && self.forge.kind() == ForgeKind::GitLab;
        let mut timeouts = 0;
        loop {
            let result = self
                .forge
                .update_branch(&attempt.pr, &attempt.expected, may_rebase)
                .await
                .map_err(|error| error.to_string())?;
            match result {
                UpdateResult::Updated(head) => {
                    return self.adopt(attempt, &project, change_base, head).await;
                }
                UpdateResult::Timeout if timeouts == 0 => timeouts += 1,
                UpdateResult::Timeout => {
                    return Ok(Next::Done(Some(conflict(
                        attempt,
                        "the update timed out twice",
                    ))));
                }
                UpdateResult::Conflict => {
                    return Ok(Next::Done(Some(conflict(
                        attempt,
                        "the base does not merge cleanly",
                    ))));
                }
                // The PR's record may lag behind its branch (#9747). Once it
                // shows the branch's head, the next try judges that head as
                // one this landing did not make.
                UpdateResult::HeadMoved(at) => {
                    let why = match await_head(self.forge, self.pace, &attempt.pr, &at).await {
                        Ok(shown) if shown == at => return Ok(Next::Again),
                        Ok(shown) => format!(
                            "{} shows {shown} though its branch is at {at}: ask again",
                            attempt.pr
                        ),
                        Err(error) => format!("{}: {error}", attempt.pr),
                    };
                    return Ok(Next::Done(Some(Landing::Blocked(why))));
                }
                UpdateResult::Refused(why) => {
                    return Ok(Next::Done(Some(Landing::Blocked(format!(
                        "{}: {why}",
                        attempt.pr
                    )))));
                }
                // Under protocol 2 the fallback is the guarded merge-in: from
                // the source project, at a head it knows, never a default
                // branch, judged by rule 11.
                UpdateResult::Unavailable if self.protocol == 2 => {
                    return self.merge_target(attempt, &project, change_base).await;
                }
                UpdateResult::Unavailable => {
                    let settings = self
                        .forge
                        .settings(&project)
                        .await
                        .map_err(|error| error.to_string())?;
                    if !self
                        .workspace
                        .merge_in(&settings.clone_url, branch, change_base)
                        .await?
                    {
                        return Ok(Next::Done(Some(conflict(
                            attempt,
                            "the base does not merge cleanly",
                        ))));
                    }
                    let head = self
                        .forge
                        .read_change(&attempt.pr)
                        .await
                        .map_err(|error| error.to_string())?
                        .head;
                    return self.adopt(attempt, &project, change_base, head).await;
                }
            }
        }
    }

    async fn adopt(
        &mut self,
        attempt: &mut Attempt,
        project: &str,
        base: &str,
        head: String,
    ) -> Result<Next, String> {
        if self.protocol == 2 {
            if let Some(end) = self.judge(attempt, &head).await {
                return Ok(Next::Done(Some(end)));
            }
        } else if !self
            .same_change(project, base, &attempt.agreed, &head)
            .await?
        {
            return Ok(Next::Done(Some(conflict(
                attempt,
                "the new head makes another change",
            ))));
        }
        attempt.expected = head;
        if let Some(next) = self.ci_settled(attempt, true).await? {
            return Ok(next);
        }
        Ok(if self.protocol == 2 {
            Next::BroughtIn
        } else {
            Next::Again
        })
    }

    async fn try_merge(&mut self, attempt: &mut Attempt, queue: bool) -> Result<Next, String> {
        let project = project_of(&attempt.pr).unwrap_or_default().to_owned();
        let repo = self
            .forge
            .settings(&project)
            .await
            .map_err(|error| error.to_string())?;
        if queue {
            if let Some(next) = self.still(attempt, true).await? {
                return Ok(next);
            }
            self.sending(attempt, true)?;
            let (pr, head) = (&attempt.pr, &attempt.expected);
            let answer = self.forge.enqueue(pr, head).await;
            return match settle_merge(self.forge, pr, head, MergeCall::Queue, answer).await {
                Ok(MergeResult::Queued) => self.await_queue(attempt).await,
                other => self.merged(attempt, other),
            };
        }
        let order: Vec<MergeMethod> = if self.forge.kind() == ForgeKind::GitLab {
            repo.methods.clone()
        } else {
            self.settings.merge_method.clone()
        };
        let kept = self.step.keeps_commits();
        if self.protocol == 2 && kept {
            return self.merge_kept(attempt, &order, &repo).await;
        }
        let methods = merge_methods(&order, &repo.methods, kept)
            .map_err(|why| why.trim_start_matches("blocked ").to_owned());
        let methods = match methods {
            Ok(methods) => methods,
            Err(why) => return Ok(Next::Done(Some(Landing::Blocked(why)))),
        };
        for method in methods {
            if let Some(next) = self.still(attempt, false).await? {
                return Ok(next);
            }
            let result = self.send(attempt, method, None).await?;
            if matches!(result, Ok(MergeResult::MethodNotAllowed)) {
                self.sent_known()?;
                continue;
            }
            return self.merged(attempt, result);
        }
        Ok(Next::Done(Some(Landing::Blocked(NO_METHOD.to_owned()))))
    }

    /// Wait for the merge queue's merge, within the CI wait's limit.
    async fn await_queue(&self, attempt: &mut Attempt) -> Result<Next, String> {
        // The queue took it: the outcome is now its merge or its removal.
        self.sent_known()?;
        let start = self.pace.now();
        loop {
            let change = self
                .forge
                .read_change(&attempt.pr)
                .await
                .map_err(|error| error.to_string())?;
            match (change.state, &change.mergeable) {
                (ChangeState::Merged, _) if change.head != attempt.expected => {
                    return Ok(Next::Elsewhere);
                }
                // One that names no full commit id yet is read again.
                (ChangeState::Merged, _) => {
                    if let Some(commit) =
                        change.merge_commit.filter(|sha| timeline::is_full_sha(sha))
                    {
                        self.log_merged(&attempt.pr, &commit)?;
                        attempt.merge_commit = Some(commit);
                        return Ok(Next::Done(None));
                    }
                    if self.queue_waited(start) {
                        return self.unrevised(attempt, true);
                    }
                }
                (ChangeState::Closed, _) => {
                    return Ok(Next::Done(Some(Landing::Blocked(format!(
                        "{} is closed",
                        attempt.pr
                    )))));
                }
                (ChangeState::Open, Mergeability::Conflict) => {
                    return Ok(Next::Done(Some(conflict(
                        attempt,
                        "the queue found a conflict",
                    ))));
                }
                (ChangeState::Open, _) => {}
            }
            if self.queue_waited(start) {
                return Ok(Next::Done(Some(Landing::Red {
                    pr: attempt.pr.clone(),
                    status: "failed".to_owned(),
                    url: change.url,
                })));
            }
            self.pace.sleep(limits::CI_POLL_SECONDS).await;
        }
    }

    /// Whether a queue wait begun at `start` has used up the CI wait's limit.
    fn queue_waited(&self, start: i64) -> bool {
        u64::try_from(self.pace.now() - start).unwrap_or(0) >= limits::CI_LIMIT_SECONDS
    }

    /// The end for a PR that reads merged while the forge shows no full
    /// commit id for it: the outcome is still unknown. A merge this step sent
    /// is kept, so the next landing checks it again.
    fn unrevised(&self, attempt: &mut Attempt, queue: bool) -> Result<Next, String> {
        if attempt.sent && !self.sent_file()?.exists() {
            self.sending(attempt, queue)?;
        }
        let why = "it is merged, but no full commit id is shown".to_owned();
        self.merged(attempt, Ok(MergeResult::Unknown(why)))
    }

    /// The file of the merge this step sent and has no known outcome of.
    fn sent_file(&self) -> Result<std::path::PathBuf, String> {
        Ok(self.run.step_dir(&self.step.name)?.join(MERGE_SENT))
    }

    /// Keep a merge about to be sent, so a landing that dies or gets no clear
    /// answer leaves the next one something to check.
    fn sending(&self, attempt: &mut Attempt, queue: bool) -> Result<(), String> {
        let sent = SentMerge {
            pr: attempt.pr.clone(),
            head: attempt.expected.clone(),
            agreed: attempt.agreed.clone(),
            queue,
            at: self.pace.now(),
        };
        attempt.sent = true;
        let path = self.sent_file()?;
        fs::write(&path, sent.line()).map_err(|error| format!("{}: {error}", path.display()))
    }

    fn sent_known(&self) -> Result<(), String> {
        super::ledger::remove_file(&self.sent_file()?)
    }

    /// The merge an earlier landing sent for `pr` and never learned the
    /// outcome of.
    fn pending(&self, pr: &str) -> Result<Option<SentMerge>, String> {
        let path = self.sent_file()?;
        let Some(text) = larch_core::implement_epic::read_optional(&path)? else {
            return Ok(None);
        };
        let sent = SentMerge::parse(&text)
            .ok_or_else(|| format!("{}: not a sent merge", path.display()))?;
        Ok((sent.pr == pr).then_some(sent))
    }

    /// Check a [`Self::pending`] merge of this PR. `None` when nothing stands
    /// in the way of a new try.
    async fn recheck_sent(&self, attempt: &mut Attempt) -> Result<Option<Next>, String> {
        let Some(sent) = self.pending(&attempt.pr)? else {
            return Ok(None);
        };
        attempt.sent = true;
        let open = Ok(MergeResult::Unknown(
            "sent by an earlier landing".to_owned(),
        ));
        let call = if sent.queue {
            MergeCall::Queue
        } else {
            MergeCall::Merge
        };
        let result = settle_merge(self.forge, &sent.pr, &sent.head, call, open)
            .await
            .map_err(|error| error.to_string())?;
        // The review agreed to the head sent, or still agrees to the head it
        // was sent for: `land-record` takes an adopted head for the agreed one.
        let agreed = [&sent.head, &sent.agreed].contains(&&attempt.agreed);
        let end = |why: String| Ok(Some(Next::Done(Some(Landing::Blocked(why)))));
        match result {
            MergeResult::Queued if agreed => {
                attempt.expected.clone_from(&sent.head);
                Ok(Some(self.await_queue(attempt).await?))
            }
            MergeResult::Queued => end(format!(
                "{} is queued at {}, not at {}",
                sent.pr, sent.head, attempt.agreed
            )),
            MergeResult::Merged { .. } if agreed => {
                attempt.expected.clone_from(&sent.head);
                Ok(Some(self.merged(attempt, Ok(result))?))
            }
            MergeResult::Merged { .. } => Ok(Some(Next::Elsewhere)),
            MergeResult::MergedElsewhere(at) if at != attempt.agreed => Ok(Some(Next::Elsewhere)),
            MergeResult::Unknown(_)
                if self.pace.now() - sent.at < SENT_SECONDS || !self.untaken(&sent).await =>
            {
                Ok(Some(self.merged(attempt, Ok(result))?))
            }
            _ => {
                self.sent_known()?;
                Ok(None)
            }
        }
    }

    /// Whether a read shows that a merge sent long ago was never taken: the
    /// PR open at the head sent, with no conflict, no merge under way, and,
    /// for one sent to a queue, not queued. A failed read shows nothing.
    async fn untaken(&self, sent: &SentMerge) -> bool {
        let Ok(change) = self.forge.read_change(&sent.pr).await else {
            return false;
        };
        change.state == ChangeState::Open
            && change.head == sent.head
            && change.mergeable != Mergeability::Conflict
            && !change.checking
            && (!sent.queue || self.forge.queued(&sent.pr).await == Ok(false))
    }

    /// A PR this landing sent a merge for, or meant to, merged at another
    /// head: taken for landed when that head makes the reviewed change or the
    /// operator settled it. Else the landing ends, and the sent merge is kept.
    async fn elsewhere(&self, attempt: &mut Attempt) -> Result<Option<Landing>, String> {
        let change = self
            .forge
            .read_change(&attempt.pr)
            .await
            .map_err(|error| error.to_string())?;
        if change.state != ChangeState::Merged {
            return Ok(Some(Landing::Blocked(format!(
                "merge outcome unknown {}",
                attempt.pr
            ))));
        }
        if !self.sent_file()?.exists() {
            self.sending(attempt, false)?;
        }
        if let Some(end) = self.judge_merged(attempt, &change).await {
            return Ok(Some(end));
        }
        let Some(commit) = attempt.merge_commit.clone() else {
            return Ok(match self.unrevised(attempt, false)? {
                Next::Done(end) => end,
                _ => None,
            });
        };
        self.sent_known()?;
        self.log_merged(&attempt.pr, &commit)?;
        Ok(None)
    }

    /// Take the head and commit `change` merged at for the attempt's, and
    /// judge that head. `None` when it makes the reviewed change, or the
    /// operator settled what becomes of another one (#9788).
    async fn judge_merged(&self, attempt: &mut Attempt, change: &ChangeRequest) -> Option<Landing> {
        let (pr, head) = (attempt.pr.clone(), change.head.clone());
        attempt.merge_commit = change
            .merge_commit
            .clone()
            .filter(|sha| timeline::is_full_sha(sha));
        let settled = self.protocol == 2 && elsewhere::settled(&self.row.note, &pr, &head);
        let end = if settled || head == attempt.agreed {
            None
        } else {
            let project = project_of(&pr).unwrap_or_default().to_owned();
            self.unexpected(attempt, &project, change).await
        };
        attempt.expected.clone_from(&head);
        let why = match end? {
            Landing::Conflict { .. } => merged_at(&pr, &head, &attempt.agreed),
            Landing::Blocked(why) => elsewhere::uncompared(&pr, &head, &attempt.agreed, &why),
            end => return Some(end),
        };
        Some(Landing::Blocked(why))
    }

    /// Act on a settled merge answer.
    fn merged(
        &self,
        attempt: &mut Attempt,
        result: Result<MergeResult, larch_core::implement_epic::forge::Failure>,
    ) -> Result<Next, String> {
        if !matches!(
            result,
            Ok(MergeResult::Unknown(_) | MergeResult::MergedElsewhere(_))
        ) {
            self.sent_known()?;
        }
        let end = match result.map_err(|error| error.to_string())? {
            MergeResult::Merged {
                commit,
                squash_commit,
            } => {
                self.log_merged(&attempt.pr, &commit)?;
                attempt.merge_commit = Some(commit);
                // A step that keeps its commits, merged squashed anyway, is
                // not landed (rule 11).
                let kept = self.protocol == 2 && self.step.keeps_commits();
                match kept_commit_merged(&attempt.pr, squash_commit.as_deref()) {
                    Err(line) if kept => Landing::Blocked(line),
                    _ => return Ok(Next::Done(None)),
                }
            }
            MergeResult::HeadMoved | MergeResult::MethodNotAllowed | MergeResult::Queued => {
                return Ok(Next::Again);
            }
            MergeResult::Refused(why) => {
                self.log("note", &format!("merge refused {}: {why}", attempt.pr))?;
                return Ok(Next::Again);
            }
            MergeResult::MergedElsewhere(_) => return Ok(Next::Elsewhere),
            MergeResult::Unknown(why) => {
                self.log(
                    "note",
                    &format!("merge outcome unknown {}: {why}", attempt.pr),
                )?;
                Landing::Blocked(format!("merge outcome unknown {}", attempt.pr))
            }
            MergeResult::ReviewRequired(review) => Landing::ReviewRequired {
                pr: attempt.pr.clone(),
                why: review.why,
            },
            MergeResult::Conflict(why) => conflict(attempt, &why),
            MergeResult::QueueRed(url) => Landing::Red {
                pr: attempt.pr.clone(),
                status: "failed".to_owned(),
                url,
            },
        };
        Ok(Next::Done(Some(end)))
    }

    /// Send one merge at the attempt's head and settle its answer.
    async fn send(
        &self,
        attempt: &mut Attempt,
        method: MergeMethod,
        squash: Option<bool>,
    ) -> Result<Result<MergeResult, larch_core::implement_epic::forge::Failure>, String> {
        self.sending(attempt, false)?;
        let (pr, head) = (&attempt.pr, &attempt.expected);
        let answer = self.forge.merge(pr, head, method, squash).await;
        Ok(settle_merge(self.forge, pr, head, MergeCall::Merge, answer).await)
    }

    /// Read a change; under protocol 2 on GitLab, settle its merge status
    /// first (rule 11), an approval still owed at the end of the wait standing
    /// as owed. `Err` ends the landing: a change still not ready after it was
    /// marked ready.
    async fn read_settled(
        &self,
        pr: &str,
        marked_ready: bool,
    ) -> Result<Result<ChangeRequest, Landing>, String> {
        if self.protocol != 2 || self.forge.kind() != ForgeKind::GitLab {
            return self
                .forge
                .read_change(pr)
                .await
                .map(Ok)
                .map_err(|error| error.to_string());
        }
        let (mut change, settled) = settle_change(self.forge, self.pace, pr, marked_ready).await?;
        match settled {
            Settle::Approval(review) => change.mergeable = Mergeability::ReviewRequired(review),
            Settle::NotReady(why) => return Ok(Err(Landing::Blocked(why))),
            Settle::Settled | Settle::Again { .. } => {}
        }
        Ok(Ok(change))
    }

    /// Judge a head that moved on its complete tree (rule 11): taken when it
    /// makes the reviewed change, or, in a stack, the reviewed change of an
    /// upper PR merged into it. `Some` ends the landing.
    async fn judge(&self, attempt: &Attempt, head: &str) -> Option<Landing> {
        let step = step_prs(&self.step.mr, &self.step.head);
        match stack_change(self.forge, &step, &attempt.pr, &attempt.agreed, head).await {
            Ok(StackResult::Same | StackResult::Stacked(_)) => None,
            Ok(StackResult::Differs) => Some(conflict(
                attempt,
                &format!("{head} doesn't make the reviewed change"),
            )),
            Err(error) => Some(Landing::Blocked(format!(
                "{} {head}: its change can't be read: {error}",
                attempt.pr
            ))),
        }
    }

    /// Bring a protocol-2 change's base up (rule 11): GitHub's update as
    /// today; on GitLab the typed rebase for `need_rebase`, falling back to
    /// merging the target in, and the merge-in at once for a stale base or
    /// kept commits. A landing brings in what it found stale at its start and
    /// [`limits::BASE_ADVANCES`] more advances of the target.
    async fn bring_up(
        &mut self,
        attempt: &mut Attempt,
        change: &ChangeRequest,
    ) -> Result<Next, String> {
        if attempt.stale_start != Some(true) && attempt.advances >= limits::BASE_ADVANCES {
            return Ok(Next::Done(Some(Landing::Blocked(format!(
                "base keeps moving {}",
                attempt.pr
            )))));
        }
        let project = project_of(&attempt.pr).unwrap_or_default().to_owned();
        match bring_up(
            self.forge.kind(),
            self.step.keeps_commits(),
            change.stale_base,
        ) {
            BringUp::UpdateBranch => {
                self.bring_base_in(attempt, &change.base, &change.branch)
                    .await
            }
            BringUp::MergeIn => self.merge_target(attempt, &project, &change.base).await,
            BringUp::Rebase => {
                let mut timeouts = 0;
                loop {
                    let result = self
                        .forge
                        .rebase(&attempt.pr, &attempt.expected, RebaseWait::PROTOCOL_2)
                        .await
                        .map_err(|error| error.to_string())?;
                    match after_rebase(&result) {
                        AfterRebase::Adopt(head) => {
                            return self.adopt(attempt, &project, &change.base, head).await;
                        }
                        AfterRebase::MergeIn => {
                            return self.merge_target(attempt, &project, &change.base).await;
                        }
                        AfterRebase::Timeout(_) if timeouts == 0 => timeouts += 1,
                        AfterRebase::Timeout(why) => {
                            return Ok(Next::Done(Some(conflict(
                                attempt,
                                &format!("the rebase timed out twice: {why}"),
                            ))));
                        }
                    }
                }
            }
        }
    }

    /// Merge the target into the change's branch, from its source project,
    /// and adopt the merged-in head as rule 11 judges it.
    async fn merge_target(
        &mut self,
        attempt: &mut Attempt,
        project: &str,
        base: &str,
    ) -> Result<Next, String> {
        let heads = [attempt.agreed.clone(), attempt.expected.clone()];
        match merge_target_in(self.forge, self.workspace, self.pace, &attempt.pr, &heads).await {
            Ok(head) => self.adopt(attempt, project, base, head).await,
            Err(MergeInFailure::Conflict { paths, .. }) => {
                Ok(Next::Done(Some(conflict(attempt, &paths.join(" ")))))
            }
            Err(MergeInFailure::Refused(why) | MergeInFailure::Timeout(why)) => {
                Ok(Next::Done(Some(Landing::Blocked(why))))
            }
            Err(MergeInFailure::Failed(why)) => Err(why),
        }
    }

    /// Merge a protocol-2 change that keeps its commits (rule 11): on GitLab
    /// the project's own method, the change's squash turned off at the
    /// reviewed head and read again, and `squash=false`; GitHub's merge
    /// commit alone.
    async fn merge_kept(
        &mut self,
        attempt: &mut Attempt,
        order: &[MergeMethod],
        repo: &RepoSettings,
    ) -> Result<Next, String> {
        let kind = self.forge.kind();
        if kind == ForgeKind::GitLab {
            if let Err(line) = kept_commit_project(&attempt.pr, repo.squash) {
                return Ok(Next::Done(Some(Landing::Blocked(line))));
            }
            if let Some(end) = self.kept_squash_off(attempt).await? {
                return Ok(Next::Done(Some(end)));
            }
        }
        let methods = match kept_commit_methods(kind, order, &repo.methods) {
            Ok(methods) => methods,
            Err(why) => {
                return Ok(Next::Done(Some(Landing::Blocked(
                    why.trim_start_matches("blocked ").to_owned(),
                ))));
            }
        };
        for method in methods {
            if let Some(next) = self.still(attempt, false).await? {
                return Ok(next);
            }
            let result = self.send(attempt, method, kept_commit_squash(kind)).await?;
            if matches!(result, Ok(MergeResult::MethodNotAllowed)) {
                self.sent_known()?;
                continue;
            }
            return self.merged(attempt, result);
        }
        Ok(Next::Done(Some(Landing::Blocked(NO_METHOD.to_owned()))))
    }

    /// Turn a kept-commits MR's own squash off and read it again (rule 11).
    /// `Some` ends the landing: GitLab would squash it anyway.
    async fn kept_squash_off(&self, attempt: &Attempt) -> Result<Option<Landing>, String> {
        let mut turned_off = false;
        loop {
            let change = self
                .forge
                .read_change(&attempt.pr)
                .await
                .map_err(|error| error.to_string())?;
            match kept_commit_squash_step(&attempt.pr, &change, turned_off) {
                KeptSquash::Merge => return Ok(None),
                KeptSquash::TurnOff => {
                    self.forge
                        .set_squash(&attempt.pr, false)
                        .await
                        .map_err(|error| error.to_string())?;
                    turned_off = true;
                }
                KeptSquash::Refuse(line) => return Ok(Some(Landing::Blocked(line))),
            }
        }
    }

    /// An approval the PR owes (#9204). Under protocol 2 an `issue` or
    /// `reformat` step lifts it when authorized: the authorization read
    /// (before the project's lock on the first pass at a head), `land
    /// --check` on the PR, the authorization read again, and then the target
    /// brought in where it advanced, else the forge's privileged call at once. With no authorization the PR is
    /// `review-required` as before, and the log says why. Anything but an
    /// owed approval, and any other step or protocol, is `review-required`.
    async fn lift(&mut self, attempt: &mut Attempt, review: Review) -> Result<Next, String> {
        if !self.lifts || review.kind != ReviewKind::Approval {
            return Ok(required(attempt, review.why));
        }
        let first = match self.pre.lifts.remove(&attempt.pr) {
            Some((head, read)) if head == attempt.expected => read,
            _ => {
                authorize(
                    self.forge,
                    self.run,
                    &self.step,
                    &attempt.pr,
                    &attempt.expected,
                )
                .await
            }
        };
        match first {
            Authorized::Yes(_) => {}
            Authorized::No(why) => {
                self.log("note", &format!("lift none {}: {why}", attempt.pr))?;
                return Ok(required(attempt, review.why));
            }
            Authorized::NotCarried(record) => {
                self.log(
                    "note",
                    &format!("lift none {}: not carried: {record}", attempt.pr),
                )?;
                return Ok(required(attempt, format!("lift not carried: {record}")));
            }
        }
        let line = check_one(
            self.forge,
            self.pace,
            self.run,
            &self.step,
            (&attempt.pr, &attempt.agreed),
            &attempt.waived,
            attempt.absence.as_ref(),
        )
        .await?;
        let stale = match Checked::parse(&line) {
            Checked::Approval => false,
            Checked::BringUp => true,
            Checked::Again => return Ok(Next::Again),
            Checked::ReviewRequired(why) => return Ok(required(attempt, why)),
            Checked::Pipeline => {
                let project = project_of(&attempt.pr).unwrap_or_default().to_owned();
                if let Some(next) = self.project_ci(attempt, &project).await? {
                    return Ok(next);
                }
                return Ok(Next::Again);
            }
            Checked::Conflict => {
                return Ok(Next::Done(Some(conflict(
                    attempt,
                    "the forge reports a conflict",
                ))));
            }
            Checked::Blocked(why) => return Ok(Next::Done(Some(Landing::Blocked(why)))),
        };
        let again = authorize(
            self.forge,
            self.run,
            &self.step,
            &attempt.pr,
            &attempt.expected,
        )
        .await;
        let authorization = match again {
            Authorized::Yes(authorization) => authorization,
            Authorized::No(why) => {
                self.log("note", &format!("lift withdrawn {}: {why}", attempt.pr))?;
                return Ok(required(attempt, format!("lift withdrawn: {why}")));
            }
            Authorized::NotCarried(record) => {
                return Ok(required(attempt, format!("lift not carried: {record}")));
            }
        };
        if stale {
            let change = self
                .forge
                .read_change(&attempt.pr)
                .await
                .map_err(|error| error.to_string())?;
            return self.bring_up(attempt, &change).await;
        }
        self.privileged(attempt, &authorization).await
    }

    /// Whether a lift's CI, its PR and the step's dependencies still stand as
    /// they were judged, read now: `Some` ends the pass, `Again` for CI that
    /// is no longer settled, a PR that changed or whose target advanced, and
    /// one that no longer owes just an approval.
    async fn lift_stands(
        forge: &dyn RunForge,
        run: &Run,
        row: &Step,
        (pr, head, target, waived, absence): LiftFacts<'_>,
    ) -> Result<Option<Next>, String> {
        let stands: Result<bool, String> = async {
            let project = project_of(pr).unwrap_or_default();
            let read = |error: Failure| error.to_string();
            let repo = forge.settings(project).await.map_err(read)?;
            let absence =
                absence.filter(|evidence| evidence.is_of(head, target.unwrap_or_default()));
            if ci_line(forge, &repo, (pr, head, pr), waived, absence)
                .await?
                .is_some()
            {
                return Ok(false);
            }
            let change = forge.read_change(pr).await.map_err(read)?;
            let approval = matches!(&change.mergeable, Mergeability::ReviewRequired(review)
                if review.kind == ReviewKind::Approval);
            Ok(!change.behind && unchanged(&change, head, target, false) && approval)
        }
        .await;
        match stands {
            Ok(true) => {}
            Ok(false) => return Ok(Some(Next::Again)),
            Err(why) => return Ok(Some(unread_again(pr, &why))),
        }
        Ok(held(run, row)?.map(|end| Next::Done(Some(end))))
    }

    /// The forge's privileged call for `attempt` at its head (#9204), the PR,
    /// the step's dependencies and the authorization asked once more just
    /// before it. Only the first method not yet refused is checked and sent;
    /// where the forge refuses it, the next pass checks the next one. Each
    /// report line goes into the step's log; `restored`, `merged in the
    /// window` and `bypassed` are also printed. A lift that left something
    /// behind ends the landing `blocked left-lifted`, whatever else fails.
    async fn privileged(
        &mut self,
        attempt: &mut Attempt,
        authorization: &Authorization,
    ) -> Result<Next, String> {
        let (merge, more) = match self.lift_merge(attempt).await? {
            Ok(merge) => merge,
            Err(end) => return Ok(Next::Done(Some(end))),
        };
        let settings = lift_settings(super::bindings::env)?;
        let (forge, run, row) = (self.forge, self.run, self.row);
        let target = attempt.target.clone();
        let waived = attempt.waived.clone();
        let absence = attempt.absence.clone();
        let facts = (
            attempt.pr.as_str(),
            attempt.expected.as_str(),
            target.as_deref(),
            &waived,
            absence.as_ref(),
        );
        if let Some(next) = Self::lift_stands(forge, run, row, facts).await? {
            return Ok(next);
        }
        self.sending(attempt, false)?;
        // What the last look under the approvals lock ended the pass with.
        let stopped = std::sync::Mutex::new(None);
        let halt = self.halt;
        let report = {
            let step = &self.step;
            let (pr, head) = (attempt.pr.as_str(), attempt.expected.as_str());
            let (facts, stopped) = (
                (pr, head, target.as_deref(), &waived, absence.as_ref()),
                &stopped,
            );
            let still = move || -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>,
            > {
                Box::pin(async move {
                    if let Some(next) = Self::lift_stands(forge, run, row, facts).await? {
                        let why = match &next {
                            Next::Done(Some(Landing::Blocked(why))) => why.clone(),
                            _ => "the PR or its target changed".to_owned(),
                        };
                        *stopped.lock().unwrap_or_else(PoisonError::into_inner) = Some(next);
                        return Err(why);
                    }
                    still_by(authorize(forge, run, step, pr, head).await, authorization)?;
                    halt.check()?;
                    // From here on the lift may change a setting.
                    halt.shield(true);
                    Ok(())
                })
            };
            let still: &StillAuthorized<'_> = &still;
            forge
                .merge_lifting_approval(LiftRequest {
                    change: pr,
                    head,
                    authorization,
                    still_authorized: still,
                    merge: &merge,
                    settings: &settings,
                })
                .await
        };
        // Before anything that can fail: what the lift left is reported.
        if let Ok(report) = &report
            && let Some(left) =
                left::end_left_lifted(self.forge, &self.step.name, &attempt.pr, report).await
        {
            let end = self.left_behind(Some(attempt), report, left);
            return Ok(Next::Done(Some(end)));
        }
        self.halt.shield(false);
        // A lift that fails sent no merge, or one refused for certain.
        let report = match report {
            Ok(report) => report,
            Err(error) => {
                self.sent_known()?;
                return Err(error.to_string());
            }
        };
        self.lift_lines(&report.lines)?;
        let merged = match report.result.clone() {
            MergeResult::MethodNotAllowed => {
                self.sent_known()?;
                attempt.refused.push(merge.method);
                if more {
                    Next::Again
                } else {
                    Next::Done(Some(Landing::Blocked(NO_METHOD.to_owned())))
                }
            }
            result => self.merged(attempt, Ok(result))?,
        };
        if !matches!(merged, Next::Done(None)) {
            self.halt.check()?;
        }
        let stopped = stopped.into_inner().unwrap_or_else(PoisonError::into_inner);
        let end = self.after_lift(attempt, &report, stopped, merged)?;
        // A merge call that failed for certain, as for a missing right, owes
        // no approval.
        if let Some(failure) = &report.merge_failure {
            return Ok(Next::Done(Some(Landing::Blocked(format!(
                "the merge call failed: {failure}"
            )))));
        }
        Ok(end)
    }

    /// The end of a landing whose lift, or whose recovery of one, left
    /// something behind, already reported as `line`. A log or a file that
    /// can't be written, and an issue that couldn't be filed, are `approvals
    /// not recorded` lines beside it.
    fn left_behind(
        &mut self,
        attempt: Option<&mut Attempt>,
        report: &LiftReport,
        (line, unfiled): (String, Option<String>),
    ) -> Landing {
        let mut failed: Vec<String> = unfiled.into_iter().collect();
        failed.extend(self.keep_lines(&report.lines));
        if let Some(attempt) = attempt
            && attempt.sent
        {
            if let MergeResult::Merged { commit, .. } = &report.result {
                attempt.merge_commit = Some(commit.clone());
            }
            failed.extend(self.merged(attempt, Ok(report.result.clone())).err());
        }
        self.not_recorded(&failed);
        Landing::Blocked(line.strip_prefix("blocked ").unwrap_or(&line).to_owned())
    }

    /// Log a report's lines and keep those `land` prints, whatever a log
    /// write answers: why each line that couldn't be logged wasn't.
    fn keep_lines(&mut self, lines: &[String]) -> Vec<String> {
        self.approvals.extend(printed_lift_lines(lines));
        lines
            .iter()
            .filter_map(|line| self.log("note", &lift_log_note(line)).err())
            .collect()
    }

    fn not_recorded(&mut self, failed: &[String]) {
        self.approvals.extend(
            failed
                .iter()
                .map(|why| format!("approvals\tnot recorded {}", one_line(why))),
        );
    }

    /// Restore what earlier lifts left in the project of `pr` (#9774), before
    /// this landing changes or trusts anything there. `Some` ends the
    /// landing: a project not known to be clean is not landed in. A stop
    /// signal that came meanwhile ends it once the restore's lines are logged.
    async fn recover(&mut self, pr: &str) -> Result<Option<Landing>, String> {
        let settings = lift_settings(super::bindings::env)?;
        self.halt.shield(true);
        let recovery = self
            .forge
            .recover_approvals(pr, &settings)
            .await
            .unwrap_or_else(|failure| Recovery::Unknown {
                lines: Vec::new(),
                why: failure.to_string(),
            });
        let lines = match recovery {
            Recovery::Clear(lines) => lines,
            Recovery::Left { change, report } => {
                let left = left::end_left_lifted(self.forge, "unknown", &change, &report).await;
                return Ok(left.map(|left| self.left_behind(None, &report, left)));
            }
            Recovery::Unknown { lines, why } => {
                let failed = self.keep_lines(&lines);
                self.not_recorded(&failed);
                return Ok(Some(Landing::Blocked(format!(
                    "approvals not known to be restored: {why}"
                ))));
            }
        };
        self.halt.shield(false);
        self.lift_lines(&lines)?;
        self.halt.check()?;
        Ok(None)
    }

    /// Log a lift's or a restore's report lines, and keep those `land` prints.
    fn lift_lines(&mut self, lines: &[String]) -> Result<(), String> {
        for line in lines {
            self.log("note", &lift_log_note(line))?;
        }
        self.approvals.extend(printed_lift_lines(lines));
        Ok(())
    }

    /// What a lift's report makes of the pass: `stopped`, what the last look
    /// under the approvals lock ended it with; the next pass for a PR that
    /// changed; the same withdrawal as the second read's (rule 4.4) for an
    /// authorization the binding found gone; else `merged`, by its answer.
    fn after_lift(
        &self,
        attempt: &Attempt,
        report: &LiftReport,
        stopped: Option<Next>,
        merged: Next,
    ) -> Result<Next, String> {
        if let Some(next) = stopped {
            return Ok(next);
        }
        if report.again {
            return Ok(Next::Again);
        }
        let withdrawn = match &report.result {
            MergeResult::ReviewRequired(review) => {
                review.why.strip_prefix("no longer authorized: ")
            }
            _ => None,
        };
        let Some(why) = withdrawn else {
            return Ok(merged);
        };
        self.log("note", &format!("lift withdrawn {}: {why}", attempt.pr))?;
        Ok(required(attempt, format!("lift withdrawn: {why}")))
    }

    /// The landing's own merge choice for a lift: the first method it would
    /// try that no lift of this landing was refused, its squash flag, and
    /// whether another method is left after it. A step that keeps its commits
    /// has its MR's squash turned off first, as its merge does. `Err` ends
    /// the landing.
    async fn lift_merge(
        &self,
        attempt: &Attempt,
    ) -> Result<Result<(LiftMerge, bool), Landing>, String> {
        let project = project_of(&attempt.pr).unwrap_or_default().to_owned();
        let repo = self
            .forge
            .settings(&project)
            .await
            .map_err(|error| error.to_string())?;
        let kind = self.forge.kind();
        let order = if kind == ForgeKind::GitLab {
            repo.methods.clone()
        } else {
            self.settings.merge_method.clone()
        };
        let blocked = |why: String| Landing::Blocked(why.trim_start_matches("blocked ").to_owned());
        let next = |methods: Vec<MergeMethod>, squash| {
            let mut left = methods
                .into_iter()
                .filter(|method| !attempt.refused.contains(method));
            let method = left
                .next()
                .ok_or_else(|| Landing::Blocked(NO_METHOD.to_owned()))?;
            Ok((LiftMerge { method, squash }, left.next().is_some()))
        };
        if !self.step.keeps_commits() {
            return Ok(merge_methods(&order, &repo.methods, false)
                .map_err(blocked)
                .and_then(|methods| next(methods, None)));
        }
        if kind == ForgeKind::GitLab {
            if let Err(line) = kept_commit_project(&attempt.pr, repo.squash) {
                return Ok(Err(Landing::Blocked(line)));
            }
            if let Some(end) = self.kept_squash_off(attempt).await? {
                return Ok(Err(end));
            }
        }
        Ok(kept_commit_methods(kind, &order, &repo.methods)
            .map_err(blocked)
            .and_then(|methods| next(methods, kept_commit_squash(kind))))
    }

    /// Land one PR: up to `TRIES` attempts. A pass that brought the base in
    /// is none of them: `bring_up` bounds those.
    async fn land_one(&mut self, attempt: &mut Attempt) -> Result<Option<Landing>, String> {
        match self.recheck_sent(attempt).await? {
            Some(Next::Done(end)) => return Ok(end),
            Some(Next::Elsewhere) => return self.elsewhere(attempt).await,
            _ => {}
        }
        let mut tries = 0;
        while tries < limits::LANDING_TRIES {
            self.halt.check()?;
            match self.attempt(attempt).await? {
                Next::Again => tries += 1,
                Next::BroughtIn if attempt.stale_start == Some(true) => {
                    attempt.stale_start = Some(false);
                }
                Next::BroughtIn => attempt.advances += 1,
                Next::Elsewhere => return self.elsewhere(attempt).await,
                Next::Done(end) => return Ok(end),
            }
        }
        Ok(Some(Landing::Blocked(format!(
            "tries {}",
            limits::LANDING_TRIES
        ))))
    }

    /// Adopt a head the landing didn't expect: under protocol 2 as rule 11
    /// judges it, under protocol 1 when it makes the same change. `Some`
    /// ends the landing.
    async fn unexpected(
        &self,
        attempt: &mut Attempt,
        project: &str,
        change: &ChangeRequest,
    ) -> Option<Landing> {
        if self.protocol == 2 {
            if let Some(end) = self.judge(attempt, &change.head).await {
                return Some(end);
            }
            attempt.expected.clone_from(&change.head);
            return None;
        }
        let same = self
            .same_change(project, &change.base, &attempt.agreed, &change.head)
            .await;
        match same {
            Ok(true) => {
                attempt.expected.clone_from(&change.head);
                None
            }
            Ok(false) => Some(conflict(attempt, "someone pushed")),
            Err(_) => Some(Landing::Blocked("the heads cannot be compared".to_owned())),
        }
    }

    /// Judge the head of a change that merged at another head than expected
    /// with no merge of this landing's or a known earlier one's: an earlier
    /// landing can have brought the base in, merged and died. The head is
    /// adopted as an unexpected one, or `Some` ends the landing.
    async fn merged_before(
        &self,
        attempt: &mut Attempt,
        change: &ChangeRequest,
    ) -> Option<Landing> {
        if change.state != ChangeState::Merged || attempt.sent || change.head == attempt.expected {
            return None;
        }
        self.judge_merged(attempt, change).await
    }

    /// A reformat's recheck is its only review, and stands only for the merge
    /// base it started from (#9789): its gate is asked again wherever the PR
    /// is read, since a target taken back changes neither its name nor what a
    /// new head seems to change. `Some` ends the landing.
    async fn regate_reformat(&self) -> Option<Landing> {
        if self.step.kind == StepKind::Reformat {
            reviewed_gate(self.forge, self.run, &self.step).await
        } else {
            None
        }
    }

    /// What each pass on an open PR checks first: the table, and under
    /// protocol 2 the `reviewed` gate again for a target it hasn't passed, or
    /// for a reformat.
    async fn may_go_on(
        &self,
        attempt: &mut Attempt,
        change: &ChangeRequest,
    ) -> Result<Option<Landing>, String> {
        attempt.stale_start.get_or_insert(change.behind);
        if let Some(end) = held(self.run, self.row)? {
            return Ok(Some(end));
        }
        if self.protocol == 2 && attempt.target.as_ref() != Some(&change.base) {
            if let Some(end) = reviewed_gate(self.forge, self.run, &self.step).await {
                return Ok(Some(end));
            }
            attempt.target = Some(change.base.clone());
        } else if self.protocol == 2
            && let Some(end) = self.regate_reformat().await
        {
            return Ok(Some(end));
        }
        Ok(None)
    }

    /// Wait for CI on the expected head, no CI allowed where `project` merges
    /// without checks; `Some` ends the pass.
    async fn project_ci(
        &mut self,
        attempt: &mut Attempt,
        project: &str,
    ) -> Result<Option<Next>, String> {
        let allow_none = self
            .forge
            .settings(project)
            .await
            .map_err(|error| error.to_string())?
            .merge_without_checks;
        self.ci_settled(attempt, allow_none).await
    }

    async fn attempt(&mut self, attempt: &mut Attempt) -> Result<Next, String> {
        let mut change = match self.read_settled(&attempt.pr, false).await? {
            Ok(change) => change,
            Err(end) => return Ok(Next::Done(Some(end))),
        };
        if let Some(end) = self.merged_before(attempt, &change).await {
            return Ok(Next::Done(Some(end)));
        }
        match change.state {
            ChangeState::Merged if attempt.sent && change.head != attempt.expected => {
                return Ok(Next::Elsewhere);
            }
            // Under protocol 2 no merge is landed until the forge names its
            // revision; under protocol 1 one of this step's isn't, nor one
            // whose shown id is no full commit id.
            ChangeState::Merged => {
                let named = change.merge_commit.is_some();
                attempt.merge_commit = change.merge_commit.filter(|sha| timeline::is_full_sha(sha));
                if attempt.merge_commit.is_none() && (self.protocol == 2 || attempt.sent || named) {
                    return self.unrevised(attempt, false);
                }
                return Ok(Next::Done(None));
            }
            ChangeState::Closed => {
                return Ok(Next::Done(Some(Landing::Blocked(format!(
                    "{} is closed",
                    attempt.pr
                )))));
            }
            ChangeState::Open => {}
        }
        if let Some(end) = self.may_go_on(attempt, &change).await? {
            return Ok(Next::Done(Some(end)));
        }
        let project = project_of(&attempt.pr).unwrap_or_default().to_owned();
        if change.head != attempt.expected
            && let Some(end) = self.unexpected(attempt, &project, &change).await
        {
            return Ok(Next::Done(Some(end)));
        }
        if change.draft {
            if change.head != attempt.agreed && change.head != attempt.expected {
                return Ok(Next::Done(Some(conflict(
                    attempt,
                    "a draft at another head",
                ))));
            }
            self.forge
                .mark_ready(&attempt.pr)
                .await
                .map_err(|error| error.to_string())?;
            if self.protocol == 2 && self.forge.kind() == ForgeKind::GitLab {
                change = match self.read_settled(&attempt.pr, true).await? {
                    Ok(change) => change,
                    Err(end) => return Ok(Next::Done(Some(end))),
                };
            }
        }
        match change.mergeable {
            Mergeability::ReviewRequired(review) => self.lift(attempt, review).await,
            Mergeability::Conflict => Ok(Next::Done(Some(conflict(
                attempt,
                "the forge reports a conflict",
            )))),
            Mergeability::Behind if !change.queue && self.protocol == 2 => {
                self.bring_up(attempt, &change).await
            }
            Mergeability::Behind if !change.queue => {
                self.bring_base_in(attempt, &change.base, &change.branch)
                    .await
            }
            Mergeability::Pending => {
                if let Some(next) = self.project_ci(attempt, &project).await? {
                    return Ok(next);
                }
                // CI is green and GitHub still blocks the merge: a ruleset,
                // code owner, or unresolved conversation wants a person.
                let after = settled_mergeability(self.forge, self.pace, &attempt.pr).await?;
                if self.forge.kind() == ForgeKind::GitHub
                    && after.mergeable == Mergeability::Pending
                {
                    return Ok(Next::Done(Some(Landing::ReviewRequired {
                        pr: attempt.pr.clone(),
                        why: "branch protection blocks the merge".to_owned(),
                    })));
                }
                Ok(Next::Again)
            }
            Mergeability::Clean | Mergeability::Behind => {
                // CI this landing saw go green at this head is not waited for
                // again: `still` reads it once more before the merge.
                let green = Some((attempt.expected.clone(), CiVerdict::Green));
                if (self.protocol != 2 || attempt.settled != green)
                    && let Some(next) = self.project_ci(attempt, &project).await?
                {
                    return Ok(next);
                }
                self.try_merge(attempt, change.queue).await
            }
        }
    }
}

/// The landing's end when the forge refused every merge method.
const NO_METHOD: &str = "no merge method was allowed";

fn conflict(attempt: &Attempt, why: &str) -> Landing {
    Landing::Conflict {
        pr: attempt.pr.clone(),
        why: why.to_owned(),
    }
}

/// Land a step (section 6, The landing's course). Returns the output lines.
///
/// # Errors
/// Fails on a forge or file error before any outcome.
#[cfg(test)]
pub async fn land(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    workspace: &dyn Workspace,
    name: &str,
) -> Result<Vec<String>, String> {
    land_given(forge, pace, run, workspace, name, None).await
}

/// The PRs and heads an owner gives a landing, or `None` for the table's.
pub type Given = Option<(Vec<String>, Vec<String>)>;

/// Land a step, under protocol 2 with the PRs and heads its owner gives
/// (`--prs`, `--heads`) when `given`: then the step may be `doing`, `review`
/// or `agreed`, and no table is written. A refused `given` is an error.
///
/// # Errors
/// Fails on refused arguments, or a forge or file error before any outcome.
pub async fn land_given(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    workspace: &dyn Workspace,
    name: &str,
    given: Given,
) -> Result<Vec<String>, String> {
    let table = run.table()?;
    let row = table
        .get(name)
        .ok_or_else(|| format!("no step `{name}`"))?
        .clone();
    let mut step = row.clone();
    let given_any = given.is_some();
    if let Some((prs, heads)) = given {
        check_given(table.protocol, row.state, &row.mr, &prs, &heads)?;
        if let Some(why) = reviewing::replaced(&row, &prs, &heads) {
            return Err(why);
        }
        step.mr = prs;
        step.head = heads;
    } else if step.state != StepState::Agreed {
        // Protocol 2 refuses it (rule 2); protocol 1 keeps version 58's line.
        if table.protocol == 2 {
            return Err(format!("{name} is {}, not agreed", step.state));
        }
        return Ok(vec![
            Landing::Blocked(format!("{name} is {}", step.state)).line(name),
        ]);
    }
    // Protocol 2 checks `blocked_by` too: a blocker can move back (a revert)
    // after the scheduler's pass. `held` checks both again before each merge.
    if let Some(why) = scheduler::unmet(&table, &step) {
        return Ok(vec![Landing::Blocked(why).line(name)]);
    }
    // Protocol 2 locks the project of the PRs not yet merged (#9407): a step
    // migrated from version 58 may hold PRs of two projects. Refused here,
    // before anything is locked or logged.
    let project = if table.protocol == 2 {
        Some(open_project(forge, &step.mr).await?)
    } else {
        None
    };
    let waiter = if given_any {
        Waiter::Owner
    } else if step.kind == StepKind::Reformat {
        Waiter::Reformat
    } else {
        Waiter::Driver
    };
    let dir = run.step_dir(name)?;
    let line = started(own_pid(), &lock_line(own_pid(), name, &run.epic()));
    let step_lock = dir.join("landing.lock");
    if !try_lock(&step_lock, &line)? {
        return Ok(vec![
            Landing::Blocked("a landing of this step runs".to_owned()).line(name),
        ]);
    }
    let mut pre = Before::default();
    if table.protocol == 2 {
        // A target that can't be read now has the gate asked again later.
        for pr in &step.mr {
            if let Ok(change) = forge.read_change(pr).await {
                pre.targets.insert(pr.clone(), change.base);
            }
        }
    }
    // Protocol 2 lands only heads the step's review read or agreed to
    // (#9191), checked before the project's lock is asked for.
    let gate = if table.protocol == 2 {
        reviewed_gate(forge, run, &step).await
    } else {
        None
    };
    let result = if let Some(blocked) = gate {
        Ok(vec![blocked.line(name)])
    } else {
        // Protocol 2 reads what authorizes a lift before the project's lock
        // (#9204): a PR with none starts no lift.
        if table.protocol == 2 && may_lift(step.kind) {
            for (pr, head) in step.mr.iter().zip(&step.head) {
                let read = authorize(forge, run, &step, pr, head).await;
                pre.lifts.insert(pr.clone(), (head.clone(), read));
            }
        }
        let request = (line.as_str(), waiter, project);
        land_locked(forge, pace, run, workspace, &row, step, request, pre).await
    };
    unlock(&step_lock, &line);
    result
}

/// The project whose lock a protocol-2 landing of `prs` takes:
/// [`landing_project`]. The PRs' states are read only when they span more
/// than one project.
///
/// # Errors
/// A forge read that fails, or [`landing_project`]'s refusal.
pub(super) async fn open_project(forge: &dyn RunForge, prs: &[String]) -> Result<String, String> {
    if let Ok(project) = landing_project(prs, &vec![false; prs.len()]) {
        return Ok(project);
    }
    let mut merged = Vec::with_capacity(prs.len());
    for pr in prs {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        merged.push(change.state == ChangeState::Merged);
    }
    landing_project(prs, &merged)
}

/// The `reviewed` gate on the step's PRs and heads, with a fetch: `None`
/// when reviewed, else the landing's `blocked` outcome. A gate that cannot
/// read is `blocked its review unread: <why>`.
pub(super) async fn reviewed_gate(forge: &dyn RunForge, run: &Run, step: &Step) -> Option<Landing> {
    match super::reviewing::gate(forge, run, step, &step.mr, &step.head, true).await {
        Ok(Verdict::Reviewed(_)) => None,
        Ok(Verdict::Blocked { head, why }) => {
            Some(Landing::Blocked(format!("no review of {head}: {why}")))
        }
        Err(why) => Some(Landing::Blocked(format!("its review unread: {why}"))),
    }
}

#[allow(clippy::too_many_arguments)] // the landing's context and its request
async fn land_locked(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    workspace: &dyn Workspace,
    row: &Step,
    step: Step,
    (line, waiter, project): (&str, Waiter, Option<String>),
    pre: Before,
) -> Result<Vec<String>, String> {
    let settings = Run::settings()?;
    // Protocol 1 locks the first PR's project, as version 58 does.
    let first = step.mr.first().ok_or("the step has no PR")?;
    let project = project.unwrap_or_else(|| project_of(first).unwrap_or_default().to_owned());
    let repo = forge
        .settings(&project)
        .await
        .map_err(|error| error.to_string())?;
    let host = repo
        .clone_url
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .unwrap_or("forge");
    let locks = lock_dir(&settings, &run.dir);
    let lock = locks.join(lock_name(host, &project));
    if run.protocol()? != 2 {
        acquire_v58(pace, run, &step.name, &lock, line).await?;
        let halt = Halt::new(Stops::Never);
        let held = (row, step, project.as_str(), &halt);
        let result = land_held(forge, pace, run, workspace, held, settings, pre).await;
        unlock(&lock, line);
        return result;
    }
    let tickets = locks.join(tickets_name(host, &project));
    let epic = run.epic();
    let name = step.name.clone();
    let request = Request {
        step: &name,
        epic: &epic,
        run_dir: &run.dir,
        project: &project,
        lock: &lock,
        tickets: &tickets,
        line,
        pid: own_pid(),
        waiter,
    };
    let mut stops = Stops::catch();
    let halt = Halt::new(Stops::catch());
    if !acquire(pace, run, &request, &mut stops).await? {
        let why = format!("landing queue timeout {project}");
        return Ok(vec![Landing::Blocked(why).line(&name)]);
    }
    // A stop signal after the take ends the landing, and the lock is let go,
    // but not before a lift under way has restored its settings.
    let result = {
        let held = (row, step, project.as_str(), &halt);
        let mut landing =
            std::pin::pin!(land_held(forge, pace, run, workspace, held, settings, pre));
        tokio::select! {
            result = &mut landing => result,
            signal = stops.next() => {
                if halt.shielded.load(Ordering::SeqCst) {
                    landing.await
                } else {
                    Err(format!("stopped by {signal}"))
                }
            }
        }
    };
    unlock(&lock, line);
    result
}

#[allow(clippy::too_many_arguments)] // the landing's context and its request
async fn land_held(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    workspace: &dyn Workspace,
    (row, step, project, halt): (&Step, Step, &str, &Halt),
    settings: Settings,
    pre: Before,
) -> Result<Vec<String>, String> {
    let name = step.name.clone();
    let table = run.table()?;
    let now = table.get(&name).cloned();
    if now
        .as_ref()
        .is_none_or(|now| now.state != row.state || now.mr != row.mr || now.head != row.head)
    {
        return Ok(vec![
            Landing::Blocked("the step changed".to_owned()).line(&name),
        ]);
    }
    // Protocol 2 checks what the step waits for again under the lock: a
    // blocker can be added, or taken back, while the landing waited.
    if let Some(end) = held(run, row)? {
        return Ok(vec![end.line(&name)]);
    }
    let mut lander = Lander {
        forge,
        pace,
        run,
        workspace,
        step: step.clone(),
        row,
        settings,
        red: Vec::new(),
        protocol: table.protocol,
        lifts: table.protocol == 2 && may_lift(step.kind),
        pre,
        approvals: Vec::new(),
        halt,
    };
    // Only the project whose lock is held is recovered: a migrated step's
    // merged PRs may be another's.
    let pr = step
        .mr
        .iter()
        .find(|pr| project_of(pr).unwrap_or_default() == project)
        .ok_or_else(|| format!("the step has no PR in {project}"))?;
    let mut outcome = lander.recover(pr).await?;
    let mut heads = Vec::new();
    let mut merged_any = false;
    for (pr, head) in step.mr.iter().zip(&step.head) {
        if outcome.is_some() {
            break;
        }
        halt.check()?;
        let mut attempt = Attempt {
            pr: pr.clone(),
            expected: head.clone(),
            agreed: head.clone(),
            merge_commit: None,
            sent: false,
            target: lander.pre.targets.remove(pr),
            settled: None,
            waived: BTreeSet::new(),
            absence: None,
            stale_start: None,
            advances: 0,
            refused: Vec::new(),
        };
        // A merge still to be checked is checked even when this read fails.
        let before = match forge.read_change(pr).await {
            Ok(change) => Some(change.state),
            Err(_) if lander.pending(pr)?.is_some() => None,
            Err(error) => return Err(error.to_string()),
        };
        let end = lander.land_one(&mut attempt).await?;
        merged_any |= before != Some(ChangeState::Merged) && attempt.merge_commit.is_some();
        heads.push(format!(
            "head {pr} {} {}",
            attempt.expected,
            attempt.merge_commit.as_deref().unwrap_or("-")
        ));
        outcome = end;
    }
    if let (2, Some(Landing::Conflict { pr, why })) = (table.protocol, &outcome) {
        let note = LandingNote::Conflict {
            pr: pr.clone(),
            why: why.clone(),
        };
        run.log(
            &name,
            &timeline::line(&utc_now(), "note", &note.to_string()),
        )?;
    }
    let last = outcome.unwrap_or(if merged_any {
        Landing::Merged
    } else {
        Landing::AlreadyMerged
    });
    let mut lines = lander.red;
    lines.extend(lander.approvals);
    lines.extend(heads);
    lines.push(last.line(&name));
    Ok(lines)
}

pub fn land_verb(args: &LandArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if args.check {
        if run.protocol()? != 2 {
            return Err("--check needs a protocol-2 run; this run is protocol 1".to_owned());
        }
        return with_forge(&run.epic(), async |forge, pace| {
            let lines = super::land_check::land_check(
                forge,
                pace,
                &run,
                &args.step,
                &args.prs,
                &args.heads,
            )
            .await?;
            Ok(Outcome::ok(lines))
        });
    }
    let given = (!args.prs.is_empty() || !args.heads.is_empty())
        .then(|| (args.prs.clone(), args.heads.clone()));
    with_forge(&run.epic(), async |forge, pace| {
        let lines =
            super::attempts::land(forge, pace, &run, &GitWorkspace, &args.step, given).await?;
        Ok(Outcome::ok(lines))
    })
}

/// Put `pr` on the waiting list as an approval row holding `name`. Under
/// protocol 2 a listed row gains the step, so a step owed the approval again
/// is held once more; under protocol 1 a listed row is kept.
fn hold_for_approval(
    run: &Run,
    lock: &StateLock,
    name: &str,
    pr: &str,
    why: &str,
) -> Result<(), String> {
    let kind = larch_core::implement_epic::table::WaitingKind::Approval;
    let holds = [name.to_owned()];
    if run.protocol()? == 2 {
        return super::waitlist::add_row_locked(run, lock, kind, pr, &holds, why).map(drop);
    }
    let mut rows = run.waiting()?;
    waiting::add(&mut rows, kind, pr, &holds, why, &utc_now(), 0)?;
    run.save_waiting(&rows)
}

/// The `head` lines of a landing's output whose head differs from the
/// step's agreed head for that PR but makes the same change, under protocol 2
/// as the landing judged it (`stack_change`): each as `(pr, head)`.
async fn same_change_heads(
    forge: &dyn RunForge,
    protocol: u8,
    step: &Step,
    output: &str,
) -> Result<Vec<(String, String)>, String> {
    // A merge at another head was judged by the landing or the operator: its
    // agreed head stays.
    let elsewhere = match Landing::parse(last_line(output)) {
        Some(Landing::Blocked(why)) if protocol == 2 => Elsewhere::blocked(&why, output),
        _ => None,
    };
    let mut heads = Vec::new();
    for line in output.lines().filter_map(|line| line.strip_prefix("head ")) {
        let words: Vec<&str> = line.split(' ').collect();
        let (Some(pr), Some(head)) = (words.first(), words.get(1)) else {
            continue;
        };
        if protocol == 2
            && (elsewhere.as_ref().is_some_and(|merge| merge.pr == *pr)
                || elsewhere::settled(&step.note, pr, head))
        {
            continue;
        }
        let index = step.mr.iter().position(|item| item == pr);
        let agreed = index.and_then(|index| step.head.get(index));
        if let (Some(agreed), Some(project)) = (agreed, project_of(pr)) {
            // Equal heads need no comparison, whose base may be gone.
            if agreed.eq_ignore_ascii_case(head) {
                continue;
            }
            if protocol == 2 {
                if stack_change(forge, &step_prs(&step.mr, &step.head), pr, agreed, head)
                    .await
                    .map_err(|error| format!("{pr} {head} can't be compared: {error}"))?
                    != StackResult::Differs
                {
                    heads.push(((*pr).to_owned(), (*head).to_owned()));
                }
                continue;
            }
            let base = forge
                .read_change(pr)
                .await
                .map_err(|error| error.to_string())?
                .base;
            let left = forge
                .diff(project, &base, agreed)
                .await
                .map_err(|error| error.to_string())?;
            let right = forge
                .diff(project, &base, head)
                .await
                .map_err(|error| error.to_string())?;
            if same_change(&left, &right) {
                heads.push(((*pr).to_owned(), (*head).to_owned()));
            }
        }
    }
    Ok(heads)
}

/// What recording a landing's output does besides the step's row (#9787),
/// all of it read from the forge before the first effect. A repair round's
/// findings are at the heads the landing tested.
///
/// # Errors
/// Fails on a forge error.
pub async fn landing_effects(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    output: &str,
    attempt: &str,
) -> Result<LandingEffects, String> {
    let protocol = run.protocol()?;
    let heads = same_change_heads(forge, protocol, step, output).await?;
    let mut tested = step.clone();
    write_heads(&mut tested, &heads)?;
    let landing = Landing::parse(last_line(output)).ok_or("the output ends in no landing line")?;
    let findings = match &landing {
        Landing::Conflict { .. } | Landing::Red { .. } if protocol == 2 => {
            Some(landing_findings_v2(forge, &tested.head, &landing, output).await?)
        }
        Landing::Conflict { .. } | Landing::Red { .. } => {
            Some(landing_findings_v1(&landing, output))
        }
        _ => None,
    };
    let asked = unstarted(output).is_some_and(|digest| {
        step.note
            .split("; ")
            .any(|part| part == asked_note(&digest))
    });
    Ok(LandingEffects {
        attempt: attempt.to_owned(),
        heads,
        findings,
        asked,
        ..LandingEffects::default()
    })
}

/// The digest of the evidence a landing blocked by `CI never started <PR>`
/// printed (#9771). Its names are the PR's own, and the note that keeps it
/// holds instructions.
pub(super) fn unstarted(output: &str) -> Option<String> {
    let missing = matches!(
        Landing::parse(last_line(output)),
        Some(Landing::Blocked(why)) if why.starts_with(CI_UNSTARTED)
    );
    let shown = output.lines().find(|line| line.starts_with("unstarted "));
    shown
        .filter(|_| missing)
        .map(|shown| hex_lower(&Sha256::digest(shown)))
}

/// What the operator is asked about CI that never started for `why`, once an
/// owner was.
pub(super) fn unchanged_since_asked(why: &str) -> String {
    format!("{why}: nothing changed since an owner was asked to correct it")
}

fn asked_note(digest: &str) -> String {
    format!("owner asked: CI {digest}")
}

/// A lift that bypassed the review rules says so in the step's note (#9199),
/// and one that was restored too (#9200).
pub(super) fn note_lifts(step: &mut Step, output: &str) {
    for added in output
        .lines()
        .filter_map(|line| lift::bypassed_note(line).or_else(|| left::restored_note(line)))
    {
        step.note = lift::with_note(&step.note, &added);
    }
}

/// Keep in the step's note what the landing says of its lifts and of a merge
/// at another head, which it gives while that is not settled (#9788).
fn note_landing(step: &mut Step, landing: &Landing, output: &str) -> Option<Elsewhere> {
    note_lifts(step, output);
    match landing {
        Landing::Blocked(why) => {
            let merge = Elsewhere::blocked(why, output)?;
            step.note = merge.noted(&step.note);
            Some(merge)
        }
        Landing::Merged | Landing::AlreadyMerged => {
            step.note = elsewhere::landed(&step.note);
            None
        }
        _ => None,
    }
}

/// Where the landing moves the step, its reds and note changed to match.
fn landing_op(
    step: &mut Step,
    landing: &Landing,
    effects: &LandingEffects,
    unstarted: Option<&str>,
) -> Option<Op> {
    match &landing {
        Landing::Merged | Landing::AlreadyMerged => Some(Op::Merged),
        Landing::ReviewRequired { .. } => None,
        Landing::Conflict { .. } | Landing::Red { .. } => {
            if matches!(landing, Landing::Red { .. }) && !effects.counted {
                step.red_after += 1;
            }
            if step.kind == StepKind::Reformat {
                step.kind = StepKind::Issue;
                step.note =
                    larch_core::implement_epic::reformat::failed_note("conflict or red at landing");
            }
            Some(Op::Review)
        }
        // A review owner once for each head, target and evidence, whose
        // digest the note keeps, then the operator (#9771).
        Landing::Blocked(_) => unstarted.filter(|_| !effects.asked).map(|digest| {
            step.note = lift::with_note(&step.note, &asked_note(digest));
            Op::Review
        }),
    }
}

/// Record a landing's output (section 6, The landing's course): the heads it
/// tested, then what its last line asks for.
///
/// The step changes under one hold of the run's state lock, once it is still as checked and
/// `accept` kept that the result was taken. Under protocol 2 `recording.json` has the whole
/// intended change before the first effect, and holds the step until the receipt in
/// `landings.tsv`; a run again with those `effects` makes the ones left (#9787).
///
/// # Errors
/// Refuses a landing output without a last line, and a step that changed since it was checked.
pub async fn record_landing_checked(
    forge: &dyn RunForge,
    run: &Run,
    checked: CheckedResult<'_>,
    mut effects: LandingEffects,
) -> Result<Vec<String>, String> {
    let last = last_line(checked.output);
    let landing = Landing::parse(last).ok_or_else(|| format!("`{last}` is no landing line"))?;
    let (name, output) = (checked.step.name.as_str(), checked.output);
    let v2 = run.protocol()? == 2;
    // The approval row is written after the heads.
    if matches!(landing, Landing::ReviewRequired { .. })
        || matches!(&landing, Landing::Blocked(why) if Elsewhere::blocked(why, "").is_some())
    {
        question_reads(run)?;
    }
    let (lock, mut table) = checked.take(run)?;
    let mut lists = run.lists();
    let step = table.get_mut(name)?;
    let start = step.clone();
    write_heads(step, &effects.heads)?;
    let elsewhere = if v2 {
        note_landing(step, &landing, output)
    } else {
        None
    };
    let unstarted = unstarted(output).filter(|_| v2);
    let op = landing_op(step, &landing, &effects, unstarted.as_deref());
    let effect = match &op {
        Some(op) => apply(&mut table, &mut lists, name, op)?,
        None => Effect::default(),
    };
    let end = table.get(name).ok_or("no such step")?.clone();
    let state = end.state;
    let verdict = last.split(' ').next().unwrap_or_default();
    let rows = vec![start, end];
    if v2 {
        unfinished::begin_landing(run, output, verdict, rows.clone(), &effects)?;
    }
    if let Landing::ReviewRequired { pr, why } = &landing {
        hold_for_approval(run, &lock, name, pr, why)?;
    }
    run.save_recorded(&table, name)?;
    if op.is_some() {
        run.save_lists(&lists)?;
    }
    if let Some(text) = effects.findings.clone() {
        let round = if v2 {
            let mut own = vec![digest(text.as_bytes())];
            own.extend(effects.stale.clone());
            super::round_files::reserve_kept(run, name, effects.round, &own, |round| {
                effects.round = Some(round);
                unfinished::begin_landing(run, output, verdict, rows, &effects)
            })?
        } else {
            next_round_v1(&run.step_dir(name)?)
        };
        write_round_findings(run, name, round, &text)?;
        effects.round = Some(round);
    }
    let question = match &landing {
        Landing::Blocked(why) if unstarted.is_some() && effects.asked => {
            Some(unchanged_since_asked(why))
        }
        // Asked in the same words again, a listed question stays one.
        _ => elsewhere
            .filter(|merge| merge.standing == Standing::Differs)
            .map(|merge| merge.question()),
    }
    .map(|text| unfinished::ask_in_recording(run, &lock, name, &text))
    .transpose()?;
    if v2 {
        unfinished::end_landing(&run.step_dir(name)?, &effects.attempt, output, verdict)?;
    }
    let mut lines = Vec::new();
    // The MRs that merged while a project's approval rules were down go
    // into the session's report (#9200).
    if v2 {
        lines.extend(output.lines().filter_map(left::window_line));
    }
    if let Landing::Blocked(why) = &landing {
        lines.push(format!("blocked {name} {why}"));
        lines.extend(question.map(|question| format!("question {name} {question}")));
    }
    drop(lock);
    if op.is_some() {
        lines.push(format!("step {name} {state}"));
        lines.extend(step_status(forge, effect).await);
    }
    lines.extend(asked_lines(
        name,
        &landing,
        output,
        effects.round,
        op.is_some(),
    ));
    Ok(lines)
}

/// What a landing just recorded asks of the session, `moved` when the step
/// went to another state.
fn asked_lines(
    name: &str,
    landing: &Landing,
    output: &str,
    round: Option<u32>,
    moved: bool,
) -> Vec<String> {
    let mut lines = Vec::new();
    match landing {
        Landing::Merged | Landing::AlreadyMerged => lines.extend(landed_lines(output)),
        Landing::ReviewRequired { pr, why } => lines.extend(approval_line(pr, why)),
        Landing::Conflict { .. } | Landing::Red { .. } => {
            let conflict = matches!(landing, Landing::Conflict { .. });
            let why = if conflict { "conflict" } else { "red" };
            let round = round.unwrap_or_default();
            lines.push(format!("findings {name} findings-{round}.md"));
            lines.push(format!("owner {name} why={why}"));
        }
        Landing::Blocked(_) if moved => lines.push(format!("owner {name} why=other")),
        Landing::Blocked(_) => {}
    }
    lines
}

/// The `landed <project> <commit>` line of each PR a landing merged.
pub(super) fn landed_lines(output: &str) -> Vec<String> {
    let heads = output.lines().filter_map(|line| line.strip_prefix("head "));
    heads
        .filter_map(|line| match line.split(' ').collect::<Vec<_>>()[..] {
            [pr, _, commit] if commit != "-" => {
                Some(format!("landed {} {commit}", project_of(pr).unwrap_or(pr)))
            }
            _ => None,
        })
        .collect()
}

/// [`record_landing_checked`] on the step as it is.
#[cfg(test)]
pub async fn record_landing(
    forge: &dyn RunForge,
    run: &Run,
    name: &str,
    output: &str,
) -> Result<Vec<String>, String> {
    let table = run.table()?;
    let step = table.get(name).ok_or("no such step")?;
    let checked = CheckedResult {
        step,
        output,
        accept: &|| Ok(()),
    };
    let effects = landing_effects(forge, run, step, output, "test").await?;
    record_landing_checked(forge, run, checked, effects).await
}

/// Protocol 2's findings for a conflict or red after agreement (#9195): the
/// round's record lines, then the conflict (rule 4) or one item for each
/// failed job (rule 8). `merge-target` writes the conflict's `target:` and
/// `paths:` lines once it has merged.
///
/// # Errors
/// Fails on a forge error reading a conflicted change.
pub async fn landing_findings_v2(
    forge: &dyn RunForge,
    heads: &[String],
    landing: &Landing,
    output: &str,
) -> Result<String, String> {
    use larch_core::implement_epic::conflict_round::{Record, conflict_findings, red_findings};
    if let Landing::Conflict { pr, why } = landing {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        let record = Record {
            heads: heads.to_vec(),
            ..Record::default()
        };
        return Ok(conflict_findings(
            &record,
            &change.base,
            &change.branch,
            why,
        ));
    }
    // A red with no `failed` line (the queue's red, the CI limit's timeout)
    // is one finding in the failed job's form, so `checks after` takes it
    // and the landing gate lets the owner dispute it.
    Ok(red_findings(heads, output).unwrap_or_else(|| {
        let red = output
            .lines()
            .rev()
            .find(|line| line.starts_with("red "))
            .unwrap_or_else(|| last_line(output));
        format!(
            "{}## 1. blocking: the job pipeline failed\n{red}\n",
            Record {
                heads: heads.to_vec(),
                ..Record::default()
            }
            .render(),
        )
    }))
}

/// Version 58's findings for a landing's conflict or failed jobs (protocol
/// 1): the conflict is finding 1.
#[must_use]
pub fn landing_findings_v1(landing: &Landing, output: &str) -> String {
    let mut text = String::new();
    if let Landing::Conflict { pr, why } = landing {
        let _ = writeln!(
            text,
            "## 1. blocking: {pr} conflicts at landing\n{why}\nFix: merge the default branch in, never rewriting history."
        );
    } else {
        for (index, line) in output
            .lines()
            .filter(|line| line.starts_with("failed "))
            .enumerate()
        {
            let _ = writeln!(
                text,
                "## {}. blocking: CI failed after agreement\n{line}\nFix: make the job pass.",
                index + 1
            );
        }
        if text.is_empty() {
            let _ = writeln!(
                text,
                "## 1. blocking: CI failed after agreement\n{}\nFix: make CI pass.",
                last_line(output)
            );
        }
    }
    text
}

/// Protocol 1's next round: one past every findings and answers file.
fn next_round_v1(dir: &Path) -> u32 {
    let names: Vec<String> = fs::read_dir(dir).map_or_else(
        |_| Vec::new(),
        |entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        },
    );
    larch_core::implement_epic::rounds::next_round(names.iter().map(String::as_str))
}

/// Write a landing's findings as those of `round`, and mark it as the round a
/// fixer starts at.
fn write_round_findings(run: &Run, name: &str, round: u32, text: &str) -> Result<(), String> {
    let dir = run.step_dir(name)?;
    super::write_atomic(&dir.join(format!("findings-{round}.md")), text)?;
    super::write_atomic(&dir.join("fix-round"), &format!("{round}\n"))
}

pub fn land_record(args: &LandRecordArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let output = read_file(&args.file)?;
    with_forge(&run.epic(), async |forge, pace| {
        super::attempts::record_landing(forge, pace, &run, &args.step, &output)
            .await
            .map(Outcome::ok)
    })
}

/// Wait for the default branch's CI on a merge commit (section 6, Post-merge).
///
/// # Errors
/// Fails on a forge error.
pub async fn post_merge(
    forge: &dyn RunForge,
    pace: &Pace,
    project: &str,
    commit: &str,
) -> Result<Vec<String>, String> {
    let requires_checks = forge
        .requires_checks(project)
        .await
        .map_err(|error| error.to_string())?;
    let start = pace.now();
    let retries = BTreeMap::new();
    let verdict = loop {
        let checks = forge
            .checks(project, commit)
            .await
            .map_err(|error| error.to_string())?;
        let elapsed = u64::try_from(pace.now() - start).unwrap_or(0);
        match ci::decide(&checks, &retries, elapsed, requires_checks) {
            Decision::Final(verdict) => break (verdict, checks),
            Decision::Retry(_) if elapsed >= limits::POST_MERGE_SECONDS => {
                break (CiVerdict::Red, checks);
            }
            _ if elapsed >= limits::POST_MERGE_SECONDS => {
                return Ok(vec![format!("pipeline timeout - {commit}")]);
            }
            _ => pace.sleep(limits::CI_POLL_SECONDS).await,
        }
    };
    let (verdict, checks) = verdict;
    let status = match verdict {
        CiVerdict::Green => "success",
        CiVerdict::Red => "failed",
        CiVerdict::Manual => "manual",
        CiVerdict::None | CiVerdict::Conflict => "-",
    };
    let url = checks.first().map_or("-", |check| check.url.as_str());
    let mut lines = vec![format!("pipeline {} {status} {url}", verdict.as_str())];
    let tags = forge
        .commit_tags(project, commit)
        .await
        .map_err(|error| error.to_string())?;
    lines.extend(tags.into_iter().map(|tag| format!("tag {tag}")));
    Ok(lines)
}

/// Whether a wait of `project`'s default branch with no pipeline goes on.
/// Only GitHub's required checks keep it going: on GitLab the setting is the
/// merge request's pipeline, and the default branch may run none.
async fn awaits_checks(
    forge: &dyn RunForge,
    pace: &Pace,
    limit_at: i64,
    notes: &mut Vec<String>,
    project: &str,
) -> Result<bool, String> {
    if forge.kind() != ForgeKind::GitHub {
        return Ok(false);
    }
    patient(pace, limit_at, "required checks", notes, || {
        forge.requires_checks(project)
    })
    .await
}

/// Protocol 2's wait for the default branch's own CI on a merge commit
/// (section 6, Post-merge, issue #9196). Every read is patient. A failed job is retried
/// only when the default-branch rule lets every failed job be, at most
/// [`limits::CI_INFRA_RETRIES`] times per label, the forge's listed retries
/// counted. Each `retried` line goes to `emit` at once. A retry the forge
/// holds back because the run is still going is said on stderr and asked
/// again at the next poll, no retry spent; any other refusal is said on
/// stderr and the red stands. At the limit the wait says
/// why on stderr and exits 3 with no `pipeline` line.
///
/// # Errors
/// A read that fails past its patient tries.
pub async fn post_merge_v2(
    forge: &dyn RunForge,
    pace: &Pace,
    project: &str,
    commit: &str,
    emit: &mut (dyn FnMut(&str) + Send),
) -> Result<Outcome, String> {
    let start = pace.now();
    let limit_at = start + i64::try_from(limits::POST_MERGE_SECONDS).unwrap_or(i64::MAX);
    let mut notes = Vec::new();
    let settings = patient(pace, limit_at, "settings", &mut notes, || {
        forge.settings(project)
    })
    .await?;
    let branch = settings.default_branch.clone();
    let requires_checks = awaits_checks(forge, pace, limit_at, &mut notes, project).await?;
    let mut own: BTreeMap<String, u32> = BTreeMap::new();
    // The latest retry of each job.
    let mut new_jobs: Vec<RetriedJob> = Vec::new();
    // After a retry the wait follows the retried pipeline by its id (rule 2).
    let mut followed: Option<String> = None;
    let mut patience = super::gating::Patience::default();
    let (verdict, read, retries) = loop {
        let mut read = patient(pace, limit_at, "default-branch CI", &mut notes, || {
            forge.default_ci(project, commit, &branch, followed.as_deref())
        })
        .await?
        .unwrap_or_default();
        let mut say = |note: String| eprintln!("{note}");
        read.checks = patience.judged(pace.now(), &read.checks, &mut say);
        let retries = most_retries(&read.retries, &own);
        let after_retry = !own.is_empty() || retries.values().any(|count| *count > 0);
        let elapsed = u64::try_from(pace.now() - start).unwrap_or(0);
        // A retried job has ended once a newer push cancelled it, or a newer
        // run of the same commit replaced its run.
        let ended = |retried: &RetriedJob| {
            let run = retried.run.as_ref();
            run.is_some_and(|run| read.replaced.contains(run))
                || read.superseded.iter().any(|check| check.job == retried.job)
        };
        let latest: Vec<String> = new_jobs
            .iter()
            .filter(|retried| retried.known && !ended(retried))
            .map(|retried| retried.job.clone())
            .collect();
        // The rerun of a job whose new id is not known has not shown yet.
        let stale = new_jobs.iter().any(|retried| {
            !retried.known
                && !ended(retried)
                && read.checks.iter().any(|check| check.job == retried.job)
        });
        let mut look = ci::post_merge_look(
            &read.checks,
            &retries,
            &latest,
            read.status == "failed",
            after_retry,
            elapsed,
            requires_checks,
        )
        .sparing(&read.checks, &read.no_rerun);
        if !read.superseded.is_empty() {
            look = look.beside_superseded(&read.checks);
        }
        if stale {
            look = ci::Look::Wait(ci::Unsettled::RetriedOpen);
        }
        let unsettled = match look {
            ci::Look::Final(verdict) => break (verdict, read, retries),
            ci::Look::Superseded => {
                let url = read.superseded.first().map_or("", |check| &check.url);
                let lines = vec![ci::superseded_line(url)];
                return with_tags(forge, pace, limit_at, &mut notes, (project, commit), lines)
                    .await;
            }
            ci::Look::Wait(why) => why,
            ci::Look::Retry(jobs) => {
                let mine = (&mut own, &mut new_jobs, &mut followed);
                let at = (project, commit, &read);
                match post_merge_retry(forge, at, jobs, mine, emit).await {
                    Some(unsettled) => unsettled,
                    None => break (CiVerdict::Red, read, retries),
                }
            }
        };
        if elapsed >= limits::POST_MERGE_SECONDS {
            eprintln!("{}", unsettled.message(commit));
            return Ok(Outcome::with_code(Vec::new(), 3));
        }
        pace.sleep(limits::CI_POLL_SECONDS).await;
    };
    let (status, url) = status_and_url(verdict, &read);
    let fetches: Vec<&ci::Check> = read
        .checks
        .iter()
        .filter(|check| verdict == CiVerdict::Red && ci::diagnosable(check, &retries))
        .collect();
    let diagnosed = diagnosed(
        forge,
        pace,
        limit_at,
        &mut notes,
        (project, commit, &branch),
        &fetches,
    )
    .await?;
    let lines = ci::post_merge_lines(verdict, status, url, &read.checks, &diagnosed);
    with_tags(forge, pace, limit_at, &mut notes, (project, commit), lines).await
}

/// Each label's retries: the forge's `listed` ones or this wait's `own`,
/// whichever are more.
fn most_retries(
    listed: &BTreeMap<String, u32>,
    own: &BTreeMap<String, u32>,
) -> BTreeMap<String, u32> {
    let mut retries = listed.clone();
    for (label, count) in own {
        let listed = retries.entry(label.clone()).or_default();
        *listed = (*listed).max(*count);
    }
    retries
}

/// A settled post-merge's `lines`, then one `tag` line per tag on the commit.
async fn with_tags(
    forge: &dyn RunForge,
    pace: &Pace,
    limit_at: i64,
    notes: &mut Vec<String>,
    (project, commit): (&str, &str),
    mut lines: Vec<String>,
) -> Result<Outcome, String> {
    let tags = patient(pace, limit_at, "tags", notes, || {
        forge.commit_tags(project, commit)
    })
    .await?;
    lines.extend(tags.into_iter().map(|tag| format!("tag {tag}")));
    Ok(Outcome::ok(lines))
}

/// A job a retry started: its id, or the retried job's where the new one is
/// not `known`, and the workflow run it belongs to (GitHub), kept since a
/// later attempt of the run no longer lists the job.
pub(super) struct RetriedJob {
    label: String,
    job: String,
    known: bool,
    run: Option<String>,
}

impl RetriedJob {
    /// Whether the retry `next` replaces this one: it retried this very job,
    /// or this one's new job is of the same label and run, since the forge
    /// lists only a run's latest jobs. Two workflows can share a label, and a
    /// job whose new id is not known is waited for by its own.
    fn replaced_by(&self, next: &Self, old: &str) -> bool {
        self.job == old || (self.known && self.label == next.label && self.run == next.run)
    }
}

/// Post-merge's own retries, each label's count and each job's latest, and the
/// pipeline the wait follows after a retry.
type OwnRetries<'a> = (
    &'a mut BTreeMap<String, u32>,
    &'a mut Vec<RetriedJob>,
    &'a mut Option<String>,
);

/// Retry the failed `jobs` of one look at `read`, each `retried` line to
/// `emit`. A retry the forge holds back because the run is still going is
/// said on stderr and asked again at the next poll, no retry spent. `None`
/// when the forge refuses one otherwise, said on stderr: the red stands.
/// Else why the wait goes on.
pub(super) async fn post_merge_retry(
    forge: &dyn RunForge,
    (project, commit, read): (&str, &str, &DefaultCi),
    jobs: Vec<ci::Check>,
    (own, new_jobs, followed): OwnRetries<'_>,
    emit: &mut (dyn FnMut(&str) + Send),
) -> Option<ci::Unsettled> {
    // Every retry held back while the run is going leaves it running.
    let mut unsettled = ci::Unsettled::Running;
    for job in jobs {
        match forge.retry_job(project, &job.job).await {
            Ok(new_job) => {
                emit(&ci::retried_line(&job, new_job.as_deref().unwrap_or("-")));
                unsettled = ci::Unsettled::RetriedOpen;
                *own.entry(job.label()).or_default() += 1;
                if followed.is_none() && !read.pipeline.is_empty() {
                    *followed = Some(read.pipeline.clone());
                }
                let retried = RetriedJob {
                    label: job.label(),
                    known: new_job.is_some(),
                    run: read.runs.get(&job.job).cloned(),
                    job: new_job.unwrap_or_else(|| job.job.clone()),
                };
                new_jobs.retain(|earlier| !earlier.replaced_by(&retried, &job.job));
                new_jobs.push(retried);
            }
            Err(error) if error.kind == FailureKind::StillRunning => {
                eprintln!(
                    "post-merge on {commit}: {}",
                    ci::rerun_held_line(&job, &error)
                );
            }
            Err(error) => {
                eprintln!(
                    "post-merge on {commit}: retry of {} refused: {error}",
                    job.job
                );
                return None;
            }
        }
    }
    Some(unsettled)
}

/// The `pipeline` line's status and page: the pipeline's own (GitLab), else
/// the verdict's word and the first check's page (GitHub).
fn status_and_url(verdict: CiVerdict, read: &DefaultCi) -> (&str, &str) {
    let status = if read.status.is_empty() {
        match verdict {
            CiVerdict::Green => "success",
            CiVerdict::Red => "failed",
            CiVerdict::Manual => "manual",
            CiVerdict::None | CiVerdict::Conflict => "-",
        }
    } else {
        read.status.as_str()
    };
    let url = if read.url.is_empty() {
        read.checks.first().map_or("-", |check| check.url.as_str())
    } else {
        read.url.as_str()
    };
    (status, url)
}

/// Rule 6's `diagnosed` lines of a red default branch, as `(job id, what)`:
/// for each failed repository fetch in `fetches`, what the landed change's
/// files and the job's checkout error say most likely caused it. The files
/// are read once, and only when there is a fetch to diagnose.
async fn diagnosed(
    forge: &dyn RunForge,
    pace: &Pace,
    limit_at: i64,
    notes: &mut Vec<String>,
    (project, commit, branch): (&str, &str, &str),
    fetches: &[&ci::Check],
) -> Result<Vec<(String, String)>, String> {
    if fetches.is_empty() {
        return Ok(Vec::new());
    }
    let files = patient(pace, limit_at, "landed files", notes, || {
        forge.landed_files(project, commit, branch)
    })
    .await?;
    let gitlab = forge.kind() == ForgeKind::GitLab;
    let mut lines = Vec::new();
    for check in fetches {
        let error = patient(pace, limit_at, "checkout error", notes, || {
            forge.checkout_error(project, &check.job)
        })
        .await?;
        lines.push((
            check.job.clone(),
            ci::diagnose(&files, error.as_deref(), gitlab),
        ));
    }
    Ok(lines)
}

pub fn post_merge_verb(args: &PostMergeArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if run.protocol()? == 2 {
        ci::full_sha(&args.commit)?;
        return with_forge(&run.epic(), async |forge, pace| {
            post_merge_v2(forge, pace, &args.project, &args.commit, &mut |line| {
                let mut stdout = std::io::stdout().lock();
                let _ = writeln!(stdout, "{line}");
                let _ = stdout.flush();
            })
            .await
        });
    }
    with_forge(&run.epic(), async |forge, pace| {
        Ok(Outcome::ok(
            post_merge(forge, pace, &args.project, &args.commit).await?,
        ))
    })
}
