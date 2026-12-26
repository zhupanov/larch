//! Protocol 2's landing (#9193) on both fake forges: heads read again after
//! a merge in a stack, a moved head judged by its change's identity, GitLab's
//! typed rebase with its merge-in fallback, kept commits, the settled merge
//! status, the checks before and under the lock, and protocol 1 kept.
#[cfg(test)]
mod landing_v2_tests {
    use super::super::{
        FakeWorkspace, World, block_on, check, lifts_landing::lifts_landing_tests::at_call, names,
        reviewed_at,
    };
    use crate::implement_epic_commands::{
        Run,
        binding::Pace,
        bindings::set_test_env,
        landing::{land, record_landing, set_test_endless_queue, set_test_pid},
        locks::{lock_dir, set_test_locks},
        scripted::{Compared, LocalFuture, MergedTarget, Workspace},
    };
    use larch_core::implement_epic::{
        ci::Conclusion,
        forge::{
            Approvals, FailureKind, ForgeKind, MergeResult, Mergeability, RebaseResult, Review,
            ReviewKind, UpdateResult,
        },
        landing::lock_name,
        reformat::Command,
        settings::MergeMethod,
        table::{StateTable, Step, StepKind, StepState},
        timeline::{Text, parse_timeline},
    };
    use larch_test_support::{CallHook, FakePipeline, FakeRunForge};
    use std::{
        fs,
        sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        },
        time::{Duration, Instant},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// A full SHA of one repeated hex digit.
    fn sha(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    /// One protocol-2 run whose step `s1` is agreed on `prs`, each
    /// `(PR, branch, base, reviewed head)`, in one project.
    struct Landing {
        world: World,
        project: String,
    }

    impl Landing {
        fn new(kind: ForgeKind, prs: &[(&str, &str, &str, &str)]) -> Self {
            Self::of(kind, prs, true)
        }

        /// A protocol-2 run, or with `two` false a protocol-1 run.
        fn of(kind: ForgeKind, prs: &[(&str, &str, &str, &str)], two: bool) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            if two {
                world.run.write("protocol", "2\n").expect("protocol");
            }
            let project = n.lib.to_owned();
            world.forge.add_project(&project);
            world.forge.add_issue(&format!("{project}#2"), "Do it", "");
            let landing = Self { world, project };
            let mut step = Step::new(
                "s1",
                StepKind::Issue,
                Some(&format!("{}#2", landing.project)),
            );
            step.state = StepState::Agreed;
            for (number, branch, base, head) in prs {
                let pr = landing.pr(number);
                landing.world.forge.add_change(&pr, branch, head);
                (*base).clone_into(
                    &mut landing
                        .world
                        .forge
                        .state()
                        .changes
                        .get_mut(&pr)
                        .expect("pr")
                        .base,
                );
                landing.green(head);
                step.mr.push(pr);
                step.head.push((*head).to_owned());
            }
            let heads = step.head.join(",");
            landing
                .world
                .run
                .save_table(&StateTable::new(vec![step]))
                .expect("table");
            reviewed_at(&landing.world.run.step_dir("s1").expect("dir"), &heads);
            landing
        }

        fn pr(&self, number: &str) -> String {
            let change = names(self.world.forge.kind_of()).change;
            format!("{}{change}{number}", self.project)
        }

        /// Green CI at `head`.
        fn green(&self, head: &str) {
            self.world.forge.state().contents.insert(
                format!("{}:{head}:.gitlab-ci.yml", self.project),
                b"test: {}".to_vec(),
            );
            self.world.forge.script_checks(
                &self.project,
                head,
                vec![vec![check("test", Conclusion::Success)]],
            );
        }

        /// The change `head` makes against `main`: `lines` added.
        fn change(&self, head: &str, lines: &[&str]) {
            self.world
                .forge
                .state()
                .trees
                .insert(head.to_owned(), lines.join("\n"));
        }

        fn mergeable(&self, pr: &str, mergeable: Mergeability) {
            self.world
                .forge
                .state()
                .changes
                .get_mut(pr)
                .expect("pr")
                .mergeable = mergeable;
        }

        fn land_with(&self, workspace: &dyn Workspace) -> Vec<String> {
            block_on(land(
                self.world.dyn_forge(),
                &self.world.pace,
                &self.world.run,
                workspace,
                "s1",
            ))
            .expect("land")
        }

        fn land(&self) -> Vec<String> {
            self.land_with(&FakeWorkspace::default())
        }

        fn log(&self) -> String {
            fs::read_to_string(self.world.run.dir.join("steps/s1/log.md")).unwrap_or_default()
        }

        fn calls(&self) -> Vec<String> {
            self.world.forge.state().calls.clone()
        }

        /// Every note of the log parses with the notes' grammar.
        fn notes_parse(&self) {
            let text = self.log();
            let (entries, bad) = parse_timeline(&format!("### s1\n{text}"));
            assert!(bad.is_empty(), "{bad:?}\n{text}");
            // These steps' rounds have no record, which the gate notes in words.
            for entry in entries.iter().filter(|entry| {
                entry.phase == "note" && !entry.text.starts_with("its rounds have no inputs-")
            }) {
                assert!(
                    matches!(entry.form(), Ok(Some(Text::Landing(_)))),
                    "{entry:?}"
                );
            }
        }
    }

    trait KindOf {
        fn kind_of(&self) -> ForgeKind;
    }

    impl KindOf for FakeRunForge {
        fn kind_of(&self) -> ForgeKind {
            use larch_core::implement_epic::forge::RunForge as _;
            self.kind()
        }
    }

    fn last(lines: &[String]) -> &str {
        lines.last().map_or("", String::as_str)
    }

    /// Where `call` first appears in `calls`.
    fn at(calls: &[String], call: &str) -> Option<usize> {
        calls.iter().position(|seen| seen == call)
    }

    /// A merge-in the fake forge sees: a push moves the PR to the new head.
    struct MergeIn {
        forge: Arc<FakeRunForge>,
        pr: String,
        result: MergedTarget,
    }

    impl Workspace for MergeIn {
        fn merge_target<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: &'a str,
        ) -> LocalFuture<'a, MergedTarget> {
            self.forge
                .state()
                .calls
                .push(format!("merge-in {}", self.pr));
            if let MergedTarget::Pushed(head) = &self.result {
                let mut state = self.forge.state();
                let item = state.changes.get_mut(&self.pr).expect("pr");
                head.clone_into(&mut item.head);
                item.mergeable = Mergeability::Clean;
                drop(state);
            }
            Box::pin(std::future::ready(Ok(self.result.clone())))
        }

        fn merge_in<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str) -> LocalFuture<'a, bool> {
            Box::pin(std::future::ready(Err("unused".to_owned())))
        }

        fn format_branch<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: &'a [Command],
        ) -> LocalFuture<'a, crate::implement_epic_commands::scripted::Formatted> {
            Box::pin(std::future::ready(Err("unused".to_owned())))
        }

        fn recheck<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: &'a [Command],
        ) -> LocalFuture<'a, Compared> {
            Box::pin(std::future::ready(Err("unused".to_owned())))
        }
    }

    /// A stack: the upper PR `!8`/`#8` targets the lower one's branch and
    /// lands first; its merge moves the lower PR's head to `moved`.
    fn stack(kind: ForgeKind, moved: &str, makes_upper: bool) -> Landing {
        let (upper_head, lower_head) = (sha('a'), sha('b'));
        let landing = Landing::new(
            kind,
            &[
                ("8", "upper", "lower", &upper_head),
                ("7", "lower", "main", &lower_head),
            ],
        );
        landing.change(&lower_head, &["lower"]);
        landing.change(&upper_head, &["lower", "upper"]);
        if makes_upper {
            landing.change(moved, &["lower", "upper"]);
        } else {
            landing.change(moved, &["lower", "other"]);
        }
        landing.green(moved);
        landing.world.forge.state().merge_bases.insert(
            format!("{}:{lower_head}:{upper_head}", landing.project),
            lower_head,
        );
        let forge = landing.world.forge.clone();
        let lower = landing.pr("7");
        let moved = moved.to_owned();
        landing.world.forge.state().before.insert(
            "merge".to_owned(),
            CallHook(Box::new(move || {
                let mut state = forge.state();
                state.changes.get_mut(&lower).expect("lower").head = moved;
            })),
        );
        landing
    }

    #[test]
    fn a_stacks_lower_head_is_read_again_after_the_upper_merges() {
        for kind in KINDS {
            let moved = sha('c');
            let landing = stack(kind, &moved, true);
            let lines = landing.land();
            assert_eq!(last(&lines), "merged s1", "{lines:?}");
            let lower = landing.pr("7");
            let log = landing.log();
            assert!(log.contains(&format!(" wait: {lower} {moved}\n")), "{log}");
            assert!(
                !log.contains(&format!(" wait: {lower} {}\n", sha('b'))),
                "no CI wait on the head read before the merge: {log}"
            );
            assert!(
                lines.contains(&format!("head {lower} {moved} {}", {
                    let state = landing.world.forge.state();
                    state.changes[&lower].merge_commit.clone().expect("merged")
                })),
                "{lines:?}"
            );
            landing.notes_parse();

            // A moved head that makes neither reviewed change conflicts.
            let moved = sha('d');
            let landing = stack(kind, &moved, false);
            let lines = landing.land();
            let lower = landing.pr("7");
            let why = format!("{moved} doesn't make the reviewed change");
            assert_eq!(last(&lines), format!("conflict {lower} {why}"), "{lines:?}");
            assert!(
                landing
                    .log()
                    .contains(&format!(" note: landing: ends conflict {lower}: {why}\n")),
                "{}",
                landing.log()
            );
            landing.notes_parse();
        }
    }

    /// One PR `7` behind its target, reviewed at `a…a`, whose base update
    /// (GitHub's update-branch, GitLab's typed rebase) moves it to `moved`.
    fn behind(kind: ForgeKind, moved: &str) -> Landing {
        let landing = Landing::new(kind, &[("7", "feature", "main", &sha('a'))]);
        let pr = landing.pr("7");
        landing.change(&sha('a'), &["one", "two"]);
        landing.green(moved);
        landing.mergeable(&pr, Mergeability::Behind);
        let mut state = landing.world.forge.state();
        match kind {
            ForgeKind::GitHub => {
                state
                    .updates
                    .insert(pr, [UpdateResult::Updated(moved.to_owned())].into());
            }
            ForgeKind::GitLab => {
                // A fast-forward project: behind means GitLab needs a rebase.
                state
                    .settings
                    .get_mut(&landing.project)
                    .expect("settings")
                    .methods = vec![MergeMethod::Rebase];
                state
                    .rebases
                    .insert(pr, [RebaseResult::Rebased(moved.to_owned())].into());
            }
        }
        drop(state);
        landing
    }

    #[test]
    fn a_moved_head_lands_when_it_only_moved_hunks_and_conflicts_when_lines_swap() {
        for kind in KINDS {
            let moved = sha('e');
            let landing = behind(kind, &moved);
            landing.change(&moved, &["one", "two"]);
            let lines = landing.land();
            assert_eq!(last(&lines), "merged s1", "{lines:?}");
            let pr = landing.pr("7");
            assert!(
                landing
                    .calls()
                    .iter()
                    .any(|call| call.starts_with(&format!("merge {pr} {moved} "))),
                "{:?}",
                landing.calls()
            );
            if kind == ForgeKind::GitLab {
                assert!(
                    landing
                        .calls()
                        .contains(&format!("rebase {pr} {}", sha('a'))),
                    "{:?}",
                    landing.calls()
                );
            }

            let landing = behind(kind, &moved);
            landing.change(&moved, &["two", "one"]);
            let lines = landing.land();
            assert_eq!(
                last(&lines),
                format!("conflict {pr} {moved} doesn't make the reviewed change"),
                "{lines:?}"
            );
            assert!(
                !landing
                    .calls()
                    .iter()
                    .any(|call| call.starts_with("merge ")),
                "{:?}",
                landing.calls()
            );
            landing.notes_parse();
        }
    }

    #[test]
    fn gitlab_merges_the_target_in_after_a_failed_rebase_and_names_conflicted_paths() {
        let moved = sha('f');
        let landing = behind(ForgeKind::GitLab, &moved);
        let pr = landing.pr("7");
        landing.change(&moved, &["one", "two"]);
        landing.world.forge.state().rebases.insert(
            pr.clone(),
            [RebaseResult::Failed("rebase failed".to_owned())].into(),
        );
        let workspace = MergeIn {
            forge: landing.world.forge.clone(),
            pr: pr.clone(),
            result: MergedTarget::Pushed(moved.clone()),
        };
        let lines = landing.land_with(&workspace);
        assert_eq!(last(&lines), "merged s1", "{lines:?}");
        assert!(lines.contains(&format!("head {pr} {moved} {}", {
            let state = landing.world.forge.state();
            state.changes[&pr].merge_commit.clone().expect("merged")
        })));
        let calls = landing.calls();
        let rebase = at(&calls, &format!("rebase {pr} {}", sha('a'))).expect("rebased");
        let merge_in = at(&calls, &format!("merge-in {pr}")).expect("merged in");
        assert!(rebase < merge_in, "{calls:?}");

        let landing = behind(ForgeKind::GitLab, &moved);
        landing.world.forge.state().rebases.insert(
            pr.clone(),
            [RebaseResult::Failed("rebase failed".to_owned())].into(),
        );
        let workspace = MergeIn {
            forge: landing.world.forge.clone(),
            pr: pr.clone(),
            result: MergedTarget::Conflict(vec!["src/x.rs".to_owned(), "src/y.rs".to_owned()]),
        };
        let lines = landing.land_with(&workspace);
        assert_eq!(
            last(&lines),
            format!("conflict {pr} src/x.rs src/y.rs"),
            "{lines:?}"
        );
        assert!(
            landing.log().contains(&format!(
                " note: landing: ends conflict {pr}: src/x.rs src/y.rs\n"
            )),
            "{}",
            landing.log()
        );
        landing.notes_parse();
    }

    #[test]
    fn a_semi_linear_need_rebase_is_rebased_and_only_a_stale_base_is_merged_in() {
        let moved = sha('f');
        for stale_base in [false, true] {
            let landing = behind(ForgeKind::GitLab, &moved);
            let pr = landing.pr("7");
            landing.change(&moved, &["one", "two"]);
            let mut state = landing.world.forge.state();
            // Semi-linear history reads as the merge-commit method.
            state
                .settings
                .get_mut(&landing.project)
                .expect("settings")
                .methods = vec![MergeMethod::Merge];
            state.changes.get_mut(&pr).expect("pr").stale_base = stale_base;
            state.rebases.insert(
                pr.clone(),
                [RebaseResult::Failed("rebase failed".to_owned())].into(),
            );
            drop(state);
            let workspace = MergeIn {
                forge: landing.world.forge.clone(),
                pr: pr.clone(),
                result: MergedTarget::Pushed(moved.clone()),
            };
            let lines = landing.land_with(&workspace);
            assert_eq!(last(&lines), "merged s1", "{lines:?}");
            let calls = landing.calls();
            let rebase = at(&calls, &format!("rebase {pr} {}", sha('a')));
            let merge_in = at(&calls, &format!("merge-in {pr}")).expect("merged in");
            if stale_base {
                assert_eq!(rebase, None, "{calls:?}");
            } else {
                assert!(rebase.expect("rebased") < merge_in, "{calls:?}");
            }
        }
    }

    #[test]
    fn github_merges_the_target_in_when_update_branch_is_unavailable() {
        let moved = sha('f');
        let landing = behind(ForgeKind::GitHub, &moved);
        let pr = landing.pr("7");
        landing.change(&moved, &["one", "two"]);
        landing
            .world
            .forge
            .state()
            .updates
            .insert(pr.clone(), [UpdateResult::Unavailable].into());
        // The unguarded merge-in of protocol 1 fails this workspace.
        let workspace = MergeIn {
            forge: landing.world.forge.clone(),
            pr: pr.clone(),
            result: MergedTarget::Pushed(moved.clone()),
        };
        let lines = landing.land_with(&workspace);
        assert_eq!(last(&lines), "merged s1", "{lines:?}");
        assert!(
            landing
                .calls()
                .iter()
                .any(|call| call.starts_with(&format!("merge {pr} {moved} "))),
            "{:?}",
            landing.calls()
        );
        landing.notes_parse();
    }

    /// Run `act` as the read of a change after `reads` more starts.
    fn after_reads(forge: &Arc<FakeRunForge>, reads: u32, act: Box<dyn FnOnce() + Send>) {
        let hook: Box<dyn FnOnce() + Send> = if reads == 0 {
            act
        } else {
            let next = forge.clone();
            Box::new(move || after_reads(&next, reads - 1, act))
        };
        forge
            .state()
            .before
            .insert("read_change".to_owned(), CallHook(hook));
    }

    /// A PR behind its target whose record stays at `a…a` while its branch is
    /// at `moved` (#9747). The updates answer `updates`. The record shows
    /// `moved`, its merge status `then`, at the third read after the first.
    fn lagging(moved: &str, updates: &[UpdateResult], then: Mergeability) -> Landing {
        let landing = behind(ForgeKind::GitHub, moved);
        let pr = landing.pr("7");
        let forge = landing.world.forge.clone();
        forge
            .state()
            .updates
            .insert(pr.clone(), updates.to_vec().into());
        let catch_up = {
            let (forge, moved) = (forge.clone(), moved.to_owned());
            move || {
                let mut state = forge.state();
                let item = state.changes.get_mut(&pr).expect("pr");
                item.head = moved;
                item.mergeable = then;
                drop(state);
            }
        };
        let reads = forge.clone();
        forge.state().before.insert(
            "update_branch".to_owned(),
            CallHook(Box::new(move || {
                after_reads(&reads, 2, Box::new(catch_up));
            })),
        );
        landing
    }

    fn merges(landing: &Landing) -> Vec<String> {
        let mut calls = landing.calls();
        calls.retain(|call| call.starts_with("merge "));
        calls
    }

    #[test]
    fn a_pr_record_that_lags_behind_its_updated_branch_lands_once_it_catches_up() {
        let moved = sha('e');
        let landing = lagging(
            &moved,
            &[
                UpdateResult::Timeout,
                UpdateResult::HeadMoved(moved.clone()),
            ],
            Mergeability::Clean,
        );
        landing.change(&moved, &["one", "two"]);
        let start = landing.world.pace.now();
        let lines = landing.land();
        assert_eq!(last(&lines), "merged s1", "{lines:?}");
        assert!(landing.world.pace.now() - start >= 20, "it polled");
        let pr = landing.pr("7");
        let update = format!("update {pr} {} rebase=false", sha('a'));
        let calls = landing.calls();
        assert_eq!(calls.iter().filter(|call| **call == update).count(), 2);
        let merged = merges(&landing);
        assert_eq!(merged.len(), 1, "{merged:?}");
        assert!(merged[0].starts_with(&format!("merge {pr} {moved} ")));
        landing.notes_parse();
    }

    #[test]
    fn a_lag_that_outlasts_the_wait_or_a_refused_update_ends_blocked() {
        let moved = sha('e');
        let landing = behind(ForgeKind::GitHub, &moved);
        let pr = landing.pr("7");
        let script = |landing: &Landing, result: UpdateResult| {
            landing
                .world
                .forge
                .state()
                .updates
                .insert(pr.clone(), [result].into());
        };
        script(&landing, UpdateResult::HeadMoved(moved.clone()));
        let start = landing.world.pace.now();
        let lines = landing.land();
        assert_eq!(
            last(&lines),
            format!(
                "blocked {pr} shows {} though its branch is at {moved}: ask again",
                sha('a')
            ),
            "{lines:?}"
        );
        assert!(landing.world.pace.now() - start >= 300);
        assert_eq!(merges(&landing), [""; 0]);

        let landing = behind(ForgeKind::GitHub, &moved);
        script(&landing, UpdateResult::Refused("its reason".to_owned()));
        let lines = landing.land();
        assert_eq!(last(&lines), format!("blocked {pr}: its reason"));
        assert_eq!(merges(&landing), [""; 0]);

        // A failed read during the wait has its last line too.
        let landing = behind(ForgeKind::GitHub, &moved);
        script(&landing, UpdateResult::HeadMoved(moved));
        let forge = landing.world.forge.clone();
        landing.world.forge.state().before.insert(
            "update_branch".to_owned(),
            CallHook(Box::new(move || {
                forge.script_refusal("read_change", FailureKind::Other, "GET returned 502");
            })),
        );
        let lines = landing.land();
        assert!(
            last(&lines).starts_with(&format!("blocked {pr}: "))
                && last(&lines).contains("GET returned 502"),
            "{lines:?}"
        );
        assert_eq!(merges(&landing), [""; 0]);
    }

    #[test]
    fn a_head_somebody_else_moved_is_judged_and_never_taken_as_the_landings_update() {
        let moved = sha('e');
        let landing = lagging(
            &moved,
            &[UpdateResult::HeadMoved(moved.clone())],
            Mergeability::Clean,
        );
        landing.change(&moved, &["one", "other"]);
        let pr = landing.pr("7");
        let lines = landing.land();
        assert_eq!(
            last(&lines),
            format!("conflict {pr} {moved} doesn't make the reviewed change"),
            "{lines:?}"
        );
        assert_eq!(merges(&landing), [""; 0]);

        // The same change pushed by somebody else, still behind the target,
        // brought nothing in: it is updated from there before it merges, with
        // no wait for its CI, which is red.
        let updated = sha('f');
        let landing = lagging(
            &moved,
            &[
                UpdateResult::HeadMoved(moved.clone()),
                UpdateResult::Updated(updated.clone()),
            ],
            Mergeability::Behind,
        );
        landing.change(&moved, &["one", "two"]);
        landing.change(&updated, &["one", "two"]);
        landing.world.forge.script_checks(
            &landing.project,
            &moved,
            vec![vec![check("test", Conclusion::Failure)]],
        );
        landing.green(&updated);
        let lines = landing.land();
        assert_eq!(last(&lines), "merged s1", "{lines:?}");
        let log = landing.log();
        assert!(!log.contains(&format!(" wait: {pr} {moved}\n")), "{log}");
        assert!(log.contains(&format!(" wait: {pr} {updated}\n")), "{log}");
        assert!(
            landing
                .calls()
                .contains(&format!("update {pr} {moved} rebase=false"))
        );
        let merged = merges(&landing);
        assert_eq!(merged.len(), 1, "{merged:?}");
        assert!(merged[0].starts_with(&format!("merge {pr} {updated} ")));
    }

    #[test]
    fn gitlab_keeps_commits_with_squash_off_and_settles_a_stale_approval() {
        let landing = Landing::new(ForgeKind::GitLab, &[("7", "feature", "main", &sha('a'))]);
        let pr = landing.pr("7");
        let mut table = landing.world.run.table().expect("table");
        "its commits kept".clone_into(&mut table.get_mut("s1").expect("s1").note);
        landing.world.run.save_table(&table).expect("table");
        // Behind because GitLab needs a rebase, which kept commits never get.
        let moved = sha('f');
        landing.change(&sha('a'), &["one", "two"]);
        landing.change(&moved, &["one", "two"]);
        landing.green(&moved);
        landing.mergeable(&pr, Mergeability::Behind);
        let mut state = landing.world.forge.state();
        let item = state.changes.get_mut(&pr).expect("pr");
        item.squash = Some(true);
        item.squash_on_merge = Some(true);
        drop(state);
        let workspace = MergeIn {
            forge: landing.world.forge.clone(),
            pr: pr.clone(),
            result: MergedTarget::Pushed(moved.clone()),
        };
        let lines = landing.land_with(&workspace);
        assert_eq!(last(&lines), "merged s1", "{lines:?}");
        let calls = landing.calls();
        let squash = at(&calls, &format!("squash {pr} false")).expect("squash turned off");
        let merge_in = at(&calls, &format!("merge-in {pr}")).expect("merged in");
        let merge =
            at(&calls, &format!("merge {pr} {moved} merge squash=false")).expect("squash=false");
        assert!(squash < merge && merge_in < merge, "{calls:?}");
        assert!(
            !calls.iter().any(|call| call.starts_with("rebase ")),
            "{calls:?}"
        );

        // `not_approved` with no approval left turns mergeable after a recheck.
        let landing = Landing::new(ForgeKind::GitLab, &[("7", "feature", "main", &sha('a'))]);
        let owed = Mergeability::ReviewRequired(Review::new(ReviewKind::Approval, "notapproved"));
        landing.world.forge.state().statuses.insert(
            pr.clone(),
            [
                (owed.clone(), false),
                (owed.clone(), false),
                (owed, false),
                (Mergeability::Clean, false),
            ]
            .into(),
        );
        landing.world.forge.state().approvals.insert(
            pr.clone(),
            [Approvals {
                left: Some(0),
                approved: Some(true),
            }]
            .into(),
        );
        let lines = landing.land();
        assert_eq!(last(&lines), "merged s1", "{lines:?}");
        assert!(
            landing.calls().contains(&format!("recheck {pr}")),
            "{:?}",
            landing.calls()
        );
    }

    #[test]
    fn a_step_changed_while_waiting_is_blocked_under_the_lock() {
        for kind in KINDS {
            for (waits, change) in [("", "s1"), ("merge_after", "s2"), ("blocked_by", "s2")] {
                let landing = Landing::new(kind, &[("7", "feature", "main", &sha('a'))]);
                let mut table = landing.world.run.table().expect("table");
                let mut other = Step::new(
                    "s2",
                    StepKind::Issue,
                    Some(&format!("{}#3", landing.project)),
                );
                other.state = StepState::Agreed;
                let step = table.get_mut("s1").expect("s1");
                match waits {
                    "merge_after" => step.merge_after = vec!["s2:agreed".to_owned()],
                    "blocked_by" => step.blocked_by = vec!["s2:agreed".to_owned()],
                    _ => {}
                }
                table.steps.push(other);
                landing.world.run.save_table(&table).expect("table");
                let locks = lock_dir(&Run::settings().expect("settings"), &landing.world.run.dir);
                let lock = locks.join(lock_name("forge.test", &landing.project));
                fs::create_dir_all(&locks).expect("locks");
                fs::write(
                    &lock,
                    format!(
                        "{} s9 of {}\n",
                        std::process::id(),
                        landing.world.run.epic()
                    ),
                )
                .expect("lock");
                let forge = landing.world.forge.clone();
                let run = landing.world.run.clone();
                let home = landing.world.scratch().join("home").display().to_string();
                let waiter = std::thread::spawn(move || {
                    set_test_locks(Some(locks));
                    set_test_env(Some([("HOME".to_owned(), home)].into()));
                    set_test_pid(None);
                    set_test_endless_queue(true);
                    block_on(land(
                        forge.as_ref(),
                        &Pace::fake(1_000_000),
                        &run,
                        &FakeWorkspace::default(),
                        "s1",
                    ))
                });
                let start = Instant::now();
                while !landing.log().contains("landing: waits for the lock") {
                    assert!(start.elapsed() < Duration::from_secs(60), "no wait note");
                    std::thread::sleep(Duration::from_millis(5));
                }
                let mut table = landing.world.run.table().expect("table");
                table.get_mut(change).expect("step").state = StepState::Review;
                landing.world.run.save_table(&table).expect("table");
                fs::remove_file(&lock).expect("let go");
                let lines = waiter.join().expect("thread").expect("land");
                let want = if waits.is_empty() {
                    "blocked the step changed".to_owned()
                } else {
                    format!("blocked {waits} s2:agreed")
                };
                assert_eq!(last(&lines), want, "{lines:?}");
                assert_eq!(landing.calls(), Vec::<String>::new(), "nothing is sent");
            }
        }
    }

    /// Run `act` just before the CI read after `reads` more.
    fn at_ci_read(forge: &Arc<FakeRunForge>, reads: u32, act: Box<dyn FnOnce() + Send>) {
        at_call(forge, "gating_ci", reads, act);
    }

    /// The merge request's pipeline runs at `head`, as GitLab's push makes it.
    fn pipeline(forge: &FakeRunForge, pr: &str, head: &str) {
        let pipeline = FakePipeline {
            change: pr.to_owned(),
            project: pr.split(['#', '!']).next().expect("project").to_owned(),
            sha: Some(head.to_owned()),
            git_ref: "refs/merge-requests/7/head".to_owned(),
            ..FakePipeline::default()
        };
        forge.set_head_pipeline(pr, &format!("9{}", &head[..1]), pipeline);
    }

    /// One PR `7` with a pipeline at its reviewed head.
    fn piped(kind: ForgeKind) -> Landing {
        let landing = Landing::new(kind, &[("7", "feature", "main", &sha('a'))]);
        pipeline(&landing.world.forge, &landing.pr("7"), &sha('a'));
        landing
    }

    /// The target advances at the next CI read, and at the first one after
    /// each of the next `times - 1` updates of the branch.
    fn advance(forge: &Arc<FakeRunForge>, pr: &str, times: u32) {
        let (target, pr) = (forge.clone(), pr.to_owned());
        let act = move || {
            let github = target.kind_of() == ForgeKind::GitHub;
            let next = target.clone();
            let mut state = target.state();
            let item = state.changes.get_mut(&pr).expect("pr");
            item.mergeable = Mergeability::Behind;
            // GitHub without a strict rule would merge the stale head.
            item.stale_base = github;
            let updated = move || {
                let new = next.state().rebases[&pr].front().cloned();
                if let Some(RebaseResult::Rebased(head)) = new {
                    pipeline(&next, &pr, &head);
                }
                if times > 1 {
                    advance(&next, &pr, times - 1);
                }
            };
            let update = if github { "update_branch" } else { "rebase" };
            state
                .before
                .insert(update.to_owned(), CallHook(Box::new(updated)));
            drop(state);
        };
        at_ci_read(forge, 0, Box::new(act));
    }

    /// Count the starts of `operation`.
    fn counted(forge: &Arc<FakeRunForge>, operation: &'static str) -> Arc<AtomicU32> {
        fn arm(forge: &Arc<FakeRunForge>, operation: &'static str, count: &Arc<AtomicU32>) {
            let (next, seen) = (forge.clone(), count.clone());
            let hook = move || {
                seen.fetch_add(1, Ordering::SeqCst);
                arm(&next, operation, &seen);
            };
            forge
                .state()
                .before
                .insert(operation.to_owned(), CallHook(Box::new(hook)));
        }
        let count = Arc::new(AtomicU32::new(0));
        arm(forge, operation, &count);
        count
    }

    #[test]
    fn a_base_that_advances_during_ci_is_brought_in_three_times_and_no_more() {
        for kind in KINDS {
            // A base stale at the landing's start is brought in besides.
            for (stale, times) in [(false, 1), (false, 3), (false, 4), (true, 3), (true, 4)] {
                let heads = ['b', 'c', 'd', 'e', 'f'].map(sha);
                let landing = behind(kind, &heads[0]);
                let pr = landing.pr("7");
                for head in &heads {
                    landing.change(head, &["one", "two"]);
                    landing.green(head);
                }
                let mut state = landing.world.forge.state();
                state.updates.insert(
                    pr.clone(),
                    heads.clone().map(UpdateResult::Updated).to_vec().into(),
                );
                state.rebases.insert(
                    pr.clone(),
                    heads.clone().map(RebaseResult::Rebased).to_vec().into(),
                );
                drop(state);
                if !stale {
                    landing.mergeable(&pr, Mergeability::Clean);
                }
                let first = if stale { &heads[0] } else { &sha('a') };
                pipeline(&landing.world.forge, &pr, first);
                advance(&landing.world.forge, &pr, times);
                let lines = landing.land();
                let brought = usize::from(stale) + times.min(3) as usize;
                let updates = landing
                    .calls()
                    .iter()
                    .filter(|call| call.starts_with("update ") || call.starts_with("rebase "))
                    .count();
                assert_eq!(updates, brought, "{kind:?} {stale} {times}: {lines:?}");
                if times > 3 {
                    let end = format!("blocked base keeps moving {pr}");
                    assert_eq!(last(&lines), end, "{lines:?}");
                    assert_eq!(merges(&landing), Vec::<String>::new());
                    // The step stays agreed, to be landed again later.
                    let run = &landing.world.run;
                    let output = lines.join("\n");
                    let recorded = block_on(record_landing(
                        landing.world.dyn_forge(),
                        run,
                        "s1",
                        &output,
                    ));
                    assert_eq!(
                        recorded.expect("record"),
                        [format!("blocked s1 base keeps moving {pr}")]
                    );
                    let table = run.table().expect("table");
                    assert_eq!(table.get("s1").expect("s1").state, StepState::Agreed);
                } else {
                    assert_eq!(last(&lines), "merged s1", "{kind:?}: {lines:?}");
                    let merged = merges(&landing);
                    assert_eq!(merged.len(), 1, "{merged:?}");
                    let fresh = format!("merge {pr} {} ", heads[brought - 1]);
                    assert!(merged[0].starts_with(&fresh), "{merged:?}");
                }
                landing.notes_parse();
            }
        }
    }

    #[test]
    fn a_ci_that_cannot_be_read_merges_nothing() {
        const FAILED: &str = "failed: gating_ci returned 502";
        for kind in KINDS {
            // Unreadable from the start: the CI wait ends unread.
            let landing = piped(kind);
            let failing = "gating_ci".to_owned();
            landing.world.forge.state().failing.insert(failing);
            let why = block_on(land(
                landing.world.dyn_forge(),
                &landing.world.pace,
                &landing.world.run,
                &FakeWorkspace::default(),
                "s1",
            ))
            .expect_err("unreadable");
            assert!(why.contains(FAILED), "{kind:?}: {why}");
            assert_eq!(landing.calls(), Vec::<String>::new());

            // Unreadable once it was green, at the read before the merge.
            let landing = piped(kind);
            let forge = landing.world.forge.clone();
            let unread = move || {
                forge.state().failing.insert("gating_ci".to_owned());
            };
            at_ci_read(&landing.world.forge, 1, Box::new(unread));
            let lines = landing.land();
            let pr = landing.pr("7");
            assert_eq!(
                last(&lines),
                format!("blocked {pr} can't be read again before its merge: {FAILED}")
            );
            assert_eq!(landing.calls(), Vec::<String>::new());

            // A read that recovers settles it.
            let landing = piped(kind);
            let mut state = landing.world.forge.state();
            state.fail_times.insert("gating_ci".to_owned(), 4);
            drop(state);
            assert_eq!(last(&landing.land()), "merged s1", "{kind:?}");
        }
    }

    #[test]
    fn what_changes_during_ci_is_judged_again_before_a_merge() {
        for kind in KINDS {
            // A merge queue the base branch now has takes the PR, stale or not.
            let landing = piped(kind);
            let pr = landing.pr("7");
            let (forge, name) = (landing.world.forge.clone(), pr.clone());
            let queue = move || {
                let mut state = forge.state();
                let item = state.changes.get_mut(&name).expect("pr");
                (item.queue, item.behind) = (true, true);
                drop(state);
            };
            at_ci_read(&landing.world.forge, 0, Box::new(queue));
            let lines = landing.land();
            assert_eq!(last(&lines), "merged s1", "{lines:?}");
            let calls = landing.calls();
            assert_eq!(calls[0], format!("enqueue {pr}"), "{calls:?}");
            assert_eq!(merges(&landing).len(), 1, "{calls:?}");

            // A comparison that can't be read shows no fresh head.
            let landing = piped(kind);
            let forge = landing.world.forge.clone();
            let unread = move || {
                forge.state().failing.insert("read_change".to_owned());
            };
            at_ci_read(&landing.world.forge, 1, Box::new(unread));
            let lines = landing.land();
            assert_eq!(
                last(&lines),
                format!(
                    "blocked {pr} can't be read again before its merge: failed: read_change returned 502"
                )
            );
            assert_eq!(landing.calls(), Vec::<String>::new());

            // A prerequisite that went back to review.
            let landing = piped(kind);
            let run = landing.world.run.clone();
            let mut table = run.table().expect("table");
            let mut other = Step::new("s2", StepKind::Issue, None);
            other.state = StepState::Agreed;
            table.steps.push(other);
            table.get_mut("s1").expect("s1").blocked_by = vec!["s2:agreed".to_owned()];
            run.save_table(&table).expect("table");
            let back = move || {
                table.get_mut("s2").expect("s2").state = StepState::Review;
                run.save_table(&table).expect("table");
            };
            at_ci_read(&landing.world.forge, 0, Box::new(back));
            let lines = landing.land();
            assert_eq!(last(&lines), "blocked blocked_by s2:agreed", "{lines:?}");
            assert_eq!(landing.calls(), Vec::<String>::new());

            // A new target has the `reviewed` gate asked again, which by now
            // finds no review.
            let landing = piped(kind);
            let (forge, name) = (landing.world.forge.clone(), pr);
            let dir = landing.world.run.step_dir("s1").expect("dir");
            let retarget = move || {
                "other".clone_into(&mut forge.state().changes.get_mut(&name).expect("pr").base);
                for entry in fs::read_dir(&dir).expect("dir").flatten() {
                    if entry.file_name() != "log.md" && entry.path().is_file() {
                        fs::remove_file(entry.path()).expect("remove");
                    }
                }
            };
            at_ci_read(&landing.world.forge, 0, Box::new(retarget));
            let lines = landing.land();
            assert!(last(&lines).starts_with("blocked "), "{lines:?}");
            assert!(last(&lines).contains("review"), "{lines:?}");
            assert_eq!(landing.calls(), Vec::<String>::new());
        }
    }

    /// One PR `7` with no CI, in a project that merges without checks.
    fn without_ci(kind: ForgeKind) -> Landing {
        let landing = Landing::new(kind, &[("7", "feature", "main", &sha('a'))]);
        let mut state = landing.world.forge.state();
        state.contents.clear();
        state.checks.clear();
        state.requires_checks.insert(landing.project.clone(), false);
        let settings = state.settings.get_mut(&landing.project).expect("settings");
        settings.merge_without_checks = true;
        drop(state);
        landing
    }

    /// No CI was enough when the landing waited for it, but the repository
    /// stopped merging without checks meanwhile.
    #[test]
    fn no_ci_is_judged_by_the_settings_of_the_merge() {
        for kind in KINDS {
            for changes in [false, true] {
                let landing = without_ci(kind);
                let (pr, project) = (landing.pr("7"), landing.project.clone());
                if changes {
                    let forge = landing.world.forge.clone();
                    let stop = move || {
                        let mut state = forge.state();
                        let settings = state.settings.get_mut(&project).expect("settings");
                        settings.merge_without_checks = false;
                        drop(state);
                    };
                    at_ci_read(&landing.world.forge, 0, Box::new(stop));
                }
                let lines = landing.land();
                let none = format!(
                    "review-required {pr} no CI and the repo does not merge without checks"
                );
                let want = if changes { none.as_str() } else { "merged s1" };
                assert_eq!(last(&lines), want, "{kind:?}: {lines:?}");
                assert_eq!(merges(&landing).len(), usize::from(!changes), "{kind:?}");
            }
        }
    }

    /// The settings are read again after the wait for the merge status, and
    /// before each further merge method.
    #[test]
    fn no_ci_is_judged_by_settings_read_again_before_each_send() {
        for kind in KINDS {
            let landing = without_ci(kind);
            let gates = counted(&landing.world.forge, "gating_ci");
            assert_eq!(last(&landing.land()), "merged s1");
            // The merge's own CI read is the last.
            let merge_read = gates.load(Ordering::SeqCst) - 1;
            for (at, changes) in [
                ("status", false),
                ("status", true),
                ("method", false),
                ("method", true),
            ] {
                let landing = without_ci(kind);
                let (pr, project) = (landing.pr("7"), landing.project.clone());
                let forge = &landing.world.forge;
                let (later, name) = (forge.clone(), pr.clone());
                let act = Box::new(move || {
                    let mut state = later.state();
                    state.changes.get_mut(&name).expect("pr").mergeable = Mergeability::Clean;
                    let settings = state.settings.get_mut(&project).expect("settings");
                    settings.merge_without_checks = !changes;
                    drop(state);
                });
                if at == "method" {
                    let refused = [MergeResult::MethodNotAllowed].into();
                    let mut state = forge.state();
                    state.merges.insert(pr.clone(), refused);
                    let settings = state.settings.get_mut(&landing.project);
                    settings.expect("settings").methods =
                        vec![MergeMethod::Squash, MergeMethod::Merge];
                    drop(state);
                    at_call(forge, "merge", 0, act);
                } else {
                    // The PR has no merge status at the read after that CI
                    // read, and has one at the next, in the wait for it.
                    let (next, name) = (forge.clone(), pr.clone());
                    let pending = move || {
                        let mut state = next.state();
                        state.changes.get_mut(&name).expect("pr").mergeable = Mergeability::Pending;
                        drop(state);
                        at_call(&next, "read_change", 1, act);
                    };
                    at_ci_read(forge, merge_read, Box::new(pending));
                }
                let lines = landing.land();
                let none = format!(
                    "review-required {pr} no CI and the repo does not merge without checks"
                );
                let want = if changes { none.as_str() } else { "merged s1" };
                assert_eq!(last(&lines), want, "{kind:?} {at}: {lines:?}");
                // The refused method was sent, and only a merge is logged.
                let refusals = landing.world.forge.state().merges.remove(&pr);
                assert!(refusals.is_none_or(|left| left.is_empty()), "{kind:?} {at}");
                assert_eq!(
                    merges(&landing).len(),
                    usize::from(!changes),
                    "{kind:?} {at}"
                );
            }
        }
    }

    #[test]
    fn a_stable_green_head_waits_for_ci_once_and_reads_it_once_more() {
        for kind in KINDS {
            let landing = piped(kind);
            let forge = &landing.world.forge;
            let reads = counted(forge, "read_change");
            let gates = counted(forge, "gating_ci");
            let lines = landing.land();
            assert_eq!(last(&lines), "merged s1", "{lines:?}");
            assert_eq!(merges(&landing).len(), 1);
            let count = |count: &AtomicU32| count.load(Ordering::SeqCst);
            // The PR: its target, whether it merged already, the pass, the CI
            // wait and just before the merge. Its CI: the wait, then the merge.
            assert_eq!((count(&reads), count(&gates)), (5, 2), "{kind:?}");
            let waits = landing.log().matches(" wait: ").count();
            assert_eq!(waits, 1, "{}", landing.log());
        }
    }

    #[test]
    fn a_refused_gate_ends_before_the_lock_is_asked_for() {
        for kind in KINDS {
            let landing = Landing::new(kind, &[("7", "feature", "main", &sha('a'))]);
            for name in ["findings-1-codex.md", "findings-1.md", "session-codex.md"] {
                let _ = fs::remove_file(landing.world.run.step_dir("s1").expect("dir").join(name));
            }
            let lines = landing.land();
            assert!(
                last(&lines).starts_with(&format!("blocked no review of {}: ", sha('a'))),
                "{lines:?}"
            );
            assert!(
                !landing.log().contains("landing: asks"),
                "{}",
                landing.log()
            );
        }
    }

    #[test]
    fn protocol_one_refuses_a_review_step_and_a_failed_gitlab_rebase_conflicts() {
        for kind in KINDS {
            let landing = Landing::of(kind, &[("7", "feature", "main", &sha('a'))], false);
            let mut table = landing.world.run.table().expect("table");
            table.get_mut("s1").expect("s1").state = StepState::Review;
            landing.world.run.save_table(&table).expect("table");
            assert_eq!(landing.land(), ["blocked s1 is review"]);
        }
        let landing = Landing::of(
            ForgeKind::GitLab,
            &[("7", "feature", "main", &sha('a'))],
            false,
        );
        let pr = landing.pr("7");
        landing.mergeable(&pr, Mergeability::Behind);
        landing
            .world
            .forge
            .state()
            .updates
            .insert(pr.clone(), [UpdateResult::Conflict].into());
        let lines = landing.land();
        assert_eq!(
            last(&lines),
            format!("conflict {pr} the base does not merge cleanly"),
            "{lines:?}"
        );
        assert!(!landing.log().contains("landing: "), "{}", landing.log());
    }
}
