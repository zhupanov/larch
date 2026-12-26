//! The owner's hand-back (#9174) on both fake forges: a reply with no file
//! recorded when in form, or a successor or the late-owner path when not;
//! `--check` alone; what is left linked to the steps that hold it, or a step
//! for the session to add, again on a replay; and protocol 1 refusing the
//! new options and `stop-jobs`.
#[cfg(test)]
mod reply_left_tests {
    use super::super::{World, lines, names, v58_fixtures::v58_fixture_tests};
    use crate::{
        bgjob_commands::JobStop,
        implement_epic_commands::{
            Outcome, RecordArgs, Run, StopJobsArgs, checkpoint::start_run, replying,
        },
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::{
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
        time::{Duration, SystemTime},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const COMMIT: &str = "c0ffee1c0ffee1c0ffee1c0ffee1c0ffee1c0ffe";
    const SENTENCE: &str = "I ran out of room before writing the hand-back.";

    fn issue(kind: ForgeKind, number: u32) -> String {
        format!("{}#{number}", names(kind).app)
    }

    fn pr(kind: ForgeKind, number: u32) -> String {
        format!("{}{}{number}", names(kind).app, names(kind).change)
    }

    fn step(kind: ForgeKind, name: &str, number: u32, state: StepState) -> Step {
        let mut step = Step::new(name, StepKind::Issue, Some(&issue(kind, number)));
        step.state = state;
        step.decided_alone = Some(0);
        step
    }

    /// A protocol-2 run with `s3` doing with no PR and `s4` in review at PR
    /// 51, on issues `#3` and `#4`, plus `more` steps; each of `s3` and `s4`
    /// has an owner brief written a minute ago and a deadline.
    fn world(kind: ForgeKind, more: Vec<Step>) -> World {
        let world = World::new(kind, names(kind).epic);
        let mut s4 = step(kind, "s4", 4, StepState::Review);
        s4.mr = vec![pr(kind, 51)];
        s4.head = vec![HEAD.to_owned()];
        let mut steps = vec![step(kind, "s3", 3, StepState::Doing), s4];
        steps.extend(more);
        world.run.write("protocol", "2\n").expect("protocol");
        world
            .run
            .save_table(&StateTable::new(steps))
            .expect("table");
        world.run.write("running", "s3\ns4\n").expect("running");
        world.add_merged(&pr(kind, 51), "4-leaf", HEAD, COMMIT);
        for name in ["s3", "s4"] {
            let brief = dir(&world, name).join("brief-own.md");
            fs::write(&brief, "# Step owner\n").expect("brief");
            aged(&brief, 60);
            fs::write(dir(&world, name).join("deadline"), "1 10\n").expect("deadline");
        }
        world
    }

    fn dir(world: &World, name: &str) -> PathBuf {
        world.run.step_dir(name).expect("dir")
    }

    /// Set a file's time `seconds` back.
    fn aged(path: &Path, seconds: u64) {
        let when = SystemTime::now() - Duration::from_secs(seconds);
        fs::File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(when))
            .expect("mtime");
    }

    /// A full protocol-2 hand-back of `verdict` for `s4` at PR 51, with
    /// `extra` replacing the form's lines of the same keys.
    fn form(kind: ForgeKind, verdict: &str, extra: &[(&str, &str)]) -> String {
        let mr = pr(kind, 51);
        let mut fields = vec![
            ("step", "s4"),
            ("verdict", verdict),
            ("mr", mr.as_str()),
            ("head", HEAD),
            ("merged", "-"),
            ("landing", "-"),
            ("approvals", "none"),
            ("done_by", "-"),
            ("red_after", "0"),
            ("risk", "moderate the parser"),
            ("reviewers", "review 1 codex cursor"),
            ("contested", "0"),
            ("settled", "-"),
            ("rounds", "2"),
            ("blocking", "1"),
            ("other", "0"),
            ("capped", "0"),
            ("decided_alone", "0"),
            ("escalate", "none"),
            ("found", "none"),
            ("next", "-"),
            ("left", "none"),
        ];
        for (key, value) in extra {
            if let Some(field) = fields.iter_mut().find(|(k, _)| k == key) {
                field.1 = value;
            }
        }
        let mut text = String::new();
        for (key, value) in fields {
            let _ = writeln!(text, "{key}: {value}");
        }
        text
    }

    fn merged(kind: ForgeKind, left: &str) -> String {
        form(
            kind,
            "merged",
            &[("merged", COMMIT), ("landing", "merged"), ("left", left)],
        )
    }

    /// Write `text` as the step's hand-back, timed now.
    fn write_handback(world: &World, name: &str, text: &str) {
        let path = dir(world, name).join("handback.md");
        fs::write(&path, text).expect("handback");
        super::super::reviewed_for(&dir(world, name), text);
        fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(SystemTime::now()))
            .expect("mtime");
    }

    fn record_with(
        run: &Run,
        name: &str,
        reply: Option<&str>,
        check: bool,
    ) -> Result<Outcome, String> {
        let reply = reply.map(|text| {
            let path = run.dir.join(format!("reply-{name}.txt"));
            fs::write(&path, text).expect("reply");
            path
        });
        replying::record(&RecordArgs {
            run: run.dir.clone(),
            step: name.to_owned(),
            reply,
            check,
        })
    }

    fn record(world: &World, name: &str, reply: Option<&str>) -> Result<Outcome, String> {
        record_with(&world.run, name, reply, false)
    }

    fn row(world: &World, name: &str) -> Step {
        world
            .run
            .table()
            .expect("table")
            .get(name)
            .expect("step")
            .clone()
    }

    fn add(world: &World, added: Step) {
        let mut table = world.run.table().expect("table");
        table.steps.push(added);
        world.run.save_table(&table).expect("table");
    }

    fn set_note(world: &World, name: &str, note: &str) {
        let mut table = world.run.table().expect("table");
        table.get_mut(name).expect("step").note = note.to_owned();
        world.run.save_table(&table).expect("table");
    }

    /// Acceptance 1, 2 and 4: a reply in form recorded, a sentence not, a
    /// newer `handback.md` recorded with the reply nothing more, and
    /// `--check` on a short head.
    fn replies(kind: ForgeKind) {
        let world = world(kind, Vec::new());
        // 4: --check with a short head: exit 1, nothing written.
        let short = form(kind, "agreed", &[("head", "0123456")]);
        let fault = record_with(&world.run, "s4", Some(&short), true).expect_err("short head");
        assert!(fault.contains("no full head"), "{fault}");
        assert!(!dir(&world, "s4").join("handback.md").exists());
        let agreed = form(kind, "agreed", &[]);
        assert_eq!(
            lines(record_with(&world.run, "s4", Some(&agreed), true)),
            ["form s4 agreed"]
        );
        assert!(!dir(&world, "s4").join("handback.md").exists());
        assert_eq!(row(&world, "s4").state, StepState::Review);

        // 1: in form, with no handback.md: written unchanged and recorded.
        super::super::reviewed_for(&dir(&world, "s4"), &agreed);
        assert_eq!(
            lines(record(&world, "s4", Some(&agreed))),
            ["form s4 agreed", "next agreed"]
        );
        assert_eq!(
            fs::read_to_string(dir(&world, "s4").join("handback.md")).expect("file"),
            agreed
        );
        assert_eq!(row(&world, "s4").state, StepState::Agreed);

        // 1: a sentence: nothing recorded, the deadline off, the anomaly, a
        // successor at once.
        let state = world.run.read("state.tsv");
        assert_eq!(
            lines(record(&world, "s3", Some(SENTENCE))),
            [
                format!("no-handback s3: `{SENTENCE}` is not `key: value`"),
                "successor s3 why=stale".to_owned(),
            ]
        );
        assert_eq!(world.run.read("state.tsv"), state);
        assert!(!dir(&world, "s3").join("handback.md").exists());
        assert!(!dir(&world, "s3").join("recorded.tsv").exists());
        assert!(!dir(&world, "s3").join("deadline").exists());
        let anomalies = world.run.read("anomalies.md");
        assert!(
            anomalies.contains(&format!(
                "A1. owner s3 own returned with no hand-back: `{SENTENCE}` is not `key: value`"
            )),
            "{anomalies}"
        );

        // 2: a handback.md newer than the newest brief is recorded, and on
        // its replay the reply is nothing more.
        let more = form(
            kind,
            "more",
            &[
                ("step", "s3"),
                ("mr", "-"),
                ("head", "-"),
                ("blocking", "-"),
                ("risk", "-"),
                ("next", "first review"),
            ],
        );
        let more = more.replace("step: s4", "step: s3");
        write_handback(&world, "s3", &more);
        assert_eq!(lines(record(&world, "s3", Some(SENTENCE))), ["next more"]);
        let replay = lines(record(&world, "s3", Some(SENTENCE)));
        assert_eq!(replay.len(), 1, "{replay:?}");
        assert!(replay[0].starts_with("replay s3: "), "{replay:?}");
        // A later owner's brief makes the file old: the reply is checked.
        let brief = dir(&world, "s3").join("brief-own-2.md");
        fs::write(&brief, "# Step owner\n").expect("brief");
        let out = lines(record(&world, "s3", Some(SENTENCE)));
        assert_eq!(out[1], "successor s3 why=stale", "{out:?}");
        assert!(
            world
                .run
                .read("anomalies.md")
                .contains("owner s3 own 2 returned")
        );
    }

    #[test]
    fn a_reply_with_no_file_is_recorded_in_form_and_else_starts_a_successor_on_both_forges() {
        for kind in KINDS {
            replies(kind);
        }
    }

    /// #9775: an unanswered stop gives no successor, since the job may still
    /// run; the anomaly says so.
    fn unanswered(kind: ForgeKind) {
        let world = world(kind, Vec::new());
        let end = |lines: &[&str]| {
            replying::jobs_stopped(
                &world.run,
                "s3",
                &dir(&world, "s3"),
                "s3 own",
                "no form",
                lines.iter().map(|line| (*line).to_owned()).collect(),
            )
            .expect("the end of the stop")
        };
        assert_eq!(
            end(&["stopped s3 ci-wait", "unanswered s3 cli-1 4242"]),
            [
                "stopped s3 ci-wait",
                "unanswered s3 cli-1 4242",
                "no-successor s3: a job may still run; repeat stop-jobs --step s3 until it prints no unanswered line",
            ]
        );
        assert!(!dir(&world, "s3").join("deadline").exists());
        let anomalies = world.run.read("anomalies.md");
        assert!(anomalies.contains("started no successor"), "{anomalies}");
        assert_eq!(
            end(&["stopped s3 cli-1"]),
            ["stopped s3 cli-1", "successor s3 why=stale"]
        );
    }

    #[test]
    fn an_unanswered_stop_holds_the_successor_on_both_forges() {
        for kind in KINDS {
            unanswered(kind);
        }
    }

    /// Acceptance 3: a fixer started and not ended keeps the owner's path.
    fn fixers(kind: ForgeKind) {
        let world = world(kind, Vec::new());
        world
            .run
            .log("s4", "- 2026-12-15T10:05:00Z start: s4 fix 2")
            .expect("log");
        assert_eq!(
            lines(record(&world, "s4", Some(SENTENCE))),
            [
                format!("no-handback s4: `{SENTENCE}` is not `key: value`"),
                "fixer s4 fix 2 may run".to_owned(),
            ]
        );
        assert!(dir(&world, "s4").join("deadline").exists());
        assert_eq!(world.run.read("anomalies.md"), "");
        // A log that cannot be read leaves that unknown: no successor.
        let log = dir(&world, "s4").join("log.md");
        let text = fs::read(&log).expect("log");
        fs::write(&log, b"\xff\n").expect("log");
        let unread = record(&world, "s4", Some(SENTENCE)).expect_err("unread log");
        assert!(unread.contains("log.md"), "{unread}");
        assert!(dir(&world, "s4").join("deadline").exists());
        fs::write(&log, text).expect("log");
        world
            .run
            .log(
                "s4",
                "- 2026-12-15T10:09:00Z handback: fix 2: ended with no file",
            )
            .expect("log");
        assert_eq!(
            lines(record(&world, "s4", Some(SENTENCE))),
            [
                format!("no-handback s4: `{SENTENCE}` is not `key: value`"),
                "successor s4 why=stale".to_owned(),
            ]
        );
        assert!(!dir(&world, "s4").join("deadline").exists());
    }

    #[test]
    fn a_fixer_that_may_still_run_holds_the_successor_on_both_forges() {
        for kind in KINDS {
            fixers(kind);
        }
    }

    /// Acceptance 7: another open step on the issue, none, a taken name,
    /// and split parts.
    fn left_linked(kind: ForgeKind) {
        let world = world(
            kind,
            vec![
                step(kind, "s6", 4, StepState::Merged),
                step(kind, "s7", 4, StepState::Todo),
            ],
        );
        let agreed = form(kind, "agreed", &[("left", "the GitLab half")]);
        write_handback(&world, "s4", &agreed);
        assert_eq!(
            lines(record(&world, "s4", None)),
            ["next agreed", "remainder linked s7"]
        );
        let note = "left: the GitLab half, in step s7";
        assert_eq!(row(&world, "s4").note, note);
        assert_eq!(
            fs::read_to_string(dir(&world, "s4").join("left.tsv")).expect("left"),
            "the GitLab half\ts7\n"
        );
        write_handback(&world, "s4", &agreed);
        assert_eq!(
            lines(record(&world, "s4", None)),
            ["next agreed", "remainder linked s7"]
        );
        assert_eq!(row(&world, "s4").note, note);

        // None: a step to add, the next free name past a taken one.
        let world = self::world(kind, vec![step(kind, "s4-rest", 9, StepState::Todo)]);
        write_handback(&world, "s4", &merged(kind, "the docs"));
        let added = format!(
            "remainder add s4-rest2 {i} s4 the rest of {i} after step s4: the docs",
            i = issue(kind, 4)
        );
        assert_eq!(
            lines(record(&world, "s4", None)),
            [
                format!("landed {} {COMMIT}", names(kind).app),
                "next merged".to_owned(),
                added,
            ]
        );
        assert_eq!(row(&world, "s4").note, "left: the docs, in step s4-rest2");

        // Split parts, one merged among them.
        let world = self::world(
            kind,
            vec![
                step(kind, "s4-p2", 20, StepState::Merged),
                step(kind, "s4-p3", 21, StepState::Review),
            ],
        );
        let split = format!(
            "split: part 1 of the split posted on {}; parts s4-p2,s4-p3; left: parts s4-p2,s4-p3",
            issue(kind, 4)
        );
        set_note(&world, "s4", &split);
        write_handback(&world, "s4", &merged(kind, "parts 2 and 3"));
        let out = lines(record(&world, "s4", None));
        assert_eq!(
            out.last().map(String::as_str),
            Some("remainder linked s4-p2,s4-p3")
        );
        assert_eq!(
            row(&world, "s4").note,
            format!("{split}; left: parts 2 and 3, in step s4-p2,s4-p3")
        );
    }

    #[test]
    fn what_is_left_is_linked_or_a_step_added_on_both_forges() {
        for kind in KINDS {
            left_linked(kind);
        }
    }

    /// Acceptance 8: a replay adds the step again until it is added; a taken
    /// name moves on; once added and merged, the replay line alone, and a
    /// re-record links it.
    fn left_replayed(kind: ForgeKind) {
        let world = world(kind, Vec::new());
        let text = merged(kind, "the docs");
        write_handback(&world, "s4", &text);
        let add = |name: &str| {
            format!(
                "remainder add {name} {i} s4 the rest of {i} after step s4: the docs",
                i = issue(kind, 4)
            )
        };
        assert_eq!(
            lines(record(&world, "s4", None)).last(),
            Some(&add("s4-rest"))
        );
        let replay = lines(record(&world, "s4", None));
        assert_eq!(replay.len(), 2, "{replay:?}");
        assert!(replay[0].starts_with("replay s4: "), "{replay:?}");
        assert_eq!(replay[1], add("s4-rest"));

        // Another issue's step took the name: the next free one, recorded.
        add_step(&world, step(kind, "s4-rest", 9, StepState::Todo));
        assert_eq!(lines(record(&world, "s4", None))[1], add("s4-rest2"));
        assert_eq!(
            fs::read_to_string(dir(&world, "s4").join("left.tsv")).expect("left"),
            "the docs\ts4-rest2\n"
        );

        // Added and merged, the note replaced: the replay line alone.
        add_step(&world, step(kind, "s4-rest2", 4, StepState::Merged));
        set_note(&world, "s4", "-");
        assert_eq!(lines(record(&world, "s4", None)).len(), 1);
        write_handback(&world, "s4", &text);
        assert_eq!(
            lines(record(&world, "s4", None)).last().map(String::as_str),
            Some("remainder linked s4-rest2")
        );
        assert_eq!(row(&world, "s4").note, "left: the docs, in step s4-rest2");
    }

    fn add_step(world: &World, added: Step) {
        add(world, added);
    }

    #[test]
    fn a_replay_adds_the_rest_again_until_its_step_is_added_on_both_forges() {
        for kind in KINDS {
            left_replayed(kind);
        }
    }

    /// #9922: a step of another issue under the proposed name holds nothing,
    /// though the note's entry reads as one naming split parts; a true split
    /// part holds the rest.
    fn parts_replayed(kind: ForgeKind) {
        const LEFT: &str = "parts still needed";
        let world = world(kind, Vec::new());
        write_handback(&world, "s4", &merged(kind, LEFT));
        let add = |name: &str| {
            format!(
                "remainder add {name} {i} s4 the rest of {i} after step s4: {LEFT}",
                i = issue(kind, 4)
            )
        };
        assert_eq!(
            lines(record(&world, "s4", None)).last(),
            Some(&add("s4-rest"))
        );
        add_step(&world, step(kind, "s4-rest", 9, StepState::Todo));
        let replay = lines(record(&world, "s4", None));
        assert_eq!(replay.last(), Some(&add("s4-rest2")), "{replay:?}");

        // A `left: ` the note held before the split hides no part.
        for held in ["", "left: docs; "] {
            let world = self::world(kind, vec![step(kind, "s4-p2", 20, StepState::Merged)]);
            let split = format!(
                "{held}split: part 1 of the split posted on {}; parts s4-p2; left: parts s4-p2",
                issue(kind, 4)
            );
            set_note(&world, "s4", &split);
            write_handback(&world, "s4", &merged(kind, LEFT));
            assert_eq!(
                lines(record(&world, "s4", None)).last().map(String::as_str),
                Some("remainder linked s4-p2")
            );
            let replay = lines(record(&world, "s4", None));
            assert_eq!(replay.len(), 1, "{replay:?}");
        }
    }

    #[test]
    fn a_replay_takes_only_a_true_split_part_for_the_rest_on_both_forges() {
        for kind in KINDS {
            parts_replayed(kind);
        }
    }

    /// #9208 acceptance 5: the end-of-session sweep over a run whose owner
    /// left one job prints `stopped <step> <job>` and notes it in the step's
    /// log; a job that outlives its KILL prints `unanswered <step> <job>
    /// <pid>` and is noted nowhere. The stop of one directory is played, as
    /// a real process that outlives a KILL can't be made.
    fn swept(kind: ForgeKind) {
        let world = world(kind, Vec::new());
        let dirs = replying::swept(&world.run, None).expect("swept");
        let names: Vec<&str> = dirs.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["s3", "s4"]);
        let s4 = dir(&world, "s4");
        let printed = replying::stop_step_jobs_with(&world.run, &dirs, "the reason", |dir| {
            if dir == s4 {
                vec![
                    ("ci-wait".to_owned(), JobStop::Stopped),
                    ("land".to_owned(), JobStop::Unanswered(4242)),
                ]
            } else {
                Vec::new()
            }
        })
        .expect("sweep");
        assert_eq!(printed, ["stopped s4 ci-wait", "unanswered s4 land 4242"]);
        let log = world.run.read("steps/s4/log.md");
        assert!(log.contains(" note: stopped ci-wait: the reason"), "{log}");
        assert!(!log.contains("land"), "{log}");
        assert_eq!(
            replying::swept(&world.run, Some("s3"))
                .expect("one step")
                .len(),
            1
        );
    }

    #[test]
    fn the_sweep_prints_each_job_stopped_and_each_unanswered_on_both_forges() {
        for kind in KINDS {
            swept(kind);
        }
    }

    /// Acceptance 9: protocol 1 on a resumed version-58 fixture with its
    /// owner brief refuses `--reply` and `--check`, and records as before.
    #[test]
    fn protocol_one_refuses_the_reply_and_the_check() {
        for kind in KINDS {
            let n = names(kind);
            let fixture = v58_fixture_tests::fixture_dir(kind, "live");
            let world = v58_fixture_tests::load(kind, &fixture);
            let started = lines(start_run(&v58_fixture_tests::start_run_v58(
                &world.scratch().join("s2"),
                n.epic,
                2,
                &[],
            )));
            let run = Run {
                dir: started[0].strip_prefix("run ").expect("run line").into(),
            };
            assert_eq!(run.protocol(), Ok(1));
            let dir = run.step_dir("s2").expect("dir");
            fs::write(dir.join("brief-own.md"), "# Step owner: s2 own\n").expect("brief");
            let pr2 = format!("{}{}12", n.app, n.change);
            let handback = format!(
                "step: s2\nverdict: escalate\nmr: {pr2}\nhead: b2b2b2b\nmerged: -\nlanding: -\ndone_by: -\nred_after: 1\nrounds: 3\nblocking: 2\nother: 1\ncapped: 1\nescalate: infra ci down\nfound: none\n"
            );
            for check in [false, true] {
                let fault =
                    record_with(&run, "s2", Some(&handback), check).expect_err("protocol 1");
                assert!(fault.contains("protocol 2's"), "{fault}");
            }
            assert!(!dir.join("handback.md").exists());
            for step in [None, Some("typo".to_owned())] {
                let fault = replying::stop_jobs(&StopJobsArgs {
                    run: run.dir.clone(),
                    step,
                })
                .map(|_| ())
                .expect_err("protocol 1");
                assert!(fault.contains("protocol 2's"), "{fault}");
            }
            assert!(!run.dir.join("steps").join("typo").exists());
            fs::write(dir.join("handback.md"), &handback).expect("handback");
            assert_eq!(
                lines(record_with(&run, "s2", None, false)),
                ["escalate infra ci down", "next escalate"]
            );
        }
    }
}
