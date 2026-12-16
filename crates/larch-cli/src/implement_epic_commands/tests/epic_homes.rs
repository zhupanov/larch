//! A bare epic argument resolved through the checkout's `[larch-epics]`
//! table (#9139), through the verbs that print where it went: `start-run`'s
//! `epic <ref> <forge>` line and `audit-implement-epic collect`.
#[cfg(test)]
mod epic_homes_tests {
    use super::super::{World, lines};
    use crate::{
        audit_implement_epic_commands::{CollectArgs, collect},
        gitlab_service::with_test_gitlab,
        implement_epic_commands::{
            StartRunArgs,
            binding::{normalize_epic, set_test_checkout},
            checkpoint::start_run,
        },
    };
    use larch_adapters::forge::GitLabOrigin;
    use larch_core::{
        gitlab::{GitLabHost, GitLabProjectPath},
        implement_epic::forge::ForgeKind,
    };

    /// A checkout of `acme/widgets` whose `tools-config.toml` holds `config`.
    struct Checkout {
        root: tempfile::TempDir,
    }

    impl Checkout {
        fn new(config: Option<&str>) -> Self {
            let root = tempfile::tempdir().expect("checkout"); // lint-tempfile-dir: ok a disposable checkout per test
            if let Some(config) = config {
                std::fs::write(root.path().join("tools-config.toml"), config).expect("config");
            }
            set_test_checkout(Some((
                root.path().to_path_buf(),
                Some("acme/widgets".to_owned()),
            )));
            Self { root }
        }
    }

    impl Drop for Checkout {
        fn drop(&mut self) {
            set_test_checkout(None);
        }
    }

    fn world(kind: ForgeKind, epic: &str, project: &str) -> World {
        let world = World::new(kind, epic);
        world.forge.add_project(project);
        world.forge.add_issue(epic, "[EPIC] Ship it", "Ship it.\n");
        world
    }

    fn started(world: &World, epic: &str) -> Vec<String> {
        lines(start_run(&StartRunArgs {
            scratch: world.scratch().join(epic.replace(['#', '&'], "-")),
            epic: epic.to_owned(),
            session: 1,
            protocol: 1,
            transcript: None,
            session_id: None,
            loop_dir: None,
            limit: None,
        }))
    }

    fn gitlab_origin(host: &str) -> GitLabOrigin {
        GitLabOrigin {
            host: GitLabHost::parse(host).expect("host"),
            project: GitLabProjectPath::parse("acme/widgets").expect("project"),
        }
    }

    #[test]
    fn with_no_config_a_bare_number_stays_in_the_origin_repository() {
        let _checkout = Checkout::new(None);
        let world = world(ForgeKind::GitHub, "acme/widgets#42", "acme/widgets");
        for epic in ["42", "#42"] {
            assert!(
                started(&world, epic).contains(&"epic acme/widgets#42 github".to_owned()),
                "{epic}"
            );
        }
    }

    #[test]
    fn epic_repo_sends_a_bare_number_to_the_planning_repository() {
        let _checkout = Checkout::new(Some("[larch-epics]\nepic_repo = \"acme/planning\"\n"));
        let world = world(ForgeKind::GitHub, "acme/planning#42", "acme/planning");
        for epic in ["42", "#42"] {
            assert!(
                started(&world, epic).contains(&"epic acme/planning#42 github".to_owned()),
                "{epic}"
            );
        }
        let audited = collect(&CollectArgs {
            epic: "42".to_owned(),
            out: world.scratch().join("audit"),
        })
        .expect("collect");
        assert_eq!(
            audited.lines.last().map(String::as_str),
            Some("verdict nothing-to-audit")
        );
    }

    #[test]
    fn epic_group_url_sends_a_bare_number_to_the_group() {
        for url in [
            "https://gitlab.example.com/acme/tools",
            "https://gitlab.example.com/groups/acme/tools/",
        ] {
            let _checkout = Checkout::new(Some(&format!(
                "[larch-epics]\nepic_group_url = \"{url}\"\n"
            )));
            let world = world(ForgeKind::GitLab, "acme/tools&7", "acme/tools");
            for epic in ["7", "&7"] {
                let lines = with_test_gitlab(
                    gitlab_origin("gitlab.example.com"),
                    "https://127.0.0.1:9",
                    || started(&world, epic),
                );
                assert!(
                    lines.contains(&"epic acme/tools&7 gitlab".to_owned()),
                    "{url} {epic}: {lines:?}"
                );
            }
        }
    }

    #[test]
    fn an_invalid_table_refuses_every_argument_before_any_forge_call() {
        for config in [
            "[larch-epics]\nepic_repos = \"acme/planning\"\n",
            "[larch-epics]\nepic_repo = 3\n",
            "[larch-epics]\nepic_repo = \"planning\"\n",
            "[larch-epics]\nepic_group_url = \"http://gitlab.example.com/acme\"\n",
            "[larch-epics]\nepic_group_url = \"https://gitlab.example.com/acme/-/epics\"\n",
            "larch-epics = \"acme/planning\"\n",
            "[larch-epics\n",
        ] {
            let _checkout = Checkout::new(Some(config));
            // No epic on the forge: a forge call would fail with another error.
            let world = World::new(ForgeKind::GitHub, "acme/widgets#5");
            for epic in [
                "5",
                "acme/widgets#5",
                "https://github.com/acme/widgets/issues/5",
            ] {
                let error = start_run(&StartRunArgs {
                    scratch: world.scratch().join("refused"),
                    epic: epic.to_owned(),
                    session: 1,
                    protocol: 1,
                    transcript: None,
                    session_id: None,
                    loop_dir: None,
                    limit: None,
                })
                .expect_err(config);
                assert!(
                    error.starts_with("tools-config.toml: "),
                    "{config}: {error}"
                );
            }
        }
    }

    #[test]
    fn a_symlinked_config_is_refused_as_before() {
        let checkout = Checkout::new(None);
        let target = checkout.root.path().join("actual.toml");
        std::fs::write(&target, "[larch-epics]\nepic_repo = \"acme/planning\"\n").expect("target");
        std::os::unix::fs::symlink(&target, checkout.root.path().join("tools-config.toml"))
            .expect("symlink");
        let error = normalize_epic("acme/widgets#5").expect_err("symlink");
        assert!(error.contains("refusing symlink"), "{error}");
    }
}
