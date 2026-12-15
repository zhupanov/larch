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
        assert_eq!(conflict_line("U"), "conflict U");
        assert_eq!(wall_seconds(&[]), 0);
    }

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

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
}
