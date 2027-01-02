//! The fake panel (#9210 rule 3): Codex and Claude, the last one Sonnet and
//! Opus, answered in the test's process (#10060). Each records its calls and
//! has a mode; it reports "logged in" unless its mode is `logged-out`, and its
//! models are the shipped `reviewers.tsv` pins. A review call reads its staging
//! directory, gives a new session's id on its first call and resumes it later,
//! answers between the markers, and does what the scenario's script says:
//! fail, run past the watchdog, or lose its session.
use super::super::review_cli::review_cli_tests::programs::{Called, Programs as Answered, Reply};
use crate::{external_agent::platform_name, implement_epic_commands::bindings};
use larch_adapters::{
    PanelProbeContext, TemporaryRoot, probe_panel, probe_setups,
    runtime::{Cancellation, LarchRuntime},
    vendor_reviewers::CheckReviewersContext,
};
use larch_core::{
    CheckReviewersConfig,
    implement_epic::{
        panel_answer,
        panel_pins::{Cli, PanelPins, ReviewerProbe},
        settings::probe_limits,
    },
    review_engine::panel::{Setup, SetupProbe},
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt::Write as _,
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

/// The directories no real CLI may be found in: the rest of the fake `PATH`.
const SYSTEM_PATH: [&str; 2] = ["/usr/bin", "/bin"];

/// The programs a call may find on the fake `PATH`. A file there starts
/// nothing: a call that did start it would fail.
const PROGRAMS: [&str; 2] = ["codex", "claude"];

/// What the installed Cursor prints on its error output beside each good answer.
const CURSOR_SAYS: &str = "Could not undo an interrupted switch to the Grok Build CLI. The Cursor CLI build was not found. Reinstall it with: curl https://cursor.com/install -fsS | bash\n";

/// The model that Cursor has.
pub const ALTERNATE: &str = "gpt-6.3-astra-medium";

/// Who searches what changed since a child's first round, at the same time as Codex
/// checks the repairs: it finds nothing without a script.
pub const LATE: &str = "late";

/// One review call of a fake program, in the order the scenario scripts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Call<'a> {
    /// An answer in form for the staged role.
    Answer,
    /// An answer whose body (after the `heads:` line) is this text.
    Says(&'a str),
    /// An error, exit 1.
    Fail,
    /// A call that ends only by its time limit.
    TimeOut,
    /// A resumed session that is gone.
    Lose,
}

/// A program's mode, set by the scenario.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    LoggedIn,
    LoggedOut,
}

/// The whole answer of a program to the call whose staging directory is given, or
/// `None` where the call goes by its script.
type Answers = Box<dyn FnMut(&str, &Path) -> Option<String> + Send>;

/// What the panel's programs are told and did.
#[derive(Default)]
struct Told {
    answers: Option<Answers>,
    scripts: BTreeMap<String, VecDeque<Scripted>>,
    modes: BTreeMap<String, Mode>,
    /// Codex is at its usage limit, and Cursor says what it was to say.
    limited: bool,
    /// Who no longer lists the model of its role.
    unlisted: BTreeSet<String>,
    /// How many texts `Call::Says` gave.
    said: usize,
    calls: Vec<String>,
    reads: Vec<String>,
    /// Sessions by reviewer, and turns by Codex thread.
    counts: BTreeMap<String, u32>,
}

/// A scripted call: its name in `reads`, and what it does.
struct Scripted {
    name: String,
    does: Does,
}

enum Does {
    Answer(Option<String>),
    Fail,
    TimeOut,
    Lose,
}

/// The fake panel under `root`: `bin` on `PATH`, `home` and `tmp` for the
/// probe.
pub struct FakePanel {
    root: PathBuf,
    told: Arc<Mutex<Told>>,
    programs: Arc<Answered>,
}

impl FakePanel {
    /// Every program installed and logged in.
    pub fn new(root: &Path) -> Self {
        for dir in ["bin", "home", "tmp"] {
            fs::create_dir_all(root.join(dir)).expect("panel dir");
        }
        let told = Arc::new(Mutex::new(Told::default()));
        let programs = Answered::default();
        let panel = Self {
            root: root.to_path_buf(),
            told,
            programs: Arc::new(programs),
        };
        for program in PROGRAMS {
            panel.install(program);
        }
        panel
    }

    pub fn install(&self, program: &'static str) {
        for name in SYSTEM_PATH {
            assert!(
                !Path::new(name).join(program).exists(),
                "a real {program} is reachable in {name}"
            );
        }
        let path = self.dir("bin").join(program);
        fs::write(&path, "").expect("fake program");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("fake mode");
        let told = self.told.clone();
        self.programs.answer(program, move |called| {
            let mut reply = answer(&mut told.lock().expect("told"), program, &called);
            if program == "cursor" {
                reply.stderr.insert_str(0, CURSOR_SAYS);
            }
            async move { reply }
        });
    }

    /// Codex is at its usage limit from now on, or no more. Cursor is installed, and
    /// each of its review calls goes by the script of `codex`.
    pub fn limit_codex(&self, limited: bool) {
        self.install("cursor");
        self.told().limited = limited;
    }

    /// `program` is gone from `PATH`.
    pub fn remove(&self, program: &str) {
        fs::remove_file(self.dir("bin").join(program)).expect("it was there");
    }

    /// The account of `program` has its model no more.
    pub fn unlist(&self, program: &str) {
        self.told().unlisted.insert(program.to_owned());
    }

    /// What answers for the panel's programs.
    pub fn programs(&self) -> Arc<Answered> {
        self.programs.clone()
    }

    fn told(&self) -> MutexGuard<'_, Told> {
        self.told.lock().expect("told")
    }

    /// `program`'s next review calls, after any still scripted: `codex`,
    /// `sonnet`, `claude` for any other Claude model, or [`LATE`].
    pub fn script(&self, program: &str, calls: &[Call<'_>]) {
        let mut told = self.told();
        for call in calls {
            let (name, does) = match call {
                Call::Answer => ("answer".to_owned(), Does::Answer(None)),
                Call::Says(body) => {
                    told.said += 1;
                    let body = body.trim_end_matches('\n').to_owned();
                    (
                        format!("answer says-{}.md", told.said),
                        Does::Answer(Some(body)),
                    )
                }
                Call::Fail => ("fail".to_owned(), Does::Fail),
                Call::TimeOut => ("timeout".to_owned(), Does::TimeOut),
                Call::Lose => ("lose".to_owned(), Does::Lose),
            };
            told.scripts
                .entry(program.to_owned())
                .or_default()
                .push_back(Scripted { name, does });
        }
    }

    /// Have `answers` answer each review call but [`LATE`]'s that no script is left for.
    pub fn answer_by(&self, answers: impl FnMut(&str, &Path) -> Option<String> + Send + 'static) {
        self.told().answers = Some(Box::new(answers));
    }

    /// The time limits that calls ran out of, in order.
    pub fn overrun(&self) -> Vec<Duration> {
        self.programs.overrun()
    }

    /// Every review call but those of [`LATE`], one `<program> <resumed session or new>
    /// <call> <staging directory>` line each.
    pub fn reads(&self) -> Vec<String> {
        self.reads_of(false)
    }

    /// The calls of [`LATE`], each as in [`Self::reads`].
    pub fn late_reads(&self) -> Vec<String> {
        self.reads_of(true)
    }

    fn reads_of(&self, late: bool) -> Vec<String> {
        let mut reads = self.told().reads.clone();
        reads.retain(|it| it.starts_with(LATE) == late);
        reads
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
        self.told().modes.insert(program.to_owned(), mode);
    }

    /// Every call made, one `<program> <arguments>` line each.
    pub fn calls(&self) -> Vec<String> {
        self.told().calls.clone()
    }

    /// The panel probe `loop-start` and `reviewers` run, with the shipped
    /// pins, the run's probe settings, and every child on the fake `PATH`.
    pub fn probe(&self) -> Result<Vec<ReviewerProbe>, String> {
        let pins = PanelPins::shipped()?;
        self.asking(|runtime, context| {
            runtime.block_on(probe_panel(
                &*self.programs,
                &pins,
                context,
                &Cancellation::new(),
            ))
        })
    }

    /// The probe of protocol 3's `setups`, as [`Self::probe`].
    pub fn probe_setups(&self, setups: &[Setup]) -> Result<Vec<SetupProbe>, String> {
        self.asking(|runtime, context| {
            runtime.block_on(probe_setups(
                &*self.programs,
                setups,
                context,
                &Cancellation::new(),
            ))
        })
    }

    fn asking<T>(
        &self,
        ask: impl FnOnce(&LarchRuntime, PanelProbeContext<'_>) -> T,
    ) -> Result<T, String> {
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
            refused: &BTreeMap::new(),
            reviewers: CheckReviewersContext {
                temporary_root: &tmp,
                home: &home,
                working_directory: &self.root,
                path_env: Some(&path),
                user: None,
                openai_api_key: None,
                cursor_api_key: None,
                platform: platform_name(),
                env_map: &env_map,
            },
            retry_limits: config.retry_limits,
            limits: &limits,
            environment: &[],
        };
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        Ok(ask(&runtime, context))
    }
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

/// What `program` answers to `called`.
fn answer(told: &mut Told, program: &str, called: &Called) -> Reply {
    let arguments = called.arguments.join(" ");
    told.calls.push(format!("{program} {arguments}"));
    let out = told.modes.get(program) == Some(&Mode::LoggedOut);
    let words: Vec<&str> = called
        .arguments
        .iter()
        .take(2)
        .map(String::as_str)
        .collect();
    match (program, words.as_slice()) {
        ("codex", ["login", "status"]) if out => Reply {
            stdout: "Not logged in\n".to_owned(),
            ..Reply::exits(1, "")
        },
        ("codex", ["login", "status"]) => Reply::says("Logged in using ChatGPT\n"),
        ("codex", ["debug", "models"]) => {
            let listed = if told.unlisted.contains(program) {
                vec!["gpt-5.5".to_owned()]
            } else {
                models(program)
            };
            let models: Vec<_> = (listed.into_iter())
                .map(|slug| json!({ "slug": slug }))
                .collect();
            Reply::says(format!("{}\n", json!({ "models": models })))
        }
        ("claude", ["auth", "status"]) if out => Reply {
            stdout: "{\"loggedIn\": false}\n".to_owned(),
            ..Reply::exits(1, "")
        },
        ("claude", ["auth", "status"]) => {
            Reply::says("{\"loggedIn\": true, \"authMethod\": \"claude.ai\"}\n")
        }
        ("cursor", ["agent", "status"]) if out => Reply::exits(1, "Not logged in"),
        ("cursor", ["agent", "status"]) => Reply::says("Logged in as a@b.c\n"),
        ("cursor", ["agent", "models"]) => {
            let is_there = !told.unlisted.contains(program);
            let own = if is_there { ALTERNATE } else { "composer-2.5" };
            Reply::says(format!("Available models\n{own} - A Model\n"))
        }
        ("cursor", ["agent", "create-chat"]) => Reply::says(format!(
            "3c2b1a0f-9e8d-4c7b-a6f5-{:012}\n",
            next(told, "chat")
        )),
        _ => review(told, program, called),
    }
}

/// The argument after `name`.
fn after<'a>(arguments: &'a [String], name: &str) -> Option<&'a str> {
    let at = arguments.iter().position(|argument| argument == name)?;
    arguments.get(at + 1).map(String::as_str)
}

/// The staging directory that a prompt names.
fn stage_of(called: &Called) -> String {
    std::iter::once(&called.stdin)
        .chain(&called.arguments)
        .flat_map(|text| text.lines())
        .find_map(|line| Some(line.strip_prefix("Read ")?.split_once("/brief.md first")?.0))
        .unwrap_or_default()
        .to_owned()
}

/// Whoever is called, for whatever duty of protocol 3: a prompt speaks of
/// markers only where the brief names them, or the request that it sends to
/// (#10722).
fn markers_agree(called: &Called, stage: &str) {
    let engine = Path::new(stage).file_name();
    if !engine.is_some_and(|name| name.to_string_lossy().starts_with("call-")) {
        return;
    }
    let named = ["brief.md", "request.md"].iter().any(|name| {
        let text = fs::read_to_string(Path::new(stage).join(name)).unwrap_or_default();
        text.lines().any(|line| line == panel_answer::OPEN)
    });
    let mut told = std::iter::once(&called.stdin).chain(&called.arguments);
    let told = told.any(|text| text.contains("between the markers the brief gives"));
    assert_eq!(told, named, "{stage}");
}

/// A review call of `program`, as its script says.
fn review(told: &mut Told, program: &str, called: &Called) -> Reply {
    let arguments = &called.arguments;
    // Claude is two reviewers: a call of a Sonnet model is `sonnet`'s.
    let sonnet = after(arguments, "--model").is_some_and(|m| m.starts_with("claude-sonnet-"));
    let program = if sonnet { "sonnet" } else { program };
    let stage = stage_of(called);
    markers_agree(called, &stage);
    let brief = fs::read_to_string(Path::new(&stage).join("brief.md")).unwrap_or_default();
    let is_late = brief.contains("You search only what changed since");
    if program == "codex" && told.limited {
        told.reads.push(format!("codex limit {stage}"));
        return Reply::exits(1, "ERROR: You've hit your usage limit. Try again later.");
    }
    if program == "cursor" {
        assert!(!told.limited || after(arguments, "--mode") == Some("ask"));
        assert_eq!(after(arguments, "--model"), Some(ALTERNATE));
    }
    let script = match program {
        _ if is_late => LATE,
        "cursor" => "codex",
        _ => program,
    };
    let scripted = told
        .scripts
        .get(script)
        .is_some_and(|calls| !calls.is_empty());
    let answers = told.answers.as_mut().filter(|_| !scripted && !is_late);
    let whole = answers.and_then(|answers| answers(program, Path::new(&stage)));
    let step = told
        .scripts
        .get_mut(script)
        .and_then(VecDeque::pop_front)
        .unwrap_or_else(|| Scripted {
            name: "answer".to_owned(),
            does: Does::Answer(None),
        });
    let codex_resumes = program == "codex" && arguments.get(1).is_some_and(|word| word == "resume");
    let resumed = if codex_resumes {
        arguments.get(2).map(String::as_str)
    } else {
        after(arguments, "--resume")
    };
    let who = if is_late { LATE } else { program };
    told.reads.push(format!(
        "{who} {} {} {stage}",
        resumed.unwrap_or("new"),
        step.name
    ));
    let body = match (step.does, resumed) {
        (Does::Fail, _) => {
            return Reply::exits(1, "error: the reviewer's server hung up");
        }
        (Does::TimeOut, _) => return Reply::overruns(),
        (Does::Lose, Some(session)) => {
            return Reply::exits(1, &format!("error: no such session: {session}"));
        }
        (Does::Answer(Some(body)), _) => body,
        (Does::Answer(None) | Does::Lose, _) if whole.is_some() => String::new(),
        (Does::Answer(None) | Does::Lose, _) if is_late => {
            let heads = brief.lines().find(|line| line.starts_with("heads: "));
            let heads = heads.expect("the heads in the brief");
            format!("{heads}\nresult: none\nread: src/auth.rs\nfindings: 0")
        }
        (Does::Answer(None) | Does::Lose, _) => in_form(&stage),
    };
    let id = resumed.map_or_else(|| new_session(told, program), str::to_owned);
    let answer = whole.unwrap_or_else(|| marked(&stage, body));
    if program == "codex" {
        // A thread's usage is its running total: one turn's more at each call.
        let turns = next(told, &id);
        let out = after(arguments, "--output-last-message").expect("codex's answer file");
        fs::write(called.directory.join(out), format!("{answer}\n")).expect("codex's answer");
        let usage = json!({
            "input_tokens": turns * 120,
            "cached_input_tokens": turns * 20,
            "output_tokens": turns * 30,
        });
        return Reply::says(format!(
            "{}\n{}\n",
            json!({"type": "thread.started", "thread_id": id}),
            json!({"type": "turn.completed", "usage": usage}),
        ));
    }
    if program == "cursor" {
        return cursor_says(&answer, &id);
    }
    let (input, output) = if sonnet { (40, 10) } else { (50, 20) };
    let result = json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "result": answer,
        "session_id": id,
        "usage": {"input_tokens": input, "output_tokens": output},
    });
    Reply::says(format!("{result}\n"))
}

/// The id of `program`'s next session.
fn new_session(told: &mut Told, program: &str) -> String {
    let session = match program {
        "codex" => "0199a213-81c0-7800-8aa1-",
        "sonnet" => "5e4d3c2b-1a0f-4e9d-8c7b-",
        _ => "4d3c2b1a-0f9e-4d8c-a7b6-",
    };
    format!("{session}{:012}", next(told, program))
}

/// The result of a Cursor call, as the installed one gives it.
fn cursor_says(answer: &str, id: &str) -> Reply {
    let usage = json!({
        "inputTokens": 9,
        "outputTokens": 149,
        "cacheReadTokens": 27880,
        "cacheWriteTokens": 14434,
    });
    let result = json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "duration_ms": 6168,
        "duration_api_ms": 6168,
        "result": answer,
        "session_id": id,
        "request_id": "709b469f-790c-476a-b0a0-888158fa4d56",
        "usage": usage,
    });
    Reply::says(format!("{result}\n"))
}

/// One more of what `name` counts.
fn next(told: &mut Told, name: &str) -> u32 {
    let count = told.counts.entry(name.to_owned()).or_default();
    *count += 1;
    *count
}

/// The role of the staging directory `review-<role>-…`.
fn role_of(stage: &str) -> &str {
    let name = stage.rsplit('/').next().unwrap_or_default();
    name.split('-').nth(1).unwrap_or_default()
}

/// `body` as the staged role gives it back: the judge's as it is, any other's
/// between the markers, under the staged heads if it names none.
pub fn marked(stage: &str, body: String) -> String {
    if role_of(stage) == "sort" {
        return body;
    }
    let heads = fs::read_to_string(Path::new(stage).join("heads"))
        .ok()
        .filter(|_| !body.starts_with("heads:"))
        .map_or_default(|heads| {
            let heads: Vec<&str> = heads.split_whitespace().collect();
            format!("heads: {}\n", heads.join(","))
        });
    format!("<<<IMPLEMENT-EPIC-ANSWER\n{heads}{body}\nIMPLEMENT-EPIC-ANSWER>>>")
}

/// The numbers of the `## <n>. ` items of `file`.
fn numbers(stage: &str, file: &str) -> Vec<u32> {
    fs::read_to_string(Path::new(stage).join(file))
        .expect("a staged file")
        .lines()
        .filter_map(|line| line.strip_prefix("## ")?.split_once(". ")?.0.parse().ok())
        .collect()
}

/// An answer in form for the staged role.
fn in_form(stage: &str) -> String {
    match role_of(stage) {
        "check" => {
            let items = numbers(stage, "findings.md");
            let items: Vec<String> = items.iter().map(u32::to_string).collect();
            let settled = if items.is_empty() {
                "none".to_owned()
            } else {
                items.join(",")
            };
            format!("settled: {settled}\nlater: none\nblocking: 0   not blocking: 0")
        }
        "discuss" => {
            let items = numbers(stage, "thread.md");
            let mut body = String::new();
            for item in &items {
                let _ = writeln!(body, "## {item}. keep: fine\nseverity: blocking");
            }
            format!("{body}keep: {}   drop: 0   amend: 0", items.len())
        }
        // The judge keeps every claim of its brief.
        "sort" => fs::read_to_string(Path::new(stage).join("brief.md"))
            .expect("the judge's brief")
            .lines()
            .filter_map(|line| line.strip_prefix("## B"))
            .filter(|claim| claim.starts_with(|c: char| c.is_ascii_digit()))
            .map(|claim| {
                let number = claim.split(' ').next().unwrap_or(claim);
                format!("B{number} | KEEP | harm | the fake judge keeps it")
            })
            .collect::<Vec<_>>()
            .join("\n"),
        "review" => "result: none\nblocking: 0   not blocking: 0".to_owned(),
        _ => "result: agreed".to_owned(),
    }
}
