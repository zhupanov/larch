//! The fake panel (#9210 rule 3): `codex`, `cursor` and `claude` programs
//! first on the run's `PATH`, no real one reachable, each driven by the
//! scenario's script. Each records its calls in `panel/calls` and reads its
//! mode from `panel/<program>.mode`; its models are the shipped
//! `reviewers.tsv` pins, and it reports "logged in" unless its mode is
//! `logged-out`.
use crate::{external_agent::platform_name, implement_epic_commands::bindings};
use larch_adapters::{
    NoopProcessObserver, PanelProbeContext, TemporaryRoot, TokioProcessRunner, probe_panel,
    runtime::{Cancellation, LarchRuntime},
    vendor_reviewers::CheckReviewersContext,
};
use larch_core::{
    CheckReviewersConfig, ChildEnvironment, ExternalProcessRunner, ProcessCancellation,
    ProcessFuture, ProcessRequest,
    implement_epic::{
        panel_pins::{Cli, PanelPins, ReviewerProbe},
        settings::probe_limits,
    },
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fmt::Write as _,
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    sync::Arc,
};

/// A credential no secret rule matches, so Cursor's preflight needs no keychain.
const CURSOR_KEY: &str = "fixture-cursor-credential";

/// The directories no real CLI may be found in: the rest of the fake `PATH`.
const SYSTEM_PATH: [&str; 2] = ["/usr/bin", "/bin"];

/// The programs, their probe branches and the line each answers.
const PROGRAMS: [(&str, &str); 3] = [
    ("codex", "login status"),
    ("cursor", "agent status"),
    ("claude", "auth status"),
];

/// A program's mode, set by the scenario.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    LoggedIn,
    LoggedOut,
}

/// The fake panel under `root`: `bin` on `PATH`, `panel` for its script and
/// calls, `home` and `tmp` for the probe.
pub struct FakePanel {
    root: PathBuf,
}

impl FakePanel {
    /// Every program installed and logged in.
    pub fn new(root: &Path) -> Self {
        let panel = Self {
            root: root.to_path_buf(),
        };
        for dir in ["bin", "panel", "home", "tmp"] {
            fs::create_dir_all(panel.root.join(dir)).expect("panel dir");
        }
        for name in SYSTEM_PATH {
            for (program, _) in PROGRAMS {
                assert!(
                    !Path::new(name).join(program).exists(),
                    "a real {program} is reachable in {name}"
                );
            }
        }
        for (program, status) in PROGRAMS {
            panel.write_program(program, status);
        }
        panel
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// The fake `PATH`: the programs, then the system's tools.
    pub fn path(&self) -> String {
        std::iter::once(self.dir("bin").display().to_string())
            .chain(SYSTEM_PATH.iter().map(|dir| (*dir).to_owned()))
            .collect::<Vec<_>>()
            .join(":")
    }

    /// Set `program`'s mode.
    pub fn set(&self, program: &str, mode: Mode) {
        let text = match mode {
            Mode::LoggedIn => "logged-in\n",
            Mode::LoggedOut => "logged-out\n",
        };
        fs::write(self.dir("panel").join(format!("{program}.mode")), text).expect("mode");
    }

    /// Every call made, one `<program> <arguments>` line each.
    pub fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.dir("panel").join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The models `program` lists: the shipped pins for its CLIs.
    fn models(program: &str) -> Vec<String> {
        let pins = PanelPins::shipped().expect("shipped pins");
        let mut models: Vec<String> = Cli::ALL
            .into_iter()
            .filter(|cli| cli.binary() == program)
            .flat_map(|cli| pins.models(cli))
            .collect();
        models.dedup();
        models
    }

    fn write_program(&self, program: &str, status: &str) {
        let panel = self.dir("panel").display().to_string();
        let models = Self::models(program);
        let (logged_in, logged_out, listing) = match program {
            "codex" => (
                "echo 'Logged in using ChatGPT'".to_owned(),
                "echo 'Not logged in'; exit 1".to_owned(),
                Some((
                    "debug models",
                    format!(
                        "echo '{{\"models\":[{}]}}'",
                        models
                            .iter()
                            .map(|model| format!("{{\"slug\":\"{model}\"}}"))
                            .collect::<Vec<_>>()
                            .join(",")
                    ),
                )),
            ),
            "cursor" => (
                "echo 'Logged in as fixture'".to_owned(),
                "echo 'Not logged in'; exit 1".to_owned(),
                Some((
                    "agent models",
                    format!(
                        "printf 'Available models\\n\\n{}'",
                        models.iter().fold(String::new(), |mut text, model| {
                            let _ = write!(text, "{model} - {model}\\n");
                            text
                        })
                    ),
                )),
            ),
            _ => (
                r#"echo '{"loggedIn": true, "authMethod": "claude.ai"}'"#.to_owned(),
                r#"echo '{"loggedIn": false}'; exit 1"#.to_owned(),
                None,
            ),
        };
        let mut body = format!(
            "#!/bin/sh\necho \"{program} $*\" >> '{panel}/calls'\nmode=$(cat '{panel}/{program}.mode' 2>/dev/null)\ncase \"$1 $2\" in\n\"{status}\")\nif [ \"$mode\" = logged-out ]; then {logged_out}; fi\n{logged_in}\n;;\n"
        );
        if let Some((arguments, script)) = listing {
            let _ = write!(body, "\"{arguments}\")\n{script}\n;;\n");
        }
        body.push_str("*) echo \"unexpected $*\" >&2; exit 64;;\nesac\n");
        let path = self.dir("bin").join(program);
        fs::write(&path, body).expect("fake program");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("fake mode");
    }

    /// The panel probe `loop-start` and `reviewers` run, with the shipped
    /// pins, the run's probe settings, and every child on the fake `PATH`.
    pub fn probe(&self) -> Result<Vec<ReviewerProbe>, String> {
        let pins = PanelPins::shipped()?;
        let limits = probe_limits(bindings::env)?;
        let tmp = TemporaryRoot::resolve(Some(&fs::canonicalize(self.dir("tmp")).expect("tmp")))
            .map_err(|error| error.to_string())?;
        let home = self.dir("home");
        let path = self.path();
        let env_map = BTreeMap::new();
        let config = CheckReviewersConfig::from_env_values(
            None,
            Some("0"),
            None,
            Some("1"),
            Some("0"),
            Some("0"),
            false,
            false,
            None,
        );
        let context = PanelProbeContext {
            reviewers: CheckReviewersContext {
                temporary_root: &tmp,
                home: &home,
                working_directory: &self.root,
                path_env: Some(&path),
                user: None,
                openai_api_key: None,
                cursor_api_key: Some(CURSOR_KEY),
                platform: platform_name(),
                env_map: &env_map,
            },
            retry_limits: config.retry_limits,
            limits: &limits,
        };
        let runner = OnFakePath {
            inner: TokioProcessRunner::new(Arc::new(NoopProcessObserver)),
            path: OsString::from(&path),
            home: home.clone().into_os_string(),
        };
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        Ok(runtime.block_on(probe_panel(&runner, &pins, context, &Cancellation::new())))
    }
}

/// The shared process runner with every child's `PATH` and `HOME` the fake
/// panel's, so no real CLI is found through this process's `PATH`.
struct OnFakePath {
    inner: TokioProcessRunner,
    path: OsString,
    home: OsString,
}

impl ExternalProcessRunner for OnFakePath {
    fn run<'a>(
        &'a self,
        request: ProcessRequest,
        cancellation: &'a dyn ProcessCancellation,
    ) -> ProcessFuture<'a> {
        self.inner.run(
            request
                .with_environment(ChildEnvironment::Path, self.path.clone())
                .with_environment(ChildEnvironment::Home, self.home.clone()),
            cancellation,
        )
    }
}
