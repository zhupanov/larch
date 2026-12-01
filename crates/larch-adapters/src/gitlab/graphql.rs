//! Typed GitLab GraphQL operations: work items (epics and their children),
//! statuses, and merge request drafts.
//!
//! GraphQL reports errors with HTTP 200, so every answer's top-level `errors`
//! and every mutation payload's own `errors` are checked.

use super::{GRAPHQL_PATH, GitLabClient, Idempotency, Request, guard_body, limit_exceeded};
use larch_core::{
    ProcessCancellation,
    gitlab::{
        GitLabError, GitLabErrorKind, GitLabNamespacePath, GitLabProjectPath,
        GitLabStateEventInput, GitLabStatus, GitLabStatusId, GitLabWorkItem, GitLabWorkItemChild,
        GitLabWorkItemId, GitLabWorkItemState, GitLabWorkItemType, GitLabWorkItemUpdate, parse_iid,
    },
};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Map, Value, json};

macro_rules! work_item_fields {
    () => {
        "fragment WorkItemFields on WorkItem { id iid title state reference(full: true) \
         workItemType { name } widgets { type \
         ... on WorkItemWidgetDescription { description } \
         ... on WorkItemWidgetStatus { status { id name } } \
         ... on WorkItemWidgetHierarchy { parent { id } } } }"
    };
}

const WORK_ITEM_QUERY: &str = concat!(
    "query($path: ID!, $iid: String!) { namespace(fullPath: $path) { \
     workItem(iid: $iid) { ...WorkItemFields } } } ",
    work_item_fields!()
);
const GROUP_EPICS_QUERY: &str = concat!(
    "query($path: ID!, $after: String) { group(fullPath: $path) { \
     workItems(types: [EPIC], first: 100, after: $after) { \
     pageInfo { hasNextPage endCursor } nodes { ...WorkItemFields } } } } ",
    work_item_fields!()
);
const ISSUE_WORK_ITEM_QUERY: &str = "query($path: ID!, $iid: String!) { \
     project(fullPath: $path) { workItems(iid: $iid) { nodes { id } } } }";
const CHILDREN_QUERY: &str = "query($id: WorkItemID!, $after: String) { workItem(id: $id) { \
     widgets { ... on WorkItemWidgetHierarchy { children(first: 100, after: $after) { \
     pageInfo { hasNextPage endCursor } nodes { id iid state reference(full: true) \
     workItemType { name } widgets { type ... on WorkItemWidgetStatus { status { id name } } } \
     } } } } } }";
const STATUSES_QUERY: &str = "query($path: ID!) { namespace(fullPath: $path) { \
     statuses { nodes { id name } } } }";
const WORK_ITEM_UPDATE: &str = concat!(
    "mutation($input: WorkItemUpdateInput!) { workItemUpdate(input: $input) { \
     workItem { ...WorkItemFields } errors } } ",
    work_item_fields!()
);
const MERGE_REQUEST_SET_DRAFT: &str = "mutation($path: ID!, $iid: String!, $draft: Boolean!) { \
     mergeRequestSetDraft(input: { projectPath: $path, iid: $iid, draft: $draft }) { \
     mergeRequest { draft } errors } }";

const NOT_FOUND_TEXT: &str = "does not exist or you don't have permission";

#[derive(Deserialize)]
struct WireName {
    name: GitLabWorkItemType,
}

#[derive(Deserialize)]
struct WireId {
    id: String,
}

#[derive(Deserialize)]
struct WireStatus {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct WireWidget {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    status: Option<WireStatus>,
    #[serde(default)]
    parent: Option<WireId>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireWorkItem {
    id: String,
    iid: String,
    #[serde(default)]
    title: String,
    state: GitLabWorkItemState,
    #[serde(default)]
    reference: Option<String>,
    work_item_type: WireName,
    #[serde(default)]
    widgets: Vec<WireWidget>,
}

fn malformed(detail: &str) -> GitLabError {
    GitLabError::new(GitLabErrorKind::MalformedResponse, None, detail)
}

fn not_found(detail: &str) -> GitLabError {
    GitLabError::new(GitLabErrorKind::NotFoundOrNoAccess, None, detail)
}

fn work_item_id(text: &str) -> Result<GitLabWorkItemId, GitLabError> {
    GitLabWorkItemId::parse(text).map_err(|_| malformed("GitLab returned an invalid work item id"))
}

fn convert_status(wire: WireStatus) -> Result<GitLabStatus, GitLabError> {
    Ok(GitLabStatus {
        id: GitLabStatusId::parse(&wire.id)
            .map_err(|_| malformed("GitLab returned an invalid status id"))?,
        name: wire.name,
    })
}

fn status(wire: Option<WireStatus>) -> Result<Option<GitLabStatus>, GitLabError> {
    wire.map(convert_status).transpose()
}

struct Widgets {
    description: Option<String>,
    has_status: bool,
    status: Option<GitLabStatus>,
    has_hierarchy: bool,
    parent: Option<GitLabWorkItemId>,
}

fn widgets(wire: Vec<WireWidget>) -> Result<Widgets, GitLabError> {
    let mut widgets = Widgets {
        description: None,
        has_status: false,
        status: None,
        has_hierarchy: false,
        parent: None,
    };
    for widget in wire {
        match widget.kind.as_deref() {
            Some("DESCRIPTION") => {
                widgets.description = Some(widget.description.unwrap_or_default());
            }
            Some("STATUS") => {
                widgets.has_status = true;
                widgets.status = status(widget.status)?;
            }
            Some("HIERARCHY") => {
                widgets.has_hierarchy = true;
                widgets.parent = widget
                    .parent
                    .map(|parent| work_item_id(&parent.id))
                    .transpose()?;
            }
            _ => {}
        }
    }
    Ok(widgets)
}

fn convert_work_item(value: Value) -> Result<GitLabWorkItem, GitLabError> {
    let wire: WireWorkItem = serde_json::from_value(value)
        .map_err(|_| malformed("GitLab returned an invalid work item"))?;
    let widgets = widgets(wire.widgets)?;
    Ok(GitLabWorkItem {
        id: work_item_id(&wire.id)?,
        iid: parse_iid(&wire.iid).map_err(|_| malformed("GitLab returned an invalid iid"))?,
        title: wire.title,
        state: wire.state,
        work_item_type: wire.work_item_type.name,
        reference: wire.reference,
        description: widgets.description,
        has_status_widget: widgets.has_status,
        status: widgets.status,
        has_hierarchy_widget: widgets.has_hierarchy,
        parent: widgets.parent,
    })
}

fn convert_child(value: Value) -> Result<GitLabWorkItemChild, GitLabError> {
    let item = convert_work_item(value)?;
    Ok(GitLabWorkItemChild {
        id: item.id,
        iid: item.iid,
        state: item.state,
        reference: item
            .reference
            .ok_or_else(|| malformed("GitLab returned a child without a reference"))?,
        work_item_type: item.work_item_type,
        has_status_widget: item.has_status_widget,
        status: item.status,
    })
}

fn error_messages(errors: &[Value]) -> String {
    errors
        .iter()
        .map(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
                .unwrap_or("unknown GraphQL error")
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Return a mutation payload, failing when its own `errors` list is non-empty:
/// such a mutation changed nothing.
fn mutation_payload(mut data: Value, field: &str) -> Result<Value, GitLabError> {
    let payload = data
        .get_mut(field)
        .map(Value::take)
        .filter(|payload| !payload.is_null())
        .ok_or_else(|| malformed("GitLab returned no mutation payload"))?;
    if let Some(errors) = payload
        .get("errors")
        .and_then(Value::as_array)
        .filter(|errors| !errors.is_empty())
    {
        return Err(GitLabError::new(
            GitLabErrorKind::Rejected,
            None,
            format!(
                "GitLab mutation returned errors: {}",
                error_messages(errors)
            ),
        ));
    }
    Ok(payload)
}

fn update_input(update: &GitLabWorkItemUpdate) -> Value {
    let mut input = Map::new();
    input.insert("id".to_owned(), json!(update.id.to_string()));
    if let Some(description) = &update.description {
        input.insert(
            "descriptionWidget".to_owned(),
            json!({ "description": description }),
        );
    }
    if let Some(event) = update.state_event {
        let event = match event {
            GitLabStateEventInput::Close => "CLOSE",
            GitLabStateEventInput::Reopen => "REOPEN",
        };
        input.insert("stateEvent".to_owned(), json!(event));
    }
    if let Some(parent) = update.parent {
        input.insert(
            "hierarchyWidget".to_owned(),
            json!({ "parentId": parent.map(|parent| parent.to_string()) }),
        );
    }
    if let Some(status) = &update.status {
        input.insert(
            "statusWidget".to_owned(),
            json!({ "status": status.as_str() }),
        );
    }
    Value::Object(input)
}

impl GitLabClient {
    /// POST one GraphQL document and return its `data`.
    async fn graphql(
        &self,
        document: &str,
        variables: Value,
        idempotency: Idempotency,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Value, GitLabError> {
        let mut url = self.origin.clone();
        url.set_path(GRAPHQL_PATH);
        let request = Request {
            method: Method::POST,
            url,
            body: Some(json!({ "query": document, "variables": variables })),
            idempotency,
        };
        let response = self.checked(&request, cancellation).await?;
        let mut envelope: Value = self.parse(&response.body)?;
        if let Some(errors) = envelope
            .get("errors")
            .and_then(Value::as_array)
            .filter(|errors| !errors.is_empty())
        {
            let messages = self.redact(&error_messages(errors));
            let kind = if messages.contains(NOT_FOUND_TEXT) {
                GitLabErrorKind::NotFoundOrNoAccess
            } else {
                GitLabErrorKind::Rejected
            };
            return Err(GitLabError::new(kind, None, messages));
        }
        envelope
            .get_mut("data")
            .map(Value::take)
            .filter(|data| !data.is_null())
            .ok_or_else(|| malformed("GitLab GraphQL answer has no data"))
    }

    /// Read every page of a GraphQL connection. `locate` returns `Ok(None)`
    /// when the owner exists but has no such connection.
    async fn graphql_connection(
        &self,
        document: &str,
        mut variables: Value,
        locate: fn(&Value) -> Result<Option<&Value>, GitLabError>,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<Value>, GitLabError> {
        let mut nodes = Vec::new();
        for _ in 0..self.policy.pages() {
            let data = self
                .graphql(document, variables.clone(), Idempotency::Read, cancellation)
                .await?;
            let Some(connection) = locate(&data)? else {
                return Ok(nodes);
            };
            let page = connection
                .get("nodes")
                .and_then(Value::as_array)
                .ok_or_else(|| malformed("GitLab connection has no nodes"))?;
            nodes.extend(page.iter().cloned());
            if nodes.len() > self.policy.items() {
                return Err(limit_exceeded("GraphQL connection returned too many nodes"));
            }
            let info = connection.get("pageInfo");
            if !info
                .and_then(|info| info.get("hasNextPage"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return Ok(nodes);
            }
            let cursor = info
                .and_then(|info| info.get("endCursor"))
                .and_then(Value::as_str)
                .ok_or_else(|| malformed("GitLab connection has a next page but no cursor"))?;
            variables["after"] = json!(cursor);
        }
        Err(limit_exceeded("GraphQL connection exceeded the page limit"))
    }

    /// Read one work item (an epic, issue, or task) by namespace and `iid`.
    ///
    /// # Errors
    /// Returns not-found-or-no-access when GitLab answers with no item.
    pub async fn work_item(
        &self,
        namespace: &GitLabNamespacePath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabWorkItem, GitLabError> {
        let data = self
            .graphql(
                WORK_ITEM_QUERY,
                json!({ "path": namespace.as_str(), "iid": iid.to_string() }),
                Idempotency::Read,
                cancellation,
            )
            .await?;
        let item = data
            .pointer("/namespace/workItem")
            .filter(|item| !item.is_null())
            .cloned()
            .ok_or_else(|| not_found("GitLab returned no such work item"))?;
        convert_work_item(item)
    }

    /// List a group's epics, every page. Epics need Premium or Ultimate.
    ///
    /// # Errors
    /// Returns not-found-or-no-access for an unknown group.
    pub async fn group_epics(
        &self,
        group: &GitLabNamespacePath,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabWorkItem>, GitLabError> {
        let nodes = self
            .graphql_connection(
                GROUP_EPICS_QUERY,
                json!({ "path": group.as_str(), "after": null }),
                |data| {
                    data.pointer("/group/workItems")
                        .filter(|connection| !connection.is_null())
                        .map(Some)
                        .ok_or_else(|| not_found("GitLab returned no such group"))
                },
                cancellation,
            )
            .await?;
        nodes.into_iter().map(convert_work_item).collect()
    }

    /// Return an issue's work item id. Its REST `id` is not a global id.
    ///
    /// # Errors
    /// Returns not-found-or-no-access when the project has no such issue.
    pub async fn issue_work_item_id(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabWorkItemId, GitLabError> {
        let data = self
            .graphql(
                ISSUE_WORK_ITEM_QUERY,
                json!({ "path": project.as_str(), "iid": iid.to_string() }),
                Idempotency::Read,
                cancellation,
            )
            .await?;
        let id = data
            .pointer("/project/workItems/nodes/0/id")
            .and_then(Value::as_str)
            .ok_or_else(|| not_found("GitLab returned no such issue"))?;
        work_item_id(id)
    }

    /// List a work item's children from its hierarchy widget, every page.
    /// An item without the hierarchy widget has no children.
    ///
    /// # Errors
    /// Returns not-found-or-no-access for an unknown work item.
    pub async fn work_item_children(
        &self,
        id: GitLabWorkItemId,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabWorkItemChild>, GitLabError> {
        let nodes = self
            .graphql_connection(
                CHILDREN_QUERY,
                json!({ "id": id.to_string(), "after": null }),
                |data| {
                    let widgets = data
                        .pointer("/workItem/widgets")
                        .and_then(Value::as_array)
                        .ok_or_else(|| not_found("GitLab returned no such work item"))?;
                    Ok(widgets.iter().find_map(|widget| widget.get("children")))
                },
                cancellation,
            )
            .await?;
        nodes.into_iter().map(convert_child).collect()
    }

    /// List the work item statuses of a namespace's top-level group. Groups can
    /// replace the defaults, so select statuses by configured name.
    ///
    /// # Errors
    /// Returns not-found-or-no-access for an unknown group.
    pub async fn work_item_statuses(
        &self,
        namespace: &GitLabNamespacePath,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabStatus>, GitLabError> {
        let data = self
            .graphql(
                STATUSES_QUERY,
                json!({ "path": namespace.top_level_group().as_str() }),
                Idempotency::Read,
                cancellation,
            )
            .await?;
        let nodes = data
            .pointer("/namespace/statuses/nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| not_found("GitLab returned no statuses for this group"))?;
        nodes
            .iter()
            .map(|node| {
                serde_json::from_value(node.clone())
                    .map_err(|_| malformed("GitLab returned an invalid status"))
                    .and_then(convert_status)
            })
            .collect()
    }

    /// `workItemUpdate`: description, state, parent, or status. Returns the item
    /// as GitLab reads it back, so a status that closed it shows in `state`.
    ///
    /// # Errors
    /// Refuses a contradictory or empty update or an unfenced quick action;
    /// returns `Rejected` when the payload reports errors.
    pub async fn update_work_item(
        &self,
        update: &GitLabWorkItemUpdate,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabWorkItem, GitLabError> {
        if let Some(reason) = update.invalid_reason() {
            return Err(GitLabError::new(
                GitLabErrorKind::InvalidInput,
                None,
                reason,
            ));
        }
        if let Some(description) = &update.description {
            guard_body(description)?;
        }
        let data = self
            .graphql(
                WORK_ITEM_UPDATE,
                json!({ "input": update_input(update) }),
                Idempotency::Write,
                cancellation,
            )
            .await?;
        let mut payload = mutation_payload(data, "workItemUpdate")?;
        let item = payload
            .get_mut("workItem")
            .map(Value::take)
            .filter(|item| !item.is_null())
            .ok_or_else(|| malformed("GitLab returned no updated work item"))?;
        convert_work_item(item)
    }

    /// `mergeRequestSetDraft`: mark a merge request draft or ready without
    /// editing a title someone else may be editing. Returns the new draft flag.
    ///
    /// # Errors
    /// Returns `Rejected` when the payload reports errors.
    pub async fn set_merge_request_draft(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        draft: bool,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<bool, GitLabError> {
        let data = self
            .graphql(
                MERGE_REQUEST_SET_DRAFT,
                json!({ "path": project.as_str(), "iid": iid.to_string(), "draft": draft }),
                Idempotency::Write,
                cancellation,
            )
            .await?;
        let payload = mutation_payload(data, "mergeRequestSetDraft")?;
        payload
            .pointer("/mergeRequest/draft")
            .and_then(Value::as_bool)
            .ok_or_else(|| malformed("GitLab returned no draft flag"))
    }
}
