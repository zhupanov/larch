//! The GitLab epic forge against a stateful loopback GitLab. Its REST and
//! GraphQL answers follow GitLab's API documentation; it models group epics,
//! project issues, the hierarchy widget, linked items, and state events.

#[cfg(test)]
mod gitlab_epic_forge_tests {
    use super::super::{GitLabEpicForge, child_reference, epic_reference, item_state};
    use crate::gitlab::{GitLabClient, GitLabCredentialSource, GlabCredentialSource};
    use larch_core::{
        ExternalProcessRunner,
        epic_forge::{EpicForge, EpicForgeError, EpicForgeErrorKind, ItemCloser, ItemState},
        forge::{EpicChildRef, EpicRef},
        gitlab::{GitLabHost, GitLabTransportPolicy, GitLabWorkItemState},
    };
    use larch_test_support::{
        EpicScenarioWorld, FakeProcessRunner, HttpResponse, HttpResponseBuilder, IssueServiceStub,
        NeverCancelled, ProcessOutputBuilder, StubRequest, run_epic_forge_scenarios,
    };
    use serde_json::{Value, json};
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
    };

    const EPIC_TYPE_ID: &str = "gid://gitlab/WorkItems::Type/8";

    #[derive(Clone)]
    struct Item {
        namespace: String,
        iid: u64,
        kind: &'static str,
        title: String,
        description: String,
        open: bool,
        parent: Option<u64>,
        merge_request_closer: Option<u64>,
    }

    #[derive(Default)]
    #[allow(clippy::struct_excessive_bools)] // Each flag switches one fake GitLab behavior.
    struct Model {
        items: BTreeMap<u64, Item>,
        /// `(blocked, blocker)` pairs.
        blocked_by: Vec<(u64, u64)>,
        /// `relates_to` pairs.
        related: Vec<(u64, u64)>,
        /// Items GitLab hides from the token in linked items.
        hidden: Vec<u64>,
        personal: bool,
        /// Accept every write but change nothing, so read-backs fail.
        drop_writes: bool,
        no_epic_type: bool,
        /// The status by item, for an item that has the status widget.
        statuses: BTreeMap<u64, Option<&'static str>>,
        /// Fields to answer in place of an item's own.
        answers: BTreeMap<u64, Value>,
        /// Answer like GitLab 18.1, whose schema lacks `availableFeatures`.
        old_version: bool,
    }

    fn response(status: u16, body: &Value) -> HttpResponse {
        HttpResponseBuilder::new(status)
            .header("content-type", "application/json")
            .expect("content type")
            .body(body.to_string())
            .build()
            .expect("response")
    }

    fn gid(id: u64) -> String {
        format!("gid://gitlab/WorkItem/{id}")
    }

    fn id_from(gid: &Value) -> u64 {
        gid.as_str()
            .and_then(|text| text.strip_prefix("gid://gitlab/WorkItem/"))
            .and_then(|number| number.parse().ok())
            .expect("work item gid")
    }

    impl Model {
        fn seeded() -> Self {
            let mut model = Self::default();
            for (iid, title) in [(1, "Ship epics"), (6, "Parent"), (7, "Nested")] {
                model.insert(Item::epic(iid, title));
            }
            for iid in [2, 3, 4, 5, 8] {
                model.insert(Item::issue(iid));
            }
            let closed = model.items.get_mut(&204).expect("closed leaf");
            closed.open = false;
            closed.merge_request_closer = Some(9);
            for (parent, child) in [(101, 202), (101, 203), (101, 204), (106, 107), (106, 208)] {
                model.items.get_mut(&child).expect("child").parent = Some(parent);
            }
            model
        }

        fn insert(&mut self, item: Item) {
            let id = if item.kind == "Epic" { 100 } else { 200 } + item.iid;
            self.items.insert(id, item);
        }

        fn find(&self, namespace: &str, iid: u64) -> Option<u64> {
            self.items
                .iter()
                .find(|(_, item)| item.namespace == namespace && item.iid == iid)
                .map(|(id, _)| *id)
        }

        fn reference(&self, id: u64) -> String {
            let item = &self.items[&id];
            let mark = if item.kind == "Epic" { '&' } else { '#' };
            format!("{}{mark}{}", item.namespace, item.iid)
        }

        fn work_item(&self, id: u64) -> Value {
            let item = &self.items[&id];
            let mut value = json!({
                "id": gid(id),
                "iid": item.iid.to_string(),
                "title": item.title,
                "state": if item.open { "OPEN" } else { "CLOSED" },
                "reference": self.reference(id),
                "workItemType": { "name": item.kind },
                "widgets": [
                    { "type": "DESCRIPTION", "description": item.description },
                    { "type": "LABELS", "labels": Self::connection(&[]) },
                    { "type": "HIERARCHY", "parent": item.parent.map(|parent| json!({ "id": gid(parent) })) },
                    { "type": "NOTES" },
                ],
            });
            if let Some(name) = self.statuses.get(&id) {
                let status =
                    name.map(|name| json!({ "id": "gid://gitlab/Status/1", "name": name }));
                value["widgets"]
                    .as_array_mut()
                    .expect("widgets")
                    .push(json!({ "type": "STATUS", "status": status }));
            }
            if let Some(Value::Object(answer)) = self.answers.get(&id) {
                for (field, answered) in answer {
                    value[field] = answered.clone();
                }
            }
            value
        }

        fn connection(nodes: &[Value]) -> Value {
            json!({ "pageInfo": { "hasNextPage": false, "endCursor": null }, "nodes": nodes })
        }

        fn handle(&mut self, request: &StubRequest) -> HttpResponse {
            if request.path == "/api/graphql" {
                let body: Value = serde_json::from_slice(&request.body).expect("graphql body");
                let query = body["query"].as_str().expect("query").to_owned();
                if self.old_version && query.contains("availableFeatures") {
                    return response(
                        200,
                        &json!({ "errors": [{ "message": "Field 'availableFeatures' doesn't exist on type 'Namespace'" }] }),
                    );
                }
                return response(
                    200,
                    &json!({ "data": self.graphql(&query, &body["variables"]) }),
                );
            }
            let path = request.path.split('?').next().unwrap_or_default();
            let rest = path
                .strip_prefix("/api/v4/projects/g%2Fp")
                .expect("project route");
            let segments: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
            match segments.as_slice() {
                [] => response(
                    200,
                    &json!({
                        "id": 42, "path_with_namespace": "g/p", "merge_method": "merge",
                        "namespace": { "id": 3, "full_path": "g", "kind": if self.personal { "user" } else { "group" } },
                    }),
                ),
                ["issues", iid] => self.rest_issue(iid),
                ["issues", iid, "resource_state_events"] => self.rest_events(iid),
                _ => response(404, &json!({ "message": "404 Not found" })),
            }
        }

        fn rest_issue(&self, iid: &str) -> HttpResponse {
            let iid: u64 = iid.parse().expect("iid");
            let Some(id) = self.find("g/p", iid) else {
                return response(404, &json!({ "message": "404 Not found" }));
            };
            let item = &self.items[&id];
            response(
                200,
                &json!({
                    "id": 1000 + iid, "iid": iid, "project_id": 42, "title": item.title,
                    "description": null, "state": if item.open { "opened" } else { "closed" },
                    "labels": [], "web_url": format!("https://gitlab.example.com/g/p/-/issues/{iid}"),
                }),
            )
        }

        fn rest_events(&self, iid: &str) -> HttpResponse {
            let id = self.find("g/p", iid.parse().expect("iid")).expect("issue");
            let events: Vec<Value> = self.items[&id]
            .merge_request_closer
            .iter()
            .map(|merge_request| {
                json!({ "id": 1, "state": "closed", "source_merge_request_id": merge_request })
            })
            .collect();
            response(200, &Value::Array(events))
        }

        fn graphql(&mut self, query: &str, variables: &Value) -> Value {
            let input = &variables["input"];
            if query.contains("workItemCreate(") {
                return self.create(input);
            }
            if query.contains("workItemUpdate(") {
                return self.update(input);
            }
            if self.drop_writes && query.contains("LinkedItems(") {
                return json!({ "workItemAddLinkedItems": { "message": "", "errors": [] } });
            }
            if query.contains("workItemAddLinkedItems(") {
                let blocked = id_from(&input["id"]);
                assert_eq!(input["linkType"], "BLOCKED_BY");
                for target in input["workItemsIds"].as_array().expect("ids") {
                    self.blocked_by.push((blocked, id_from(target)));
                }
                return json!({ "workItemAddLinkedItems": { "message": "linked", "errors": [] } });
            }
            if query.contains("workItemRemoveLinkedItems(") {
                let item = id_from(&input["id"]);
                for target in input["workItemsIds"].as_array().expect("ids") {
                    let target = id_from(target);
                    self.blocked_by
                        .retain(|pair| *pair != (item, target) && *pair != (target, item));
                }
                return json!({ "workItemRemoveLinkedItems": { "message": "unlinked", "errors": [] } });
            }
            if query.contains("linkedItems(") {
                return self.linked(id_from(&variables["id"]));
            }
            if query.contains("children(") {
                let parent = id_from(&variables["id"]);
                let children: Vec<Value> = self
                    .items
                    .iter()
                    .filter(|(_, item)| item.parent == Some(parent))
                    .map(|(id, _)| self.work_item(*id))
                    .collect();
                return json!({ "workItem": { "widgets": [
                { "type": "HIERARCHY", "children": Self::connection(&children) },
            ] } });
            }
            if query.contains("availableFeatures") {
                return json!({ "namespace": { "availableFeatures": {
                "hasEpicsFeature": true, "hasBlockedIssuesFeature": true,
            } } });
            }
            if query.contains("workItemTypes(") {
                let mut types =
                    vec![json!({ "id": "gid://gitlab/WorkItems::Type/1", "name": "Issue" })];
                if !self.no_epic_type {
                    types.push(json!({ "id": EPIC_TYPE_ID, "name": "Epic" }));
                }
                return json!({ "namespace": { "workItemTypes": Self::connection(&types) } });
            }
            let path = variables["path"].as_str().expect("path");
            let iid: u64 = variables["iid"]
                .as_str()
                .expect("iid")
                .parse()
                .expect("iid");
            let found = self.find(path, iid);
            if query.contains("project(fullPath") {
                let nodes: Vec<Value> = found
                    .map(|id| json!({ "id": gid(id) }))
                    .into_iter()
                    .collect();
                return json!({ "project": { "workItems": { "nodes": nodes } } });
            }
            json!({ "namespace": { "workItem": found.map(|id| self.work_item(id)) } })
        }

        fn create(&mut self, input: &Value) -> Value {
            assert_eq!(input["workItemTypeId"], EPIC_TYPE_ID);
            let namespace = input["namespacePath"].as_str().expect("namespace");
            let iid = self
                .items
                .values()
                .filter(|item| item.namespace == namespace)
                .map(|item| item.iid)
                .max()
                .unwrap_or_default()
                + 1;
            let mut item = Item::epic(iid, input["title"].as_str().expect("title"));
            input["descriptionWidget"]["description"]
                .as_str()
                .unwrap_or_default()
                .clone_into(&mut item.description);
            self.insert(item);
            json!({ "workItemCreate": { "workItem": self.work_item(100 + iid), "errors": [] } })
        }

        fn update(&mut self, input: &Value) -> Value {
            let id = id_from(&input["id"]);
            if self.drop_writes {
                return json!({ "workItemUpdate": { "workItem": self.work_item(id), "errors": [] } });
            }
            let item = self.items.get_mut(&id).expect("item");
            if let Some(parent) = input.pointer("/hierarchyWidget/parentId") {
                item.parent = Some(id_from(parent));
            }
            if input["stateEvent"] == "CLOSE" {
                item.open = false;
            }
            json!({ "workItemUpdate": { "workItem": self.work_item(id), "errors": [] } })
        }

        fn linked(&self, id: u64) -> Value {
            let nodes: Vec<Value> = self
                .blocked_by
                .iter()
                .map(|(blocked, blocker)| ("is_blocked_by", "blocks", *blocked, *blocker))
                .chain(
                    self.related
                        .iter()
                        .map(|(left, right)| ("relates_to", "relates_to", *left, *right)),
                )
                .filter_map(|(forward, backward, left, right)| {
                    if left == id {
                        Some((forward, right))
                    } else if right == id {
                        Some((backward, left))
                    } else {
                        None
                    }
                })
                .map(|(link_type, other)| {
                    let item = (!self.hidden.contains(&other)).then(|| self.work_item(other));
                    json!({ "linkType": link_type, "workItem": item })
                })
                .collect();
            json!({ "workItem": { "widgets": [
            { "type": "LINKED_ITEMS", "linkedItems": Self::connection(&nodes) },
        ] } })
        }
    }

    impl Item {
        fn epic(iid: u64, title: &str) -> Self {
            Self {
                namespace: "g".to_owned(),
                iid,
                kind: "Epic",
                title: title.to_owned(),
                description: String::new(),
                open: true,
                parent: None,
                merge_request_closer: None,
            }
        }

        fn issue(iid: u64) -> Self {
            Self::in_project(iid, "Issue")
        }

        fn in_project(iid: u64, kind: &'static str) -> Self {
            Self {
                namespace: "g/p".to_owned(),
                iid,
                kind,
                title: format!("Leaf {iid}"),
                description: String::new(),
                open: true,
                parent: None,
                merge_request_closer: None,
            }
        }
    }

    fn token_source() -> Box<dyn GitLabCredentialSource> {
        let runner: Arc<dyn ExternalProcessRunner> = Arc::new(FakeProcessRunner::new([Ok(
            ProcessOutputBuilder::success()
                .stdout(b"glpat-epic\n".to_vec())
                .build(),
        )]));
        let cwd = std::env::current_dir().expect("cwd");
        Box::new(GlabCredentialSource::new(runner, &cwd, host()))
    }

    fn host() -> GitLabHost {
        GitLabHost::parse("gitlab.example.com").expect("host")
    }

    async fn start(model: Model) -> (Arc<Mutex<Model>>, IssueServiceStub, GitLabClient) {
        let model = Arc::new(Mutex::new(model));
        let served = Arc::clone(&model);
        let stub = IssueServiceStub::start_with_handler(move |request| {
            served.lock().expect("model").handle(request)
        })
        .expect("stateful GitLab stub");
        let client = GitLabClient::for_test(
            stub.base_url(),
            token_source(),
            GitLabTransportPolicy::for_host(host()),
        )
        .await
        .expect("client");
        (model, stub, client)
    }

    fn kind<T: std::fmt::Debug>(result: Result<T, EpicForgeError>) -> EpicForgeErrorKind {
        result.expect_err("must fail").kind()
    }

    #[tokio::test]
    async fn the_gitlab_epic_forge_passes_the_shared_scenarios() {
        let world = EpicScenarioWorld::gitlab();
        let (model, stub, client) = start(Model::seeded()).await;
        let forge = GitLabEpicForge::new(&client)
            .with_lifecycle(larch_core::gitlab::GitLabLifecycleConfig::default());
        run_epic_forge_scenarios(&forge, &world).await;
        let model = model.lock().expect("model");
        // GitLab never makes a leaf block its epic: the only link is between leaves,
        // and the scenarios removed it again.
        assert_eq!(model.blocked_by, []);
        assert_eq!(model.items[&205].parent, Some(101));
        drop(model);
        stub.finish().expect("stub");
    }

    #[tokio::test]
    async fn the_gitlab_epic_forge_refuses_personal_namespaces_and_non_epics() {
        let world = EpicScenarioWorld::gitlab();
        let (model, stub, client) = start(Model::seeded()).await;
        let forge = GitLabEpicForge::new(&client)
            .with_lifecycle(larch_core::gitlab::GitLabLifecycleConfig::default());
        let cancel = &NeverCancelled;
        let EpicRef::GitLab { group, .. } = &world.epic else {
            unreachable!("gitlab world");
        };
        let nested_as_child = EpicChildRef::GitLab {
            project: larch_core::gitlab::GitLabProjectPath::parse("g/p").expect("project"),
            iid: 2,
        };
        // An issue iid addressed as an epic in the group finds no epic.
        let missing = EpicRef::GitLab {
            group: group.clone(),
            iid: 2,
        };
        assert_eq!(
            kind(forge.read_epic(&missing, cancel).await),
            EpicForgeErrorKind::NotFound
        );
        model
            .lock()
            .expect("model")
            .items
            .get_mut(&202)
            .expect("leaf")
            .kind = "Epic";
        assert_eq!(
            kind(
                forge
                    .add_child(&world.nesting_epic, &nested_as_child, cancel)
                    .await
            ),
            EpicForgeErrorKind::NestedEpic
        );
        model.lock().expect("model").personal = true;
        assert_eq!(
            kind(forge.capabilities(&world.project, cancel).await),
            EpicForgeErrorKind::PersonalNamespace
        );
        assert_eq!(
            kind(forge.create_epic(&world.project, "t", "", cancel).await),
            EpicForgeErrorKind::PersonalNamespace
        );
        // A named group never asks for the project's own namespace.
        let in_group = GitLabEpicForge::new(&client).in_group(group.clone());
        assert!(
            in_group
                .capabilities(&world.project, cancel)
                .await
                .expect("named group")
                .epics
        );
        let created = in_group
            .create_epic(&world.project, "Named", "", cancel)
            .await
            .expect("created in the named group");
        assert!(matches!(
            created.reference,
            EpicRef::GitLab { group: ref home, .. } if home == group
        ));
        stub.finish().expect("stub");
    }

    #[tokio::test]
    async fn a_blocker_write_reads_the_configured_status_of_its_target() {
        let (model, stub, client) = start(Model::seeded()).await;
        let lifecycle = larch_core::gitlab::GitLabLifecycleConfig::from_lookup(|name| {
            (name == "LARCH_GITLAB_STATUS_DONE").then(|| "Released".to_owned())
        })
        .expect("lifecycle");
        let unbound = GitLabEpicForge::new(&client);
        let forge = GitLabEpicForge::new(&client).with_lifecycle(lifecycle);
        let cancel = &NeverCancelled;
        let project = larch_core::gitlab::GitLabProjectPath::parse("g/p").expect("project");
        let item = |iid| EpicChildRef::GitLab {
            project: project.clone(),
            iid,
        };
        assert_eq!(
            kind(unbound.add_leaf_blocker(&item(2), &item(3), cancel).await),
            EpicForgeErrorKind::Conflict,
            "without the configured names the lifecycle is unread"
        );
        for status in [Some("In progress"), Some("released"), Some(" "), None] {
            model.lock().expect("model").statuses.insert(202, status);
            assert_eq!(
                kind(forge.add_leaf_blocker(&item(2), &item(3), cancel).await),
                EpicForgeErrorKind::Conflict,
                "{status:?}"
            );
        }
        assert_eq!(
            model.lock().expect("model").blocked_by,
            [] as [(u64, u64); 0]
        );
        model
            .lock()
            .expect("model")
            .statuses
            .insert(202, Some("To do"));
        assert_eq!(
            forge
                .add_leaf_blocker(&item(2), &item(3), cancel)
                .await
                .expect("an open target gains the blocker"),
            larch_core::epic_forge::EpicMutation::Applied
        );
        stub.finish().expect("stub");
    }

    #[tokio::test]
    async fn a_blocker_write_needs_complete_evidence_of_the_item_it_changes() {
        let (model, stub, client) = start(Model::seeded()).await;
        let forge = GitLabEpicForge::new(&client)
            .with_lifecycle(larch_core::gitlab::GitLabLifecycleConfig::default());
        let cancel = &NeverCancelled;
        let project = larch_core::gitlab::GitLabProjectPath::parse("g/p").expect("project");
        let item = |iid| EpicChildRef::GitLab {
            project: project.clone(),
            iid,
        };
        let labels = |connection: Value| json!({ "type": "LABELS", "labels": connection });
        let text = json!({ "type": "DESCRIPTION", "description": "x" });
        let null_text = json!({ "type": "DESCRIPTION", "description": null });
        let whole = labels(Model::connection(&[]));
        let status = |name| json!({ "type": "STATUS", "status": { "id": "gid://gitlab/Status/1", "name": name } });
        let refused = [
            json!({ "id": gid(203) }),
            json!({ "iid": "3" }),
            json!({ "title": "" }),
            json!({ "widgets": [] }),
            json!({ "widgets": [{ "type": "DESCRIPTION" }, whole] }),
            json!({ "widgets": [text] }),
            json!({ "widgets": [text, { "type": "LABELS" }] }),
            json!({ "widgets": [text, labels(Value::Null)] }),
            json!({ "widgets": [text, labels(json!({ "nodes": [] }))] }),
            json!({ "widgets": [text, labels(json!({ "pageInfo": { "hasNextPage": false } }))] }),
            json!({ "widgets": [text, labels(json!({
                "pageInfo": { "hasNextPage": true }, "nodes": [],
            }))] }),
            json!({ "widgets": [text, text, whole] }),
            json!({ "widgets": [text, whole, whole] }),
            json!({ "widgets": [text, whole, status("In progress"), status("To do")] }),
            json!({ "widgets": [text, whole, {}] }),
        ];
        // Both the add and the remove check; the seeded link gives each a write.
        for (present, links) in [(true, vec![]), (false, vec![(202, 203)])] {
            model.lock().expect("model").blocked_by.clone_from(&links);
            for answer in &refused {
                model
                    .lock()
                    .expect("model")
                    .answers
                    .insert(202, answer.clone());
                let outcome = if present {
                    forge.add_leaf_blocker(&item(2), &item(3), cancel).await
                } else {
                    forge.remove_leaf_blocker(&item(2), &item(3), cancel).await
                };
                assert_eq!(kind(outcome), EpicForgeErrorKind::Conflict, "{answer}");
                assert_eq!(model.lock().expect("model").blocked_by, links, "{answer}");
            }
        }
        model.lock().expect("model").blocked_by.clear();
        model
            .lock()
            .expect("model")
            .answers
            .insert(202, json!({ "widgets": [null_text, whole] }));
        assert_eq!(
            forge
                .add_leaf_blocker(&item(2), &item(3), cancel)
                .await
                .expect("a null description is an empty one"),
            larch_core::epic_forge::EpicMutation::Applied
        );
        stub.finish().expect("stub");
    }

    #[tokio::test]
    // One stateful conversation walks every fail-closed branch in order.
    #[allow(clippy::too_many_lines)]
    async fn the_gitlab_epic_forge_fails_closed_on_unproven_and_unsupported_shapes() {
        let world = EpicScenarioWorld::gitlab();
        let mut seeded = Model::seeded();
        let mut task = Item::in_project(9, "Task");
        task.parent = Some(106);
        seeded.insert(task);
        seeded.insert(Item::epic(10, "Empty"));
        let (model, stub, client) = start(seeded).await;
        let forge = GitLabEpicForge::new(&client)
            .with_lifecycle(larch_core::gitlab::GitLabLifecycleConfig::default());
        let cancel = &NeverCancelled;
        let project = larch_core::gitlab::GitLabProjectPath::parse("g/p").expect("project");
        let item = |iid| EpicChildRef::GitLab {
            project: project.clone(),
            iid,
        };
        let EpicRef::GitLab { group, .. } = &world.epic else {
            unreachable!("gitlab world");
        };
        let empty = EpicRef::GitLab {
            group: group.clone(),
            iid: 10,
        };
        let set = |change: &dyn Fn(&mut Model)| change(&mut model.lock().expect("model"));

        assert_eq!(
            kind(forge.list_children(&world.nesting_epic, cancel).await),
            EpicForgeErrorKind::MalformedResponse
        );
        assert_eq!(
            kind(forge.add_child(&world.epic, &item(9), cancel).await),
            EpicForgeErrorKind::InvalidInput
        );
        set(&|model| model.related.push((202, 203)));
        assert_eq!(
            kind(forge.add_leaf_blocker(&item(2), &item(3), cancel).await),
            EpicForgeErrorKind::Conflict
        );
        set(&|model| {
            model.related.clear();
            model.blocked_by.push((202, 106));
        });
        assert_eq!(
            kind(forge.list_children(&world.epic, cancel).await),
            EpicForgeErrorKind::Unavailable
        );
        set(&|model| {
            model.blocked_by = vec![(202, 205)];
            model.hidden.push(205);
        });
        assert_eq!(
            kind(forge.list_children(&world.epic, cancel).await),
            EpicForgeErrorKind::Permission
        );
        set(&|model| {
            model.blocked_by.clear();
            model.drop_writes = true;
        });
        assert_eq!(
            kind(forge.add_child(&world.epic, &item(5), cancel).await),
            EpicForgeErrorKind::Ambiguous
        );
        assert_eq!(
            kind(forge.add_leaf_blocker(&item(3), &item(5), cancel).await),
            EpicForgeErrorKind::Ambiguous
        );
        assert_eq!(
            kind(forge.close_epic(&empty, cancel).await),
            EpicForgeErrorKind::Ambiguous
        );
        set(&|model| model.no_epic_type = true);
        assert_eq!(
            kind(forge.create_epic(&world.project, "t", "", cancel).await),
            EpicForgeErrorKind::Unavailable
        );
        set(&|model| model.old_version = true);
        assert_eq!(
            kind(forge.capabilities(&world.project, cancel).await),
            EpicForgeErrorKind::Unavailable
        );
        stub.finish().expect("stub");
    }

    #[test]
    fn gitlab_references_and_states_convert() {
        assert_eq!(
            epic_reference("g/sub&7").expect("ampersand").to_string(),
            "g/sub&7"
        );
        assert_eq!(
            epic_reference("g/sub#7").expect("hash").to_string(),
            "g/sub&7"
        );
        assert_eq!(
            epic_reference("nothing").expect_err("bad").kind(),
            EpicForgeErrorKind::MalformedResponse
        );
        assert_eq!(
            child_reference("g&7")
                .expect_err("an epic is not a child issue")
                .kind(),
            EpicForgeErrorKind::MalformedResponse
        );
        assert_eq!(item_state(&GitLabWorkItemState::Open), ItemState::Open);
        assert_eq!(
            item_state(&GitLabWorkItemState::Other("ARCHIVED".to_owned())),
            ItemState::Closed
        );
        assert_ne!(
            ItemCloser::Other,
            ItemCloser::Commit {
                sha: "abc".to_owned()
            }
        );
    }
}
