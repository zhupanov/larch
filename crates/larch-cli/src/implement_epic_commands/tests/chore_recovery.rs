//! A chore's branch deletions and its recovery (#9779): a branch goes only
//! when no open change needs it, and a rerun finishes an action that was cut
//! off without repeating what it did.
#[cfg(test)]
mod chore_recovery_tests {
    use super::super::{World, block_on, names};
    use crate::implement_epic_commands::scripted::run_chore;
    use larch_core::implement_epic::{
        chore,
        forge::{AccessTier, Account, Branch, ChangeState, Comment, ForgeKind},
        table::{StateTable, Step, StepKind},
    };
    use larch_test_support::{CallHook, FakeRunForge};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    /// The tip of the branch `old`.
    const TIP: &str = "a11cea11cea11cea11cea11cea11cea11cea11ce";
    /// Another commit.
    const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    /// The writes that act, each with the read that shows its effect and the
    /// number of its action.
    const EFFECTS: [(&str, &str, usize); 3] = [
        ("close_change", "read_change", 1),
        ("delete_branch", "branch", 2),
        ("set_status", "read_issue", 3),
    ];

    /// A note the outbound redaction changes.
    fn leaked() -> String {
        format!("leaked ghp_{}", "a1".repeat(20))
    }

    /// Step `s1`: a chore that closes PR 5 on the branch `old`, deletes the
    /// branch and closes issue 9.
    struct Chore {
        world: World,
        app: &'static str,
        pr: String,
        issue: String,
    }

    impl Chore {
        fn new(kind: ForgeKind) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            let forge = &world.forge;
            forge.add_project(n.app);
            let issue = format!("{}#8", n.app);
            forge.add_issue(&issue, "Clean up", "");
            forge.add_issue(&format!("{}#9", n.app), "Old", "");
            for login in ["ann", "run-bot"] {
                forge.set_tier(n.app, login, AccessTier::Write);
            }
            let pr = format!("{}{}5", n.app, n.change);
            forge.add_change(&pr, "old", TIP);
            forge.state().issues.get_mut(&issue).expect("issue").author = Some(Account {
                id: "id-ann".to_owned(),
                login: "ann".to_owned(),
            });
            branch_at(forge, n.app, TIP);
            world
                .run
                .save_table(&StateTable::new(vec![Step::new(
                    "s1",
                    StepKind::Chore,
                    Some(&issue),
                )]))
                .expect("table");
            let chore = Self {
                world,
                app: n.app,
                pr,
                issue,
            };
            chore.block(&[&chore.close(), &chore.delete(), &chore.close_issue()]);
            chore
        }

        fn close(&self) -> String {
            format!("close-pr {} old ready superseded", self.pr)
        }

        fn delete(&self) -> String {
            format!("delete-branch {} old", self.app)
        }

        fn close_issue(&self) -> String {
            format!("close-issue {}#9 stale", self.app)
        }

        fn block(&self, actions: &[&str]) {
            let body = format!(
                "{}\n```chore\n{}\n```\n",
                chore::CHORE_MARKER,
                actions.join("\n")
            );
            let mut state = self.world.forge.state();
            state.issues.get_mut(&self.issue).expect("issue").body = body;
        }

        /// Put a secret in the note of the last action.
        fn leak_in_issue_note(&self) {
            let issue = self.close_issue().replace("stale", &leaked());
            self.block(&[&self.close(), &self.delete(), &issue]);
        }

        /// Leave a comment by the run's own account on the step's issue.
        fn record(&self, id: &str, body: String) {
            let mut state = self.world.forge.state();
            let issue = state.issues.get_mut(&self.issue).expect("issue");
            issue.comments.push(Comment {
                id: id.to_owned(),
                author: "run-bot".to_owned(),
                author_id: "1".to_owned(),
                trusted: true,
                body,
                created_at: String::new(),
                system: false,
            });
            drop(state);
        }

        /// Its output lines, each cut to its first two words, and all of it.
        /// A run that stopped or was refused holds the step with a question
        /// that says how far every action came. Neither shows a secret.
        fn run(&self) -> (Vec<String>, String) {
            let outcome =
                block_on(run_chore(self.world.dyn_forge(), &self.world.run, "s1")).expect("chore");
            let stopped = outcome.lines.iter().any(|line| {
                ["stopped ", "refused ", "uncertain "]
                    .iter()
                    .any(|word| line.starts_with(word))
            });
            assert_eq!(outcome.code, u8::from(stopped), "{:?}", outcome.lines);
            let questions = self.world.run.waiting().expect("waiting");
            assert_eq!(!questions.is_empty(), stopped, "{:?}", outcome.lines);
            for row in &questions {
                assert_eq!(row.holds, ["s1"]);
                assert!(!row.why.contains("ghp_"), "{}", row.why);
                for line in &outcome.lines[..outcome.lines.len() - 1] {
                    assert!(row.why.contains(line.as_str()), "{line}: {}", row.why);
                }
            }
            assert!(!outcome.lines.join("\n").contains("ghp_"));
            self.world.run.save_waiting(&[]).expect("waiting");
            let short = |line: &String| {
                let words: Vec<&str> = line.split(' ').take(2).collect();
                words.join(" ")
            };
            (
                outcome.lines.iter().map(short).collect(),
                outcome.lines.join("\n"),
            )
        }

        fn set_pr(&self, to: ChangeState) {
            let mut state = self.world.forge.state();
            state.changes.get_mut(&self.pr).expect("pr").state = to;
        }

        fn calls(&self, prefix: &str) -> usize {
            let state = self.world.forge.state();
            state
                .calls
                .iter()
                .filter(|call| call.starts_with(prefix))
                .count()
        }

        fn has_branch(&self) -> bool {
            let key = format!("{}:old", self.app);
            self.world.forge.state().branches.contains_key(&key)
        }

        /// Run `act` once, right before the next call of `operation`.
        fn before(&self, operation: &str, act: impl FnOnce(&FakeRunForge) + Send + 'static) {
            let forge = self.world.forge.clone();
            let hook = CallHook(Box::new(move || act(&forge)));
            let mut state = self.world.forge.state();
            state.before.insert(operation.to_owned(), hook);
        }

        /// Fail one call of `operation` once `after` calls passed.
        fn fail(&self, operation: &str, after: u32) {
            let mut state = self.world.forge.state();
            state.pass_first.insert(operation.to_owned(), after);
            state.fail_times.insert(operation.to_owned(), 1);
        }

        /// A rerun finds everything done, each note, effect and marker once.
        fn assert_whole(&self) {
            assert_eq!(
                self.run().0,
                ["already 1", "already 2", "already 3", "chore s1"]
            );
            assert!(!self.has_branch());
            assert_eq!(self.calls("close-change "), 1);
            assert_eq!(self.calls("delete-branch "), 1);
            assert_eq!(self.calls(&format!("status {}#9 ", self.app)), 1);
            assert_eq!(self.calls(&format!("comment {}", self.pr)), 1);
            assert_eq!(self.calls(&format!("comment {}#9", self.app)), 1);
            // An attempt and a done comment for each action.
            assert_eq!(self.calls(&format!("comment {}", self.issue)), 6);
        }
    }

    fn branch_at(forge: &FakeRunForge, project: &str, tip: &str) {
        branch(forge, project, tip, false, false);
    }

    fn branch(forge: &FakeRunForge, project: &str, tip: &str, protected: bool, default: bool) {
        forge.state().branches.insert(
            format!("{project}:old"),
            Branch {
                head: tip.to_owned(),
                protected,
                default,
            },
        );
    }

    #[test]
    fn an_open_change_from_or_onto_the_branch_keeps_it() {
        type Set = fn(&Chore, &str);
        let cases: [(&str, Set); 3] = [
            ("6 is open from the branch", |chore, other| {
                chore.world.forge.add_change(other, "old", TIP);
            }),
            ("6 is open onto the branch", |chore, other| {
                chore.world.forge.add_change(other, "stacked", OTHER);
                let mut state = chore.world.forge.state();
                state.changes.get_mut(other).expect("change").base = "old".to_owned();
            }),
            ("only after the deletion", |chore, _| {
                chore.block(&[&chore.delete(), &chore.close()]);
            }),
        ];
        for kind in KINDS {
            for (part, set) in cases {
                let chore = Chore::new(kind);
                set(&chore, &format!("{}{}6", chore.app, names(kind).change));
                let (_, text) = chore.run();
                assert!(text.contains(part), "{text}");
                assert!(text.ends_with("chore s1 0 0"), "{text}");
                assert!(chore.has_branch());
                assert_eq!(chore.world.forge.state().calls, Vec::<String>::new());
            }
            // Nor when the branch goes missing between its read and the lists:
            // GitHub's lists tell, and on GitLab the last read does.
            let chore = Chore::new(kind);
            chore.block(&[&chore.delete()]);
            chore.set_pr(ChangeState::Closed);
            chore.before("open_changes", |forge| forge.state().branches.clear());
            if kind == ForgeKind::GitHub {
                let read = run_chore(chore.world.dyn_forge(), &chore.world.run, "s1");
                let why = block_on(read).expect_err("contradiction");
                assert!(why.contains("exists and that it is missing"), "{why}");
            } else {
                assert_eq!(chore.run().0, ["stopped 1", "chore s1"]);
            }
            assert_eq!(chore.calls("delete-branch "), 0);
            // A list that can't be read whole deletes nothing either.
            let chore = Chore::new(kind);
            chore.fail("open_changes", 0);
            block_on(run_chore(chore.world.dyn_forge(), &chore.world.run, "s1"))
                .expect_err("unread");
            assert_eq!(chore.world.forge.state().calls, Vec::<String>::new());
        }
    }

    #[test]
    fn a_branch_that_changed_after_the_guards_stays() {
        type Change = fn(&FakeRunForge, &str, &str);
        let cases: [(&str, Change); 4] = [
            ("bbbb now, no longer a11ce", |forge, app, _| {
                branch_at(forge, app, OTHER);
            }),
            ("protected or the default", |forge, app, _| {
                branch(forge, app, TIP, true, false);
            }),
            ("protected or the default", |forge, app, _| {
                branch(forge, app, TIP, false, true);
            }),
            ("5 is open from the branch", |forge, _, pr| {
                let mut state = forge.state();
                state.changes.get_mut(pr).expect("change").state = ChangeState::Open;
            }),
        ];
        for kind in KINDS {
            for (part, change) in cases {
                let chore = Chore::new(kind);
                // The deletion's own attempt is recorded after PR 5's close.
                let (app, pr) = (chore.app, chore.pr.clone());
                chore.before("close_change", {
                    let forge = chore.world.forge.clone();
                    move |_| {
                        let act = forge.clone();
                        let hook = CallHook(Box::new(move || change(&act, app, &pr)));
                        forge.state().before.insert("branch".to_owned(), hook);
                    }
                });
                let (short, text) = chore.run();
                assert_eq!(
                    short,
                    ["done 1", "stopped 2", "left 3", "chore s1"],
                    "{text}"
                );
                assert!(text.contains(part), "{text}");
                assert!(text.ends_with("chore s1 1 0"), "{text}");
                // Nor does a rerun delete it.
                let (short, text) = chore.run();
                assert_eq!(
                    short,
                    ["already 1", "refused 2", "left 3", "chore s1"],
                    "{text}"
                );
                assert!(chore.has_branch());
                assert_eq!(chore.calls("delete-branch "), 0);
            }
        }
    }

    #[test]
    fn a_reopened_pr_is_not_excused_by_its_done_comment() {
        for kind in KINDS {
            let chore = Chore::new(kind);
            chore.fail("delete_branch", 0);
            assert_eq!(chore.run().0[1], "stopped 2");
            let mut state = chore.world.forge.state();
            state.changes.get_mut(&chore.pr).expect("pr").state = ChangeState::Open;
            drop(state);
            let (_, text) = chore.run();
            assert!(text.contains("it was reopened"), "{text}");
            assert!(chore.has_branch());
        }
    }

    #[test]
    fn a_rerun_finishes_a_cut_off_action_without_repeating_it() {
        // The calls of a whole run: each action's attempt, note (none for the
        // deletion), effect and done comment.
        for kind in KINDS {
            for (operation, after, first) in [
                ("post_comment", 0, "stopped 1"),
                ("post_comment", 1, "stopped 1"),
                ("close_change", 0, "stopped 1"),
                ("post_comment", 2, "stopped 1"),
                ("post_comment", 3, "stopped 2"),
                ("delete_branch", 0, "stopped 2"),
                ("post_comment", 4, "stopped 2"),
                ("post_comment", 6, "stopped 3"),
                ("set_status", 0, "stopped 3"),
                ("post_comment", 7, "stopped 3"),
            ] {
                for note in ["superseded".to_owned(), leaked()] {
                    let chore = Chore::new(kind);
                    let close = chore.close().replace("superseded", &note);
                    let issue = chore.close_issue().replace("stale", &note);
                    chore.block(&[&close, &chore.delete(), &issue]);
                    chore.fail(operation, after);
                    let (short, text) = chore.run();
                    assert!(
                        short.contains(&first.to_owned()),
                        "{operation} {after}: {text}"
                    );
                    let (short, text) = chore.run();
                    assert_eq!(
                        short.last().map(String::as_str),
                        Some("chore s1"),
                        "{operation} {after}: {text}"
                    );
                    assert!(
                        !short.iter().any(|line| line.starts_with("stopped")),
                        "{operation} {after}: {text}"
                    );
                    chore.assert_whole();
                    let state = chore.world.forge.state();
                    let records = &state.issues[&chore.issue].comments;
                    assert!(!records.iter().any(|record| record.body.contains("ghp_")));
                    drop(state);
                }
            }
        }
    }

    #[test]
    fn a_done_effect_with_no_done_comment_is_adopted() {
        for kind in KINDS {
            for (after, number) in [(2, 1), (4, 2), (7, 3)] {
                let chore = Chore::new(kind);
                chore.fail("post_comment", after);
                let (_, text) = chore.run();
                assert!(text.contains("it took effect, but"), "{text}");
                let (short, text) = chore.run();
                assert_eq!(short[number - 1], format!("adopted {number}"), "{text}");
                chore.assert_whole();
            }
        }
    }

    #[test]
    fn a_lost_answer_is_read_back() {
        for kind in KINDS {
            // Read back by the mark, whatever the redaction did to the text.
            let chore = Chore::new(kind);
            let close = chore.close().replace("superseded", &leaked());
            chore.block(&[&close, &chore.delete(), &chore.close_issue()]);
            chore.world.forge.state().landed_refusals = 8;
            assert_eq!(chore.run().0, ["done 1", "done 2", "done 3", "chore s1"]);
            chore.assert_whole();
            // So is each action's own effect.
            let chore = Chore::new(kind);
            for (operation, ..) in EFFECTS {
                let mut state = chore.world.forge.state();
                state.lost_answers.insert(operation.to_owned());
            }
            assert_eq!(chore.run().0, ["done 1", "done 2", "done 3", "chore s1"]);
            assert_eq!(chore.world.forge.state().lost_answers.len(), 0);
            chore.assert_whole();
            // Unread, neither the comment nor the effect counts.
            let chore = Chore::new(kind);
            chore.world.forge.state().landed_refusals = 1;
            chore.fail("current_user", 0);
            let (_, text) = chore.run();
            assert!(text.contains("is uncertain"), "{text}");
            assert_eq!(chore.calls("close-change "), 0);
        }
    }

    #[test]
    fn a_lost_answer_whose_effect_can_t_be_read_holds_the_step() {
        for kind in KINDS {
            for (operation, read, number) in EFFECTS {
                let chore = Chore::new(kind);
                let lost = operation.to_owned();
                chore.world.forge.state().lost_answers.insert(lost);
                // Only the read after the write fails.
                chore.before(operation, |forge| {
                    forge.state().fail_times.insert(read.to_owned(), 1);
                });
                let (short, text) = chore.run();
                assert_eq!(short[number - 1], format!("stopped {number}"), "{text}");
                assert!(
                    text.contains("whether it took effect is uncertain"),
                    "{text}"
                );
                let (short, text) = chore.run();
                assert_eq!(short[number - 1], format!("adopted {number}"), "{text}");
                chore.assert_whole();
            }
        }
    }

    #[test]
    fn a_rerun_that_can_t_read_what_happened_holds_the_step() {
        for kind in KINDS {
            // The close went through and its done comment did not.
            let chore = Chore::new(kind);
            chore.leak_in_issue_note();
            chore.fail("post_comment", 2);
            assert_eq!(chore.run().0[0], "stopped 1");
            let written = chore.calls("");
            chore.fail("read_change", 0);
            let (short, text) = chore.run();
            assert_eq!(
                short,
                ["uncertain 1", "left 2", "left 3", "chore s1"],
                "{text}"
            );
            assert!(text.contains("took effect is uncertain"), "{text}");
            // A later action's unread target hides no earlier effect.
            chore.fail("open_changes", 0);
            let (short, text) = chore.run();
            assert_eq!(
                short,
                ["unmarked 1", "uncertain 2", "left 3", "chore s1"],
                "{text}"
            );
            // Nor can it go on without the records.
            chore.fail("comments", 0);
            let (short, text) = chore.run();
            assert_eq!(
                short,
                ["uncertain 1", "uncertain 2", "uncertain 3", "chore s1"],
                "{text}"
            );
            assert_eq!(chore.calls(""), written);
            assert_eq!(chore.run().0[0], "adopted 1");
            chore.assert_whole();
        }
    }

    #[test]
    fn a_refusal_names_every_effect_and_every_action_left() {
        for kind in KINDS {
            let chore = Chore::new(kind);
            chore.leak_in_issue_note();
            chore.fail("post_comment", 2);
            assert_eq!(chore.run().0[0], "stopped 1");
            let written = chore.calls("");
            branch(&chore.world.forge, chore.app, TIP, true, false);
            let (short, text) = chore.run();
            assert_eq!(
                short,
                ["unmarked 1", "refused 2", "left 3", "chore s1"],
                "{text}"
            );
            let left = format!("left 3 close-issue {}#9 leaked", chore.app);
            assert!(text.contains(&left), "{text}");
            assert_eq!(chore.calls(""), written);
        }
    }

    #[test]
    fn a_record_that_is_not_whole_or_not_this_step_s_proves_nothing() {
        for kind in KINDS {
            let delete = |chore: &Chore| {
                chore.block(&[&chore.delete()]);
                let body = chore.world.forge.state().issues[&chore.issue].body.clone();
                chore::parse_block(&body).expect("actions").remove(0)
            };
            // The branch is gone, and the attempt names no tip.
            let chore = Chore::new(kind);
            let action = delete(&chore);
            chore.world.forge.state().branches.clear();
            chore.record("91", chore::attempt_marker("s1", 1, &action, None));
            let (short, text) = chore.run();
            assert_eq!(short, ["refused 1", "chore s1"], "{text}");
            assert!(text.contains("comment 91 is a malformed"), "{text}");

            // The branch moved since an attempt whose digest was cut.
            let chore = Chore::new(kind);
            let action = delete(&chore);
            chore.set_pr(ChangeState::Closed);
            let mark = chore::attempt_marker("s1", 1, &action, Some(OTHER));
            let key = mark.split(' ').nth(3).expect("digest");
            chore.record("91", mark.replace(key, &key[..40]));
            let (short, text) = chore.run();
            assert_eq!(short, ["refused 1", "chore s1"], "{text}");
            assert!(text.contains("comment 91 is a malformed"), "{text}");
            assert!(chore.has_branch());

            // Two attempts at different tips.
            let chore = Chore::new(kind);
            let action = delete(&chore);
            for (id, tip) in [("91", TIP), ("92", OTHER)] {
                chore.record(id, chore::attempt_marker("s1", 1, &action, Some(tip)));
            }
            let (short, text) = chore.run();
            assert_eq!(short, ["refused 1", "chore s1"], "{text}");
            assert!(text.contains("different tips"), "{text}");
            assert!(chore.has_branch());

            // Another step's done comment on the same issue and action.
            let chore = Chore::new(kind);
            let action = delete(&chore);
            chore.set_pr(ChangeState::Closed);
            chore.record("91", chore::done_marker("s2", 1, &action));
            assert_eq!(chore.run().0, ["done 1", "chore s1"]);
            assert!(!chore.has_branch());
        }
    }

    #[test]
    fn only_this_action_s_own_attempt_is_adopted() {
        for kind in KINDS {
            // Closed or missing with no attempt recorded: refused.
            let chore = Chore::new(kind);
            chore.world.forge.state().branches.clear();
            let (_, text) = chore.run();
            assert!(text.contains("the branch is missing"), "{text}");

            // The close went through and its done comment did not; the line
            // then changes, so the attempt is another action's.
            let chore = Chore::new(kind);
            chore.fail("post_comment", 2);
            assert_eq!(chore.run().0[0], "stopped 1");
            let changed = chore.close().replace("superseded", "stale");
            chore.block(&[&changed, &chore.delete(), &chore.close_issue()]);
            let (_, text) = chore.run();
            assert!(text.contains("refused 1"), "{text}");
            assert!(text.contains("the PR is not open"), "{text}");

            // A branch deleted, then made again elsewhere, stays.
            let chore = Chore::new(kind);
            chore.fail("post_comment", 4);
            assert_eq!(chore.run().0[1], "stopped 2");
            branch_at(&chore.world.forge, chore.app, OTHER);
            let (_, text) = chore.run();
            assert!(text.contains("made again since"), "{text}");
            assert!(chore.has_branch());
        }
    }

    #[test]
    fn done_comments_of_an_earlier_version_still_count() {
        for kind in KINDS {
            let chore = Chore::new(kind);
            // What the version before the attempts left after two actions.
            let mut state = chore.world.forge.state();
            state.changes.get_mut(&chore.pr).expect("pr").state = ChangeState::Closed;
            state.branches.clear();
            drop(state);
            for (number, line) in [(1, chore.close()), (2, chore.delete())] {
                let body = format!("<!-- implement-epic:chore:done -->\n{number} {line}\n");
                chore.record(&format!("9{number}"), body);
            }
            assert_eq!(
                chore.run().0,
                ["already 1", "already 2", "done 3", "chore s1"]
            );
            assert_eq!(chore.calls("close-change "), 0);
            assert_eq!(chore.calls("delete-branch "), 0);
        }
    }
}
