//! What lands under protocol 3 (#9557), on both fake forges: each route by its
//! evidence, the same head without it, and what a block tells the owner. The
//! routes of the judge and the discussion are tested where the rule is, in
//! `review_engine/gate_tests.rs`.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod evidence_gate_tests {
    use super::super::{
        FakeWorkspace, World, block_on, check,
        land_check::land_check_tests::may_lift,
        lifts_landing::lifts_landing_tests::{By, Lifting},
        names,
        phases::phases_tests,
    };
    use crate::{
        implement_epic_commands::{
            Outcome, ReviewedArgs, Run, StepOnlyArgs,
            binding::Pace,
            evidence_gate::{
                Commits, TEST_COMMITS, TEST_DEMANDS, When, failures, fetched, left_lost,
                target_lost,
            },
            land_check::land_check,
            landing::{MERGE_SENT, land, land_given, proven_landed, record_landing},
            landing_left::reconciled,
            lasting,
            ledger::{RUN_TSV, read_pairs},
            outcomes::OUTCOME,
            own_merge,
            programs::{programs, set_test_programs},
            remainders::publish,
            review_cli::ReviewClone,
            reviewing::reviewed,
            session_requests, steps,
        },
        review_engine_commands::{
            child_rounds::{self, Child, folder, keep_claims},
            child_rounds_tests::review_engine_child_rounds_tests::{keep_round, what_is_left},
            confirming::keep_confirmed,
            driving::save,
        },
    };
    use larch_core::{
        checked_run::{CHECK_SCHEMA_VERSION, CheckEnd, Verdict as Failure},
        implement_epic::{
            advance::HEADINGS,
            ci::{Check, CheckState, Conclusion},
            forge::{
                self, ChangeState, DefaultCi, ForgeKind, MergeResult, Mergeability, ReviewKind,
                RunForge,
            },
            handback::{remainder::LEFT_TSV, short},
            identity::{ObjectSource, Target},
            landing::{SentAs, SentMerge},
            requests::{Cause as HandedFor, Request},
            table::{Review, StateTable, Step, StepKind, StepState},
            unreviewed,
        },
        review_engine::{
            call::{CallId, Duty},
            checked::{Checked, Verdict},
            claims::{Inventory, Sorting},
            confirmed::{Confirmed, Demands, LeftToCi, Opinion},
            fixed::{Fixed, FixedChange},
            landing::{Accounted, Landing},
            left::{Cause, Change, Touched},
            record::{RecordRef, read, write},
            repairs::{Due, Push, answered},
            rounds::Next,
            subject::{Assignment, Commit, Digest, Party, Place, Revision, Severity, Unit},
        },
    };
    use larch_test_support::{
        CallHook, FakeApprovalBranch, FakePipeline, FakeRunForge, RecordedGit, RunFolder, git,
    };
    use std::{
        collections::BTreeMap,
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
        slice,
        sync::{Arc, Mutex, atomic::Ordering},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const JOB: &str = "test";

    /// A head for each letter.
    pub fn sha(letter: char) -> String {
        if letter.is_ascii_hexdigit() {
            letter.to_string().repeat(40)
        } else {
            format!("{:040x}", u32::from(letter))
        }
    }

    /// The repository demands `make lint` in each of these directories, and it failed there
    /// at the commit beside it.
    pub fn lint_fails(dir: &Path, runs: &[(&str, &str)]) {
        let words = ["make", "lint"];
        let of = |(directory, _): &(&str, &str)| serde_json::json!({"rule": "AGENTS.md:1", "words": words, "directory": directory});
        let checks: Vec<_> = runs.iter().map(of).collect();
        let list = serde_json::json!({"read": ["AGENTS.md"], "checks": checks});
        fs::write(dir.join("demanded.json"), list.to_string()).expect("list");
        for (number, (directory, head)) in (1..).zip(runs) {
            let mut record = serde_json::json!({
                "schema_version": CHECK_SCHEMA_VERSION,
                "command": words,
                "repo_root": "/clone",
                "working_directory": "/clone",
                "head": head,
                "started_at": 1,
                "subject": {"tree": "t", "directory": directory, "tools": "now"},
            });
            let place = dir.join(format!("checks/{number}"));
            fs::create_dir_all(&place).expect("record");
            fs::write(place.join("start.json"), record.to_string()).expect("start");
            let ended = serde_json::json!({
                "seconds": 1, "end": CheckEnd::Exited(1), "verdict": Failure::Failed,
                "why": "", "exit": 1, "log_complete": true, "stdout_bytes": 0,
                "stderr_bytes": 0, "warnings": 0, "held": true, "vouchable": false,
            });
            let fields = record.as_object_mut().expect("fields");
            fields.extend(ended.as_object().expect("fields").clone());
            fs::write(place.join("result.json"), record.to_string()).expect("result");
        }
        fs::write(dir.join("checks/lock"), "").expect("lock");
    }

    fn commit(digit: char) -> Commit {
        Commit::new(&sha(digit)).expect("commit")
    }

    /// What a test's commits hold: the change of each head, and the commits that
    /// one conflicts with.
    #[derive(Clone, Default)]
    pub struct Fake(Arc<Mutex<Held>>);

    #[derive(Default)]
    struct Held {
        trees: BTreeMap<String, String>,
        conflicts: BTreeMap<String, String>,
        /// The commits that came with a head, before it.
        below: BTreeMap<String, String>,
        /// What the commits were asked for with.
        targets: Vec<Target>,
    }

    impl Fake {
        fn tree(&self, head: &str) -> Option<String> {
            self.0.lock().expect("held").trees.get(head).cloned()
        }
    }

    impl Commits for Fake {
        fn touched(&self, before: &Revision, now: &Revision) -> Result<Option<Touched>, String> {
            let of = |it: &Revision| self.tree(it.head.as_str());
            let paths = of(now).ok_or("no such commit")?;
            let same = of(before).as_ref() == Some(&paths);
            Ok((before.head != now.head).then(|| Touched {
                change: Change {
                    pr: now.of.clone(),
                    from: before.head.clone(),
                    to: now.head.clone(),
                    digest: Digest::of(&paths),
                },
                paths: (!same).then_some(paths).into_iter().collect(),
                equivalent: same,
            }))
        }

        fn holds(&self, commit: &str) -> bool {
            ['0', '7', '9'].map(sha).contains(&commit.to_owned()) || self.tree(commit).is_some()
        }

        fn revision(&self, pr: &str, head: &str) -> Result<Revision, String> {
            Ok(Revision {
                of: pr.to_owned(),
                base: commit('9'),
                head: Commit::new(head)?,
            })
        }

        fn stands_on(&self, base: &str, _: &str, _: &[&str]) -> Result<bool, String> {
            Ok(base == sha('0') || base == sha('9'))
        }

        fn made(&self, _: &str, now: &Revision) -> Result<Vec<String>, String> {
            let head = now.head.to_string();
            let below = self.0.lock().expect("held").below.get(&head).cloned();
            Ok(below.into_iter().chain([head]).collect())
        }

        fn same(&self, before: &str, head: &str) -> Result<bool, String> {
            Ok(self.tree(before) == self.tree(head))
        }

        fn conflict(&self, head: &str, with: Option<&str>) -> Result<Option<String>, String> {
            let found = self.0.lock().expect("held").conflicts.get(head).cloned();
            Ok(found.filter(|it| with.is_none_or(|with| with == it)))
        }
    }

    fn place(epic: &str, step: &str, round: u8) -> Place {
        Place {
            subject: epic.to_owned(),
            unit: Unit::Child {
                step: step.to_owned(),
            },
            round,
        }
    }

    fn call(place: Place, duty: Duty, reviewer: &str) -> CallId {
        CallId {
            place,
            reviewer: Party::new(reviewer).expect("party"),
            stands_for: None,
            assignment: Assignment::whole(),
            duty,
            part: 1,
            attempt: 1,
        }
    }

    /// Protocol 3's first round of `step` read each of `prs` at its head and
    /// found nothing.
    pub fn reviewed_clean(world: &World, step: &str, prs: &[(&str, &str)]) {
        phases_tests::larch_runs(3);
        fs::write(world.run.path("protocol"), "3\n").expect("protocol");
        let claims = clean(&place(&world.run.epic(), step, 1), prs);
        let dir = world.run.step_dir(step).expect("dir");
        keep_claims(&dir, &claims).expect("claims");
        given(world, step, &claims);
    }

    /// The round was given the PRs of `claims` as the forge has them now.
    fn given(world: &World, step: &str, claims: &Inventory) {
        let change = |revision: &Revision| {
            let change = world.forge.state().changes[&revision.of].clone();
            FixedChange {
                description: FixedChange::described(&change.title, &change.description),
                project: change.project.clone(),
                source: change.project,
                branch: change.branch,
                target: change.base,
                pr: Some(revision.of.clone()),
                revision: revision.clone(),
            }
        };
        let fixed = Fixed {
            place: claims.place.clone(),
            changes: claims.revisions.iter().map(change).collect(),
            texts: Vec::new(),
            rules: Vec::new(),
            division: larch_core::review_engine::division::Division::default(),
        };
        let dir = world.run.step_dir(step).expect("dir");
        save(&folder(&dir, 1), "inputs.json", &fixed).expect("inputs");
    }

    /// The claims of a round that read `prs` and found nothing.
    fn clean(place: &Place, prs: &[(&str, &str)]) -> Inventory {
        Inventory {
            revisions: (prs.iter())
                .map(|(pr, head)| Revision {
                    of: (*pr).to_owned(),
                    base: commit('0'),
                    head: Commit::new(head).expect("commit"),
                })
                .collect(),
            answered: ["child-generic", "child-proposer"]
                .map(|by| call(place.clone(), Duty::Search, by))
                .to_vec(),
            place: place.clone(),
            coverage: Vec::new(),
            claims: Vec::new(),
            known: Vec::new(),
            sorting: Sorting::Ended {
                calls: Vec::new(),
                groups: Vec::new(),
            },
        }
    }

    fn published(world: &World, step: &str, pr: &str) {
        let dir = world.run.step_dir(step).expect("dir");
        let child = Child::load(&dir, &place(&world.run.epic(), step, 1)).expect("loaded");
        let left = what_is_left(&child).expect("the review ended");
        let forge: &dyn RunForge = &*world.forge;
        block_on(publish(forge, &world.run, (step, pr), &left))
            .map(drop)
            .expect("published");
    }

    /// The step's PR is reviewed at `head` under protocol 3, and by nothing of
    /// protocol 2.
    pub fn under_protocol_three(world: &World, step: &str, pr: &str, head: &str) {
        let dir = world.run.step_dir(step).expect("dir");
        fs::remove_dir_all(&dir).expect("removed");
        fs::create_dir_all(&dir).expect("folder");
        reviewed_clean(world, step, &[(pr, head)]);
        published(world, step, pr);
        stands_on(world, pr, '0');
    }

    /// The loop of `run` keeps in larch's own folder what outlasts it.
    pub fn outlasts(run: &Run) {
        let file = run.dir.join(RUN_TSV);
        let named = read_pairs(&file).get("loop").map(PathBuf::from);
        let dir = named.filter(|it| it.is_dir()).unwrap_or_else(|| {
            let dir = run.dir.with_file_name("its-loop");
            fs::create_dir_all(&dir).expect("a loop");
            let text = fs::read_to_string(&file).unwrap_or_default();
            fs::write(&file, format!("{text}loop\t{}\n", dir.display())).expect("the run");
            dir
        });
        lasting::begin(&dir, &run.dir.display().to_string()).expect("a place");
        assert!(lasting::of(run).is_some_and(|it| it.is_dir()));
    }

    /// The PR left its target at `base`, as the forge has it.
    fn stands_on(world: &World, pr: &str, base: char) {
        left_at(&world.forge, pr, base);
    }

    fn left_at(forge: &FakeRunForge, pr: &str, base: char) {
        let mut state = forge.state();
        let change = state.changes.get_mut(pr).expect("pr");
        change.merge_base = Some(sha(base));
        change.base_commit = Some(sha('9'));
        // Also once the PR has another head.
        let (project, head) = (change.project.clone(), change.head.clone());
        for target in [change.base.clone(), sha('9')] {
            let pair = format!("{project}:{target}:{head}");
            state.merge_bases.insert(pair, sha(base));
        }
    }

    fn due(cause: Cause) -> Due {
        Due {
            cause,
            severity: Severity::Blocking,
            failure: "it fails".to_owned(),
            required: "it passes".to_owned(),
            cases: Vec::new(),
            proof: "it runs".to_owned(),
            evidence: Vec::new(),
        }
    }

    /// A step of protocol 3 whose one PR was reviewed at `a`.
    pub struct Reviewed {
        pub world: World,
        project: String,
        pub pr: String,
        epic: String,
        fake: Fake,
    }

    impl Reviewed {
        pub fn new(kind: ForgeKind) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
            let project = format!("{}-evidence", n.lib);
            let pr = format!("{project}{}7", n.change);
            world.forge.add_project(&project);
            world.forge.add_change(&pr, "feature", &sha('a'));
            let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{project}#2")));
            step.state = StepState::Review;
            step.mr = vec![pr.clone()];
            step.head = vec![sha('a')];
            let table = StateTable::new(vec![step]);
            world.run.save_table(&table).expect("table");
            let fake = Fake::default();
            let own = fake.clone();
            TEST_COMMITS.set(Some(Arc::new(move |source| {
                own.0
                    .lock()
                    .expect("held")
                    .targets
                    .push(source.target.clone());
                Ok(Box::new(own.clone()) as Box<dyn Commits>)
            })));
            let it = Self {
                world,
                project,
                pr,
                epic: n.epic.to_owned(),
                fake,
            };
            it.commit('a', "src/a.rs");
            stands_on(&it.world, &it.pr, '0');
            reviewed_clean(&it.world, "s1", &[(&it.pr, &sha('a'))]);
            it
        }

        fn dir(&self) -> PathBuf {
            self.world.run.step_dir("s1").expect("dir")
        }

        fn place(&self, round: u8) -> Place {
            place(&self.epic, "s1", round)
        }

        fn at(&self, head: char) -> Vec<Revision> {
            vec![Revision {
                of: self.pr.clone(),
                base: commit('0'),
                head: commit(head),
            }]
        }

        /// A commit whose PR changes `tree`, with green CI.
        pub fn commit(&self, head: char, tree: &str) {
            let mut commits = self.fake.0.lock().expect("held");
            commits.trees.insert(sha(head), tree.to_owned());
            drop(commits);
            let mut state = self.world.forge.state();
            state.trees.insert(sha(head), tree.to_owned());
            let ci = format!("{}:{}:.gitlab-ci.yml", self.project, sha(head));
            state.contents.insert(ci, b"test: {}".to_vec());
            drop(state);
            self.ci(head, Conclusion::Success);
        }

        pub fn ci(&self, head: char, end: Conclusion) {
            let checks = vec![vec![check(JOB, end)]];
            let forge = &self.world.forge;
            forge.script_checks(&self.project, &sha(head), checks);
        }

        /// The PR and the step are at `head` now.
        pub fn moved(&self, head: char) {
            let mut state = self.world.forge.state();
            state.changes.get_mut(&self.pr).expect("pr").head = sha(head);
            drop(state);
            let mut table = self.world.run.table().expect("table");
            table.get_mut("s1").expect("s1").head = vec![sha(head)];
            self.world.run.save_table(&table).expect("table");
        }

        pub fn state(&self, state: StepState) {
            let mut table = self.world.run.table().expect("table");
            table.get_mut("s1").expect("s1").state = state;
            self.world.run.save_table(&table).expect("table");
        }

        /// Larch read CI red at `head`, in the red round `round`.
        pub fn red(&self, round: u32, head: char) {
            let record = serde_json::json!({
                "version": 1, "round": round, "subject": self.pr, "head": sha(head),
                "url": "", "first_read": 0, "end": "all", "repeats": [], "running": [],
                "unchecked": [], "repair": null,
                "jobs": [{
                    "id": "1", "name": JOB, "url": "", "faults": [], "unread": [],
                    "read": true, "stopped": false, "before": null,
                    "steps": {"failed": [], "unrun": []},
                }],
            });
            let file = self.dir().join(format!("red-{round}.json"));
            fs::write(file, record.to_string()).expect("red round");
        }

        fn child(&self) -> Child {
            Child::load(&self.dir(), &self.place(1)).expect("loaded")
        }

        /// Answer `cause` as repaired by a push to `head`, `number` its own in the
        /// round, as the author's records have it.
        pub fn repair(&self, number: usize, head: char, cause: Cause) {
            let child = self.child();
            let due = due(cause);
            let next = child.history(|history| history.next(std::slice::from_ref(&due)));
            let Ok(Next::Repair { round, due }) = next else {
                panic!("{next:?}");
            };
            let before = child.history(|history| history.revisions().map(<[Revision]>::to_vec));
            let (before, now) = (before.expect("revisions"), self.at(head));
            let mut text = String::new();
            for due in &due {
                let _ = write!(
                    text,
                    "## {}. fixed in {}\nchange: it waits\nfailed: run crash: it fails\ncase 1: test cut: refused\nnearby: none: no other\nrecovery: none: it writes nothing\nelsewhere: no other\n",
                    due.cause, now[0].head
                );
            }
            let answers = answered((&self.place(round), &now), &due, &text, &|_| true);
            let changed = self.fake.touched(&before[0], &now[0]).expect("a change");
            let push = Push {
                repairs: answers.expect("answers"),
                changes: changed.into_iter().collect(),
                seen: Vec::new(),
            };
            let name = format!("repairs-{number}.json");
            save(&folder(&self.dir(), round), &name, &push).expect("kept");
        }

        /// The last repairs are checked, and done.
        pub fn checked(&self) {
            let child = self.child();
            let (round, repairs) = child.history(|history| {
                let last = history.rounds.last().expect("a round");
                let repairs = last.repairs.last().expect("repairs").repairs.clone();
                (
                    u8::try_from(history.rounds.len()).expect("few") + 1,
                    repairs,
                )
            });
            let read = serde_json::json!({&self.pr: Digest::of("what it says")});
            let file = folder(&self.dir(), round - 1).join("descriptions.json");
            fs::write(file, read.to_string()).expect("what it read");
            let checked = Checked {
                call: call(self.place(round), Duty::Check, "child-generic"),
                repairs: RecordRef::of(&repairs, &write(&repairs).expect("written")),
                revisions: repairs.revisions.clone(),
                verdicts: (repairs.due.iter())
                    .map(|due| Verdict {
                        cause: due.cause.clone(),
                        done: true,
                        why: "the test shows it".to_owned(),
                        cases: Vec::new(),
                    })
                    .collect(),
                raised: Vec::new(),
                dispute: None,
            };
            keep_round(&self.dir(), &checked);
        }

        /// Two repairs of red CI, each checked: the last round ends at `c`.
        fn third(&self) {
            for (round, (from, head)) in (1..).zip([('a', 'b'), ('b', 'c')]) {
                self.commit(head, &format!("src/{head}.rs"));
                self.red(round, from);
                self.repair(1, head, Cause::Job(JOB.to_owned()));
                self.checked();
                self.moved(head);
            }
        }

        pub fn publish(&self) {
            published(&self.world, "s1", &self.pr);
        }

        pub fn gate(&self, head: char) -> Result<Outcome, String> {
            reviewed(&ReviewedArgs {
                run: self.world.run.dir.clone(),
                step: "s1".to_owned(),
                prs: vec![self.pr.clone()],
                heads: vec![sha(head)],
                merged: Vec::new(),
                fetch: true,
            })
        }

        #[track_caller]
        fn passes(&self, head: char) {
            let outcome = self.gate(head).expect("judged");
            assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
        }

        #[track_caller]
        fn blocks(&self, head: char, parts: &[&str]) {
            let outcome = self.gate(head).expect("judged");
            assert_eq!(outcome.code, 4, "{:?}", outcome.lines);
            for part in parts {
                assert!(outcome.lines[0].contains(part), "{part}: {outcome:?}");
            }
        }

        pub fn land(&self) -> String {
            self.landing().pop().expect("a line")
        }

        fn landing(&self) -> Vec<String> {
            let (forge, run) = (self.world.dyn_forge(), &self.world.run);
            let workspace = FakeWorkspace::default();
            let lines = block_on(land(forge, &self.world.pace, run, &workspace, "s1"));
            lines.expect("landing")
        }

        fn evidence(&self) -> Landing {
            let name = "review-landing.json";
            let text = fs::read_to_string(self.dir().join(name)).expect("evidence");
            let round = u8::try_from(self.child().history(|it| it.rounds.len())).expect("few");
            read(name, Some(&text), &self.place(round))
                .expect("a record")
                .expect("it is there")
        }

        /// The files that the owner's next request names.
        fn owed(&self) -> Vec<String> {
            let mut texts = Vec::new();
            for entry in fs::read_dir(self.dir()).expect("folder") {
                let path = entry.expect("entry").path();
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                if name.starts_with("not-accounted-") {
                    texts.push(fs::read_to_string(&path).expect("text"));
                }
            }
            assert_eq!(self.dir().join("owed-1.json").exists(), !texts.is_empty());
            texts
        }
    }

    /// Acceptance 1 and 8: a review without a claim, CI green before it or after.
    #[test]
    fn a_clean_review_lands_and_nothing_lands_without_it() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.blocks('a', &["what the review left isn't on record"]);
            step.publish();
            step.passes('a');
            let evidence = step.evidence();
            assert_eq!(evidence.prs[0].lands, commit('a'));
            assert_eq!(evidence.prs[0].since, []);

            // Acceptance 5: comments that can't be read are no evidence.
            let failing = &step.world.forge;
            failing.state().failing.insert("comments".to_owned());
            assert!(step.gate('a').is_err());
            step.state(StepState::Agreed);
            assert!(step.land().starts_with("blocked its review unread"));
            failing.state().failing.remove("comments");

            // Missing or red CI on the head that lands.
            step.ci('a', Conclusion::Failure);
            let red = step.land();
            assert!(red.starts_with("red "), "{red}");
            step.ci('a', Conclusion::Success);
            assert_eq!(step.land(), "merged s1");

            // The same head without its review, and with a damaged one.
            let claims = folder(&step.dir(), 1).join("claims.json");
            let text = fs::read_to_string(&claims).expect("claims");
            fs::write(&claims, &text[..text.len() / 2]).expect("cut");
            step.blocks('a', &["claims.json"]);
            fs::remove_file(&claims).expect("removed");
            step.blocks('a', &["nobody has reviewed it"]);
        }
    }

    /// A review stands for the branch that the PR was to go to (#9552).
    #[test]
    fn a_pr_sent_elsewhere_lands_on_no_review() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.publish();
            step.passes('a');
            let mut state = step.world.forge.state();
            state.changes.get_mut(&step.pr).expect("pr").base = "old".to_owned();
            drop(state);
            step.blocks('a', &["it goes to `old`"]);
            // Without the round's inputs nothing shows where it was to go.
            fs::remove_file(folder(&step.dir(), 1).join("inputs.json")).expect("removed");
            step.blocks('a', &["which branch it was reviewed for"]);
            step.state(StepState::Agreed);
            let landed = step.land();
            assert!(landed.starts_with("blocked "), "{landed}");
        }
    }

    /// Acceptance 2, 3 and 8: a red head after the review is repaired, and the
    /// repair is checked while a round is left.
    #[test]
    fn a_repair_after_the_review_is_checked_while_a_round_is_left() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.commit('b', "src/b.rs");
            step.moved('b');
            // The push is told of first: nothing goes on record behind it.
            step.blocks('b', &["src/b.rs", "take it back"]);
            step.moved('a');
            step.publish();
            step.moved('b');
            // Nothing failed, so the push is nothing's repair.
            step.blocks('b', &["src/b.rs", "take it back"]);
            step.red(1, 'a');
            step.blocks('b', &["src/b.rs", "the red CI (test)", "round 2 checks it"]);
            step.repair(1, 'b', Cause::Job(JOB.to_owned()));
            step.blocks('b', &["the check of round 2 is due"]);
            step.checked();
            step.blocks('b', &["what the review left isn't on record"]);
            step.publish();
            step.passes('b');
            assert_eq!(step.evidence().prs[0].reviewed, commit('b'));
            step.blocks('a', &["nothing accounts for the change"]);
            step.state(StepState::Agreed);
            assert_eq!(step.land(), "merged s1");

            // So is a conflict.
            let step = Reviewed::new(kind);
            step.publish();
            let mut held = step.fake.0.lock().expect("held");
            held.conflicts.insert(sha('a'), sha('9'));
            drop(held);
            step.commit('b', "src/b.rs");
            step.moved('b');
            step.blocks(
                'b',
                &[&format!("the conflict with {}", sha('9')), "round 2"],
            );
        }
    }

    /// Acceptance 1, 2, 3 and 8: after the last round a repair lands by its
    /// record alone, and only of what failed there.
    #[test]
    fn a_last_repair_lands_by_its_record() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.third();
            step.publish();
            step.passes('c');
            step.commit('d', "src/d.rs");
            step.ci('c', Conclusion::Failure);
            step.moved('d');
            step.blocks('d', &["src/d.rs", "take it back"]);

            // The author calls it a repair of a job that larch never saw fail.
            step.repair(1, 'd', Cause::Job("lint".to_owned()));
            step.publish();
            step.blocks('d', &["no record of job lint", "src/d.rs"]);
            let kept = folder(&step.dir(), 3).join("repairs-1.json");
            fs::remove_file(&kept).expect("removed");
            step.moved('c');
            step.publish();
            step.moved('d');

            step.red(3, 'c');
            step.blocks('d', &["the red CI (test)", "no round is left"]);
            step.repair(1, 'd', Cause::Job(JOB.to_owned()));
            step.blocks('d', &["what the review left isn't on record"]);
            step.publish();
            step.passes('d');
            let since = &step.evidence().prs[0].since;
            assert_eq!(since[0].by, Accounted::LastRepair);

            // Another push behind it, and a record that isn't what was pushed.
            step.commit('e', "src/e.rs");
            step.blocks('e', &["src/e.rs", "take it back"]);
            let mut held = step.fake.0.lock().expect("held");
            held.trees.insert(sha('d'), "src/other.rs".to_owned());
            drop(held);
            step.blocks('d', &["isn't what it changed"]);
            step.commit('d', "src/d.rs");
            fs::remove_file(step.dir().join("red-3.json")).expect("removed");
            step.blocks('d', &["no record of job test"]);
            step.red(3, 'c');

            // Acceptance 4: the same change on a newer target.
            step.commit('f', "src/d.rs");
            step.moved('f');
            step.passes('f');
            let since = step.evidence().prs[0].since.clone();
            assert_eq!(since[1].by, Accounted::Equivalent { onto: commit('9') });
            assert_eq!(since[1].change.to, commit('f'));
            step.state(StepState::Agreed);
            step.ci('f', Conclusion::Failure);
            assert!(step.land().starts_with("red "));
            step.ci('f', Conclusion::Success);
            assert_eq!(step.land(), "merged s1");
        }
    }

    /// The record of a last repair lands nothing that came before or after the commit which
    /// its answer names. A further commit is named in `change`.
    #[test]
    fn a_last_repair_lands_what_it_names() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.third();
            step.red(3, 'c');
            step.commit('d', "src/d.rs");
            step.commit('e', "src/e.rs");
            step.moved('e');
            step.repair(1, 'e', Cause::Job(JOB.to_owned()));
            step.publish();
            step.passes('e');
            let file = folder(&step.dir(), 3).join("repairs-1.json");
            let text = fs::read_to_string(&file).expect("the push");
            let whole = format!("\"commit\": \"{}\"", sha('e'));
            assert!(text.contains(&whole), "{text}");
            let text = text.replace(&whole, &format!("\"commit\": \"{}\"", sha('d')));
            fs::write(&file, &text).expect("written");
            step.publish();
            step.blocks('e', &["no answer names", &sha('e')]);
            let both = format!("it waits, in the other PR by {}", sha('e'));
            let text = text.replace("it waits", &both);
            fs::write(&file, &text).expect("written");
            step.publish();
            step.passes('e');
            let mut held = step.fake.0.lock().expect("held");
            held.below.insert(sha('e'), sha('f'));
            drop(held);
            step.blocks('e', &["no answer names", &sha('f')]);
        }
    }

    /// A landing that waited for CI in vain asks the owner to correct the workflow. That
    /// counts as the repair of a failed job: a round that is left checks it, and after the
    /// last round it is a last repair.
    #[test]
    fn a_repair_of_ci_that_never_started_is_accounted_for() {
        const CI: &str = "CI never started";
        for (kind, is_last) in KINDS.into_iter().flat_map(|it| [(it, false), (it, true)]) {
            let step = Reviewed::new(kind);
            let (from, to, next) = if is_last {
                step.third();
                ('c', 'd', "no round is left")
            } else {
                ('a', 'b', "round 2 checks it")
            };
            step.publish();
            step.passes(from);
            step.state(StepState::Agreed);
            let (pr, head) = (&step.pr, sha(from));
            assert_eq!(failures(&step.dir(), &[&head]).map(|it| it.len()), Ok(0));
            let output =
                format!("head {pr} {head} -\nunstarted {pr} {head} main x\nblocked {CI} {pr}");
            let (forge, run) = (step.world.dyn_forge(), &step.world.run);
            block_on(record_landing(forge, run, "s1", &output)).expect("recorded");
            let found = failures(&step.dir(), &[&head]).expect("read");
            let found: Vec<_> = found.iter().map(|it| (&*it.name, &*it.head)).collect();
            assert_eq!(found, [(CI, &*head)]);

            step.commit(to, ".github/workflows/ci.yml");
            step.moved(to);
            step.blocks(to, &["ci.yml", CI, next]);
            step.repair(1, to, Cause::job(CI));
            if !is_last {
                step.checked();
            }
            step.publish();
            step.passes(to);
            step.state(StepState::Agreed);
            assert_eq!(step.land(), "merged s1");
        }
    }

    /// A head that stands where it stood brings in what nobody read, once its
    /// target no longer holds what it was read on.
    #[test]
    fn a_target_that_lost_the_base_blocks() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.publish();
            let forge = &step.world.forge;
            // The target went on: the PR's merge base is a newer commit of it.
            stands_on(&step.world, &step.pr, '8');
            let between = format!("{}:{}:{}", step.project, sha('0'), sha('8'));
            let mut state = forge.state();
            state.merge_bases.insert(between.clone(), sha('0'));
            drop(state);
            step.passes('a');
            // It was reset to an older one.
            forge.state().merge_bases.insert(between, sha('8'));
            step.blocks('a', &["was read on", &sha('0'), "nobody read"]);
            step.state(StepState::Agreed);
            assert!(step.land().starts_with("blocked no review of "));
        }
    }

    /// The owner lands a PR that the step's row doesn't list yet: the last look at
    /// the targets reads the PRs that the landing was given.
    #[test]
    fn a_pr_that_the_row_lacks_lands_by_its_evidence() {
        for (kind, reset) in KINDS.into_iter().flat_map(|it| [(it, false), (it, true)]) {
            let step = Reviewed::new(kind);
            step.publish();
            let world = &step.world;
            let mut table = world.run.table().expect("table");
            let row = table.get_mut("s1").expect("s1");
            (row.mr, row.head) = (Vec::new(), Vec::new());
            world.run.save_table(&table).expect("table");
            // Its owner reserved a round for it, and it names the step's issue.
            let mut state = world.forge.state();
            let change = state.changes.get_mut(&step.pr).expect("pr");
            change.branch = "2-work".to_owned();
            change.description = format!("Part of {}#2", step.project);
            drop(state);
            let reserved = format!("0\t{}\n", step.pr);
            fs::write(step.dir().join("round-1"), reserved).expect("reserved");
            if reset {
                let (forge, pr) = (world.forge.clone(), step.pr.clone());
                let hook = CallHook(Box::new(move || left_at(&forge, &pr, '7')));
                let mut state = world.forge.state();
                state.before.insert("gating_ci".to_owned(), hook);
            }
            let lines = block_on(land_given(
                world.dyn_forge(),
                &world.pace,
                &world.run,
                &FakeWorkspace::default(),
                "s1",
                Some((vec![step.pr.clone()], vec![sha('a')])),
            ));
            let line = lines.expect("land").pop().expect("a line");
            if reset {
                assert!(line.contains("was read on"), "{line}");
            } else {
                assert_eq!(line, "merged s1");
            }
        }
    }

    /// So does a target that is reset while the landing waits for CI: no merge,
    /// no place in a queue and no lift comes after it.
    #[test]
    fn a_target_reset_during_the_ci_wait_stops_the_landing() {
        let reset = |world: &World, pr: &str| {
            let (forge, pr) = (world.forge.clone(), pr.to_owned());
            let hook = CallHook(Box::new(move || left_at(&forge, &pr, '7')));
            let mut state = world.forge.state();
            state.before.insert("gating_ci".to_owned(), hook);
        };
        for kind in KINDS {
            for queue in [false, true] {
                let step = Reviewed::new(kind);
                step.publish();
                step.state(StepState::Agreed);
                let mut state = step.world.forge.state();
                state.changes.get_mut(&step.pr).expect("pr").queue = queue;
                drop(state);
                reset(&step.world, &step.pr);
                let line = step.land();
                assert!(line.starts_with("blocked no review of "), "{line}");
                assert!(line.contains("was read on"), "{line}");
                let calls = step.world.forge.state().calls.clone();
                let sent = |it: &String| it.starts_with("merge ") || it.starts_with("enqueue ");
                assert!(!calls.iter().any(sent), "{calls:?}");
            }
            let lifting = Lifting::at(kind, StepKind::Issue, By::Answer, &sha('a'), &sha('a'));
            under_protocol_three(&lifting.world, "s1", &lifting.pr, &sha('a'));
            reset(&lifting.world, &lifting.pr);
            let line = lifting.land().pop().expect("a line");
            assert!(line.starts_with("blocked no review of "), "{line}");
            assert!(!lifting.lifted());
        }
    }

    /// What an answer says of the base takes the place of no reviewer's reading.
    #[test]
    fn an_older_base_in_an_answer_is_held_to_the_reading() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            stands_on(&step.world, &step.pr, '7');
            let due = due(Cause::Job(JOB.to_owned()));
            let mut now = step.at('a');
            now[0].base = commit('7');
            let left = "## job test. left: infrastructure: the runner was lost\n";
            let answers = answered((&step.place(1), &now), &[due], left, &|_| true);
            let push = Push {
                repairs: answers.expect("answers"),
                changes: Vec::new(),
                seen: Vec::new(),
            };
            save(&folder(&step.dir(), 1), "repairs-1.json", &push).expect("kept");
            step.publish();
            step.blocks('a', &["was read on", &sha('0')]);
            stands_on(&step.world, &step.pr, '0');
            let pair = format!("{}:{}:{}", step.project, sha('7'), sha('0'));
            let mut state = step.world.forge.state();
            state.merge_bases.insert(pair, sha('7'));
            drop(state);
            step.passes('a');
        }
    }

    /// A PR on another of the step keeps what it was read on when that one merges
    /// and it goes to the other's target.
    #[test]
    fn a_stack_goes_on_when_its_lower_pr_merged() {
        for kind in KINDS {
            let (step, upper) = stack(kind);
            let forge = &step.world.forge;
            let gate = |heads: [String; 2]| {
                let args = ReviewedArgs {
                    run: step.world.run.dir.clone(),
                    step: "s1".to_owned(),
                    prs: vec![step.pr.clone(), upper.clone()],
                    heads: heads.to_vec(),
                    merged: Vec::new(),
                    fetch: true,
                };
                reviewed(&args).expect("judged")
            };
            let outcome = gate([sha('a'), sha('b')]);
            assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
            let mut state = forge.state();
            let lower = state.changes.get_mut(&step.pr).expect("lower");
            lower.state = ChangeState::Merged;
            lower.merge_commit = Some(sha('5'));
            let change = state.changes.get_mut(&upper).expect("upper");
            change.base = "main".to_owned();
            change.merge_base = Some(sha('0'));
            drop(state);
            let outcome = gate(["-".to_owned(), sha('b')]);
            assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
            // Into a branch that the lower PR didn't merge into.
            let mut state = forge.state();
            state.changes.get_mut(&upper).expect("upper").base = "other".to_owned();
            drop(state);
            let outcome = gate(["-".to_owned(), sha('b')]);
            assert_eq!(outcome.code, 4, "{:?}", outcome.lines);
            assert!(outcome.lines[0].contains("it goes to `other`"));
        }
    }

    /// The step has a second PR, on the branch of its first, reviewed at `b`.
    fn stack(kind: ForgeKind) -> (Reviewed, String) {
        let step = Reviewed::new(kind);
        let upper = step.pr.replace('7', "8");
        let forge = &step.world.forge;
        forge.add_change(&upper, "upper", &sha('b'));
        step.commit('b', "src/b.rs");
        let mut state = forge.state();
        state.changes.get_mut(&upper).expect("upper").base = "feature".to_owned();
        drop(state);
        stands_on(&step.world, &upper, 'a');
        let mut table = step.world.run.table().expect("table");
        let row = table.get_mut("s1").expect("s1");
        row.mr = vec![step.pr.clone(), upper.clone()];
        row.head = vec![sha('a'), sha('b')];
        step.world.run.save_table(&table).expect("table");
        let dir = step.world.run.step_dir("s1").expect("dir");
        fs::remove_dir_all(folder(&dir, 1)).expect("removed");
        let place = place(&step.epic, "s1", 1);
        let mut claims = clean(&place, &[(&step.pr, &sha('a')), (&upper, &sha('b'))]);
        claims.revisions[1].base = commit('a');
        keep_claims(&dir, &claims).expect("claims");
        given(&step.world, "s1", &claims);
        step.publish();
        (step, upper)
    }

    /// Acceptance 4: the evidence names each head as it landed, also one that an
    /// earlier landing brought on a newer target.
    #[test]
    fn the_evidence_names_every_head_that_landed() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            let second = step.pr.replace('7', "8");
            let forge = &step.world.forge;
            forge.add_change(&second, "second", &sha('b'));
            step.commit('b', "src/b.rs");
            stands_on(&step.world, &second, '0');
            let mut table = step.world.run.table().expect("table");
            let row = table.get_mut("s1").expect("s1");
            row.mr = vec![step.pr.clone(), second.clone()];
            row.head = vec![sha('a'), sha('b')];
            step.world.run.save_table(&table).expect("table");
            fs::remove_dir_all(folder(&step.dir(), 1)).expect("removed");
            let read = [(step.pr.as_str(), sha('a')), (second.as_str(), sha('b'))];
            let read = read.each_ref().map(|(pr, head)| (*pr, head.as_str()));
            reviewed_clean(&step.world, "s1", &read);
            step.publish();
            step.state(StepState::Agreed);

            // Both went on a newer commit of the target since.
            step.commit('c', "src/a.rs");
            step.commit('d', "src/b.rs");
            let mut state = forge.state();
            state.changes.get_mut(&step.pr).expect("first").head = sha('c');
            state.changes.get_mut(&second).expect("second").head = sha('d');
            drop(state);
            let landed = || {
                let evidence = step.evidence();
                let lands = evidence.prs.iter().map(|it| it.lands.clone());
                lands.collect::<Vec<_>>()
            };
            assert_eq!(step.land(), "merged s1");
            assert_eq!(landed(), [commit('c'), commit('d')]);

            // The landing died before it was recorded.
            let file = step.dir().join("review-landing.json");
            fs::remove_file(&file).expect("removed");
            assert_eq!(step.land(), "already-merged s1");
            assert_eq!(landed(), [commit('c'), commit('d')]);
            fs::remove_file(&file).expect("removed");
            let table = step.world.run.table().expect("table");
            let row = table.get("s1").expect("s1");
            let made = reconciled(step.world.dyn_forge(), &step.world.run, row, "job");
            let (output, _) = block_on(made).expect("read").expect("merged");
            assert!(output.ends_with("already-merged s1"), "{output}");
            assert_eq!(landed(), [commit('c'), commit('d')]);
            // The branch that they merged into isn't asked for then.
            let held = step.fake.0.lock().expect("held");
            assert_eq!(held.targets.last(), Some(&Target::Commit(sha('9'))));
        }
    }

    /// Behavior 3: a red that only the landing met, a merge queue's, is what its
    /// repair is held to.
    #[test]
    fn a_red_of_the_landing_is_repaired() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.third();
            step.publish();
            step.state(StepState::Agreed);
            let output = format!(
                "head {pr} {} -\nred {pr} failed https://ci.example/9",
                sha('c'),
                pr = step.pr
            );
            let run = &step.world.run;
            let recorded = record_landing(step.world.dyn_forge(), run, "s1", &output);
            block_on(recorded).expect("recorded");
            step.commit('d', "src/d.rs");
            step.moved('d');
            step.blocks('d', &["the red CI (pipeline)", "no round is left"]);
            step.repair(1, 'd', Cause::Job("pipeline".to_owned()));
            step.publish();
            step.passes('d');
            // It is a red of that head and PR alone.
            let name = "landing-red-";
            let files = fs::read_dir(step.dir()).expect("folder");
            let file = files
                .map(|it| it.expect("entry").path())
                .find(|it| it.to_string_lossy().contains(name))
                .expect("the red");
            let text = fs::read_to_string(&file).expect("text");
            for (from, to) in [(sha('c'), sha('a')), (step.pr.clone(), "x#1".to_owned())] {
                fs::write(&file, text.replace(&from, &to)).expect("changed");
                step.blocks('d', &["no record of job pipeline"]);
            }
        }
    }

    /// #10719: a last repair lands in a run that has the review and not what larch saw
    /// fail, since the loop's folder was lost.
    #[test]
    fn what_failed_outlasts_the_folder() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            outlasts(&step.world.run);
            step.third();
            step.commit('d', "src/d.rs");
            step.moved('d');
            step.red(3, 'c');
            step.repair(1, 'd', Cause::Job(JOB.to_owned()));
            step.publish();
            fs::rename(step.dir().join("red-3.json"), step.dir().join("away.json")).expect("away");
            step.blocks('d', &["no record of job test"]);
            fs::rename(step.dir().join("away.json"), step.dir().join("red-3.json")).expect("back");
            step.passes('d');
            fs::remove_file(step.dir().join("red-3.json")).expect("removed");
            step.passes('d');

            // A failed check of the step's own counts as long as no list leaves it out.
            let step = Reviewed::new(kind);
            outlasts(&step.world.run);
            step.third();
            step.commit('d', "src/d.rs");
            step.moved('d');
            lint_fails(&step.dir(), &[("", &sha('c'))]);
            step.repair(1, 'd', Cause::job("make lint"));
            step.publish();
            step.passes('d');
            let list = step.dir().join("demanded.json");
            let had = fs::read(&list).expect("the list");
            fs::remove_file(&list).expect("removed");
            step.passes('d');
            let none = serde_json::json!({"read": ["AGENTS.md"], "checks": []});
            fs::write(&list, none.to_string()).expect("another list");
            step.blocks('d', &["make lint"]);
            // The same words in another directory are another check.
            let other = serde_json::json!({"rule": "AGENTS.md:1", "words": ["make", "lint"], "directory": "web"});
            let other = serde_json::json!({"read": ["AGENTS.md"], "checks": [other]});
            fs::write(&list, other.to_string()).expect("another list");
            step.blocks('d', &["make lint"]);
            fs::write(&list, had).expect("the list");
            step.passes('d');
        }
    }

    /// #10719: that the demands were met counts later as the reviewer confirmed it, and only
    /// where no list is.
    #[test]
    fn met_demands_count_as_they_were_confirmed() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            outlasts(&step.world.run);
            step.publish();
            left_to_ci(&step, step.at('a'), &step.pr);
            let green = CheckState::Done(Conclusion::Success);
            ci_shows(&step, 'a', &[("tests", green)]);
            step.passes('a');
            TEST_DEMANDS.set(Some(Arc::new(|_| Err("no list is here".to_owned()))));
            step.passes('a');
            let list = step.dir().join("demanded.json");
            fs::write(&list, "{}").expect("a list");
            step.blocks('a', &["no list is here"]);
            fs::remove_file(&list).expect("removed");
            // The reviewer has read other lists since.
            let other = Confirmed {
                call: call(step.place(1), Duty::Confirm, "child-generic"),
                demands: Digest::of("others"),
                revisions: step.at('a'),
                lists: Opinion {
                    holds: false,
                    why: "AGENTS.md:3 demands one more".to_owned(),
                },
                words: Vec::new(),
            };
            keep_confirmed(&step.dir(), &other).expect("kept");
            step.blocks('a', &["due again"]);
            TEST_DEMANDS.set(None);
        }
    }

    /// Acceptance 10: the reviewer gets the very runs of a listed check that a repair
    /// after the last round rests on, and none where a red CI accounts for it.
    #[test]
    fn a_repair_by_a_check_names_its_failed_runs() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.third();
            step.commit('d', "src/d.rs");
            step.moved('d');
            // One failed on the head that the review left, the other elsewhere.
            lint_fails(&step.dir(), &[("web", &sha('c')), ("", &sha('a'))]);
            step.repair(1, 'd', Cause::job("make lint"));
            step.publish();
            TEST_DEMANDS.set(Some(Arc::new(|of| {
                Err(format!("rests on {:?}", of.repaired))
            })));
            let run = format!(
                "[\"the failed check `make lint` in `web` at {}\"]",
                sha('c')
            );
            step.blocks('d', &[&run]);
            let red = serde_json::json!({"pr": step.pr, "head": sha('c'), "jobs": ["make lint"]});
            fs::write(step.dir().join("landing-red-1.json"), red.to_string()).expect("red");
            step.blocks('d', &["rests on []"]);
            TEST_DEMANDS.set(None);
        }
    }

    /// Neither a manual approval that CI waits for nor a queue that takes too long
    /// is a failure that a repair could be of.
    #[test]
    fn a_landing_that_waited_for_nothing_red_authorizes_no_repair() {
        for kind in KINDS {
            for queue in [false, true] {
                let step = Reviewed::new(kind);
                step.publish();
                step.state(StepState::Agreed);
                let forge = &step.world.forge;
                if queue {
                    let mut state = forge.state();
                    let change = state.changes.get_mut(&step.pr).expect("pr");
                    change.queue = true;
                    let queued = [MergeResult::Queued].into();
                    state.merges.insert(step.pr.clone(), queued);
                } else {
                    let mut waits = check(JOB, Conclusion::Success);
                    waits.state = CheckState::WaitingApproval;
                    forge.script_checks(&step.project, &sha('a'), vec![vec![waits]]);
                }
                let lines = step.landing();
                let status = if queue { "timeout" } else { "manual" };
                let red = format!("red {} {status} ", step.pr);
                assert!(lines.last().expect("a line").starts_with(&red), "{lines:?}");
                let output = lines.join("\n");
                let run = &step.world.run;
                let recorded = record_landing(step.world.dyn_forge(), run, "s1", &output);
                block_on(recorded).expect("recorded");
                step.commit('b', "src/b.rs");
                step.moved('b');
                step.blocks('b', &["src/b.rs", "take it back"]);
            }
        }
    }

    /// Behaviors 5 and 6: what can't be read of the evidence is a block, which the
    /// owner gets, and no failure to be tried again.
    #[test]
    fn unreadable_evidence_blocks_with_its_name() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.publish();
            step.commit('b', "src/b.rs");
            step.moved('b');
            // A failure of a commit that was never pushed hides no other.
            step.red(2, 'x');
            step.blocks('b', &["take it back", &sha('x'), "doesn't count"]);
            step.red(1, 'a');
            step.blocks('b', &["the red CI (test)"]);
            for file in ["red-1.json", "landing-red-1.json"] {
                let file = step.dir().join(file);
                fs::write(&file, "{").expect("cut");
                step.blocks('b', &[&file.file_name().expect("name").to_string_lossy()]);
                fs::remove_file(&file).expect("removed");
            }
            let mut held = step.fake.0.lock().expect("held");
            held.trees.remove(&sha('a'));
            drop(held);
            step.blocks('b', &[&sha('a'), "can't be read"]);
        }
    }

    /// Acceptance 10: a check that is missing or can't be read blocks the agreement
    /// and the landing, and nothing of the owner's counts before the reviewer
    /// confirmed it for these heads.
    #[test]
    fn demanded_checks_block_until_they_passed_and_are_confirmed() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.publish();
            let found = Arc::new(Mutex::new(Err("make lint has no run".to_owned())));
            let own = found.clone();
            // The clone of the owner before this session is one of the step's.
            let run = &step.world.run;
            let earlier = run.dir.with_file_name("earlier");
            let clone = earlier.join("steps/s1/clones/work-1");
            fs::create_dir_all(&clone).expect("clone");
            for file in ["epic", "protocol"] {
                fs::write(earlier.join(file), run.read(file)).expect("run file");
            }
            TEST_DEMANDS.set(Some(Arc::new(move |of| {
                assert_eq!(of.clones, slice::from_ref(&clone));
                own.lock().expect("held").clone()
            })));
            step.blocks('a', &["make lint has no run"]);
            step.state(StepState::Agreed);
            assert!(step.land().contains("make lint has no run"));

            // With an empty list there is nothing to run, and the word is due.
            let demands = Demands {
                lists: vec![("demanded.json".to_owned(), Some("none".to_owned()))],
                words: Vec::new(),
                left: Vec::new(),
                repaired: Vec::new(),
                revisions: step.at('a'),
            };
            *found.lock().expect("held") = Ok(demands.clone());
            step.blocks('a', &["that call is due"]);
            assert!(step.land().contains("that call is due"));
            let mut word = Confirmed {
                call: call(step.place(1), Duty::Confirm, "child-generic"),
                demands: demands.digest().expect("digest"),
                revisions: step.at('b'),
                lists: Opinion {
                    holds: true,
                    why: "AGENTS.md demands nothing".to_owned(),
                },
                words: Vec::new(),
            };
            keep_confirmed(&step.dir(), &word).expect("kept");
            step.blocks('a', &["due again"]);
            word.revisions = step.at('a');
            word.lists.holds = false;
            word.lists.why = "AGENTS.md:3 demands one\nthat isn't there".to_owned();
            keep_confirmed(&step.dir(), &word).expect("kept");
            // A reason of two lines reaches the owner through the landing's one.
            let line = step.land();
            let recorded = record_landing(step.world.dyn_forge(), &step.world.run, "s1", &line);
            block_on(recorded).expect("recorded");
            assert!(step.owed()[0].contains("AGENTS.md:3 demands one that isn't there"));
            step.state(StepState::Agreed);
            word.lists.holds = true;
            keep_confirmed(&step.dir(), &word).expect("kept");
            step.passes('a');
            assert_eq!(step.land(), "merged s1");
            TEST_DEMANDS.set(None);
        }
    }

    /// The check `make test` of `pr`, a PR of `step`, is left to the CI check `tests`, and
    /// the reviewer confirmed that.
    fn left_to_ci(step: &Reviewed, revisions: Vec<Revision>, pr: &str) {
        let demands = Demands {
            lists: vec![("demanded.json".to_owned(), Some("one".to_owned()))],
            words: Vec::new(),
            left: vec![LeftToCi {
                of: pr.to_owned(),
                check: "`make test`".to_owned(),
                by: "tests".to_owned(),
                why: "the machine is busy".to_owned(),
            }],
            repaired: Vec::new(),
            revisions: revisions.clone(),
        };
        let word = Confirmed {
            call: call(step.place(1), Duty::Confirm, "child-generic"),
            demands: demands.digest().expect("digest"),
            revisions,
            lists: Opinion {
                holds: true,
                why: "AGENTS.md:1".to_owned(),
            },
            words: Vec::new(),
        };
        keep_confirmed(&step.dir(), &word).expect("kept");
        TEST_DEMANDS.set(Some(Arc::new(move |_| Ok(demands.clone()))));
    }

    /// What CI shows at `head`: a green job and `others`, which nobody requires.
    fn ci_shows(step: &Reviewed, head: char, others: &[(&str, CheckState)]) {
        let mut checks = vec![check(JOB, Conclusion::Success)];
        checks.extend(others.iter().map(|(name, state)| Check {
            required: false,
            state: *state,
            ..check(name, Conclusion::Success)
        }));
        let forge = &step.world.forge;
        forge.script_checks(&step.project, &sha(head), vec![checks]);
        let state = forge.state();
        let pr = (state.changes.iter()).find(|(_, change)| change.head == sha(head));
        let pr = pr.map(|(pr, _)| pr.clone());
        drop(state);
        if let Some((pr, (_, number))) = pr.as_ref().and_then(|pr| Some((pr, pr.split_once('!')?)))
        {
            let pipeline = FakePipeline {
                change: pr.clone(),
                project: step.project.clone(),
                sha: Some(sha(head)),
                git_ref: format!("refs/merge-requests/{number}/head"),
                ..FakePipeline::default()
            };
            forge.set_head_pipeline(pr, &format!("90{number}"), pipeline);
        }
    }

    /// #10524: what is left to CI is agreed and lands only with that CI check green at the
    /// very head.
    #[test]
    fn a_check_left_to_ci_lands_only_with_its_check_green() {
        let ended = CheckState::Done;
        let green = ("tests", ended(Conclusion::Success));
        let refused = [
            vec![],
            vec![("tests", ended(Conclusion::Skipped))],
            vec![("tests", ended(Conclusion::Cancelled))],
            vec![("tests", ended(Conclusion::Failure))],
            vec![green, ("tests", ended(Conclusion::Skipped))],
        ];
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.publish();
            left_to_ci(&step, step.at('a'), &step.pr);
            // Green at an older head.
            ci_shows(&step, '0', &[green]);
            let table = step.world.run.table().expect("table");
            let row = table.get("s1").expect("s1");
            let (forge, run) = (step.world.dyn_forge(), &step.world.run);
            let lost = |when| block_on(left_lost(forge, run, row, when));
            let red_beside = vec![("tests", CheckState::Running), refused[3][0]];
            for others in refused.iter().chain([&red_beside]) {
                ci_shows(&step, 'a', others);
                for when in [When::Agreed, When::Merged] {
                    let why = lost(when).expect("asked").expect("not green");
                    assert!(why.contains("its check `tests` isn't green at"), "{why}");
                }
            }
            // The review may end while CI still runs, also before the check's job shows.
            for others in [
                ("tests", CheckState::Running),
                ("build", CheckState::Running),
            ] {
                ci_shows(&step, 'a', &[others]);
                assert_eq!(lost(When::Agreed), Ok(None));
                let why = lost(When::Merged).expect_err("it has yet to end");
                assert!(why.contains("has yet to end"), "{why}");
            }
            step.state(StepState::Agreed);
            let checked = || {
                let (prs, heads) = (slice::from_ref(&step.pr), [sha('a')]);
                let lines = land_check(forge, &step.world.pace, run, "s1", prs, &heads);
                block_on(lines).expect("checked").pop().expect("a line")
            };
            for others in &refused {
                ci_shows(&step, 'a', others);
                let line = step.land();
                assert!(!line.starts_with("merged"), "{line}");
                assert!(checked().starts_with("blocked "));
            }
            ci_shows(&step, 'a', &[green]);
            assert!(checked().starts_with("mergeable "));
            assert_eq!(step.land(), "merged s1");
            // Nor is one proven that somebody merged without it, and none is agreed as merged
            // while the check still runs.
            ci_shows(&step, 'a', &[("tests", CheckState::Running)]);
            lost(When::Agreed).expect_err("it has yet to end");
            ci_shows(&step, 'a', &[]);
            let unproven = block_on(proven_landed(forge, run, row)).expect("asked");
            let why = unproven.expect("not proven");
            assert!(why.contains("what landed isn't proven: ") && why.contains("isn't green at"));
            TEST_DEMANDS.set(None);
        }
    }

    /// The session ends each of its calls after 170 s: a longer watch for late CI goes on in
    /// the next, and ends with the line on which the operator is asked.
    #[test]
    fn a_long_watch_for_ci_is_made_in_several_calls() {
        let step = Reviewed::new(ForgeKind::GitLab);
        step.publish();
        step.state(StepState::Agreed);
        let (world, pr) = (&step.world, &step.pr);
        let mut review = forge::Review::new(ReviewKind::Approval, "not_approved");
        review.approvals_left = Some(1);
        world
            .forge
            .script_checks(&step.project, &sha('a'), vec![Vec::new()]);
        may_lift(world, &step.project);
        let mut state = world.forge.state();
        state.contents.clear();
        let settings = state.settings.get_mut(&step.project).expect("settings");
        settings.merge_without_checks = true;
        state.owed.insert(pr.clone(), true);
        let change = state.changes.get_mut(pr).expect("pr");
        change.mergeable = Mergeability::ReviewRequired(review);
        // Only what was pushed to the target has CI there.
        let target = format!("{}@{}", step.project, change.base);
        let ci = DefaultCi {
            pipeline: "1".to_owned(),
            ..DefaultCi::default()
        };
        state.default_ci.insert(target.clone(), [Some(ci)].into());
        let other = format!("{}!99", step.project);
        state.commit_changes.insert(target, vec![other]);
        drop(state);
        let began = world.pace.now();
        let mut lines = Vec::new();
        while world.pace.now() - began < 2_000 {
            let asked = world.pace.now();
            let heads = [sha('a')];
            let checked = land_check(
                world.dyn_forge(),
                &world.pace,
                &world.run,
                "s1",
                slice::from_ref(pr),
                &heads,
            );
            lines = block_on(checked).expect("checked");
            assert!(world.pace.now() - asked <= 120, "{lines:?}");
            if !lines[0].starts_with("waiting CI ") {
                break;
            }
            world.pace.clock().fetch_add(5, Ordering::SeqCst);
        }
        assert!(
            lines[0].starts_with("approval 1 approval(s) left "),
            "{lines:?}"
        );
        assert!((900..1_000).contains(&(world.pace.now() - began)));
    }

    /// #10719: a merge that no record tells of is settled as agreed only where such a check
    /// is green. It takes along what its owner left, and no landing checks what was sent.
    #[test]
    fn an_unrecorded_merge_asks_what_was_left_to_ci() {
        for (kind, end) in KINDS
            .into_iter()
            .flat_map(|it| [(it, Conclusion::Success), (it, Conclusion::Failure)])
        {
            let step = Reviewed::new(kind);
            step.publish();
            left_to_ci(&step, step.at('a'), &step.pr);
            ci_shows(&step, 'a', &[("tests", CheckState::Done(end))]);
            let mut state = step.world.forge.state();
            (state.issues)
                .entry(format!("{}#2", step.project))
                .or_default();
            let change = state.changes.get_mut(&step.pr).expect("pr");
            change.state = ChangeState::Merged;
            change.merge_commit = Some(sha('b'));
            drop(state);
            let sent = SentMerge {
                pr: step.pr.clone(),
                head: sha('a'),
                agreed: sha('a'),
                how: SentAs::Merge,
                at: 0,
            };
            fs::write(step.dir().join(MERGE_SENT), sent.line()).expect("sent");
            fs::write(step.dir().join("rest.md"), "the docs\n").expect("rest");
            let run = &step.world.run;
            assert_eq!(own_merge::settled(run, "s1", &Pace::fake(0)), Ok(true));
            let table = run.table().expect("table");
            let row = table.get("s1").expect("s1");
            let agreed = end == Conclusion::Success;
            assert_eq!(row.review == Review::Agreed, agreed, "{row:?}");
            assert_eq!(unreviewed::of(row).count(), usize::from(!agreed), "{row:?}");
            assert!(row.state.is_landed(), "{row:?}");
            let left = fs::read_to_string(step.dir().join(LEFT_TSV)).expect("the rest");
            assert!(left.contains("the docs"), "{left}");
            // No step holds that work yet, and the session is asked for one.
            let asked = fs::read_to_string(step.dir().join(OUTCOME)).expect("what is asked");
            assert!(asked.contains("remainder add"), "{asked}");
            TEST_DEMANDS.set(None);
        }
    }

    /// What the owner left of the issue is asked of the session also when the step that
    /// settles such a merge is cut off before it can write that: once the merge is recorded,
    /// nothing looks at the step again.
    #[test]
    fn a_cut_settlement_keeps_the_request_for_the_rest() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.publish();
            let mut state = step.world.forge.state();
            (state.issues)
                .entry(format!("{}#2", step.project))
                .or_default();
            let change = state.changes.get_mut(&step.pr).expect("pr");
            change.state = ChangeState::Merged;
            change.merge_commit = Some(sha('b'));
            drop(state);
            fs::write(step.dir().join("rest.md"), "the docs\n").expect("rest");
            let (run, asked) = (&step.world.run, step.dir().join(OUTCOME));
            // Its request can't be written.
            fs::create_dir(&asked).expect("in the way");
            own_merge::settled(run, "s1", &Pace::fake(0)).expect_err("cut off");
            fs::remove_dir(&asked).expect("gone");
            assert_eq!(own_merge::settled(run, "s1", &Pace::fake(0)), Ok(true));
            let table = run.table().expect("table");
            assert!(table.get("s1").expect("s1").state.is_landed());
            let asked = fs::read_to_string(&asked).expect("what is asked");
            assert_eq!(asked.matches("remainder add").count(), 1, "{asked}");
        }
    }

    /// The loop's folder is lost once a step is agreed, and with it the request for the
    /// rest of the issue. It is made again once, before the step lands, unless the step that
    /// the note names is there.
    #[test]
    fn a_lost_request_for_the_rest_is_made_again_once() {
        let rows = [None, Some(StepState::Todo), Some(StepState::Done)];
        for (kind, rest) in KINDS.into_iter().flat_map(|it| rows.map(|row| (it, row))) {
            let step = Reviewed::new(kind);
            step.publish();
            step.state(StepState::Agreed);
            let run = &step.world.run;
            let mut table = run.table().expect("table");
            let row = table.get_mut("s1").expect("s1");
            row.note = "a word; left: the docs, in step s1-rest".to_owned();
            if let Some(state) = rest {
                let mut holder = Step::new("s1-rest", StepKind::Issue, row.issue.as_deref());
                holder.state = state;
                table.steps.push(holder);
            }
            run.save_table(&table).expect("table");
            fs::write(step.dir().join("rest.md"), "the docs\n").expect("rest");
            let settled = || own_merge::settled(run, "s1", &Pace::fake(0));
            assert_eq!([settled(), settled()], [Ok(rest.is_none()), Ok(false)]);
            let asked = fs::read_to_string(step.dir().join(OUTCOME)).unwrap_or_default();
            let asks = usize::from(rest.is_none());
            assert_eq!(asked.matches("remainder add s1-rest ").count(), asks);
            assert_eq!(asked.matches("remainder add").count(), asks, "{asked}");
        }
    }

    /// Just before a merge the CI check is asked again, for the PR that merges.
    #[test]
    fn a_check_left_to_ci_is_asked_again_before_each_merge() {
        for kind in KINDS {
            let (step, upper) = stack(kind);
            let revisions = step
                .child()
                .history(|history| history.revisions().map(<[Revision]>::to_vec));
            left_to_ci(&step, revisions.expect("revisions"), &upper);
            let row = step.world.run.table().expect("table");
            let row = row.get("s1").expect("s1");
            let lost = |pr: &str| {
                block_on(target_lost(
                    step.world.dyn_forge(),
                    &step.world.run,
                    row,
                    pr,
                ))
            };
            let agreed = || {
                let (forge, run) = (step.world.dyn_forge(), &step.world.run);
                block_on(left_lost(forge, run, row, When::Agreed)).expect("asked")
            };
            // Its CI may start only when the lower PR has merged.
            for others in [&[][..], &[("tests", CheckState::Missing)]] {
                ci_shows(&step, 'b', others);
                assert_eq!(agreed(), None);
            }
            ci_shows(
                &step,
                'b',
                &[("tests", CheckState::Done(Conclusion::Failure))],
            );
            assert!(agreed().is_some());
            // The lower one doesn't wait for it.
            assert_eq!(lost(&step.pr), Ok(None));
            ci_shows(&step, 'b', &[("tests", CheckState::Running)]);
            let why = lost(&upper).expect_err("it has yet to end");
            assert!(why.contains("has yet to end"), "{why}");
            let mut state = step.world.forge.state();
            let lower = state.changes.get_mut(&step.pr).expect("lower");
            lower.state = ChangeState::Merged;
            lower.merge_commit = Some(sha('5'));
            let change = state.changes.get_mut(&upper).expect("upper");
            change.base = "main".to_owned();
            change.merge_base = Some(sha('0'));
            drop(state);
            ci_shows(&step, 'b', &[]);
            assert!(agreed().is_some());
            let (_, why) = lost(&upper).expect("asked").expect("missing");
            assert!(why.contains("isn't green at"), "{why}");
            ci_shows(
                &step,
                'b',
                &[("tests", CheckState::Done(Conclusion::Success))],
            );
            assert_eq!(lost(&upper), Ok(None));
            TEST_DEMANDS.set(None);
        }
    }

    /// Behavior 6: a block goes to the step's owner with its reason.
    #[test]
    fn a_block_is_owed_to_the_steps_owner() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.publish();
            step.commit('b', "src/b.rs");
            step.moved('b');
            step.state(StepState::Agreed);
            let line = step.land();
            assert!(line.starts_with("blocked no review of "), "{line}");
            assert_eq!(step.owed(), Vec::<String>::new());
            let run = &step.world.run;
            let recorded = record_landing(step.world.dyn_forge(), run, "s1", &line);
            let lines = block_on(recorded).expect("recorded");
            assert!(
                lines.contains(&"owner s1 why=other".to_owned()),
                "{lines:?}"
            );
            let table = run.table().expect("table");
            assert_eq!(table.get("s1").expect("s1").state, StepState::Review);
            let owed = step.owed();
            assert!(owed[0].contains("src/b.rs"), "{owed:?}");

            // And one before the agreement.
            let step = Reviewed::new(kind);
            let text = format!(
                "step: s1\nverdict: agreed\nmr: {}\nhead: {}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: easy a small change\nreviewers: 1 child-generic child-proposer\ncontested: 0\nsettled: -\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n",
                step.pr,
                sha('a')
            );
            let (n, key) = step.world.run.session();
            let of = step.world.run.dir.display().to_string();
            let mut asked = Request::start((&of, n, &key), ("s1", 1, "owner"), HandedFor::Begin, 1);
            asked.given = Some(1);
            session_requests::save(&step.dir(), &asked).expect("request");
            let text = short::of(&asked.name(), &text).expect("short");
            fs::write(step.dir().join("handback.md"), text).expect("hand-back");
            let account = HEADINGS.map(|heading| format!("## {heading}\nnone\n"));
            fs::write(step.dir().join("account.md"), account.concat()).expect("account");
            let record = || {
                steps::record(&StepOnlyArgs {
                    run: step.world.run.dir.clone(),
                    step: "s1".to_owned(),
                })
            };
            // Its counts are those of the evidence (#9558).
            let file = step.dir().join("handback.md");
            let text = fs::read_to_string(&file).expect("hand-back");
            fs::write(&file, text.replace("rounds: 1", "rounds: 1\ncontested: 2")).expect("wrong");
            let wrong = record().map(drop).expect_err("refused");
            assert!(wrong.contains("`contested` isn't what"), "{wrong}");
            fs::write(&file, text).expect("hand-back");
            let blocked = record().map(drop).expect_err("blocked");
            assert!(blocked.starts_with("blocked"), "{blocked}");
            assert!(step.owed()[0].contains("isn't on record"));
            step.publish();
            // Nor is it agreed while CI ended without what was left to it (#10524).
            left_to_ci(&step, step.at('a'), &step.pr);
            ci_shows(&step, 'a', &[]);
            let blocked = record().map(drop).expect_err("blocked");
            assert!(blocked.contains("isn't green at"), "{blocked}");
            ci_shows(&step, 'a', &[("tests", CheckState::Running)]);
            let agreed = record().expect("recorded");
            assert_eq!(agreed.code, 0, "{agreed:?}");
            TEST_DEMANDS.set(None);
        }
    }

    /// Acceptance 6: neither protocol's evidence opens the other's gate.
    #[test]
    fn no_gate_takes_the_other_protocols_evidence() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.publish();
            step.passes('a');
            fs::write(step.world.run.path("protocol"), "2\n").expect("protocol");
            step.blocks('a', &["no review round ran"]);
            super::super::reviewed_at(&step.dir(), &sha('a'));
            step.passes('a');
            fs::write(step.world.run.path("protocol"), "3\n").expect("protocol");
            step.passes('a');
            fs::remove_dir_all(folder(&step.dir(), 1)).expect("removed");
            step.blocks('a', &["nobody has reviewed it"]);
        }
    }

    /// Acceptance 7: only an approval can be passed over, and only by a lift that
    /// the operator gave. What the review's evidence is worth is asked before it.
    #[test]
    fn a_missing_approval_needs_its_own_authority() {
        for kind in KINDS {
            let lifting = |by| {
                let lifting = Lifting::at(kind, StepKind::Issue, by, &sha('a'), &sha('a'));
                under_protocol_three(&lifting.world, "s1", &lifting.pr, &sha('a'));
                lifting
            };
            let last = |it: &Lifting| it.land().pop().expect("a line");

            let step = lifting(By::Nothing);
            let line = last(&step);
            assert!(line.starts_with("review-required "), "{line}");
            assert!(!step.lifted());

            let step = lifting(By::Answer);
            assert_eq!(last(&step), "merged s1");
            assert!(step.lifted());

            // Another protection beside the approval.
            let step = lifting(By::Answer);
            let mut state = step.world.forge.state();
            let branches = &mut state.approval_branches;
            match branches.values_mut().next().expect("main") {
                FakeApprovalBranch::GitHub(branch) => branch.queue = Some(true),
                FakeApprovalBranch::GitLab(branch) => branch.merge_trains = Some(true),
            }
            drop(state);
            let line = last(&step);
            assert!(line.starts_with("review-required "), "{line}");
            assert!(!step.lifted());

            // Nor does a lift stand for the review.
            let step = lifting(By::Answer);
            let dir = step.world.run.step_dir("s1").expect("dir");
            fs::remove_dir_all(folder(&dir, 1)).expect("removed");
            let line = last(&step);
            assert!(line.starts_with("blocked no review of "), "{line}");
            assert!(!step.lifted());

            if kind == ForgeKind::GitLab {
                // The settings can't be put back: the merge is no success.
                let step = lifting(By::Answer);
                let mut state = step.world.forge.state();
                state.pass_first.insert("write_approval".to_owned(), 1);
                state.fail_times.insert("write_approval".to_owned(), 1);
                drop(state);
                let line = last(&step);
                assert!(line.starts_with("blocked left-lifted "), "{line}");
            }
        }
    }

    /// The questions about commits, asked of git in the clone that a gate fetches.
    #[test]
    fn the_commits_answer_for_themselves() {
        set_test_programs(Arc::new(RecordedGit::new("evidence_gate")));
        let folder = RunFolder::new();
        let repo = folder.path();
        let lines = |second: &str| format!("one\n{second}\nthree\nfour\n");
        let commit = |on: &str, files: &[(&str, String)]| {
            if on != "main" || repo.join("a").exists() {
                git(repo, &["checkout", "-q", on]);
            }
            for (name, text) in files {
                fs::write(repo.join(name), text).expect("file");
            }
            git(repo, &["add", "-A"]);
            git(repo, &["commit", "-q", "-m", on]);
            git(repo, &["rev-parse", "HEAD"])
        };
        git(repo, &["init", "-q", "-b", "main"]);
        let base = commit("main", &[("a", lines("two")), ("b", "b\n".to_owned())]);
        git(repo, &["branch", "pr"]);
        let read = commit("pr", &[("a", lines("mine"))]);
        let pushed = commit("pr", &[("b", "repaired\n".to_owned())]);
        let newer = commit("main", &[("c", "c\n".to_owned())]);
        git(repo, &["branch", "again"]);
        let again = commit("again", &[("a", lines("mine"))]);
        let clash = commit("main", &[("a", lines("theirs"))]);

        let source = ObjectSource {
            url: repo.display().to_string(),
            head_ref: "refs/heads/pr".to_owned(),
            target: Target::Branch("main".to_owned()),
        };
        let commits = fetched(&source).expect("fetched");
        let at = |head: &str| commits.revision("acme/app#7", head).expect("a revision");
        assert_eq!(at(&read).base.as_str(), base);
        assert_eq!(at(&again).base.as_str(), newer);
        let touched = |one: &str, other: &str| commits.touched(&at(one), &at(other));
        assert_eq!(touched(&read, &read), Ok(None));
        let change = touched(&read, &pushed).expect("read").expect("a change");
        assert_eq!(
            (change.paths, change.equivalent),
            (vec!["b".to_owned()], false)
        );
        let change = touched(&read, &again).expect("read").expect("a change");
        assert!(change.equivalent && change.paths.is_empty(), "{change:?}");
        assert_eq!(commits.same(&read, &again), Ok(true));
        assert_eq!(commits.same(&read, &pushed), Ok(false));

        // The author's clone and the fetched one have the same record of a change,
        // made of git's own names for the contents.
        let runner = programs();
        let own = ReviewClone::new(repo, &runner);
        let own = block_on(child_rounds::touched(&own, &at(&read), &at(&pushed)));
        assert_eq!(own, commits.touched(&at(&read), &at(&pushed)));
        let blob = |head: &str| git(repo, &["rev-parse", &format!("{head}:b")]);
        let made = format!(
            "Own \"b\" 100644 {} 100644 {}\n",
            blob(&read),
            blob(&pushed)
        );
        assert_eq!(
            own.expect("read").expect("a change").change.digest,
            Digest::of(&made)
        );

        // A revision may stand on the target, or on another PR of the step.
        assert_eq!(commits.stands_on(&base, &read, &[]), Ok(true));
        assert_eq!(commits.stands_on(&newer, &read, &[]), Ok(false));
        assert_eq!(commits.stands_on(&read, &pushed, &[]), Ok(false));
        assert_eq!(commits.stands_on(&read, &pushed, &[&pushed]), Ok(true));

        // Only a commit of the target can be what a head conflicts with.
        assert_eq!(commits.conflict(&read, None), Ok(Some(clash.clone())));
        assert_eq!(commits.conflict(&read, Some(&clash)), Ok(Some(clash)));
        assert_eq!(commits.conflict(&read, Some(&newer)), Ok(None));
        assert_eq!(commits.conflict(&read, Some(&pushed)), Ok(None));
        commits.same(&read, &sha('e')).expect_err("no such commit");
        // A merged PR is read by the commit that it merged on, with no branch.
        let merged = fetched(&ObjectSource {
            target: Target::Commit(newer),
            ..source.clone()
        });
        let merged = merged.expect("fetched");
        assert_eq!(merged.revision("acme/app#7", &again), Ok(at(&again)));
        assert!(commits.holds(&read) && !commits.holds(&sha('e')));
    }
}
