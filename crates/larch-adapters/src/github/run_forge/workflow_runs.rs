//! Which workflow runs at a commit decide its CI, and which cancelled ones a
//! newer push of the default branch superseded (#9768).

use super::{default_branch_run, job_check, text};
use larch_core::implement_epic::ci::{Check, Conclusion};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// What two runs share when the newer one replaces the older: the head's
/// repository, the workflow by its id, the triggering event, and the pull
/// request or ref. A run of a pull request's event that lists no pull request
/// (a fork's, or a merged one's) is told by its branch and title. `None` for
/// a run that says too little, or that several pull requests share: it stands
/// for itself.
fn replaced_by_newer(run: &Value) -> Option<(u64, u64, String, String)> {
    let id = |pointer: &str| run.pointer(pointer).and_then(Value::as_u64);
    let event = text(run, "event");
    let branch = text(run, "head_branch");
    let target = if event.starts_with("pull_request") {
        let pulls = run.get("pull_requests").and_then(Value::as_array);
        match pulls.map_or(&[][..], Vec::as_slice) {
            [] => format!("{branch} {}", text(run, "display_title")),
            [pull] => pull.get("number").and_then(Value::as_u64)?.to_string(),
            _ => return None,
        }
    } else {
        branch
    };
    (!event.is_empty() && !target.trim().is_empty()).then_some((
        id("/head_repository/id")?,
        id("/workflow_id")?,
        event,
        target,
    ))
}

/// A run's place in its workflow's order: its number, then its attempt.
fn order(run: &Value) -> Option<(u64, u64)> {
    let number = |key: &str| run.get(key).and_then(Value::as_u64);
    Some((number("run_number")?, number("run_attempt").unwrap_or(1)))
}

/// The runs that decide a commit's CI: of the runs of one workflow, event and
/// pull request or ref, the newest by the forge's own order. A run that lacks
/// what tells it apart stays.
#[must_use]
pub fn newest_runs(runs: Vec<Value>) -> Vec<Value> {
    let key = |run: &Value| Some((replaced_by_newer(run)?, order(run)?));
    let mut newest = BTreeMap::new();
    for (place, order) in runs.iter().filter_map(key) {
        let held = newest.entry(place).or_insert(order);
        *held = (*held).max(order);
    }
    // A page that moved under the reads lists the same run twice.
    let mut kept = BTreeSet::new();
    runs.into_iter()
        .filter(|run| {
            key(run).is_none_or(|(place, order)| {
                newest.get(&place) == Some(&order) && kept.insert(place)
            })
        })
        .collect()
}

/// The run itself as a check, for what its jobs don't show: work left before
/// GitHub lists the next job, or a run that ended badly with no failed job.
/// `None` for a run that gives no state.
#[must_use]
pub fn run_check(workflow: &str, run: &Value) -> Option<Check> {
    let status = text(run, "status");
    let conclusion = text(run, "conclusion");
    if let ("", _) | ("completed", "") = (status.as_str(), conclusion.as_str()) {
        return None;
    }
    // Such as `startup_failure`, which no job has.
    let conclusion = Conclusion::parse(&conclusion).unwrap_or(Conclusion::Failure);
    let own = json!({
        "id": run.get("id"),
        "name": "run",
        "status": status,
        "conclusion": conclusion.as_str(),
        "html_url": text(run, "html_url"),
    });
    Some(job_check(workflow, &own, &[]))
}

/// Whether `run` was cancelled, or may be in the middle of it.
#[must_use]
pub fn cancelled_run(run: &Value) -> bool {
    text(run, "status") != "completed" || text(run, "conclusion") == "cancelled"
}

/// Whether `newer` is a later push of `run`'s workflow to the default branch
/// `branch`, of another commit.
#[must_use]
pub fn newer_push(run: &Value, newer: &Value, branch: &str) -> bool {
    let workflow = |run: &Value| run.get("workflow_id").and_then(Value::as_u64);
    let number = |run: &Value| run.get("run_number").and_then(Value::as_u64);
    let sha = text(newer, "head_sha");
    default_branch_run(newer, branch)
        && workflow(run).is_some()
        && workflow(run) == workflow(newer)
        && number(run).is_some()
        && number(newer) > number(run)
        && !sha.is_empty()
        && sha != text(run, "head_sha")
}

/// One workflow run's checks.
pub struct RunChecks {
    pub run: Value,
    pub checks: Vec<Check>,
    /// The checks a cancellation alone ended, by id: the cancelled ones, and
    /// the gates that name only cancelled jobs.
    pub cancelled: BTreeSet<String>,
}

impl RunChecks {
    /// Whether a failure is here that neither a cancellation nor the
    /// infrastructure explains.
    #[must_use]
    pub fn failed_itself(&self) -> bool {
        self.checks.iter().any(|check| {
            check.failed() && check.infra.is_none() && !self.cancelled.contains(&check.job)
        })
    }

    /// Whether a newer push may have cancelled this run.
    #[must_use]
    pub fn may_be_superseded(&self) -> bool {
        !self.cancelled.is_empty() && cancelled_run(&self.run)
    }

    /// Take out the checks the cancellation ended, each with the run's page.
    /// A failure left is not retried: a rerun of a superseded run could cancel
    /// the newer one.
    pub fn supersede(&mut self) -> Vec<Check> {
        let page = text(&self.run, "html_url");
        let (mut gone, left): (Vec<Check>, Vec<Check>) = std::mem::take(&mut self.checks)
            .into_iter()
            .partition(|check| self.cancelled.contains(&check.job));
        self.checks = left;
        for check in &mut self.checks {
            check.cause = check.infra.take().or_else(|| check.cause.take());
        }
        for check in &mut gone {
            check.url.clone_from(&page);
        }
        gone
    }
}
