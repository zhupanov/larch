//! Lifts in a landing (#9204) on both fake forges: each authorization path
//! alone (the operator's answer, a standing grant), none, a lift section in
//! the step's issue, which authorizes nothing (#9524), each revocation while the landing waits and after `land --check`,
//! a review of the PR's own, the step kinds that never lift and the
//! reformat step that does, moved heads, GitLab's cap, window and
//! left-lifted end, GitHub's refusals, and protocol 1 lifting nothing.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod lifts_landing_tests {
    use super::super::{World, block_on, check, names, reviewed_at};
    use crate::implement_epic_commands::{
        landing::{land, record_landing},
        locks::set_test_locks,
    };
    use larch_core::implement_epic::{
        agreement::RECHECK_FILE,
        approvals::{ClassicProtection, GitHubBranch, GitLabBranch, ProjectRule, RuleKind},
        ci::{Check, CheckState, Conclusion, Optional, Producer, RequiredCheck, require},
        forge::{
            AccessTier, Account, ApprovalSetting, ForgeKind, MergeResult, Mergeability,
            RebaseResult, Review, ReviewKind, RunForge as _, UpdateResult,
        },
        grants::{Grant, Granted, render_granted, render_grants},
        operator_answers::{Answered, render_answered},
        reformat,
        table::{StateTable, Step, StepKind, StepState, WaitingKind},
    };
    use larch_test_support::{
        CallHook, FakeApprovalBranch, FakeLiftProject, FakePipeline, FakeRunForge,
        legacy_lift_section, run_account,
    };
    use std::{fs, path::PathBuf, sync::Arc};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const WORDS: &str = "lift anything of lib you like, zebra-quartz";

    fn sha(letter: char) -> String {
        letter.to_string().repeat(40)
    }

    /// How the step's PR is authorized.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(in crate::implement_epic_commands::tests) enum By {
        Nothing,
        Answer,
        Grant,
    }

    /// A protocol-2 run whose step `s1` is agreed on one green PR `7` at
    /// `head`, reviewed there, owing only an approval on `main`, with the
    /// run's loop in `loop`.
    pub(in crate::implement_epic_commands::tests) struct Lifting {
        pub(in crate::implement_epic_commands::tests) world: World,
        kind: ForgeKind,
        pub(in crate::implement_epic_commands::tests) pr: String,
        issue: String,
        head: String,
    }

    impl Lifting {
        fn new(kind: ForgeKind, step_kind: StepKind, by: By) -> Self {
            Self::at(kind, step_kind, by, &sha('a'), &sha('a'))
        }

        pub(in crate::implement_epic_commands::tests) fn of_github(
            step_kind: StepKind,
            by: By,
        ) -> Self {
            Self::new(ForgeKind::GitHub, step_kind, by)
        }

        /// The step agreed at `head`; an operator's lift given at `lifted`.
        pub(in crate::implement_epic_commands::tests) fn at(
            kind: ForgeKind,
            step_kind: StepKind,
            by: By,
            head: &str,
            lifted: &str,
        ) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.run.write("protocol", "2\n").expect("protocol");
            world.forge.add_project(n.lib);
            let issue = format!("{}#2", n.lib);
            world.forge.add_issue(&issue, "Do it", "Do it.\n");
            let step = agreed_step(&world, "s1", step_kind, &issue, 7, head);
            let pr = step.mr[0].clone();
            world
                .run
                .save_table(&StateTable::new(vec![step]))
                .expect("table");
            let lifting = Self {
                world,
                kind,
                pr,
                issue,
                head: head.to_owned(),
            };
            lifting.owe();
            match by {
                By::Nothing => {}
                By::Answer => lifting.answer(lifted),
                By::Grant => lifting.grant(lifted),
            }
            lifting
        }

        /// What a reformat step's recheck of its head leaves: a match, by
        /// the block the issue then has.
        fn recheck(&self) {
            let mut state = self.world.forge.state();
            let issue = state.issues.get_mut(&self.issue).expect("issue");
            issue.body.push_str("\n```reformat\nmake fmt\n```\n");
            let commands = reformat::parse_block(&issue.body).expect("block");
            drop(state);
            let recheck = reformat::Recheck {
                step: "s1".to_owned(),
                pr: self.pr.clone(),
                head: self.head.clone(),
                target: "main".to_owned(),
                base: "ba5e000".to_owned(),
                commands: reformat::instructions(&commands),
                rest: "rest".to_owned(),
                paths: Vec::new(),
            };
            let dir = self.world.run.step_dir("s1").expect("dir");
            fs::write(dir.join(RECHECK_FILE), format!("{}\n", recheck.line())).expect("recheck");
        }

        fn lib(&self) -> &'static str {
            names(self.kind).lib
        }

        /// `main` owes one approval, all the PR still owes; on GitLab the
        /// project's rule `r` is the setting a lift lifts.
        fn owe(&self) {
            owe_project(&self.world, self.kind, self.lib());
            owe_pr(&self.world, &self.pr);
        }

        /// A lift section in the step's issue as an earlier filing wrote it,
        /// its author and only editor `ann`, at `Maintain`.
        fn section(&self) {
            let section = legacy_lift_section(self.kind, "code owners on main", 1);
            let body = format!("Do it.\n\n{section}\n");
            let mut state = self.world.forge.state();
            let issue = state.issues.get_mut(&self.issue).expect("issue");
            issue.body = body;
            issue.author = Some(named("ann"));
            issue.edits.push(Some(named("ann")));
            drop(state);
        }

        /// The loop directory, named in the run's `run.tsv` with loop `L1`.
        fn loop_dir(&self) -> PathBuf {
            let dir = self.world.scratch().join("loop");
            fs::create_dir_all(&dir).expect("loop");
            self.world
                .run
                .write(
                    "run.tsv",
                    &format!("loop\t{}\nloop_id\tL1\n", dir.display()),
                )
                .expect("run.tsv");
            dir
        }

        /// The operator's answer `lift` to `q3`, used by its settle at
        /// `lifted`.
        fn answer(&self, lifted: &str) {
            let dir = self.loop_dir();
            self.world
                .run
                .write("lifts", &format!("{}\t{lifted}\tq3\n", self.pr))
                .expect("lifts");
            fs::write(
                dir.join("answered.tsv"),
                render_answered(&[self.answered("q3", "lift", lifted)]),
            )
            .expect("answered");
        }

        fn answered(&self, reference: &str, grant: &str, head: &str) -> Answered {
            let mut row = Answered::new(
                &self.world.run.dir.display().to_string(),
                reference,
                grant,
                "Lift it?",
            );
            grant.clone_into(&mut row.grant);
            self.pr.clone_into(&mut row.pr);
            head.clone_into(&mut row.head);
            "20261217T000000Z".clone_into(&mut row.used);
            row
        }

        /// The operator's standing grant `g1`, taken by `q3`'s settle at
        /// `lifted`.
        fn grant(&self, lifted: &str) {
            let dir = self.loop_dir();
            self.world
                .run
                .write("lifts", &format!("{}\t{lifted}\tq3\tg1\n", self.pr))
                .expect("lifts");
            self.grants("-");
            fs::write(
                dir.join("granted.tsv"),
                render_granted(&[Granted {
                    grant: "g1".to_owned(),
                    run: self.world.run.dir.display().to_string(),
                    reference: "q3".to_owned(),
                    pr: self.pr.clone(),
                    head: lifted.to_owned(),
                }]),
            )
            .expect("granted");
        }

        fn grants(&self, ended: &str) {
            let dir = self.world.scratch().join("loop");
            fs::write(
                dir.join("grants.tsv"),
                render_grants(&[Grant {
                    grant: "g1".to_owned(),
                    loop_id: "L1".to_owned(),
                    projects: self.lib().to_owned(),
                    given: "20261217T000000Z".to_owned(),
                    ended: ended.to_owned(),
                    words: format!("lift approvals for {}", self.lib()),
                    by: if ended == "-" { "-" } else { "loop-hold" }.to_owned(),
                }]),
            )
            .expect("grants");
        }

        /// Run `revoke` just before the forge's first `operation`.
        fn before(&self, operation: &str, revoke: Revoke) {
            let revoker = self.revoker(revoke);
            self.world
                .forge
                .state()
                .before
                .insert(operation.to_owned(), CallHook(Box::new(revoker)));
        }

        /// What `revoke` does, to run once.
        fn revoker(&self, revoke: Revoke) -> impl FnOnce() + Send + 'static {
            let dir = self.world.scratch().join("loop");
            let hold = render_answered(&[
                self.answered("q3", "lift", &self.head),
                self.answered("q4", "hold", &self.head),
            ]);
            let lib = self.lib().to_owned();
            move || match revoke {
                Revoke::Hold => fs::write(dir.join("answered.tsv"), &hold).expect("hold"),
                Revoke::GrantEnded => fs::write(
                    dir.join("grants.tsv"),
                    render_grants(&[Grant {
                        grant: "g1".to_owned(),
                        loop_id: "L1".to_owned(),
                        projects: lib.clone(),
                        given: "20261217T000000Z".to_owned(),
                        ended: format!("20261217T010000Z hold: {WORDS}"),
                        words: format!("lift approvals for {lib}"),
                        by: "loop-hold".to_owned(),
                    }]),
                )
                .expect("ended"),
            }
        }

        /// Land while another live landing holds the project's lock: once
        /// this one waits for it, `revoke` runs and the lock is let go.
        fn land_waiting(&self, revoke: Revoke) -> Vec<String> {
            use crate::implement_epic_commands::{
                Run,
                bindings::set_test_env,
                landing::{set_test_endless_queue, set_test_pid, set_test_poll_millis},
                locks::lock_dir,
            };
            use larch_core::implement_epic::landing::lock_name;
            let locks = self.world.scratch().join("locks");
            set_test_locks(Some(locks.clone()));
            let lock = lock_dir(&Run::settings().expect("settings"), &self.world.run.dir)
                .join(lock_name("forge.test", self.lib()));
            set_test_locks(None);
            fs::create_dir_all(lock.parent().expect("dir")).expect("lock dir");
            fs::write(
                &lock,
                format!("{} s9 of {}\n", std::process::id(), self.world.run.epic()),
            )
            .expect("lock");
            let forge = self.world.forge.clone();
            let run = self.world.run.clone();
            let home = self.world.scratch().join("home").display().to_string();
            let landing = std::thread::spawn(move || {
                set_test_locks(Some(locks));
                set_test_env(Some([("HOME".to_owned(), home)].into()));
                set_test_pid(Some(std::process::id() + 1));
                set_test_poll_millis(5);
                set_test_endless_queue(true);
                block_on(land(
                    forge.as_ref(),
                    &super::super::Pace::fake(1_000_000),
                    &run,
                    &super::super::FakeWorkspace::default(),
                    "s1",
                ))
            });
            let start = std::time::Instant::now();
            while !self.log().contains("waits for the lock of") {
                assert!(
                    start.elapsed() < std::time::Duration::from_secs(60),
                    "no wait"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            self.revoker(revoke)();
            fs::remove_file(&lock).expect("let the lock go");
            landing.join().expect("landing").expect("land")
        }

        pub(in crate::implement_epic_commands::tests) fn land(&self) -> Vec<String> {
            set_test_locks(Some(self.world.scratch().join("locks")));
            let lines = block_on(land(
                self.world.dyn_forge(),
                &self.world.pace,
                &self.world.run,
                &super::super::FakeWorkspace::default(),
                "s1",
            ))
            .expect("land");
            set_test_locks(None);
            lines
        }

        fn calls(&self) -> Vec<String> {
            self.world.forge.state().calls.clone()
        }

        pub(in crate::implement_epic_commands::tests) fn lifted(&self) -> bool {
            self.calls().contains(&format!("lift {}", self.pr))
        }

        fn notes(&self) -> Vec<String> {
            self.world.forge.state().changes[&self.pr]
                .comments
                .iter()
                .map(|comment| comment.body.clone())
                .collect()
        }

        fn log(&self) -> String {
            fs::read_to_string(self.world.run.step_dir("s1").expect("dir").join("log.md"))
                .unwrap_or_default()
        }

        /// Note when `gating_ci`, which only `land --check` reads before a
        /// lift, is called.
        fn watch_check(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
            let called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let flag = called.clone();
            self.world.forge.state().before.insert(
                "gating_ci".to_owned(),
                CallHook(Box::new(move || {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                })),
            );
            called
        }

        /// The next update of the PR's branch makes `moved`, the same change
        /// with green CI, still owing its approval.
        fn updates_to(&self, moved: &str) {
            let (pr, lib, forge) = (self.pr.clone(), self.lib(), self.world.forge.clone());
            forge.script_checks(lib, moved, vec![vec![check("test", Conclusion::Success)]]);
            let mut state = forge.state();
            state.trees.insert(self.head.clone(), "new".into());
            state.trees.insert(moved.to_owned(), "new".into());
            state.contents.insert(
                format!("{lib}:{moved}:.gitlab-ci.yml"),
                b"test: {}".to_vec(),
            );
            let updated = UpdateResult::Updated(moved.to_owned());
            state.updates.insert(pr.clone(), [updated].into());
            let rebased = RebaseResult::Rebased(moved.to_owned());
            state.rebases.insert(pr.clone(), [rebased].into());
            drop(state);
            let update = match self.kind {
                ForgeKind::GitHub => "update_branch",
                ForgeKind::GitLab => "rebase",
            };
            let (target, sha) = (forge.clone(), moved.to_owned());
            let act = move || {
                let new = FakePipeline {
                    change: pr.clone(),
                    project: lib.to_owned(),
                    sha: Some(sha),
                    git_ref: "refs/merge-requests/7/head".to_owned(),
                    ..FakePipeline::default()
                };
                target.set_head_pipeline(&pr, "91", new);
                target.state().changes.get_mut(&pr).expect("pr").mergeable = owed(target.kind());
            };
            at_call(&forge, update, 0, Box::new(act));
        }

        /// The calls that merge the PR at `head`.
        fn merges_at(&self, head: &str) -> usize {
            let sent = format!("merge {} {head} ", self.pr);
            let calls = self.calls();
            calls.iter().filter(|call| call.starts_with(&sent)).count()
        }

        fn url(&self) -> String {
            block_on(self.world.forge.read_change(&self.pr))
                .expect("pr")
                .url
        }
    }

    /// Step `name` agreed on `lib`'s PR `number`, green and reviewed at `head`.
    pub(in crate::implement_epic_commands::tests) fn agreed_step(
        world: &World,
        name: &str,
        step_kind: StepKind,
        issue: &str,
        number: u32,
        head: &str,
    ) -> Step {
        let n = names(world.forge.kind());
        let pr = format!("{}{}{number}", n.lib, n.change);
        world.forge.add_change(&pr, "feature", head);
        world.forge.state().contents.insert(
            format!("{}:{head}:.gitlab-ci.yml", n.lib),
            b"test: {}".to_vec(),
        );
        world.forge.set_head_pipeline(
            &pr,
            &(number + 83).to_string(),
            FakePipeline {
                change: pr.clone(),
                project: n.lib.to_owned(),
                sha: Some(head.to_owned()),
                git_ref: format!("refs/merge-requests/{number}/head"),
                ..FakePipeline::default()
            },
        );
        world
            .forge
            .script_checks(n.lib, head, vec![vec![check("test", Conclusion::Success)]]);
        let mut step = Step::new(name, step_kind, Some(issue));
        step.state = StepState::Agreed;
        step.mr = vec![pr];
        step.head = vec![head.to_owned()];
        reviewed_at(&world.run.step_dir(name).expect("dir"), head);
        step
    }

    /// `project`'s `main` owes one approval: the run's account may lift it
    /// (`Admin` on GitHub, `Maintain` on GitLab), `ann` is at `Maintain` and
    /// `wes` at `Write`; on GitLab the project's rule `r` is the setting a
    /// lift lifts.
    pub(in crate::implement_epic_commands::tests) fn owe_project(
        world: &World,
        kind: ForgeKind,
        project: &str,
    ) {
        let (tier, branch) = match kind {
            ForgeKind::GitLab => (
                AccessTier::Maintain,
                FakeApprovalBranch::GitLab(GitLabBranch {
                    branch: "main".to_owned(),
                    keep: None,
                    access: None,
                    protected: Some(true),
                    rules: Some(vec![ProjectRule {
                        name: "r".to_owned(),
                        kind: RuleKind::Regular,
                        required: 1,
                        branches: Vec::new(),
                        all_protected: false,
                        hidden_groups: false,
                    }]),
                    protections: Some(Vec::new()),
                    codeowners: Some(false),
                    approvals_before_merge: Some(0),
                    merge_trains: Some(false),
                }),
            ),
            ForgeKind::GitHub => (
                AccessTier::Admin,
                FakeApprovalBranch::GitHub(GitHubBranch {
                    branch: "main".to_owned(),
                    keep: None,
                    admin: None,
                    protection: Some(Some(ClassicProtection {
                        reviews: 1,
                        ..ClassicProtection::default()
                    })),
                    rulesets: Some(Vec::new()),
                    queue: Some(false),
                    methods: Vec::new(),
                }),
            ),
        };
        let mut state = world.forge.state();
        let tiers = state.tiers.entry(project.to_owned()).or_default();
        tiers.insert(run_account().login, tier);
        tiers.insert("ann".to_owned(), AccessTier::Maintain);
        tiers.insert("wes".to_owned(), AccessTier::Write);
        state
            .approval_branches
            .insert(format!("{project}:main"), branch);
        if kind == ForgeKind::GitLab {
            state.lift_projects.insert(
                project.to_owned(),
                FakeLiftProject {
                    host: "forge.test".to_owned(),
                    id: 42,
                    settings: vec![ApprovalSetting {
                        name: "rule r".to_owned(),
                        value: "1".to_owned(),
                        lifted: "0".to_owned(),
                        rest: "users=ann".to_owned(),
                        branches: Vec::new(),
                        mr_rule: false,
                        satisfied: false,
                    }],
                    ..FakeLiftProject::default()
                },
            );
        }
    }

    /// The GitHub base branch `key`, `<project>:<branch>`, requires the check
    /// `context`, of `app` where one is named.
    pub(in crate::implement_epic_commands::tests) fn require_check(
        world: &World,
        key: &str,
        context: &str,
        app: Option<u64>,
    ) {
        let mut state = world.forge.state();
        let Some(FakeApprovalBranch::GitHub(branch)) = state.approval_branches.get_mut(key) else {
            panic!("{key} is no GitHub branch");
        };
        let protection = branch.protection.as_mut().and_then(Option::as_mut);
        protection.expect("protection").checks = vec![RequiredCheck {
            context: context.to_owned(),
            app,
        }];
        drop(state);
    }

    /// Run `act` just before the call of `operation` after `skip` more.
    pub(in crate::implement_epic_commands::tests) fn at_call(
        forge: &Arc<FakeRunForge>,
        operation: &'static str,
        skip: u32,
        act: Box<dyn FnOnce() + Send>,
    ) {
        let hook: Box<dyn FnOnce() + Send> = if skip == 0 {
            act
        } else {
            let next = forge.clone();
            Box::new(move || at_call(&next, operation, skip - 1, act))
        };
        forge
            .state()
            .before
            .insert(operation.to_owned(), CallHook(hook));
    }

    /// `pr` owes one approval, all it still owes.
    pub(in crate::implement_epic_commands::tests) fn owe_pr(world: &World, pr: &str) {
        let mut state = world.forge.state();
        state.owed.insert(pr.to_owned(), true);
        state.changes.get_mut(pr).expect("pr").mergeable = owed(world.forge.kind());
    }

    /// The status of a PR that owes one approval.
    fn owed(kind: ForgeKind) -> Mergeability {
        let mut review = Review::new(ReviewKind::Approval, "notapproved");
        if kind == ForgeKind::GitLab {
            review.approvals_left = Some(1);
        }
        Mergeability::ReviewRequired(review)
    }

    /// Where a change can come after `land --check` said `approval`: at the
    /// landing's own reads (the second CI read), at the start of the
    /// privileged call, and at the reads under the approvals lock.
    const AFTER_CHECK: [(&str, u32); 3] = [
        ("gating_ci", 1),
        ("merge_lifting_approval", 0),
        ("gating_ci", 2),
    ];

    #[derive(Clone, Copy, Debug)]
    enum Revoke {
        Hold,
        GrantEnded,
    }

    fn named(login: &str) -> Account {
        Account {
            id: format!("id-{login}"),
            login: login.to_owned(),
        }
    }

    fn last(lines: &[String]) -> &str {
        lines.last().map_or("", String::as_str)
    }

    /// The landing merged its one PR by a lift: `merged s1` after its head
    /// line.
    fn merged_by_lift(lifting: &Lifting, lines: &[String]) {
        assert_eq!(last(lines), "merged s1", "{lines:?}");
        assert!(lifting.lifted(), "{:?}", lifting.calls());
        assert!(
            lines.iter().any(|line| line
                .starts_with(&format!("head {} {} ", lifting.pr, lifting.head))
                && !line.ends_with(" -")),
            "{lines:?}"
        );
    }

    /// The first note's marker, at the head. GitLab's binding names the MR
    /// by its short reference.
    fn marker(lifting: &Lifting, kind: &str, reference: &str) -> String {
        let pr = match lifting.kind {
            ForgeKind::GitLab => "!7",
            ForgeKind::GitHub => lifting.pr.as_str(),
        };
        format!(
            "<!-- larch:approval-lift {kind} {reference} {pr} {} -->",
            lifting.head
        )
    }

    #[test]
    fn a_lift_prints_and_records_what_it_did() {
        for kind in KINDS {
            let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
            let lines = lifting.land();
            merged_by_lift(&lifting, &lines);
            let printed = match kind {
                ForgeKind::GitLab => "approvals\trestored\trule r\t0".to_owned(),
                ForgeKind::GitHub => format!(
                    "approvals\tbypassed\tprotection on main: 1 approving review(s)\t{}",
                    lifting.url()
                ),
            };
            assert_eq!(lines[0], printed, "{kind:?}: {lines:?}");
            let notes = lifting.notes();
            assert!(
                notes[0].starts_with(&marker(&lifting, "answer", "q3")),
                "{kind:?}: {notes:?}"
            );
            assert!(notes[0].contains("authorized by the operator's answer \"lift\" to q3."));
            // Every report line is in the step's log, the merge too.
            let log = lifting.log();
            let logged = match kind {
                ForgeKind::GitLab => "note: approvals: restored|rule r|0",
                ForgeKind::GitHub => "note: approvals: bypassed|protection on main",
            };
            assert!(log.contains(logged), "{kind:?}: {log}");
            assert!(log.contains(&format!(" merged: {} ", lifting.pr)), "{log}");
            // Recording it notes what the lift did in the step's row.
            let output = format!("{}\n", lines.join("\n"));
            block_on(record_landing(
                lifting.world.dyn_forge(),
                &lifting.world.run,
                "s1",
                &output,
            ))
            .expect("record");
            let table = lifting.world.run.table().expect("table");
            let note = &table.get("s1").expect("s1").note;
            let expected = match kind {
                ForgeKind::GitLab => "approvals restored rule r, lifted 0s",
                ForgeKind::GitHub => "approvals bypassed protection on main: 1 approving review(s)",
            };
            assert_eq!(note, expected, "{kind:?}");
        }
    }

    #[test]
    fn a_lift_goes_past_a_stuck_check_only_when_the_whole_protection_shows_it_optional() {
        for (optional, lifts) in [(Optional::Proven, true), (Optional::Ordinary, false)] {
            let lifting = Lifting::new(ForgeKind::GitHub, StepKind::Issue, By::Answer);
            let mut scan = check("scan", Conclusion::Success);
            scan.state = CheckState::Running;
            scan.optional = optional;
            let checks = vec![check("test", Conclusion::Success), scan];
            lifting
                .world
                .forge
                .script_checks(lifting.lib(), &lifting.head, vec![checks]);
            let lines = lifting.land();
            assert_eq!(lifting.lifted(), lifts, "{lines:?}");
            assert_eq!(last(&lines) == "merged s1", lifts, "{lines:?}");
        }
    }

    /// The app the base branch takes `ci` from, and another one.
    const CI_APP: u64 = 7;
    const OTHER_APP: u64 = 8;

    /// A green `ci` given by `app`.
    fn ci_from(app: u64) -> Check {
        let mut ci = check("ci", Conclusion::Success);
        ci.job = format!("ci-{app}");
        ci.producer = Producer::App(app);
        ci.required = app == CI_APP;
        ci
    }

    /// A lift whose base branch requires `ci` of [`CI_APP`], its head read as `snapshots`.
    fn requiring_ci(snapshots: Vec<Vec<Check>>) -> Lifting {
        let lifting = Lifting::new(ForgeKind::GitHub, StepKind::Issue, By::Answer);
        let lib = lifting.lib();
        require_check(&lifting.world, &format!("{lib}:main"), "ci", Some(CI_APP));
        lifting
            .world
            .forge
            .script_checks(lib, &lifting.head, snapshots);
        lifting
    }

    #[test]
    fn a_lift_waits_for_a_required_check_until_its_own_app_gives_it() {
        // Another app's green `ci` is there from the start.
        let others = vec![check("test", Conclusion::Success), ci_from(OTHER_APP)];
        let mut missing = others.clone();
        let rule = RequiredCheck {
            context: "ci".to_owned(),
            app: Some(CI_APP),
        };
        require(&mut missing, &[rule]);
        let mut given = others.clone();
        given.push(ci_from(CI_APP));

        // It comes later: the landing waits, reads again and lifts.
        let mut snapshots = vec![missing.clone(); 4];
        snapshots.push(given);
        let lifting = requiring_ci(snapshots);
        let start = lifting.world.pace.now();
        merged_by_lift(&lifting, &lifting.land());
        assert_eq!(lifting.world.pace.now() - start, 90);

        // It never comes: the CI wait's limit ends the landing.
        let lifting = requiring_ci(vec![missing]);
        set_test_locks(Some(lifting.world.scratch().join("locks")));
        let landed = block_on(land(
            lifting.world.dyn_forge(),
            &lifting.world.pace,
            &lifting.world.run,
            &super::super::FakeWorkspace::default(),
            "s1",
        ));
        set_test_locks(None);
        let why = landed.expect_err("no result");
        assert!(
            why.contains("required check ci (app 7) has no result"),
            "names it: {why}"
        );
        assert!(!lifting.lifted());

        // The wait ends green though the requirement still misses it: the
        // tries end the landing.
        let lifting = requiring_ci(vec![others]);
        let lines = lifting.land();
        assert_eq!(last(&lines), "blocked tries 5", "{lines:?}");
        assert!(!lifting.lifted());
    }

    #[test]
    fn a_gating_ci_that_stays_unreadable_lifts_nothing() {
        for kind in KINDS {
            let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
            let failing = "gating_ci".to_owned();
            lifting.world.forge.state().failing.insert(failing);
            set_test_locks(Some(lifting.world.scratch().join("locks")));
            let landed = block_on(land(
                lifting.world.dyn_forge(),
                &lifting.world.pace,
                &lifting.world.run,
                &super::super::FakeWorkspace::default(),
                "s1",
            ));
            set_test_locks(None);
            let why = landed.expect_err("unreadable");
            assert!(why.contains("gating_ci returned 502"), "{kind:?}: {why}");
            let calls = lifting.calls();
            assert!(!lifting.lifted(), "{kind:?}: {calls:?}");
            let merged = calls.iter().any(|call| call.starts_with("merge "));
            assert!(!merged, "{kind:?}: {calls:?}");
        }
    }

    #[test]
    fn the_operator_s_answer_or_grant_lifts_with_its_kind_and_no_words() {
        for kind in KINDS {
            let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
            let lines = lifting.land();
            merged_by_lift(&lifting, &lines);
            let notes = lifting.notes();
            assert!(
                notes[0].starts_with(&marker(&lifting, "answer", "q3")),
                "{kind:?}: {notes:?}"
            );
            assert!(notes[0].contains("authorized by the operator's answer \"lift\" to q3."));

            let lifting = Lifting::new(kind, StepKind::Issue, By::Grant);
            let lines = lifting.land();
            merged_by_lift(&lifting, &lines);
            let notes = lifting.notes();
            assert!(
                notes[0].starts_with(&marker(&lifting, "grant", "g1")),
                "{kind:?}: {notes:?}"
            );
            assert!(notes[0].contains("authorized by the operator's standing grant g1."));
            assert!(
                !notes.iter().any(|note| note.contains("zebra-quartz")),
                "the grant's words are never published: {notes:?}"
            );
            assert!(!lifting.log().contains("zebra-quartz"));
        }
    }

    /// #9523: a landing on a grant needs its ledgers whole, with the grant in
    /// explicit words; one on an answer needs neither.
    #[test]
    fn a_lift_by_grant_needs_both_ledgers_and_one_by_answer_neither() {
        for kind in KINDS {
            let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
            let dir = lifting.world.scratch().join("loop");
            assert!(!dir.join("grants.tsv").exists() && !dir.join("granted.tsv").exists());
            merged_by_lift(&lifting, &lifting.land());
            for (file, text) in [
                ("granted.tsv", None),
                ("granted.tsv", Some("junk\n")),
                ("grants.tsv", None),
                ("grants.tsv", Some("junk\n")),
                ("grants.tsv", Some("earlier")),
            ] {
                let lifting = Lifting::new(kind, StepKind::Issue, By::Grant);
                let path = lifting.world.scratch().join("loop").join(file);
                match text {
                    None => fs::remove_file(&path),
                    Some("earlier") => {
                        let ledger = fs::read_to_string(&path).expect(file);
                        fs::write(&path, ledger.replace("lift approvals for", "lift any of"))
                    }
                    Some(text) => fs::write(&path, text),
                }
                .expect(file);
                let lines = lifting.land();
                assert!(
                    last(&lines).starts_with(&format!("review-required {}", lifting.pr)),
                    "{kind:?} {file} {text:?}: {lines:?}"
                );
                assert!(!lifting.lifted(), "{kind:?} {file} {text:?}");
                assert_eq!(lifting.notes(), Vec::<String>::new());
            }
        }
    }

    /// #9523: a row that says `lift` of an answer that holds is malformed, so
    /// a landing on it lifts nothing.
    #[test]
    fn a_hold_recorded_as_a_lift_lands_nothing() {
        for kind in KINDS {
            let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
            let mut row = lifting.answered("q3", "lift", &lifting.head);
            "hold".clone_into(&mut row.answer);
            let path = lifting.world.scratch().join("loop/answered.tsv");
            fs::write(&path, render_answered(&[row])).expect("contradictory");
            let lines = lifting.land();
            assert!(
                last(&lines).starts_with(&format!("review-required {}", lifting.pr)),
                "{kind:?}: {lines:?}"
            );
            assert!(!lifting.lifted(), "{kind:?}");
            assert_eq!(lifting.notes(), Vec::<String>::new());
        }
    }

    #[test]
    fn no_authorization_runs_no_check_and_keeps_the_approval_row() {
        for (kind, section) in KINDS
            .into_iter()
            .flat_map(|kind| [(kind, false), (kind, true)])
        {
            let lifting = Lifting::new(kind, StepKind::Issue, By::Nothing);
            if section {
                lifting.section();
            }
            let checked = lifting.watch_check();
            let lines = lifting.land();
            assert_eq!(
                last(&lines),
                format!("review-required {} notapproved", lifting.pr),
                "{kind:?}: {lines:?}"
            );
            assert!(
                !checked.load(std::sync::atomic::Ordering::SeqCst),
                "no land --check"
            );
            assert!(!lifting.lifted());
            let log = lifting.log();
            assert!(
                log.contains(&format!(
                    "note: lift none {0}: the operator lifted no approval of {0}\n",
                    lifting.pr
                )),
                "{kind:?}: {log}"
            );
            let output = format!("{}\n", lines.join("\n"));
            let recorded = block_on(record_landing(
                lifting.world.dyn_forge(),
                &lifting.world.run,
                "s1",
                &output,
            ))
            .expect("record");
            assert_eq!(recorded, [format!("approval {}", lifting.pr)]);
            let rows = lifting.world.run.waiting().expect("waiting");
            assert!(
                rows.iter()
                    .any(|row| row.kind == WaitingKind::Approval && row.reference == lifting.pr),
                "{rows:?}"
            );
        }
    }

    /// #9524: a run whose lift an issue's section once authorized waits on
    /// the approval row after a resume, and only the operator's answer for
    /// the PR and head releases it, never an edit of the issue.
    #[test]
    fn an_earlier_section_waits_for_an_answer_no_edit_replaces() {
        for kind in KINDS {
            let lifting = Lifting::new(kind, StepKind::Issue, By::Nothing);
            lifting.section();
            let refused = || {
                let lines = lifting.land();
                assert_eq!(
                    last(&lines),
                    format!("review-required {} notapproved", lifting.pr),
                    "{kind:?}: {lines:?}"
                );
                assert!(!lifting.lifted(), "{kind:?}");
                assert_eq!(lifting.notes(), Vec::<String>::new());
                lines
            };
            let output = format!("{}\n", refused().join("\n"));
            let recorded = block_on(record_landing(
                lifting.world.dyn_forge(),
                &lifting.world.run,
                "s1",
                &output,
            ))
            .expect("record");
            assert_eq!(recorded, [format!("approval {}", lifting.pr)]);
            // The same section again, by a second edit at `Maintain`.
            lifting.section();
            refused();
            // An answer for a head with another change is no authority here.
            let other = sha('c');
            let mut state = lifting.world.forge.state();
            state.trees.insert(other.clone(), "other".into());
            state.trees.insert(lifting.head.clone(), "new".into());
            drop(state);
            let carry = format!(
                "carry {} {other} {}: not carried: commit 1 changed\n",
                lifting.pr, lifting.head
            );
            let dir = lifting.world.run.step_dir("s1").expect("dir");
            fs::write(dir.join("carry-1.txt"), carry).expect("carry");
            lifting.answer(&other);
            let lines = lifting.land();
            assert!(
                last(&lines).contains(" lift not carried: "),
                "{kind:?}: {lines:?}"
            );
            assert!(!lifting.lifted(), "{kind:?}");
            lifting.answer(&lifting.head);
            merged_by_lift(&lifting, &lifting.land());
        }
    }

    /// Each revocation alone, made just before the forge's first
    /// `operation`, or while the landing waits for the lock (`None`), the PR
    /// `behind` its base or not.
    fn withdrawn_each(operation: Option<&str>, behind: bool) {
        for kind in KINDS {
            for (by, revoke) in [(By::Answer, Revoke::Hold), (By::Grant, Revoke::GrantEnded)] {
                let lifting = Lifting::new(kind, StepKind::Issue, by);
                // The issue's section takes no withdrawn authority's place.
                lifting.section();
                let pr = lifting.pr.clone();
                let mut state = lifting.world.forge.state();
                state.changes.get_mut(&pr).expect("pr").behind = behind;
                drop(state);
                let lines = operation.map_or_else(
                    || lifting.land_waiting(revoke),
                    |operation| {
                        lifting.before(operation, revoke);
                        if operation == "read_change" {
                            // The landing's first read comes before the lock.
                            let forge = lifting.world.forge.clone();
                            let mut state = lifting.world.forge.state();
                            let revoker = state.before.remove(operation).expect("hook");
                            let then = move || {
                                let mut state = forge.state();
                                state.before.insert("read_change".to_owned(), revoker);
                            };
                            state
                                .before
                                .insert(operation.to_owned(), CallHook(Box::new(then)));
                        }
                        lifting.land()
                    },
                );
                let prefix = format!("review-required {} lift withdrawn: ", lifting.pr);
                assert!(
                    last(&lines).starts_with(&prefix),
                    "{kind:?} {revoke:?} at {operation:?}: {lines:?}"
                );
                assert_eq!(lifting.calls(), Vec::<String>::new(), "{kind:?} {revoke:?}");
                assert_eq!(lifting.notes(), Vec::<String>::new());
                assert!(
                    !last(&lines).contains("zebra-quartz"),
                    "a hold's words stay out: {lines:?}"
                );
            }
        }
    }

    #[test]
    fn an_authorized_lift_brings_a_stale_base_in_first() {
        for kind in KINDS {
            for by in [By::Answer, By::Nothing] {
                let lifting = Lifting::new(kind, StepKind::Issue, by);
                let (pr, head, moved) = (lifting.pr.clone(), sha('a'), sha('e'));
                lifting.updates_to(&moved);
                let mut state = lifting.world.forge.state();
                state.changes.get_mut(&pr).expect("pr").behind = true;
                drop(state);
                let lines = lifting.land();
                if by == By::Nothing {
                    let owed = format!("review-required {pr} notapproved");
                    assert_eq!(last(&lines), owed, "{kind:?}: {lines:?}");
                    assert_eq!(lifting.calls(), Vec::<String>::new(), "{kind:?}");
                    continue;
                }
                assert_eq!(last(&lines), "merged s1", "{kind:?}: {lines:?}");
                let calls = lifting.calls();
                let at = |start: &str| calls.iter().position(|call| call.starts_with(start));
                let brought = match kind {
                    ForgeKind::GitHub => at(&format!("update {pr} {head} ")),
                    ForgeKind::GitLab => at(&format!("rebase {pr} {head}")),
                };
                let lift = at(&format!("lift {pr}"));
                assert!(brought.is_some() && brought < lift, "{calls:?}");
                let log = lifting.log();
                assert!(log.contains(&format!(" wait: {pr} {moved}\n")), "{log}");
                let merged = format!("head {pr} {moved} ");
                assert!(
                    lines.iter().any(|line| line.starts_with(&merged)),
                    "{lines:?}"
                );
            }
        }
    }

    #[test]
    fn a_base_that_advances_after_land_check_is_brought_in_before_the_lift() {
        for kind in KINDS {
            for (operation, skip) in AFTER_CHECK {
                let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
                let moved = sha('e');
                lifting.updates_to(&moved);
                let (forge, pr) = (lifting.world.forge.clone(), lifting.pr.clone());
                let advance = move || {
                    forge.state().changes.get_mut(&pr).expect("pr").behind = true;
                };
                at_call(&lifting.world.forge, operation, skip, Box::new(advance));
                let lines = lifting.land();
                let case = format!("{kind:?} {operation} {skip}: {lines:?}");
                assert_eq!(last(&lines), "merged s1", "{case}");
                let merges = (lifting.merges_at(&lifting.head), lifting.merges_at(&moved));
                assert_eq!(merges, (0, 1), "{case}");
                let notes = lifting.notes();
                assert!(
                    notes.iter().all(|note| !note.contains(&lifting.head)),
                    "{case}: {notes:?}"
                );
                assert!(notes[0].contains(&moved), "{case}: {notes:?}");
                let log = lifting.log();
                assert!(
                    log.contains(&format!(" wait: {} {moved}\n", lifting.pr)),
                    "{log}"
                );
            }
        }
    }

    /// The requirement is read after the PR, so it may be the first to say
    /// the target advanced: in `land --check`, then in the binding.
    #[test]
    fn a_requirement_that_newly_says_behind_brings_the_base_in() {
        for kind in KINDS {
            for skip in [0, 1] {
                let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
                let moved = sha('e');
                lifting.updates_to(&moved);
                let (forge, pr) = (lifting.world.forge.clone(), lifting.pr.clone());
                let advance = move || {
                    let mut state = forge.state();
                    state.changes.get_mut(&pr).expect("pr").mergeable = Mergeability::Behind;
                };
                at_call(
                    &lifting.world.forge,
                    "approval_requirement",
                    skip,
                    Box::new(advance),
                );
                let lines = lifting.land();
                assert_eq!(last(&lines), "merged s1", "{kind:?} {skip}: {lines:?}");
                let merges = (lifting.merges_at(&lifting.head), lifting.merges_at(&moved));
                assert_eq!(merges, (0, 1), "{kind:?} {skip}");
                assert!(lifting.lifted());
            }
        }
    }

    #[test]
    fn a_prerequisite_back_in_review_after_land_check_sends_no_merge() {
        for kind in KINDS {
            for (operation, skip) in AFTER_CHECK {
                let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
                let run = lifting.world.run.clone();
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
                at_call(&lifting.world.forge, operation, skip, Box::new(back));
                let lines = lifting.land();
                assert_eq!(
                    last(&lines),
                    "blocked blocked_by s2:agreed",
                    "{kind:?} {operation} {skip}: {lines:?}"
                );
                assert_eq!(lifting.merges_at(&lifting.head), 0);
                assert_eq!(lifting.notes(), Vec::<String>::new());
                assert_eq!(lifting.lifted(), (operation, skip) != AFTER_CHECK[0]);
            }
        }
    }

    #[test]
    fn ci_that_turns_red_or_runs_again_after_land_check_is_waited_for() {
        for kind in KINDS {
            for (operation, skip) in AFTER_CHECK {
                for red in [true, false] {
                    let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
                    let forge = lifting.world.forge.clone();
                    let (lib, head) = (lifting.lib(), lifting.head.clone());
                    let turn = move || {
                        let failed = check("test", Conclusion::Failure);
                        let mut running = check("test", Conclusion::Success);
                        running.state = CheckState::Running;
                        let next = if red {
                            vec![vec![failed]]
                        } else {
                            // Still running at the next `land --check`.
                            let mut later = vec![vec![running]; 4];
                            later.push(vec![check("test", Conclusion::Success)]);
                            later
                        };
                        forge.script_checks(lib, &head, next);
                    };
                    at_call(&lifting.world.forge, operation, skip, Box::new(turn));
                    let lines = lifting.land();
                    let case = format!("{kind:?} {operation} {skip} {red}: {lines:?}");
                    let waited = lifting.log().contains(&format!(" wait: {} ", lifting.pr));
                    assert!(waited, "{case}");
                    if !red {
                        assert_eq!(last(&lines), "merged s1", "{case}");
                        assert_eq!(lifting.merges_at(&lifting.head), 1, "{case}");
                        continue;
                    }
                    let end = format!("red {} ", lifting.pr);
                    assert!(last(&lines).starts_with(&end), "{case}");
                    assert_eq!(lifting.merges_at(&lifting.head), 0);
                    assert_eq!(lifting.notes(), Vec::<String>::new());
                }
            }
        }
    }

    /// What the binding finds changed goes back to the landing: a PR that
    /// owes nothing any more is merged as any other, and a refusal that stays
    /// the same ends in `land --check`'s own line.
    #[test]
    fn a_requirement_that_changed_before_the_lift_is_judged_by_the_landing() {
        for kind in KINDS {
            let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
            let (forge, pr) = (lifting.world.forge.clone(), lifting.pr.clone());
            let approved = move || {
                let mut state = forge.state();
                state.owed.insert(pr.clone(), false);
                state.changes.get_mut(&pr).expect("pr").mergeable = Mergeability::Clean;
            };
            // The binding's own read of the requirement.
            at_call(
                &lifting.world.forge,
                "approval_requirement",
                1,
                Box::new(approved),
            );
            let lines = lifting.land();
            assert_eq!(last(&lines), "merged s1", "{kind:?}: {lines:?}");
            assert_eq!(lifting.merges_at(&lifting.head), 1);
            assert_eq!(lifting.notes(), Vec::<String>::new(), "no lift");

            let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
            let (forge, key) = (
                lifting.world.forge.clone(),
                format!("{}:main", lifting.lib()),
            );
            let keep = move || match forge.state().approval_branches.get_mut(&key) {
                Some(FakeApprovalBranch::GitHub(branch)) => branch.queue = Some(true),
                Some(FakeApprovalBranch::GitLab(branch)) => branch.merge_trains = Some(true),
                None => panic!("no branch"),
            };
            at_call(
                &lifting.world.forge,
                "approval_requirement",
                1,
                Box::new(keep),
            );
            let why = match kind {
                ForgeKind::GitHub => "merge queue required",
                ForgeKind::GitLab => "merge trains",
            };
            let lines = lifting.land();
            assert_eq!(
                last(&lines),
                format!("review-required {} {why}", lifting.pr),
                "{lines:?}"
            );
            assert_eq!(lifting.calls(), [format!("lift {}", lifting.pr)]);
        }
    }

    #[test]
    fn a_revocation_while_the_landing_waits_for_the_lock_is_withdrawn() {
        for behind in [false, true] {
            withdrawn_each(None, behind);
            // Or after the take, before the landing's first read of the PR.
            withdrawn_each(Some("read_change"), behind);
        }
    }

    #[test]
    fn a_revocation_during_land_check_is_caught_by_the_second_read() {
        // `land --check` reads the gating CI; the landing itself has not.
        withdrawn_each(Some("gating_ci"), false);
        // It reads the requirement of a PR behind its base, and no CI.
        withdrawn_each(Some("approval_requirement"), true);
    }

    #[test]
    fn a_revocation_after_the_second_read_is_caught_just_before_the_call() {
        for kind in KINDS {
            let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
            lifting.section();
            lifting.before("merge_lifting_approval", Revoke::Hold);
            let lines = lifting.land();
            assert!(
                last(&lines)
                    .starts_with(&format!("review-required {} lift withdrawn: ", lifting.pr)),
                "{kind:?}: {lines:?}"
            );
            let log = lifting.log();
            assert!(
                log.contains(&format!("note: lift withdrawn {}: ", lifting.pr)),
                "{kind:?}: {log}"
            );
            assert_eq!(lifting.notes(), Vec::<String>::new(), "no note, no merge");
            assert!(
                !lifting
                    .calls()
                    .iter()
                    .any(|call| call.starts_with("merge "))
            );
        }
    }

    #[test]
    fn a_review_of_the_pr_s_own_never_lifts() {
        for kind in KINDS {
            for review in [
                Review::new(ReviewKind::Thread, "unresolved threads"),
                Review::new(ReviewKind::Changes, "changes requested"),
            ] {
                let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
                let why = review.why.clone();
                lifting
                    .world
                    .forge
                    .state()
                    .changes
                    .get_mut(&lifting.pr)
                    .expect("pr")
                    .mergeable = Mergeability::ReviewRequired(review);
                let checked = lifting.watch_check();
                let lines = lifting.land();
                assert_eq!(
                    last(&lines),
                    format!("review-required {} {why}", lifting.pr),
                    "{kind:?}"
                );
                assert!(!checked.load(std::sync::atomic::Ordering::SeqCst));
                assert!(!lifting.lifted());
            }
        }
    }

    /// A step that keeps its commits, its lifted merge squashed by GitLab
    /// anyway, is not landed (rule 11), as the landing's own merge is not.
    #[test]
    fn a_kept_commits_step_s_lifted_merge_squashed_anyway_is_blocked() {
        let lifting = Lifting::new(ForgeKind::GitLab, StepKind::Issue, By::Answer);
        let mut table = lifting.world.run.table().expect("table");
        "commits kept".clone_into(&mut table.get_mut("s1").expect("s1").note);
        lifting.world.run.save_table(&table).expect("table");
        lifting.world.forge.state().merges.insert(
            lifting.pr.clone(),
            [MergeResult::Merged {
                commit: "a1".to_owned(),
                squash_commit: Some("5a".to_owned()),
            }]
            .into(),
        );
        let lines = lifting.land();
        assert_eq!(
            last(&lines),
            format!(
                "blocked {}: GitLab merged it squashed, so its commits' SHAs aren't on its target branch",
                lifting.pr
            ),
            "{lines:?}"
        );
        assert!(lifting.lifted(), "{:?}", lifting.calls());
        let log = lifting.log();
        assert!(log.contains(&format!(" merged: {} ", lifting.pr)), "{log}");
    }

    /// A lifted merge whose answer is lost is found by reading the PR: one
    /// merge, and the lift's own report line.
    #[test]
    fn a_lifted_merge_with_a_lost_answer_is_landed_once() {
        for kind in KINDS {
            let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
            let pr = lifting.pr.clone();
            lifting.world.forge.state().lost_merges.insert(pr.clone());
            let lines = lifting.land();
            assert_eq!(last(&lines), "merged s1", "{lines:?}");
            assert!(lines.iter().any(|line| line.starts_with("approvals\t")));
            let sent = format!("merge {pr} ");
            let calls = lifting.calls();
            assert_eq!(
                calls.iter().filter(|call| call.starts_with(&sent)).count(),
                1
            );
        }
    }

    /// A lifted merge refused for a base that moved owes no approval row: the
    /// landing tries again, under the lift's cap.
    #[test]
    fn a_lifted_merge_refused_once_is_tried_again() {
        for kind in KINDS {
            let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
            let refused = MergeResult::Refused("Base branch was modified.".to_owned());
            let pr = lifting.pr.clone();
            let mut state = lifting.world.forge.state();
            state.merges.insert(pr.clone(), [refused].into());
            drop(state);
            let lines = lifting.land();
            merged_by_lift(&lifting, &lines);
            let lift = format!("lift {pr}");
            let calls = lifting.calls();
            assert_eq!(calls.iter().filter(|call| **call == lift).count(), 2);
        }
    }

    /// A lifted GitLab merge the token has no right to make ends on that
    /// failure, not on an approval row, the settings restored.
    #[test]
    fn a_denied_lifted_merge_is_blocked_on_its_failure() {
        let lifting = Lifting::new(ForgeKind::GitLab, StepKind::Issue, By::Answer);
        lifting
            .world
            .forge
            .state()
            .denied
            .insert("merge".to_owned());
        let lines = lifting.land();
        assert_eq!(
            last(&lines),
            "blocked the merge call failed: denied: merge",
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("approvals\trestored\trule r\t")),
            "{lines:?}"
        );
        let dir = lifting.world.run.step_dir("s1").expect("dir");
        assert!(!dir.join("merge-sent.tsv").exists());
    }

    /// A skill step's PR, its head a PR state under protocol 2, is never
    /// lifted, even with the operator's answer.
    #[test]
    fn a_skill_step_s_pr_never_lifts() {
        for kind in KINDS {
            let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
            let mut table = lifting.world.run.table().expect("table");
            let step = table.get_mut("s1").expect("s1");
            step.kind = StepKind::Skill;
            step.head = vec!["open".to_owned()];
            lifting.world.run.save_table(&table).expect("table");
            let lines = lifting.land();
            assert!(!lifting.lifted(), "{kind:?}: {lines:?}");
            assert_ne!(last(&lines), "merged s1", "{kind:?}");
            assert!(
                !lifting.log().contains("lift none"),
                "no lift is considered"
            );
        }
    }

    /// A chore and a person step never lift.
    #[test]
    fn chore_and_person_steps_never_lift_a_reformat_step_does() {
        for kind in KINDS {
            for step_kind in [StepKind::Chore, StepKind::Person] {
                let lifting = Lifting::new(kind, step_kind, By::Answer);
                let lines = lifting.land();
                assert_eq!(
                    last(&lines),
                    format!("review-required {} notapproved", lifting.pr),
                    "{kind:?} {step_kind:?}: {lines:?}"
                );
                assert!(!lifting.lifted());
                assert!(
                    !lifting.log().contains("lift none"),
                    "no lift is considered"
                );
            }
            let lifting = Lifting::new(kind, StepKind::Reformat, By::Answer);
            lifting.recheck();
            let lines = lifting.land();
            merged_by_lift(&lifting, &lines);
        }
    }

    #[test]
    fn a_moved_head_is_honoured_when_it_makes_the_same_change_or_carries() {
        for kind in KINDS {
            for by in [By::Answer, By::Grant] {
                // A forge rebase: the head moved, the change did not.
                let (lifted, head) = (sha('a'), sha('b'));
                let lifting = Lifting::at(kind, StepKind::Issue, by, &head, &lifted);
                let mut state = lifting.world.forge.state();
                state.trees.insert(lifted.clone(), "new".into());
                state.trees.insert(head.clone(), "new".into());
                drop(state);
                let lines = lifting.land();
                merged_by_lift(&lifting, &lines);

                // A conflict round's head: honoured only as lift-carry says.
                for carried in [true, false] {
                    let lifting = Lifting::at(kind, StepKind::Issue, by, &head, &lifted);
                    let mut state = lifting.world.forge.state();
                    state.trees.insert(lifted.clone(), "new".into());
                    state.trees.insert(head.clone(), "other".into());
                    drop(state);
                    let verdict = if carried {
                        "carried".to_owned()
                    } else {
                        "not carried: commit 1 changed".to_owned()
                    };
                    let record = lifting
                        .world
                        .run
                        .step_dir("s1")
                        .expect("dir")
                        .join("carry-1.txt");
                    fs::write(
                        &record,
                        format!("carry {} {lifted} {head}: {verdict}\n", lifting.pr),
                    )
                    .expect("carry");
                    let lines = lifting.land();
                    if carried {
                        merged_by_lift(&lifting, &lines);
                    } else {
                        assert_eq!(
                            last(&lines),
                            format!(
                                "review-required {} lift not carried: {}",
                                lifting.pr,
                                record.display()
                            ),
                            "{kind:?}: {lines:?}"
                        );
                        assert!(!lifting.lifted());
                    }
                }
            }
        }
    }

    #[test]
    fn a_conflict_round_s_head_with_no_carry_record_runs_lift_carry() {
        use super::super::lift_carry::lift_carry_tests::{git, merge_main, repos};
        for kind in KINDS {
            let repos = repos();
            let to = merge_main(&repos.work);
            let lifting = Lifting::at(kind, StepKind::Issue, By::Answer, &to, &repos.from);
            let served = repos.served.display().to_string();
            let head_ref = match kind {
                ForgeKind::GitHub => "refs/pull/7/head",
                ForgeKind::GitLab => "refs/merge-requests/7/head",
            };
            git(
                &repos.work,
                &["push", "-q", "-f", &served, "main:refs/heads/main"],
            );
            git(
                &repos.work,
                &["push", "-q", "-f", &served, &format!("{to}:{head_ref}")],
            );
            let mut state = lifting.world.forge.state();
            state
                .settings
                .get_mut(lifting.lib())
                .expect("project")
                .clone_url = served;
            state.trees.insert(repos.from.clone(), "new".into());
            state.trees.insert(to.clone(), "other".into());
            drop(state);
            let lines = lifting.land();
            merged_by_lift(&lifting, &lines);
            let record = fs::read_to_string(
                lifting
                    .world
                    .run
                    .step_dir("s1")
                    .expect("dir")
                    .join("carry-1.txt"),
            )
            .expect("carry record");
            assert!(
                record.starts_with(&format!(
                    "carry {} {} {to}: carried\n",
                    lifting.pr, repos.from
                )),
                "{kind:?}: {record}"
            );
        }
    }

    /// The count file of PR 7's lifts in the GitLab project.
    fn count_file(lifting: &Lifting) -> PathBuf {
        lifting
            .world
            .scratch()
            .join("home/.local/state/larch-implement-epic-approvals/forge.test_42_7.lifts")
    }

    #[test]
    fn gitlab_refuses_a_fourth_lift_reports_the_window_and_ends_left_lifted() {
        let kind = ForgeKind::GitLab;
        let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
        let count = count_file(&lifting);
        fs::create_dir_all(count.parent().expect("dir")).expect("state dir");
        let line = format!("20261217T000000Z\t{}\t1\n", lifting.head);
        fs::write(&count, line.repeat(3)).expect("count");
        let lines = lifting.land();
        assert_eq!(
            last(&lines),
            format!(
                "review-required {} the lifts-per-PR cap (3) is used",
                lifting.pr
            ),
            "{lines:?}"
        );

        let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
        let clock = lifting.world.forge.state().lift_env.clock.clone();
        let now = clock.load(std::sync::atomic::Ordering::SeqCst);
        lifting
            .world
            .forge
            .state()
            .lift_projects
            .get_mut("g/lib")
            .expect("project")
            .merged_at
            .insert(16, now);
        let lines = lifting.land();
        merged_by_lift(&lifting, &lines);
        assert!(
            lines.contains(&"approvals\tmerged in the window\t!16".to_owned()),
            "{lines:?}"
        );
        let output = format!("{}\n", lines.join("\n"));
        let recorded = block_on(record_landing(
            lifting.world.dyn_forge(),
            &lifting.world.run,
            "s1",
            &output,
        ))
        .expect("record");
        assert!(
            recorded.contains(&"approvals\tmerged in the window\t!16".to_owned()),
            "{recorded:?}"
        );

        // The lift's write passes; the restore's write is refused.
        let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
        let mut state = lifting.world.forge.state();
        state.pass_first.insert("write_approval".to_owned(), 1);
        state.fail_times.insert("write_approval".to_owned(), 1);
        drop(state);
        let lines = lifting.land();
        assert!(
            last(&lines).starts_with(&format!(
                "blocked left-lifted {}: rule r 0 set `rule r` back to 1; issue ",
                lifting.pr
            )),
            "{lines:?}"
        );
        assert!(!last(&lines).ends_with("issue not filed"), "{lines:?}");
        assert!(
            lifting
                .log()
                .contains("note: approvals: left lifted|rule r|0|set `rule r` back to 1"),
            "{}",
            lifting.log()
        );
    }

    #[test]
    fn github_refuses_a_required_queue_and_a_token_with_no_bypass_right() {
        let kind = ForgeKind::GitHub;
        let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
        if let Some(FakeApprovalBranch::GitHub(branch)) = lifting
            .world
            .forge
            .state()
            .approval_branches
            .get_mut("a/lib:main")
        {
            branch.queue = Some(true);
        }
        let lines = lifting.land();
        assert_eq!(
            last(&lines),
            format!("review-required {} merge queue required", lifting.pr),
            "{lines:?}"
        );
        assert!(!lifting.lifted());

        let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
        lifting
            .world
            .forge
            .state()
            .tiers
            .entry("a/lib".to_owned())
            .or_default()
            .insert(run_account().login, AccessTier::Write);
        let lines = lifting.land();
        assert!(
            last(&lines).starts_with(&format!("review-required {} no bypass right", lifting.pr)),
            "{lines:?}"
        );
        assert!(!lifting.lifted());
    }

    #[test]
    fn protocol_one_waits_for_the_approval_and_lifts_nothing() {
        for kind in KINDS {
            let lifting = Lifting::new(kind, StepKind::Issue, By::Answer);
            let table = lifting.world.run.table().expect("table");
            lifting
                .world
                .run
                .write("protocol", "1\n")
                .expect("protocol");
            lifting.world.run.save_table(&table).expect("table");
            let checked = lifting.watch_check();
            let lines = lifting.land();
            assert_eq!(
                last(&lines),
                format!("review-required {} notapproved", lifting.pr),
                "{kind:?}: {lines:?}"
            );
            assert!(!lifting.lifted());
            assert!(!checked.load(std::sync::atomic::Ordering::SeqCst));
            assert!(!lines.iter().any(|line| line.starts_with("approvals")));
            assert!(!lifting.log().contains("lift none"));
        }
    }
}
