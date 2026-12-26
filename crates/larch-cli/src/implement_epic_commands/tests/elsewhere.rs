//! A step is merged, and its clones deleted, only on what the forge shows
//! (#9788), on both fake forges: a merge at another head than the agreed one,
//! the `merged` hand-back, and cleaning on evidence.
#[cfg(test)]
mod elsewhere_tests {
    use super::super::{
        FakeWorkspace, block_on, check, lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names, reviewed_at,
    };
    use crate::implement_epic_commands::{
        CleanArgs, Outcome, Run, StepArgs, StepOnlyArgs,
        attempts::{land, record_landing},
        binding::Pace,
        cleaning::{self, clean_step},
        looping::record_answer,
        steps,
    };
    use larch_core::implement_epic::{
        ci::Conclusion,
        forge::{ChangeState, ForgeKind, MergeResult},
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

        /// `land`, then `land-record`: the landing's lines.
        fn lands(&self) -> Vec<String> {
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
            let output = block_on(landing).expect("land");
            block_on(record_landing(
                world.dyn_forge(),
                &world.pace,
                &self.run,
                "s1",
                &output.join("\n"),
            ))
            .expect("record");
            output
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
            let list = |item: &dyn Fn(u32) -> String| {
                let items: Vec<String> = prs.iter().map(|pr| item(*pr)).collect();
                items.join(",")
            };
            let heads = list(&|_| sha(head));
            let merged = verdict == "merged";
            let (commits, landing) = if merged {
                (list(&|_| sha('c')), "merged")
            } else {
                ("-".to_owned(), "-")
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
            for queue in [None, Some(false), Some(true)] {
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
                for _ in 0..2 {
                    let output = fixture.lands();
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
            let cleaned = block_on(clean_step(forge, &fixture.run, "s1")).expect("clean");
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
}
