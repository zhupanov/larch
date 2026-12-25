//! The test seam for the jobs an owner leaves running (#9397): a test
//! thread names the bgjob registry root and `stop-jobs`' grace with
//! `set_test_var`, and the process environment is never changed. `wait`
//! reads that registry, and `stop-jobs` stops a job it holds that ignores
//! TERM, after that grace.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod left_jobs_tests {
    use super::super::{World, names};
    use crate::implement_epic_commands::{
        JobWaitArgs, RecordArgs, StopJobsArgs,
        bindings::set_test_var,
        replying::{record, stop_jobs},
        watching::job_wait,
    };
    use larch_adapters::SystemProcessIdentityHost;
    use larch_core::{
        RegistryEntry, checked_dir, epoch_now,
        implement_epic::{
            forge::ForgeKind,
            table::{StateTable, Step, StepKind, StepState},
        },
        log_paths, read_process_identity, resolve_run_id, result_env_path, write_entry_at,
    };
    use nix::{
        sys::signal::{Signal, killpg},
        unistd::Pid,
    };
    use std::{
        env, fs,
        os::unix::process::CommandExt as _,
        path::{Path, PathBuf},
        process::Command,
        thread,
        time::{Duration, Instant},
    };

    /// A job's process group, killed when the test ends however it ends.
    pub struct Left(i32);

    impl Drop for Left {
        fn drop(&mut self) {
            let _ = killpg(Pid::from_raw(self.0), Signal::SIGKILL);
        }
    }

    /// A protocol-2 run with `s4` doing, and this thread's registry root
    /// and a stop grace of a fifth of a second set for it alone.
    fn world() -> (World, PathBuf) {
        let kind = ForgeKind::GitHub;
        let world = World::new(kind, names(kind).epic);
        let mut s4 = Step::new(
            "s4",
            StepKind::Issue,
            Some(&format!("{}#4", names(kind).app)),
        );
        s4.state = StepState::Doing;
        s4.decided_alone = Some(0);
        world.run.write("protocol", "2\n").expect("protocol");
        world
            .run
            .save_table(&StateTable::new(vec![s4]))
            .expect("table");
        let registry = world.scratch().join("registry");
        set_test_var("LARCH_BGJOB_REGISTRY_ROOT", &registry.display().to_string());
        set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "0.2");
        (world, registry)
    }

    /// Leave `job` running under the step directory `dir`, registered in
    /// `registry` as `bgjob start` registers it: a shell in its own process
    /// group that ignores TERM, so only the KILL after the grace ends it.
    pub fn leave(dir: &Path, registry: &Path, job: &str) -> Left {
        let tmpdir = checked_dir(dir, "tmpdir", true).expect("tmpdir");
        let (log_dir, stdout_log, stderr_log) = log_paths(&tmpdir, None, job).expect("log dir");
        let ready = log_dir.join(format!("{job}.ready"));
        let script = log_dir.join(format!("{job}.sh"));
        fs::write(
            &script,
            "trap '' TERM\n: > \"$1\"\nwhile :; do sleep 1; done\n",
        )
        .expect("script");
        let mut child = Command::new("/bin/sh") // lint-subprocess-via-runner: ok test-only job left running, as an owner leaves one
            .arg(&script)
            .arg(&ready)
            .process_group(0)
            .spawn()
            .expect("job");
        let pid = i32::try_from(child.id()).expect("pid");
        let left = Left(pid);
        thread::spawn(move || child.wait());
        let started = Instant::now();
        while !ready.exists() {
            assert!(started.elapsed() < Duration::from_secs(10), "job not ready");
            thread::sleep(Duration::from_millis(20));
        }
        let identity =
            read_process_identity(&SystemProcessIdentityHost::new(), pid, "").expect("identity");
        let clone = env::current_dir().expect("cwd");
        let entry = RegistryEntry {
            step: job.to_owned(),
            run_id: resolve_run_id("", &tmpdir, &clone),
            log_dir,
            clone_path: clone,
            daemon: identity.clone(),
            child: identity,
            child_allows_exec: false,
            owner: None,
            start_epoch: epoch_now(),
            heartbeat_epoch: epoch_now(),
            budget_s: 300,
            teardown_grace_ms: None,
            stdout_log,
            stderr_log,
            result_env: result_env_path(&tmpdir, job).expect("result path"),
            recovery_inputs_recorded: true,
            merge_result_env: None,
            terminal_stdout_key: None,
            sentinel_paths: Vec::new(),
            tmpdir,
        };
        write_entry_at(&entry, Some(registry)).expect("registry row");
        left
    }

    /// `wait` reads the job's row under the thread's registry root: with no
    /// row there it names that root's path.
    #[test]
    fn wait_reads_the_registry_the_test_names() {
        let (world, registry) = world();
        let lines = job_wait(&JobWaitArgs {
            run: world.run.dir.clone(),
            step: "s4".to_owned(),
            job: "ci".to_owned(),
            transcripts: Some(world.scratch().join("no-transcripts")),
        })
        .expect("wait")
        .lines;
        let root = fs::canonicalize(&registry).expect("registry made");
        let registry_row = format!("REGISTRY={}/", root.display());
        assert!(
            lines
                .iter()
                .any(|line| line == "BGJOB_DIAG=missing-registry")
                && lines.iter().any(|line| line.starts_with(&registry_row)),
            "{lines:?}"
        );
    }

    /// `wait` on a job still running waits the chunk the test thread sets,
    /// not the 150 seconds a real run waits, and says to wait again.
    #[test]
    fn wait_on_a_live_job_waits_the_chunk_the_test_sets() {
        let (world, registry) = world();
        set_test_var("LARCH_IMPLEMENT_EPIC_AWAIT_SECONDS", "1");
        let dir = world.run.step_dir("s4").expect("dir");
        let _left = leave(&dir, &registry, "ci");
        let started = Instant::now();
        let lines = job_wait(&JobWaitArgs {
            run: world.run.dir.clone(),
            step: "s4".to_owned(),
            job: "ci".to_owned(),
            transcripts: Some(world.scratch().join("no-transcripts")),
        })
        .expect("wait")
        .lines;
        assert!(
            lines.iter().any(|line| line == "BGJOB_STATUS=WAIT"),
            "{lines:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{:?}",
            started.elapsed()
        );
    }

    /// `stop-jobs` finds the job left in the thread's registry and stops it
    /// with the thread's grace, not the minute a real run waits.
    #[test]
    fn stop_jobs_stops_a_job_in_the_registry_the_test_names_after_its_grace() {
        let (world, registry) = world();
        let dir = world.run.step_dir("s4").expect("dir");
        let _left = leave(&dir, &registry, "ci");
        let started = Instant::now();
        let lines = stop_jobs(&StopJobsArgs {
            run: world.run.dir.clone(),
            step: None,
        })
        .expect("stop-jobs")
        .lines;
        assert_eq!(lines, ["stopped s4 ci"]);
        let kills = fs::read_to_string(dir.join("bgjob/ci.kill.log.jsonl")).expect("kill log");
        assert!(kills.contains("SIGKILL"), "TERM was ignored: {kills}");
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{:?}",
            started.elapsed()
        );
        assert!(
            world
                .run
                .read("steps/s4/log.md")
                .contains(" note: stopped ci: left running when the session ended")
        );
    }

    /// `stop-jobs --step`, run when the session gives up on an owner, logs
    /// its own reason, neither the hand-back's nor the session end's (#9409).
    #[test]
    fn stop_jobs_for_one_step_logs_the_give_up_reason() {
        let (world, registry) = world();
        let dir = world.run.step_dir("s4").expect("dir");
        let _left = leave(&dir, &registry, "ci");
        let lines = stop_jobs(&StopJobsArgs {
            run: world.run.dir.clone(),
            step: Some("s4".to_owned()),
        })
        .expect("stop-jobs")
        .lines;
        assert_eq!(lines, ["stopped s4 ci"]);
        let log = world.run.read("steps/s4/log.md");
        assert!(
            log.contains(" note: stopped ci: left running by an owner the session gave up on"),
            "{log}"
        );
    }

    /// `record --reply` with a reply out of form and no fixer running stops
    /// the owner's job with its own reason: no hand-back came (#9409).
    #[test]
    fn a_reply_out_of_form_logs_the_no_hand_back_reason() {
        let (world, registry) = world();
        let dir = world.run.step_dir("s4").expect("dir");
        fs::write(dir.join("brief-own.md"), "# Step owner\n").expect("brief");
        let _left = leave(&dir, &registry, "ci");
        let reply = world.scratch().join("reply.txt");
        fs::write(&reply, "I ran out of room.\n").expect("reply");
        let lines = record(&RecordArgs {
            run: world.run.dir.clone(),
            step: "s4".to_owned(),
            reply: Some(reply),
            check: false,
        })
        .expect("record")
        .lines;
        assert!(
            lines.iter().any(|line| line == "stopped s4 ci"),
            "{lines:?}"
        );
        let log = world.run.read("steps/s4/log.md");
        assert!(
            log.contains(
                " note: stopped ci: left running by an owner that returned with no hand-back"
            ),
            "{log}"
        );
        assert!(!log.contains("at the hand-back"), "{log}");
    }

    /// A grace the test sets is checked as the process's would be.
    #[test]
    fn a_malformed_grace_is_refused() {
        let (world, _) = world();
        set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "soon");
        let Err(refused) = stop_jobs(&StopJobsArgs {
            run: world.run.dir.clone(),
            step: None,
        }) else {
            panic!("a malformed grace was taken");
        };
        assert!(refused.contains("implement-epic stop grace"), "{refused}");
    }
}
