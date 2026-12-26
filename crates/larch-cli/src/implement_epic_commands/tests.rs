//! Tests of the `implement-epic` verbs against the in-memory forge, on both
//! forge bindings.

mod add_guard;
mod answers_check;
mod approvals_lift;
mod approvals_read;
mod approvals_restore;
mod attempts;
mod caps;
mod checks;
mod checks_after;
mod child_issues;
mod chore_recovery;
mod cleanup;
mod clone;
mod comment_writers;
mod compiled;
mod context_slots;
mod context_tiers;
mod continuation_read;
mod continuation_replay;
mod continuation_v2;
mod cost_table;
mod deadlines;
mod dry_run;
mod elsewhere;
mod epic_homes;
mod epic_locks;
mod fixer_limit;
mod forge_rules;
mod found_v2;
mod gating;
mod grants;
mod handback_v2;
mod interrupted_lifts;
mod kept_installation;
mod land_check;
mod landing_queue;
mod landing_rules;
mod landing_v2;
mod late_ci;
mod left_jobs;
mod lift_carry;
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
mod publications;
mod publishing;
mod question_identity;
mod real_paths;
mod real_trees;
mod record_once;
mod record_session;
mod recovering;
mod reformat_proof;
mod reply_left;
mod resume;
mod review_cli;
mod reviewed_gate;
mod risk;
mod round_files;
mod rows;
mod same;
mod scheduler_v2;
mod scripted_access;
mod scripted_driver;
mod scripted_owner;
mod scripted_session;
mod set_builtins;
mod settle;
mod show;
mod skill_reports;
mod skill_version;
mod spied_clis;
mod split_start;
mod tables_v2;
mod timeline;
mod transcripts;
mod trip_outcomes;
mod tripwire_v2;
mod v58_fixtures;
mod waitlist_v2;
mod whole_run;
mod work_outside;

use super::{
    Outcome, Run,
    binding::{Pace, set_test_forge},
    bindings::{set_test_env, set_test_var},
    scripted::{Compared, Formatted, LocalFuture, MergedTarget, Workspace, reformat_recheck},
};
use larch_core::implement_epic::{
    ci::{Check, CheckState, Conclusion, Optional, Producer},
    forge::{ChangeState, ForgeKind, RunForge},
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
    /// Why the formatters fail on the merge base.
    pub recheck_fails: Option<String>,
    pub merged_target: Option<MergedTarget>,
    /// How often a branch was formatted and pushed.
    pub pushed: std::sync::atomic::AtomicU32,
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
        self.pushed
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Box::pin(std::future::ready(Ok(self.formatted.clone())))
    }

    fn recheck<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: &'a [Command],
    ) -> LocalFuture<'a, Compared> {
        let made = Compared {
            paths: self.differs.clone(),
            rest: "rest".to_owned(),
        };
        Box::pin(std::future::ready(
            self.recheck_fails.clone().map_or(Ok(made), Err),
        ))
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
        producer: Producer::Unknown,
        optional: Optional::No,
    }
}

/// Run an async block against the fake forge with a fake clock.
pub fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    larch_adapters::runtime::LarchRuntime::new()
        .expect("runtime")
        .block_on(future)
}

/// `reformat_recheck` on the step's PR as the fake forge gives it now.
pub fn rechecked(
    world: &World,
    workspace: &FakeWorkspace,
    step: &str,
) -> Result<Vec<String>, String> {
    let (forge, pace, run) = (world.dyn_forge(), &world.pace, &world.run);
    let table = run.table()?;
    let pr = table.get(step).and_then(|step| step.mr.first());
    let change = block_on(forge.read_change(pr.ok_or("the step has no PR")?));
    let change = change.map_err(|error| error.to_string())?;
    block_on(reformat_recheck(forge, pace, run, workspace, step, change))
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

    /// Hold the run to an installation of its own (#9735): a plugin root
    /// under the scratch directory, and the loop that pins it.
    pub fn keep_installation(&self) {
        let root = self.scratch().join("plugin");
        let brief = root.join("skills/implement-epic/references/v2/owner.md");
        std::fs::create_dir_all(brief.parent().expect("parent")).expect("plugin");
        std::fs::write(brief, "An owner.\n").expect("brief");
        set_test_var("CLAUDE_PLUGIN_ROOT", &root.display().to_string());
        let looped = self.scratch().join("loop");
        super::installation::keep_running(&looped, &self.run.epic(), &root);
        for (name, text) in [
            ("epic", format!("{}\n", self.run.epic())),
            ("protocol", "2\n".to_owned()),
        ] {
            std::fs::write(looped.join(name), text).expect("loop file");
        }
        super::installation::keep_in_run(&looped, &self.run.dir).expect("copy");
        self.run
            .write("run.tsv", &format!("loop\t{}\n", looped.display()))
            .expect("run.tsv");
    }

    /// A PR the forge shows merged at `head` as `commit`.
    pub fn add_merged(&self, pr: &str, branch: &str, head: &str, commit: &str) {
        self.forge.add_change(pr, branch, head);
        let mut state = self.forge.state();
        let change = state.changes.get_mut(pr).expect("change");
        change.state = ChangeState::Merged;
        change.merge_commit = Some(commit.to_owned());
        drop(state);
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
    use larch_core::implement_epic::panel_pins::{Cli, PanelPins, ReviewerProbe};
    let pins = PanelPins::shipped().expect("the shipped pins");
    Cli::ALL
        .into_iter()
        .map(|cli| ReviewerProbe {
            cli,
            models: pins.models(cli),
            unavailable: down
                .contains(&cli.as_str())
                .then(|| format!("{} is down", cli.as_str())),
            billing: cli.billing(larch_core::accounts::AccountRoute::Login),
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
            format!("heads: {heads}\n\nresult: none\n"),
        ),
        ("triage-1.md", format!("heads: {heads}\nreviewers: codex\n")),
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
        looping::{read_template, session_template},
    };
    use std::{fs, path::Path};

    #[test]
    fn protocol_two_needs_its_own_session_brief() {
        let root = tempfile::tempdir().expect("tmp");
        let references = root.path().join("skills/implement-epic/references");
        // Version 58's session brief is no session brief of this larch.
        fs::create_dir_all(references.join("v2")).expect("v2");
        fs::write(references.join("session.md"), "Session {{session}}.\n").expect("v1");
        assert_eq!(
            session_template(root.path()),
            Err("protocol 2 has no session brief in this larch".to_owned())
        );
        fs::write(references.join("v2/session.md"), "Session {{session}}.\n").expect("brief");
        assert_eq!(
            session_template(root.path()),
            Ok(references.join("v2/session.md"))
        );
    }

    #[test]
    fn the_session_brief_gets_the_plugin_root_filled_in() {
        let temp = tempfile::tempdir().expect("tmp");
        let template = temp.path().join("session.md");
        fs::write(
            &template,
            "Session {{session}}: `\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" implement-epic loop-end`.\n",
        )
        .expect("template");
        assert_eq!(
            read_template(&template, Path::new("/tmp/x/larch/59.0.0")),
            Ok("Session {{session}}: `\"/tmp/x/larch/59.0.0/scripts/larch.sh\" implement-epic loop-end`.\n".to_owned())
        );
        let refused = read_template(&template, Path::new("/tmp/x\"y")).expect_err("refused");
        assert!(refused.contains("/tmp/x\"y"), "{refused}");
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
