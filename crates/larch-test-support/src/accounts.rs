//! A vendor of tests alone, for the shared account procedures, and the Claude
//! transcripts of an operator's accounts.

use larch_core::accounts::{
    AccountIdentity, AccountInspection, AccountReading, AccountRole, AccountRoute, AccountVendor,
    Operator,
    signin::{OperatorAction, SignIn, SignInEvent, SignInFault, SignInSession},
};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

/// A vendor larch doesn't ship, registered through the ordinary interface.
#[derive(Clone, Copy, Debug)]
pub struct Invented;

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
    fn managed_environment(&self, home: &Path, _: Operator<'_>) -> Vec<(&'static str, OsString)> {
        vec![("INVENTED_HOME", home.as_os_str().to_owned())]
    }
    fn inspection(&self) -> AccountInspection {
        AccountInspection {
            arguments: vec!["whoami"],
            stdin: "",
            stdin_hold: None,
            // It only ends a test that hangs: a busy machine took over five
            // seconds to answer. A test of a command that doesn't answer moves
            // the clock past it, by `run_to_limit`.
            timeout: Duration::from_mins(10),
        }
    }
    fn sign_in(&self) -> SignIn {
        SignIn {
            arguments: vec!["enter"],
            environment: Vec::new(),
            browser_variable: None,
            instruction: Some(INSTRUCTION),
            session: Box::new(InventedSignIn(false)),
        }
    }
    fn read_inspection(&self, stdout: &str) -> AccountReading {
        if stdout.is_empty() {
            return AccountReading::signed_out();
        }
        AccountReading {
            signed_in: Some(true),
            route: AccountRoute::Login,
            identity: Some(AccountIdentity {
                user: stdout.to_owned(),
                workspace: None,
                shown: None,
            }),
            login_expires_at: None,
        }
    }
}

const INSTRUCTION: &str = "Press the invented key.";

/// The invented vendor's login: no browser, one instruction, and a word of its
/// own when it is complete.
#[derive(Debug)]
struct InventedSignIn(bool);

impl SignInSession for InventedSignIn {
    fn line(&mut self, line: &str) -> Result<Vec<SignInEvent>, SignInFault> {
        match (line, self.0) {
            ("press", false) => {
                self.0 = true;
                Ok(vec![SignInEvent::Ask(OperatorAction::Instruction(
                    INSTRUCTION,
                ))])
            }
            ("welcome", true) => Ok(vec![SignInEvent::Completed]),
            ("welcome", false) => Err(SignInFault::Mismatched),
            _ => Ok(Vec::new()),
        }
    }

    fn ended(&mut self, _success: bool) -> Result<(), SignInFault> {
        Err(SignInFault::Incomplete)
    }
}

/// A repository and the transcripts of its Claude sessions, for a command
/// that reads those of one configuration directory.
pub struct ClaudeProject {
    home: PathBuf,
    pub repository: PathBuf,
}

impl ClaudeProject {
    /// `root`, which becomes a repository, with an operator's home in it.
    ///
    /// # Panics
    /// When it can't be made.
    #[must_use]
    pub fn at(root: &Path) -> Self {
        let repository = fs::canonicalize(root).expect("a root");
        let made = Command::new("git") // lint-subprocess-via-runner: ok test-only repository
            .args(["init", "-q", "-b", "main"])
            .current_dir(&repository)
            .status();
        assert!(made.expect("git").success(), "git init");
        Self {
            home: repository.join("operator-home"),
            repository,
        }
    }

    /// The project's directory under the configuration directory
    /// `configuration` of the home, with a transcript `session`.
    ///
    /// # Panics
    /// When it can't be written.
    #[must_use]
    pub fn transcript(&self, configuration: &str, session: &str, text: &str) -> PathBuf {
        let dashed = self.repository.to_string_lossy().replace('/', "-");
        let project = self.home.join(configuration).join("projects").join(dashed);
        fs::create_dir_all(&project).expect("project");
        let path = project.join(format!("{session}.jsonl"));
        fs::write(&path, text).expect("transcript");
        path
    }

    /// A session's snapshot of `transcript`, as larch writes one.
    ///
    /// # Panics
    /// When it can't be written.
    #[must_use]
    pub fn snapshot(&self, transcript: &Path) -> PathBuf {
        let path = self.repository.join("claude-source.env");
        let uuid = transcript.file_stem().expect("a name").to_string_lossy();
        let text = format!(
            "TRANSCRIPT_PATH={}\nSESSION_DIR={}\nSESSION_UUID={uuid}\n",
            transcript.display(),
            transcript.with_extension("").display()
        );
        fs::write(&path, text).expect("snapshot");
        path
    }

    /// Two configured accounts, `one` and `two`, of the directories of those
    /// names.
    ///
    /// # Panics
    /// When they can't be written.
    pub fn two_accounts(&self) {
        let configuration = self.home.join(".config/larch");
        fs::create_dir_all(&configuration).expect("configuration");
        fs::write(
            configuration.join("larch.toml"),
            "[accounts.one]\ntype = \"private\"\nclaude = \"~/one\"\n[accounts.two]\ntype = \"private\"\nclaude = \"~/two\"\n",
        )
        .expect("accounts");
    }

    /// What a command of an operator's terminal under `account` is given; an
    /// empty value is an unset one.
    #[must_use]
    pub fn environment(&self, account: &str) -> [(&'static str, OsString); 6] {
        [
            ("HOME", self.home.clone().into_os_string()),
            ("LARCH_ACCOUNT", account.into()),
            ("CLAUDECODE", OsString::new()),
            ("CLAUDE_CONFIG_DIR", OsString::new()),
            ("CLAUDE_CODE_SESSION_ID", OsString::new()),
            ("LARCH_CLAUDE_SESSION_ID", OsString::new()),
        ]
    }
}
