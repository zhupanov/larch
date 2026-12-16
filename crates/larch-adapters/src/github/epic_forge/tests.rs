//! The GitHub epic forge against a stateful loopback GitHub that models
//! issues, sub-issues, blocked-by dependencies, and closure references.

#[cfg(test)]
mod github_epic_forge_tests {
    use super::super::{GitHubEpicForge, mutation_kind};
    use crate::github::{GitHubOperationError, LiveMutationRequest, OctocrabGitHubService};
    use larch_core::{
        IssueMutationError, SafeText,
        epic_forge::{EpicForge, EpicForgeError, EpicForgeErrorKind, ItemCloser},
        forge::{EpicChildRef, EpicRef},
    };
    use larch_test_support::{
        EpicScenarioWorld, HttpResponse, HttpResponseBuilder, IssueServiceStub, NeverCancelled,
        StubRequest, run_epic_forge_scenarios,
    };
    use serde_json::{Value, json};
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
    };

    #[derive(Clone)]
    struct Issue {
        title: String,
        body: String,
        open: bool,
        parent: Option<u64>,
        sub_issues: Vec<u64>,
        blocked_by: Vec<u64>,
        closer: Option<String>,
    }

    impl Issue {
        fn open(title: &str) -> Self {
            Self {
                title: title.to_owned(),
                body: String::new(),
                open: true,
                parent: None,
                sub_issues: Vec::new(),
                blocked_by: Vec::new(),
                closer: None,
            }
        }
    }

    #[derive(Default)]
    struct Model {
        issues: BTreeMap<u64, Issue>,
    }

    const fn id_of(number: u64) -> u64 {
        number * 10
    }

    fn issue_json(number: u64, issue: &Issue) -> Value {
        let mut value: Value =
            serde_json::from_str(include_str!("../../../fixtures/github_issue.json"))
                .expect("issue fixture");
        value["id"] = json!(id_of(number));
        value["number"] = json!(number);
        value["url"] = json!(format!("https://api.github.com/repos/o/r/issues/{number}"));
        value["html_url"] = json!(format!("https://github.com/o/r/issues/{number}"));
        value["title"] = json!(issue.title);
        value["body"] = json!(issue.body);
        value["labels"] = json!([]);
        value["state"] = json!(if issue.open { "open" } else { "closed" });
        value
    }

    fn reference_json(model: &Model, number: u64) -> Value {
        json!({
            "number": number,
            "id": id_of(number),
            // A number the model lacks stands for an issue in another repository.
            "state": if model.issues.get(&number).is_none_or(|issue| issue.open) { "open" } else { "closed" },
        })
    }

    fn response(status: u16, body: &Value) -> HttpResponse {
        HttpResponseBuilder::new(status)
            .header("content-type", "application/json")
            .expect("content type")
            .body(body.to_string())
            .build()
            .expect("response")
    }

    fn number_for_id(model: &Model, id: u64) -> Option<u64> {
        model
            .issues
            .keys()
            .copied()
            .find(|number| id_of(*number) == id)
    }

    fn body_u64(request: &StubRequest, field: &str) -> u64 {
        serde_json::from_slice::<Value>(&request.body).expect("request body")[field]
            .as_u64()
            .expect("numeric field")
    }

    impl Model {
        fn seeded(world: &EpicScenarioWorld) -> Self {
            let mut model = Self::default();
            for number in [2, 3, 5, 8] {
                model
                    .issues
                    .insert(number, Issue::open(&format!("Leaf {number}")));
            }
            let mut closed = Issue::open("Leaf 4");
            closed.open = false;
            if let ItemCloser::ChangeRequest { reference } = &world.closed_leaf_closer {
                closed.closer = Some(reference.clone());
            }
            model.issues.insert(4, closed);
            model
                .issues
                .insert(1, Issue::open(&world.stored_title(&world.epic_title)));
            model
                .issues
                .insert(6, Issue::open(&world.stored_title("Parent")));
            model
                .issues
                .insert(7, Issue::open(&world.stored_title("Nested")));
            for (parent, child) in [(1, 2), (1, 3), (1, 4), (6, 7), (6, 8)] {
                model.attach(parent, child);
            }
            model
        }

        fn attach(&mut self, parent: u64, child: u64) {
            let epic = self.issues.get_mut(&parent).expect("parent");
            epic.sub_issues.push(child);
            epic.blocked_by.push(child);
            self.issues.get_mut(&child).expect("child").parent = Some(parent);
        }

        fn handle(&mut self, request: &StubRequest) -> HttpResponse {
            let path = request.path.split('?').next().unwrap_or_default();
            let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
            if segments == ["graphql"] {
                return self.closure_references();
            }
            let Some(["repos", "o", "r", "issues", rest @ ..]) = Some(segments.as_slice()) else {
                return response(404, &json!({"message": "Not Found"}));
            };
            let number = rest.first().and_then(|text| text.parse::<u64>().ok());
            match (request.method.as_str(), number, &rest[rest.len().min(1)..]) {
                ("POST", None, _) => self.create(request),
                (method, Some(number), tail) if self.issues.contains_key(&number) => {
                    self.issue_route(method, number, tail, request)
                }
                _ => response(404, &json!({"message": "Not Found"})),
            }
        }

        fn create(&mut self, request: &StubRequest) -> HttpResponse {
            let body: Value = serde_json::from_slice(&request.body).expect("create body");
            let number = self.issues.keys().max().copied().unwrap_or_default() + 1;
            let mut issue = Issue::open(body["title"].as_str().expect("title"));
            issue.body = body["body"].as_str().unwrap_or_default().to_owned();
            let value = issue_json(number, &issue);
            self.issues.insert(number, issue);
            response(201, &value)
        }

        fn issue_route(
            &mut self,
            method: &str,
            number: u64,
            tail: &[&str],
            request: &StubRequest,
        ) -> HttpResponse {
            match (method, tail) {
                ("GET", []) => response(200, &issue_json(number, &self.issues[&number])),
                ("PATCH", []) => {
                    let issue = self.issues.get_mut(&number).expect("issue");
                    issue.open = false;
                    response(200, &issue_json(number, issue))
                }
                ("GET", ["sub_issues"]) => self.references(&self.issues[&number].sub_issues),
                ("POST", ["sub_issues"]) => {
                    let child =
                        number_for_id(self, body_u64(request, "sub_issue_id")).expect("child");
                    self.issues
                        .get_mut(&number)
                        .expect("parent")
                        .sub_issues
                        .push(child);
                    self.issues.get_mut(&child).expect("child").parent = Some(number);
                    response(201, &issue_json(child, &self.issues[&child]))
                }
                ("GET", ["parent"]) => self.issues[&number].parent.map_or_else(
                    || response(404, &json!({"message": "Not Found"})),
                    |parent| response(200, &reference_json(self, parent)),
                ),
                ("GET", ["dependencies", "blocked_by"]) => {
                    self.references(&self.issues[&number].blocked_by)
                }
                ("POST", ["dependencies", "blocked_by"]) => {
                    let blocker =
                        number_for_id(self, body_u64(request, "issue_id")).expect("blocker");
                    self.issues
                        .get_mut(&number)
                        .expect("issue")
                        .blocked_by
                        .push(blocker);
                    response(201, &issue_json(number, &self.issues[&number]))
                }
                ("DELETE", ["dependencies", "blocked_by", id]) => {
                    let id = id.parse::<u64>().expect("blocker id");
                    let issue = self.issues.get_mut(&number).expect("issue");
                    issue.blocked_by.retain(|blocker| id_of(*blocker) != id);
                    response(200, &issue_json(number, issue))
                }
                _ => response(404, &json!({"message": "Not Found"})),
            }
        }

        fn references(&self, numbers: &[u64]) -> HttpResponse {
            let values: Vec<Value> = numbers
                .iter()
                .map(|number| reference_json(self, *number))
                .collect();
            response(200, &Value::Array(values))
        }

        fn closure_references(&self) -> HttpResponse {
            let nodes: Vec<Value> = self
                .issues
                .iter()
                .map(|(number, issue)| {
                    let urls: Vec<Value> = issue
                        .closer
                        .iter()
                        .map(|url| json!({ "url": url, "merged": true }))
                        .collect();
                    json!({
                        "number": number,
                        "closedByPullRequestsReferences": {
                            "nodes": urls,
                            "pageInfo": { "hasNextPage": false },
                        },
                    })
                })
                .collect();
            response(
                200,
                &json!({ "data": { "repository": { "issues": {
                    "nodes": nodes,
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                }}}}),
            )
        }
    }

    fn kind<T: std::fmt::Debug>(result: Result<T, EpicForgeError>) -> EpicForgeErrorKind {
        result.expect_err("must fail").kind()
    }

    const fn operator() -> LiveMutationRequest<'static> {
        LiveMutationRequest {
            context_file: None,
            operator_mode: true,
            run_id: "",
            trusted_root: None,
            test_deny: false,
        }
    }

    fn start(model: Model) -> (Arc<Mutex<Model>>, IssueServiceStub, OctocrabGitHubService) {
        let model = Arc::new(Mutex::new(model));
        let served = Arc::clone(&model);
        let stub = IssueServiceStub::start_with_handler(move |request| {
            served.lock().expect("model").handle(request)
        })
        .expect("stateful GitHub stub");
        let service = OctocrabGitHubService::with_test_base(stub.base_url());
        (model, stub, service)
    }

    #[tokio::test]
    async fn the_github_epic_forge_passes_the_shared_scenarios() {
        let world = EpicScenarioWorld::github();
        let (model, stub, service) = start(Model::seeded(&world));
        let forge = GitHubEpicForge::new(&service, operator());
        run_epic_forge_scenarios(&forge, &world).await;
        let model = model.lock().expect("model");
        // GitHub keeps its leaf-blocks-parent edges: the attached child blocks the epic.
        assert_eq!(model.issues[&1].blocked_by, [2, 3, 4, 5]);
        assert_eq!(model.issues[&1].sub_issues, [2, 3, 4, 5]);
        drop(model);
        stub.finish().expect("stub");
    }

    #[tokio::test]
    async fn the_github_epic_forge_refuses_non_epics_and_nested_children() {
        let world = EpicScenarioWorld::github();
        let (_model, stub, service) = start(Model::seeded(&world));
        let forge = GitHubEpicForge::new(&service, operator());
        let cancel = &NeverCancelled;
        let EpicChildRef::GitHub { repository, .. } = &world.open_leaf else {
            unreachable!("github world");
        };
        let leaf_as_epic = EpicRef::GitHub {
            repository: repository.clone(),
            number: 2,
        };
        assert_eq!(
            kind(forge.read_epic(&leaf_as_epic, cancel).await),
            EpicForgeErrorKind::NotAnEpic
        );
        let nested_as_child = EpicChildRef::GitHub {
            repository: repository.clone(),
            number: 7,
        };
        assert_eq!(
            kind(forge.add_child(&world.epic, &nested_as_child, cancel).await),
            EpicForgeErrorKind::NestedEpic
        );
        let foreign = EpicChildRef::GitHub {
            repository: larch_core::GitHubRepositoryRef::new("o", "other").expect("repo"),
            number: 3,
        };
        assert_eq!(
            kind(
                forge
                    .add_leaf_blocker(&world.open_leaf, &foreign, cancel)
                    .await
            ),
            EpicForgeErrorKind::InvalidInput
        );
        assert_eq!(
            kind(forge.create_epic(&world.project, " ", "", cancel).await),
            EpicForgeErrorKind::InvalidInput
        );
        let missing = EpicRef::GitHub {
            repository: repository.clone(),
            number: 99,
        };
        assert_eq!(
            kind(forge.read_epic(&missing, cancel).await),
            EpicForgeErrorKind::NotFound
        );
        stub.finish().expect("stub");
    }

    #[tokio::test]
    async fn a_denied_authorization_stops_every_github_epic_write() {
        let world = EpicScenarioWorld::github();
        let mut seeded = Model::seeded(&world);
        seeded
            .issues
            .insert(9, Issue::open(&world.stored_title("Empty")));
        let (model, stub, service) = start(seeded);
        let denied = LiveMutationRequest {
            context_file: None,
            operator_mode: false,
            run_id: "",
            trusted_root: None,
            test_deny: true,
        };
        let forge = GitHubEpicForge::new(&service, denied);
        let cancel = &NeverCancelled;
        let EpicChildRef::GitHub { repository, .. } = &world.open_leaf else {
            unreachable!("github world");
        };
        let empty = EpicRef::GitHub {
            repository: repository.clone(),
            number: 9,
        };
        assert_eq!(
            kind(forge.add_child(&world.epic, &world.detached, cancel).await),
            EpicForgeErrorKind::Permission
        );
        assert_eq!(
            kind(
                forge
                    .add_leaf_blocker(&world.open_leaf, &world.other_open_leaf, cancel)
                    .await
            ),
            EpicForgeErrorKind::Permission
        );
        assert_eq!(
            kind(forge.create_epic(&world.project, "t", "", cancel).await),
            EpicForgeErrorKind::Permission
        );
        assert_eq!(
            kind(forge.close_epic(&empty, cancel).await),
            EpicForgeErrorKind::Permission
        );
        {
            let mut model = model.lock().expect("model");
            assert_eq!(model.issues.len(), 9);
            assert_eq!(model.issues[&1].sub_issues, [2, 3, 4]);
            assert_eq!(model.issues[&2].blocked_by, Vec::<u64>::new());
            assert!(model.issues[&9].open);
            // A blocker the repository does not have lives in another repository.
            model.issues.get_mut(&2).expect("leaf").blocked_by.push(99);
        }
        assert_eq!(
            kind(forge.list_children(&world.epic, cancel).await),
            EpicForgeErrorKind::Unavailable
        );
        stub.finish().expect("stub");
    }

    #[test]
    fn github_errors_map_to_epic_error_kinds() {
        let cases = [
            (
                GitHubOperationError::Cancelled,
                EpicForgeErrorKind::Cancelled,
            ),
            (
                GitHubOperationError::DeadlineExceeded,
                EpicForgeErrorKind::Transport,
            ),
            (
                GitHubOperationError::Transport(SafeText::from_untrusted("x")),
                EpicForgeErrorKind::Transport,
            ),
            (
                GitHubOperationError::Unreachable(SafeText::from_untrusted("x")),
                EpicForgeErrorKind::Transport,
            ),
            (
                GitHubOperationError::Unauthorized,
                EpicForgeErrorKind::Permission,
            ),
            (
                GitHubOperationError::MutationRefused("no"),
                EpicForgeErrorKind::Permission,
            ),
            (
                GitHubOperationError::RateLimited,
                EpicForgeErrorKind::RateLimited,
            ),
            (
                GitHubOperationError::AmbiguousMutation,
                EpicForgeErrorKind::Ambiguous,
            ),
            (
                GitHubOperationError::Malformed("x"),
                EpicForgeErrorKind::MalformedResponse,
            ),
            (
                GitHubOperationError::RowPastBodyBound(SafeText::from_untrusted("x")),
                EpicForgeErrorKind::MalformedResponse,
            ),
            (
                GitHubOperationError::GraphqlErrors,
                EpicForgeErrorKind::MalformedResponse,
            ),
            (
                GitHubOperationError::DependencyFeatureUnavailable,
                EpicForgeErrorKind::Unavailable,
            ),
            (
                GitHubOperationError::SubIssueFeatureUnavailable,
                EpicForgeErrorKind::Unavailable,
            ),
            (
                GitHubOperationError::SubIssuePreconditionFailed,
                EpicForgeErrorKind::Conflict,
            ),
            (
                GitHubOperationError::StaleDependencyTarget,
                EpicForgeErrorKind::Rejected,
            ),
            (
                GitHubOperationError::ProtectedDependencyTarget,
                EpicForgeErrorKind::Rejected,
            ),
            (
                GitHubOperationError::SecuritySensitiveDependencyTarget,
                EpicForgeErrorKind::Rejected,
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(EpicForgeError::from(error).kind(), expected);
        }
        assert_eq!(
            mutation_kind(IssueMutationError::unreachable("write-failed")),
            EpicForgeErrorKind::Transport
        );
        assert_eq!(
            mutation_kind(IssueMutationError::new("unauthorized-mutation:no")),
            EpicForgeErrorKind::Permission
        );
        assert_eq!(
            mutation_kind(IssueMutationError::new("invalid-read-back")),
            EpicForgeErrorKind::Ambiguous
        );
        assert_eq!(
            mutation_kind(IssueMutationError::new("create-failed")),
            EpicForgeErrorKind::Rejected
        );
    }
}
