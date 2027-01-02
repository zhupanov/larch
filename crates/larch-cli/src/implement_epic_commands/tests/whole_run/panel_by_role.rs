//! Protocol 3's panel at a start (#9549): each setup is probed once, and a
//! session is told of the reviewers that are out by their ids.
#[cfg(test)]
mod panel_by_role_tests {
    use super::super::{
        super::{
            loop_ledger::loop_ledger_tests::{Loop, value},
            panel as answers,
        },
        panel::{ALTERNATE, FakePanel, Mode},
    };
    use crate::implement_epic_commands::bindings::{TEST_NEWEST_PROTOCOL, set_test_var};
    use larch_core::{
        implement_epic::forge::ForgeKind,
        review_engine::panel::{Panel, Setup},
    };
    use std::{
        env, fs,
        path::{Path, PathBuf},
    };

    #[test]
    fn a_shared_setup_is_asked_once_and_its_failure_is_everyones() {
        let root = tempfile::tempdir().expect("root"); // lint-tempfile-dir: ok a disposable panel per test
        let fake = FakePanel::new(root.path());
        let panel = Panel::shipped().expect("panel");
        let found = fake.probe_setups(&panel.setups()).expect("probed");
        let mut calls = fake.calls();
        calls.sort();
        assert_eq!(
            calls,
            [
                "claude auth status",
                "codex debug models",
                "codex login status"
            ]
        );
        let lines = panel.report(&found);
        assert!(
            lines.contains(&"reviewer epic-data ok claude claude-sonnet-5-6 high".to_owned()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"billing codex gpt-6.3-astra high subscription".to_owned()),
            "{lines:?}"
        );
        assert_eq!(lines.len(), panel.reviewers().len() + found.len());

        fake.set("claude", Mode::LoggedOut);
        let sonnet: Vec<Setup> = panel
            .setups()
            .into_iter()
            .filter(|setup| setup.model.contains("sonnet"))
            .collect();
        let before = fake.calls().len();
        let found = fake.probe_setups(&sonnet).expect("probed");
        assert_eq!(fake.calls().len(), before + 1);
        assert!(
            found[0]
                .unavailable
                .as_ref()
                .is_some_and(|why| why.contains("not logged in")),
            "{found:?}"
        );
    }

    #[test]
    fn a_session_of_protocol_3_learns_which_reviewers_are_out() {
        let looped = Loop::new(ForgeKind::GitHub);
        // Set after the loop, which gives this thread its own environment.
        set_test_var(TEST_NEWEST_PROTOCOL, "3");
        let start = |down: &[&str], prices: Option<&str>| {
            looped.start_probing(
                &looped.scratch(),
                Some("2"),
                &|| Ok(answers(down)),
                prices,
                None,
                None,
            )
        };
        let why = start(&["codex", "opus"], None).expect_err("no independent reviewer");
        assert!(why.contains("child-generic-substitute"), "{why}");
        assert!(!looped.dir().exists(), "nothing is written");
        // The operator's price file is protocol 2's.
        let lines = start(&["sonnet"], Some("/none.tsv")).expect("the other finder is there");
        assert_eq!(value(&lines, "session"), "1");
        let down: Vec<&str> = lines
            .iter()
            .filter_map(|line| line.strip_prefix("panel\t")?.split('\t').next())
            .collect();
        assert_eq!(
            down,
            [
                "child-proposer",
                "child-generic-alternate",
                "child-peer-substitute",
                "epic-requirements",
                "epic-data",
                "epic-state",
                "epic-security",
                "epic-tests",
                "epic-generic-alternate",
                "epic-peer-substitute"
            ]
        );
    }

    /// The process's own account, of any name, as its file has it: with a login of Cursor
    /// or without. Whatever Cursor lacks is told of the alternates alone, and no start is
    /// refused for it.
    #[test]
    fn an_account_needs_no_cursor() {
        const HERE: &str = "an_account_needs_no_cursor";
        const HOME: &str = "LARCH_TEST_PANEL_HOME";
        let _starts = larch_unit_test_starts::starting_programs_here_or_in_child(HOME);
        if env::var_os(HOME).is_none() {
            for cursor in ["", "cursor = { home = \"~/cursor\" }\n"] {
                let root = tempfile::tempdir().expect("root"); // lint-tempfile-dir: ok a disposable home per child
                again_with_an_account(HERE, root.path(), cursor);
            }
            return;
        }
        // The process's home is only read: what is written has a folder of its own.
        let folder = tempfile::tempdir().expect("root"); // lint-tempfile-dir: ok a disposable root of the fakes
        let root = fs::canonicalize(folder.path()).expect("root");
        let own = PathBuf::from(env::var_os("HOME").expect("a home"));
        let accounts = fs::read_to_string(own.join(ACCOUNTS)).expect("the accounts");
        write_accounts(&root.join("home"), &accounts);
        let fake = FakePanel::new(&root);
        fake.install("cursor");
        // What a launch with an account of its own runs.
        let agent = root.join("bin/cursor-agent");
        fs::copy(root.join("bin/cursor"), agent).expect("the agent");
        let panel = Panel::shipped().expect("panel");
        let out = || {
            let found = fake.probe_setups(&panel.setups()).expect("probed");
            let down = panel.admit(&found, true).expect("the start goes on");
            let alternates = ["child-generic-alternate", "epic-generic-alternate"];
            let who: Vec<&str> = down.iter().map(|(id, _)| *id).collect();
            assert!(who.is_empty() || who == alternates, "{down:?}");
            down.first().map(|(_, why)| why.clone())
        };
        if !accounts.contains("cursor") {
            let why = out().expect("no login of Cursor");
            assert!(why.contains("this account has no Cursor login"), "{why}");
            assert!(!fake.calls().iter().any(|it| it.starts_with("cursor")));
            return;
        }
        assert_eq!(out(), None);
        fake.unlist("cursor");
        let why = out().expect("no such model");
        assert!(why.contains(ALTERNATE), "{why}");
        fake.set("cursor", Mode::LoggedOut);
        let why = out().expect("signed out");
        assert!(why.contains("not logged in"), "{why}");
    }

    const ACCOUNTS: &str = ".config/larch/larch.toml";

    /// Give `home` the file `accounts`, and the folders that it names.
    fn write_accounts(home: &Path, accounts: &str) {
        for directory in [".config/larch", "claude", "codex", "cursor/.cursor"] {
            fs::create_dir_all(home.join(directory)).expect("directory");
        }
        fs::write(home.join(ACCOUNTS), accounts).expect("accounts");
    }

    /// Run `test` again in a process of its own under the one account of `root`'s home.
    fn again_with_an_account(test: &str, root: &Path, cursor: &str) {
        let root = fs::canonicalize(root).expect("root");
        let home = root.join("home");
        let account =
            "[accounts.some-name]\nclaude = \"~/claude\"\ncodex = { home = \"~/codex\" }\n";
        write_accounts(&home, &format!("{account}{cursor}"));
        let (_, module) = module_path!().split_once("::").expect("a crate's module");
        let mut command = std::process::Command::new(env::current_exe().expect("test")); // lint-subprocess-via-runner: ok test-only child with an account of its own
        for name in [
            "CLAUDECODE",
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "CURSOR_API_KEY",
        ] {
            command.env_remove(name);
        }
        let output = command
            .args([&format!("{module}::{test}"), "--exact"])
            .env("HOME", &home)
            .env("LARCH_TEST_PANEL_HOME", "1")
            .env("LARCH_ACCOUNT", "some-name")
            .output()
            .expect("the test");
        let both = [output.stdout, output.stderr].concat();
        let said = String::from_utf8_lossy(&both);
        assert!(output.status.success(), "{said}");
        assert!(said.contains(" 1 passed"), "{said}");
    }
}
