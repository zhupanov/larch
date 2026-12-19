//! Tests of the `implement-epic` verbs against the in-memory forge, on both
//! forge bindings.

mod add_guard;
mod answers_check;
mod approvals_lift;
mod approvals_read;
mod approvals_restore;
mod caps;
mod checks;
mod checks_after;
mod child_issues;
mod cleanup;
mod clone;
mod compiled;
mod context_slots;
mod context_tiers;
mod continuation_read;
mod continuation_replay;
mod continuation_v2;
mod cost_table;
mod dry_run;
mod epic_homes;
mod epic_locks;
mod fixer_limit;
mod forge_rules;
mod found_v2;
mod gating;
mod grants;
mod handback_v2;
mod land_check;
mod landing_queue;
mod landing_rules;
mod landing_v2;
mod left_jobs;
mod lift_carry;
mod lift_honoured;
mod lift_section;
mod lifts;
mod lifts_landing;
mod limited_run;
mod loop_driver;
mod loop_ledger;
mod merge_in;
mod merge_target;
mod migration;
mod operator_rules;
mod overflow_parts;
mod own_closes;
mod owner_brief_v2;
mod owner_lift;
mod panel_briefs;
mod post_merge_v2;
mod prices;
mod protocol;
mod real_paths;
mod record_once;
mod record_session;
mod reply_left;
mod resume;
mod review_cli;
mod reviewed_gate;
mod risk;
mod round_files;
mod round_post;
mod rows;
mod same;
mod scheduler_v2;
mod scripted_driver;
mod scripted_owner;
mod scripted_session;
mod set_builtins;
mod settle;
mod show;
mod skill_reports;
mod skill_version;
mod split_start;
mod tables_v2;
mod timeline;
mod transcripts;
mod tripwire_v2;
mod v58_fixtures;
mod waitlist_v2;
mod whole_run;
mod work_outside;

use super::{
    Outcome, Run,
    binding::{Pace, set_test_forge},
    bindings::{set_test_env, set_test_var},
    scripted::{Formatted, LocalFuture, MergedTarget, Workspace},
};
use larch_core::implement_epic::{
    ci::{Check, CheckState, Conclusion},
    forge::{ForgeKind, RunForge},
    reformat::Command,
};
use larch_test_support::FakeRunForge;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// A workspace whose results the test chooses.
#[derive(Default)]
pub struct FakeWorkspace {
    pub merge_clean: bool,
    pub formatted: Formatted,
    pub differs: Vec<String>,
    pub merged_target: Option<MergedTarget>,
}

impl Workspace for FakeWorkspace {
    fn merge_target<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: &'a str,
    ) -> LocalFuture<'a, MergedTarget> {
        Box::pin(std::future::ready(
            self.merged_target
                .clone()
                .ok_or_else(|| "no merge-in scripted".to_owned()),
        ))
    }

    fn merge_in<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str) -> LocalFuture<'a, bool> {
        Box::pin(std::future::ready(Ok(self.merge_clean)))
    }

    fn format_branch<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: &'a [Command],
    ) -> LocalFuture<'a, Formatted> {
        Box::pin(std::future::ready(Ok(self.formatted.clone())))
    }

    fn recheck<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: &'a [Command],
    ) -> LocalFuture<'a, Vec<String>> {
        Box::pin(std::future::ready(Ok(self.differs.clone())))
    }
}

/// A done check.
pub fn check(name: &str, conclusion: Conclusion) -> Check {
    Check {
        job: format!("{name}-1"),
        workflow: "ci".to_owned(),
        name: name.to_owned(),
        state: CheckState::Done(conclusion),
        required: true,
        started: Some(0),
        completed: Some(60),
        url: format!("https://ci/{name}"),
        infra: None,
        cause: None,
    }
}

/// Run an async block against the fake forge with a fake clock.
pub fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    larch_adapters::runtime::LarchRuntime::new()
        .expect("runtime")
        .block_on(future)
}

/// One test world: a fake forge of one kind and a run directory.
pub struct World {
    pub forge: Arc<FakeRunForge>,
    pub run: Run,
    pub pace: Pace,
    /// Kept so the scratch directory lives as long as the world.
    _scratch_dir: tempfile::TempDir,
    /// The scratch directory's real path, as `Run::open` resolves it.
    scratch_path: PathBuf,
}

impl World {
    pub fn new(kind: ForgeKind, epic: &str) -> Self {
        let forge = Arc::new(FakeRunForge::new(kind));
        set_test_forge(Some(forge.clone() as Arc<dyn RunForge>));
        super::approvals::set_test_lift(Some((forge.clone(), "forge.test".to_owned())));
        let scratch = tempfile::tempdir().expect("scratch"); // lint-tempfile-dir: ok a disposable run directory per test
        let scratch_path = std::fs::canonicalize(scratch.path()).expect("scratch path");
        set_test_env(Some(
            [(
                "HOME".to_owned(),
                scratch_path.join("home").display().to_string(),
            )]
            .into(),
        ));
        let dir = scratch_path.join("run");
        std::fs::create_dir_all(dir.join("steps")).expect("run dir");
        super::locks::set_test_locks(Some(scratch_path.join("locks")));
        let run = Run { dir };
        run.write("epic", &format!("{epic}\n")).expect("epic");
        run.write("session", "1 20260101T000000Z\n")
            .expect("session");
        Self {
            forge,
            run,
            pace: Pace::fake(1_000_000),
            _scratch_dir: scratch,
            scratch_path,
        }
    }

    pub fn dyn_forge(&self) -> &dyn RunForge {
        self.forge.as_ref()
    }

    pub fn scratch(&self) -> &Path {
        &self.scratch_path
    }

    /// A Claude Code configuration directory under the scratch directory,
    /// named by `CLAUDE_CONFIG_DIR`, holding the loop driver's transcript
    /// `projects/-work/<id>.jsonl` that `CLAUDE_CODE_SESSION_ID` names.
    pub fn claude_session(&self, id: &str) -> PathBuf {
        let config = self.scratch().join("claude");
        let transcript = config.join("projects/-work").join(format!("{id}.jsonl"));
        std::fs::create_dir_all(config.join("projects/-work").join(id).join("subagents"))
            .expect("transcripts");
        std::fs::write(&transcript, "").expect("transcript");
        set_test_var("CLAUDE_CONFIG_DIR", &config.display().to_string());
        set_test_var("CLAUDE_CODE_SESSION_ID", id);
        std::fs::canonicalize(transcript).expect("transcript")
    }
}

impl Drop for World {
    fn drop(&mut self) {
        set_test_forge(None);
        super::approvals::set_test_lift(None);
        super::locks::set_test_locks(None);
        set_test_env(None);
    }
}

/// The panel probe's results with the CLIs in `down` unavailable.
pub fn panel(down: &[&str]) -> Vec<larch_core::implement_epic::panel_pins::ReviewerProbe> {
    use larch_core::implement_epic::panel_pins::{Cli, ReviewerProbe};
    Cli::ALL
        .into_iter()
        .map(|cli| ReviewerProbe {
            cli,
            models: vec!["m".to_owned()],
            unavailable: down
                .contains(&cli.as_str())
                .then(|| format!("{} is down", cli.as_str())),
            billing: cli.billing(false),
            newer: Vec::new(),
        })
        .collect()
}

/// A review in `dir` that the `reviewed` gate passes at `heads` (comma-
/// separated, one per PR): codex's first review, its session, and a compiled
/// list with nothing blocking.
pub fn reviewed_at(dir: &Path, heads: &str) {
    for (name, text) in [
        (
            "findings-1-codex.md",
            format!("heads: {heads}\n\n## 1. not blocking: a nit\n\ntext\n"),
        ),
        ("findings-1.md", format!("heads: {heads}\n")),
        ("session-codex.md", "thread-0123456789\n".to_owned()),
    ] {
        std::fs::write(dir.join(name), text).expect("review file");
    }
}

/// [`reviewed_at`] the heads of the hand-back `text`, when it names any.
pub fn reviewed_for(dir: &Path, text: &str) {
    let head = text.lines().find_map(|line| line.strip_prefix("head: "));
    if let Some(heads) = head.filter(|heads| *heads != "-") {
        reviewed_at(dir, heads);
    }
}

/// The lines of a successful outcome.
pub fn lines(outcome: Result<Outcome, String>) -> Vec<String> {
    let outcome = outcome.expect("verb");
    assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
    outcome.lines
}

/// References on the given forge: issue, change, and epic forms.
pub struct Names {
    pub app: &'static str,
    pub lib: &'static str,
    pub epic: &'static str,
    pub change: char,
}

pub const fn names(kind: ForgeKind) -> Names {
    match kind {
        ForgeKind::GitHub => Names {
            app: "a/app",
            lib: "a/lib",
            epic: "a/app#1",
            change: '#',
        },
        ForgeKind::GitLab => Names {
            app: "g/app",
            lib: "g/lib",
            epic: "g&1",
            change: '!',
        },
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::super::{
        Run,
        looping::{pin_protocol, prepare, read_template, session_template},
    };
    use std::{collections::BTreeMap, fs, path::Path};

    const TEMPLATE: &str = "Session {{session}} of {{epic}}.\n";
    const V2_TEMPLATE: &str = "Session {{session}} of {{epic}}, protocol {{protocol}}.\n";

    fn lookup(protocol: Option<&str>) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = protocol
            .map(|value| ("LARCH_IMPLEMENT_EPIC_PROTOCOL".to_owned(), value.to_owned()))
            .into_iter()
            .collect();
        move |name| map.get(name).cloned()
    }

    /// A plugin root with protocol 1's session brief, and protocol 2's when `v2`.
    fn plugin_root(v2: bool) -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("tmp");
        let references = root.path().join("skills/implement-epic/references");
        fs::create_dir_all(references.join("v2")).expect("references");
        fs::write(references.join("session.md"), TEMPLATE).expect("brief");
        if v2 {
            fs::write(references.join("v2/session.md"), V2_TEMPLATE).expect("v2 brief");
        }
        root
    }

    fn start(dir: &Path, setting: Option<&str>) -> Result<Vec<String>, String> {
        let root = plugin_root(true);
        let (_, path) = pin_protocol(dir, root.path(), lookup(setting))?;
        let template = fs::read_to_string(path).expect("template");
        prepare(dir, "o/r#1", None, "steps none", &template, dir)
    }

    #[test]
    fn a_new_loop_with_the_setting_one_is_protocol_one_with_todays_eight_lines() {
        let temp = tempfile::tempdir().expect("tmp");
        let lines = start(temp.path(), Some("1")).expect("start");
        assert_eq!(
            fs::read_to_string(temp.path().join("protocol")).expect("pin"),
            "1\n"
        );
        assert_eq!(lines.len(), 8, "{lines:?}");
        assert!(lines[0].starts_with("loop "), "{lines:?}");
        assert_eq!(lines[1], "session 1");
        assert_eq!(
            fs::read_to_string(temp.path().join("session-1-brief.md")).expect("brief"),
            "Session 1 of o/r#1.\n"
        );
    }

    /// #9211: `2`, unset or blank pins a new loop to protocol 2.
    #[test]
    fn a_new_loop_under_protocol_two_pins_two() {
        let root = plugin_root(true);
        for setting in [Some("2"), None, Some(""), Some(" ")] {
            let temp = tempfile::tempdir().expect("tmp");
            assert_eq!(
                pin_protocol(temp.path(), root.path(), lookup(setting)).map(|pinned| pinned.0),
                Ok(2),
                "{setting:?}"
            );
            assert_eq!(
                fs::read_to_string(temp.path().join("protocol")).expect("pin"),
                "2\n"
            );
        }
    }

    #[test]
    fn the_pin_outlives_a_changed_setting_and_a_version_58_loop_stays_protocol_one() {
        let temp = tempfile::tempdir().expect("tmp");
        start(temp.path(), Some("1")).expect("first");
        let second = start(temp.path(), Some("2")).expect("second");
        assert_eq!(second.len(), 8, "{second:?}");
        assert_eq!(second[1], "session 2");

        let old = tempfile::tempdir().expect("tmp");
        fs::write(old.path().join("sessions"), "1\n").expect("sessions");
        let root = plugin_root(true);
        for setting in [Some("2"), None] {
            assert_eq!(
                pin_protocol(old.path(), root.path(), lookup(setting)).map(|pinned| pinned.0),
                Ok(1)
            );
        }
        assert!(!old.path().join("protocol").exists());
    }

    #[test]
    fn a_malformed_setting_or_pin_is_refused() {
        let root = plugin_root(true);
        for value in ["3", "two"] {
            let temp = tempfile::tempdir().expect("tmp");
            assert_eq!(
                pin_protocol(temp.path(), root.path(), lookup(Some(value))),
                Err("LARCH_IMPLEMENT_EPIC_PROTOCOL must be 1 or 2".to_owned())
            );
            assert!(!temp.path().join("protocol").exists());
        }
        let temp = tempfile::tempdir().expect("tmp");
        fs::write(temp.path().join("protocol"), "3\n").expect("pin");
        assert!(pin_protocol(temp.path(), root.path(), lookup(None)).is_err());
    }

    #[test]
    fn a_refused_protocol_two_start_leaves_no_pin() {
        let root = plugin_root(false);
        let temp = tempfile::tempdir().expect("tmp");
        assert_eq!(
            pin_protocol(temp.path(), root.path(), lookup(Some("2"))),
            Err("protocol 2 has no session brief in this larch".to_owned())
        );
        assert!(!temp.path().join("protocol").exists());
        assert_eq!(
            pin_protocol(temp.path(), root.path(), lookup(Some("1"))).map(|pinned| pinned.0),
            Ok(1)
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("protocol")).expect("pin"),
            "1\n"
        );
    }

    #[test]
    fn protocol_two_needs_its_own_session_brief() {
        let root = tempfile::tempdir().expect("tmp");
        let references = root.path().join("skills/implement-epic/references");
        assert_eq!(
            session_template(root.path(), 1),
            Ok(references.join("session.md"))
        );
        assert_eq!(
            session_template(root.path(), 2),
            Err("protocol 2 has no session brief in this larch".to_owned())
        );
        fs::create_dir_all(references.join("v2")).expect("v2");
        fs::write(references.join("v2/session.md"), V2_TEMPLATE).expect("brief");
        assert_eq!(
            session_template(root.path(), 2),
            Ok(references.join("v2/session.md"))
        );
    }

    #[test]
    fn protocol_two_fills_the_plugin_root_into_the_session_brief() {
        let root = Path::new("/tmp/x/larch/58.1.0");
        let temp = tempfile::tempdir().expect("tmp");
        let template = temp.path().join("session.md");
        fs::write(
            &template,
            "Session {{session}}: `\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" implement-epic loop-end`.\n",
        )
        .expect("template");
        for (protocol, shown) in [(1, "${CLAUDE_PLUGIN_ROOT}"), (2, "/tmp/x/larch/58.1.0")] {
            let dir = tempfile::tempdir().expect("tmp");
            let text = read_template(&template, protocol, root).expect("template");
            prepare(dir.path(), "o/r#1", None, "steps none", &text, dir.path()).expect("prepare");
            let brief = fs::read_to_string(dir.path().join("session-1-brief.md")).expect("brief");
            assert_eq!(
                brief,
                format!("Session 1: `\"{shown}/scripts/larch.sh\" implement-epic loop-end`.\n")
            );
            assert_eq!(
                larch_core::implement_epic::brief::lint_filled(&brief).is_empty(),
                protocol == 2
            );
        }
        let refused = read_template(&template, 2, Path::new("/tmp/x\"y")).expect_err("refused");
        assert!(refused.contains("/tmp/x\"y"), "{refused}");
    }

    #[test]
    fn a_protocol_two_start_refuses_a_bad_root_before_it_pins() {
        let temp = tempfile::tempdir().expect("tmp");
        let root = temp.path().join("a b");
        let references = root.join("skills/implement-epic/references/v2");
        fs::create_dir_all(&references).expect("references");
        fs::write(references.join("session.md"), V2_TEMPLATE).expect("v2 brief");
        let dir = temp.path().join("loop");
        fs::create_dir(&dir).expect("loop");
        let refused = pin_protocol(&dir, &root, lookup(Some("2"))).expect_err("refused");
        assert!(refused.contains("a b"), "{refused}");
        assert!(!dir.join("protocol").exists());
    }

    #[test]
    fn a_run_without_a_protocol_file_is_protocol_one() {
        let temp = tempfile::tempdir().expect("tmp");
        let run = Run {
            dir: temp.path().to_path_buf(),
        };
        assert_eq!(run.protocol(), Ok(1));
        run.write("protocol", "2\n").expect("write");
        assert_eq!(run.protocol(), Ok(2));
        run.write("protocol", "9\n").expect("write");
        assert!(run.protocol().is_err());
    }
}
