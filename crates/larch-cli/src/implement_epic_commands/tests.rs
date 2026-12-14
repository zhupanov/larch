//! Tests of the `implement-epic` verbs against the in-memory forge, on both
//! forge bindings.

mod dry_run;
mod forge_rules;
mod landing_rules;
mod merge_in;
mod resume;

use super::{
    Outcome, Run,
    binding::{Pace, set_test_forge},
    scripted::{Formatted, LocalFuture, MergedTarget, Workspace},
};
use larch_core::implement_epic::{
    ci::{Check, CheckState, Conclusion},
    forge::{ForgeKind, RunForge},
    reformat::Command,
};
use larch_test_support::FakeRunForge;
use std::{path::Path, sync::Arc};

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
    scratch_dir: tempfile::TempDir,
}

impl World {
    pub fn new(kind: ForgeKind, epic: &str) -> Self {
        let forge = Arc::new(FakeRunForge::new(kind));
        set_test_forge(Some(forge.clone() as Arc<dyn RunForge>));
        let scratch = tempfile::tempdir().expect("scratch"); // lint-tempfile-dir: ok a disposable run directory per test
        let dir = scratch.path().join("run");
        std::fs::create_dir_all(dir.join("steps")).expect("run dir");
        let run = Run { dir };
        run.write("epic", &format!("{epic}\n")).expect("epic");
        run.write("session", "1 20260101T000000Z\n")
            .expect("session");
        Self {
            forge,
            run,
            pace: Pace::fake(1_000_000),
            scratch_dir: scratch,
        }
    }

    pub fn dyn_forge(&self) -> &dyn RunForge {
        self.forge.as_ref()
    }

    pub fn scratch(&self) -> &Path {
        self.scratch_dir.path()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        set_test_forge(None);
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
