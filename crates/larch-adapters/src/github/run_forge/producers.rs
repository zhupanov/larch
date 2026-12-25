//! The checks of every GitHub app at a commit, and what a branch requires of
//! them, each by its producer (#9770).

use super::{
    GitHubRunForge, Method, PAGES, failure, job_check, ref_path, route, status_check, success,
    text,
    workflow_runs::{RunChecks, run_id},
};
use larch_core::{
    GitHubRepositoryRef,
    implement_epic::{
        ci::{Check, Optional, Producer, RequiredCheck, mark_required},
        forge::{Failure, FailureKind},
    },
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// GitHub Actions' app id on github.com.
pub const ACTIONS_APP: u64 = 15_368;

/// Whether a failed read is GitHub's refusal, not a read to ask again.
const fn refused(error: &Failure) -> bool {
    matches!(error.kind, FailureKind::Denied | FailureKind::NotFound)
}

/// The required checks among `rows`, each its context and the app `key` binds
/// it to; none, or -1, is any producer. `None` when a row can't be read, so a
/// binding is never lost.
#[must_use]
pub fn required_rows(rows: &Value, key: &str) -> Option<Vec<RequiredCheck>> {
    rows.as_array()?
        .iter()
        .map(|row| {
            let app = match row.get(key) {
                None | Some(Value::Null) => None,
                Some(app) if app.as_i64() == Some(-1) => None,
                Some(app) => Some(app.as_u64()?),
            };
            let context = text(row, "context");
            (!context.is_empty()).then_some(RequiredCheck { context, app })
        })
        .collect()
}

/// Classic protection's required checks from its `required_status_checks`:
/// the `checks`, and each of the older `contexts` they leave out, which any
/// producer answers. `None` as in [`required_rows`]; nothing where the
/// protection requires no check.
#[must_use]
pub fn classic_checks(value: Option<&Value>) -> Option<Vec<RequiredCheck>> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Some(Vec::new());
    };
    let mut required = match value.get("checks") {
        None | Some(Value::Null) => Vec::new(),
        Some(rows) => required_rows(rows, "app_id")?,
    };
    if let Some(contexts) = value.get("contexts").filter(|rows| !rows.is_null()) {
        for context in contexts.as_array()? {
            let context = context.as_str()?;
            if !required.iter().any(|rule| rule.context == context) {
                required.push(RequiredCheck {
                    context: context.to_owned(),
                    app: None,
                });
            }
        }
    }
    Some(required)
}

/// The required checks of a ruleset's `required_status_checks` `rule`.
#[must_use]
pub fn ruleset_checks(rule: &Value) -> Option<Vec<RequiredCheck>> {
    required_rows(
        rule.pointer("/parameters/required_status_checks")?,
        "integration_id",
    )
}

/// What a branch requires, as far as the account can read it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BranchRequired {
    pub checks: Vec<RequiredCheck>,
    /// GitHub refused a route that says it, so more may be required.
    pub refused: bool,
}

/// The workflow runs a commit's check runs are told apart by.
#[derive(Clone, Debug, Default)]
pub struct JudgedRuns {
    /// The run and check suite ids of the runs not judged.
    pub discarded: BTreeSet<u64>,
    pub discarded_suites: BTreeSet<u64>,
    /// The judged jobs, each its run's id, its own id and its name.
    pub jobs: Vec<(String, String, String)>,
}

impl JudgedRuns {
    /// Leave `run` out of what is judged.
    pub fn discard(&mut self, run: &Value) {
        let id = |key: &str| run.get(key).and_then(Value::as_u64);
        self.discarded.extend(id("id"));
        self.discarded_suites.extend(id("check_suite_id"));
    }

    /// Judge `group`'s jobs.
    pub fn judge(&mut self, group: &RunChecks) {
        let run = run_id(&group.run).unwrap_or_default();
        let jobs = group.checks.iter();
        let jobs = jobs.filter(|check| check.producer != Producer::Run);
        self.jobs
            .extend(jobs.map(|job| (run.clone(), job.job.clone(), job.name.clone())));
    }

    /// Whether the check run `row` is an Actions execution already judged as
    /// a job, by its id or as an earlier attempt of one, or a discarded run's.
    fn covers(&self, row: &Value) -> bool {
        if app(row) != Some(ACTIONS_APP) {
            return false;
        }
        let id = row.get("id").and_then(Value::as_u64).unwrap_or(0);
        let run = job_run(&text(row, "html_url"));
        let suite = row.pointer("/check_suite/id").and_then(Value::as_u64);
        self.jobs.iter().any(|(of, job, name)| {
            *job == id.to_string()
                || (run.map(|run| run.to_string()).as_ref() == Some(of)
                    && *name == text(row, "name"))
        }) || run.map_or_else(
            || suite.is_some_and(|suite| self.discarded_suites.contains(&suite)),
            |run| self.discarded.contains(&run),
        )
    }
}

fn app(row: &Value) -> Option<u64> {
    row.pointer("/app/id").and_then(Value::as_u64)
}

/// The workflow run of a job, from the page GitHub gives its check run:
/// `…/actions/runs/<run>/job/<job>`.
fn job_run(url: &str) -> Option<u64> {
    let (run, _) = url.split_once("/actions/runs/")?.1.split_once("/job/")?;
    run.parse().ok()
}

/// The check runs of `rows` that no judged workflow run accounts for, as
/// checks: other apps' ones, and those a token of Actions made. None has an
/// id a job retry takes.
#[must_use]
pub fn other_checks(rows: &[Value], runs: &JudgedRuns) -> Vec<Check> {
    rows.iter()
        .filter(|row| !runs.covers(row))
        .map(|row| {
            let slug = row.pointer("/app/slug").and_then(Value::as_str);
            let mut check = job_check(slug.unwrap_or("check"), row, &[]);
            check.job = format!("check-{}", check.job);
            check.producer = app(row).map_or(Producer::Unknown, Producer::App);
            check
        })
        .collect()
}

/// Whether a check comes from outside GitHub Actions: only such a one may
/// stop holding a wait.
fn external(check: &Check) -> bool {
    matches!(check.producer, Producer::App(app) if app != ACTIONS_APP)
        || check.producer == Producer::Unknown
}

/// The external checks still running whose context no requirement names.
pub fn unnamed<'a>(checks: &'a mut [Check], required: &[RequiredCheck]) -> Vec<&'a mut Check> {
    checks
        .iter_mut()
        .filter(|check| {
            check.running() && external(check) && !required.iter().any(|rule| rule.names(check))
        })
        .collect()
}

impl GitHubRunForge<'_> {
    /// The status checks `branch` requires, by classic protection and by
    /// rulesets. An account refused the protection route reads the branch's
    /// own summary of it.
    pub(super) async fn required_checks(
        &self,
        repository: &GitHubRepositoryRef,
        branch: &str,
    ) -> Result<BranchRequired, Failure> {
        const CLASSIC: &str = "required_status_checks";
        let unusable = |route: &str| {
            failure(
                FailureKind::Other,
                format!("{route}: a required check can't be read"),
            )
        };
        let branch = ref_path(branch);
        let mut required = BranchRequired::default();
        let classic = route(
            repository,
            &format!("branches/{branch}/protection/{CLASSIC}"),
        );
        let (status, value) = self.exchange(Method::Get, &classic, None).await?;
        let none = ["Branch not protected", "Required status checks not enabled"];
        if status != 404 || !none.contains(&text(&value, "message").as_str()) {
            match success(status, value, &classic) {
                Ok(value) => {
                    required.checks =
                        classic_checks(Some(&value)).ok_or_else(|| unusable(&classic))?;
                }
                Err(error) if refused(&error) => {
                    required.refused = true;
                    let summary = route(repository, &format!("branches/{branch}"));
                    match self.get(&summary).await {
                        Ok(value) => {
                            let rows = value.pointer(&format!("/protection/{CLASSIC}"));
                            required.checks =
                                classic_checks(rows).ok_or_else(|| unusable(&summary))?;
                        }
                        Err(error) if refused(&error) => {}
                        Err(error) => return Err(error),
                    }
                }
                Err(error) => return Err(error),
            }
        }
        let rules = route(repository, &format!("rules/branches/{branch}"));
        match self.pages_complete(&rules, None).await {
            Ok(rows) => {
                for rule in rows.iter().filter(|rule| text(rule, "type") == CLASSIC) {
                    for check in ruleset_checks(rule).ok_or_else(|| unusable(&rules))? {
                        if !required.checks.contains(&check) {
                            required.checks.push(check);
                        }
                    }
                }
            }
            Err(error) if refused(&error) => required.refused = true,
            Err(error) => return Err(error),
        }
        Ok(required)
    }

    /// Name the app behind each commit status that a requirement bound to an
    /// app names: the status itself gives none, only its creator does. One
    /// that stays unnamed satisfies no such requirement.
    pub(super) async fn name_producers(
        &self,
        repository: &GitHubRepositoryRef,
        sha: &str,
        checks: &mut [Check],
        required: &[RequiredCheck],
    ) -> Result<(), Failure> {
        let bound = |check: &Check| {
            check.producer == Producer::Unknown
                && check.job.starts_with("status-")
                && required
                    .iter()
                    .any(|rule| rule.app.is_some() && rule.names(check))
        };
        if !checks.iter().any(bound) {
            return Ok(());
        }
        let query = "query($o:String!,$r:String!,$s:GitObjectID!){repository(owner:$o,name:$r){object(oid:$s){... on Commit{status{contexts{context state creator{__typename login}}}}}}}";
        let variables = json!({"o": repository.owner(), "r": repository.name(), "s": sha});
        let data = self.graphql(query, variables).await?;
        let contexts = data
            .pointer("/repository/object/status/contexts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for check in checks.iter_mut().filter(|check| bound(check)) {
            // A status posted since the check was read is not that check.
            let same = |row: &&Value| {
                let state = text(row, "state").to_lowercase();
                text(row, "context") == check.name
                    && status_check(&json!({"state": state})).state == check.state
            };
            let Some(creator) = contexts
                .iter()
                .find(same)
                .and_then(|row| row.get("creator"))
            else {
                continue;
            };
            if text(creator, "__typename") != "Bot" {
                continue;
            }
            let login = text(creator, "login");
            let slug = login.strip_suffix("[bot]").unwrap_or(&login);
            match self.get(&format!("/apps/{}", ref_path(slug))).await {
                Ok(answer) => {
                    let id = answer.get("id").and_then(Value::as_u64);
                    check.producer = id.map_or(Producer::Unknown, Producer::App);
                }
                Err(error) if refused(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Mark what `required` names, and each running check of another provider
    /// that is shown not to be required of the PR `number`. Where GitHub
    /// refused part of the protection, the check's own `isRequired` has to say
    /// so. The answer notes what could not be read.
    pub(super) async fn mark_optional(
        &self,
        (repository, number, sha): (&GitHubRepositoryRef, u64, &str),
        checks: &mut [Check],
        required: &BranchRequired,
    ) -> Vec<String> {
        mark_required(checks, &required.checks);
        let open = unnamed(checks, &required.checks);
        if !required.refused {
            for check in open {
                check.optional = Optional::Proven;
            }
            return Vec::new();
        }
        if open.is_empty() {
            return Vec::new();
        }
        let answers = match self.is_required(repository, number, sha).await {
            Ok(answers) => answers,
            Err(error) => {
                return vec![format!(
                    "whether a pending check is required could not be read: {error}"
                )];
            }
        };
        // A status's context is never taken for a check run's name.
        let key = |check: &Check| {
            if check.job.starts_with("status-") {
                check.name.clone()
            } else {
                check.job.clone()
            }
        };
        for check in open {
            match answers.get(&key(check)) {
                Some(true) => check.required = true,
                Some(false) => check.optional = Optional::Ordinary,
                None => {}
            }
        }
        Vec::new()
    }

    /// Whether GitHub requires each check at `sha` of the PR `number`, by a
    /// check run's `check-<id>` or a status's context.
    async fn is_required(
        &self,
        repository: &GitHubRepositoryRef,
        number: u64,
        sha: &str,
    ) -> Result<BTreeMap<String, bool>, Failure> {
        let query = "query($o:String!,$r:String!,$s:GitObjectID!,$n:Int!,$c:String){repository(owner:$o,name:$r){object(oid:$s){... on Commit{statusCheckRollup{contexts(first:100,after:$c){pageInfo{hasNextPage endCursor} nodes{... on CheckRun{databaseId isRequired(pullRequestNumber:$n)} ... on StatusContext{context isRequired(pullRequestNumber:$n)}}}}}}}}";
        let mut answers = BTreeMap::new();
        let mut cursor = Value::Null;
        for _ in 0..PAGES {
            let variables = json!({"o": repository.owner(), "r": repository.name(), "s": sha,
                "n": number, "c": cursor});
            let data = self.graphql(query, variables).await?;
            let contexts = data
                .pointer("/repository/object/statusCheckRollup/contexts")
                .ok_or_else(|| failure(FailureKind::Other, "the commit names no checks"))?;
            for row in contexts
                .get("nodes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let name = row
                    .get("databaseId")
                    .and_then(Value::as_u64)
                    .map_or_else(|| text(row, "context"), |id| format!("check-{id}"));
                if let Some(required) = row.get("isRequired").and_then(Value::as_bool) {
                    answers.insert(name, required);
                }
            }
            if contexts.pointer("/pageInfo/hasNextPage") != Some(&Value::Bool(true)) {
                break;
            }
            cursor = contexts["pageInfo"]["endCursor"].clone();
        }
        Ok(answers)
    }
}
