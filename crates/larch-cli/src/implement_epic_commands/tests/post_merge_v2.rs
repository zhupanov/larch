//! Protocol 2's `post-merge` wait (#9196) on the fake forge: retries of the
//! default branch's infrastructure failures, exit 3 at the limit, and
//! patient reads.
#[cfg(test)]
mod post_merge_v2_tests {
    use super::super::{World, block_on, check, names};
    use crate::implement_epic_commands::{Outcome, landing::post_merge_v2};
    use larch_core::implement_epic::{
        ci::{Check, CheckState, Conclusion},
        forge::{DefaultCi, ForgeKind},
    };
    use std::collections::{BTreeMap, VecDeque};

    const COMMIT: &str = "feedfacefeedfacefeedfacefeedfacefeedface";
    const URL: &str = "https://ci/pipelines/1";

    fn world() -> (World, String) {
        let names = names(ForgeKind::GitLab);
        let world = World::new(ForgeKind::GitLab, names.epic);
        let project = names.lib.to_owned();
        world.forge.add_project(&project);
        (world, project)
    }

    fn read(status: &str, checks: Vec<Check>, listed: &[(&str, u32)]) -> DefaultCi {
        DefaultCi {
            status: status.to_owned(),
            url: URL.to_owned(),
            checks,
            retries: listed
                .iter()
                .map(|(label, count)| ((*label).to_owned(), *count))
                .collect::<BTreeMap<_, _>>(),
        }
    }

    fn infra(name: &str, reason: &str) -> Check {
        Check {
            infra: Some(reason.to_owned()),
            ..check(name, Conclusion::Failure)
        }
    }

    fn script(world: &World, project: &str, reads: Vec<DefaultCi>) {
        world.forge.state().default_ci.insert(
            format!("{project}@{COMMIT}"),
            reads.into_iter().map(Some).collect::<VecDeque<_>>(),
        );
    }

    fn wait(world: &World, project: &str) -> (Result<Outcome, String>, Vec<String>) {
        let mut emitted = Vec::new();
        let result = block_on(post_merge_v2(
            world.dyn_forge(),
            &world.pace,
            project,
            COMMIT,
            &mut |line| emitted.push(line.to_owned()),
        ));
        (result, emitted)
    }

    #[test]
    fn an_infrastructure_failure_is_retried_and_turns_green() {
        let (world, project) = world();
        let retried = Check {
            job: "build-1-retried".to_owned(),
            ..check("build", Conclusion::Success)
        };
        script(
            &world,
            &project,
            vec![
                read("failed", vec![infra("build", "runner_system_failure")], &[]),
                read("success", vec![retried], &[("ci/build", 1)]),
            ],
        );
        let (result, emitted) = wait(&world, &project);
        assert_eq!(
            emitted,
            ["retried build-1 ci/build runner_system_failure build-1-retried"]
        );
        let outcome = result.expect("post-merge");
        assert_eq!(outcome.code, 0);
        assert_eq!(outcome.lines, [format!("pipeline green success {URL}")]);
    }

    #[test]
    fn a_code_failure_beside_an_infrastructure_failure_is_not_retried() {
        let (world, project) = world();
        script(
            &world,
            &project,
            vec![read(
                "failed",
                vec![
                    infra("build", "runner_system_failure"),
                    check("test", Conclusion::Failure),
                ],
                &[],
            )],
        );
        let (result, emitted) = wait(&world, &project);
        assert!(emitted.is_empty(), "{emitted:?}");
        let outcome = result.expect("post-merge");
        assert_eq!(outcome.lines[0], format!("pipeline red failed {URL}"));
        assert_eq!(
            outcome.lines[1..],
            [
                "failed build-1 ci/build runner_system_failure https://ci/build",
                "failed test-1 ci/test failure https://ci/test",
            ]
        );
        assert!(
            !world
                .forge
                .state()
                .calls
                .iter()
                .any(|c| c.starts_with("retry"))
        );
    }

    #[test]
    fn a_job_the_forge_lists_as_retried_twice_is_not_retried_again() {
        let (world, project) = world();
        script(
            &world,
            &project,
            vec![read(
                "failed",
                vec![infra("build", "runner_system_failure")],
                &[("ci/build", 2)],
            )],
        );
        let (result, emitted) = wait(&world, &project);
        assert!(emitted.is_empty(), "{emitted:?}");
        assert_eq!(
            result.expect("post-merge").lines[0],
            format!("pipeline red failed {URL}")
        );
    }

    #[test]
    fn a_refused_retry_leaves_the_red() {
        let (world, project) = world();
        world.forge.script_refusal(
            "retry_job",
            larch_core::implement_epic::forge::FailureKind::Denied,
            "no",
        );
        script(
            &world,
            &project,
            vec![read(
                "failed",
                vec![infra("build", "get_sources_failure")],
                &[],
            )],
        );
        let (result, emitted) = wait(&world, &project);
        assert!(emitted.is_empty(), "{emitted:?}");
        assert_eq!(
            result.expect("post-merge").lines[0],
            format!("pipeline red failed {URL}")
        );
    }

    #[test]
    fn a_pipeline_still_running_at_the_limit_exits_3_with_no_pipeline_line() {
        let (world, project) = world();
        let running = Check {
            state: CheckState::Running,
            ..check("build", Conclusion::Success)
        };
        script(&world, &project, vec![read("running", vec![running], &[])]);
        let outcome = wait(&world, &project).0.expect("post-merge");
        assert_eq!((outcome.code, outcome.lines.len()), (3, 0));
    }

    #[test]
    fn a_pipeline_failed_with_no_failed_job_after_a_retry_is_waited_for() {
        let (world, project) = world();
        script(
            &world,
            &project,
            vec![read(
                "failed",
                vec![check("build", Conclusion::Success)],
                &[("ci/build", 1)],
            )],
        );
        let outcome = wait(&world, &project).0.expect("post-merge");
        assert_eq!((outcome.code, outcome.lines.len()), (3, 0));
    }

    #[test]
    fn failed_reads_are_asked_again_up_to_five_tries() {
        let (world, project) = world();
        script(
            &world,
            &project,
            vec![read(
                "success",
                vec![check("build", Conclusion::Success)],
                &[],
            )],
        );
        world
            .forge
            .state()
            .fail_times
            .insert("default_ci".to_owned(), 2);
        let outcome = wait(&world, &project).0.expect("post-merge");
        assert_eq!(outcome.lines[0], format!("pipeline green success {URL}"));

        let (world, project) = self::world();
        script(
            &world,
            &project,
            vec![read(
                "success",
                vec![check("build", Conclusion::Success)],
                &[],
            )],
        );
        world
            .forge
            .state()
            .fail_times
            .insert("default_ci".to_owned(), 5);
        assert!(wait(&world, &project).0.is_err());
    }
}
