//! CI on one commit (section 6, Wait for CI on one commit): every check run and commit status on a
//! SHA, classified as green, red, manual, or none.
//!
//! Infrastructure failures are retried up to twice per job, and only when
//! every failed job is one. A forge names which failures are infrastructure:
//! GitLab through `failure_reason` (plus a script failure whose trace shows
//! the source fetch failed), GitHub Actions through the narrow explicit set in
//! [`github_infra`] (open question 3).

use super::settings::limits;
use regex::Regex;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::LazyLock,
};

/// A completed check's conclusion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Conclusion {
    Success,
    Neutral,
    Skipped,
    Failure,
    Cancelled,
    TimedOut,
    ActionRequired,
}

impl Conclusion {
    /// Parse a GitHub conclusion or a GitLab job status.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "success" => Self::Success,
            "neutral" => Self::Neutral,
            "skipped" => Self::Skipped,
            "failure" | "failed" | "error" => Self::Failure,
            "cancelled" | "canceled" | "stale" => Self::Cancelled,
            "timed_out" => Self::TimedOut,
            "action_required" => Self::ActionRequired,
            _ => return None,
        })
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Neutral => "neutral",
            Self::Skipped => "skipped",
            Self::Failure => "failure",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::ActionRequired => "action_required",
        }
    }

    #[must_use]
    pub const fn passed(self) -> bool {
        matches!(self, Self::Success | Self::Neutral | Self::Skipped)
    }
}

/// Where one check stands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckState {
    Pending,
    Running,
    /// A run waits on an environment approval (GitHub) or a manual job (GitLab).
    WaitingApproval,
    /// A result the base branch requires and nobody it takes one from has
    /// given ([`require`]).
    Missing,
    Done(Conclusion),
}

/// Who gave a check, as a required check may be bound to it (#9770).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Producer {
    /// The forge's app of this id.
    App(u64),
    #[default]
    Unknown,
    /// No one: the check stands for a run's own state, which no requirement
    /// names.
    Run,
}

/// Whether a check is shown not to be required (#9770).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Optional {
    /// Not shown: it is required, unknown, or CI of the forge's own.
    #[default]
    No,
    /// Shown by what an ordinary account can read: enough for an ordinary
    /// landing only.
    Ordinary,
    /// Shown by the whole protection of the base branch.
    Proven,
}

/// One check run or commit status on the commit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Check {
    /// The forge's id for the job, used to retry it.
    pub job: String,
    pub workflow: String,
    pub name: String,
    pub state: CheckState,
    /// A required check of the base branch.
    pub required: bool,
    pub started: Option<i64>,
    pub completed: Option<i64>,
    pub url: String,
    /// The infrastructure reason of a failure, when the forge shows one and
    /// the rule judging it lets the job be retried.
    pub infra: Option<String>,
    /// The forge's failure reason when `infra` is not set, shown in output
    /// lines; `None` when the forge gives none.
    pub cause: Option<String>,
    pub producer: Producer,
    pub optional: Optional,
}

impl Check {
    /// The job's name in output lines: `workflow/name`, no whitespace.
    #[must_use]
    pub fn label(&self) -> String {
        let label = if self.workflow.is_empty() {
            self.name.clone()
        } else {
            format!("{}/{}", self.workflow, self.name)
        };
        word(&label)
    }

    /// Whether the check ended without passing.
    #[must_use]
    pub const fn failed(&self) -> bool {
        matches!(self.state, CheckState::Done(conclusion) if !conclusion.passed())
    }

    /// Whether the check is still to end.
    #[must_use]
    pub const fn running(&self) -> bool {
        matches!(self.state, CheckState::Pending | CheckState::Running)
    }

    fn reason(&self) -> String {
        match (self.infra.as_ref().or(self.cause.as_ref()), self.state) {
            (Some(reason), _) => word(reason),
            (None, CheckState::Done(conclusion)) => conclusion.as_str().to_owned(),
            (None, _) => "-".to_owned(),
        }
    }

    fn duration(&self) -> Option<u64> {
        let (Some(started), Some(completed)) = (self.started, self.completed) else {
            return None;
        };
        u64::try_from(completed - started).ok()
    }
}

fn word(text: &str) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join("_");
    if joined.is_empty() {
        "-".to_owned()
    } else {
        joined
    }
}

/// A status check the base branch requires: its context, and the app it is
/// bound to, `None` where any producer's result will do.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RequiredCheck {
    pub context: String,
    pub app: Option<u64>,
}

impl RequiredCheck {
    /// Whether `check` has the required context, whoever gave it.
    #[must_use]
    pub fn names(&self, check: &Check) -> bool {
        check.producer != Producer::Run && check.name == self.context
    }

    /// Whether `check` is a result this requirement takes: its context, from
    /// the app it is bound to. An unknown producer is no bound app.
    #[must_use]
    pub fn takes(&self, check: &Check) -> bool {
        self.names(check)
            && self
                .app
                .is_none_or(|app| check.producer == Producer::App(app))
    }
}

impl fmt::Display for RequiredCheck {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)?;
        self.app
            .map_or(Ok(()), |app| write!(formatter, " (app {app})"))
    }
}

/// Mark the checks the base branch requires.
pub fn mark_required(checks: &mut [Check], required: &[RequiredCheck]) {
    for check in checks {
        check.required |= required.iter().any(|rule| rule.takes(check));
    }
}

/// [`mark_required`], and a [`CheckState::Missing`] check for each
/// requirement no result answers.
pub fn require(checks: &mut Vec<Check>, required: &[RequiredCheck]) {
    mark_required(checks, required);
    let missing = |rule: &&RequiredCheck| !checks.iter().any(|check| rule.takes(check));
    let missing: Vec<Check> = required
        .iter()
        .filter(missing)
        .map(|rule| missing_check(rule.to_string()))
        .collect();
    checks.extend(missing);
}

/// A required check named `name` that no result answers.
#[must_use]
pub fn missing_check(name: String) -> Check {
    Check {
        job: "-".to_owned(),
        workflow: "required".to_owned(),
        name,
        state: CheckState::Missing,
        required: true,
        started: None,
        completed: None,
        url: String::new(),
        infra: None,
        cause: None,
        producer: Producer::Unknown,
        optional: Optional::No,
    }
}

/// The `checks` something gave, so not the missing ones: each one's id, and
/// whether it still runs, since a status keeps its id when its result changes.
#[must_use]
pub fn given(checks: &[Check]) -> BTreeSet<(String, bool)> {
    let given = checks
        .iter()
        .filter(|check| check.state != CheckState::Missing);
    given
        .map(|check| (check.job.clone(), check.running()))
        .collect()
}

/// Whether nothing at all was observed: at most requirements no one answered.
#[must_use]
pub fn unobserved(checks: &[Check]) -> bool {
    checks
        .iter()
        .all(|check| check.state == CheckState::Missing)
}

/// Whether all that is still open is required results no one gave: at least
/// one, beside checks that all passed.
#[must_use]
pub fn only_missing(checks: &[Check]) -> bool {
    let missing = |check: &Check| check.state == CheckState::Missing;
    let passed = |check: &Check| matches!(check.state, CheckState::Done(end) if end.passed());
    checks.iter().any(missing) && checks.iter().all(|check| missing(check) || passed(check))
}

/// The checks to judge once a wait has `waived` some, by their ids.
///
/// Left out is one still running and shown to be optional, for a
/// `privileged` merge by the whole protection. One that failed since, or is
/// no longer shown optional, counts again.
#[must_use]
pub fn waive(checks: &[Check], waived: &BTreeSet<String>, privileged: bool) -> Vec<Check> {
    let left_out = |check: &Check| {
        let shown = match check.optional {
            Optional::No => false,
            Optional::Ordinary => !privileged,
            Optional::Proven => true,
        };
        shown && check.running() && waived.contains(&check.job)
    };
    checks
        .iter()
        .filter(|check| !left_out(check))
        .cloned()
        .collect()
}

/// The final verdict on one commit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CiVerdict {
    Green,
    Red,
    Manual,
    None,
    /// Protocol 2: the change conflicts with its target, so no CI comes.
    Conflict,
}

impl CiVerdict {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Green => "green",
            Self::Red => "red",
            Self::Manual => "manual",
            Self::None => "none",
            Self::Conflict => "conflict",
        }
    }
}

/// The line a protocol-2 wait ends with when the change at `url` conflicts
/// with its target.
#[must_use]
pub fn conflict_line(url: &str) -> String {
    format!("{} {url}", CiVerdict::Conflict.as_str())
}

/// What one look at the checks decided.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Decision {
    /// Poll again.
    Wait,
    /// Retry these infrastructure failures, then poll again.
    Retry(Vec<Check>),
    /// The commit's CI is settled.
    Final(CiVerdict),
}

/// Decide what to do with one snapshot of the commit's checks.
///
/// `retries` counts the retries each job (by label) has had, `elapsed` is the
/// wait so far in seconds, and `base_requires_checks` tells whether the base
/// branch requires any status check.
#[must_use]
pub fn decide(
    checks: &[Check],
    retries: &BTreeMap<String, u32>,
    elapsed: u64,
    base_requires_checks: bool,
) -> Decision {
    if checks.is_empty() {
        return if elapsed >= limits::CI_NONE_PROBE_SECONDS && !base_requires_checks {
            Decision::Final(CiVerdict::None)
        } else {
            Decision::Wait
        };
    }
    let failed: Vec<&Check> = checks.iter().filter(|check| check.failed()).collect();
    let open = |check: &&Check| !matches!(check.state, CheckState::Done(_));
    if failed.is_empty() {
        if checks.iter().all(|check| !open(&check)) {
            return Decision::Final(CiVerdict::Green);
        }
        let waiting = checks
            .iter()
            .any(|check| check.state == CheckState::WaitingApproval);
        // What a run held for an approval still owes is missing, not running.
        let others_done = !checks.iter().any(Check::running);
        return if waiting && others_done {
            Decision::Final(CiVerdict::Manual)
        } else {
            Decision::Wait
        };
    }
    // A missing result takes nothing from a failure that is here.
    let held = |check: &Check| check.required && check.state != CheckState::Missing;
    if checks.iter().filter(open).any(held) {
        return Decision::Wait;
    }
    if failed.iter().any(|check| check.infra.is_none()) {
        return Decision::Final(CiVerdict::Red);
    }
    let retry: Vec<Check> = failed
        .iter()
        .filter(|check| {
            // The forge reruns such a job together with the one it needs.
            check.infra.as_deref() != Some(NEEDS_FAILED)
                && retries.get(&check.label()).copied().unwrap_or(0) < limits::CI_INFRA_RETRIES
        })
        .map(|check| (*check).clone())
        .collect();
    if retry.is_empty() {
        Decision::Final(CiVerdict::Red)
    } else {
        Decision::Retry(retry)
    }
}

/// The wall time from the first check's start to the last one's end.
#[must_use]
pub fn wall_seconds(checks: &[Check]) -> u64 {
    let first = checks.iter().filter_map(|check| check.started).min();
    let last = checks.iter().filter_map(|check| check.completed).max();
    match (first, last) {
        (Some(first), Some(last)) => u64::try_from(last - first).unwrap_or(0),
        _ => 0,
    }
}

/// Render the final output: the verdict line, then `failed`, `retried`,
/// `slow`, and `infra` lines.
///
/// `base` maps a job label to its duration in the base branch's last
/// successful run. `fetch_changed` tells whether the PR changed submodules or
/// source-fetch hooks, which keeps an all-infrastructure red from escalating.
#[must_use]
pub fn render(
    verdict: CiVerdict,
    checks: &[Check],
    retried: &[Check],
    base: &BTreeMap<String, u64>,
    url: &str,
    fetch_changed: bool,
) -> Vec<String> {
    let seconds = Some(wall_seconds(checks));
    render_timed(verdict, checks, retried, base, url, fetch_changed, seconds)
}

/// [`render`] with the verdict line's seconds given: under protocol 2 a
/// GitLab pipeline's own duration, `-` when the forge gives none.
#[must_use]
pub fn render_timed(
    verdict: CiVerdict,
    checks: &[Check],
    retried: &[Check],
    base: &BTreeMap<String, u64>,
    url: &str,
    fetch_changed: bool,
    seconds: Option<u64>,
) -> Vec<String> {
    if verdict == CiVerdict::None {
        return vec!["none - - -".to_owned()];
    }
    let status = match verdict {
        CiVerdict::Green => "success",
        CiVerdict::Red => "failed",
        _ => "manual",
    };
    let seconds = seconds.map_or_else(|| "-".to_owned(), |seconds| seconds.to_string());
    let mut lines = vec![format!("{} {status} {url} {seconds}", verdict.as_str())];
    let failed: Vec<&Check> = checks.iter().filter(|check| check.failed()).collect();
    if verdict == CiVerdict::Red {
        lines.extend(failed.iter().map(|check| {
            format!(
                "failed {} {} {} {}",
                word(&check.job),
                check.label(),
                check.reason(),
                check.url
            )
        }));
    }
    lines.extend(retried.iter().map(|check| {
        format!(
            "retried {} {} {} {}",
            word(&check.job),
            check.label(),
            check.reason(),
            check.url
        )
    }));
    if verdict == CiVerdict::Green {
        lines.extend(slow_lines(checks, base));
    }
    if verdict == CiVerdict::Red
        && !fetch_changed
        && failed.iter().all(|check| check.infra.is_some())
    {
        lines.push(format!("infra {url}"));
    }
    lines
}

fn slow_lines(checks: &[Check], base: &BTreeMap<String, u64>) -> Vec<String> {
    checks
        .iter()
        .filter_map(|check| {
            let seconds = check.duration()?;
            let base_seconds = *base.get(&check.label())?;
            let slow = seconds > base_seconds.saturating_mul(limits::SLOW_FACTOR)
                && seconds.saturating_sub(base_seconds) > limits::SLOW_SECONDS;
            slow.then(|| {
                format!(
                    "slow {} {} {seconds} {base_seconds} {}",
                    word(&check.job),
                    check.label(),
                    check.url
                )
            })
        })
        .collect()
}

/// Runner messages GitHub Actions writes when the runner, not the code, failed.
const GITHUB_RUNNER_MESSAGES: [(&str, &str); 4] = [
    ("the runner has received a shutdown signal", "runner-lost"),
    ("lost communication with the server", "runner-lost"),
    ("the hosted runner encountered an error", "system-failure"),
    ("the job was not acquired by runner", "system-failure"),
];

/// Classify a failed GitHub Actions job (open question 3). A failure is
/// infrastructure only when:
///
/// * the job's messages carry one of the runner messages above;
/// * the job failed in `Set up job`, before any script ran;
/// * the job failed in a checkout step before any other step of its own ran;
///   or
/// * the job failed building a container action's image (a
///   `Build <owner>/<action>@<ref>` step, see [`github_action_build`]) before
///   any step of its own ran, as when Docker Hub refuses the image pull.
///
/// The caller names the step a job's own time limit cancelled as the failed
/// one only when it is a checkout step ([`github_time_limit`]). Everything
/// else, including a `timed_out` job (a hang can be the code's), is a real
/// failure.
#[must_use]
pub fn github_infra(
    failed_step: Option<&str>,
    ran_own_step_before: bool,
    messages: &[String],
) -> Option<&'static str> {
    for message in messages {
        let lower = message.to_ascii_lowercase();
        if let Some((_, reason)) = GITHUB_RUNNER_MESSAGES
            .iter()
            .find(|(needle, _)| lower.contains(needle))
        {
            return Some(reason);
        }
    }
    let step = failed_step?.trim().to_ascii_lowercase();
    if step == "set up job" {
        return Some("system-failure");
    }
    if ran_own_step_before {
        return None;
    }
    if github_action_build(&step) {
        return Some("action-image");
    }
    github_checkout_step(&step).then_some("source-fetch")
}

/// Whether a GitHub Actions step is a checkout, by its name.
#[must_use]
pub fn github_checkout_step(step: &str) -> bool {
    let step = step.trim().to_ascii_lowercase();
    step.contains("actions/checkout") || step.starts_with("checkout")
}

/// Whether a GitHub Actions job's messages say its own time limit stopped it.
#[must_use]
pub fn github_time_limit(messages: &[String]) -> bool {
    messages.iter().any(|message| {
        message
            .trim()
            .to_ascii_lowercase()
            .starts_with("the job has exceeded the maximum execution time")
    })
}

/// The infrastructure reason of a gate job that failed only because a job it
/// needs failed on infrastructure ([`inherit_infra`]).
pub const NEEDS_FAILED: &str = "needs-failed";

/// Whether a GitHub Actions step is a gate's check of the jobs it needs:
/// `Require <what> to pass`.
#[must_use]
pub fn github_gate_step(step: &str) -> bool {
    let step = step.trim();
    step.starts_with("Require ") && step.ends_with(" to pass")
}

/// The jobs a failed GitHub Actions job names, when it says only that jobs it
/// needs failed or were cancelled, as a job its time limit stopped is.
///
/// Its one failed step is a gate's ([`github_gate_step`]), and its
/// failure-level annotations are `<name> result=failure` or
/// `<name> result=cancelled`, at least one, and the exit code 1 GitHub adds.
/// A name may hold spaces.
#[must_use]
pub fn github_reported_needs(failed_steps: &[String], messages: &[String]) -> Option<Vec<String>> {
    needs_with(
        failed_steps,
        messages,
        &[" result=failure", " result=cancelled"],
    )
}

/// Whether a failed GitHub Actions job says only that jobs it needs were
/// cancelled: [`github_reported_needs`] with `<name> result=cancelled` alone.
#[must_use]
pub fn github_cancelled_needs(failed_steps: &[String], messages: &[String]) -> bool {
    needs_with(failed_steps, messages, &[" result=cancelled"]).is_some()
}

/// The jobs a gate's messages name, each with one of `results` behind it.
fn needs_with(
    failed_steps: &[String],
    messages: &[String],
    results: &[&str],
) -> Option<Vec<String>> {
    let [step] = failed_steps else {
        return None;
    };
    let (exits, needs): (Vec<&str>, Vec<&str>) = messages
        .iter()
        .map(|message| message.trim())
        .partition(|message| *message == "Process completed with exit code 1.");
    if !github_gate_step(step) || exits.is_empty() || needs.is_empty() {
        return None;
    }
    needs
        .into_iter()
        .map(|message| {
            let name = results
                .iter()
                .find_map(|result| message.strip_suffix(result))?
                .trim();
            (!name.is_empty()).then(|| name.to_owned())
        })
        .collect()
}

/// Give each gate of one workflow run the infrastructure cause of the job it
/// needs.
///
/// `gates` maps the job id of each failed job that says only that jobs it
/// needs failed to the names it gives them ([`github_reported_needs`]). A name
/// is a failed check's when the check's display name is that name, or that
/// name, a space and more, as a matrix job's is. Gates take [`NEEDS_FAILED`]
/// when each name of each gate is another failed check's, the run has a failed
/// job that is no gate, and every such job is infrastructure; else nothing
/// changes.
pub fn inherit_infra(checks: &mut [Check], gates: &BTreeMap<String, Vec<String>>) {
    let is_gate = |check: &Check| check.infra.is_none() && gates.contains_key(&check.job);
    let names_failed = |gate: &str, need: &str| {
        checks.iter().any(|check| {
            check.failed()
                && check.job != gate
                && check
                    .name
                    .strip_prefix(need)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
        })
    };
    if !gates
        .iter()
        .all(|(gate, needs)| needs.iter().all(|need| names_failed(gate, need)))
    {
        return;
    }
    let mut roots = checks
        .iter()
        .filter(|check| check.failed() && !is_gate(check))
        .peekable();
    if roots.peek().is_none() || !roots.all(|check| check.infra.is_some()) {
        return;
    }
    for check in checks.iter_mut().filter(|check| is_gate(check)) {
        check.infra = Some(NEEDS_FAILED.to_owned());
    }
}

/// Whether a GitHub Actions step is the one GitHub adds to build a container
/// action's image before the job's own steps: `Build <owner>/<action>@<ref>`,
/// the action reference one word holding `/` and `@`.
#[must_use]
pub fn github_action_build(step: &str) -> bool {
    step.trim()
        .to_ascii_lowercase()
        .strip_prefix("build ")
        .is_some_and(|action| {
            !action.contains(char::is_whitespace) && action.contains('/') && action.contains('@')
        })
}

/// Whether a GitLab `script_failure` trace shows the source fetch failed
/// before the job's script ran.
#[must_use]
pub fn gitlab_fetch_failed(trace: &str) -> bool {
    let Some(fetch) = trace.find("Getting source from Git repository") else {
        return false;
    };
    let after = &trace[fetch..];
    let script = after
        .find("Executing \"step_script\" stage")
        .unwrap_or(after.len());
    let fetch_part = &after[..script];
    script == after.len() && (fetch_part.contains("ERROR:") || fetch_part.contains("fatal:"))
}

/// Refuse a head that is not a full commit SHA, 40 hexadecimal digits in
/// either case (protocol 2). No forge answer proves a prefix unique.
///
/// # Errors
/// Names the value and what is wanted.
pub fn full_sha(text: &str) -> Result<(), String> {
    if text.len() == 40 && text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(format!(
            "`{text}` is no full SHA: give the 40 hexadecimal digits of the commit"
        ))
    }
}

/// Check a given head against `pr`'s head (protocol 2): equal ignoring case.
/// A shorter hexadecimal value that starts the head is named an abbreviated
/// SHA, never a moved head.
///
/// # Errors
/// Says why the given head is not the PR's head.
pub fn head_check(given: &str, pr: &str, head: &str) -> Result<(), String> {
    let lower = given.to_ascii_lowercase();
    let abbreviated = !given.is_empty()
        && given.len() < head.len()
        && given.bytes().all(|byte| byte.is_ascii_hexdigit())
        && head.to_ascii_lowercase().starts_with(&lower);
    if abbreviated {
        return Err(format!(
            "{given} is an abbreviated SHA, a prefix of {pr}'s head {head}: give the full SHA of the commit reviewed"
        ));
    }
    full_sha(given)?;
    if given.eq_ignore_ascii_case(head) {
        Ok(())
    } else {
        Err(format!("{pr}'s head is no longer {given}"))
    }
}

/// The ref GitLab runs a merge request's merged-results pipelines on.
#[must_use]
pub fn merged_results_ref(iid: &str) -> String {
    format!("refs/merge-requests/{iid}/merge")
}

/// Whose a merge request's head pipeline is, from its SHA and ref alone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HeadPipeline {
    /// It ran on the head.
    Head,
    /// A merged-results pipeline: its commit's parents tell.
    MergedResults,
    /// Another commit's.
    Other,
}

/// Classify a head pipeline of merge request `iid` whose head is `head`.
#[must_use]
pub fn head_pipeline(iid: &str, head: &str, sha: &str, git_ref: &str) -> HeadPipeline {
    if !sha.is_empty() && sha.eq_ignore_ascii_case(head) {
        HeadPipeline::Head
    } else if git_ref == merged_results_ref(iid) {
        HeadPipeline::MergedResults
    } else {
        HeadPipeline::Other
    }
}

/// A merged-results commit is the head's only when it has exactly two
/// parents and the second is the head. The first is the target's tip, which
/// a head reset onto the target would also match.
#[must_use]
pub fn merge_commit_of(parents: &[String], head: &str) -> bool {
    matches!(parents, [_, second] if second.eq_ignore_ascii_case(head))
}

/// Where a check of a GitLab gating pipeline stands: one allowed to fail
/// that waits for its button, or that was cancelled, holds nothing back, as
/// in GitLab's own pipeline status.
#[must_use]
pub const fn gating_state(state: CheckState, required: bool) -> CheckState {
    match state {
        CheckState::WaitingApproval if !required => CheckState::Done(Conclusion::Skipped),
        CheckState::Done(Conclusion::Cancelled) if !required => {
            CheckState::Done(Conclusion::Neutral)
        }
        state => state,
    }
}

/// Whether `created` GitLab jobs, given by id, are there and nothing else can
/// move. Each waits for an earlier stage, so it moves only after the rest.
#[must_use]
pub fn only_created_move(checks: &[Check], created: &BTreeSet<String>) -> bool {
    !created.is_empty()
        && checks.iter().all(|check| {
            created.contains(&check.job)
                || matches!(
                    check.state,
                    CheckState::Done(_) | CheckState::WaitingApproval
                )
        })
}

/// Take each `created` job for one that waits on what holds the pipeline: a
/// person's button, or a failure its bridge has yet to take.
pub fn hold_created(checks: &mut [Check], created: &BTreeSet<String>) {
    for check in checks {
        if created.contains(&check.job) {
            check.state = CheckState::WaitingApproval;
        }
    }
}

/// Whether a pipeline's `own` state says something its visible checks don't:
/// a failure none of them shows, or work left when every one of them is done.
#[must_use]
pub fn unexplained(checks: &[Check], own: CheckState) -> bool {
    if checks.iter().any(Check::failed) {
        return false;
    }
    match own {
        CheckState::Done(conclusion) => !conclusion.passed(),
        _ => checks
            .iter()
            .all(|check| matches!(check.state, CheckState::Done(_))),
    }
}

/// Reconcile a gating pipeline's checks with the pipeline's `own` check: its
/// state joins them where it is [`unexplained`], and a failure among them is
/// definite whatever still waits only for a person.
pub fn reconcile(checks: &mut Vec<Check>, own: Check) {
    if unexplained(checks, own.state) {
        checks.push(own);
    }
    if checks.iter().any(Check::failed) {
        for check in checks {
            if check.state == CheckState::WaitingApproval {
                check.required = false;
            }
        }
    }
}

/// The pipeline a start whose answer was lost made: one at `head` or on the
/// merged-results ref, created no earlier than the adoption window before
/// the first try.
#[must_use]
pub fn adopted<'a>(
    pipelines: &'a [super::forge::Pipeline],
    iid: &str,
    head: &str,
    first_try: i64,
) -> Option<&'a super::forge::Pipeline> {
    let since = first_try - limits::CI_START_ADOPT_SECONDS;
    pipelines
        .iter()
        .filter(|pipeline| {
            pipeline.sha.eq_ignore_ascii_case(head) || pipeline.git_ref == merged_results_ref(iid)
        })
        .filter(|pipeline| pipeline.created.is_some_and(|created| created >= since))
        .max_by_key(|pipeline| pipeline.created)
}

// The default branch after a merge (protocol 2's `post-merge`): which failed
// jobs may be retried, read from what the forge and the job's trace show, and
// what a repository fetch that stayed red most likely failed on.

/// GitLab failure reasons of a job that stopped before its script ran. A
/// `stuck_or_timeout_failure` is never one: a job that ran out of time had
/// begun its script.
pub const GITLAB_DEFAULT_REASONS: [&str; 6] = [
    "api_failure",
    "get_sources_failure",
    "runner_external_dependency_failure",
    "runner_system_failure",
    "scheduler_failure",
    "unmet_prerequisites",
];

/// Trace sections a runner runs before the job's script.
const PRE_SCRIPT_SECTIONS: [&str; 7] = [
    "prepare_executor",
    "prepare_script",
    "resolve_secrets",
    "get_sources",
    "clear_worktree",
    "restore_cache",
    "download_artifacts",
];

static COLOURS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*[A-Za-z]").expect("valid colour regex"));
static MARKERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"section_(start|end):[0-9]+:([A-Za-z0-9_.\-]+)(\[[^\]]*\])?")
        .expect("valid section regex")
});
static STAMP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\d{4}-\d{2}-\d{2}T[0-9:.]+Z \S+ ?").expect("valid timestamp regex")
});
static QUOTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"'[^']*'|"[^"]*"|`[^`]*`"#).expect("valid quote regex"));
static URLS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z][A-Za-z0-9+.\-]*://\S*").expect("valid url regex"));
static PATHS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\S*/\S*").expect("valid path regex"));
static GITHUB_STAMP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\x{feff}?\d{4}-\d{2}-\d{2}T[0-9:.]+Z ?").expect("valid timestamp regex")
});
static SERVER_ERROR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"returned error: 5[0-9][0-9]").expect("valid status regex"));

/// One line of a GitLab trace with its colours, carriage returns, section
/// markers and leading runner timestamp taken off, and the sections the line
/// started.
fn trace_line(raw: &str) -> (String, Vec<String>) {
    // A marker's name ends at its carriage return, so markers go first.
    let started = MARKERS
        .captures_iter(raw)
        .filter(|capture| &capture[1] == "start")
        .map(|capture| capture[2].to_owned())
        .collect();
    let text = MARKERS.replace_all(raw, "");
    let text = COLOURS.replace_all(&text, "").replace('\r', "");
    let text = STAMP.replace(&text, "").trim().to_owned();
    (text, started)
}

/// Whether a GitLab job's trace shows it stopped before its script (rule 3).
///
/// It starts at least one section, every section it starts is one a
/// runner runs before the script or on a failure, and its last line with
/// text starts with `ERROR: Job failed`. An empty trace, one cut short, or
/// one with any other section counts as a script that began.
#[must_use]
pub fn gitlab_stopped_before_script(trace: &str) -> bool {
    let mut sections = 0;
    let mut last = String::new();
    for raw in trace.lines() {
        let (text, started) = trace_line(raw);
        for name in started {
            let known = PRE_SCRIPT_SECTIONS.contains(&name.as_str())
                || name.starts_with("cleanup_")
                || name.ends_with("_on_failure");
            if !known {
                return false;
            }
            sections += 1;
        }
        // A runner timestamp line with nothing after it carries no text.
        if !text.is_empty() {
            last = text;
        }
    }
    sections > 0 && last.starts_with("ERROR: Job failed")
}

/// The failure reason a failed GitLab job is judged by: a `script_failure`
/// whose trace shows the repository fetch failed counts as
/// `get_sources_failure`.
#[must_use]
pub fn gitlab_default_reason<'a>(reason: &'a str, trace: Option<&str>) -> &'a str {
    if reason == "script_failure" && trace.is_some_and(gitlab_fetch_failed) {
        "get_sources_failure"
    } else {
        reason
    }
}

/// Whether a failed GitLab job on the default branch may be retried (rule 3).
///
/// Its reason, as [`gitlab_default_reason`] reads it, is one of
/// [`GITLAB_DEFAULT_REASONS`], and its trace, which GitLab must give, shows
/// it stopped before its script.
#[must_use]
pub fn gitlab_default_retryable(reason: &str, trace: Option<&str>) -> bool {
    let reason = gitlab_default_reason(reason, trace);
    GITLAB_DEFAULT_REASONS.contains(&reason) && trace.is_some_and(gitlab_stopped_before_script)
}

/// Classify a failed GitHub Actions job on the default branch (rule 3).
///
/// Stricter than [`github_infra`], since a runner lost mid-job may have run a
/// publishing step. Only a job not acquired by a runner, one failed in
/// `Set up job`, or one failed in a checkout step (its time limit's
/// cancellation of one included) or a container action's image build before
/// any step of its own qualifies; a `timed_out` job never does.
#[must_use]
pub fn github_default_infra(
    failed_step: Option<&str>,
    ran_own_step_before: bool,
    messages: &[String],
    timed_out: bool,
) -> Option<&'static str> {
    if timed_out {
        return None;
    }
    let acquired = messages.iter().any(|message| {
        message
            .to_ascii_lowercase()
            .contains("the job was not acquired by runner")
    });
    if acquired {
        return Some("system-failure");
    }
    github_infra(failed_step, ran_own_step_before, &[])
}

/// The retries of one job name the forge already lists (rule 3), counted
/// before any job is judged: the times the name is listed, less one.
#[must_use]
pub fn listed_retries<'a>(names: impl IntoIterator<Item = &'a str>) -> BTreeMap<String, u32> {
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for name in names {
        *counts.entry(name.to_owned()).or_default() += 1;
    }
    counts
        .into_iter()
        .map(|(name, count)| (name, count.saturating_sub(1)))
        .collect()
}

/// One file a merge changed, as the forge's diff gives it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ChangedFile {
    pub path: String,
    pub old_mode: Option<String>,
    pub new_mode: Option<String>,
    /// The unified diff's hunks; `None` when the forge lists no patch.
    pub patch: Option<String>,
    pub renamed: bool,
}

const SUBMODULE_MODE: &str = "160000";

fn is_yaml(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml"))
}

/// The changed lines of a patch, each with the lines its hunk shows above it.
fn hunks(patch: &str) -> Vec<Vec<&str>> {
    let mut all: Vec<Vec<&str>> = Vec::new();
    for line in patch.lines() {
        if line.starts_with("@@") {
            all.push(Vec::new());
        } else if let Some(hunk) = all.last_mut().filter(|_| !line.starts_with('\\')) {
            hunk.push(line);
        }
    }
    all
}

fn changed(line: &str) -> bool {
    line.starts_with('+') || line.starts_with('-')
}

fn body(line: &str) -> &str {
    line.get(1..).unwrap_or("")
}

fn indent(text: &str) -> usize {
    text.len() - text.trim_start().len()
}

/// Whether a YAML patch changes a get-sources hook: a changed line naming
/// `pre_get_sources_script` or a `GIT_SUBMODULE_` variable, or a changed line
/// beneath a `pre_get_sources_script:` key its hunk shows, a sequence item at
/// the key's own indent included.
fn changes_hook(patch: &str) -> bool {
    hunks(patch).iter().any(|hunk| {
        let mut key: Option<usize> = None;
        hunk.iter().any(|line| {
            let text = body(line);
            if changed(line)
                && (text.contains("pre_get_sources_script") || text.contains("GIT_SUBMODULE_"))
            {
                return true;
            }
            if text.trim().is_empty() {
                return false;
            }
            let depth = indent(text);
            let item = matches!(text.trim(), "-") || text.trim_start().starts_with("- ");
            if key.is_some_and(|at| depth < at || (depth == at && !item)) {
                key = None;
            }
            if changed(line) && key.is_some() {
                return true;
            }
            if text.trim_start().starts_with("pre_get_sources_script:") {
                key = Some(depth);
            }
            false
        })
    })
}

/// Whether a YAML patch has a changed line with no top-level line at or
/// above it in its hunk.
fn hides_context(patch: &str) -> bool {
    hunks(patch).iter().any(|hunk| {
        let mut top = false;
        hunk.iter().any(|line| {
            let text = body(line);
            if !text.trim().is_empty() && indent(text) == 0 {
                top = true;
            }
            changed(line) && !text.trim().is_empty() && !top
        })
    })
}

/// The first repository-fetch error of a trace (rule 6).
///
/// The first `fatal:`,
/// `error:` or `ERROR:` line of the fetch section, else any `fatal:` line,
/// any secret in it redacted, at most 200 characters. `section` is the fetch
/// section's text when the caller found one (GitLab `get_sources`, GitHub the
/// checkout step).
#[must_use]
pub fn checkout_error(section: Option<&str>, whole: &str) -> Option<String> {
    let first = |text: &str, starts: &[&str]| {
        text.lines()
            .map(|raw| trace_line(raw).0)
            .find(|line| starts.iter().any(|start| line.starts_with(start)))
    };
    section
        .and_then(|text| first(text, &["fatal:", "error:", "ERROR:"]))
        .or_else(|| first(whole, &["fatal:"]))
        .map(|line| {
            crate::redact_secrets_only(&line)
                .trim_end()
                .chars()
                .take(200)
                .collect()
        })
}

/// The text of the `name` section of a GitLab trace, between its start and
/// end markers (or the trace's end).
#[must_use]
pub fn gitlab_section<'a>(trace: &'a str, name: &str) -> Option<&'a str> {
    let start = Regex::new(&format!(
        r"section_start:[0-9]+:{}(\[[^\]]*\])?",
        regex::escape(name)
    ))
    .ok()?;
    let found = start.find(trace)?;
    let rest = &trace[found.end()..];
    let end = rest
        .find(&format!(":{name}\r"))
        .and_then(|at| rest[..at].rfind("section_end:"))
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

/// The repository-fetch error of a GitLab job's trace (rule 6): the first
/// error line of its `get_sources` section, else any `fatal:` line.
#[must_use]
pub fn gitlab_checkout_error(trace: &str) -> Option<String> {
    checkout_error(gitlab_section(trace, "get_sources"), trace)
}

/// The repository-fetch error of a GitHub Actions job's log (rule 6).
///
/// The first error line of its checkout step, from its `Run actions/checkout`
/// group to the next step's or the job's cleanup, else any `fatal:` line.
/// Each line is read with its timestamp and `##[error]` mark taken off.
#[must_use]
pub fn github_checkout_error(log: &str) -> Option<String> {
    let lines: Vec<String> = log
        .lines()
        .map(|line| {
            let line = GITHUB_STAMP.replace(line, "");
            line.strip_prefix("##[error]").unwrap_or(&line).to_owned()
        })
        .collect();
    let section = lines
        .iter()
        .position(|line| line.starts_with("##[group]Run actions/checkout"))
        .map(|at| {
            let rest = &lines[at + 1..];
            let end = rest
                .iter()
                .position(|line| {
                    line.starts_with("##[group]Run ") || line.starts_with("Post job cleanup.")
                })
                .unwrap_or(rest.len());
            rest[..end].join("\n")
        });
    checkout_error(section.as_deref(), &lines.join("\n"))
}

/// The change that landed `commit` on the default branch (rule 6).
///
/// Of the merged changes into the branch that hold it, each given with its
/// merge, squash and head commits: the first whose commits name `commit`,
/// else the first.
#[must_use]
pub fn landed_change<T: Copy>(merged: &[(T, Vec<String>)], commit: &str) -> Option<T> {
    merged
        .iter()
        .find(|(_, commits)| commits.iter().any(|sha| sha.eq_ignore_ascii_case(commit)))
        .or_else(|| merged.first())
        .map(|(id, _)| *id)
}

/// Checkout errors of a runner that could not reach the remote; a
/// `returned error: 5xx` is matched by [`SERVER_ERROR`].
const RUNNER_ERRORS: [&str; 16] = [
    "could not resolve host",
    "could not resolve proxy",
    "resolving timed out",
    "connection timed out",
    "operation timed out",
    "failed to connect to",
    "connection refused",
    "connection reset",
    "early eof",
    "rpc failed",
    "temporary failure in name resolution",
    "no route to host",
    "gnutls_handshake() failed",
    "ssl_error_syscall",
    "ssl_connect",
    "tls handshake timeout",
];

const CODE_ERRORS: [&str; 6] = [
    "not our ref",
    "reference is not a tree",
    "did not contain",
    "unable to checkout",
    "no url found for submodule",
    "did not match any",
];

/// An error line with quoted parts, URLs and paths taken off, lower-cased,
/// so a repository's name cannot decide the cause.
fn error_words(line: &str) -> String {
    let text = QUOTED.replace_all(line, " ");
    let text = URLS.replace_all(&text, " ");
    PATHS.replace_all(&text, " ").to_ascii_lowercase()
}

/// The cause a checkout error names (rule 6).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckoutCause {
    Runner,
    Code,
    Undetermined,
}

/// Classify a checkout error line by [`RUNNER_ERRORS`] and [`CODE_ERRORS`].
#[must_use]
pub fn checkout_cause(line: Option<&str>) -> CheckoutCause {
    let Some(line) = line else {
        return CheckoutCause::Undetermined;
    };
    let words = error_words(line);
    if RUNNER_ERRORS.iter().any(|needle| words.contains(needle)) || SERVER_ERROR.is_match(&words) {
        CheckoutCause::Runner
    } else if CODE_ERRORS.iter().any(|needle| words.contains(needle)) {
        CheckoutCause::Code
    } else {
        CheckoutCause::Undetermined
    }
}

/// Whether a file's modes say it changed mode: both given, neither `0` (a
/// file GitLab lists as added or deleted), and different.
fn mode_change(file: &ChangedFile) -> bool {
    match (file.old_mode.as_deref(), file.new_mode.as_deref()) {
        (Some(old), Some(new)) => old != new && old != "0" && new != "0",
        _ => false,
    }
}

/// What a repository fetch that stayed red most likely failed on (rule 6),
/// from the files the merge changed and the checkout error line.
#[must_use]
pub fn diagnose(files: &[ChangedFile], error: Option<&str>, gitlab: bool) -> String {
    let mut code = Vec::new();
    if files.iter().any(|file| file.path == ".gitmodules") {
        code.push("the merge changes .gitmodules".to_owned());
    }
    let submodules: Vec<&str> = files
        .iter()
        .filter(|file| {
            file.old_mode.as_deref() == Some(SUBMODULE_MODE)
                || file.new_mode.as_deref() == Some(SUBMODULE_MODE)
                || file.patch.as_deref().is_some_and(|patch| {
                    patch
                        .lines()
                        .any(|line| changed(line) && body(line).starts_with("Subproject commit"))
                })
        })
        .map(|file| file.path.as_str())
        .collect();
    if !submodules.is_empty() {
        code.push(format!(
            "the merge changes the submodule commits of {}",
            submodules.join(", ")
        ));
    }
    let yaml: Vec<&ChangedFile> = files.iter().filter(|file| is_yaml(&file.path)).collect();
    if gitlab {
        let hooks: Vec<&str> = yaml
            .iter()
            .filter(|file| file.patch.as_deref().is_some_and(changes_hook))
            .map(|file| file.path.as_str())
            .collect();
        if !hooks.is_empty() {
            code.push(format!(
                "the merge changes the get-sources hooks in {}",
                hooks.join(", ")
            ));
        }
    }
    if !code.is_empty() {
        return format!("{}: the code's, likely", code.join("; "));
    }
    if gitlab {
        let hidden: Vec<&str> = yaml
            .iter()
            .filter(|file| {
                file.patch
                    .as_deref()
                    .map_or_else(|| !file.renamed && !mode_change(file), hides_context)
            })
            .map(|file| file.path.as_str())
            .collect();
        if !hidden.is_empty() {
            return format!(
                "the merge changes neither .gitmodules nor a submodule commit, and changes {} \
                 beneath what its diff doesn't show, a get-sources hook or not: undetermined",
                hidden.join(", ")
            );
        }
    }
    let neither = if gitlab {
        "the merge changes neither .gitmodules, a submodule commit nor the get-sources hooks"
    } else {
        "the merge changes neither .gitmodules, a submodule commit"
    };
    match (checkout_cause(error), error) {
        (CheckoutCause::Runner, Some(line)) => {
            format!("{neither}, and the checkout failed reaching the remote ({line}): the runner's")
        }
        (CheckoutCause::Code, Some(line)) => format!(
            "{neither}, and the checkout failed on what the repository holds ({line}): the code's, likely"
        ),
        (_, line) => format!(
            "{neither}, and the checkout error ({}) tells neither the runner's nor the code's: undetermined",
            line.unwrap_or("none in its trace")
        ),
    }
}

/// Whether a failed job of a red pipeline gets a `diagnosed` line (rule 6):
/// its failure is a repository fetch (GitLab `get_sources_failure`, GitHub's
/// checkout failure `source-fetch`) and its retries ran out.
#[must_use]
pub fn diagnosable(check: &Check, retries: &BTreeMap<String, u32>) -> bool {
    check.failed()
        && matches!(
            check.infra.as_deref(),
            Some("get_sources_failure" | "source-fetch")
        )
        && retries.get(&check.label()).copied().unwrap_or(0) >= limits::CI_INFRA_RETRIES
}

/// Why a protocol-2 `post-merge` wait is not yet settled (rule 7): what its
/// stderr says when the limit passes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unsettled {
    /// The pipeline is still running.
    Running,
    /// A job this wait retried has not yet finished.
    RetriedOpen,
    /// The pipeline still reads failed with no failed job after a retry.
    FailedEmpty,
}

impl Unsettled {
    /// The stderr line of a wait that exits 3 at its limit.
    #[must_use]
    pub fn message(self, commit: &str) -> String {
        let why = match self {
            Self::Running => "the pipeline is still running",
            Self::RetriedOpen => "a retried job has not yet finished",
            Self::FailedEmpty => "the pipeline still reads failed with no failed job after a retry",
        };
        format!("post-merge on {commit}: {why} at the limit: ask again")
    }
}

/// What one look at the default branch's pipeline decided (rules 3 and 4).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Look {
    /// Poll again, for this reason.
    Wait(Unsettled),
    /// Retry these failed jobs, then poll again.
    Retry(Vec<Check>),
    /// The pipeline is settled.
    Final(CiVerdict),
    /// All that is left unsettled is what a newer push cancelled.
    Superseded,
}

impl Look {
    /// This look at the `checks` that count, when a newer push cancelled
    /// others of the commit's: they are the result only where nothing else is.
    #[must_use]
    pub fn beside_superseded(self, checks: &[Check]) -> Self {
        match self {
            Self::Final(CiVerdict::Green | CiVerdict::None) => Self::Superseded,
            Self::Wait(Unsettled::Running) if checks.is_empty() => Self::Superseded,
            look => look,
        }
    }

    /// This look at `checks` when the jobs `no_rerun`, those of superseded
    /// runs, must not be retried: a retry of one is a wait while a job still
    /// runs, else a red. A red of the infrastructure alone, its retries spent,
    /// is a wait while one of them still runs, since its run may yet list a
    /// failure of the code's.
    #[must_use]
    pub fn sparing(self, checks: &[Check], no_rerun: &BTreeSet<String>) -> Self {
        let runs = |check: &Check| matches!(check.state, CheckState::Pending | CheckState::Running);
        match self {
            Self::Retry(jobs) if jobs.iter().any(|check| no_rerun.contains(&check.job)) => {
                if checks.iter().any(runs) {
                    Self::Wait(Unsettled::Running)
                } else {
                    Self::Final(CiVerdict::Red)
                }
            }
            Self::Final(CiVerdict::Red)
                if checks
                    .iter()
                    .all(|check| !check.failed() || check.infra.is_some())
                    && checks
                        .iter()
                        .any(|check| runs(check) && no_rerun.contains(&check.job)) =>
            {
                Self::Wait(Unsettled::Running)
            }
            look => look,
        }
    }
}

/// The `pipeline` line of a commit whose CI a newer push cancelled: `url` is
/// the cancelled run's page.
#[must_use]
pub fn superseded_line(url: &str) -> String {
    format!("pipeline superseded cancelled {}", word(url))
}

/// Decide one look at the default branch's pipeline under protocol 2.
///
/// `checks` are the pipeline's latest jobs, each failed one's `infra` set
/// only when the default-branch rule lets it be retried (its `cause` shows
/// any other reason), and every bridge mapped as a job: one failed and not
/// allowed to fail has no `infra` and is never retried. `retries` counts
/// each label's retries, the forge's listed ones ([`listed_retries`])
/// included. `new_jobs` holds the new job id of each job's latest retry in
/// this call; `pipeline_failed` is the pipeline's own status, and
/// `after_retry` says a retry ran, in this call or one the forge lists.
#[must_use]
pub fn post_merge_look(
    checks: &[Check],
    retries: &BTreeMap<String, u32>,
    new_jobs: &[String],
    pipeline_failed: bool,
    after_retry: bool,
    elapsed: u64,
    base_requires_checks: bool,
) -> Look {
    let open = checks
        .iter()
        .any(|check| new_jobs.contains(&check.job) && !matches!(check.state, CheckState::Done(_)));
    if open
        || new_jobs
            .iter()
            .any(|job| checks.iter().all(|check| &check.job != job))
    {
        return Look::Wait(Unsettled::RetriedOpen);
    }
    match decide(checks, retries, elapsed, base_requires_checks) {
        Decision::Wait => Look::Wait(Unsettled::Running),
        Decision::Retry(jobs) => Look::Retry(jobs),
        Decision::Final(CiVerdict::Green) if pipeline_failed && after_retry => {
            Look::Wait(Unsettled::FailedEmpty)
        }
        Decision::Final(verdict) => Look::Final(verdict),
    }
}

/// The line printed at once for one retry: `retried <job id> <name>
/// <failure reason> <new job id>`.
#[must_use]
pub fn retried_line(check: &Check, new_job: &str) -> String {
    format!(
        "retried {} {} {} {}",
        word(&check.job),
        check.label(),
        check.reason(),
        word(new_job)
    )
}

/// The line said for a retry the forge holds back while the job's run is
/// still going ([`super::forge::FailureKind::StillRunning`]): the wait asks
/// again at its next poll and spends no retry.
#[must_use]
pub fn rerun_held_line(check: &Check, refusal: &super::forge::Failure) -> String {
    format!(
        "retry of {} {} held until its run finishes, asked again at the next poll: {refusal}",
        word(&check.job),
        check.label()
    )
}

/// The lines of a settled pipeline before its `tag` lines (rule 5): the
/// `pipeline` line, then for a red each failed job's `failed` line and each
/// `diagnosed` line, given as `(job id, what)`.
#[must_use]
pub fn post_merge_lines(
    verdict: CiVerdict,
    status: &str,
    url: &str,
    checks: &[Check],
    diagnosed: &[(String, String)],
) -> Vec<String> {
    let mut lines = vec![format!(
        "pipeline {} {} {}",
        verdict.as_str(),
        word(status),
        word(url)
    )];
    if verdict != CiVerdict::Red {
        return lines;
    }
    for check in checks.iter().filter(|check| check.failed()) {
        lines.push(format!(
            "failed {} {} {} {}",
            word(&check.job),
            check.label(),
            check.reason(),
            word(&check.url)
        ));
    }
    for (job, what) in diagnosed {
        if let Some(check) = checks.iter().find(|check| &check.job == job) {
            lines.push(format!("diagnosed {} {} {what}", word(job), check.label()));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(name: &str, state: CheckState) -> Check {
        Check {
            job: format!("{name}-id"),
            workflow: "ci".to_owned(),
            name: name.to_owned(),
            state,
            required: true,
            started: Some(100),
            completed: Some(200),
            url: format!("u/{name}"),
            infra: None,
            cause: None,
            producer: Producer::Unknown,
            optional: Optional::No,
        }
    }

    fn done(name: &str, conclusion: Conclusion) -> Check {
        check(name, CheckState::Done(conclusion))
    }

    #[test]
    fn green_red_manual_and_none() {
        let none = BTreeMap::new();
        assert_eq!(decide(&[], &none, 10, false), Decision::Wait);
        assert_eq!(decide(&[], &none, 60, true), Decision::Wait);
        assert_eq!(
            decide(&[], &none, 60, false),
            Decision::Final(CiVerdict::None)
        );
        let green = [
            done("a", Conclusion::Success),
            done("b", Conclusion::Skipped),
        ];
        assert_eq!(
            decide(&green, &none, 0, true),
            Decision::Final(CiVerdict::Green)
        );
        let running = [
            done("a", Conclusion::Success),
            check("b", CheckState::Running),
        ];
        assert_eq!(decide(&running, &none, 0, true), Decision::Wait);
        let manual = [
            done("a", Conclusion::Success),
            check("d", CheckState::WaitingApproval),
        ];
        assert_eq!(
            decide(&manual, &none, 0, true),
            Decision::Final(CiVerdict::Manual)
        );
        let manual_running = [
            check("b", CheckState::Running),
            check("d", CheckState::WaitingApproval),
        ];
        assert_eq!(decide(&manual_running, &none, 0, true), Decision::Wait);
        let red = [
            done("a", Conclusion::Failure),
            check("b", CheckState::Running),
        ];
        assert_eq!(
            decide(&red, &none, 0, true),
            Decision::Wait,
            "a required check still runs"
        );
        let mut optional = check("b", CheckState::Running);
        optional.required = false;
        let red = [done("a", Conclusion::TimedOut), optional];
        assert_eq!(
            decide(&red, &none, 0, true),
            Decision::Final(CiVerdict::Red)
        );
    }

    #[test]
    fn a_missing_required_result_waits_and_hides_no_failure() {
        let none = BTreeMap::new();
        let rule = RequiredCheck {
            context: "lint".to_owned(),
            app: None,
        };
        let mut checks = vec![done("a", Conclusion::Success)];
        require(&mut checks, std::slice::from_ref(&rule));
        assert_eq!(checks[1].state, CheckState::Missing);
        assert_eq!(decide(&checks, &none, 7_000, false), Decision::Wait);
        assert!(!unobserved(&checks) && unobserved(&checks[1..]));
        assert!(only_missing(&checks) && !only_missing(&checks[..1]));
        for state in [
            CheckState::Running,
            CheckState::WaitingApproval,
            CheckState::Done(Conclusion::Failure),
        ] {
            let beside = [checks[1].clone(), check("b", state)];
            assert!(!only_missing(&beside), "{state:?}");
        }
        checks[0] = done("a", Conclusion::Failure);
        assert_eq!(
            decide(&checks, &none, 0, true),
            Decision::Final(CiVerdict::Red)
        );
        let mut answered = vec![done("lint", Conclusion::Success)];
        require(&mut answered, &[rule]);
        assert_eq!(answered.len(), 1);
    }

    #[test]
    fn only_a_running_check_shown_optional_is_waived() {
        let waived = BTreeSet::from(["scan-id".to_owned()]);
        let left = |state: CheckState, optional: Optional, privileged: bool| {
            let mut scan = check("scan", state);
            scan.optional = optional;
            waive(&[scan], &waived, privileged).len()
        };
        let running = CheckState::Running;
        assert_eq!(left(running, Optional::Ordinary, false), 0);
        assert_eq!(left(running, Optional::Ordinary, true), 1, "not enough");
        assert_eq!(left(running, Optional::Proven, true), 0);
        assert_eq!(left(running, Optional::No, false), 1);
        let failed = CheckState::Done(Conclusion::Failure);
        assert_eq!(left(failed, Optional::Proven, false), 1, "never a failure");
    }

    #[test]
    fn only_all_infrastructure_failures_are_retried_twice() {
        let mut infra = done("a", Conclusion::Failure);
        infra.infra = Some("runner lost".to_owned());
        let code = done("b", Conclusion::Failure);
        let mut retries = BTreeMap::new();
        assert_eq!(
            decide(&[infra.clone(), code], &retries, 0, true),
            Decision::Final(CiVerdict::Red),
            "one code failure makes the run red as it is"
        );
        assert_eq!(
            decide(&[infra.clone()], &retries, 0, true),
            Decision::Retry(vec![infra.clone()])
        );
        retries.insert("ci/a".to_owned(), 2);
        assert_eq!(
            decide(&[infra.clone()], &retries, 0, true),
            Decision::Final(CiVerdict::Red)
        );
        let lines = render(
            CiVerdict::Red,
            &[infra.clone()],
            &[infra.clone()],
            &BTreeMap::new(),
            "U",
            false,
        );
        assert_eq!(
            lines,
            [
                "red failed U 100",
                "failed a-id ci/a runner_lost u/a",
                "retried a-id ci/a runner_lost u/a",
                "infra U",
            ]
        );
        let lines = render(CiVerdict::Red, &[infra], &[], &BTreeMap::new(), "U", true);
        assert_eq!(
            lines.len(),
            2,
            "a PR that changed source fetching does not escalate"
        );
    }

    #[test]
    fn a_gate_takes_the_infrastructure_cause_of_the_job_it_needs() {
        let mut root = done("deny", Conclusion::Failure);
        root.infra = Some("action-image".to_owned());
        let gate = done("gate", Conclusion::Failure);
        let naming = |needs: &[&str]| {
            let needs = needs.iter().map(|need| (*need).to_owned()).collect();
            BTreeMap::from([(gate.job.clone(), needs)])
        };
        let gates = naming(&["deny"]);
        let mut retries = BTreeMap::new();

        let mut checks = [root.clone(), gate.clone()];
        inherit_infra(&mut checks, &gates);
        assert_eq!(checks[1].infra.as_deref(), Some(NEEDS_FAILED));
        assert_eq!(
            decide(&checks, &retries, 0, true),
            Decision::Retry(vec![root.clone()]),
            "the forge reruns the gate with the job it needs"
        );
        retries.insert(root.label(), limits::CI_INFRA_RETRIES);
        assert_eq!(
            decide(&checks, &retries, 0, true),
            Decision::Final(CiVerdict::Red)
        );
        let lines = render(CiVerdict::Red, &checks, &[], &BTreeMap::new(), "U", false);
        assert_eq!(lines.last().map(String::as_str), Some("infra U"));

        let code = done("test", Conclusion::Failure);
        for (mut checks, gates, why) in [
            (
                vec![root.clone(), gate.clone(), code],
                gates.clone(),
                "code",
            ),
            (
                vec![root.clone(), gate.clone()],
                BTreeMap::new(),
                "a reason of its own",
            ),
            (vec![gate.clone()], gates, "no other failed job"),
            (
                vec![root.clone(), gate.clone()],
                naming(&["tests"]),
                "an unrelated infrastructure failure",
            ),
            (
                vec![root.clone(), gate.clone()],
                naming(&["deny", "tests"]),
                "one name of two unmatched",
            ),
            (
                vec![root.clone(), gate.clone()],
                naming(&["den"]),
                "a part of a word",
            ),
            (
                vec![root.clone(), gate.clone()],
                naming(&["gate"]),
                "its own name",
            ),
            (
                vec![root, done("tests", Conclusion::Success), gate.clone()],
                naming(&["tests"]),
                "a job that passed",
            ),
        ] {
            inherit_infra(&mut checks, &gates);
            assert!(
                checks
                    .iter()
                    .all(|check| check.name != "gate" || check.infra.is_none()),
                "{why}"
            );
            assert_eq!(
                decide(&checks, &BTreeMap::new(), 0, true),
                Decision::Final(CiVerdict::Red),
                "{why}"
            );
        }
    }

    #[test]
    fn a_gate_names_a_matrix_job_and_a_name_with_spaces() {
        for (name, need) in [
            ("test-harnesses (1)", "test-harnesses"),
            ("rust-full shard 1", "rust-full shard"),
            ("rust-full LCOV tool", "rust-full LCOV tool"),
        ] {
            let mut root = done(name, Conclusion::Failure);
            root.infra = Some("source-fetch".to_owned());
            let gate = done("gate", Conclusion::Failure);
            let gates = BTreeMap::from([(gate.job.clone(), vec![need.to_owned()])]);
            let mut checks = [root, gate];
            inherit_infra(&mut checks, &gates);
            assert_eq!(checks[1].infra.as_deref(), Some(NEEDS_FAILED), "{need}");
        }
    }

    #[test]
    fn only_a_gate_step_naming_failed_needs_reports_a_need() {
        let needs = |steps: &[&str], messages: &[&str]| {
            let owned = |texts: &[&str]| texts.iter().map(|text| (*text).to_owned()).collect();
            let (steps, messages): (Vec<String>, Vec<String>) = (owned(steps), owned(messages));
            github_reported_needs(&steps, &messages)
        };
        let gate = "Require every Rust lane to pass";
        let exit = "Process completed with exit code 1.";
        let need = "rust-deny result=failure";
        let named = |names: &[&str]| Some(names.iter().map(|name| (*name).to_owned()).collect());
        assert_eq!(needs(&[gate], &[exit, need]), named(&["rust-deny"]));
        assert_eq!(
            needs(&[gate], &[need, "rust-full shard result=failure", exit]),
            named(&["rust-deny", "rust-full shard"])
        );
        assert_eq!(
            needs(&[gate], &[exit, need, "rust-full shard result=cancelled"]),
            named(&["rust-deny", "rust-full shard"])
        );
        for (steps, messages) in [
            (&["Run tests"][..], &[exit, need][..]),
            (&[gate, "Upload"], &[exit, need]),
            (&[], &[exit, need]),
            (&[gate], &[exit]),
            (&[gate], &[need]),
            (&[gate], &[]),
            (&[gate], &[exit, need, "coverage is under 88%"]),
            (&[gate], &["Process completed with exit code 2.", need]),
            (&[gate], &[exit, "rust-deny result=skipped"]),
            (&[gate], &[exit, " result=failure"]),
        ] {
            assert_eq!(needs(steps, messages), None, "{steps:?} {messages:?}");
        }
        let cancelled = |messages: &[&str]| {
            let messages: Vec<String> = messages.iter().map(|text| (*text).to_owned()).collect();
            github_cancelled_needs(&[gate.to_owned()], &messages)
        };
        assert!(cancelled(&[exit, "rust-deny result=cancelled"]));
        assert!(!cancelled(&[exit, "rust-deny result=cancelled", need]));
        assert!(!cancelled(&[exit]));
    }

    #[test]
    fn slow_jobs_are_named_on_green() {
        let mut slow = done("t est", Conclusion::Success);
        slow.started = Some(0);
        slow.completed = Some(400);
        let fast = done("b", Conclusion::Success);
        let base: BTreeMap<String, u64> =
            [("ci/t_est".to_owned(), 100), ("ci/b".to_owned(), 90)].into();
        let lines = render(CiVerdict::Green, &[slow, fast], &[], &base, "U", false);
        assert_eq!(
            lines,
            [
                "green success U 400",
                "slow t_est-id ci/t_est 400 100 u/t est"
            ]
        );
        assert_eq!(
            render(CiVerdict::None, &[], &[], &base, "U", false),
            ["none - - -"]
        );
        assert_eq!(
            render(CiVerdict::Manual, &[], &[], &base, "U", false),
            ["manual manual U 0"]
        );
    }

    #[test]
    fn github_infrastructure_is_a_narrow_set() {
        let message = vec!["The runner has received a shutdown signal.".to_owned()];
        assert_eq!(
            github_infra(Some("Run tests"), true, &message),
            Some("runner-lost")
        );
        assert_eq!(
            github_infra(Some("Set up job"), false, &[]),
            Some("system-failure")
        );
        assert_eq!(
            github_infra(Some("Run actions/checkout@v4"), false, &[]),
            Some("source-fetch")
        );
        assert_eq!(github_infra(Some("Checkout"), true, &[]), None);
        assert_eq!(github_infra(Some("Run tests"), true, &[]), None);
        let build =
            "Build EmbarkStudios/cargo-deny-action@bb119f768ea239e765aeaef5769558d4f21213aa";
        assert_eq!(github_infra(Some(build), false, &[]), Some("action-image"));
        assert_eq!(
            github_infra(Some(build), true, &[]),
            None,
            "an image build after a step of its own is the code's"
        );
        assert_eq!(github_infra(Some("Build release"), false, &[]), None);
        assert_eq!(github_infra(Some("Build"), false, &[]), None);
        assert!(github_action_build("build owner/repo/path@v1"));
        assert!(!github_action_build("Build docs @ site/x"));
        assert_eq!(
            github_infra(
                None,
                false,
                &["Process completed with exit code 1.".to_owned()]
            ),
            None
        );
    }

    #[test]
    fn gitlab_fetch_failures_read_from_the_trace() {
        assert!(gitlab_fetch_failed(
            "Getting source from Git repository\nfatal: unable to access\n"
        ));
        assert!(!gitlab_fetch_failed(
            "Getting source from Git repository\nok\nExecuting \"step_script\" stage\nERROR: test\n"
        ));
        assert!(!gitlab_fetch_failed("ERROR: x"));
        for text in [
            "success",
            "neutral",
            "skipped",
            "failed",
            "canceled",
            "timed_out",
            "action_required",
        ] {
            assert!(Conclusion::parse(text).is_some());
        }
        assert_eq!(Conclusion::parse("odd"), None);
        assert_eq!(Conclusion::Cancelled.as_str(), "cancelled");
        assert_eq!(CiVerdict::Manual.as_str(), "manual");
        assert_eq!(conflict_line("U"), "conflict U");
        assert_eq!(wall_seconds(&[]), 0);
    }

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn a_pipelines_own_state_settles_what_its_checks_leave_open() {
        const URL: &str = "https://gl/g/p/-/pipelines/50";
        let own = |state: CheckState| Check {
            job: "50".to_owned(),
            workflow: String::new(),
            name: "pipeline-50".to_owned(),
            url: URL.to_owned(),
            ..check("own", state)
        };
        let judged = |state: CheckState, mut checks: Vec<Check>| {
            reconcile(&mut checks, own(state));
            let decision = decide(&checks, &BTreeMap::new(), 90, false);
            (decision, checks)
        };
        let done = CheckState::Done;
        let green = || vec![check("a", done(Conclusion::Success))];
        // A failed pipeline with green jobs is red, and a usable finding.
        let (decision, checks) = judged(done(Conclusion::Failure), green());
        assert_eq!(decision, Decision::Final(CiVerdict::Red));
        let lines = render(CiVerdict::Red, &checks, &[], &BTreeMap::new(), URL, false);
        assert_eq!(lines[1], format!("failed 50 pipeline-50 failure {URL}"));
        assert_eq!(
            super::super::checks::red(&lines.join("\n")),
            Ok(super::super::checks::Red::Findings {
                text: format!("## 1. blocking: the job pipeline-50 failed\n{URL}\n"),
                jobs: 1,
            })
        );
        for (state, checks, expected) in [
            (done(Conclusion::Success), green(), CiVerdict::Green),
            (done(Conclusion::Skipped), green(), CiVerdict::Green),
            (done(Conclusion::Cancelled), Vec::new(), CiVerdict::Red),
            (CheckState::WaitingApproval, green(), CiVerdict::Manual),
        ] {
            assert_eq!(judged(state, checks).0, Decision::Final(expected));
        }
        for checks in [green(), Vec::new()] {
            assert_eq!(judged(CheckState::Running, checks).0, Decision::Wait);
        }
        // An infrastructure failure keeps its retry, whatever the pipeline says.
        let mut infra = check("a", done(Conclusion::Failure));
        infra.infra = Some("runner_system_failure".to_owned());
        for state in [done(Conclusion::Failure), CheckState::Running] {
            let (decision, _) = judged(state, vec![infra.clone()]);
            assert_eq!(decision, Decision::Retry(vec![infra.clone()]));
        }
        // A failure is definite beside a button nobody pressed.
        let held = vec![
            check("a", done(Conclusion::Failure)),
            check("b", CheckState::WaitingApproval),
        ];
        let (decision, _) = judged(CheckState::WaitingApproval, held);
        assert_eq!(decision, Decision::Final(CiVerdict::Red));
    }

    #[test]
    fn heads_are_full_shas_in_either_case() {
        assert_eq!(full_sha(HEAD), Ok(()));
        assert_eq!(full_sha(&HEAD.to_ascii_uppercase()), Ok(()));
        assert!(full_sha("xyz").is_err());
        assert!(full_sha(&HEAD[..12]).is_err());
        assert_eq!(head_check(HEAD, "g/p!7", HEAD), Ok(()));
        assert_eq!(
            head_check(&HEAD.to_ascii_uppercase(), "g/p!7", HEAD),
            Ok(())
        );
        assert_eq!(
            head_check(&HEAD[..12], "g/p!7", HEAD),
            Err(format!(
                "0123456789ab is an abbreviated SHA, a prefix of g/p!7's head {HEAD}: give the full SHA of the commit reviewed"
            ))
        );
        assert_eq!(
            head_check("xyz", "g/p!7", HEAD),
            Err("`xyz` is no full SHA: give the 40 hexadecimal digits of the commit".to_owned())
        );
        assert!(head_check("fffffff", "g/p!7", HEAD).is_err_and(|why| why.contains("no full SHA")));
        let other = "f".repeat(40);
        assert_eq!(
            head_check(&other, "g/p!7", HEAD),
            Err(format!("g/p!7's head is no longer {other}"))
        );
    }

    #[test]
    fn head_pipelines_are_told_by_sha_ref_and_parents() {
        assert_eq!(
            head_pipeline("7", HEAD, &HEAD.to_ascii_uppercase(), "feature"),
            HeadPipeline::Head
        );
        assert_eq!(
            head_pipeline("7", HEAD, "merge1", "refs/merge-requests/7/merge"),
            HeadPipeline::MergedResults
        );
        assert_eq!(
            head_pipeline("7", HEAD, "", "refs/merge-requests/8/merge"),
            HeadPipeline::Other
        );
        assert_eq!(
            head_pipeline("7", HEAD, "old", "feature"),
            HeadPipeline::Other
        );
        let tip = "tip".to_owned();
        assert!(merge_commit_of(&[tip.clone(), HEAD.to_owned()], HEAD));
        assert!(!merge_commit_of(&[HEAD.to_owned(), tip.clone()], HEAD));
        assert!(!merge_commit_of(&[HEAD.to_owned()], HEAD));
        assert!(!merge_commit_of(&[tip.clone(), HEAD.to_owned(), tip], HEAD));
    }

    #[test]
    fn a_lost_start_adopts_a_fresh_pipeline_at_the_head_or_merge_ref() {
        let pipeline =
            |id: &str, sha: &str, git_ref: &str, created: i64| super::super::forge::Pipeline {
                id: id.to_owned(),
                sha: sha.to_owned(),
                git_ref: git_ref.to_owned(),
                created: Some(created),
                url: format!("u/{id}"),
            };
        let rows = [
            pipeline("1", HEAD, "feature", 900),
            pipeline("2", "other", "feature", 1_000),
            pipeline("3", "merge", "refs/merge-requests/7/merge", 950),
        ];
        assert_eq!(
            adopted(&rows, "7", HEAD, 1_000).map(|row| row.id.as_str()),
            Some("3")
        );
        assert_eq!(adopted(&rows, "7", HEAD, 1_100), None, "all too old");
        assert_eq!(
            adopted(&rows[..2], "7", HEAD, 960).map(|row| row.id.as_str()),
            Some("1")
        );
    }

    #[test]
    fn a_pipeline_duration_or_a_dash_is_the_verdict_lines_seconds() {
        let green = [done("a", Conclusion::Success)];
        let base = BTreeMap::new();
        assert_eq!(
            render_timed(CiVerdict::Green, &green, &[], &base, "P", false, Some(42)),
            ["green success P 42"]
        );
        let red = [done("a", Conclusion::Failure)];
        assert_eq!(
            render_timed(CiVerdict::Red, &red, &[], &base, "P", false, None),
            ["red failed P -", "failed a-id ci/a failure u/a"]
        );
    }

    const ESC: &str = "\x1b[0K";

    fn section(kind: &str, name: &str) -> String {
        format!("section_{kind}:1700000000:{name}\r{ESC}")
    }

    fn fetch_trace(error: &str) -> String {
        format!(
            "2026-12-15T10:00:00.000001Z 00O {}Preparing the \"docker\" executor\n{}\
             {}\x1b[32;1mGetting source from Git repository\x1b[0;m\n{error}\n{}\
             {}Cleaning up project directory\n{}\
             2026-12-15T10:00:09.000001Z 00E \x1b[31;1mERROR: Job failed: exit code 1\x1b[0;m\n",
            section("start", "prepare_executor"),
            section("end", "prepare_executor"),
            section("start", "get_sources"),
            section("end", "get_sources"),
            section("start", "cleanup_file_variables"),
            section("end", "cleanup_file_variables"),
        )
    }

    #[test]
    fn a_trace_stopped_before_its_script_is_read() {
        let trace =
            fetch_trace("fatal: unable to access 'https://h/r.git/': Could not resolve host: h");
        assert!(gitlab_stopped_before_script(&trace));
        assert!(gitlab_default_retryable(
            "runner_system_failure",
            Some(&trace)
        ));
        assert!(gitlab_default_retryable("script_failure", Some(&trace)));
        assert_eq!(
            gitlab_default_reason("script_failure", Some(&trace)),
            "get_sources_failure"
        );
    }

    #[test]
    fn a_script_that_began_is_never_retried() {
        let script = format!(
            "{}x\n{}run\nERROR: Job failed: exit code 1\n",
            section("start", "get_sources"),
            section("start", "step_script")
        );
        assert!(!gitlab_stopped_before_script(&script));
        assert!(!gitlab_stopped_before_script(""));
        let unknown = format!(
            "{}x\nERROR: Job failed\n",
            section("start", "upload_artifacts")
        );
        assert!(!gitlab_stopped_before_script(&unknown));
        let cut = format!("{}Getting source\n", section("start", "get_sources"));
        assert!(!gitlab_stopped_before_script(&cut));
        let trace = fetch_trace("fatal: early EOF");
        assert!(!gitlab_default_retryable(
            "stuck_or_timeout_failure",
            Some(&trace)
        ));
        assert!(!gitlab_default_retryable("runner_system_failure", None));
        assert!(!gitlab_default_retryable("runner_system_failure", Some("")));
        let failure = format!(
            "{}x\nERROR: Job failed\n",
            section("start", "after_script_on_failure")
        );
        assert!(gitlab_stopped_before_script(&failure));
    }

    #[test]
    fn github_default_branch_failures_are_stricter() {
        assert_eq!(
            github_default_infra(Some("Set up job"), false, &[], false),
            Some("system-failure")
        );
        let lost = ["The runner has received a shutdown signal.".to_owned()];
        assert_eq!(
            github_default_infra(Some("Publish"), true, &lost, false),
            None
        );
        let queued = ["The job was not acquired by Runner of type hosted".to_owned()];
        assert_eq!(
            github_default_infra(None, false, &queued, false),
            Some("system-failure")
        );
        assert_eq!(
            github_default_infra(Some("Run actions/checkout@v4"), false, &[], false),
            Some("source-fetch")
        );
        assert_eq!(
            github_default_infra(Some("Set up job"), false, &[], true),
            None
        );
        assert_eq!(
            github_default_infra(Some("Build o/a@v1"), false, &[], false),
            Some("action-image")
        );
        assert_eq!(
            github_default_infra(Some("Build o/a@v1"), true, &[], false),
            None
        );
    }

    #[test]
    fn listed_retries_count_each_name_less_one() {
        let counts = listed_retries(["build", "build", "build", "test"]);
        assert_eq!(counts.get("build"), Some(&2));
        assert_eq!(counts.get("test"), Some(&0));
    }

    fn file(path: &str, diff: &str) -> ChangedFile {
        ChangedFile {
            path: path.to_owned(),
            old_mode: Some("100644".to_owned()),
            new_mode: Some("100644".to_owned()),
            patch: Some(diff.to_owned()),
            renamed: false,
        }
    }

    #[test]
    fn a_merge_changing_submodules_or_hooks_is_the_codes() {
        let modules = file(".gitmodules", "@@ -1 +1 @@\n-\turl = a\n+\turl = b\n");
        assert_eq!(
            diagnose(&[modules], None, true),
            "the merge changes .gitmodules: the code's, likely"
        );
        let sub = file(
            "vendor/x",
            "@@ -1 +1 @@\n-Subproject commit aa\n+Subproject commit bb\n",
        );
        assert_eq!(
            diagnose(&[sub], None, false),
            "the merge changes the submodule commits of vendor/x: the code's, likely"
        );
        let hook = file(
            ".gitlab-ci.yml",
            "@@ -3,4 +3,4 @@ build:\nbuild:\n  hooks:\n    pre_get_sources_script:\n-      - git config a\n+      - git config b\n",
        );
        assert_eq!(
            diagnose(&[hook], Some("fatal: x"), true),
            "the merge changes the get-sources hooks in .gitlab-ci.yml: the code's, likely"
        );
        let flush = file(
            ".gitlab-ci.yml",
            "@@ -3,4 +3,4 @@ build:\nbuild:\n  hooks:\n    pre_get_sources_script:\n-    - git config a\n+    - git config b\n",
        );
        assert_eq!(
            diagnose(&[flush], Some("fatal: x"), true),
            "the merge changes the get-sources hooks in .gitlab-ci.yml: the code's, likely",
            "a sequence at the key's own indent is beneath it"
        );
        let after = file(
            ".gitlab-ci.yml",
            "@@ -3,4 +3,4 @@ build:\nbuild:\n  hooks:\n    pre_get_sources_script:\n    - git config a\n    post_get_sources_script:\n-    - echo a\n+    - echo b\n",
        );
        assert!(
            diagnose(&[after], None, true).ends_with("undetermined"),
            "a sibling key at the same indent closes the hook"
        );
        let variable = file(
            "ci/x.yaml",
            "@@ -1 +1 @@\n variables:\n+  GIT_SUBMODULE_STRATEGY: recursive\n",
        );
        assert!(
            diagnose(std::slice::from_ref(&variable), None, true)
                .ends_with("hooks in ci/x.yaml: the code's, likely")
        );
        // GitHub reads no get-sources hooks.
        assert!(diagnose(&[variable], None, false).ends_with("undetermined"));
    }

    #[test]
    fn checkout_errors_are_read_from_the_fetch_step() {
        let gitlab = format!(
            "{}fatal: early EOF\n{}{}ERROR: Job failed: exit code 1\n",
            section("start", "get_sources"),
            section("end", "get_sources"),
            section("start", "upload_artifacts_on_failure"),
        );
        assert_eq!(
            gitlab_checkout_error(&gitlab).as_deref(),
            Some("fatal: early EOF")
        );
        assert_eq!(gitlab_checkout_error(""), None);
        let github = "\u{feff}2026-01-01T00:00:00.0000000Z ##[group]Run actions/checkout@v4\n\
            2026-01-01T00:00:01.0000000Z ##[error]fatal: reference is not a tree: 0123\n\
            2026-01-01T00:00:02.0000000Z ##[group]Run make test\n\
            2026-01-01T00:00:03.0000000Z error: tests failed\n";
        assert_eq!(
            github_checkout_error(github).as_deref(),
            Some("fatal: reference is not a tree: 0123")
        );
        let elsewhere = "2026-01-01T00:00:00.0000000Z ##[group]Run make\n\
            2026-01-01T00:00:01.0000000Z fatal: could not read from remote\n";
        assert_eq!(
            github_checkout_error(elsewhere).as_deref(),
            Some("fatal: could not read from remote")
        );
        assert_eq!(github_checkout_error("no error here"), None);
    }

    #[test]
    fn the_landed_change_names_the_commit_or_is_the_first() {
        let merged = [
            (4, vec!["aa".to_owned(), "bb".to_owned()]),
            (5, vec!["CC".to_owned()]),
        ];
        assert_eq!(landed_change(&merged, "cc"), Some(5));
        assert_eq!(landed_change(&merged, "dd"), Some(4));
        assert_eq!(landed_change::<u64>(&[], "dd"), None);
    }

    #[test]
    fn a_yaml_change_without_context_is_undetermined() {
        let hidden = file(
            ".gitlab-ci.yml",
            "@@ -40,3 +40,3 @@\n     - a\n-    - b\n+    - c\n",
        );
        assert_eq!(
            diagnose(&[hidden], None, true),
            "the merge changes neither .gitmodules nor a submodule commit, and changes .gitlab-ci.yml \
             beneath what its diff doesn't show, a get-sources hook or not: undetermined"
        );
        let mut nopatch = file("a.yml", "");
        nopatch.patch = None;
        assert!(diagnose(&[nopatch.clone()], None, true).contains("changes a.yml beneath"));
        let mut added = nopatch.clone();
        added.old_mode = Some("0".to_owned());
        assert!(
            diagnose(&[added], None, true).contains("changes a.yml beneath"),
            "an added file is no mode change alone"
        );
        let mut deleted = nopatch.clone();
        deleted.new_mode = Some("0".to_owned());
        assert!(diagnose(&[deleted], None, true).contains("changes a.yml beneath"));
        let mut executable = nopatch.clone();
        executable.new_mode = Some("100755".to_owned());
        assert!(diagnose(&[executable], None, true).contains("checkout error (none in its trace)"));
        nopatch.renamed = true;
        assert!(diagnose(&[nopatch], None, true).contains("checkout error (none in its trace)"));
    }

    #[test]
    fn the_checkout_error_decides_when_the_merge_does_not() {
        let neither =
            "the merge changes neither .gitmodules, a submodule commit nor the get-sources hooks";
        let trace =
            fetch_trace("fatal: unable to access 'https://h/r.git/': Could not resolve host: h");
        let error = checkout_error(gitlab_section(&trace, "get_sources"), &trace);
        assert_eq!(
            diagnose(&[], error.as_deref(), true),
            format!(
                "{neither}, and the checkout failed reaching the remote \
                 (fatal: unable to access 'https://h/r.git/': Could not resolve host: h): the runner's"
            )
        );
        let tree = "fatal: reference is not a tree: 0123abcd";
        assert_eq!(
            diagnose(&[], Some(tree), true),
            format!(
                "{neither}, and the checkout failed on what the repository holds ({tree}): the code's, likely"
            )
        );
        assert_eq!(
            diagnose(&[], None, false),
            "the merge changes neither .gitmodules, a submodule commit, and the checkout error \
             (none in its trace) tells neither the runner's nor the code's: undetermined"
        );
        // A repository's name cannot decide the cause.
        assert_eq!(
            checkout_cause(Some(
                "fatal: repository 'https://h/early-eof/x.git' not found"
            )),
            CheckoutCause::Undetermined
        );
        assert_eq!(
            checkout_cause(Some(
                "error: RPC failed; HTTP 502 curl 22 The requested URL returned error: 502"
            )),
            CheckoutCause::Runner
        );
        let long = format!("fatal: {}", "x".repeat(300));
        assert_eq!(
            checkout_error(None, &long).map(|line| line.len()),
            Some(200)
        );
    }

    #[test]
    fn a_supersession_is_the_result_only_where_nothing_else_is() {
        let build = [done("build", Conclusion::Success)];
        let beside = |look: Look, checks: &[Check]| look.beside_superseded(checks);
        for verdict in [CiVerdict::Green, CiVerdict::None] {
            assert_eq!(beside(Look::Final(verdict), &build), Look::Superseded);
        }
        let running = Look::Wait(Unsettled::Running);
        assert_eq!(beside(running.clone(), &[]), Look::Superseded);
        for look in [
            running,
            Look::Wait(Unsettled::RetriedOpen),
            Look::Retry(build.to_vec()),
            Look::Final(CiVerdict::Red),
            Look::Final(CiVerdict::Manual),
        ] {
            assert_eq!(beside(look.clone(), &build), look);
        }
        let mut again = done("build", Conclusion::Failure);
        again.infra = Some("source-fetch".to_owned());
        let other = Check {
            job: "other".to_owned(),
            state: CheckState::Running,
            ..again.clone()
        };
        let retry = Look::Retry(vec![again.clone()]);
        let held = BTreeSet::from([again.job.clone()]);
        let checks = [again, other];
        for (listed, no_rerun, look) in [
            (&checks[..], &BTreeSet::new(), retry.clone()),
            (&checks[..], &held, Look::Wait(Unsettled::Running)),
            (&checks[..1], &held, Look::Final(CiVerdict::Red)),
        ] {
            assert_eq!(retry.clone().sparing(listed, no_rerun), look);
        }
        // With no retry left the red waits for the superseded run alone.
        let red = Look::Final(CiVerdict::Red);
        let going = BTreeSet::from([checks[1].job.clone()]);
        let code = [done("code", Conclusion::Failure), checks[1].clone()];
        for (listed, no_rerun, look) in [
            (&checks[..], &going, Look::Wait(Unsettled::Running)),
            (&checks[..], &held, red.clone()),
            (&checks[..1], &held, red.clone()),
            (&code[..], &going, red.clone()),
        ] {
            assert_eq!(red.clone().sparing(listed, no_rerun), look);
        }
        assert_eq!(superseded_line("u/r"), "pipeline superseded cancelled u/r");
        assert_eq!(superseded_line(""), "pipeline superseded cancelled -");
    }

    #[test]
    fn post_merge_looks_and_lines() {
        let none = BTreeMap::new();
        let mut fetch = done("fetch", Conclusion::Failure);
        fetch.infra = Some("get_sources_failure".to_owned());
        assert_eq!(
            post_merge_look(&[fetch.clone()], &none, &[], true, false, 0, false),
            Look::Retry(vec![fetch.clone()])
        );
        assert_eq!(
            retried_line(&fetch, "77"),
            "retried fetch-id ci/fetch get_sources_failure 77"
        );
        // One failure for the code's sake leaves the red as it is.
        let code = done("unit", Conclusion::Failure);
        assert_eq!(
            post_merge_look(&[fetch.clone(), code], &none, &[], true, false, 0, false),
            Look::Final(CiVerdict::Red)
        );
        // A failure reason not retried is never retried, and still shown.
        let mut stuck = done("slow", Conclusion::Failure);
        stuck.cause = Some("stuck_or_timeout_failure".to_owned());
        assert_eq!(
            post_merge_look(&[stuck.clone()], &none, &[], true, false, 0, false),
            Look::Final(CiVerdict::Red)
        );
        assert_eq!(
            post_merge_lines(CiVerdict::Red, "failed", "u/p", &[stuck], &[])[1],
            "failed slow-id ci/slow stuck_or_timeout_failure u/slow"
        );
        // A status's id holds its context, which may hold spaces.
        let mut scan = done("scan", Conclusion::Failure);
        scan.job = "status-security scan".to_owned();
        let named = [(scan.job.clone(), "why".to_owned())];
        assert_eq!(
            retried_line(&scan, "7"),
            "retried status-security_scan ci/scan failure 7"
        );
        assert_eq!(
            post_merge_lines(CiVerdict::Red, "failed", "u/p", &[scan], &named)[1..],
            [
                "failed status-security_scan ci/scan failure u/scan",
                "diagnosed status-security_scan ci/scan why",
            ]
        );
        // Two retries, listed or this call's, end the retries.
        let spent = BTreeMap::from([("ci/fetch".to_owned(), 2)]);
        assert_eq!(
            post_merge_look(&[fetch.clone()], &spent, &[], true, true, 0, false),
            Look::Final(CiVerdict::Red)
        );
        // A retried job not yet listed or not yet finished is waited for.
        let mut again = check("fetch", CheckState::Running);
        again.job = "77".to_owned();
        let retried = ["77".to_owned()];
        assert_eq!(
            post_merge_look(&[again.clone()], &none, &retried, true, true, 0, false),
            Look::Wait(Unsettled::RetriedOpen)
        );
        assert_eq!(
            post_merge_look(&[], &none, &retried, true, true, 0, false),
            Look::Wait(Unsettled::RetriedOpen)
        );
        // A pipeline still failed with no failed job after a retry is waited for.
        again.state = CheckState::Done(Conclusion::Success);
        assert_eq!(
            post_merge_look(&[again.clone()], &none, &retried, true, true, 0, false),
            Look::Wait(Unsettled::FailedEmpty)
        );
        assert_eq!(
            post_merge_look(&[again], &none, &retried, false, true, 0, false),
            Look::Final(CiVerdict::Green)
        );
        assert_eq!(
            post_merge_look(
                &[check("b", CheckState::Running)],
                &none,
                &[],
                false,
                false,
                0,
                false
            ),
            Look::Wait(Unsettled::Running)
        );
        assert_eq!(
            Unsettled::Running.message("abc"),
            "post-merge on abc: the pipeline is still running at the limit: ask again"
        );
        let diagnosed = [("fetch-id".to_owned(), "x: the runner's".to_owned())];
        assert_eq!(
            post_merge_lines(
                CiVerdict::Red,
                "failed",
                "u/p",
                &[fetch.clone()],
                &diagnosed
            ),
            [
                "pipeline red failed u/p",
                "failed fetch-id ci/fetch get_sources_failure u/fetch",
                "diagnosed fetch-id ci/fetch x: the runner's",
            ]
        );
        assert_eq!(
            post_merge_lines(CiVerdict::Green, "success", "u/p", &[fetch], &diagnosed),
            ["pipeline green success u/p"]
        );
    }
}
