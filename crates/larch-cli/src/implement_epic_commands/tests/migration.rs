//! Moving a protocol-1 epic to protocol 2 (#9141), on both fake forges and
//! the version-58 fixtures: the first `loop-start` of a new protocol-2 loop
//! migrates the tables, a head that does not resolve holds its step until
//! `migrate --step --head` answers it, `--dry-run` writes nothing, and a
//! loop pinned to protocol 1 never migrates.
#[cfg(test)]
mod migration_tests {
    use super::super::{
        World, block_on,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names,
        v58_fixtures::v58_fixture_tests::{fixture_dir, load_into},
    };
    use crate::implement_epic_commands::{
        looping::loop_dir,
        migrating::{Answer, Migrated, Request, migrate_now, pr_history, set_test_histories},
    };
    use larch_core::implement_epic::{
        blocks,
        forge::ForgeKind,
        migrate::{HeadResolution, resolve_head},
        table::{Review, StepState, WaitingKind},
    };
    use larch_test_support::{BodyEdit, GitFixture, GitRepository};
    use std::fmt::Write as _;
    use std::path::{Path, PathBuf};
    use std::{collections::BTreeMap, fs};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// The full SHA a fixture's short head stands for.
    fn full(short: &str) -> String {
        format!("{short:0<40}")
    }

    /// Each PR of the fixtures, with its short head.
    fn prs(kind: ForgeKind) -> Vec<(String, &'static str)> {
        let n = names(kind);
        let pr = |project: &str, number: u32| format!("{project}{}{number}", n.change);
        vec![
            (pr(n.lib, 11), "a1a1a1a"),
            (pr(n.app, 12), "b2b2b2b"),
            (pr(n.lib, 13), "c3c3c3c"),
            (pr(n.app, 14), "d4d4d4d"),
            (pr(n.lib, 15), "e5e5e5e"),
            (pr(n.app, 103), "c0ffee1"),
        ]
    }

    /// Every PR's history: its head's full SHA, and a commit no head names.
    fn histories(kind: ForgeKind) -> BTreeMap<String, Vec<String>> {
        prs(kind)
            .into_iter()
            .map(|(pr, short)| (pr, vec![full(short), "9".repeat(40)]))
            .collect()
    }

    /// A loop on the fixture `epic`, PR histories set.
    fn on_fixture(kind: ForgeKind, epic: &str) -> Loop {
        let looped = Loop::new(kind);
        load_into(&looped.world, kind, &fixture_dir(kind, epic));
        set_test_histories(Some(histories(kind)));
        looped
    }

    fn body(looped: &Loop) -> String {
        looped.world.forge.state().issues[looped.epic].body.clone()
    }

    fn migrate(looped: &Loop, dry_run: bool, answer: Option<Answer>) -> Result<Migrated, String> {
        let request = Request {
            epic: looped.epic,
            scratch: &looped.scratch(),
            loop_dir: &looped.dir(),
            dry_run,
            answer,
        };
        migrate_now(&request)
    }

    fn rendered(migrated: &Migrated) -> Vec<String> {
        migrated
            .lines
            .iter()
            .map(larch_core::implement_epic::migrate::Line::render)
            .collect()
    }

    /// Acceptance 1: a new protocol-2 loop migrates the live fixture.
    #[test]
    fn a_new_protocol_two_loop_migrates_the_live_fixture() {
        for kind in KINDS {
            let n = names(kind);
            let looped = on_fixture(kind, "live");
            let printed = looped.start();
            let file = looped.dir().join("migration.md");
            assert_eq!(printed[0], "protocol\t2", "{printed:?}");
            assert_eq!(
                printed[1],
                format!("migration\t{}\t0\t5\t0", file.display()),
                "{printed:?}"
            );
            let after = body(&looped);
            let content = blocks::read_block(&after, "state").expect("state");
            assert!(content.starts_with("Protocol: 2\n"), "{content}");
            assert!(
                content.contains("Migrated from protocol 1 at ")
                    && content.contains(": b102 p101 s1 s2 s3 s4 r1 p1\n"),
                "{content}"
            );
            let state = blocks::read_state(&after, 2)
                .expect("read")
                .expect("state")
                .state;
            let step = |name: &str| state.table.get(name).expect(name).clone();
            assert_eq!(step("s1").head, [full("a1a1a1a")]);
            let s2 = step("s2");
            assert_eq!((s2.state, s2.review), (StepState::Review, Review::Disputed));
            assert!(
                state
                    .waiting
                    .iter()
                    .any(|row| row.kind == WaitingKind::Person
                        && row.reference == "p101"
                        && row.holds == ["s2"])
            );
            let s3 = step("s3");
            assert_eq!(s3.state, StepState::Review);
            assert_eq!(s3.mr, [format!("{}{}13", n.lib, n.change)]);
            assert_eq!(s3.head, [full("c3c3c3c")]);
            let s4 = step("s4");
            assert_eq!(s4.state, StepState::Review);
            assert_eq!(
                s4.mr,
                [
                    format!("{}{}14", n.app, n.change),
                    format!("{}{}15", n.lib, n.change)
                ]
            );
            assert_eq!(s4.head, [full("d4d4d4d"), full("e5e5e5e")]);
            assert_eq!(step("r1").state, StepState::Agreed);
            let written = fs::read_to_string(&file).expect("migration.md");
            for line in [
                format!(
                    "head s3 {}{}13 c3c3c3c {}",
                    n.lib,
                    n.change,
                    full("c3c3c3c")
                ),
                "review s3: agreed under protocol 1, no panel evidence".to_owned(),
                "review s4: agreed under protocol 1, no panel evidence".to_owned(),
                "kept s2 review disputed: its person step decides".to_owned(),
                "kept r1 agreed: its formatter recheck is its gate".to_owned(),
            ] {
                assert!(written.lines().any(|got| got == line), "{line}\n{written}");
            }
            // A later start of the running loop does not migrate again.
            // The session's run keeps the migration line for its checkpoints.
            let run = looped.run(1, value(&printed, "id"));
            let kept = fs::read_to_string(run.join("migrated")).expect("migrated");
            assert!(kept.starts_with("Migrated from protocol 1 at "), "{kept}");
            set_test_histories(None);
        }
    }

    /// Acceptance 2: a short head that resolves to two commits holds its step
    /// with a question; the rest migrate, and `--step --head` completes it.
    #[test]
    fn a_head_that_does_not_resolve_holds_its_step_until_answered() {
        for kind in KINDS {
            let n = names(kind);
            let looped = on_fixture(kind, "live");
            let pr = format!("{}{}13", n.lib, n.change);
            let mut map = histories(kind);
            let other = format!("c3c3c3c{}", "1".repeat(33));
            map.insert(pr.clone(), vec![full("c3c3c3c"), other.clone()]);
            set_test_histories(Some(map));
            let printed = looped.start();
            assert!(printed[1].ends_with("\t0\t4\t1"), "{printed:?}");
            let state = |looped: &Loop| {
                blocks::read_state(&body(looped), 2)
                    .expect("read")
                    .expect("state")
                    .state
            };
            let held = state(&looped);
            let s3 = held.table.get("s3").expect("s3");
            assert_eq!(
                (s3.state, s3.head.as_slice()),
                (StepState::Agreed, ["c3c3c3c".to_owned()].as_slice())
            );
            let why = format!(
                "head c3c3c3c of {pr} resolves to several: {} {other}",
                full("c3c3c3c")
            );
            assert!(
                held.waiting
                    .iter()
                    .any(|row| row.reference == "q1" && row.holds == ["s3"] && row.why == why),
                "{:?}",
                held.waiting
            );
            assert_eq!(held.table.get("s4").expect("s4").state, StepState::Review);

            let answered = migrate(
                &looped,
                false,
                Some(Answer {
                    step: "s3".to_owned(),
                    pr: pr.clone(),
                    sha: full("c3c3c3c"),
                }),
            )
            .expect("answer");
            assert_eq!(
                rendered(&answered),
                [
                    format!("head s3 {pr} c3c3c3c {}", full("c3c3c3c")),
                    "review s3: agreed under protocol 1, no panel evidence".to_owned(),
                ]
            );
            let done = state(&looped);
            let s3 = done.table.get("s3").expect("s3");
            assert_eq!(
                (s3.state, s3.head.clone()),
                (StepState::Review, vec![full("c3c3c3c")])
            );
            assert!(!done.waiting.iter().any(|row| row.reference == "q1"));
            set_test_histories(None);
        }
    }

    /// Acceptance 6: `--dry-run` reads and resolves, and writes nothing.
    #[test]
    fn a_dry_run_writes_nothing() {
        for kind in KINDS {
            let looped = on_fixture(kind, "live");
            let before = body(&looped);
            let migrated = migrate(&looped, true, None).expect("dry run");
            assert!(
                rendered(&migrated)
                    .iter()
                    .any(|line| line.starts_with("review s3"))
            );
            assert_eq!(body(&looped), before);
            assert!(!looped.dir().join("migration.md").exists());
            assert!(
                looped
                    .world
                    .forge
                    .state()
                    .calls
                    .iter()
                    .all(|call| !call.contains("write")
                        && !call.contains("post")
                        && !call.contains("create")),
                "{:?}",
                looped.world.forge.state().calls
            );
            set_test_histories(None);
        }
    }

    /// Acceptance 7: the finished fixture migrates with only its columns
    /// renamed and its short head resolved.
    #[test]
    fn the_finished_fixture_migrates_with_only_column_renames() {
        for kind in KINDS {
            let looped = on_fixture(kind, "finished");
            let before = blocks::read_state(&body(&looped), 2)
                .expect("read")
                .expect("state")
                .state;
            let migrated = migrate(&looped, false, None).expect("migrate");
            let lines = rendered(&migrated);
            assert!(
                lines.iter().all(|line| line.starts_with("head ")
                    || line.starts_with("migration hand-backs none: ")),
                "{lines:?}"
            );
            let after_body = body(&looped);
            let after = blocks::read_state(&after_body, 2)
                .expect("read")
                .expect("state");
            assert_eq!(after.protocol, 2);
            let mut expected = before;
            for step in &mut expected.table.steps {
                for head in &mut step.head {
                    if head.len() == 7 {
                        *head = full(head);
                    }
                }
            }
            assert_eq!(after.state.table, expected.table);
            assert_eq!(after.state.waiting, expected.waiting);
            assert_eq!(after.state.found, expected.found);
            let content = blocks::read_block(&after_body, "state").expect("state");
            assert!(
                content.contains("```found.tsv\nissue\tfound_in\tagainst\t"),
                "{content}"
            );
            set_test_histories(None);
        }
    }

    /// Acceptance 5: a loop pinned to protocol 1 never migrates, even under
    /// a larch whose setting is protocol 2: it prints version 58's eight
    /// lines and its sessions see the epic unchanged.
    #[test]
    fn a_protocol_one_loop_never_migrates() {
        for kind in KINDS {
            let looped = on_fixture(kind, "live");
            let old = loop_dir(&looped.scratch(), looped.epic);
            fs::create_dir_all(&old).expect("old");
            fs::write(old.join("epic"), format!("{}\n", looped.epic)).expect("epic");
            fs::write(old.join("protocol"), "1\n").expect("pin");
            fs::write(old.join("sessions"), "1\n").expect("sessions");
            let before = body(&looped);
            for session in ["session 2", "session 3"] {
                let printed = looped.start();
                assert_eq!(printed.len(), 8, "{printed:?}");
                assert_eq!(printed[1], session, "{printed:?}");
                assert_eq!(body(&looped), before);
            }
            assert!(!looped.dir().exists());
            set_test_histories(None);
        }
    }

    /// A migration that fails leaves the epic at protocol 1, and the start
    /// says why.
    #[test]
    fn a_failed_migration_leaves_protocol_one() {
        for kind in KINDS {
            let looped = on_fixture(kind, "live");
            let broken =
                body(&looped).replace("```state.tsv\nstep\tkind", "```state.tsv\nstep\tkinds");
            looped
                .world
                .forge
                .state()
                .issues
                .get_mut(looped.epic)
                .expect("epic")
                .body
                .clone_from(&broken);
            let refused = looped.start_limited(&looped.scratch(), Some("2"), &[], None, None);
            let why = refused.expect_err("refused");
            assert!(why.starts_with("refused migration: "), "{why}");
            assert_eq!(body(&looped), broken);
            set_test_histories(None);
        }
    }

    fn git(repository: &GitRepository, arguments: &[&str]) -> String {
        let output = repository.git(arguments).expect("run git");
        assert!(
            output.success(),
            "git {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    /// Rule 8's lookup: a bare clone of the PR's project with the PR's own
    /// head ref fetched (`refs/pull/<n>/head` on GitHub,
    /// `refs/merge-requests/<n>/head` on GitLab), walked from that ref.
    #[test]
    fn the_lookup_walks_the_prs_head_ref_in_a_bare_clone() {
        for kind in KINDS {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            let source = GitRepository::builder(GitFixture::Refs)
                .build()
                .expect("fixture");
            git(&source, &["checkout", "--quiet", "-b", "pr-7"]);
            source.write("topic.txt", b"x\n").expect("write");
            git(&source, &["add", "--", "topic.txt"]);
            git(&source, &["commit", "--quiet", "-m", "topic"]);
            let tip = git(&source, &["rev-parse", "HEAD"]);
            let bare = source.workspace_root().join("served.git");
            let bare_text = bare.display().to_string();
            let root = source.root().display().to_string();
            git(&source, &["clone", "--quiet", "--bare", &root, &bare_text]);
            let head_ref = match kind {
                ForgeKind::GitHub => "refs/pull/7/head",
                ForgeKind::GitLab => "refs/merge-requests/7/head",
            };
            git(
                &source,
                &["push", "--quiet", &bare_text, &format!("pr-7:{head_ref}")],
            );
            world.forge.add_project(n.app);
            world
                .forge
                .state()
                .settings
                .get_mut(n.app)
                .expect("project")
                .clone_url = bare_text;
            set_test_histories(None);
            let pr = format!("{}{}7", n.app, n.change);
            let mut history =
                block_on(pr_history(world.dyn_forge(), world.scratch(), &pr)).expect("history");
            assert_eq!(history.first(), Some(&tip));
            assert_eq!(
                resolve_head(&tip[..7], &history),
                Ok(HeadResolution::Full(tip.clone()))
            );
            let mut expected: Vec<String> = git(&source, &["rev-list", "pr-7"])
                .lines()
                .map(str::to_owned)
                .collect();
            history.sort();
            expected.sort();
            assert_eq!(history, expected);
            assert!(
                !world
                    .scratch()
                    .join("implement-epic")
                    .read_dir()
                    .is_ok_and(
                        |mut entries| entries.any(|entry| entry.is_ok_and(|entry| entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with("migration-")))
                    ),
                "the work directory is removed"
            );
        }
    }

    /// An ended version-58 loop whose last session names its run directory,
    /// holding `handbacks` (step, text), and `found.tsv` rows.
    fn old_loop(looped: &Loop, handbacks: &[(&str, &str)], found: &[(&str, &str)]) -> PathBuf {
        let scratch = looped.scratch();
        let slug = looped.epic.replace(['/', '#', '&', '!'], "-");
        let run = scratch
            .join("implement-epic")
            .join(format!("{slug}-20261214T000000Z"));
        for (step, text) in handbacks {
            let dir = run.join("steps").join(step);
            fs::create_dir_all(&dir).expect("step dir");
            fs::write(dir.join("handback.md"), text).expect("hand-back");
        }
        fs::create_dir_all(&run).expect("run");
        fs::write(run.join("epic"), format!("{}\n", looped.epic)).expect("epic");
        let mut tsv = "issue\tstep\tbug_of\n".to_owned();
        for (issue, step) in found {
            let _ = writeln!(tsv, "{issue}\t{step}\t-");
        }
        fs::write(run.join("found.tsv"), tsv).expect("found");
        let old = loop_dir(&scratch, looped.epic);
        fs::create_dir_all(&old).expect("old loop");
        fs::write(old.join("epic"), format!("{}\n", looped.epic)).expect("epic");
        fs::write(old.join("sessions"), "1\n").expect("sessions");
        fs::write(
            old.join("session-1.md"),
            format!(
                "session: 1\nverdict: done\nrun: {}\ncontinuation: /c\nsummary: /s.md\nwhy: w\n",
                run.display()
            ),
        )
        .expect("session hand-back");
        run
    }

    const B102: &str = "step: b102\nverdict: escalate\nmr: -\nhead: -\nmerged: -\nlanding: -\ndone_by: -\nred_after: 0\nrounds: 1\nblocking: 1\nother: 0\ncapped: 0\nescalate: disputed findings-1.md 1\nfound: Lib panics on empty input\nfound: Docs miss the flag\n";

    fn titled(looped: &Loop, prefix: &str) -> Vec<String> {
        looped
            .world
            .forge
            .state()
            .issues
            .iter()
            .filter(|(_, issue)| issue.title.starts_with(prefix))
            .map(|(reference, _)| reference.clone())
            .collect()
    }

    fn file_lines(path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Acceptance 3: a hand-back recorded in part (one found issue filed in
    /// the run directory, a `disputed` escalation owed) carries the issue,
    /// files the other found line and exactly one person step; a second
    /// start after a crash between the two parts files nothing more.
    #[test]
    fn a_partly_recorded_handback_is_finished_once() {
        for kind in KINDS {
            let n = names(kind);
            let looped = on_fixture(kind, "live");
            let carried = format!("{}#201", n.lib);
            old_loop(&looped, &[("b102", B102)], &[(&carried, "b102")]);
            // The body write of the first start fails: the crash between the parts.
            looped
                .world
                .forge
                .state()
                .body_edits
                .push_back(BodyEdit::Append("\n".to_owned()));
            let crashed = looped.start_limited(&looped.scratch(), Some("2"), &[], None, None);
            assert!(
                crashed
                    .as_ref()
                    .is_err_and(|why| why.starts_with("refused migration: ")),
                "{crashed:?}"
            );
            let filed = titled(&looped, "b102: ");
            assert_eq!(filed.len(), 2, "{filed:?}");
            let printed = looped.start();
            assert!(printed[1].ends_with("\t1\t5\t0"), "{printed:?}");
            assert_eq!(titled(&looped, "b102: "), filed, "nothing filed again");
            let state = blocks::read_state(&body(&looped), 2)
                .expect("read")
                .expect("state")
                .state;
            let b102 = state.table.get("b102").expect("b102");
            assert_eq!((b102.rounds, b102.review), (1, Review::Disputed));
            assert!(
                state
                    .found
                    .iter()
                    .any(|row| row.issue == carried && row.found_in == "b102")
            );
            let persons = state
                .waiting
                .iter()
                .filter(|row| row.kind == WaitingKind::Person && row.holds == ["b102"])
                .count();
            assert_eq!(persons, 1, "{:?}", state.waiting);
            let written = file_lines(&looped.dir().join("migration.md"));
            for line in [
                "recorded b102 escalate".to_owned(),
                format!("carried b102 {carried}"),
            ] {
                assert!(written.contains(&line), "{line}\n{written:?}");
            }
            let work = written
                .iter()
                .filter(|line| line.starts_with("filed b102 "))
                .collect::<std::collections::BTreeSet<_>>();
            assert_eq!(work.len(), 2, "{written:?}");
            set_test_histories(None);
        }
    }

    /// Acceptance 4: a hand-back version 58's check refuses holds its step
    /// with a question row; it is not skipped.
    #[test]
    fn a_refused_handback_holds_its_step() {
        for kind in KINDS {
            let looped = on_fixture(kind, "live");
            let run = old_loop(&looped, &[("s1", "step: s1\nverdict: bogus\n")], &[]);
            let printed = looped.start();
            assert!(printed[1].ends_with("\t0\t4\t1"), "{printed:?}");
            let state = blocks::read_state(&body(&looped), 2)
                .expect("read")
                .expect("state")
                .state;
            let file = fs::canonicalize(run.join("steps/s1/handback.md")).expect("file");
            let prefix = format!(
                "a protocol-1 hand-back could not be recorded: {}: ",
                file.display()
            );
            assert!(
                state
                    .waiting
                    .iter()
                    .any(|row| row.kind == WaitingKind::Question
                        && row.holds == ["s1"]
                        && row.why.starts_with(&prefix)),
                "{:?}",
                state.waiting
            );
            assert_eq!(state.table.get("s1").expect("s1").head, ["a1a1a1a"]);
            set_test_histories(None);
        }
    }

    /// With no version-58 loop here, part (a) does nothing and says so.
    #[test]
    fn no_old_loop_records_nothing() {
        let looped = on_fixture(ForgeKind::GitHub, "live");
        let migrated = migrate(&looped, true, None).expect("dry run");
        assert!(
            rendered(&migrated)[0]
                .starts_with("migration hand-backs none: no version-58 loop directory"),
            "{:?}",
            rendered(&migrated)
        );
        set_test_histories(None);
    }
}
