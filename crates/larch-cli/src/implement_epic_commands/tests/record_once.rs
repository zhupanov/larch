//! The owner's hand-back recorded once, or not at all (#9173), on both fake
//! forges with a named call set to fail: a replay changes nothing; a forge
//! failure keeps what was made, exits 3, and a run again makes only the moves
//! left; a refusal exits 1 with the deadline kept; a move to `agreed` calls no
//! forge, and one to `merged` only reads the step's PRs; and protocol 1 records as version 58 did.
#[cfg(test)]
mod record_once_tests {
    use super::super::{World, block_on, lines, names, v58_fixtures::v58_fixture_tests};
    use crate::implement_epic_commands::{
        ImplementEpicCommand, Outcome, Run, SetArgs, StepOnlyArgs, checkpoint::checkpoint_with,
        checkpoint::start_run, cleaning::clean_step, steps, unfinished::admit,
    };
    use clap::Parser;
    use larch_core::implement_epic::{
        forge::{FailureKind, ForgeKind},
        table::{StateTable, Step, StepKind, StepState},
        utc_now,
    };
    use larch_test_support::CallHook;
    use nix::{sys::stat::Mode, unistd::mkfifo};
    use std::{
        fmt::Write as _,
        fs,
        path::PathBuf,
        time::{Duration, Instant, SystemTime},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const COMMIT: &str = "c0ffee1c0ffee1c0ffee1c0ffee1c0ffee1c0ffe";
    /// Every call `record` could make of the forge.
    const CALLS: [&str; 7] = [
        "read_change",
        "comments",
        "post_comment",
        "set_status",
        "current_user",
        "read_epic",
        "write_epic_body",
    ];

    fn issue(kind: ForgeKind, number: u32) -> String {
        format!("{}#{number}", names(kind).app)
    }

    fn pr(kind: ForgeKind, number: u32) -> String {
        format!("{}{}{number}", names(kind).app, names(kind).change)
    }

    /// A protocol-2 run with steps `s2` doing with no PR, `s3` doing at PR
    /// 50, and `s4` in review at PR 51, on issues `#2` to `#4`.
    fn world(kind: ForgeKind) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        let mut steps = Vec::new();
        for (number, state, prs) in [
            (2, StepState::Doing, &[][..]),
            (3, StepState::Doing, &[50][..]),
            (4, StepState::Review, &[51][..]),
        ] {
            let reference = issue(kind, number);
            world.forge.add_issue(&reference, "Leaf", "A leaf.\n");
            world
                .forge
                .state()
                .issues
                .get_mut(&reference)
                .expect("child")
                .parent = Some(n.epic.to_owned());
            let mut step = Step::new(&format!("s{number}"), StepKind::Issue, Some(&reference));
            step.state = state;
            step.mr = prs.iter().map(|number| pr(kind, *number)).collect();
            step.head = prs.iter().map(|_| HEAD.to_owned()).collect();
            step.decided_alone = Some(0);
            steps.push(step);
        }
        world.run.write("protocol", "2\n").expect("protocol");
        world.run.write("recordings-kept", "1\n").expect("kept");
        world
            .run
            .save_table(&StateTable::new(steps))
            .expect("table");
        world.run.write("running", "s2\ns3\ns4\n").expect("running");
        for step in ["s2", "s3", "s4"] {
            fs::write(dir(&world, step).join("deadline"), "1 10\n").expect("deadline");
        }
        world
    }

    fn dir(world: &World, step: &str) -> PathBuf {
        world.run.step_dir(step).expect("dir")
    }

    /// A full protocol-2 hand-back of `verdict` for `step` at PR 50, with
    /// `extra` replacing the form's lines of the same keys.
    fn form(kind: ForgeKind, step: &str, verdict: &str, extra: &[(&str, &str)]) -> String {
        let mr = pr(kind, 50);
        let mut fields = vec![
            ("step", step),
            ("verdict", verdict),
            ("mr", &mr),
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
            ("decided_alone", "2"),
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

    fn already_done(kind: ForgeKind, done_by: &str) -> String {
        form(
            kind,
            "s2",
            "already-done",
            &[
                ("mr", "-"),
                ("head", "-"),
                ("blocking", "-"),
                ("risk", "-"),
                ("done_by", done_by),
                ("red_after", "1"),
                ("found", "a stale doc"),
            ],
        )
    }

    /// Write `text` as `step`'s hand-back, timed by the clock a record line
    /// is, not the file system's coarser one, so that a file written after a
    /// record is never seen as written before it.
    fn write(world: &World, step: &str, text: &str) {
        let path = dir(world, step).join("handback.md");
        fs::write(&path, text).expect("handback");
        super::super::reviewed_for(&dir(world, step), text);
        fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(SystemTime::now()))
            .expect("mtime");
    }

    fn record_file(run: &Run, step: &str) -> Result<Outcome, String> {
        steps::record(&StepOnlyArgs {
            run: run.dir.clone(),
            step: step.to_owned(),
        })
    }

    fn record(world: &World, step: &str) -> Result<Outcome, String> {
        record_file(&world.run, step)
    }

    fn row(world: &World, step: &str) -> Step {
        world
            .run
            .table()
            .expect("table")
            .get(step)
            .expect("step")
            .clone()
    }

    fn recorded(world: &World, step: &str) -> Vec<String> {
        fs::read_to_string(dir(world, step).join("recorded.tsv"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn comments(world: &World, reference: &str) -> Vec<String> {
        world.forge.state().issues[reference]
            .comments
            .iter()
            .map(|comment| comment.body.clone())
            .collect()
    }

    /// Record `step` again: one `replay` line, exit 0, and the run's files,
    /// the deadline and the forge unchanged.
    fn replays(world: &World, step: &str, verdict: &str) {
        fs::write(dir(world, step).join("deadline"), "1 10\n").expect("deadline");
        let before = (
            world.run.read("state.tsv"),
            world.run.read("waiting.tsv"),
            world.run.lists(),
            recorded(world, step),
            world.forge.state().calls.len(),
        );
        let replay = lines(record(world, step));
        let file = fs::canonicalize(dir(world, step).join("handback.md")).expect("path");
        assert_eq!(replay.len(), 1, "{replay:?}");
        let want = format!("replay {step}: {} was recorded whole at ", file.display());
        assert!(replay[0].starts_with(&want), "{replay:?}");
        assert!(
            replay[0].ends_with(&format!(
                " (next {verdict}) and not written since: nothing changed, no line for the session again"
            )),
            "{replay:?}"
        );
        let after = (
            world.run.read("state.tsv"),
            world.run.read("waiting.tsv"),
            world.run.lists(),
            recorded(world, step),
            world.forge.state().calls.len(),
        );
        assert_eq!(after, before);
        assert!(dir(world, step).join("deadline").exists());
    }

    /// Acceptance 1 to 4: no forge for `agreed` and `merged`, replays, a
    /// successor's hand-back of the same text, and a file written back.
    fn replays_and_successors(kind: ForgeKind) {
        let world = world(kind);
        world.forge.state().denied = CALLS.iter().map(|call| (*call).to_owned()).collect();
        // 1: an agreed from doing with every forge call failing.
        write(&world, "s3", &form(kind, "s3", "agreed", &[]));
        assert_eq!(lines(record(&world, "s3")), ["next agreed"]);
        assert_eq!(row(&world, "s3").state, StepState::Agreed);
        assert_eq!(world.forge.state().calls, [] as [String; 0]);
        replays(&world, "s3", "agreed");

        // 2: a merged with red_after 1, which reads its PR alone, then its
        // replay.
        world.add_merged(&pr(kind, 51), "4-leaf", HEAD, COMMIT);
        world
            .forge
            .state()
            .denied
            .retain(|call| call != "read_change");
        let merged = form(
            kind,
            "s4",
            "merged",
            &[
                ("mr", &pr(kind, 51)),
                ("merged", COMMIT),
                ("landing", "merged"),
                ("red_after", "1"),
            ],
        );
        write(&world, "s4", &merged);
        let landed = [
            format!("landed {} {COMMIT}", names(kind).app),
            "next merged".to_owned(),
        ];
        assert_eq!(lines(record(&world, "s4")), landed);
        assert_eq!(
            (row(&world, "s4").state, row(&world, "s4").red_after),
            (StepState::Merged, 1)
        );
        replays(&world, "s4", "merged");
        assert_eq!(row(&world, "s4").red_after, 1);

        // 3: a successor's hand-back of the same text, written after the
        // record, is recorded, and then replays.
        write(&world, "s4", &merged);
        assert_eq!(lines(record(&world, "s4")), landed);
        assert_eq!(row(&world, "s4").red_after, 2);
        assert_eq!(recorded(&world, "s4").len(), 2);
        replays(&world, "s4", "merged");

        // 4: A, then B, then A written back by hand: recorded again.
        let a = form(
            kind,
            "s3",
            "more",
            &[("next", "first review"), ("blocking", "-")],
        );
        let b = form(
            kind,
            "s3",
            "more",
            &[("next", "round 2 fix"), ("blocking", "-")],
        );
        for text in [&a, &b, &a] {
            write(&world, "s3", text);
            assert_eq!(lines(record(&world, "s3")), ["next more"]);
        }
        let records = recorded(&world, "s3");
        let digest = |line: &str| line.split('\t').next().unwrap_or_default().to_owned();
        assert_eq!(records.len(), 4, "{records:?}");
        assert_eq!(digest(&records[1]), digest(&records[3]));
        assert_ne!(digest(&records[2]), digest(&records[3]));
        replays(&world, "s3", "more");
    }

    #[test]
    fn a_hand_back_recorded_whole_replays_and_a_successors_records_on_both_forges() {
        for kind in KINDS {
            replays_and_successors(kind);
        }
    }

    fn merged_pr(world: &World, kind: ForgeKind) -> String {
        let done = pr(kind, 12);
        world.add_merged(&done, "done-branch", HEAD, COMMIT);
        done
    }

    /// Acceptance 5: an already-done whose close fails after the note.
    fn a_failed_close(kind: ForgeKind) {
        let world = world(kind);
        let s2 = issue(kind, 2);
        let done = merged_pr(&world, kind);
        world
            .forge
            .script_refusal("set_status", FailureKind::Other, "set_status returned 502");
        write(&world, "s2", &already_done(kind, &done));
        let outcome = record(&world, "s2").expect("unrecorded");
        let line = format!(
            "unrecorded s2: recorded the fields, the read of {done}, the note, the deadline off; left the issue's status, already-done {done}, then what adds to the state and the session's lines (failed: set_status returned 502): run record again on this hand-back at the next checkpoint"
        );
        assert_eq!((outcome.code, outcome.lines), (3, vec![line.clone()]));
        let step = row(&world, "s2");
        assert_eq!(
            (step.state, step.rounds, step.decided_alone, step.red_after),
            (StepState::Doing, 2, Some(2), 0)
        );
        let s2_dir = dir(&world, "s2");
        assert!(!s2_dir.join("deadline").exists());
        assert_eq!(
            fs::read_to_string(s2_dir.join("unrecorded")).expect("unrecorded"),
            format!("{line}\n")
        );
        assert_eq!(recorded(&world, "s2"), [] as [String; 0]);
        let note = format!(
            "<!-- implement-epic:s2:done -->\nDone already by {done} (merge commit {COMMIT}); step `s2` of the epic records it."
        );
        assert_eq!(comments(&world, &s2), std::slice::from_ref(&note));
        assert!(world.forge.state().issues[&s2].open);

        let checkpoint = checkpoint(&world).expect("checkpoint");
        assert!(
            checkpoint.contains(&"unrecorded s2".to_owned()),
            "{checkpoint:?}"
        );

        // Again: the moves left, what adds, and the session's lines, once.
        assert_eq!(
            lines(record(&world, "s2")),
            [
                format!("status {s2} done"),
                "found a stale doc".to_owned(),
                "next already-done".to_owned()
            ]
        );
        let step = row(&world, "s2");
        assert_eq!((step.state, step.red_after), (StepState::Done, 1));
        assert_eq!(comments(&world, &s2), [note]);
        assert!(!world.forge.state().issues[&s2].open);
        assert!(!s2_dir.join("unrecorded").exists());
        assert_eq!(recorded(&world, "s2").len(), 1);
        replays(&world, "s2", "already-done");
    }

    /// Acceptance 6 and 7: a comment list that answers not-found, and a PR
    /// that is open.
    fn a_lost_list_and_an_open_pr(kind: ForgeKind) {
        let world = world(kind);
        let s2 = issue(kind, 2);
        let done = merged_pr(&world, kind);
        world
            .forge
            .script_refusal("comments", FailureKind::NotFound, "no such issue");
        write(&world, "s2", &already_done(kind, &done));
        let outcome = record(&world, "s2").expect("unrecorded");
        assert_eq!(outcome.code, 3);
        assert!(
            outcome.lines[0].contains("(not found: no such issue)"),
            "{:?}",
            outcome.lines
        );
        assert_eq!(comments(&world, &s2), [] as [String; 0]);
        assert!(dir(&world, "s2").join("unrecorded").exists());

        let world = self::world(kind);
        let open = pr(kind, 13);
        world.forge.add_change(&open, "open-branch", HEAD);
        write(&world, "s2", &already_done(kind, &open));
        assert_eq!(
            record(&world, "s2").map(|_| ()),
            Err(format!("{open} is not merged"))
        );
        let s2_dir = dir(&world, "s2");
        assert!(s2_dir.join("deadline").exists());
        assert!(!s2_dir.join("unrecorded").exists());
        assert_eq!(row(&world, "s2").state, StepState::Doing);
        assert_eq!(comments(&world, &s2), [] as [String; 0]);
    }

    /// Acceptance 8: a done with no PR, then its replay.
    fn a_done_why(kind: ForgeKind) {
        let world = world(kind);
        let s2 = issue(kind, 2);
        let why = "answered on the issue, nothing to change";
        write(&world, "s2", &already_done(kind, why));
        assert_eq!(
            lines(record(&world, "s2")),
            [
                format!("status {s2} done"),
                "found a stale doc".to_owned(),
                "next already-done".to_owned()
            ]
        );
        assert_eq!(row(&world, "s2").state, StepState::Done);
        let log = fs::read_to_string(dir(&world, "s2").join("log.md")).expect("log");
        assert_eq!(
            log.matches(&format!(" note: done with no PR: {why}"))
                .count(),
            1
        );
        assert_eq!(
            comments(&world, &s2),
            [format!(
                "<!-- implement-epic:s2:done -->\nStep s2 is done with no PR or review of its own: its Done-when holds with no change to make. {why} (/implement-epic)"
            )]
        );
        assert!(!world.forge.state().issues[&s2].open);
        replays(&world, "s2", "already-done");
    }

    #[test]
    fn an_already_done_records_its_forge_steps_once_on_both_forges() {
        for kind in KINDS {
            a_failed_close(kind);
            a_lost_list_and_an_open_pr(kind);
            a_done_why(kind);
        }
    }

    /// A `record` of another step made while an `already-done`'s forge
    /// steps are under way is kept: each later move reads the state afresh.
    fn another_record_meanwhile(kind: ForgeKind) {
        let world = world(kind);
        let s2 = issue(kind, 2);
        write(&world, "s3", &form(kind, "s3", "agreed", &[]));
        write(&world, "s2", &already_done(kind, "nothing to change"));
        let run = world.run.dir.clone();
        world.forge.state().before.insert(
            "set_status".to_owned(),
            CallHook(Box::new(move || {
                let s3 = std::thread::spawn(move || lines(record_file(&Run { dir: run }, "s3")))
                    .join()
                    .expect("thread");
                assert_eq!(s3, ["next agreed"]);
            })),
        );
        assert_eq!(
            lines(record(&world, "s2")),
            [
                format!("status {s2} done"),
                "found a stale doc".to_owned(),
                "next already-done".to_owned()
            ]
        );
        assert_eq!(row(&world, "s2").state, StepState::Done);
        assert_eq!(row(&world, "s3").state, StepState::Agreed);
        assert_eq!(world.run.lists().running, ["s4"]);
        replays(&world, "s3", "agreed");
        assert_eq!(row(&world, "s3").state, StepState::Agreed);
    }

    #[test]
    fn a_record_of_another_step_meanwhile_is_kept_on_both_forges() {
        for kind in KINDS {
            another_record_meanwhile(kind);
        }
    }

    /// Acceptance 9: two records of one hand-back at once.
    #[test]
    fn two_records_at_once_record_one_and_replay_the_other() {
        let world = world(ForgeKind::GitHub);
        write(&world, "s3", &form(ForgeKind::GitHub, "s3", "agreed", &[]));
        let barrier = std::sync::Barrier::new(2);
        let run = &world.run;
        let outcomes: Vec<Vec<String>> = std::thread::scope(|scope| {
            let runs: Vec<_> = (0..2)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        lines(record_file(run, "s3"))
                    })
                })
                .collect();
            runs.into_iter()
                .map(|run| run.join().expect("thread"))
                .collect()
        });
        let replays = outcomes
            .iter()
            .filter(|lines| lines.len() == 1 && lines[0].starts_with("replay s3: "))
            .count();
        assert!(
            outcomes.contains(&vec!["next agreed".to_owned()]) && replays == 1,
            "{outcomes:?}"
        );
        assert_eq!(recorded(&world, "s3").len(), 1);
    }

    /// Record `step` with no receipt possible, as a crash right after the
    /// save of the state leaves it, and make the receipt possible again.
    fn interrupted(world: &World, step: &str) {
        let receipt = dir(world, step).join("recorded.tsv");
        let earlier = fs::read(&receipt).ok();
        let _ = fs::remove_file(&receipt);
        fs::create_dir(&receipt).expect("no receipt");
        record(world, step).expect_err("no receipt");
        fs::remove_dir(&receipt).expect("receipt");
        if let Some(bytes) = earlier {
            fs::write(&receipt, bytes).expect("receipt");
        }
    }

    /// The state as saved, an unfinished recording's too.
    fn saved(world: &World, step: &str) -> Step {
        StateTable::parse_for(&world.run.read("state.tsv"), 2)
            .expect("table")
            .get(step)
            .expect("step")
            .clone()
    }

    fn next_lines(world: &World) -> Vec<String> {
        lines(steps::next(&world.run))
    }

    #[test]
    fn an_interrupted_record_counts_its_reds_once_on_both_forges() {
        for kind in KINDS {
            let world = world(kind);
            write(
                &world,
                "s3",
                &form(kind, "s3", "agreed", &[("red_after", "1")]),
            );
            interrupted(&world, "s3");
            assert_eq!(saved(&world, "s3").red_after, 1);
            interrupted(&world, "s3");
            // Another command's save keeps what the recording saved.
            let table = world.run.table().expect("table");
            assert_eq!(table.get("s3").expect("s3").state, StepState::Doing);
            world.run.save_table(&table).expect("save");
            assert_eq!(saved(&world, "s3").state, StepState::Agreed);

            assert_eq!(lines(record(&world, "s3")), ["next agreed"]);
            assert_eq!(row(&world, "s3").red_after, 1);
            assert!(!dir(&world, "s3").join("recording.json").exists());
            replays(&world, "s3", "agreed");
            // A later owner's reds are added.
            fs::write(dir(&world, "s3").join("brief-own-2.md"), "x").expect("brief");
            let text = form(kind, "s3", "agreed", &[("red_after", "2")]);
            write(&world, "s3", &text);
            world.run.write("running", "s2\ns3\ns4\n").expect("running");
            let mut table = world.run.table().expect("table");
            table.get_mut("s3").expect("s3").state = StepState::Review;
            world.run.save_table(&table).expect("save");
            interrupted(&world, "s3");
            assert_eq!(lines(record(&world, "s3")), ["next agreed"]);
            assert_eq!(row(&world, "s3").red_after, 3);
        }
    }

    #[test]
    fn an_agreement_without_its_approval_row_lands_and_frees_nothing_on_both_forges() {
        for kind in KINDS {
            let world = world(kind);
            let mr = pr(kind, 50);
            let landing = format!("review-required {mr} needs a person");
            let mut table = world.run.table().expect("table");
            let mut dependent = Step::new("s5", StepKind::Issue, Some(&issue(kind, 5)));
            dependent.blocked_by = vec!["s4:agreed".to_owned()];
            table.steps.push(dependent);
            world.run.save_table(&table).expect("table");
            let owed = [("landing", landing.as_str()), ("blocking", "-")];
            let text = form(kind, "s4", "review-required", &owed);
            write(&world, "s4", &text);
            interrupted(&world, "s4");
            // As a larch that saved the agreement first would leave it.
            world.run.write("waiting.tsv", "").expect("waiting");
            assert_eq!(saved(&world, "s4").state, StepState::Agreed);
            assert_eq!(world.run.lists().running, ["s2", "s3"]);
            let next = next_lines(&world);
            assert!(
                next.iter().any(|line| line.starts_with(
                    "recording s4 review-required: the state is saved; left its waiting row"
                )) && !next.iter().any(|line| line.contains("land s4")
                    || line.contains("start s5")
                    || line.contains("review s4")),
                "{next:?}"
            );
            assert_eq!(next.last().map(String::as_str), Some("wait"));

            // An edited hand-back, or a later owner's, is not that one.
            write(&world, "s4", &text.replace("contested: 0", "contested: 1"));
            let why = record(&world, "s4").expect_err("edited");
            assert!(
                why.contains("not the hand-back whose recording began")
                    && why.contains("left its waiting row"),
                "{why}"
            );
            let step = dir(&world, "s4");
            let copy = fs::read_to_string(step.join("recording.md")).expect("copy");
            assert_eq!(copy, text);
            write(&world, "s4", &copy);
            fs::write(step.join("brief-own-2.md"), "x").expect("brief");
            let why = record(&world, "s4").expect_err("later owner");
            assert!(why.contains("`s4 own 2`"), "{why}");
            fs::remove_file(step.join("brief-own-2.md")).expect("brief");

            let lines = lines(record(&world, "s4"));
            assert_eq!(
                lines,
                [format!("approval {mr}"), "next review-required".to_owned()]
            );
            let rows = world.run.waiting().expect("waiting");
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].holds, ["s4"]);
            assert_eq!(row(&world, "s4").state, StepState::Agreed);
            // A new hand-back can't use the exception on the agreed row.
            write(&world, "s4", &text.replace("contested: 0", "contested: 1"));
            let why = record(&world, "s4").expect_err("agreed");
            assert!(why.contains("already in review"), "{why}");
        }
    }

    #[test]
    fn a_change_since_an_interrupted_record_is_refused_and_named() {
        let world = world(ForgeKind::GitHub);
        write(&world, "s3", &form(ForgeKind::GitHub, "s3", "agreed", &[]));
        interrupted(&world, "s3");
        let text = world.run.read("state.tsv");
        let mut table = StateTable::parse_for(&text, 2).expect("table");
        table.get_mut("s3").expect("s3").state = StepState::Dropped;
        world
            .run
            .write("state.tsv", &table.render())
            .expect("state");
        let why = record(&world, "s3").expect_err("changed");
        assert!(
            why.starts_with(
                "s3 has an unfinished recording of its `agreed` hand-back (left the fields"
            ) && why.contains("something else changed the step, now dropped, since"),
            "{why}"
        );
        world.run.write("state.tsv", &text).expect("state");
        assert_eq!(lines(record(&world, "s3")), ["next agreed"]);
    }

    /// Leave `step`'s interrupted recording as a larch before #9790 would.
    fn as_an_earlier_larch(world: &World, step: &str) {
        fs::remove_file(dir(world, step).join("recording.json")).expect("earlier");
        let _ = fs::remove_file(world.run.dir.join("recordings-kept"));
    }

    /// The operator's `answer` to `question`, which holds `step`.
    fn answer(world: &World, step: &str, question: &str, answer: &str) {
        world.run.write("waiting.tsv", "").expect("waiting");
        let text = format!("answer: {question} holds {step}: {answer}");
        log(world, step, &text);
    }

    /// Add `entry`, `<phase>: <text>`, to the timeline of `step`.
    fn log(world: &World, step: &str, entry: &str) {
        let line = format!("- {} {entry}", utc_now());
        world.run.log(step, &line).expect("log");
    }

    /// A checkpoint of `world`'s run.
    fn checkpoint(world: &World) -> Result<Vec<String>, String> {
        let transcripts = world.scratch().join("transcripts");
        fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
        block_on(checkpoint_with(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            Some(&transcripts),
            false,
            false,
            None,
        ))
        .map(|outcome| outcome.lines)
    }

    /// What a larch before #9790 left, which kept no `recording.json`.
    #[test]
    fn an_earlier_larchs_partial_record_is_finished_or_asked_about() {
        for marked in [true, false] {
            let world = world(ForgeKind::GitHub);
            let red = [("red_after", "1")];
            write(&world, "s3", &form(ForgeKind::GitHub, "s3", "agreed", &red));
            interrupted(&world, "s3");
            as_an_earlier_larch(&world, "s3");
            let step = dir(&world, "s3");
            let mark = step.join("handback-recorded");
            if marked {
                fs::write(&mark, "2999-01-01T00:00:00Z\n").expect("mark");
                assert_eq!(lines(record(&world, "s3")), ["next agreed"]);
            } else {
                fs::remove_file(&mark).expect("mark");
                let why = record(&world, "s3").expect_err("unclear");
                assert!(why.contains("holds the step"), "{why}");
                assert_eq!(world.run.waiting().expect("waiting")[0].holds, ["s3"]);
            }
            assert_eq!(row(&world, "s3").red_after, 1);
        }
    }

    /// Set the row of `step` in the state.
    fn change(world: &World, step: &str, change: impl FnOnce(&mut Step)) {
        let mut table = world.run.table().expect("table");
        change(table.get_mut(step).expect("step"));
        world.run.save_table(&table).expect("save");
    }

    /// Give `world` a step `s5` on issue `number`.
    fn add_s5(world: &World, number: u32, blocked_by: &[&str]) {
        let mut step = Step::new(
            "s5",
            StepKind::Issue,
            Some(&issue(ForgeKind::GitHub, number)),
        );
        step.blocked_by = blocked_by.iter().map(|&item| item.to_owned()).collect();
        let mut table = world.run.table().expect("table");
        table.steps.push(step);
        world.run.save_table(&table).expect("save");
    }

    /// Stopped between the save of the table and that of the lists: the step
    /// is still on the running list, its reds counted.
    #[test]
    fn an_earlier_larchs_more_is_asked_about_while_the_step_still_runs() {
        let world = world(ForgeKind::GitHub);
        let more = [
            ("next", "round 2 fix"),
            ("blocking", "-"),
            ("red_after", "2"),
        ];
        write(&world, "s3", &form(ForgeKind::GitHub, "s3", "more", &more));
        interrupted(&world, "s3");
        as_an_earlier_larch(&world, "s3");
        let _ = fs::remove_file(dir(&world, "s3").join("handback-recorded"));
        world.run.write("running", "s2\ns3\ns4\n").expect("running");
        let why = record(&world, "s3").expect_err("unclear");
        assert!(why.contains("its 2 red(s) counted"), "{why}");
        assert_eq!(row(&world, "s3").red_after, 2);
        // Fewer reds than its own prove them uncounted.
        world.run.write("waiting.tsv", "").expect("waiting");
        fs::remove_file(dir(&world, "s3").join("recording.json")).expect("recording");
        change(&world, "s3", |row| row.red_after = 1);
        assert_eq!(lines(record(&world, "s3")), ["next more"]);
        assert_eq!(row(&world, "s3").red_after, 3);
    }

    #[test]
    fn an_earlier_owners_receipt_of_the_same_text_hides_no_partial_record() {
        let world = world(ForgeKind::GitHub);
        let text = form(ForgeKind::GitHub, "s3", "agreed", &[("red_after", "1")]);
        write(&world, "s3", &text);
        assert_eq!(lines(record(&world, "s3")), ["next agreed"]);
        change(&world, "s3", |row| row.state = StepState::Review);
        fs::write(dir(&world, "s3").join("brief-own-2.md"), "x").expect("brief");
        write(&world, "s3", &text);
        interrupted(&world, "s3");
        as_an_earlier_larch(&world, "s3");
        let _ = fs::remove_file(dir(&world, "s3").join("handback-recorded"));
        let why = record(&world, "s3").expect_err("unclear");
        assert!(why.contains("holds the step"), "{why}");
        assert_eq!(saved(&world, "s3").red_after, 2);
        assert_eq!(recorded(&world, "s3").len(), 1);
    }

    /// An earlier larch's agreement with no `recording.json` frees no
    /// dependent and admits no landing, before its question, while it waits
    /// for the answer, and after it, until it is recorded.
    #[test]
    fn an_earlier_larchs_agreement_frees_nothing_until_it_is_recorded() {
        let world = world(ForgeKind::GitHub);
        add_s5(&world, 5, &["s3:agreed"]);
        let text = form(ForgeKind::GitHub, "s3", "agreed", &[("red_after", "1")]);
        write(&world, "s3", &text);
        interrupted(&world, "s3");
        as_an_earlier_larch(&world, "s3");
        let _ = fs::remove_file(dir(&world, "s3").join("handback-recorded"));
        let held = |tail: &str| {
            let next = next_lines(&world);
            assert!(
                next.iter()
                    .any(|line| line.starts_with("recording s3 agreed: ") && line.ends_with(tail)),
                "{next:?}"
            );
            assert!(
                !next
                    .iter()
                    .any(|line| line.contains("start s5") || line.contains("land s3")),
                "{next:?}"
            );
            let refused = admitted(&world, &["step", "merged", "s3"]).expect_err("held");
            assert!(refused.starts_with("step s3 is held for its hand-back"));
            assert_eq!(row(&world, "s3").state, StepState::Review);
            assert_eq!(saved(&world, "s3").state, StepState::Agreed);
        };
        held("counted; run record --step s3");
        record(&world, "s3").expect_err("unclear");
        held("once question q1 is answered and its answer applied, run record --step s3");
        // Its question holds it now, so the session has nothing to wait for.
        world.run.write("running", "").expect("running");
        for step in ["s2", "s4"] {
            change(&world, step, |row| row.state = StepState::Dropped);
        }
        let next = next_lines(&world);
        assert_eq!(next.last().map(String::as_str), Some("blocked"), "{next:?}");

        // Withdrawn, or lost with a broken session: asked again.
        world.run.write("waiting.tsv", "").expect("waiting");
        let why = record(&world, "s3").expect_err("no answer");
        assert!(why.contains("question q2 holds the step"), "{why}");
        // Answered: they are counted. The hand-back says so.
        answer(&world, "s3", "q2", "Yes, they are counted");
        let why = record(&world, "s3").expect_err("not applied");
        assert!(why.contains("Apply the operator's answer"), "{why}");
        write(&world, "s3", &text.replace("red_after: 1", "red_after: 0"));
        held("; run record --step s3");
        assert_eq!(lines(record(&world, "s3")), ["next agreed"]);
        let row = row(&world, "s3");
        assert_eq!((row.state, row.red_after), (StepState::Agreed, 1));
        let next = next_lines(&world);
        assert!(next.contains(&"start s5 issue".to_owned()), "{next:?}");
    }

    /// The answer that the reds are not counted, applied as the refusal says.
    #[test]
    fn an_earlier_larchs_uncounted_reds_are_added_by_hand() {
        let world = world(ForgeKind::GitHub);
        let text = form(
            ForgeKind::GitHub,
            "s4",
            "agreed",
            &[
                ("mr", &pr(ForgeKind::GitHub, 51)),
                ("blocking", "-"),
                ("red_after", "1"),
            ],
        );
        write(&world, "s4", &text);
        interrupted(&world, "s4");
        as_an_earlier_larch(&world, "s4");
        let _ = fs::remove_file(dir(&world, "s4").join("handback-recorded"));
        record(&world, "s4").expect_err("unclear");
        answer(&world, "s4", "q1", "yes, not counted");
        steps::set(&SetArgs {
            run: world.run.dir.clone(),
            step: "s4".to_owned(),
            fields: vec!["red_after=2".to_owned()],
            force: false,
        })
        .map(drop)
        .expect("set");
        write(&world, "s4", &text.replace("red_after: 1", "red_after: 0"));
        assert_eq!(lines(record(&world, "s4")), ["next agreed"]);
        let row = row(&world, "s4");
        assert_eq!((row.state, row.red_after), (StepState::Agreed, 2));
    }

    /// The add reads the state once the forge has answered, so it puts back
    /// no row from before a recording that ended meanwhile.
    #[test]
    fn an_add_spanning_another_steps_receipt_keeps_its_agreement_on_both_forges() {
        for kind in KINDS {
            let world = world(kind);
            let text = form(kind, "s3", "agreed", &[("red_after", "1")]);
            write(&world, "s3", &text);
            interrupted(&world, "s3");
            world.forge.add_issue(&issue(kind, 5), "Leaf", "A leaf.\n");
            let dir = world.run.dir.clone();
            world.forge.state().before.insert(
                "read_issue".to_owned(),
                CallHook(Box::new(move || {
                    let s3 = std::thread::spawn(move || lines(record_file(&Run { dir }, "s3")))
                        .join()
                        .expect("thread");
                    assert_eq!(s3, ["next agreed"]);
                })),
            );
            let run = world.run.dir.display().to_string();
            let number = issue(kind, 5);
            let argv = [
                "implement-epic",
                "add",
                "--run",
                &run,
                "--kind",
                "issue",
                "--issue",
                &number,
                "--step",
                "s6",
            ];
            let ImplementEpicCommand::Add(added) = Line::try_parse_from(argv).expect("parses").verb
            else {
                panic!("no add");
            };
            assert_eq!(lines(steps::add(&added)), ["added s6"]);
            let row = saved(&world, "s3");
            assert_eq!((row.state, row.red_after), (StepState::Agreed, 1));
            assert_eq!(saved(&world, "s6").state, StepState::Todo);
        }
    }

    /// Reds saved for a `more` or `escalate` that names no PR: the row's stay.
    #[test]
    fn an_earlier_larchs_hand_back_that_keeps_the_rows_pr_is_asked_about() {
        for (verdict, extra) in [
            ("more", ("next", "round 2 fix")),
            ("escalate", ("escalate", "infra ci down")),
        ] {
            let world = world(ForgeKind::GitHub);
            let given = [
                ("mr", "-"),
                ("head", "-"),
                ("blocking", "-"),
                ("red_after", "1"),
                extra,
            ];
            write(
                &world,
                "s3",
                &form(ForgeKind::GitHub, "s3", verdict, &given),
            );
            interrupted(&world, "s3");
            as_an_earlier_larch(&world, "s3");
            let _ = fs::remove_file(dir(&world, "s3").join("handback-recorded"));
            let why = record(&world, "s3").expect_err("unclear");
            assert!(why.contains("question q1 holds the step"), "{why}");
            assert_eq!(saved(&world, "s3").red_after, 1);
        }
    }

    /// A merge an earlier larch stopped at its agreement, before `record`.
    #[test]
    fn an_earlier_larchs_merge_stopped_at_its_agreement_frees_nothing() {
        let world = world(ForgeKind::GitHub);
        add_s5(&world, 5, &["s4:agreed"]);
        world.add_merged(&pr(ForgeKind::GitHub, 51), "4-leaf", HEAD, COMMIT);
        let merged = [
            ("mr", &*pr(ForgeKind::GitHub, 51)),
            ("merged", COMMIT),
            ("landing", "merged"),
            ("red_after", "1"),
        ];
        write(
            &world,
            "s4",
            &form(ForgeKind::GitHub, "s4", "merged", &merged),
        );
        fs::remove_file(world.run.dir.join("recordings-kept")).expect("earlier");
        change(&world, "s4", |row| row.state = StepState::Agreed);
        let next = next_lines(&world);
        assert!(
            next.iter()
                .any(|line| line.starts_with("recording s4 merged: "))
                && !next
                    .iter()
                    .any(|line| line.contains("start s5") || line.contains("land s4")),
            "{next:?}"
        );
        admitted(&world, &["land", "--step", "s4"]).expect_err("held");
        assert_eq!(row(&world, "s4").state, StepState::Review);
        assert_eq!(
            lines(record(&world, "s4")).last().map(String::as_str),
            Some("next merged")
        );
        let row = row(&world, "s4");
        assert_eq!((row.state, row.red_after), (StepState::Merged, 1));
    }

    /// In an earlier larch's run, a new hand-back at the heads of an
    /// agreement recorded whole is no recording begun in review.
    #[test]
    fn a_new_hand_back_after_an_agreement_is_held_not_admitted() {
        let world = world(ForgeKind::GitHub);
        fs::remove_file(world.run.dir.join("recordings-kept")).expect("earlier");
        let given = [("mr", &*pr(ForgeKind::GitHub, 51)), ("blocking", "-")];
        let text = form(ForgeKind::GitHub, "s4", "agreed", &given);
        write(&world, "s4", &text);
        assert_eq!(lines(record(&world, "s4")), ["next agreed"]);
        // As the next owner's brief does.
        fs::remove_file(dir(&world, "s4").join("handback-recorded")).expect("mark");
        write(&world, "s4", &text.replace("contested: 0", "contested: 1"));
        for _ in 0..2 {
            let why = record(&world, "s4").expect_err("ambiguous");
            assert!(why.contains("question q1 holds the step"), "{why}");
        }
        assert_eq!(recorded(&world, "s4").len(), 1);
        // The answer that it had not begun, applied as the refusal says.
        answer(&world, "s4", "q1", "no");
        for _ in 0..2 {
            let why = record(&world, "s4").expect_err("not begun");
            assert!(why.contains("it had not begun: move handback.md"), "{why}");
        }
        assert_eq!(recorded(&world, "s4").len(), 1);
        for name in ["handback.md", "recording.json"] {
            let path = dir(&world, "s4").join(name);
            fs::rename(&path, path.with_extension("aside")).expect("aside");
        }
        assert_eq!(row(&world, "s4").state, StepState::Agreed);
        assert!(
            !next_lines(&world)
                .iter()
                .any(|line| line.starts_with("recording s4"))
        );
    }

    /// An unclear agreement of `s3` with one red, its key written `key`, which
    /// question `q1` asks about: the hand-back.
    fn asked_about(world: &World, key: &str) -> String {
        let red = [("red_after", "1")];
        let text = form(ForgeKind::GitHub, "s3", "agreed", &red).replace("red_after:", key);
        write(world, "s3", &text);
        interrupted(world, "s3");
        as_an_earlier_larch(world, "s3");
        let _ = fs::remove_file(dir(world, "s3").join("handback-recorded"));
        let why = record(world, "s3").expect_err("unclear");
        assert!(why.contains("question q1 holds the step"), "{why}");
        text
    }

    /// Only the operator's answer to that question, saying yes, settles it.
    #[test]
    fn no_other_line_or_answer_settles_an_unclear_recording() {
        let world = world(ForgeKind::GitHub);
        let text = asked_about(&world, "red_after:");
        write(&world, "s3", &text.replace("red_after: 1", "red_after: 0"));
        let mut number = 1;
        let mut asks_again = |entries: &[&str]| {
            world.run.write("waiting.tsv", "").expect("waiting");
            for entry in entries {
                let entry = entry.replace("<q>", &format!("q{number}"));
                log(&world, "s3", &entry);
            }
            number += 1;
            let why = record(&world, "s3").expect_err("no answer");
            let asked = format!("question q{number} holds the step");
            assert!(why.contains(&asked), "{why}");
            assert_eq!(recorded(&world, "s3"), [] as [String; 0]);
        };
        // Withdrawn, a note quoting an answer.
        asks_again(&[
            "answer: <q> holds s3",
            "note: <q> withdrawn: moot",
            "note: he wrote answer: <q> holds s3: yes",
        ]);
        // Its number given to another question since, or another step's.
        asks_again(&["ask: <q> holds s3: Ship it?", "answer: <q> holds s3: yes"]);
        asks_again(&["answer: <q> holds s4: yes"]);
        asks_again(&["answer: <q> holds s3: not sure"]);
        // An answer from before it was asked.
        let old = "- 2020-01-01T00:00:00Z answer: q5 holds s3: yes";
        world.run.log("s3", old).expect("log");
        asks_again(&[]);
        answer(&world, "s3", "q6", "yes, counted");
        assert_eq!(lines(record(&world, "s3")), ["next agreed"]);
        assert_eq!(row(&world, "s3").red_after, 1);
    }

    /// The reds are found by the parser's rules for a key.
    #[test]
    fn a_spaced_red_count_is_not_counted_again() {
        let world = world(ForgeKind::GitHub);
        let text = asked_about(&world, " red_after :");
        answer(&world, "s3", "q1", "yes, counted");
        let why = record(&world, "s3").expect_err("not applied");
        assert!(why.contains("Apply the operator's answer"), "{why}");
        assert_eq!(saved(&world, "s3").red_after, 1);
        let applied = text.replace(" red_after : 1", "red_after : 0");
        write(&world, "s3", &applied);
        assert_eq!(lines(record(&world, "s3")), ["next agreed"]);
        assert_eq!(row(&world, "s3").red_after, 1);
    }

    #[test]
    fn a_checkpoint_that_cannot_keep_an_unclear_recording_publishes_nothing() {
        let world = world(ForgeKind::GitHub);
        asked_about(&world, "red_after:");
        // As it was before `record`; the write of what is kept fails.
        let step = dir(&world, "s3");
        for name in ["recording.json", "recording.md"] {
            fs::remove_file(step.join(name)).expect("kept");
        }
        fs::create_dir(step.join("recording.md")).expect("no file");
        let epic = names(ForgeKind::GitHub).epic;
        let body = || world.forge.state().issues[epic].body.clone();
        let before = body();
        let why = checkpoint(&world).expect_err("not kept");
        assert!(why.contains("so nothing is published"), "{why}");
        assert_eq!(body(), before);
        fs::remove_dir(step.join("recording.md")).expect("file");
        checkpoint(&world).expect("kept");
        assert!(step.join("recording.json").is_file());
        assert_ne!(body(), before);
    }

    /// One recording's state lock is held from its save of the state through
    /// its receipt, so another step's record waits and reads both.
    #[test]
    fn a_record_of_another_step_waits_for_the_receipt_and_both_rows_stay() {
        let world = world(ForgeKind::GitHub);
        let kind = ForgeKind::GitHub;
        let more = [
            ("next", "round 2 fix"),
            ("blocking", "-"),
            ("red_after", "1"),
            ("left", "the docs"),
        ];
        write(&world, "s3", &form(kind, "s3", "more", &more));
        let mr = pr(kind, 51);
        write(&world, "s4", &form(kind, "s4", "agreed", &[("mr", &mr)]));
        // Its log is read right after the save of the state: hold it there.
        let log = dir(&world, "s3").join("log.md");
        mkfifo(&log, Mode::S_IRUSR | Mode::S_IWUSR).expect("fifo");
        std::thread::scope(|scope| {
            let first = scope.spawn(|| lines(record(&world, "s3")));
            let deadline = Instant::now() + Duration::from_secs(60);
            while saved(&world, "s3").red_after == 0 {
                assert!(Instant::now() < deadline, "the state is not saved");
                std::thread::sleep(Duration::from_millis(5));
            }
            let lock = fs::read_to_string(world.run.dir.join("state.lock"));
            let other = scope.spawn(|| lines(record(&world, "s4")));
            // Its reader is there once this opens; the log is a file after.
            let writer = fs::OpenOptions::new().write(true).open(&log);
            fs::remove_file(&log).expect("log");
            drop(writer.expect("writer"));
            assert!(lock.expect("held").contains(" state s3 "));
            assert_eq!(first.join().expect("s3"), ["next more"]);
            assert_eq!(other.join().expect("s4"), ["next agreed"]);
        });
        assert_eq!(saved(&world, "s3").red_after, 1);
        assert_eq!(saved(&world, "s4").state, StepState::Agreed);
    }

    /// Another step's record, whole, while one is interrupted, keeps what
    /// that one saved.
    #[test]
    fn a_record_of_another_step_keeps_an_interrupted_ones_saved_row() {
        let world = world(ForgeKind::GitHub);
        let kind = ForgeKind::GitHub;
        write(
            &world,
            "s3",
            &form(kind, "s3", "agreed", &[("red_after", "1")]),
        );
        interrupted(&world, "s3");
        let mr = pr(kind, 51);
        write(&world, "s4", &form(kind, "s4", "agreed", &[("mr", &mr)]));
        assert_eq!(lines(record(&world, "s4")), ["next agreed"]);
        for (step, reds) in [("s3", 1), ("s4", 0)] {
            let row = saved(&world, step);
            assert_eq!((row.state, row.red_after), (StepState::Agreed, reds));
        }
        assert_eq!(lines(record(&world, "s3")), ["next agreed"]);
        assert_eq!(row(&world, "s3").red_after, 1);
        assert_eq!(row(&world, "s4").state, StepState::Agreed);
    }

    #[test]
    fn a_changed_issue_is_refused_before_any_forge_call_on_both_forges() {
        for kind in KINDS {
            let world = world(kind);
            write(&world, "s2", &already_done(kind, "nothing to change"));
            world
                .forge
                .script_refusal("set_status", FailureKind::Other, "set_status returned 502");
            assert_eq!(record(&world, "s2").expect("unrecorded").code, 3);
            interrupted(&world, "s2");
            assert_eq!(saved(&world, "s2").state, StepState::Done);
            let (own, other) = (issue(kind, 2), issue(kind, 4));
            let set = |issue: &str| {
                let mut table = world.run.table().expect("table");
                table.get_mut("s2").expect("s2").issue = Some(issue.to_owned());
                world.run.save_table(&table).expect("save");
            };
            set(&other);
            let calls = world.forge.state().calls.len();
            let why = record(&world, "s2").expect_err("another issue");
            assert!(
                why.contains(&format!("is the issue step of {other} now")),
                "{why}"
            );
            assert_eq!(world.forge.state().calls.len(), calls);
            assert_eq!(comments(&world, &other), [] as [String; 0]);
            assert_eq!(row(&world, "s2").state, StepState::Doing);
            set(&own);
            assert_eq!(
                lines(record(&world, "s2")).last().unwrap(),
                "next already-done"
            );
            assert_eq!(comments(&world, &own).len(), 1);
        }
    }

    #[test]
    fn a_retry_notes_an_approval_and_a_remainder_once() {
        let world = world(ForgeKind::GitHub);
        let kind = ForgeKind::GitHub;
        world.add_merged(&pr(kind, 51), "4-leaf", HEAD, COMMIT);
        add_s5(&world, 4, &[]);
        let text = form(
            kind,
            "s4",
            "merged",
            &[
                ("mr", &pr(kind, 51)),
                ("merged", COMMIT),
                ("landing", "merged"),
                (
                    "approvals",
                    "approvals|bypassed|protection on main|https://u",
                ),
                ("left", "the docs"),
            ],
        );
        write(&world, "s4", &text);
        for _ in 0..3 {
            interrupted(&world, "s4");
        }
        let lines = lines(record(&world, "s4"));
        assert!(
            lines.contains(&"remainder linked s5".to_owned()),
            "{lines:?}"
        );
        assert_eq!(
            row(&world, "s4").note,
            "approvals bypassed protection on main; left: the docs, in step s5"
        );
    }

    #[test]
    fn a_retry_links_the_remainder_to_the_steps_first_chosen() {
        let world = world(ForgeKind::GitHub);
        add_s5(&world, 3, &[]);
        let left = [("left", "the docs")];
        write(
            &world,
            "s3",
            &form(ForgeKind::GitHub, "s3", "agreed", &left),
        );
        // Stopped right after the save of the state.
        let mark = dir(&world, "s3").join("handback-recorded");
        fs::create_dir(&mark).expect("no mark");
        record(&world, "s3").expect_err("no mark");
        fs::remove_dir(&mark).expect("mark");
        assert_eq!(saved(&world, "s3").state, StepState::Agreed);
        change(&world, "s5", |row| row.state = StepState::Dropped);
        assert_eq!(
            lines(record(&world, "s3")),
            ["next agreed", "remainder linked s5"]
        );
        assert_eq!(row(&world, "s3").note, "left: the docs, in step s5");
    }

    #[test]
    fn a_retry_keeps_the_step_first_proposed_for_the_remainder() {
        let world = world(ForgeKind::GitHub);
        let kind = ForgeKind::GitHub;
        // The note's entry of it reads as one naming split parts.
        write(
            &world,
            "s3",
            &form(kind, "s3", "agreed", &[("left", "parts still needed")]),
        );
        interrupted(&world, "s3");
        add_s5(&world, 3, &[]);
        // Another issue's step took the name: refused, the step still held.
        change(&world, "s5", |row| {
            row.name = "s3-rest".to_owned();
            row.issue = Some(issue(kind, 5));
        });
        let why = record(&world, "s3").expect_err("taken");
        assert!(
            why.contains("to step s3-rest, which does not hold"),
            "{why}"
        );
        assert_eq!(row(&world, "s3").state, StepState::Doing);
        change(&world, "s3-rest", |row| {
            row.name = "s5".to_owned();
            row.issue = Some(issue(kind, 3));
        });
        let own = issue(kind, 3);
        assert_eq!(
            lines(record(&world, "s3")),
            [
                "next agreed".to_owned(),
                format!(
                    "remainder add s3-rest {own} s3 the rest of {own} after step s3: parts still needed"
                )
            ]
        );
        assert_eq!(
            row(&world, "s3").note,
            "left: parts still needed, in step s3-rest"
        );
    }

    #[test]
    fn a_recording_whose_approval_row_is_there_keeps_the_session() {
        let world = world(ForgeKind::GitHub);
        let kind = ForgeKind::GitHub;
        let mr = pr(kind, 51);
        let landing = format!("review-required {mr} needs a person");
        let owed = [("mr", mr.as_str()), ("landing", landing.as_str())];
        write(&world, "s4", &form(kind, "s4", "review-required", &owed));
        interrupted(&world, "s4");
        assert_eq!(world.run.waiting().expect("waiting")[0].holds, ["s4"]);
        for step in ["s2", "s3"] {
            change(&world, step, |row| row.state = StepState::Dropped);
        }
        world.run.write("running", "").expect("running");
        let next = next_lines(&world);
        assert_eq!(next.last().map(String::as_str), Some("wait"), "{next:?}");
        record(&world, "s4").map(drop).expect("recorded");
        let next = next_lines(&world);
        assert_eq!(next.last().map(String::as_str), Some("blocked"), "{next:?}");
    }

    #[derive(Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    /// Whether the verb `argv` may act on `world`'s run.
    fn admitted(world: &World, argv: &[&str]) -> Result<(), String> {
        let run = world.run.dir.display().to_string();
        let line = ["implement-epic", argv[0], "--run", &run]
            .into_iter()
            .chain(argv[1..].iter().copied());
        admit(&Line::try_parse_from(line).expect("parses").verb)
    }

    #[test]
    fn a_held_step_is_refused_to_every_command_but_record_and_give_up() {
        let world = world(ForgeKind::GitHub);
        write(&world, "s3", &form(ForgeKind::GitHub, "s3", "agreed", &[]));
        interrupted(&world, "s3");
        let commands: [&[&str]; 9] = [
            &["land"],
            &["land-record", "--file", "x"],
            &["brief", "--role", "owner", "--template", "x"],
            &["split-start"],
            &["chore"],
            &["clean"],
            &["step", "review", "s3"],
            &["step", "merged", "s3"],
            &["step", "drop", "s3"],
        ];
        let argv = |command: &[&'static str], step: &'static str| -> Vec<&'static str> {
            if command[0] == "step" {
                vec![command[0], command[1], step]
            } else {
                command.iter().copied().chain(["--step", step]).collect()
            }
        };
        for command in commands {
            let why = admitted(&world, &argv(command, "s3")).expect_err(command[0]);
            assert!(
                why.starts_with("step s3 is held for its hand-back: recording s3 agreed: "),
                "{why}"
            );
            assert_eq!(admitted(&world, &argv(command, "s4")), Ok(()));
        }
        assert_eq!(admitted(&world, &["step", "give-up", "s3"]), Ok(()));
        assert_eq!(admitted(&world, &["record", "--step", "s3"]), Ok(()));
        let kept = block_on(clean_step(world.dyn_forge(), &world.run, "s3", &[])).expect("clean");
        assert!(
            kept.len() == 1 && kept[0].starts_with("kept s3 step s3 is held for its hand-back"),
            "{kept:?}"
        );
        assert_eq!(lines(record(&world, "s3")), ["next agreed"]);
        for command in commands {
            assert_eq!(admitted(&world, &argv(command, "s3")), Ok(()));
        }
    }

    /// Acceptance 10: protocol 1 on a resumed version-58 fixture records
    /// twice, and a forge failure is exit 1.
    #[test]
    fn protocol_one_records_twice_and_fails_with_exit_one() {
        for kind in KINDS {
            let n = names(kind);
            let dir = v58_fixture_tests::fixture_dir(kind, "live");
            let world = v58_fixture_tests::load(kind, &dir);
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
            let handback = run.step_dir("s2").expect("dir").join("handback.md");
            let pr2 = format!("{}{}12", n.app, n.change);
            fs::write(
                &handback,
                format!(
                    "step: s2\nverdict: escalate\nmr: {pr2}\nhead: b2b2b2b\nmerged: -\nlanding: -\ndone_by: -\nred_after: 1\nrounds: 3\nblocking: 2\nother: 1\ncapped: 1\nescalate: infra ci down\nfound: none\n"
                ),
            )
            .expect("handback");
            for _ in 0..2 {
                assert_eq!(
                    lines(record_file(&run, "s2")),
                    ["escalate infra ci down", "next escalate"]
                );
            }
            let table = run.table().expect("table");
            assert_eq!(table.get("s2").expect("s2").red_after, 2);
            assert!(!run.dir.join("steps/s2/recorded.tsv").exists());
            world.forge.state().failing.insert("read_change".to_owned());
            fs::write(
                &handback,
                format!(
                    "step: s2\nverdict: already-done\nmr: -\nhead: -\nmerged: -\nlanding: -\ndone_by: {pr2}\nred_after: 0\nrounds: 0\nblocking: -\nother: -\ncapped: 0\nescalate: none\nfound: none\n"
                ),
            )
            .expect("handback");
            let fault = record_file(&run, "s2").map(|_| ()).expect_err("exit 1");
            assert!(fault.contains("read_change returned 502"), "{fault}");
        }
    }
}
