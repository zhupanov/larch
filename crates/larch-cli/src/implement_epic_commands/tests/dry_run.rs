//! The end-to-end dry runs (acceptance criterion 4), once per forge, on a
//! fixture epic: two repos, a diamond, a `merge_after`, a reformat that
//! matches and one that falls back, a chore, a person step, a red CI, a
//! conflict at landing, a disputed finding, a found bug, a drain into a second
//! session, and a blocked-with-question ending answered through the loop
//! driver. The agents' judgment is played by the test; every deterministic
//! step runs through the verbs.
#[cfg(test)]
mod dry_run_tests {
    use super::super::{FakeWorkspace, World, block_on, check, lines, names};
    use crate::implement_epic_commands::{
        DraftArgs, FoundArgs, RunArgs, StepArgs, StepOnlyArgs, WaitingAddArgs,
        binding::Pace,
        checkpoint::{check_waiting, checkpoint, finish_epic, start_run},
        landing::{ci_wait, land, record_landing},
        looping::{conclude, prepare, record_answer},
        scripted::{Formatted, reformat_make, reformat_recheck, reformat_settle, run_chore},
        steps,
    };
    use larch_core::implement_epic::{
        blocks,
        ci::Conclusion,
        forge::{Closer, ForgeKind, MergeResult},
        landing::{Change, FileChange},
        table::StepState,
    };

    const SESSION_TEMPLATE: &str = "Session {{session}} of {{epic}}; continuation {{continuation}}; answers {{answers}}; hand back to {{handback}}.\n";

    struct Fixture {
        world: World,
        kind: ForgeKind,
    }

    impl Fixture {
        fn issue(project: &str, number: u32) -> String {
            format!("{project}#{number}")
        }

        fn change(&self, project: &str, number: u32) -> String {
            format!("{project}{}{number}", names(self.kind).change)
        }

        fn setup(kind: ForgeKind) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            let forge = &world.forge;
            for project in [n.app, n.lib] {
                forge.add_project(project);
            }
            let epic_title = if kind == ForgeKind::GitHub {
                "[EPIC] Ship it"
            } else {
                "Ship it"
            };
            let plan = "Plan.\n\n| Step | Issue | What |\n|---|---|---|\n| s1 | - | Base |\n\n## Exit\n- all closed\n";
            forge.add_issue(n.epic, epic_title, plan);
            let fixture = Self { world, kind };
            let bodies = [
                (n.lib, 2, "Base"),
                (n.app, 3, "Left"),
                (n.lib, 4, "Right"),
                (n.app, 5, "Join"),
                (n.app, 6, "Format app\n```reformat\nmake fmt\n```\n"),
                (n.lib, 7, "Format lib, no block"),
                (
                    n.app,
                    8,
                    "<!-- implement-epic:chore -->\n```chore\ndelete-branch REPO old\n```\n",
                ),
                (n.app, 9, "Sign the release"),
            ];
            for (project, number, body) in bodies {
                let reference = Self::issue(project, number);
                fixture.world.forge.add_issue(
                    &reference,
                    &format!("Issue {number}"),
                    &body.replace("REPO", n.app),
                );
                fixture
                    .world
                    .forge
                    .state()
                    .issues
                    .get_mut(&reference)
                    .expect("issue")
                    .parent = Some(n.epic.to_owned());
            }
            fixture.world.forge.state().branches.insert(
                format!("{}:old", n.app),
                larch_core::implement_epic::forge::Branch {
                    protected: false,
                    default: false,
                },
            );
            fixture
        }

        fn draft(&self) -> String {
            let n = names(self.kind);
            let header = larch_core::implement_epic::table::STATE_COLUMNS.join("\t");
            let row = |step: &str, kind: &str, issue: String, blocked: &str, after: &str| {
                format!(
                    "{step}\t{kind}\t{issue}\t{blocked}\t{after}\ttodo\t-\t-\t-\t0\t0\t0\t0\t0\t-"
                )
            };
            [
                header,
                row("s1", "issue", Self::issue(n.lib, 2), "-", "-"),
                row("s2", "issue", Self::issue(n.app, 3), "s1", "-"),
                row("s3", "issue", Self::issue(n.lib, 4), "s1", "s2"),
                row("s4", "issue", Self::issue(n.app, 5), "s2,s3", "-"),
                row("r1", "reformat", Self::issue(n.app, 6), "-", "-"),
                row("r2", "reformat", Self::issue(n.lib, 7), "-", "-"),
                row("c1", "chore", Self::issue(n.app, 8), "-", "-"),
                row("p1", "person", Self::issue(n.app, 9), "-", "-"),
            ]
            .join("\n")
                + "\n"
        }

        fn op(&self, operation: &str, step: &str) -> Vec<String> {
            lines(steps::step(&StepArgs {
                run: self.world.run.dir.clone(),
                operation: operation.to_owned(),
                step: step.to_owned(),
                argument: None,
            }))
        }

        /// Play an owner: a PR at `head`, green CI, an agreed hand-back.
        fn agree(&self, step: &str, project: &str, number: u32, head: &str) -> String {
            let pr = self.change(project, number);
            self.world
                .forge
                .add_change(&pr, &format!("{step}-branch"), head);
            self.world.forge.state().diffs.insert(
                head.to_owned(),
                Change::from([(
                    format!("{step}.rs"),
                    FileChange {
                        added: vec![step.to_owned()],
                        removed: Vec::new(),
                    },
                )]),
            );
            self.world.forge.script_checks(
                project,
                head,
                vec![vec![check("test", Conclusion::Success)]],
            );
            let handback = format!(
                "step: {step}\nverdict: agreed\nmr: {pr}\nhead: {head}\nmerged: -\nlanding: -\ndone_by: -\nred_after: 0\nrounds: 1\nblocking: 1\nother: 0\ncapped: 0\nescalate: none\nfound: none\n"
            );
            let dir = self.world.run.step_dir(step).expect("dir");
            std::fs::write(dir.join("handback.md"), handback).expect("handback");
            let recorded = lines(steps::record(&StepOnlyArgs {
                run: self.world.run.dir.clone(),
                step: step.to_owned(),
            }));
            assert_eq!(recorded.last().map(String::as_str), Some("next agreed"));
            pr
        }

        fn land(&self, step: &str) -> Vec<String> {
            let world = &self.world;
            let output = block_on(land(
                world.dyn_forge(),
                &world.pace,
                &world.run,
                &FakeWorkspace::default(),
                step,
            ))
            .expect("land");
            block_on(record_landing(
                world.dyn_forge(),
                &world.run,
                step,
                &output.join("\n"),
            ))
            .expect("record")
        }

        fn state(&self, step: &str) -> StepState {
            self.world
                .run
                .table()
                .expect("table")
                .get(step)
                .expect("step")
                .state
        }

        fn next(&self) -> Vec<String> {
            lines(steps::next(&self.world.run))
        }
    }

    fn session_one(fixture: &Fixture) {
        let n = names(fixture.kind);
        let run = &fixture.world.run;
        let draft = run.dir.join("draft.tsv");
        std::fs::write(&draft, fixture.draft()).expect("draft");
        let drafted = lines(steps::draft(&DraftArgs {
            run: run.dir.clone(),
            file: draft,
            no_skill_steps: false,
        }));
        assert!(
            drafted.contains(&format!("chore-child {}", Fixture::issue(n.app, 8))),
            "{drafted:?}"
        );
        let next = fixture.next();
        assert!(
            next.contains(&"start s1 issue".to_owned()) && next.contains(&"reformat r1".to_owned()),
            "{next:?}"
        );
        assert!(
            next.contains(&"chore c1".to_owned()) && next.contains(&"person p1".to_owned()),
            "{next:?}"
        );

        // The person step goes on the waiting list.
        lines(steps::waiting_add(&WaitingAddArgs {
            run: run.dir.clone(),
            kind: "person".to_owned(),
            reference: "p1".to_owned(),
            holds: "-".to_owned(),
            why: "sign the release".to_owned(),
            lift: None,
        }));
    }

    fn session_one_scripted(fixture: &Fixture) {
        let n = names(fixture.kind);
        let run = &fixture.world.run;
        // The chore runs by script, all guards first.
        let chore = block_on(run_chore(fixture.world.dyn_forge(), run, "c1")).expect("chore");
        assert_eq!(
            chore.lines.last().map(String::as_str),
            Some("chore c1 1 0"),
            "{:?}",
            chore.lines
        );
        let again = block_on(run_chore(fixture.world.dyn_forge(), run, "c1")).expect("rerun");
        assert_eq!(again.lines.last().map(String::as_str), Some("chore c1 0 1"));
        fixture.op("close", "c1");

        // One reformat matches; the other has no block and falls back.
        let workspace = FakeWorkspace {
            formatted: Formatted {
                changed: true,
                files: 3,
                lines: 40,
            },
            ..FakeWorkspace::default()
        };
        fixture.world.forge.script_checks(
            n.app,
            "c0ffee1",
            vec![vec![check("test", Conclusion::Success)]],
        );
        let made = block_on(reformat_make(
            fixture.world.dyn_forge(),
            &fixture.world.pace,
            run,
            &workspace,
            "r1",
        ))
        .expect("do");
        assert!(
            made.last().expect("verdict").starts_with("agreed "),
            "{made:?}"
        );
        let settled = block_on(reformat_settle(
            fixture.world.dyn_forge(),
            run,
            "r1",
            &made.join("\n"),
        ))
        .expect("record do");
        assert!(settled[0].starts_with("next check"));
        let checked = block_on(reformat_recheck(
            fixture.world.dyn_forge(),
            &fixture.world.pace,
            run,
            &workspace,
            "r1",
        ))
        .expect("check");
        assert!(
            checked.last().expect("verdict").starts_with("match "),
            "{checked:?}"
        );
        let agreed = block_on(reformat_settle(
            fixture.world.dyn_forge(),
            run,
            "r1",
            &checked.join("\n"),
        ))
        .expect("record check");
        assert_eq!(agreed.last().map(String::as_str), Some("next land r1"));
        assert_eq!(fixture.state("r1"), StepState::Agreed);
        assert_eq!(fixture.land("r1")[0], "step r1 merged");
        let fallback = block_on(reformat_make(
            fixture.world.dyn_forge(),
            &fixture.world.pace,
            run,
            &workspace,
            "r2",
        ))
        .expect("do r2");
        assert_eq!(fallback, ["full no block"]);
        let fell = block_on(reformat_settle(
            fixture.world.dyn_forge(),
            run,
            "r2",
            "full no block",
        ))
        .expect("fallback");
        assert_eq!(fell, ["fallback r2 no block"]);
        assert_eq!(
            fixture
                .world
                .run
                .table()
                .expect("table")
                .get("r2")
                .expect("r2")
                .note,
            "reformat: no block"
        );
    }

    fn session_one_owners(fixture: &Fixture) {
        let n = names(fixture.kind);
        let run = &fixture.world.run;
        // s1: agreed and landed by its owner's hand-back.
        fixture.op("start", "s1");
        fixture.agree("s1", n.lib, 11, "a1a1a1a");
        assert_eq!(fixture.land("s1")[0], "step s1 merged");
        fixture.op("close", "s1");

        // s2: a red CI first, then a disputed finding, then agreement.
        fixture.op("start", "s2");
        let pr2 = fixture.change(n.app, 12);
        fixture.world.forge.add_change(&pr2, "s2-branch", "b2b2b2b");
        fixture.world.forge.script_checks(
            n.app,
            "b2b2b2b",
            vec![vec![check("test", Conclusion::Failure)]],
        );
        let red = block_on(ci_wait(
            fixture.world.dyn_forge(),
            &fixture.world.pace,
            &pr2,
            "b2b2b2b",
        ))
        .expect("ci");
        assert!(red.lines[0].starts_with("red failed"), "{:?}", red.lines);
        let disputed = "step: s2\nverdict: escalate\nmr: PR\nhead: b2b2b2b\nmerged: -\nlanding: -\ndone_by: -\nred_after: 0\nrounds: 2\nblocking: 2\nother: 1\ncapped: 1\nescalate: disputed findings-3.md 2\nfound: none\n".replace("PR", &pr2);
        std::fs::write(
            run.step_dir("s2").expect("dir").join("handback.md"),
            disputed,
        )
        .expect("handback");
        let recorded = lines(steps::record(&StepOnlyArgs {
            run: run.dir.clone(),
            step: "s2".to_owned(),
        }));
        assert_eq!(
            recorded,
            ["escalate disputed findings-3.md 2", "next escalate"]
        );
        let body = run.dir.join("finding.md");
        std::fs::write(&body, "Both readings of finding 2.").expect("body");
        let person = lines(steps::found(&FoundArgs {
            run: run.dir.clone(),
            kind: "person".to_owned(),
            step: "s2".to_owned(),
            project: n.app.to_owned(),
            title: "Decide finding 2".to_owned(),
            body_file: body.clone(),
            bug_of: None,
            holds: Some("s2".to_owned()),
            ..FoundArgs::default()
        }));
        assert!(person[0].starts_with("found person "), "{person:?}");

        // A found bug of the merged step s1 becomes a step at once, first.
        let bug = lines(steps::found(&FoundArgs {
            run: run.dir.clone(),
            kind: "bug".to_owned(),
            step: "s2".to_owned(),
            project: n.lib.to_owned(),
            title: "Base leaks".to_owned(),
            body_file: body,
            bug_of: Some("s1".to_owned()),
            holds: None,
            ..FoundArgs::default()
        }));
        assert!(bug[0].starts_with("found bug "), "{bug:?}");
        assert!(
            fixture.world.run.table().expect("table").steps[0]
                .name
                .starts_with('b')
        );
    }

    fn session_one_landing(fixture: &Fixture) {
        let n = names(fixture.kind);
        let run = &fixture.world.run;
        // s3 waits to merge after s2; its landing conflicts.
        fixture.op("start", "s3");
        let pr3 = fixture.agree("s3", n.lib, 13, "c3c3c3c");
        assert!(
            !fixture.next().contains(&"land s3".to_owned()),
            "merge_after holds the landing"
        );
        let mut table = run.table().expect("table");
        table.get_mut("s3").expect("s3").merge_after.clear();
        run.save_table(&table).expect("table");
        fixture
            .world
            .forge
            .state()
            .merges
            .insert(pr3, [MergeResult::Conflict("conflict".to_owned())].into());
        let conflicted = fixture.land("s3");
        assert!(
            conflicted.contains(&"owner s3 why=conflict".to_owned()),
            "{conflicted:?}"
        );
        assert_eq!(fixture.state("s3"), StepState::Review);

        // Drain: the driver's context is over its limit.
        run.write("draining", "\n").expect("drain");
        let drained = fixture.next();
        assert!(
            drained.last().expect("verdict").starts_with("drain "),
            "{drained:?}"
        );
        assert!(
            !drained.iter().any(|line| line.starts_with("start ")),
            "{drained:?}"
        );
    }

    fn checkpoint_and_hand_back(
        fixture: &Fixture,
        verdict: &str,
        loop_dir: &std::path::Path,
        session: u32,
    ) {
        let run = &fixture.world.run;
        let transcripts = fixture.world.scratch().join("transcripts");
        std::fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
        let continuation =
            "#### Where the run stands\nDraining.\n#### First\nnone.\n#### Instructions\nnone.\n";
        let file = run.dir.join("continue-draft.md");
        std::fs::write(&file, continuation).expect("continuation");
        lines(steps::continuation(
            &crate::implement_epic_commands::FileArgs {
                run: run.dir.clone(),
                file,
            },
        ));
        let outcome = block_on(checkpoint(
            fixture.world.dyn_forge(),
            run,
            Some(&transcripts),
            false,
            false,
        ))
        .expect("checkpoint");
        assert!(
            outcome.lines[0].starts_with("checkpoint "),
            "{:?}",
            outcome.lines
        );
        assert!(
            outcome
                .lines
                .iter()
                .any(|line| line.starts_with("children ")),
            "{:?}",
            outcome.lines
        );
        let epic = run.epic();
        let body = fixture.world.forge.state().issues[&epic].body.clone();
        assert!(
            blocks::read_block(&body, "state").is_some()
                && blocks::read_block(&body, "plan").is_some()
        );
        let handback = format!(
            "session: {session}\nverdict: {verdict}\nrun: {}\ncontinuation: {}\nsummary: none\nwhy: {verdict}\n",
            run.dir.display(),
            run.dir.join("continue.md").display()
        );
        std::fs::write(loop_dir.join(format!("session-{session}.md")), handback)
            .expect("session handback");
    }

    fn dry_run(kind: ForgeKind) {
        let fixture = Fixture::setup(kind);
        let n = names(kind);
        let loop_dir = fixture.world.scratch().join("loop");
        std::fs::create_dir_all(&loop_dir).expect("loop");
        std::fs::write(loop_dir.join("epic"), format!("{}\n", n.epic)).expect("epic");
        let started = prepare(
            &loop_dir,
            n.epic,
            None,
            "steps none",
            SESSION_TEMPLATE,
            fixture.world.scratch(),
        )
        .expect("start");
        assert_eq!(started[1], "session 1");
        assert_eq!(started[2], "continuation epic");

        session_one(&fixture);
        session_one_scripted(&fixture);
        session_one_owners(&fixture);
        session_one_landing(&fixture);
        checkpoint_and_hand_back(&fixture, "next", &loop_dir, 1);
        let ended = conclude(&loop_dir).expect("end");
        assert!(ended[0].starts_with("start "), "{ended:?}");

        // Session 2 starts fresh from the epic alone.
        let second = fixture.world.scratch().join("second");
        let loaded = lines(start_run(&crate::implement_epic_commands::StartRunArgs {
            scratch: second,
            epic: n.epic.to_owned(),
            session: 2,
            protocol: 1,
            transcript: None,
            session_id: None,
            loop_dir: None,
            limit: None,
        }));
        assert!(loaded.contains(&"state loaded".to_owned()), "{loaded:?}");
        let restarted = prepare(
            &loop_dir,
            n.epic,
            None,
            "steps 1",
            SESSION_TEMPLATE,
            fixture.world.scratch(),
        )
        .expect("start 2");
        assert_eq!(restarted[1], "session 2");
        assert!(restarted[2].ends_with("continue.md"), "{restarted:?}");

        // The person step's issue closes: the waiting check settles and closes it.
        let p1 = Fixture::issue(n.app, 9);
        fixture
            .world
            .forge
            .state()
            .issues
            .get_mut(&p1)
            .expect("p1")
            .open = false;
        let settled =
            block_on(check_waiting(fixture.world.dyn_forge(), &fixture.world.run)).expect("check");
        assert!(
            settled.contains(&"settled p1 closed".to_owned()),
            "{settled:?}"
        );
        assert_eq!(fixture.state("p1"), StepState::Done);

        blocked_and_answered(&fixture, &loop_dir);
    }

    fn blocked_and_answered(fixture: &Fixture, loop_dir: &std::path::Path) {
        let n = names(fixture.kind);
        // A blocked ending with a question, answered through the loop driver.
        lines(steps::waiting_add(&WaitingAddArgs {
            run: fixture.world.run.dir.clone(),
            kind: "question".to_owned(),
            reference: String::new(),
            holds: "s4".to_owned(),
            why: "Which API?".to_owned(),
            lift: None,
        }));
        checkpoint_and_hand_back(fixture, "blocked", loop_dir, 2);
        let asked = conclude(loop_dir).expect("ask");
        assert_eq!(asked[0], "ask blocked blocked");
        assert!(
            asked
                .iter()
                .any(|line| line.starts_with("question q") && line.ends_with("Which API?")),
            "{asked:?}"
        );
        let reference = asked[1].split(' ').nth(1).expect("ref").to_owned();
        assert_eq!(
            record_answer(loop_dir, &reference, "Use v2.", None, &Pace::fake(0)).expect("answer"),
            [format!("answered {reference}")]
        );
        assert!(record_answer(loop_dir, "q99", "x", None, &Pace::fake(0)).is_err());
        let third = prepare(
            loop_dir,
            n.epic,
            None,
            "steps 1",
            SESSION_TEMPLATE,
            fixture.world.scratch(),
        )
        .expect("start 3");
        assert!(third[3].ends_with("answers-3.md"), "{third:?}");

        // A closed child whose step is under way is reopened when a PR closed it.
        let s4 = Fixture::issue(n.app, 5);
        {
            let mut state = fixture.world.forge.state();
            let issue = state.issues.get_mut(&s4).expect("s4");
            issue.open = false;
            issue.closer = Some(Closer::Change("pr-url".to_owned()));
            drop(state);
        }
        let synced = lines(crate::implement_epic_commands::checkpoint::sync_verb(
            &RunArgs {
                run: fixture.world.run.dir.clone(),
            },
        ));
        assert!(
            synced
                .iter()
                .any(|line| line.contains("closed, step is todo")),
            "{synced:?}"
        );
        assert!(fixture.world.forge.state().issues[&s4].open, "reopened");

        // Finishing refuses while steps are open.
        let finish = block_on(finish_epic(
            fixture.world.dyn_forge(),
            &fixture.world.run,
            "Shipped.",
        ))
        .expect("finish");
        assert_eq!(finish.code, 1);

        // `/audit-implement-epic` reads back every session comment the run
        // wrote, with no fault: the audit's readers match these writers.
        let audit = fixture.world.scratch().join("audit");
        let collected = crate::audit_implement_epic_commands::collect(
            &crate::audit_implement_epic_commands::CollectArgs {
                epic: n.epic.to_owned(),
                out: audit.clone(),
            },
        )
        .expect("audit");
        let summary = std::fs::read_to_string(audit.join("summary.md")).expect("summary");
        assert!(
            collected.lines.contains(&"sessions 1".to_owned())
                && collected.lines.contains(&"faults 0".to_owned()),
            "{:?}\n{summary}",
            collected.lines
        );
        // The fixture prices no agents, so the session has no number.
        assert!(summary.contains("| 20260101T000000Z | ok |"), "{summary}");
    }

    #[test]
    fn the_dry_run_covers_the_fixture_epic_on_github() {
        dry_run(ForgeKind::GitHub);
    }

    #[test]
    fn the_dry_run_covers_the_fixture_epic_on_gitlab() {
        dry_run(ForgeKind::GitLab);
    }

    fn brief_args(
        fixture: &Fixture,
        role: &str,
        template: &std::path::Path,
        why: Option<&str>,
    ) -> crate::implement_epic_commands::BriefArgs {
        crate::implement_epic_commands::BriefArgs {
            run: fixture.world.run.dir.clone(),
            step: "s1".to_owned(),
            work: None,
            role: role.to_owned(),
            template: template.to_path_buf(),
            why: why.map(str::to_owned),
            number: Some(2),
            context_file: None,
            findings_file: None,
            values: vec!["prs=a/lib#11".to_owned()],
            size: None,
            reviewer: None,
        }
    }

    #[test]
    fn a_new_owner_needs_no_reason_and_a_successor_does() {
        let fixture = Fixture::setup(ForgeKind::GitHub);
        let run = &fixture.world.run;
        let draft = run.dir.join("draft.tsv");
        std::fs::write(&draft, fixture.draft()).expect("draft");
        lines(steps::draft(&DraftArgs {
            run: run.dir.clone(),
            file: draft,
            no_skill_steps: false,
        }));
        let template = run.dir.join("owner.md");
        std::fs::write(
            &template,
            "{{description}}: {{start_line}} {{prs}} round {{round}} next {{next}}\n",
        )
        .expect("template");
        let first = lines(steps::brief(&brief_args(
            &fixture, "owner", &template, None,
        )));
        assert_eq!(first[1], "description s1 own");
        let path = first[0].strip_prefix("brief ").expect("path");
        let text = std::fs::read_to_string(path).expect("brief");
        assert!(
            text.starts_with("s1 own: New step") && text.contains("a/lib#11 round 1 next 1"),
            "{text}"
        );
        assert_eq!(run.lists().running, ["s1"], "an owner holds a slot");
        fixture.op("start", "s1");
        assert!(
            steps::brief(&brief_args(&fixture, "owner", &template, None)).is_err(),
            "a successor needs why"
        );
        let second = lines(steps::brief(&brief_args(
            &fixture,
            "owner",
            &template,
            Some("stale"),
        )));
        assert_eq!(second[1], "description s1 own 2");
        let worker = lines(steps::brief(&brief_args(
            &fixture, "checker", &template, None,
        )));
        let text = std::fs::read_to_string(worker[0].strip_prefix("brief ").expect("path"))
            .expect("brief");
        assert!(
            text.contains("round 2 next 1"),
            "a worker's round comes from --number: {text}"
        );
        let context = run.dir.join("context.md");
        std::fs::write(&context, "please rebase onto main").expect("context");
        let mut refused = brief_args(&fixture, "owner", &template, Some("other"));
        refused.context_file = Some(context);
        assert!(
            steps::brief(&refused).is_err(),
            "a rewrite request is refused"
        );
    }

    #[test]
    fn protocol_two_briefs_carry_the_plugin_root_and_protocol_one_the_variable() {
        const ROOT: &str = "/tmp/x/larch/58.1.0";
        for protocol in [1, 2] {
            let fixture = Fixture::setup(ForgeKind::GitHub);
            let run = &fixture.world.run;
            if protocol == 2 {
                run.write("protocol", "2\n").expect("protocol");
            }
            let draft = run.dir.join("draft.tsv");
            std::fs::write(&draft, fixture.draft()).expect("draft");
            lines(steps::draft(&DraftArgs {
                run: run.dir.clone(),
                file: draft,
                no_skill_steps: false,
            }));
            let template = run.dir.join("owner.md");
            std::fs::write(
                &template,
                "Run `\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" implement-epic log`.\n{{land_line}}\n",
            )
            .expect("template");
            let mut args = brief_args(&fixture, "owner", &template, None);
            args.values.clear();
            let root = if protocol == 2 {
                for bad in ["/tmp/x\"y", "/tmp/$x"] {
                    let refused = steps::brief_at(&args, Some(bad)).expect_err("refused");
                    assert!(refused.contains(bad), "{refused}");
                }
                assert!(steps::brief_at(&args, None).is_err(), "no root");
                ROOT
            } else {
                "${CLAUDE_PLUGIN_ROOT}"
            };
            let printed = lines(steps::brief_at(&args, Some(ROOT)));
            let text = std::fs::read_to_string(printed[0].strip_prefix("brief ").expect("path"))
                .expect("brief");
            // Under protocol 1 the driver lands a step not yet agreed (#9316).
            let land = if protocol == 2 {
                format!(
                    "You land this step: `\"{root}/scripts/larch.sh\" implement-epic land --run {} --step s1 --prs <PRs> --heads <heads>`, the step's PRs in order and each one's agreed head, 40 hex digits.",
                    run.dir.display()
                )
            } else {
                "The driver lands this step (it is not agreed yet): hand back `agreed`.".to_owned()
            };
            assert_eq!(
                text,
                format!("Run `\"{root}/scripts/larch.sh\" implement-epic log`.\n{land}\n"),
                "protocol {protocol}"
            );
            assert_eq!(
                larch_core::implement_epic::brief::lint_filled(&text).is_empty(),
                protocol == 2
            );
        }
    }

    /// #9316: under protocol 1, `land` refuses a step that is not `agreed`
    /// and only the session records an owner's `agreed`, so the owner of a
    /// `todo`, `doing` or `review` step is told the driver lands it; an
    /// `agreed` step's owner (a successor after a red or a conflict) lands
    /// it. Protocol 2's owner lands in any state, naming its PRs and heads
    /// (#9207).
    #[test]
    fn protocol_one_owners_land_only_an_agreed_step() {
        for protocol in [1u8, 2] {
            for state in [
                StepState::Todo,
                StepState::Doing,
                StepState::Review,
                StepState::Agreed,
            ] {
                let fixture = Fixture::setup(ForgeKind::GitHub);
                let run = &fixture.world.run;
                if protocol == 2 {
                    run.write("protocol", "2\n").expect("protocol");
                }
                let draft = run.dir.join("draft.tsv");
                std::fs::write(&draft, fixture.draft()).expect("draft");
                lines(steps::draft(&DraftArgs {
                    run: run.dir.clone(),
                    file: draft,
                    no_skill_steps: false,
                }));
                let mut table = run.table().expect("table");
                table.get_mut("s1").expect("s1").state = state;
                run.save_table(&table).expect("save");
                let template = run.dir.join("owner.md");
                std::fs::write(&template, "{{land_line}}\n").expect("template");
                let why = (state != StepState::Todo).then_some("other");
                let mut args = brief_args(&fixture, "owner", &template, why);
                args.values.clear();
                let printed = lines(steps::brief_at(&args, Some("/tmp/x/larch/58.1.0")));
                let text =
                    std::fs::read_to_string(printed[0].strip_prefix("brief ").expect("path"))
                        .expect("brief");
                let owner_lands = protocol == 2 || state == StepState::Agreed;
                if owner_lands {
                    assert!(
                        text.starts_with("You land this step: `")
                            && text.contains("implement-epic land --run "),
                        "protocol {protocol} {state:?}: {text}"
                    );
                } else {
                    assert_eq!(
                        text,
                        "The driver lands this step (it is not agreed yet): hand back `agreed`.\n",
                        "protocol {protocol} {state:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn protocol_two_keeps_the_variable_in_the_values_filled_into_a_brief() {
        let fixture = Fixture::setup(ForgeKind::GitHub);
        let run = &fixture.world.run;
        run.write("protocol", "2\n").expect("protocol");
        let draft = run.dir.join("draft.tsv");
        std::fs::write(&draft, fixture.draft()).expect("draft");
        lines(steps::draft(&DraftArgs {
            run: run.dir.clone(),
            file: draft,
            no_skill_steps: false,
        }));
        let template = run.dir.join("fixer.md");
        std::fs::write(
            &template,
            "Run `\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\"`.\n{{findings}}{{extra}}\n",
        )
        .expect("template");
        let findings = run.dir.join("findings.md");
        let finding = "owner.md:27 passes `--template ${CLAUDE_PLUGIN_ROOT}/x` unquoted\n";
        std::fs::write(&findings, finding).expect("findings");
        // A protocol-2 fixer starts past the fixer limit, bound by the
        // owner's decisions for its round (#9175).
        let step_dir = run.step_dir("s1").expect("step dir");
        std::fs::write(
            step_dir.join("log.md"),
            "- 2026-01-02T00:00:00Z note: context fixer 150000 1: s1 own\n",
        )
        .expect("log");
        std::fs::write(step_dir.join("findings-2.md"), "").expect("round findings");
        std::fs::write(step_dir.join("decisions-2.md"), "").expect("decisions");
        let mut args = brief_args(&fixture, "fixer", &template, None);
        args.findings_file = Some(findings);
        args.values = vec!["extra=see ${CLAUDE_PLUGIN_ROOT}".to_owned()];
        let printed = lines(steps::brief_at(&args, Some("/tmp/x/larch/58.1.0")));
        let text = std::fs::read_to_string(printed[0].strip_prefix("brief ").expect("path"))
            .expect("brief");
        assert_eq!(
            text,
            format!(
                "Run `\"/tmp/x/larch/58.1.0/scripts/larch.sh\"`.\n{finding}see ${{CLAUDE_PLUGIN_ROOT}}\n"
            )
        );
    }

    #[test]
    fn a_scripted_job_holds_its_step_only_while_it_runs() {
        let fixture = Fixture::setup(ForgeKind::GitLab);
        let run = &fixture.world.run;
        let draft = run.dir.join("draft.tsv");
        std::fs::write(&draft, fixture.draft()).expect("draft");
        lines(steps::draft(&DraftArgs {
            run: run.dir.clone(),
            file: draft,
            no_skill_steps: false,
        }));
        let n = names(ForgeKind::GitLab);
        fixture.world.forge.state().settings.remove(n.app);
        let workspace = FakeWorkspace::default();
        let failed = block_on(reformat_make(
            fixture.world.dyn_forge(),
            &fixture.world.pace,
            run,
            &workspace,
            "r1",
        ));
        assert!(failed.is_err(), "the forge error surfaces");
        assert!(
            fixture.next().contains(&"reformat r1".to_owned()),
            "a failed job leaves the step schedulable"
        );
        let lock = run
            .step_dir("r1")
            .expect("dir")
            .join(crate::implement_epic_commands::scripted::SCRIPT_LOCK);
        std::fs::write(&lock, format!("{} r1 of {}\n", std::process::id(), n.epic)).expect("lock");
        assert!(
            !fixture.next().contains(&"reformat r1".to_owned()),
            "a running job is not started twice"
        );
        let held = block_on(reformat_make(
            fixture.world.dyn_forge(),
            &fixture.world.pace,
            run,
            &workspace,
            "r1",
        ))
        .expect("held");
        assert_eq!(held, ["held running"]);
        let settled = block_on(reformat_settle(
            fixture.world.dyn_forge(),
            run,
            "r1",
            "held running",
        ))
        .expect("noop");
        assert_eq!(settled, ["held r1"]);
        assert!(
            lock.exists(),
            "recording a held output keeps the running job's claim"
        );
    }
}
