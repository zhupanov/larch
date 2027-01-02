//! The whole account procedure over scripted vendors, one of them invented.
#![cfg(unix)]

use larch_adapters::{
    account_files::{INSTALLED_ROOT, launchers_to_refresh, refresh_launchers},
    account_health::{AccountReport, inspect_vendors},
    account_leftovers::LoginRecord,
    account_login::{ActionUnderWay, LoginFailure, OperatorPort},
    account_setup::{Begin, SetupEngine, SetupReport},
    accounts::{AccountContext, decide},
    runtime::Cancellation,
};
use larch_core::{
    account_vendors,
    accounts::{
        AccountVendor,
        setup::{Answers, Interface, Next},
        signin::OperatorAction,
    },
};
use larch_test_support::{Invented, run_to_limit, run_with_time_while};
use sha2::{Digest as _, Sha256};
use std::{
    ffi::OsString,
    fs, io,
    os::unix::fs::{PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    pin::Pin,
    process::Command, // lint-subprocess-via-runner: ok test-only launcher to run
    sync::Mutex,
    time::{Duration, Instant},
};
use tempfile::TempDir;

/// What each scripted login does once it asked: it goes on after the operator
/// acted, however long larch takes to put the question before them. A login
/// that ends within half a second of its question waited for no one (#10022).
/// It gives up after a minute, so none outlives a test that was killed.
/// Time passes for larch while `asks` is there, see [`World::run`].
/// `$root` is the operator's home, which holds the scripts in `bin`.
const AWAIT: &str = r#"root="${0%/bin/*}"
await_operator() {
  : > "$root/asks"
  looks=0
  until [ -e "$root/acted" ]; do
    looks=$((looks + 1))
    [ "$looks" -le 1200 ] || exit 1
    sleep 0.05
  done
  rm "$root/acted"
}
"#;
/// Signs in whoever `next` names, and counts the logins.
const CLAUDE: &str = r#"#!/bin/sh
home="${CLAUDE_CONFIG_DIR:-$HOME/.claude}"
case "$*" in
  "auth status --json")
    if [ -s "$home/who" ]; then
      printf '{"loginExpiresAt":"%s",' "$(cat "$home/expires" 2>/dev/null)"
      printf '"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","email":"%s","orgId":"o"}' "$(cat "$home/who")"
    else
      echo '{"loggedIn":false}'
    fi ;;
  "auth login")
    echo claude >> "$HOME/logins"
    "$BROWSER" 'https://claude.com/cai/oauth/authorize?state=s&redirect_uri=http%3A%2F%2Flocalhost%3A4100%2Fcallback'
    await_operator
    cp "$HOME/next" "$home/who" ;;
esac
"#;
const INVENTED: &str = r#"#!/bin/sh
case "$1" in
  whoami)
    [ ! -e "$HOME/slow" ] || { : > "$HOME/asked"; exec sleep 600; }
    [ ! -s "$INVENTED_HOME/who" ] || printf '%s' "$(cat "$INVENTED_HOME/who")" ;;
  enter)
    echo invented >> "$HOME/logins"
    echo press
    await_operator
    [ ! -e "$HOME/waits" ] || exec sleep 60
    [ -s "$HOME/next" ] || exit 1
    cp "$HOME/next" "$INVENTED_HOME/who"
    printf login > "$INVENTED_HOME/login"
    echo welcome ;;
esac
"#;

/// Codex's app server, which signs in as `CLAUDE` does.
const CODEX: &str = r#"#!/bin/sh
read -r line
echo '{"id":0,"result":{}}'
while read -r line; do case "$line" in
  *account/read*)
    who=$(cat "$CODEX_HOME/who" 2>/dev/null)
    if [ -n "$who" ]; then
      echo '{"id":1,"result":{"account":{"type":"chatgpt","email":"'"$who"'","planType":"pro"}}}'
    else
      echo '{"id":1,"result":{"account":null}}'
    fi
    exit 0 ;;
  *login/start*)
    echo codex >> "$root/logins"
    echo '{"id":1,"result":{"type":"chatgpt","loginId":"one","authUrl":"https://auth.openai.com/oauth/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback"}}'
    await_operator
    cp "$root/next" "$CODEX_HOME/who"
    echo '{"auth_mode":"chatgpt","tokens":{"refresh_token":"r"}}' > "$CODEX_HOME/auth.json"
    echo '{"method":"account/login/completed","params":{"loginId":"one","success":true}}' ;;
esac; done
"#;
const CODEX_LOGIN: &str = r#"{"auth_mode":"chatgpt","tokens":{"refresh_token":"mine"}}"#;
/// Cursor's agent of a version that keeps its login in its home.
const CURSOR: &str = r#"#!/bin/sh
login="$HOME/.cursor"
case "$*" in
  --version) echo 3.0 ;;
  *status*)
    if [ -s "$login/auth.json" ]; then
      echo '{"isAuthenticated":true,"userInfo":{"userId":"'"$(cat "$login/who" 2>/dev/null)"'","teamId":9}}'
    else
      echo '{"isAuthenticated":false}'
    fi ;;
  login)
    echo cursor >> "$root/logins"
    echo 'Open this link: https://cursor.com/loginDeepControl?uuid=u&redirectTarget=cli'
    await_operator
    mkdir -p "$login"
    cp "$root/next" "$login/who"
    echo '{"refreshToken":"r"}' > "$login/auth.json" ;;
esac
"#;

/// What the operator did for a login. larch closes it once the login's command
/// has ended, and only then asks who is signed in.
struct Acted(PathBuf);

impl ActionUnderWay for Acted {
    fn close(self: Box<Self>) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send>> {
        // A login that was cancelled may not have come to ask.
        let closed = fs::remove_file(&self.0).or_else(|error| match error.kind() {
            io::ErrorKind::NotFound => Ok(()),
            _ => Err(error),
        });
        Box::pin(std::future::ready(closed))
    }
}

/// Does at once what the login asks for.
struct Prompt<'a>(&'a World);

impl OperatorPort for Prompt<'_> {
    fn act(&self, _: &OperatorAction, _: &LoginRecord) -> Result<Box<dyn ActionUnderWay>, LoginFailure> {
        Ok(self.0.act())
    }
}

/// Cursor's command of a version that reads no login of its own directory.
const OLD_CURSOR: &str = r#"#!/bin/sh
echo '{"isAuthenticated":true,"userInfo":{"userId":7,"teamId":9}}'
"#;

/// Starts the same login once more while the first one waits for the operator.
struct Twice<'a> {
    world: &'a World,
    step: (String, String),
    second: Mutex<Option<String>>,
}

impl OperatorPort for Twice<'_> {
    fn act(&self, _: &OperatorAction, _: &LoginRecord) -> Result<Box<dyn ActionUnderWay>, LoginFailure> {
        std::thread::scope(|scope| {
            let second = scope.spawn(|| self.world.login(&self.step, &Prompt(self.world)));
            *self.second.lock().expect("second") = second.join().expect("joined").err();
        });
        Ok(self.world.act())
    }
}

struct World {
    root: TempDir,
    home: PathBuf,
}

impl World {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("root");
        let home = fs::canonicalize(root.path()).expect("home");
        let world = Self {
            root,
            home,
        };
        world.vendor("claude", CLAUDE);
        world.vendor("invented", INVENTED);
        world
    }

    /// Install a command.
    fn script(&self, name: &str, text: &str) {
        let file = self.home.join(name);
        fs::create_dir_all(file.parent().expect("folder")).expect("folder");
        larch_test_support::write_program(&file, text);
    }

    /// Install the scripted command of a vendor, which signs in by [`AWAIT`].
    fn vendor(&self, name: &str, script: &str) {
        let script = script.replacen("#!/bin/sh\n", &format!("#!/bin/sh\n{AWAIT}"), 1);
        self.script(&format!("bin/{name}"), &script);
    }

    /// Add Codex and Cursor to the vendors that are installed.
    fn with_codex_and_cursor(self) -> Self {
        self.vendor("codex", CODEX);
        self.vendor("cursor-agent", CURSOR);
        self
    }

    fn write(&self, name: &str, text: &str) {
        let file = self.home.join(name);
        fs::create_dir_all(file.parent().expect("parent")).expect("directory");
        fs::write(file, text).expect("file");
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.home.join(name)).unwrap_or_default()
    }

    fn with<T>(&self, interface: Interface, run: impl FnOnce(&SetupEngine<'_>) -> T) -> T {
        // Cursor takes part where the test gave it a command.
        let shipped = account_vendors().into_iter().filter(|vendor| {
            let command = self.home.join("bin").join(vendor.executables()[0]);
            vendor.key() == "claude" || command.exists()
        });
        let invented: &'static dyn AccountVendor = &Invented;
        let vendors: Vec<_> = shipped.chain([invented]).collect();
        let variable = |name: &str| match name {
            "PATH" => Some(OsString::from(format!(
                "{}:/usr/bin:/bin",
                self.home.join("bin").display()
            ))),
            "HOME" => Some(self.home.clone().into_os_string()),
            _ => None,
        };
        run(&SetupEngine {
            vendors: &vendors,
            user_home: &self.home,
            variable: &variable,
            interface,
            in_use: &|label| Ok((label == "busy").then(|| "an epic needs it".to_owned())),
        })
    }

    /// Run `call` of the engine. A vendor's command has 20 s to say who is signed
    /// in, which a busy machine can take to start it. So no time passes, but
    /// where larch must wait: from a login's question until its command has
    /// ended, and in the test whose login `waits` to be cancelled.
    fn run<T>(&self, call: impl Future<Output = T>) -> T {
        let waits = ["asks", "waits"].map(|name| self.home.join(name));
        run_with_time_while(move || waits.iter().any(|file| file.exists()), call)
    }

    /// Do what a login asked for.
    fn act(&self) -> Box<dyn ActionUnderWay> {
        self.write("acted", "");
        Box::new(Acted(self.home.join("asks")))
    }

    fn plan(&self, interface: Interface, begin: Begin) -> Result<SetupReport, String> {
        self.with(interface, |engine| self.run(engine.plan(begin)))
    }

    /// Answer the one open question of `report`.
    fn confirm(&self, report: &SetupReport, id: &str, answer: &str) -> Result<SetupReport, String> {
        let (operation, revision) = step(report);
        let answers = Answers::from([(id.to_owned(), vec![answer.to_owned()])]);
        self.with(Interface::Terminal, |engine| {
            self.run(engine.confirm(&operation, &revision, &answers))
        })
    }

    /// Run `call` while the invented vendor's command says nothing. Its time
    /// passes once it was asked, and not before.
    fn unanswered<T>(&self, call: impl AsyncFnOnce(&SetupEngine<'_>) -> T) -> T {
        self.write("slow", "");
        let asked = self.home.join("asked");
        let limit = Invented.inspection().timeout;
        let ended = self.with(Interface::Terminal, |engine| {
            run_to_limit(limit, move || asked.exists(), call(engine))
        });
        for file in ["slow", "asked"] {
            fs::remove_file(self.home.join(file)).expect("quick again");
        }
        ended
    }

    /// Sign in as `user` at the login `report` waits for.
    fn sign_in(&self, report: &SetupReport, user: &str) -> SetupReport {
        let report = self.enter(Interface::Terminal, report, user);
        assert_eq!(report.signed_in, Some(true), "{report:?}");
        report
    }

    /// Try to sign in as `user` where that fails: larch reports it, and the
    /// operation still waits for its login.
    fn fail_to_sign_in(&self, interface: Interface, report: &SetupReport, user: &str) -> SetupReport {
        let report = self.enter(interface, report, user);
        assert_eq!(report.signed_in, Some(false), "{report:?}");
        assert!(matches!(report.next, Next::Login { .. }), "{report:?}");
        report
    }

    fn enter(&self, interface: Interface, report: &SetupReport, user: &str) -> SetupReport {
        let (operation, revision) = step(report);
        self.write("next", user);
        self.with(interface, |engine| {
            let (operator, cancellation) = (Prompt(self), Cancellation::new());
            let login = engine.login(&operation, &revision, &operator, &cancellation);
            self.run(login).expect("login")
        })
    }

    fn state_of(&self, label: &str, vendor: &str) -> &'static str {
        let states = self.states();
        let found = states.iter().find(|state| state.0 == label && state.1 == vendor);
        found.expect("a login").2
    }

    fn login(&self, step: &(String, String), operator: &dyn OperatorPort) -> Result<SetupReport, String> {
        self.with(Interface::Terminal, |engine| {
            let cancellation = Cancellation::new();
            self.run(engine.login(&step.0, &step.1, operator, &cancellation))
        })
    }

    /// Go on from `report` as the operator who gives `answers` by question
    /// id, and signs in as each of `users` in turn. Every login must succeed.
    fn go_on(
        &self,
        interface: Interface,
        report: SetupReport,
        answers: &[(&str, &[&str])],
        users: &[&str],
    ) -> SetupReport {
        self.until(interface, report, answers, users, &Next::Nothing)
    }

    /// [`Self::go_on`], up to where `end` is next.
    fn until(
        &self,
        interface: Interface,
        mut report: SetupReport,
        answers: &[(&str, &[&str])],
        users: &[&str],
        end: &Next,
    ) -> SetupReport {
        let mut users = users.iter();
        for _ in 0..30 {
            let (id, revision) = (
                report.operation.clone().unwrap_or_default(),
                report.revision.clone().unwrap_or_default(),
            );
            report = match &report.next {
                next if next == end => return report,
                Next::Nothing => return report,
                Next::Apply => self.plan(interface, Begin::Continue).expect("applied"),
                Next::Login { .. } => {
                    let Some(user) = users.next() else {
                        return report;
                    };
                    let entered = self.enter(interface, &report, user);
                    // Else the steps after it would run without this login.
                    assert_eq!(entered.signed_in, Some(true), "{entered:?}");
                    entered
                }
                Next::Ask { questions } => {
                    let given: Answers = questions
                        .iter()
                        .map(|question| {
                            let known = answers.iter().find(|(id, _)| *id == question.id);
                            let given = known.map_or(&["yes"] as &[&str], |(_, given)| given);
                            let given = given.iter().map(|answer| (*answer).to_owned());
                            (question.id.clone(), given.collect())
                        })
                        .collect();
                    self.with(interface, |engine| {
                        let confirm = engine.confirm(&id, &revision, &given);
                        self.run(confirm).expect("taken")
                    })
                }
            };
        }
        panic!("no end: {report:?}")
    }

    fn states(&self) -> Vec<(String, &'static str, &'static str)> {
        let report = self.with(Interface::Session, |engine| {
            self.run(engine.check()).expect("checked")
        });
        let states = report.accounts.into_iter();
        states
            .map(|state| (state.label, state.vendor, state.state))
            .collect()
    }
}

const BOTH: &[(&str, &[&str])] = &[
    ("claude", &["private", "corporate"]),
    ("invented", &["corporate"]),
    ("disclose", &["here"]),
    ("place", &["private"]),
];

/// The first setup: the ordinary Claude login is there, two are to be made.
fn set_up(interface: Interface) -> World {
    let world = World::new();
    world.write(".claude/who", "me");
    world.write(".claude/settings.json", r#"{"model":"opus"}"#);
    let unrelated = "# mine\n[storage]\nprovider = \"none\"\n";
    world.write(".config/larch/larch.toml", unrelated);
    let first = world.plan(interface, Begin::Continue).expect("planned");
    let done = world.go_on(interface, first, BOTH, &["work", "work"]);
    assert!(done.accounts.is_empty(), "{done:?}");
    let written = world.read(".config/larch/larch.toml");
    assert!(written.contains(unrelated), "{written}");
    world
}

#[test]
fn a_session_and_a_terminal_make_the_same_accounts() {
    let worlds = [Interface::Session, Interface::Terminal].map(set_up);
    for world in &worlds {
        assert_eq!(world.read("logins"), "claude\ninvented\n");
        let file = world.read(".config/larch/larch.toml");
        for home in ["~/.claude\"", "~/.claude-corporate\"", "~/.invented-corporate\""] {
            assert!(file.contains(home), "{file}");
        }
        assert_eq!(
            world.states(),
            [
                ("corporate".to_owned(), "claude", "healthy"),
                ("corporate".to_owned(), "invented", "healthy"),
                ("private".to_owned(), "claude", "healthy"),
            ]
        );
        let settings = world.read(".claude/settings.json");
        assert!(settings.contains("\"model\": \"opus\"") && settings.contains("larch@larch-local"));
        let corporate = world.read(".local/bin/claude-corporate");
        assert!(corporate.contains("/.claude-corporate'\n"), "{corporate}");
        assert!(!world.read(".local/bin/claude-private").contains("CLAUDE_CONFIG_DIR="));
        assert!(world.read(".local/bin/larch-accounts").contains("accounts wizard"));
        // No one's name is kept, and nothing is asked again.
        let state = world.read(".local/state/larch/account-setup.json");
        assert!(!state.contains("work"), "{state}");
        let again = world.plan(Interface::Session, Begin::Continue).expect("again");
        assert_eq!(again.next, Next::Nothing);
    }
    let files = worlds.each_ref().map(|world| world.read(".config/larch/larch.toml"));
    assert_eq!(files[0], files[1]);
}

#[test]
fn a_repair_takes_the_same_user_alone_and_a_replacement_another() {
    let world = set_up(Interface::Terminal);
    let who = ".invented-corporate/who";
    world.write(who, "");
    world.write(".invented-corporate/login", "");
    let offered = world.plan(Interface::Session, Begin::Continue).expect("offered");
    assert_eq!(offered.accounts.iter().filter(|state| state.repair).count(), 1);
    let answers: &[(&str, &[&str])] =
        &[("repair", &["corporate/invented"]), ("disclose", &["here"])];
    let waiting = world.go_on(Interface::Session, offered, answers, &[]);
    let refused = world.fail_to_sign_in(Interface::Session, &waiting, "other");
    assert!(refused.notes[0].contains("another user"), "{refused:?}");
    // The operation goes on after a new command, with the right user.
    let resumed = world.plan(Interface::Session, Begin::Continue).expect("resumed");
    assert_eq!(resumed.operation, refused.operation);
    world.go_on(Interface::Session, resumed, answers, &["work"]);
    assert_eq!(world.read(who), "work");

    let replace = || Begin::Replace {
        label: "corporate".to_owned(),
        vendor: "invented".to_owned(),
    };
    let file = ".config/larch/larch.toml";
    let before = world.read(file);
    let started = world.plan(Interface::Terminal, replace()).expect("started");
    // The login fails, so the earlier one stays the account's.
    let waiting = world.go_on(Interface::Terminal, started, &[], &[]);
    world.fail_to_sign_in(Interface::Terminal, &waiting, "");
    assert_eq!(world.read(file), before);
    let resumed = world.plan(Interface::Terminal, replace()).expect("resumed");
    world.go_on(Interface::Terminal, resumed, &[], &["new"]);
    assert!(world.read(file).contains("~/.invented-corporate-2\""));
    assert_eq!(world.read(who), "work", "the earlier directory stays");
    assert!(world.states().iter().all(|(_, _, state)| *state == "healthy"));
}

#[test]
fn a_change_of_the_file_makes_an_answer_stale_and_repeats_no_login() {
    let world = World::new();
    let first = world.plan(Interface::Terminal, Begin::Continue).expect("planned");
    let answers: &[(&str, &[&str])] = &[("claude", &["private", "corporate"]), ("invented", &[])];
    let waiting = world.go_on(Interface::Terminal, first, answers, &["me"]);
    assert!(matches!(waiting.next, Next::Login { .. }));
    world.write(".config/larch/larch.toml", "[storage]\nprovider = \"none\"\n");
    let (id, revision) = (waiting.operation.expect("id"), waiting.revision.expect("revision"));
    let cancel: Answers = [("login".to_owned(), vec!["cancel".to_owned()])].into();
    world.with(Interface::Terminal, |engine| {
        let stale = world.run(engine.confirm(&id, &revision, &cancel));
        assert!(stale.expect_err("stale").contains("earlier state"));
    });
    let resumed = world.plan(Interface::Terminal, Begin::Continue).expect("resumed");
    world.go_on(Interface::Terminal, resumed, answers, &["work"]);
    assert_eq!(world.read("logins"), "claude\nclaude\n");
    assert!(world.read(".config/larch/larch.toml").contains("[storage]"));
}

#[test]
fn removal_leaves_what_larch_did_not_write() {
    let world = set_up(Interface::Terminal);
    let remove = |label: &str| Begin::Remove {
        label: label.to_owned(),
    };
    assert!(world.plan(Interface::Terminal, remove("busy")).is_err());
    let changed = ".local/bin/claude-private";
    world.write(changed, "mine");
    for (label, launcher) in [("private", changed), ("corporate", ".local/bin/claude-corporate")] {
        let started = world.plan(Interface::Terminal, remove(label)).expect("started");
        let done = world.go_on(Interface::Terminal, started, &[], &[]);
        assert_eq!(done.notes.len(), usize::from(label == "private"), "{done:?}");
        assert_eq!(world.home.join(launcher).exists(), label == "private");
    }
    assert_eq!(
        world.read(".config/larch/larch.toml"),
        "# mine\n[storage]\nprovider = \"none\"\n"
    );
    assert_eq!(world.read(".invented-corporate/who"), "work");
    assert!(world.root.path().join(Path::new(".claude/who")).exists());
}

fn step(report: &SetupReport) -> (String, String) {
    let step = report.operation.clone().zip(report.revision.clone());
    step.expect("an operation")
}

const ONE_INVENTED: &[(&str, &[&str])] = &[
    ("claude", &["private"]),
    ("invented", &["private"]),
    ("disclose", &["here"]),
    ("place", &["private"]),
];

/// Up to the first login of a machine with a Claude sign-in alone.
fn at_a_login(world: &World) -> SetupReport {
    world.write(".claude/who", "me");
    let first = world.plan(Interface::Terminal, Begin::Continue).expect("planned");
    let waiting = world.go_on(Interface::Terminal, first, ONE_INVENTED, &[]);
    assert!(matches!(waiting.next, Next::Login { .. }), "{waiting:?}");
    waiting
}

#[test]
fn a_second_login_at_once_is_refused_and_the_first_one_counts() {
    let world = World::new();
    let waiting = at_a_login(&world);
    world.write("next", "me");
    let twice = Twice {
        world: &world,
        step: step(&waiting),
        second: Mutex::new(None),
    };
    let first = world.login(&twice.step, &twice).expect("signed in");
    let second = twice.second.into_inner().expect("second").expect("refused");
    assert!(second.contains("another sign-in is under way"), "{second}");
    assert!(matches!(first.next, Next::Ask { .. }), "{first:?}");
    assert_eq!(world.read("logins"), "invented\n");
    // The step the login was for is over, so it can't be run again.
    assert!(world.login(&twice.step, &Prompt(&world)).is_err());
}

#[test]
fn a_login_changed_after_its_confirmation_is_not_enrolled() {
    let world = World::new();
    let waiting = at_a_login(&world);
    let (interface, end) = (Interface::Terminal, Next::Apply);
    let ready = world.until(interface, waiting, ONE_INVENTED, &["me"], &end);
    world.write(".invented-private/who", "someone else");
    let refused = world.plan(interface, Begin::Continue).expect("rechecked");
    assert!(refused.notes[0].contains("changed after it was confirmed"), "{refused:?}");
    assert!(matches!(refused.next, Next::Login { .. }), "{refused:?}");
    assert_ne!(refused.revision, ready.revision);
    assert_eq!(world.read(".config/larch/larch.toml"), "");
    world.go_on(interface, refused, ONE_INVENTED, &["me"]);
    assert_eq!(world.states().len(), 2);
}

#[test]
fn a_cursor_that_keeps_no_login_apart_is_reported_and_not_signed_in() {
    let world = World::new();
    world.script("bin/cursor-agent", OLD_CURSOR);
    let entry = "[accounts.work]\nclaude = \"~/.claude\"\ncursor = { home = \"~/.cursor-work\" }\n";
    world.write(".config/larch/larch.toml", entry);
    world.write(".claude/who", "me");
    let states = world.states();
    assert!(states.contains(&("work".to_owned(), "cursor", "unsupported")), "{states:?}");
    let repair = Begin::Repair {
        label: "work".to_owned(),
        vendor: "cursor".to_owned(),
    };
    let waiting = world.plan(Interface::Terminal, repair).expect("planned");
    let waiting = world.go_on(Interface::Terminal, waiting, &[], &[]);
    let refused = world.login(&step(&waiting), &Prompt(&world)).expect("reported");
    assert!(refused.notes[0].contains("update Cursor"), "{refused:?}");
    assert!(matches!(refused.next, Next::Login { .. }));
}

#[test]
fn a_vendor_without_its_command_is_named_before_and_at_its_login() {
    let world = World::new();
    world.write(".claude/who", "me");
    fs::remove_file(world.home.join("bin/invented")).expect("removed");
    let first = world.plan(Interface::Terminal, Begin::Continue).expect("planned");
    let missing = "the Invented command isn't installed";
    assert!(first.notes[0].contains(missing), "{first:?}");
    let waiting = world.go_on(Interface::Terminal, first, ONE_INVENTED, &[]);
    let refused = world.login(&step(&waiting), &Prompt(&world)).expect("reported");
    assert!(refused.notes[0].contains(missing), "{refused:?}");
}

/// The JSON a session is given, by which the skill acts.
#[test]
fn a_session_is_given_the_invented_vendor_and_no_hidden_text() {
    let world = World::new();
    world.write(".claude/who", "me");
    let json = |report: &SetupReport| serde_json::to_value(report).expect("JSON");
    let first = world.plan(Interface::Session, Begin::Continue).expect("planned");
    let shown = json(&first);
    assert_eq!(shown["next"]["do"], "ask");
    let questions = shown["next"]["questions"].as_array().expect("questions");
    assert!(questions.iter().any(|question| question["id"] == "invented"
        && question["multiple"] == true
        && question["choices"][0]["answer"] == "private"));
    let waiting = world.go_on(Interface::Session, first, ONE_INVENTED, &[]);
    let shown = json(&waiting);
    assert_eq!(shown["next"]["do"], "login");
    let instruction = shown["next"]["instruction"].as_str().expect("instruction");
    assert!(instruction.contains("Press the invented key.") && !instruction.contains("browser"));
    assert!(instruction.contains("Sign in to Private Invented"), "{instruction}");
    world.write("next", "\u{1b}[31mme\u{202e}\u{7} `rm`");
    let asked = world.login(&step(&waiting), &Prompt(&world)).expect("signed in");
    let shown = json(&world.plan(Interface::Terminal, Begin::Continue).expect("asked"));
    let text = shown["next"]["questions"][0]["text"].as_str().expect("text");
    assert!(text.contains("[31mme `rm`"), "{text}");
    assert!(!text.contains(['\u{1b}', '\u{202e}', '\u{7}']), "{text}");
    assert!(matches!(asked.next, Next::Ask { .. }));
}

/// Whether a launcher succeeded, and all it printed, from a session's environment.
fn launched(world: &World, name: &str) -> (bool, String) {
    let output = Command::new(world.home.join(".local/bin").join(name)) // lint-subprocess-via-runner: ok test-only launcher to run
        .args(["check", "a b"])
        .env_clear()
        .env("HOME", &world.home)
        .env("PATH", format!("{}:{}", world.home.join("bin").display(), std::env::var("PATH").expect("PATH")))
        .envs([("ANTHROPIC_API_KEY", "x"), ("INVENTED_HOME", "/x"), ("CLAUDE_CONFIG_DIR", "/x"), ("CLAUDECODE", "1")])
        .output()
        .expect("run");
    let text = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8(text).expect("text"))
}

/// What a launcher gives its command, as the scripted `claude` prints it.
#[test]
fn the_launchers_start_the_account_and_the_installed_larch() {
    let world = set_up(Interface::Terminal);
    let plugins = world.home.join(".claude/plugins");
    let root = plugins.join("cache/larch-local/larch/9.9.9");
    let entry = |scope: &str, path: &Path| {
        format!(r#"{{"id":"larch@larch-local","scope":"{scope}","installPath":"{}"}}"#, path.display().to_string().replace('\n', "\\n"))
    };
    let list = |entries: &[String]| world.write("list.json", &format!("[{}]", entries.join(",")));
    list(&[entry("project", Path::new("/other")), entry("user", &root)]);
    let shown = "echo \"$* config=${CLAUDE_CONFIG_DIR-none} key=${ANTHROPIC_API_KEY-none} invented=${INVENTED_HOME-none} cache=$CLAUDE_CODE_PLUGIN_CACHE_DIR\"";
    world.script(
        "bin/claude",
        &format!("#!/bin/sh\n[ \"$*\" != 'plugin list --json' ] || exec cat \"$HOME/list.json\"\n{shown}\n"),
    );
    let larch = root.join("scripts/larch.sh");
    let larch = larch.strip_prefix(&world.home).expect("below").to_string_lossy();
    world.write(".claude/plugins/cache/larch-local/larch/9.9.9/.claude-plugin/plugin.json", r#"{"version":"9.9.9"}"#);
    world.script(&larch, "#!/bin/sh\necho \"$* root=$CLAUDE_PLUGIN_ROOT data=$CLAUDE_PLUGIN_DATA inside=${CLAUDECODE-none}\"\n");
    let run = |name: &str| launched(&world, name);
    let (home, cache) = (world.home.display(), plugins.display());
    for (name, config) in [
        ("claude-private", "none".to_owned()),
        ("claude-corporate", format!("{home}/.claude-corporate")),
    ] {
        let expected = format!("check a b config={config} key=none invented=none cache={cache}\n");
        assert_eq!(run(name), (true, expected));
    }
    let expected = format!(
        "accounts wizard check a b root={} data={cache}/data/larch-larch-local inside=none\n",
        root.display()
    );
    assert_eq!(run("larch-accounts"), (true, expected));
    // The first installation's recipe finds larch as the launcher does.
    let guide = include_str!("../../../docs/installation-and-setup.md");
    let recipe = guide
        .split("```bash\n")
        .find(|block| block.contains("accounts install-launcher"))
        .and_then(|block| block.split("```").next())
        .expect("the recipe");
    let lines = |text: &str| -> Vec<String> {
        text.lines().map(|line| line.trim().to_owned()).collect()
    };
    assert!(lines(recipe).join("\n").contains(&lines(INSTALLED_ROOT).join("\n")), "{recipe}");
    world.script(".local/bin/recipe", &format!("#!/bin/bash\n{recipe}"));
    let (success, text) = run("recipe");
    assert!(success && text.contains("accounts install-launcher root="), "{text}");
    let refused = |why: &str| {
        for name in ["larch-accounts", "recipe"] {
            let (success, text) = run(name);
            assert!(!success && text.contains(why), "{name}: {text}");
            assert!(!text.contains("root="), "{name}: {text}");
        }
    };
    // A release that takes its place needs no new launcher; a root elsewhere,
    // two of them or none is refused.
    let elsewhere = entry("user", Path::new("/elsewhere"));
    let missing = "larch is not installed for this user";
    for entries in [vec![elsewhere], vec![entry("user", &root), entry("user", &root)], Vec::new()] {
        list(&entries);
        refused(missing);
    }
    // So is a directory that is no release's, one behind a link, and one
    // whose manifest names another release.
    let cache = root.parent().expect("cache");
    let is_there = |name: &str| {
        list(&[entry("user", &cache.join(name))]);
    };
    fs::rename(&root, cache.join("work")).expect("renamed");
    is_there("work");
    refused(missing);
    symlink(cache.join("work"), &root).expect("link");
    is_there("9.9.9");
    refused(missing);
    fs::remove_file(&root).expect("link");
    fs::rename(cache.join("work"), cache.join("9.9.8")).expect("renamed");
    is_there("9.9.8");
    refused(missing);
    // And one whose name is no release's, or whose manifest is behind a link.
    fs::rename(cache.join("9.9.8"), cache.join("work")).expect("renamed");
    let manifest = cache.join("work/.claude-plugin");
    for name in ["1", "1..2", "01.2.3", "1.2.3.4", "1.2.3\nx", "x\n1.2.3"] {
        fs::rename(cache.join("work"), cache.join(name)).expect("renamed");
        fs::write(cache.join(name).join(".claude-plugin/plugin.json"), format!(r#"{{"version":"{}"}}"#, name.replace('\n', "\\n"))).expect("manifest");
        is_there(name);
        refused(missing);
        fs::rename(cache.join(name), cache.join("work")).expect("renamed");
    }
    fs::write(manifest.join("plugin.json"), r#"{"version":"9.9.9"}"#).expect("manifest");
    fs::rename(&manifest, cache.join("manifest")).expect("moved");
    symlink(cache.join("manifest"), &manifest).expect("link");
    fs::rename(cache.join("work"), &root).expect("renamed");
    is_there("9.9.9");
    refused(missing);
    fs::remove_file(root.join(".claude-plugin")).expect("link");
    fs::rename(cache.join("manifest"), root.join(".claude-plugin")).expect("back");
    is_there("9.9.9");
    assert!(run("larch-accounts").0);
    world.script(
        "bin/claude",
        "#!/bin/sh\n[ \"$*\" != 'plugin list --json' ] || { cat \"$HOME/list.json\"; exit 1; }\n",
    );
    refused("claude plugin list failed");
}

/// #10229: Claude Code counts the default account's settings as a project's
/// there, so nothing of an account with its own configuration starts.
#[test]
fn an_account_with_its_own_configuration_does_not_start_in_the_home_directory() {
    let world = set_up(Interface::Terminal);
    world.script("bin/claude", "#!/bin/sh\necho \"started $*\"\n");
    let linked = world.home.join("linked");
    symlink(&world.home, &linked).expect("link");
    let elsewhere = tempfile::tempdir().expect("another folder");
    let below = world.home.join("below");
    fs::create_dir_all(&below).expect("folder");
    let start = |label: &str, home: &Path, directory: &Path, arguments: &[&str]| {
        let launcher = world.home.join(format!(".local/bin/claude-{label}"));
        let output = Command::new(launcher) // lint-subprocess-via-runner: ok test-only launcher to run
            .args(arguments)
            .current_dir(directory)
            .env_clear()
            .env("HOME", home)
            .env("PATH", format!("{}:/usr/bin:/bin", world.home.join("bin").display()))
            .output()
            .expect("run");
        let said = String::from_utf8([output.stdout, output.stderr].concat()).expect("text");
        (output.status.success(), said)
    };
    let real = world.home.as_path();
    for arguments in [&[][..], &["-p", "a b"], &["plugin", "disable", "x"]] {
        let started = (true, format!("started {}\n", arguments.join(" ")));
        for (home, directory) in [(real, real), (linked.as_path(), real), (real, linked.as_path())] {
            let (success, said) = start("corporate", home, directory, arguments);
            assert!(!success && !said.contains("started"), "{said}");
            assert!(said.contains("doesn't start in your home directory"), "{said}");
            assert!(said.contains("Start it in another folder"), "{said}");
            assert_eq!(start("private", home, directory, arguments), started);
        }
        for directory in [below.as_path(), elsewhere.path()] {
            assert_eq!(start("corporate", real, directory, arguments), started);
        }
    }
}

/// An upgrade puts the refusal into what an earlier larch wrote, in place of the
/// edit made by hand until then. It needs neither the accounts nor the record.
#[test]
fn existing_launchers_get_the_refusal_and_nothing_else() {
    let world = set_up(Interface::Terminal);
    let (corporate, private) = (".local/bin/claude-corporate", ".local/bin/claude-private");
    let [set_up, default] = [corporate, private].map(|name| world.read(name));
    // The whole of what 61.3.0 wrote, with the edit made by hand. It stays as
    // it is, whatever larch writes later.
    let marked = r#"#!/bin/sh
# Written by larch. Change accounts with larch-accounts.
unset ANTHROPIC_API_KEY ANTHROPIC_AUTH_TOKEN ANTHROPIC_AWS_API_KEY ANTHROPIC_BASE_URL CLAUDE_CODE_OAUTH_REFRESH_TOKEN CLAUDE_CODE_OAUTH_TOKEN CLAUDE_CODE_USE_ANTHROPIC_AWS CLAUDE_CODE_USE_BEDROCK CLAUDE_CODE_USE_FOUNDRY CLAUDE_CODE_USE_VERTEX CLAUDE_CONFIG_DIR CODEX_ACCESS_TOKEN CODEX_API_KEY CODEX_HOME CURSOR_API_ENDPOINT CURSOR_API_KEY CURSOR_API_KEY_FILE CURSOR_AUTH_TOKEN CURSOR_AUTH_TOKEN_FILE GROK_BUILD_API_KEY LARCH_ACCOUNT LARCH_ACCOUNTS_DOCUMENT OPENAI_API_KEY OPENAI_BASE_URL
export CLAUDE_CONFIG_DIR='/u/own'
export CLAUDE_CODE_PLUGIN_CACHE_DIR="$HOME/.claude/plugins"
# Edited by hand until larch#10229 is fixed: in the home directory, the default
# account's settings would count as a project's and install larch a second time.
if [ "$(pwd -P)" = "$(cd "$HOME" && pwd -P)" ]; then
  set -- --setting-sources user "$@"
fi
exec claude "$@"
"#
        .replace("/u/own", world.home.join("own").to_str().expect("text"));
    let refresh = || refresh_launchers(&world.home);
    assert_eq!(refresh(), Vec::<String>::new());
    let at = marked.find("# Edited by hand").expect("the edit");
    let (before, rest) = marked.split_at(at);
    let last = "exec claude \"$@\"\n";
    let by_hand = rest.strip_suffix(last).expect("the last line");
    let refusal = set_up.find("if [ . -ef").expect("the refusal");
    let refusal = set_up[refusal..].strip_suffix(last).expect("the last line");
    let written = format!("{before}{refusal}{last}");
    let record = ".local/state/larch/account-launchers.json";
    let digest = |text: &str| larch_core::hex_lower(&Sha256::digest(text));
    let earlier = format!("{before}{last}");
    let recorded = world.read(record).replace(&digest(&set_up), &digest(&earlier));
    // A renamed account's launcher keeps the directory it selects.
    let renamed = ".local/bin/claude-before";
    for found in [&earlier, &marked] {
        for name in [corporate, renamed] {
            world.write(name, found);
        }
        // What is allowed of the file stays, and what isn't larch's is skipped.
        let path = |name: &str| world.home.join(name);
        fs::set_permissions(path(renamed), fs::Permissions::from_mode(0o700)).expect("mode");
        world.write(".local/bin/claude-corporate.bak", found);
        if fs::symlink_metadata(path(".local/bin/claude-link")).is_err() {
            symlink(path(".local/bin/claude-corporate.bak"), path(".local/bin/claude-link")).expect("link");
        }
        fs::rename(world.home.join(".config"), world.home.join("away")).expect("no accounts");
        fs::remove_file(world.home.join(record)).expect("no record");
        let named = ["claude-before", "claude-corporate"].map(str::to_owned);
        assert_eq!(launchers_to_refresh(&world.home), (named.to_vec(), Vec::new()));
        let notes = refresh();
        assert!(notes.len() == 2 && notes.iter().all(|note| note.contains(" was updated")), "{notes:?}");
        for name in [corporate, renamed] {
            assert_eq!(world.read(name), written);
        }
        let mode = fs::metadata(path(renamed)).expect("there").permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert_eq!(&world.read(".local/bin/claude-corporate.bak"), found);
        assert_eq!(refresh(), Vec::<String>::new());
        fs::rename(world.home.join("away"), world.home.join(".config")).expect("accounts");
        world.write(record, &recorded);
    }
    assert_eq!(world.read(private), default);
    // Any other edit stays, wherever the known one is.
    let edits = [
        format!("{before}# mine\n{last}"),
        format!("{by_hand}{before}{last}"),
        format!("{before}{last}# mine\n"),
        earlier.replacen("unset ", "unset HOME ", 1),
        format!("{earlier}{refusal}"),
    ];
    for edit in &edits {
        world.write(renamed, edit);
        let notes = refresh();
        assert!(matches!(&notes[..], [note] if note.starts_with("Warning: ~/.local/bin/claude-before ")), "{notes:?}");
        assert_eq!(&world.read(renamed), edit);
    }
    fs::remove_file(world.home.join(renamed)).expect("removed");
    fs::set_permissions(world.home.join(corporate), fs::Permissions::from_mode(0o200)).expect("mode");
    // What can't be read isn't known to be larch's.
    let notes = refresh();
    assert!(matches!(&notes[..], [note] if note.contains("claude-corporate: ") && !note.contains("delete")), "{notes:?}");
    assert_eq!(launchers_to_refresh(&world.home).1.len(), 1);
    fs::set_permissions(world.home.join(corporate), fs::Permissions::from_mode(0o755)).expect("mode");
    // The launcher is still larch's own, by the record of what it was before.
    let remove = Begin::Remove { label: "corporate".to_owned() };
    let started = world.plan(Interface::Terminal, remove).expect("started");
    world.go_on(Interface::Terminal, started, &[], &[]);
    assert_eq!(world.read(corporate), "");
}

/// A launcher names its account. An upgrade puts the name into those of an
/// earlier larch, and into no other file.
#[test]
fn an_upgrade_has_each_launcher_name_its_account() {
    let world = set_up(Interface::Terminal);
    let renew = || world.with(Interface::Terminal, |engine| engine.renew_launchers().expect("renewed"));
    assert_eq!(renew(), Vec::<String>::new());
    let record = ".local/state/larch/account-launchers.json";
    let digest = |text: &str| larch_core::hex_lower(&Sha256::digest(text));
    for label in ["corporate", "private"] {
        let name = format!(".local/bin/claude-{label}");
        let written = world.read(&name);
        let line = format!("export LARCH_ACCOUNT={label}\n");
        assert!(written.contains(&line), "{written}");
        let earlier = written.replace(&line, "");
        world.write(&name, &earlier);
        assert_eq!(renew(), Vec::<String>::new(), "it was edited");
        assert_eq!(world.read(&name), earlier);
        let recorded = world.read(record).replace(&digest(&written), &digest(&earlier));
        world.write(record, &recorded);
        assert_eq!(renew().len(), 1);
        assert_eq!(world.read(&name), written);
    }
}

/// Codex and Cursor go through what differs in them: the proof of Cursor's
/// store, their credential files and their own fields of the file.
#[test]
fn codex_and_cursor_are_set_up_for_both_accounts() {
    let world = World::new().with_codex_and_cursor();
    world.write(".claude/who", "me");
    world.write(".codex/who", "me");
    world.write(".codex/auth.json", CODEX_LOGIN);
    let both: &[&str] = &["private", "corporate"];
    let answers: &[(&str, &[&str])] = &[
        ("claude", both),
        ("codex", both),
        ("cursor", both),
        ("invented", &[]),
        ("disclose", &["here"]),
        ("place", &["private"]),
        ("repair", &["corporate/cursor"]),
    ];
    let session = Interface::Session;
    let first = world.plan(session, Begin::Continue).expect("planned");
    world.go_on(session, first, answers, &["me", "work", "work", "work"]);
    assert_eq!(world.read("logins"), "cursor\nclaude\ncodex\ncursor\n");
    let states = world.states();
    assert_eq!(states.len(), 6, "{states:?}");
    assert!(states.iter().all(|(_, _, state)| *state == "healthy"), "{states:?}");
    let file = world.read(".config/larch/larch.toml");
    for entry in [
        "codex = { home = \"~/.codex\" }",
        "codex = { home = \"~/.codex-corporate\" }",
        "cursor = { home = \"~/.cursor-private\" }",
        "cursor = { home = \"~/.cursor-corporate\" }",
    ] {
        assert!(file.contains(entry), "{file}");
    }
    assert_eq!(world.read(".codex/auth.json"), CODEX_LOGIN, "adopted in place");

    // Codex and Cursor are repaired by the same user alone.
    fs::remove_file(world.home.join(".cursor-corporate/.cursor/auth.json")).expect("ended");
    let offered = world.plan(session, Begin::Continue).expect("offered");
    let waiting = world.go_on(session, offered, answers, &[]);
    let refused = world.fail_to_sign_in(session, &waiting, "other");
    assert!(refused.notes[0].contains("another user"), "{refused:?}");
    let resumed = world.plan(session, Begin::Continue).expect("resumed");
    world.go_on(session, resumed, answers, &["work"]);
    assert_eq!(world.state_of("corporate", "cursor"), "healthy");
}

#[test]
fn an_account_needs_no_cursor() {
    let world = World::new().with_codex_and_cursor();
    world.write(".claude/who", "me");
    let answers: &[(&str, &[&str])] = &[
        ("claude", &["private", "corporate"]),
        ("codex", &[]),
        ("cursor", &["corporate"]),
        ("invented", &[]),
        ("place", &["private"]),
    ];
    let first = world.plan(Interface::Terminal, Begin::Continue).expect("planned");
    let end = world.go_on(Interface::Terminal, first, answers, &["work", "work"]);
    let states: Vec<_> = world.states().into_iter().map(|(label, vendor, _)| (label, vendor)).collect();
    let expected = [("corporate", "claude"), ("corporate", "cursor"), ("private", "claude")];
    let expected = expected.map(|(label, vendor)| (label.to_owned(), vendor));
    assert_eq!(states, expected, "{end:?}");
}

#[test]
fn a_custom_codex_directory_is_adopted() {
    let world = World::new().with_codex_and_cursor();
    world.write(".claude/who", "me");
    world.write("work/codex/who", "me");
    world.write("work/codex/auth.json", CODEX_LOGIN);
    let terminal = Interface::Terminal;
    let answers: &[(&str, &[&str])] = &[
        ("claude", &["private"]),
        ("codex", &["private"]),
        ("cursor", &[]),
        ("invented", &[]),
        ("place", &["private"]),
        ("directory", &["dir:~/work/codex"]),
    ];
    let first = world.plan(terminal, Begin::Continue).expect("planned");
    let ready = world.until(terminal, first, answers, &[], &Next::Apply);
    let cancelled = world.plan(terminal, Begin::Cancel).expect("cancelled");
    assert_eq!((ready.next, cancelled.next), (Next::Apply, Next::Nothing));

    // The same directory, given with the command, is asked about as a found
    // one, and one without a sign-in or with `..` is refused.
    let given = |path: &str| {
        let directory = ("codex".to_owned(), PathBuf::from(path));
        world.plan(terminal, Begin::Setup(vec![directory]))
    };
    for (path, why) in [
        ("~/work/../work/codex", "absolute path"),
        ("work/codex", "absolute path"),
        ("~/work", "no Codex sign-in"),
    ] {
        let refused = given(path).expect_err(path);
        assert!(refused.contains(why), "{refused}");
    }
    let first = given("~/work/codex").expect("planned");
    world.go_on(terminal, first, &answers[..5], &[]);
    assert!(world.read(".config/larch/larch.toml").contains("codex = { home = \"~/work/codex\" }"));
    assert_eq!(world.read("logins"), "");
    assert_eq!(world.state_of("private", "codex"), "healthy");
}

#[test]
fn a_directory_the_file_could_not_name_is_no_answer() {
    let world = World::new();
    world.write(".claude/who", "me");
    world.write("other/who", "me");
    let first = world.plan(Interface::Terminal, Begin::Continue).expect("planned");
    let chosen: Answers = [("claude".to_owned(), vec!["private".to_owned()])].into();
    let (id, revision) = step(&first);
    let placing = world.with(Interface::Terminal, |engine| {
        world.run(engine.confirm(&id, &revision, &chosen)).expect("chosen")
    });
    let path = world.home.join("other/../other");
    let refused = world.confirm(&placing, "place", &format!("dir:{}", path.display()));
    assert!(refused.expect_err("refused").contains("with no .. in it"));
    assert_eq!(world.read(".config/larch/larch.toml"), "");
}

fn of_corporate(begin: fn(String, String) -> Begin) -> Begin {
    begin("corporate".to_owned(), "invented".to_owned())
}

const fn replace(label: String, vendor: String) -> Begin {
    Begin::Replace { label, vendor }
}

const fn repair(label: String, vendor: String) -> Begin {
    Begin::Repair { label, vendor }
}

#[test]
fn a_replacement_signs_in_over_no_other_login() {
    let world = set_up(Interface::Terminal);
    // Someone else's directory at the first name a new login would take.
    world.write(".invented-corporate-2/who", "stranger");
    for (user, taken) in [("second", ".invented-corporate-3"), ("third", ".invented-corporate-4")] {
        let started = world.plan(Interface::Terminal, of_corporate(replace)).expect("started");
        world.go_on(Interface::Terminal, started, &[], &[user]);
        assert_eq!(world.read(&format!("{taken}/who")), user);
    }
    for (kept, user) in [("", "work"), ("-2", "stranger"), ("-3", "second")] {
        assert_eq!(world.read(&format!(".invented-corporate{kept}/who")), user);
    }
    // One that was free when it was chosen and isn't when the login starts.
    let started = world.plan(Interface::Terminal, of_corporate(replace)).expect("started");
    let waiting = world.go_on(Interface::Terminal, started, &[], &[]);
    world.write(".invented-corporate-5/who", "stranger");
    let refused = world.login(&step(&waiting), &Prompt(&world)).expect_err("taken");
    assert!(refused.contains("holds something now"), "{refused}");
    // Nor is one free again after a login that never began there, or one that
    // was put in the place of the operation's own.
    world.plan(Interface::Terminal, Begin::Cancel).expect("cancelled");
    let started = world.plan(Interface::Terminal, of_corporate(replace)).expect("started");
    let waiting = world.go_on(Interface::Terminal, started, &[], &[]);
    let own = world.home.join(".invented-corporate-6");
    fs::create_dir(&own).expect("directory");
    fs::set_permissions(&own, fs::Permissions::from_mode(0o777)).expect("mode");
    let failed = world.login(&step(&waiting), &Prompt(&world)).expect("reported");
    assert!(failed.notes[0].contains("no one else may write to it"), "{failed:?}");
    assert_eq!(failed.signed_in, Some(false));
    fs::set_permissions(&own, fs::Permissions::from_mode(0o700)).expect("mode");
    world.write(".invented-corporate-6/who", "stranger");
    let refused = world.login(&step(&failed), &Prompt(&world)).expect_err("another's");
    assert!(refused.contains("holds something now"), "{refused}");
    fs::remove_file(own.join("who")).expect("free");
    world.write("next", "");
    let failed = world.login(&step(&failed), &Prompt(&world)).expect("no one signed in");
    assert_eq!(failed.signed_in, Some(false), "{failed:?}");
    fs::rename(&own, world.home.join("moved")).expect("moved");
    world.write(".invented-corporate-6/who", "stranger");
    let refused = world.login(&step(&failed), &Prompt(&world)).expect_err("another one");
    assert!(refused.contains("holds something now"), "{refused}");
    fs::remove_dir_all(&own).expect("removed");
    fs::rename(world.home.join("moved"), &own).expect("back");
    // It was left empty, so what is there since is someone else's.
    world.write(".invented-corporate-6/who", "stranger");
    let refused = world.login(&step(&failed), &Prompt(&world)).expect_err("a stranger's");
    assert!(refused.contains("holds something now"), "{refused}");
    assert_eq!(world.read(".invented-corporate-6/who"), "stranger");
    fs::remove_file(own.join("who")).expect("free");
    let signed_in = world.sign_in(&failed, "fourth");
    assert_eq!(signed_in.signed_in, Some(true), "{signed_in:?}");
}

/// An audit's reviewer starts while a replacement asks who is signed in.
#[test]
fn work_that_begins_during_the_last_look_stops_the_change() {
    let world = set_up(Interface::Terminal);
    let file = ".config/larch/larch.toml";
    let before = (world.read(file), world.read(EVIDENCE));
    let command = INVENTED.replace("whoami)", "whoami)\n    touch \"$HOME/works\"");
    world.vendor("invented", &command);
    let started = world.plan(Interface::Terminal, of_corporate(replace)).expect("started");
    world.until(Interface::Terminal, started, &[], &["new"], &Next::Apply);
    fs::remove_file(world.home.join("works")).expect("looked at before");
    let refused = world.with(Interface::Terminal, |engine| {
        let works = |_: &str| Ok(world.home.join("works").exists().then(|| "a reviewer works".to_owned()));
        let engine = SetupEngine { in_use: &works, ..*engine };
        world.run(engine.plan(Begin::Continue)).expect_err("in use")
    });
    assert!(world.home.join("works").exists());
    assert_eq!(refused, "a reviewer works");
    assert_eq!((world.read(file), world.read(EVIDENCE)), before);
}

/// Labels that read like the answers beside them.
#[test]
fn no_label_is_taken_for_another_answer() {
    let world = World::new();
    let labels = ["again", "cancel", "leave", "more"];
    let entries = labels.map(|label| format!("[accounts.{label}]\nclaude = \"~/.claude-{label}\"\n"));
    world.write(".config/larch/larch.toml", &entries.concat());
    for (label, other) in [("again", "cancel"), ("cancel", "leave"), ("leave", "more"), ("more", "again")] {
        world.write(".claude/who", "me");
        let first = world.plan(Interface::Terminal, Begin::Setup(Vec::new())).expect("planned");
        let (id, revision) = step(&first);
        let mut placing = world.with(Interface::Terminal, |engine| {
            let Next::Ask { questions } = &first.next else { panic!("{first:?}") };
            let chosen: Answers = questions
                .iter()
                .filter(|question| question.id.starts_with("claude"))
                .map(|question| {
                    let offered = question.choices.iter().map(|choice| choice.answer.clone());
                    (question.id.clone(), offered.filter(|answer| labels.contains(&answer.as_str())).collect())
                })
                .collect();
            world.run(engine.confirm(&id, &revision, &chosen)).expect("chosen")
        });
        let offers = |report: &SetupReport| match &report.next {
            Next::Ask { questions } => questions[0].choices.iter().any(|choice| choice.answer == label),
            _ => panic!("{report:?}"),
        };
        while !offers(&placing) {
            placing = world.confirm(&placing, "place", ":more").expect("more");
        }
        // The answer counts for who is there, as every label's does.
        world.write(".claude/who", other);
        let anew = world.confirm(&placing, "place", label).expect("asked anew");
        assert!(anew.notes[0].contains("changed after it was read"), "{label}: {anew:?}");
        let mut placing = anew;
        while !offers(&placing) {
            placing = world.confirm(&placing, "place", ":more").expect("more");
        }
        world.confirm(&placing, "place", label).expect("placed");
        let state: serde_json::Value =
            serde_json::from_str(&world.read(".local/state/larch/account-setup.json")).expect("state");
        assert_eq!(state["found"][0]["label"], label);
        world.plan(Interface::Terminal, Begin::Cancel).expect("cancelled");
    }
}

/// Another user in an account's directory is no login of it, also when the
/// operator names that directory.
#[test]
fn an_account_keeps_its_user_whatever_directory_is_named() {
    let world = set_up(Interface::Terminal);
    let before = (world.read(".config/larch/larch.toml"), world.read(EVIDENCE));
    world.write(".invented-corporate/who", "someone else");
    let first = world.plan(Interface::Terminal, Begin::Setup(Vec::new())).expect("planned");
    let (id, revision) = step(&first);
    let looking = world.with(Interface::Terminal, |engine| {
        let both = vec!["private".to_owned(), "corporate".to_owned()];
        let chosen: Answers = [("claude".to_owned(), both.clone()), ("invented".to_owned(), both)].into();
        world.run(engine.confirm(&id, &revision, &chosen)).expect("chosen")
    });
    let directory = format!("dir:{}", world.home.join(".invented-corporate").display());
    let placing = world.confirm(&looking, "directory", &directory).expect("named");
    let refused = world.confirm(&placing, "place", "corporate").expect_err("another user");
    assert!(refused.contains("another user or workspace than the account's"), "{refused}");
    assert_eq!((world.read(".config/larch/larch.toml"), world.read(EVIDENCE)), before);
}

/// The same command goes on with a setup, also with its directories.
#[test]
fn a_setup_with_a_directory_goes_on_by_the_same_command() {
    let world = World::new();
    world.write("elsewhere/who", "me");
    let begin = || Begin::Setup(vec![("claude".to_owned(), world.home.join("elsewhere"))]);
    let terminal = Interface::Terminal;
    let first = world.plan(terminal, begin()).expect("planned");
    let answers: &[(&str, &[&str])] = &[
        ("claude", &["private", "corporate"]),
        ("invented", &["private"]),
        ("place", &["private"]),
    ];
    let waiting = world.go_on(terminal, first, answers, &[]);
    let again = world.plan(terminal, begin()).expect("before a login");
    assert_eq!((&again.operation, &again.next), (&waiting.operation, &waiting.next));
    let asked = world.sign_in(&again, "other");
    let again = world.plan(terminal, begin()).expect("after a login");
    assert_eq!((again.operation, again.next), (asked.operation, asked.next));
    let other = Begin::Setup(vec![("claude".to_owned(), world.home.join("other"))]);
    let refused = world.plan(terminal, other).expect_err("another directory");
    assert!(refused.contains("another account operation is under way"), "{refused}");
}

/// A check that began before a repair marked the login sees who signed in.
#[test]
fn a_check_judges_by_what_is_recorded_after_its_look() {
    let world = unconfirmed_account();
    // The command stands for a repair that marks and signs in meanwhile.
    let marks = format!("mv \"$HOME/marked\" \"$HOME/{EVIDENCE}\"; echo new > \"$INVENTED_HOME/who\"");
    let command = format!("whoami)\n    [ ! -e \"$HOME/marked\" ] || {{ {marks}; }}");
    world.vendor("invented", &INVENTED.replace("whoami)", &command));
    // The first run of a new command may outlast an inspection.
    let first = (0..20)
        .map(|_| world.state_of("work", "invented"))
        .find(|state| *state != "unavailable");
    assert_eq!(first, Some("healthy"));
    world.write("marked", r#"{"schema":1,"accounts":{"work":{"invented":"unconfirmed"}}}"#);
    fs::set_permissions(world.home.join("marked"), fs::Permissions::from_mode(0o600)).expect("mode");
    assert_eq!(world.state_of("work", "invented"), "unconfirmed");
}

#[test]
fn only_the_account_that_was_asked_about_is_removed_or_replaced() {
    let file = ".config/larch/larch.toml";
    let world = set_up(Interface::Terminal);
    let terminal = Interface::Terminal;
    let remove = || Begin::Remove {
        label: "corporate".to_owned(),
    };
    let before = world.read(file);
    for (begin, users) in [(remove(), &[][..]), (of_corporate(replace), &["new"])] {
        let started = world.plan(terminal, begin).expect("started");
        let ready = world.until(terminal, started, &[], users, &Next::Apply);
        assert_eq!(ready.next, Next::Apply);
        let other = before.replace("~/.claude-corporate", "~/.claude-other");
        world.write(file, &other);
        let refused = world.plan(terminal, Begin::Continue).expect_err("another entry");
        assert!(refused.contains("was changed after you were asked"), "{refused}");
        assert_eq!(world.read(file), other);
        world.write(file, &before);
    }
    // Someone else took the entry out, or gave it another name.
    for other in [
        before.split("[accounts.corporate]").next().expect("the rest").to_owned(),
        before.replace("accounts.corporate", "accounts.renamed"),
    ] {
        let evidence = world.read(EVIDENCE);
        let started = world.plan(terminal, remove()).expect("started");
        let ready = world.until(terminal, started, &[], &[], &Next::Apply);
        assert_eq!(ready.next, Next::Apply);
        world.write(file, &other);
        let refused = world.plan(terminal, Begin::Continue).expect_err("no such entry");
        assert!(refused.contains("was changed after you were asked"), "{refused}");
        assert_eq!((world.read(file), world.read(EVIDENCE)), (other, evidence));
        assert!(world.home.join(".local/bin/claude-corporate").exists());
        world.write(file, &before);
    }
    // A change of another setting stops nothing.
    let started = world.plan(terminal, remove()).expect("started");
    let ready = world.until(terminal, started, &[], &[], &Next::Apply);
    assert_eq!(ready.next, Next::Apply);
    world.write(file, &format!("# more\n{before}"));
    world.plan(terminal, Begin::Continue).expect("removed");
    let after = world.read(file);
    assert!(after.starts_with("# more\n") && !after.contains("corporate"), "{after}");
    assert!(after.contains("private"), "{after}");
}

#[test]
fn a_question_is_about_who_is_there_now() {
    let world = World::new();
    let waiting = at_a_login(&world);
    let who = ".invented-private/who";
    let asked = world.sign_in(&waiting, "first");
    // Another user before the question is shown.
    world.write(who, "other");
    let back = world.plan(Interface::Terminal, Begin::Continue).expect("planned");
    assert!(back.notes[0].contains("changed after it was read"), "{back:?}");
    assert!(matches!(back.next, Next::Login { .. }), "{back:?}");
    assert!(world.confirm(&asked, "identity", "yes").is_err(), "the earlier question");
    // Another user between the question and its answer.
    let asked = world.sign_in(&back, "first");
    assert!(matches!(asked.next, Next::Ask { .. }), "{asked:?}");
    world.write(who, "other");
    let back = world.confirm(&asked, "identity", "yes").expect("looked at");
    assert!(matches!(back.next, Next::Login { .. }), "{back:?}");
    // One that can't be read is asked about when it can.
    let asked = world.sign_in(&back, "first");
    let (operation, revision) = step(&asked);
    let yes = Answers::from([("identity".to_owned(), vec!["yes".to_owned()])]);
    let refused = world
        .unanswered(async |engine| engine.confirm(&operation, &revision, &yes).await)
        .expect_err("unread");
    assert!(refused.contains("can't tell now who is signed in"), "{refused}");
    let unread = world.unanswered(async |engine| engine.plan(Begin::Continue).await).expect("planned");
    assert_eq!((unread.next, unread.revision), (Next::Nothing, asked.revision.clone()));
    let ready = world.confirm(&asked, "identity", "yes").expect("confirmed");

    // Nor does an inspection that fails once lose what was confirmed.
    assert_eq!(ready.next, Next::Apply);
    let unread = world.unanswered(async |engine| engine.plan(Begin::Continue).await).expect("planned");
    assert_eq!((unread.next, unread.revision), (Next::Nothing, ready.revision));
    assert_eq!(world.read(".config/larch/larch.toml"), "");
    world.plan(Interface::Terminal, Begin::Continue).expect("applied");
    assert_eq!(world.states().len(), 2);
    assert_eq!(world.read("logins"), "invented\n".repeat(3));
}

const EVIDENCE: &str = ".local/state/larch/accounts.json";

/// What a run under the account finds of its invented login.
fn admission(world: &World) -> AccountReport {
    world.with(Interface::Terminal, |engine| {
        let variable = |name: &str| match name {
            "LARCH_ACCOUNT" => Some("work".into()),
            name => (engine.variable)(name),
        };
        let decision = decide(AccountContext {
            vendors: engine.vendors,
            user_home: &world.home,
            variable: &variable,
        })
        .expect("a decision");
        let who = world.read(".invented-work/who");
        let evidence = world.home.join(EVIDENCE);
        let mut reports = world
            .run(inspect_vendors(&[&Invented], &decision, &evidence, 0, &|_| {
                let who = who.clone();
                Box::pin(async move { Some(who) })
            }))
            .expect("inspected");
        reports.remove(0)
    })
}

/// An account the operator wrote into the file, whose login `me` no one has
/// confirmed.
fn unconfirmed_account() -> World {
    let world = World::new();
    world.write(
        ".config/larch/larch.toml",
        "[accounts.work]\ntype = \"corporate\"\nclaude = \"~/.claude\"\ninvented = { home = \"~/.invented-work\" }\n",
    );
    world.write(".claude/who", "me");
    world.write(".invented-work/who", "me");
    world.write(".invented-work/login", "login");
    world
}

/// Looks at the account while its login waits for the operator.
struct Looks<'a>(&'a World, Mutex<Vec<&'static str>>);

impl OperatorPort for Looks<'_> {
    fn act(&self, _: &OperatorAction, _: &LoginRecord) -> Result<Box<dyn ActionUnderWay>, LoginFailure> {
        // No time passes for this look, but again for the login after it.
        let asks = self.0.home.join("asks");
        fs::remove_file(&asks).expect("a login that asks");
        std::thread::scope(|scope| {
            let states = scope.spawn(|| [admission(self.0).health.as_str(), self.0.state_of("work", "invented")]);
            self.1.lock().expect("seen").extend(states.join().expect("looked"));
        });
        fs::write(asks, "").expect("asks");
        Ok(self.0.act())
    }
}

#[test]
fn a_login_no_one_confirmed_is_refused_until_someone_does() {
    let begin = || repair("work".to_owned(), "invented".to_owned());
    let terminal = Interface::Terminal;
    let unconfirmed = |world: &World| {
        for _ in 0..2 {
            let report = admission(world);
            assert_eq!(report.health.as_str(), "unconfirmed");
            assert!(!report.is_usable());
        }
        assert_eq!(world.state_of("work", "invented"), "unconfirmed");
    };
    let world = unconfirmed_account();
    let planned = world.plan(terminal, begin()).expect("planned");
    let Next::Ask { questions } = &planned.next else {
        panic!("{planned:?}");
    };
    let told = "in the account's own directory: work Invented. That replaces the sign-in there at once";
    assert!(questions[0].text.contains(told), "{questions:?}");
    let waiting = world.go_on(terminal, planned, &[], &[]);
    assert_eq!(world.read(EVIDENCE), "", "nothing was touched so far");
    // An inspection that runs meanwhile, when the earlier user is there yet.
    world.write("next", "other");
    let looks = Looks(&world, Mutex::default());
    let asked = world.login(&step(&waiting), &looks).expect("signed in");
    assert_eq!(*looks.1.lock().expect("seen"), ["unconfirmed", "unconfirmed"]);
    // Abandoned at the question, then cancelled there.
    unconfirmed(&world);
    world.confirm(&asked, "identity", "cancel").expect("cancelled");
    unconfirmed(&world);
    // The mark is no identity: a repair takes whom the operator confirms.
    let planned = world.plan(terminal, begin()).expect("planned");
    world.go_on(terminal, planned, &[], &["other"]);
    assert!(admission(&world).is_usable());
    assert!(!world.read(EVIDENCE).contains("unconfirmed"));

    // A login that was interrupted before it ended.
    let world = unconfirmed_account();
    let planned = world.plan(terminal, begin()).expect("planned");
    let waiting = world.go_on(terminal, planned, &[], &[]);
    world.write("next", "");
    let failed = world.login(&step(&waiting), &Prompt(&world)).expect("reported");
    assert!(matches!(failed.next, Next::Login { .. }), "{failed:?}");
    unconfirmed(&world);
    // Setup asks for it anew too, in place of keeping it.
    world.plan(terminal, Begin::Cancel).expect("cancelled");
    let first = world.plan(terminal, Begin::Setup(Vec::new())).expect("planned");
    let answers: &[(&str, &[&str])] = &[("claude", &["work"]), ("invented", &["work"])];
    let waiting = world.go_on(terminal, first, answers, &[]);
    assert!(matches!(waiting.next, Next::Login { .. }), "{waiting:?}");
}

#[test]
fn a_repair_as_someone_else_leaves_the_account_refused() {
    let world = unconfirmed_account();
    assert!(admission(&world).is_usable(), "the first look keeps the identity");
    let begin = repair("work".to_owned(), "invented".to_owned());
    let planned = world.plan(Interface::Terminal, begin).expect("planned");
    let waiting = world.go_on(Interface::Terminal, planned, &[], &[]);
    let refused = world.fail_to_sign_in(Interface::Terminal, &waiting, "other");
    assert!(refused.notes[0].contains("another user"), "{refused:?}");
    world.plan(Interface::Terminal, Begin::Cancel).expect("cancelled");
    for _ in 0..2 {
        assert_eq!(admission(&world).health.as_str(), "identity-mismatch");
    }
    assert_eq!(world.state_of("work", "invented"), "identity-mismatch");
}

#[test]
fn no_login_starts_in_a_directory_no_launch_would_use() {
    let world = unconfirmed_account().with_codex_and_cursor();
    let begin = |label: &str, vendor: &str| repair(label.to_owned(), vendor.to_owned());
    let refused = |begin: Begin, why: &str| {
        let planned = world.plan(Interface::Terminal, begin).expect("planned");
        let waiting = world.go_on(Interface::Terminal, planned, &[], &[]);
        let refused = world.login(&step(&waiting), &Prompt(&world)).expect("reported");
        assert!(refused.notes[0].contains(why), "{refused:?}");
        assert_eq!(world.read("logins"), "", "the vendor was started");
        world.plan(Interface::Terminal, Begin::Cancel).expect("cancelled");
    };
    // The login is a link to a file elsewhere.
    let login = world.home.join(".invented-work/login");
    fs::rename(&login, world.home.join("elsewhere")).expect("moved");
    symlink(world.home.join("elsewhere"), &login).expect("link");
    refused(begin("work", "invented"), "a link to one outside its directory");
    assert_eq!(world.state_of("work", "invented"), "unsupported");
    fs::remove_file(&login).expect("link");
    // The login is the ordinary one by another name.
    world.write(".cursor/auth.json", "{}");
    fs::create_dir_all(world.home.join("linked/.cursor")).expect("directory");
    fs::hard_link(world.home.join(".cursor/auth.json"), world.home.join("linked/.cursor/auth.json")).expect("link");
    let accounts = world.read(".config/larch/larch.toml");
    let linked = "[accounts.work]\nclaude = \"~/.claude\"\ncursor = { home = \"~/linked\" }\n";
    world.write(".config/larch/larch.toml", linked);
    refused(begin("work", "cursor"), "a link to one outside its directory");
    world.write(".config/larch/larch.toml", &accounts);
    // Others may write to the directory.
    let directory = login.parent().expect("directory");
    let mode = |mode| fs::set_permissions(directory, fs::Permissions::from_mode(mode)).expect("mode");
    mode(0o777);
    refused(begin("work", "invented"), "no one else may write to it");
    mode(0o700);
    // The operator's own home, by another name.
    symlink(&world.home, world.home.join("me")).expect("link");
    world.write(
        ".config/larch/larch.toml",
        "[accounts.work]\nclaude = \"~/.claude\"\ncursor = { home = \"~/me\" }\n",
    );
    refused(begin("work", "cursor"), "is your own home");
    // Settings that sign in by something else, which no launch would take.
    world.write(".claude/settings.json", r#"{"apiKeyHelper":"key.sh"}"#);
    assert_eq!(world.state_of("work", "claude"), "unsupported");
    refused(begin("work", "claude"), "apiKeyHelper");
    // Nothing was touched, so nothing is in doubt.
    assert!(!world.read(EVIDENCE).contains("unconfirmed"));
}

#[test]
fn a_login_past_its_end_is_not_adopted() {
    let world = World::new();
    world.write(".claude/who", "me");
    world.write(".claude/expires", "2020-01-01T00:00:00Z");
    let answers: &[(&str, &[&str])] = &[("claude", &["private"]), ("invented", &[])];
    let first = world.plan(Interface::Terminal, Begin::Continue).expect("planned");
    let waiting = world.go_on(Interface::Terminal, first, answers, &[]);
    assert!(matches!(waiting.next, Next::Login { .. }), "{waiting:?}");
}

#[test]
fn one_user_is_enrolled_under_one_account() {
    let world = World::new();
    world.write(".claude/who", "me");
    world.write(".claude-corporate/who", "me");
    let first = world.plan(Interface::Terminal, Begin::Continue).expect("planned");
    let (id, revision) = step(&first);
    let both = vec!["private".to_owned(), "corporate".to_owned()];
    let placing = world.with(Interface::Terminal, |engine| {
        let chosen: Answers = [("claude".to_owned(), both)].into();
        world.run(engine.confirm(&id, &revision, &chosen)).expect("chosen")
    });
    let placing = world.confirm(&placing, "place", "private").expect("placed");
    let refused = world.confirm(&placing, "place", "corporate").expect_err("the same user");
    assert!(refused.contains("the private account already has this sign-in"), "{refused}");
    world.plan(Interface::Terminal, Begin::Cancel).expect("cancelled");

    // Another command confirms the same user for its account just before the
    // files are changed.
    let entry = "[accounts.other]\nclaude = \"~/.claude-other\"\n";
    world.write(".config/larch/larch.toml", entry);
    let first = world.plan(Interface::Terminal, Begin::Setup(Vec::new())).expect("planned");
    let answers: &[(&str, &[&str])] =
        &[("claude", &["private"]), ("invented", &[]), ("place", &["private"])];
    world.until(Interface::Terminal, first, answers, &[], &Next::Apply);
    let state: serde_json::Value =
        serde_json::from_str(&world.read(".local/state/larch/account-setup.json")).expect("state");
    let evidence = state["logins"][0]["state"]["evidence"].as_str().expect("evidence");
    let kept = format!(r#"{{"schema":1,"accounts":{{"other":{{"claude":"{evidence}"}}}}}}"#);
    world.write(EVIDENCE, &kept);
    fs::set_permissions(world.home.join(EVIDENCE), fs::Permissions::from_mode(0o600)).expect("mode");
    let refused = world.plan(Interface::Terminal, Begin::Continue).expect_err("the same user");
    assert!(refused.contains("the other account already has this sign-in"), "{refused}");
    assert_eq!(world.read(".config/larch/larch.toml"), entry);
    assert_eq!(world.read(EVIDENCE), kept);

    // What is left of an account the file no longer has stops nothing.
    world.plan(Interface::Terminal, Begin::Cancel).expect("cancelled");
    world.write(".config/larch/larch.toml", "");
    let first = world.plan(Interface::Terminal, Begin::Continue).expect("planned");
    world.go_on(Interface::Terminal, first, answers, &[]);
    assert_eq!(world.state_of("private", "claude"), "healthy");
    assert!(!world.read(EVIDENCE).contains("other"));
}

#[test]
fn a_cancellation_ends_the_login_under_way_first() {
    let world = World::new();
    let waiting = at_a_login(&world);
    world.write("waits", "");
    let started = Instant::now();
    std::thread::scope(|scope| {
        let login = scope.spawn(|| world.login(&step(&waiting), &Prompt(&world)));
        while world.read("logins").is_empty() {
            assert!(started.elapsed() < Duration::from_secs(20), "no login");
            std::thread::sleep(Duration::from_millis(50));
        }
        // The operator's file may be broken by then.
        world.write(".config/larch/larch.toml", "[accounts");
        let cancelled = world.plan(Interface::Session, Begin::Cancel).expect("cancelled");
        world.write(".config/larch/larch.toml", "");
        assert_eq!(cancelled.next, Next::Nothing);
        // Its command and its files are gone by now.
        assert!(!world.home.join(".local/state/larch/account-login").exists());
        let ended = login.join().expect("joined");
        let why = ended.map_or_else(|why| why, |report| report.notes[0].clone());
        assert!(why.contains("the sign-in was cancelled"), "{why}");
    });
    assert!(started.elapsed() < Duration::from_secs(50), "it waited for the login's own end");
}
