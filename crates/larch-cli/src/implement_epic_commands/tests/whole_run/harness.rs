//! The whole-run harness (#9210 rules 1, 2 and 4): a test-only driver that
//! plays the loop driver, the session agent and each owner as a fixed
//! script. It calls `implement-epic` verbs by their command lines and reads
//! only what they print and the files the briefs allow. `loop-start`,
//! `loop-end` and `reviewers` run their verbs' own code with the fake
//! panel's probe and the harness's settings in place of the process's.
//! Each Agent call it plays is recorded with its description and model.
use super::{
    super::{World, block_on, names},
    panel::FakePanel,
    records::files_named,
    served::git_runs,
};
use crate::audit_epic_run_commands::audited::{Audited, audited};
use crate::gitlab_service::with_test_gitlab;
use crate::implement_epic_commands::{
    ImplementEpicCommand, Outcome, Run,
    binding::{Pace, normalize_epic, set_test_checkout},
    bindings::{self, set_test_var},
    cleaning::CLONES,
    dispatch_verb,
    fixing::await_file_paced,
    ledger::v2_loop_dir,
    looping::{LoopPlace, Stops, end_loop, prepare, record_answer, start_loop, steps_line},
    refuse_protocol_one,
    reviewers::{LOG, append_log},
    steps,
    watching::watch_once,
};
use clap::Parser;
use larch_adapters::forge::GitLabOrigin;
use larch_core::gitlab::{GitLabHost, GitLabProjectPath};
use larch_core::implement_epic::{
    blocks::{self, DurableState},
    cost::cli::USAGE_FILE,
    forge::{AccessTier, ForgeKind},
    is_token,
    panel_pins::report_lines,
    settings::Settings,
    table::{FoundRow, StateTable, Step, WaitingRow},
    utc_now,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// The forge host the fake forges' loops are keyed by.
const HOST: &str = "forge.test";
/// The loop driver's Claude Code session.
const DRIVER_SESSION: &str = "0b6fd1c2-aaaa";

/// Rule 4: every wait, poll and watchdog shortened, so a whole run takes
/// seconds and nothing sleeps on wall time beyond these. The probe's and a
/// CLI call's watchdogs are ceilings no call that answers waits out, so they
/// are far past what the fake panel takes on a loaded machine.
pub const SHORT_SETTINGS: [(&str, &str); 9] = [
    ("AWAIT_SECONDS", "2"),
    ("AWAIT_POLL", "1"),
    ("WATCH_SECONDS", "1"),
    ("WAKE_SECONDS", "1"),
    ("ROUND_LOCK_SECONDS", "1"),
    ("PROBE_SECONDS", "600"),
    ("CLI_SECONDS", "600"),
    ("GRACE_SECONDS", "0.2"),
    ("APPROVALS_LIFT_SECONDS", "1"),
];

/// One Agent call the harness played.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentCall {
    /// A new agent's id; an Agent call is never a resume.
    pub id: usize,
    pub description: String,
    pub model: String,
}

/// One command line of `implement-epic`.
#[derive(Parser)]
struct Line {
    #[command(subcommand)]
    verb: ImplementEpicCommand,
}

struct NoStops;

impl Stops for NoStops {
    fn watch(&self) -> Result<(), String> {
        Ok(())
    }

    fn stopped(&self) -> bool {
        false
    }
}

/// The plugin root the run's briefs are read from: this checkout.
pub fn plugin_root() -> PathBuf {
    std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).expect("plugin root")
}

/// A shipped reference brief's path, `references/<name>`.
pub fn reference(name: &str) -> String {
    plugin_root()
        .join("skills/implement-epic/references")
        .join(name)
        .display()
        .to_string()
}

/// A whole run on one fake forge: its world, its panel, and what it called.
pub struct Harness {
    pub world: World,
    pub epic: &'static str,
    pub panel: FakePanel,
    /// `LARCH_IMPLEMENT_EPIC_PROTOCOL`; `None` is unset, and `2` runs as
    /// unset since protocol 1's removal (#9212).
    pub protocol: Option<&'static str>,
    /// The installed larch is still version 58: a verb skips the protocol
    /// check of #9212, as version 58 had none, so a test can leave a
    /// version-58 loop as version 58 left it.
    pub v58: Cell<bool>,
    pub transcript: PathBuf,
    verbs: RefCell<Vec<String>>,
    agents: RefCell<Vec<AgentCall>>,
    runs: RefCell<Vec<PathBuf>>,
    synced: RefCell<Option<Synced>>,
    priced: RefCell<BTreeMap<PathBuf, String>>,
}

/// A run's state, waiting and found tables as its last checkpoint or sync
/// wrote them into the epic.
pub type Synced = (StateTable, Vec<WaitingRow>, Vec<FoundRow>);

impl Harness {
    /// A protocol-2 run of an open epic with no description yet, the
    /// protocol setting unset (#9211), the fake panel logged in, and every
    /// setting of rule 4 shortened.
    pub fn new(kind: ForgeKind) -> Self {
        let epic = names(kind).epic;
        let world = World::new(kind, epic);
        // The run's account wrote every issue, so a reformat block needs it
        // to have write access.
        for project in [names(kind).app, names(kind).lib] {
            world.forge.set_tier(project, "run-bot", AccessTier::Write);
        }
        world.forge.add_issue(epic, "[EPIC] Ship it", "Plan.\n");
        let panel = FakePanel::new(&world.scratch().join("panel"));
        set_test_var("PATH", &panel.path());
        for (name, value) in SHORT_SETTINGS {
            set_test_var(&format!("LARCH_IMPLEMENT_EPIC_{name}"), value);
        }
        // A job left running that ignores TERM is killed after this grace.
        set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "0.2");
        let transcript = world.claude_session(DRIVER_SESSION);
        Self {
            world,
            epic,
            panel,
            protocol: None,
            v58: Cell::new(false),
            transcript,
            verbs: RefCell::new(Vec::new()),
            agents: RefCell::new(Vec::new()),
            runs: RefCell::new(Vec::new()),
            synced: RefCell::new(None),
            priced: RefCell::new(BTreeMap::new()),
        }
    }

    /// Put a protocol-2 state block of `steps` into the epic's description.
    pub fn plan(&self, steps: Vec<Step>) {
        self.plan_under("Plan.\n", steps);
    }

    /// [`Self::plan`] under the epic's own `text`.
    pub fn plan_under(&self, text: &str, steps: Vec<Step>) {
        let mut table = StateTable::new(steps);
        table.protocol = 2;
        let state = DurableState {
            table,
            ..DurableState::default()
        };
        let body = blocks::write_block(text, "state", Some(&blocks::render_state_for(&state, 2)))
            .expect("state block");
        self.world
            .forge
            .state()
            .issues
            .get_mut(self.epic)
            .expect("epic")
            .body = body;
    }

    /// A child issue `<project>#<number>` of the epic.
    pub fn child(&self, project: &str, number: u32) -> String {
        let issue = format!("{project}#{number}");
        self.world
            .forge
            .add_issue(&issue, &format!("Leaf {number}"), "A leaf.\n");
        self.world
            .forge
            .state()
            .issues
            .get_mut(&issue)
            .expect("child")
            .parent = Some(self.epic.to_owned());
        issue
    }

    /// Session `n` as the loop driver starts it and its brief begins it:
    /// the Agent call `session <n>`, then `start-run` with the brief's
    /// inputs. The run directory and the filled brief.
    pub fn start_session(&self, n: u32) -> (String, String) {
        let (run, brief, _) = self.start_session_lines(n);
        (run, brief)
    }

    /// [`Self::start_session`], and every line `start-run` printed.
    pub fn start_session_lines(&self, n: u32) -> (String, String, Vec<String>) {
        self.agent(&format!("session {n}"), "opus");
        let brief = std::fs::read_to_string(self.loop_dir().join(format!("session-{n}-brief.md")))
            .expect("session brief");
        let (scratch, id) = (input(&brief, "Scratch"), input(&brief, "Session id"));
        let (dir, transcript) = (
            input(&brief, "Loop directory"),
            input(&brief, "Loop driver's transcript"),
        );
        let session = n.to_string();
        let mut argv = vec![
            "start-run",
            "--scratch",
            &scratch,
            "--epic",
            self.epic,
            "--session",
            &session,
            "--protocol",
            "2",
            "--session-id",
            &id,
            "--loop",
            &dir,
        ];
        if transcript != "-" {
            argv.extend(["--transcript", &transcript]);
        }
        let limit = input(&brief, "Limit");
        if limit != "none" {
            argv.extend(["--limit", &limit]);
        }
        let started = self.ok(&argv);
        let run = started[0]
            .strip_prefix("run ")
            .expect("run line")
            .to_owned();
        self.runs.borrow_mut().push(PathBuf::from(&run));
        (run, brief, started)
    }

    /// The loops' scratch directory.
    pub fn scratch(&self) -> PathBuf {
        self.world.scratch().join("s")
    }

    /// The protocol-2 loop directory of the epic.
    pub fn loop_dir(&self) -> PathBuf {
        v2_loop_dir(&self.scratch(), HOST, self.epic)
    }

    fn record(&self, verb: &str) {
        self.verbs.borrow_mut().push(verb.to_owned());
    }

    /// Every session's run directory, in the order they started.
    pub fn runs(&self) -> Vec<PathBuf> {
        self.runs.borrow().clone()
    }

    /// The tables the last checkpoint or sync wrote into the epic, as its
    /// run held them; `None` before any.
    pub fn synced(&self) -> Option<Synced> {
        self.synced.borrow().clone()
    }

    /// Each panel usage file as the last checkpoint that priced it read it,
    /// by its path.
    pub fn priced(&self) -> BTreeMap<PathBuf, String> {
        self.priced.borrow().clone()
    }

    /// Every verb called, in order.
    pub fn verbs(&self) -> Vec<String> {
        self.verbs.borrow().clone()
    }

    /// How much this run did: the verbs it called, the calls the fake
    /// panel's programs got and this thread's git runs, the harness having a
    /// thread of its own. It counts work, not seconds, so it is the same on
    /// a loaded machine.
    pub fn work(&self) -> usize {
        self.verbs.borrow().len() + self.panel.calls().len() + git_runs()
    }

    /// One verb as its command line, refused or not.
    pub fn run(&self, argv: &[&str]) -> Result<Outcome, String> {
        assert!(
            !matches!(
                argv.first(),
                Some(&("loop-start" | "loop-end" | "reviewers"))
            ),
            "{argv:?} runs through its own method"
        );
        let line =
            Line::try_parse_from(std::iter::once("implement-epic").chain(argv.iter().copied()))
                .unwrap_or_else(|error| panic!("{argv:?}: {error}"));
        self.record(argv[0]);
        if !self.v58.get() {
            refuse_protocol_one(&line.verb)?;
        }
        let outcome = match line.verb {
            ImplementEpicCommand::Brief(brief) => {
                steps::brief_at(&brief, Some(&plugin_root().display().to_string()))
            }
            // The verb reads no environment under test: rule 4's settings,
            // on a clock that never sleeps.
            ImplementEpicCommand::AwaitFile(wait) => {
                Settings::from_lookup(bindings::env).and_then(|settings| {
                    block_on(await_file_paced(&wait, &Pace::fake(0), &settings, || {}))
                })
            }
            verb => dispatch_verb(verb),
        };
        if matches!(argv[0], "checkpoint" | "sync")
            && matches!(&outcome, Ok(outcome) if outcome.code == 0)
        {
            let run = argv
                .iter()
                .position(|arg| *arg == "--run")
                .and_then(|index| argv.get(index + 1))
                .expect("--run");
            if argv[0] == "checkpoint" {
                let mut priced = self.priced.borrow_mut();
                for path in files_named(Path::new(run), USAGE_FILE) {
                    let text = std::fs::read_to_string(&path).expect("usage file");
                    priced.insert(path, text);
                }
            }
            let run = Run::open(Path::new(run)).expect("run");
            *self.synced.borrow_mut() = Some((
                run.table().expect("table"),
                run.waiting().expect("waiting"),
                run.found().expect("found"),
            ));
        }
        outcome
    }

    /// [`Self::run`], which must exit 0: its lines.
    pub fn ok(&self, argv: &[&str]) -> Vec<String> {
        let outcome = self
            .run(argv)
            .unwrap_or_else(|error| panic!("{argv:?}: {error}"));
        assert_eq!(outcome.code, 0, "{argv:?}: {:?}", outcome.lines);
        outcome.lines
    }

    /// The loop's settings: the protocol of rule 1, this process as the
    /// loop's, and every other setting from the run's test environment.
    fn lookup(&self, name: &str) -> Option<String> {
        match name {
            "LARCH_IMPLEMENT_EPIC_PROTOCOL" => self.protocol.map(str::to_owned),
            "LARCH_IMPLEMENT_EPIC_LOOP_PID" => Some(std::process::id().to_string()),
            _ => bindings::env(name),
        }
    }

    /// `loop-start`, with `--limit` when `limit` is given, run as the verb
    /// runs with the fake panel's probe.
    pub fn loop_start(&self, limit: Option<&str>) -> Result<Vec<String>, String> {
        self.start_loop_as(self.epic, limit)
    }

    /// Rule 9: `loop-start` given the epic by its bare number, resolved
    /// through the checkout's `[larch-epics]` table: `epic_repo` on GitHub,
    /// `epic_group_url` on GitLab.
    pub fn loop_start_bare(&self, kind: ForgeKind) -> Result<Vec<String>, String> {
        let (home, number) = match kind {
            ForgeKind::GitHub => self.epic.split_once('#'),
            ForgeKind::GitLab => self.epic.split_once('&'),
        }
        .expect("the epic's home and number");
        let checkout = self.world.scratch().join("checkout");
        std::fs::create_dir_all(&checkout).expect("checkout");
        let table = match kind {
            ForgeKind::GitHub => format!("epic_repo = \"{home}\""),
            ForgeKind::GitLab => format!("epic_group_url = \"https://{HOST}/{home}\""),
        };
        std::fs::write(
            checkout.join("tools-config.toml"),
            format!("[larch-epics]\n{table}\n"),
        )
        .expect("config");
        set_test_checkout(Some((checkout, Some("o/elsewhere".to_owned()))));
        let started = match kind {
            ForgeKind::GitHub => self.start_loop_as(number, None),
            ForgeKind::GitLab => {
                let origin = GitLabOrigin {
                    host: GitLabHost::parse(HOST).expect("host"),
                    project: GitLabProjectPath::parse("o/elsewhere").expect("project"),
                };
                with_test_gitlab(origin, "https://127.0.0.1:9", || {
                    self.start_loop_as(number, None)
                })
            }
        };
        set_test_checkout(None);
        started
    }

    /// `loop-start` on the epic argument `epic`, normalized as the verb
    /// normalizes it.
    fn start_loop_as(&self, epic: &str, limit: Option<&str>) -> Result<Vec<String>, String> {
        self.record("loop-start");
        let epic = &normalize_epic(epic)?;
        let scratch = self.scratch();
        let root = plugin_root();
        start_loop(
            &LoopPlace {
                scratch: &scratch,
                epic,
                root: &root,
                workdir: &scratch,
                limit,
            },
            None,
            &|| Ok(self.transcript.clone()),
            &|name| self.lookup(name),
            &Pace::fake(0),
            &NoStops,
            &|| self.panel.probe(),
        )
    }

    /// Version 58's `loop-start` of session `n` in its loop directory `old`,
    /// as version 58 ran it before protocol 1's removal (#9212): its eight
    /// lines, from a session brief that names the scratch directory.
    pub fn v58_loop_start(&self, old: &Path) -> Vec<String> {
        assert!(
            self.v58.get(),
            "only version 58 starts a version-58 session"
        );
        self.record("loop-start");
        std::fs::create_dir_all(old).expect("v58 loop");
        std::fs::write(old.join("epic"), format!("{}\n", self.epic)).expect("epic");
        let body = self.world.forge.state().issues[self.epic].body.clone();
        let steps = steps_line(&body, 1).expect("steps");
        let scratch = self.scratch();
        prepare(
            old,
            self.epic,
            None,
            &steps,
            "Session {{session}}.\n- Scratch: {{scratch}}\n",
            &scratch,
        )
        .expect("version 58's loop-start")
    }

    /// The operator types `words` in the loop driver's session, whose
    /// transcript the verbs of this thread then read.
    pub fn operator_types(&self, words: &str) {
        self.driver_entry(&serde_json::json!({
            "type": "user",
            "uuid": format!("typed {words}"),
            "origin": {"kind": "human"},
            "message": {"content": words},
        }));
    }

    /// The loop driver puts `asked` with `AskUserQuestion`, and the operator
    /// answers `answer`.
    pub fn operator_answers(&self, asked: &str, answer: &str) {
        self.driver_entry(&serde_json::json!({
            "type": "assistant",
            "uuid": format!("ask {asked}"),
            "message": {"content": [
                {"type": "tool_use", "id": asked, "name": "AskUserQuestion"},
            ]},
        }));
        self.driver_entry(&serde_json::json!({
            "type": "user",
            "uuid": format!("answer {asked}"),
            "message": {"content": [{"type": "tool_result", "tool_use_id": asked}]},
            "toolUseResult": {"answers": {asked: answer}},
        }));
    }

    /// Add `entry` to the loop driver's transcript, the host's own.
    fn driver_entry(&self, entry: &serde_json::Value) {
        use std::io::Write as _;
        set_test_var("CLAUDE_CODE_SESSION_ID", DRIVER_SESSION);
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&self.transcript)
            .expect("transcript");
        writeln!(file, "{entry}").expect("entry");
    }

    /// `loop-answer` on the loop directory `dir`.
    pub fn loop_answer_at(
        &self,
        dir: &Path,
        reference: &str,
        answer: &str,
    ) -> Result<Vec<String>, String> {
        self.record("loop-answer");
        record_answer(dir, reference, answer, None, &Pace::fake(0))
    }

    /// `loop-end`.
    pub fn loop_end(&self) -> Result<Vec<String>, String> {
        self.loop_end_at(&self.loop_dir())
    }

    /// `loop-end` on the loop directory `dir` (a version-58 loop's).
    pub fn loop_end_at(&self, dir: &Path) -> Result<Vec<String>, String> {
        self.record("loop-end");
        end_loop(dir, &|name| self.lookup(name), &Pace::fake(0))
    }

    /// `reviewers --run <run>`, run as the verb runs with the fake panel's
    /// probe: its lines, logged in the run's reviewer log.
    pub fn reviewers(&self, run: &Path) -> Vec<String> {
        self.record("reviewers");
        let lines = report_lines(&self.panel.probe().expect("probe"));
        append_log(&run.join(LOG), &utc_now(), &lines).expect("reviewer log");
        lines
    }

    /// `watch --run <run>` on a clock `ahead` seconds past now, so an
    /// owner's deadline passes with no sleep: what it printed, and its exit.
    pub fn watch_ahead(&self, run: &Path, ahead: i64) -> Outcome {
        self.record("watch");
        let run = Run::open(run).expect("run");
        let settings = Settings::from_lookup(bindings::env).expect("settings");
        let clock = Pace::fake(Pace::real().now() + ahead);
        block_on(watch_once(&run, &clock, &settings, None, false)).expect("watch")
    }

    /// One Agent call: a new agent, its description and model recorded.
    pub fn agent(&self, description: &str, model: &str) -> usize {
        let mut agents = self.agents.borrow_mut();
        let id = agents.len() + 1;
        agents.push(AgentCall {
            id,
            description: description.to_owned(),
            model: model.to_owned(),
        });
        id
    }

    /// Every Agent call played, in order.
    pub fn agents(&self) -> Vec<AgentCall> {
        self.agents.borrow().clone()
    }

    /// The checks every scenario ends with (rules 2 and 12, and #9329
    /// acceptance 3): each Agent call's description in the grammar, each a
    /// new agent (the harness has no `TaskStop` to play), the epic read by
    /// `audit-epic-run read` with no fault and read back as a fresh
    /// session reads it, and no build output outside the step clones.
    pub fn finish(&self) -> Audited {
        let agents = self.agents();
        for (index, call) in agents.iter().enumerate() {
            assert!(
                description_ok(&call.description),
                "Agent description `{}` is outside the grammar",
                call.description
            );
            assert_eq!(
                call.id,
                index + 1,
                "an Agent call resumed agent {}",
                call.id
            );
        }
        // Rule 12: the audit reads the epic with no fault.
        let audit = audited(
            &self.world.forge,
            self.epic,
            &self.world.scratch().join("audit"),
        )
        .expect("audit-epic-run read");
        for line in ["ignored 0", "faults 0"] {
            assert!(
                audit.lines.contains(&line.to_owned()),
                "{:?}\n{}",
                audit.lines,
                audit.file("faults.tsv")
            );
        }
        super::records::read_back(self);
        let outside = builds_outside_clones(self.world.scratch());
        assert!(
            outside.is_empty(),
            "build output outside the step clones: {outside:?}"
        );
        audit
    }
}

/// The value after `<label>: ` on a filled session brief's input lines, up
/// to the next `. ` or the line's end.
pub fn input(brief: &str, label: &str) -> String {
    let start = brief
        .find(&format!("{label}: "))
        .unwrap_or_else(|| panic!("the brief has no `{label}` input"))
        + label.len()
        + 2;
    let line = brief[start..].lines().next().unwrap_or_default();
    line.find(". ")
        .map_or_else(
            || line.strip_suffix('.').unwrap_or(line),
            |end| &line[..end],
        )
        .to_owned()
}

/// Whether `text` is a role's name: lower-case letters and digits.
fn word(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

fn number(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) && !text.starts_with('0')
}

/// Rule 2's grammar of an Agent call's description: `session <n>`,
/// `<step> own[ <k>]`, `<step> fix <n>`, `<step> skill[ 2]`, or
/// `<qref> <role>[ <k>]`.
pub fn description_ok(description: &str) -> bool {
    let words: Vec<&str> = description.split(' ').collect();
    let qref = |text: &str| text.strip_prefix('q').is_some_and(number);
    match words.as_slice() {
        ["session", n] => number(n),
        [step, "own" | "skill"] | [step, "skill", "2"] => is_token(step),
        [step, "own" | "fix", k] => is_token(step) && number(k),
        [reference, role] => qref(reference) && word(role),
        [reference, role, k] => qref(reference) && word(role) && number(k),
        _ => false,
    }
}

/// Rust build output (a `target` directory or an `.rlib`) anywhere under
/// `root` but inside a step's clones (`<run>/steps/<step>/clones/`, where
/// `clone` makes them and `clean` deletes them): what #9329 acceptance 3
/// forbids.
pub fn builds_outside_clones(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let step_clones = dir.parent().and_then(Path::file_name)
                == Some(std::ffi::OsStr::new("steps"))
                && name == CLONES;
            if step_clones {
                continue;
            }
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
            let rlib = Path::new(&name)
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("rlib"));
            if is_dir && name == "target" || !is_dir && rlib {
                found.push(path);
            } else if is_dir {
                pending.push(path);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::{builds_outside_clones, description_ok};
    use std::path::PathBuf;

    #[test]
    fn the_description_grammar_takes_each_form_and_nothing_else() {
        for good in [
            "session 1",
            "9210 own",
            "9210 own 2",
            "e1-p2 own",
            "b9329 fix 1",
            "s1 skill",
            "s1 skill 2",
            "q6 review",
            "q6 review 2",
        ] {
            assert!(description_ok(good), "{good}");
        }
        for bad in [
            "session",
            "session 0",
            "-s1 own",
            "s1 own 0",
            "s1 fix",
            "s1 skill 3",
            "s1 review",
            "q6",
            "s1  own",
            "s1 own 2 more",
        ] {
            assert!(!description_ok(bad), "{bad}");
        }
    }

    #[test]
    fn a_build_outside_a_step_clone_is_found() {
        let temp = tempfile::tempdir().expect("tmp"); // lint-tempfile-dir: ok a disposable tree per test
        let root = temp.path();
        let clone = root.join("run/steps/s1/clones/s1-implement-1");
        std::fs::create_dir_all(clone.join("target/debug")).expect("clone build");
        std::fs::write(clone.join("target/debug/liby.rlib"), "").expect("clone rlib");
        std::fs::create_dir_all(root.join("run/steps/s1/notes")).expect("step dir");
        assert_eq!(builds_outside_clones(root), Vec::<PathBuf>::new());
        std::fs::create_dir_all(root.join("run/steps/s1/clone-x/target/debug"))
            .expect("not a clone");
        std::fs::create_dir_all(root.join("run/target/debug")).expect("outside");
        std::fs::write(root.join("run/steps/s1/notes/libx.rlib"), "").expect("rlib");
        let mut found = builds_outside_clones(root);
        found.sort();
        assert_eq!(
            found,
            [
                root.join("run/steps/s1/clone-x/target"),
                root.join("run/steps/s1/notes/libx.rlib"),
                root.join("run/target")
            ]
        );
    }
}
