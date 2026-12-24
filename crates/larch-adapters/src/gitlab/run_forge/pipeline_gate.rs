//! The gating checks of a merge request's head pipeline on a GitLab stub: its
//! jobs, its bridges, the pipelines they wait for, and its own state.
#[cfg(test)]
mod pipeline_gate_tests {
    use super::super::{
        tests::gitlab_run_forge_tests::{json_answer, stub_client},
        *,
    };
    use larch_core::implement_epic::ci::{CiVerdict, Decision, decide};
    use serde_json::json;

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    /// A pipeline as a list or a bridge names it.
    fn pipeline(id: u64, project: u64, status: &str) -> Value {
        json!({"id": id, "project_id": project, "sha": HEAD, "ref": "b", "status": status,
            "web_url": format!("https://gl/p/{id}")})
    }

    fn job(id: u64, status: &str, allow_failure: bool) -> Value {
        json!({"id": id, "name": format!("job-{id}"), "stage": "ci", "status": status,
            "allow_failure": allow_failure})
    }

    fn bridge(id: u64, status: &str, allow_failure: bool, child: &Value) -> Value {
        let mut bridge = job(id, status, allow_failure);
        bridge["downstream_pipeline"] = child.clone();
        bridge
    }

    /// What the gate read once: the decision, the failed checks' ids and pages,
    /// the notes, and the paths asked for.
    struct Read {
        decision: Decision,
        failed: Vec<(String, String)>,
        notes: Vec<String>,
        paths: Vec<String>,
    }

    /// Read the gate of `g/p!7` whose head pipeline 50 has `status`. `lists`
    /// gives each pipeline's jobs and bridges as `(project, id, jobs, bridges)`,
    /// where project 42 is `g/p` and 43 `g/q`; every other list is a 404, and a
    /// read of pipeline 50 itself answers `own`.
    async fn read(status: &str, own: &str, lists: Vec<(&str, u64, Value, Value)>) -> Read {
        let request = json!({"id": 1007, "iid": 7, "project_id": 42, "title": "T",
            "state": "opened", "source_branch": "b", "target_branch": "main", "sha": HEAD,
            "detailed_merge_status": "mergeable", "web_url": "u",
            "head_pipeline": pipeline(50, 42, status)});
        let mut answers = BTreeMap::from([
            ("g%2Fp/merge_requests/7".to_owned(), request),
            ("g%2Fp/pipelines/50".to_owned(), pipeline(50, 42, own)),
            (
                "43".to_owned(),
                json!({"id": 43, "path_with_namespace": "g/q", "merge_method": "merge"}),
            ),
        ]);
        for (project, id, jobs, bridges) in lists {
            answers.insert(format!("{project}/pipelines/{id}/jobs"), jobs);
            answers.insert(format!("{project}/pipelines/{id}/bridges"), bridges);
        }
        let stub = larch_test_support::IssueServiceStub::start_with_handler(move |request| {
            let path = request.path.split('?').next().unwrap_or_default();
            let rest = path.strip_prefix("/api/v4/projects/").unwrap_or(path);
            answers.get(rest).map_or_else(
                || json_answer(404, &json!({"message": "404 Not found"})),
                |body| json_answer(200, body),
            )
        })
        .expect("GitLab stub");
        let client = stub_client(stub.base_url()).await;
        let cancellation = crate::runtime::Cancellation::new();
        let forge = GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &cancellation);
        let gate = forge.gating_ci("g/p!7", HEAD).await.expect("gate");
        let Gate::Ours { checks, notes, .. } = gate else {
            panic!("the pipeline at the head is the head's");
        };
        let failed = checks
            .iter()
            .filter(|check| matches!(check.state, CheckState::Done(end) if !end.passed()))
            .map(|check| (check.job.clone(), check.url.clone()))
            .collect();
        Read {
            decision: decide(&checks, &BTreeMap::new(), 90, false),
            failed,
            notes,
            paths: stub
                .finish()
                .expect("stub")
                .into_iter()
                .map(|request| request.path)
                .collect(),
        }
    }

    /// [`read`] of a pipeline with one green job and `bridges`.
    async fn with(status: &str, bridges: Value, below: Vec<(&str, u64, Value, Value)>) -> Read {
        let mut lists = vec![("g%2Fp", 50, json!([job(1, "success", false)]), bridges)];
        lists.extend(below);
        read(status, status, lists).await
    }

    const GREEN: Decision = Decision::Final(CiVerdict::Green);
    const RED: Decision = Decision::Final(CiVerdict::Red);
    const MANUAL: Decision = Decision::Final(CiVerdict::Manual);

    #[tokio::test]
    async fn a_bridge_that_mirrors_its_pipeline_decides_with_the_jobs() {
        let failed = json!([bridge(8, "failed", false, &pipeline(60, 42, "failed"))]);
        let red = with("failed", failed, vec![]).await;
        assert_eq!(red.decision, RED, "no retry of a bridge");
        assert_eq!(red.failed, [("8".to_owned(), "https://gl/p/60".to_owned())]);
        let unmade = with("failed", json!([job(8, "failed", false)]), vec![]).await;
        assert_eq!(unmade.decision, RED, "a bridge that made no pipeline");
        let allowed = json!([
            bridge(8, "failed", true, &pipeline(60, 42, "failed")),
            bridge(9, "canceled", true, &pipeline(61, 42, "canceled")),
            job(10, "manual", true)
        ]);
        let allowed = with("success", allowed, vec![]).await;
        assert_eq!(allowed.decision, GREEN);
        assert_eq!(
            with("manual", json!([job(8, "manual", false)]), vec![])
                .await
                .decision,
            MANUAL
        );
    }

    #[tokio::test]
    async fn an_independent_pipeline_is_only_noted() {
        for status in ["running", "failed", "pending"] {
            let bridges = json!([bridge(8, "success", false, &pipeline(60, 43, status))]);
            let read = with("success", bridges, vec![]).await;
            assert_eq!(read.decision, GREEN, "{status}");
            assert_eq!(read.notes.len(), 1, "{:?}", read.notes);
            assert!(
                read.notes[0].contains(&format!("https://gl/p/60 is {status}")),
                "{:?}",
                read.notes
            );
            assert!(
                read.paths.iter().all(|path| !path.contains("/60/")),
                "nothing of it is read"
            );
        }
        let unnamed = with("success", json!([job(8, "success", false)]), vec![]).await;
        assert_eq!(unnamed.decision, GREEN);
        assert_eq!(unnamed.notes.len(), 1);
        let passed = json!([bridge(8, "success", false, &pipeline(60, 42, "success"))]);
        assert_eq!(with("success", passed, vec![]).await.notes, [""; 0]);
    }

    /// The lists of a pipeline 60 of `g/q` that only a button holds.
    fn button() -> Vec<(&'static str, u64, Value, Value)> {
        vec![("g%2Fq", 60, json!([job(2, "manual", false)]), json!([]))]
    }

    #[tokio::test]
    async fn a_running_child_waits_and_a_button_below_is_manual() {
        let child = json!([bridge(8, "running", false, &pipeline(60, 43, "running"))]);
        let below = |nested: Value, jobs: Value| {
            vec![
                ("g%2Fq", 60, json!([job(2, "success", false)]), nested),
                ("g%2Fq", 61, jobs, json!([])),
            ]
        };
        let nested = json!([bridge(9, "running", false, &pipeline(61, 43, "running"))]);
        let running = json!([job(3, "running", false), job(4, "manual", false)]);
        let waits = with("running", child.clone(), below(nested.clone(), running)).await;
        assert_eq!(waits.decision, Decision::Wait);
        assert!(waits.notes.is_empty(), "{:?}", waits.notes);
        let held = json!([job(3, "success", false), job(4, "manual", false)]);
        let held = with("running", child.clone(), below(nested, held)).await;
        assert_eq!(held.decision, MANUAL, "a nested child's button");
        let direct = json!([bridge(8, "running", false, &pipeline(60, 43, "manual"))]);
        assert_eq!(with("running", direct, button()).await.decision, MANUAL);
        // A child that succeeded waits for its bridge to take the result.
        let ended = json!([bridge(8, "running", false, &pipeline(60, 43, "success"))]);
        assert_eq!(
            with("running", ended, vec![]).await.decision,
            Decision::Wait
        );
        // A failure beside a child held by a button is definite.
        let both = json!([
            bridge(8, "running", false, &pipeline(60, 43, "manual")),
            bridge(9, "failed", false, &pipeline(61, 43, "failed"))
        ]);
        assert_eq!(with("running", both, button()).await.decision, RED);
    }

    #[tokio::test]
    async fn a_failure_below_a_running_bridge_is_its_end() {
        let at = |id: u64| [("8".to_owned(), format!("https://gl/p/{id}"))];
        for status in ["failed", "canceled"] {
            // A later stage's `created` job holds the red back no more.
            let bridges = json!([
                bridge(8, "running", false, &pipeline(60, 43, status)),
                job(9, "created", false)
            ]);
            let direct = with("running", bridges, vec![]).await;
            assert_eq!(direct.decision, RED, "{status}");
            assert_eq!(direct.failed, at(60));
        }
        let child =
            |allowed: bool| json!([bridge(8, "running", allowed, &pipeline(60, 43, "running"))]);
        let nested = |allowed: bool, jobs: Value| {
            let bridges = json!([bridge(9, "running", allowed, &pipeline(61, 43, "failed"))]);
            vec![("g%2Fq", 60, jobs, bridges)]
        };
        let done = || json!([job(2, "success", false), job(3, "created", false)]);
        let red = with("running", child(false), nested(false, done())).await;
        assert_eq!((red.decision, red.failed), (RED, at(61).to_vec()));
        let runs = json!([job(2, "running", false)]);
        let runs = with("running", child(false), nested(false, runs)).await;
        assert_eq!(runs.decision, Decision::Wait, "the rest still runs");
        // One allowed to fail, at either level, changes nothing.
        for (outer, inner) in [(false, true), (true, false)] {
            let allowed = with("running", child(outer), nested(inner, done())).await;
            assert_eq!(allowed.decision, Decision::Wait);
            assert!(allowed.failed.is_empty(), "{:?}", allowed.failed);
        }
        let allowed = json!([bridge(8, "running", true, &pipeline(60, 43, "failed"))]);
        let allowed = with("running", allowed, vec![]).await;
        assert_eq!(allowed.decision, Decision::Wait);
        assert!(allowed.failed.is_empty(), "{:?}", allowed.failed);
    }

    #[tokio::test]
    async fn a_created_job_behind_a_button_holds_no_verdict_back() {
        let later = |status: &str| json!([job(8, status, false), job(9, "created", false)]);
        assert_eq!(
            with("manual", later("manual"), vec![]).await.decision,
            MANUAL
        );
        let jobs = json!([
            job(1, "failed", false),
            job(2, "manual", false),
            job(3, "created", false)
        ]);
        let red = read("manual", "manual", vec![("g%2Fp", 50, jobs, json!([]))]).await;
        assert_eq!(red.decision, RED);
        // The pipeline's own state tells of a button no list shows, once it is
        // read again.
        assert_eq!(
            with("manual", later("success"), vec![]).await.decision,
            MANUAL
        );
        let jobs = json!([job(1, "success", false), job(2, "created", false)]);
        let stale = read("manual", "running", vec![("g%2Fp", 50, jobs, json!([]))]).await;
        assert_eq!(stale.decision, Decision::Wait);
        for status in [
            "pending",
            "running",
            "preparing",
            "scheduled",
            "waiting_for_resource",
        ] {
            let bridges = json!([
                job(7, "manual", false),
                job(8, status, false),
                job(9, "created", false)
            ]);
            let moves = with("manual", bridges, vec![]).await;
            assert_eq!(moves.decision, Decision::Wait, "{status}");
        }
        assert_eq!(
            with("running", later("success"), vec![]).await.decision,
            Decision::Wait,
            "no button"
        );
        let direct = json!([
            bridge(8, "running", false, &pipeline(60, 43, "manual")),
            job(9, "created", false)
        ]);
        assert_eq!(with("running", direct, button()).await.decision, MANUAL);
        let child = json!([bridge(8, "running", false, &pipeline(60, 43, "running"))]);
        let below = json!([job(2, "manual", false), job(3, "created", false)]);
        let nested = with("running", child, vec![("g%2Fq", 60, below, json!([]))]).await;
        assert_eq!(nested.decision, MANUAL);
    }

    #[tokio::test]
    async fn a_required_failure_beside_a_button_below_is_red() {
        let child =
            |allowed: bool| json!([bridge(8, "running", allowed, &pipeline(60, 43, "running"))]);
        let jobs = |first: Value| json!([first, job(3, "manual", false), job(4, "created", false)]);
        let below = |jobs: Value, bridges: Value| vec![("g%2Fq", 60, jobs, bridges)];
        let at = |id: u64| [("8".to_owned(), format!("https://gl/p/{id}"))];
        for status in ["failed", "canceled"] {
            let failed = below(jobs(job(2, status, false)), json!([]));
            // GitLab gives such a child `running` or `manual`, by its stages.
            let manual = json!([bridge(8, "running", false, &pipeline(60, 43, "manual"))]);
            for child in [child(false), manual] {
                let red = with("running", child, failed.clone()).await;
                assert_eq!((red.decision, red.failed), (RED, at(60).to_vec()));
            }
            // Allowed to fail, in the child or at its bridge: the button holds.
            for (outer, inner) in [(false, true), (true, false)] {
                let allowed = below(jobs(job(2, status, inner)), json!([]));
                let allowed = with("running", child(outer), allowed).await;
                assert_eq!(allowed.decision, MANUAL, "{status} {outer} {inner}");
                assert!(allowed.failed.is_empty(), "{:?}", allowed.failed);
            }
        }
        let green = || jobs(job(2, "success", false));
        for (allowed, decision) in [(false, RED), (true, MANUAL)] {
            let nested = json!([bridge(9, "failed", allowed, &pipeline(61, 43, "failed"))]);
            let nested = with("running", child(false), below(green(), nested)).await;
            assert_eq!(nested.decision, decision, "a failed bridge below");
            assert_eq!(
                nested.failed,
                if allowed { vec![] } else { at(61).to_vec() }
            );
        }
        let runs = json!([
            job(2, "failed", false),
            job(3, "manual", false),
            job(4, "running", false)
        ]);
        let runs = with("running", child(false), below(runs, json!([]))).await;
        assert_eq!(runs.decision, Decision::Wait, "the rest still runs");
    }

    #[tokio::test]
    async fn a_downstream_pipeline_with_no_status_is_noted() {
        let mut null = pipeline(60, 43, "running");
        null["status"] = Value::Null;
        let mut missing = null.clone();
        missing.as_object_mut().expect("object").remove("status");
        for child in [null, missing] {
            let left = json!([bridge(8, "success", false, &child)]);
            let left = with("success", left, vec![]).await;
            assert_eq!(left.decision, GREEN);
            assert_eq!(left.notes.len(), 1, "{:?}", left.notes);
            assert!(left.notes[0].contains("has no status"), "{:?}", left.notes);
            let waits = json!([bridge(8, "running", false, &child)]);
            let waits = with("running", waits, vec![]).await;
            assert_eq!(waits.decision, Decision::Wait);
            assert_eq!(waits.notes.len(), 1, "{:?}", waits.notes);
            assert!(
                waits.notes[0].contains("gives no status"),
                "{:?}",
                waits.notes
            );
            // Other work that runs, at either level, hides it no more.
            let beside = json!([
                job(7, "running", false),
                bridge(8, "running", false, &child)
            ]);
            let beside = with("running", beside, vec![]).await;
            assert_eq!(beside.decision, Decision::Wait);
            assert_eq!(beside.notes, waits.notes);
            let first = json!([bridge(6, "running", false, &pipeline(61, 43, "running"))]);
            let nested = json!([bridge(8, "running", false, &child)]);
            let jobs = json!([job(2, "running", false)]);
            let nested = with("running", first, vec![("g%2Fq", 61, jobs, nested)]).await;
            assert_eq!(nested.decision, Decision::Wait);
            assert_eq!(nested.notes, waits.notes);
        }
    }

    #[tokio::test]
    async fn a_nested_independent_pipeline_is_noted() {
        let child = json!([bridge(8, "running", false, &pipeline(60, 43, "running"))]);
        let nested = json!([bridge(9, "success", false, &pipeline(61, 43, "failed"))]);
        let jobs = json!([job(2, "running", false)]);
        let read = with("running", child, vec![("g%2Fq", 60, jobs, nested)]).await;
        assert_eq!(read.decision, Decision::Wait);
        assert!(read.failed.is_empty(), "{:?}", read.failed);
        assert_eq!(read.notes.len(), 1, "{:?}", read.notes);
        assert!(
            read.notes[0].contains("https://gl/p/61 is failed"),
            "{:?}",
            read.notes
        );
    }

    #[tokio::test]
    async fn an_incomplete_observation_waits_and_says_why() {
        let child = |project: Value| {
            let mut child = pipeline(60, 42, "running");
            child["project_id"] = project;
            json!([bridge(8, "running", false, &child)])
        };
        let unread = with("running", child(json!(42)), vec![]).await;
        assert_eq!(unread.decision, Decision::Wait);
        assert!(
            unread.notes[0].contains("https://gl/p/60"),
            "{:?}",
            unread.notes
        );
        let homeless = with("running", child(Value::Null), vec![]).await;
        assert_eq!(homeless.decision, Decision::Wait);
        assert!(homeless.notes[0].contains("names no project"));
        let back = json!([bridge(9, "running", false, &pipeline(50, 42, "running"))]);
        let cycle = with(
            "running",
            child(json!(42)),
            vec![("g%2Fp", 60, json!([]), back)],
        )
        .await;
        assert_eq!(cycle.decision, Decision::Wait);
        assert!(cycle.notes[0].contains("met twice"), "{:?}", cycle.notes);
        let reads = |name: &str| {
            cycle
                .paths
                .iter()
                .filter(|path| path.contains(name))
                .count()
        };
        assert_eq!((reads("/50/jobs"), reads("/60/jobs")), (1, 1));
        // The same id in another project is another pipeline.
        let twin = json!([bridge(9, "running", false, &pipeline(50, 43, "running"))]);
        let twin = with(
            "running",
            child(json!(42)),
            vec![
                ("g%2Fp", 60, json!([]), twin),
                ("g%2Fq", 50, json!([job(5, "running", false)]), json!([])),
            ],
        )
        .await;
        assert_eq!(twin.decision, Decision::Wait);
        assert!(twin.notes.is_empty(), "{:?}", twin.notes);
    }

    #[tokio::test]
    async fn the_pipelines_own_state_is_read_again_before_it_decides() {
        let jobs = || vec![("g%2Fp", 50, json!([job(1, "success", false)]), json!([]))];
        let failed = read("failed", "failed", jobs()).await;
        assert_eq!(failed.decision, RED);
        assert_eq!(
            failed.failed,
            [("50".to_owned(), "https://gl/p/50".to_owned())]
        );
        assert_eq!(
            read("running", "running", jobs()).await.decision,
            Decision::Wait
        );
        // The merge request's copy was older than the jobs.
        assert_eq!(read("failed", "success", jobs()).await.decision, GREEN);
        let plain = read("success", "failed", jobs()).await;
        assert_eq!(plain.decision, GREEN);
        assert!(
            plain
                .paths
                .iter()
                .all(|path| !path.ends_with("/pipelines/50")),
            "a pipeline its checks explain is not read again"
        );
        let empty = vec![("g%2Fp", 50, json!([]), json!([]))];
        assert_eq!(read("failed", "failed", empty).await.decision, RED);
    }
}
