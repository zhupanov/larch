//! The GitLab issue-mutation owner against a stateful loopback GitLab. Its
//! GraphQL answers follow GitLab's API documentation: work items with the
//! description, status, and labels widgets, `workItemUpdate`, the top-level
//! group's statuses, and label search. Nothing here talks to a live GitLab.

#[cfg(test)]
mod gitlab_issue_mutation_tests {
    use super::super::{GitLabIssueMutationOwner, GitLabMutationRequest, GitLabMutationSnapshot};
    use crate::github::LiveMutationRequest;
    use crate::gitlab::{GitLabClient, GitLabCredentialSource, GlabCredentialSource};
    use larch_core::{
        ExternalProcessRunner, GitHubIssueState, IssueMutationError, IssueMutationField,
        IssueMutationLease, env,
        gitlab::{
            GitLabHost, GitLabLifecycle, GitLabLifecycleConfig, GitLabNamespacePath,
            GitLabTransportPolicy,
        },
    };
    use larch_test_support::{
        FakeProcessRunner, HttpResponse, HttpResponseBuilder, IssueServiceResponse,
        IssueServiceStub, NeverCancelled, ProcessOutputBuilder, StubRequest,
    };
    use serde_json::{Value, json};
    use std::{
        collections::BTreeSet,
        sync::{Arc, Mutex},
    };

    const LABELS: [(&str, &str); 5] = [
        ("gid://gitlab/ProjectLabel/1", "bug"),
        ("gid://gitlab/ProjectLabel/2", "ready"),
        ("gid://gitlab/GroupLabel/3", "larch::implementing"),
        ("gid://gitlab/GroupLabel/4", "larch::done"),
        ("gid://gitlab/GroupLabel/5", "wip"),
    ];
    const DEFAULT_STATUSES: [&str; 3] = ["To do", "In progress", "Done"];
    const CUSTOM_STATUSES: [&str; 3] = ["Backlog", "Building", "Shipped"];
    /// Statuses in GitLab's done category: setting one closes the item.
    const CLOSING_STATUSES: [&str; 2] = ["Done", "Shipped"];

    #[derive(Clone)]
    struct Item {
        namespace: &'static str,
        iid: u64,
        kind: &'static str,
        title: String,
        description: String,
        open: bool,
        tick: u64,
        labels: Vec<&'static str>,
        status_widget: bool,
        labels_widget: bool,
        status: Option<&'static str>,
    }

    impl Item {
        fn issue(iid: u64, description: &str) -> Self {
            Self {
                namespace: "g/p",
                iid,
                kind: "Issue",
                title: format!("Issue {iid}"),
                description: description.to_owned(),
                open: true,
                tick: 0,
                labels: Vec::new(),
                status_widget: true,
                labels_widget: true,
                status: Some("To do"),
            }
        }

        fn epic(iid: u64, description: &str) -> Self {
            Self {
                namespace: "g",
                kind: "Epic",
                title: format!("Epic {iid}"),
                status_widget: false,
                status: None,
                ..Self::issue(iid, description)
            }
        }
    }

    #[derive(Default)]
    #[allow(clippy::struct_excessive_bools)] // One switch per way the fake GitLab fails a write.
    struct Model {
        items: Vec<Item>,
        statuses: Vec<&'static str>,
        updates: Vec<Value>,
        /// Accept every write but change nothing.
        drop_writes: bool,
        /// Apply a write, then answer it with a server error.
        fail_after_write: bool,
        /// Drop a write's connection with no answer.
        disconnect_writes: bool,
        /// Refuse every write as GitLab's GraphQL refuses a caller without
        /// the right to make it.
        deny_writes: bool,
        /// Another writer changes the item on this read (1-based).
        concurrent_edit_on_read: Option<usize>,
        reads: usize,
    }

    fn response(status: u16, body: &Value) -> HttpResponse {
        HttpResponseBuilder::new(status)
            .header("content-type", "application/json")
            .expect("content type")
            .body(body.to_string())
            .build()
            .expect("response")
    }

    fn label_title(id: &str) -> &'static str {
        LABELS
            .iter()
            .find(|(label, _)| *label == id)
            .map(|(_, title)| *title)
            .expect("known label id")
    }

    fn status_id(name: &str) -> String {
        let index = DEFAULT_STATUSES
            .iter()
            .chain(CUSTOM_STATUSES.iter())
            .position(|status| *status == name)
            .expect("known status");
        format!(
            "gid://gitlab/WorkItems::Statuses::Custom::Status/{}",
            index + 1
        )
    }

    fn status_name(id: &str) -> &'static str {
        DEFAULT_STATUSES
            .iter()
            .chain(CUSTOM_STATUSES.iter())
            .find(|name| status_id(name) == id)
            .expect("known status id")
    }

    impl Model {
        fn with(items: Vec<Item>) -> Self {
            Self {
                items,
                statuses: DEFAULT_STATUSES.to_vec(),
                ..Self::default()
            }
        }

        fn position(&self, namespace: &str, iid: u64) -> Option<usize> {
            self.items
                .iter()
                .position(|item| item.namespace == namespace && item.iid == iid)
        }

        fn json(&self, index: usize) -> Value {
            let item = &self.items[index];
            let mut widgets =
                vec![json!({ "type": "DESCRIPTION", "description": item.description })];
            if item.status_widget {
                widgets.push(json!({
                    "type": "STATUS",
                    "status": item.status.map(|name| json!({ "id": status_id(name), "name": name })),
                }));
            }
            if item.labels_widget {
                let nodes: Vec<Value> = item
                    .labels
                    .iter()
                    .map(|title| {
                        let (id, _) = LABELS
                            .iter()
                            .find(|(_, known)| known == title)
                            .expect("label");
                        json!({ "id": id, "title": title })
                    })
                    .collect();
                widgets.push(json!({ "type": "LABELS", "labels": { "nodes": nodes } }));
            }
            let mark = if item.kind == "Epic" { '&' } else { '#' };
            json!({
                "id": format!("gid://gitlab/WorkItem/{}", 100 + index),
                "iid": item.iid.to_string(),
                "title": item.title,
                "state": if item.open { "OPEN" } else { "CLOSED" },
                "updatedAt": format!("2026-12-01T00:00:{:02}Z", item.tick),
                "reference": format!("{}{mark}{}", item.namespace, item.iid),
                "workItemType": { "name": item.kind },
                "widgets": widgets,
            })
        }

        fn handle(&mut self, request: &StubRequest) -> HttpResponse {
            assert_eq!(request.path, "/api/graphql");
            let body: Value = serde_json::from_slice(&request.body).expect("graphql body");
            let query = body["query"].as_str().expect("query").to_owned();
            let variables = &body["variables"];
            if query.contains("workItemUpdate(") {
                return self.update(&variables["input"]);
            }
            if query.contains("statuses {") {
                assert_eq!(
                    variables["path"], "g",
                    "statuses come from the top-level group"
                );
                let nodes: Vec<Value> = self
                    .statuses
                    .iter()
                    .map(|name| json!({ "id": status_id(name), "name": name }))
                    .collect();
                return response(
                    200,
                    &json!({ "data": { "namespace": { "statuses": { "nodes": nodes } } } }),
                );
            }
            if query.contains("labels(searchTerm") {
                let search = variables["search"].as_str().expect("search");
                let nodes: Vec<Value> = LABELS
                    .iter()
                    .filter(|(_, title)| title.contains(search))
                    .map(|(id, title)| json!({ "id": id, "title": title }))
                    .collect();
                let connection =
                    json!({ "labels": { "pageInfo": { "hasNextPage": false }, "nodes": nodes } });
                let path = variables["path"].as_str().expect("path");
                let data = if path.contains('/') {
                    json!({ "group": null, "project": connection })
                } else {
                    json!({ "group": connection, "project": null })
                };
                return response(200, &json!({ "data": data }));
            }
            assert!(query.contains("workItem(iid"), "unexpected query {query}");
            self.reads += 1;
            let path = variables["path"].as_str().expect("path");
            let iid = variables["iid"]
                .as_str()
                .expect("iid")
                .parse()
                .expect("iid");
            let Some(index) = self.position(path, iid) else {
                return response(
                    200,
                    &json!({ "data": { "namespace": { "workItem": null } } }),
                );
            };
            if self.concurrent_edit_on_read == Some(self.reads) {
                self.items[index].tick += 1;
                self.items[index].title.push_str(" (edited)");
            }
            response(
                200,
                &json!({ "data": { "namespace": { "workItem": self.json(index) } } }),
            )
        }

        fn update(&mut self, input: &Value) -> HttpResponse {
            self.updates.push(input.clone());
            if self.deny_writes {
                return response(
                    200,
                    &json!({
                        "data": { "workItemUpdate": null },
                        "errors": [{ "message": "The resource that you are attempting to access does not exist or you don't have permission to perform this action" }]
                    }),
                );
            }
            let index = input["id"]
                .as_str()
                .and_then(|id| id.strip_prefix("gid://gitlab/WorkItem/"))
                .and_then(|number| number.parse::<usize>().ok())
                .expect("work item id")
                - 100;
            if !self.drop_writes {
                let item = &mut self.items[index];
                if let Some(title) = input["title"].as_str() {
                    title.clone_into(&mut item.title);
                }
                if let Some(description) = input.pointer("/descriptionWidget/description") {
                    description
                        .as_str()
                        .expect("description")
                        .clone_into(&mut item.description);
                }
                for id in input
                    .pointer("/labelsWidget/removeLabelIds")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let title = label_title(id.as_str().expect("id"));
                    item.labels.retain(|label| *label != title);
                }
                for id in input
                    .pointer("/labelsWidget/addLabelIds")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    item.labels.push(label_title(id.as_str().expect("id")));
                }
                if let Some(status) = input
                    .pointer("/statusWidget/status")
                    .and_then(Value::as_str)
                {
                    let name = status_name(status);
                    item.status = Some(name);
                    item.open = !CLOSING_STATUSES.contains(&name);
                }
                item.tick += 1;
            }
            if self.fail_after_write {
                return response(500, &json!({ "message": "500 Internal Server Error" }));
            }
            response(
                200,
                &json!({ "data": { "workItemUpdate": { "workItem": self.json(index), "errors": [] } } }),
            )
        }
    }

    struct World {
        model: Arc<Mutex<Model>>,
        stub: IssueServiceStub,
        client: GitLabClient,
    }

    impl World {
        async fn start(model: Model) -> Self {
            let model = Arc::new(Mutex::new(model));
            let served = Arc::clone(&model);
            let stub = IssueServiceStub::start_with_response_handler(move |request| {
                let write = String::from_utf8_lossy(&request.body).contains("workItemUpdate(");
                let mut model = served.lock().expect("model");
                let response = model.handle(request);
                if write && model.disconnect_writes {
                    IssueServiceResponse::Disconnect
                } else {
                    IssueServiceResponse::Http(response)
                }
            })
            .expect("stateful GitLab stub");
            let runner: Arc<dyn ExternalProcessRunner> = Arc::new(FakeProcessRunner::new([Ok(
                ProcessOutputBuilder::success()
                    .stdout(b"glpat-mutation\n".to_vec())
                    .build(),
            )]));
            let host = GitLabHost::parse("gitlab.example.com").expect("host");
            let cwd = std::env::current_dir().expect("cwd");
            let source: Box<dyn GitLabCredentialSource> =
                Box::new(GlabCredentialSource::new(runner, &cwd, host.clone()));
            let client = GitLabClient::for_test(
                stub.base_url(),
                source,
                GitLabTransportPolicy::for_host(host),
            )
            .await
            .expect("client");
            Self {
                model,
                stub,
                client,
            }
        }

        fn owner(&self) -> GitLabIssueMutationOwner<'_> {
            GitLabIssueMutationOwner::new(&self.client, GitLabLifecycleConfig::default())
        }

        fn model(&self) -> std::sync::MutexGuard<'_, Model> {
            self.model.lock().expect("model")
        }

        fn finish(self) {
            drop(self.client);
            self.stub.finish().expect("stub");
        }
    }

    fn project() -> GitLabNamespacePath {
        GitLabNamespacePath::parse("g/p").expect("project")
    }

    fn group() -> GitLabNamespacePath {
        GitLabNamespacePath::parse("g").expect("group")
    }

    fn operator() -> LiveMutationRequest<'static> {
        LiveMutationRequest {
            context_file: None,
            operator_mode: true,
            run_id: "",
            trusted_root: None,
            test_deny: false,
        }
    }

    fn request(
        snapshot: &GitLabMutationSnapshot,
        fields: &[IssueMutationField],
    ) -> GitLabMutationRequest {
        GitLabMutationRequest {
            repository: snapshot.repository.clone(),
            issue: snapshot.issue,
            expected_updated_at: snapshot.updated_at.clone(),
            expected_state: snapshot.state,
            fields: fields.iter().copied().collect(),
            title: None,
            body: None,
            labels: None,
            marker: None,
            lease: None,
        }
    }

    fn reason<T: std::fmt::Debug>(result: Result<T, IssueMutationError>) -> &'static str {
        result.expect_err("must fail").reason()
    }

    fn labels(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn lease_line(run_id: &str) -> String {
        format!(
            "<!-- larch:implementation-lease v1 run_id={run_id} branch=feature/x base={} plan={} updated_at=2026-12-01T00:00:00Z -->\n",
            "a".repeat(40),
            "b".repeat(64)
        )
    }

    #[tokio::test]
    async fn title_body_and_label_writes_change_only_their_fields_and_read_back() {
        let mut issue = Item::issue(3, "Body\n");
        issue.labels = vec!["bug"];
        let world = World::start(Model::with(vec![issue])).await;
        let owner = world.owner();
        let before = owner
            .read_snapshot(&project(), 3, &NeverCancelled)
            .await
            .expect("snapshot");
        assert_eq!(before.labels, labels(&["bug"]));
        assert_eq!(before.state, GitHubIssueState::Open);

        let mut rename = request(
            &before,
            &[IssueMutationField::Title, IssueMutationField::Labels],
        );
        rename.title = Some(String::from("Renamed"));
        rename.labels = Some(labels(&["ready"]));
        let verified = owner
            .apply(&NeverCancelled, &operator(), &rename)
            .await
            .expect("title and labels");
        assert_eq!(verified.after.title, "Renamed");
        assert_eq!(verified.after.labels, labels(&["ready"]));
        assert_eq!(verified.after.body, "Body\n");

        let mut body = request(&verified.after, &[IssueMutationField::Body]);
        body.body = Some(String::from("New body\n"));
        let verified = owner
            .apply(&NeverCancelled, &operator(), &body)
            .await
            .expect("body");
        assert_eq!(verified.after.body, "New body\n");
        assert_eq!(verified.after.title, "Renamed");

        let noop = owner
            .apply(&NeverCancelled, &operator(), &{
                let mut same = request(&verified.after, &[IssueMutationField::Body]);
                same.body = Some(String::from("New body\n"));
                same
            })
            .await
            .expect("unchanged body is a no-op");
        assert_eq!(noop.before, noop.after);

        let model = world.model();
        assert_eq!(model.updates.len(), 2, "the no-op sends no write");
        assert_eq!(model.updates[0]["title"], "Renamed");
        assert!(model.updates[0].get("descriptionWidget").is_none());
        assert_eq!(
            model.updates[0]["labelsWidget"],
            json!({
                "addLabelIds": ["gid://gitlab/ProjectLabel/2"],
                "removeLabelIds": ["gid://gitlab/ProjectLabel/1"],
            })
        );
        assert!(model.updates[1].get("title").is_none());
        assert!(model.updates[1].get("labelsWidget").is_none());
        drop(model);
        world.finish();
    }

    #[tokio::test]
    async fn a_stale_read_conflicts_before_any_write() {
        let mut model = Model::with(vec![Item::issue(3, "Body\n")]);
        model.concurrent_edit_on_read = Some(2);
        let world = World::start(model).await;
        let owner = world.owner();
        let before = owner
            .read_snapshot(&project(), 3, &NeverCancelled)
            .await
            .expect("snapshot");
        let mut rename = request(&before, &[IssueMutationField::Title]);
        rename.title = Some(String::from("Renamed"));
        assert_eq!(
            reason(owner.apply(&NeverCancelled, &operator(), &rename).await),
            "stale-identity"
        );
        assert_eq!(world.model().updates, [] as [Value; 0]);

        let denied = LiveMutationRequest {
            operator_mode: false,
            ..operator()
        };
        assert_eq!(
            reason(owner.apply(&NeverCancelled, &denied, &rename).await),
            "unauthorized-mutation:no-context"
        );
        assert_eq!(
            world.model().reads,
            2,
            "a refused authorization reads nothing"
        );
        world.finish();
    }

    #[tokio::test]
    async fn outbound_text_is_redacted_and_quick_actions_are_refused() {
        let world = World::start(Model::with(vec![Item::issue(3, "Body\n")])).await;
        let owner = world.owner();
        let before = owner
            .read_snapshot(&project(), 3, &NeverCancelled)
            .await
            .expect("snapshot");

        let mut leak = request(
            &before,
            &[IssueMutationField::Title, IssueMutationField::Body],
        );
        // Assembled at run time so the synthetic token is no secret-scan hit.
        let token = format!("glpat-{}", "abcdefghijklmnopqrst");
        leak.title = Some(format!("Leak {token}"));
        leak.body = Some(String::from(
            "token ghp_abcdefghijklmnopqrstuvwxyz0123456789 here\n",
        ));
        let verified = owner
            .apply(&NeverCancelled, &operator(), &leak)
            .await
            .expect("redacted write");
        assert!(!verified.after.title.contains("glpat-"));
        assert_eq!(verified.after.body, "token <REDACTED-TOKEN> here\n");
        let sent = world.model().updates[0].to_string();
        assert!(!sent.contains(&token) && !sent.contains("ghp_"));

        for body in [
            "Plan\n/close\n",
            "Plan\n   /merge\n",
            "Plan\n```\n/close\n```\n/label ~x\n",
        ] {
            let mut quick = request(&verified.after, &[IssueMutationField::Body]);
            quick.body = Some(body.to_owned());
            assert_eq!(
                reason(owner.apply(&NeverCancelled, &operator(), &quick).await),
                "quick-action-line",
                "{body:?}"
            );
        }
        let mut fenced = request(&verified.after, &[IssueMutationField::Body]);
        fenced.body = Some(String::from("Plan\n```text\n/close\n```\n"));
        let fenced = owner
            .apply(&NeverCancelled, &operator(), &fenced)
            .await
            .expect("a fenced slash line is inert");

        let mut truncated = request(&fenced.after, &[IssueMutationField::Body]);
        truncated.body = Some(String::from(
            "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAAB3NzaC1yc2E\n",
        ));
        assert_eq!(
            reason(owner.apply(&NeverCancelled, &operator(), &truncated).await),
            "redaction-failed"
        );
        assert_eq!(world.model().updates.len(), 2);
        world.finish();
    }

    #[tokio::test]
    async fn named_blocks_and_leases_follow_the_protected_body_rules() {
        // A real plan carries fenced code whose lines may start with `/`.
        let plan = "Intro\n<!-- larch:plan:start -->\nold\n```rust\n// a comment\n```\n<!-- larch:plan:end -->\n";
        let mut managed = Item::issue(4, &format!("{plan}{}", lease_line("run-7")));
        managed.status = Some("In progress");
        let world = World::start(Model::with(vec![
            Item::issue(3, plan),
            managed,
            Item::epic(5, plan),
        ]))
        .await;
        let owner = world.owner();

        // An item no run owns takes a named-block write without a lease, on an
        // issue and on an epic alike.
        for (namespace, iid) in [(project(), 3), (group(), 5)] {
            let before = owner
                .read_snapshot(&namespace, iid, &NeverCancelled)
                .await
                .expect("snapshot");
            let mut block = request(&before, &[IssueMutationField::NamedBlock]);
            block.body = Some(before.body.replace("\nold\n", "\nnew\n"));
            block.marker = Some(String::from("plan"));
            let verified = owner
                .apply(&NeverCancelled, &operator(), &block)
                .await
                .expect("named block");
            assert!(verified.after.body.contains("\nnew\n"), "{namespace}");

            let mut foreign = request(&verified.after, &[IssueMutationField::NamedBlock]);
            foreign.body = Some(verified.after.body.replace("Intro", "Rewritten"));
            foreign.marker = Some(String::from("plan"));
            assert_eq!(
                reason(owner.apply(&NeverCancelled, &operator(), &foreign).await),
                "foreign-marker-or-body-change"
            );
        }

        // The status widget says a run owns item 4.
        let before = owner
            .read_snapshot(&project(), 4, &NeverCancelled)
            .await
            .expect("snapshot");
        let mut body = request(&before, &[IssueMutationField::Body]);
        body.body = Some(String::from("Replaced\n"));
        assert_eq!(
            reason(owner.apply(&NeverCancelled, &operator(), &body).await),
            "protected-body"
        );
        let mut block = request(&before, &[IssueMutationField::NamedBlock]);
        block.body = Some(before.body.replace("\nold\n", "\nnew\n"));
        block.marker = Some(String::from("plan"));
        assert_eq!(
            reason(owner.apply(&NeverCancelled, &operator(), &block).await),
            "missing-lease"
        );
        block.lease = Some(IssueMutationLease {
            run_id: String::from("run-8"),
            marker: String::from("plan"),
        });
        assert_eq!(
            reason(owner.apply(&NeverCancelled, &operator(), &block).await),
            "lease-run-mismatch"
        );
        block.lease = Some(IssueMutationLease {
            run_id: String::from("run-7"),
            marker: String::from("plan"),
        });
        let verified = owner
            .apply(&NeverCancelled, &operator(), &block)
            .await
            .expect("the owning run writes its block");

        let mut lease = request(&verified.after, &[IssueMutationField::ImplementationLease]);
        lease.body = Some(
            verified
                .after
                .body
                .replace("00:00:00Z -->", "01:00:00Z -->"),
        );
        lease.marker = Some(String::from("implementation-lease"));
        lease.lease = Some(IssueMutationLease {
            run_id: String::from("run-7"),
            marker: String::from("implementation-lease"),
        });
        let verified = owner
            .apply(&NeverCancelled, &operator(), &lease)
            .await
            .expect("the owning run renews its lease");
        assert!(
            verified
                .after
                .body
                .contains("updated_at=2026-12-01T01:00:00Z")
        );
        assert_eq!(world.model().updates.len(), 4);
        world.finish();
    }

    #[tokio::test]
    async fn github_only_shapes_and_unknown_labels_are_refused_before_any_write() {
        let mut bare = Item::issue(6, "Body\n");
        bare.labels_widget = false;
        let world = World::start(Model::with(vec![Item::issue(3, "Body\n"), bare])).await;
        let owner = world.owner();
        let before = owner
            .read_snapshot(&project(), 3, &NeverCancelled)
            .await
            .expect("snapshot");

        for field in [
            IssueMutationField::EpicConversion,
            IssueMutationField::EpicAdoption,
        ] {
            let mut convert = request(
                &before,
                &[IssueMutationField::Title, IssueMutationField::Body, field],
            );
            convert.title = Some(String::from("[UMBRELLA] Issue 3"));
            convert.body = Some(String::from("Body\n<!-- larch:umbrella-proposal v1 -->\n"));
            assert_eq!(
                reason(owner.apply(&NeverCancelled, &operator(), &convert).await),
                "unsupported-transition"
            );
        }
        for title in [
            "[IMPLEMENTING] Issue 3",
            "[DONE] Issue 3",
            "[DESIGNED] Issue 3",
        ] {
            let mut prefixed = request(&before, &[IssueMutationField::Title]);
            prefixed.title = Some(title.to_owned());
            assert_eq!(
                reason(owner.apply(&NeverCancelled, &operator(), &prefixed).await),
                "lifecycle-title-prefix"
            );
        }
        for lifecycle in [&["larch::done"][..], &["bug", "larch::implementing"]] {
            let mut claim = request(&before, &[IssueMutationField::Labels]);
            claim.labels = Some(labels(lifecycle));
            assert_eq!(
                reason(owner.apply(&NeverCancelled, &operator(), &claim).await),
                "lifecycle-label",
                "{lifecycle:?}"
            );
        }
        let mut unknown = request(&before, &[IssueMutationField::Labels]);
        unknown.labels = Some(labels(&["no-such-label"]));
        assert_eq!(
            reason(owner.apply(&NeverCancelled, &operator(), &unknown).await),
            "unknown-label"
        );
        let bare = owner
            .read_snapshot(&project(), 6, &NeverCancelled)
            .await
            .expect("snapshot");
        let mut no_widget = request(&bare, &[IssueMutationField::Labels]);
        no_widget.labels = Some(labels(&["bug"]));
        assert_eq!(
            reason(owner.apply(&NeverCancelled, &operator(), &no_widget).await),
            "unsupported-field"
        );
        assert_eq!(
            reason(owner.read_snapshot(&project(), 99, &NeverCancelled).await),
            "read-failed"
        );
        assert_eq!(
            reason(owner.read_snapshot(&project(), 0, &NeverCancelled).await),
            "invalid-identity"
        );
        assert_eq!(world.model().updates, [] as [Value; 0]);
        world.finish();
    }

    #[tokio::test]
    async fn an_uncertain_write_is_accepted_only_when_the_read_back_proves_it() {
        let mut model = Model::with(vec![Item::issue(3, "Body\n")]);
        model.fail_after_write = true;
        let world = World::start(model).await;
        let owner = world.owner();
        let before = owner
            .read_snapshot(&project(), 3, &NeverCancelled)
            .await
            .expect("snapshot");
        let mut rename = request(&before, &[IssueMutationField::Title]);
        rename.title = Some(String::from("Renamed"));
        let verified = owner
            .apply(&NeverCancelled, &operator(), &rename)
            .await
            .expect("an applied write that answered 500 reconciles");
        assert_eq!(verified.after.title, "Renamed");

        world.model().drop_writes = true;
        let mut again = request(&verified.after, &[IssueMutationField::Title]);
        again.title = Some(String::from("Lost"));
        assert_eq!(
            reason(owner.apply(&NeverCancelled, &operator(), &again).await),
            "write-failed"
        );
        world.model().fail_after_write = false;
        assert_eq!(
            reason(owner.apply(&NeverCancelled, &operator(), &again).await),
            "non-fresh-read-back"
        );
        world.finish();
    }

    #[tokio::test]
    async fn lifecycle_uses_the_status_widget_and_reads_state_back() {
        let world = World::start(Model::with(vec![Item::issue(3, "Body\n")])).await;
        let owner = world.owner();
        let before = owner
            .read_snapshot(&project(), 3, &NeverCancelled)
            .await
            .expect("snapshot");
        assert_eq!(
            owner.read_lifecycle(&project(), 3, &NeverCancelled).await,
            Ok(GitLabLifecycle::Open)
        );
        let implementing = owner
            .set_lifecycle(
                &NeverCancelled,
                &operator(),
                &before,
                GitLabLifecycle::Implementing,
            )
            .await
            .expect("implementing");
        assert!(implementing.status_widget);
        assert_eq!(implementing.before, GitLabLifecycle::Open);
        assert_eq!(implementing.after, GitLabLifecycle::Implementing);
        assert_eq!(implementing.snapshot.state, GitHubIssueState::Open);
        assert_eq!(
            implementing.snapshot.title, "Issue 3",
            "no title prefix on GitLab"
        );

        let done = owner
            .set_lifecycle(
                &NeverCancelled,
                &operator(),
                &implementing.snapshot,
                GitLabLifecycle::Done,
            )
            .await
            .expect("done");
        assert_eq!(done.after, GitLabLifecycle::Done);
        assert_eq!(
            done.snapshot.state,
            GitHubIssueState::Closed,
            "the done status closed the item, and the read-back says so"
        );
        let again = owner
            .set_lifecycle(
                &NeverCancelled,
                &operator(),
                &done.snapshot,
                GitLabLifecycle::Done,
            )
            .await
            .expect("already done");
        assert_eq!(again.snapshot, done.snapshot);
        assert_eq!(
            reason(
                owner
                    .set_lifecycle(&NeverCancelled, &operator(), &before, GitLabLifecycle::Open)
                    .await
            ),
            "stale-identity"
        );

        let model = world.model();
        assert_eq!(model.updates.len(), 2);
        assert_eq!(
            model.updates[0]["statusWidget"]["status"],
            status_id("In progress")
        );
        assert_eq!(
            model.updates[1]["statusWidget"]["status"],
            status_id("Done")
        );
        assert!(
            model
                .updates
                .iter()
                .all(|update| update.get("labelsWidget").is_none())
        );
        drop(model);
        world.finish();
    }

    #[tokio::test]
    async fn lifecycle_falls_back_to_labels_without_the_status_widget() {
        let mut epic = Item::epic(5, "Body\n");
        epic.labels = vec!["bug"];
        let mut conflicted = Item::epic(6, "Body\n");
        conflicted.labels = vec!["larch::implementing", "larch::done"];
        let world = World::start(Model::with(vec![epic, conflicted])).await;
        let owner = world.owner();
        let before = owner
            .read_snapshot(&group(), 5, &NeverCancelled)
            .await
            .expect("snapshot");
        let implementing = owner
            .set_lifecycle(
                &NeverCancelled,
                &operator(),
                &before,
                GitLabLifecycle::Implementing,
            )
            .await
            .expect("implementing");
        assert!(!implementing.status_widget);
        assert_eq!(
            implementing.snapshot.labels,
            labels(&["bug", "larch::implementing"])
        );
        let done = owner
            .set_lifecycle(
                &NeverCancelled,
                &operator(),
                &implementing.snapshot,
                GitLabLifecycle::Done,
            )
            .await
            .expect("done");
        assert_eq!(done.snapshot.labels, labels(&["bug", "larch::done"]));
        assert_eq!(done.snapshot.state, GitHubIssueState::Open);

        // A run now owns the epic, so its body is protected.
        let mut body = request(&done.snapshot, &[IssueMutationField::Body]);
        body.body = Some(String::from("Replaced\n"));
        assert_eq!(
            reason(owner.apply(&NeverCancelled, &operator(), &body).await),
            "protected-body"
        );
        let conflicted = owner
            .read_snapshot(&group(), 6, &NeverCancelled)
            .await
            .expect("snapshot");
        assert_eq!(
            reason(
                owner
                    .set_lifecycle(
                        &NeverCancelled,
                        &operator(),
                        &conflicted,
                        GitLabLifecycle::Open
                    )
                    .await
            ),
            "invalid-lifecycle"
        );

        let model = world.model();
        assert_eq!(
            model.updates[1]["labelsWidget"],
            json!({
                "addLabelIds": ["gid://gitlab/GroupLabel/4"],
                "removeLabelIds": ["gid://gitlab/GroupLabel/3"],
            })
        );
        assert!(
            model
                .updates
                .iter()
                .all(|update| update.get("statusWidget").is_none())
        );
        drop(model);
        world.finish();
    }

    #[tokio::test]
    async fn lifecycle_maps_a_custom_status_set_through_configuration() {
        let mut model = Model::with(vec![Item::issue(3, "Body\n")]);
        model.statuses = CUSTOM_STATUSES.to_vec();
        model.items[0].status = Some("Backlog");
        let world = World::start(model).await;
        let custom = GitLabLifecycleConfig::from_lookup(|name| {
            [
                (env::LARCH_GITLAB_STATUS_OPEN, "Backlog"),
                (env::LARCH_GITLAB_STATUS_IMPLEMENTING, "Building"),
                (env::LARCH_GITLAB_STATUS_DONE, "Shipped"),
            ]
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_owned())
        })
        .expect("custom statuses");
        let owner = GitLabIssueMutationOwner::new(&world.client, custom);
        let before = owner
            .read_snapshot(&project(), 3, &NeverCancelled)
            .await
            .expect("snapshot");
        let building = owner
            .set_lifecycle(
                &NeverCancelled,
                &operator(),
                &before,
                GitLabLifecycle::Implementing,
            )
            .await
            .expect("building");
        assert_eq!(building.after, GitLabLifecycle::Implementing);
        let shipped = owner
            .set_lifecycle(
                &NeverCancelled,
                &operator(),
                &building.snapshot,
                GitLabLifecycle::Done,
            )
            .await
            .expect("shipped");
        assert_eq!(shipped.snapshot.state, GitHubIssueState::Closed);
        assert_eq!(world.model().items[0].status, Some("Shipped"));

        // The default names do not exist in this group.
        let defaults = world.owner();
        let reopened = defaults
            .read_snapshot(&project(), 3, &NeverCancelled)
            .await
            .expect("snapshot");
        assert_eq!(
            reason(
                defaults
                    .set_lifecycle(
                        &NeverCancelled,
                        &operator(),
                        &reopened,
                        GitLabLifecycle::Implementing
                    )
                    .await
            ),
            "unknown-status"
        );
        world.finish();
    }

    #[tokio::test]
    async fn a_lost_epic_body_write_is_read_again_and_a_refused_one_is_denied() {
        use larch_core::implement_epic::forge::{FailureKind, RunForge as _};
        let mut model = Model::with(vec![Item::epic(5, "Body\n")]);
        model.drop_writes = true;
        model.fail_after_write = true;
        let world = World::start(model).await;
        let forge = crate::gitlab::GitLabRunForge::new(
            &world.client,
            GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let lost = forge
            .write_epic_body("g&5", "Body\n", "New\n")
            .await
            .expect_err("the write did not land");
        assert!(
            matches!(lost.kind, FailureKind::Timeout | FailureKind::Other),
            "{lost}"
        );
        {
            let mut model = world.model();
            model.fail_after_write = false;
            model.deny_writes = true;
        }
        let refused = forge
            .write_epic_body("g&5", "Body\n", "New\n")
            .await
            .expect_err("the write is refused");
        assert_eq!(refused.kind, FailureKind::Denied, "{refused}");
        drop(forge);
        world.finish();
    }

    #[tokio::test]
    async fn an_epic_body_write_whose_connection_drops_is_a_timeout() {
        use larch_core::implement_epic::forge::{FailureKind, RunForge as _};
        let mut model = Model::with(vec![Item::epic(5, "Body\n")]);
        model.drop_writes = true;
        model.disconnect_writes = true;
        let world = World::start(model).await;
        let forge = crate::gitlab::GitLabRunForge::new(
            &world.client,
            GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let lost = forge
            .write_epic_body("g&5", "Body\n", "New\n")
            .await
            .expect_err("the write did not land");
        assert_eq!(lost.kind, FailureKind::Timeout, "{lost}");
        drop(forge);
        world.finish();
    }
}
