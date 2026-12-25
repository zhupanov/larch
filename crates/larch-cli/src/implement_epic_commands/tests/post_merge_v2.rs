//! Protocol 2's `post-merge` wait (#9196) on the fake forge: retries of the
//! default branch's infrastructure failures, exit 3 at the limit, and
//! patient reads.
#[cfg(test)]
mod post_merge_v2_tests {
    use super::super::{World, block_on, check, names};
    use crate::implement_epic_commands::{
        Outcome, PostMergeArgs,
        landing::{post_merge_retry, post_merge_v2, post_merge_verb},
    };
    use larch_core::implement_epic::{
        ci::{ChangedFile, Check, CheckState, Conclusion, Optional, Unsettled},
        forge::{DefaultCi, FailureKind, ForgeKind},
        settings::limits,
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
            pipeline: "1".to_owned(),
            status: status.to_owned(),
            url: URL.to_owned(),
            checks,
            retries: listed
                .iter()
                .map(|(label, count)| ((*label).to_owned(), *count))
                .collect::<BTreeMap<_, _>>(),
            ..DefaultCi::default()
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
        let reads: Vec<String> = world
            .forge
            .state()
            .calls
            .iter()
            .filter(|call| call.starts_with("default-ci "))
            .cloned()
            .collect();
        assert_eq!(
            reads,
            [
                format!("default-ci {project} {COMMIT} -"),
                format!("default-ci {project} {COMMIT} 1"),
            ],
            "after a retry the retried pipeline is read by its id"
        );
    }

    /// #9769: with the new job's id not known, the old failure still listed
    /// neither settles the wait nor spends another retry.
    #[test]
    fn a_retry_whose_new_job_is_not_known_waits_until_the_rerun_shows() {
        let (world, project) = world();
        world.forge.state().lost_retry_ids = true;
        let old = || read("failed", vec![infra("build", "runner_system_failure")], &[]);
        let retried = Check {
            job: "build-1-retried".to_owned(),
            ..check("build", Conclusion::Success)
        };
        let settled = read("success", vec![retried], &[("ci/build", 1)]);
        script(&world, &project, vec![old(), old(), old(), settled]);
        let (result, emitted) = wait(&world, &project);
        assert_eq!(
            emitted,
            ["retried build-1 ci/build runner_system_failure -"]
        );
        let outcome = result.expect("post-merge");
        assert_eq!(outcome.lines, [format!("pipeline green success {URL}")]);
    }

    /// #9769: two workflows can share a label; each one's retry is waited for.
    #[test]
    fn two_retries_that_share_a_label_are_each_waited_for() {
        let names = names(ForgeKind::GitHub);
        for lost in [true, false] {
            let world = World::new(ForgeKind::GitHub, names.epic);
            world.forge.add_project(names.lib);
            world.forge.state().lost_retry_ids = lost;
            let old = |job: &str| Check {
                job: job.to_owned(),
                ..infra("build", "system-failure")
            };
            let new = |job: &str| Check {
                job: format!("{job}-retried"),
                ..check("build", Conclusion::Success)
            };
            let github = |checks| DefaultCi {
                runs: ["11", "12"]
                    .iter()
                    .flat_map(|job| [(*job).to_owned(), format!("{job}-retried")])
                    .map(|job| (job.clone(), format!("run-{}", &job[..2])))
                    .collect(),
                superseded: Vec::new(),
                ..superseded(checks, &[])
            };
            let reads = vec![
                github(vec![old("11"), old("12")]),
                github(vec![old("11"), new("12")]),
                github(vec![new("11"), new("12")]),
            ];
            script(&world, names.lib, reads);
            let (result, emitted) = wait(&world, names.lib);
            assert_eq!(emitted.len(), 2, "lost ids: {lost}: {emitted:?}");
            assert_eq!(
                result.expect("post-merge").lines,
                ["pipeline green success https://ci/build"],
                "lost ids: {lost}"
            );
        }
    }

    #[test]
    fn a_job_retried_twice_in_one_call_settles_on_its_latest_retry() {
        let (world, project) = world();
        let again = Check {
            job: "build-1-retried".to_owned(),
            ..infra("build", "runner_system_failure")
        };
        let green = Check {
            job: "build-1-retried-retried".to_owned(),
            ..check("build", Conclusion::Success)
        };
        script(
            &world,
            &project,
            vec![
                read("failed", vec![infra("build", "runner_system_failure")], &[]),
                read("failed", vec![again], &[("ci/build", 1)]),
                read("success", vec![green], &[("ci/build", 2)]),
            ],
        );
        let (result, emitted) = wait(&world, &project);
        assert_eq!(
            emitted,
            [
                "retried build-1 ci/build runner_system_failure build-1-retried",
                "retried build-1-retried ci/build runner_system_failure build-1-retried-retried",
            ]
        );
        let outcome = result.expect("post-merge");
        assert_eq!(
            outcome.code, 0,
            "the first retry's id is no longer waited for"
        );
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

    /// #9413: a retry held back while the run is still going is asked again
    /// at the next poll and spends no retry.
    #[test]
    fn a_retry_held_while_its_run_is_going_is_asked_again_and_turns_green() {
        let (world, project) = world();
        let held = usize::try_from(limits::CI_INFRA_RETRIES).expect("retries");
        for _ in 0..held {
            world.forge.script_refusal(
                "retry_job",
                FailureKind::StillRunning,
                "/repos/o/r/actions/jobs/1/rerun returned 403: The workflow run containing this job is already running",
            );
        }
        let failed = read("failed", vec![infra("build", "runner_system_failure")], &[]);
        let mut reads = vec![failed; held + 1];
        let retried = Check {
            job: "build-1-retried".to_owned(),
            ..check("build", Conclusion::Success)
        };
        reads.push(read("success", vec![retried], &[("ci/build", 1)]));
        script(&world, &project, reads);
        let (result, emitted) = wait(&world, &project);
        assert_eq!(
            emitted,
            ["retried build-1 ci/build runner_system_failure build-1-retried"]
        );
        let outcome = result.expect("post-merge");
        assert_eq!(outcome.code, 0);
        assert_eq!(outcome.lines, [format!("pipeline green success {URL}")]);
        let calls = &world.forge.state().calls;
        let calls = calls.iter().filter(|call| call.starts_with("retry "));
        assert_eq!(calls.count(), held + 1);
    }

    const HELD: &str = "/repos/o/r/actions/jobs/1/rerun returned 403: The workflow run containing this job is already running";

    /// #9413: a retry held for the whole wait never turns it red: it exits 3
    /// at the limit with no line, and a look whose every retry was held
    /// leaves the pipeline running.
    #[test]
    fn a_retry_held_for_the_whole_wait_exits_3_at_the_limit() {
        let (world, project) = world();
        let polls = limits::POST_MERGE_SECONDS / limits::CI_POLL_SECONDS;
        let held = usize::try_from(polls).expect("polls") + 10;
        for _ in 0..held {
            world
                .forge
                .script_refusal("retry_job", FailureKind::StillRunning, HELD);
        }
        let failed = read("failed", vec![infra("build", "runner_system_failure")], &[]);
        script(&world, &project, vec![failed]);
        let (result, emitted) = wait(&world, &project);
        assert!(emitted.is_empty(), "{emitted:?}");
        let outcome = result.expect("post-merge");
        assert_eq!((outcome.code, outcome.lines.len()), (3, 0));

        let (world, project) = self::world();
        world
            .forge
            .script_refusal("retry_job", FailureKind::StillRunning, HELD);
        let (mut own, mut new_jobs, mut followed) = (BTreeMap::new(), Vec::new(), None);
        let mut emitted = Vec::new();
        let unsettled = block_on(post_merge_retry(
            world.dyn_forge(),
            (&project, COMMIT, &read("failed", vec![], &[])),
            vec![infra("build", "runner_system_failure")],
            (&mut own, &mut new_jobs, &mut followed),
            &mut |line| emitted.push(line.to_owned()),
        ));
        assert_eq!(unsettled, Some(Unsettled::Running));
        assert!(emitted.is_empty() && own.is_empty() && followed.is_none());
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
    fn a_stuck_optional_check_holds_the_wait_for_ten_minutes_only() {
        for (optional, settles) in [(Optional::Ordinary, true), (Optional::No, false)] {
            let (world, project) = world();
            let mut scan = check("scan", Conclusion::Success);
            scan.state = CheckState::Running;
            scan.optional = optional;
            let checks = vec![check("build", Conclusion::Success), scan];
            script(&world, &project, vec![read("running", checks, &[])]);
            let started = world.pace.now();
            let outcome = wait(&world, &project).0.expect("outcome");
            let green = |line: &String| line.starts_with("pipeline green ");
            assert_eq!(outcome.lines.iter().any(green), settles);
            let waited = world.pace.now() - started;
            assert_eq!(waited == limits::CI_OPTIONAL_SECONDS, settles, "{waited}");
        }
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
    fn no_pipeline_is_none_after_60_s_unless_github_requires_a_check() {
        let (world, project) = world();
        assert!(world.forge.state().settings[&project].requires_checks);
        script(&world, &project, Vec::new());
        let outcome = wait(&world, &project).0.expect("post-merge");
        assert_eq!(
            (outcome.code, outcome.lines),
            (0, vec!["pipeline none - -".to_owned()]),
            "GitLab's pipeline setting is the merge request's"
        );

        let names = names(ForgeKind::GitHub);
        let world = World::new(ForgeKind::GitHub, names.epic);
        let project = names.lib.to_owned();
        world.forge.add_project(&project);
        script(&world, &project, Vec::new());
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

    /// A read of GitHub, whose newer push cancelled the job `publish`.
    fn superseded(checks: Vec<Check>, listed: &[(&str, u32)]) -> DefaultCi {
        DefaultCi {
            pipeline: String::new(),
            url: String::new(),
            superseded: vec![Check {
                url: "https://ci/runs/1".to_owned(),
                ..check("publish", Conclusion::Cancelled)
            }],
            ..read("", checks, listed)
        }
    }

    #[test]
    fn a_run_a_newer_push_cancelled_is_superseded_and_no_red() {
        let names = names(ForgeKind::GitHub);
        let line = "pipeline superseded cancelled https://ci/runs/1".to_owned();
        let build = |state| Check {
            state,
            ..check("build", Conclusion::Success)
        };
        let passed = build(CheckState::Done(Conclusion::Success));
        let code = build(CheckState::Done(Conclusion::Failure));
        let running = build(CheckState::Running);
        for (reads, code, first) in [
            (vec![superseded(vec![], &[])], 0, Some(line.as_str())),
            (
                vec![
                    superseded(vec![running.clone()], &[]),
                    superseded(vec![passed], &[]),
                ],
                0,
                Some(line.as_str()),
            ),
            (
                vec![superseded(vec![code], &[])],
                0,
                Some("pipeline red failed https://ci/build"),
            ),
            (vec![superseded(vec![running], &[])], 3, None),
        ] {
            let world = World::new(ForgeKind::GitHub, names.epic);
            world.forge.add_project(names.lib);
            script(&world, names.lib, reads);
            let outcome = wait(&world, names.lib).0.expect("post-merge");
            assert_eq!(outcome.code, code);
            assert_eq!(outcome.lines.first().map(String::as_str), first);
        }
    }

    #[test]
    fn a_retried_job_a_newer_push_cancels_is_superseded_and_never_retried_past_the_ceiling() {
        let names = names(ForgeKind::GitHub);
        let world = World::new(ForgeKind::GitHub, names.epic);
        world.forge.add_project(names.lib);
        let mut cancelled = superseded(vec![], &[("ci/publish", 1)]);
        cancelled.superseded[0].job = "publish-1-retried".to_owned();
        let failed = DefaultCi {
            superseded: Vec::new(),
            ..superseded(vec![infra("publish", "system-failure")], &[])
        };
        script(&world, names.lib, vec![failed, cancelled]);
        let (result, emitted) = wait(&world, names.lib);
        assert_eq!(emitted.len(), 1);
        assert_eq!(
            result.expect("post-merge").lines,
            ["pipeline superseded cancelled https://ci/runs/1"]
        );
        // A failure left in the superseded run is a red, not a rerun.
        let mut left = superseded(vec![infra("build", "system-failure")], &[]);
        left.no_rerun.insert(left.checks[0].job.clone());
        script(&world, names.lib, vec![left]);
        let (result, emitted) = wait(&world, names.lib);
        assert_eq!(emitted, [""; 0]);
        assert!(result.expect("post-merge").lines[0].starts_with("pipeline red failed "));
        // Asked again, the forge lists both retries: none is left.
        let mut spent = superseded(vec![infra("build", "source-fetch")], &[("ci/build", 2)]);
        spent.no_rerun.insert(spent.checks[0].job.clone());
        script(&world, names.lib, vec![spent]);
        let (result, emitted) = wait(&world, names.lib);
        assert_eq!(emitted, [""; 0]);
        let lines = result.expect("post-merge").lines;
        assert!(lines[0].starts_with("pipeline red failed "));
        let fetch = |line: &String| line.starts_with("diagnosed build-1 ci/build ");
        assert!(lines.iter().any(fetch), "{lines:?}");
    }

    #[test]
    fn an_unfinished_superseded_run_can_still_fail_after_the_retries_ran_out() {
        let names = names(ForgeKind::GitHub);
        let world = World::new(ForgeKind::GitHub, names.epic);
        world.forge.add_project(names.lib);
        let run = Check {
            state: CheckState::Running,
            required: false,
            ..check("run", Conclusion::Success)
        };
        let spent = infra("build", "source-fetch");
        let mut going = superseded(vec![spent.clone(), run], &[("ci/build", 2)]);
        let ids = going.checks.iter().map(|check| check.job.clone());
        going.no_rerun = ids.collect();
        // A failure of the code's own is read with nothing superseded.
        let ended = DefaultCi {
            superseded: Vec::new(),
            ..superseded(
                vec![spent, check("test", Conclusion::Failure)],
                &[("ci/build", 2)],
            )
        };
        script(&world, names.lib, vec![going, ended]);
        let (result, emitted) = wait(&world, names.lib);
        assert_eq!(emitted, [""; 0]);
        let lines = result.expect("post-merge").lines;
        assert!(lines[0].starts_with("pipeline red failed "));
        let late = |line: &String| line.starts_with("failed test-1 ci/test ");
        assert!(lines.iter().any(late), "{lines:?}");
    }

    #[test]
    fn a_retried_job_whose_run_was_replaced_is_no_longer_waited_for() {
        let names = names(ForgeKind::GitHub);
        for (replaced, code) in [(true, 0), (false, 3)] {
            let world = World::new(ForgeKind::GitHub, names.epic);
            world.forge.add_project(names.lib);
            let github = |checks| DefaultCi {
                superseded: Vec::new(),
                ..superseded(checks, &[])
            };
            let mut green = github(vec![check("build", Conclusion::Success)]);
            if replaced {
                green.replaced.insert("7".to_owned());
            }
            let mut failed = github(vec![infra("build", "system-failure")]);
            failed.runs.insert("build-1".to_owned(), "7".to_owned());
            script(&world, names.lib, vec![failed, green]);
            let (result, emitted) = wait(&world, names.lib);
            assert_eq!(emitted.len(), 1);
            let outcome = result.expect("post-merge");
            assert_eq!(outcome.code, code, "only not listed yet: {}", !replaced);
            let line = "pipeline green success https://ci/build".to_owned();
            assert_eq!(outcome.lines.first(), replaced.then_some(&line));
        }
    }

    fn exhausted_fetch(world: &World, project: &str) {
        script(
            world,
            project,
            vec![read(
                "failed",
                vec![infra("build", "get_sources_failure")],
                &[("ci/build", 2)],
            )],
        );
    }

    fn diagnosed(world: &World, project: &str) -> Vec<String> {
        let outcome = wait(world, project).0.expect("post-merge");
        assert_eq!(outcome.lines[0], format!("pipeline red failed {URL}"));
        outcome
            .lines
            .into_iter()
            .filter(|line| line.starts_with("diagnosed "))
            .collect()
    }

    #[test]
    fn a_fetch_failure_whose_retries_ran_out_is_diagnosed() {
        let (world, project) = world();
        exhausted_fetch(&world, &project);
        world.forge.state().landed_files.insert(
            format!("{project}@{COMMIT}"),
            vec![ChangedFile {
                path: ".gitmodules".to_owned(),
                patch: Some("@@ -1 +1 @@\n-a\n+b\n".to_owned()),
                ..ChangedFile::default()
            }],
        );
        assert_eq!(
            diagnosed(&world, &project),
            ["diagnosed build-1 ci/build the merge changes .gitmodules: the code's, likely"]
        );

        let (world, project) = self::world();
        exhausted_fetch(&world, &project);
        world.forge.state().checkout_errors.insert(
            format!("{project}#build-1"),
            "fatal: unable to access 'https://h/p.git/': Could not resolve host: h".to_owned(),
        );
        let lines = diagnosed(&world, &project);
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].starts_with("diagnosed build-1 ci/build the merge changes neither")
                && lines[0].ends_with("Could not resolve host: h): the runner's"),
            "{lines:?}"
        );

        let (world, project) = self::world();
        exhausted_fetch(&world, &project);
        let lines = diagnosed(&world, &project);
        assert!(
            lines[0].ends_with("the checkout error (none in its trace) tells neither the runner's nor the code's: undetermined"),
            "{lines:?}"
        );
    }

    #[test]
    fn only_a_fetch_failure_out_of_retries_is_diagnosed() {
        let (world, project) = world();
        script(
            &world,
            &project,
            vec![read(
                "failed",
                vec![
                    infra("build", "get_sources_failure"),
                    check("test", Conclusion::Failure),
                ],
                &[],
            )],
        );
        assert_eq!(diagnosed(&world, &project), Vec::<String>::new());
        let calls = world.forge.state().calls.clone();
        assert!(
            !calls.iter().any(|call| call.starts_with("retry")),
            "{calls:?}"
        );
    }

    #[test]
    fn a_failed_bridge_beside_an_infrastructure_failure_blocks_the_retry() {
        let (world, project) = world();
        let bridge = Check {
            workflow: "ship".to_owned(),
            ..check("deploy", Conclusion::Failure)
        };
        script(
            &world,
            &project,
            vec![read(
                "failed",
                vec![infra("build", "runner_system_failure"), bridge],
                &[],
            )],
        );
        let (result, emitted) = wait(&world, &project);
        assert!(emitted.is_empty(), "{emitted:?}");
        let outcome = result.expect("post-merge");
        assert_eq!(
            outcome.lines[1..],
            [
                "failed build-1 ci/build runner_system_failure https://ci/build",
                "failed deploy-1 ship/deploy failure https://ci/deploy",
            ]
        );
    }

    fn verb(world: &World, project: &str, commit: &str) -> Result<Outcome, String> {
        post_merge_verb(&PostMergeArgs {
            run: world.run.dir.clone(),
            project: project.to_owned(),
            commit: commit.to_owned(),
        })
    }

    #[test]
    fn protocol_one_through_the_verb_waits_as_version_58_did() {
        let (world, project) = world();
        // The default branch's own pipeline is scripted too: protocol 1
        // never reads it.
        script(
            &world,
            &project,
            vec![read(
                "failed",
                vec![infra("build", "runner_system_failure")],
                &[],
            )],
        );
        world.forge.script_checks(
            &project,
            COMMIT,
            vec![vec![infra("build", "runner_system_failure")]],
        );
        let outcome = verb(&world, &project, COMMIT).expect("post-merge");
        assert_eq!(
            (outcome.code, outcome.lines),
            (0, vec!["pipeline red failed https://ci/build".to_owned()])
        );
        let calls = world.forge.state().calls.clone();
        assert!(
            !calls.iter().any(|call| call.starts_with("retry")),
            "{calls:?}"
        );

        let (world, project) = self::world();
        let running = Check {
            state: CheckState::Running,
            ..check("build", Conclusion::Success)
        };
        world
            .forge
            .script_checks(&project, "abc1234", vec![vec![running]]);
        let outcome = verb(&world, &project, "abc1234").expect("post-merge");
        assert_eq!(
            (outcome.code, outcome.lines),
            (0, vec!["pipeline timeout - abc1234".to_owned()]),
            "protocol 1 takes a short commit and reads a timeout as a line"
        );
    }

    #[test]
    fn protocol_two_through_the_verb_wants_a_full_commit() {
        let (world, project) = world();
        world.run.write("protocol", "2\n").expect("protocol");
        script(
            &world,
            &project,
            vec![read(
                "success",
                vec![check("build", Conclusion::Success)],
                &[],
            )],
        );
        assert!(verb(&world, &project, "abc1234").is_err());
        let outcome = verb(&world, &project, COMMIT).expect("post-merge");
        assert_eq!(outcome.lines, [format!("pipeline green success {URL}")]);
    }
}
