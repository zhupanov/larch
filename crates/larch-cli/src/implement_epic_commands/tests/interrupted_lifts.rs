//! Lifts cut short (#9774): a stop signal between a lift and its restore, a
//! landing killed there and what the project's next landing does about it, a
//! restore and a log write that both fail, a merge method the forge refuses,
//! and an earlier run's state file.
#[cfg(test)]
mod interrupted_lifts_tests {
    use super::super::{
        FakeWorkspace, block_on, check,
        landing_queue::landing_queue_tests::{Sleeper, gone_pid},
        lifts_landing::lifts_landing_tests::{By, Lifting, agreed_step, at_call},
        reviewed_at,
    };
    use crate::implement_epic_commands::{
        Run,
        landing::{land, set_test_pid, set_test_stop},
        locks::lock_dir,
    };
    use larch_core::implement_epic::{
        ci::{CheckState, Conclusion},
        forge::{ApprovalSetting, AutoMerge, ChangeState, ForgeKind, MergeResult},
        landing::{SentMerge, lock_name},
        lift::disk,
        settings::MergeMethod,
        table::StepKind,
    };
    use larch_test_support::{FakeApprovalBranch, FakeLiftProject, FakeRunForge};
    use std::{
        fs,
        path::PathBuf,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
        task::Poll,
    };

    const LIB: &str = "g/lib";

    fn sha(letter: char) -> String {
        letter.to_string().repeat(40)
    }

    /// `s1` agreed on a PR that owes one approval, which the operator's
    /// answer lifts.
    fn authorized(kind: ForgeKind) -> Lifting {
        Lifting::at(kind, StepKind::Issue, By::Answer, &sha('a'), &sha('a'))
    }

    /// On GitLab, with `!16` set to auto-merge into the same branch, and
    /// settings reads and writes that let the landing's stop be seen.
    fn waiting() -> Lifting {
        let lifting = authorized(ForgeKind::GitLab);
        auto_merging(&lifting, 16, true);
        lifting.world.forge.state().lift_env.waits = true;
        lifting
    }

    fn auto_merging(lifting: &Lifting, iid: u64, set: bool) {
        let head = format!("{iid:040}");
        let change = format!("{LIB}!{iid}");
        let forge = &lifting.world.forge;
        forge.add_change(&change, &format!("b{iid}"), &head);
        project(forge, |project| {
            let mr = AutoMerge {
                iid,
                state: ChangeState::Open,
                target: "main".to_owned(),
                head,
                set,
                merge_user: "bob".to_owned(),
                strategy: "merge_when_pipeline_succeeds".to_owned(),
                squash: true,
                should_remove_source_branch: true,
                force_remove_source_branch: false,
            };
            project.auto_merge.insert(iid, mr);
        });
    }

    fn project<T>(forge: &FakeRunForge, read: impl FnOnce(&mut FakeLiftProject) -> T) -> T {
        read(forge.state().lift_projects.get_mut(LIB).expect("project"))
    }

    fn value(forge: &FakeRunForge, name: &str) -> String {
        project(forge, |project| {
            let mut settings = project.settings.iter();
            let setting = settings.find(|setting| setting.name == name);
            setting.expect("setting").value.clone()
        })
    }

    fn set_again(lifting: &Lifting, iid: u64) -> bool {
        project(&lifting.world.forge, |project| project.auto_merge[&iid].set)
    }

    fn state_dir(lifting: &Lifting) -> PathBuf {
        let home = lifting.world.scratch().join("home");
        home.join(".local/state/larch-implement-epic-approvals")
    }

    /// The lock of the project's landings.
    fn lock(lifting: &Lifting) -> PathBuf {
        lock_dir(&Run::settings().expect("settings"), &lifting.world.run.dir)
            .join(lock_name("forge.test", LIB))
    }

    fn log(lifting: &Lifting) -> PathBuf {
        lifting
            .world
            .run
            .step_dir("s1")
            .expect("dir")
            .join("log.md")
    }

    fn land_step(lifting: &Lifting, step: &str) -> Result<Vec<String>, String> {
        let world = &lifting.world;
        let workspace = FakeWorkspace::default();
        block_on(land(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            &workspace,
            step,
        ))
    }

    fn last(lines: &[String]) -> &str {
        lines.last().map_or("", String::as_str)
    }

    /// Where the forge's calls hold one that starts with `start`.
    fn call(lifting: &Lifting, start: &str) -> Option<usize> {
        let state = lifting.world.forge.state();
        state.calls.iter().position(|call| call.starts_with(start))
    }

    /// A TERM as the landing and its lift both see it; the stop is this
    /// thread's landings'.
    fn term(lifting: &Lifting) -> impl Fn() + Clone + Send + 'static + use<> {
        let stop = Arc::new(Mutex::new(None));
        set_test_stop(Some(stop.clone()));
        let signalled = lifting.world.forge.state().lift_env.signalled.clone();
        move || {
            *stop.lock().expect("stop") = Some("TERM");
            signalled.store(true, Ordering::SeqCst);
        }
    }

    /// A flag, and the hook that sets it when the landing's lock is there.
    fn held(lifting: &Lifting) -> (Arc<AtomicBool>, Box<dyn FnOnce() + Send>) {
        let held = Arc::new(AtomicBool::new(false));
        let (seen, lock) = (held.clone(), lock(lifting));
        let watch = move || seen.store(lock.exists(), Ordering::SeqCst);
        (held, Box::new(watch))
    }

    #[test]
    fn a_stop_between_the_lift_and_the_restore_keeps_the_lock_until_the_settings_are_back() {
        // The calls from the lift's write on: that write, its read-back, the
        // wait for the approval, the merge, and the restore's last write.
        for (at, merged) in [
            ("write_approval", false),
            ("approval_settings", false),
            ("save_title", false),
            ("merge", true),
            ("merged_between", true),
        ] {
            let lifting = waiting();
            let forge = lifting.world.forge.clone();
            let term = term(&lifting);
            let (at_setting, look) = held(&lifting);
            let (at_paused, look_last) = held(&lifting);
            at_call(&forge, "set_auto_merge", 0, look_last);
            let hooks = forge.clone();
            let lifted = move || {
                // The next write is the restore's.
                at_call(&hooks, "write_approval", 0, look);
                if at == "write_approval" {
                    term();
                } else {
                    at_call(&hooks, at, 0, Box::new(term));
                }
            };
            at_call(&forge, "write_approval", 0, Box::new(lifted));
            let landed = land_step(&lifting, "s1");
            set_test_stop(None);

            assert_eq!(value(&forge, "rule r"), "1", "{at}: {landed:?}");
            assert!(set_again(&lifting, 16), "{at}: {landed:?}");
            assert_eq!(disk::unrestored(&state_dir(&lifting), None), Ok(Vec::new()));
            assert!(call(&lifting, "write approval rule r 0").is_some(), "{at}");
            for held in [at_setting, at_paused] {
                assert!(held.load(Ordering::SeqCst), "{at}: the lock was let go");
            }
            let stopped = forge.state().lift_env.signalled.load(Ordering::SeqCst);
            assert!(stopped, "{at}: no stop came");
            assert!(!lock(&lifting).exists(), "{at}: the lock is let go");
            assert_eq!(call(&lifting, "merge ").is_some(), merged, "{at}");
            if merged {
                assert_eq!(last(&landed.expect("land")), "merged s1", "{at}");
            } else {
                assert_eq!(landed, Err("stopped by TERM".to_owned()), "{at}");
            }
        }
    }

    #[test]
    fn a_stop_before_the_lift_changes_nothing() {
        let lifting = waiting();
        let term = term(&lifting);
        at_call(&lifting.world.forge, "project_key", 1, Box::new(term));
        let landed = land_step(&lifting, "s1");
        set_test_stop(None);
        assert_eq!(landed, Err("stopped by TERM".to_owned()));
        for write in ["write approval", "cancel auto-merge", "merge "] {
            assert_eq!(call(&lifting, write), None);
        }
        assert!(!lock(&lifting).exists());
    }

    #[test]
    fn a_stop_ends_an_ordinary_ci_wait_at_once() {
        let lifting = authorized(ForgeKind::GitLab);
        let forge = &lifting.world.forge;
        owes_nothing(&lifting);
        let mut running = check("test", Conclusion::Success);
        running.state = CheckState::Running;
        forge.script_checks(LIB, &sha('a'), vec![vec![running]]);
        let term = term(&lifting);
        at_call(forge, "gating_ci", 2, Box::new(term));
        let start = lifting.world.pace.now();
        let landed = land_step(&lifting, "s1");
        set_test_stop(None);
        assert_eq!(landed, Err("stopped by TERM".to_owned()));
        let waited = lifting.world.pace.now() - start;
        assert!(waited < 600, "it waited {waited} s");
        assert_eq!(call(&lifting, "merge "), None);
        assert!(!lock(&lifting).exists());
    }

    /// `s1`'s PR is approved: it lands without a lift.
    fn owes_nothing(lifting: &Lifting) {
        let mut state = lifting.world.forge.state();
        state.owed.insert(lifting.pr.clone(), false);
        state.changes.get_mut(&lifting.pr).expect("pr").mergeable =
            larch_core::implement_epic::forge::Mergeability::Clean;
    }

    /// `s1`'s landing, of process `landing` with its lift by `lift`, is
    /// killed once it has lowered the rule: nothing of it runs any more. Then
    /// `s2` is agreed on an approved PR, `!8`, of the same project.
    fn killed(landing: u32, lift: u32) -> Lifting {
        let lifting = waiting();
        let world = &lifting.world;
        let own = std::mem::replace(&mut world.forge.state().lift_env.pid, lift);
        set_test_pid(Some(landing));
        let workspace = FakeWorkspace::default();
        block_on(async {
            let mut landing = Box::pin(land(
                world.dyn_forge(),
                &world.pace,
                &world.run,
                &workspace,
                "s1",
            ));
            std::future::poll_fn(|context| {
                assert!(landing.as_mut().poll(context).is_pending(), "it ended");
                if value(&world.forge, "rule r") == "0" {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            })
            .await;
            // A killed process drops nothing.
            std::mem::forget(landing);
        });
        set_test_pid(None);
        world.forge.state().lift_env.pid = own;
        assert!(lock(&lifting).exists());

        let issue = format!("{LIB}#3");
        world.forge.add_issue(&issue, "Do more", "Do more.\n");
        let step = agreed_step(world, "s2", StepKind::Issue, &issue, 8, &sha('b'));
        let mut table = world.run.table().expect("table");
        table.steps.push(step);
        world.run.save_table(&table).expect("table");
        lifting
    }

    /// `s2` lands, and only once what the killed landing left is restored.
    fn lands_after_the_restore(lifting: &Lifting) {
        let lines = land_step(lifting, "s2").expect("land");
        assert_eq!(last(&lines), "merged s2", "{lines:?}");
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("approvals\trestored\trule r")),
            "{lines:?}"
        );
        let restored = call(lifting, "write approval rule r 1").expect("restored");
        let paused = call(lifting, "set auto-merge !16").expect("set again");
        let merged = call(lifting, &format!("merge {LIB}!8 ")).expect("merged");
        assert!(restored < merged && paused < merged);
        assert_eq!(value(&lifting.world.forge, "rule r"), "1");
        assert_eq!(disk::unrestored(&state_dir(lifting), None), Ok(Vec::new()));
        assert_eq!(call(lifting, &format!("merge {} ", lifting.pr)), None);
    }

    #[test]
    fn the_next_landing_restores_what_a_killed_one_left_before_it_merges() {
        let gone = gone_pid();
        lands_after_the_restore(&killed(gone, gone));
    }

    #[test]
    fn a_dead_lift_s_process_number_that_another_program_has_now_holds_nothing() {
        let sleeper = Sleeper::new();
        let lifting = killed(gone_pid(), sleeper.pid());
        lifting.world.forge.state().lift_env.holds = larch_adapters::lift_holder;
        lands_after_the_restore(&lifting);
    }

    #[test]
    fn a_project_not_known_to_be_clean_is_not_landed_in() {
        type Damage = fn(&Lifting);
        let damages: [(&str, Damage); 5] = [
            ("the state directory", |lifting| {
                let dir = state_dir(lifting);
                fs::rename(&dir, dir.with_extension("kept")).expect("move");
                fs::write(&dir, "no directory\n").expect("file");
            }),
            ("the state file", |lifting| {
                let left = disk::unrestored(&state_dir(lifting), None).expect("left");
                fs::write(&left[0], "{").expect("damage");
            }),
            ("a live holder", |lifting| {
                lifting.world.forge.state().lift_env.holds = |_| true;
            }),
            ("a link to nothing as the lock", |lifting| {
                let lock = state_dir(lifting).join("forge.test_42.lock");
                fs::remove_file(&lock).expect("lock");
                std::os::unix::fs::symlink(lock.with_extension("gone"), &lock).expect("link");
            }),
            ("another project at the old path", |lifting| {
                another_project(lifting, "0");
                let left = disk::unrestored(&state_dir(lifting), None).expect("left");
                let mut state = disk::read_state(&left[0]).expect("state");
                OTHER_PR.clone_into(&mut state.change);
                disk::write_state(&left[0], &state).expect("write");
            }),
        ];
        for (what, damage) in damages {
            let gone = gone_pid();
            let lifting = killed(gone, gone);
            damage(&lifting);
            let lines = land_step(&lifting, "s2").expect("land");
            assert!(
                last(&lines).starts_with("blocked approvals not known to be restored: "),
                "{what}: {lines:?}"
            );
            for write in ["merge ", "write approval rule r 1", "rebase "] {
                assert_eq!(call(&lifting, write), None, "{what}");
            }
            if what != "the state directory" {
                let left = disk::unrestored(&state_dir(&lifting), None).expect("left");
                assert_eq!(left.len(), 1, "{what}");
            }
            assert!(!lock(&lifting).exists(), "{what}");
        }
    }

    #[test]
    fn a_stop_during_the_recovery_waits_for_the_restore_and_lands_nothing() {
        let gone = gone_pid();
        let lifting = killed(gone, gone);
        let term = term(&lifting);
        at_call(&lifting.world.forge, "write_approval", 0, Box::new(term));
        let landed = land_step(&lifting, "s2");
        set_test_stop(None);
        assert_eq!(landed, Err("stopped by TERM".to_owned()));
        assert_eq!(value(&lifting.world.forge, "rule r"), "1");
        assert!(set_again(&lifting, 16));
        assert_eq!(call(&lifting, "merge "), None);
        assert!(!lock(&lifting).exists());
    }

    #[test]
    fn a_stop_during_the_recovery_waits_for_no_queue() {
        let gone = gone_pid();
        let lifting = killed(gone, gone);
        let world = &lifting.world;
        // An earlier landing of `s2` put its PR in the merge queue.
        let sent = SentMerge {
            pr: format!("{LIB}!8"),
            head: sha('b'),
            agreed: sha('b'),
            queue: true,
            at: world.pace.now(),
        };
        world.forge.state().queued.insert(sent.pr.clone());
        let file = world
            .run
            .step_dir("s2")
            .expect("dir")
            .join("merge-sent.tsv");
        fs::write(&file, sent.line()).expect("sent");
        let term = term(&lifting);
        at_call(&world.forge, "write_approval", 0, Box::new(term));
        let start = world.pace.now();
        let landed = land_step(&lifting, "s2");
        set_test_stop(None);
        assert_eq!(landed, Err("stopped by TERM".to_owned()));
        assert_eq!(world.pace.now(), start, "it waited");
        assert_eq!(value(&world.forge, "rule r"), "1");
        // What the recovery did is in the log, and the merge is still to check.
        let log = fs::read_to_string(file.with_file_name("log.md")).expect("log");
        assert!(log.contains("approvals: restored|rule r"), "{log}");
        assert!(file.exists());
    }

    const OTHER_PR: &str = "g/app!6";

    /// A second project, `g/app` of id 43, its rule `r` at `value`.
    fn another_project(lifting: &Lifting, value: &str) {
        let forge = &lifting.world.forge;
        forge.add_project("g/app");
        forge.add_change(OTHER_PR, "earlier", &sha('c'));
        let mut other = project(forge, |project| project.clone());
        other.id = 43;
        value.clone_into(&mut other.settings[0].value);
        let mut state = forge.state();
        state.lift_projects.insert("g/app".to_owned(), other);
    }

    #[test]
    fn a_migrated_step_recovers_only_the_project_it_lands_in() {
        let lifting = authorized(ForgeKind::GitLab);
        let world = &lifting.world;
        owes_nothing(&lifting);
        another_project(&lifting, "0");
        {
            let mut state = world.forge.state();
            let merged = state.changes.get_mut(OTHER_PR).expect("merged");
            merged.state = ChangeState::Merged;
            merged.merge_commit = Some(sha('d'));
            drop(state);
        }
        // A lift of the merged PR's project was left there.
        let left = old_state(&lifting, 43);
        let text = fs::read_to_string(&left).expect("state");
        let before = text.replace(&format!("{LIB}!9"), OTHER_PR);
        fs::write(&left, &before).expect("state");
        let mut table = world.run.table().expect("table");
        let row = table.get_mut("s1").expect("s1");
        row.mr = vec![OTHER_PR.to_owned(), lifting.pr.clone()];
        row.head = vec![sha('c'), sha('a')];
        world.run.save_table(&table).expect("table");
        reviewed_at(
            &world.run.step_dir("s1").expect("dir"),
            &format!("{},{}", sha('c'), sha('a')),
        );
        let lines = land_step(&lifting, "s1").expect("land");
        assert_eq!(last(&lines), "merged s1", "{lines:?}");
        assert_eq!(fs::read_to_string(&left).expect("state"), before);
        assert_eq!(call(&lifting, "write approval"), None);
        let other = world.forge.state().lift_projects["g/app"].settings[0]
            .value
            .clone();
        assert_eq!(other, "0");
    }

    #[test]
    fn a_recovery_that_fails_at_a_later_file_reports_what_it_restored_first() {
        let lifting = authorized(ForgeKind::GitLab);
        owes_nothing(&lifting);
        let forge = &lifting.world.forge;
        forge.add_change(&format!("{LIB}!9"), "old", &sha('9'));
        auto_merging(&lifting, 16, false);
        auto_merging(&lifting, 17, false);
        project(forge, |project| {
            "0".clone_into(&mut project.settings[0].value);
        });
        let first = old_state(&lifting, 42);
        let later = first.with_file_name("forge.test_42.20261218T000000Z.999999999.json");
        fs::write(&later, "{").expect("damage");
        let lines = land_step(&lifting, "s1").expect("land");
        assert!(
            last(&lines).starts_with("blocked approvals not known to be restored: "),
            "{lines:?}"
        );
        let restored = "approvals\trestored\trule r";
        assert!(
            lines.iter().any(|line| line.starts_with(restored)),
            "{lines:?}"
        );
        let log = fs::read_to_string(log(&lifting)).expect("log");
        assert!(log.contains("approvals: restored|rule r"), "{log}");
        assert_eq!(
            disk::unrestored(&state_dir(&lifting), None),
            Ok(vec![later])
        );
        assert_eq!(call(&lifting, "merge "), None);
    }

    /// A state file as version 60 wrote it, of project `id`'s lift of `!9`:
    /// two rules lowered, and two MRs paused.
    fn old_state(lifting: &Lifting, id: u64) -> PathBuf {
        let dir = state_dir(lifting);
        fs::create_dir_all(&dir).expect("state dir");
        let path = dir.join(format!("forge.test_{id}.20261217T000000Z.999999999.json"));
        let (a, sixteen, seventeen) = (sha('a'), format!("{:040}", 16), format!("{:040}", 17));
        let paused = |iid: u32, head: &str| {
            format!(
                r#"{{"iid": {iid}, "head": "{head}", "merge_user": "bob", "strategy": "merge_when_pipeline_succeeds", "squash": true, "should_remove_source_branch": true, "force_remove_source_branch": false, "outcome": null}}"#
            )
        };
        let rule = |name: &str, original: u32| {
            format!(
                r#"{{"name": "rule {name}", "original": "{original}", "lifted": "0", "rest": "users=ann", "mr_rule": false, "outcome": null}}"#
            )
        };
        let text = format!(
            r#"{{"host": "forge.test", "project_id": {id}, "pr": 9, "change": "{LIB}!9", "head": "{a}", "pid": 999999999, "settings": [{}, {}], "paused": [{}, {}], "paused_iids": [16, 17], "noted": true, "window_opened": 1800000000, "window_closed": null, "restored": false}}"#,
            rule("r", 1),
            rule("s", 2),
            paused(16, &sixteen),
            paused(17, &seventeen),
        );
        fs::write(&path, text).expect("state");
        path
    }

    #[test]
    fn an_earlier_run_s_state_file_is_restored_around_what_people_changed_since() {
        let lifting = authorized(ForgeKind::GitLab);
        let forge = &lifting.world.forge;
        owes_nothing(&lifting);
        forge.add_change(&format!("{LIB}!9"), "old", &sha('9'));
        auto_merging(&lifting, 16, false);
        auto_merging(&lifting, 17, false);
        // Someone pushed to !17, and set rule s to 3.
        let pushed = format!("{LIB}!17");
        sha('d').clone_into(&mut forge.state().changes.get_mut(&pushed).expect("!17").head);
        project(forge, |project| {
            "0".clone_into(&mut project.settings[0].value);
            let changed = ApprovalSetting {
                name: "rule s".to_owned(),
                value: "3".to_owned(),
                ..project.settings[0].clone()
            };
            project.settings.push(changed);
        });
        let state = old_state(&lifting, 42);
        let lines = land_step(&lifting, "s1").expect("land");
        assert_eq!(last(&lines), "merged s1", "{lines:?}");
        assert_eq!(value(forge, "rule r"), "1");
        assert_eq!(value(forge, "rule s"), "3", "the operator's own");
        assert!(set_again(&lifting, 16) && !set_again(&lifting, 17));
        assert!(disk::read_state(&state).expect("state").restored);
        let log = fs::read_to_string(log(&lifting)).expect("log");
        for note in [
            "approvals: restored|rule r",
            "approvals: changed, left|rule s",
            "approvals: auto-merge not set again|!17",
        ] {
            assert!(log.contains(note), "{note}: {log}");
        }
        assert!(call(&lifting, "write approval rule r 1") < call(&lifting, "merge "));
    }

    #[test]
    fn another_project_s_state_is_left_alone_and_holds_nothing() {
        let lifting = authorized(ForgeKind::GitLab);
        owes_nothing(&lifting);
        let state = old_state(&lifting, 43);
        let before = fs::read_to_string(&state).expect("state");
        let lines = land_step(&lifting, "s1").expect("land");
        assert_eq!(last(&lines), "merged s1", "{lines:?}");
        assert_eq!(fs::read_to_string(&state).expect("state"), before);
        assert_eq!(call(&lifting, "write approval"), None);
    }

    #[test]
    fn a_failed_restore_is_reported_even_when_the_log_and_the_filing_fail_too() {
        for filing in [true, false] {
            let lifting = waiting();
            let forge = &lifting.world.forge;
            // The lift's write passes; the restore's write is refused, and
            // from then on the log can't be written.
            let log = log(&lifting);
            let break_log = move || {
                fs::remove_file(&log).expect("log");
                fs::create_dir(&log).expect("no log");
            };
            at_call(forge, "write_approval", 1, Box::new(break_log));
            let mut state = forge.state();
            state.pass_first.insert("write_approval".to_owned(), 1);
            state.fail_times.insert("write_approval".to_owned(), 1);
            if !filing {
                state.failing.insert("create_issue".to_owned());
            }
            drop(state);
            let lines = land_step(&lifting, "s1").expect("land");
            assert!(
                last(&lines).starts_with(&format!(
                    "blocked left-lifted {}: rule r 0 set `rule r` back to 1; ",
                    lifting.pr
                )),
                "{lines:?}"
            );
            assert_eq!(last(&lines).ends_with("issue not filed"), !filing);
            let unrecorded: Vec<_> = lines
                .iter()
                .filter(|line| line.starts_with("approvals\tnot recorded "))
                .collect();
            assert!(
                unrecorded.iter().any(|line| line.contains("log.md")),
                "{lines:?}"
            );
            assert_eq!(
                unrecorded.iter().any(|line| line.contains("create_issue")),
                !filing,
                "{lines:?}"
            );
            // The record stays, so the next landing can restore it.
            let left = disk::unrestored(&state_dir(&lifting), None).expect("left");
            assert_eq!(left.len(), 1);
        }
    }

    #[test]
    fn a_method_refused_at_the_merge_is_followed_only_by_one_checked_afresh() {
        for linear in [true, false] {
            let lifting = authorized(ForgeKind::GitHub);
            let mut state = lifting.world.forge.state();
            state.settings.get_mut("a/lib").expect("project").methods =
                vec![MergeMethod::Squash, MergeMethod::Merge];
            state
                .merges
                .insert(lifting.pr.clone(), [MergeResult::MethodNotAllowed].into());
            if let Some(FakeApprovalBranch::GitHub(branch)) =
                state.approval_branches.get_mut("a/lib:main")
                && let Some(Some(protection)) = branch.protection.as_mut()
                && linear
            {
                protection.gates = vec!["required_linear_history".to_owned()];
            }
            drop(state);
            let lines = land_step(&lifting, "s1").expect("land");
            let lifts = fs::read_dir(state_dir(&lifting))
                .expect("state dir")
                .filter_map(Result::ok)
                .find(|entry| entry.path().extension().is_some_and(|end| end == "lifts"))
                .expect("count");
            let sent = fs::read_to_string(lifts.path()).expect("count");
            let merge = call(
                &lifting,
                &format!("merge {} {} merge", lifting.pr, sha('a')),
            );
            if linear {
                assert_eq!(
                    last(&lines),
                    format!(
                        "review-required {} protection on main: required_linear_history",
                        lifting.pr
                    )
                );
                assert_eq!((sent.lines().count(), merge), (1, None));
            } else {
                assert_eq!(last(&lines), "merged s1", "{lines:?}");
                assert!(sent.lines().count() == 2 && merge.is_some());
            }
        }
    }
}
