//! The scheduler under protocol 2 (#9162) on both fake forges: a run from its
//! first draft to done with an `:agreed` pair and a skill step in two
//! projects, where `land` refuses a blocker moved back between `next` and
//! `land`; what a drain counts; and protocol 1's `land`, unchanged. Then
//! `Parallel:` pacing (#9163): `draft`'s faults and warning, the saved lines
//! `start-run` writes and `next` reads, and a whole paced run.
#[cfg(test)]
mod scheduler_v2_tests {
    use super::super::{FakeWorkspace, World, block_on, check, lines, names};
    use crate::implement_epic_commands::{
        BriefArgs, DraftArgs, Outcome, SetArgs, StartRunArgs, StepArgs, StepOnlyArgs,
        WaitingAddArgs,
        checkpoint::start_run,
        landing::{land, record_landing},
        steps::{self, HANDBACK_RECORDED},
    };
    use larch_core::implement_epic::{
        ci::Conclusion,
        draft::{PARALLEL_TSV, malformed_parallel, parallel_twice},
        forge::{ChangeState, ForgeKind},
        landing::{Change, FileChange, lock_line},
        ops::add,
        table::{STATE_COLUMNS, StepKind, StepState},
    };
    use larch_test_support::FakePipeline;
    use std::fmt::Write as _;

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// A full commit SHA of one repeated digit: protocol 2 lands only full
    /// SHAs.
    fn sha(digit: char) -> String {
        std::iter::repeat_n(digit, 40).collect()
    }

    fn issue(kind: ForgeKind, project: &str, number: u32) -> String {
        let n = names(kind);
        let project = if project == "lib" { n.lib } else { n.app };
        format!("{project}#{number}")
    }

    fn pr(kind: ForgeKind, project: &str, number: u32) -> String {
        let n = names(kind);
        let project = if project == "lib" { n.lib } else { n.app };
        format!("{project}{}{number}", n.change)
    }

    /// A run of `protocol` drafted from `(step, kind, issue, blocked_by,
    /// note)` rows, each issue a child of the epic.
    fn world(kind: ForgeKind, protocol: u8, rows: &[(&str, &str, String, &str, &str)]) -> World {
        let (world, drafted) = drafted(kind, protocol, "Plan.\n", rows);
        lines(drafted);
        world
    }

    /// A run of `protocol` whose epic's body is `body`, and its `draft` of
    /// the rows `world` takes.
    fn drafted(
        kind: ForgeKind,
        protocol: u8,
        body: &str,
        rows: &[(&str, &str, String, &str, &str)],
    ) -> (World, Result<Outcome, String>) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_project(n.lib);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", body);
        if protocol == 2 {
            world.run.write("protocol", "2\n").expect("protocol");
        }
        let mut text = STATE_COLUMNS.join("\t") + "\n";
        for (step, step_kind, reference, blocked, note) in rows {
            if reference != "-" {
                let body = if *step_kind == "reformat" {
                    "Format\n```reformat\nmake fmt\n```\n"
                } else {
                    "A leaf.\n"
                };
                world
                    .forge
                    .add_issue(reference, &format!("Leaf {step}"), body);
                world
                    .forge
                    .state()
                    .issues
                    .get_mut(reference)
                    .expect("child")
                    .parent = Some(n.epic.to_owned());
            }
            let _ = writeln!(
                text,
                "{step}\t{step_kind}\t{reference}\t{blocked}\t-\ttodo\t-\t-\t-\t0\t0\t0\t0\t0\t{note}"
            );
        }
        let file = world.run.dir.join("draft.tsv");
        std::fs::write(&file, text).expect("draft");
        let drafted = steps::draft(&DraftArgs {
            run: world.run.dir.clone(),
            file,
            no_skill_steps: false,
        });
        (world, drafted)
    }

    fn next(world: &World) -> Vec<String> {
        lines(steps::next(&world.run))
    }

    fn op(world: &World, operation: &str, step: &str) -> Vec<String> {
        lines(steps::step(&StepArgs {
            run: world.run.dir.clone(),
            operation: operation.to_owned(),
            step: step.to_owned(),
            argument: None,
        }))
    }

    fn set(world: &World, step: &str, field: &str) {
        lines(steps::set(&SetArgs {
            run: world.run.dir.clone(),
            step: step.to_owned(),
            fields: vec![field.to_owned()],
            force: false,
        }));
    }

    /// Put `step` on the running list, as an agent's brief does.
    fn running(world: &World, step: &str) {
        let mut lists = world.run.lists();
        add(&mut lists.running, step);
        world.run.save_lists(&lists).expect("running");
    }

    /// A PR at `head` with green CI: on GitLab, the merge request's head
    /// pipeline.
    fn change(world: &World, step: &str, pr: &str, head: &str) {
        world.forge.add_change(pr, &format!("{step}-branch"), head);
        world.forge.state().diffs.insert(
            head.to_owned(),
            Change::from([(
                format!("{step}.rs"),
                FileChange {
                    added: vec![step.to_owned()],
                    removed: Vec::new(),
                },
            )]),
        );
        let (project, iid) = pr.rsplit_once(['#', '!']).expect("pr");
        if pr.contains('!') {
            world.forge.set_head_pipeline(
                pr,
                iid,
                FakePipeline {
                    change: pr.to_owned(),
                    project: project.to_owned(),
                    sha: Some(head.to_owned()),
                    git_ref: format!("refs/merge-requests/{iid}/head"),
                    ..FakePipeline::default()
                },
            );
        }
        world.forge.script_checks(
            project,
            head,
            vec![vec![check("test", Conclusion::Success)]],
        );
    }

    /// The owner's agreed hand-back in the form of the run's protocol,
    /// recorded.
    fn agreed(world: &World, step: &str, pr: &str, head: &str) {
        let dir = world.run.step_dir(step).expect("dir");
        let text = if world.run.protocol().expect("protocol") == 2 {
            format!(
                "step: {step}\nverdict: agreed\nmr: {pr}\nhead: {head}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: easy a small change\nreviewers: review 1 codex cursor\ncontested: 0\nsettled: -\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n"
            )
        } else {
            format!(
                "step: {step}\nverdict: agreed\nmr: {pr}\nhead: {head}\nmerged: -\nlanding: -\ndone_by: -\nred_after: 0\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\nescalate: none\nfound: none\n"
            )
        };
        super::super::reviewed_for(&dir, &text);
        std::fs::write(dir.join("handback.md"), text).expect("handback");
        let recorded = lines(steps::record(&StepOnlyArgs {
            run: world.run.dir.clone(),
            step: step.to_owned(),
        }));
        assert_eq!(recorded.last().map(String::as_str), Some("next agreed"));
    }

    fn land_output(world: &World, step: &str) -> Vec<String> {
        block_on(land(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            &FakeWorkspace::default(),
            step,
        ))
        .expect("land")
    }

    /// Land `step` and record it, as the session does on a `land` line.
    fn land_step(world: &World, step: &str) {
        let output = land_output(world, step);
        let recorded = block_on(record_landing(
            world.dyn_forge(),
            &world.run,
            step,
            &output.join("\n"),
        ))
        .expect("record");
        assert_eq!(recorded[0], format!("step {step} merged"), "{output:?}");
    }

    /// Start, agree, land and close an issue step.
    fn finish(world: &World, step: &str, pr: &str, head: &str) {
        op(world, "start", step);
        running(world, step);
        change(world, step, pr, head);
        agreed(world, step, pr, head);
        assert_eq!(next(world), [format!("land {step}"), "go".to_owned()]);
        land_step(world, step);
        op(world, "close", step);
    }

    /// The skill step `k` merged its app and lib PRs: both merged on the
    /// forge, which protocol 2's `skill-record` reads, and in its hand-back.
    /// Returns the lines `skill-record` prints.
    fn skill_merged(world: &World, kind: ForgeKind) -> Vec<String> {
        let prs = [pr(kind, "app", 40), pr(kind, "lib", 41)];
        let mut expected = Vec::new();
        for pr in &prs {
            world.forge.add_change(pr, "release", &sha('e'));
            world
                .forge
                .state()
                .changes
                .get_mut(pr)
                .expect("change")
                .state = ChangeState::Merged;
            expected.push(format!("mr {pr} merged https://forge.test/{pr}"));
        }
        let dir = world.run.step_dir("k").expect("dir");
        std::fs::write(
            dir.join("handback.md"),
            format!(
                "step: k\nfinished: yes\nmerged: {}\nwaiting: none\nstopped: none\nissues: none\n",
                prs.join(",")
            ),
        )
        .expect("handback");
        expected.push("next close".to_owned());
        expected
    }

    fn state(world: &World, pr: &str) -> ChangeState {
        world.forge.state().changes.get(pr).expect("change").state
    }

    #[test]
    fn a_protocol_two_run_goes_from_its_draft_to_done() {
        for kind in KINDS {
            let world = world(
                kind,
                2,
                &[
                    ("s1", "issue", issue(kind, "app", 2), "-", "-"),
                    ("s2", "issue", issue(kind, "app", 3), "s1:agreed", "-"),
                    ("k", "skill", "-".to_owned(), "-", "skill: release"),
                    ("w", "issue", issue(kind, "app", 5), "k", "-"),
                    ("g", "issue", issue(kind, "lib", 6), "k", "-"),
                ],
            );
            assert_eq!(next(&world), ["start s1 issue", "start k skill", "go"]);
            for step in ["s1", "k"] {
                op(&world, "start", step);
                running(&world, step);
            }
            assert_eq!(next(&world), ["wait"]);

            // s2 starts, and lands, once s1 is agreed.
            let (pr1, pr2) = (pr(kind, "app", 11), pr(kind, "app", 12));
            change(&world, "s1", &pr1, &sha('a'));
            agreed(&world, "s1", &pr1, &sha('a'));
            assert!(
                world
                    .run
                    .dir
                    .join("steps/s1")
                    .join(HANDBACK_RECORDED)
                    .exists()
            );
            assert_eq!(next(&world), ["land s1", "start s2 issue", "go"]);
            op(&world, "start", "s2");
            running(&world, "s2");
            change(&world, "s2", &pr2, &sha('b'));
            agreed(&world, "s2", &pr2, &sha('b'));
            assert_eq!(next(&world), ["land s1", "land s2", "go"]);

            // The skill step merged its app PR; its lib PR is open.
            set(
                &world,
                "k",
                &format!("mr={},{}", pr(kind, "app", 40), pr(kind, "lib", 41)),
            );
            set(&world, "k", "head=merged,open");
            assert_eq!(next(&world), ["land s1", "land s2", "start w issue", "go"]);
            // Starting the skill step again forgets what it read.
            op(&world, "start", "k");
            let table = world.run.table().expect("table");
            let k = table.get("k").expect("k");
            assert!(k.head.is_empty(), "{:?}", k.head);
            assert_eq!(k.mr.len(), 2);
            assert_eq!(next(&world), ["land s1", "land s2", "go"]);
            set(&world, "k", "head=merged,open");

            // s1 moves back between `next` and `land`: s2's landing refuses.
            op(&world, "review", "s1");
            assert_eq!(land_output(&world, "s2"), ["blocked blocked_by s1:agreed"]);
            assert_eq!(state(&world, &pr2), ChangeState::Open, "nothing merged");
            assert!(!world.run.dir.join("steps/s2/landing.lock").exists());
            assert_eq!(next(&world), ["review s1", "start w issue", "go"]);
            running(&world, "s1");
            agreed(&world, "s1", &pr1, &sha('a'));
            assert_eq!(next(&world), ["land s1", "land s2", "start w issue", "go"]);
            land_step(&world, "s1");
            land_step(&world, "s2");
            assert_eq!(state(&world, &pr2), ChangeState::Merged);
            assert_eq!(
                next(&world),
                ["close s1", "close s2", "start w issue", "go"]
            );
            op(&world, "close", "s1");
            op(&world, "close", "s2");

            // w works in the app project, which the skill step finished; g
            // waits for the whole skill step.
            finish(&world, "w", &pr(kind, "app", 13), &sha('c'));
            assert_eq!(next(&world), ["wait"]);
            let expected = skill_merged(&world, kind);
            assert_eq!(
                lines(steps::skill_record(&StepOnlyArgs {
                    run: world.run.dir.clone(),
                    step: "k".to_owned(),
                })),
                expected
            );
            assert_eq!(next(&world), ["close k", "start g issue", "go"]);
            op(&world, "close", "k");
            op(&world, "start", "g");
            running(&world, "g");
            let pr_g = pr(kind, "lib", 14);
            change(&world, "g", &pr_g, &sha('d'));
            agreed(&world, "g", &pr_g, &sha('d'));
            land_step(&world, "g");
            assert_eq!(next(&world), ["close g", "go"]);
            op(&world, "close", "g");
            assert_eq!(next(&world), ["done"], "{kind:?}");
        }
    }

    fn brief(world: &World, step: &str) -> Vec<String> {
        let template = world.run.dir.join("owner.md");
        std::fs::write(&template, "Own {{step}}.\n").expect("template");
        lines(steps::brief_at(
            &BriefArgs {
                run: world.run.dir.clone(),
                step: step.to_owned(),
                work: None,
                role: "owner".to_owned(),
                template,
                why: Some("more".to_owned()),
                number: None,
                context_file: None,
                findings_file: None,
                values: Vec::new(),
                size: None,
                reviewer: None,
            },
            Some("/tmp/larch"),
        ))
    }

    #[test]
    fn a_drain_counts_only_work_that_must_hand_back() {
        for kind in KINDS {
            let world = world(
                kind,
                2,
                &[
                    ("a", "issue", issue(kind, "app", 2), "-", "-"),
                    ("b", "issue", issue(kind, "app", 3), "-", "-"),
                    ("c", "reformat", issue(kind, "app", 4), "-", "-"),
                ],
            );
            for step in ["a", "b", "c"] {
                op(&world, "start", step);
                running(&world, step);
            }
            let approval = pr(kind, "app", 9);
            lines(steps::waiting_add(&WaitingAddArgs {
                run: world.run.dir.clone(),
                kind: "approval".to_owned(),
                reference: approval,
                holds: "b".to_owned(),
                why: "review".to_owned(),
                lift: None,
            }));
            world.run.write("draining", "t\t1\n").expect("draining");
            let lock = world.run.step_dir("c").expect("dir").join("script.lock");
            let epic = names(kind).epic;
            std::fs::write(&lock, lock_line(999_999_999, "c", epic)).expect("dead");
            let drain = |world: &World| next(world).last().cloned().expect("verdict");
            assert_eq!(drain(&world), "drain 1");
            std::fs::write(&lock, lock_line(std::process::id(), "c", epic)).expect("alive");
            assert_eq!(drain(&world), "drain 2");

            // a's hand-back is recorded and the session keeps its slot: a
            // waits for no hand-back until its successor's brief.
            let pr_a = pr(kind, "app", 11);
            let head_a = sha('a');
            change(&world, "a", &pr_a, &head_a);
            let dir = world.run.step_dir("a").expect("dir");
            std::fs::write(
                dir.join("handback.md"),
                format!(
                    "step: a\nverdict: more\nmr: {pr_a}\nhead: {head_a}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: first review\nleft: none\n"
                ),
            )
            .expect("handback");
            lines(steps::record(&StepOnlyArgs {
                run: world.run.dir.clone(),
                step: "a".to_owned(),
            }));
            running(&world, "a");
            assert_eq!(drain(&world), "drain 1");
            brief(&world, "a");
            assert!(!dir.join(HANDBACK_RECORDED).exists());
            assert_eq!(drain(&world), "drain 2");
        }
    }

    #[test]
    fn protocol_one_lands_on_merge_after_alone() {
        for kind in KINDS {
            let world = world(
                kind,
                1,
                &[
                    ("s4", "issue", issue(kind, "app", 2), "-", "-"),
                    ("s5", "issue", issue(kind, "app", 3), "s4", "-"),
                ],
            );
            let (pr4, pr5) = (pr(kind, "app", 11), pr(kind, "app", 12));
            op(&world, "start", "s4");
            change(&world, "s4", &pr4, "a1a1a1a");
            agreed(&world, "s4", &pr4, "a1a1a1a");
            land_step(&world, "s4");
            op(&world, "start", "s5");
            change(&world, "s5", &pr5, "b2b2b2b");
            agreed(&world, "s5", &pr5, "b2b2b2b");
            // A revert takes s4 back; protocol 1 lands s5 all the same.
            let mut table = world.run.table().expect("table");
            table.get_mut("s4").expect("s4").state =
                larch_core::implement_epic::table::StepState::Review;
            world.run.save_table(&table).expect("save");
            assert_eq!(next(&world), ["review s4", "land s5", "go"]);
            land_step(&world, "s5");
            assert!(
                !world
                    .run
                    .dir
                    .join("steps/s5")
                    .join(HANDBACK_RECORDED)
                    .exists()
            );
        }
    }

    // ---- Pacing (#9163) -----------------------------------------------------

    /// The epic's `Parallel:` line capping its app project at `n`.
    fn cap_app(kind: ForgeKind, n: usize) -> String {
        format!("Plan.\n\n- **Parallel:** `{}` {n}.\n", names(kind).app)
    }

    /// The app project's issue steps `doing`, `review` or `agreed`.
    fn paced_app(world: &World, kind: ForgeKind) -> usize {
        let app = format!("{}#", names(kind).app);
        let table = world.run.table().expect("table");
        table
            .steps
            .iter()
            .filter(|step| {
                step.kind == StepKind::Issue
                    && step
                        .issue
                        .as_deref()
                        .is_some_and(|issue| issue.starts_with(&app))
                    && matches!(
                        step.state,
                        StepState::Doing | StepState::Review | StepState::Agreed
                    )
            })
            .count()
    }

    fn drafted_lines(drafted: Result<Outcome, String>) -> (u8, Vec<String>) {
        let outcome = drafted.expect("draft");
        (outcome.code, outcome.lines)
    }

    #[test]
    fn draft_checks_parallel_lines_under_protocol_two_only() {
        for kind in KINDS {
            let n = names(kind);
            let rows = [("a", "issue", issue(kind, "app", 2), "-", "-")];
            let body = format!(
                "Plan.\nParallel: {app} 1\n- Parallel: {app} 2\nParallel: {app} 1*2\n",
                app = n.app
            );
            let (world, out) = drafted(kind, 2, &body, &rows);
            assert_eq!(
                drafted_lines(out),
                (
                    1,
                    vec![
                        format!("fault {} given twice", n.app),
                        format!(
                            "fault {}",
                            malformed_parallel(&format!("Parallel: {} 1*2", n.app))
                        ),
                    ]
                )
            );
            assert!(!world.run.exists(PARALLEL_TSV));
            drop(world);

            let (world, out) = drafted(kind, 1, &body, &rows);
            assert_eq!(drafted_lines(out), (0, vec!["draft 1 0".to_owned()]));
            assert!(!world.run.exists(PARALLEL_TSV), "protocol 1 saves nothing");
            drop(world);

            let body = format!("Plan.\nParallel: {} 1\n", n.lib);
            let (world, out) = drafted(kind, 2, &body, &rows);
            assert_eq!(
                drafted_lines(out),
                (
                    0,
                    vec![
                        format!(
                            "warning parallel: {} is the project of no issue or reformat step of the draft, so its line caps nothing until a step has an issue there",
                            n.lib
                        ),
                        "draft 1 1".to_owned(),
                    ]
                )
            );
            assert_eq!(world.run.read(PARALLEL_TSV), format!("{}\t1\n", n.lib));
        }
    }

    /// A protocol-1 run of `rows` whose run directory holds a cap on the app
    /// project.
    fn world_v1_capped(kind: ForgeKind, rows: &[(&str, &str, String, &str, &str)]) -> World {
        let world = world(kind, 1, rows);
        world
            .run
            .write(PARALLEL_TSV, &format!("{}\t1\n", names(kind).app))
            .expect("cap");
        world
    }

    #[test]
    fn start_run_saves_the_lines_and_next_reads_them_mid_run() {
        for kind in KINDS {
            let n = names(kind);
            let rows = [
                ("w1", "issue", issue(kind, "app", 2), "-", "-"),
                ("w2", "issue", issue(kind, "app", 3), "-", "-"),
                ("w3", "issue", issue(kind, "app", 4), "-", "-"),
            ];
            let world = world(kind, 2, &rows);
            assert_eq!(
                next(&world),
                ["start w1 issue", "start w2 issue", "start w3 issue", "go"]
            );

            // The body is edited mid-run; the next session's start saves it.
            let edited = format!(
                "Plan.\nParallel: {app} 3\n* Parallel: {app} 1\nParallel: {lib} 1*2\n",
                app = n.app,
                lib = n.lib
            );
            world
                .forge
                .state()
                .issues
                .get_mut(n.epic)
                .expect("epic")
                .body = edited;
            world.claude_session("5c1e2d3f");
            let started = lines(start_run(&StartRunArgs {
                scratch: world.scratch().join("second"),
                epic: n.epic.to_owned(),
                session: 2,
                protocol: 2,
                transcript: None,
                session_id: None,
                loop_dir: None,
                limit: None,
            }));
            let dir = std::path::PathBuf::from(started[0].strip_prefix("run ").expect("run"));
            let saved = std::fs::read_to_string(dir.join(PARALLEL_TSV)).expect("saved");
            assert_eq!(
                saved,
                format!(
                    "{app}\t3\n{app}\t1\nParallel: {lib} 1*2\n",
                    app = n.app,
                    lib = n.lib
                )
            );

            // `next` caps at the smaller number and never stops on a line.
            world.run.write(PARALLEL_TSV, &saved).expect("saved");
            assert_eq!(next(&world), ["start w1 issue", "go"]);
            assert_eq!(
                steps::parallel_caps(&world.run).1,
                [
                    format!("next: warning: {}", parallel_twice(n.app)),
                    format!(
                        "next: warning: {}",
                        malformed_parallel(&format!("Parallel: {} 1*2", n.lib))
                    ),
                ]
            );
            let malformed = format!("Parallel: {} 1*2", n.app);
            world
                .run
                .write(PARALLEL_TSV, &format!("{malformed}\n"))
                .expect("malformed");
            assert_eq!(
                next(&world),
                ["start w1 issue", "start w2 issue", "start w3 issue", "go"]
            );
            assert_eq!(
                steps::parallel_caps(&world.run).1,
                [format!("next: warning: {}", malformed_parallel(&malformed))]
            );

            // Protocol 1 reads no line.
            drop(world);
            let world = world_v1_capped(kind, &rows);
            assert_eq!(
                next(&world),
                ["start w1 issue", "start w2 issue", "start w3 issue", "go"]
            );
        }
    }

    #[test]
    fn a_paced_run_keeps_one_app_step_under_way_but_a_lent_one() {
        for kind in KINDS {
            let rows = [
                ("a", "issue", issue(kind, "app", 2), "-", "-"),
                ("b", "issue", issue(kind, "app", 3), "a", "-"),
                ("c", "issue", issue(kind, "app", 4), "-", "-"),
                ("u", "issue", issue(kind, "app", 5), "-", "-"),
            ];
            let (world, out) = drafted(kind, 2, &cap_app(kind, 1), &rows);
            lines(out);
            set(&world, "b", "merge_after=c");
            let step = |world: &World, expected: &[&str], under: usize| {
                assert_eq!(next(world), expected, "{kind:?}");
                assert_eq!(paced_app(world, kind), under, "{kind:?} {expected:?}");
            };

            step(&world, &["start a issue", "go"], 0);
            finish(&world, "a", &pr(kind, "app", 11), &sha('a'));
            step(&world, &["start b issue", "go"], 0);
            op(&world, "start", "b");
            running(&world, "b");
            step(&world, &["wait"], 1);
            change(&world, "b", &pr(kind, "app", 12), &sha('b'));
            agreed(&world, "b", &pr(kind, "app", 12), &sha('b'));

            // b waits on c to land: c starts on b's place, u doesn't.
            step(&world, &["start c issue", "go"], 1);
            op(&world, "start", "c");
            running(&world, "c");
            step(&world, &["wait"], 2);
            change(&world, "c", &pr(kind, "app", 13), &sha('c'));
            agreed(&world, "c", &pr(kind, "app", 13), &sha('c'));
            step(&world, &["land c", "go"], 2);
            land_step(&world, "c");
            step(&world, &["land b", "close c", "go"], 1);
            op(&world, "close", "c");
            land_step(&world, "b");
            step(&world, &["close b", "start u issue", "go"], 0);
            op(&world, "close", "b");
            finish(&world, "u", &pr(kind, "app", 14), &sha('d'));
            step(&world, &["done"], 0);
        }
    }
}
