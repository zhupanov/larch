//! The account decision and the launch it allows, over real directories and
//! an environment of the test's own.

use larch_adapters::accounts::{AccountContext, decide, prepare_vendor};
use larch_core::{
    account_vendors,
    accounts::{
        AccountIdentity, AccountInspection, AccountReading, AccountRole, AccountRoute,
        AccountVendor,
    },
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    os::unix::fs::{PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    time::Duration,
};

/// A vendor larch doesn't ship, registered through the ordinary interface.
#[derive(Debug)]
struct Invented;

impl AccountVendor for Invented {
    fn key(&self) -> &'static str {
        "invented"
    }
    fn display_name(&self) -> &'static str {
        "Invented"
    }
    fn role(&self) -> AccountRole {
        AccountRole::External
    }
    fn executables(&self) -> &'static [&'static str] {
        &["invented"]
    }
    fn home_variable(&self) -> Option<&'static str> {
        Some("INVENTED_HOME")
    }
    fn default_home(&self, user_home: &Path) -> PathBuf {
        user_home.join(".invented")
    }
    fn credential_file(&self, home: &Path) -> Option<PathBuf> {
        Some(home.join("login"))
    }
    fn stored_route(&self, credential: &[u8]) -> AccountRoute {
        match credential {
            b"login" => AccountRoute::Login,
            b"key" => AccountRoute::ApiKey,
            _ => AccountRoute::Unknown,
        }
    }
    fn excluded_environment(&self) -> &'static [&'static str] {
        &["INVENTED_KEY"]
    }
    fn key_variables(&self) -> &'static [&'static str] {
        &["INVENTED_KEY"]
    }
    fn refused_arguments(&self) -> &'static [&'static str] {
        &["--key"]
    }
    fn managed_environment(&self, home: &Path, _: &Path) -> Vec<(&'static str, OsString)> {
        vec![("INVENTED_HOME", home.as_os_str().to_owned())]
    }
    fn inspection(&self) -> AccountInspection {
        AccountInspection {
            arguments: vec!["whoami"],
            stdin: "",
            stdin_open: Duration::ZERO,
            timeout: Duration::from_secs(1),
        }
    }
    fn read_inspection(&self, stdout: &str) -> AccountReading {
        AccountReading {
            signed_in: Some(true),
            route: AccountRoute::Login,
            identity: Some(AccountIdentity {
                user: stdout.to_owned(),
                workspace: None,
            }),
            login_expires_at: None,
        }
    }
}

struct World {
    home: tempfile::TempDir,
    variables: BTreeMap<&'static str, OsString>,
    vendors: Vec<&'static dyn AccountVendor>,
}

impl World {
    /// Two accounts, `private` and `corporate`, each with every login.
    fn new() -> Self {
        let home = tempfile::tempdir().expect("home");
        let root = home.path();
        for label in ["private", "corporate"] {
            for directory in ["claude", "codex", "cursor/.cursor", "invented"] {
                fs::create_dir_all(root.join(label).join(directory)).expect("directory");
            }
            let at = |file: &str| root.join(label).join(file);
            fs::write(
                at("codex/auth.json"),
                r#"{"auth_mode":"chatgpt","tokens":{"refresh_token":"r"}}"#,
            )
            .expect("codex login");
            fs::write(at("cursor/.cursor/auth.json"), r#"{"refreshToken":"r"}"#)
                .expect("cursor login");
            fs::write(at("invented/login"), "login").expect("invented login");
        }
        fs::create_dir_all(root.join("bin")).expect("bin");
        let agent = root.join("bin/cursor-agent");
        fs::write(&agent, "#!/bin/sh\n").expect("agent");
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).expect("mode");
        let mut vendors = account_vendors();
        vendors.push(&Invented);
        let world = Self {
            variables: BTreeMap::from([("PATH", root.join("bin").into_os_string())]),
            home,
            vendors,
        };
        world.configure(
            "[accounts.private]\nclaude = \"~/private/claude\"\ncodex = { home = \"~/private/codex\" }\ncursor = { home = \"~/private/cursor\" }\ninvented = { home = \"~/private/invented\" }\n\
             [accounts.corporate]\nclaude = \"~/corporate/claude\"\ncodex = { home = \"~/corporate/codex\" }\ninvented = { home = \"~/corporate/invented\" }\n",
        );
        world
    }

    fn path(&self, name: &str) -> PathBuf {
        self.home.path().join(name)
    }

    fn configure(&self, text: &str) {
        fs::create_dir_all(self.path(".config/larch")).expect("config directory");
        fs::write(self.path(".config/larch/larch.toml"), text).expect("config");
    }

    fn set(&mut self, name: &'static str, value: impl Into<OsString>) -> &mut Self {
        self.variables.insert(name, value.into());
        self
    }

    fn under_claude(&mut self, directory: &str) -> &mut Self {
        let directory = self.home.path().to_string_lossy().into_owned() + "/" + directory;
        self.set("CLAUDECODE", "1")
            .set("CLAUDE_CONFIG_DIR", directory)
    }

    fn run<T>(&self, call: impl FnOnce(AccountContext<'_>) -> T) -> T {
        call(AccountContext {
            vendors: &self.vendors,
            user_home: self.home.path(),
            variable: &|name| self.variables.get(name).cloned(),
        })
    }

    fn label(&self) -> Result<Option<String>, String> {
        self.run(|context| {
            decide(context)
                .map(|decision| decision.label)
                .map_err(|error| error.to_string())
        })
    }

    fn launch(
        &self,
        key: &str,
        arguments: &[&str],
        given: &[(&str, PathBuf)],
    ) -> Result<BTreeMap<String, String>, String> {
        let vendor = *self
            .vendors
            .iter()
            .find(|vendor| vendor.key() == key)
            .expect("vendor");
        let arguments: Vec<OsString> = arguments.iter().map(OsString::from).collect();
        self.run(|context| {
            prepare_vendor(context, vendor, &arguments, &|name| {
                given
                    .iter()
                    .find(|(set, _)| *set == name)
                    .map(|(_, value)| value.clone().into_os_string())
            })
        })
        .map(|launch| {
            launch
                .remove
                .iter()
                .map(|name| ((*name).to_owned(), "removed".to_owned()))
                .chain(launch.set.iter().map(|(name, value)| {
                    ((*name).to_owned(), value.to_string_lossy().into_owned())
                }))
                .collect()
        })
    }
}

#[test]
fn each_claude_directory_selects_its_own_logins() {
    for label in ["private", "corporate"] {
        for spelling in ["claude", "claude/", "../ACCOUNT/claude"] {
            let mut world = World::new();
            let spelling = spelling.replace("ACCOUNT", label);
            world.under_claude(&format!("{label}/{spelling}"));
            assert_eq!(world.label(), Ok(Some(label.to_owned())), "{spelling}");
            let codex = world.launch("codex", &["exec"], &[]).expect("launch");
            assert_eq!(
                codex["CODEX_HOME"],
                world.path(&format!("{label}/codex")).to_string_lossy()
            );
            // Every vendor's keys go, not only the child's own.
            for name in ["OPENAI_API_KEY", "CODEX_API_KEY", "CURSOR_API_KEY", "ANTHROPIC_API_KEY"] {
                assert_eq!(codex[name], "removed", "{name}");
            }
            // The Claude child keeps the session's own spelling.
            let claude = world.launch("claude", &["-p"], &[]).expect("launch");
            assert_eq!(
                Some(OsString::from(&claude["CLAUDE_CONFIG_DIR"])),
                world.variables.get("CLAUDE_CONFIG_DIR").cloned()
            );
        }
    }
}

#[test]
fn a_selection_that_does_not_fit_is_refused_and_picks_nothing() {
    let refused = |change: &dyn Fn(&mut World), words: &str| {
        let mut world = World::new();
        world.under_claude("private/claude");
        change(&mut world);
        let error = world.label().expect_err(words);
        assert!(error.contains(words), "{error}");
        assert!(!error.contains(&*world.home.path().to_string_lossy()));
    };
    refused(&|world| { world.set("LARCH_ACCOUNT", "corporate"); }, "another account");
    refused(&|world| { world.set("LARCH_ACCOUNT", "absent"); }, "no account named");
    refused(&|world| drop(world.variables.remove("CLAUDE_CONFIG_DIR")), "configuration directory");
    refused(
        &|world| {
            world.variables.clear();
        },
        "set LARCH_ACCOUNT",
    );
    refused(
        &|world| {
            let other = world.path("corporate/codex");
            world.set("CODEX_HOME", other);
        },
        "CODEX_HOME selects another",
    );
    refused(
        &|world| {
            let path = world.path("corporate/codex");
            fs::remove_dir_all(&path).expect("remove");
            symlink(world.path("private/codex"), path).expect("alias");
        },
        "two spellings",
    );
    refused(&|world| world.configure("[accounts]\n"), "no entry");
    refused(
        &|world| world.configure("[accounts.a]\nclaude = \"~/private/claude\"\ncodex = { home = \"~/x\", key = \"k\" }\n"),
        "line 3: unknown field codex.key",
    );
    refused(
        &|world| {
            let file = world.path(".config/larch/larch.toml");
            fs::set_permissions(file, fs::Permissions::from_mode(0o666)).expect("mode");
        },
        "no one else may write",
    );
    refused(
        &|world| {
            let file = world.path(".config/larch/larch.toml");
            fs::rename(&file, world.path("elsewhere")).expect("move");
            symlink(world.path("elsewhere"), file).expect("link");
        },
        "symbolic link",
    );
}

#[test]
fn an_unattended_run_names_its_account() {
    let mut world = World::new();
    world.set("LARCH_ACCOUNT", "corporate");
    assert_eq!(world.label(), Ok(Some("corporate".to_owned())));
    let claude = world.launch("claude", &["-p"], &[]).expect("launch");
    assert_eq!(
        claude["CLAUDE_CONFIG_DIR"],
        world.path("corporate/claude").to_string_lossy()
    );
}

#[test]
fn a_vendor_the_account_leaves_out_or_that_is_signed_out_never_launches() {
    let mut world = World::new();
    world.under_claude("corporate/claude");
    let error = world.launch("cursor", &["agent"], &[]).expect_err("omitted");
    assert!(error.contains("no Cursor login"), "{error}");
    fs::write(
        world.path("corporate/codex/auth.json"),
        r#"{"OPENAI_API_KEY":"k"}"#,
    )
    .expect("key");
    let error = world.launch("codex", &["exec"], &[]).expect_err("key");
    assert!(error.contains("API key, not a login"), "{error}");
    fs::remove_file(world.path("corporate/codex/auth.json")).expect("sign out");
    let error = world.launch("codex", &["exec"], &[]).expect_err("out");
    assert!(error.contains("signed out"), "{error}");
}

#[test]
fn a_launcher_cannot_bring_another_login() {
    let mut world = World::new();
    world.under_claude("private/claude");
    let own = world.path("own");
    fs::create_dir(&own).expect("own home");
    let link = own.join("auth.json");
    symlink(world.path("private/codex/auth.json"), &link).expect("link");
    let given = [("CODEX_HOME", own)];
    let launch = world.launch("codex", &["exec"], &given).expect("linked");
    assert!(!launch.contains_key("CODEX_HOME"));
    fs::remove_file(&link).expect("unlink");
    fs::copy(world.path("corporate/codex/auth.json"), &link).expect("copy");
    assert!(world.launch("codex", &["exec"], &given).is_err());
    let error = world
        .launch("cursor", &["agent", "--api-key=k"], &[])
        .expect_err("key argument");
    assert!(error.contains("--api-key"), "{error}");
    // A prompt that names the option is no option.
    assert!(world.launch("cursor", &["agent", "--", "--api-key"], &[]).is_ok());
}

#[test]
fn cursor_gets_its_home_and_file_store_and_the_operators_repository_access() {
    let mut world = World::new();
    world.under_claude("private/claude");
    let launch = world.launch("cursor", &["agent"], &[]).expect("launch");
    assert_eq!(launch["HOME"], world.path("private/cursor").to_string_lossy());
    assert_eq!(launch["AGENT_CLI_CREDENTIAL_STORE"], "file");
    assert_eq!(launch["CURSOR_API_KEY"], "removed");
    assert_eq!(
        launch["GIT_CONFIG_GLOBAL"],
        world.path(".gitconfig").to_string_lossy()
    );
}

#[test]
fn without_accounts_the_ordinary_sign_in_stands() {
    let mut world = World::new();
    fs::remove_file(world.path(".config/larch/larch.toml")).expect("remove");
    world.set("CODEX_HOME", world.path("private/codex"));
    let route = |world: &World| {
        world.run(|context| {
            let decision = decide(context).expect("decision");
            assert_eq!(decision.label, None);
            decision.vendor("codex").expect("codex").route
        })
    };
    assert_eq!(route(&world), AccountRoute::Login);
    fs::write(world.path("private/codex/auth.json"), r#"{"auth_mode":"apikey"}"#).expect("key");
    assert_eq!(route(&world), AccountRoute::ApiKey);
    world.set("OPENAI_API_KEY", "k");
    assert!(route(&world).is_metered());
    assert_eq!(world.launch("codex", &["exec"], &[]), Ok(BTreeMap::new()));
    world.set("LARCH_ACCOUNT", "private");
    assert!(world.label().expect_err("selector").contains("no accounts"));
}

#[test]
fn an_invented_vendor_needs_no_branch_of_its_own() {
    let mut world = World::new();
    world.under_claude("private/claude");
    let launch = world.launch("invented", &["run"], &[]).expect("launch");
    assert_eq!(
        launch["INVENTED_HOME"],
        world.path("private/invented").to_string_lossy()
    );
    assert_eq!(launch["INVENTED_KEY"], "removed");
    assert!(world.launch("invented", &["--key"], &[]).is_err());
    // An installed build doesn't know it.
    world.vendors = account_vendors();
    let error = world.label().expect_err("unknown");
    assert!(error.contains("unknown field invented"), "{error}");
}
