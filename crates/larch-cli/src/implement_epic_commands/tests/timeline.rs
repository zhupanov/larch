//! The timeline's phases and notes (#9154): `log` checks a line by the run's
//! protocol, `land` writes protocol 2's lock-wait note and CI wait line, and a
//! checkpoint copies every log line as written. On both forges.
#[cfg(test)]
mod timeline_tests {
    use super::super::{FakeWorkspace, World, block_on, check, names};
    use crate::implement_epic_commands::{
        LogArgs, Run,
        checkpoint::checkpoint,
        landing::{land, set_test_endless_queue},
        locks::lock_dir,
        steps,
    };
    use larch_core::implement_epic::{
        blocks::parse_comment,
        ci::Conclusion,
        forge::ForgeKind,
        landing::lock_name,
        table::{StateTable, Step, StepKind, StepState},
        timeline::{PHASES_2, Text, parse_timeline},
    };
    use std::{fs, path::PathBuf, time::Duration};

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    fn log(world: &World, phase: &str, text: &str) -> Result<(), String> {
        steps::log(&LogArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            phase: phase.to_owned(),
            text: text.to_owned(),
        })
        .map(|_| ())
    }

    /// A valid protocol-2 text for each phase.
    fn valid(phase: &str) -> String {
        match phase {
            "start" => "s1 own 2".to_owned(),
            "wait" | "merged" => format!("acme/widgets#12 {HEAD}"),
            "pipeline" => format!("green success https://ci/1 60 {HEAD}"),
            "risk" => "moderate it touches the landing".to_owned(),
            "review" => "1 ran codex,cursor failed -".to_owned(),
            "triage" => "1 accepted 2 contested 0".to_owned(),
            "discuss" => "1-1 parties owner,codex".to_owned(),
            "settled" => "settled accepted 2 agreed 2 majority 0 tie 0 dropped 0 open 0".to_owned(),
            "decided" => "3 1 nobody else could settle it".to_owned(),
            "agreed" => {
                format!("{HEAD} rounds 1 blocking 0 other 0 capped 0 decided_alone 0")
            }
            "ask" => "q1 holds s1: Which home?".to_owned(),
            "answer" => "q1 holds s1: the first".to_owned(),
            _ => "free words".to_owned(),
        }
    }

    #[test]
    fn log_takes_the_phases_and_forms_of_the_runs_protocol() {
        let world = World::new(ForgeKind::GitHub, "a/app#1");
        // Protocol 1 (no protocol file): version 58's phases, any text.
        assert_eq!(
            log(&world, "risk", "easy x"),
            Err("unknown phase `risk`".to_owned())
        );
        for (phase, text) in [
            ("note", "pushed the fix"),
            ("wait", "CI on a/app#7 abc"),
            ("wait", "landing lock held by 4 s2 of a/app#1"),
            ("ask", "q1: free"),
        ] {
            assert_eq!(log(&world, phase, text), Ok(()), "{phase}: {text}");
        }

        world.run.write("protocol", "2\n").expect("protocol");
        for phase in PHASES_2 {
            assert_eq!(log(&world, phase, &valid(phase)), Ok(()), "{phase}");
        }
        let error = log(&world, "deploy", "x").expect_err("deploy");
        assert!(
            error.starts_with(
                "unknown phase `deploy`: the phases are start handback wait pipeline risk"
            ),
            "{error}"
        );
        assert_eq!(log(&world, "note", "looked at the CI config"), Ok(()));
        let error = log(&world, "note", "pushed the fix").expect_err("pushed");
        assert!(error.contains("`pushed <sha>: <what>"), "{error}");
        let error = log(&world, "wait", "acme/widgets#12 abc123").expect_err("short head");
        assert!(error.contains("<PR> <head>"), "{error}");

        let written = fs::read_to_string(world.run.dir.join("steps/s1/log.md")).expect("log");
        let (entries, bad) = parse_timeline(&format!("### s1\n{written}"));
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(entries.len(), 4 + PHASES_2.len() + 1);
        assert!(!written.contains("deploy") && !written.contains("abc123"));
    }

    /// A world with one agreed step on one PR at the full head `HEAD`, green CI.
    fn agreed(kind: ForgeKind, repo: &str) -> (World, String, String) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        let project = format!("{}-{repo}", n.lib);
        let pr = format!("{project}{}7", n.change);
        world.forge.add_project(&project);
        world.forge.add_change(&pr, "feature", HEAD);
        // Protocol 2's gating wait on GitLab needs a configured pipeline.
        world.forge.state().contents.insert(
            format!("{project}:{HEAD}:.gitlab-ci.yml"),
            b"test: {}".to_vec(),
        );
        world.forge.script_checks(
            &project,
            HEAD,
            vec![vec![check("test", Conclusion::Success)]],
        );
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{project}#2")));
        step.state = StepState::Agreed;
        step.mr = vec![pr.clone()];
        step.head = vec![HEAD.to_owned()];
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        super::super::reviewed_at(&world.run.step_dir("s1").expect("dir"), HEAD);
        (world, project, pr)
    }

    /// Land `s1` while another landing of this process holds the project's
    /// lock; the holder lets go once the step's log shows `released_by`.
    fn land_behind_a_holder(world: &World, project: &str, released_by: &str) -> String {
        let settings = Run::settings().expect("settings");
        let lock = lock_dir(&settings, &world.run.dir).join(lock_name("forge.test", project));
        fs::create_dir_all(lock.parent().expect("lock dir")).expect("lock dir");
        fs::write(
            &lock,
            format!("{} s9 of {}\n", std::process::id(), world.run.epic()),
        )
        .expect("lock");
        let log_path: PathBuf = world.run.dir.join("steps/s1/log.md");
        let trigger = released_by.to_owned();
        let holder = std::thread::spawn(move || {
            for _ in 0..3000 {
                if fs::read_to_string(&log_path).is_ok_and(|log| log.contains(&trigger)) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = fs::remove_file(&lock);
        });
        set_test_endless_queue(true);
        let lines = block_on(land(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            &FakeWorkspace::default(),
            "s1",
        ))
        .expect("land");
        holder.join().expect("holder");
        assert_eq!(
            lines.last().map(String::as_str),
            Some("merged s1"),
            "{lines:?}"
        );
        fs::read_to_string(world.run.dir.join("steps/s1/log.md")).expect("log")
    }

    #[test]
    fn a_protocol_two_landing_notes_the_lock_wait_and_waits_on_ci_by_head() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, project, pr) = agreed(kind, "lockwait-two");
            world.run.write("protocol", "2\n").expect("protocol");
            let log = land_behind_a_holder(&world, &project, "landing: waits for the lock");
            let epic = world.run.epic();
            assert!(
                log.contains(&format!(
                    " note: landing: waits for the lock of {project}, held by s9 of {epic}\n"
                )),
                "{log}"
            );
            assert!(log.contains(&format!(" wait: {pr} {HEAD}\n")), "{log}");
            assert!(
                !log.contains("CI on") && !log.contains("landing lock held"),
                "{log}"
            );
            let (entries, bad) = parse_timeline(&format!("### s1\n{log}"));
            assert!(bad.is_empty(), "{bad:?}");
            for entry in entries.iter().filter(|entry| entry.phase == "wait") {
                assert!(matches!(entry.form(), Ok(Some(Text::Wait(_)))), "{entry:?}");
            }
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
    }

    #[test]
    fn a_protocol_one_landing_keeps_version_58s_lines() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, project, pr) = agreed(kind, "lockwait-one");
            let log = land_behind_a_holder(&world, &project, "landing lock held by");
            let epic = world.run.epic();
            assert!(
                log.contains(&format!(
                    " wait: landing lock held by {} s9 of {epic}\n",
                    std::process::id()
                )),
                "{log}"
            );
            assert!(
                log.contains(&format!(" wait: CI on {pr} {HEAD}\n")),
                "{log}"
            );
            assert!(!log.contains("landing: "), "{log}");
        }
    }

    #[test]
    fn a_checkpoint_copies_a_hand_written_line_and_readers_skip_other_sections() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, _, _) = agreed(kind, "checkpoint");
            let dir = world.run.step_dir("s1").expect("dir");
            fs::write(
                dir.join("log.md"),
                "- 2026-12-14T10:00:00Z start: s1 own\n- yesterday note: x\n",
            )
            .expect("log");
            block_on(checkpoint(
                world.dyn_forge(),
                &world.run,
                None,
                false,
                false,
            ))
            .expect("checkpoint");
            let epic = world.run.epic();
            let comments = world.forge.state().issues[&epic].comments.clone();
            let timeline = comments
                .iter()
                .find_map(|comment| parse_comment("timeline", &comment.body))
                .map(|(_, _, text)| text)
                .expect("timeline comment");
            assert!(
                timeline.contains(
                    "### s1\n- 2026-12-14T10:00:00Z start: s1 own\n- yesterday note: x\n"
                ),
                "{timeline}"
            );
            let with_skill_steps = format!(
                "{timeline}### skill steps\n```text\n| step | skill |\n|---|---|\n| s9 | /x |\n```\n"
            );
            let (entries, bad) = parse_timeline(&with_skill_steps);
            assert_eq!(bad, ["- yesterday note: x"]);
            assert_eq!(
                entries.iter().filter(|entry| entry.label == "s1").count(),
                1
            );
        }
    }
}
