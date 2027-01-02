//! No test reaches the accounts, the settings or the vendor CLIs of the person
//! who runs it. `.cargo/config.toml` names the runner that ensures it.

use larch_adapters::{
    accounts::process_account_decision, github::PublicReleaseDownloader, runtime::LarchRuntime,
};
use larch_core::{VendorProgram, account_vendor};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// The suites that launch vendors in the test's own process.
const SUITES: [&str; 3] = ["panel_call::", "vendor_auth::", "vendor_reviewers::"];
const VENDORS: [VendorProgram; 3] = [
    VendorProgram::Claude,
    VendorProgram::Codex,
    VendorProgram::Cursor,
];

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("a workspace")
        .to_path_buf()
}

/// `program` as Cargo starts it: by the configured runner, or by itself where
/// none is configured.
fn as_cargo_starts(program: &Path) -> Command {
    let configuration =
        fs::read_to_string(repository().join(".cargo/config.toml")).expect("Cargo's configuration");
    let runner = configuration
        .lines()
        .find_map(|line| line.strip_prefix("runner = \"")?.strip_suffix('"'));
    let Some(runner) = runner else {
        return Command::new(program);
    };
    let mut command = Command::new(repository().join(runner));
    command.arg(program);
    command
}

/// A developer's home, whose accounts and CLIs record that they were used.
struct Developer {
    home: tempfile::TempDir,
}

impl Developer {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("home");
        let root = home.path();
        for directory in [
            ".config/larch",
            ".local/bin",
            "claude",
            "codex",
            "cursor/.cursor",
        ] {
            fs::create_dir_all(root.join(directory)).expect("directory");
        }
        fs::write(
            root.join(".config/larch/larch.toml"),
            "[accounts.own]\ntype = \"private\"\nclaude = \"~/claude\"\ncodex = { home = \"~/codex\" }\ncursor = { home = \"~/cursor\" }\n",
        )
        .expect("accounts");
        fs::write(
            root.join("codex/auth.json"),
            r#"{"auth_mode":"chatgpt","tokens":{"refresh_token":"own"}}"#,
        )
        .expect("login");
        fs::write(
            root.join("cursor/.cursor/auth.json"),
            r#"{"refreshToken":"own"}"#,
        )
        .expect("login");
        let developer = Self { home };
        let script = format!(
            "#!/bin/sh\necho \"$0 $*\" >> '{}'\nexit 1\n",
            developer.started_file().display()
        );
        for name in VENDORS
            .map(|vendor| account_vendor(vendor).executables())
            .concat()
        {
            larch_test_support::write_program(
                &developer.home.path().join(".local/bin").join(name),
                &script,
            );
        }
        developer
    }

    fn started_file(&self) -> PathBuf {
        self.home.path().join("started")
    }

    fn started(&self) -> String {
        fs::read_to_string(self.started_file()).unwrap_or_default()
    }

    /// Run `command` in this developer's terminal.
    fn runs(&self, command: &mut Command) -> Output {
        let path = env::var("PATH").expect("PATH");
        command
            .env("HOME", self.home.path())
            .env(
                "PATH",
                format!("{}:{path}", self.home.path().join(".local/bin").display()),
            )
            .env("LARCH_ACCOUNT", "own")
            .env("USER", "own")
            .env("LOGNAME", "own")
            .env("CODEX_HOME", self.home.path().join("codex"))
            .env("OPENAI_API_KEY", "own")
            .env("LARCH_GH_TOKEN", "own")
            .env("SSL_CERT_FILE", "own")
            .env("SSL_CERT_DIR", "own")
            .output()
            .expect("a run")
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn a_developers_accounts_change_no_vendor_suite_and_are_not_used() {
    let developer = Developer::new();
    let program = env::current_exe().expect("test");
    // Without a number it would run as many tests at once as the machine has
    // cores, beside those of the run that this test belongs to.
    let output = developer.runs(as_cargo_starts(&program).args(SUITES).args(["--test-threads", "4"]));
    assert_eq!(developer.started(), "", "{}", text(&output));
    assert!(output.status.success(), "{}", text(&output));
    let passed = text(&output);
    assert!(!passed.contains(" 0 passed"), "no test ran: {passed}");
}

#[test]
fn a_test_gets_no_setting_of_the_developer() {
    let developer = Developer::new();
    let output = developer.runs(as_cargo_starts(Path::new("/usr/bin/env")).env("LARCH_NEW", "own"));
    let environment = text(&output);
    assert!(output.status.success(), "{environment}");
    let home = format!("HOME={}", developer.home.path().display());
    for line in environment.lines() {
        assert!(!line.ends_with("=own"), "{line}");
        assert!(line != home && !line.starts_with("CODEX_HOME="), "{line}");
    }
}

/// Without it, a client of GitHub would trust the real servers, and one of
/// Octocrab's own would load the system's certificates, which takes long on a Mac.
#[test]
fn a_test_is_given_one_certificate_in_place_of_the_systems() {
    let trusted = PathBuf::from(env::var_os("SSL_CERT_FILE").expect("SSL_CERT_FILE"));
    let own = repository().join("crates/larch-test-support/isolation/no-authority.pem");
    assert_eq!(
        fs::canonicalize(&trusted).expect("the runner's file"),
        fs::canonicalize(own).expect("the checkout's file")
    );
    let trusted = fs::read_to_string(trusted).expect("certificates");
    assert_eq!(trusted.matches("-----BEGIN ").count(), 1);
    assert!(trusted.starts_with("-----BEGIN CERTIFICATE-----"));
}

/// A client of GitHub without the runner's certificate, as in the shipped larch, so
/// in a process of its own. Off a Mac it needs the system's certificates.
#[test]
fn a_client_of_github_finds_the_systems_certificates() {
    if env::var_os("SSL_CERT_FILE").is_some() {
        let output = Command::new(env::current_exe().expect("test"))
            .args(["--exact", "test_isolation::a_client_of_github_finds_the_systems_certificates"])
            .env_remove("SSL_CERT_FILE")
            .output()
            .expect("a run");
        assert!(output.status.success(), "{}", text(&output));
        assert!(text(&output).contains(" 1 passed"), "{}", text(&output));
        return;
    }
    let runtime = LarchRuntime::new().expect("runtime");
    let client = runtime.block_on(async { PublicReleaseDownloader::new() });
    assert!(client.is_ok(), "no certificate of the system was found");
}

/// A live test needs the developer's login, so it alone keeps the terminal's settings.
#[test]
fn only_an_ignored_test_with_its_live_switch_runs_as_the_developer() {
    const LIVE: &str = "LARCH_LIVE_ISOLATION";
    for (ignored, setting, value, is_live) in [
        (true, LIVE, "1", true),
        (false, LIVE, "1", false),
        (true, "LARCH_NEW", "own", false),
        (true, LIVE, "0", false),
        (true, "LARCH_LIVETEST", "1", false),
    ] {
        let developer = Developer::new();
        let mut command = as_cargo_starts(Path::new("/bin/sh"));
        command.args(["-c", "exec /usr/bin/env", "sh"]);
        if ignored {
            command.arg("--ignored");
        }
        let output = developer.runs(command.env(setting, value));
        let environment = text(&output);
        let case = format!("--ignored {ignored}, {setting}={value}: {environment}");
        assert!(output.status.success(), "{case}");
        let home = developer.home.path().display();
        for line in [
            format!("HOME={home}"),
            format!("PATH={home}/.local/bin:{}", env::var("PATH").expect("PATH")),
            format!("CODEX_HOME={home}/codex"),
            "LARCH_ACCOUNT=own".to_owned(),
            "USER=own".to_owned(),
            "OPENAI_API_KEY=own".to_owned(),
            format!("{setting}={value}"),
        ] {
            let kept = environment.lines().any(|given| given == line);
            assert_eq!(kept, is_live, "{line}: {case}");
        }
    }
}

/// They reach a test only where someone set them, so a normal run writes no file.
#[test]
fn a_test_gets_the_switches_that_write_golden_files() {
    const SWITCHES: [&str; 2] = ["LARCH_UPDATE_RECORDED_GOLDENS", "LARCH_WRITE_V2_BRIEFS"];
    for set in [true, false] {
        let mut command = as_cargo_starts(Path::new("/usr/bin/env"));
        for switch in SWITCHES {
            command.env_remove(switch);
            if set {
                command.env(switch, "1");
            }
        }
        let environment = text(&Developer::new().runs(&mut command));
        for switch in SWITCHES {
            let given = environment
                .lines()
                .any(|line| line == format!("{switch}=1"));
            assert_eq!(given, set, "{switch}: {environment}");
        }
    }
}

/// The startup lock of the vendors is in `/tmp`, by the user's name.
#[test]
fn a_test_has_a_user_name_of_its_own_process() {
    let script = "echo \"$USER $LOGNAME larch-test-$$\"";
    let output =
        Developer::new().runs(as_cargo_starts(Path::new("/bin/sh")).args(["-c", script]));
    assert!(output.status.success(), "{}", text(&output));
    let names = String::from_utf8(output.stdout).expect("names");
    let [user, logname, own] = names.split_whitespace().collect::<Vec<_>>()[..] else {
        panic!("three names: {names}");
    };
    assert_eq!((user, logname), (own, own));
}

/// Otherwise `git init` copies 16 files that no test reads.
#[test]
fn a_test_makes_repositories_without_the_samples_of_git() {
    let folder = tempfile::tempdir().expect("folder");
    let made = folder.path().join("made");
    let output = Developer::new().runs(
        as_cargo_starts(Path::new("/usr/bin/env"))
            .args(["git", "init", "--quiet"])
            .arg(&made),
    );
    assert!(output.status.success(), "{}", text(&output));
    let git = made.join(".git");
    assert!(git.join("HEAD").exists());
    for sample in ["hooks", "info/exclude", "description"] {
        assert!(!git.join(sample).exists(), "{sample}");
    }
}

/// Otherwise each commit, fetch and merge of a test starts it. Git reads the
/// setting from these variables since 2.31.
#[test]
fn a_test_commits_without_the_upkeep_of_git() {
    let folder = tempfile::tempdir().expect("folder");
    let commit = "GIT_CONFIG_NOSYSTEM=1 GIT_TRACE=1 git -c user.name=t \
        -c user.email=t@example.test commit --quiet --allow-empty --message made";
    let commits = |script: &str| {
        let output = Developer::new().runs(
            as_cargo_starts(Path::new("/bin/sh"))
                .args(["-c", script])
                .current_dir(folder.path()),
        );
        let said = text(&output);
        assert!(output.status.success(), "{said}");
        let upkeep = said.contains("maintenance run") || said.contains("gc --auto");
        (upkeep, said)
    };
    // Git would start it here but for the runner's setting.
    let (upkeep, said) = commits(&format!("git init --quiet . && GIT_CONFIG_COUNT=0 {commit}"));
    assert!(upkeep, "{said}");
    let (upkeep, said) = commits(commit);
    assert!(!upkeep, "{said}");
}

/// A checkout with the runner alone, and the root of its homes.
fn checkout_with_runner() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let checkout = tempfile::tempdir().expect("checkout");
    let isolation = "crates/larch-test-support/isolation";
    fs::create_dir_all(checkout.path().join(isolation).join("bin")).expect("directory");
    fs::create_dir(checkout.path().join("target")).expect("directory");
    let runner = checkout.path().join(isolation).join("run-test.sh");
    // The runner starts nothing where one of these is missing.
    for file in [
        "run-test.sh",
        "environment.txt",
        "no-authority.pem",
        "bin/agent",
        "bin/claude",
        "bin/codex",
        "bin/cursor",
        "bin/cursor-agent",
        "bin/gh",
    ] {
        let copy = checkout.path().join(isolation).join(file);
        fs::copy(repository().join(isolation).join(file), copy).expect("runner");
    }
    let homes = checkout.path().join("target/test-home");
    (checkout, runner, homes)
}

/// No process has these pids, so the runner takes what they name for ended.
const ENDED: &str = "999999999";
const ENDED_TEST: &str = "999999998";

fn runs(runner: &Path, arguments: &[&str]) -> Output {
    let output = Command::new(runner).args(arguments).output();
    output.expect("a run")
}

#[test]
fn the_cleanup_follows_no_symlinked_root() {
    let (checkout, runner, homes) = checkout_with_runner();
    let elsewhere = checkout.path().join("elsewhere");
    let file = elsewhere.join(ENDED).join("file");
    fs::create_dir_all(elsewhere.join(ENDED)).expect("directory");
    fs::write(&file, "kept").expect("file");
    std::os::unix::fs::symlink(&elsewhere, &homes).expect("symlink");
    for argument in ["/usr/bin/true", "--clean"] {
        let output = runs(&runner, &[argument]);
        assert!(!output.status.success(), "{}", text(&output));
        assert!(text(&output).contains("must be a directory"));
        assert_eq!(fs::read_to_string(&file).expect("the file"), "kept");
        assert_eq!(fs::read_dir(&elsewhere).expect("entries").count(), 1);
    }

    fs::remove_file(&homes).expect("the symlink");
    fs::write(&homes, "kept").expect("file");
    let output = runs(&runner, &["/usr/bin/true"]);
    assert!(!output.status.success(), "{}", text(&output));
    assert_eq!(fs::read_to_string(&homes).expect("the file"), "kept");
}

/// An ended process leaves its home, which the next run or `--clean` removes.
#[test]
fn the_cleanup_removes_only_the_homes_of_ended_processes() {
    for argument in ["/usr/bin/true", "--clean"] {
        let (_checkout, runner, homes) = checkout_with_runner();
        // The mark of a run, and the home of a test.
        let ended = [ENDED.to_owned(), format!("{ENDED_TEST}-7")].map(|name| homes.join(name));
        // This process stands for a test that outlived its run.
        let own = std::process::id();
        let (orphaned, before) = (format!("{own}-7"), format!("999999997/{own}"));
        let kept = ["notes", "999999996x", "999999997-7-8", &orphaned, &before]
            .map(|name| homes.join(name));
        for directory in kept.iter().chain(&ended) {
            fs::create_dir_all(directory).expect("directory");
        }
        let file = homes.join("999999995");
        fs::write(&file, "kept").expect("file");
        let output = runs(&runner, &[argument]);
        assert!(output.status.success(), "{}", text(&output));
        for directory in ended {
            assert!(!directory.exists(), "{argument}: {}", directory.display());
        }
        assert!(file.exists());
        for directory in kept {
            assert!(directory.exists(), "{}", directory.display());
        }
    }
}

/// The pid of an ended Cargo process can come again once the clean-up has found
/// it ended. The home that a test of the new one gets then stays (#10179).
#[test]
fn the_cleanup_removes_no_home_made_since_it_looked() {
    let (checkout, runner, homes) = checkout_with_runner();
    fs::create_dir_all(homes.join(ENDED)).expect("the mark");
    // The runner as the new Cargo process starts it.
    let script = fs::read_to_string(&runner).expect("the runner");
    assert!(script.contains("$PPID"));
    let reused = runner.with_file_name("reused.sh");
    larch_test_support::write_program(&reused, &script.replace("$PPID", ENDED));
    // The clean-up has looked when it starts `rm`.
    let (bin, made) = (checkout.path().join("bin"), checkout.path().join("made"));
    fs::create_dir(&bin).expect("directory");
    let script = "#!/bin/sh\n\"$REUSED\" /bin/sh -c 'printf %s \"$HOME\"' > \"$MADE\"\nexec /bin/rm \"$@\"\n";
    larch_test_support::write_program(&bin.join("rm"), script);
    let output = Command::new(&runner)
        .arg("/usr/bin/true")
        .envs([("REUSED", &reused), ("MADE", &made)])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("TMPDIR", checkout.path())
        .output()
        .expect("a run");
    assert!(output.status.success(), "{}", text(&output));
    let made = PathBuf::from(fs::read_to_string(made).expect("the clean-up started no `rm`"));
    assert!(made.starts_with(fs::canonicalize(&homes).expect("the homes")));
    assert!(made.is_dir(), "{} is gone", made.display());
    assert!(!homes.join(ENDED).exists(), "nothing was cleaned");
}

/// The folders of tests go once their process has ended, and nobody waits.
#[test]
fn the_folders_of_ended_processes_are_removed_in_the_background() {
    use std::os::unix::fs::PermissionsExt as _;

    for argument in ["/usr/bin/true", "--clean", "--clean-folders"] {
        let (checkout, runner, _homes) = checkout_with_runner();
        let runs = |arguments: &[&str]| {
            let output = Command::new(&runner)
                .args(arguments)
                .env("TMPDIR", checkout.path())
                .output()
                .expect("a run");
            assert!(output.status.success(), "{}", text(&output));
            String::from_utf8(output.stdout).expect("text")
        };
        let folders = checkout
            .path()
            .join(format!("larch-test-runs-{}", nix::unistd::Uid::current()));
        // This process stands for a test of another run that still goes.
        let kept = [
            format!("{}-7", std::process::id()),
            ENDED.to_owned(),
            format!("{ENDED}-7-8"),
            format!("{ENDED}-7x"),
        ]
        .map(|name| folders.join(name));
        let ended = [format!("{ENDED}-7"), format!("{ENDED_TEST}-7")].map(|name| folders.join(name));
        for folder in kept.iter().chain(&ended) {
            fs::create_dir_all(folder.join("0")).expect("directory");
        }
        fs::set_permissions(&folders, fs::Permissions::from_mode(0o700)).expect("mode");
        runs(&[argument]);
        // This one ends when they are gone.
        if argument == "--clean-folders" {
            assert!(ended.iter().all(|folder| !folder.exists()));
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while ended.iter().any(|folder| folder.exists()) {
            assert!(std::time::Instant::now() < deadline, "{argument}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        for folder in &kept {
            assert!(folder.join("0").exists(), "{}", folder.display());
        }
        let given = runs(&["/bin/sh", "-c", "printf %s \"$LARCH_TEST_RUN_FOLDER\""]);
        assert_eq!(given, folders.display().to_string());
    }
}

/// The folders are never made or removed through what another user could place.
#[test]
fn a_symlink_in_place_of_the_folders_is_refused() {
    let (checkout, runner, _homes) = checkout_with_runner();
    let elsewhere = checkout.path().join("elsewhere");
    fs::create_dir_all(elsewhere.join(ENDED)).expect("directory");
    let folders = checkout
        .path()
        .join(format!("larch-test-runs-{}", nix::unistd::Uid::current()));
    std::os::unix::fs::symlink(&elsewhere, folders).expect("symlink");
    for argument in ["/usr/bin/true", "--clean", "--clean-folders"] {
        let output = Command::new(&runner)
            .arg(argument)
            .env("TMPDIR", checkout.path())
            .output()
            .expect("a run");
        assert!(!output.status.success(), "{}", text(&output));
        assert!(elsewhere.join(ENDED).exists());
    }
}

/// The tests of one process share its home, so a test makes one to write to.
#[test]
fn no_test_can_write_to_the_home_of_its_process() {
    let (_checkout, runner, _homes) = checkout_with_runner();
    let script = "test -d \"$HOME\" && ! touch \"$HOME/file\" && ! mkdir \"$HOME/directory\"";
    let output = runs(&runner, &["/bin/sh", "-c", script]);
    assert!(output.status.success(), "{}", text(&output));
}

/// Only the first process of a run looks at what other runs left.
#[test]
fn a_later_process_of_a_run_removes_nothing() {
    let (_checkout, runner, homes) = checkout_with_runner();
    let first = runs(&runner, &["/usr/bin/true"]);
    assert!(first.status.success(), "{}", text(&first));
    assert!(homes.join(std::process::id().to_string()).is_dir());
    let made = || {
        let entries = fs::read_dir(&homes).expect("the homes");
        let names = entries.map(|entry| entry.expect("entry").file_name());
        names.filter(|name| name.to_string_lossy().contains('-')).count()
    };
    assert_eq!(made(), 1);
    let ended = homes.join(ENDED);
    fs::create_dir(&ended).expect("directory");
    let second = runs(&runner, &["/usr/bin/true"]);
    assert!(second.status.success(), "{}", text(&second));
    assert!(ended.exists());
    assert_eq!(made(), 2);
}

#[test]
fn a_vendor_no_test_made_refuses_to_start() {
    let developer = Developer::new();
    for vendor in VENDORS {
        for name in account_vendor(vendor).executables() {
            let shell = format!("{name} anything; exit $?");
            let output = developer.runs(as_cargo_starts(Path::new("/bin/sh")).args(["-c", &shell]));
            assert_eq!(output.status.code(), Some(97), "{name}: {}", text(&output));
        }
    }
    assert_eq!(developer.started(), "");
}

/// Fails in a run that went around the runner, such as a test binary started by
/// hand. Cargo started outside the checkout builds no test at all.
#[test]
fn this_test_process_has_a_home_of_its_own_and_no_account() {
    let home = fs::canonicalize(env::var_os("HOME").expect("HOME")).expect("a home");
    let checkout = fs::canonicalize(repository()).expect("the checkout");
    assert!(
        home.starts_with(checkout.join("target/test-home")),
        "start the tests with Cargo from inside the checkout (docs/rust-testing.md)"
    );
    assert!(!process_account_decision().expect("a decision").is_managed());
}
