//! Runs the calls of protocol 3's reviewers (#9552), whatever their duty.
//!
//! Each call first waits for a place at its CLI, then for its clone. Only then
//! is its launch put on record and its time counted. The place is held until
//! the call returned and its processes ended.

use super::{
    CallEnvironment, Stop, apart, looping, require_vendor, run_call_by, still_admitted,
    vendor_handle,
};
use crate::{
    implement_epic_commands::{
        Run,
        account::EpicAccount,
        admission::{Place, Places},
        programs::{handed_on, programs_watched},
    },
    review_engine_commands::driving::Brought,
};
use larch_adapters::{runtime::LarchRuntime, vendor_reviewers::PanelCall};
use larch_core::{
    implement_epic::{panel_pins::Cli, settings::ProbeLimits, staging::prompt},
    review_engine::{
        call::{CallId, Duty},
        conversation::Launch,
        subject::Digest,
    },
    reviewer_panel::PanelUsage,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError, mpsc::channel},
    thread,
};
use tokio::sync::watch;

/// Whose calls these are, and what they run with.
pub struct Launching<'a> {
    pub run: &'a Run,
    /// Whose turn it is among the children that wait for places.
    pub child: &'a str,
    /// The clone that the call's reviewer reads, at the head under review. It is
    /// the same one for all calls of a conversation: Claude Code finds a session
    /// only in the directory that it began in.
    pub clone: &'a (dyn Fn(&CallId) -> Result<PathBuf, String> + Sync),
    pub limits: &'a ProbeLimits,
    /// Those of a search, where it has its own.
    pub searches: Option<&'a ProbeLimits>,
    pub given: &'a CallEnvironment,
    /// Turns true when the command is to stop, as [`stoppable`] has it.
    pub stop: watch::Receiver<bool>,
    /// Why no other call may start, looked at while one waits, too.
    pub over: Option<&'a (dyn Fn() -> Option<String> + Sync)>,
    ready: Mutex<BTreeMap<CallId, Ready>>,
}

/// A call that may start.
struct Ready {
    place: Place,
    clone: PathBuf,
}

impl<'a> Launching<'a> {
    pub const fn new(
        (run, child): (&'a Run, &'a str),
        clone: &'a (dyn Fn(&CallId) -> Result<PathBuf, String> + Sync),
        (limits, given): (&'a ProbeLimits, &'a CallEnvironment),
        stop: watch::Receiver<bool>,
    ) -> Self {
        Self {
            run,
            child,
            clone,
            limits,
            searches: None,
            given,
            stop,
            over: None,
            ready: Mutex::new(BTreeMap::new()),
        }
    }

    /// How long a call with this duty may take.
    pub fn limits_of(&self, duty: Duty) -> &ProbeLimits {
        let own = self.searches.filter(|_| duty == Duty::Search);
        own.unwrap_or(self.limits)
    }

    fn goes_on(&self) -> bool {
        !*self.stop.borrow() && self.over.is_none_or(|over| over().is_none())
    }

    fn stopped(&self, call: &CallId) -> String {
        (self.over.and_then(|over| over()))
            .unwrap_or_else(|| format!("the command was stopped before {call} started"))
    }

    /// Wait for the place of `call`, then make its clone. It is
    /// [`Ledger::admit`](crate::review_engine_commands::driving::Ledger::admit).
    ///
    /// # Errors
    /// Why the call can't start. It has no place then.
    pub fn admit(&self, call: &CallId, launch: &Launch) -> Result<(), String> {
        let goes_on = || self.goes_on();
        let stopped = || self.stopped(call);
        let places = Places::of(&self.run.epic(), launch.runs_on.setup.cli)?;
        let (first, name) = (call.duty != Duty::Search, call.to_string());
        let place = places.wait((self.child, &name), first, &goes_on)?;
        let place = place.ok_or_else(stopped)?;
        // It may have waited for long.
        require_vendor(&self.given.accounts, launch.runs_on.setup.cli)?;
        still_admitted(self.run, Cli::from(launch.runs_on.setup.cli))?;
        let clone = (self.clone)(call).map_err(|why| format!("its clone: {why}"))?;
        if !goes_on() {
            return Err(stopped());
        }
        let ready = Ready { place, clone };
        self.ready().insert(call.clone(), ready);
        Ok(())
    }

    /// Run the call that [`Self::admit`] let in, with the files in `stage`.
    ///
    /// # Errors
    /// Why nothing was started.
    pub fn launch(&self, call: &CallId, launch: &Launch, stage: &Path) -> Result<Brought, String> {
        let ready = self.ready().remove(call);
        let ready = ready.ok_or_else(|| format!("{call} has no place"))?;
        if !self.goes_on() {
            return Err(self.stopped(call));
        }
        let setup = &launch.runs_on.setup;
        let cli = Cli::from(setup.cli);
        let session = (launch.resume.as_deref())
            .map(|id| vendor_handle(cli, "the conversation", id))
            .transpose()?;
        let clone = fs::canonicalize(&ready.clone)
            .map_err(|error| format!("{}: {error}", ready.clone.display()))?;
        let name = format!("call-{}", &Digest::of(&call.to_string()).as_str()[..16]);
        let scratch = clone.join(".git").join("scratch");
        let (stage, output) = apart::write_stage(&scratch, &name, &files(stage)?)?;
        let panel_call = PanelCall {
            cli,
            model: &setup.model,
            effort: setup.effort.as_deref().unwrap_or("-"),
            workdir: &clone,
            prompt: &prompt(&stage.to_string_lossy(), &clone.to_string_lossy()),
            session: session.as_ref(),
            limits: self.limits_of(call.duty),
            output_dir: &output,
            environment: &self.given.variables,
            codex_env_key: self.given.codex_env_key,
            codex_route: self.given.codex_route,
            // The conversation keeps each thread's total and takes it off.
            codex_baseline: PanelUsage::default(),
        };
        ready.place.starting()?;
        // The files and the place took their time.
        if !self.goes_on() {
            return Err(self.stopped(call));
        }
        let runner = programs_watched(Some(ready.place.watch()));
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        let mut stop = self.stop.clone();
        let called = runtime.block_on(async {
            let stopped = async move {
                // Without a sender nobody can stop it any more.
                if stop.wait_for(|stop| *stop).await.is_err() {
                    std::future::pending::<()>().await;
                }
            };
            run_call_by(&runner, &panel_call, &mut Stop::new(stopped)).await
        })?;
        if let Some(id) = &called.result.session_id
            && let Err(why) = EpicAccount::of(self.run)?.keep_conversation(id)
        {
            // Its next call begins a new session.
            eprintln!("the session of {call} was not kept: {why}");
        }
        Ok(called.result.into())
    }

    /// Free the place of `call` if [`Self::launch`] didn't come to it.
    pub fn leave(&self, call: &CallId) {
        let left = self.ready().remove(call);
        drop(left);
    }

    fn ready(&self) -> std::sync::MutexGuard<'_, BTreeMap<CallId, Ready>> {
        self.ready.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Every file below `stage`, by its path there.
fn files(stage: &Path) -> Result<Vec<(String, String)>, String> {
    let mut files = Vec::new();
    let mut below = vec![stage.to_path_buf()];
    while let Some(dir) = below.pop() {
        let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", dir.display());
        for entry in fs::read_dir(&dir).map_err(|error| failed(&error))? {
            let path = entry.map_err(|error| failed(&error))?.path();
            if path.is_dir() {
                below.push(path);
                continue;
            }
            let name = path.strip_prefix(stage).map_err(|error| failed(&error))?;
            let text = fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            files.push((name.to_string_lossy().into_owned(), text));
        }
    }
    Ok(files)
}

/// Do `work` while `TERM`, `INT` and `HUP` end nothing, but turn what it is
/// given true.
///
/// # Errors
/// The signals can't be waited for.
pub fn stoppable<T>(work: impl FnOnce(watch::Receiver<bool>) -> T) -> Result<T, String> {
    let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
    let (stop, stopped) = watch::channel(false);
    let (done, over) = watch::channel(false);
    let (caught, catches) = channel();
    Ok(thread::scope(|scope| {
        let mut over = over;
        scope.spawn(handed_on(move || {
            runtime.block_on(async {
                let signals = looping::stop_signals();
                let _ = caught.send(());
                let Some(signals) = signals else { return };
                tokio::select! {
                    () = signals => {
                        let _ = stop.send(true);
                        // The calls look at it for as long as they run.
                        let _ = over.changed().await;
                    }
                    _ = over.changed() => {}
                }
            });
        }));
        let _ = catches.recv();
        let given = work(stopped);
        drop(done);
        given
    }))
}
