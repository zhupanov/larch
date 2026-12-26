//! Protocol 2's loop directory, session ledger, start and end (#9157), on
//! both fake forges: which directory a `loop-start` takes, the session's id
//! and binding, `sessions.tsv`, the continuation, the panel's admission, and
//! `loop-end`'s reading of a hand-back. Protocol 1 keeps version 58's lines.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod loop_ledger_tests {
    use super::super::{World, lines, names, panel};
    use crate::implement_epic_commands::{
        Run, StartRunArgs, WaitingSettleArgs,
        binding::{Pace, with_forge},
        bindings::bindings_dir,
        checkpoint::start_run,
        ledger::{self, RUN_TSV, read_pairs, v2_loop_dir},
        looping::{
            ENDED_FILE, LoopPlace, Stops, end_loop, end_printed, epic_locks, loop_dir,
            record_answer, start_loop,
        },
        steps::{settle_two, waiting_settle},
    };
    use larch_core::implement_epic::{
        bindings::parse_binding,
        blocks,
        cost::{
            AGENTS_HEADER, SESSION_HEADER,
            prices::{Billing, HEADER, SHIPPED},
        },
        forge::{Comment, ForgeKind},
        ledger::{LEDGER_HEADER, parse_ledger},
        operator_answers::{ANSWERED, ANSWERED_HEADER, ASKED_HEADER, BOUND, BOUND_HEADER},
        panel_pins::{Cli, ReviewerProbe},
        settings::{protocol_1_loop_removed, protocol_1_removed},
        table::StepState,
    };
    use sha2::{Digest, Sha256};
    use std::{
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const HOST: &str = "forge.test";
    const ID: &str = "0b6fd1c2-aaaa";
    const CONTINUATION: &str =
        "#### Where the run stands\nx\n#### First\nx\n#### Instructions\nx\n";

    struct NoStops;

    impl Stops for NoStops {
        fn watch(&self) -> Result<(), String> {
            Ok(())
        }

        fn stopped(&self) -> bool {
            false
        }
    }

    pub(in crate::implement_epic_commands::tests) struct Loop {
        pub(in crate::implement_epic_commands::tests) world: World,
        root: tempfile::TempDir,
        pub(in crate::implement_epic_commands::tests) transcript: PathBuf,
        pub(in crate::implement_epic_commands::tests) epic: &'static str,
    }

    impl Loop {
        pub(in crate::implement_epic_commands::tests) fn new(kind: ForgeKind) -> Self {
            let epic = names(kind).epic;
            let world = World::new(kind, epic);
            world.forge.add_issue(epic, "[EPIC] Ship it", "Plan.\n");
            let root = tempfile::tempdir().expect("root"); // lint-tempfile-dir: ok a disposable plugin root per test
            let references = root.path().join("skills/implement-epic/references");
            fs::create_dir_all(references.join("v2")).expect("references");
            fs::write(
                references.join("v2/session.md"),
                "Session {{session}} {{id}} of loop {{loop_id}}; panel {{panel}}; limit {{limit}}; {{transcript}}.\n",
            )
            .expect("v2");
            let transcript = world.claude_session(ID);
            Self {
                world,
                root,
                transcript,
                epic,
            }
        }

        pub(in crate::implement_epic_commands::tests) fn scratch(&self) -> PathBuf {
            self.world.scratch().join("s")
        }

        pub(in crate::implement_epic_commands::tests) fn dir(&self) -> PathBuf {
            v2_loop_dir(&self.scratch(), HOST, self.epic)
        }

        /// The plugin root the loop starts from.
        pub(in crate::implement_epic_commands::tests) fn root(&self) -> &Path {
            self.root.path()
        }

        fn old_dir(&self) -> PathBuf {
            loop_dir(&self.scratch(), self.epic)
        }

        fn start_in(
            &self,
            scratch: &Path,
            protocol: Option<&str>,
            down: &[&str],
            given: Option<&Path>,
        ) -> Result<Vec<String>, String> {
            self.start_limited(scratch, protocol, down, given, None)
        }

        /// `loop-start`, with `--limit` when `limit` is given (#9161).
        pub(in crate::implement_epic_commands::tests) fn start_limited(
            &self,
            scratch: &Path,
            protocol: Option<&str>,
            down: &[&str],
            given: Option<&Path>,
            limit: Option<&str>,
        ) -> Result<Vec<String>, String> {
            self.start_probed(scratch, protocol, &panel(down), None, given, limit)
        }

        /// `loop-start` with the panel probe's results `probes`, and the
        /// prices file `prices` when one is named (#9455).
        fn start_probed(
            &self,
            scratch: &Path,
            protocol: Option<&str>,
            probes: &[ReviewerProbe],
            prices: Option<&str>,
            given: Option<&Path>,
            limit: Option<&str>,
        ) -> Result<Vec<String>, String> {
            self.start_probing(
                scratch,
                protocol,
                &|| Ok(probes.to_vec()),
                prices,
                given,
                limit,
            )
        }

        /// `loop-start` whose panel `probe` asks.
        pub(in crate::implement_epic_commands::tests) fn start_probing(
            &self,
            scratch: &Path,
            protocol: Option<&str>,
            probe: &dyn Fn() -> Result<Vec<ReviewerProbe>, String>,
            prices: Option<&str>,
            given: Option<&Path>,
            limit: Option<&str>,
        ) -> Result<Vec<String>, String> {
            let pid = std::process::id().to_string();
            let lookup = |name: &str| match name {
                "LARCH_IMPLEMENT_EPIC_PROTOCOL" => protocol.map(str::to_owned),
                "LARCH_IMPLEMENT_EPIC_LOOP_PID" => Some(pid.clone()),
                "LARCH_IMPLEMENT_EPIC_PRICES" => prices.map(str::to_owned),
                _ => None,
            };
            start_loop(
                &LoopPlace {
                    scratch,
                    epic: self.epic,
                    root: self.root.path(),
                    workdir: scratch,
                    limit,
                },
                given,
                &|| Ok(self.transcript.clone()),
                &lookup,
                &Pace::fake(0),
                &NoStops,
                probe,
            )
        }

        pub(in crate::implement_epic_commands::tests) fn start(&self) -> Vec<String> {
            self.start_in(&self.scratch(), Some("2"), &[], None)
                .expect("loop-start")
        }

        pub(in crate::implement_epic_commands::tests) fn end(&self) -> Vec<String> {
            let pid = std::process::id().to_string();
            end_loop(
                &self.dir(),
                &|name| (name == "LARCH_IMPLEMENT_EPIC_LOOP_PID").then(|| pid.clone()),
                &Pace::fake(0),
            )
            .expect("loop-end")
        }

        /// `loop-end` as the driver runs it, `cancel` the operator's
        /// cancellation: its lines, the `terminal` line among them.
        pub(in crate::implement_epic_commands::tests) fn end_as(
            &self,
            cancel: bool,
        ) -> Result<Vec<String>, String> {
            let pid = std::process::id().to_string();
            let lookup = |name: &str| match name {
                "LARCH_IMPLEMENT_EPIC_LOOP_PID" => Some(pid.clone()),
                "CLAUDE_PLUGIN_ROOT" => Some("/p".to_owned()),
                _ => None,
            };
            end_printed(&self.dir(), &lookup, &Pace::fake(0), cancel)
        }

        /// A directory of approval state that can't be read, a file: each
        /// restore fails until the file is removed.
        pub(in crate::implement_epic_commands::tests) fn break_restore(&self) -> PathBuf {
            let state = self
                .world
                .scratch()
                .join("home/.local/state/larch-implement-epic-approvals");
            fs::create_dir_all(state.parent().expect("parent")).expect("parent");
            fs::write(&state, "").expect("file");
            state
        }

        /// Session `n`'s run, as `start-run` makes it for the id `id`.
        pub(in crate::implement_epic_commands::tests) fn run(&self, n: u32, id: &str) -> PathBuf {
            self.run_limited(n, id, None).0
        }

        /// Session `n`'s run with `start-run --limit` when `limit` is given
        /// (#9161), and the lines `start-run` printed.
        pub(in crate::implement_epic_commands::tests) fn run_limited(
            &self,
            n: u32,
            id: &str,
            limit: Option<&str>,
        ) -> (PathBuf, Vec<String>) {
            let printed = lines(start_run(&StartRunArgs {
                scratch: self.scratch(),
                epic: self.epic.to_owned(),
                session: n,
                protocol: 2,
                transcript: Some(self.transcript.clone()),
                session_id: Some(id.to_owned()),
                loop_dir: Some(self.dir()),
                limit: limit.map(str::to_owned),
            }));
            let run = PathBuf::from(printed[0].strip_prefix("run ").expect("run line"));
            (run, printed)
        }

        /// Hand back session `n` from `run` with `verdict`.
        pub(in crate::implement_epic_commands::tests) fn hand_back(
            &self,
            n: u32,
            verdict: &str,
            run: &Path,
            continuation: &str,
            summary: &str,
        ) {
            fs::write(
                self.dir().join(format!("session-{n}.md")),
                format!(
                    "session: {n}\nverdict: {verdict}\nrun: {}\ncontinuation: {continuation}\nsummary: {summary}\nwhy: a reason\n",
                    run.display()
                ),
            )
            .expect("hand-back");
        }

        /// Reopen the epic, for a new loop or as if `finish` was refused.
        pub(in crate::implement_epic_commands::tests) fn reopen(&self) {
            let mut state = self.world.forge.state();
            state.issues.get_mut(self.epic).expect("epic").open = true;
        }

        fn ledger(&self) -> Vec<(String, String, String)> {
            parse_ledger(&fs::read_to_string(self.dir().join("sessions.tsv")).expect("ledger"))
                .expect("ledger rows")
                .into_iter()
                .map(|row| (row.session.to_string(), row.verdict, row.why))
                .collect()
        }

        fn body(&self) -> String {
            self.world.forge.state().issues[self.epic].body.clone()
        }

        fn set_body(&self, body: &str) {
            self.world
                .forge
                .state()
                .issues
                .get_mut(self.epic)
                .expect("epic")
                .body = body.to_owned();
        }
    }

    pub(in crate::implement_epic_commands::tests) fn value<'a>(
        printed: &'a [String],
        key: &str,
    ) -> &'a str {
        printed
            .iter()
            .find_map(|line| line.strip_prefix(&format!("{key}\t")))
            .unwrap_or_else(|| panic!("no `{key}` line in {printed:?}"))
    }

    /// Finish `run` as `finish` leaves it: each step done, nothing waiting, the
    /// epic closed, and the summary, whose path it gives.
    pub(in crate::implement_epic_commands::tests) fn finished(run: &Path) -> PathBuf {
        let open = Run {
            dir: run.to_path_buf(),
        };
        let mut table = open.table().unwrap_or_default();
        for step in &mut table.steps {
            step.state = StepState::Done;
        }
        open.save_table(&table).expect("state");
        open.save_waiting(&[]).expect("waiting");
        let epic = read_pairs(&run.join("run.tsv"))
            .remove("epic")
            .expect("epic");
        let url = with_forge(&epic, async |forge, _| {
            forge.close_epic(&epic).await.expect("close");
            Ok(forge.read_epic(&epic).await.expect("epic").url)
        })
        .expect("url");
        let summary = run.join("summary.md");
        let text = blocks::summary_two(&url, "Ship it", 1, &[], &[], "All done.");
        fs::write(&summary, text).expect("summary");
        summary
    }

    fn listing(dir: &Path) -> Vec<(String, String)> {
        let mut files: Vec<(String, String)> = fs::read_dir(dir)
            .expect("dir")
            .flatten()
            .map(|entry| {
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    fs::read_to_string(entry.path()).unwrap_or_default(),
                )
            })
            .collect();
        files.sort();
        files
    }

    /// Acceptance 1: protocol 1 keeps version 58's lines and files.
    /// #9212 acceptance 3: `LARCH_IMPLEMENT_EPIC_PROTOCOL=1` is refused with
    /// the removal message, writing no loop directory.
    #[test]
    fn the_setting_one_is_refused_as_removed() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            assert_eq!(
                looped.start_in(&looped.scratch(), Some("1"), &[], None),
                Err(protocol_1_removed("-"))
            );
            assert!(!looped.old_dir().exists());
            assert!(!looped.dir().exists());
        }
    }

    /// #9211 acceptance 3 and #9212 acceptance 3: with the setting unset,
    /// blank or `2`, a new loop is pinned to protocol 2; with it `3`,
    /// `loop-start` is refused as larch refuses any malformed setting, and
    /// no loop is pinned.
    #[test]
    fn the_setting_unset_or_blank_pins_two_and_a_malformed_one_is_refused() {
        for kind in KINDS {
            for setting in [None, Some(""), Some(" "), Some("2")] {
                let looped = Loop::new(kind);
                let printed = looped
                    .start_in(&looped.scratch(), setting, &[], None)
                    .expect("start");
                assert_eq!(printed[0], "protocol\t2", "{setting:?}");
                assert_eq!(
                    fs::read_to_string(looped.dir().join("protocol")).expect("pin"),
                    "2\n"
                );
                assert!(!looped.old_dir().exists());
            }
            let looped = Loop::new(kind);
            assert_eq!(
                looped.start_in(&looped.scratch(), Some("3"), &[], None),
                Err("LARCH_IMPLEMENT_EPIC_PROTOCOL must be 2 or unset".to_owned())
            );
            assert!(!looped.dir().join("protocol").exists());
            assert!(!looped.old_dir().join("protocol").exists());
        }
    }

    /// Acceptance 11 (#9156), kept by #9212: a loop pinned to protocol 1
    /// ends at done with version 58's lines: `done`, then the summary file
    /// as written, and nothing more (no blank line, no table).
    #[test]
    fn protocol_one_ends_at_done_with_version_58s_lines() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            v58_dir(&looped, None, false, false, Some("1\n"));
            fs::write(looped.old_dir().join("sessions"), "1\n").expect("sessions");
            let old = looped.old_dir();
            let summary = looped.scratch().join("summary.md");
            fs::write(&summary, "FYI: Epic done: u\nAll done.\n").expect("summary");
            fs::write(
                old.join("session-1.md"),
                format!(
                    "session: 1\nverdict: done\nrun: /r\ncontinuation: /c\nsummary: {}\nwhy: w\n",
                    summary.display()
                ),
            )
            .expect("hand-back");
            let printed = end_loop(&old, &|_| None, &Pace::fake(0)).expect("loop-end");
            assert_eq!(printed, ["done", "FYI: Epic done: u", "All done."]);
        }
    }

    fn v58_dir(
        looped: &Loop,
        handback: Option<&str>,
        broken: bool,
        answers: bool,
        pin: Option<&str>,
    ) {
        let old = looped.old_dir();
        fs::create_dir_all(&old).expect("old");
        fs::write(old.join("epic"), format!("{}\n", looped.epic)).expect("epic");
        fs::write(old.join("sessions"), "1\n3\n").expect("sessions");
        if let Some(text) = handback {
            fs::write(old.join("session-3.md"), text).expect("hand-back");
        }
        if broken {
            fs::write(old.join("broken"), "\n").expect("broken");
        }
        if answers {
            fs::write(old.join("answers.md"), "## q1\ngo\n").expect("answers");
        }
        if let Some(pin) = pin {
            fs::write(old.join("protocol"), pin).expect("pin");
        }
    }

    fn v58_handback(verdict: &str) -> String {
        let summary = if verdict == "done" { "/s.md" } else { "none" };
        format!(
            "session: 3\nverdict: {verdict}\nrun: /r\ncontinuation: /c\nsummary: {summary}\nwhy: w\n"
        )
    }

    /// #9212 rule 6: a version-58 loop still running is refused its next
    /// session and marked ended, so the next start is a new protocol-2 loop;
    /// an ended one, one already marked ended, or a protocol-2 trial loop,
    /// is left as it is.
    #[test]
    fn a_version_58_loop_still_running_is_refused_and_ended() {
        for kind in KINDS {
            let running = [
                (None, false, false),
                (Some(v58_handback("next")), false, false),
                (Some(v58_handback("blocked")), false, true),
                (Some("junk\n".to_owned()), true, false),
            ];
            for (handback, broken, answers) in running {
                let looped = Loop::new(kind);
                v58_dir(&looped, handback.as_deref(), broken, answers, None);
                assert_eq!(
                    looped.start_in(&looped.scratch(), None, &[], None),
                    Err(protocol_1_loop_removed("-", looped.epic))
                );
                let ended = fs::read_to_string(looped.old_dir().join(ENDED_FILE)).expect("ended");
                assert!(ended.starts_with("refused - "), "{ended}");
                assert!(
                    ended.ends_with("Z\n") && ended.lines().count() == 1,
                    "{ended}"
                );
                assert!(!looped.dir().exists());
                let printed = looped.start();
                assert_eq!(printed[0], "protocol\t2", "{printed:?}");
                assert!(looped.old_dir().exists(), "the old directory stays");
            }
            let ended = [
                (Some(v58_handback("done")), None),
                (Some(v58_handback("tripwire")), None),
                (Some(v58_handback("blocked")), None),
                (Some("junk\n".to_owned()), None),
                (None, Some("2\n")),
            ];
            for (handback, pin) in ended {
                let looped = Loop::new(kind);
                v58_dir(&looped, handback.as_deref(), false, false, pin);
                let before = listing(&looped.old_dir());
                let printed = looped.start();
                assert_eq!(printed[0], "protocol\t2", "{printed:?}");
                assert_eq!(value(&printed, "loop"), looped.dir().display().to_string());
                assert_eq!(listing(&looped.old_dir()), before, "left as it is");
            }
            // An `ended` file ends the loop whatever its newest hand-back says.
            let looped = Loop::new(kind);
            v58_dir(&looped, Some(&v58_handback("next")), false, false, None);
            fs::write(
                looped.old_dir().join(ENDED_FILE),
                "refused 59.0.0 2026-12-19T00:00:00Z\n",
            )
            .expect("ended");
            assert_eq!(looped.start()[0], "protocol\t2");
        }
    }

    /// Acceptance 3: two epics never share a directory; another epic's is
    /// refused and left unchanged.
    #[test]
    fn a_directory_of_another_epic_is_refused() {
        let scratch = Path::new("/s");
        assert_ne!(
            v2_loop_dir(scratch, HOST, "acme/tools&7"),
            v2_loop_dir(scratch, HOST, "acme-tools&7")
        );
        for kind in KINDS {
            let looped = Loop::new(kind);
            fs::create_dir_all(looped.dir()).expect("dir");
            fs::write(looped.dir().join("epic"), "other/x#9\n").expect("epic");
            let error = looped
                .start_in(&looped.scratch(), Some("2"), &[], None)
                .expect_err("refused");
            assert_eq!(
                error,
                format!(
                    "{} is the loop directory of other/x#9: end that loop, or use another scratch directory",
                    looped.dir().display()
                )
            );
            assert_eq!(
                listing(&looped.dir()),
                [("epic".to_owned(), "other/x#9\n".to_owned())]
            );
        }
    }

    /// Acceptance 4: a closed epic is refused before any file is written.
    #[test]
    fn a_closed_epic_is_refused() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            looped
                .world
                .forge
                .state()
                .issues
                .get_mut(looped.epic)
                .expect("epic")
                .open = false;
            assert_eq!(
                looped.start_in(&looped.scratch(), Some("2"), &[], None),
                Err(format!(
                    "{} is closed: there is no run to start",
                    looped.epic
                ))
            );
            assert!(!looped.scratch().exists());
        }
    }

    /// Acceptance 5 and 8: two starts in one second under two scratch roots
    /// issue two ids, the second later; each session has its binding.
    #[test]
    fn ids_are_ordered_and_each_session_is_bound() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let first = looped.start();
            let other = looped.world.scratch().join("t");
            let second = looped
                .start_in(&other, Some("2"), &[], None)
                .expect("second root");
            let (one, two) = (value(&first, "id"), value(&second, "id"));
            assert!(two[..16] > one[..16], "{one} {two}");
            let third = looped.start();
            assert_eq!(value(&third, "session"), "2");
            let loop_id = fs::read_to_string(looped.dir().join("loop")).expect("loop id");
            assert_eq!(loop_id.trim(), one);
            for (printed, number) in [(&first, 1), (&third, 2)] {
                let id = value(printed, "id");
                let text = fs::read_to_string(bindings_dir().expect("bindings").join(id))
                    .expect("binding");
                let binding = parse_binding(&text).expect("parses");
                assert_eq!(binding.number, number);
                assert_eq!(binding.loop_id.as_deref(), Some(one));
                assert!(binding.launched.is_some_and(|at| at.len() == 24), "{text}");
                assert_eq!(binding.transcript, looped.transcript.display().to_string());
                assert_eq!(binding.transcript_id, ID);
            }
            let brief = fs::read_to_string(looped.dir().join("session-2-brief.md")).expect("brief");
            assert!(brief.contains(&format!("of loop {one};")), "{brief}");
            assert!(brief.contains(&looped.transcript.display().to_string()));
            assert_eq!(value(&third, "limit"), "none");
            assert_eq!(value(&third, "tripwire"), "none");
            assert_eq!(value(&third, "description"), "session 2");
        }
    }

    /// A session's number passes the ledger and every `session <n>` agent
    /// of the loop driver's transcript, and no other agent.
    #[test]
    fn a_session_number_passes_every_session_in_the_transcript() {
        let looped = Loop::new(ForgeKind::GitHub);
        let subagents = looped.transcript.with_extension("").join("subagents");
        fs::create_dir_all(&subagents).expect("subagents");
        for (id, description) in [("a", "session 1"), ("b", "session 3"), ("c", "9150 own")] {
            fs::write(subagents.join(format!("agent-{id}.jsonl")), "").expect("agent");
            fs::write(
                subagents.join(format!("agent-{id}.meta.json")),
                format!("{{\"description\": \"{description}\"}}"),
            )
            .expect("meta");
        }
        assert_eq!(value(&looped.start(), "session"), "4");
        assert_eq!(value(&looped.start(), "session"), "5");
    }

    /// The shipped protocol-2 brief fills: the session passes its id, loop
    /// and transcript to `start-run`.
    #[test]
    fn the_shipped_brief_fills() {
        let looped = Loop::new(ForgeKind::GitHub);
        fs::write(
            looped
                .root
                .path()
                .join("skills/implement-epic/references/v2/session.md"),
            include_str!("../../../../../skills/implement-epic/references/v2/session.md"),
        )
        .expect("shipped brief");
        let printed = looped.start();
        let brief = fs::read_to_string(looped.dir().join("session-1-brief.md")).expect("brief");
        assert!(!brief.contains("{{"), "{brief}");
        // #9208: the session agent's own brief, its plugin root filled in.
        assert!(!brief.contains("${CLAUDE_PLUGIN_ROOT}"), "{brief}");
        assert!(
            brief.starts_with("# /implement-epic session 1\n"),
            "{brief}"
        );
        assert!(
            brief.contains("described exactly `<step> own`, a successor `<step> own <k>`"),
            "{brief}"
        );
        assert!(
            brief.contains(&format!(
                "--protocol 2 --session-id {} --loop {} --transcript {}",
                value(&printed, "id"),
                looped.dir().display(),
                looped.transcript.display()
            )),
            "{brief}"
        );
    }

    /// Acceptance 7: `start-run` writes `run.tsv` and `epic.md`; a second run
    /// with the same id takes `-2`.
    #[test]
    fn start_run_records_the_run() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let id = value(&looped.start(), "id").to_owned();
            let run = looped.run(1, &id);
            assert!(run.ends_with(format!(
                "{}-{id}",
                looped.epic.replace(['/', '#', '&'], "-")
            )));
            let pairs = read_pairs(&run.join(RUN_TSV));
            for (key, expected) in [
                ("epic", looped.epic.to_owned()),
                ("session", "1".to_owned()),
                ("id", id.clone()),
                ("loop", looped.dir().display().to_string()),
                ("loop_id", id.clone()),
                ("protocol", "2".to_owned()),
                ("agent", "session 1".to_owned()),
            ] {
                assert_eq!(pairs.get(key), Some(&expected), "{key}");
            }
            assert!(pairs.contains_key("started"));
            assert_eq!(
                fs::read_to_string(run.join("epic.md")).expect("epic.md"),
                looped.body()
            );
            assert_eq!(
                fs::read_to_string(run.join("session")).expect("key"),
                format!("1 {id}\n")
            );
            let again = looped.run(1, &id);
            assert_eq!(
                again,
                run.with_file_name(format!(
                    "{}-2",
                    run.file_name().expect("name").to_string_lossy()
                ))
            );
        }
    }

    /// Acceptance 6 and 11: the ledger after each verdict; hand-backs broken
    /// by their files; a second break stops the loop and names its fault.
    #[test]
    fn the_ledger_records_each_end() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let mut expected = Vec::new();
            for (n, verdict) in (1..).zip(["next", "blocked", "tripwire", "denied", "done"]) {
                let id = value(&looped.start(), "id").to_owned();
                let run = looped.run(n, &id);
                let file = run.join("continue.md");
                fs::write(&file, CONTINUATION).expect("continuation");
                let (continuation, summary) = if verdict == "done" {
                    ("none".to_owned(), finished(&run).display().to_string())
                } else {
                    (file.display().to_string(), "none".to_owned())
                };
                looped.hand_back(n, verdict, &run, &continuation, &summary);
                let printed = looped.end();
                let first = printed[0].split('\t').next().expect("word").to_owned();
                let word = match verdict {
                    "next" => "start",
                    "done" => "done",
                    _ => "stop",
                };
                assert_eq!(first, word, "{printed:?}");
                expected.push((n.to_string(), verdict.to_owned(), "a reason".to_owned()));
            }
            assert_eq!(looped.ledger(), expected);
            looped.reopen();

            // A `next` whose file is missing, then a `done` with an empty summary.
            looped.start();
            let missing = looped.scratch().join("gone.md");
            looped.hand_back(
                6,
                "next",
                &looped.scratch(),
                &missing.display().to_string(),
                "none",
            );
            let why = format!("session 6 handed back no {}", missing.display());
            assert_eq!(looped.end(), [format!("start\tbroken\t{why}")]);
            looped.start();
            let empty = looped.scratch().join("empty.md");
            fs::write(&empty, "\n").expect("empty");
            looped.hand_back(
                7,
                "done",
                &looped.scratch(),
                "none",
                &empty.display().to_string(),
            );
            let second = format!("done, with no summary file: summary: {}", empty.display());
            assert_eq!(
                looped.end(),
                [
                    format!("stop\tbroken\t{second}"),
                    format!("resume\t/implement-epic {}", looped.epic)
                ]
            );
            let rows = looped.ledger();
            assert_eq!(rows[5], ("6".to_owned(), "broken".to_owned(), why));
            assert_eq!(rows[6], ("7".to_owned(), "broken".to_owned(), second));
            let text = fs::read_to_string(looped.dir().join("sessions.tsv")).expect("ledger");
            assert!(text.starts_with(&format!("{LEDGER_HEADER}\n")));
        }
    }

    /// Rule 15: a loop stops on its own second break in a row; a new loop's
    /// first break, after the last loop's second, starts one more session.
    /// Rule 14: a hand-back for another session names its file.
    #[test]
    fn a_new_loop_counts_only_its_own_breaks() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let mut first_loop = String::new();
            for (n, word) in [(1, "start"), (2, "stop")] {
                let printed = looped.start();
                if n == 1 {
                    value(&printed, "id").clone_into(&mut first_loop);
                }
                fs::write(looped.dir().join(format!("session-{n}.md")), "junk\n")
                    .expect("hand-back");
                let ended = looped.end();
                assert_eq!(ended[0].split('\t').next(), Some(word), "{ended:?}");
                assert_eq!(ended[0].split('\t').nth(1), Some("broken"), "{ended:?}");
            }
            looped.start();
            let path = looped.dir().join("session-3.md");
            fs::write(
                &path,
                "session: 9\nverdict: next\nrun: /r\ncontinuation: /c\nsummary: none\nwhy: w\n",
            )
            .expect("hand-back");
            assert_eq!(
                looped.end(),
                [format!(
                    "start\tbroken\t{} says session 9, not 3",
                    path.display()
                )]
            );
            let loop_id = fs::read_to_string(looped.dir().join("loop")).expect("loop id");
            assert_ne!(loop_id.trim(), first_loop, "session 3 began a new loop");
        }
    }

    /// Acceptance 9: the panel's admission.
    #[test]
    fn a_new_loop_needs_a_panel() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            assert_eq!(
                looped.start_in(&looped.scratch(), Some("2"), &["codex", "cursor"], None),
                Err("neither Codex nor Cursor can review: codex codex is down; cursor cursor is down".to_owned())
            );
            assert!(!looped.scratch().exists(), "nothing written");
            let printed = looped
                .start_in(&looped.scratch(), Some("2"), &["cursor"], None)
                .expect("one down");
            assert!(printed.contains(&"panel\tcursor\tunavailable\tcursor is down".to_owned()));
            let brief = fs::read_to_string(looped.dir().join("session-1-brief.md")).expect("brief");
            assert!(
                brief.contains("panel cursor unavailable: cursor is down;"),
                "{brief}"
            );
            let later = looped
                .start_in(&looped.scratch(), Some("2"), &["codex", "cursor"], None)
                .expect("a later session only reports");
            assert_eq!(
                later
                    .iter()
                    .filter(|line| line.starts_with("panel\t"))
                    .count(),
                2,
                "{later:?}"
            );
        }
    }

    /// The probe's results with Codex on an API key and pinned to `model`.
    fn metered_codex(model: &str, down: &[&str]) -> Vec<ReviewerProbe> {
        let mut probes = panel(down);
        for probe in &mut probes {
            if probe.cli == Cli::Codex {
                probe.models = vec![model.to_owned()];
                probe.billing = Billing::Metered;
            }
        }
        probes
    }

    /// #9455: every `loop-start`, a loop's first and a later one, refuses a
    /// reviewer that can review but whose billing mode has no price, before
    /// it writes anything; one that is out causes no refusal.
    #[test]
    fn a_start_refuses_a_reviewer_with_no_price() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let scratch = looped.scratch();
            let start = |probes: &[ReviewerProbe], prices: Option<&str>| {
                looped.start_probed(&scratch, Some("2"), probes, prices, None, None)
            };
            let unpriced = metered_codex("gpt-0.1-unpriced", &[]);
            let refused = "no price for codex gpt-0.1-unpriced (metered): add each row to a copy of skills/implement-epic/prices.tsv and name the copy in LARCH_IMPLEMENT_EPIC_PRICES";
            assert_eq!(start(&unpriced, None), Err(refused.to_owned()));
            assert!(!scratch.exists(), "nothing written");

            // The shipped pin is priced on an API key too.
            let pin = panel(&[])[0].models[0].clone();
            start(&metered_codex(&pin, &[]), None).expect("a priced panel");

            // Billing alone changes between sessions, with Codex priced on
            // its subscription only: the later start refuses, and the loop
            // is as it was.
            let file = looped.root.path().join("subscription.tsv");
            let named = file.display().to_string();
            let metered_row = format!("{pin}\tmetered\t");
            let rows: Vec<&str> = SHIPPED
                .lines()
                .filter(|line| !line.starts_with(&metered_row))
                .collect();
            fs::write(&file, rows.join("\n")).expect("prices");
            start(&panel(&[]), Some(&named)).expect("on its subscription");
            let ledger = fs::read_to_string(looped.dir().join("sessions.tsv")).expect("ledger");
            assert_eq!(
                start(&metered_codex(&pin, &[]), Some(&named)),
                Err(format!(
                    "no price for codex {pin} (metered): add each row to {named}"
                ))
            );
            assert_eq!(
                fs::read_to_string(looped.dir().join("sessions.tsv")).expect("ledger"),
                ledger
            );
            assert!(!looped.dir().join("session-3-brief.md").exists());

            // The operator's own file is the one read, and named.
            let file = looped.root.path().join("prices.tsv");
            let named = file.display().to_string();
            let rows = |codex: &str| {
                format!(
                    "# Prices read 2026-12-22.\n{HEADER}\n{codex}composer-2.5\tsubscription\t0\t0\t0\t0\t0\t-\t-\n"
                )
            };
            fs::write(&file, rows("")).expect("prices");
            let mut probes = metered_codex("gpt-0.1-unpriced", &["fable"]);
            // A row has the model's name without its `[...]` suffix.
            let opus = probes[2].models[0].clone();
            probes[2].models = vec![format!("{opus}[1m]")];
            assert_eq!(
                start(&probes, Some(&named)),
                Err(format!(
                    "no price for codex gpt-0.1-unpriced (metered), opus {opus} (metered): add each row to {named}"
                ))
            );
            fs::write(
                &file,
                rows("gpt-0.1-unpriced\tmetered\t1\t1\t1\t1\t1\t-\t-\n"),
            )
            .expect("prices");
            let claude_out = metered_codex("gpt-0.1-unpriced", &["opus", "fable"]);
            start(&claude_out, Some(&named)).expect("priced by the operator's file");

            // Codex is out: its missing price refuses nothing.
            start(&metered_codex("gpt-0.1-unpriced", &["codex"]), None).expect("codex is out");

            // A prices file that can't be read stops the start too.
            let missing = looped.root.path().join("none.tsv").display().to_string();
            let why = start(&panel(&[]), Some(&missing)).expect_err("no such file");
            assert!(why.starts_with(&format!("{missing}: ")), "{why}");
        }
    }

    /// Rule 2: a heading with no text under it.
    const NO_TEXT: &str = "#### Where the run stands\n#### First\nx\n#### Instructions\nx\n";
    /// Rule 3: a step's file not named by its whole path.
    const BARE: &str = "#### Where the run stands\nx\n#### First\nCarry steps/s3/fix.patch.\n#### Instructions\nx\n";

    /// Session 1 hands back `next` with `text` kept in its run, pinned to
    /// `protocol`: the file and `loop-end`'s lines.
    fn ended(kind: ForgeKind, text: &str, protocol: &str) -> (String, Vec<String>) {
        let looped = Loop::new(kind);
        let id = value(&looped.start(), "id").to_owned();
        let run = looped.run(1, &id);
        fs::write(run.join("protocol"), protocol).expect("protocol");
        let file = run.join("continue.md");
        fs::write(&file, text).expect("continuation");
        looped.hand_back(1, "next", &run, &file.display().to_string(), "none");
        (file.display().to_string(), looped.end())
    }

    /// A new loop's first start given `text`, kept in a run pinned to
    /// `protocol`, or with none outside any run: the file and the start.
    fn given(
        kind: ForgeKind,
        text: &str,
        protocol: Option<&str>,
    ) -> (String, Result<Vec<String>, String>) {
        let looped = Loop::new(kind);
        let dir = match protocol {
            Some(protocol) => {
                let printed = lines(start_run(&StartRunArgs {
                    scratch: looped.scratch(),
                    epic: looped.epic.to_owned(),
                    session: 1,
                    protocol: 2,
                    transcript: Some(looped.transcript.clone()),
                    session_id: None,
                    loop_dir: None,
                    limit: None,
                }));
                let run = PathBuf::from(printed[0].strip_prefix("run ").expect("run line"));
                fs::write(run.join("protocol"), protocol).expect("protocol");
                run
            }
            None => looped.scratch(),
        };
        fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("given.md");
        fs::write(&file, text).expect("given");
        let started = looped.start_in(&looped.scratch(), Some("2"), &[], Some(&file));
        (file.display().to_string(), started)
    }

    /// #9168: `loop-end` and a given continuation are checked as
    /// `continuation` checks them. Protocol 2 refuses a heading with no text
    /// and a bare step path; protocol 1 keeps version 58's check.
    #[test]
    fn continuations_are_checked_by_the_runs_protocol() {
        for kind in KINDS {
            for (text, why) in [
                (NO_TEXT, "`#### Where the run stands` has no text under it"),
                (BARE, "steps/s3/fix.patch"),
            ] {
                let (file, printed) = ended(kind, text, "2\n");
                assert!(
                    printed[0].starts_with(&format!("start\tbroken\t{file}: "))
                        && printed[0].contains(why),
                    "{printed:?}"
                );
                for protocol in [Some("2\n"), None] {
                    let (file, started) = given(kind, text, protocol);
                    let refused = started.expect_err("refused");
                    assert!(
                        refused.starts_with(&format!("{file}: ")) && refused.contains(why),
                        "{refused}"
                    );
                }

                let today = blocks::check_continuation(text);
                let (file, printed) = ended(kind, text, "1\n");
                assert_eq!(
                    printed[0],
                    match &today {
                        Ok(()) => format!("start\t{file}"),
                        Err(why) => format!("start\tbroken\t{file}: {why}"),
                    }
                );
                let (file, started) = given(kind, text, Some("1\n"));
                match &today {
                    Ok(()) => assert_eq!(value(&started.expect("start"), "continuation"), file),
                    Err(why) => assert_eq!(started, Err(format!("{file}: {why}"))),
                }
            }
        }
    }

    /// A blocked session whose last checkpoint failed: the epic never got
    /// its continuation.
    fn blocked_unwritten(looped: &Loop) -> PathBuf {
        let id = value(&looped.start(), "id").to_owned();
        let run = looped.run(1, &id);
        let file = run.join("continue.md");
        fs::write(&file, CONTINUATION).expect("continuation");
        looped.hand_back(1, "blocked", &run, &file.display().to_string(), "none");
        assert_eq!(
            looped.end(),
            [
                "stop\tblocked\ta reason".to_owned(),
                format!("resume\t/implement-epic {} {}", looped.epic, file.display())
            ]
        );
        file
    }

    /// Acceptance 10: the next start takes the unwritten file; once the
    /// epic's block changed, it takes `epic`.
    #[test]
    fn an_unwritten_continuation_is_carried() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let file = blocked_unwritten(&looped);
            assert_eq!(
                value(&looped.start(), "continuation"),
                file.display().to_string()
            );

            let looped = Loop::new(kind);
            blocked_unwritten(&looped);
            let changed =
                blocks::write_block(&looped.body(), "continuation", Some("A person's.\n"))
                    .expect("body");
            looped.set_body(&changed);
            assert_eq!(value(&looped.start(), "continuation"), "epic");
        }
    }

    /// A start that fails after an answered `blocked` leaves `sessions.tsv`,
    /// `answers.md` and the bindings as they were, so the next start takes
    /// the blocked session's file and the answers.
    #[test]
    fn a_failed_start_keeps_the_ledger_and_the_answers() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let id = value(&looped.start(), "id").to_owned();
            let run = looped.run(1, &id);
            let file = run.join("continue.md");
            fs::write(&file, CONTINUATION).expect("continuation");
            looped.hand_back(1, "blocked", &run, &file.display().to_string(), "none");
            looped.end();
            fs::write(looped.dir().join("answers.md"), "## q1\ngo\n").expect("answers");
            let before = listing(&looped.dir());
            let bindings = bindings_dir().expect("bindings");
            let bound = listing(&bindings);
            let start = || looped.start_in(&looped.scratch(), Some("2"), &[], None);

            // Refused before the answers move: an unpaired marker.
            let body = looped.body();
            looped.set_body(&format!("{body}<!-- implement-epic:plan:begin -->\n"));
            let refused = start().expect_err("unpaired");
            assert!(refused.contains("don't pair"), "{refused}");
            assert_eq!(listing(&looped.dir()), before);
            looped.set_body(&body);

            // Refused after they moved: a brief that does not fill.
            let brief = looped
                .root
                .path()
                .join("skills/implement-epic/references/v2/session.md");
            let template = fs::read_to_string(&brief).expect("template");
            fs::write(&brief, "Session {{session}} {{nope}}.\n").expect("template");
            // The loop keeps the brief it started with (#9735): pin this one.
            let pins = [looped.dir(), run].map(|dir| dir.join("installation.tsv"));
            let sha = |text: &str| larch_core::hex_lower(&Sha256::digest(text));
            let kept = fs::read_to_string(&pins[0]).expect("pin");
            let broken = sha("Session {{session}} {{nope}}.\n");
            for pin in &pins {
                fs::write(pin, kept.replace(&sha(&template), &broken)).expect("pin");
            }
            assert_eq!(start(), Err("no value for `{{nope}}`".to_owned()));
            for pin in &pins {
                fs::write(pin, &kept).expect("pin");
            }
            assert_eq!(listing(&looped.dir()), before);
            assert_eq!(listing(&bindings), bound);
            fs::write(&brief, template).expect("template");

            let printed = start().expect("start");
            assert_eq!(value(&printed, "session"), "2");
            assert_eq!(value(&printed, "continuation"), file.display().to_string());
            assert_eq!(
                value(&printed, "answers"),
                looped.dir().join("answers-2.md").display().to_string()
            );
        }
    }

    /// Acceptance 12: `ask` reads the questions of the session's own run,
    /// never a run with the same number under another scratch root, whose
    /// hand-back is broken (#9777).
    #[test]
    fn ask_reads_the_sessions_own_run() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let waiting = |run: &Path, question: &str| {
                fs::write(
                    run.join("waiting.tsv"),
                    format!("kind\tref\tholds\tsince\twhy\nquestion\tq3\t-\t2026-01-01T00:00:00Z\t{question}\n"),
                )
                .expect("waiting");
            };
            let first = value(&looped.start(), "id").to_owned();
            let older = looped.run(1, &first);
            waiting(&older, "An old question?");
            let file = older.join("continue.md");
            fs::write(&file, CONTINUATION).expect("continuation");
            looped.hand_back(1, "next", &older, &file.display().to_string(), "none");
            looped.end();
            let second = value(&looped.start(), "id").to_owned();
            let own = looped.run(2, &second);
            waiting(&own, "Which way now?");
            let file = own.join("continue.md");
            fs::write(&file, CONTINUATION).expect("continuation");
            looped.hand_back(2, "blocked", &own, &file.display().to_string(), "none");
            let printed = looped.end();
            assert_eq!(printed[0], "ask\tblocked\ta reason");
            assert_eq!(printed[1], "question\tq3\t-\tWhich way now?");
            assert_eq!(printed.len(), 3, "{printed:?}");

            // Another scratch root's session 3, named by the hand-back.
            let third = value(&looped.start(), "id").to_owned();
            let own = looped.run(3, &third);
            waiting(&own, "Which way now?");
            let other = looped.world.scratch().join("t");
            let elsewhere = lines(start_run(&StartRunArgs {
                scratch: other.clone(),
                epic: looped.epic.to_owned(),
                session: 3,
                protocol: 2,
                transcript: Some(looped.transcript.clone()),
                session_id: Some("20260102T030405Z-9f3a".to_owned()),
                loop_dir: Some(v2_loop_dir(&other, HOST, looped.epic)),
                limit: None,
            }));
            let elsewhere = PathBuf::from(elsewhere[0].strip_prefix("run ").expect("run line"));
            waiting(&elsewhere, "Another loop's question?");
            let file = elsewhere.join("continue.md");
            fs::write(&file, CONTINUATION).expect("continuation");
            looped.hand_back(
                3,
                "blocked",
                &elsewhere,
                &file.display().to_string(),
                "none",
            );
            let printed = looped.end();
            assert_eq!(
                printed,
                [format!(
                    "start\tbroken\trun {} is not session 3's",
                    elsewhere.display()
                )]
            );
            let asked = fs::read_to_string(looped.dir().join("asked.tsv")).expect("asked");
            assert!(asked.contains("Which way now?"), "{asked}");
            assert!(!asked.contains("Another"), "{asked}");
        }
    }

    fn costs_comment(key: &str, n: u32, total: &str, average: &str, trusted: bool) -> Comment {
        let header: Vec<&str> = SESSION_HEADER.split('\t').collect();
        let row: Vec<String> = header
            .iter()
            .map(|name| match *name {
                "session" => format!("{key}.{n}"),
                "total" => total.to_owned(),
                "average_finished" | "average_started" => average.to_owned(),
                _ => "-".to_owned(),
            })
            .collect();
        let content = format!(
            "table agents\n{AGENTS_HEADER}\n\ntable session\n{SESSION_HEADER}\n{}\n",
            row.join("\t")
        );
        Comment {
            id: format!("c{n}"),
            author: if trusted { "run-bot" } else { "stranger" }.to_owned(),
            author_id: String::new(),
            trusted,
            body: blocks::compose_comments("costs", key, &content).remove(0),
            created_at: String::new(),
            system: false,
        }
    }

    /// Acceptance 13: `spend` sums three sessions' rows, skipping one by an
    /// untrusted account.
    #[test]
    fn spend_is_read_from_the_trusted_costs_comments() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            assert_eq!(value(&looped.start(), "spend"), "none");
            looped
                .world
                .forge
                .state()
                .issues
                .get_mut(looped.epic)
                .expect("epic")
                .comments = vec![
                costs_comment("20260101T000000Z", 1, "1.2345", "0.5000", true),
                costs_comment("20260102T000000Z-00aa", 2, "2.0000", "0.7000", true),
                costs_comment("20260103T000000Z-00bb", 3, "9.0000", "9.0000", false),
                costs_comment("20260104T000000Z-00cc", 4, "0.0050", "0.8000", true),
            ];
            assert_eq!(value(&looped.start(), "spend"), "3.24\t0.8000\t0.8000");
        }
    }

    // ---- Questions and answers ledger (#9159) ------------------------------

    /// When [`waiting`]'s rows were asked.
    const SINCE: &str = "2026-01-01T00:00:00Z";

    fn waiting(run: &Path, rows: &[(&str, &str, &str)]) {
        let mut text = "kind\tref\tholds\tsince\twhy\n".to_owned();
        for (kind, reference, why) in rows {
            let _ = writeln!(text, "{kind}\t{reference}\t-\t{SINCE}\t{why}");
        }
        fs::write(run.join("waiting.tsv"), text).expect("waiting");
    }

    /// Start session `n`, make its run with `rows` waiting, and hand it back.
    fn session_with(
        looped: &Loop,
        n: u32,
        verdict: &str,
        rows: &[(&str, &str, &str)],
    ) -> (PathBuf, PathBuf) {
        let id = value(&looped.start(), "id").to_owned();
        let run = looped.run(n, &id);
        waiting(&run, rows);
        let file = run.join("continue.md");
        fs::write(&file, CONTINUATION).expect("continuation");
        looped.hand_back(n, verdict, &run, &file.display().to_string(), "none");
        (run, file)
    }

    fn answer(looped: &Loop, reference: &str, text: &str) -> Result<Vec<String>, String> {
        record_answer(&looped.dir(), reference, text, None, &Pace::fake(0))
    }

    fn grant(
        looped: &Loop,
        reference: &str,
        text: &str,
        grant: Option<&str>,
    ) -> Result<Vec<String>, String> {
        record_answer(&looped.dir(), reference, text, grant, &Pace::fake(0))
    }

    fn file(dir: &Path, name: &str) -> String {
        fs::read_to_string(dir.join(name)).unwrap_or_default()
    }

    const MERGE: &str = "Merge acme/widgets#12 before s5?  go ahead or hold";

    /// #9202 acceptance 2: a question bound to a PR's head records `lift`
    /// only on `--grant lift` and the word `lift`; other words, and
    /// `--grant hold`, are holds; `--grant` on an unbound question, a bound
    /// question with no `--grant`, and a second answer are refused.
    #[test]
    fn a_bound_question_records_its_grant() {
        let head = "c".repeat(40);
        for kind in KINDS {
            for (words, asked, recorded) in [
                ("lift", "lift", "lift"),
                ("LIFT.", "lift", "lift"),
                (" Lift! ", "lift", "lift"),
                ("Lift only after I confirm", "lift", "hold"),
                ("lift it", "lift", "hold"),
                ("lift", "hold", "hold"),
            ] {
                let looped = Loop::new(kind);
                let rows = [("question", "q1", "Lift o/r#5?"), ("question", "q2", MERGE)];
                let (run, _) = session_with(&looped, 1, "next", &rows);
                looped.end();
                let shown = run.display().to_string();
                fs::write(
                    looped.dir().join(BOUND),
                    format!("{BOUND_HEADER}\n{shown}\tq1\to/r#5\t{head}\tLift o/r#5?\t-\n"),
                )
                .expect("bound");
                assert!(answer(&looped, "q1", words).is_err(), "no --grant");
                assert!(grant(&looped, "q2", "go", Some("lift")).is_err(), "unbound");
                assert_eq!(
                    grant(&looped, "q1", words, Some(asked)),
                    Ok(vec![
                        "answered\tq1".to_owned(),
                        format!("{recorded}\to/r#5\t{head}")
                    ])
                );
                let answered = file(&looped.dir(), "answered.tsv");
                let row = format!("{shown}\tq1\t{recorded}\to/r#5\t{head}\t-\t");
                assert!(
                    answered.starts_with(&format!("{ANSWERED_HEADER}\n{row}")),
                    "{answered}"
                );
                assert!(answered.contains("\tLift o/r#5?\t"), "{answered}");
                assert!(grant(&looped, "q1", "lift", Some("lift")).is_err(), "twice");
            }
        }
    }

    /// #9202 acceptance 7: under protocol 1 `--grant` is refused.
    #[test]
    fn protocol_one_refuses_a_grant() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("asked.tsv"), "q1\tWhich?\n").expect("asked");
        assert!(record_answer(dir.path(), "q1", "lift", Some("lift"), &Pace::fake(0)).is_err());
        assert!(!dir.path().join("answers.md").exists());
    }

    /// Under protocol 1 an `answers.md` that is there but can't be read
    /// refuses the answer, naming it, and is left as it was.
    #[test]
    fn protocol_one_refuses_an_unreadable_answers_md() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("asked.tsv"), "q1\tWhich?\n").expect("asked");
        let answers = dir.path().join("answers.md");
        fs::write(&answers, b"\xff\xfe\n").expect("answers");
        let error = record_answer(dir.path(), "q1", "Use v2.", None, &Pace::fake(0))
            .expect_err("unreadable");
        assert!(error.contains("answers.md"), "{error}");
        assert_eq!(fs::read(&answers).expect("kept"), b"\xff\xfe\n");
    }

    /// Under protocol 2 an `answered.tsv`, `answers.md` or `bound.tsv` that
    /// is there but can't be read refuses the answer, naming it, and every
    /// file is left as it was.
    #[test]
    fn protocol_two_refuses_an_unreadable_answer_file() {
        const NOT_UTF8: &[u8] = b"\xff\xfe\n";
        for kind in KINDS {
            for name in [ANSWERED, "answers.md", BOUND] {
                let looped = Loop::new(kind);
                let rows = [("question", "q1", "Which way?")];
                session_with(&looped, 1, "next", &rows);
                looped.end();
                let path = looped.dir().join(name);
                fs::write(&path, NOT_UTF8).expect("unreadable");
                let error = answer(&looped, "q1", "Go.").expect_err(name);
                assert!(error.contains(name), "{name}: {error}");
                assert_eq!(fs::read(&path).expect("kept"), NOT_UTF8, "{name}");
                for other in [ANSWERED, "answers.md", BOUND] {
                    if other != name {
                        assert!(!looped.dir().join(other).exists(), "{name}: {other}");
                    }
                }
            }
        }
    }

    /// A loop end that keeps questions refuses an `answers.md` that is there
    /// but can't be read, or a malformed `answered.tsv`, naming it, before
    /// it writes `asked.tsv`: the file keeps its bytes and the session's
    /// ledger line its verdict `-`.
    #[test]
    fn the_end_refuses_an_unreadable_answers_md() {
        const NOT_UTF8: &[u8] = b"\xff\xfe\n";
        for kind in KINDS {
            for (name, text) in [("answers.md", NOT_UTF8), (ANSWERED, b"junk\n".as_slice())] {
                let looped = Loop::new(kind);
                session_with(&looped, 1, "next", &[("question", "q1", "Which way?")]);
                let path = looped.dir().join(name);
                fs::write(&path, text).expect("unreadable");
                let pid = std::process::id().to_string();
                let error = end_loop(
                    &looped.dir(),
                    &|name| (name == "LARCH_IMPLEMENT_EPIC_LOOP_PID").then(|| pid.clone()),
                    &Pace::fake(0),
                )
                .expect_err(name);
                assert!(error.contains(name), "{error}");
                assert_eq!(fs::read(&path).expect("kept"), text, "{name}");
                assert!(!looped.dir().join("asked.tsv").exists(), "{name}");
                assert_eq!(looped.ledger()[0].1, "-", "{name}");
            }
        }
    }

    /// A `resume` file that can't be written leaves the verdict, the printed
    /// lines and the loop's lock as any other stop does.
    #[test]
    fn an_unwritable_resume_file_leaves_no_lock() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            session_with(&looped, 1, "tripwire", &[]);
            let resume = looped.dir().join("resume");
            fs::create_dir(&resume).expect("unwritable");
            let locks =
                epic_locks(looped.epic, &looped.scratch(), &|_| None).expect("the epic's locks");
            assert!(locks.looping.exists(), "held by the loop");
            let printed = looped.end();
            assert!(printed[0].starts_with("stop\ttripwire\t"), "{printed:?}");
            assert!(
                printed.iter().any(|line| line.starts_with("resume\t")),
                "{printed:?}"
            );
            assert_eq!(looped.ledger()[0].1, "tripwire");
            assert!(!locks.looping.exists(), "let go");
            fs::remove_dir(&resume).expect("resume");
        }
    }

    /// A stop whose resume line needs the epic's description refuses the
    /// end when it can't be read, before `asked.tsv` or `answers.md` is
    /// written: the session's ledger line keeps its verdict `-`.
    #[test]
    fn the_end_refuses_an_unreadable_epic_before_any_write() {
        for kind in KINDS {
            for verdict in ["blocked", "tripwire"] {
                let looped = Loop::new(kind);
                session_with(&looped, 1, verdict, &[("question", "q1", "Which way?")]);
                let error = ledger::conclude(
                    &looped.dir(),
                    &|_| Err("the forge is down".to_owned()),
                    &Pace::fake(0),
                    None,
                    false,
                )
                .expect_err(verdict);
                assert!(error.contains("the forge is down"), "{verdict}: {error}");
                assert!(!looped.dir().join("asked.tsv").exists(), "{verdict}");
                assert!(!looped.dir().join("answers.md").exists(), "{verdict}");
                assert_eq!(looped.ledger()[0].1, "-", "{verdict}");
            }
        }
    }

    /// A `parked` or `questions` that can't be read refuses protocol 2's
    /// settle, naming it, before any write: the row stays waiting, the
    /// answer unused, and the file keeps its bytes.
    #[test]
    fn an_unreadable_run_file_refuses_the_settle() {
        const NOT_UTF8: &[u8] = b"\xff\xfe\n";
        for kind in KINDS {
            for name in ["parked", "questions"] {
                let looped = Loop::new(kind);
                let id = value(&looped.start(), "id").to_owned();
                let run = looped.run(1, &id);
                waiting(&run, &[("question", "q3", MERGE)]);
                answer(&looped, "q3", "Go ahead.").expect("q3");
                let path = run.join(name);
                fs::write(&path, NOT_UTF8).expect(name);
                let before = (file(&run, "waiting.tsv"), file(&looped.dir(), ANSWERED));
                let error = settle(&run, "q3", None).expect_err(name);
                assert!(error.contains(&format!("/{name}: ")), "{error}");
                assert_eq!(fs::read(&path).expect("kept"), NOT_UTF8, "{name}");
                assert_eq!(
                    (file(&run, "waiting.tsv"), file(&looped.dir(), ANSWERED)),
                    before,
                    "{name}"
                );
            }
        }
    }

    /// Acceptance 1 and 7: a `next` end keeps its questions unprinted; an
    /// answer before the next start is recorded with its run and question,
    /// and that start names it beside the `next`'s continuation.
    #[test]
    fn a_next_end_keeps_its_questions_for_answer() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let rows = [("question", "q1", "Which way?"), ("question", "q2", MERGE)];
            let (run, continuation) = session_with(&looped, 1, "next", &rows);
            assert_eq!(looped.end(), [format!("start\t{}", continuation.display())]);
            let shown = run.display().to_string();
            assert_eq!(
                file(&looped.dir(), "asked.tsv"),
                format!(
                    "{ASKED_HEADER}\nq1\t-\tWhich way?\t{shown}\tquestion\nq2\t-\t{MERGE}\t{shown}\tquestion\n"
                )
            );
            assert_eq!(
                answer(&looped, "q2", "Go ahead: merge it first."),
                Ok(vec!["answered\tq2".to_owned()])
            );
            assert_eq!(
                file(&looped.dir(), "answered.tsv"),
                format!(
                    "{ANSWERED_HEADER}\n{shown}\tq2\t-\t-\t-\t-\tGo ahead: merge it first.\t{MERGE}\t{SINCE}\tquestion -\tGo ahead: merge it first.\n"
                )
            );
            assert_eq!(
                file(&looped.dir(), "answers.md"),
                format!("#### q2\n\nQuestion: {MERGE}\n\nAnswer: Go ahead: merge it first.\n\n")
            );
            let printed = looped.start();
            let answers = looped.dir().join("answers-2.md");
            assert_eq!(value(&printed, "answers"), answers.display().to_string());
            assert_eq!(
                value(&printed, "continuation"),
                continuation.display().to_string()
            );
            let moved = fs::read_to_string(&answers).expect("moved");
            assert!(moved.starts_with("#### q2\n"), "{moved}");
            assert!(
                !looped.dir().join("asked.tsv").exists(),
                "the start removed it"
            );
        }
    }

    /// Acceptance 2 and 3: `tripwire` and `denied` stop as before and keep
    /// their questions; `blocked` asks each, the question byte for byte; a
    /// `done` keeps none, and each end removes the last end's.
    #[test]
    fn every_end_but_done_keeps_its_questions() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let rows = [
                ("question", "q1", "Which way?"),
                ("approval", "o/r#5", "a review"),
                ("question", "q2", MERGE),
            ];
            for (n, verdict) in (1..).zip(["tripwire", "denied"]) {
                session_with(&looped, n, verdict, &rows);
                let printed = looped.end();
                assert_eq!(printed[0], format!("stop\t{verdict}\ta reason"));
                // A tripwire stop adds its `tripped` and `raise` lines (#9155).
                let lines = if verdict == "tripwire" { 4 } else { 2 };
                assert_eq!(printed.len(), lines, "{printed:?}");
                let asked = file(&looped.dir(), "asked.tsv");
                assert_eq!(asked.lines().count(), 3, "{asked}");
                assert!(!asked.contains("o/r#5"), "{asked}");
            }
            session_with(&looped, 3, "blocked", &rows);
            let printed = looped.end();
            assert_eq!(
                printed[..3],
                [
                    "ask\tblocked\ta reason".to_owned(),
                    "question\tq1\t-\tWhich way?".to_owned(),
                    format!("question\tq2\t-\t{MERGE}"),
                ]
            );
            assert!(printed[3].starts_with("resume\t"), "{printed:?}");
            let id = value(&looped.start(), "id").to_owned();
            let run = looped.run(4, &id);
            waiting(&run, &rows);
            let summary = finished(&run);
            looped.hand_back(4, "done", &run, "none", &summary.display().to_string());
            assert_eq!(looped.end()[0], "done");
            assert!(!looped.dir().join("asked.tsv").exists());
            assert_eq!(
                answer(&looped, "q1", "x"),
                Err("the last end asked no q1".to_owned())
            );
        }
    }

    /// Acceptance 4 and 6: refusals leave `answered.tsv` and `answers.md`
    /// unchanged.
    #[test]
    fn refused_answers_record_nothing() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let rows = [
                ("question", "q1", "Which way?"),
                ("approval", "o/r#5", "a review"),
            ];
            session_with(&looped, 1, "next", &rows);
            looped.end();
            answer(&looped, "q1", "left").expect("first");
            let before = listing(&looped.dir());
            for (reference, why) in [
                ("q9", "the last end asked no q9"),
                ("o/r#5", "the last end asked no o/r#5"),
                ("q1", "q1 is answered already"),
            ] {
                assert_eq!(answer(&looped, reference, "x"), Err(why.to_owned()));
            }
            assert!(answer(&looped, "q1", " \n").is_err());
            assert_eq!(listing(&looped.dir()), before);
            // Answered under the same heading by hand, not in `answered.tsv`.
            fs::write(looped.dir().join("answered.tsv"), "").expect("emptied");
            let emptied = listing(&looped.dir());
            assert_eq!(
                answer(&looped, "q1", "x"),
                Err("q1 is answered already".to_owned())
            );
            assert_eq!(listing(&looped.dir()), emptied);
            fs::remove_file(looped.dir().join("answers.md")).expect("answers");
            let lock = looped.dir().join("ledger.lock");
            fs::write(&lock, format!("{} another writer\n", std::process::id())).expect("lock");
            let listed = listing(&looped.dir());
            assert_eq!(
                answer(&looped, "q1", "x"),
                Err(format!(
                    "the ledger lock {} is held by {} another writer: nothing recorded",
                    lock.display(),
                    std::process::id()
                ))
            );
            assert_eq!(listing(&looped.dir()), listed);
        }
    }

    /// Acceptance 5: mid-session, an answer to a question row of the
    /// running session's run goes to `answered.tsv` alone; before that run
    /// exists, or for a ref it doesn't ask, it is refused.
    #[test]
    fn a_running_session_takes_answers_to_its_own_run() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let id = value(&looped.start(), "id").to_owned();
            let dir = looped.dir();
            assert_eq!(
                answer(&looped, "q1", "x"),
                Err(format!(
                    "{} asked no question, and session 1 has no run under way to answer one in",
                    dir.display()
                ))
            );
            let run = looped.run(1, &id);
            waiting(&run, &[("question", "q1", "Which way?")]);
            assert_eq!(
                answer(&looped, "q7", "x"),
                Err(format!(
                    "session 1's run asks no q7: {}/waiting.tsv has no such question or person row",
                    run.display()
                ))
            );
            assert_eq!(
                answer(&looped, "q1", "Left."),
                Ok(vec!["answered\tq1".to_owned()])
            );
            assert_eq!(
                file(&dir, "answered.tsv"),
                format!(
                    "{ANSWERED_HEADER}\n{}\tq1\t-\t-\t-\t-\tLeft.\tWhich way?\t{SINCE}\tquestion -\tLeft.\n",
                    run.display()
                )
            );
            assert!(!dir.join("answers.md").exists());
            assert_eq!(
                answer(&looped, "q1", "Right."),
                Err("q1 is answered already".to_owned())
            );
        }
    }

    /// A mid-session answer to a question the session's `tripwire` end
    /// keeps reaches the next start's answers file, and is not taken again.
    #[test]
    fn a_mid_session_answer_reaches_the_next_start() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let id = value(&looped.start(), "id").to_owned();
            let run = looped.run(1, &id);
            waiting(
                &run,
                &[("question", "q3", MERGE), ("question", "q4", "Wait?")],
            );
            assert_eq!(
                answer(&looped, "q3", "Go ahead: merge it first."),
                Ok(vec!["answered\tq3".to_owned()])
            );
            assert!(!looped.dir().join("answers.md").exists());
            let continuation = run.join("continue.md");
            fs::write(&continuation, CONTINUATION).expect("continuation");
            looped.hand_back(
                1,
                "tripwire",
                &run,
                &continuation.display().to_string(),
                "none",
            );
            assert_eq!(looped.end()[0], "stop\ttripwire\ta reason");
            assert_eq!(
                answer(&looped, "q3", "again"),
                Err("q3 is answered already".to_owned())
            );
            let printed = looped.start();
            let answers = looped.dir().join("answers-2.md");
            assert_eq!(value(&printed, "answers"), answers.display().to_string());
            assert_eq!(
                fs::read_to_string(&answers).expect("moved"),
                format!("#### q3\n\nQuestion: {MERGE}\n\nAnswer: Go ahead: merge it first.\n\n")
            );
        }
    }

    /// #9408: a person step is done on the operator's word. A `blocked`
    /// end asks its person row with the questions; the word is recorded
    /// between sessions and reaches the next start, and the next session's
    /// settle marks it used. Mid-session, a person row of the running
    /// session's run takes the word too.
    #[test]
    fn a_person_row_takes_the_operators_word() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let rows = [
                ("question", "q1", "Which way?"),
                ("person", "p1", "Sign the release."),
                ("approval", "o/r#5", "a review"),
            ];
            let (run, _) = session_with(&looped, 1, "blocked", &rows);
            let printed = looped.end();
            assert_eq!(
                printed[..3],
                [
                    "ask\tblocked\ta reason".to_owned(),
                    "question\tq1\t-\tWhich way?".to_owned(),
                    "question\tp1\t-\tSign the release.".to_owned(),
                ]
            );
            assert!(printed[3].starts_with("resume\t"), "{printed:?}");
            let shown = run.display().to_string();
            assert_eq!(
                answer(&looped, "p1", "Signed."),
                Ok(vec!["answered\tp1".to_owned()])
            );
            assert_eq!(
                file(&looped.dir(), "answered.tsv"),
                format!(
                    "{ANSWERED_HEADER}\n{shown}\tp1\t-\t-\t-\t-\tSigned.\tSign the release.\t{SINCE}\tperson\tSigned.\n"
                )
            );
            assert_eq!(
                answer(&looped, "p1", "again"),
                Err("p1 is answered already".to_owned())
            );
            let id = value(&looped.start(), "id").to_owned();
            assert_eq!(
                fs::read_to_string(looped.dir().join("answers-2.md")).expect("moved"),
                "#### p1\n\nQuestion: Sign the release.\n\nAnswer: Signed.\n\n"
            );
            let next = looped.run(2, &id);
            waiting(
                &next,
                &[
                    ("person", "p1", "Sign the release."),
                    ("person", "p2", "Tag it."),
                    ("approval", "o/r#5", "a review"),
                ],
            );
            let listed = file(&next, "waiting.tsv");
            let recorded = file(&looped.dir(), "answered.tsv");
            assert_eq!(
                settle(&next, "p1", Some("x")),
                Err("--answer: a question's answer is the operator's recorded words".to_owned())
            );
            assert_eq!(
                settle(&next, "o/r#5", Some("x")),
                Err("--answer: approval rows take no answer under protocol 2".to_owned())
            );
            assert_eq!(file(&next, "waiting.tsv"), listed);
            assert_eq!(file(&looped.dir(), "answered.tsv"), recorded);
            assert_eq!(
                settle(&next, "p1", None),
                Ok(vec!["settled\tp1".to_owned()])
            );
            let answered = file(&looped.dir(), "answered.tsv");
            let used = answered
                .lines()
                .nth(1)
                .and_then(|line| line.split('\t').nth(5));
            assert_ne!(used, Some("-"), "{answered}");
            assert_eq!(
                answer(&looped, "p2", "Tagged."),
                Ok(vec!["answered\tp2".to_owned()])
            );
            assert!(!looped.dir().join("answers.md").exists());
            assert!(file(&looped.dir(), "answered.tsv").ends_with(&format!(
                "{}\tp2\t-\t-\t-\t-\tTagged.\tTag it.\t{SINCE}\tperson\tTagged.\n",
                next.display()
            )),);
        }
    }

    fn settle(run: &Path, reference: &str, given: Option<&str>) -> Result<Vec<String>, String> {
        let run = Run::open(run)?;
        settle_two(&run, reference, given, None, &Pace::fake(0)).map(|outcome| outcome.lines)
    }

    /// Acceptance 8 and 9: a settle logs the operator's recorded words and
    /// marks them used, even in the next session's run the question was
    /// restored into; a reused ref asking another question, or one never
    /// answered, settles only as withdrawn and logs no words (#9734);
    /// `--answer` is refused.
    #[test]
    fn a_settle_logs_the_recorded_words() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            session_with(
                &looped,
                1,
                "next",
                &[("question", "q3", MERGE), ("question", "q4", "Wait?")],
            );
            looped.end();
            answer(&looped, "q3", "Go ahead: merge it first.").expect("q3");
            answer(&looped, "q4", "Hold.").expect("q4");
            let id = value(&looped.start(), "id").to_owned();
            let run = looped.run(2, &id);
            waiting(
                &run,
                &[
                    ("question", "q3", MERGE),
                    ("question", "q4", "Another question?"),
                    ("question", "q5", "Never answered?"),
                ],
            );
            assert_eq!(
                settle(&run, "q3", Some("paraphrase")),
                Err("--answer: a question's answer is the operator's recorded words".to_owned())
            );
            assert_eq!(settle(&run, "q3", None), Ok(vec!["settled\tq3".to_owned()]));
            for reference in ["q4", "q5"] {
                let refused = settle(&run, reference, None).expect_err("unanswered");
                assert!(refused.contains("is not recorded"), "{refused}");
                let opened = Run::open(&run).expect("run");
                let withdrawn = settle_two(&opened, reference, None, Some("moot"), &Pace::fake(0));
                assert_eq!(
                    withdrawn.expect("withdrawn").lines,
                    [format!("settled\t{reference}")]
                );
            }
            let timeline = file(&run, "log.md");
            let texts: Vec<&str> = timeline
                .lines()
                .filter_map(|line| line.split_once(" answer: ").map(|(_, text)| text))
                .collect();
            assert_eq!(
                texts,
                [
                    "q3 holds -: Go ahead: merge it first.",
                    "q4 holds -",
                    "q5 holds -"
                ],
                "{timeline}"
            );
            let answered = file(&looped.dir(), "answered.tsv");
            let used: Vec<&str> = answered
                .lines()
                .skip(1)
                .map(|line| line.split('\t').nth(5).expect("used"))
                .collect();
            assert_eq!(used.len(), 2, "{answered}");
            assert_ne!(used[0], "-", "q3's answer is used");
            assert_eq!(used[1], "-", "q4's answer asked another question");
            assert_eq!(
                settle(&run, "q3", None),
                Err("`q3` is not on the waiting list".to_owned())
            );
        }
    }

    /// Acceptance 10: under protocol 1, `waiting-settle` logs the answer as
    /// given, as version 58 did.
    #[test]
    fn protocol_one_settles_as_version_58() {
        let looped = Loop::new(ForgeKind::GitHub);
        let run = looped.world.run.dir.clone();
        waiting(&run, &[("question", "q1", "Which way?")]);
        let settled = lines(waiting_settle(&WaitingSettleArgs {
            run: run.clone(),
            reference: "q1".to_owned(),
            answer: Some("go".to_owned()),
            lift: None,
            withdrawn: None,
        }));
        assert_eq!(settled, ["settled q1"]);
        assert!(file(&run, "log.md").ends_with(" answer: q1: go\n"));
    }

    // ---- The operator's tripwire limit (#9155) ------------------------------

    fn set_limit(run: &Path, amount: &str) -> Vec<String> {
        lines(crate::implement_epic_commands::watching::tripwire_verb(
            &crate::implement_epic_commands::TripwireArgs {
                run: run.to_path_buf(),
                set: Some(amount.to_owned()),
            },
        ))
    }

    /// `loop-end` with the plugin root `root`.
    fn end_at(looped: &Loop, root: &Path) -> Vec<String> {
        let pid = std::process::id().to_string();
        let root = root.display().to_string();
        end_loop(
            &looped.dir(),
            &|name| match name {
                "LARCH_IMPLEMENT_EPIC_LOOP_PID" => Some(pid.clone()),
                "CLAUDE_PLUGIN_ROOT" => Some(root.clone()),
                _ => None,
            },
            &Pace::fake(0),
        )
        .expect("loop-end")
    }

    /// Acceptance 3 and 5: a limit set in a session reaches the loop's next
    /// session, in its line and its brief, until the loop ends `done`.
    #[test]
    fn a_set_limit_holds_for_the_loop_until_done() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            fs::write(
                looped
                    .root
                    .path()
                    .join("skills/implement-epic/references/v2/session.md"),
                "Session {{session}}. Tripwire: {{tripwire}}.\n",
            )
            .expect("v2");
            let printed = looped.start();
            assert_eq!(value(&printed, "tripwire"), "none");
            let at = printed
                .iter()
                .position(|line| line.starts_with("tripwire\t"))
                .expect("tripwire line");
            assert!(printed[at - 1].starts_with("limit\t"), "{printed:?}");
            assert!(printed[at + 1].starts_with("skill\t"), "{printed:?}");
            let run = looped.run(1, value(&printed, "id"));
            let kept = looped.dir().join("tripwire");
            assert_eq!(
                set_limit(&run, "40"),
                [format!("limit 40.00 set {}", kept.display())]
            );
            let file = run.join("continue.md");
            fs::write(&file, CONTINUATION).expect("continuation");
            looped.hand_back(1, "tripwire", &run, &file.display().to_string(), "none");
            looped.end();

            let printed = looped.start();
            assert_eq!(value(&printed, "tripwire"), "40.00");
            let brief = fs::read_to_string(looped.dir().join("session-2-brief.md")).expect("brief");
            assert_eq!(brief, "Session 2. Tripwire: 40.00.\n");
            let run = looped.run(2, value(&printed, "id"));
            let summary = finished(&run);
            looped.hand_back(2, "done", &run, "none", &summary.display().to_string());
            assert_eq!(looped.end()[0], "done");
            assert!(!kept.exists());
            looped.reopen();
            assert_eq!(value(&looped.start(), "tripwire"), "none");
        }
    }

    /// Acceptance 7: after a tripwire stop `loop-end` prints the kept trip,
    /// then a `raise` command whose run path, holding a space and a quote,
    /// runs as printed.
    #[test]
    fn a_tripwire_stop_prints_its_trip_and_a_command_that_runs() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let id = value(&looped.start(), "id").to_owned();
            let made = looped.run(1, &id);
            let run = made.with_file_name("run it's");
            fs::rename(&made, &run).expect("rename");
            fs::write(run.join("tripped"), "tripped 20.00 finished 25.00\n").expect("kept");
            let file = run.join("continue.md");
            fs::write(&file, CONTINUATION).expect("continuation");
            looped.hand_back(1, "tripwire", &run, &file.display().to_string(), "none");
            let root = tempfile::tempdir().expect("root"); // lint-tempfile-dir: ok a disposable plugin root
            let scripts = root.path().join("scripts");
            fs::create_dir_all(&scripts).expect("scripts");
            let script = scripts.join("larch.sh");
            fs::write(
                &script,
                "#!/bin/sh\nfor word in \"$@\"; do printf '%s\\n' \"$word\"; done\n",
            )
            .expect("script");
            fs::set_permissions(
                &script,
                <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
            )
            .expect("mode");
            let printed = end_at(&looped, root.path());
            assert_eq!(printed[0], "stop\ttripwire\ta reason");
            assert_eq!(printed[1], "tripped\t20.00\tfinished\t25.00");
            assert!(printed[4].starts_with("resume\t"), "{printed:?}");
            let command = printed[3]
                .strip_prefix("raise\t")
                .expect("raise line")
                .replace("<dollars>", "25");
            let output = std::process::Command::new("/bin/sh") // lint-subprocess-via-runner: ok test-only shell that runs the printed raise command
                .arg("-c")
                .arg(&command)
                .output()
                .expect("sh");
            assert!(output.status.success(), "{command}");
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                format!(
                    "implement-epic\ntripwire\n--run\n{}\n--set\n25\n",
                    run.display()
                )
            );
        }
    }

    /// Acceptance 8: with no kept trip the run's last lines are only named; with
    /// no run of the session, no `raise` line.
    #[test]
    fn a_tripwire_stop_without_a_kept_trip_only_names_the_last_lines() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let id = value(&looped.start(), "id").to_owned();
            let run = looped.run(1, &id);
            fs::write(
                run.join("trip-lines"),
                "spend 30.00\nfinished 3 10.00\nstarted 3 10.00\nskills 0 0.00\ntripwire 20.00 ok\n",
            )
            .expect("lines");
            let file = run.join("continue.md");
            fs::write(&file, CONTINUATION).expect("continuation");
            looped.hand_back(1, "tripwire", &run, &file.display().to_string(), "none");
            let printed = looped.end();
            assert_eq!(
                printed[1],
                "tripped\t-\tunread: the session kept no trip; its last pricing, which may be later, says `tripwire 20.00 ok`"
            );
            assert!(printed[3].starts_with("resume\t"), "{printed:?}");

            looped.start();
            let elsewhere = looped.scratch().join("not-a-run");
            fs::create_dir_all(&elsewhere).expect("dir");
            let file = elsewhere.join("continue.md");
            fs::write(&file, CONTINUATION).expect("continuation");
            looped.hand_back(
                2,
                "tripwire",
                &elsewhere,
                &file.display().to_string(),
                "none",
            );
            let printed = looped.end();
            assert_eq!(
                printed,
                [format!(
                    "start\tbroken\trun {} is not session 2's",
                    elsewhere.display()
                )]
            );
        }
    }

    /// Acceptance 12: a protocol-1 loop's tripwire stop prints version 58's
    /// lines, with no `tripped` or `raise` line.
    #[test]
    fn protocol_one_prints_no_tripped_or_raise_line() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            v58_dir(
                &looped,
                Some(&v58_handback("tripwire")),
                false,
                false,
                Some("1\n"),
            );
            let pid = std::process::id().to_string();
            let printed = end_loop(
                &looped.old_dir(),
                &|name| (name == "LARCH_IMPLEMENT_EPIC_LOOP_PID").then(|| pid.clone()),
                &Pace::fake(0),
            )
            .expect("loop-end");
            assert_eq!(
                printed,
                [
                    "stop tripwire w".to_owned(),
                    format!("resume /implement-epic {}", looped.epic)
                ]
            );
        }
    }
}
