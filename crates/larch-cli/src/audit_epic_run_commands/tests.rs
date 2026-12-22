//! `audit-epic-run start` against the in-memory forge, with GitHub's and
//! GitLab's references.

#[cfg(test)]
mod audit_epic_run_tests {
    use super::super::{StartArgs, start};
    use crate::{
        gitlab_service::with_test_gitlab,
        implement_epic_commands::{
            Verb,
            binding::{set_test_checkout, set_test_forge},
            id_suffix,
        },
    };
    use larch_adapters::forge::GitLabOrigin;
    use larch_core::{
        audit_epic_run::{RUNS_DIR, read_run},
        gitlab::{GitLabHost, GitLabProjectPath},
        implement_epic::{
            forge::{FailureKind, ForgeKind, RunForge},
            ledger::is_session_id,
        },
    };
    use larch_test_support::FakeRunForge;
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::Arc,
    };

    /// The fake forge's host, as `epic_host` gives it.
    const HOST: &str = "forge.test";
    const EPIC_REPO: &str = "[larch-epics]\nepic_repo = \"acme/audits\"\n";
    const EPIC_GROUP: &str = "[larch-epics]\nepic_group_url = \"https://forge.test/acme/audits\"\n";
    const OTHER_GROUP: &str =
        "[larch-epics]\nepic_group_url = \"https://gitlab.example.com/acme/audits\"\n";

    /// A checkout of `acme/widgets` with a `tools-config.toml`, a forge that
    /// holds `epics`, and an empty scratch directory.
    struct World {
        forge: Arc<FakeRunForge>,
        root: tempfile::TempDir,
        scratch: PathBuf,
    }

    impl World {
        fn new(kind: ForgeKind, config: &str, epics: &[&str]) -> Self {
            let root = tempfile::tempdir().expect("checkout"); // lint-tempfile-dir: ok a disposable checkout per test
            fs::write(root.path().join("tools-config.toml"), config).expect("config");
            set_test_checkout(Some((
                root.path().to_path_buf(),
                Some("acme/widgets".to_owned()),
            )));
            let forge = Arc::new(FakeRunForge::new(kind));
            for epic in epics {
                forge.add_issue(epic, "[EPIC] Ship\tit", "Ship it.\n");
            }
            set_test_forge(Some(forge.clone() as Arc<dyn RunForge>));
            let scratch = root.path().join("scratch");
            fs::create_dir(&scratch).expect("scratch");
            Self {
                forge,
                root,
                scratch,
            }
        }

        fn start(&self, epic: &str) -> Verb {
            self.start_with(epic, false, id_suffix)
        }

        fn start_with(&self, epic: &str, dry_run: bool, suffix: impl FnMut() -> u16) -> Verb {
            start(
                &StartArgs {
                    epic: epic.to_owned(),
                    scratch: self.scratch.clone(),
                    dry_run,
                },
                suffix,
            )
        }

        /// A refusal, which leaves the scratch directory empty.
        fn refused(&self, epic: &str) -> String {
            let error = self.start(epic).expect_err(epic);
            assert_eq!(fs::read_dir(&self.scratch).expect("scratch").count(), 0);
            error
        }
    }

    impl Drop for World {
        fn drop(&mut self) {
            set_test_forge(None);
            set_test_checkout(None);
            // `start` only reads: the fake logs every call that writes.
            if !std::thread::panicking() {
                assert_eq!(self.forge.state().calls, Vec::<String>::new());
            }
        }
    }

    fn lines(verb: Verb) -> Vec<String> {
        let outcome = verb.unwrap_or_else(|error| panic!("refused {error}"));
        assert_eq!(outcome.code, 0);
        outcome.lines
    }

    fn run_dir(lines: &[String]) -> &Path {
        Path::new(lines[0].strip_prefix("run ").expect("run line"))
    }

    /// Run `action` as if `origin` were on the GitLab at `host`.
    fn on_gitlab<T>(host: &str, action: impl FnOnce() -> T) -> T {
        let origin = GitLabOrigin {
            host: GitLabHost::parse(host).expect("host"),
            project: GitLabProjectPath::parse("acme/widgets").expect("project"),
        };
        with_test_gitlab(origin, "http://127.0.0.1:9", action)
    }

    #[test]
    fn a_github_epic_starts_with_no_destination_and_records_every_key() {
        let world = World::new(ForgeKind::GitHub, "", &["acme/widgets#12"]);
        let lines = lines(world.start("acme/widgets#12"));
        let dir = run_dir(&lines);
        let audit = lines[1].strip_prefix("audit ").expect("audit line");
        assert!(is_session_id(audit), "{audit}");
        assert_eq!(
            lines[2..],
            [
                "epic acme/widgets#12 github open",
                "destination none",
                "set [larch-epics] epic_repo"
            ]
        );
        assert_eq!(
            dir,
            world
                .scratch
                .join(RUNS_DIR)
                .join(format!("acme_widgets_12-{audit}"))
        );
        let text = fs::read_to_string(dir.join("run.tsv")).expect("run.tsv");
        let pairs: Vec<(&str, &str)> = text
            .lines()
            .map(|line| line.split_once('\t').expect("pair"))
            .collect();
        assert_eq!(
            pairs.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
            [
                "audit",
                "epic",
                "forge",
                "host",
                "state",
                "url",
                "title",
                "started",
                "larch",
                "dry-run",
                "destination",
                "destination-key"
            ]
        );
        let facts = read_run(dir).expect("facts");
        assert_eq!(facts.audit, audit);
        assert_eq!(facts.host, HOST);
        assert_eq!(facts.title, "[EPIC] Ship it");
        assert!(facts.open && !facts.dry_run);
        assert_ne!(facts.larch, "");
    }

    #[test]
    fn a_dry_run_is_recorded_and_the_epic_repo_is_the_destination() {
        let world = World::new(ForgeKind::GitHub, EPIC_REPO, &["acme/widgets#12"]);
        let lines = lines(world.start_with("acme/widgets#012", true, id_suffix));
        assert_eq!(
            lines[2..],
            [
                "epic acme/widgets#12 github open",
                "destination acme/audits"
            ]
        );
        let facts = read_run(run_dir(&lines)).expect("facts");
        assert!(facts.dry_run);
        assert_eq!(facts.destination.place.as_deref(), Some("acme/audits"));
        assert_eq!(facts.destination.key, None);
    }

    #[test]
    fn a_gitlab_epic_files_only_to_the_group_on_its_own_host() {
        for (config, rest) in [
            (
                EPIC_REPO,
                &["destination none", "set [larch-epics] epic_group_url"][..],
            ),
            (EPIC_GROUP, &["destination acme/audits"][..]),
        ] {
            let world = World::new(ForgeKind::GitLab, config, &["acme/tools&7"]);
            let lines = lines(world.start("acme/tools&7"));
            assert_eq!(lines[2], "epic acme/tools&7 gitlab open");
            assert_eq!(lines[3..], *rest);
        }
        // A group named `none` is a destination: no `set` line follows.
        let world = World::new(
            ForgeKind::GitLab,
            "[larch-epics]\nepic_group_url = \"https://forge.test/none\"\n",
            &["acme/tools&7"],
        );
        let lines = lines(world.start("acme/tools&7"));
        assert_eq!(lines[3..], ["destination none"]);
        let destination = read_run(run_dir(&lines)).expect("facts").destination;
        assert_eq!(destination.place.as_deref(), Some("none"));
        assert_eq!(destination.key, None);
        drop(world);
        let world = World::new(ForgeKind::GitLab, OTHER_GROUP, &["acme/tools&7"]);
        assert_eq!(
            world.refused("acme/tools&7"),
            "[larch-epics] epic_group_url is on gitlab.example.com, not on the epic's host forge.test"
        );
    }

    #[test]
    fn a_github_epic_never_files_to_the_gitlab_group() {
        let world = World::new(ForgeKind::GitHub, OTHER_GROUP, &["acme/widgets#12"]);
        assert_eq!(
            lines(world.start("acme/widgets#12"))[3..],
            ["destination none", "set [larch-epics] epic_repo"]
        );
    }

    #[test]
    fn bare_references_resolve_through_the_epics_table() {
        for (config, epic, resolved) in [
            ("", "12", "acme/widgets#12"),
            ("", "012", "acme/widgets#12"),
            (
                "[larch-epics]\nepic_repo = \"acme/.github\"\n",
                "12",
                "acme/.github#12",
            ),
            (EPIC_REPO, "12", "acme/audits#12"),
            (EPIC_REPO, "#12", "acme/audits#12"),
        ] {
            let world = World::new(ForgeKind::GitHub, config, &[resolved]);
            assert_eq!(
                lines(world.start(epic))[2],
                format!("epic {resolved} github open")
            );
        }
        let world = World::new(ForgeKind::GitLab, EPIC_GROUP, &["acme/audits&7"]);
        on_gitlab(HOST, || {
            for epic in ["&7", "7"] {
                assert_eq!(
                    lines(world.start(epic))[2],
                    "epic acme/audits&7 gitlab open"
                );
            }
        });
    }

    #[test]
    fn the_resolvers_refusals_are_starts_own() {
        let both = format!("{EPIC_REPO}epic_group_url = \"https://forge.test/acme/audits\"\n");
        let world = World::new(ForgeKind::GitHub, &both, &[]);
        assert!(
            world
                .refused("12")
                .starts_with("`12` is ambiguous with both keys of [larch-epics] set")
        );
        drop(world);
        let world = World::new(ForgeKind::GitHub, EPIC_REPO, &[]);
        assert!(world.refused("&7").contains("needs epic_group_url"));
        drop(world);
        let world = World::new(ForgeKind::GitLab, EPIC_GROUP, &["acme/audits&7"]);
        let error = on_gitlab("gitlab.example.com", || world.refused("&7"));
        assert!(error.contains("GitLab origin is on gitlab.example.com"));
        let error = on_gitlab(HOST, || {
            world.refused("https://gitlab.example.com/groups/acme/audits/-/epics/7")
        });
        assert!(error.contains("different host"), "{error}");
        drop(world);
        let world = World::new(ForgeKind::GitHub, "[larch-epics]\nepic_repo = 3\n", &[]);
        assert!(
            world
                .refused("acme/widgets#12")
                .starts_with("tools-config.toml: ")
        );
    }

    #[test]
    fn anything_else_is_no_epic_reference() {
        let world = World::new(ForgeKind::GitHub, "", &[]);
        for epic in [
            "",
            "nope",
            "acme/widgets",
            "acme/widgets#0",
            "acme/widgets#x",
            "acme/widgets#+12",
            "acme/widgets/extra#12",
            "0",
            "https://github.com/acme/widgets/pull/12",
            "https://example.com/acme/widgets/issues/12",
        ] {
            assert_eq!(
                world.refused(epic),
                format!(
                    "'{epic}' is not an epic reference: want owner/repo#N, group&N, an epic's URL, or N, #N, &N"
                )
            );
        }
    }

    #[test]
    fn urls_of_both_forges_are_accepted() {
        let world = World::new(
            ForgeKind::GitHub,
            "",
            &["acme/widgets#12", "acme/.github#12"],
        );
        for (epic, resolved) in [
            (
                "https://github.com/acme/widgets/issues/12",
                "acme/widgets#12",
            ),
            (
                "https://github.com/acme/.github/issues/12",
                "acme/.github#12",
            ),
            ("acme/.github#12", "acme/.github#12"),
        ] {
            assert_eq!(
                lines(world.start(epic))[2],
                format!("epic {resolved} github open")
            );
        }
        drop(world);
        let world = World::new(ForgeKind::GitLab, "", &["acme/tools&7"]);
        on_gitlab(HOST, || {
            for page in ["epics", "work_items"] {
                let url = format!("https://forge.test/groups/acme/tools/-/{page}/7");
                assert_eq!(lines(world.start(&url))[2], "epic acme/tools&7 gitlab open");
            }
        });
    }

    #[test]
    fn two_starts_of_one_second_get_their_own_directory_and_id() {
        let world = World::new(ForgeKind::GitHub, "", &["acme/widgets#12"]);
        // The fake clock gives both starts one second; the second start draws
        // the first one's suffix, then a free one.
        let first = lines(world.start_with("acme/widgets#12", false, || 7));
        let mut draws = [7, 8].into_iter();
        let second =
            lines(world.start_with("acme/widgets#12", false, || draws.next().expect("a draw")));
        assert!(first[1].ends_with("-0007"), "{first:?}");
        assert!(second[1].ends_with("-0008"), "{second:?}");
        assert_ne!(run_dir(&first), run_dir(&second));
        for lines in [&first, &second] {
            let facts = read_run(run_dir(lines)).expect("facts");
            assert_eq!(format!("audit {}", facts.audit), lines[1]);
        }
        let error = world
            .start_with("acme/widgets#12", false, || 7)
            .expect_err("five collisions");
        assert_eq!(
            error,
            format!(
                "cannot claim a run directory under {}",
                world.scratch.join(RUNS_DIR).display()
            )
        );
    }

    #[test]
    fn a_closed_epic_is_accepted() {
        let world = World::new(ForgeKind::GitHub, "", &["acme/widgets#12"]);
        world
            .forge
            .state()
            .issues
            .get_mut("acme/widgets#12")
            .expect("epic")
            .open = false;
        let lines = lines(world.start("acme/widgets#12"));
        assert_eq!(lines[2], "epic acme/widgets#12 github closed");
        assert!(!read_run(run_dir(&lines)).expect("facts").open);
    }

    #[test]
    fn an_epic_the_forge_cannot_read_is_refused() {
        let world = World::new(ForgeKind::GitHub, "", &[]);
        assert!(world.refused("acme/widgets#12").contains("acme/widgets#12"));
        world
            .forge
            .script_refusal("read_epic", FailureKind::Denied, "not logged in");
        assert!(world.refused("acme/widgets#12").contains("not logged in"));
    }

    #[test]
    fn a_missing_scratch_directory_is_refused_and_not_made() {
        let world = World::new(ForgeKind::GitHub, "", &["acme/widgets#12"]);
        for name in ["missing", "tools-config.toml"] {
            let scratch = world.root.path().join(name);
            let error = start(
                &StartArgs {
                    epic: "acme/widgets#12".to_owned(),
                    scratch: scratch.clone(),
                    dry_run: false,
                },
                id_suffix,
            )
            .expect_err("refused");
            assert_eq!(error, format!("{} is not a directory", scratch.display()));
            assert!(!scratch.is_dir());
        }
    }
}
