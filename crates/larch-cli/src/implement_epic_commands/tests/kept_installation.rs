//! The installation a run keeps (#9735), on both fake forges: `loop-start`
//! pins it, a changed one is refused before a session is issued, another one
//! gives way to the original, and a run with no pin gets one only from its
//! release records.
#[cfg(test)]
mod kept_installation_tests {
    use super::super::{World, names, panel};
    use crate::implement_epic_commands::{
        ImplementEpicCommand, LoopEndArgs, LoopHoldArgs, Run,
        binding::Pace,
        bindings::{set_test_env, set_test_var},
        dispatch,
        installation::{set_test_executable, set_test_released},
        ledger::v2_loop_dir,
        looping::{LoopPlace, Stops, start_loop},
        version::{Release, set_test_release},
    };
    use clap::Parser;
    use larch_core::implement_epic::{
        blocks::{self, DurableState},
        cost::AGENTS_HEADER,
        forge::{Comment, ForgeKind},
        installation::INSTALLATION_FILE,
    };
    use sha2::{Digest, Sha256};
    use std::{
        collections::BTreeMap,
        fs,
        os::unix::fs::PermissionsExt as _,
        path::{Path, PathBuf},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const BRIEF: &str = "skills/implement-epic/references/v2/session.md";
    const PRICES: &str = "skills/implement-epic/prices.tsv";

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

    /// A world whose loop starts from an installation in a plugin cache.
    struct Kept {
        world: World,
        root: PathBuf,
        epic: &'static str,
    }

    impl Kept {
        fn new(kind: ForgeKind) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.forge.add_project(n.app);
            world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
            let scratch = fs::canonicalize(world.scratch()).expect("scratch");
            let state = scratch.display().to_string();
            for name in ["XDG_STATE_HOME", "TMPDIR"] {
                set_test_var(name, &state);
            }
            set_test_release(Some(Release {
                projection: Some("1".repeat(40)),
                source: Some("2".repeat(40)),
            }));
            let root = install(&scratch, "60.0.0", "old build");
            let kept = Self {
                world,
                root,
                epic: n.epic,
            };
            Self::run_from(&kept.root);
            kept
        }

        /// Later verbs run from the installation at `root`.
        fn run_from(root: &Path) {
            set_test_executable(&root.join("bin/larch"));
            set_test_var("CLAUDE_PLUGIN_ROOT", &root.display().to_string());
        }

        fn start(&self, root: &Path) -> Result<Vec<String>, String> {
            self.start_with(root, None, None)
        }

        fn start_with(
            &self,
            root: &Path,
            given: Option<&Path>,
            limit: Option<&str>,
        ) -> Result<Vec<String>, String> {
            self.start_by(root, given, limit, &NoStops)
        }

        fn start_by(
            &self,
            root: &Path,
            given: Option<&Path>,
            limit: Option<&str>,
            stops: &dyn Stops,
        ) -> Result<Vec<String>, String> {
            Self::run_from(root);
            let scratch = self.world.scratch();
            let pid = std::process::id().to_string();
            start_loop(
                &LoopPlace {
                    scratch,
                    epic: self.epic,
                    root,
                    workdir: scratch,
                    limit,
                },
                given,
                &|| Ok(scratch.join("driver.jsonl")),
                &|name: &str| (name == "LARCH_IMPLEMENT_EPIC_LOOP_PID").then(|| pid.clone()),
                &Pace::fake(0),
                stops,
                &|| Ok(panel(&[])),
            )
        }

        fn refused(&self, root: &Path) -> String {
            let sessions = self.sessions();
            let why = self.start(root).expect_err("a refusal");
            assert_eq!(self.sessions(), sessions, "no session is issued");
            assert!(why.contains(self.epic), "{why}");
            why
        }

        fn dir(&self) -> PathBuf {
            let scratch = fs::canonicalize(self.world.scratch()).expect("scratch");
            v2_loop_dir(&scratch, "forge.test", self.epic)
        }

        /// The run directory of session 1, holding the loop's pin, and its
        /// continuation file.
        fn run(&self, name: &str) -> PathBuf {
            let run = self.dir().with_file_name(name);
            let id = fs::read_to_string(self.dir().join("loop")).expect("loop id");
            let pairs = format!(
                "epic\t{}\nsession\t1\nid\t{}\nloop\t{}\nloop_id\t{}\n",
                self.epic,
                id.trim(),
                self.dir().display(),
                id.trim()
            );
            for (path, text) in [
                ("epic", format!("{}\n", self.epic)),
                ("protocol", "2\n".to_owned()),
                ("state.tsv", String::new()),
                ("run.tsv", pairs),
                ("continue.md", CONTINUATION.to_owned()),
                ("notes/later/continue.md", CONTINUATION.to_owned()),
            ] {
                put(&run, path, &text);
            }
            if self.dir().join(INSTALLATION_FILE).exists() {
                fs::copy(
                    self.dir().join(INSTALLATION_FILE),
                    run.join(INSTALLATION_FILE),
                )
                .expect("copy");
            }
            run
        }

        /// Hand back session 1 from `run` with `verdict`, and end it.
        fn hand_back(&self, run: &Path, verdict: &str) {
            let text = format!(
                "session: 1\nverdict: {verdict}\nrun: {0}\ncontinuation: {0}/continue.md\nsummary: none\nwhy: a reason\n",
                run.display()
            );
            put(&self.dir(), "session-1.md", &text);
            self.ended(verdict);
            // `loop-end` keeps the continuation handed back.
            let file = run.join("continue.md").display().to_string();
            let rows = self.sessions().replace("\tepic\t", &format!("\t{file}\t"));
            put(&self.dir(), "sessions.tsv", &rows);
        }

        fn sessions(&self) -> String {
            fs::read_to_string(self.dir().join("sessions.tsv")).unwrap_or_default()
        }

        /// The last session's ledger line ends with `verdict`.
        fn ended(&self, verdict: &str) {
            let text = self.sessions();
            let text = text.trim_end().strip_suffix("\t-\t-").expect("a live line");
            fs::write(
                self.dir().join("sessions.tsv"),
                format!("{text}\t{verdict}\tover\n"),
            )
            .expect("ledger");
        }

        /// The session's costs comment names `skill`, by a trusted author or not.
        fn costs(&self, skill: &str, trusted: bool) {
            let id = self
                .sessions()
                .lines()
                .last()
                .and_then(|line| line.split('\t').nth(1).map(str::to_owned))
                .expect("session id");
            let body = format!(
                "<!-- implement-epic:costs:{id} -->\n```text\ntable agents\n{AGENTS_HEADER}\n\n{skill}\n```\n"
            );
            let mut state = self.world.forge.state();
            let issue = state.issues.get_mut(self.epic).expect("epic");
            let comment = Comment {
                id: "1".to_owned(),
                author: if trusted { "run-bot" } else { "stranger" }.to_owned(),
                author_id: "7".to_owned(),
                trusted,
                body,
                created_at: String::new(),
                system: false,
            };
            issue.comments.push(comment);
            drop(state);
        }
    }

    /// An installation of `version` in the plugin cache under `scratch`.
    fn install(scratch: &Path, version: &str, build: &str) -> PathBuf {
        let root = scratch.join("cache").join(version);
        for (path, text) in [
            (BRIEF, "Session {{session}}.\n".to_owned()),
            ("scripts/larch.sh", "x\n".to_owned()),
            (PRICES, "defaults\n".to_owned()),
            ("bin/larch", build.to_owned()),
            (
                ".claude-plugin/plugin.json",
                format!("{{\"name\": \"larch\", \"version\": \"{version}\"}}\n"),
            ),
        ] {
            put(&root, path, &text);
        }
        for path in ["scripts/larch.sh", "bin/larch"] {
            let mode = fs::Permissions::from_mode(0o755);
            fs::set_permissions(root.join(path), mode).expect("mode");
        }
        root
    }

    fn put(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(path, text).expect("file");
    }

    /// One command line of `implement-epic`.
    #[derive(Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    /// Dispatch one verb, which is refused: why.
    fn why(argv: &[&str]) -> String {
        let line = std::iter::once("implement-epic").chain(argv.iter().copied());
        dispatch(Line::try_parse_from(line).expect("a verb").verb).expect_err("refused")
    }

    fn is_session(printed: &[String], n: u32) -> bool {
        printed.contains(&format!("session\t{n}"))
    }

    #[test]
    fn a_change_at_the_same_path_is_refused_until_it_is_restored() {
        for kind in KINDS {
            let kept = Kept::new(kind);
            assert!(is_session(&kept.start(&kept.root).expect("first"), 1));
            for (path, was) in [
                ("bin/larch", "old build"),
                (BRIEF, "Session {{session}}.\n"),
            ] {
                put(&kept.root, path, "changed");
                let why = kept.refused(&kept.root);
                let named = if path == BRIEF { BRIEF } else { "executable" };
                assert!(why.contains(&format!("(changed: {named})")), "{why}");
                assert!(
                    why.contains("larch 60.0.0 (projection 111111111111"),
                    "{why}"
                );
                assert!(why.contains("claude --plugin-dir"), "{why}");
                put(&kept.root, path, was);
            }
            assert!(is_session(&kept.start(&kept.root).expect("restored"), 2));
        }
    }

    #[test]
    fn saved_settings_stand_for_their_defaults_file_alone() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        put(&kept.root, PRICES, "newer defaults\n");
        assert!(kept.refused(&kept.root).contains(PRICES));
        let pin = kept.dir().join(INSTALLATION_FILE);
        let sha = larch_core::hex_lower(&Sha256::digest("defaults\n"));
        let row = format!("saved\t{sha}\t{PRICES}\tprices-saved.tsv\n");
        fs::write(&pin, fs::read_to_string(&pin).expect("pin") + &row).expect("pin");
        let why = kept.refused(&kept.root);
        assert!(why.contains("missing or changed"), "{why}");
        put(&kept.dir(), "prices-saved.tsv", "defaults\n");
        kept.start(&kept.root).expect("the snapshot stands");
        fs::remove_file(kept.root.join(PRICES)).expect("no defaults file");
        kept.start(&kept.root).expect("no defaults file is needed");
        put(&kept.root, BRIEF, "changed");
        assert!(kept.refused(&kept.root).contains(BRIEF));
    }

    #[test]
    fn an_upgrade_beside_it_gives_way_to_the_original() {
        for kind in KINDS {
            let kept = Kept::new(kind);
            kept.start(&kept.root).expect("first");
            let sessions = kept.sessions();
            let cache = kept.root.parent().and_then(Path::parent).expect("cache");
            let new = install(cache, "61.0.0", "new build");
            let root = kept.root.display();
            assert_eq!(
                kept.start(&new).expect("the original"),
                [format!(
                    "installation\t{root}\t{root}/skills/implement-epic/SKILL.md"
                )]
            );
            assert_eq!(kept.sessions(), sessions);
            let end = || {
                ImplementEpicCommand::LoopEnd(LoopEndArgs {
                    dir: kept.dir(),
                    cancel: false,
                })
            };
            assert_eq!(
                dispatch(end()).expect_err("handed over"),
                format!("handed over to {root}")
            );
            put(&kept.root, "bin/larch", "another build");
            let why = kept.refused(&new);
            assert!(why.contains("needs larch 60.0.0"), "{why}");
            assert!(why.contains("found larch 61.0.0"), "{why}");
            assert!(
                why.contains("the required one has changed: executable"),
                "{why}"
            );
            fs::remove_dir_all(&kept.root).expect("uninstall");
            let why = dispatch(end()).expect_err("gone");
            assert!(why.contains("no longer installed"), "{why}");
            // What reaches a session by the loop is held to the pin too.
            let looped = kept.dir().display().to_string();
            for verb in [
                &["loop-word", "--words", "Go."][..],
                &["loop-report", "--agent", "a", "--report", "Over."],
            ] {
                let why = self::why(&[verb, &["--loop", &looped]].concat());
                assert!(why.contains("no longer installed"), "{why}");
            }
            // Withdrawing an authority works with any larch.
            let typed = serde_json::json!({
                "type": "user",
                "uuid": "u1",
                "origin": {"kind": "human"},
                "message": {"content": "Hold."},
            });
            let transcript = kept.world.claude_session("driver");
            fs::write(transcript, format!("{typed}\n")).expect("transcript");
            let hold = ImplementEpicCommand::LoopHold(LoopHoldArgs {
                dir: kept.dir(),
                words: "Hold.".to_owned(),
            });
            assert_eq!(dispatch(hold).expect("hold").lines, ["ended none"]);
            for verdict in ["tripwire", "done"] {
                kept.ended(verdict);
                if verdict == "tripwire" {
                    kept.refused(&new);
                    fs::write(kept.dir().join("sessions.tsv"), &sessions).expect("ledger");
                }
            }
            // The run is done: a fresh one uses the upgrade.
            let printed = kept.start(&new).expect("a fresh run");
            assert!(printed.contains(&"skill\t61.0.0".to_owned()), "{printed:?}");
        }
    }

    #[test]
    fn an_installation_elsewhere_is_never_run() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let other = install(&kept.root.join("other"), "61.0.0", "new build");
        assert!(kept.refused(&other).contains("installed at another place"));
    }

    #[test]
    fn a_run_with_no_pin_gets_one_only_from_its_release_records() {
        let ours = format!("skill 60.0.0 {} {}", "1".repeat(40), "2".repeat(40));
        for kind in KINDS {
            for (skill, trusted, missing) in [
                (ours.as_str(), true, None),
                (ours.as_str(), false, Some("no trusted costs comment")),
                ("", true, Some("it names no larch")),
                ("skill 60.0.0 x", true, Some("is no line of one")),
                (
                    &format!("{ours}\n{}", ours.replace("1111", "3333")),
                    true,
                    Some("names its larch twice"),
                ),
                ("skill 60.0.0 - -", true, Some("no released build")),
                (
                    &ours.replace("1111", "3333"),
                    true,
                    Some("name another release"),
                ),
                (
                    &ours.replace("60.0.0", "59.0.0"),
                    true,
                    Some("more than one larch"),
                ),
            ] {
                let kept = Kept::new(kind);
                kept.start(&kept.root).expect("first");
                kept.costs(skill, trusted);
                let pin = kept.dir().join(INSTALLATION_FILE);
                fs::remove_file(&pin).expect("an earlier larch's loop");
                let end = ImplementEpicCommand::LoopEnd(LoopEndArgs {
                    dir: kept.dir(),
                    cancel: false,
                });
                let why = dispatch(end).expect_err("no pin");
                assert!(why.contains("only `loop-start` can establish"), "{why}");
                let Some(missing) = missing else {
                    let printed = kept.start(&kept.root).expect("established");
                    assert!(is_session(&printed, 2));
                    assert!(pin.is_file());
                    continue;
                };
                // A lift's restoration that is still owed comes first.
                let state = kept.world.scratch().join("larch-implement-epic-approvals");
                put(&state, "forge.test_7.20260101T000000Z.4242.json", "{");
                let why = kept.refused(&kept.root);
                assert!(why.contains(missing), "{why}");
                assert!(why.contains("Last recorded: larch"), "{why}");
                assert!(why.contains("approvals restore`"), "{why}");
                assert!(!pin.exists());
                assert!(
                    state
                        .join("forge.test_7.20260101T000000Z.4242.json")
                        .is_file()
                );
            }
        }
    }

    #[test]
    fn a_pin_that_cannot_be_read_is_not_a_missing_one() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let pin = kept.dir().join(INSTALLATION_FILE);
        let root = kept.root.display().to_string();
        let text = fs::read_to_string(&pin).expect("pin");
        let broken = text.replace("executable\t", "executable\tx");
        fs::write(&pin, &broken).expect("pin");
        let state = kept.world.scratch().join("larch-implement-epic-approvals");
        put(&state, "forge.test_7.20260101T000000Z.4242.json", "{");
        let dir = kept.dir().display().to_string();
        for why in [kept.refused(&kept.root), why(&["loop-end", "--loop", &dir])] {
            assert!(why.contains("cannot be verified"), "{why}");
            assert!(
                why.contains(&format!("records, larch 60.0.0 at {root}")),
                "{why}"
            );
            assert!(!why.contains("${CLAUDE_PLUGIN_ROOT}"), "{why}");
            let first = why
                .find(&format!(
                    "`CLAUDE_PLUGIN_ROOT=\"{root}\" env -u LARCH_BINARY \"{root}/scripts/larch.sh\" implement-epic approvals restore`"
                ))
                .expect("the restoration");
            let then = why.find("claude --plugin-dir").expect("the resume command");
            assert!(first < then, "{why}");
            assert!(
                why.contains(&format!("`/implement-epic {}`", kept.epic)),
                "{why}"
            );
        }
        assert_eq!(fs::read_to_string(&pin).expect("pin"), broken, "kept");
        // An installation that can't be read is refused the same way.
        fs::write(&pin, text).expect("pin");
        fs::remove_file(kept.root.join("bin/larch")).expect("no executable");
        let why = kept.refused(&kept.root);
        assert!(why.contains("it cannot be read"), "{why}");
        assert!(why.contains("needs larch 60.0.0"), "{why}");
        assert!(
            why.contains("`implement-epic approvals restore` with any larch"),
            "{why}"
        );
        // One beside it that can is named.
        let cache = kept.root.parent().and_then(Path::parent).expect("cache");
        let new = install(cache, "61.0.0", "new build");
        let named = format!("CLAUDE_PLUGIN_ROOT=\"{}\" env", new.display());
        assert!(kept.refused(&kept.root).contains(&named));
        set_test_env(Some(BTreeMap::new()));
    }

    #[test]
    fn a_new_run_says_which_installation_it_took() {
        let kept = Kept::new(ForgeKind::GitHub);
        let line = format!("pinned\t60.0.0\t{}", kept.root.display());
        assert!(kept.start(&kept.root).expect("first").contains(&line));
        let next = kept.start(&kept.root).expect("second");
        assert!(
            !next.iter().any(|line| line.starts_with("pinned")),
            "{next:?}"
        );
        // A scratch directory that lost the loop of an epic at work.
        let kept = Kept::new(ForgeKind::GitHub);
        let state = blocks::render_state_written(&DurableState::default(), "59.0.0");
        let body = blocks::write_block("Plan.\n", "state", Some(&state)).expect("body");
        kept.world
            .forge
            .state()
            .issues
            .get_mut(kept.epic)
            .expect("epic")
            .body = body;
        let printed = kept.start(&kept.root).expect("first");
        assert!(
            printed.contains(&format!(
                "pinned\t60.0.0\t{}\tthe epic was last written by larch 59.0.0, and this scratch directory has no record of that run",
                kept.root.display()
            )),
            "{printed:?}"
        );
    }

    #[test]
    fn a_link_among_the_installed_files_is_refused() {
        let kept = Kept::new(ForgeKind::GitHub);
        let outside = kept.world.scratch().join("outside");
        put(&outside, "x.md", "text\n");
        for link in ["skills/implement-epic/references/v2/x.md", "agents"] {
            let link = kept.root.join(link);
            std::os::unix::fs::symlink(&outside, &link).expect("link");
            let why = kept.start(&kept.root).expect_err("a link");
            assert!(why.contains("is a symbolic link"), "{why}");
            assert!(why.contains(kept.epic), "{why}");
            assert_eq!(kept.sessions(), "", "nothing started");
            fs::remove_file(link).expect("unlink");
        }
        kept.start(&kept.root).expect("plain files");
    }

    #[test]
    fn a_loop_that_lost_its_ledger_keeps_its_pin() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let ledger = kept.dir().join("sessions.tsv");
        let pin = kept.dir().join(INSTALLATION_FILE);
        let was = fs::read_to_string(&pin).expect("pin");
        let rows = kept.sessions();
        let new = install(
            kept.root.parent().and_then(Path::parent).expect("cache"),
            "61.0.0",
            "new build",
        );
        fs::remove_file(&ledger).expect("lost");
        let refused = |what: &str| {
            let why = kept.start(&new).expect_err(what);
            assert!(why.contains("needs larch 60.0.0"), "{what}: {why}");
            assert!(why.contains("sessions.tsv"), "{what}: {why}");
            assert_eq!(fs::read_to_string(&pin).expect("pin"), was, "{what}");
        };
        refused("missing");
        fs::write(&ledger, "").expect("empty");
        refused("empty");
        fs::write(&ledger, "x\n").expect("malformed");
        refused("malformed");
        fs::remove_file(&ledger).expect("file");
        fs::create_dir(&ledger).expect("unreadable");
        refused("unreadable");
        fs::remove_dir(&ledger).expect("dir");
        fs::write(&ledger, rows).expect("restored");
        assert!(is_session(&kept.start(&kept.root).expect("goes on"), 2));
    }

    #[test]
    fn a_continuation_keeps_its_runs_installation_at_any_depth() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let run = kept.run("one");
        kept.hand_back(&run, "limit");
        let new = install(
            kept.root.parent().and_then(Path::parent).expect("cache"),
            "61.0.0",
            "new build",
        );
        let there = format!(
            "installation\t{0}\t{0}/skills/implement-epic/SKILL.md",
            kept.root.display()
        );
        for file in ["continue.md", "notes/later/continue.md"] {
            let printed = kept.start_with(&new, Some(&run.join(file)), None);
            assert_eq!(
                printed.expect("the original"),
                std::slice::from_ref(&there),
                "{file}"
            );
        }
        // The run's copy alone, which `loop-start` never wrote, is refused.
        let pin = run.join(INSTALLATION_FILE);
        let text = fs::read_to_string(&pin).expect("pin");
        let own = larch_core::hex_lower(&Sha256::digest("old build"));
        let forged = larch_core::hex_lower(&Sha256::digest("forged"));
        fs::write(&pin, text.replace(&own, &forged)).expect("forged");
        put(&kept.root, "bin/larch", "forged");
        let why = kept
            .start_with(&new, Some(&run.join("continue.md")), None)
            .expect_err("forged");
        assert!(
            why.contains("no record that `loop-start` wrote it"),
            "{why}"
        );
        // A run of another epic, or one that is a run no more, establishes
        // nothing, for a loop that goes on too.
        fs::write(&pin, &text).expect("pin");
        put(&kept.root, "bin/larch", "old build");
        let ledger = kept.sessions();
        for verdict in ["limit", "tripwire"] {
            let rows = ledger.replace("\tlimit\t", &format!("\t{verdict}\t"));
            put(&kept.dir(), "sessions.tsv", &rows);
            let refused = |missing: &str| {
                let why = kept
                    .start_with(&kept.root, Some(&run.join("notes/later/continue.md")), None)
                    .expect_err("no origin");
                assert!(why.contains(missing), "{verdict}: {why}");
            };
            put(&run, "epic", "other/app#9\n");
            refused("is other/app#9's");
            put(&run, "epic", &format!("{}\n", kept.epic));
            let pairs = fs::read_to_string(run.join("run.tsv")).expect("run.tsv");
            put(&run, "run.tsv", "epic\tother/app#9\n");
            refused("names no run of");
            put(&run, "run.tsv", &pairs);
            fs::remove_file(run.join("epic")).expect("no run");
            refused("left no record");
            put(&run, "epic", &format!("{}\n", kept.epic));
        }
    }

    #[test]
    fn an_earlier_release_beside_the_upgrade_gets_the_pin() {
        let (projection, source) = ("1".repeat(40), "2".repeat(40));
        let build = format!("old build {projection} {source}");
        for kind in KINDS {
            let kept = Kept::new(kind);
            set_test_released(None);
            put(&kept.root, "bin/larch", &build);
            kept.start(&kept.root).expect("first");
            kept.costs(&format!("skill 60.0.0 {projection} {source}"), true);
            // Larch 60.0.0 keeps neither the pin nor a record of it.
            let pin = kept.dir().join(INSTALLATION_FILE);
            fs::remove_file(&pin).expect("no pin");
            fs::remove_dir_all(
                kept.world
                    .scratch()
                    .join("larch/implement-epic/installations"),
            )
            .expect("no record");
            let cache = kept.root.parent().and_then(Path::parent).expect("cache");
            let new = install(cache, "61.0.0", "new build");
            set_test_release(Some(Release {
                projection: Some("3".repeat(40)),
                source: Some("4".repeat(40)),
            }));
            put(&kept.root, "bin/larch", "another build");
            let why = kept.refused(&new);
            assert!(why.contains("is not that build"), "{why}");
            // The commits alone prove nothing: the published one is needed.
            put(&kept.root, "bin/larch", &format!("patched {build}"));
            let why = kept.refused(&new);
            assert!(why.contains("cannot be verified: there is none"), "{why}");
            set_test_released(Some(build.as_bytes()));
            let why = kept.refused(&new);
            assert!(why.contains("is not the one the release"), "{why}");
            let away = cache.join("away");
            fs::rename(&kept.root, &away).expect("uninstall");
            let why = kept.refused(&new);
            assert!(why.contains("is not installed at"), "{why}");
            fs::rename(&away, &kept.root).expect("install");
            assert!(!pin.exists());
            put(&kept.root, "bin/larch", &build);
            let sessions = kept.sessions();
            let root = kept.root.display();
            let there = [format!(
                "installation\t{root}\t{root}/skills/implement-epic/SKILL.md"
            )];
            assert_eq!(kept.start(&new).expect("established"), there);
            assert!(pin.is_file());
            assert_eq!(kept.sessions(), sessions);
            assert_eq!(kept.start(&new).expect("pinned"), there);
            // A later replacement of it is refused.
            put(&kept.root, "bin/larch", &format!("patched {build}"));
            assert!(kept.refused(&new).contains("has changed: executable"));
        }
    }

    #[test]
    fn contradictory_costs_records_establish_nothing() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let ours = format!("skill 60.0.0 {} {}", "1".repeat(40), "2".repeat(40));
        kept.costs(&ours, true);
        kept.costs(&ours.replace("60.0.0", "59.0.0"), true);
        fs::remove_file(kept.dir().join(INSTALLATION_FILE)).expect("no pin");
        let why = kept.refused(&kept.root);
        assert!(why.contains("repeats part 1"), "{why}");
    }

    #[test]
    fn a_verb_needs_the_loops_own_pin() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let run = kept.run("one");
        let at = run.display().to_string();
        let show = ["show", "--run", &at];
        let pairs = fs::read_to_string(run.join("run.tsv")).expect("run.tsv");
        for text in ["", "epic\tx\n", "loop\t/nowhere\n"] {
            fs::write(run.join("run.tsv"), text).expect("run.tsv");
            let why = why(&show);
            assert!(
                why.contains("no intact record names the run's loop"),
                "{why}"
            );
        }
        fs::remove_file(run.join("run.tsv")).expect("run.tsv");
        assert!(why(&show).contains("no intact record"));
        fs::write(run.join("run.tsv"), &pairs).expect("run.tsv");
        // A review's compiled findings are checked by the step directory.
        let step = format!("{at}/steps/s1");
        fs::create_dir_all(&step).expect("step");
        let check = [
            "check-worker",
            "--kind",
            "findings",
            "--dir",
            &step,
            "--round",
            "1",
        ];
        put(&kept.root, BRIEF, "changed");
        assert!(why(&check).contains(BRIEF));
        put(&kept.root, BRIEF, "Session {{session}}.\n");
        // The run's copy must agree with the loop's.
        let pin = run.join(INSTALLATION_FILE);
        let text = fs::read_to_string(&pin).expect("pin");
        fs::write(&pin, text.replace("version\t60.0.0", "version\t61.0.0")).expect("pin");
        assert!(why(&show).contains("and the run records larch 61.0.0"));
        // Once the loop has begun a later run, larch's record vouches for it.
        fs::write(&pin, &text).expect("pin");
        let loops = kept.dir().join(INSTALLATION_FILE);
        fs::write(&loops, text.replace("version\t60.0.0", "version\t61.0.0")).expect("pin");
        assert!(why(&show).contains("and the run records larch 60.0.0"));
        fs::write(kept.dir().join("loop"), "20270101T000000Z-0000\n").expect("loop");
        let opened = Run::open(&run).expect("run");
        assert_eq!(opened.epic(), kept.epic);
        // That record is of the loop's id and its ledger's session alone.
        for (key, id) in [("id", "none"), ("loop_id", "20270101T000001Z-0000")] {
            let own = pairs
                .lines()
                .find(|line| line.starts_with(&format!("{key}\t")))
                .expect("a pair");
            let other = pairs.replace(own, &format!("{key}\t{id}"));
            fs::write(run.join("run.tsv"), other).expect("run.tsv");
            assert!(why(&show).contains("and the run records larch 60.0.0"));
        }
        fs::write(run.join("run.tsv"), &pairs).expect("run.tsv");
        put(&kept.root, BRIEF, "changed");
        assert!(why(&show).contains("(changed: "));
        fs::remove_file(&loops).expect("no pin");
        assert!(why(&show).contains("the loop's own installation record is missing"));
        let scratch = kept.world.scratch().display().to_string();
        let start = [
            "start-run",
            "--scratch",
            &scratch,
            "--epic",
            kept.epic,
            "--session",
            "1",
            "--protocol",
            "2",
        ];
        assert!(why(&start).contains("no intact record"));
        // A pin is not enough: the loop is the epic's and issued the session.
        fs::write(&loops, &text).expect("pin");
        put(&kept.root, BRIEF, "Session {{session}}.\n");
        let at = kept.dir().display().to_string();
        let id = kept.sessions();
        let id = id.lines().last().and_then(|line| line.split('\t').nth(1));
        let id = id.expect("id");
        let copied = kept.world.scratch().join("copied");
        put(&copied, INSTALLATION_FILE, &text);
        let copied = copied.display().to_string();
        for (looped, epic, id) in [
            (&copied, kept.epic, id),
            (&at, "other/app#9", id),
            (&at, kept.epic, "20270101T000000Z-0000"),
        ] {
            let mut start = start;
            start[4] = epic;
            let start = [start.as_slice(), &["--session-id", id, "--loop", looped]].concat();
            assert!(why(&start).contains("no intact record"), "{start:?}");
        }
    }

    #[test]
    fn a_run_starts_only_for_the_loops_pending_session() {
        let kept = Kept::new(ForgeKind::GitHub);
        let id = |printed: &[String]| {
            let line = printed.iter().find_map(|line| line.strip_prefix("id\t"));
            line.expect("id").to_owned()
        };
        let [scratch, at] = [kept.world.scratch().to_owned(), kept.dir()];
        let [scratch, at] = [scratch, at].map(|path| path.display().to_string());
        let projects = kept.world.scratch().join("home/.claude/projects/x");
        put(&projects, "driver.jsonl", "{}\n");
        let transcript = projects.join("driver.jsonl").display().to_string();
        let start = |n: &str, id: &str| {
            let argv = [
                "implement-epic",
                "start-run",
                "--scratch",
                &scratch,
                "--epic",
                kept.epic,
                "--session",
                n,
                "--protocol",
                "2",
                "--session-id",
                id,
                "--loop",
                &at,
                "--transcript",
                &transcript,
            ];
            dispatch(Line::try_parse_from(argv).expect("a verb").verb).map(|done| done.lines)
        };
        let refused = |n: &str, id: &str| {
            let why = start(n, id).expect_err("refused");
            assert!(why.contains("no intact record"), "{why}");
        };
        let first = id(&kept.start(&kept.root).expect("first"));
        kept.ended("done");
        refused("1", &first);
        // The directory begins another loop.
        let second = id(&kept.start(&kept.root).expect("a new loop"));
        refused("1", &first);
        let own = fs::read_to_string(kept.dir().join("loop")).expect("loop");
        put(&kept.dir(), "loop", &format!("{first}\n"));
        refused("2", &second);
        put(&kept.dir(), "loop", &own);
        start("2", &second).expect("the pending session");
    }

    #[test]
    fn a_failed_record_of_the_loop_id_issues_no_session() {
        /// Makes the record unwritable once the session's brief is there.
        struct Spoils(PathBuf, PathBuf);

        impl Stops for Spoils {
            fn watch(&self) -> Result<(), String> {
                Ok(())
            }

            fn stopped(&self) -> bool {
                if self.0.exists() {
                    fs::remove_file(&self.1).expect("record");
                    fs::create_dir(&self.1).expect("unwritable");
                }
                false
            }
        }

        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        kept.ended("next");
        put(&kept.dir(), "answers.md", "## q1\ngo\n");
        let before = kept.sessions();
        let record = kept
            .world
            .scratch()
            .join("larch/implement-epic/installations")
            .join(larch_core::hex_lower(&Sha256::digest(kept.epic)));
        let brief = kept.dir().join("session-2-brief.md");
        let spoils = Spoils(brief.clone(), record.clone());
        let why = kept
            .start_by(&kept.root, None, None, &spoils)
            .expect_err("no record");
        assert!(why.contains(&record.display().to_string()), "{why}");
        assert_eq!(kept.sessions(), before, "no session is issued");
        let answers = fs::read_to_string(kept.dir().join("answers.md")).expect("answers");
        assert_eq!(answers, "## q1\ngo\n");
        assert!(!brief.exists());
        fs::remove_dir(&record).expect("record");
        assert!(is_session(&kept.start(&kept.root).expect("again"), 2));
    }

    #[test]
    fn a_brief_is_filled_from_the_runs_own_installation() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let run = kept.run("one").display().to_string();
        let cache = kept.root.parent().and_then(Path::parent).expect("cache");
        let new = install(cache, "61.0.0", "new build");
        for (role, file) in [("owner", "owner.md"), ("review", "review.md")] {
            let template = |root: &Path| {
                let path = root.join("skills/implement-epic/references/v2").join(file);
                path.display().to_string()
            };
            let brief = |template: &str| {
                why(&[
                    "brief",
                    "--run",
                    &run,
                    "--step",
                    "s1",
                    "--role",
                    role,
                    "--template",
                    template,
                ])
            };
            for running in [&kept.root, &new] {
                Kept::run_from(running);
                let why = brief(&template(&new));
                assert!(why.contains("is of the installation at"), "{why}");
                assert!(why.contains(&kept.root.display().to_string()), "{why}");
            }
            let handed = brief(&template(&kept.root));
            assert_eq!(handed, format!("handed over to {}", kept.root.display()));
        }
    }

    #[test]
    fn the_resume_command_keeps_what_the_run_still_owes() {
        for kind in KINDS {
            let kept = Kept::new(kind);
            kept.start_with(&kept.root, None, Some("3")).expect("first");
            let run = kept.run("one");
            let limit = fs::read_to_string(kept.dir().join("limit")).expect("limit");
            let pairs = fs::read_to_string(run.join("run.tsv")).expect("run.tsv");
            let pairs = format!("{pairs}limit\t{}\nagent\tsession 1\n", limit.trim());
            fs::write(run.join("run.tsv"), pairs).expect("run.tsv");
            fs::write(run.join("counted"), "s1\n").expect("counted");
            fs::write(run.join("limit"), &limit).expect("limit");
            put(&kept.root, BRIEF, "changed");
            // The session is not concluded.
            let why = kept.refused(&kept.root);
            let end = format!(
                "implement-epic loop-end --loop \"{}\"",
                kept.dir().display()
            );
            assert!(why.contains(&end), "{why}");
            assert!(why.contains("session 1 is not concluded"), "{why}");
            assert!(
                why.contains(&format!(
                    "`resume` line; after an `exhausted` or `unknown` line going on takes a new `--limit <n>` from the operator, and only when it prints none of the three, `/implement-epic {}`",
                    kept.epic
                )),
                "{why}"
            );
            // It stopped, its continuation never on the epic: both are kept.
            kept.hand_back(&run, "tripwire");
            let why = kept.refused(&kept.root);
            let file = run.join("continue.md");
            let resume = format!(
                "`/implement-epic {} {} --limit 2`",
                kept.epic,
                file.display()
            );
            assert!(why.contains(&resume), "{why}");
            assert!(!why.contains("loop-end"), "{why}");
            let given = kept
                .start_with(&kept.root, Some(&file), Some("5"))
                .expect_err("refused");
            assert!(
                given.contains(&resume.replace("--limit 2", "--limit 5")),
                "{given}"
            );
            // One alone keeps the other.
            let other = run.join("notes/later/continue.md");
            for (file, limit, tail) in [
                (Some(&other), None, format!("{} --limit 2", other.display())),
                (None, Some("5"), format!("{} --limit 5", file.display())),
            ] {
                let why = kept
                    .start_with(&kept.root, file.map(PathBuf::as_path), limit)
                    .expect_err("refused");
                let resume = format!("`/implement-epic {} {tail}`", kept.epic);
                assert!(why.contains(&resume), "{why}");
            }
        }
    }
}
