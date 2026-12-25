//! Moving a protocol-1 epic to protocol 2 (#9141), on both fake forges and
//! the version-58 fixtures: the first `loop-start` of a new protocol-2 loop
//! migrates the tables, a head that does not resolve holds its step until
//! `migrate --step --head` answers it, `--dry-run` writes nothing, and a
//! loop pinned to protocol 1 never migrates.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod migration_tests {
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
        blocks::{self, DurableState, parts},
        forge::{ChangeState, ForgeKind},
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
    pub(in crate::implement_epic_commands::tests) fn histories(
        kind: ForgeKind,
    ) -> BTreeMap<String, Vec<String>> {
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
            // Only s4's open PR is staged for review: protocol 2's review
            // brief gives the merged one as `-, merged`, the open one at its
            // head on the forge.
            let pr_lines = review_brief(&looped, &state, "s4");
            for staged in [
                format!(
                    "- {}{}14: branch `s4-branch` into `main` at -, merged\n",
                    n.app, n.change
                ),
                format!(
                    "- {}{}15: branch `s4-branch` into `main` at e5e5e5e\n",
                    n.lib, n.change
                ),
            ] {
                assert!(pr_lines.contains(&staged), "{staged}\n{pr_lines}");
            }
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
            // An `already-done` hand-back: its note and status are writes too.
            old_loop(&looped, &[("b102", &already_done(kind))], &[]);
            let before = body(&looped);
            let issue = format!("{}#102", names(kind).lib);
            let comments = |looped: &Loop| looped.world.forge.state().issues[&issue].comments.len();
            let commented = comments(&looped);
            let migrated = migrate(&looped, true, None).expect("dry run");
            assert!(
                rendered(&migrated)
                    .iter()
                    .any(|line| line.starts_with("review s3"))
            );
            assert!(
                rendered(&migrated)
                    .iter()
                    .any(|line| line == "recorded b102 already-done"),
                "{:?}",
                rendered(&migrated)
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
                        && !call.contains("create")
                        && !call.starts_with("comment ")
                        && !call.starts_with("status ")),
                "{:?}",
                looped.world.forge.state().calls
            );
            assert_eq!(comments(&looped), commented, "no note on {issue}");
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

    /// Acceptance 5: a loop pinned to protocol 1 never migrates while it
    /// runs. Since protocol 1's removal (#9212) its next start is refused
    /// with the epic unchanged, and the start after it is a new loop.
    #[test]
    fn a_protocol_one_loop_is_refused_before_it_migrates() {
        for kind in KINDS {
            let looped = on_fixture(kind, "live");
            let old = loop_dir(&looped.scratch(), looped.epic);
            fs::create_dir_all(&old).expect("old");
            fs::write(old.join("epic"), format!("{}\n", looped.epic)).expect("epic");
            fs::write(old.join("protocol"), "1\n").expect("pin");
            fs::write(old.join("sessions"), "1\n").expect("sessions");
            let before = body(&looped);
            // Its next session is refused (#9212 rule 6), the epic untouched.
            let refused = looped
                .start_limited(&looped.scratch(), Some("2"), &[], None, None)
                .expect_err("refused");
            assert!(
                refused.starts_with("protocol 1 was removed in larch "),
                "{refused}"
            );
            assert_eq!(body(&looped), before);
            assert!(!looped.dir().exists());
            // The loop it marked ended, the next start is a new loop.
            let printed = looped.start();
            assert_eq!(printed[0], "protocol\t2", "{printed:?}");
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
            assert!(why.starts_with("migration: "), "{why}");
            assert_eq!(body(&looped), broken);
            set_test_histories(None);
        }
    }

    /// Finding 10 of round 5: once the body is written, a `migration.md`
    /// that can't be written is a warning `loop-start` prints after its
    /// summary, and the epic is migrated.
    #[test]
    fn loop_start_prints_a_migration_warning() {
        for kind in KINDS {
            let looped = on_fixture(kind, "live");
            // A directory where `migration.md` goes: the append fails.
            fs::create_dir_all(looped.dir().join("migration.md")).expect("in the way");
            let printed = looped.start();
            assert!(printed[1].starts_with("migration\t"), "{printed:?}");
            assert!(
                printed[2].starts_with(
                    "migration warning: the epic is migrated, but its local records were not all written: "
                ),
                "{printed:?}"
            );
            assert_eq!(
                blocks::read_state(&body(&looped), 2)
                    .expect("read")
                    .expect("state")
                    .protocol,
                2
            );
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

    /// An ended version-58 loop whose last session, its second, names its
    /// run directory, holding `handbacks` (step, text), and `found.tsv` rows.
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
        fs::write(run.join("session"), "2 20261214T000000Z\n").expect("session");
        let mut tsv = "issue\tstep\tbug_of\n".to_owned();
        for (issue, step) in found {
            let _ = writeln!(tsv, "{issue}\t{step}\t-");
        }
        fs::write(run.join("found.tsv"), tsv).expect("found");
        let old = loop_dir(&scratch, looped.epic);
        fs::create_dir_all(&old).expect("old loop");
        fs::write(old.join("epic"), format!("{}\n", looped.epic)).expect("epic");
        fs::write(old.join("sessions"), "1\n2\n").expect("sessions");
        fs::write(
            old.join("session-2.md"),
            format!(
                "session: 2\nverdict: done\nrun: {}\ncontinuation: /c\nsummary: /s.md\nwhy: w\n",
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
                    .is_err_and(|why| why.starts_with("migration: ")),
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
            // The rerun's tables are an uninterrupted migration's: the work
            // issue the first start filed has its step again.
            let whole = on_fixture(kind, "live");
            old_loop(&whole, &[("b102", B102)], &[(&carried, "b102")]);
            whole.start();
            let uninterrupted = migrated_state(&whole);
            assert_eq!(state.table, uninterrupted.table);
            assert_eq!(state.found, uninterrupted.found);
            set_test_histories(None);
        }
    }

    /// The run directory of the session before `old_loop`'s, holding
    /// `found.tsv` rows: the found table `old_loop`'s run started with.
    fn previous_run(looped: &Loop, found: &[(&str, &str)]) -> PathBuf {
        let slug = looped.epic.replace(['/', '#', '&', '!'], "-");
        let run = looped
            .scratch()
            .join("implement-epic")
            .join(format!("{slug}-20261213T000000Z"));
        fs::create_dir_all(&run).expect("run");
        fs::write(run.join("epic"), format!("{}\n", looped.epic)).expect("epic");
        fs::write(run.join("session"), "1 20261213T000000Z\n").expect("session");
        let mut tsv = "issue\tstep\tbug_of\n".to_owned();
        for (issue, step) in found {
            let _ = writeln!(tsv, "{issue}\t{step}\t-");
        }
        fs::write(run.join("found.tsv"), tsv).expect("found");
        run
    }

    /// Finding 19 of round 5: the last run's found table is seeded from the
    /// epic, as version 58's `start-run` seeds it. A found line the run
    /// filed and a checkpoint wrote to the epic is not filed again; with
    /// nothing filed in the run (finding 5 of round 2), the new line is.
    #[test]
    fn found_lines_count_only_rows_the_run_filed() {
        for kind in KINDS {
            let n = names(kind);
            let s2 = s2_handback(kind);
            let (app, lib, filed) = (
                format!("{}#101", n.app),
                format!("{}#102", n.lib),
                format!("{}#110", n.lib),
            );
            let seeded = [(app.as_str(), "s2"), (lib.as_str(), "s2")];
            let looped = on_fixture(kind, "live");
            add_rows(&looped, "found.tsv", &[format!("{filed}\ts2\t-")]);
            previous_run(&looped, &seeded);
            let mut run_rows = seeded.to_vec();
            run_rows.push((&filed, "s2"));
            old_loop(&looped, &[("s2", &s2)], &run_rows);
            looped.start();
            assert_eq!(titled(&looped, "s2: "), Vec::<String>::new());
            let written = file_lines(&looped.dir().join("migration.md"));
            assert!(
                written.contains(&"recorded-already s2".to_owned()),
                "{written:?}"
            );

            let fresh = on_fixture(kind, "live");
            previous_run(&fresh, &seeded);
            old_loop(&fresh, &[("s2", &s2)], &seeded);
            fresh.start();
            assert_eq!(titled(&fresh, "s2: ").len(), 1);
            let written = file_lines(&fresh.dir().join("migration.md"));
            assert!(
                written.contains(&"recorded s2 escalate".to_owned()),
                "{written:?}"
            );
            set_test_histories(None);
        }
    }

    /// `s2`'s hand-back: a `disputed` escalation p101 already answers, and
    /// one found line.
    fn s2_handback(kind: ForgeKind) -> String {
        let n = names(kind);
        format!(
            "step: s2\nverdict: escalate\nmr: {}\nhead: b2b2b2b\nmerged: -\nlanding: -\ndone_by: -\nred_after: 0\nrounds: 2\nblocking: 2\nother: 1\ncapped: 1\nescalate: disputed findings-3.md 2\nfound: Base leaks more\n",
            pr_of(kind, n.app, 12)
        )
    }

    /// That `looped`'s migration filed no `s2: ` issue, and held `s2` with
    /// a question for its found line, why `found lines of s2 not known to be
    /// filed (<reason>): Base leaks more`.
    fn asks_for_the_line(looped: &Loop, reason: &str) {
        assert_eq!(titled(looped, "s2: "), Vec::<String>::new());
        let why = format!("found lines of s2 not known to be filed ({reason}): Base leaks more");
        let written = file_lines(&looped.dir().join("migration.md"));
        assert!(
            written
                .iter()
                .any(|line| line.starts_with("held s2 q") && line.ends_with(&why)),
            "{why}\n{written:?}"
        );
        assert!(
            written.contains(&"recorded s2 escalate".to_owned()),
            "{written:?}"
        );
        let state = migrated_state(looped);
        assert!(
            state
                .waiting
                .iter()
                .any(|row| row.kind == WaitingKind::Question
                    && row.holds == ["s2"]
                    && row.why == why),
            "{:?}",
            state.waiting
        );
    }

    /// Finding 23 of round 7: with no run directory of the session before
    /// the last, or one whose `found.tsv` does not parse, the found table
    /// the last run started with is unknown. The found line is held with a
    /// question, never skipped, and a seed that does not parse costs no
    /// other hand-back.
    #[test]
    fn an_unknown_seed_holds_found_lines_it_cannot_place() {
        for kind in KINDS {
            let n = names(kind);
            let (app, lib) = (format!("{}#101", n.app), format!("{}#102", n.lib));
            let seeded = [(app.as_str(), "s2"), (lib.as_str(), "s2")];
            let s2 = s2_handback(kind);
            let reason = "the found table the last run started with is unknown, so found rows of s2 the epic holds may be its filings";

            let alone = on_fixture(kind, "live");
            old_loop(&alone, &[("s2", &s2)], &seeded);
            alone.start();
            asks_for_the_line(&alone, reason);

            let unread = on_fixture(kind, "live");
            let before = previous_run(&unread, &seeded);
            let found = before.join("found.tsv");
            fs::write(&found, "issue\tfound_in\tagainst\tfiled\tadopt\n").expect("found");
            old_loop(&unread, &[("s2", &s2), ("b102", B102)], &seeded);
            unread.start();
            asks_for_the_line(&unread, reason);
            let written = file_lines(&unread.dir().join("migration.md"));
            let anomaly = format!("migration anomaly: {}: ", found.display());
            assert!(
                written.iter().any(|line| line.starts_with(&anomaly)),
                "{anomaly}\n{written:?}"
            );
            assert!(
                written.contains(&"recorded b102 escalate".to_owned()),
                "{written:?}"
            );
            assert_eq!(
                titled(&unread, "b102: ").len(),
                3,
                "two found lines, one person step"
            );
            set_test_histories(None);
        }
    }

    /// Finding 24 of round 7: only the run's rows tied to the hand-back use
    /// up its found lines. A `disputed` escalation's person issue, filed
    /// and checkpointed in the run, uses up none; a row filed while the
    /// step had an earlier owner in the run holds the successor's line
    /// with a question.
    #[test]
    fn only_rows_tied_to_the_handback_use_up_its_lines() {
        for kind in KINDS {
            let n = names(kind);
            let (app, lib, filed) = (
                format!("{}#101", n.app),
                format!("{}#102", n.lib),
                format!("{}#110", n.lib),
            );
            let s2 = s2_handback(kind);
            let seeded = [(app.as_str(), "s2"), (lib.as_str(), "s2")];

            // p101's issue was filed in the run and checkpointed.
            let person = on_fixture(kind, "live");
            previous_run(&person, &[(lib.as_str(), "s2")]);
            old_loop(&person, &[("s2", &s2)], &seeded);
            person.start();
            assert_eq!(titled(&person, "s2: ").len(), 1);
            let written = file_lines(&person.dir().join("migration.md"));
            assert!(
                written.contains(&"recorded s2 escalate".to_owned()),
                "{written:?}"
            );
            assert!(
                !written.iter().any(|line| line.starts_with("held s2 ")),
                "{written:?}"
            );

            // An earlier owner's line was filed and checkpointed.
            let successor = on_fixture(kind, "live");
            add_rows(&successor, "found.tsv", &[format!("{filed}\ts2\t-")]);
            previous_run(&successor, &seeded);
            let mut run_rows = seeded.to_vec();
            run_rows.push((&filed, "s2"));
            let run = old_loop(&successor, &[("s2", &s2)], &run_rows);
            for brief in ["brief-own.md", "brief-own-2.md"] {
                fs::write(run.join("steps/s2").join(brief), "brief\n").expect("brief");
            }
            successor.start();
            asks_for_the_line(
                &successor,
                "s2 had an earlier owner in the last run, which filed found rows for it",
            );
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

    /// Finding 21 of round 5: a hand-back that is not valid UTF-8, an
    /// owner's or a skill step's, holds its step as version 58 refuses it;
    /// nothing of it is recorded or filed.
    #[test]
    fn a_handback_that_is_not_utf8_holds_its_step() {
        for kind in KINDS {
            let looped = on_fixture(kind, "live");
            add_rows(
                &looped,
                "state.tsv",
                &["k5\tskill\t-\t-\t-\tdoing\t-\t-\t-\t0\t0\t0\t0\t0\tskill: release".to_owned()],
            );
            let run = old_loop(&looped, &[("b102", B102), ("k5", "-")], &[]);
            let mut owner = B102.as_bytes().to_vec();
            owner.extend_from_slice(b"found: Bad \xff byte\n");
            fs::write(run.join("steps/b102/handback.md"), owner).expect("owner");
            fs::write(
                run.join("steps/k5/handback.md"),
                b"step: k5\nfinished: yes\nmerged: none\nwaiting: none\nstopped: \xff\nissues: none\n",
            )
            .expect("skill");
            let printed = looped.start();
            assert!(printed[1].ends_with("\t0\t5\t2"), "{printed:?}");
            assert_eq!(titled(&looped, "b102: "), Vec::<String>::new());
            let state = migrated_state(&looped);
            for step in ["b102", "k5"] {
                assert!(
                    state
                        .waiting
                        .iter()
                        .any(|row| row.kind == WaitingKind::Question
                            && row.holds == [step]
                            && row.why.ends_with(": stream did not contain valid UTF-8")),
                    "{step}: {:?}",
                    state.waiting
                );
            }
            set_test_histories(None);
        }
    }

    /// Protocol 2's review brief for `step` of the migrated `state`, filled
    /// in the world's run.
    fn review_brief(looped: &Loop, state: &DurableState, step: &str) -> String {
        let run = &looped.world.run;
        run.write("protocol", "2\n").expect("protocol");
        run.save_table(&state.table).expect("table");
        fs::write(run.step_dir(step).expect("step dir").join("round-1"), "").expect("round");
        let outcome = crate::implement_epic_commands::steps::brief_at(
            &crate::implement_epic_commands::BriefArgs {
                run: run.dir.clone(),
                step: step.to_owned(),
                work: None,
                role: "review".to_owned(),
                template: Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../skills/implement-epic/references/v2/review.md"),
                why: None,
                number: Some(1),
                context_file: None,
                findings_file: None,
                values: Vec::new(),
                size: None,
                reviewer: Some("codex".to_owned()),
            },
            Some("/plugins/larch/59.0.0"),
        )
        .expect("brief");
        let printed = super::super::lines(Ok(outcome));
        let path = printed[0].strip_prefix("brief ").expect("path");
        fs::read_to_string(path).expect("brief")
    }

    fn migrated_state(looped: &Loop) -> DurableState {
        blocks::read_state(&body(looped), 2)
            .expect("read")
            .expect("state")
            .state
    }

    /// Rows added at the end of the fixture epic's `table` block.
    fn add_rows(looped: &Loop, table: &str, rows: &[String]) {
        let mut text = body(looped);
        let start = text
            .find(&format!("```{table}\n"))
            .expect("the table's block");
        let end = start + text[start..].find("\n```\n").expect("its fence");
        let added = rows.iter().fold(String::new(), |mut added, row| {
            let _ = write!(added, "\n{row}");
            added
        });
        text.insert_str(end, &added);
        set_body(looped, text);
    }

    fn set_body(looped: &Loop, text: String) {
        looped
            .world
            .forge
            .state()
            .issues
            .get_mut(looped.epic)
            .expect("epic")
            .body = text;
    }

    /// The fixture's PR `<project><sep><number>` on `kind`'s forge.
    fn pr_of(kind: ForgeKind, project: &str, number: u32) -> String {
        format!("{project}{}{number}", names(kind).change)
    }

    /// A PR added to the fake forge at a head of `digit`s, in `state`.
    fn add_pr(looped: &Loop, pr: &str, digit: char, state: ChangeState) {
        looped
            .world
            .forge
            .add_change(pr, "rel", &digit.to_string().repeat(40));
        looped
            .world
            .forge
            .state()
            .changes
            .get_mut(pr)
            .expect("pr")
            .state = state;
    }

    /// `b102` was done already by the fixture's merged PR `<app>#14`.
    fn already_done(kind: ForgeKind) -> String {
        format!(
            "step: b102\nverdict: already-done\nmr: -\nhead: -\nmerged: -\nlanding: -\ndone_by: {}\nred_after: 0\nrounds: 0\nblocking: -\nother: -\ncapped: 0\nescalate: none\nfound: none\n",
            pr_of(kind, names(kind).app, 14)
        )
    }

    /// Finding 1 of round 2: an `already-done` hand-back's note is posted
    /// once, though the first start crashed after it was posted.
    #[test]
    fn an_already_done_note_is_posted_once() {
        for kind in KINDS {
            let n = names(kind);
            let looped = on_fixture(kind, "live");
            old_loop(&looped, &[("b102", &already_done(kind))], &[]);
            looped
                .world
                .forge
                .state()
                .body_edits
                .push_back(BodyEdit::Append("\n".to_owned()));
            let crashed = looped.start_limited(&looped.scratch(), Some("2"), &[], None, None);
            assert!(crashed.is_err(), "{crashed:?}");
            let printed = looped.start();
            assert!(printed[1].ends_with("\t1\t5\t0"), "{printed:?}");
            let issue = format!("{}#102", n.lib);
            let notes = looped.world.forge.state().issues[&issue]
                .comments
                .iter()
                .filter(|comment| comment.body.starts_with("Done already by "))
                .count();
            assert_eq!(notes, 1);
            let state = migrated_state(&looped);
            assert_eq!(
                state.table.get("b102").expect("b102").state,
                StepState::Done
            );
            set_test_histories(None);
        }
    }

    /// Findings 3 and 4 of round 2: agreed skill steps whose heads are
    /// commit SHAs migrate, and take their PRs' states as `skill-record`
    /// reads them: `doing` with an approval row while a PR is open or
    /// unreadable, `merged` once every PR is merged or closed.
    #[test]
    fn agreed_skill_steps_take_their_prs_states() {
        for kind in KINDS {
            let n = names(kind);
            let looped = on_fixture(kind, "live");
            let (merged, open, again, closed, gone) = (
                pr_of(kind, n.app, 21),
                pr_of(kind, n.lib, 22),
                pr_of(kind, n.app, 23),
                pr_of(kind, n.lib, 24),
                pr_of(kind, n.app, 25),
            );
            add_pr(&looped, &merged, 'a', ChangeState::Merged);
            add_pr(&looped, &open, 'b', ChangeState::Open);
            add_pr(&looped, &again, 'c', ChangeState::Merged);
            add_pr(&looped, &closed, 'd', ChangeState::Closed);
            let sha = |digit: char| digit.to_string().repeat(40);
            let row = |name: &str, prs: &str, heads: &str| {
                format!(
                    "{name}\tskill\t-\t-\t-\tagreed\t{prs}\t{heads}\tagreed\t0\t0\t0\t0\t0\tskill: release"
                )
            };
            add_rows(
                &looped,
                "state.tsv",
                &[
                    row(
                        "k1",
                        &format!("{merged},{open}"),
                        &format!("{},{}", sha('a'), sha('b')),
                    ),
                    row(
                        "k2",
                        &format!("{again},{closed}"),
                        &format!("{},{}", sha('c'), sha('d')),
                    ),
                    row("k3", &gone, &sha('e')),
                ],
            );
            let printed = looped.start();
            let file = looped.dir().join("migration.md");
            assert_eq!(
                printed[1],
                format!("migration\t{}\t0\t8\t0", file.display()),
                "{printed:?}"
            );
            let state = migrated_state(&looped);
            let step = |name: &str| state.table.get(name).expect(name).clone();
            let approval = |pr: &str, name: &str| {
                state.waiting.iter().any(|row| {
                    row.kind == WaitingKind::Approval
                        && row.reference == pr
                        && row.holds.iter().any(|held| held == name)
                })
            };
            let k1 = step("k1");
            assert_eq!(
                (k1.state, k1.head),
                (
                    StepState::Doing,
                    vec!["merged".to_owned(), "open".to_owned()]
                )
            );
            assert!(approval(&open, "k1"), "{:?}", state.waiting);
            assert!(!approval(&merged, "k1"));
            let k2 = step("k2");
            assert_eq!(
                (k2.state, k2.head),
                (
                    StepState::Merged,
                    vec!["merged".to_owned(), "closed".to_owned()]
                )
            );
            assert!(
                !state
                    .waiting
                    .iter()
                    .any(|row| row.holds.iter().any(|held| held == "k2"))
            );
            let k3 = step("k3");
            // One unreadable PR's `-` head is written `-`, which reads back
            // as no head, as `skill-record`'s own row does.
            assert_eq!(k3.state, StepState::Doing);
            assert!(k3.head.is_empty() || k3.head == ["-"], "{:?}", k3.head);
            assert!(approval(&gone, "k3"), "{:?}", state.waiting);
            let written = file_lines(&file);
            assert!(
                written.contains(&"kept k1 skill: its PRs are merged,open".to_owned()),
                "{written:?}"
            );
            set_test_histories(None);
        }
    }

    /// Finding 3 of round 5: a skill step with commit-SHA heads that takes
    /// no PR states (one `doing`, one agreed with a disputed review, one
    /// with a short head) migrates with its heads cleared, as protocol 1's
    /// `skill-record` clears them; its short head asks no question.
    #[test]
    fn skill_steps_that_take_no_states_drop_their_commit_heads() {
        for kind in KINDS {
            let n = names(kind);
            let looped = on_fixture(kind, "live");
            let (doing, disputed, short) = (
                pr_of(kind, n.app, 31),
                pr_of(kind, n.lib, 32),
                pr_of(kind, n.app, 33),
            );
            for (pr, digit) in [(&doing, 'a'), (&disputed, 'b'), (&short, 'c')] {
                add_pr(&looped, pr, digit, ChangeState::Open);
            }
            let row = |name: &str, state: &str, pr: &str, head: &str, review: &str| {
                format!(
                    "{name}\tskill\t-\t-\t-\t{state}\t{pr}\t{head}\t{review}\t0\t0\t0\t0\t0\tskill: release"
                )
            };
            add_rows(
                &looped,
                "state.tsv",
                &[
                    row("k6", "doing", &doing, &"a".repeat(40), "-"),
                    row("k7", "agreed", &disputed, &"b".repeat(40), "disputed"),
                    row("k8", "doing", &short, "abcdef1", "-"),
                ],
            );
            let printed = looped.start();
            let file = looped.dir().join("migration.md");
            assert_eq!(
                printed[1],
                format!("migration\t{}\t0\t8\t0", file.display()),
                "{printed:?}"
            );
            let written = file_lines(&file);
            for name in ["k6", "k7", "k8"] {
                let line = format!("kept {name} skill: commit heads cleared");
                assert!(written.contains(&line), "{line}\n{written:?}");
            }
            let state = migrated_state(&looped);
            for name in ["k6", "k7", "k8"] {
                let step = state.table.get(name).expect(name);
                assert!(step.head.is_empty(), "{name}: {:?}", step.head);
                assert_eq!(step.mr.len(), 1, "{name}");
            }
            let k7 = state.table.get("k7").expect("k7");
            assert_eq!((k7.state, k7.review), (StepState::Agreed, Review::Disputed));
            assert!(
                !state
                    .waiting
                    .iter()
                    .any(|row| row.holds.iter().any(|held| held == "k8")),
                "{:?}",
                state.waiting
            );
            set_test_histories(None);
        }
    }

    /// Finding 2 of round 2: a skill step's `handback.md` is recorded by
    /// `skill-record`'s rules, not refused as an owner's hand-back.
    #[test]
    fn a_skill_steps_handback_is_recorded_by_skill_record() {
        for kind in KINDS {
            let n = names(kind);
            let looped = on_fixture(kind, "live");
            add_rows(
                &looped,
                "state.tsv",
                &["k5\tskill\t-\t-\t-\tdoing\t-\t-\t-\t0\t0\t0\t0\t0\tskill: release".to_owned()],
            );
            let merged = pr_of(kind, n.app, 27);
            let text = format!(
                "step: k5\nfinished: yes\nmerged: {merged}\nwaiting: none\nstopped: none\nissues: none\n"
            );
            old_loop(&looped, &[("k5", &text)], &[]);
            let printed = looped.start();
            assert!(printed[1].ends_with("\t1\t5\t0"), "{printed:?}");
            let state = migrated_state(&looped);
            let k5 = state.table.get("k5").expect("k5");
            assert_eq!((k5.state, k5.mr.clone()), (StepState::Merged, vec![merged]));
            assert!(
                !state
                    .waiting
                    .iter()
                    .any(|row| row.holds.iter().any(|held| held == "k5"))
            );
            let written = file_lines(&looped.dir().join("migration.md"));
            assert!(
                written.contains(&"recorded k5 close".to_owned()),
                "{written:?}"
            );
            set_test_histories(None);
        }
    }

    /// Finding 7 of round 2: a migration that records a hand-back keeps the
    /// epic's `Skill steps: none` declaration.
    #[test]
    fn a_recorded_handback_keeps_skill_steps_none() {
        for kind in KINDS {
            let looped = on_fixture(kind, "live");
            let mut text = body(&looped);
            let at = text.find("```state.tsv\n").expect("state.tsv");
            text.insert_str(at, &format!("{}\n\n", blocks::NO_SKILL_STEPS_LINE));
            set_body(&looped, text);
            old_loop(&looped, &[("b102", B102)], &[]);
            let printed = looped.start();
            assert!(printed[1].contains("\t1\t"), "{printed:?}");
            assert!(migrated_state(&looped).no_skill_steps);
            set_test_histories(None);
        }
    }

    /// Finding 8 of round 2: an issue step that a `review-required`
    /// hand-back left `agreed` and held by an approval row goes back to
    /// `review` with that hold released, so `waiting-check` keeps nothing
    /// for it and `next` reviews it.
    #[test]
    fn a_step_sent_back_to_review_is_not_held_by_its_approval() {
        for kind in KINDS {
            let n = names(kind);
            let looped = on_fixture(kind, "live");
            let pr = pr_of(kind, n.lib, 13);
            add_rows(
                &looped,
                "waiting.tsv",
                &[format!(
                    "approval\t{pr}\ts3\t2026-12-14T20:16:24Z\treview required"
                )],
            );
            looped.start();
            let state = migrated_state(&looped);
            assert_eq!(state.table.get("s3").expect("s3").state, StepState::Review);
            assert!(
                !state
                    .waiting
                    .iter()
                    .any(|row| row.holds.iter().any(|held| held == "s3")),
                "{:?}",
                state.waiting
            );
            let run = &looped.world.run;
            run.write("protocol", "2\n").expect("protocol");
            run.save_table(&state.table).expect("table");
            run.save_waiting(&state.waiting).expect("waiting");
            let checked =
                super::super::lines(crate::implement_epic_commands::checkpoint::waiting_check(
                    &crate::implement_epic_commands::RunArgs {
                        run: run.dir.clone(),
                    },
                ));
            assert!(
                !checked.iter().any(|line| line.contains("s3")),
                "{checked:?}"
            );
            let next = super::super::lines(crate::implement_epic_commands::steps::next(run));
            assert!(next.iter().any(|line| line == "review s3"), "{next:?}");
            set_test_histories(None);
        }
    }

    /// Finding 9 of round 2: `migrate` refuses an epic whose version-58
    /// loop is still running.
    #[test]
    fn a_running_version_58_loop_is_not_migrated() {
        for kind in KINDS {
            let looped = on_fixture(kind, "live");
            let old = loop_dir(&looped.scratch(), looped.epic);
            fs::create_dir_all(&old).expect("old");
            fs::write(old.join("epic"), format!("{}\n", looped.epic)).expect("epic");
            fs::write(old.join("sessions"), "1\n").expect("sessions");
            let before = body(&looped);
            let refused = migrate(&looped, false, None).err().expect("refused");
            assert_eq!(
                refused,
                format!("the version-58 loop of {} is still running", looped.epic)
            );
            assert_eq!(body(&looped), before);
            set_test_histories(None);
        }
    }

    /// Finding 20 of round 5: an old-named directory pinned to protocol 2 is
    /// an ended trial loop, not a running version-58 loop: a protocol-2
    /// start beside it migrates the protocol-1 epic.
    #[test]
    fn an_ended_protocol_two_trial_loop_does_not_block_the_migration() {
        for kind in KINDS {
            let looped = on_fixture(kind, "live");
            let old = loop_dir(&looped.scratch(), looped.epic);
            fs::create_dir_all(&old).expect("old");
            fs::write(old.join("epic"), format!("{}\n", looped.epic)).expect("epic");
            fs::write(old.join("protocol"), "2\n").expect("pin");
            fs::write(old.join("sessions"), "1\n").expect("sessions");
            let printed = looped.start();
            assert_eq!(printed[0], "protocol\t2", "{printed:?}");
            assert!(printed[1].starts_with("migration\t"), "{printed:?}");
            let written = file_lines(&looped.dir().join("migration.md"));
            assert_eq!(
                written[0],
                format!(
                    "migration hand-backs none: {} holds an ended protocol-2 trial loop, no version-58 loop",
                    old.display()
                )
            );
            assert_eq!(migrated_state(&looped).table.protocol, 2);
            set_test_histories(None);
        }
    }

    /// Findings 13, 15 and 17 of round 2: each escalation is acted on; a
    /// hand-back finished only by its follow-ups gets its `recorded` and
    /// `recorded.tsv` lines; one of more than 20 lines is held.
    #[test]
    fn escalations_follow_ups_and_the_line_limit() {
        for kind in KINDS {
            let looped = on_fixture(kind, "live");
            let questions = "step: b102\nverdict: escalate\nmr: -\nhead: -\nmerged: -\nlanding: -\ndone_by: -\nred_after: 0\nrounds: 0\nblocking: 0\nother: 0\ncapped: 0\nescalate: question Which base?\nescalate: question Which flag?\nfound: none\n";
            // s2's table already shows this hand-back; only its found line is owed.
            let s2 = s2_handback(kind);
            let long = format!("{B102}{}", "found: more\n".repeat(6));
            let run = old_loop(
                &looped,
                &[("b102", questions), ("s2", &s2), ("s1", &long)],
                &[],
            );
            looped.start();
            let state = migrated_state(&looped);
            let decisions: Vec<&str> = state
                .waiting
                .iter()
                .filter(|row| row.kind == WaitingKind::Decision && row.holds == ["b102"])
                .map(|row| row.why.as_str())
                .collect();
            assert_eq!(
                decisions,
                ["question Which base?", "question Which flag?"],
                "{:?}",
                state.waiting
            );
            let written = file_lines(&looped.dir().join("migration.md"));
            assert!(
                written.contains(&"recorded s2 escalate".to_owned()),
                "{written:?}"
            );
            assert!(
                fs::read_to_string(run.join("steps/s2/recorded.tsv"))
                    .is_ok_and(|text| !text.is_empty())
            );
            assert!(
                state
                    .waiting
                    .iter()
                    .any(|row| row.kind == WaitingKind::Question
                        && row.holds == ["s1"]
                        && row.why.ends_with("21 lines, more than 20")),
                "{:?}",
                state.waiting
            );
            set_test_histories(None);
        }
    }

    /// Finding 14 of round 2: a run-directory table that does not parse is
    /// an anomaly, and nothing is read from that run.
    #[test]
    fn a_run_table_that_does_not_parse_is_not_read() {
        for kind in KINDS {
            let looped = on_fixture(kind, "live");
            let run = old_loop(&looped, &[("b102", B102)], &[]);
            fs::write(run.join("found.tsv"), "bogus\n").expect("found");
            let migrated = migrate(&looped, true, None).expect("dry run");
            let lines = rendered(&migrated);
            assert!(lines[0].starts_with("migration anomaly: "), "{lines:?}");
            assert_eq!(
                lines[1],
                "migration hand-backs none: its last run directory is not read"
            );
            assert!(!lines.iter().any(|line| line.starts_with("filed ")));
            set_test_histories(None);
        }
    }

    /// A person's row `step` of the fixture's state table, with `note`.
    fn person_row(step: &str, note: &str) -> String {
        format!("{step}\tperson\t-\t-\t-\ttodo\t-\t-\t-\t0\t0\t0\t0\t0\t{note}")
    }

    /// #9784: a migration folds and hashes the public text, so its part reads
    /// back, and the session gets that same text. A private name is refused by
    /// its field, nothing written.
    #[test]
    fn a_folding_migration_is_of_the_public_text() {
        for kind in KINDS {
            let token = format!("ghp_{}", "a".repeat(24));
            let looped = on_fixture(kind, "live");
            add_rows(
                &looped,
                "state.tsv",
                &[person_row(
                    "k5",
                    &format!("run /Users/me/tools/x.sh with {token}"),
                )],
            );
            // Over the limit by the state tables alone, which go into a part.
            let (limit, _) = parts::limit(kind);
            let text = body(&looped);
            let pad = "p".repeat(limit + 1 - parts::size(&text, kind));
            set_body(&looped, format!("{pad}\n{text}"));
            let migrated = migrate(&looped, false, None).expect("migrated");
            let after = body(&looped);
            assert_eq!(parts::listings(&after).expect("listings").len(), 1);
            for comment in &looped.world.forge.state().issues[looped.epic].comments {
                let text = &comment.body;
                assert!(
                    !text.contains("/Users/") && !text.contains(&token),
                    "{text}"
                );
            }
            let unfolded = block_on(parts::unfold(looped.world.dyn_forge(), looped.epic, &after))
                .expect("unfold");
            let state = |text: &str| blocks::read_block(text, "state").expect("state");
            assert_eq!(state(&unfolded), state(&migrated.body));
            assert!(state(&unfolded).contains("k5\tperson\t"));
            assert!(!migrated.body.contains("/Users/") && !migrated.body.contains(&token));

            let looped = on_fixture(kind, "live");
            add_rows(&looped, "state.tsv", &[person_row(&token, "-")]);
            let before = body(&looped);
            let why = migrate(&looped, false, None)
                .map(|_| ())
                .expect_err("a private name");
            assert!(why.contains("redaction would change field `step`"), "{why}");
            assert!(!why.contains(&token), "{why}");
            assert_eq!(body(&looped), before);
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
