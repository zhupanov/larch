//! The `reviewed` gate (#9191) through the CLI on both fake forges: the
//! verb's line and exit status, `record` and `land` gated by it, a carried
//! review fetched by `record` and carried non-round files that ask for no
//! fetch, a capped fix taken to its landing, a comment by another account, a
//! forge read that fails, and protocol 1 unchanged.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod reviewed_gate_tests {
    use super::super::{FakeWorkspace, World, block_on, check, lines, names, reviewed_at};
    use crate::implement_epic_commands::{
        Outcome, ReviewedArgs, StepArgs, StepOnlyArgs,
        landing::{land, record_landing},
        reviewing::reviewed,
        round_files::read_carried,
        steps,
    };
    use larch_core::implement_epic::{
        ci::Conclusion,
        forge::{Comment, ForgeKind},
        rounds::compose_comment,
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::fs;

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const READ: &str = "its heads read by a review or check, nothing blocking open";

    /// A full SHA of one repeated hex digit.
    fn sha(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    /// One protocol-2 step `s1` in `state` on one PR at `head`.
    pub(in crate::implement_epic_commands::tests) struct Gate {
        world: World,
        project: String,
        pr: String,
    }

    impl Gate {
        fn new(kind: ForgeKind, state: StepState, head: &str) -> Self {
            Self::of(kind, state, head, true)
        }

        /// A protocol-2 run, or with `two` false a protocol-1 run.
        fn of(kind: ForgeKind, state: StepState, head: &str, two: bool) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            if two {
                world.run.write("protocol", "2\n").expect("protocol");
            }
            world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
            let project = format!("{}-gate", n.lib);
            let pr = format!("{project}{}7", n.change);
            world.forge.add_project(&project);
            world.forge.add_change(&pr, "feature", head);
            let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{project}#2")));
            step.state = state;
            step.mr = vec![pr.clone()];
            step.head = vec![head.to_owned()];
            world
                .run
                .save_table(&StateTable::new(vec![step]))
                .expect("table");
            let gate = Self { world, project, pr };
            gate.green(head);
            gate
        }

        fn dir(&self) -> std::path::PathBuf {
            self.world.run.step_dir("s1").expect("dir")
        }

        fn file(&self, name: &str, text: &str) {
            fs::write(self.dir().join(name), text).expect("file");
        }

        /// A green pipeline at `head`.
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

        /// The round files in `dir` of three review rounds at `read`, a fourth's
        /// panel finding answered `fixed in <fix>`.
        pub(in crate::implement_epic_commands::tests) fn capped_at(
            dir: &std::path::Path,
            read: &str,
            fix: &str,
        ) {
            let file = |name: &str, text: &str| fs::write(dir.join(name), text).expect("file");
            reviewed_at(dir, read);
            file(
                "findings-1-codex.md",
                &format!("heads: {read}\n\n## 1. blocking: a bug\n\nx\n"),
            );
            file(
                "triage-1.md",
                "reviewers: codex\n\n## 1. accepted: a bug\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): mend it\n",
            );
            file(
                "findings-1.md",
                &format!(
                    "heads: {read}\n\n## 1. blocking: a bug\nFix 1a: mend it\nsettled: accepted\n"
                ),
            );
            for m in [2, 3] {
                let open = format!("## 1. blocking: a bug (open after round {m})");
                let head = format!("heads: {read}\nsettled: none\nlater: none\n{open}\n");
                file(&format!("findings-{m}-codex.md"), &format!("{head}x\n"));
                file(
                    &format!("findings-{m}.md"),
                    &format!("{head}raised by: codex\nx\n"),
                );
            }
            file(
                "triage-4.md",
                "reviewers: codex\n\n## 1. contested: a bug\nraised: check-1\nseverity: blocking\nfix 1a (check-1): mend it\n",
            );
            for party in ["owner", "codex"] {
                file(
                    &format!("vote-4-1-{party}.md"),
                    "## 1. keep: it is real\nseverity: blocking\n",
                );
            }
            file(
                "findings-4.md",
                &format!(
                    "heads: {read}\n\n## 1. blocking: a bug\nFix 1a: mend it\nsettled: agreed in round 1\n"
                ),
            );
            file("answers-4.md", &format!("## 1. fixed in {fix}\n"));
        }

        /// Three review rounds at `read`, a fourth's panel finding answered
        /// `fixed in <fix>`, the fix a commit on `read`.
        fn capped(&self, read: &str, fix: &str) {
            Self::capped_at(&self.dir(), read, fix);
            self.world
                .forge
                .state()
                .parents
                .insert(format!("{}@{fix}", self.project), vec![read.to_owned()]);
        }

        /// The change `head` makes against the PR's target: one line.
        fn change(&self, head: &str, line: &str) {
            self.world
                .forge
                .state()
                .trees
                .insert(head.to_owned(), line.to_owned());
        }

        fn verb(&self, head: &str, fetch: bool) -> Result<Outcome, String> {
            reviewed(&ReviewedArgs {
                run: self.world.run.dir.clone(),
                step: "s1".to_owned(),
                prs: vec![self.pr.clone()],
                heads: vec![head.to_owned()],
                merged: Vec::new(),
                fetch,
            })
        }

        /// The owner hands back `agreed` at `head`, and `record` runs.
        fn record(&self, head: &str) -> Result<Outcome, String> {
            self.file(
                "handback.md",
                &format!(
                    "step: s1\nverdict: agreed\nmr: {}\nhead: {head}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: easy a small change\nreviewers: review 1 codex cursor\ncontested: 0\nsettled: -\nrounds: 4\nblocking: 1\nother: 0\ncapped: 1\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n",
                    self.pr
                ),
            );
            steps::record(&StepOnlyArgs {
                run: self.world.run.dir.clone(),
                step: "s1".to_owned(),
            })
        }

        fn land(&self) -> Vec<String> {
            block_on(land(
                self.world.dyn_forge(),
                &self.world.pace,
                &self.world.run,
                &FakeWorkspace::default(),
                "s1",
            ))
            .expect("land")
        }

        fn state(&self) -> StepState {
            self.world
                .run
                .table()
                .expect("table")
                .get("s1")
                .expect("s1")
                .state
        }

        /// A marked comment holding `file` on the step's PR by `author`.
        fn comment(&self, author: &str, file: &str, content: &str) {
            let mut state = self.world.forge.state();
            state.next_number += 1;
            let id = state.next_number.to_string();
            state
                .changes
                .get_mut(&self.pr)
                .expect("pr")
                .comments
                .push(Comment {
                    id,
                    author: author.to_owned(),
                    author_id: String::new(),
                    trusted: true,
                    body: compose_comment("s1", file, "x", content).expect("body"),
                    created_at: String::new(),
                    system: false,
                });
        }
    }

    #[test]
    fn the_verb_prints_one_line_and_its_exit_status_on_both_forges() {
        for kind in KINDS {
            let gate = Gate::new(kind, StepState::Review, &sha('a'));
            let blocked = gate.verb(&sha('a'), false).expect("blocked");
            assert_eq!(blocked.code, 4);
            assert_eq!(
                blocked.lines,
                [format!(
                    "blocked\tno review of {}: no review round ran: no reviewer's findings-<n>-<reviewer>.md and no check's findings-<n>.md",
                    sha('a')
                )]
            );
            reviewed_at(&gate.dir(), &sha('a'));
            assert_eq!(
                lines(gate.verb(&sha('a'), false)),
                [format!("reviewed\ts1\t{READ}")]
            );
            // Upper case reads as the same head.
            assert_eq!(gate.verb(&sha('A'), false).expect("upper").code, 0);
            for (args, why) in [
                ("s9", "`s9` is none of the run's steps"),
                ("two heads", "--heads names 2 heads for 1 PRs"),
                ("short", "no full SHA"),
            ] {
                let mut verb = ReviewedArgs {
                    run: gate.world.run.dir.clone(),
                    step: "s1".to_owned(),
                    prs: vec![gate.pr.clone()],
                    heads: vec![sha('a')],
                    merged: Vec::new(),
                    fetch: false,
                };
                match args {
                    "s9" => verb.step = "s9".to_owned(),
                    "two heads" => verb.heads.push(sha('b')),
                    _ => verb.heads = vec!["abc1234".to_owned()],
                }
                let error = reviewed(&verb).expect_err(args);
                assert!(error.contains(why), "{args}: {error}");
            }
            fs::remove_file(gate.world.run.dir.join("protocol")).expect("protocol 1");
            let error = gate.verb(&sha('a'), false).expect_err("protocol 1");
            assert!(error.contains("protocol 2"), "{error}");
        }
    }

    #[test]
    fn record_leaves_an_unreviewed_step_in_review_on_both_forges() {
        for kind in KINDS {
            let gate = Gate::new(kind, StepState::Review, &sha('a'));
            let refused = gate.record(&sha('a')).expect_err("no review");
            assert!(
                refused.starts_with(&format!("blocked\tno review of {}: ", sha('a'))),
                "{refused}"
            );
            assert_eq!(gate.state(), StepState::Review);
            reviewed_at(&gate.dir(), &sha('a'));
            assert_eq!(lines(gate.record(&sha('a'))), ["next agreed"]);
            assert_eq!(gate.state(), StepState::Agreed);
        }
    }

    /// A review the continuation carried in counts for nothing until fetched:
    /// `record` fetches it from the step's PRs itself, so the run's own
    /// comments there record `agreed` and the carried list empties.
    #[test]
    fn record_fetches_a_carried_review_and_agrees_on_both_forges() {
        for kind in KINDS {
            let head = sha('a');
            let gate = Gate::new(kind, StepState::Review, &head);
            reviewed_at(&gate.dir(), &head);
            gate.file(
                "carried",
                "findings-1-codex.md\nfindings-1.md\nsession-codex.md\n",
            );
            let refused = gate.record(&head).expect_err("nothing on the PR");
            assert!(
                refused.starts_with(&format!(
                    "blocked\tno review of {head}: no review round ran"
                )),
                "{refused}"
            );
            assert_eq!(gate.state(), StepState::Review);
            let review = format!("heads: {head}\n\nresult: none\n");
            gate.comment("run-bot", "findings-1-codex.md", &review);
            gate.comment("run-bot", "triage-1.md", "reviewers: codex\n");
            gate.comment("run-bot", "findings-1.md", &format!("heads: {head}\n"));
            gate.comment("run-bot", "session-codex.md", "thread-0123456789\n");
            assert_eq!(lines(gate.record(&head)), ["next agreed"]);
            assert_eq!(gate.state(), StepState::Agreed);
            let carried = read_carried(&gate.dir()).expect("carried");
            assert!(carried.names.is_empty(), "{carried:?}");
        }
    }

    /// A `carried` list that can't be read blocks every round file until a
    /// fetch verifies it: the gate then names the list and the way on.
    #[test]
    fn an_unreadable_carried_list_blocks_until_a_fetch_verifies_on_both_forges() {
        for kind in KINDS {
            for (list, why) in [
                (&b"findings-1.m"[..], "cut short"),
                (b"../findings-1.md\n", "no path"),
                (b"\xff\n", "UTF-8"),
                (b"/generation invalid\n", "no generation id"),
                (
                    b"/generation 0123456789ABCDEF0123456789ABCDEF\n",
                    "no generation id",
                ),
            ] {
                let head = sha('a');
                let gate = Gate::new(kind, StepState::Review, &head);
                reviewed_at(&gate.dir(), &head);
                fs::write(gate.dir().join("carried"), list).expect("carried");
                let refused = gate.verb(&head, false).expect_err("no fetch");
                assert!(
                    refused.contains(why) && refused.contains("round-fetch"),
                    "{refused}"
                );
                // A fetch that finds nothing posted verifies nothing.
                let refused = gate.record(&head).expect_err("nothing on the PR");
                assert!(refused.contains("no review round ran"), "{refused}");
                let review = format!("heads: {head}\n\nresult: none\n");
                gate.comment("run-bot", "findings-1-codex.md", &review);
                gate.comment("run-bot", "triage-1.md", "reviewers: codex\n");
                gate.comment("run-bot", "findings-1.md", &format!("heads: {head}\n"));
                gate.comment("run-bot", "session-codex.md", "thread-0123456789\n");
                assert_eq!(lines(gate.record(&head)), ["next agreed"]);
            }
        }
    }

    /// #9765: a file that is there and can't be read is refused by its name,
    /// never taken for one that is not there.
    #[test]
    fn an_unreadable_file_is_no_absent_one_on_both_forges() {
        for kind in KINDS {
            let head = sha('a');
            let gate = Gate::new(kind, StepState::Review, &head);
            reviewed_at(&gate.dir(), &head);
            assert_eq!(gate.verb(&head, false).expect("reviewed").code, 0);
            for name in ["cli-usage.tsv", "reformat-recheck.txt", "inputs-1.md"] {
                let path = gate.dir().join(name);
                fs::write(&path, b"\xff\n").expect("unreadable");
                let refused = gate.verb(&head, false).expect_err(name);
                assert!(refused.contains(name), "{refused}");
                let unread = gate.record(&head).expect("unread");
                assert_eq!(unread.code, 3, "{:?}", unread.lines);
                assert!(unread.lines[0].contains(name), "{:?}", unread.lines);
                assert_eq!(gate.state(), StepState::Review);
                fs::remove_file(&path).expect("rm");
                // A link is an entry too, to nothing or to a readable file.
                let elsewhere = gate.dir().join("elsewhere");
                for there in [false, true] {
                    if there {
                        fs::write(&elsewhere, "").expect("file");
                    }
                    std::os::unix::fs::symlink(&elsewhere, &path).expect("link");
                    let refused = gate.verb(&head, false).expect_err(name);
                    assert!(refused.contains(name), "{refused}");
                    assert!(refused.contains("no regular file"), "{refused}");
                    fs::remove_file(&path).expect("rm");
                }
                fs::remove_file(&elsewhere).expect("rm");
            }
            assert_eq!(gate.verb(&head, false).expect("reviewed").code, 0);
        }
    }

    /// A round this run wrote counts beside a copy still pending: the list
    /// names the copy before the file is there.
    #[test]
    fn a_local_round_counts_beside_a_pending_copy_on_both_forges() {
        for kind in KINDS {
            let head = sha('a');
            let gate = Gate::new(kind, StepState::Review, &head);
            reviewed_at(&gate.dir(), &head);
            gate.file("carried", "findings-7.md\n");
            assert_eq!(lines(gate.record(&head)), ["next agreed"]);
        }
    }

    /// Carried files that are no round or session file ask for no fetch: once
    /// a fetch replaced the carried round file, a later `record` of the step
    /// carrying a hand-back and a log reads no forge.
    #[test]
    fn carried_non_round_files_ask_for_no_fetch_on_both_forges() {
        for kind in KINDS {
            let head = sha('a');
            let gate = Gate::new(kind, StepState::Review, &head);
            reviewed_at(&gate.dir(), &head);
            gate.file("carried", "findings-1.md\nhandback.md\nlog.md\n");
            gate.comment("run-bot", "triage-1.md", "reviewers: codex\n");
            gate.comment("run-bot", "findings-1.md", &format!("heads: {head}\n"));
            assert_eq!(lines(gate.record(&head)), ["next agreed"]);
            let carried = read_carried(&gate.dir()).expect("carried");
            assert_eq!(carried.names, ["handback.md", "log.md"]);
            let mut table = gate.world.run.table().expect("table");
            table.get_mut("s1").expect("s1").state = StepState::Review;
            gate.world.run.save_table(&table).expect("save");
            // A fetch would read these first: failing, they stop any fetch.
            for read in ["current_user", "comments"] {
                gate.world.forge.state().failing.insert(read.to_owned());
            }
            assert_eq!(lines(gate.record(&head)), ["next agreed"]);
            assert_eq!(gate.state(), StepState::Agreed);
        }
    }

    /// Acceptance 9: a capped fix taken through `record` and `land`, and a
    /// later push refused.
    #[test]
    fn a_capped_fix_is_agreed_and_landed_and_refused_after_a_later_push_on_both_forges() {
        for kind in KINDS {
            let (read, fix, later) = (sha('a'), sha('f'), sha('9'));
            let gate = Gate::new(kind, StepState::Review, &fix);
            gate.capped(&read, &fix);
            assert_eq!(lines(gate.record(&fix)), ["next agreed"]);
            assert_eq!(gate.state(), StepState::Agreed);
            assert_eq!(
                lines(gate.verb(&fix, true)),
                ["reviewed\ts1\tits 3 review rounds ran, the cap"]
            );
            assert_eq!(gate.land().last().map(String::as_str), Some("merged s1"));

            // The same step agreed, then a push after the last fix.
            let gate = Gate::new(kind, StepState::Review, &fix);
            gate.capped(&read, &fix);
            assert_eq!(lines(gate.record(&fix)), ["next agreed"]);
            gate.change(&fix, "the fix");
            gate.change(&later, "something else");
            let blocked = gate.verb(&later, true).expect("blocked");
            assert_eq!(blocked.code, 4, "{:?}", blocked.lines);
            assert!(
                blocked.lines[0].contains("a push after the last fix"),
                "{:?}",
                blocked.lines
            );
            let mut table = gate.world.run.table().expect("table");
            table.get_mut("s1").expect("s1").head = vec![later.clone()];
            gate.world.run.save_table(&table).expect("save");
            gate.world
                .forge
                .state()
                .changes
                .get_mut(&gate.pr)
                .expect("pr")
                .head
                .clone_from(&later);
            gate.green(&later);
            let landed = gate.land();
            let last = landed.last().expect("line");
            assert!(
                last.starts_with(&format!("blocked no review of {later}: ")),
                "{landed:?}"
            );
            assert!(last.contains("a push after the last fix"), "{landed:?}");
            assert_eq!(gate.state(), StepState::Agreed);
        }
    }

    /// #9766: a decision closes its own finding alone. A failed job or a
    /// conflict with the same number stays open, a decision of an earlier
    /// larch closes its finding with a note, and one with a `fix:` line is
    /// held to that fix at the head to land.
    #[test]
    fn a_decision_closes_only_its_own_finding_on_both_forges() {
        for kind in KINDS {
            let (read, fix) = (sha('a'), sha('f'));
            let gate = Gate::new(kind, StepState::Review, &fix);
            gate.capped(&read, &fix);
            gate.file("decided-4.md", "## 1. the issue rules it out\n");
            assert_eq!(
                lines(gate.verb(&fix, false)),
                [
                    "reviewed\ts1\tits 3 review rounds ran, the cap; finding 1 was decided in round 4 by an earlier larch, its last fix not verified"
                ]
            );
            for heading in ["the job test failed", "a conflict with main"] {
                gate.file(
                    "findings-5.md",
                    &format!("heads: {fix}\n## 1. blocking: {heading}\nx\n"),
                );
                let blocked = gate.verb(&fix, false).expect("blocked");
                assert_eq!(blocked.code, 4, "{:?}", blocked.lines);
                assert!(
                    blocked.lines[0].contains("finding 1 of findings-5.md blocks"),
                    "{:?}",
                    blocked.lines
                );
            }
            fs::remove_file(gate.dir().join("findings-5.md")).expect("remove");
            gate.file(
                "decided-4.md",
                &format!("## 1. the issue rules it out\nfix: {fix} {}\n", gate.pr),
            );
            gate.change(&read, "the read change");
            gate.change(&fix, "the fix");
            {
                let mut state = gate.world.forge.state();
                let base = state.changes[&gate.pr].base.clone();
                let project = &gate.project;
                state.histories.insert(
                    format!("{project}:{base}...{fix}"),
                    vec![read.clone(), fix.clone()],
                );
                state
                    .merge_bases
                    .insert(format!("{project}:{fix}:{read}"), read.clone());
                state
                    .histories
                    .insert(format!("{project}:{base}...{read}"), vec![read]);
                drop(state);
            }
            assert_eq!(
                lines(gate.verb(&fix, false)),
                ["reviewed\ts1\tits 3 review rounds ran, the cap"]
            );
            // A reason alone never stands for the fix it named.
            gate.file("answers-4.md", "## 1. disputed: no\n");
            let blocked = gate.verb(&fix, false).expect("blocked");
            assert_eq!(blocked.code, 4, "{:?}", blocked.lines);
            assert!(
                blocked.lines[0].contains("answers-4.md does not answer finding 1"),
                "{:?}",
                blocked.lines
            );
            // A later round's list, with nothing open, hides no decision.
            gate.file(
                "findings-5.md",
                &format!("heads: {fix}\n## 1. blocking: the job test failed\nx\n"),
            );
            gate.file("answers-5.md", "## 1. disputed: the runner was lost\n");
            let blocked = gate.verb(&fix, false).expect("blocked");
            assert_eq!(blocked.code, 4, "{:?}", blocked.lines);
            assert!(
                blocked.lines[0].contains("decided-4.md decides finding 1, and answers-4.md"),
                "{:?}",
                blocked.lines
            );
        }
    }

    /// #9141, rule 10: a migrated step's version-58 round counts toward its
    /// cap, so its panel fix lands at the cap; unmigrated, the same files
    /// leave the step a review round and the fix unchecked.
    #[test]
    fn a_migrated_steps_version_58_round_counts_toward_the_cap_on_both_forges() {
        for kind in KINDS {
            let (read, fix) = (sha('a'), sha('f'));
            let gate = Gate::new(kind, StepState::Agreed, &fix);
            gate.capped(&read, &fix);
            fs::remove_file(gate.dir().join("findings-3-codex.md")).expect("rm");
            gate.file(
                "findings-3.md",
                &format!("heads: {read}\nread: src/x.rs\n\n## 1. blocking: a bug\n\nx\n"),
            );
            let blocked = gate.verb(&fix, false).expect("blocked");
            assert_eq!(blocked.code, 4, "{:?}", blocked.lines);
            assert!(
                blocked.lines[0].contains("within the step's review rounds a fix is checked"),
                "{:?}",
                blocked.lines
            );
            gate.world
                .run
                .write(
                    "migrated",
                    "Migrated from protocol 1 at 2026-12-16T00:00:00Z: s0 s1\n",
                )
                .expect("migrated");
            assert_eq!(
                lines(gate.verb(&fix, false)),
                ["reviewed\ts1\tits 3 review rounds ran, the cap"]
            );
        }
    }

    /// Acceptance 12: a findings comment by another account is skipped and
    /// logged, and the gate blocks as if it were absent; the run's own is
    /// fetched and counts.
    #[test]
    fn a_comment_by_another_account_is_skipped_and_logged_on_both_forges() {
        for kind in KINDS {
            let head = sha('a');
            let gate = Gate::new(kind, StepState::Agreed, &head);
            gate.file("session-codex.md", "thread-0123456789\n");
            let review = format!("heads: {head}\n\nresult: none\n");
            gate.comment("mallory", "findings-1-codex.md", &review);
            gate.comment("mallory", "findings-1.md", &format!("heads: {head}\n"));
            let blocked = gate.verb(&head, true).expect("blocked");
            assert_eq!(blocked.code, 4, "{:?}", blocked.lines);
            assert!(
                blocked.lines[0].contains("no review round ran"),
                "{:?}",
                blocked.lines
            );
            assert!(!gate.dir().join("findings-1-codex.md").exists());
            let log = fs::read_to_string(gate.dir().join("log.md")).expect("log");
            assert!(
                log.contains("skipped findings-1-codex.md comment ")
                    && log.contains("by mallory, not the run's own account"),
                "{log}"
            );
            let landed = gate.land();
            assert!(
                landed
                    .last()
                    .expect("line")
                    .starts_with(&format!("blocked no review of {head}: no review round ran")),
                "{landed:?}"
            );

            gate.comment("run-bot", "findings-1-codex.md", &review);
            gate.comment("run-bot", "triage-1.md", "reviewers: codex\n");
            gate.comment("run-bot", "findings-1.md", &format!("heads: {head}\n"));
            assert_eq!(
                lines(gate.verb(&head, true)),
                [format!("reviewed\ts1\t{READ}")]
            );
        }
    }

    /// Acceptance 13: a forge read that fails exits 1, and `land` says the
    /// review is unread.
    #[test]
    fn a_forge_read_that_fails_exits_one_and_land_blocks_on_both_forges() {
        for kind in KINDS {
            let (read, fix) = (sha('a'), sha('f'));
            let gate = Gate::new(kind, StepState::Agreed, &fix);
            gate.capped(&read, &fix);
            gate.world.forge.state().failing.insert("commit".to_owned());
            let error = gate.verb(&fix, true).expect_err("unread");
            let landed = gate.land();
            assert_eq!(
                landed.last(),
                Some(&format!("blocked its review unread: {error}")),
                "{landed:?}"
            );
            assert_eq!(gate.state(), StepState::Agreed);
        }
    }

    /// #9764 acceptance 1: a PR retargeted at its agreed head blocks `land`;
    /// recorded, `step review` leads to a review, not to another landing.
    #[test]
    fn a_retargeted_pr_blocks_the_landing_and_returns_to_review_on_both_forges() {
        for kind in KINDS {
            let head = sha('a');
            let gate = Gate::new(kind, StepState::Agreed, &head);
            reviewed_at(&gate.dir(), &head);
            // A step without a record is noted once, and lands as before.
            for _ in 0..2 {
                assert_eq!(gate.verb(&head, true).expect("reviewed").code, 0);
            }
            let log = fs::read_to_string(gate.dir().join("log.md")).expect("log");
            assert_eq!(log.matches("have no inputs-<n>.md").count(), 1, "{log}");
            gate.file(
                "inputs-1.md",
                &format!(
                    "step: s1\nround: 1\nrole: review\nsource: -\npanel: codex\nplan: -\npaths: -\nbefore: -\npr: {}\topen\t{head}\tba5e000\t{}\tfeature\tmain\t-\t-\n",
                    gate.pr, gate.project
                ),
            );
            {
                let mut state = gate.world.forge.state();
                let change = state.changes.get_mut(&gate.pr).expect("pr");
                change.base = "release".to_owned();
                change.merge_base = Some("0ther".to_owned());
                drop(state);
            }
            // An addition to another record counts for nothing, and is named.
            let stray = format!("inputs: {}\nreviewer: codex\nfindings: -\n", "0".repeat(12));
            gate.file("inputs-1-codex.md", &stray);
            let landed = gate.land();
            let log = fs::read_to_string(gate.dir().join("log.md")).expect("log");
            assert!(log.contains("skipped inputs-1-codex.md: "), "{log}");
            let why = format!("no review of {head}: {} retargeted", gate.pr);
            assert_eq!(landed.last(), Some(&format!("blocked {why}")));
            let run = &gate.world.run;
            let recorded = block_on(record_landing(
                gate.world.dyn_forge(),
                run,
                "s1",
                &landed.join("\n"),
            ))
            .expect("recorded");
            assert_eq!(recorded, [format!("blocked s1 {why}")]);
            let next = || lines(steps::next(run));
            assert!(next().iter().any(|line| line == "land s1"), "{:?}", next());
            lines(steps::step(&StepArgs {
                run: run.dir.clone(),
                operation: "review".to_owned(),
                step: "s1".to_owned(),
                argument: None,
            }));
            assert_eq!(gate.state(), StepState::Review);
            assert!(next().iter().all(|line| line != "land s1"), "{:?}", next());
        }
    }

    /// Acceptance 15: a protocol-1 run records an agreed hand-back with no
    /// review files, and lands, as before.
    #[test]
    fn protocol_one_records_and_lands_with_no_gate_on_both_forges() {
        for kind in KINDS {
            let head = sha('a');
            let gate = Gate::of(kind, StepState::Review, &head, false);
            gate.file(
                "handback.md",
                &format!(
                    "step: s1\nverdict: agreed\nmr: {}\nhead: {head}\nmerged: -\nlanding: -\ndone_by: -\nred_after: 0\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\nescalate: none\nfound: none\n",
                    gate.pr
                ),
            );
            let recorded = lines(steps::record(&StepOnlyArgs {
                run: gate.world.run.dir.clone(),
                step: "s1".to_owned(),
            }));
            assert_eq!(recorded.last().map(String::as_str), Some("next agreed"));
            assert_eq!(gate.state(), StepState::Agreed);
            assert_eq!(gate.land().last().map(String::as_str), Some("merged s1"));
        }
    }
}
