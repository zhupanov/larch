//! The landing rules (section 6, The landing's course) on both forges.
#[cfg(test)]
mod landing_rules_tests {
    use super::super::{FakeWorkspace, World, block_on, check, names};
    use crate::implement_epic_commands::landing::{ci_wait, land, record_landing};
    use larch_core::implement_epic::{
        ci::{CheckState, Conclusion},
        forge::{
            ChangeState, ForgeKind, MergeResult, Mergeability, Review, ReviewKind, RunForge as _,
            UpdateResult,
        },
        landing::{Change, FileChange, MergeCall, SENT_SECONDS, SentMerge, settle_merge},
        settings::limits,
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_test_support::CallHook;

    fn change_of(line: &str) -> Change {
        Change::from([(
            "src/lib.rs".to_owned(),
            FileChange {
                added: vec![line.to_owned()],
                removed: Vec::new(),
            },
        )])
    }

    /// A world with one agreed step on one PR at `abcdef1`, green CI.
    fn agreed(kind: ForgeKind, repo: &str) -> (World, String) {
        let names = names(kind);
        let world = World::new(kind, names.epic);
        let project = format!("{}-{repo}", names.lib);
        let pr = format!("{project}{}7", names.change);
        world.forge.add_project(&project);
        world.forge.add_change(&pr, "feature", "abcdef1");
        world.forge.add_issue(&format!("{project}#2"), "Do it", "");
        world
            .forge
            .state()
            .diffs
            .insert("abcdef1".to_owned(), change_of("x"));
        world.forge.script_checks(
            &project,
            "abcdef1",
            vec![vec![check("test", Conclusion::Success)]],
        );
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{project}#2")));
        step.state = StepState::Agreed;
        step.mr = vec![pr.clone()];
        step.head = vec!["abcdef1".to_owned()];
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        (world, pr)
    }

    fn landed(world: &World) -> Vec<String> {
        block_on(land(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            &FakeWorkspace::default(),
            "s1",
        ))
        .expect("land")
    }

    #[test]
    fn protocol_1_prints_review_required_for_an_owed_approval_and_lifts_nothing() {
        let (world, pr) = agreed(ForgeKind::GitLab, "owed");
        let project = pr.split('!').next().expect("project").to_owned();
        {
            let mut state = world.forge.state();
            state.owed.insert(pr.clone(), true);
            state.lift_projects.insert(
                project,
                larch_test_support::FakeLiftProject {
                    host: "forge.test".to_owned(),
                    id: 42,
                    settings: vec![larch_core::implement_epic::forge::ApprovalSetting {
                        name: "rule Security".to_owned(),
                        value: "2".to_owned(),
                        lifted: "0".to_owned(),
                        rest: String::new(),
                        branches: Vec::new(),
                        mr_rule: false,
                        satisfied: false,
                    }],
                    ..larch_test_support::FakeLiftProject::default()
                },
            );
        }
        assert_eq!(
            landed(&world).last().map(String::as_str),
            Some(format!("review-required {pr} not_approved").as_str())
        );
        let calls = world.forge.state().calls.clone();
        assert!(
            !calls
                .iter()
                .any(|call| call.starts_with("write approval") || call.starts_with("save title")),
            "{calls:?}"
        );
    }

    #[test]
    fn every_review_kind_prints_todays_reason() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for (review, why) in [
                (ReviewKind::Approval, "notapproved"),
                (ReviewKind::Thread, "discussionsnotresolved"),
                (ReviewKind::Changes, "changes were requested"),
                (ReviewKind::Other, "statuschecksmustpass"),
            ] {
                let (world, pr) = agreed(kind, "kinds");
                world
                    .forge
                    .state()
                    .changes
                    .get_mut(&pr)
                    .expect("pr")
                    .mergeable = Mergeability::ReviewRequired(Review::new(review, why));
                assert_eq!(
                    landed(&world).last().map(String::as_str),
                    Some(format!("review-required {pr} {why}").as_str())
                );
                let (world, pr) = agreed(kind, "kinds-merge");
                world.forge.state().merges.insert(
                    pr.clone(),
                    [MergeResult::ReviewRequired(Review::new(review, why))].into(),
                );
                assert_eq!(
                    landed(&world).last().map(String::as_str),
                    Some(format!("review-required {pr} {why}").as_str())
                );
            }
        }
    }

    #[test]
    fn a_green_pr_merges_and_records() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = agreed(kind, "green");
            let lines = landed(&world);
            assert_eq!(
                lines.last().map(String::as_str),
                Some("merged s1"),
                "{lines:?}"
            );
            assert!(
                lines
                    .iter()
                    .any(|line| line.starts_with(&format!("head {pr} abcdef1 ")))
            );
            let recorded = block_on(record_landing(
                world.dyn_forge(),
                &world.run,
                "s1",
                &lines.join("\n"),
            ))
            .expect("record");
            assert!(
                recorded.iter().any(|line| line.starts_with("landed ")),
                "{recorded:?}"
            );
            assert_eq!(
                world
                    .run
                    .table()
                    .expect("table")
                    .get("s1")
                    .expect("s1")
                    .state,
                StepState::Merged
            );
            let again = landed(&world);
            assert_eq!(
                again.last().map(String::as_str),
                Some("blocked s1 is merged")
            );
        }
    }

    #[test]
    fn a_stale_base_is_brought_in_and_a_second_timeout_conflicts() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = agreed(kind, "stale");
            world
                .forge
                .state()
                .changes
                .get_mut(&pr)
                .expect("pr")
                .mergeable = Mergeability::Behind;
            let project = pr.split(['#', '!']).next().expect("project").to_owned();
            world.forge.script_checks(
                &project,
                "abcdefe",
                vec![vec![check("test", Conclusion::Success)]],
            );
            let lines = landed(&world);
            assert_eq!(
                lines.last().map(String::as_str),
                Some("merged s1"),
                "{lines:?}"
            );
            assert!(
                lines
                    .iter()
                    .any(|line| line.starts_with(&format!("head {pr} abcdefe "))),
                "{lines:?}"
            );
            let calls = world.forge.state().calls.clone();
            let rebase = kind == ForgeKind::GitLab;
            assert!(
                calls
                    .iter()
                    .any(|call| call == &format!("update {pr} abcdef1 rebase={rebase}")),
                "{calls:?}"
            );

            let (world, pr) = agreed(kind, "timeout");
            world
                .forge
                .state()
                .changes
                .get_mut(&pr)
                .expect("pr")
                .mergeable = Mergeability::Behind;
            world.forge.state().updates.insert(
                pr.clone(),
                [UpdateResult::Timeout, UpdateResult::Timeout].into(),
            );
            let lines = landed(&world);
            assert_eq!(
                lines.last().map(String::as_str),
                Some(format!("conflict {pr} the update timed out twice").as_str())
            );
        }
    }

    #[test]
    fn a_new_head_lands_only_with_the_same_change() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = agreed(kind, "pushed");
            world.forge.state().changes.get_mut(&pr).expect("pr").head = "1234567".to_owned();
            world
                .forge
                .state()
                .diffs
                .insert("1234567".to_owned(), change_of("y"));
            let lines = landed(&world);
            assert_eq!(
                lines.last().map(String::as_str),
                Some(format!("conflict {pr} someone pushed").as_str())
            );

            let (world, pr) = agreed(kind, "adopted");
            world.forge.state().changes.get_mut(&pr).expect("pr").head = "1234567".to_owned();
            world
                .forge
                .state()
                .diffs
                .insert("1234567".to_owned(), change_of("x"));
            let project = pr.split(['#', '!']).next().expect("project").to_owned();
            world.forge.script_checks(
                &project,
                "1234567",
                vec![vec![check("test", Conclusion::Success)]],
            );
            let lines = landed(&world);
            assert_eq!(
                lines.last().map(String::as_str),
                Some("merged s1"),
                "{lines:?}"
            );
            let recorded = block_on(record_landing(
                world.dyn_forge(),
                &world.run,
                "s1",
                &lines.join("\n"),
            ))
            .expect("record");
            assert_ne!(recorded, [] as [std::string::String; 0]);
            assert_eq!(
                world
                    .run
                    .table()
                    .expect("table")
                    .get("s1")
                    .expect("s1")
                    .head,
                ["1234567"]
            );
        }
    }

    #[test]
    fn drafts_keep_commits_no_ci_and_review_rules() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = agreed(kind, "draft");
            world.forge.state().changes.get_mut(&pr).expect("pr").draft = true;
            assert_eq!(landed(&world).last().map(String::as_str), Some("merged s1"));
            assert!(
                world
                    .forge
                    .state()
                    .calls
                    .iter()
                    .any(|call| call == &format!("ready {pr}"))
            );

            let (world, pr) = agreed(kind, "keep");
            let mut table = world.run.table().expect("table");
            table.steps[0].note = "commits kept".to_owned();
            world.run.save_table(&table).expect("table");
            let project = pr.split(['#', '!']).next().expect("project").to_owned();
            world
                .forge
                .state()
                .settings
                .get_mut(&project)
                .expect("settings")
                .methods = vec![larch_core::implement_epic::settings::MergeMethod::Squash];
            assert_eq!(
                landed(&world).last().map(String::as_str),
                Some("blocked the repo allows no merge commit and the step keeps its commits")
            );

            let (world, pr) = agreed(kind, "noci");
            let project = pr.split(['#', '!']).next().expect("project").to_owned();
            world
                .forge
                .script_checks(&project, "abcdef1", vec![Vec::new()]);
            world
                .forge
                .state()
                .settings
                .get_mut(&project)
                .expect("settings")
                .requires_checks = false;
            assert_eq!(
                landed(&world).last().map(String::as_str),
                Some(
                    format!(
                        "review-required {pr} no CI and the repo does not merge without checks"
                    )
                    .as_str()
                )
            );
            world
                .forge
                .state()
                .settings
                .get_mut(&project)
                .expect("settings")
                .merge_without_checks = true;
            assert_eq!(landed(&world).last().map(String::as_str), Some("merged s1"));

            let (world, pr) = agreed(kind, "review");
            world
                .forge
                .state()
                .changes
                .get_mut(&pr)
                .expect("pr")
                .mergeable =
                Mergeability::ReviewRequired(Review::new(ReviewKind::Other, "code owner"));
            assert_eq!(
                landed(&world).last().map(String::as_str),
                Some(format!("review-required {pr} code owner").as_str())
            );
            let recorded = block_on(record_landing(
                world.dyn_forge(),
                &world.run,
                "s1",
                &format!("review-required {pr} code owner"),
            ))
            .expect("record");
            assert_eq!(recorded, [format!("approval {pr}")]);
        }
    }

    #[test]
    fn red_ci_conflicts_and_queues() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = agreed(kind, "red");
            let project = pr.split(['#', '!']).next().expect("project").to_owned();
            world.forge.script_checks(
                &project,
                "abcdef1",
                vec![vec![check("test", Conclusion::Failure)]],
            );
            let lines = landed(&world);
            assert!(
                lines
                    .last()
                    .expect("last")
                    .starts_with(&format!("red {pr} failed ")),
                "{lines:?}"
            );
            assert!(
                lines
                    .iter()
                    .any(|line| line.starts_with("failed test-1 ci/test failure")),
                "{lines:?}"
            );
            let recorded = block_on(record_landing(
                world.dyn_forge(),
                &world.run,
                "s1",
                &lines.join("\n"),
            ))
            .expect("record");
            assert!(
                recorded.contains(&"owner s1 why=red".to_owned()),
                "{recorded:?}"
            );
            assert!(
                recorded.contains(&"findings s1 findings-1.md".to_owned()),
                "{recorded:?}"
            );
            let dir = world.run.step_dir("s1").expect("dir");
            let findings = std::fs::read_to_string(dir.join("findings-1.md")).expect("findings");
            assert!(
                findings.starts_with("## 1. blocking: CI failed after agreement\nfailed test-1"),
                "{findings}"
            );
            let template = dir.join("owner-template.md");
            std::fs::write(&template, "{{start_line}}\n").expect("template");
            // #9212: only protocol 2 fills an owner's brief.
            world.run.write("protocol", "2\n").expect("protocol");
            let brief = crate::implement_epic_commands::steps::brief_at(
                &crate::implement_epic_commands::BriefArgs {
                    run: world.run.dir.clone(),
                    step: "s1".to_owned(),
                    work: None,
                    role: "owner".to_owned(),
                    template,
                    why: Some("red".to_owned()),
                    number: None,
                    context_file: None,
                    findings_file: None,
                    values: Vec::new(),
                    size: None,
                    reviewer: None,
                },
                Some("/tmp/x/larch/58.1.0"),
            )
            .expect("brief");
            let text =
                std::fs::read_to_string(brief.lines[0].strip_prefix("brief ").expect("path"))
                    .expect("text");
            assert!(
                text.contains("round 1 is next, its fix on findings-1.md first"),
                "{text}"
            );
            let step = world
                .run
                .table()
                .expect("table")
                .get("s1")
                .expect("s1")
                .clone();
            assert_eq!((step.state, step.red_after), (StepState::Review, 1));

            let (world, pr) = agreed(kind, "conflict");
            world.forge.state().merges.insert(
                pr.clone(),
                [MergeResult::Conflict("dirty".to_owned())].into(),
            );
            assert_eq!(
                landed(&world).last().map(String::as_str),
                Some(format!("conflict {pr} dirty").as_str())
            );

            let (world, pr) = agreed(kind, "queue");
            world.forge.state().changes.get_mut(&pr).expect("pr").queue = true;
            assert_eq!(landed(&world).last().map(String::as_str), Some("merged s1"));
            assert!(
                world
                    .forge
                    .state()
                    .calls
                    .iter()
                    .any(|call| call == &format!("enqueue {pr}"))
            );
        }
    }

    /// Protocol 1 keeps its conflict round after agreement (#9190): the
    /// fixer's round of version 58's text, no check after agreement.
    #[test]
    fn a_protocol_one_conflict_round_keeps_its_text() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = agreed(kind, "conflict");
            world.forge.state().merges.insert(
                pr.clone(),
                [MergeResult::Conflict("dirty".to_owned())].into(),
            );
            let line = format!("conflict {pr} dirty");
            assert_eq!(landed(&world).last(), Some(&line));
            let recorded = block_on(record_landing(world.dyn_forge(), &world.run, "s1", &line))
                .expect("record");
            assert!(
                recorded.contains(&"owner s1 why=conflict".to_owned()),
                "{recorded:?}"
            );
            assert_eq!(
                std::fs::read_to_string(
                    world.run.step_dir("s1").expect("dir").join("findings-1.md")
                )
                .expect("findings"),
                format!(
                    "## 1. blocking: {pr} conflicts at landing\ndirty\nFix: merge the default branch in, never rewriting history.\n"
                )
            );
            let dir = world.run.step_dir("s1").expect("dir");
            assert_eq!(
                std::fs::read_to_string(dir.join("fix-round")).expect("marker"),
                "1\n"
            );
            assert!(!dir.join("round-1").exists(), "protocol 1 reserves nothing");
        }
    }

    /// Protocol 2's land-record writes the round's record lines first
    /// (#9195): a conflict's findings name the target and source branches and
    /// forbid a rebase; a red has one item per failed job before the heads,
    /// and counts once.
    #[test]
    fn a_protocol_two_round_after_agreement_writes_its_record() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = agreed(kind, "conflict2");
            let mut table = world.run.table().expect("table");
            table.protocol = 2;
            world.run.save_table(&table).expect("table");
            std::fs::write(world.run.dir.join("protocol"), "2\n").expect("protocol");
            let line = format!("conflict {pr} dirty");
            let recorded = block_on(record_landing(world.dyn_forge(), &world.run, "s1", &line))
                .expect("record");
            assert!(
                recorded.contains(&"owner s1 why=conflict".to_owned()),
                "{recorded:?}"
            );
            let dir = world.run.step_dir("s1").expect("dir");
            let base = block_on(world.forge.read_change(&pr)).expect("change").base;
            assert_eq!(
                std::fs::read_to_string(dir.join("findings-1.md")).expect("findings"),
                format!(
                    "heads: abcdef1\n## 1. blocking: a conflict with {base}\ndirty\nFix: merge {base} into feature; never a rebase or a force-push.\n"
                )
            );
            let red_after = |world: &World| {
                world
                    .run
                    .table()
                    .expect("table")
                    .get("s1")
                    .expect("s1")
                    .red_after
            };
            assert_eq!(red_after(&world), 0, "a conflict adds nothing");

            let (world, pr) = agreed(kind, "red2");
            let mut table = world.run.table().expect("table");
            table.protocol = 2;
            world.run.save_table(&table).expect("table");
            std::fs::write(world.run.dir.join("protocol"), "2\n").expect("protocol");
            let output = format!(
                "failed test-1 ci/test failure https://ci/1\nhead {pr} abcdef1 -\nred {pr} failed https://ci"
            );
            block_on(record_landing(world.dyn_forge(), &world.run, "s1", &output)).expect("record");
            let dir = world.run.step_dir("s1").expect("dir");
            assert_eq!(
                std::fs::read_to_string(dir.join("findings-1.md")).expect("findings"),
                "heads: abcdef1\n## 1. blocking: the job ci/test failed\nfailed test-1 ci/test failure https://ci/1\n"
            );
            assert_eq!(red_after(&world), 1);

            // The queue's red and the CI limit's timeout print no `failed`
            // line: the one finding still takes the failed job's form, which
            // `checks after` accepts.
            let (world, pr) = agreed(kind, "red3");
            let mut table = world.run.table().expect("table");
            table.protocol = 2;
            world.run.save_table(&table).expect("table");
            std::fs::write(world.run.dir.join("protocol"), "2\n").expect("protocol");
            let output = format!("head {pr} abcdef1 -\nred {pr} failed https://queue");
            block_on(record_landing(world.dyn_forge(), &world.run, "s1", &output)).expect("record");
            let dir = world.run.step_dir("s1").expect("dir");
            let findings = std::fs::read_to_string(dir.join("findings-1.md")).expect("findings");
            assert_eq!(
                findings,
                format!(
                    "heads: abcdef1\n## 1. blocking: the job pipeline failed\nred {pr} failed https://queue\n"
                )
            );
            let files = larch_core::implement_epic::checks::Files::from([(
                "findings-1.md".to_owned(),
                findings,
            )]);
            let after =
                larch_core::implement_epic::checks::after(1, 2, &["codex".to_owned()], &files)
                    .expect("checks after takes it");
            assert_eq!(after.line, "codex 1");
        }
    }

    /// A merge whose answer is lost is found by reading the PR: its real
    /// revision, one merge, no conflict round, nothing left to check.
    #[test]
    fn a_lost_answer_is_settled_by_the_pr_itself() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for queue in [false, true] {
                let (world, pr) = agreed(kind, "lost");
                {
                    let mut state = world.forge.state();
                    state.changes.get_mut(&pr).expect("pr").queue = queue;
                    state.lost_merges.insert(pr.clone());
                }
                let lines = landed(&world);
                assert_eq!(lines.last().map(String::as_str), Some("merged s1"));
                let state = world.forge.state();
                let commit = state.changes[&pr].merge_commit.clone().expect("commit");
                assert!(lines[lines.len() - 2].ends_with(&commit), "{lines:?}");
                let sent = format!("merge {pr} ");
                let merges = state.calls.iter().filter(|call| call.starts_with(&sent));
                assert_eq!(merges.count(), 1);
                drop(state);
                assert!(!sent_file(&world).exists());
            }
        }
    }

    /// An outcome no read resolves blocks this landing and the next, which
    /// sends nothing; the forge's own word, or enough time, lets it go on.
    #[test]
    fn an_unknown_outcome_blocks_until_it_is_known() {
        let merges = |world: &World| {
            let calls = world.forge.state().calls.clone();
            let sent = calls.iter().filter(|call| call.starts_with("merge "));
            sent.count()
        };
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for end in ["merged", "malformed", "moved", "old", "conflict"] {
                let (world, pr) = agreed(kind, "unknown");
                world
                    .forge
                    .state()
                    .merges
                    .insert(pr.clone(), [MergeResult::Unknown("502".to_owned())].into());
                let blocked = format!("blocked merge outcome unknown {pr}");
                assert_eq!(landed(&world).last(), Some(&blocked));
                assert_eq!(landed(&world).last(), Some(&blocked));
                assert_eq!(merges(&world), 0);
                let path = sent_file(&world);
                let mut sent = SentMerge::parse(&std::fs::read_to_string(&path).expect("sent"))
                    .expect("a sent merge");
                assert_eq!(SentMerge::parse(&sent.line()), Some(sent.clone()));
                {
                    let mut state = world.forge.state();
                    let mut change = state.changes.remove(&pr).expect("pr");
                    match end {
                        "merged" => {
                            change.state = ChangeState::Merged;
                            change.merge_commit = Some("c".repeat(40));
                        }
                        "malformed" => {
                            change.state = ChangeState::Merged;
                            change.merge_commit = Some("3e6".to_owned());
                        }
                        "conflict" => change.mergeable = Mergeability::Conflict,
                        "moved" => sent.head = "e".repeat(40),
                        _ => sent.at -= SENT_SECONDS,
                    }
                    state.changes.insert(pr, change);
                    drop(state);
                }
                std::fs::write(&path, sent.line()).expect("write");
                let last = landed(&world).last().cloned().expect("a last line");
                match end {
                    "malformed" => assert_eq!(last, blocked),
                    "conflict" => assert!(last.starts_with("conflict "), "{last}"),
                    _ => assert!(last.contains("merged s1"), "{end}: {last}"),
                }
                assert_eq!(merges(&world), usize::from(matches!(end, "moved" | "old")));
                assert_eq!(path.exists(), end == "malformed", "{end}");
            }
        }
    }

    /// Past its time a merge with no known outcome is sent again only once a
    /// read shows it was not taken; else the landing stays blocked and keeps
    /// the file.
    #[test]
    fn an_old_unknown_outcome_needs_a_read_that_shows_it_untaken() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for (queue, unread) in [
                (false, "read_change"),
                (false, "checking"),
                (true, "queued"),
            ] {
                let (world, pr) = agreed(kind, "old");
                let head = world.forge.state().changes[&pr].head.clone();
                let path = sent_file(&world);
                let sent = SentMerge {
                    pr: pr.clone(),
                    head: head.clone(),
                    agreed: head,
                    queue,
                    at: world.pace.now() - SENT_SECONDS,
                };
                std::fs::write(&path, sent.line()).expect("write");
                let obscure = |on: bool| {
                    let mut state = world.forge.state();
                    if unread == "checking" {
                        state.changes.get_mut(&pr).expect("pr").checking = on;
                    } else {
                        // The landing's own first read of the PR passes.
                        let passes = u32::from(unread == "read_change");
                        state.pass_first.insert(unread.to_owned(), passes);
                        let fails = if on { 100 } else { 0 };
                        state.fail_times.insert(unread.to_owned(), fails);
                    }
                };
                obscure(true);
                let blocked = format!("blocked merge outcome unknown {pr}");
                assert_eq!(landed(&world).last(), Some(&blocked), "{unread}");
                assert!(path.exists(), "{unread}");
                obscure(false);
                let last = landed(&world).last().cloned();
                assert_eq!(last.as_deref(), Some("merged s1"), "{unread}");
                assert!(!path.exists(), "{unread}");
            }
        }
    }

    /// With a merge to check, no read of the PR is needed first: a landing
    /// whose every read fails ends unknown, sends nothing and keeps the file.
    #[test]
    fn a_pending_merge_is_checked_though_every_read_fails() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for age in [0, SENT_SECONDS] {
                let (world, pr) = agreed(kind, "unread");
                let head = world.forge.state().changes[&pr].head.clone();
                let sent = SentMerge {
                    pr: pr.clone(),
                    head: head.clone(),
                    agreed: head,
                    queue: false,
                    at: world.pace.now() - age,
                };
                let path = sent_file(&world);
                std::fs::write(&path, sent.line()).expect("write");
                let fail = |times| {
                    let mut state = world.forge.state();
                    state.fail_times.insert("read_change".to_owned(), times);
                };
                fail(100);
                let blocked = format!("blocked merge outcome unknown {pr}");
                assert_eq!(landed(&world).last(), Some(&blocked));
                assert!(path.exists());
                {
                    let mut state = world.forge.state();
                    assert!(!state.calls.iter().any(|call| call.starts_with("merge ")));
                    let change = state.changes.get_mut(&pr).expect("pr");
                    change.state = ChangeState::Merged;
                    change.merge_commit = Some("c".repeat(40));
                    drop(state);
                }
                // The first read alone fails: the merge is this step's own.
                fail(1);
                assert_eq!(landed(&world).last().map(String::as_str), Some("merged s1"));
                assert!(!path.exists());
            }
        }
    }

    /// After a refusal, on the first try or the last, a PR that reads merged
    /// with no full commit id is not landed, by this landing or a later one,
    /// until the forge names it.
    #[test]
    fn a_refused_merge_then_read_merged_needs_a_full_revision() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for (shown, tries) in [
                (None, 1),
                (Some("3e6".to_owned()), 1),
                (None, limits::LANDING_TRIES),
                (Some("3e6".to_owned()), limits::LANDING_TRIES),
            ] {
                let (world, pr) = agreed(kind, "unrevised");
                let refused = MergeResult::Refused("no".to_owned());
                merges_elsewhere(&world, &pr, false, refused.clone());
                let hook = world.forge.state().before.remove("merge");
                let (forge, reference) = (world.forge.clone(), pr.clone());
                let revision = shown.clone();
                let merge = move || {
                    hook.expect("the hook").0();
                    let mut state = forge.state();
                    let change = state.changes.get_mut(&reference).expect("pr");
                    change.head = "abcdef1".to_owned();
                    change.merge_commit = revision;
                    drop(state);
                };
                // The tries before the last are refused with the PR open.
                let mut hook = CallHook(Box::new(merge));
                for _ in 1..tries {
                    let forge = world.forge.clone();
                    let next = move || {
                        forge.state().before.insert("merge".to_owned(), hook);
                    };
                    hook = CallHook(Box::new(next));
                }
                let answers = (0..tries).map(|_| refused.clone()).collect();
                world.forge.state().merges.insert(pr.clone(), answers);
                world.forge.state().before.insert("merge".to_owned(), hook);
                let blocked = format!("blocked merge outcome unknown {pr}");
                for _ in 0..2 {
                    assert_eq!(landed(&world).last(), Some(&blocked), "{shown:?} {tries}");
                    assert!(sent_file(&world).exists(), "{shown:?} {tries}");
                    // Every refusal was used, and nothing more was sent.
                    assert!(world.forge.state().merges[&pr].is_empty(), "{tries}");
                    assert!(world.forge.state().before.is_empty(), "{tries}");
                }
                let commit = "c".repeat(40);
                let mut state = world.forge.state();
                state.changes.get_mut(&pr).expect("pr").merge_commit = Some(commit.clone());
                drop(state);
                let lines = landed(&world);
                assert_eq!(lines.last().map(String::as_str), Some("already-merged s1"));
                assert!(lines.contains(&format!("head {pr} abcdef1 {commit}")));
                assert!(!sent_file(&world).exists());
            }
        }
    }

    /// Script a PR merged at another head just as its merge or enqueue is
    /// sent, and that call's own answer.
    fn merges_elsewhere(world: &World, pr: &str, queue: bool, answer: MergeResult) {
        let mut state = world.forge.state();
        state.changes.get_mut(pr).expect("pr").queue = queue;
        state.merges.insert(pr.to_owned(), [answer].into());
        let (forge, pr) = (world.forge.clone(), pr.to_owned());
        let hook = move || {
            let mut state = forge.state();
            let change = state.changes.get_mut(&pr).expect("pr");
            change.state = ChangeState::Merged;
            change.head = "d".repeat(40);
            change.merge_commit = Some("c".repeat(40));
            drop(state);
        };
        state
            .before
            .insert("merge".to_owned(), CallHook(Box::new(hook)));
    }

    /// A PR merged at another head is reported by every landing, whichever
    /// read found it, until the step agrees to the head it merged at.
    #[test]
    fn a_merge_at_another_head_stays_reported() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for (queue, answer) in [
                (false, MergeResult::Unknown("502".to_owned())),
                (false, MergeResult::HeadMoved),
                (true, MergeResult::Queued),
            ] {
                let (world, pr) = agreed(kind, "elsewhere");
                merges_elsewhere(&world, &pr, queue, answer.clone());
                let at = "d".repeat(40);
                let blocked = format!("blocked {pr} merged at {at}, not at abcdef1");
                for _ in 0..3 {
                    assert_eq!(landed(&world).last(), Some(&blocked), "{answer:?}");
                    assert!(sent_file(&world).exists(), "{answer:?}");
                }
                let mut table = world.run.table().expect("table");
                table.get_mut("s1").expect("s1").head = vec![at];
                world.run.save_table(&table).expect("table");
                let last = landed(&world).last().cloned();
                assert_eq!(last.as_deref(), Some("already-merged s1"), "{answer:?}");
                assert!(!sent_file(&world).exists(), "{answer:?}");
            }
        }
    }

    /// A merge sent at a head the landing adopted, its outcome known only to
    /// the next landing, is the step's own: `land-record` has since taken
    /// that head for the agreed one.
    #[test]
    fn a_merge_sent_at_an_adopted_head_lands_on_the_next_landing() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for queued in [false, true] {
                let (world, pr) = agreed(kind, "adopted");
                let project = pr.split(['#', '!']).next().expect("project").to_owned();
                let adopted = "b".repeat(40);
                let checks = vec![vec![check("test", Conclusion::Success)]];
                world.forge.script_checks(&project, &adopted, checks);
                {
                    let mut state = world.forge.state();
                    state.changes.get_mut(&pr).expect("pr").mergeable = Mergeability::Behind;
                    let updated = UpdateResult::Updated(adopted.clone());
                    state.updates.insert(pr.clone(), [updated].into());
                    let unknown = MergeResult::Unknown("502".to_owned());
                    state.merges.insert(pr.clone(), [unknown].into());
                }
                let lines = landed(&world);
                let blocked = format!("blocked merge outcome unknown {pr}");
                assert_eq!(lines.last(), Some(&blocked), "{lines:?}");
                let output = lines.join("\n");
                let record = record_landing(world.dyn_forge(), &world.run, "s1", &output);
                block_on(record).expect("record");
                let table = world.run.table().expect("table");
                let step = table.get("s1").expect("s1");
                assert_eq!(step.head, vec![adopted.clone()]);
                {
                    let mut state = world.forge.state();
                    let change = state.changes.get_mut(&pr).expect("pr");
                    change.state = ChangeState::Merged;
                    change.merge_commit = Some("c".repeat(40));
                    drop(state);
                }
                // Agreed to neither the head sent nor the one it was sent for.
                let mut other = table.clone();
                other.get_mut("s1").expect("s1").head = vec!["e".repeat(40)];
                world.run.save_table(&other).expect("table");
                let mut not = format!(
                    "blocked {pr} merged at {adopted}, not at {}",
                    "e".repeat(40)
                );
                if queued {
                    let path = sent_file(&world);
                    let text = std::fs::read_to_string(&path).expect("sent");
                    let mut sent = SentMerge::parse(&text).expect("a sent merge");
                    sent.queue = true;
                    std::fs::write(&path, sent.line()).expect("write");
                    let mut state = world.forge.state();
                    state.changes.get_mut(&pr).expect("pr").state = ChangeState::Open;
                    state.queued.insert(pr.clone());
                    drop(state);
                    not = not.replace("merged at", "is queued at");
                }
                assert_eq!(landed(&world).last(), Some(&not));
                assert!(sent_file(&world).exists());
                world.run.save_table(&table).expect("table");
                let mut state = world.forge.state();
                state.changes.get_mut(&pr).expect("pr").state = ChangeState::Merged;
                drop(state);
                let lines = landed(&world);
                assert_eq!(lines.last().map(String::as_str), Some("already-merged s1"));
                let head = format!("head {pr} {adopted} {}", "c".repeat(40));
                assert!(lines.contains(&head), "{lines:?}");
            }
        }
    }

    /// A queue's merge counts only at a full commit id.
    #[test]
    fn a_queued_merge_with_a_malformed_revision_is_not_landed() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = agreed(kind, "malformed");
            merges_elsewhere(&world, &pr, true, MergeResult::Queued);
            let hook = world.forge.state().before.remove("merge");
            let (forge, reference) = (world.forge.clone(), pr.clone());
            let merge = move || {
                hook.expect("the hook").0();
                let mut state = forge.state();
                let change = state.changes.get_mut(&reference).expect("pr");
                change.head = "abcdef1".to_owned();
                change.merge_commit = Some("3e6".to_owned());
                drop(state);
            };
            let hook = CallHook(Box::new(merge));
            world.forge.state().before.insert("merge".to_owned(), hook);
            let blocked = format!("blocked merge outcome unknown {pr}");
            for _ in 0..2 {
                assert_eq!(landed(&world).last(), Some(&blocked));
                assert!(sent_file(&world).exists());
            }
        }
    }

    /// What a status is worth as evidence: GitLab's with 0 approvals left
    /// may be stale, a lifted merge's approval is owed again, and a failed
    /// queue lookup never says the PR is not queued.
    #[test]
    fn a_settled_answer_takes_only_the_forge_s_evidence() {
        let settled = |world: &World, pr: &str, call, answer: &MergeResult| {
            let sent = Ok(answer.clone());
            let settled = settle_merge(world.dyn_forge(), pr, "abcdef1", call, sent);
            block_on(settled).expect("settled")
        };
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = agreed(kind, "evidence");
            let refused = MergeResult::Refused("no".to_owned());
            for (left, owed) in [(None, true), (Some(1), true), (Some(0), false)] {
                let mut review = Review::new(ReviewKind::Approval, "not_approved");
                review.approvals_left = left;
                world
                    .forge
                    .state()
                    .changes
                    .get_mut(&pr)
                    .expect("pr")
                    .mergeable = Mergeability::ReviewRequired(review.clone());
                let expected = if owed {
                    MergeResult::ReviewRequired(review)
                } else {
                    refused.clone()
                };
                assert_eq!(settled(&world, &pr, MergeCall::Merge, &refused), expected);
                assert_eq!(settled(&world, &pr, MergeCall::Lifted, &refused), refused);
            }
            let unknown = MergeResult::Unknown("502".to_owned());
            let mut state = world.forge.state();
            state.queued.insert(pr.clone());
            state.fail_times.insert("queued".to_owned(), 2);
            drop(state);
            assert_eq!(
                settled(&world, &pr, MergeCall::Queue, &unknown),
                MergeResult::Queued
            );
        }
    }

    /// A refusal's words alone make no approval hold and no conflict: the
    /// landing reads the PR again and merges it.
    #[test]
    fn a_refusal_without_evidence_is_tried_again() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = agreed(kind, "refused");
            let head = world.forge.state().changes[&pr].head.clone();
            let review = Review::new(ReviewKind::Approval, "Review and try the merge again.");
            let claim = Ok(MergeResult::ReviewRequired(review));
            let settled = block_on(settle_merge(
                world.dyn_forge(),
                &pr,
                &head,
                MergeCall::Merge,
                claim,
            ));
            assert_eq!(
                settled,
                Ok(MergeResult::Refused(
                    "Review and try the merge again.".to_owned()
                ))
            );
            world.forge.state().merges.insert(
                pr,
                [MergeResult::Refused("Base branch was modified.".to_owned())].into(),
            );
            assert_eq!(landed(&world).last().map(String::as_str), Some("merged s1"));
        }
    }

    fn sent_file(world: &World) -> std::path::PathBuf {
        let dir = world.run.step_dir("s1").expect("dir");
        dir.join("merge-sent.tsv")
    }

    #[test]
    fn locks_block_a_second_landing_and_take_over_a_dead_one() {
        let (world, pr) = agreed(ForgeKind::GitHub, "locks");
        let dir = world.run.step_dir("s1").expect("dir");
        std::fs::write(
            dir.join("landing.lock"),
            format!("{} s1 of a/app#1\n", std::process::id()),
        )
        .expect("lock");
        assert_eq!(
            landed(&world).last().map(String::as_str),
            Some("blocked a landing of this step runs")
        );
        std::fs::write(dir.join("landing.lock"), "999999999 s1 of a/app#1\n").expect("dead lock");
        assert_eq!(landed(&world).last().map(String::as_str), Some("merged s1"));
        assert!(
            !dir.join("landing.lock").exists(),
            "a landing removes its own lock"
        );
        let _ = pr;
    }

    #[test]
    fn merge_after_blocks_and_ci_waits_retry_infrastructure() {
        let (world, pr) = agreed(ForgeKind::GitLab, "after");
        let mut table = world.run.table().expect("table");
        table.steps.push(Step::new("s0", StepKind::Issue, None));
        table.steps[0].merge_after = vec!["s0".to_owned()];
        world.run.save_table(&table).expect("table");
        assert_eq!(
            landed(&world).last().map(String::as_str),
            Some("blocked merge_after s0")
        );

        let project = pr.split(['#', '!']).next().expect("project").to_owned();
        let mut infra = check("build", Conclusion::Failure);
        infra.infra = Some("runner_system_failure".to_owned());
        let mut running = check("build", Conclusion::Success);
        running.state = CheckState::Running;
        world.forge.script_checks(
            &project,
            "abcdef1",
            vec![
                vec![infra],
                vec![running],
                vec![check("build", Conclusion::Success)],
            ],
        );
        let result = block_on(ci_wait(world.dyn_forge(), &world.pace, &pr, "abcdef1")).expect("ci");
        assert!(
            result.lines[0].starts_with("green success"),
            "{:?}",
            result.lines
        );
        assert!(
            result
                .lines
                .iter()
                .any(|line| line.starts_with("retried build-1 ci/build")),
            "{:?}",
            result.lines
        );
        assert!(
            block_on(ci_wait(world.dyn_forge(), &world.pace, &pr, "0000000")).is_err(),
            "a moved head fails"
        );
    }
}
