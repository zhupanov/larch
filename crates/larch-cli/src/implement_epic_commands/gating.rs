//! The protocol-2 CI wait (#9146): the CI that gates the PR's head, CI
//! started once where a configured head has none, patient reads, and full
//! SHAs, and an end at a change that conflicts with its target (#9269).
//! Protocol 1 keeps [`super::landing::ci_wait`].

use super::{
    binding::Pace,
    landing::{CI_UNSTARTED, CiResult, CiStop, CiStopKind, fetch_related, patient},
};
use larch_core::implement_epic::{
    ci::{self, Check, CheckState, CiVerdict, Decision, Optional},
    ci_absence::{Absence, Evidence, Unshown},
    forge::{
        ChangeRequest, ChangeState, FailureKind, ForgeKind, Gate, Mergeability, RepoSettings,
        RunForge, StartResult,
    },
    settings::limits,
    table::project_of,
};
use std::collections::{BTreeMap, BTreeSet};

/// One protocol-2 wait's state.
struct Waiter<'a> {
    forge: &'a dyn RunForge,
    pace: &'a Pace,
    pr: &'a str,
    head: &'a str,
    project: String,
    /// The change's number, for the merged-results ref.
    iid: String,
    start: bool,
    began: i64,
    notes: &'a mut Vec<String>,
    retries: BTreeMap<String, u32>,
    rerun: Vec<Check>,
    configured: Option<bool>,
    /// What showed no CI at a head before this wait (GitHub): at the same
    /// head and target it needs no second look.
    prior: Option<&'a Evidence>,
    /// What this wait read of the CI to come (GitHub), and when the time it
    /// gives began.
    evidence: Option<Evidence>,
    absent_since: i64,
    /// The target the last poll saw.
    target: Option<String>,
    /// The pipeline this wait started: id and URL.
    started: Option<(String, String)>,
    first_try: Option<i64>,
    failed_starts: u32,
    last_error: Option<String>,
    /// A start failed: the next poll looks for the pipeline it may have made.
    unanswered: bool,
    /// Polls in a row that read the open change as conflicting.
    conflicts: u32,
    /// What the last poll could not read or left out: a head the forge didn't
    /// give, or the gate's notes on its downstream pipelines.
    last_notes: Vec<String>,
    patience: Patience,
}

/// What a wait remembers of the checks that run, to stop waiting for an
/// optional one in time (#9770).
#[derive(Default)]
pub(super) struct Patience {
    /// When a poll first saw each check running, by its id.
    first_seen: BTreeMap<String, i64>,
    /// The optional checks the wait no longer waits for, by id.
    waived: BTreeSet<String>,
}

impl Patience {
    /// The `checks` to judge at `now`, each one newly left out told to
    /// `say`: an external one shown to be optional counts no longer once it is
    /// still pending [`limits::CI_OPTIONAL_SECONDS`] after the poll that first
    /// saw it.
    pub(super) fn judged(
        &mut self,
        now: i64,
        checks: &[Check],
        say: &mut dyn FnMut(String),
    ) -> Vec<Check> {
        for check in checks.iter().filter(|check| check.running()) {
            let first = *self.first_seen.entry(check.job.clone()).or_insert(now);
            if check.optional != Optional::No
                && now - first >= limits::CI_OPTIONAL_SECONDS
                && self.waived.insert(check.job.clone())
            {
                say(format!(
                    "optional check {} is still pending after {} s, judged without it: {}",
                    check.label(),
                    now - first,
                    check.url
                ));
            }
        }
        ci::waive(checks, &self.waived, false)
    }
}

impl<'a> Waiter<'a> {
    fn elapsed(&self) -> u64 {
        u64::try_from(self.pace.now() - self.began).unwrap_or(0)
    }

    fn limit_at(&self) -> i64 {
        self.began + i64::try_from(limits::CI_LIMIT_SECONDS).unwrap_or(i64::MAX)
    }

    fn say(&mut self, line: String) {
        eprintln!("{line}");
        self.notes.push(line);
    }

    /// Keep what this poll could not read or left out, each said once.
    fn note(&mut self, notes: Vec<String>) {
        for note in &notes {
            if !self.notes.contains(note) {
                self.say(note.clone());
            }
        }
        self.last_notes = notes;
    }

    async fn read<T>(
        &mut self,
        what: &str,
        read: impl FnMut() -> larch_core::implement_epic::forge::RunFuture<'a, T>,
    ) -> Result<T, CiStop> {
        patient(self.pace, self.limit_at(), what, self.notes, read)
            .await
            .map_err(|why| CiStop::new(CiStopKind::Read, why))
    }

    /// One poll: `Some` ends the wait.
    async fn poll(&mut self, settings: &RepoSettings) -> Result<Option<CiResult>, CiStop> {
        let (forge, pr, head) = (self.forge, self.pr, self.head);
        let change = self.read(pr, move || forge.read_change(pr)).await?;
        if change.state == ChangeState::Closed {
            return Err(CiStop::new(CiStopKind::Closed, format!("{pr} is closed")));
        }
        let last = self.target.replace(change.base.clone());
        if last.is_some_and(|last| last != change.base) {
            self.evidence = None;
            self.absent_since = self.pace.now();
        }
        self.last_notes.clear();
        // With no head given, nothing shows whether it moved.
        if change.state == ChangeState::Open && change.head.is_empty() && ci::full_sha(head).is_ok()
        {
            return Ok(self.no_head());
        }
        // A short head is refused whatever the state: a prefix of a merged
        // change's head would otherwise wait to the limit.
        if change.state == ChangeState::Open || ci::full_sha(head).is_err() {
            ci::head_check(head, pr, &change.head).map_err(|why| {
                let kind = if ci::full_sha(head).is_ok() {
                    CiStopKind::MovedHead
                } else {
                    CiStopKind::Refused
                };
                CiStop::new(kind, why)
            })?;
        }
        // Only an open change has been checked at the reviewed head: a
        // merged one may sit at a head nobody reviewed, so it is never started.
        let open = change.state == ChangeState::Open;
        if open && change.mergeable == Mergeability::Conflict {
            self.conflicts += 1;
        } else {
            self.conflicts = 0;
        }
        if self.unanswered {
            self.adopt_or_start(open).await?;
        }
        let what = format!("{pr}'s gating CI");
        let gate = self.read(&what, move || forge.gating_ci(pr, head)).await?;
        // The gate reads the change again.
        if gate == Gate::NoHead {
            return Ok(self.no_head());
        }
        // GitHub runs no PR CI at a head that conflicts with its target: a
        // conflict read twice in a row with no gating checks, or with only
        // missing required ones left, ends the wait.
        let checked = matches!(&gate, Gate::Ours { checks, .. } if !ci::unobserved(checks));
        let comes = match &gate {
            Gate::Ours { checks, .. } if checked => {
                !ci::only_missing(&ci::waive(checks, &self.patience.waived, false))
            }
            _ => false,
        };
        if self.conflicts >= limits::CI_CONFLICT_POLLS && !comes {
            let line = ci::conflict_line(&change.url);
            return Ok(Some(self.result(CiVerdict::Conflict, vec![line])));
        }
        match gate {
            // Nothing but requirements nobody answered yet.
            Gate::Ours { checks, .. } if !checks.is_empty() && !checked => {
                self.name_missing(&checks);
                self.absent(&change, open, None).await
            }
            Gate::Ours {
                checks,
                url,
                seconds,
                project,
                notes,
                unshown,
            } => {
                self.note(notes);
                self.name_missing(&checks);
                let present = ci::given(&checks);
                let mut left_out = Vec::new();
                let mut say = |note| left_out.push(note);
                let checks = self.patience.judged(self.pace.now(), &checks, &mut say);
                for note in left_out {
                    self.say(note);
                }
                // Only checks left out are there: the rest may still come.
                if checks.is_empty() && self.forge.kind() == ForgeKind::GitHub {
                    return self.unregistered(&change.base, &unshown, &present).await;
                }
                let url = url.unwrap_or_else(|| change.url.clone());
                let runs_in = project.unwrap_or_else(|| self.project.clone());
                self.decide(&change, settings, &checks, &url, seconds, &runs_in)
                    .await
            }
            Gate::NotYet | Gate::NoHead => Ok(None),
            Gate::Absent(unshown) => self.absent(&change, open, Some(&unshown)).await,
        }
    }

    /// The change was read with no head: said, and asked again at the next poll.
    fn no_head(&mut self) -> Option<CiResult> {
        self.conflicts = 0;
        self.note(vec![format!("{} was read with no head", self.pr)]);
        None
    }

    /// Keep the required checks no one has given for the timeout's message.
    fn name_missing(&mut self, checks: &[Check]) {
        let missing = checks
            .iter()
            .filter(|check| check.state == CheckState::Missing);
        self.last_notes
            .extend(missing.map(|check| format!("required check {} has no result", check.name)));
    }

    async fn decide(
        &mut self,
        change: &ChangeRequest,
        settings: &RepoSettings,
        checks: &[Check],
        url: &str,
        seconds: Option<u64>,
        runs_in: &str,
    ) -> Result<Option<CiResult>, CiStop> {
        let elapsed = self.elapsed();
        let requires_checks = !settings.merge_without_checks;
        match ci::decide(checks, &self.retries, elapsed, requires_checks) {
            Decision::Final(verdict) => {
                let base = if verdict == CiVerdict::Green {
                    self.forge
                        .base_durations(&self.project, &change.base)
                        .await
                        .unwrap_or_default()
                } else {
                    BTreeMap::new()
                };
                let diff = self
                    .forge
                    .diff(&self.project, &change.base, self.head)
                    .await
                    .unwrap_or_default();
                let fetch_changed = diff.keys().any(|path| fetch_related(path));
                let lines = ci::render_timed(
                    verdict,
                    checks,
                    &self.rerun,
                    &base,
                    url,
                    fetch_changed,
                    seconds,
                );
                Ok(Some(self.result(verdict, lines)))
            }
            Decision::Retry(jobs) => {
                for job in jobs {
                    match self.forge.retry_job(runs_in, &job.job).await {
                        Ok(_) => {
                            *self.retries.entry(job.label()).or_default() += 1;
                            self.rerun.push(job);
                        }
                        // Asked again at the next poll, no retry spent.
                        Err(error) if error.kind == FailureKind::StillRunning => {
                            self.say(ci::rerun_held_line(&job, &error));
                        }
                        Err(error) => return Err(refused(error.to_string())),
                    }
                }
                Ok(None)
            }
            Decision::Wait => Ok(None),
        }
    }

    fn result(&self, verdict: CiVerdict, mut lines: Vec<String>) -> CiResult {
        if let Some((id, url)) = &self.started {
            lines.push(format!("started {id} {url}"));
        }
        CiResult {
            verdict,
            lines,
            waived: self.patience.waived.clone(),
            absence: None,
        }
    }

    /// No check at the head (GitHub): what its target requires, the workflows
    /// that apply and its earlier heads say how long one may still come.
    /// `unshown` is what this poll's read of the requirements left out, and
    /// `present` the checks at the head that the wait left out.
    async fn unregistered(
        &mut self,
        target: &str,
        unshown: &Unshown,
        present: &BTreeSet<(String, bool)>,
    ) -> Result<Option<CiResult>, CiStop> {
        let (forge, pr, head) = (self.forge, self.pr, self.head);
        let stands =
            |evidence: &Evidence| evidence.is_of(head, target) && evidence.saw(unshown, present);
        if let Some(prior) = self.prior.filter(|prior| stands(prior)) {
            return Ok(Some(self.no_ci(prior.clone())));
        }
        self.evidence = self.evidence.take().filter(stands);
        let seconds = u64::try_from(self.pace.now() - self.absent_since).unwrap_or(0);
        if seconds < limits::CI_NONE_PROBE_SECONDS {
            return Ok(None);
        }
        if self.evidence.is_none() {
            let what = format!("what CI {pr} should have");
            let read = self.read(&what, move || forge.ci_evidence(pr)).await?;
            ci::head_check(head, pr, &read.head)
                .map_err(|why| CiStop::new(CiStopKind::MovedHead, why))?;
            self.evidence = Some(read);
        }
        // Read of another target, other requirements or other checks than
        // this poll saw: the next one looks again.
        let Some(evidence) = self.evidence.clone().filter(stands) else {
            return Ok(None);
        };
        match evidence.decide(seconds, false) {
            Absence::Wait => Ok(None),
            Absence::NoCi(note) => {
                if let Some(note) = note {
                    self.say(note);
                }
                Ok(Some(self.no_ci(evidence)))
            }
            Absence::Late(what) => {
                self.say(format!(
                    "{what}, but no check registered at {head} within {} s",
                    limits::CI_REGISTER_SECONDS
                ));
                let why = format!("{CI_UNSTARTED} {pr}");
                let mut stop = CiStop::new(CiStopKind::Unstarted, why);
                stop.shown = format!("{head} {target} {what}");
                Err(stop)
            }
            Absence::Unread(what) => Err(CiStop::new(CiStopKind::Unread, format!("{what} {pr}"))),
        }
    }

    fn no_ci(&self, evidence: Evidence) -> CiResult {
        let mut result = self.result(CiVerdict::None, vec![none_line()]);
        result.absence = Some(evidence);
        result
    }

    /// No gating pipeline on the change; `open` when this poll found it open
    /// at the reviewed head, the only state a start is sent in, `unshown` what
    /// the read of the target's requirements left out, or `None` when required
    /// checks are what nobody has given.
    async fn absent(
        &mut self,
        change: &ChangeRequest,
        open: bool,
        unshown: Option<&Unshown>,
    ) -> Result<Option<CiResult>, CiStop> {
        let elapsed = self.elapsed();
        let due =
            open && self.start && self.first_try.is_none() && elapsed >= limits::CI_START_SECONDS;
        if self.forge.kind() == ForgeKind::GitHub {
            if due {
                self.try_start().await?;
            }
            let Some(unshown) = unshown else {
                self.evidence = None;
                return Ok(None);
            };
            return self
                .unregistered(&change.base, unshown, &BTreeSet::new())
                .await;
        }
        if elapsed < limits::CI_NONE_PROBE_SECONDS {
            return Ok(None);
        }
        let configured = if let Some(configured) = self.configured {
            configured
        } else {
            let (forge, project, head) = (self.forge, self.project.clone(), self.head);
            let what = format!("{project}'s CI configuration at {head}");
            let configured = self
                .read(&what, move || {
                    let project = project.clone();
                    Box::pin(async move { forge.ci_configured(&project, head).await })
                })
                .await?;
            self.configured = Some(configured);
            configured
        };
        if !configured {
            return Ok(Some(self.result(CiVerdict::None, vec![none_line()])));
        }
        if due {
            self.try_start().await?;
        }
        Ok(None)
    }

    /// Start the change's CI. A refusal with the forge's own message fails
    /// the wait; any other failure is tried again from the next poll.
    async fn try_start(&mut self) -> Result<(), CiStop> {
        let now = self.pace.now();
        self.first_try.get_or_insert(now);
        let pr = self.pr;
        match self.forge.start_ci(pr).await {
            Ok(StartResult::Started { id, url }) => {
                self.unanswered = false;
                self.started = Some((id, url));
                Ok(())
            }
            Ok(StartResult::Refused(message)) => Err(refused(format!(
                "the forge refused to start CI on {pr}: {message}"
            ))),
            Ok(StartResult::Unsupported) => {
                let kind = self.forge.kind().as_str();
                self.say(format!(
                    "{kind} has no call that starts {pr}'s CI: waiting as without --start"
                ));
                Ok(())
            }
            Err(error) => {
                self.failed_starts += 1;
                let tries = limits::CI_READ_TRIES;
                if self.failed_starts >= tries {
                    return Err(refused(format!(
                        "starting CI on {pr} failed {tries} times: {error}"
                    )));
                }
                self.say(format!(
                    "POST {pr} pipeline failed ({} of {tries}), looked for at the next poll: {error}",
                    self.failed_starts
                ));
                self.last_error = Some(error.to_string());
                self.unanswered = true;
                Ok(())
            }
        }
    }

    /// After a failed start: take a pipeline it may have made, else try again
    /// while the change is `open` at the reviewed head.
    async fn adopt_or_start(&mut self, open: bool) -> Result<(), CiStop> {
        let (forge, pr) = (self.forge, self.pr);
        let what = format!("{pr}'s pipelines");
        let pipelines = self.read(&what, move || forge.ci_pipelines(pr)).await?;
        let first_try = self.first_try.unwrap_or_else(|| self.pace.now());
        if let Some(found) = ci::adopted(&pipelines, &self.iid, self.head, first_try) {
            self.unanswered = false;
            self.started = Some((found.id.clone(), found.url.clone()));
            let line = format!("{pr}: pipeline {} came of the failed start", found.id);
            self.say(line);
            return Ok(());
        }
        if !open {
            return Ok(());
        }
        self.try_start().await
    }

    fn timed_out(&self) -> String {
        let mut text = self.unfinished();
        for note in &self.last_notes {
            text.push_str("; ");
            text.push_str(note);
        }
        text
    }

    fn unfinished(&self) -> String {
        if let Some((id, url)) = &self.started {
            return format!(
                "CI on {} did not finish within {} s; this wait started pipeline {id} {url}: look at it",
                self.head,
                limits::CI_LIMIT_SECONDS
            );
        }
        if self.unanswered
            && let Some(error) = &self.last_error
        {
            return format!("starting CI on {} failed: {error}", self.pr);
        }
        format!(
            "CI on {} did not finish within {} s",
            self.head,
            limits::CI_LIMIT_SECONDS
        )
    }
}

const fn refused(why: String) -> CiStop {
    CiStop::new(CiStopKind::Refused, why)
}

fn none_line() -> String {
    "none - - -".to_owned()
}

/// Wait for the CI that gates `head` of `pr` (protocol 2): a 30 s poll and a
/// 2 h limit, reads asked again, and with `start` the PR's CI started once
/// where its configured head has none. A PR read as conflicting with its
/// target on two polls in a row, with no gating checks at its head, ends the
/// wait `conflict <PR URL>`. Each failure asked again, and each retry the
/// forge holds back because the job's run is still going (no retry spent),
/// is said on stderr and kept in `notes`.
///
/// # Errors
/// Fails when `head` is no full SHA or no longer the PR's head, the PR is
/// closed, a read fails 5 times, the forge refuses a start or a retry for
/// any other reason, or the limit passes; on GitHub also when checks that
/// should come never register, or what the target requires can't be read
/// (#9771).
///
/// An external check shown not to be required holds the wait for at most
/// [`limits::CI_OPTIONAL_SECONDS`]; the result names those it left out.
pub async fn gated_wait(
    forge: &dyn RunForge,
    pace: &Pace,
    pr: &str,
    head: &str,
    start: bool,
    notes: &mut Vec<String>,
) -> Result<CiResult, CiStop> {
    gated_wait_after(forge, pace, (pr, head), start, None, notes).await
}

/// [`gated_wait`], with the evidence an earlier wait of the same landing found
/// no CI by.
///
/// # Errors
/// As [`gated_wait`].
pub(super) async fn gated_wait_after(
    forge: &dyn RunForge,
    pace: &Pace,
    (pr, head): (&str, &str),
    start: bool,
    prior: Option<&Evidence>,
    notes: &mut Vec<String>,
) -> Result<CiResult, CiStop> {
    let project = project_of(pr)
        .ok_or_else(|| refused(format!("`{pr}` is no PR")))?
        .to_owned();
    if head.is_empty() || head.len() > 40 || !head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        ci::full_sha(head).map_err(refused)?;
    }
    let iid = pr
        .rsplit_once(['#', '!'])
        .map_or("", |(_, iid)| iid)
        .to_owned();
    let mut waiter = Waiter {
        forge,
        pace,
        pr,
        head,
        project,
        iid,
        start,
        began: pace.now(),
        notes,
        retries: BTreeMap::new(),
        rerun: Vec::new(),
        configured: None,
        prior,
        evidence: None,
        absent_since: pace.now(),
        target: None,
        started: None,
        first_try: None,
        failed_starts: 0,
        last_error: None,
        unanswered: false,
        conflicts: 0,
        last_notes: Vec::new(),
        patience: Patience::default(),
    };
    let project = waiter.project.clone();
    let settings = waiter
        .read(&project.clone(), move || {
            let project = project.clone();
            Box::pin(async move { forge.settings(&project).await })
        })
        .await?;
    loop {
        if let Some(result) = waiter.poll(&settings).await? {
            return Ok(result);
        }
        if waiter.elapsed() >= limits::CI_LIMIT_SECONDS {
            return Err(CiStop::new(CiStopKind::TimedOut, waiter.timed_out()));
        }
        pace.sleep(limits::CI_POLL_SECONDS).await;
    }
}
