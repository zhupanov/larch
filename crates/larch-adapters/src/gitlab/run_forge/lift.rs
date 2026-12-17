//! The GitLab-only primitives of the approval lift (#9198): read and write
//! one approval field, list auto-merging MRs, cancel and set auto-merge, and
//! save an MR's title. A refused write's status decides its kind: 401 and
//! 403 are denied, 405 and 406 rejected, anything else unclear.

use super::{GitLabRunForge, failure, issue_parts, other};
use larch_core::implement_epic::{
    forge::{
        ApprovalLift, ApprovalSetting, AutoMerge, ChangeState, Failure, FailureKind, RunFuture,
    },
    parse_utc,
};
use reqwest::Method;
use serde_json::{Value, json};

/// The auto-merge strategy recorded when GitLab names none.
const STRATEGY: &str = "merge_when_pipeline_succeeds";

/// Answer fields that change with approvals, never a person's setting.
const VOLATILE: [&str; 4] = [
    "approved",
    "approved_by",
    "eligible_approvers",
    "updated_at",
];

/// A refused write's failure, its kind from the status.
#[must_use]
pub fn status_failure(code: u16, what: &str) -> Failure {
    let kind = match code {
        401 | 403 => FailureKind::Denied,
        405 | 406 => FailureKind::Rejected,
        404 => FailureKind::NotFound,
        _ => FailureKind::Other,
    };
    Failure::new(kind, format!("{what} answered {code}"))
}

/// A setting's other fields, as one canonical text, so a restore sees what a
/// person changed meanwhile.
fn rest_of(row: &Value, field: &str) -> String {
    let mut row = row.clone();
    if let Some(map) = row.as_object_mut() {
        map.remove(field);
        for key in VOLATILE {
            map.remove(key);
        }
    }
    row.to_string()
}

fn name_of(row: &Value) -> Result<&str, Failure> {
    row.get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| other("an approval setting has no name"))
}

fn required(row: &Value) -> Result<u64, Failure> {
    row.get("approvals_required")
        .and_then(Value::as_u64)
        .ok_or_else(|| other("an approval rule has no approvals_required"))
}

fn flag(row: &Value, key: &str) -> bool {
    row.get(key).and_then(Value::as_bool) == Some(true)
}

/// An MR row as the lift reads it; `None` when its state or a field it
/// needs is missing.
#[must_use]
pub fn auto_merge_row(row: &Value) -> Option<AutoMerge> {
    let state = match row.get("state")?.as_str()? {
        "opened" => ChangeState::Open,
        "merged" => ChangeState::Merged,
        "closed" | "locked" => ChangeState::Closed,
        _ => return None,
    };
    Some(AutoMerge {
        iid: row.get("iid")?.as_u64()?,
        state,
        target: row.get("target_branch")?.as_str()?.to_owned(),
        head: row.get("sha")?.as_str()?.to_owned(),
        set: flag(row, "merge_when_pipeline_succeeds"),
        merge_user: row
            .get("merge_user")
            .and_then(|user| user.get("username"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        strategy: STRATEGY.to_owned(),
        squash: flag(row, "squash"),
        should_remove_source_branch: flag(row, "should_remove_source_branch"),
        force_remove_source_branch: flag(row, "force_remove_source_branch"),
    })
}

/// The iids of `rows` merged from `from` to `to`, Unix seconds, `own` left
/// out.
#[must_use]
pub fn merged_in(rows: &[Value], own: u64, from: u64, to: u64) -> Vec<u64> {
    rows.iter()
        .filter_map(|row| {
            let iid = row.get("iid")?.as_u64()?;
            let at = parse_utc(row.get("merged_at")?.as_str()?)?;
            let at = u64::try_from(at).ok()?;
            (iid != own && (from..=to).contains(&at)).then_some(iid)
        })
        .collect()
}

impl GitLabRunForge<'_> {
    /// Send one lift write; a refusal's kind comes from its status.
    async fn lift_write(
        &self,
        method: Method,
        segments: &[&str],
        body: Value,
    ) -> Result<(), Failure> {
        let response = self
            .client
            .write(method, segments, Some(body), self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        if response.status.is_success() {
            Ok(())
        } else {
            Err(status_failure(
                response.status.as_u16(),
                segments.last().copied().unwrap_or_default(),
            ))
        }
    }

    async fn lift_project_key(&self, change: &str) -> Result<(String, u64), Failure> {
        let (path, _) = issue_parts(change)?;
        let project = self.value(&["projects", path.as_str()]).await?;
        let id = project
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| other("the project has no id"))?;
        let host = self.client.origin.host_str().unwrap_or_default().to_owned();
        Ok((host, id))
    }

    async fn lift_settings(&self, change: &str) -> Result<Vec<ApprovalSetting>, Failure> {
        let (path, iid) = issue_parts(change)?;
        let (path, iid) = (path.as_str().to_owned(), iid.to_string());
        let mut settings = Vec::new();
        let setting = |name: String, value: String, lifted: &str| ApprovalSetting {
            name,
            value,
            lifted: lifted.to_owned(),
            rest: String::new(),
            branches: Vec::new(),
            mr_rule: false,
            satisfied: false,
        };
        for row in self.rows(&["projects", &path, "approval_rules"]).await? {
            let mut rule = setting(
                format!("rule {}", name_of(&row)?),
                required(&row)?.to_string(),
                "0",
            );
            rule.rest = rest_of(&row, "approvals_required");
            rule.branches = row
                .get("protected_branches")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|branch| branch.get("name").and_then(Value::as_str))
                .map(str::to_owned)
                .collect();
            settings.push(rule);
        }
        for row in self
            .rows(&["projects", &path, "protected_branches"])
            .await?
        {
            if let Some(owners) = row
                .get("code_owner_approval_required")
                .and_then(Value::as_bool)
            {
                let branch = name_of(&row)?.to_owned();
                let mut protection = setting(
                    format!("code owners on {branch}"),
                    owners.to_string(),
                    "false",
                );
                protection.rest = rest_of(&row, "code_owner_approval_required");
                protection.branches = vec![branch];
                settings.push(protection);
            }
        }
        match self.value(&["projects", &path, "approvals"]).await {
            Ok(approvals) => {
                if let Some(count) = approvals
                    .get("approvals_before_merge")
                    .and_then(Value::as_u64)
                {
                    settings.push(setting(
                        "approvals before merge".to_owned(),
                        count.to_string(),
                        "0",
                    ));
                }
            }
            Err(failure) if failure.kind == FailureKind::NotFound => {}
            Err(failure) => return Err(failure),
        }
        let mr = ["projects", path.as_str(), "merge_requests", iid.as_str()];
        let state = self.value(&[&mr[..], &["approval_state"]].concat()).await?;
        let approved = |name: &str| {
            state
                .get("rules")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|rule| {
                    rule.get("name").and_then(Value::as_str) == Some(name) && flag(rule, "approved")
                })
        };
        for row in self.rows(&[&mr[..], &["approval_rules"]].concat()).await? {
            let name = name_of(&row)?;
            let mut rule = setting(format!("MR rule {name}"), required(&row)?.to_string(), "0");
            rule.rest = rest_of(&row, "approvals_required");
            rule.mr_rule = true;
            rule.satisfied = approved(name);
            settings.push(rule);
        }
        Ok(settings)
    }

    /// The id of the approval rule `name` at `segments`.
    async fn rule_id(&self, segments: &[&str], name: &str) -> Result<String, Failure> {
        self.rows(segments)
            .await?
            .iter()
            .find(|row| row.get("name").and_then(Value::as_str) == Some(name))
            .and_then(|row| row.get("id").and_then(Value::as_u64))
            .map(|id| id.to_string())
            .ok_or_else(|| Failure::new(FailureKind::NotFound, format!("rule {name}")))
    }

    async fn lift_write_setting(
        &self,
        change: &str,
        name: &str,
        value: &str,
    ) -> Result<(), Failure> {
        let (path, iid) = issue_parts(change)?;
        let (path, iid) = (path.as_str().to_owned(), iid.to_string());
        let count = || {
            value
                .parse::<u64>()
                .map_err(|_| other(format!("{value} is no approval count")))
        };
        if let Some(rule) = name.strip_prefix("MR rule ") {
            let rules = ["projects", &path, "merge_requests", &iid, "approval_rules"];
            let id = self.rule_id(&rules, rule).await?;
            let at = [&rules[..], &[id.as_str()]].concat();
            self.lift_write(Method::PUT, &at, json!({ "approvals_required": count()? }))
                .await
        } else if let Some(rule) = name.strip_prefix("rule ") {
            let rules = ["projects", &path, "approval_rules"];
            let id = self.rule_id(&rules, rule).await?;
            let at = [&rules[..], &[id.as_str()]].concat();
            self.lift_write(Method::PUT, &at, json!({ "approvals_required": count()? }))
                .await
        } else if let Some(branch) = name.strip_prefix("code owners on ") {
            let at = ["projects", &path, "protected_branches", branch];
            let on = value == "true";
            self.lift_write(
                Method::PATCH,
                &at,
                json!({ "code_owner_approval_required": on }),
            )
            .await
        } else if name == "approvals before merge" {
            let at = ["projects", &path, "approvals"];
            self.lift_write(
                Method::POST,
                &at,
                json!({ "approvals_before_merge": count()? }),
            )
            .await
        } else {
            Err(other(format!("{name} is no GitLab approval setting")))
        }
    }

    async fn lift_auto_merging(&self, change: &str) -> Result<Vec<AutoMerge>, Failure> {
        let (path, own) = issue_parts(change)?;
        let rows: Vec<Value> = self
            .client
            .get_paged(
                &["projects", path.as_str(), "merge_requests"],
                &[("state", "opened")],
                self.cancellation,
            )
            .await
            .map_err(|error| failure(&error))?;
        Ok(rows
            .iter()
            .filter_map(auto_merge_row)
            .filter(|mr| mr.set && mr.iid != own)
            .collect())
    }

    async fn lift_merged_between(
        &self,
        change: &str,
        from: u64,
        to: u64,
    ) -> Result<Vec<u64>, Failure> {
        let (path, own) = issue_parts(change)?;
        let after = i64::try_from(from)
            .ok()
            .and_then(|seconds| jiff::Timestamp::from_second(seconds).ok())
            .ok_or_else(|| other("the window's start is no time"))?
            .to_string();
        let rows: Vec<Value> = self
            .client
            .get_paged(
                &["projects", path.as_str(), "merge_requests"],
                &[("state", "merged"), ("updated_after", after.as_str())],
                self.cancellation,
            )
            .await
            .map_err(|error| failure(&error))?;
        Ok(merged_in(&rows, own, from, to))
    }

    async fn lift_read_mr(&self, change: &str, iid: u64) -> Result<Value, Failure> {
        let (path, _) = issue_parts(change)?;
        let iid = iid.to_string();
        self.value(&["projects", path.as_str(), "merge_requests", &iid])
            .await
    }

    async fn lift_read_auto_merge(&self, change: &str, iid: u64) -> Result<AutoMerge, Failure> {
        let row = self.lift_read_mr(change, iid).await?;
        auto_merge_row(&row).ok_or_else(|| other(format!("!{iid} shows no state")))
    }

    async fn lift_mr_write(
        &self,
        change: &str,
        iid: u64,
        tail: &[&str],
        method: Method,
        body: Value,
    ) -> Result<(), Failure> {
        let (path, _) = issue_parts(change)?;
        let iid = iid.to_string();
        let at = [
            &["projects", path.as_str(), "merge_requests", iid.as_str()][..],
            tail,
        ]
        .concat();
        self.lift_write(method, &at, body).await
    }

    async fn lift_save_title(&self, change: &str, iid: u64) -> Result<(), Failure> {
        let row = self.lift_read_mr(change, iid).await?;
        let title = row
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| other(format!("!{iid} has no title")))?
            .to_owned();
        self.lift_mr_write(change, iid, &[], Method::PUT, json!({ "title": title }))
            .await
    }
}

impl ApprovalLift for GitLabRunForge<'_> {
    fn project_key<'a>(&'a self, change: &'a str) -> RunFuture<'a, (String, u64)> {
        Box::pin(self.lift_project_key(change))
    }

    fn approval_settings<'a>(&'a self, change: &'a str) -> RunFuture<'a, Vec<ApprovalSetting>> {
        Box::pin(self.lift_settings(change))
    }

    fn write_approval<'a>(
        &'a self,
        change: &'a str,
        name: &'a str,
        value: &'a str,
    ) -> RunFuture<'a, ()> {
        Box::pin(self.lift_write_setting(change, name, value))
    }

    fn auto_merging<'a>(&'a self, change: &'a str) -> RunFuture<'a, Vec<AutoMerge>> {
        Box::pin(self.lift_auto_merging(change))
    }

    fn read_auto_merge<'a>(&'a self, change: &'a str, iid: u64) -> RunFuture<'a, AutoMerge> {
        Box::pin(self.lift_read_auto_merge(change, iid))
    }

    fn cancel_auto_merge<'a>(&'a self, change: &'a str, iid: u64) -> RunFuture<'a, ()> {
        Box::pin(self.lift_mr_write(
            change,
            iid,
            &["cancel_merge_when_pipeline_succeeds"],
            Method::POST,
            json!({}),
        ))
    }

    fn set_auto_merge<'a>(&'a self, change: &'a str, paused: &'a AutoMerge) -> RunFuture<'a, ()> {
        Box::pin(self.lift_mr_write(
            change,
            paused.iid,
            &["merge"],
            Method::PUT,
            json!({
                "sha": paused.head,
                "merge_when_pipeline_succeeds": true,
                "squash": paused.squash,
                "should_remove_source_branch": paused.should_remove_source_branch,
            }),
        ))
    }

    fn save_title<'a>(&'a self, change: &'a str, iid: u64) -> RunFuture<'a, ()> {
        Box::pin(self.lift_save_title(change, iid))
    }

    fn merged_between<'a>(
        &'a self,
        change: &'a str,
        from: u64,
        to: u64,
    ) -> RunFuture<'a, Vec<u64>> {
        Box::pin(self.lift_merged_between(change, from, to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_s_status_decides_its_kind() {
        assert_eq!(status_failure(403, "merge").kind, FailureKind::Denied);
        assert_eq!(status_failure(401, "merge").kind, FailureKind::Denied);
        assert_eq!(status_failure(406, "merge").kind, FailureKind::Rejected);
        assert_eq!(status_failure(405, "merge").kind, FailureKind::Rejected);
        assert_eq!(status_failure(502, "merge").kind, FailureKind::Other);
    }

    #[test]
    fn an_mr_row_reads_its_auto_merge_and_options() {
        let row = json!({"iid": 13, "state": "opened", "target_branch": "main",
            "sha": "abc", "merge_when_pipeline_succeeds": true,
            "merge_user": {"username": "bob"}, "squash": true,
            "should_remove_source_branch": null, "force_remove_source_branch": true});
        let mr = auto_merge_row(&row).expect("row");
        assert_eq!(
            (mr.iid, mr.state, mr.set, mr.merge_user.as_str()),
            (13, ChangeState::Open, true, "bob")
        );
        assert!(mr.squash && !mr.should_remove_source_branch && mr.force_remove_source_branch);
        assert_eq!(auto_merge_row(&json!({"iid": 13, "state": "?"})), None);
    }

    #[test]
    fn merged_in_lists_other_mrs_merged_in_the_window() {
        let rows = json!([
            {"iid": 12, "merged_at": "2027-01-15T08:00:05Z"},
            {"iid": 16, "merged_at": "2027-01-15T08:00:05Z"},
            {"iid": 17, "merged_at": "2027-01-15T09:00:00Z"},
            {"iid": 18}
        ]);
        let from = 1_800_000_000;
        let rows = rows.as_array().expect("rows");
        assert_eq!(merged_in(rows, 12, from, from + 30), vec![16]);
    }

    #[test]
    fn a_setting_s_rest_leaves_out_its_field_and_approvals() {
        let row = json!({"id": 1, "name": "r", "approvals_required": 2,
            "approved": true, "users": [{"id": 4}]});
        assert_eq!(
            rest_of(&row, "approvals_required"),
            r#"{"id":1,"name":"r","users":[{"id":4}]}"#
        );
    }
}
