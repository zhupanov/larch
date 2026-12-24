//! The installation a run keeps (#9735), on both fake forges: `loop-start`
//! pins it, a changed one is refused before a session is issued, another one
//! gives way to the original, and a run with no pin gets one only from its
//! release records.
#[cfg(test)]
mod kept_installation_tests {
    use super::super::{World, names, panel};
    use crate::implement_epic_commands::{
        ImplementEpicCommand, LoopDirArgs, LoopHoldArgs,
        binding::Pace,
        bindings::{set_test_env, set_test_var},
        dispatch,
        installation::set_test_executable,
        ledger::v2_loop_dir,
        looping::{LoopPlace, Stops, start_loop},
        version::{Release, set_test_release},
    };
    use larch_core::implement_epic::{
        forge::{Comment, ForgeKind},
        installation::INSTALLATION_FILE,
    };
    use sha2::{Digest, Sha256};
    use std::{
        collections::BTreeMap,
        fs,
        path::{Path, PathBuf},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const BRIEF: &str = "skills/implement-epic/references/v2/session.md";
    const PRICES: &str = "skills/implement-epic/prices.tsv";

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
            Self::run_from(root);
            let scratch = self.world.scratch();
            let pid = std::process::id().to_string();
            start_loop(
                &LoopPlace {
                    scratch,
                    epic: self.epic,
                    root,
                    workdir: scratch,
                    limit: None,
                },
                None,
                &|| Ok(scratch.join("driver.jsonl")),
                &|name: &str| (name == "LARCH_IMPLEMENT_EPIC_LOOP_PID").then(|| pid.clone()),
                &Pace::fake(0),
                &NoStops,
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
            let body = format!("<!-- implement-epic:costs:{id} -->\n```text\n{skill}\n```\n");
            let mut state = self.world.forge.state();
            let issue = state.issues.get_mut(self.epic).expect("epic");
            let comment = Comment {
                id: "1".to_owned(),
                author: "maintainer".to_owned(),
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
            (PRICES, "defaults\n".to_owned()),
            ("bin/larch", build.to_owned()),
            (
                ".claude-plugin/plugin.json",
                format!("{{\"name\": \"larch\", \"version\": \"{version}\"}}\n"),
            ),
        ] {
            put(&root, path, &text);
        }
        root
    }

    fn put(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(path, text).expect("file");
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
            let end = || ImplementEpicCommand::LoopEnd(LoopDirArgs { dir: kept.dir() });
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
            // Withdrawing an authority works with any larch.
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
                ("", true, Some("no trusted costs comment")),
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
                let end = ImplementEpicCommand::LoopEnd(LoopDirArgs { dir: kept.dir() });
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
        fs::write(kept.dir().join(INSTALLATION_FILE), "installation\t1\n").expect("pin");
        assert!(
            kept.start(&kept.root)
                .expect_err("malformed")
                .contains("cannot be verified")
        );
        set_test_env(Some(BTreeMap::new()));
    }
}
