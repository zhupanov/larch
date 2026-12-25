//! Which workflow runs at a commit decide its CI, and which cancelled ones a
//! newer push of the default branch superseded (#9768).

use super::{default_branch_run, job_check, text};
use larch_core::implement_epic::ci::{Check, CheckState, Conclusion, Producer};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

fn listed_pulls(run: &Value) -> &[Value] {
    let pulls = run.get("pull_requests").and_then(Value::as_array);
    pulls.map_or(&[], Vec::as_slice)
}

/// The head of a run whose pull request GitHub doesn't list, as it does for a
/// fork's: its repository's id, and `<owner>:<branch>`. `None` for any other
/// run.
#[must_use]
pub fn unlisted_head(run: &Value) -> Option<(u64, String)> {
    let word = |value: String| (!value.is_empty()).then_some(value);
    if !text(run, "event").starts_with("pull_request") || !listed_pulls(run).is_empty() {
        return None;
    }
    let repository = run.get("head_repository")?;
    let owner = word(text(repository.get("owner")?, "login"))?;
    let branch = word(text(run, "head_branch"))?;
    let id = repository.get("id").and_then(Value::as_u64)?;
    Some((id, format!("{owner}:{branch}")))
}

/// The heads whose pull request has to be looked up: two or more runs of one
/// workflow and event share the head, and list no pull request.
#[must_use]
pub fn unlisted_heads(runs: &[Value]) -> BTreeSet<(u64, String)> {
    let mut seen = BTreeSet::new();
    runs.iter()
        .filter_map(|run| {
            let head = unlisted_head(run)?;
            let workflow = run.get("workflow_id").and_then(Value::as_u64)?;
            (!seen.insert((head.clone(), workflow, text(run, "event")))).then_some(head)
        })
        .collect()
}

/// The pull request of a head of the repository `id`, when `pulls`, the
/// answer to a search for that head, holds it alone.
#[must_use]
pub fn only_pull(pulls: &Value, id: u64) -> Option<u64> {
    let [pull] = pulls.as_array()?.as_slice() else {
        return None;
    };
    let head = pull.pointer("/head/repo/id").and_then(Value::as_u64);
    let number = pull.get("number").and_then(Value::as_u64)?;
    (head == Some(id)).then_some(number)
}

/// What two runs share when the newer one replaces the older: the head's
/// repository, the workflow by its id, the triggering event, and the pull
/// request or ref. `None` for a run that says too little, or that lists no
/// pull request or several: it stands for itself.
fn replaced_by_newer(run: &Value) -> Option<(u64, u64, String, String)> {
    let id = |pointer: &str| run.pointer(pointer).and_then(Value::as_u64);
    let event = text(run, "event");
    let target = if event.starts_with("pull_request") {
        let [pull] = listed_pulls(run) else {
            return None;
        };
        pull.get("number").and_then(Value::as_u64)?.to_string()
    } else {
        text(run, "head_branch")
    };
    (!event.is_empty() && !target.is_empty()).then_some((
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
/// what tells it apart stays. Beside them, the runs they replace.
#[must_use]
pub fn newest_runs(runs: Vec<Value>) -> (Vec<Value>, Vec<Value>) {
    let key = |run: &Value| Some((replaced_by_newer(run)?, order(run)?));
    let mut newest = BTreeMap::new();
    for (place, order) in runs.iter().filter_map(key) {
        let held = newest.entry(place).or_insert(order);
        *held = (*held).max(order);
    }
    // A page that moved under the reads lists the same run twice.
    let mut kept = BTreeSet::new();
    let (current, mut replaced): (Vec<Value>, Vec<Value>) = runs.into_iter().partition(|run| {
        key(run)
            .is_none_or(|(place, order)| newest.get(&place) == Some(&order) && kept.insert(place))
    });
    replaced.retain(|old| current.iter().all(|run| run.get("id") != old.get("id")));
    (current, replaced)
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
    Some(Check {
        producer: Producer::Run,
        ..job_check(workflow, &own, &[])
    })
}

/// A workflow run's id.
#[must_use]
pub fn run_id(run: &Value) -> Option<String> {
    let id = run.get("id").and_then(Value::as_u64)?;
    Some(id.to_string())
}

fn completed(run: &Value) -> bool {
    text(run, "status") == "completed"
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
    /// The run itself ([`run_check`]).
    pub own: Option<Check>,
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

    /// Whether a newer push may have cancelled this run: it ended cancelled,
    /// or a job of it did while it goes on.
    #[must_use]
    pub fn may_be_superseded(&self) -> bool {
        if completed(&self.run) {
            text(&self.run, "conclusion") == "cancelled"
        } else {
            !self.cancelled.is_empty()
        }
    }

    /// Take out the checks the cancellation ended, each with the run's page.
    /// A run not yet completed stays open as a check of its own where no job
    /// left is: GitHub may still list one.
    pub fn supersede(&mut self) -> Vec<Check> {
        let page = text(&self.run, "html_url");
        let (mut gone, left): (Vec<Check>, Vec<Check>) = std::mem::take(&mut self.checks)
            .into_iter()
            .partition(|check| self.cancelled.contains(&check.job));
        self.checks = left;
        let done = |check: &Check| matches!(check.state, CheckState::Done(_));
        if !completed(&self.run) && self.checks.iter().all(done) {
            self.checks.extend(self.own.take());
        }
        for check in &mut gone {
            check.url.clone_from(&page);
        }
        gone
    }
}
