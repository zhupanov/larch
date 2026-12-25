//! The checks of every GitHub app at a commit, and what a branch requires of
//! them, each by its producer (#9770).

use super::{
    GitHubRunForge, Method, PAGES, failure, job_check, ref_path, route, status_check, success,
    text, workflow_runs::RunChecks,
};
use larch_core::{
    GitHubRepositoryRef,
    implement_epic::{
        ci::{Check, Optional, Producer, RequiredCheck, mark_required},
        ci_absence::Unshown,
        forge::{Failure, FailureKind},
    },
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// GitHub Actions' app id on github.com.
pub const ACTIONS_APP: u64 = 15_368;

/// What GitHub answers a protection or rules read of a private repository
/// whose plan has neither: nothing is required there.
const NOT_OFFERED: &str = "Upgrade to GitHub";

/// Whether a failed read is GitHub's refusal, not a read to ask again.
pub(super) const fn refused(error: &Failure) -> bool {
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

/// Classic protection's required checks from the `required_status_checks` of
/// a protection or of a branch's summary: absent or null, it requires none;
/// else as [`status_checks`].
#[must_use]
pub fn classic_checks(value: Option<&Value>) -> Option<Vec<RequiredCheck>> {
    value
        .filter(|value| !value.is_null())
        .map_or_else(|| Some(Vec::new()), status_checks)
}

/// The required checks of a `required_status_checks` object: the `checks`,
/// and each of the older `contexts` they leave out, which any producer
/// answers. `None` as in [`required_rows`], and where it holds neither list.
#[must_use]
pub fn status_checks(value: &Value) -> Option<Vec<RequiredCheck>> {
    let list = |key: &str| value.get(key).filter(|rows| !rows.is_null());
    let (checks, contexts) = (list("checks"), list("contexts"));
    checks.or(contexts)?;
    let mut required = match checks {
        None => Vec::new(),
        Some(rows) => required_rows(rows, "app_id")?,
    };
    if let Some(contexts) = contexts {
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

/// The required checks a branch's own `summary` shows: none where it says the
/// branch is not protected. `None` where it doesn't say, or shows no
/// `protection` of a protected one.
#[must_use]
pub fn summary_checks(summary: &Value) -> Option<Vec<RequiredCheck>> {
    if !summary.get("protected")?.as_bool()? {
        return Some(Vec::new());
    }
    let protection = summary.get("protection")?.as_object()?;
    classic_checks(protection.get("required_status_checks"))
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
    /// The files of the workflows a ruleset requires.
    pub workflows: Vec<String>,
    /// GitHub refused a route that says it, so more may be required.
    pub refused: bool,
    /// The protection, or the branch's own summary of it, and the rules were
    /// all read: what `checks` leaves out is shown not to be required.
    pub outlined: bool,
}

impl BranchRequired {
    /// The required workflows with no run among the files `ran`, as checks no
    /// result answers.
    #[must_use]
    pub fn workflows_without(&self, ran: &BTreeSet<String>) -> Vec<RequiredCheck> {
        let runs = |path: &str| {
            let of = |file: &String| {
                let before = file.strip_suffix(path);
                before.is_some_and(|before| before.is_empty() || before.ends_with('/'))
            };
            ran.iter().any(of)
        };
        let missing = self.workflows.iter().filter(|path| !runs(path));
        missing
            .map(|path| RequiredCheck {
                context: format!("workflow {path}"),
                app: None,
            })
            .collect()
    }

    /// What this read of what `branch` requires could not show.
    #[must_use]
    pub fn unshown(&self, branch: &str) -> Unshown {
        let unread = || format!("what checks {branch} requires can't be read");
        let refused = || format!("the whole protection of {branch} can't be read");
        Unshown {
            unread: (!self.outlined).then(unread),
            refused: self.refused.then(refused),
        }
    }
}

/// The workflow runs a commit's check runs are told apart by.
#[derive(Clone, Debug, Default)]
pub struct JudgedRuns {
    /// The run and check suite ids of the runs not judged.
    pub discarded: BTreeSet<u64>,
    pub discarded_suites: BTreeSet<u64>,
    /// The ids of the judged runs, whose jobs were read whole, and of the
    /// jobs.
    pub runs: BTreeSet<u64>,
    pub jobs: BTreeSet<String>,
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
        self.runs
            .extend(group.run.get("id").and_then(Value::as_u64));
        let jobs = group.checks.iter();
        let jobs = jobs.filter(|check| check.producer != Producer::Run);
        self.jobs.extend(jobs.map(|job| job.job.clone()));
    }

    /// Whether the check run `row` is an Actions execution that the judged
    /// runs account for, or a discarded run's: by the run its job URL names,
    /// whatever its attempt, else by its own id or its check suite. One that
    /// names no app is told the same way; one of another app never is.
    fn covers(&self, row: &Value) -> bool {
        if app(row).is_some_and(|app| app != ACTIONS_APP) {
            return false;
        }
        let id = row.get("id").and_then(Value::as_u64).unwrap_or(0);
        let suite = row.pointer("/check_suite/id").and_then(Value::as_u64);
        self.jobs.contains(&id.to_string())
            || job_run(&text(row, "html_url")).map_or_else(
                || suite.is_some_and(|suite| self.discarded_suites.contains(&suite)),
                |run| self.runs.contains(&run) || self.discarded.contains(&run),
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

/// The external checks still running that no requirement can take: those of
/// a known app that none takes, and those of an unknown producer whose
/// context none names.
pub fn unnamed<'a>(checks: &'a mut [Check], required: &[RequiredCheck]) -> Vec<&'a mut Check> {
    let claims = |rule: &RequiredCheck, check: &Check| {
        rule.takes(check) || (check.producer == Producer::Unknown && rule.names(check))
    };
    checks
        .iter_mut()
        .filter(|check| {
            check.running() && external(check) && !required.iter().any(|rule| claims(rule, check))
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
        let mut required = BranchRequired {
            outlined: true,
            ..BranchRequired::default()
        };
        let classic = route(
            repository,
            &format!("branches/{branch}/protection/{CLASSIC}"),
        );
        let (status, value) = self.exchange(Method::Get, &classic, None).await?;
        let none = ["Branch not protected", "Required status checks not enabled"];
        let message = text(&value, "message");
        let none = (status == 404 && none.contains(&message.as_str()))
            || (status == 403 && message.starts_with(NOT_OFFERED));
        if !none {
            match success(status, value, &classic) {
                Ok(value) => {
                    required.checks = status_checks(&value).ok_or_else(|| unusable(&classic))?;
                }
                Err(error) if refused(&error) => {
                    required.refused = true;
                    let summary = route(repository, &format!("branches/{branch}"));
                    match self.get(&summary).await {
                        Ok(value) => {
                            required.checks =
                                summary_checks(&value).ok_or_else(|| unusable(&summary))?;
                        }
                        Err(error) if refused(&error) => required.outlined = false,
                        Err(error) => return Err(error),
                    }
                }
                Err(error) => return Err(error),
            }
        }
        let rules = route(repository, &format!("rules/branches/{branch}"));
        match self.pages_complete(&rules, None).await {
            Ok(rows) => {
                if rows.iter().any(|rule| text(rule, "type").is_empty()) {
                    return Err(unusable(&rules));
                }
                for rule in rows.iter().filter(|rule| text(rule, "type") == "workflows") {
                    let listed = rule.pointer("/parameters/workflows");
                    let listed = listed.and_then(Value::as_array);
                    for workflow in listed.ok_or_else(|| unusable(&rules))? {
                        let path = text(workflow, "path");
                        if path.is_empty() {
                            return Err(unusable(&rules));
                        }
                        required.workflows.push(path);
                    }
                }
                for rule in rows.iter().filter(|rule| text(rule, "type") == CLASSIC) {
                    for check in ruleset_checks(rule).ok_or_else(|| unusable(&rules))? {
                        if !required.checks.contains(&check) {
                            required.checks.push(check);
                        }
                    }
                }
            }
            Err(error) if error.detail.contains(NOT_OFFERED) => {}
            Err(error) if refused(&error) => {
                required.refused = true;
                required.outlined = false;
            }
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
        for check in open {
            match answers.get(&check.job) {
                Some(true) => check.required = true,
                Some(false) => check.optional = Optional::Ordinary,
                None => {}
            }
        }
        Vec::new()
    }

    /// Whether GitHub requires each check at `sha` of the PR `number`, by the
    /// check's id: a check run's `check-<id>` or a status's `status-<context>`.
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
                let job = row.get("databaseId").and_then(Value::as_u64).map_or_else(
                    || format!("status-{}", text(row, "context")),
                    |id| format!("check-{id}"),
                );
                if let Some(required) = row.get("isRequired").and_then(Value::as_bool) {
                    answers.insert(job, required);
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
