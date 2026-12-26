//! A step is merged, and its clones deleted, only on what the forge shows
//! (#9788), on both fake forges: a merge at another head than the agreed one,
//! the `merged` hand-back, and cleaning on evidence.
#[cfg(test)]
mod elsewhere_tests {
    use super::super::{
        FakeWorkspace, block_on, check,
        continuation_replay::continuation_replay_tests::{checkpoint, end, session_two},
        lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names, reviewed_at,
    };
    use crate::implement_epic_commands::{
        CleanArgs, Outcome, Run, StepArgs, StepOnlyArgs,
        attempts::{land, record_landing},
        binding::Pace,
        cleaning::{self, clean_step},
        looping::record_answer,
        round_files::write_carried,
        steps,
    };
    use larch_core::implement_epic::{
        ci::Conclusion,
        forge::{ChangeState, ForgeKind, MergeResult},
        inputs::{self, Inputs, PrInput},
        landing::SentMerge,
        rounds,
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_test_support::CallHook;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    fn sha(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    /// A loop's run with `s1` agreed on PR 7 at `aaa…`, green and reviewed,
    /// and `s2`, which waits for that agreement alone.
    struct Fixture {
        looped: Loop,
        run: Run,
        kind: ForgeKind,
    }

    impl Fixture {
        fn new(kind: ForgeKind) -> Self {
            let looped = Loop::new(kind);
            let id = value(&looped.start(), "id").to_owned();
            let run = Run {
                dir: looped.run(1, &id),
            };
            let fixture = Self { looped, run, kind };
            let app = names(kind).app;
            let forge = fixture.looped.world.forge.clone();
            forge.add_project(app);
            forge.add_change(&fixture.pr(7), "2-leaf", &sha('a'));
            let green = vec![vec![check("test", Conclusion::Success)]];
            forge.script_checks(app, &sha('a'), green);
            let config = format!("{app}:{}:.gitlab-ci.yml", sha('a'));
            forge.state().contents.insert(config, b"test: {}".to_vec());
            let mut steps = Vec::new();
            for (name, number, state) in [
                ("s1", 2, StepState::Agreed),
                ("s2", 3, StepState::Todo),
                ("s3", 4, StepState::Doing),
            ] {
                let issue = format!("{app}#{number}");
                forge.add_issue(&issue, "Leaf", "A leaf.\n");
                let mut step = Step::new(name, StepKind::Issue, Some(&issue));
                step.state = state;
                step.decided_alone = Some(0);
                steps.push(step);
            }
            steps[0].mr = vec![fixture.pr(7)];
            steps[0].head = vec![sha('a')];
            steps[1].blocked_by = vec!["s1:agreed".to_owned()];
            fixture
                .run
                .save_table(&StateTable::new(steps))
                .expect("table");
            fixture.run.write("running", "s3\n").expect("running");
            reviewed_at(&fixture.dir("s1"), &sha('a'));
            fixture
        }

        fn pr(&self, number: u32) -> String {
            let n = names(self.kind);
            format!("{}{}{number}", n.app, n.change)
        }

        fn dir(&self, step: &str) -> PathBuf {
            self.run.step_dir(step).expect("dir")
        }

        fn row(&self, step: &str) -> Step {
            let table = self.run.table().expect("table");
            table.get(step).expect("step").clone()
        }

        fn merge(&self, number: u32, head: char) {
            let mut state = self.looped.world.forge.state();
            let change = state.changes.get_mut(&self.pr(number)).expect("pr");
            change.state = ChangeState::Merged;
            change.head = sha(head);
            change.merge_commit = Some(sha('c'));
            change.base_commit = Some(sha('e'));
            drop(state);
        }

        /// The trees of the agreed head and of `head`, which merged.
        fn trees(&self, head: char, same: bool) {
            let trees = &mut self.looped.world.forge.state().trees;
            trees.insert(sha('a'), "reviewed".to_owned());
            let tree = if same { "reviewed" } else { "other" };
            trees.insert(sha(head), tree.to_owned());
        }

        fn deny(&self, call: &str, denied: bool) {
            let calls = &mut self.looped.world.forge.state().denied;
            if denied {
                calls.insert(call.to_owned());
            } else {
                calls.remove(call);
            }
        }

        fn commit_shown(&self, number: u32, shown: bool) {
            let mut state = self.looped.world.forge.state();
            let change = state.changes.get_mut(&self.pr(number)).expect("pr");
            change.merge_commit = shown.then(|| sha('c'));
            drop(state);
        }

        /// An open PR on a branch of `issue`, shown by its description to be
        /// of the step on it.
        fn part_of(&self, number: u32, issue: u32) {
            let forge = &self.looped.world.forge;
            forge.add_change(&self.pr(number), &format!("{issue}-leaf"), &sha('b'));
            let mut state = forge.state();
            let change = state.changes.get_mut(&self.pr(number)).expect("pr");
            change.description = format!("Part of {}#{issue}.", names(self.kind).app);
            drop(state);
        }

        fn change(&self, step: &str, change: impl FnOnce(&mut Step)) {
            let mut table = self.run.table().expect("table");
            change(table.get_mut(step).expect("step"));
            self.run.save_table(&table).expect("table");
        }

        fn waiting(&self) -> usize {
            self.run.waiting().expect("waiting").len()
        }

        /// The operator's answer to `q1`, settled.
        fn settle(&self) {
            let pace = Pace::fake(0);
            record_answer(&self.looped.dir(), "q1", "keep it", None, &pace).expect("answer");
            steps::settle_two(&self.run, "q1", None, None, &pace).expect("settle");
        }

        /// `land`, then `land-record`: the landing's lines.
        fn lands(&self) -> Vec<String> {
            self.lands_heard(true).0
        }

        /// [`Self::lands`], whose result, a failure too, `land-record` never
        /// had unless `heard`: the landing's lines and the record's.
        fn lands_heard(&self, heard: bool) -> (Vec<String>, Vec<String>) {
            let world = &self.looped.world;
            let workspace = FakeWorkspace::default();
            let landing = land(
                world.dyn_forge(),
                &world.pace,
                &self.run,
                &workspace,
                "s1",
                None,
            );
            let output = match block_on(landing) {
                Err(why) if !heard => vec![why],
                output => output.expect("land"),
            };
            let text = if heard {
                output.join("\n")
            } else {
                String::new()
            };
            let recorded = block_on(record_landing(
                world.dyn_forge(),
                &world.pace,
                &self.run,
                "s1",
                &text,
            ))
            .expect("record");
            (output, recorded)
        }

        /// The merge answers scripted for `s1`'s PR that no call has taken.
        fn answers_left(&self) -> usize {
            let state = self.looped.world.forge.state();
            state
                .merges
                .get(&self.pr(7))
                .map_or(0, std::collections::VecDeque::len)
        }

        fn starts_s2(&self) -> bool {
            let next = steps::next(&self.run).expect("next").lines;
            next.iter().any(|line| line.starts_with("start s2"))
        }

        /// Record `step`'s hand-back of `verdict` at `prs`, one head each.
        fn record(
            &self,
            step: &str,
            verdict: &str,
            prs: &[u32],
            head: char,
        ) -> Result<Outcome, String> {
            let landing = if verdict == "merged" { "merged" } else { "-" };
            self.record_landed(step, (verdict, landing), prs, head)
        }

        /// [`Self::record`] with this landing line.
        fn record_landed(
            &self,
            step: &str,
            (verdict, landing): (&str, &str),
            prs: &[u32],
            head: char,
        ) -> Result<Outcome, String> {
            let list = |item: &dyn Fn(u32) -> String| {
                let items: Vec<String> = prs.iter().map(|pr| item(*pr)).collect();
                items.join(",")
            };
            let heads = list(&|_| sha(head));
            let merged = verdict == "merged";
            let commits = if merged {
                list(&|_| sha('c'))
            } else {
                "-".to_owned()
            };
            let text = format!(
                "step: {step}\nverdict: {verdict}\nmr: {}\nhead: {heads}\nmerged: {commits}\nlanding: {landing}\napprovals: none\ndone_by: -\nred_after: 1\nrisk: easy a small change\nreviewers: review 1 codex\ncontested: 0\nsettled: -\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n",
                list(&|pr| self.pr(pr))
            );
            let dir = self.dir(step);
            fs::write(dir.join("handback.md"), text).expect("handback");
            reviewed_at(&dir, &heads);
            steps::record(&StepOnlyArgs {
                run: self.run.dir.clone(),
                step: step.to_owned(),
            })
        }

        fn op(&self, operation: &str, step: &str) -> Result<Outcome, String> {
            steps::step(&StepArgs {
                run: self.run.dir.clone(),
                operation: operation.to_owned(),
                step: step.to_owned(),
                argument: None,
            })
        }

        fn clean(&self, step: &str, prs: &[u32]) -> Result<Outcome, String> {
            cleaning::clean(&CleanArgs {
                run: self.run.dir.clone(),
                step: step.to_owned(),
                prs: prs.iter().map(|pr| self.pr(*pr)).collect(),
            })
        }

        /// Why `clean` keeps every clone of the landed `s1`.
        fn kept(&self, prs: &[u32]) -> String {
            self.kept_of("s1", prs)
        }

        /// [`Self::kept`] for the landed `step`.
        fn kept_of(&self, step: &str, prs: &[u32]) -> String {
            let cleaned = lines(self.clean(step, prs));
            assert_eq!(cleaned.len(), 1, "{cleaned:?}");
            let why = cleaned[0].strip_prefix(&format!("kept {step} "));
            why.expect("kept").to_owned()
        }

        /// Record `s1`'s merged hand-back, which waits for a read, and take
        /// the recording it begins away again.
        fn waits_unrecorded(&self) {
            let waits = self.record("s1", "merged", &[7], 'a').expect("line");
            assert_eq!(waits.code, 3, "{:?}", waits.lines);
            for begun in ["recording.json", "unrecorded"] {
                fs::remove_file(self.dir("s1").join(begun)).expect("begun");
            }
        }

        /// Write the record of `step`'s round 1, a review of `prs`.
        fn round_names(&self, step: &str, prs: &[u32]) {
            let app = names(self.kind).app;
            let prs = prs.iter().map(|number| PrInput {
                reference: self.pr(*number),
                head: sha('b'),
                base: sha('e'),
                source_project: app.to_owned(),
                source_branch: "2-leaf".to_owned(),
                target: "main".to_owned(),
                target_revision: sha('e'),
                merge_commit: "-".to_owned(),
                merged: false,
            });
            let inputs = Inputs {
                step: step.to_owned(),
                round: 1,
                role: "review".to_owned(),
                panel: vec!["codex".to_owned()],
                prs: prs.collect(),
                ..Inputs::default()
            };
            fs::write(self.dir(step).join(Inputs::file(1)), inputs.text()).expect("record");
        }

        /// Post `step`'s record of round 1 on PR `number`.
        fn post_record(&self, step: &str, number: u32) {
            let name = Inputs::file(1);
            let text = fs::read_to_string(self.dir(step).join(&name)).expect("record");
            let post =
                rounds::compose_protocol_two_comment(step, &name, "inputs", &text).expect("body");
            let forge = self.looped.world.dyn_forge();
            block_on(forge.post_comment(&self.pr(number), &post)).expect("post");
        }

        /// `s4`, another part of the split whose first is `s3`, both at work.
        fn split_s3(&self) {
            let mut table = self.run.table().expect("table");
            let mut part = table.get("s3").expect("s3").clone();
            part.name = "s4".to_owned();
            table.steps.push(part);
            self.run.save_table(&table).expect("table");
            self.run.write("running", "s3\ns4\n").expect("running");
        }

        /// A clone of `step` whose one commit is on its remote branch.
        fn pushed_clone(&self, step: &str) -> PathBuf {
            let clone = self.clone_of(step, step);
            git(&clone, &["update-ref", "refs/remotes/origin/leaf", "HEAD"]);
            clone
        }

        /// A repository in a clone directory of `step`, with one commit.
        fn clone_of(&self, step: &str, word: &str) -> PathBuf {
            let clone = cleaning::new_clone_dir(&self.dir(step), word).expect("clone");
            git(&clone, &["init", "-q", "-b", "leaf"]);
            commit(&clone, "one");
            clone
        }
    }

    fn git(clone: &Path, args: &[&str]) {
        let done = std::process::Command::new("git") // lint-subprocess-via-runner: ok test fixture builds a throwaway repo
            .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
            .args(args)
            .current_dir(clone)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .expect("git runs");
        assert!(done.success(), "git {args:?}");
    }

    fn commit(clone: &Path, name: &str) {
        fs::write(clone.join(name), name).expect("file");
        git(clone, &["add", "."]);
        git(clone, &["commit", "-q", "-m", name]);
    }

    /// Acceptance 1: another change merged outside the landing, before it or
    /// as its merge or enqueue was sent, is recorded at the head and commit
    /// that merged. It holds what waits for the step until the operator's
    /// answer is recorded, with one question and no further merge.
    #[test]
    fn another_change_that_merged_holds_the_step_until_it_is_settled() {
        for kind in KINDS {
            for (queue, lost) in [
                (None, false),
                (Some(false), false),
                (Some(true), false),
                (Some(false), true),
                (Some(true), true),
            ] {
                let fixture = Fixture::new(kind);
                fixture.trees('d', false);
                let pr = fixture.pr(7);
                if let Some(queue) = queue {
                    let (forge, merged) = (fixture.looped.world.forge.clone(), pr.clone());
                    let mut state = fixture.looped.world.forge.state();
                    state.changes.get_mut(&pr).expect("pr").queue = queue;
                    let answer = if queue {
                        MergeResult::Queued
                    } else {
                        MergeResult::HeadMoved
                    };
                    state
                        .merges
                        .insert(pr.clone(), [answer.clone(), answer].into());
                    let hook = move || {
                        let mut state = forge.state();
                        let change = state.changes.get_mut(&merged).expect("pr");
                        change.state = ChangeState::Merged;
                        change.head = sha('d');
                        change.merge_commit = Some(sha('c'));
                        change.base_commit = Some(sha('e'));
                        drop(state);
                    };
                    let hook = CallHook(Box::new(hook));
                    state.before.insert("merge".to_owned(), hook);
                } else {
                    fixture.merge(7, 'd');
                }
                let left = usize::from(queue.is_some());
                for heard in [!lost, true] {
                    let (output, _) = fixture.lands_heard(heard);
                    let (at, not) = (sha('d'), sha('a'));
                    assert!(
                        output.contains(&format!("head {pr} {at} {}", sha('c'))),
                        "{output:?}"
                    );
                    let blocked = format!("blocked {pr} merged at {at}, not at {not}");
                    assert_eq!(output.last(), Some(&blocked));
                    let row = fixture.row("s1");
                    assert_eq!(
                        (row.state, row.head),
                        (StepState::Agreed, vec![not.clone()])
                    );
                    let entry =
                        format!("merged elsewhere {pr} {at} {} not {not} differs", sha('c'));
                    assert_eq!(row.note, entry);
                    assert_eq!(fixture.run.waiting().expect("waiting").len(), 1);
                    assert_eq!(fixture.answers_left(), left);
                    assert!(!fixture.starts_s2());
                }
                let clone = fixture.clone_of("s1", "s1");
                fixture.clean("s1", &[]).expect_err("still to be settled");
                assert!(clone.is_dir());

                let pace = Pace::fake(0);
                record_answer(&fixture.looped.dir(), "q1", "keep it", None, &pace).expect("answer");
                assert!(
                    !fixture.starts_s2(),
                    "an answer not yet settled frees nothing"
                );
                steps::settle_two(&fixture.run, "q1", None, None, &pace).expect("settle");
                assert!(fixture.starts_s2());
                let output = fixture.lands();
                assert_eq!(output.last().map(String::as_str), Some("already-merged s1"));
                assert_eq!(fixture.answers_left(), left);
                let row = fixture.row("s1");
                assert_eq!((row.state, row.head), (StepState::Merged, vec![sha('a')]));
                assert!(row.note.ends_with(" settled q1"), "{}", row.note);
            }
        }
    }

    /// Acceptance 1: a comparison that can't be made asks nobody, holds what
    /// waits, and is made by the next landing.
    #[test]
    fn a_comparison_that_fails_is_made_again() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.trees('d', true);
            fixture.merge(7, 'd');
            fixture.deny("first_same", true);
            let output = fixture.lands();
            let last = output.last().expect("line");
            assert!(last.contains(", and can't be compared: "), "{last}");
            assert!(fixture.row("s1").note.ends_with(" uncompared"));
            assert_eq!(fixture.run.waiting().expect("waiting").len(), 0);
            assert!(!fixture.starts_s2());
            fixture.deny("first_same", false);
            let output = fixture.lands();
            assert_eq!(output.last().map(String::as_str), Some("already-merged s1"));
            let row = fixture.row("s1");
            assert_eq!((row.state, row.head), (StepState::Merged, vec![sha('d')]));
            assert_eq!(row.note, "");
            assert!(fixture.starts_s2());
        }
    }

    /// Acceptance 2: a `merged` hand-back names every PR of the step, each
    /// merged; a read that fails records nothing and is made again.
    #[test]
    fn a_merged_hand_back_is_held_to_the_forge() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            let forge = &fixture.looped.world.forge;
            for number in [8, 9] {
                forge.add_change(&fixture.pr(number), "4-leaf", &sha('b'));
                let mut state = forge.state();
                let change = state.changes.get_mut(&fixture.pr(number)).expect("pr");
                change.description = format!("Part of {}#4.", names(kind).app);
                drop(state);
            }
            fixture.merge(8, 'b');
            let open = fixture.record("s3", "merged", &[8, 9], 'b');
            assert!(open.expect_err("open").contains("is not merged"));
            forge
                .state()
                .changes
                .get_mut(&fixture.pr(9))
                .expect("pr")
                .state = ChangeState::Closed;
            fixture
                .record("s3", "merged", &[8, 9], 'b')
                .expect_err("closed");
            // A sibling the state names can't be left out.
            let mut table = fixture.run.table().expect("table");
            let row = table.get_mut("s3").expect("s3");
            (row.mr, row.head) = (vec![fixture.pr(8), fixture.pr(9)], vec![sha('b'); 2]);
            fixture.run.save_table(&table).expect("table");
            let left = fixture.record("s3", "merged", &[8], 'b');
            assert!(left.expect_err("left out").contains("leaves out"));
            assert_eq!(fixture.row("s3").state, StepState::Doing);
            fixture.op("merged", "s1").expect_err("open by hand too");

            fixture.merge(9, 'b');
            fixture.deny("read_change", true);
            let failed = fixture.record("s3", "merged", &[8, 9], 'b').expect("line");
            assert_eq!(failed.code, 3, "{:?}", failed.lines);
            assert_eq!(fixture.row("s3").state, StepState::Doing);
            fixture.deny("read_change", false);
            let done = lines(fixture.record("s3", "merged", &[8, 9], 'b'));
            assert_eq!(done.last().map(String::as_str), Some("next merged"));
            assert_eq!(fixture.row("s3").state, StepState::Merged);
        }
    }

    /// A `merged` hand-back whose PR merged at another head than it names is
    /// that head's when it makes the same change, and else leaves the step
    /// agreed at the reviewed one, freeing nothing.
    #[test]
    fn a_merged_hand_back_at_another_head_is_compared() {
        for kind in KINDS {
            for same in [true, false] {
                let fixture = Fixture::new(kind);
                fixture.trees('d', same);
                fixture.merge(7, 'd');
                fixture.record("s1", "merged", &[7], 'a').expect("recorded");
                let row = fixture.row("s1");
                let (state, head) = if same {
                    (StepState::Merged, sha('d'))
                } else {
                    (StepState::Agreed, sha('a'))
                };
                assert_eq!((row.state, row.head), (state, vec![head]));
                assert_eq!(row.note.ends_with(" differs"), !same, "{}", row.note);
                assert_eq!(fixture.starts_s2(), same);
            }
        }
    }

    /// Acceptance 3: an agreed step's heads change only through `review`.
    #[test]
    fn a_changed_agreed_head_is_refused_before_anything_is_replaced() {
        let fixture = Fixture::new(ForgeKind::GitHub);
        let before = fixture.run.read("state.tsv");
        let why = fixture
            .record("s1", "agreed", &[7], 'b')
            .expect_err("unreviewed");
        assert!(why.contains("step review s1"), "{why}");
        assert_eq!(fixture.run.read("state.tsv"), before);
        fixture.op("review", "s1").expect("review");
        let recorded = lines(fixture.record("s1", "agreed", &[7], 'b'));
        assert_eq!(recorded.last().map(String::as_str), Some("next agreed"));
        assert_eq!(fixture.row("s1").head, [sha('b')]);
    }

    /// Acceptance 4: another step's merged PR deletes nothing, and work found
    /// only in a clone keeps it. Acceptance 5: a landed row's pushed, clean
    /// and idle clone goes.
    #[test]
    fn clean_takes_evidence_and_keeps_work_of_the_clones_own() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.merge(7, 'a');
            let unrecorded = fixture.clone_of("s3", "s3");
            let why = fixture.clean("s3", &[7]).expect_err("another step's");
            assert!(why.contains("is not shown to be step s3's"), "{why}");
            fixture.clean("s3", &[]).expect_err("no PR known");
            fixture.clean("s1", &[8]).expect_err("not the step's");
            assert!(unrecorded.is_dir());

            let mut table = fixture.run.table().expect("table");
            table.get_mut("s1").expect("s1").state = StepState::Merged;
            fixture.run.save_table(&table).expect("table");
            let pushed = |word| {
                let clone = fixture.clone_of("s1", word);
                git(&clone, &["update-ref", "refs/remotes/origin/leaf", "HEAD"]);
                clone
            };
            let (gone, dirty, ahead, stashed) = (
                pushed("gone"),
                pushed("dirty"),
                pushed("ahead"),
                pushed("stashed"),
            );
            fs::write(dirty.join("new"), "mine").expect("file");
            commit(&ahead, "two");
            fs::write(stashed.join("one"), "mine").expect("file");
            git(&stashed, &["stash", "-q"]);
            let forge = fixture.looped.world.dyn_forge();
            let cleaned = block_on(clean_step(forge, &fixture.run, "s1", &[])).expect("clean");
            for (clone, why) in [
                (&dirty, "uncommitted changes"),
                (&ahead, "commits not pushed on refs/heads/leaf"),
                (&stashed, "commits not pushed on refs/stash"),
            ] {
                assert!(clone.is_dir());
                let kept = format!("kept {} {why}", clone.display());
                assert!(cleaned.contains(&kept), "{cleaned:?}");
            }
            assert!(!gone.exists(), "{cleaned:?}");
        }
    }

    /// A PR only a round's record or reservation names is the step's too: a
    /// hand-back can't leave it out, and it keeps the clones, `done` or not.
    #[test]
    fn a_sibling_only_a_round_names_is_one_of_the_steps() {
        for kind in KINDS {
            for reserved in [false, true] {
                let fixture = Fixture::new(kind);
                fixture.part_of(8, 2);
                fixture.merge(7, 'a');
                let dir = fixture.dir("s1");
                if reserved {
                    let prs = format!(
                        "2026-01-01T00:00:00Z\t{},{}\n",
                        fixture.pr(7),
                        fixture.pr(8)
                    );
                    fs::write(dir.join("round-1"), prs).expect("reservation");
                } else {
                    fixture.round_names("s1", &[7, 8]);
                }
                let left = fixture
                    .record("s1", "merged", &[7], 'a')
                    .expect_err("left out");
                assert!(
                    left.contains(&format!("leaves out {}", fixture.pr(8))),
                    "{left}"
                );

                let clone = fixture.clone_of("s1", "s1");
                git(&clone, &["update-ref", "refs/remotes/origin/leaf", "HEAD"]);
                for state in [StepState::Merged, StepState::Done] {
                    fixture.change("s1", |step| step.state = state);
                    let open = fixture.kept(&[]);
                    assert!(open.contains("is not merged"), "{open}");
                }
                if !reserved {
                    // Done with no PR of its own row's.
                    let (mr, head) = (fixture.row("s1").mr, fixture.row("s1").head);
                    fixture.change("s1", |step| (step.mr, step.head) = (Vec::new(), Vec::new()));
                    let open = fixture.kept(&[]);
                    assert!(open.contains("is not merged"), "{open}");
                    fixture.change("s1", |step| (step.mr, step.head) = (mr, head));
                }
                fixture.merge(8, 'b');
                fixture.kept(&[7]);
                fixture.kept(&[7, 7]);
                assert!(clone.is_dir());
                lines(fixture.clean("s1", &[8, 7]));
                assert!(!clone.exists());
            }
        }
    }

    /// The parts of a split share an issue: what shows a PR to be of the
    /// issue doesn't make it the other part's.
    #[test]
    fn another_parts_pr_completes_and_frees_nothing() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.split_s3();
            fixture.part_of(8, 4);
            fixture.merge(8, 'b');
            fixture.change("s3", |step| {
                (step.mr, step.head) = (vec![fixture.pr(8)], vec![sha('b')]);
            });
            let clone = fixture.clone_of("s4", "s4");
            for refused in [
                fixture.record("s4", "merged", &[8], 'b'),
                fixture.clean("s4", &[8]),
            ] {
                let why = refused.expect_err("the other part's");
                assert!(why.contains("it is step s3's"), "{why}");
            }
            assert!(clone.is_dir());
            assert_eq!(fixture.row("s4").state, StepState::Doing);
        }
    }

    /// A PR that the rounds of two parts name completes and frees
    /// neither until a row has it, and then only that row's part.
    #[test]
    fn a_pr_two_parts_name_is_its_rows() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.split_s3();
            fixture.part_of(8, 4);
            fixture.merge(8, 'b');
            let clone = fixture.pushed_clone("s4");
            for step in ["s3", "s4"] {
                fixture.round_names(step, &[8]);
            }
            for step in ["s3", "s4"] {
                let why = fixture
                    .record(step, "merged", &[8], 'b')
                    .expect_err("claimed by both");
                assert!(why.contains("records name it too"), "{why}");
            }
            fixture.change("s4", |step| step.state = StepState::Done);
            let why = fixture.kept_of("s4", &[]);
            assert!(why.contains("records name it too"), "{why}");
            fixture.change("s3", |step| {
                (step.mr, step.head) = (vec![fixture.pr(8)], vec![sha('b')]);
            });
            for prs in [&[][..], &[8]] {
                fixture.kept_of("s4", prs);
            }
            assert!(clone.is_dir());
            let own = fixture.pushed_clone("s3");
            fixture.change("s3", |step| step.state = StepState::Merged);
            lines(fixture.clean("s3", &[]));
            assert!(!own.exists());
        }
    }

    /// A reserved PR the forge doesn't find is not there only when its project
    /// can be read: else the step's set is unknown.
    #[test]
    fn a_reserved_pr_that_cant_be_read_holds_the_step() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.merge(7, 'a');
            let reserve = |pr: &str| {
                let text = format!("2026-01-01T00:00:00Z\t{},{pr}\n", fixture.pr(7));
                fs::write(fixture.dir("s1").join("round-1"), text).expect("reservation");
            };
            let n = names(kind);
            reserve(&format!("{}{}8", n.lib, n.change));
            fixture.waits_unrecorded();
            let clone = fixture.pushed_clone("s1");
            fixture.change("s1", |step| step.state = StepState::Merged);
            let why = fixture.kept(&[]);
            assert!(why.contains("cannot read"), "{why}");
            assert!(clone.is_dir());
            reserve(&fixture.pr(99));
            lines(fixture.clean("s1", &[]));
            assert!(!clone.exists());
        }
    }

    /// A record carried from an earlier session names its PRs only once it is
    /// verified, so nothing is freed or recorded before.
    #[test]
    fn an_unverified_record_holds_the_step() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.part_of(8, 2);
            fixture.merge(7, 'a');
            fixture.round_names("s1", &[7, 8]);
            let carried = Inputs::file(1);
            write_carried(&fixture.dir("s1"), std::slice::from_ref(&carried)).expect("carried");
            fixture.waits_unrecorded();
            let clone = fixture.pushed_clone("s1");
            for state in [StepState::Merged, StepState::Done] {
                fixture.change("s1", |step| step.state = state);
                let why = fixture.kept(&[]);
                assert!(why.contains("are not verified"), "{why}");
            }
            // Posted, it is verified on the way, and names the open sibling.
            fixture.post_record("s1", 7);
            let why = fixture.kept(&[]);
            assert!(why.contains("is not merged"), "{why}");
            assert!(clone.is_dir());
        }
    }

    /// A reserved PR that is there, its target or its compare not found, is
    /// no missing one, whichever PR of its project can be read.
    #[test]
    fn a_reserved_pr_whose_target_is_gone_holds_the_step() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.merge(7, 'a');
            fixture.part_of(8, 2);
            let mut state = fixture.looped.world.forge.state();
            state.part_gone.insert(fixture.pr(8));
            drop(state);
            let prs = format!(
                "2026-01-01T00:00:00Z\t{},{}\n",
                fixture.pr(7),
                fixture.pr(8)
            );
            fs::write(fixture.dir("s1").join("round-1"), prs).expect("reservation");
            fixture.waits_unrecorded();
            let clone = fixture.pushed_clone("s1");
            fixture.change("s1", |step| step.state = StepState::Merged);
            let why = fixture.kept(&[]);
            assert!(
                why.contains(&format!("cannot read {}", fixture.pr(8))),
                "{why}"
            );
            assert!(clone.is_dir());
        }
    }

    /// Right after a continuation, a PR that a carried record of another part
    /// names completes and frees neither part until that record is verified.
    #[test]
    fn another_parts_unverified_record_holds_its_pr() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.split_s3();
            fixture.part_of(8, 4);
            fixture.merge(8, 'b');
            let record = Inputs::file(1);
            for step in ["s3", "s4"] {
                fixture.round_names(step, &[8]);
                write_carried(&fixture.dir(step), std::slice::from_ref(&record)).expect("carried");
            }
            for (step, other) in [("s3", "s4"), ("s4", "s3")] {
                // Its own record is verified, and the other part's is not.
                fixture.post_record(step, 8);
                write_carried(&fixture.dir(other), std::slice::from_ref(&record)).expect("carried");
                let waits = fixture.record(step, "merged", &[8], 'b').expect("line");
                assert_eq!(waits.code, 3, "{:?}", waits.lines);
                let text = waits.lines.join("\n");
                assert!(text.contains(&format!("step {other}, carried")), "{text}");
                assert_eq!(fixture.row(step).state, StepState::Doing);
                for begun in ["recording.json", "unrecorded"] {
                    fs::remove_file(fixture.dir(step).join(begun)).expect("begun");
                }
                let clone = fixture.pushed_clone(step);
                fixture.change(step, |step| step.state = StepState::Done);
                let why = fixture.kept_of(step, &[]);
                assert!(why.contains(&format!("step {other}, carried")), "{why}");
                assert!(clone.is_dir());
                fixture.change(step, |step| step.state = StepState::Doing);
            }
            // Verified, it claims the PR as any record does.
            write_carried(&fixture.dir("s3"), &[]).expect("verified");
            let why = fixture.record("s4", "merged", &[8], 'b');
            assert!(why.expect_err("both").contains("records name it too"));
        }
    }

    /// A carried ended call that was never posted names no PR, so with the
    /// round's record verified it holds nothing.
    #[test]
    fn an_unverified_ended_call_holds_nothing() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.merge(7, 'a');
            fixture.round_names("s1", &[7]);
            fixture.post_record("s1", 7);
            let dir = fixture.dir("s1");
            let record = Inputs::file(1);
            let text = fs::read_to_string(dir.join(&record)).expect("record");
            let times = ("2026-01-01T00:00:00Z", "2026-01-01T00:01:00Z");
            let (call, ended) =
                inputs::ended_call(&text, (1, "codex"), ("codex", 1), times, "stopped");
            fs::write(dir.join(&call), ended).expect("call");
            write_carried(&dir, &[record, call.clone()]).expect("carried");
            let clone = fixture.pushed_clone("s1");
            lines(fixture.record("s1", "merged", &[7], 'a'));
            assert_eq!(fixture.row("s1").state, StepState::Merged);
            let carried = fs::read_to_string(dir.join("carried")).expect("carried");
            assert!(carried.ends_with(&format!("{call}\n")), "{carried}");
            lines(fixture.clean("s1", &[]));
            assert!(!clone.exists());
        }
    }

    /// A commit made in a repository a link of the clones directory leads to
    /// shows no PR to be the step's; one made in a clone there does.
    #[test]
    fn a_link_shows_no_pr_to_be_the_steps() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.merge(7, 'a');
            let made = |clone: &Path| {
                git(clone, &["init", "-q", "-b", "own"]);
                let url = format!("https://forge.test/{}.git", names(kind).app);
                git(clone, &["remote", "add", "origin", &url]);
                commit(clone, "one");
            };
            let outside = fixture.looped.world.scratch().join("outside");
            fs::create_dir(&outside).expect("outside");
            made(&outside);
            let head = fs::read_to_string(outside.join(".git/refs/heads/own")).expect("head");
            let forge = &fixture.looped.world.forge;
            forge.add_change(&fixture.pr(8), "own", head.trim());
            fixture.merge(8, 'b');
            let set_head = |head: &str| {
                let mut state = forge.state();
                let change = state.changes.get_mut(&fixture.pr(8)).expect("pr");
                head.trim().clone_into(&mut change.head);
                drop(state);
            };
            set_head(&head);
            let link = cleaning::new_clone_dir(&fixture.dir("s3"), "link").expect("link");
            fs::remove_dir(&link).expect("link");
            std::os::unix::fs::symlink(&outside, &link).expect("link");
            let why = fixture.clean("s3", &[8]).expect_err("only a link");
            assert!(why.contains("is not shown to be step s3's"), "{why}");
            assert!(fs::symlink_metadata(&link).is_ok());

            let clone = cleaning::new_clone_dir(&fixture.dir("s3"), "s3").expect("clone");
            made(&clone);
            let head = fs::read_to_string(clone.join(".git/refs/heads/own")).expect("head");
            set_head(&head);
            lines(fixture.clean("s3", &[8]));
            assert!(!clone.exists());
        }
    }

    /// A landing that lost the outcome of its second merge records what that
    /// merged, though the first PR can't be read, and says that too.
    #[test]
    fn a_lost_second_merge_is_judged_past_an_unread_first_pr() {
        for kind in KINDS {
            for unread in [true, false] {
                let fixture = Fixture::new(kind);
                let (first, second) = (fixture.pr(7), fixture.pr(8));
                fixture.merge(7, 'a');
                fixture.part_of(8, 2);
                fixture.change("s1", |step| {
                    (step.mr, step.head) = (
                        vec![first.clone(), second.clone()],
                        vec![sha('a'), sha('b')],
                    );
                });
                reviewed_at(&fixture.dir("s1"), &format!("{},{}", sha('a'), sha('b')));
                let mut state = fixture.looped.world.forge.state();
                state.trees.insert(sha('b'), "reviewed".to_owned());
                state.trees.insert(sha('d'), "other".to_owned());
                drop(state);
                let sent = SentMerge {
                    pr: second.clone(),
                    head: sha('b'),
                    agreed: sha('b'),
                    queue: false,
                    at: fixture.looped.world.pace.now(),
                };
                let file = fixture.dir("s1").join("merge-sent.tsv");
                fs::write(&file, sent.line()).expect("sent");
                fixture.merge(8, 'd');
                // Unread, or read as merged with no commit id yet.
                let read = format!("read_change {first}");
                if unread {
                    fixture.deny(&read, true);
                } else {
                    fixture.commit_shown(7, false);
                }
                let (_, recorded) = fixture.lands_heard(false);
                let blocked = format!(
                    "blocked s1 {second} merged at {}, not at {}",
                    sha('d'),
                    sha('b')
                );
                assert!(recorded[0].starts_with(&blocked), "{recorded:?}");
                let last = recorded.last().expect("line");
                assert!(
                    last.starts_with("blocked s1 its landing has no result: ")
                        && last.contains(&first),
                    "{last}"
                );
                // The comparison reads the step's other PRs.
                let standing = if unread { "uncompared" } else { "differs" };
                let note = format!(
                    "merged elsewhere {second} {} {} not {} {standing}",
                    sha('d'),
                    sha('c'),
                    sha('b')
                );
                assert_eq!(fixture.row("s1").note, note);
                assert_eq!(fixture.waiting(), usize::from(!unread));
                assert!(!fixture.starts_s2());
                assert!(file.exists());

                fixture.deny(&read, false);
                fixture.commit_shown(7, true);
                fixture.lands();
                assert!(fixture.row("s1").note.ends_with(" differs"));
                assert_eq!(fixture.waiting(), 1);
                fixture.settle();
                let output = fixture.lands();
                assert_eq!(output.last().map(String::as_str), Some("already-merged s1"));
                assert_eq!(fixture.waiting(), 0);
                assert!(fixture.starts_s2());
            }
        }
    }

    /// A read or a comparison that fails between the question and its answer
    /// takes neither back: the answer settles the merge, asked about once.
    #[test]
    fn a_failure_after_the_question_leaves_it_to_be_settled() {
        for kind in KINDS {
            for by_landing in [false, true] {
                let fixture = Fixture::new(kind);
                fixture.trees('d', false);
                fixture.merge(7, 'd');
                fixture.lands();
                let note = fixture.row("s1").note;
                assert!(note.ends_with(" differs"), "{note}");
                if by_landing {
                    fixture.deny("first_same", true);
                    let output = fixture.lands();
                    let last = output.last().expect("line");
                    assert!(last.contains(", and can't be compared: "), "{last}");
                    fixture.deny("first_same", false);
                } else {
                    fixture.deny("read_change", true);
                    let (pr, at, not) = (fixture.pr(7), sha('d'), sha('a'));
                    let claim = format!("blocked {pr} merged at {at}, not at {not}");
                    lines(fixture.record_landed("s1", ("agreed", &claim), &[7], 'a'));
                    fixture.deny("read_change", false);
                }
                assert_eq!(fixture.row("s1").note, note);
                assert_eq!(fixture.waiting(), 1);
                assert!(!fixture.starts_s2());
                fixture.settle();
                assert!(fixture.starts_s2());
                let output = fixture.lands();
                assert_eq!(output.last().map(String::as_str), Some("already-merged s1"));
                assert_eq!(fixture.waiting(), 0);
            }
        }
    }

    /// An owner's landing line is held to the forge: a merge it does not show
    /// is neither noted nor asked about, by either verdict.
    #[test]
    fn a_claimed_merge_the_forge_does_not_show_asks_nothing() {
        for kind in KINDS {
            for (verdict, merged) in [
                ("agreed", None),
                ("agreed", Some('a')),
                ("merged", Some('a')),
            ] {
                let fixture = Fixture::new(kind);
                fixture.trees('d', false);
                if let Some(head) = merged {
                    fixture.merge(7, head);
                }
                let pr = fixture.pr(7);
                let claim = format!("blocked {pr} merged at {}, not at {}", sha('d'), sha('a'));
                let recorded = lines(fixture.record_landed("s1", (verdict, &claim), &[7], 'a'));
                assert_eq!(recorded.last(), Some(&format!("next {verdict}")));
                assert_eq!(
                    (fixture.waiting(), fixture.row("s1").note),
                    (0, String::new())
                );
            }
            // What the forge does show is asked about once; what can't be read
            // holds the step and asks nobody.
            for denied in [false, true] {
                let fixture = Fixture::new(kind);
                fixture.trees('d', false);
                fixture.merge(7, 'd');
                fixture.deny("read_change", denied);
                let pr = fixture.pr(7);
                let claim = format!("blocked {pr} merged at {}, not at {}", sha('d'), sha('a'));
                lines(fixture.record_landed("s1", ("agreed", &claim), &[7], 'a'));
                let (end, asked) = if denied {
                    (" uncompared", 0)
                } else {
                    (" differs", 1)
                };
                assert!(fixture.row("s1").note.ends_with(end));
                assert_eq!(fixture.waiting(), asked);
                assert!(!fixture.starts_s2());
            }
        }
    }

    /// A landed row whose PR merged at another head keeps its clones, unless
    /// that head makes the same change; so does a comparison that fails.
    #[test]
    fn clean_compares_the_merged_head_with_the_rows() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.merge(7, 'd');
            fixture.change("s1", |step| step.state = StepState::Merged);
            let clone = fixture.clone_of("s1", "s1");
            git(&clone, &["update-ref", "refs/remotes/origin/leaf", "HEAD"]);
            fixture.trees('d', false);
            let why = fixture.kept(&[]);
            assert!(why.contains(&format!("merged at {}", sha('d'))), "{why}");
            fixture.trees('d', true);
            fixture.deny("first_same", true);
            let why = fixture.kept(&[]);
            assert!(why.contains("can't be compared"), "{why}");
            assert!(clone.is_dir());
            fixture.deny("first_same", false);
            lines(fixture.clean("s1", &[]));
            assert!(!clone.exists());
        }
    }

    /// Line-ending attributes, as larch's own repository has, keep no clean
    /// clone (#9973); work found nowhere else still does.
    #[test]
    fn clean_reads_a_clone_with_line_ending_attributes() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.merge(7, 'a');
            fixture.change("s1", |step| step.state = StepState::Merged);
            let pushed = |word| {
                let clone = fixture.clone_of("s1", word);
                fs::write(clone.join(".gitattributes"), "* text=auto eol=lf\n").expect("file");
                commit(&clone, "two");
                git(&clone, &["update-ref", "refs/remotes/origin/leaf", "HEAD"]);
                clone
            };
            let gone = pushed("gone");
            // A marked file that is not there, as in a sparse checkout, has no
            // edit to lose.
            git(&gone, &["update-index", "--skip-worktree", "one"]);
            fs::remove_file(gone.join("one")).expect("file");
            let (assumed, skipped) = (pushed("assumed"), pushed("skipped"));
            git(&assumed, &["update-index", "--assume-unchanged", "one"]);
            git(&skipped, &["update-index", "--skip-worktree", "one"]);
            for marked in [&assumed, &skipped] {
                fs::write(marked.join("one"), "mine").expect("file");
            }
            let hidden =
                "a file marked assume-unchanged or skip-worktree, where git shows no change: one";
            // A file name with a line break makes no second line.
            let broken = pushed("broken");
            let name = "one\r\nunrecorded s2";
            commit(&broken, name);
            git(&broken, &["update-ref", "refs/remotes/origin/leaf", "HEAD"]);
            git(&broken, &["update-index", "--skip-worktree", name]);
            let escaped = format!("{hidden}\\r\\nunrecorded s2");
            let (modified, staged, untracked, ahead) = (
                pushed("modified"),
                pushed("staged"),
                pushed("untracked"),
                pushed("ahead"),
            );
            fs::write(modified.join("one"), "mine").expect("file");
            fs::write(staged.join("one"), "mine").expect("file");
            git(&staged, &["add", "."]);
            fs::write(untracked.join("new"), "mine").expect("file");
            commit(&ahead, "three");
            let cleaned = lines(fixture.clean("s1", &[]));
            for (clone, why) in [
                (&modified, "uncommitted changes"),
                (&staged, "uncommitted changes"),
                (&untracked, "uncommitted changes"),
                (&ahead, "commits not pushed on refs/heads/leaf"),
                (&assumed, hidden),
                (&skipped, hidden),
                (&broken, &escaped),
            ] {
                let kept = format!("kept {} {why}", clone.display());
                assert!(cleaned.contains(&kept), "{cleaned:?}");
                assert!(clone.is_dir());
            }
            assert!(!gone.exists(), "{cleaned:?}");
            assert!(!cleaned.iter().any(|line| line.contains(['\r', '\n'])));
        }
    }

    /// The test above, run again in a process whose environment names another
    /// worktree and index: it passes only if every read is of the clone.
    #[test]
    fn clean_reads_the_clone_whatever_the_environment_names() {
        let other = tempfile::tempdir().expect("other");
        git(other.path(), &["init", "-q"]);
        git(other.path(), &["read-tree", "--empty"]);
        let (_, module) = module_path!().split_once("::").expect("a crate's module");
        let mut command =
            std::process::Command::new(std::env::current_exe().expect("test executable")); // lint-subprocess-via-runner: ok test-only child
        let output = command
            .args([
                &format!("{module}::clean_reads_a_clone_with_line_ending_attributes"),
                "--exact",
            ])
            .env("GIT_WORK_TREE", other.path())
            .env("GIT_INDEX_FILE", other.path().join(".git/index"))
            .output()
            .expect("the test above");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{text}");
        assert!(text.contains(" 1 passed"), "{text}");
    }

    /// An owner cleans after its own landing, before its hand-back replaces a
    /// predecessor's head in the state (#9973), or records the first. A head
    /// that a landing was given but did not merge, or that none was given,
    /// frees nothing.
    #[test]
    fn an_owners_clean_takes_the_head_its_landing_merged() {
        for kind in KINDS {
            for (conclusion, merged, in_row) in [
                (Conclusion::Success, None, true),
                (Conclusion::Failure, Some('b'), true),
                (Conclusion::Failure, Some('d'), true),
                (Conclusion::Success, None, false),
                (Conclusion::Failure, Some('d'), false),
            ] {
                let frees = merged.is_none();
                let fixture = Fixture::new(kind);
                if !in_row {
                    fixture.change("s1", |step| {
                        step.state = StepState::Doing;
                        step.mr.clear();
                        step.head.clear();
                    });
                }
                let head = fixture.row("s1").head;
                fixture.trees('b', false);
                fixture.trees('d', false);
                let app = names(kind).app;
                let world = &fixture.looped.world;
                let checks = vec![vec![check("test", conclusion)]];
                world.forge.script_checks(app, &sha('b'), checks);
                {
                    let mut state = world.forge.state();
                    state.changes.get_mut(&fixture.pr(7)).expect("pr").head = sha('b');
                    let config = format!("{app}:{}:.gitlab-ci.yml", sha('b'));
                    state.contents.insert(config, b"test: {}".to_vec());
                }
                reviewed_at(&fixture.dir("s1"), &sha('b'));
                let clone = fixture.pushed_clone("s1");
                let output = block_on(land(
                    world.dyn_forge(),
                    &world.pace,
                    &fixture.run,
                    &FakeWorkspace::default(),
                    "s1",
                    Some((vec![fixture.pr(7)], vec![sha('b')])),
                ))
                .expect("land");
                let last = output.last().expect("line");
                assert_eq!(last == "merged s1", frees, "{output:?}");
                fixture.round_names("s1", &[7]);
                if let Some(head) = merged {
                    fixture.merge(7, head);
                }
                assert_eq!(fixture.row("s1").head, head);
                if frees {
                    lines(fixture.clean("s1", &[7]));
                    assert!(!clone.exists());
                } else {
                    let why = fixture.clean("s1", &[7]).expect_err("not agreed");
                    let shown = if in_row {
                        format!("not at {}", sha('a'))
                    } else {
                        "has an agreed head for it".to_owned()
                    };
                    assert!(why.contains(&shown), "{why}");
                    assert!(clone.is_dir());
                }
            }
        }
    }

    /// A directory with no repository goes only when it holds nothing but
    /// marked build output, and a commit only a tag of the clone's own names
    /// keeps the clone. A tag the remote has, off its branches, does not.
    #[test]
    fn clean_keeps_unknown_files_and_the_clones_own_tags() {
        let fixture = Fixture::new(ForgeKind::GitHub);
        fixture.merge(7, 'a');
        fixture.change("s1", |step| step.state = StepState::Merged);
        let made = |word| cleaning::new_clone_dir(&fixture.dir("s1"), word).expect("clone");
        let (files, built, unmarked, empty) = (
            made("files"),
            made("built"),
            made("unmarked"),
            made("empty"),
        );
        fs::write(files.join("mine"), "mine").expect("file");
        for clone in [&built, &unmarked] {
            fs::create_dir(clone.join("target")).expect("target");
        }
        fs::write(built.join("target/CACHEDIR.TAG"), "").expect("mark");

        let origin = fixture.looped.world.scratch().join("origin");
        fs::create_dir(&origin).expect("origin");
        git(&origin, &["init", "-q", "-b", "main"]);
        commit(&origin, "one");
        commit(&origin, "release");
        git(&origin, &["tag", "-a", "v1", "-m", "v1"]);
        git(&origin, &["tag", "v1-light"]);
        git(&origin, &["reset", "-q", "--hard", "HEAD~1"]);
        let cloned = |word| {
            let clone = made(word);
            git(&clone, &["clone", "-q", &origin.display().to_string(), "."]);
            clone
        };
        let (fetched, light, annotated) = (cloned("fetched"), cloned("light"), cloned("annotated"));
        let detached = cloned("detached");
        git(&detached, &["checkout", "-q", "v1"]);
        // What a link leads to is not looked at, and stays.
        let dirty = fixture.looped.world.scratch().join("dirty");
        fs::create_dir(&dirty).expect("dirty");
        git(&dirty, &["init", "-q", "-b", "main"]);
        fs::write(dirty.join("mine"), "mine").expect("file");
        let link = made("link");
        fs::remove_dir(&link).expect("link");
        std::os::unix::fs::symlink(&dirty, &link).expect("link");
        for (clone, tag) in [
            (&light, &["tag", "own"][..]),
            (&annotated, &["tag", "-a", "own", "-m", "own"][..]),
        ] {
            commit(clone, "two");
            git(clone, tag);
            git(clone, &["reset", "-q", "--hard", "HEAD~1"]);
        }
        let cleaned = lines(fixture.clean("s1", &[]));
        for (clone, why) in [
            (&files, "files and no `.git` that can be read"),
            (&unmarked, "a `target` cargo did not mark, and no `.git`"),
            (&light, "commits not pushed on refs/tags/own"),
            (&annotated, "commits not pushed on refs/tags/own"),
        ] {
            let kept = format!("kept {} {why}", clone.display());
            assert!(cleaned.contains(&kept), "{cleaned:?}");
            assert!(clone.is_dir());
        }
        for gone in [&built, &empty, &fetched, &detached, &link] {
            assert!(fs::symlink_metadata(gone).is_err(), "{cleaned:?}");
        }
        assert!(dirty.join("mine").is_file());
    }

    /// No merge is recorded, by hand-back or by landing, while the forge
    /// names no full commit id of it.
    #[test]
    fn a_merge_with_no_commit_yet_is_recorded_once_it_has_one() {
        for kind in KINDS {
            for landing in [false, true] {
                let fixture = Fixture::new(kind);
                fixture.merge(7, 'a');
                fixture.commit_shown(7, false);
                if landing {
                    let output = fixture.lands();
                    let last = output.last().expect("line");
                    assert!(!last.contains("merged s1"), "{output:?}");
                } else {
                    let waits = fixture.record("s1", "merged", &[7], 'a').expect("line");
                    assert_eq!(waits.code, 3, "{:?}", waits.lines);
                }
                assert_eq!(fixture.row("s1").state, StepState::Agreed);
                fixture.commit_shown(7, true);
                if landing {
                    let output = fixture.lands();
                    assert_eq!(output.last().map(String::as_str), Some("already-merged s1"));
                } else {
                    lines(fixture.record("s1", "merged", &[7], 'a'));
                }
                assert_eq!(fixture.row("s1").state, StepState::Merged);
            }
        }
    }

    /// A refusal ends the recording that a failed read left, so a corrected
    /// hand-back is recorded.
    #[test]
    fn a_refused_merged_hand_back_can_be_corrected() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.part_of(8, 4);
            fixture.deny("read_change", true);
            let failed = fixture.record("s3", "merged", &[8], 'b').expect("line");
            assert_eq!(failed.code, 3, "{:?}", failed.lines);
            fixture.deny("read_change", false);
            let open = fixture.record("s3", "merged", &[8], 'b').expect_err("open");
            assert!(open.contains("is not merged"), "{open}");
            for left in ["recording.json", "unrecorded"] {
                assert!(!fixture.dir("s3").join(left).exists(), "{left}");
            }
            let recorded = lines(fixture.record("s3", "agreed", &[8], 'b'));
            assert_eq!(recorded.last().map(String::as_str), Some("next agreed"));
        }
    }

    /// A `merged` hand-back of another change is listed and asked about as a
    /// landing's is, and a landing after it finds both.
    #[test]
    fn a_merged_hand_back_of_another_change_asks_the_landings_question() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.trees('d', false);
            fixture.merge(7, 'd');
            let recorded = lines(fixture.record("s1", "merged", &[7], 'a'));
            assert!(
                recorded.contains(&"question s1 q1".to_owned()),
                "{recorded:?}"
            );
            let entry = format!(
                "merged elsewhere {} {} {} not {} differs",
                fixture.pr(7),
                sha('d'),
                sha('c'),
                sha('a')
            );
            assert_eq!(fixture.row("s1").note, entry);
            let waiting = fixture.run.waiting().expect("waiting");
            assert_eq!(
                (waiting.len(), waiting[0].holds.join(",")),
                (1, "s1".to_owned())
            );
            fixture.lands();
            assert_eq!(fixture.row("s1").note, entry);
            assert_eq!(fixture.run.waiting().expect("waiting"), waiting);
        }
    }

    /// A landing whose result was lost records a merge at another head as one
    /// that was heard does, before the operator settles it and after.
    #[test]
    fn a_lost_landing_records_a_merge_at_another_head() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.trees('d', false);
            fixture.merge(7, 'd');
            fixture.lands_heard(false);
            assert!(fixture.row("s1").note.ends_with(" differs"));
            assert_eq!(fixture.waiting(), 1);
            assert!(!fixture.starts_s2());
            fixture.settle();
            fixture.lands_heard(false);
            let row = fixture.row("s1");
            assert_eq!((row.state, row.head), (StepState::Merged, vec![sha('a')]));
            assert!(row.note.ends_with(" settled q1"), "{}", row.note);
            assert!(fixture.starts_s2());
        }
    }

    /// An agreed step with a PR closes only on its merge, as `step merged`.
    #[test]
    fn an_agreed_step_closes_only_once_its_pr_merged() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.op("close", "s1").expect_err("open");
            assert_eq!(fixture.row("s1").state, StepState::Agreed);
            fixture.merge(7, 'd');
            fixture.op("close", "s1").expect_err("at another head");
            fixture.merge(7, 'a');
            fixture.op("close", "s1").expect("merged");
            assert_eq!(fixture.row("s1").state, StepState::Done);

            let fixture = Fixture::new(kind);
            fixture.change("s1", |step| (step.mr, step.head) = (Vec::new(), Vec::new()));
            fixture.op("close", "s1").expect("no PR");

            // A row that lost its head shows no agreement to compare.
            let fixture = Fixture::new(kind);
            fixture.merge(7, 'a');
            fixture.change("s1", |step| step.head = Vec::new());
            for operation in ["close", "merged"] {
                fixture.op(operation, "s1").expect_err("no head");
            }
            assert_eq!(fixture.row("s1").state, StepState::Agreed);
        }
    }

    /// A recording that stopped between the state and its receipt goes on from
    /// what the forge showed the first time, with the forge down.
    #[test]
    fn a_stopped_merged_recording_goes_on_from_its_outcome() {
        for kind in KINDS {
            for same in [true, false] {
                let fixture = Fixture::new(kind);
                fixture.trees('d', same);
                fixture.merge(7, 'd');
                let receipt = fixture.dir("s1").join("recorded.tsv");
                fs::create_dir(&receipt).expect("no receipt");
                fixture
                    .record("s1", "merged", &[7], 'a')
                    .map(drop)
                    .expect_err("no receipt");
                fs::remove_dir(&receipt).expect("receipt");
                fixture.deny("read_change", true);
                let recorded = lines(fixture.record("s1", "merged", &[7], 'a'));
                let next = if same { "next merged" } else { "next agreed" };
                assert_eq!(recorded.last().map(String::as_str), Some(next));
                let row = fixture.row("s1");
                let (state, head) = if same {
                    (StepState::Merged, sha('d'))
                } else {
                    (StepState::Agreed, sha('a'))
                };
                assert_eq!((row.state, row.head), (state, vec![head]));
                assert_eq!(
                    row.note.matches("merged elsewhere").count(),
                    usize::from(!same)
                );
                assert_eq!(fixture.waiting(), usize::from(!same));
            }
        }
    }

    /// The merge asked about before the forge named its commit is the same
    /// one after.
    #[test]
    fn a_merge_whose_commit_comes_late_is_asked_about_once() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.trees('d', false);
            fixture.merge(7, 'd');
            fixture.commit_shown(7, false);
            fixture.lands();
            assert_eq!(fixture.waiting(), 1);
            fixture.commit_shown(7, true);
            fixture.lands();
            assert_eq!(fixture.waiting(), 1);
        }
    }

    /// The next session finds the merge of another change still held, with its
    /// one question, and settling that frees the dependent.
    #[test]
    fn the_next_session_holds_and_frees_what_waits_for_another_change() {
        for kind in KINDS {
            let mut fixture = Fixture::new(kind);
            for number in 2..=4 {
                let issue = format!("{}#{number}", names(kind).app);
                let mut state = fixture.looped.world.forge.state();
                let leaf = state.issues.get_mut(&issue).expect("leaf");
                leaf.parent = Some(names(kind).epic.to_owned());
                drop(state);
            }
            fixture.trees('d', false);
            fixture.merge(7, 'd');
            fixture.lands();
            fixture.change("s3", |step| step.state = StepState::Todo);
            fixture.run.write("running", "").expect("running");
            checkpoint(&fixture.looped, &fixture.run).expect("checkpoint");
            let text = "#### Where the run stands\ns1 waits.\n#### First\nAsk.\n#### Instructions\nnone.\n";
            end(&fixture.looped, &fixture.run, "next", text);
            fixture.run = session_two(&fixture.looped).0;
            assert!(fixture.row("s1").note.ends_with(" differs"));
            assert_eq!(fixture.waiting(), 1);
            assert!(!fixture.starts_s2());
            fixture.lands();
            assert_eq!(fixture.waiting(), 1);
            fixture.settle();
            assert!(fixture.starts_s2());
        }
    }
}
