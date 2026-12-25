//! Protocol 2's landing queue (#9193) on both fake forges: landings of one
//! project take its lock in the order they asked, through tickets beside
//! the lock, and each request, wait, take-over and end leaves a note.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod landing_queue_tests {
    use super::super::{FakeWorkspace, World, block_on, check, names};
    use crate::implement_epic_commands::{
        Run,
        binding::Pace,
        bindings::set_test_env,
        landing::{
            land, record_landing, set_test_endless_queue, set_test_pid, set_test_poll_millis,
            set_test_stop,
        },
        locks::{TAKEOVER_WAIT, Taken, held, lock_dir, set_test_locks, started, take, take_over},
    };
    use larch_core::implement_epic::{
        ci::{CheckState, Conclusion},
        forge::ForgeKind,
        holder,
        landing::{lock_name, tickets_name},
        table::{StateTable, Step, StepKind, StepState},
        timeline::{Text, parse_timeline},
    };
    use larch_test_support::FakeRunForge;
    use std::{
        fs,
        path::{Path, PathBuf},
        process::Child,
        sync::{Arc, Mutex},
        thread::JoinHandle,
        time::{Duration, Instant},
    };

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const START: i64 = 1_000_000;

    /// A live process whose pid stands for a landing's.
    pub(in crate::implement_epic_commands::tests) struct Sleeper(Child);

    impl Sleeper {
        pub(in crate::implement_epic_commands::tests) fn new() -> Self {
            Self(
                std::process::Command::new("sleep") // lint-subprocess-via-runner: ok test-only stand-in for a landing's live process
                    .arg("120")
                    .spawn()
                    .expect("sleep"),
            )
        }

        pub(in crate::implement_epic_commands::tests) fn pid(&self) -> u32 {
            self.0.id()
        }
    }

    impl Drop for Sleeper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// The pid of a process that is gone.
    pub(in crate::implement_epic_commands::tests) fn gone_pid() -> u32 {
        let mut child = std::process::Command::new("true") // lint-subprocess-via-runner: ok test-only process that ends at once
            .spawn()
            .expect("true");
        let pid = child.id();
        child.wait().expect("wait");
        pid
    }

    /// A protocol-2 world whose steps `(name, project)` are agreed, each on
    /// its own PR at `HEAD` with green CI and a review that passes the gate.
    fn world(kind: ForgeKind, steps: &[(&str, &str)]) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.run.write("protocol", "2\n").expect("protocol");
        let mut rows = Vec::new();
        for (index, (name, project)) in steps.iter().enumerate() {
            if !world.forge.state().settings.contains_key(*project) {
                world.forge.add_project(project);
                world.forge.state().contents.insert(
                    format!("{project}:{HEAD}:.gitlab-ci.yml"),
                    b"test: {}".to_vec(),
                );
                world.forge.script_checks(
                    project,
                    HEAD,
                    vec![vec![check("test", Conclusion::Success)]],
                );
            }
            let pr = format!("{project}{}{}", n.change, 7 + index);
            world
                .forge
                .add_change(&pr, &format!("feature-{name}"), HEAD);
            let issue = format!("{project}#{}", 2 + index);
            world.forge.add_issue(&issue, "Do it", "");
            let mut step = Step::new(name, StepKind::Issue, Some(&issue));
            step.state = StepState::Agreed;
            step.mr = vec![pr];
            step.head = vec![HEAD.to_owned()];
            rows.push(step);
        }
        world.run.save_table(&StateTable::new(rows)).expect("table");
        for (name, _) in steps {
            super::super::reviewed_at(&world.run.step_dir(name).expect("dir"), HEAD);
        }
        world
    }

    fn locks(world: &World) -> PathBuf {
        lock_dir(&Run::settings().expect("settings"), &world.run.dir)
    }

    fn lock(world: &World, project: &str) -> PathBuf {
        locks(world).join(lock_name("forge.test", project))
    }

    fn tickets(world: &World, project: &str) -> PathBuf {
        locks(world).join(tickets_name("forge.test", project))
    }

    /// Hold `project`'s lock as step `s9` of this test's own live process.
    fn hold(world: &World, project: &str) -> PathBuf {
        let path = lock(world, project);
        fs::create_dir_all(path.parent().expect("dir")).expect("lock dir");
        fs::write(
            &path,
            format!("{} s9 of {}\n", std::process::id(), world.run.epic()),
        )
        .expect("lock");
        path
    }

    /// How one landing of a test runs: its process, its clock, its polls.
    #[derive(Clone, Default)]
    struct As {
        pid: u32,
        start: i64,
        poll_millis: u64,
        /// A clock the test also moves, in place of one from `start`.
        clock: Option<Arc<Pace>>,
        stop: Option<Arc<Mutex<Option<&'static str>>>>,
    }

    /// Land `step` on a thread of its own, as `who`.
    fn spawn(world: &World, step: &str, who: As) -> JoinHandle<Result<Vec<String>, String>> {
        let forge: Arc<FakeRunForge> = world.forge.clone();
        let run = world.run.clone();
        let locks = locks(world);
        let home = world.scratch().join("home").display().to_string();
        let step = step.to_owned();
        std::thread::spawn(move || {
            set_test_locks(Some(locks));
            set_test_env(Some([("HOME".to_owned(), home)].into()));
            set_test_pid(Some(who.pid));
            set_test_poll_millis(who.poll_millis);
            set_test_stop(who.stop);
            set_test_endless_queue(who.clock.is_none());
            let pace = who.clock.unwrap_or_else(|| Arc::new(Pace::fake(who.start)));
            block_on(land(
                forge.as_ref(),
                &pace,
                &run,
                &FakeWorkspace::default(),
                &step,
            ))
        })
    }

    fn landed(world: &World, step: &str) -> Vec<String> {
        block_on(land(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            &FakeWorkspace::default(),
            step,
        ))
        .expect("land")
    }

    fn last(lines: &[String]) -> &str {
        lines.last().map_or("", String::as_str)
    }

    fn log(world: &World, step: &str) -> String {
        fs::read_to_string(world.run.dir.join("steps").join(step).join("log.md"))
            .unwrap_or_default()
    }

    /// Wait, in real time, until `done` holds.
    fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "timed out waiting for {what}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn count_tickets(dir: &Path) -> usize {
        fs::read_dir(dir).map_or(0, |entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
                .count()
        })
    }

    /// The PRs merged, in order.
    fn merges(world: &World) -> Vec<String> {
        world
            .forge
            .state()
            .calls
            .iter()
            .filter_map(|call| call.strip_prefix("merge "))
            .filter_map(|rest| rest.split(' ').next())
            .map(str::to_owned)
            .collect()
    }

    fn pr(kind: ForgeKind, project: &str, index: usize) -> String {
        format!("{project}{}{}", names(kind).change, 7 + index)
    }

    /// Every note line of `step`'s log parses with the notes' grammar.
    fn notes_parse(world: &World, step: &str) {
        let text = log(world, step);
        let (entries, bad) = parse_timeline(&format!("### {step}\n{text}"));
        assert!(bad.is_empty(), "{bad:?}\n{text}");
        // These steps' rounds have no record, which the gate notes in words.
        for entry in entries.iter().filter(|entry| {
            entry.phase == "note" && !entry.text.starts_with("its rounds have no inputs-")
        }) {
            assert!(
                matches!(entry.form(), Ok(Some(Text::Landing(_)))),
                "{entry:?}"
            );
        }
    }

    #[test]
    fn a_second_landing_waits_behind_the_holder_and_a_third_project_runs() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, &[("s1", n.lib), ("s2", n.app)]);
            let held = hold(&world, n.lib);
            let sleeper = Sleeper::new();
            let first = spawn(
                &world,
                "s1",
                As {
                    pid: sleeper.pid(),
                    start: START,
                    ..As::default()
                },
            );
            until("s1's wait note", || {
                log(&world, "s1").contains("landing: waits for the lock")
            });
            assert_eq!(
                last(&landed(&world, "s1")),
                "blocked a landing of this step runs"
            );
            assert_eq!(last(&landed(&world, "s2")), "merged s2");
            assert_eq!(merges(&world), [pr(kind, n.app, 1)]);
            fs::remove_file(&held).expect("let go");
            let lines = first.join().expect("thread").expect("land");
            assert_eq!(last(&lines), "merged s1");
            let text = log(&world, "s1");
            let epic = world.run.epic();
            let pid = sleeper.pid();
            for note in [
                format!(
                    "landing: asks for the lock of {} as driver, asked 1970-01-12T13:46:40Z, process {pid}",
                    n.lib
                ),
                format!(
                    "landing: waits for the lock of {}, held by s9 of {epic}",
                    n.lib
                ),
                format!(
                    "landing: takes the lock of {} as driver, asked 1970-01-12T13:46:40Z, process {pid}, after ",
                    n.lib
                ),
            ] {
                assert!(text.contains(&note), "{note}\n{text}");
            }
            notes_parse(&world, "s1");
            notes_parse(&world, "s2");
            assert_eq!(
                count_tickets(&tickets(&world, n.lib)),
                0,
                "no ticket is left"
            );
        }
    }

    #[test]
    fn landings_take_the_lock_in_the_order_they_asked() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let steps = [("s1", n.lib), ("s2", n.lib), ("s3", n.lib)];
            // Three landings asked in one second take the lock in pid order.
            let world = world(kind, &steps);
            let held = hold(&world, n.lib);
            let sleepers = [Sleeper::new(), Sleeper::new(), Sleeper::new()];
            let mut pids: Vec<u32> = sleepers.iter().map(Sleeper::pid).collect();
            pids.sort_unstable();
            // The lowest pid polls slowest and is started last.
            let threads: Vec<_> = [(2, "s3", 0), (1, "s2", 0), (0, "s1", 20)]
                .into_iter()
                .map(|(rank, step, poll_millis)| {
                    spawn(
                        &world,
                        step,
                        As {
                            pid: pids[rank],
                            start: START,
                            poll_millis,
                            ..As::default()
                        },
                    )
                })
                .collect();
            until("three tickets", || {
                count_tickets(&tickets(&world, n.lib)) == 3
            });
            let behind = format!(", behind the ticket of s1 of {}", world.run.epic());
            until("s2's wait behind s1", || {
                log(&world, "s2").contains(&behind)
            });
            fs::remove_file(&held).expect("let go");
            for thread in threads {
                assert!(last(&thread.join().expect("thread").expect("land")).starts_with("merged"));
            }
            assert_eq!(
                merges(&world),
                [pr(kind, n.lib, 0), pr(kind, n.lib, 1), pr(kind, n.lib, 2)]
            );
            notes_parse(&world, "s2");

            // One that asked a second earlier lands first though it polls
            // slowest and has the highest pid.
            let world = super::landing_queue_tests::world(kind, &steps);
            let held = hold(&world, n.lib);
            let threads: Vec<_> = [
                (2, "s1", START - 1, 20),
                (0, "s2", START, 0),
                (1, "s3", START, 0),
            ]
            .into_iter()
            .map(|(rank, step, start, poll_millis)| {
                spawn(
                    &world,
                    step,
                    As {
                        pid: pids[rank],
                        start,
                        poll_millis,
                        ..As::default()
                    },
                )
            })
            .collect();
            until("three tickets", || {
                count_tickets(&tickets(&world, n.lib)) == 3
            });
            fs::remove_file(&held).expect("let go");
            for thread in threads {
                assert!(last(&thread.join().expect("thread").expect("land")).starts_with("merged"));
            }
            assert_eq!(
                merges(&world),
                [pr(kind, n.lib, 0), pr(kind, n.lib, 1), pr(kind, n.lib, 2)]
            );
        }
    }

    #[test]
    fn a_dead_waiters_ticket_is_passed_over_and_a_stopped_waiter_gives_up() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, &[("s1", n.lib)]);
            let epic = world.run.epic();
            let held = hold(&world, n.lib);
            let queue = tickets(&world, n.lib);
            fs::create_dir_all(&queue).expect("queue");
            let dead = gone_pid();
            let dead_ticket = queue.join(format!("{}.{dead}", START - 10));
            fs::write(&dead_ticket, format!("{dead}\ts7 of {epic}\t/runs/r\ts7\n"))
                .expect("ticket");

            // A TERM'd waiter gives its request up and removes its ticket.
            let sleeper = Sleeper::new();
            let stop = Arc::new(Mutex::new(None));
            let waiter = spawn(
                &world,
                "s1",
                As {
                    pid: sleeper.pid(),
                    start: START,
                    stop: Some(stop.clone()),
                    ..As::default()
                },
            );
            until("s1's wait note", || {
                log(&world, "s1").contains("landing: waits for the lock")
            });
            assert!(!dead_ticket.exists(), "the dead ticket is removed");
            let text = log(&world, "s1");
            assert!(
                text.contains(&format!(
                    "landing: passes over the ticket of s7 of {epic} for the lock of {}, whose process {dead} is gone",
                    n.lib
                )),
                "{text}"
            );
            // Killed here, the waiter would leave its `asks` note alone: a
            // request with no end.
            let (entries, _) = parse_timeline(&format!("### s1\n{text}"));
            let notes: Vec<_> = entries
                .iter()
                .filter_map(|entry| match entry.form() {
                    Ok(Some(Text::Landing(note))) => Some(note),
                    _ => None,
                })
                .collect();
            let requests = larch_core::implement_epic::timeline::lock_requests(&notes);
            assert_eq!(requests.len(), 1);
            assert!(!requests[0].ended(), "{requests:?}");
            assert_eq!(count_tickets(&queue), 1, "its own ticket");
            *stop.lock().expect("stop") = Some("TERM");
            let error = waiter.join().expect("thread").expect_err("stopped");
            assert_eq!(error, "stopped by TERM");
            let text = log(&world, "s1");
            assert!(
                text.contains(&format!(
                    "landing: gives up the lock of {} as driver, asked 1970-01-12T13:46:40Z, process {}, after ",
                    n.lib,
                    sleeper.pid()
                )) && text.trim_end().ends_with(": stopped by TERM"),
                "{text}"
            );
            assert_eq!(count_tickets(&queue), 0, "it removed its ticket");
            assert!(
                !world
                    .run
                    .step_dir("s1")
                    .expect("dir")
                    .join("landing.lock")
                    .exists(),
                "it let its step lock go"
            );
            notes_parse(&world, "s1");

            // The next landing passes nothing and lands once the lock is free.
            fs::remove_file(&held).expect("let go");
            assert_eq!(last(&landed(&world, "s1")), "merged s1");
        }
    }

    #[test]
    fn a_landing_whose_ticket_is_removed_takes_another_at_the_back() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, &[("s1", n.lib), ("s2", n.lib)]);
            let held = hold(&world, n.lib);
            let queue = tickets(&world, n.lib);
            let (one, two) = (Sleeper::new(), Sleeper::new());
            let first = spawn(
                &world,
                "s1",
                As {
                    pid: one.pid(),
                    start: START,
                    poll_millis: 5,
                    ..As::default()
                },
            );
            until("s1's ticket", || count_tickets(&queue) == 1);
            let second = spawn(
                &world,
                "s2",
                As {
                    pid: two.pid(),
                    start: START + 1,
                    poll_millis: 5,
                    ..As::default()
                },
            );
            until("two tickets", || count_tickets(&queue) == 2);
            fs::remove_file(queue.join(format!("{START}.{}", one.pid()))).expect("remove");
            until("s1 to find its ticket gone", || {
                log(&world, "s1").contains("landing: finds its ticket")
            });
            fs::remove_file(&held).expect("let go");
            assert_eq!(
                last(&second.join().expect("thread").expect("land")),
                "merged s2"
            );
            assert_eq!(
                last(&first.join().expect("thread").expect("land")),
                "merged s1"
            );
            assert_eq!(merges(&world), [pr(kind, n.lib, 1), pr(kind, n.lib, 0)]);
            let text = log(&world, "s1");
            assert!(
                text.contains(&format!(
                    "landing: finds its ticket for the lock of {} gone, and takes another",
                    n.lib
                )),
                "{text}"
            );
            notes_parse(&world, "s1");
        }
    }

    #[test]
    fn a_dead_holders_lock_is_taken_over_and_a_late_reader_spares_a_live_one() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, &[("s1", n.lib)]);
            let epic = world.run.epic();
            let path = lock(&world, n.lib);
            fs::create_dir_all(path.parent().expect("dir")).expect("lock dir");
            let dead = gone_pid();
            fs::write(&path, format!("{dead} s8 of {epic}\n")).expect("dead lock");
            assert_eq!(last(&landed(&world, "s1")), "merged s1");
            let text = log(&world, "s1");
            assert!(
                text.contains(&format!(
                    "landing: takes over the lock of {} from s8 of {epic}, whose process {dead} is gone",
                    n.lib
                )),
                "{text}"
            );
            assert!(!path.exists(), "the landing removed the lock it made");
            notes_parse(&world, "s1");

            // One that read the dead holder late finds a successor's lock.
            let live = format!("{} s2 of {epic}\n", std::process::id());
            fs::write(&path, &live).expect("live lock");
            let taken = take_over(
                &path,
                &format!("{dead} s8 of {epic}\n"),
                "1 s3 of e\n",
                TAKEOVER_WAIT,
            )
            .expect("take over");
            assert_eq!(taken, Taken::No);
            assert_eq!(fs::read_to_string(&path).expect("lock"), live);
        }
    }

    #[test]
    fn three_takers_racing_a_dead_holders_lock_leave_it_to_one() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("forge.test_lib.lock");
        let dead = format!("{} s8 of e\n", gone_pid());
        for _ in 0..200 {
            fs::write(&path, &dead).expect("dead lock");
            let start = Arc::new(std::sync::Barrier::new(3));
            // Every taker is started before any is joined, or the barrier
            // never opens.
            #[allow(clippy::needless_collect)]
            let takers: Vec<JoinHandle<(String, Taken)>> = (1..=3)
                .map(|n| {
                    let (path, start) = (path.clone(), start.clone());
                    std::thread::spawn(move || {
                        let line = format!("{} s{n} of e\n", std::process::id());
                        start.wait();
                        let taken = take(&path, &line).expect("take");
                        (line, taken)
                    })
                })
                .collect();
            let results: Vec<(String, Taken)> = takers
                .into_iter()
                .map(|taker| taker.join().expect("thread"))
                .collect();
            let held: Vec<&String> = results
                .iter()
                .filter(|(_, taken)| *taken != Taken::No)
                .map(|(line, _)| line)
                .collect();
            assert_eq!(held.len(), 1, "{results:?}");
            assert_eq!(&fs::read_to_string(&path).expect("lock"), held[0]);
        }
    }

    #[test]
    fn a_take_over_under_way_holds_off_another_and_a_dead_takers_marker_does_not() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("forge.test_lib.lock");
        let dead = format!("{} s8 of e\n", gone_pid());
        fs::write(&path, &dead).expect("dead lock");
        let marker = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(dir.path().join("forge.test_lib.lock.takeover"))
            .expect("marker");
        marker.lock().expect("hold the marker");
        assert_eq!(
            take_over(&path, &dead, "1 s3 of e\n", TAKEOVER_WAIT),
            Ok(Taken::No)
        );
        assert_eq!(fs::read_to_string(&path).expect("lock"), dead);
        // The system lets go of a taker's marker when it ends; the file
        // itself, left behind, holds nobody off.
        drop(marker);
        assert_eq!(
            take_over(&path, &dead, "1 s3 of e\n", TAKEOVER_WAIT),
            Ok(Taken::Over(dead.clone()))
        );
        assert_eq!(fs::read_to_string(&path).expect("lock"), "1 s3 of e\n");
    }

    /// `text`, a line of the living `pid`, with the start of another process:
    /// as a dead holder left it whose number `pid` was given since.
    fn reused(text: &str) -> String {
        let other = larch_adapters::process_start(std::os::unix::process::parent_id());
        assert!(other.is_some(), "the test's parent has a start");
        holder::with_start(text, other.as_deref())
    }

    #[test]
    fn a_reused_pid_holds_neither_the_lock_nor_a_place_in_the_queue() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, &[("s1", n.lib)]);
            let epic = world.run.epic();
            let sleeper = Sleeper::new();
            let pid = sleeper.pid();
            let path = lock(&world, n.lib);
            let queue = tickets(&world, n.lib);
            fs::create_dir_all(&queue).expect("queue");
            let ticket = queue.join(format!("1.{pid}"));
            let holds = format!("{pid} s8 of {epic}\n");
            let waits = format!("{pid}\ts7 of {epic}\t/runs/r\ts7\n");
            let timeout = format!("blocked landing queue timeout {}", n.lib);

            // The holder itself, an old line of a living pid, and a start
            // that can't be read all keep their place.
            for (file, text) in [(&path, &holds), (&ticket, &waits)] {
                for line in [
                    started(pid, text),
                    text.clone(),
                    format!("{}\tstarted ?\n", text.trim_end()),
                ] {
                    fs::write(file, &line).expect("line");
                    assert_eq!(last(&landed(&world, "s1")), timeout, "{line:?}");
                    assert_eq!(fs::read_to_string(file).expect("kept"), line);
                    fs::remove_file(file).expect("remove");
                }
            }

            // A process given the dead one's number keeps nothing.
            fs::write(&path, reused(&holds)).expect("lock");
            fs::write(&ticket, reused(&waits)).expect("ticket");
            assert_eq!(last(&landed(&world, "s1")), "merged s1");
            let text = log(&world, "s1");
            for note in [
                format!(
                    "landing: takes over the lock of {} from s8 of {epic}, ",
                    n.lib
                ),
                format!("landing: passes over the ticket of s7 of {epic} for "),
            ] {
                assert!(text.contains(&note), "{note}\n{text}");
            }
            assert!(!ticket.exists() && !path.exists());
            notes_parse(&world, "s1");
        }
    }

    #[test]
    fn a_reused_holders_lock_taken_meanwhile_is_left_to_its_successor() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("forge.test_lib.lock");
        let own = std::process::id();
        let read = reused(&format!("{own} s8 of e\n"));
        // Same pid, same step: only the start tells the successor's line.
        let successor = started(own, &format!("{own} s8 of e\n"));
        assert!(!held(&read) && held(&successor));
        fs::write(&path, &successor).expect("lock");
        assert_eq!(
            take_over(&path, &read, "1 s3 of e\n", TAKEOVER_WAIT),
            Ok(Taken::No)
        );
        assert_eq!(take(&path, "1 s3 of e\n"), Ok(Taken::No));
        assert_eq!(fs::read_to_string(&path).expect("lock"), successor);
    }

    #[test]
    fn a_long_wait_for_the_lock_leaves_a_whole_ci_wait() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, &[("s1", n.lib)]);
            let mut running = check("test", Conclusion::Success);
            running.state = CheckState::Running;
            running.completed = None;
            let mut snapshots = vec![vec![running]; 230];
            snapshots.push(vec![check("test", Conclusion::Success)]);
            world.forge.script_checks(n.lib, HEAD, snapshots);
            let held = hold(&world, n.lib);
            let sleeper = Sleeper::new();
            let clock = Arc::new(Pace::fake(START));
            let stop = Arc::new(Mutex::new(None));
            // The landing's first pause ends once the test lets go of `stop`.
            let paused = stop.lock().expect("stop");
            let landing = spawn(
                &world,
                "s1",
                As {
                    pid: sleeper.pid(),
                    clock: Some(clock.clone()),
                    stop: Some(stop.clone()),
                    ..As::default()
                },
            );
            until("the first pause", || clock.now() == START + 10);
            block_on(clock.sleep(7_180));
            fs::remove_file(&held).expect("let go");
            drop(paused);
            let lines = landing.join().expect("thread").expect("land");
            assert_eq!(last(&lines), "merged s1");
            assert!(log(&world, "s1").contains(", after 7190s"));
            let ci = clock.now() - START - 7_190;
            assert!((6_800..=7_500).contains(&ci), "{ci}");
        }
    }

    #[test]
    fn a_line_with_an_unreadable_start_keeps_another_users_live_process() {
        // Process 1 is another user's, so a signal to it is refused, unless
        // the tests run as root.
        assert!(held("1 s8 of e\tstarted ?\n"));
        assert!(held("1 s8 of e\tstarted darwin:5"));
        assert!(!held(&format!("{} s8 of e\tstarted ?\n", gone_pid())));
    }

    #[test]
    fn a_lock_let_go_in_the_last_poll_is_not_taken_past_the_limit() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            // The time waited when the landing looks again, and whether the
            // lock and the landing's ticket are gone by then. At 7195 s the
            // lock is still held, and the last pause is of 5 s.
            for (waited, freed, ticket_gone) in [
                (7_200, true, false),
                (7_200, true, true),
                (7_195, false, false),
            ] {
                let n = names(kind);
                let world = world(kind, &[("s1", n.lib)]);
                let held = hold(&world, n.lib);
                let sleeper = Sleeper::new();
                let clock = Arc::new(Pace::fake(START));
                let stop = Arc::new(Mutex::new(None));
                // The landing's first pause ends once the test lets go of
                // `stop`.
                let paused = stop.lock().expect("stop");
                let landing = spawn(
                    &world,
                    "s1",
                    As {
                        pid: sleeper.pid(),
                        clock: Some(clock.clone()),
                        stop: Some(stop.clone()),
                        ..As::default()
                    },
                );
                until("the first pause", || clock.now() == START + 10);
                block_on(clock.sleep(waited - 10));
                if freed {
                    fs::remove_file(&held).expect("let go");
                }
                let queue = tickets(&world, n.lib);
                if ticket_gone {
                    fs::remove_file(queue.join(format!("{START}.{}", sleeper.pid())))
                        .expect("remove");
                }
                drop(paused);
                let lines = landing.join().expect("thread").expect("land");
                assert_eq!(
                    last(&lines),
                    format!("blocked landing queue timeout {}", n.lib)
                );
                assert_eq!(clock.now() - START, 7_200);
                assert_eq!(held.exists(), !freed);
                assert_eq!(count_tickets(&queue), 0);
                notes_parse(&world, "s1");
            }
        }
    }

    #[test]
    fn a_dead_holders_lock_taken_over_past_the_limit_is_let_go() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, &[("s1", n.lib)]);
            let path = hold(&world, n.lib);
            let sleeper = Sleeper::new();
            let clock = Arc::new(Pace::fake(START));
            let stop = Arc::new(Mutex::new(None));
            let paused = stop.lock().expect("stop");
            let landing = spawn(
                &world,
                "s1",
                As {
                    pid: sleeper.pid(),
                    clock: Some(clock.clone()),
                    stop: Some(stop.clone()),
                    ..As::default()
                },
            );
            until("the first pause", || clock.now() == START + 10);
            // One second is left when the landing finds a dead holder's lock
            // whose take-over another process has under way.
            block_on(clock.sleep(7_189));
            let dead = format!("{} s8 of e\n", gone_pid());
            fs::write(&path, &dead).expect("dead lock");
            let mut name = path.clone().into_os_string();
            name.push(".takeover");
            let marker = fs::File::create(PathBuf::from(name)).expect("marker");
            marker.lock().expect("hold the marker");
            drop(paused);
            // The limit runs out while the landing waits for the marker. One
            // slower than this sleep meets the limit earlier, and ends alike.
            std::thread::sleep(Duration::from_millis(300));
            block_on(clock.sleep(1));
            drop(marker);
            let lines = landing.join().expect("thread").expect("land");
            assert_eq!(
                last(&lines),
                format!("blocked landing queue timeout {}", n.lib)
            );
            assert_eq!(clock.now() - START, 7_200);
            assert!(fs::read_to_string(&path).map_or(true, |text| text == dead));
            assert_eq!(count_tickets(&tickets(&world, n.lib)), 0);
            notes_parse(&world, "s1");
        }
    }

    #[test]
    fn a_wait_past_its_limit_gives_up_and_leaves_the_step_agreed() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, &[("s1", n.lib)]);
            let held = hold(&world, n.lib);
            let holder = fs::read_to_string(&held).expect("lock");
            let start = world.pace.now();
            let lines = landed(&world, "s1");
            assert_eq!(
                last(&lines),
                format!("blocked landing queue timeout {}", n.lib)
            );
            assert_eq!(world.pace.now() - start, 7_200);
            assert_eq!(count_tickets(&tickets(&world, n.lib)), 0);
            assert_eq!(fs::read_to_string(&held).expect("lock"), holder);
            let text = log(&world, "s1");
            assert!(text.contains(", after 7200s: queue timeout"), "{text}");
            notes_parse(&world, "s1");

            // Recorded, it asks nobody, and the step lands again later.
            let next = block_on(record_landing(
                world.dyn_forge(),
                &world.run,
                "s1",
                &lines.join("\n"),
            ))
            .expect("land-record");
            assert_eq!(
                next,
                [format!("blocked s1 landing queue timeout {}", n.lib)]
            );
            let table = world.run.table().expect("table");
            assert_eq!(table.get("s1").expect("s1").state, StepState::Agreed);
            let waiting = fs::read_to_string(world.run.dir.join("waiting.tsv"));
            assert!(!waiting.unwrap_or_default().contains("s1"));
            fs::remove_file(&held).expect("let go");
            assert_eq!(last(&landed(&world, "s1")), "merged s1");
        }
    }
}
