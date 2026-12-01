//! CI on one commit (section 9.1): every check run and commit status on a
//! SHA, classified as green, red, manual, or none.
//!
//! Infrastructure failures are retried up to twice per job, and only when
//! every failed job is one. A forge names which failures are infrastructure:
//! GitLab through `failure_reason` (plus a script failure whose trace shows
//! the source fetch failed), GitHub Actions through the narrow explicit set in
//! [`github_infra`] (open question 3).

use super::settings::limits;
use std::collections::BTreeMap;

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
    Done(Conclusion),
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
    /// The infrastructure reason of a failure, when the forge shows one.
    pub infra: Option<String>,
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

    const fn failed(&self) -> bool {
        matches!(self.state, CheckState::Done(conclusion) if !conclusion.passed())
    }

    fn reason(&self) -> String {
        match (&self.infra, self.state) {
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

/// The final verdict on one commit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CiVerdict {
    Green,
    Red,
    Manual,
    None,
}

impl CiVerdict {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Green => "green",
            Self::Red => "red",
            Self::Manual => "manual",
            Self::None => "none",
        }
    }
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
        let others_done = checks
            .iter()
            .all(|check| !open(&check) || check.state == CheckState::WaitingApproval);
        return if waiting && others_done {
            Decision::Final(CiVerdict::Manual)
        } else {
            Decision::Wait
        };
    }
    if checks.iter().filter(open).any(|check| check.required) {
        return Decision::Wait;
    }
    if failed.iter().any(|check| check.infra.is_none()) {
        return Decision::Final(CiVerdict::Red);
    }
    let retry: Vec<Check> = failed
        .iter()
        .filter(|check| {
            retries.get(&check.label()).copied().unwrap_or(0) < limits::CI_INFRA_RETRIES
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
    if verdict == CiVerdict::None {
        return vec!["none - - -".to_owned()];
    }
    let status = match verdict {
        CiVerdict::Green => "success",
        CiVerdict::Red => "failed",
        _ => "manual",
    };
    let mut lines = vec![format!(
        "{} {status} {url} {}",
        verdict.as_str(),
        wall_seconds(checks)
    )];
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
/// * the job failed in `Set up job`, before any script ran; or
/// * the job failed in a checkout step before any other step of its own ran.
///
/// Everything else, including a `timed_out` job (a hang can be the code's),
/// is a real failure.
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
    let checkout = step.contains("actions/checkout") || step.starts_with("checkout");
    (checkout && !ran_own_step_before).then_some("source-fetch")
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
        assert_eq!(wall_seconds(&[]), 0);
    }
}
