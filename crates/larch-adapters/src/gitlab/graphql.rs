//! Typed GitLab GraphQL operations: work items (epics and their children),
//! linked items, epic capabilities, statuses, and merge request drafts.
//!
//! GraphQL reports errors with HTTP 200, so every answer's top-level `errors`
//! and every mutation payload's own `errors` are checked.

use super::{GRAPHQL_PATH, GitLabClient, Idempotency, Request, guard_body, limit_exceeded};
use larch_core::{
    ProcessCancellation,
    forge::{LIST_PAGE_SIZES, smaller_page_size},
    gitlab::{
        GitLabEpicCapabilities, GitLabError, GitLabErrorKind, GitLabIssueLinkType, GitLabLabel,
        GitLabLabelId, GitLabLinkedWorkItem, GitLabNamespacePath, GitLabProjectPath,
        GitLabStateEventInput, GitLabStatus, GitLabStatusId, GitLabWorkItem, GitLabWorkItemChild,
        GitLabWorkItemId, GitLabWorkItemState, GitLabWorkItemType, GitLabWorkItemUpdate, parse_iid,
    },
};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Map, Value, json};

macro_rules! work_item_fields {
    () => {
        "fragment WorkItemFields on WorkItem { id iid title state updatedAt closedAt confidential reference(full: true) \
         workItemType { name } widgets { type \
         ... on WorkItemWidgetDescription { description } \
         ... on WorkItemWidgetStatus { status { id name } } \
         ... on WorkItemWidgetLabels { labels { pageInfo { hasNextPage } nodes { id title } } } \
         ... on WorkItemWidgetHierarchy { parent { id } } } }"
    };
}

const WORK_ITEM_QUERY: &str = concat!(
    "query($path: ID!, $iid: String!) { namespace(fullPath: $path) { \
     workItem(iid: $iid) { ...WorkItemFields } } } ",
    work_item_fields!()
);
const WORK_ITEM_EDITOR_QUERY: &str = "query($path: ID!, $iid: String!) { \
     namespace(fullPath: $path) { workItem(iid: $iid) { author { id username } \
     widgets { type ... on WorkItemWidgetDescription { description lastEditedAt \
     lastEditedBy { id username } } } } } }";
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
const WORK_ITEM_TYPES_QUERY: &str = "query($path: ID!, $after: String) { \
     namespace(fullPath: $path) { workItemTypes(first: 100, after: $after) { \
     pageInfo { hasNextPage endCursor } nodes { id name } } } }";
const WORK_ITEM_CREATE: &str = concat!(
    "mutation($input: WorkItemCreateInput!) { workItemCreate(input: $input) { \
     workItem { ...WorkItemFields } errors } } ",
    work_item_fields!()
);
const LINKED_ITEMS_QUERY: &str = "query($id: WorkItemID!, $after: String) { workItem(id: $id) { \
     widgets { ... on WorkItemWidgetLinkedItems { linkedItems(first: 100, after: $after) { \
     pageInfo { hasNextPage endCursor } nodes { linkType workItem { id iid state \
     reference(full: true) workItemType { name } } } } } } } }";
const ADD_LINKED_ITEMS: &str = "mutation($input: WorkItemAddLinkedItemsInput!) { \
     workItemAddLinkedItems(input: $input) { message errors } }";
const REMOVE_LINKED_ITEMS: &str = "mutation($input: WorkItemRemoveLinkedItemsInput!) { \
     workItemRemoveLinkedItems(input: $input) { message errors } }";
const AVAILABLE_FEATURES_QUERY: &str = "query($path: ID!) { namespace(fullPath: $path) { \
     availableFeatures { hasEpicsFeature hasBlockedIssuesFeature } } }";
const LABELS_QUERY: &str = "query($path: ID!, $search: String!, $after: String) { \
     group(fullPath: $path) { labels(searchTerm: $search, includeAncestorGroups: true, \
     first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes { id title } } } \
     project(fullPath: $path) { labels(searchTerm: $search, includeAncestorGroups: true, \
     first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes { id title } } } }";
const MERGE_REQUEST_SET_DRAFT: &str = "mutation($path: ID!, $iid: String!, $draft: Boolean!) { \
     mergeRequestSetDraft(input: { projectPath: $path, iid: $iid, draft: $draft }) { \
     mergeRequest { draft } errors } }";

const MERGE_REQUEST_DIFF_STATS: &str = "query($path: ID!, $iid: String!) { \
     project(fullPath: $path) { mergeRequest(iid: $iid) { diffStatsSummary { additions deletions } } } }";

const MERGEABILITY_CHECKS: &str = "query($path: ID!, $iid: String!) { \
     project(fullPath: $path) { mergeRequest(iid: $iid) { mergeabilityChecks { identifier status } } } }";

const NOT_FOUND_TEXT: &str = "does not exist or you don't have permission";
/// GitLab's answer for a field its schema lacks, as GitLab before 18.3 answers
/// `availableFeatures`.
const MISSING_FEATURES_FIELD: &str = "Field 'availableFeatures' doesn't exist";
/// Every GitLab global id starts with this; the class after it may change as
/// GitLab makes work item types configurable.
const GID_PREFIX: &str = "gid://gitlab/";
/// `workItemAddLinkedItems` and `workItemRemoveLinkedItems` accept at most this many ids.
const MAX_LINKED_ITEMS: usize = 10;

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
struct WireLabel {
    id: String,
    title: String,
}

/// Read a field that is present, so `None` means only that it is missing.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// Read a text field that is present, with an explicit null as an empty text.
fn present_text<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(deserializer).map(|text| Some(text.unwrap_or_default()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WirePageInfo {
    #[serde(default)]
    has_next_page: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireLabels {
    #[serde(default)]
    page_info: Option<WirePageInfo>,
    #[serde(default, deserialize_with = "present")]
    nodes: Option<Vec<WireLabel>>,
}

impl WireLabels {
    /// Whether these are provably all of the item's labels.
    fn complete(&self) -> bool {
        self.nodes.is_some()
            && self
                .page_info
                .as_ref()
                .is_some_and(|page| page.has_next_page == Some(false))
    }
}

#[derive(Deserialize)]
struct WireWidget {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    /// `None` is a missing field; an explicit null is an empty text.
    #[serde(default, deserialize_with = "present_text")]
    description: Option<String>,
    #[serde(default)]
    status: Option<WireStatus>,
    #[serde(default)]
    parent: Option<WireId>,
    #[serde(default)]
    labels: Option<WireLabels>,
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
    updated_at: String,
    #[serde(default)]
    closed_at: Option<String>,
    #[serde(default)]
    confidential: bool,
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

fn convert_label(wire: WireLabel) -> Result<GitLabLabel, GitLabError> {
    Ok(GitLabLabel {
        id: GitLabLabelId::parse(&wire.id)
            .map_err(|_| malformed("GitLab returned an invalid label id"))?,
        title: wire.title,
    })
}

struct Widgets {
    description: Option<String>,
    has_status: bool,
    status: Option<GitLabStatus>,
    has_hierarchy: bool,
    parent: Option<GitLabWorkItemId>,
    labels: Option<Vec<GitLabLabel>>,
    evidence_gap: Option<&'static str>,
}

/// Why `wire` cannot prove the item's description, status, and labels: one of
/// those widgets is repeated, incomplete, or hidden behind a missing type.
fn evidence_gap(wire: &[WireWidget]) -> Option<&'static str> {
    let mut seen = Vec::new();
    for widget in wire {
        let Some(kind) = widget.kind.as_deref() else {
            return Some("a widget has no type");
        };
        if !matches!(kind, "DESCRIPTION" | "STATUS" | "LABELS") {
            continue;
        }
        if seen.contains(&kind) {
            return Some("a widget is repeated");
        }
        seen.push(kind);
        if kind == "DESCRIPTION" && widget.description.is_none() {
            return Some("the description is missing");
        }
        if kind == "LABELS" && !widget.labels.as_ref().is_some_and(WireLabels::complete) {
            return Some("the labels are incomplete");
        }
    }
    None
}

fn widgets(wire: Vec<WireWidget>) -> Result<Widgets, GitLabError> {
    let mut widgets = Widgets {
        description: None,
        has_status: false,
        status: None,
        has_hierarchy: false,
        parent: None,
        labels: None,
        evidence_gap: evidence_gap(&wire),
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
            Some("LABELS") => {
                widgets.labels = Some(
                    widget
                        .labels
                        .and_then(|labels| labels.nodes)
                        .unwrap_or_default()
                        .into_iter()
                        .map(convert_label)
                        .collect::<Result<_, _>>()?,
                );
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
        updated_at: wire.updated_at,
        closed_at: wire.closed_at,
        confidential: wire.confidential,
        work_item_type: wire.work_item_type.name,
        reference: wire.reference,
        description: widgets.description,
        has_status_widget: widgets.has_status,
        status: widgets.status,
        has_hierarchy_widget: widgets.has_hierarchy,
        parent: widgets.parent,
        labels: widgets.labels,
        evidence_gap: widgets.evidence_gap,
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireLinkedItem {
    link_type: GitLabIssueLinkType,
    #[serde(default)]
    work_item: Option<Value>,
}

fn convert_linked_item(value: Value) -> Result<GitLabLinkedWorkItem, GitLabError> {
    let wire: WireLinkedItem = serde_json::from_value(value)
        .map_err(|_| malformed("GitLab returned an invalid linked item"))?;
    Ok(GitLabLinkedWorkItem {
        link_type: wire.link_type,
        work_item: wire
            .work_item
            .filter(|item| !item.is_null())
            .map(convert_child)
            .transpose()?,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireAvailableFeatures {
    #[serde(default)]
    has_epics_feature: bool,
    #[serde(default)]
    has_blocked_issues_feature: bool,
}

/// Map a link type to `WorkItemRelatedLinkType`.
fn related_link_type(link_type: &GitLabIssueLinkType) -> Result<&'static str, GitLabError> {
    match link_type {
        GitLabIssueLinkType::RelatesTo => Ok("RELATED"),
        GitLabIssueLinkType::Blocks => Ok("BLOCKS"),
        GitLabIssueLinkType::IsBlockedBy => Ok("BLOCKED_BY"),
        GitLabIssueLinkType::Other(_) => Err(GitLabError::new(
            GitLabErrorKind::InvalidInput,
            None,
            "unknown work item link type",
        )),
    }
}

fn linked_ids(targets: &[GitLabWorkItemId]) -> Result<Vec<String>, GitLabError> {
    if targets.is_empty() || targets.len() > MAX_LINKED_ITEMS {
        return Err(GitLabError::new(
            GitLabErrorKind::InvalidInput,
            None,
            format!("a linked items change names 1 to {MAX_LINKED_ITEMS} work items"),
        ));
    }
    Ok(targets.iter().map(ToString::to_string).collect())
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
    if let Some(title) = &update.title {
        input.insert("title".to_owned(), json!(title));
    }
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
    if !update.add_labels.is_empty() || !update.remove_labels.is_empty() {
        let ids = |labels: &[GitLabLabelId]| -> Vec<String> {
            labels
                .iter()
                .map(|label| label.as_str().to_owned())
                .collect()
        };
        input.insert(
            "labelsWidget".to_owned(),
            json!({
                "addLabelIds": ids(&update.add_labels),
                "removeLabelIds": ids(&update.remove_labels),
            }),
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

    /// Return a work item's description with the id of the user who last
    /// edited it, or of the item's author when nobody has edited it since
    /// creation. One query answers both, so the editor is the editor of
    /// exactly this description.
    ///
    /// # Errors
    /// Returns not-found-or-no-access when GitLab answers with no item, and a
    /// malformed-response error when it names no usable user.
    pub async fn work_item_editor(
        &self,
        namespace: &GitLabNamespacePath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(String, u64), GitLabError> {
        let (description, author, widget) =
            self.work_item_text(namespace, iid, cancellation).await?;
        let editor = widget
            .get("lastEditedBy")
            .filter(|editor| !editor.is_null())
            .unwrap_or(&author)
            .get("id")
            .and_then(Value::as_str)
            .and_then(|gid| gid.strip_prefix("gid://gitlab/User/"))
            .and_then(|id| id.parse().ok())
            .ok_or_else(|| malformed("GitLab returned no usable description editor"))?;
        Ok((description, editor))
    }

    /// Return a work item's description, its author as GitLab names them, and
    /// the description widget, which holds `lastEditedAt` and `lastEditedBy`.
    /// One query answers all three.
    ///
    /// # Errors
    /// Returns not-found-or-no-access when GitLab answers with no item, and a
    /// malformed-response error when it gives no description.
    pub async fn work_item_text(
        &self,
        namespace: &GitLabNamespacePath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(String, Value, Value), GitLabError> {
        let data = self
            .graphql(
                WORK_ITEM_EDITOR_QUERY,
                json!({ "path": namespace.as_str(), "iid": iid.to_string() }),
                Idempotency::Read,
                cancellation,
            )
            .await?;
        let item = data
            .pointer("/namespace/workItem")
            .filter(|item| !item.is_null())
            .ok_or_else(|| not_found("GitLab returned no such work item"))?;
        let widget = item
            .get("widgets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|widget| widget.get("type").and_then(Value::as_str) == Some("DESCRIPTION"));
        let description = match widget.and_then(|widget| widget.get("description")) {
            Some(Value::Null) => String::new(),
            Some(Value::String(text)) => text.clone(),
            _ => return Err(malformed("GitLab returned no description")),
        };
        Ok((
            description,
            item.get("author").cloned().unwrap_or(Value::Null),
            widget.cloned().unwrap_or(Value::Null),
        ))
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

    /// Up to `rows` of a group's own epics after the cursor `after`, newest
    /// first, unparsed, and the cursor of the next page if there is one. An
    /// answer past the body limit is asked again for fewer rows.
    ///
    /// # Errors
    /// Returns not-found-or-no-access for an unknown group.
    pub async fn newest_group_epics(
        &self,
        group: &GitLabNamespacePath,
        after: Option<&str>,
        rows: usize,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(Vec<Value>, Option<String>), GitLabError> {
        let mut nodes: Vec<Value> = Vec::new();
        let mut after = after.map(str::to_owned);
        let mut size = rows;
        while nodes.len() < rows {
            let first = size.min(rows - nodes.len());
            let answer = self
                .graphql(
                    NEWEST_EPICS_QUERY,
                    json!({ "path": group.as_str(), "after": after, "first": first }),
                    Idempotency::Read,
                    cancellation,
                )
                .await;
            let data = match answer {
                Err(error) if error.kind() == GitLabErrorKind::LimitExceeded => {
                    size = smaller_page_size(first).ok_or(error)?;
                    continue;
                }
                answer => answer?,
            };
            let connection = data
                .pointer("/group/workItems")
                .filter(|connection| !connection.is_null())
                .ok_or_else(|| not_found("GitLab returned no such group"))?;
            let (page, next) = connection_page(Some(connection))?;
            nodes.extend(page.iter().cloned());
            let Some(cursor) = next else {
                return Ok((nodes, None));
            };
            if page.is_empty() || after.as_deref() == Some(cursor) {
                return Err(malformed("GitLab connection's next page does not advance"));
            }
            after = Some(cursor.to_owned());
        }
        Ok((nodes, after))
    }

    /// When and by whom a work item's description was last edited, unparsed:
    /// its `DESCRIPTION` widget.
    ///
    /// # Errors
    /// Returns a malformed-response error when there is no such widget.
    pub async fn work_item_last_edit(
        &self,
        id: GitLabWorkItemId,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Value, GitLabError> {
        let data = self
            .graphql(
                LAST_EDIT_QUERY,
                json!({ "id": id.to_string() }),
                Idempotency::Read,
                cancellation,
            )
            .await?;
        data.pointer("/workItem/widgets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|widget| widget.get("lastEditedAt").is_some())
            .cloned()
            .ok_or_else(|| malformed("GitLab returned no description"))
    }

    /// One note by its global id, unparsed: its author and last edit time.
    ///
    /// # Errors
    /// Refuses a non-global id; returns not-found-or-no-access when GitLab
    /// answers with no note.
    pub async fn note_edit(
        &self,
        note: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Value, GitLabError> {
        if !note.starts_with("gid://gitlab/") {
            return Err(malformed("a note id is a GitLab global id"));
        }
        let mut data = self
            .graphql(
                NOTE_EDIT_QUERY,
                json!({ "id": note }),
                Idempotency::Read,
                cancellation,
            )
            .await?;
        data.get_mut("note")
            .map(Value::take)
            .filter(|note| !note.is_null())
            .ok_or_else(|| not_found("GitLab returned no such note"))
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

    /// Find the label titled exactly `title` that items in `namespace` (a group
    /// or a project) can carry, including labels of ancestor groups.
    ///
    /// # Errors
    /// Returns not-found-or-no-access when the namespace is neither a visible
    /// group nor a visible project.
    pub async fn namespace_label(
        &self,
        namespace: &GitLabNamespacePath,
        title: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Option<GitLabLabel>, GitLabError> {
        let nodes = self
            .graphql_connection(
                LABELS_QUERY,
                json!({ "path": namespace.as_str(), "search": title, "after": null }),
                |data| {
                    ["/group/labels", "/project/labels"]
                        .iter()
                        .find_map(|pointer| data.pointer(pointer).filter(|found| !found.is_null()))
                        .map(Some)
                        .ok_or_else(|| not_found("GitLab returned no such group or project"))
                },
                cancellation,
            )
            .await?;
        for node in nodes {
            let label: WireLabel = serde_json::from_value(node)
                .map_err(|_| malformed("GitLab returned an invalid label"))?;
            if label.title == title {
                return convert_label(label).map(Some);
            }
        }
        Ok(None)
    }

    /// `workItemUpdate`: title, description, state, parent, status, or labels. Returns the item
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

    /// Report whether a group can hold epics and whether its work items can
    /// block one another, from the features GitLab makes available to the
    /// group. This needs no administrator access and no tier lookup.
    ///
    /// # Errors
    /// Returns not-found-or-no-access for an unknown group, and
    /// `UnsupportedVersion` before GitLab 18.3, whose schema lacks the field.
    pub async fn epic_capabilities(
        &self,
        group: &GitLabNamespacePath,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabEpicCapabilities, GitLabError> {
        let data = self
            .graphql(
                AVAILABLE_FEATURES_QUERY,
                json!({ "path": group.as_str() }),
                Idempotency::Read,
                cancellation,
            )
            .await
            .map_err(|error| {
                if error.kind() == GitLabErrorKind::Rejected
                    && error.detail().contains(MISSING_FEATURES_FIELD)
                {
                    GitLabError::new(
                        GitLabErrorKind::UnsupportedVersion,
                        None,
                        "the epic capability probe needs GitLab 18.3 or later",
                    )
                } else {
                    error
                }
            })?;
        let features = data
            .pointer("/namespace/availableFeatures")
            .filter(|features| !features.is_null())
            .cloned()
            .ok_or_else(|| not_found("GitLab returned no such group"))?;
        let features: WireAvailableFeatures = serde_json::from_value(features)
            .map_err(|_| malformed("GitLab returned invalid available features"))?;
        Ok(GitLabEpicCapabilities {
            epics: features.has_epics_feature,
            blocking_links: features.has_blocked_issues_feature,
        })
    }

    /// `workItemCreate`: create an epic in a group. The group's own list of
    /// work item types supplies the Epic type id.
    ///
    /// # Errors
    /// Returns `FeatureUnavailable` when the group offers no Epic type, refuses
    /// an empty title or an unfenced quick action, and returns `Rejected` when
    /// the payload reports errors.
    pub async fn create_group_epic(
        &self,
        group: &GitLabNamespacePath,
        title: &str,
        description: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabWorkItem, GitLabError> {
        if title.trim().is_empty() {
            return Err(GitLabError::new(
                GitLabErrorKind::InvalidInput,
                None,
                "an epic title must not be empty",
            ));
        }
        guard_body(description)?;
        let types = self
            .graphql_connection(
                WORK_ITEM_TYPES_QUERY,
                json!({ "path": group.as_str(), "after": null }),
                |data| {
                    data.pointer("/namespace/workItemTypes")
                        .filter(|connection| !connection.is_null())
                        .map(Some)
                        .ok_or_else(|| not_found("GitLab returned no such group"))
                },
                cancellation,
            )
            .await?;
        let type_id = types
            .iter()
            .find(|node| {
                node.get("name").and_then(Value::as_str) == Some(GitLabWorkItemType::Epic.as_wire())
            })
            .and_then(|node| node.get("id").and_then(Value::as_str))
            .ok_or_else(|| {
                GitLabError::new(
                    GitLabErrorKind::FeatureUnavailable,
                    None,
                    format!("GitLab group {group} offers no Epic work item type"),
                )
            })?;
        if type_id
            .strip_prefix(GID_PREFIX)
            .and_then(|rest| rest.rsplit_once('/'))
            .is_none_or(|(class, number)| class.is_empty() || parse_iid(number).is_err())
        {
            return Err(malformed("GitLab returned an invalid work item type id"));
        }
        let input = json!({
            "namespacePath": group.as_str(),
            "title": title,
            "workItemTypeId": type_id,
            "descriptionWidget": { "description": description },
        });
        let data = self
            .graphql(
                WORK_ITEM_CREATE,
                json!({ "input": input }),
                Idempotency::Write,
                cancellation,
            )
            .await?;
        let mut payload = mutation_payload(data, "workItemCreate")?;
        let item = payload
            .get_mut("workItem")
            .map(Value::take)
            .filter(|item| !item.is_null())
            .ok_or_else(|| malformed("GitLab returned no created work item"))?;
        let item = convert_work_item(item)?;
        if item.work_item_type != GitLabWorkItemType::Epic {
            return Err(malformed("GitLab created a work item that is not an epic"));
        }
        Ok(item)
    }

    /// List a work item's linked items, every page. An item without the linked
    /// items widget has none.
    ///
    /// # Errors
    /// Returns not-found-or-no-access for an unknown work item.
    pub async fn linked_items(
        &self,
        id: GitLabWorkItemId,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabLinkedWorkItem>, GitLabError> {
        let nodes = self
            .graphql_connection(
                LINKED_ITEMS_QUERY,
                json!({ "id": id.to_string(), "after": null }),
                |data| {
                    let widgets = data
                        .pointer("/workItem/widgets")
                        .and_then(Value::as_array)
                        .ok_or_else(|| not_found("GitLab returned no such work item"))?;
                    Ok(widgets.iter().find_map(|widget| widget.get("linkedItems")))
                },
                cancellation,
            )
            .await?;
        nodes.into_iter().map(convert_linked_item).collect()
    }

    /// `workItemAddLinkedItems`: link up to ten work items to `id`.
    /// `IsBlockedBy` makes each target block `id`.
    ///
    /// # Errors
    /// Refuses an empty or oversized list or an unknown link type; returns
    /// `Rejected` when the payload reports errors.
    pub async fn add_linked_items(
        &self,
        id: GitLabWorkItemId,
        targets: &[GitLabWorkItemId],
        link_type: &GitLabIssueLinkType,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(), GitLabError> {
        let input = json!({
            "id": id.to_string(),
            "workItemsIds": linked_ids(targets)?,
            "linkType": related_link_type(link_type)?,
        });
        let data = self
            .graphql(
                ADD_LINKED_ITEMS,
                json!({ "input": input }),
                Idempotency::Write,
                cancellation,
            )
            .await?;
        mutation_payload(data, "workItemAddLinkedItems").map(drop)
    }

    /// `workItemRemoveLinkedItems`: remove every link between `id` and up to
    /// ten work items.
    ///
    /// # Errors
    /// Refuses an empty or oversized list; returns `Rejected` when the payload
    /// reports errors.
    pub async fn remove_linked_items(
        &self,
        id: GitLabWorkItemId,
        targets: &[GitLabWorkItemId],
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(), GitLabError> {
        let input = json!({ "id": id.to_string(), "workItemsIds": linked_ids(targets)? });
        let data = self
            .graphql(
                REMOVE_LINKED_ITEMS,
                json!({ "input": input }),
                Idempotency::Write,
                cancellation,
            )
            .await?;
        mutation_payload(data, "workItemRemoveLinkedItems").map(drop)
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

    /// A merge request's lines added and deleted, from `diffStatsSummary`;
    /// `None` when GitLab gives no figure.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn merge_request_diff_stats(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Option<(u64, u64)>, GitLabError> {
        let data = self
            .graphql(
                MERGE_REQUEST_DIFF_STATS,
                json!({ "path": project.as_str(), "iid": iid.to_string() }),
                Idempotency::Read,
                cancellation,
            )
            .await?;
        let figure = |name: &str| {
            data.pointer(&format!("/project/mergeRequest/diffStatsSummary/{name}"))
                .and_then(Value::as_u64)
        };
        Ok(figure("additions").zip(figure("deletions")))
    }

    /// Every mergeability check GitLab runs on a merge request, in its
    /// order, each as its identifier and status (`SUCCESS`, `FAILED`,
    /// `CHECKING`, `INACTIVE` or `WARNING`). GitLab runs them all here,
    /// where the REST `detailed_merge_status` names only the first that
    /// fails.
    ///
    /// # Errors
    /// Returns a typed error, or a malformed-response error for an answer
    /// with no checks or a check missing either field.
    pub async fn merge_request_mergeability_checks(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<(String, String)>, GitLabError> {
        let data = self
            .graphql(
                MERGEABILITY_CHECKS,
                json!({ "path": project.as_str(), "iid": iid.to_string() }),
                Idempotency::Read,
                cancellation,
            )
            .await?;
        let field =
            |check: &Value, name: &str| check.get(name).and_then(Value::as_str).map(str::to_owned);
        data.pointer("/project/mergeRequest/mergeabilityChecks")
            .and_then(Value::as_array)
            .filter(|checks| !checks.is_empty())
            .and_then(|checks| {
                checks
                    .iter()
                    .map(|check| field(check, "identifier").zip(field(check, "status")))
                    .collect::<Option<Vec<_>>>()
            })
            .ok_or_else(|| malformed("GitLab returned no mergeability checks"))
    }

    /// The notes of one work item (an epic's comments), oldest first.
    ///
    /// # Errors
    /// Returns a typed error or a malformed-response error.
    pub async fn work_item_notes(
        &self,
        id: GitLabWorkItemId,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabWorkItemNote>, GitLabError> {
        let rows = self
            .work_item_note_rows(WORK_ITEM_NOTES_QUERY, id, cancellation)
            .await?;
        Ok(rows
            .iter()
            .filter(|note| note.get("system").and_then(Value::as_bool) != Some(true))
            .map(work_item_note)
            .collect())
    }

    /// The notes of a work item, its system notes and the description
    /// versions they made included, each row unparsed, oldest first.
    ///
    /// # Errors
    /// Returns a typed error or a malformed-response error.
    pub async fn work_item_history(
        &self,
        id: GitLabWorkItemId,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<Value>, GitLabError> {
        self.work_item_note_rows(WORK_ITEM_HISTORY_QUERY, id, cancellation)
            .await
    }

    /// Every note of a work item, every page of every discussion, oldest
    /// first across discussions; notes of one time are in id order.
    async fn work_item_note_rows(
        &self,
        document: &str,
        id: GitLabWorkItemId,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<Value>, GitLabError> {
        let mut notes = Vec::new();
        let mut after: Option<String> = None;
        let mut size = LIST_PAGE_SIZES[0];
        // The pages read so far, counted in pages of 100.
        let mut read = 0;
        while read < NOTE_PAGES * LIST_PAGE_SIZES[0] {
            let answer = self
                .graphql(
                    document,
                    json!({ "id": id.to_string(), "after": after, "first": size }),
                    Idempotency::Read,
                    cancellation,
                )
                .await;
            let data = match answer {
                Err(error) if error.kind() == GitLabErrorKind::LimitExceeded => {
                    size = smaller_page_size(size).ok_or_else(|| {
                        limit_exceeded(&format!(
                            "the notes of work item {id}: one discussion alone passes the {}-byte response limit",
                            self.policy.body_bytes()
                        ))
                    })?;
                    continue;
                }
                answer => answer?,
            };
            read += size;
            let (discussions, next) = connection_page(discussions(&data)?)?;
            for discussion in discussions {
                let (rows, mut more) = connection_page(discussion.get("notes"))?;
                notes.extend(rows.iter().cloned());
                // The rest of a long discussion: the same page of discussions,
                // its notes after this one's cursor.
                let mut page;
                let mut pages = 1;
                while let Some(cursor) = more {
                    if pages == NOTE_PAGES {
                        return Err(malformed(
                            "GitLab returned more note pages than larch reads",
                        ));
                    }
                    pages += 1;
                    page = self
                        .graphql(
                            document,
                            json!({ "id": id.to_string(), "after": after, "first": size, "notes": cursor }),
                            Idempotency::Read,
                            cancellation,
                        )
                        .await?;
                    let same = connection_page(self::discussions(&page)?)?
                        .0
                        .iter()
                        .find(|other| {
                            other.get("id").is_some_and(Value::is_string)
                                && other.get("id") == discussion.get("id")
                        })
                        .ok_or_else(|| malformed("GitLab lost a discussion between its pages"))?;
                    let (rows, next) = connection_page(same.get("notes"))?;
                    notes.extend(rows.iter().cloned());
                    more = next;
                }
            }
            match next {
                Some(cursor) => after = Some(cursor.to_owned()),
                None => return in_time_order(notes),
            }
        }
        Err(malformed(
            "GitLab returned more note pages than larch reads",
        ))
    }

    /// `createNote`: add a note to a work item. Returns the note's global id.
    ///
    /// # Errors
    /// Refuses a quick-action-bearing body; returns `Rejected` when the
    /// payload reports errors.
    pub async fn create_work_item_note(
        &self,
        id: GitLabWorkItemId,
        body: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<String, GitLabError> {
        guard_body(body)?;
        let input = json!({ "noteableId": id.to_string(), "body": body });
        let data = self
            .graphql(
                CREATE_NOTE,
                json!({ "input": input }),
                Idempotency::Write,
                cancellation,
            )
            .await?;
        let payload = mutation_payload(data, "createNote")?;
        payload
            .pointer("/note/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| malformed("GitLab returned no note id"))
    }

    /// `updateNote`: replace one note's body.
    ///
    /// # Errors
    /// Refuses a quick-action-bearing body or a non-global id; returns
    /// `Rejected` when the payload reports errors.
    pub async fn update_work_item_note(
        &self,
        note: &str,
        body: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(), GitLabError> {
        guard_body(body)?;
        if !note.starts_with("gid://gitlab/") {
            return Err(malformed("a note id is a GitLab global id"));
        }
        let input = json!({ "id": note, "body": body });
        let data = self
            .graphql(
                UPDATE_NOTE,
                json!({ "input": input }),
                Idempotency::Write,
                cancellation,
            )
            .await?;
        mutation_payload(data, "updateNote").map(drop)
    }

    /// `destroyNote`: delete one note.
    ///
    /// # Errors
    /// Refuses a non-global id; returns `Rejected` when the payload reports
    /// errors.
    pub async fn destroy_work_item_note(
        &self,
        note: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(), GitLabError> {
        if !note.starts_with("gid://gitlab/") {
            return Err(malformed("a note id is a GitLab global id"));
        }
        let data = self
            .graphql(
                DESTROY_NOTE,
                json!({ "input": { "id": note } }),
                Idempotency::Write,
                cancellation,
            )
            .await?;
        mutation_payload(data, "destroyNote").map(drop)
    }
}

/// One work item note: its global id, author, and body.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabWorkItemNote {
    pub id: String,
    pub author: String,
    pub author_id: u64,
    pub body: String,
}

/// The rows of one page of a connection, and the cursor of its next page if
/// there is one. An answer without its rows or its page info is an error: it
/// could be missing rows.
fn connection_page(connection: Option<&Value>) -> Result<(&[Value], Option<&str>), GitLabError> {
    let rows = connection
        .and_then(|connection| connection.get("nodes"))
        .and_then(Value::as_array)
        .ok_or_else(|| malformed("GitLab connection has no nodes"))?;
    let info = connection.and_then(|connection| connection.get("pageInfo"));
    let more = info
        .and_then(|info| info.get("hasNextPage"))
        .and_then(Value::as_bool)
        .ok_or_else(|| malformed("GitLab connection has no page info"))?;
    let cursor = info
        .and_then(|info| info.get("endCursor"))
        .and_then(Value::as_str);
    if more && cursor.is_none() {
        return Err(malformed("GitLab connection has a next page but no cursor"));
    }
    Ok((rows, cursor.filter(|_| more)))
}

/// The discussions of a work item's answer, if it has the connection.
fn discussions(data: &Value) -> Result<Option<&Value>, GitLabError> {
    Ok(data
        .pointer("/workItem/widgets")
        .and_then(Value::as_array)
        .ok_or_else(|| not_found("GitLab returned no such work item"))?
        .iter()
        .find_map(|widget| widget.get("discussions")))
}

/// Notes by creation time, then id.
fn in_time_order(notes: Vec<Value>) -> Result<Vec<Value>, GitLabError> {
    let mut timed = notes
        .into_iter()
        .map(|note| {
            let text = |key: &str| note.get(key).and_then(Value::as_str);
            let created = text("createdAt").and_then(|at| at.parse::<jiff::Timestamp>().ok());
            let (Some(created), Some(id)) = (created, text("id")) else {
                return Err(malformed("a GitLab note has no id or creation time"));
            };
            let number = id.rsplit('/').next().and_then(|id| id.parse::<u64>().ok());
            Ok(((created, number, id.to_owned()), note))
        })
        .collect::<Result<Vec<_>, _>>()?;
    timed.sort_by(|(one, _), (other, _)| one.cmp(other));
    Ok(timed.into_iter().map(|(_, note)| note).collect())
}

fn work_item_note(note: &Value) -> GitLabWorkItemNote {
    let text = |pointer: &str| {
        note.pointer(pointer)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let author_id = text("/author/id")
        .strip_prefix("gid://gitlab/User/")
        .and_then(|id| id.parse().ok())
        .unwrap_or(0);
    GitLabWorkItemNote {
        id: text("/id"),
        author: text("/author/username"),
        author_id,
        body: text("/body"),
    }
}

/// Pages of 100 discussions read from one work item.
const NOTE_PAGES: usize = 50;
macro_rules! work_item_notes_query {
    ($fields:literal) => {
        concat!(
            "query($id: WorkItemID!, $after: String, $first: Int!, $notes: String) { workItem(id: $id) { widgets { \
             ... on WorkItemWidgetNotes { discussions(first: $first, after: $after) { pageInfo { hasNextPage endCursor } nodes { id \
             notes(first: 100, after: $notes) { pageInfo { hasNextPage endCursor } nodes { \
             id body system createdAt author { id username }",
            $fields,
            " } } } } } } } }"
        )
    };
}
const WORK_ITEM_NOTES_QUERY: &str = work_item_notes_query!("");
const WORK_ITEM_HISTORY_QUERY: &str =
    work_item_notes_query!(" systemNoteMetadata { descriptionVersion { id } }");
const LAST_EDIT_QUERY: &str = "query($id: WorkItemID!) { workItem(id: $id) { widgets { \
     ... on WorkItemWidgetDescription { lastEditedAt lastEditedBy { id username } } } } }";
const NOTE_EDIT_QUERY: &str =
    "query($id: NoteID!) { note(id: $id) { author { id username } lastEditedAt } }";
const NEWEST_EPICS_QUERY: &str = "query($path: ID!, $after: String, $first: Int!) { group(fullPath: $path) { \
     workItems(types: [EPIC], sort: CREATED_DESC, first: $first, after: $after) { \
     pageInfo { hasNextPage endCursor } nodes { iid title state webUrl reference(full: true) \
     author { id username } widgets { ... on WorkItemWidgetDescription { description } } } } } }";
const CREATE_NOTE: &str = "mutation($input: CreateNoteInput!) { createNote(input: $input) { \
     note { id } errors } }";
const UPDATE_NOTE: &str = "mutation($input: UpdateNoteInput!) { updateNote(input: $input) { \
     note { id } errors } }";
const DESTROY_NOTE: &str =
    "mutation($input: DestroyNoteInput!) { destroyNote(input: $input) { errors } }";
