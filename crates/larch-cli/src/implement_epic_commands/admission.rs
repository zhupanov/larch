//! The places of the reviewers' CLIs, over all processes of a run (#9552).
//!
//! Each CLI has one file for an epic on a machine, changed under a lock. Every
//! waiting call looks at it again and again, takes out whom a killed command
//! left behind and gives the free places away, so nobody has to be there for
//! the others.

use super::{
    bindings::{env, process_host, state_dir},
    programs::{handed_on, joined},
    round_files::write_durable,
};
use crate::run_and_debug_commands::review::made_and_held;
use larch_core::{
    ProcessBirthIdentityProbeOutput, ProcessEvent, ProcessEventKind, ProcessIdentityHost,
    ProcessObserver, ProcessRow, VendorProgram, hex_lower,
    implement_epic::{
        reviewer_admission::{Ends, Process, Queue, Stage},
        settings::places_setting,
    },
};
use sha2::{Digest as _, Sha256};
use std::{
    fs,
    io::ErrorKind,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{RecvTimeoutError, Sender, channel},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// The file of a CLI's calls, in its directory.
const QUEUE: &str = "calls.json";
/// Between two looks of a waiting call; shorter in the tests.
const POLL: Duration = Duration::from_millis(if cfg!(test) { 5 } else { 500 });

/// Between two looks of a launcher for what its programs started.
const LOOK: Duration = Duration::from_secs(1);

/// The machine's processes.
struct Machine(std::rc::Rc<dyn ProcessIdentityHost>);

impl Ends for Machine {
    fn ended(&self, process: &Process) -> bool {
        match self.0.probe_process_birth_identity(process.pid) {
            ProcessBirthIdentityProbeOutput::Missing => true,
            // Another process has the number now.
            ProcessBirthIdentityProbeOutput::Identity(birth) => {
                birth.is_valid() && birth != process.birth || self.0.process_is_zombie(process.pid)
            }
            ProcessBirthIdentityProbeOutput::Error
            | ProcessBirthIdentityProbeOutput::Unsupported => false,
        }
    }

    fn table(&self) -> Option<Vec<ProcessRow>> {
        self.0.process_table()
    }
}

/// The process `pid`, while it is there.
fn process(pid: i32) -> Option<Process> {
    match process_host().probe_process_birth_identity(pid) {
        ProcessBirthIdentityProbeOutput::Identity(birth) if birth.is_valid() => {
            Some(Process { pid, birth })
        }
        _ => None,
    }
}

/// The places of one CLI for the calls of an epic.
#[derive(Clone, Debug)]
pub struct Places {
    dir: PathBuf,
    count: usize,
    launcher: Process,
}

impl Places {
    /// Those of `cli` for `epic`.
    ///
    /// # Errors
    /// A setting that is no number of places, no state directory, and a process
    /// that can't tell its own identity.
    pub fn of(epic: &str, cli: VendorProgram) -> Result<Self, String> {
        let count = places_setting(cli, env)?;
        let epic = hex_lower(&Sha256::digest(epic));
        let own = i32::try_from(std::process::id()).ok().and_then(process);
        Ok(Self {
            dir: state_dir()?
                .join("places")
                .join(epic)
                .join(cli.executable()),
            count,
            launcher: own.ok_or("this process can't read when it was started")?,
        })
    }

    /// Change the calls under their lock, once what runs was looked at and those
    /// whose launchers were killed are out, and give the free places away.
    fn change<T>(
        &self,
        machine: &Machine,
        change: impl FnOnce(&mut Queue) -> T,
    ) -> Result<T, String> {
        self.held(|queue| {
            queue.look(machine);
            queue.reclaim(machine);
            let changed = change(queue);
            queue.give(self.count);
            changed
        })
    }

    /// Change the calls under their lock.
    fn held<T>(&self, change: impl FnOnce(&mut Queue) -> T) -> Result<T, String> {
        let file = self.dir.join(QUEUE);
        let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", file.display());
        let _held = made_and_held(&self.dir)?;
        let mut queue: Queue = match fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str(&text).map_err(|error| failed(&error))?,
            Err(error) if error.kind() == ErrorKind::NotFound => Queue::default(),
            Err(error) => return Err(failed(&error)),
        };
        let before = queue.clone();
        queue.booted(&self.launcher.birth);
        let changed = change(&mut queue);
        if queue != before {
            let text = serde_json::to_string_pretty(&queue).map_err(|error| failed(&error))?;
            write_durable(&self.dir, QUEUE, text.as_bytes(), None)?;
        }
        Ok(changed)
    }

    /// Wait for a place for `call` of `child`, however long that takes. `None`
    /// once `goes_on` says no. `first` marks a position, a check or a judge's.
    ///
    /// Call it, and drop the place, outside an asynchronous runtime.
    ///
    /// # Errors
    /// The file of the calls can't be read or written.
    pub fn wait(
        &self,
        (child, call): (&str, &str),
        first: bool,
        goes_on: &dyn Fn() -> bool,
    ) -> Result<Option<Place>, String> {
        let machine = Machine(process_host());
        let launcher = self.launcher.clone();
        let number = self.change(&machine, |queue| queue.join(child, call, first, launcher))?;
        // It gives the ticket back on every way out.
        let mut place = Place {
            places: self.clone(),
            number,
            looks: None,
        };
        loop {
            let stage = self.change(&machine, |queue| {
                queue.ticket(number).map(|ticket| ticket.stage.clone())
            })?;
            match stage {
                Some(Stage::Waiting) if goes_on() => thread::sleep(POLL),
                Some(Stage::Waiting) => return Ok(None),
                Some(_) => {
                    place.looks = Some(self.clone().looking());
                    return Ok(Some(place));
                }
                None => return Err(format!("{call} is no more among the waiting calls")),
            }
        }
    }

    /// Look at what runs again and again, until the sender is dropped.
    fn looking(self) -> (Sender<()>, JoinHandle<()>) {
        let (stop, stopped) = channel();
        let look = move || {
            let machine = Machine(process_host());
            while stopped.recv_timeout(LOOK) == Err(RecvTimeoutError::Timeout) {
                if let Err(why) = self.held(|queue| queue.look(&machine)) {
                    eprintln!("the programs at the reviewers' places were not looked at: {why}");
                }
            }
        };
        (stop, thread::spawn(handed_on(look)))
    }

    /// The calls that keep a place because nobody knows whether they run: their
    /// launchers were killed just as they started a program.
    ///
    /// # Errors
    /// As [`Self::wait`].
    pub fn uncertain(&self) -> Result<Vec<String>, String> {
        let machine = Machine(process_host());
        self.change(&machine, |queue| {
            let calls = queue.uncertain(&machine);
            calls.map(|ticket| ticket.call.clone()).collect()
        })
    }

    /// Give the place of `call` back, whose launch its owner counts as lost.
    ///
    /// # Errors
    /// As [`Self::wait`].
    pub fn forget(&self, call: &str) -> Result<(), String> {
        let machine = Machine(process_host());
        self.change(&machine, |queue| queue.forget(call, &machine))
    }
}

/// A place that a call has until this is dropped, and then for as long as a
/// process of its program is left.
#[derive(Debug)]
pub struct Place {
    places: Places,
    number: u64,
    /// The looks while it is held, and what ends them.
    looks: Option<(Sender<()>, JoinHandle<()>)>,
}

impl Place {
    /// Say that a program is about to start here. From now on the place is
    /// given back only when the call returned or its program ended.
    ///
    /// # Errors
    /// It can't be recorded, so nothing may be started.
    pub fn starting(&self) -> Result<(), String> {
        self.at(Stage::Starting)
    }

    /// What records each program that the call starts here.
    #[must_use]
    pub fn watch(&self) -> Arc<dyn ProcessObserver> {
        Arc::new(Watch(self.places.clone(), self.number))
    }

    /// End the looks.
    fn look_no_more(&mut self) {
        if let Some((stop, looks)) = self.looks.take() {
            drop(stop);
            if looks.join().is_err() {
                eprintln!("the looks at a reviewer's place panicked");
            }
        }
    }

    fn at(&self, stage: Stage) -> Result<(), String> {
        (self.places).held(|queue| queue.at(self.number, stage))?
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.look_no_more();
        let machine = Machine(process_host());
        let given = (self.places).change(&machine, |queue| queue.give_back(self.number));
        if let Err(why) = given {
            // It is reclaimed once this process ends.
            eprintln!("a reviewer's place was not given back: {why}");
        }
    }
}

struct Watch(Places, u64);

impl Watch {
    fn record(&self, change: impl FnOnce(&mut Queue) -> Result<(), String>) {
        if let Err(why) = self.0.held(change).and_then(|recorded| recorded) {
            eprintln!("the program at a reviewer's place was not recorded: {why}");
        }
    }
}

impl ProcessObserver for Watch {
    fn observe(&self, event: ProcessEvent) {
        if event.kind() == ProcessEventKind::Started {
            self.record(|queue| queue.at(self.1, Stage::Starting));
        }
    }

    fn spawned(&self, pid: i32) {
        // It is called within an asynchronous runtime, where the host, which has
        // one of its own, can't be dropped.
        let asked = thread::scope(|scope| {
            scope
                .spawn(handed_on(|| process_host().process_table()))
                .join()
        });
        match joined(asked, "the look at a started program") {
            Ok(Some(rows)) => self.record(|queue| queue.runs(self.1, pid, &rows)),
            // Its start stays uncertain: its launcher tells how it ended.
            Ok(None) => {}
            Err(why) => eprintln!("{why}"),
        }
    }
}

#[cfg(test)]
mod admission_tests {
    use super::{POLL, Place, Places, Process, Stage, process};
    use crate::implement_epic_commands::bindings::{set_test_env, set_test_processes};
    use larch_core::{ProcessEvent, ProcessEventKind, VendorProgram};
    use larch_test_support::{FakeProcesses, OnTerm};
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };

    fn places(dir: &tempfile::TempDir, count: usize, launcher: Process) -> Places {
        Places {
            dir: dir.path().join("codex"),
            count,
            launcher,
        }
    }

    fn own() -> Process {
        process(i32::try_from(std::process::id()).expect("pid")).expect("identity")
    }

    /// The machine's processes for this test, and what starts one there.
    fn machine() -> (Arc<FakeProcesses>, impl Fn() -> Process) {
        let processes = Arc::new(FakeProcesses::default());
        set_test_processes(Some(processes.clone()));
        let table = processes.clone();
        let start = move || {
            let pid = table.start(std::path::Path::new("/"), OnTerm::Ends);
            process(pid).expect("identity")
        };
        (processes, start)
    }

    /// What a killed launcher leaves: its looks end, and it drops nothing.
    fn killed(mut place: Place) {
        place.look_no_more();
        std::mem::forget(place);
    }

    /// A place at once, or none.
    fn now(places: &Places, call: &str) -> Option<Place> {
        places.wait(("a", call), false, &|| false).expect("wait")
    }

    /// Acceptance 3: a killed launcher's place is taken while its reviewer runs,
    /// and is given back once.
    #[test]
    fn a_reviewer_outlives_its_launcher_at_its_place() {
        let dir = tempfile::tempdir().expect("dir");
        let (processes, start) = machine();
        let (launcher, reviewer) = (start(), start());
        let first = places(&dir, 1, launcher.clone());
        let place = now(&first, "first").expect("place");
        let watch = place.watch();
        watch.observe(ProcessEvent::new(
            ProcessEventKind::Started,
            "codex",
            None,
            0,
            0,
        ));
        watch.spawned(reviewer.pid);
        killed(place);
        processes.end(launcher.pid);
        let other = places(&dir, 1, start());
        assert!(now(&other, "second").is_none());
        assert_eq!(other.uncertain().expect("read"), Vec::<String>::new());
        processes.end(reviewer.pid);
        let second = now(&other, "second").expect("the place is free");
        assert!(now(&other, "third").is_none(), "it is given back once");
        drop(second);
        assert!(now(&other, "third").is_some());
        set_test_processes(None);
    }

    /// One that was killed between the start of its program and the record of it
    /// keeps the place until its launch is counted as lost.
    #[test]
    fn an_uncertain_start_keeps_its_place() {
        let dir = tempfile::tempdir().expect("dir");
        let (processes, start) = machine();
        let launcher = start();
        let place = now(&places(&dir, 1, launcher.clone()), "first").expect("place");
        place.starting().expect("recorded");
        killed(place);
        processes.end(launcher.pid);
        let other = places(&dir, 1, start());
        assert!(now(&other, "second").is_none());
        assert_eq!(other.uncertain().expect("read"), ["first"]);
        other.forget("first").expect("given back");
        assert!(now(&other, "second").is_some());
        set_test_processes(None);
    }

    /// Acceptance 2 and 5: at most two calls run at once, and a call waits for as
    /// long as it takes.
    #[test]
    fn calls_wait_for_a_place() {
        let dir = tempfile::tempdir().expect("dir");
        let places = places(&dir, 2, own());
        let held = ["first", "second"].map(|call| now(&places, call).expect("place"));
        assert!(now(&places, "third").is_none());
        let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let until = Instant::now() + Duration::from_secs(60);
        let goes_on = || Instant::now() < until;
        thread::scope(|scope| {
            let waiting = ["a", "b", "c", "a"].map(|child| {
                let (places, running, most) = (&places, &running, &most);
                scope.spawn(move || {
                    let place = (places.wait((child, "later"), false, &goes_on))
                        .expect("wait")
                        .expect("a place in time");
                    most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    running.fetch_sub(1, Ordering::SeqCst);
                    drop(place);
                })
            });
            let calls = || {
                let queue = std::fs::read_to_string(places.dir.join(super::QUEUE)).expect("queue");
                queue.matches("\"call\"").count()
            };
            while calls() < 6 {
                assert!(goes_on(), "four calls wait");
                thread::sleep(POLL);
            }
            assert_eq!(most.load(Ordering::SeqCst), 0, "both places are taken");
            drop(held);
            for call in waiting {
                call.join().expect("it got a place");
            }
        });
        assert!((1..=2).contains(&most.load(Ordering::SeqCst)));
    }

    /// Each CLI has places of its own, and so has each epic.
    #[test]
    fn the_places_are_a_clis_and_an_epics() {
        let dir = tempfile::tempdir().expect("dir");
        let state = dir.path().display().to_string();
        let one = |name: &str| (format!("LARCH_IMPLEMENT_EPIC_{name}"), "1".to_owned());
        let state = ("XDG_STATE_HOME".to_owned(), state);
        set_test_env(Some(
            [state, one("CODEX_PLACES"), one("CLAUDE_PLACES")].into(),
        ));
        let of = |epic, cli| Places::of(epic, cli).expect("places");
        let codex = of("o/r#1", VendorProgram::Codex);
        let _place = now(&codex, "first").expect("place");
        let again = of("o/r#1", VendorProgram::Codex);
        assert!(now(&again, "second").is_none());
        for (epic, cli) in [
            ("o/r#1", VendorProgram::Claude),
            ("o/r#1", VendorProgram::Cursor),
            ("o/r#2", VendorProgram::Codex),
        ] {
            let other = of(epic, cli);
            assert!(now(&other, "second").is_some(), "{epic} {cli:?}");
        }
        set_test_env(None);
    }

    /// The runner tells of a start within its runtime, where the machine's host
    /// can't be dropped.
    #[test]
    fn a_program_is_recorded_from_within_a_runtime() {
        let dir = tempfile::tempdir().expect("dir");
        let place = now(&places(&dir, 1, own()), "first").expect("place");
        let watch = place.watch();
        let runtime = larch_adapters::runtime::LarchRuntime::new().expect("runtime");
        // Asked for here: it asks the host too.
        let program = own();
        runtime.block_on(async { watch.spawned(program.pid) });
        let stage = (place.places)
            .held(|queue| {
                queue
                    .ticket(place.number)
                    .map(|it| (it.stage.clone(), it.work.contains_key(&program.pid)))
            })
            .expect("read");
        assert_eq!(stage, Some((Stage::Running, true)));
    }

    /// A file that can't be read is no empty queue.
    #[test]
    fn a_damaged_queue_is_refused() {
        let dir = tempfile::tempdir().expect("dir");
        let places = places(&dir, 1, own());
        drop(now(&places, "first"));
        std::fs::write(places.dir.join(super::QUEUE), "{").expect("write");
        assert!(places.wait(("a", "second"), false, &|| false).is_err());
    }
}
