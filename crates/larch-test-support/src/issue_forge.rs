//! A stateful issue tracker served as a loopback GitHub or GitLab, for
//! `/issue` filing tests on both forges.
//!
//! [`IssueTracker`] is one in-memory project: its issues, the labels it
//! defines, and the blocking links between its issues. [`serve_github`] and
//! [`serve_gitlab`] answer the REST and GraphQL requests larch's adapters send
//! to create, read, list, close, and link issues, in the shapes each forge's
//! API documentation gives. GitHub also answers native sub-issue, repository,
//! and issue-search reads; its search returns every issue, a valid recall
//! superset the caller must filter. GitHub serves repository `o/r`; GitLab serves
//! project `g/p` on `gitlab.example.com`, in group `g`, and also creates a
//! group epic there, numbered with the issues.

use crate::{HttpResponse, HttpResponseBuilder, IssueServiceStub, StubRequest};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, Mutex},
};

/// The authenticated GitHub login and GitLab username.
pub const TRACKER_USER: &str = "octocat";
/// The authenticated GitLab user's id.
pub const TRACKER_USER_ID: u64 = 9;

/// One issue the tracker holds.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TrackedIssue {
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
    pub open: bool,
    /// Issues that block this one.
    pub blocked_by: Vec<u64>,
    /// GitLab: the bodies of the notes posted on this issue, oldest first.
    pub notes: Vec<String>,
    /// GitLab: whether the issue is confidential.
    pub confidential: bool,
    /// GitLab: serve this item as a group epic work item.
    pub epic: bool,
    /// GitLab: the item's status, for an item that has the status widget.
    pub status: Option<String>,
    /// GitHub: the issue this one is a native sub-issue of.
    pub parent: Option<u64>,
}

impl TrackedIssue {
    /// An open issue with `title` and nothing else.
    #[must_use]
    pub fn open(title: &str) -> Self {
        Self {
            title: title.to_owned(),
            open: true,
            ..Self::default()
        }
    }
}

/// One project's issues and how its forge behaves.
#[derive(Clone, Debug, Default)]
pub struct IssueTracker {
    pub issues: BTreeMap<u64, TrackedIssue>,
    /// The labels the project defines.
    pub labels: Vec<String>,
    /// Create issues without the requested assignees, so the read-back fails.
    pub drop_assignees: bool,
    /// GitLab: whether the project's group lets issues block one another.
    pub blocking_links: bool,
    /// GitLab: answer like GitLab 18.1, whose schema lacks `availableFeatures`.
    pub before_18_3: bool,
    /// GitHub: the repository's default branch, `main` when empty.
    pub default_branch: String,
}

impl IssueTracker {
    /// A tracker with blocking links and `issues` open issues numbered from 1.
    #[must_use]
    pub fn with_open_issues(issues: u64) -> Self {
        Self {
            issues: (1..=issues)
                .map(|number| (number, TrackedIssue::open(&format!("Existing {number}"))))
                .collect(),
            labels: vec!["bug".to_owned()],
            blocking_links: true,
            ..Self::default()
        }
    }

    fn create(&mut self, title: &str, body: &str, labels: Vec<String>, assignee: bool) -> u64 {
        let number = self.issues.keys().max().copied().unwrap_or_default() + 1;
        let assignees = if assignee && !self.drop_assignees {
            vec![TRACKER_USER.to_owned()]
        } else {
            Vec::new()
        };
        self.issues.insert(
            number,
            TrackedIssue {
                title: title.to_owned(),
                body: body.to_owned(),
                labels,
                assignees,
                open: true,
                blocked_by: Vec::new(),
                notes: Vec::new(),
                confidential: false,
                epic: false,
                status: None,
                parent: None,
            },
        );
        number
    }
}

/// A served tracker and the loopback stub answering for it.
pub struct ServedTracker {
    pub tracker: Arc<Mutex<IssueTracker>>,
    pub stub: IssueServiceStub,
}

impl ServedTracker {
    /// Return a copy of the tracker's current state.
    ///
    /// # Panics
    /// Panics when a handler panicked while holding the tracker.
    #[must_use]
    pub fn snapshot(&self) -> IssueTracker {
        self.tracker.lock().expect("tracker").clone()
    }
}

fn serve(
    tracker: IssueTracker,
    handle: fn(&mut IssueTracker, &StubRequest) -> HttpResponse,
) -> io::Result<ServedTracker> {
    let tracker = Arc::new(Mutex::new(tracker));
    let served = Arc::clone(&tracker);
    let stub = IssueServiceStub::start_with_handler(move |request| {
        let mut tracker = served.lock().expect("tracker");
        handle(&mut tracker, request)
    })?;
    Ok(ServedTracker { tracker, stub })
}

/// Serve `tracker` as GitHub repository `o/r`.
///
/// # Errors
/// Returns the loopback bind error.
pub fn serve_github(tracker: IssueTracker) -> io::Result<ServedTracker> {
    serve(tracker, github_handle)
}

/// Serve `tracker` as GitLab project `g/p`.
///
/// # Errors
/// Returns the loopback bind error.
pub fn serve_gitlab(tracker: IssueTracker) -> io::Result<ServedTracker> {
    serve(tracker, gitlab_handle)
}

fn response(status: u16, body: &Value) -> HttpResponse {
    HttpResponseBuilder::new(status)
        .header("content-type", "application/json")
        .and_then(|builder| builder.body(body.to_string()).build())
        .expect("fixed response")
}

fn not_found() -> HttpResponse {
    response(404, &json!({ "message": "Not Found" }))
}

fn request_json(request: &StubRequest) -> Value {
    serde_json::from_slice(&request.body).unwrap_or(Value::Null)
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().map_or_else(Vec::new, |values| {
        values
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    })
}

// ------------------------------------------------------------------- GitHub

fn github_fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../larch-adapters/fixtures/github_issue.json"
    ))
    .expect("issue fixture")
}

const fn github_id(number: u64) -> u64 {
    number * 10
}

fn github_user(login: &str) -> Value {
    let mut user = github_fixture()["user"].clone();
    user["login"] = json!(login);
    user
}

fn github_issue(number: u64, issue: &TrackedIssue) -> Value {
    let mut value = github_fixture();
    let template = value["labels"][0].clone();
    value["id"] = json!(github_id(number));
    value["number"] = json!(number);
    value["html_url"] = json!(format!("https://github.com/o/r/issues/{number}"));
    value["title"] = json!(issue.title);
    value["body"] = json!(issue.body);
    value["state"] = json!(if issue.open { "open" } else { "closed" });
    value["labels"] = Value::Array(
        issue
            .labels
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let mut label = template.clone();
                label["id"] = json!(index + 1);
                label["name"] = json!(name);
                label
            })
            .collect(),
    );
    let assignees: Vec<Value> = issue
        .assignees
        .iter()
        .map(|login| github_user(login))
        .collect();
    value["assignee"] = assignees.first().cloned().unwrap_or(Value::Null);
    value["assignees"] = Value::Array(assignees);
    value
}

fn github_handle(tracker: &mut IssueTracker, request: &StubRequest) -> HttpResponse {
    let path = request.path.split('?').next().unwrap_or_default();
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    match (request.method.as_str(), segments.as_slice()) {
        ("GET", ["user"]) => response(200, &github_user(TRACKER_USER)),
        ("GET", ["repos", "o", "r"]) => response(
            200,
            &json!({
                "id": 1,
                "name": "r",
                "full_name": "o/r",
                "private": false,
                "html_url": "https://github.com/o/r",
                "url": "https://example.invalid/repos/o/r",
                "default_branch": if tracker.default_branch.is_empty() {
                    "main"
                } else {
                    tracker.default_branch.as_str()
                },
            }),
        ),
        ("GET", ["repos", "o", "r", "issues"]) => {
            let state = request
                .path
                .split_once('?')
                .and_then(|(_, query)| {
                    query
                        .split('&')
                        .find_map(|pair| pair.strip_prefix("state="))
                })
                .unwrap_or("open");
            let issues: Vec<Value> = tracker
                .issues
                .iter()
                .rev()
                .filter(|(_, issue)| match state {
                    "all" => true,
                    "closed" => !issue.open,
                    _ => issue.open,
                })
                .map(|(number, issue)| github_issue(*number, issue))
                .collect();
            response(200, &Value::Array(issues))
        }
        ("GET", ["search", "issues"]) => {
            let items: Vec<Value> = tracker
                .issues
                .iter()
                .map(|(number, issue)| github_issue(*number, issue))
                .collect();
            response(
                200,
                &json!({
                    "total_count": items.len(),
                    "incomplete_results": false,
                    "items": items,
                }),
            )
        }
        ("GET", ["repos", "o", "r", "labels"]) => {
            let template = github_fixture()["labels"][0].clone();
            let labels: Vec<Value> = tracker
                .labels
                .iter()
                .enumerate()
                .map(|(index, name)| {
                    let mut label = template.clone();
                    label["id"] = json!(index + 1);
                    label["name"] = json!(name);
                    label
                })
                .collect();
            response(200, &Value::Array(labels))
        }
        ("POST", ["repos", "o", "r", "issues"]) => {
            let body = request_json(request);
            let number = tracker.create(
                body["title"].as_str().unwrap_or_default(),
                body["body"].as_str().unwrap_or_default(),
                strings(&body["labels"]),
                !strings(&body["assignees"]).is_empty(),
            );
            response(201, &github_issue(number, &tracker.issues[&number]))
        }
        (method, ["repos", "o", "r", "issues", number, rest @ ..]) => {
            let known = number
                .parse::<u64>()
                .ok()
                .filter(|n| tracker.issues.contains_key(n));
            known.map_or_else(not_found, |number| {
                github_issue_route(tracker, method, number, rest, request)
            })
        }
        _ => not_found(),
    }
}

fn github_issue_route(
    tracker: &mut IssueTracker,
    method: &str,
    number: u64,
    rest: &[&str],
    request: &StubRequest,
) -> HttpResponse {
    let reference = |tracker: &IssueTracker, blocker: u64| {
        json!({
            "number": blocker,
            "id": github_id(blocker),
            "state": if tracker.issues.get(&blocker).is_none_or(|issue| issue.open) { "open" } else { "closed" },
        })
    };
    match (method, rest) {
        ("GET", []) => response(200, &github_issue(number, &tracker.issues[&number])),
        ("PATCH", []) => {
            let issue = tracker.issues.get_mut(&number).expect("issue");
            if request_json(request)["state"] == "closed" {
                issue.open = false;
            }
            response(200, &github_issue(number, issue))
        }
        ("GET", ["comments"]) => response(200, &json!([])),
        ("GET", ["sub_issues"]) => {
            let children: Vec<Value> = tracker
                .issues
                .iter()
                .filter(|(_, issue)| issue.parent == Some(number))
                .map(|(child, _)| reference(tracker, *child))
                .collect();
            response(200, &Value::Array(children))
        }
        ("POST", ["sub_issues"]) => {
            let id = request_json(request)["sub_issue_id"]
                .as_u64()
                .unwrap_or_default();
            let Some(child) = tracker
                .issues
                .keys()
                .copied()
                .find(|candidate| github_id(*candidate) == id)
            else {
                return response(422, &json!({ "message": "Validation Failed" }));
            };
            let issue = tracker.issues.get_mut(&child).expect("issue");
            if issue.parent.is_some_and(|parent| parent != number) {
                return response(422, &json!({ "message": "Validation Failed" }));
            }
            issue.parent = Some(number);
            response(201, &github_issue(number, &tracker.issues[&number]))
        }
        ("GET", ["parent"]) => tracker.issues[&number]
            .parent
            .map_or_else(not_found, |parent| {
                response(200, &reference(tracker, parent))
            }),
        ("GET", ["dependencies", "blocked_by"]) => {
            let references: Vec<Value> = tracker.issues[&number]
                .blocked_by
                .iter()
                .map(|blocker| reference(tracker, *blocker))
                .collect();
            response(200, &Value::Array(references))
        }
        ("POST", ["dependencies", "blocked_by"]) => {
            let id = request_json(request)["issue_id"]
                .as_u64()
                .unwrap_or_default();
            let Some(blocker) = tracker
                .issues
                .keys()
                .copied()
                .find(|candidate| github_id(*candidate) == id)
            else {
                return response(422, &json!({ "message": "Validation Failed" }));
            };
            tracker
                .issues
                .get_mut(&number)
                .expect("issue")
                .blocked_by
                .push(blocker);
            response(201, &github_issue(number, &tracker.issues[&number]))
        }
        ("DELETE", ["dependencies", "blocked_by", id]) => {
            let id: u64 = id.parse().unwrap_or_default();
            let issue = tracker.issues.get_mut(&number).expect("issue");
            issue.blocked_by.retain(|blocker| github_id(*blocker) != id);
            response(200, &github_issue(number, issue))
        }
        _ => not_found(),
    }
}

// ------------------------------------------------------------------- GitLab

// The fake answers these routes as the server; it sends no request itself.
const GITLAB_PROJECT: &str = "/api/v4/projects/g%2Fp"; // lint-service-ownership: ok loopback fake GitLab route, not a client request
const GITLAB_USER: &str = "/api/v4/user"; // lint-service-ownership: ok loopback fake GitLab route, not a client request
const GITLAB_GRAPHQL: &str = "/api/graphql"; // lint-service-ownership: ok loopback fake GitLab route, not a client request
const GITLAB_PROJECT_ID: u64 = 42;

const fn gitlab_rest_id(iid: u64) -> u64 {
    1000 + iid
}

fn gitlab_gid(iid: u64) -> String {
    format!("gid://gitlab/WorkItem/{}", 2000 + iid)
}

fn gitlab_iid(gid: &Value) -> Option<u64> {
    gid.as_str()?
        .strip_prefix("gid://gitlab/WorkItem/")?
        .parse::<u64>()
        .ok()?
        .checked_sub(2000)
}

fn gitlab_issue(iid: u64, issue: &TrackedIssue) -> Value {
    let assignees: Vec<Value> = issue
        .assignees
        .iter()
        .map(|username| json!({ "id": TRACKER_USER_ID, "username": username }))
        .collect();
    json!({
        "id": gitlab_rest_id(iid),
        "iid": iid,
        "project_id": GITLAB_PROJECT_ID,
        "title": issue.title,
        "description": if issue.body.is_empty() { Value::Null } else { json!(issue.body) },
        "state": if issue.open { "opened" } else { "closed" },
        "labels": issue.labels,
        "assignees": assignees,
        "closed_at": if issue.open { Value::Null } else { json!("2026-11-30T12:00:00Z") },
        "updated_at": "2026-11-30T12:00:00.000Z",
        "confidential": issue.confidential,
        "web_url": format!("https://gitlab.example.com/g/p/-/issues/{iid}"),
    })
}

fn gitlab_handle(tracker: &mut IssueTracker, request: &StubRequest) -> HttpResponse {
    if request.path == GITLAB_GRAPHQL {
        let body = request_json(request);
        let query = body["query"].as_str().unwrap_or_default();
        if tracker.before_18_3 && query.contains("availableFeatures") {
            return response(
                200,
                &json!({ "errors": [{ "message": "Field 'availableFeatures' doesn't exist on type 'Namespace'" }] }),
            );
        }
        let variables = &body["variables"];
        let data = gitlab_epic_graphql(tracker, query, &variables["input"])
            .unwrap_or_else(|| gitlab_graphql(tracker, query, variables));
        return response(200, &json!({ "data": data }));
    }
    let path = request.path.split('?').next().unwrap_or_default();
    if path == GITLAB_USER {
        return response(
            200,
            &json!({ "id": TRACKER_USER_ID, "username": TRACKER_USER }),
        );
    }
    let Some(rest) = path.strip_prefix(GITLAB_PROJECT) else {
        return not_found();
    };
    let segments: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
    match (request.method.as_str(), segments.as_slice()) {
        ("GET", []) => response(
            200,
            &json!({
                "id": GITLAB_PROJECT_ID, "path_with_namespace": "g/p", "merge_method": "merge",
                "default_branch": "main", "visibility": "public",
                "issues_access_level": "enabled",
                "namespace": { "id": 3, "full_path": "g", "kind": "group" },
            }),
        ),
        ("GET", ["issues"]) => {
            let issues: Vec<Value> = tracker
                .issues
                .iter()
                .rev()
                .map(|(iid, issue)| gitlab_issue(*iid, issue))
                .collect();
            response(200, &Value::Array(issues))
        }
        ("POST", ["issues"]) => {
            let body = request_json(request);
            let labels = body["labels"].as_str().map_or_else(Vec::new, |labels| {
                labels.split(',').map(str::to_owned).collect()
            });
            let iid = tracker.create(
                body["title"].as_str().unwrap_or_default(),
                body["description"].as_str().unwrap_or_default(),
                labels,
                body["assignee_ids"]
                    .as_array()
                    .is_some_and(|ids| !ids.is_empty()),
            );
            response(201, &gitlab_issue(iid, &tracker.issues[&iid]))
        }
        (method, ["issues", iid, rest @ ..]) => {
            let known = iid
                .parse::<u64>()
                .ok()
                .filter(|n| tracker.issues.contains_key(n));
            known.map_or_else(
                || response(404, &json!({ "message": "404 Not found" })),
                |iid| gitlab_issue_route(tracker, method, iid, rest, request),
            )
        }
        _ => not_found(),
    }
}

fn gitlab_issue_route(
    tracker: &mut IssueTracker,
    method: &str,
    iid: u64,
    rest: &[&str],
    request: &StubRequest,
) -> HttpResponse {
    match (method, rest) {
        ("GET", []) => response(200, &gitlab_issue(iid, &tracker.issues[&iid])),
        ("PUT", []) => {
            let issue = tracker.issues.get_mut(&iid).expect("issue");
            if request_json(request)["state_event"] == "close" {
                issue.open = false;
            }
            response(200, &gitlab_issue(iid, issue))
        }
        ("POST", ["notes"]) => {
            let body = request_json(request)["body"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let issue = tracker.issues.get_mut(&iid).expect("issue");
            issue.notes.push(body.clone());
            response(
                201,
                &json!({ "id": 100 + issue.notes.len(), "body": body,
                         "author": { "id": TRACKER_USER_ID, "username": TRACKER_USER },
                         "system": false, "created_at": "2026-11-30T11:00:00Z" }),
            )
        }
        ("GET", ["notes"]) => response(
            200,
            &json!([
                { "id": 1, "body": "added a label", "author": { "id": 1, "username": "bot" },
                  "system": true, "created_at": "2026-11-30T09:00:00Z" },
                { "id": 2, "body": format!("Note on {iid}"), "author": { "id": 1, "username": "ann" },
                  "system": false, "created_at": "2026-11-30T10:00:00Z" },
            ]),
        ),
        _ => not_found(),
    }
}

fn gitlab_work_item(tracker: &IssueTracker, iid: u64) -> Value {
    json!({
        "id": gitlab_gid(iid),
        "iid": iid.to_string(),
        "state": if tracker.issues[&iid].open { "OPEN" } else { "CLOSED" },
        "reference": format!("g/p#{iid}"),
        "workItemType": { "name": "Issue" },
    })
}

/// One project issue as a full work item, with its description and labels
/// widgets. Without a tracked status it has no status widget, so its lifecycle
/// comes from its labels.
fn gitlab_issue_work_item(tracker: &IssueTracker, iid: u64) -> Value {
    let issue = &tracker.issues[&iid];
    let labels: Vec<Value> = issue
        .labels
        .iter()
        .enumerate()
        .map(|(index, title)| {
            json!({ "id": format!("gid://gitlab/ProjectLabel/{}", index + 1), "title": title })
        })
        .collect();
    let mut widgets = vec![
        json!({ "type": "DESCRIPTION", "description": issue.body }),
        json!({ "type": "LABELS", "labels": gitlab_connection(&labels) }),
    ];
    if let Some(name) = &issue.status {
        widgets.push(json!({
            "type": "STATUS",
            "status": { "id": "gid://gitlab/WorkItems::Statuses::Custom::Status/1", "name": name },
        }));
    }
    json!({
        "id": gitlab_gid(iid),
        "iid": iid.to_string(),
        "title": issue.title,
        "state": if issue.open { "OPEN" } else { "CLOSED" },
        "updatedAt": "2026-11-30T12:00:00Z",
        "confidential": issue.confidential,
        "reference": if issue.epic { format!("g&{iid}") } else { format!("g/p#{iid}") },
        "workItemType": { "name": if issue.epic { "Epic" } else { "Issue" } },
        "widgets": widgets,
    })
}

fn gitlab_connection(nodes: &[Value]) -> Value {
    json!({ "pageInfo": { "hasNextPage": false, "endCursor": null }, "nodes": nodes })
}

/// The group's work item types, and a group epic created from the same
/// numbering as the issues; `None` for any other query.
fn gitlab_epic_graphql(tracker: &mut IssueTracker, query: &str, input: &Value) -> Option<Value> {
    if query.contains("workItemTypes(") {
        let nodes = [
            json!({ "id": "gid://gitlab/WorkItems::Type/1", "name": "Issue" }),
            json!({ "id": "gid://gitlab/WorkItems::Type/8", "name": "Epic" }),
        ];
        return Some(json!({ "namespace": { "workItemTypes": gitlab_connection(&nodes) } }));
    }
    if !query.contains("workItemCreate(") {
        return None;
    }
    let iid = tracker.create(
        input["title"].as_str().unwrap_or_default(),
        input["descriptionWidget"]["description"]
            .as_str()
            .unwrap_or_default(),
        Vec::new(),
        false,
    );
    tracker.issues.get_mut(&iid).expect("epic").epic = true;
    Some(json!({ "workItemCreate": {
        "workItem": gitlab_issue_work_item(tracker, iid), "errors": [],
    } }))
}

fn gitlab_graphql(tracker: &mut IssueTracker, query: &str, variables: &Value) -> Value {
    let input = &variables["input"];
    if query.contains("availableFeatures") {
        return json!({ "namespace": { "availableFeatures": {
            "hasEpicsFeature": true, "hasBlockedIssuesFeature": tracker.blocking_links,
        } } });
    }
    if query.contains("labels(searchTerm") {
        let search = variables["search"].as_str().unwrap_or_default();
        let nodes: Vec<Value> = tracker
            .labels
            .iter()
            .enumerate()
            .filter(|(_, title)| title.contains(search))
            .map(|(index, title)| {
                json!({ "id": format!("gid://gitlab/ProjectLabel/{}", index + 1), "title": title })
            })
            .collect();
        return json!({ "group": null, "project": { "labels": gitlab_connection(&nodes) } });
    }
    if query.contains("workItemAddLinkedItems(") {
        let (Some(client), Some(blocker)) = (
            gitlab_iid(&input["id"]),
            input["workItemsIds"]
                .as_array()
                .and_then(|ids| gitlab_iid(ids.first()?)),
        ) else {
            return json!({ "workItemAddLinkedItems": { "message": "", "errors": ["unknown item"] } });
        };
        assert_eq!(
            input["linkType"], "BLOCKED_BY",
            "larch only adds blocking links"
        );
        tracker
            .issues
            .get_mut(&client)
            .expect("client")
            .blocked_by
            .push(blocker);
        return json!({ "workItemAddLinkedItems": { "message": "linked", "errors": [] } });
    }
    if query.contains("workItemRemoveLinkedItems(") {
        let item = gitlab_iid(&input["id"]).unwrap_or_default();
        for target in input["workItemsIds"].as_array().into_iter().flatten() {
            let target = gitlab_iid(target).unwrap_or_default();
            for (left, right) in [(item, target), (target, item)] {
                if let Some(issue) = tracker.issues.get_mut(&left) {
                    issue.blocked_by.retain(|blocker| *blocker != right);
                }
            }
        }
        return json!({ "workItemRemoveLinkedItems": { "message": "unlinked", "errors": [] } });
    }
    if query.contains("linkedItems(") {
        let id = gitlab_iid(&variables["id"]).unwrap_or_default();
        let nodes: Vec<Value> = tracker
            .issues
            .iter()
            .flat_map(|(number, issue)| {
                issue
                    .blocked_by
                    .iter()
                    .map(move |blocker| (*number, *blocker))
            })
            .filter_map(|(blocked, blocker)| {
                if blocked == id {
                    Some(("is_blocked_by", blocker))
                } else if blocker == id {
                    Some(("blocks", blocked))
                } else {
                    None
                }
            })
            .map(|(link_type, other)| {
                json!({ "linkType": link_type, "workItem": gitlab_work_item(tracker, other) })
            })
            .collect();
        return json!({ "workItem": { "widgets": [
            { "type": "LINKED_ITEMS", "linkedItems": gitlab_connection(&nodes) },
        ] } });
    }
    if query.contains("project(fullPath") {
        let iid = variables["iid"]
            .as_str()
            .and_then(|iid| iid.parse::<u64>().ok())
            .filter(|iid| tracker.issues.contains_key(iid));
        let nodes: Vec<Value> = iid
            .map(|iid| json!({ "id": gitlab_gid(iid) }))
            .into_iter()
            .collect();
        return json!({ "project": { "workItems": { "nodes": nodes } } });
    }
    if query.contains("workItem(iid: $iid) { ...WorkItemFields") {
        let item = variables["iid"]
            .as_str()
            .and_then(|iid| iid.parse::<u64>().ok())
            .filter(|iid| tracker.issues.contains_key(iid))
            .map(|iid| gitlab_issue_work_item(tracker, iid));
        return json!({ "namespace": { "workItem": item } });
    }
    Value::Null
}
