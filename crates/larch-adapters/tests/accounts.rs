//! The account decision and the launch it allows, over real directories and
//! an environment of the test's own.

use larch_adapters::accounts::{AccountContext, decide, host_directory, prepare_vendor};
use larch_core::{
    account_vendors,
    accounts::{AccountKind, AccountRoute, AccountVendor, parse_accounts},
};
use larch_test_support::Invented;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    os::unix::fs::{PermissionsExt as _, symlink},
    path::{Path, PathBuf},
};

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
        larch_test_support::write_program(&agent, "#!/bin/sh\n");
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
        let home = self.home.path();
        self.run(|context| {
            prepare_vendor(context, vendor, &arguments, home, &|name| {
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
        for private in ["corporate", "absent", "accounts.private", "account private"] {
            assert!(!error.contains(private), "{error}");
        }
    };
    refused(&|world| { world.set("LARCH_ACCOUNT", "corporate"); }, "another account");
    refused(&|world| { world.set("LARCH_ACCOUNT", "absent"); }, "no account of the name");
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
        "line 3: unknown field in codex",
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

/// Accounts of any name and number, of which each says whether it is private or
/// corporate. The two names of before there were types say it themselves.
#[test]
fn an_account_is_private_or_corporate_or_signs_in_to_nothing() {
    let (own, work) = (AccountKind::Private, AccountKind::Corporate);
    let entry = |label: &str, kind: &str, directory: &str| {
        format!("[accounts.{label}]\n{kind}\nclaude = \"~/{directory}/claude\"\ncodex = {{ home = \"~/{directory}/codex\" }}\n")
    };
    let under = |file: &str| {
        let mut world = World::new();
        world.configure(file);
        world.under_claude("private/claude");
        let kind = world.run(|context| decide(context).map(|decision| decision.kind));
        let launched = world.launch("codex", &["exec"], &[]).is_ok();
        (kind.map_err(|error| error.to_string()), launched)
    };
    for (label, kind, is) in [
        ("private", "", own),
        ("corporate", "", work),
        ("a2", "type = \"private\"", own),
        ("b-2", "type = \"corporate\"", work),
        ("private", "type = \"corporate\"", work),
    ] {
        assert_eq!(under(&entry(label, kind, "private")), (Ok(Some(is)), true), "{label}");
    }
    for (label, kind, words) in [
        ("work", "", "marked as private or corporate"),
        ("Private", "", "marked as private or corporate"),
        ("private-2", "", "marked as private or corporate"),
        ("a", "type = \"mine\"", "line 2: type must be \"private\" or \"corporate\""),
        ("a", "type = 1", "line 2: type must be"),
    ] {
        let (kind, launched) = under(&entry(label, kind, "private"));
        let why = kind.expect_err(label);
        assert!(why.contains(words), "{label}: {why}");
        assert!(!launched, "{label}");
    }
    // One that no one classified stops none of the others.
    let two = entry("a", "type = \"private\"", "private") + &entry("b", "", "corporate");
    assert_eq!(under(&two), (Ok(Some(own)), true));
}

#[test]
fn only_the_operators_own_text_names_labels_and_unknown_keys() {
    let entry = "[accounts.odd]\nclaude = \"~/x\"\n";
    for (document, kept, own) in [
        (
            format!("{entry}stray = \"k\"\n"),
            "line 3: unknown field in an account",
            ": stray (account odd)",
        ),
        (
            format!("{entry}codex = {{ home = \"~/y\", stray = \"k\" }}\n"),
            "line 3: unknown field in codex",
            ": stray",
        ),
        (
            format!("stray = 1\n{entry}"),
            "line 1: unknown setting",
            ": stray",
        ),
    ] {
        let faults =
            parse_accounts(&document, Path::new("/home"), &account_vendors()).expect_err("a fault");
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert_eq!(faults[0].to_string(), kept);
        assert_eq!(faults[0].for_operator(), format!("{kept}{own}"));
    }
}

#[test]
fn a_home_that_is_not_absolute_supplies_no_accounts() {
    let world = World::new();
    for home in ["", "relative"] {
        let error = world.run(|context| {
            decide(AccountContext {
                user_home: Path::new(home),
                ..context
            })
            .expect_err("no home")
            .to_string()
        });
        assert!(error.contains("HOME is not set to an absolute path"), "{error}");
    }
    for home in [None, Some("relative")] {
        host_directory(&|name| {
            (name == "HOME").then_some(home).flatten().map(OsString::from)
        })
        .expect_err("no home");
    }
}

#[test]
fn a_nested_command_refuses_another_version_of_the_file() {
    let mut world = World::new();
    world.set("LARCH_ACCOUNT", "private");
    let identity = world.run(|context| decide(context).expect("decision").document);
    world.set("LARCH_ACCOUNTS_DOCUMENT", identity);
    world.launch("codex", &["exec"], &[]).expect("the same file");
    let file = world.path(".config/larch/larch.toml");
    let paired = fs::read_to_string(&file).expect("file");
    world.configure(&paired.replacen("~/private/codex", "~/corporate/codex", 1).replacen(
        "\"~/corporate/codex\" }\ninvented = { home = \"~/corporate/invented",
        "\"~/private/codex\" }\ninvented = { home = \"~/corporate/invented",
        1,
    ));
    let error = world.launch("codex", &["exec"], &[]).expect_err("changed");
    assert!(error.contains("changed after this command"), "{error}");

    // By the mark, only a change of its own account is one.
    let mark = world.run(|context| {
        let variable = |name: &str| (context.variable)(name).filter(|_| name != "LARCH_ACCOUNTS_DOCUMENT");
        decide(AccountContext { variable: &variable, ..context }).expect("decision").mark()
    });
    world.set("LARCH_ACCOUNT_SELECTED", mark);
    let now = fs::read_to_string(&file).expect("file");
    world.configure(&format!("{now}[accounts.new]\ntype = \"private\"\nclaude = \"~/new\"\n"));
    world.launch("codex", &["exec"], &[]).expect("another account's change");
    world.configure(&paired);
    let error = world.launch("codex", &["exec"], &[]).expect_err("its own");
    assert!(error.contains("changed after this command"), "{error}");
    world.configure(&now.replacen("[accounts.private]\n", "[accounts.private]\ntype = \"corporate\"\n", 1));
    world.launch("codex", &["exec"], &[]).expect_err("the other type");
    world.set("LARCH_ACCOUNT_SELECTED", "");
    world.set("LARCH_ACCOUNTS_DOCUMENT", "none");
    world.label().expect_err("accounts where there were none");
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
fn every_option_that_moves_a_cursor_login_is_refused() {
    let mut world = World::new();
    world.under_claude("private/claude");
    let url = "http://elsewhere";
    for arguments in [
        vec!["agent", "-e", url],
        vec!["agent", "-ehttp://elsewhere"],
        vec!["agent", "-e=http://elsewhere"],
        vec!["agent", "-pe", url],
        vec!["agent", "--endpoint", url],
        vec!["agent", "-H", "authorization: x"],
        vec!["agent", "--header=authorization: x"],
        vec!["agent", "--api-key-file", "key"],
    ] {
        let error = world.launch("cursor", &arguments, &[]).expect_err("refused");
        assert!(error.contains("selects another sign-in"), "{error}");
    }
    for arguments in [
        vec!["agent", "-p", "-f", "--trust", "--model", "m"],
        vec!["agent", "-p", "--output-format", "stream-json", "--", "-e"],
    ] {
        world.launch("cursor", &arguments, &[]).expect("a launch");
    }
}

#[test]
fn a_cursor_home_is_never_the_ordinary_one() {
    let pairing = |home: &str| {
        format!("[accounts.private]\nclaude = \"~/private/claude\"\ncursor = {{ home = \"{home}\" }}\n")
    };
    let mut world = World::new();
    world.under_claude("private/claude");
    fs::create_dir(world.path(".cursor")).expect("ordinary");
    let ordinary = world.path(".cursor/auth.json");
    fs::write(&ordinary, r#"{"refreshToken":"r"}"#).expect("ordinary login");
    let refused = |world: &World, words: &str| {
        let error = world.launch("cursor", &["agent"], &[]).expect_err(words);
        assert!(error.contains(words), "{error}");
    };
    symlink(world.home.path(), world.path("alias")).expect("alias");
    for home in ["~/", "~/alias"] {
        world.configure(&pairing(home));
        refused(&world, "is your own home");
    }
    world.configure(&pairing("~/private/cursor"));
    world.launch("cursor", &["agent"], &[]).expect("its own login");
    let login = world.path("private/cursor/.cursor/auth.json");
    let elsewhere = world.path("elsewhere.json");
    fs::rename(&login, &elsewhere).expect("move");
    for target in [&ordinary, &elsewhere] {
        symlink(target, &login).expect("link");
        refused(&world, "is a link to one outside");
        fs::remove_file(&login).expect("unlink");
    }
    fs::hard_link(&ordinary, &login).expect("hard link");
    refused(&world, "is a link to one outside");
}

#[test]
fn codex_settings_that_sign_in_otherwise_stop_its_launch() {
    let mut world = World::new();
    world.under_claude("private/claude");
    let refused = |world: &World, arguments: &[&str], given: &[(&str, PathBuf)], setting: &str| {
        let error = world.launch("codex", arguments, given).expect_err(setting);
        assert!(error.contains(setting), "{error}");
        assert!(!error.contains("secret"), "{error}");
    };
    let config = world.path("private/codex/config.toml");
    fs::write(&config, "model = \"m\"\nmodel_provider = \"openai\"\n").expect("config");
    world.launch("codex", &["exec"], &[]).expect("a login");
    let proxy = "model_provider = \"proxy\"\n[model_providers.proxy]\nexperimental_bearer_token = \"secret\"\n";
    fs::write(&config, proxy).expect("config");
    refused(&world, &["exec"], &[], "model_provider");
    // The inspection's own launch reads the same settings.
    refused(&world, &["app-server"], &[], "model_provider");
    let shared = world.path("shared.toml");
    fs::write(&shared, "[profiles.x]\ncli_auth_credentials_store = \"keyring\"\n").expect("shared");
    fs::remove_file(&config).expect("config");
    symlink(&shared, &config).expect("link");
    refused(&world, &["exec"], &[], "cli_auth_credentials_store");
    fs::remove_file(&config).expect("config");

    // A launcher's private home is what the child reads.
    let own = world.path("own");
    fs::create_dir(&own).expect("own home");
    symlink(world.path("private/codex/auth.json"), own.join("auth.json")).expect("link");
    let given = [("CODEX_HOME", own.clone())];
    world.launch("codex", &["exec"], &given).expect("linked");
    fs::write(own.join("config.toml"), proxy).expect("config");
    refused(&world, &["exec"], &given, "model_provider");

    for arguments in [
        ["exec", "-c", "model_provider=\"proxy\""],
        ["exec", "-cmodel_provider=proxy", "-"],
        ["exec", "--config=profiles.x.model_provider=\"proxy\"", "-"],
        ["exec", "--config", "cli_auth_credentials_store=\"auto\""],
        ["exec", "--oss", "-"],
        ["exec", "--local-provider=ollama", "-"],
    ] {
        world.launch("codex", &arguments, &[]).expect_err("an override");
    }
    world
        .launch("codex", &["exec", "-c", "model_reasoning_effort=high"], &[])
        .expect("another setting");
    fs::write(world.path("private/codex/mine.config.toml"), proxy).expect("profile");
    refused(&world, &["exec", "--profile", "mine"], &[], "model_provider");
}

#[test]
fn cursor_keeps_a_git_and_gh_configuration_kept_elsewhere() {
    let mut world = World::new();
    world.under_claude("private/claude");
    let launch = |world: &World| world.launch("cursor", &["agent"], &[]).expect("launch");
    let at = |world: &World, name: &str| world.path(name).to_string_lossy().into_owned();
    fs::create_dir_all(world.path(".config/git")).expect("git");
    fs::write(world.path(".config/git/config"), "").expect("git");
    assert_eq!(launch(&world)["GIT_CONFIG_GLOBAL"], at(&world, ".config/git/config"));
    assert_eq!(launch(&world)["GH_CONFIG_DIR"], at(&world, ".config/gh"));
    fs::write(world.path(".gitconfig"), "").expect("git");
    assert_eq!(launch(&world)["GIT_CONFIG_GLOBAL"], at(&world, ".gitconfig"));
    world.set("GIT_CONFIG_GLOBAL", "/work/git").set("GH_CONFIG_DIR", "/work/gh");
    assert_eq!(launch(&world)["GIT_CONFIG_GLOBAL"], "/work/git");
    assert_eq!(launch(&world)["GH_CONFIG_DIR"], "/work/gh");
}

#[test]
fn a_plugin_command_acts_on_the_shared_installation() {
    let mut world = World::new();
    fs::write(
        world.path("private/claude/settings.json"),
        r#"{"apiKeyHelper":"x"}"#,
    )
    .expect("settings");
    // From a terminal that selects no account, and from a session.
    for _ in 0..2 {
        for command in ["list", "marketplace", "install", "update"] {
            let launch = world.launch("claude", &["plugin", command], &[]);
            assert_eq!(launch, Ok(BTreeMap::new()));
        }
        world.launch("claude", &["-p", "plugin"], &[]).expect_err("a model call");
        world.under_claude("private/claude");
    }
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
    // The child's environment is cleared, so the chosen home is named again,
    // unless the launcher made one of its own.
    let home = world.path("private/codex").to_string_lossy().into_owned();
    assert_eq!(
        world.launch("codex", &["exec"], &[]),
        Ok(BTreeMap::from([("CODEX_HOME".to_owned(), home)]))
    );
    let given = [("CODEX_HOME", world.path("own"))];
    assert_eq!(world.launch("codex", &["exec"], &given), Ok(BTreeMap::new()));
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
    assert!(error.contains("unknown field in an account"), "{error}");
}

#[test]
fn settings_that_sign_claude_in_otherwise_stop_its_launch() {
    let mut world = World::new();
    world.under_claude("private/claude");
    let settings = world.path("private/claude/settings.json");
    fs::write(&settings, r#"{"model":"opus"}"#).expect("settings");
    world.launch("claude", &["-p"], &[]).expect("a login");
    let refused = |world: &World, arguments: &[&str], setting: &str| {
        let error = world.launch("claude", arguments, &[]).expect_err(setting);
        assert!(error.contains(setting), "{error}");
        assert!(!error.contains("secret"), "{error}");
    };
    let inline = r#"{"env":{"ANTHROPIC_AUTH_TOKEN":"secret"}}"#;
    refused(&world, &["--settings", inline], "ANTHROPIC_AUTH_TOKEN");
    refused(&world, &[&format!("--settings={inline}")], "--settings");
    // A prompt that quotes one selects nothing.
    world
        .launch("claude", &["--", "--settings", inline], &[])
        .expect("a prompt");
    fs::write(&settings, r#"{"apiKeyHelper":"secret.sh"}"#).expect("settings");
    refused(&world, &["-p"], "apiKeyHelper");
    fs::write(&settings, "{").expect("settings");
    refused(&world, &["-p"], "settings.json");
    fs::remove_file(&settings).expect("settings");
    fs::create_dir_all(world.path(".claude")).expect("project");
    fs::write(world.path(".claude/settings.local.json"), inline).expect("settings");
    refused(&world, &["-p"], "settings.local.json");
    // Only Claude reads them.
    world.launch("codex", &["exec"], &[]).expect("codex");
}
