//! Finding transcripts (#9150): the loop driver's transcript by name or by
//! Claude Code's session id, the path rules, session numbers unique in a
//! transcript, the binding's agent lines, and the costs comment's
//! `transcript` line. On both forges where a forge is touched.
#[cfg(test)]
mod transcript_tests {
    use super::super::{World, block_on, lines, names};
    use crate::audit_implement_epic_commands::{CollectArgs, collect};
    use crate::implement_epic_commands::{
        PriceArgs, StartRunArgs,
        bindings::{read_binding, set_test_var, write_binding},
        checkpoint::{checkpoint, start_run},
        looping::prepare,
        watching::{driver_transcript, find_transcripts, price, project_key},
    };
    use larch_core::implement_epic::{bindings::Binding, forge::ForgeKind};
    use std::{
        fs,
        path::{Path, PathBuf},
        time::{Duration, SystemTime},
    };

    const ID: &str = "0b6fd1c2";
    const KEY: &str = "20260101T000000Z";
    const NONE: &str =
        "no transcript named, and no CLAUDE_CODE_SESSION_ID to find it by: pass --transcript";

    /// An agent `agent-<id>` described `description` under a session directory.
    fn agent(dir: &Path, id: &str, description: &str) {
        started_agent(dir, id, description, None, None);
    }

    /// An agent started by the Agent call `by`, itself making the call `calls`.
    fn started_agent(
        dir: &Path,
        id: &str,
        description: &str,
        by: Option<&str>,
        calls: Option<&str>,
    ) {
        let subagents = dir.join("subagents");
        fs::create_dir_all(&subagents).expect("subagents");
        let transcript = calls.map_or_default(|tool_use| {
            serde_json::json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "name": "Agent", "id": tool_use}]}
            })
            .to_string()
                + "\n"
        });
        fs::write(subagents.join(format!("agent-{id}.jsonl")), transcript).expect("agent");
        fs::write(
            subagents.join(format!("agent-{id}.meta.json")),
            serde_json::json!({ "description": description, "toolUseId": by }).to_string(),
        )
        .expect("meta");
    }

    fn world(kind: ForgeKind) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        world
    }

    fn binding(world: &World, epic: &str, transcript: &Path) -> Binding {
        Binding {
            epic: epic.to_owned(),
            loop_dir: world.scratch().join("loop").display().to_string(),
            session: KEY.to_owned(),
            number: 1,
            transcript: transcript.display().to_string(),
            transcript_id: ID.to_owned(),
            loop_id: None,
            launched: None,
            agents: Vec::new(),
        }
    }

    fn run_checkpoint(world: &World) -> Vec<String> {
        lines(block_on(checkpoint(
            world.dyn_forge(),
            &world.run,
            None,
            false,
            false,
        )))
    }

    fn costs_comment(world: &World, epic: &str) -> String {
        let marker = format!("<!-- implement-epic:costs:{KEY} -->");
        world.forge.state().issues[epic]
            .comments
            .iter()
            .find(|comment| comment.body.starts_with(&marker))
            .map(|comment| comment.body.clone())
            .expect("costs comment")
    }

    #[test]
    fn the_session_id_finds_the_transcript_under_the_config_directory() {
        let world = world(ForgeKind::GitHub);
        let transcript = world.claude_session(ID);
        assert!(
            transcript
                .starts_with(fs::canonicalize(world.scratch().join("claude")).expect("config"))
        );
        assert_eq!(driver_transcript(None), Ok(transcript.clone()));
        assert_eq!(driver_transcript(Some(&transcript)), Ok(transcript.clone()));

        // Passed to the session: a line, and the brief's `{{transcript}}`.
        let dir = world.scratch().join("loop");
        fs::create_dir_all(&dir).expect("loop");
        let printed = prepare(
            &dir,
            2,
            "o/r#1",
            Some(&transcript),
            None,
            "steps none",
            "Session {{session}} reads {{transcript}}.\n",
            &dir,
        )
        .expect("prepare");
        assert_eq!(printed.len(), 10, "{printed:?}");
        assert_eq!(printed[8], format!("transcript {}", transcript.display()));
        assert!(printed[9].starts_with("prompt "), "{printed:?}");
        assert_eq!(
            fs::read_to_string(dir.join("session-1-brief.md")).expect("brief"),
            format!("Session 1 reads {}.\n", transcript.display())
        );
    }

    #[test]
    fn without_claude_config_dir_home_dot_claude_is_read() {
        let world = world(ForgeKind::GitHub);
        let home = world.scratch().join("home");
        let path = home.join(".claude/projects/-w").join(format!("{ID}.jsonl"));
        fs::create_dir_all(path.parent().expect("parent")).expect("projects");
        fs::write(&path, "").expect("transcript");
        set_test_var("CLAUDE_CODE_SESSION_ID", ID);
        assert_eq!(
            driver_transcript(None),
            Ok(fs::canonicalize(&path).expect("transcript"))
        );
    }

    #[test]
    fn no_name_and_no_session_id_is_refused() {
        let kind = ForgeKind::GitLab;
        let world = world(kind);
        assert_eq!(driver_transcript(None), Err(NONE.to_owned()));
        let refused = start_run(&StartRunArgs {
            scratch: world.scratch().join("two"),
            epic: names(kind).epic.to_owned(),
            session: 1,
            protocol: 2,
            transcript: None,
            session_id: None,
            loop_dir: None,
        });
        assert_eq!(refused, Err(NONE.to_owned()));
        assert!(!world.scratch().join("two").exists());
    }

    #[test]
    fn one_id_under_two_project_directories_is_refused_naming_both() {
        let world = world(ForgeKind::GitHub);
        let first = world.claude_session(ID);
        let projects = world.scratch().join("claude/projects");
        let second = projects.join("-other").join(format!("{ID}.jsonl"));
        fs::create_dir_all(second.parent().expect("parent")).expect("other");
        fs::write(&second, "").expect("second");
        let error = driver_transcript(None).expect_err("two");
        assert!(error.contains("2 transcripts match"), "{error}");
        assert!(error.contains(&second.display().to_string()), "{error}");
        assert!(
            error.contains(
                &projects
                    .join("-work")
                    .join(format!("{ID}.jsonl"))
                    .display()
                    .to_string()
            ),
            "{error} {}",
            first.display()
        );
        fs::remove_file(&second).expect("remove");
        set_test_var("CLAUDE_CODE_SESSION_ID", "nobody");
        let error = driver_transcript(None).expect_err("none");
        assert!(
            error.starts_with("no transcript matches ") && error.ends_with("/*/nobody.jsonl"),
            "{error}"
        );
    }

    #[test]
    fn a_newer_directory_under_the_working_directory_is_ignored_under_protocol_two() {
        let kind = ForgeKind::GitHub;
        let world = world(kind);
        let home = world.scratch().join("home");
        set_test_var(
            "CLAUDE_CONFIG_DIR",
            &home.join(".claude").display().to_string(),
        );
        set_test_var("CLAUDE_CODE_SESSION_ID", ID);
        let projects = home.join(".claude/projects");
        let transcript = projects.join("-work").join(format!("{ID}.jsonl"));
        agent(&projects.join("-work").join(ID), "right", "session 1");
        fs::write(&transcript, "").expect("transcript");
        let cwd = std::env::current_dir().expect("cwd");
        agent(
            &projects.join(project_key(&cwd)).join("newer"),
            "decoy",
            "session 1",
        );

        let started = lines(start_run(&StartRunArgs {
            scratch: world.scratch().join("s"),
            epic: names(kind).epic.to_owned(),
            session: 1,
            protocol: 2,
            transcript: None,
            session_id: None,
            loop_dir: None,
        }));
        let run = PathBuf::from(started[0].strip_prefix("run ").expect("run"));
        let written = fs::read_to_string(run.join("transcript")).expect("transcript file");
        assert_eq!(
            written.trim(),
            fs::canonicalize(&transcript)
                .expect("t")
                .display()
                .to_string()
        );

        world.run.write("protocol", "2\n").expect("protocol");
        world.run.write("transcript", &written).expect("transcript");
        write_binding(&binding(&world, names(kind).epic, &transcript)).expect("binding");
        run_checkpoint(&world);
        let bound = read_binding(KEY, names(kind).epic)
            .expect("read")
            .expect("binding");
        assert_eq!(bound.agents, ["right"]);
    }

    #[test]
    fn a_new_session_number_passes_every_session_in_the_transcript() {
        let world = world(ForgeKind::GitHub);
        let transcript = world.claude_session(ID);
        let session_dir = transcript.with_extension("");
        agent(&session_dir, "a", "session 1");
        agent(&session_dir, "b", "session 3");
        agent(&session_dir, "c", "9150 own");
        let dir = world.scratch().join("loop");
        fs::create_dir_all(&dir).expect("loop");
        fs::write(dir.join("sessions"), "1\n").expect("ledger");
        let template = "Session {{session}}.\n";
        let printed = prepare(
            &dir,
            2,
            "o/r#1",
            Some(&transcript),
            None,
            "steps none",
            template,
            &dir,
        )
        .expect("prepare");
        assert_eq!(printed[2], "session 4", "{printed:?}");
        assert_eq!(
            fs::read_to_string(dir.join("sessions")).expect("ledger"),
            "1\n4\n"
        );

        // Protocol 1 numbers from the ledger alone.
        let old = world.scratch().join("old");
        fs::create_dir_all(&old).expect("old");
        fs::write(old.join("sessions"), "1\n").expect("ledger");
        let printed =
            prepare(&old, 1, "o/r#1", None, None, "steps none", template, &old).expect("prepare");
        assert_eq!(printed[1], "session 2", "{printed:?}");
    }

    #[test]
    fn a_jumped_session_number_keeps_the_given_continuation_and_the_last_spend() {
        let world = world(ForgeKind::GitHub);
        let transcript = world.claude_session(ID);
        let session_dir = transcript.with_extension("");
        for (id, number) in [("a", 1), ("b", 2), ("c", 3)] {
            agent(&session_dir, id, &format!("session {number}"));
        }
        let template = "Session {{session}}.\n";
        let given = world.scratch().join("continuation.md");

        // An empty ledger is this loop's first pass, whatever the number.
        let first = world.scratch().join("first");
        fs::create_dir_all(&first).expect("first");
        fs::write(first.join("next-continuation"), "epic\n").expect("next");
        let printed = prepare(
            &first,
            2,
            "o/r#1",
            Some(&transcript),
            Some(&given),
            "steps none",
            template,
            &first,
        )
        .expect("prepare");
        assert_eq!(printed[2], "session 4", "{printed:?}");
        assert_eq!(
            printed[3],
            format!("continuation {}", given.display()),
            "{printed:?}"
        );

        // The spend comes from this loop's last session, not the number below.
        let later = world.scratch().join("later");
        fs::create_dir_all(&later).expect("later");
        fs::write(later.join("sessions"), "1\n").expect("ledger");
        fs::write(
            later.join("session-1.md"),
            "spend 12.50\nfinished 2\nstarted 3\n",
        )
        .expect("hand-back");
        let printed = prepare(
            &later,
            2,
            "o/r#1",
            Some(&transcript),
            Some(&given),
            "steps none",
            template,
            &later,
        )
        .expect("prepare");
        assert_eq!(printed[2], "session 4", "{printed:?}");
        assert_eq!(printed[3], "continuation epic", "{printed:?}");
        assert_eq!(printed[6], "spend 12.50 2 3", "{printed:?}");
    }

    fn priced_refusal(world: &World, transcript: &Path) -> String {
        world
            .run
            .write("transcript", &format!("{}\n", transcript.display()))
            .expect("transcript");
        let outcome = price(&PriceArgs {
            run: Some(world.run.dir.clone()),
            transcripts: None,
            date: false,
        })
        .expect("price");
        assert_eq!(outcome.code, 1, "{:?}", outcome.lines);
        outcome.lines.join("\n")
    }

    #[test]
    fn a_run_transcript_that_breaks_the_path_rules_is_refused() {
        let world = world(ForgeKind::GitHub);
        let transcript = world.claude_session(ID);
        world.run.write("protocol", "2\n").expect("protocol");

        let link = transcript.with_file_name("linked.jsonl");
        std::os::unix::fs::symlink(&transcript, &link).expect("symlink");
        assert!(priced_refusal(&world, &link).contains("is a symbolic link"));

        let outside = world.scratch().join("elsewhere");
        fs::create_dir_all(&outside).expect("outside");
        fs::write(outside.join(format!("{ID}.jsonl")), "").expect("outside transcript");
        let error = priced_refusal(&world, &outside.join(format!("{ID}.jsonl")));
        assert!(
            error.contains("lies outside the transcript root"),
            "{error}"
        );

        let dotted = transcript
            .parent()
            .expect("parent")
            .join("../../../elsewhere")
            .join(format!("{ID}.jsonl"));
        let error = priced_refusal(&world, &dotted);
        assert!(
            error.contains("lies outside the transcript root"),
            "{error}"
        );

        fs::write(transcript.with_file_name("notes.txt"), "").expect("notes");
        let error = priced_refusal(&world, &transcript.with_file_name("notes.txt"));
        assert!(error.contains("is not named <id>.jsonl"), "{error}");

        let error = priced_refusal(&world, &transcript.with_extension(""));
        assert!(error.contains("is not a regular file"), "{error}");
    }

    #[test]
    fn with_no_transcript_file_the_binding_names_it_else_it_is_unknown() {
        let kind = ForgeKind::GitHub;
        let world = world(kind);
        let transcript = world.claude_session(ID);
        agent(&transcript.with_extension(""), "s", "session 1");
        world.run.write("protocol", "2\n").expect("protocol");
        let description = "session 1";
        let error = find_transcripts(&world.run, None, description).expect_err("unknown");
        assert!(error.starts_with("the transcript is unknown"), "{error}");
        write_binding(&binding(&world, "other/epic#9", &transcript)).expect("binding");
        assert!(find_transcripts(&world.run, None, description).is_err());
        write_binding(&binding(&world, names(kind).epic, &transcript)).expect("binding");
        assert_eq!(
            find_transcripts(&world.run, None, description),
            Ok(transcript.with_extension(""))
        );
    }

    fn checkpoints(kind: ForgeKind) -> String {
        let n = names(kind);
        let world = world(kind);
        let transcript = world.claude_session(ID);
        let session_dir = transcript.with_extension("");
        started_agent(&session_dir, "s1", "session 1", None, Some("t1"));
        world.run.write("protocol", "2\n").expect("protocol");
        world
            .run
            .write("transcript", &format!("{}\n", transcript.display()))
            .expect("transcript");
        write_binding(&binding(&world, n.epic, &transcript)).expect("binding");
        run_checkpoint(&world);
        started_agent(&session_dir, "a0", "s1 own", Some("t1"), None);
        run_checkpoint(&world);
        let bound = read_binding(KEY, n.epic).expect("read").expect("binding");
        // agent-a0 sorts first but was seen second.
        assert_eq!(bound.agents, ["s1", "a0"]);

        // A binding naming another epic is ignored and left as it was.
        let other = binding(&world, "other/epic#9", &transcript);
        write_binding(&other).expect("binding");
        run_checkpoint(&world);
        assert_eq!(
            read_binding(KEY, "other/epic#9").expect("read"),
            Some(other)
        );
        assert_eq!(read_binding(KEY, n.epic).expect("read"), None);

        let costs = costs_comment(&world, n.epic);
        assert!(
            costs.lines().any(|line| line == format!("transcript {ID}")),
            "{costs}"
        );
        let out = world.scratch().join("audit");
        lines(collect(&CollectArgs {
            epic: n.epic.to_owned(),
            out: out.clone(),
        }));
        let summary = fs::read_to_string(out.join("summary.md")).expect("summary");
        assert!(!summary.contains("| costs |"), "{summary}");
        costs
            .lines()
            .find(|line| line.starts_with("transcript "))
            .expect("line")
            .to_owned()
    }

    #[test]
    fn an_override_directory_never_names_the_transcript_id_unless_a_token() {
        let kind = ForgeKind::GitHub;
        let world = world(kind);
        let transcript = world.claude_session(ID);
        let over = world.scratch().join("over ride");
        agent(&over, "s1", "session 1");
        world.run.write("protocol", "2\n").expect("protocol");
        let checkpoint_over = |dir: &Path| {
            lines(block_on(checkpoint(
                world.dyn_forge(),
                &world.run,
                Some(dir),
                false,
                false,
            )))
        };
        let ids = || {
            costs_comment(&world, names(kind).epic)
                .lines()
                .filter(|line| line.starts_with("transcript "))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };

        // The run's checked transcript names the id, whatever the override.
        world
            .run
            .write("transcript", &format!("{}\n", transcript.display()))
            .expect("transcript");
        checkpoint_over(&over);
        assert_eq!(ids(), [format!("transcript {ID}")]);

        // With none, an override name that is no token writes no line.
        fs::remove_file(world.run.dir.join("transcript")).expect("remove");
        checkpoint_over(&over);
        assert!(ids().is_empty(), "{:?}", ids());
        let token = world.scratch().join("abc123");
        agent(&token, "s1", "session 1");
        checkpoint_over(&token);
        assert_eq!(ids(), ["transcript abc123"]);
    }

    #[test]
    fn protocol_two_checkpoints_bind_agents_and_record_the_id_on_both_forges() {
        assert_eq!(
            checkpoints(ForgeKind::GitHub),
            checkpoints(ForgeKind::GitLab)
        );
    }

    #[test]
    fn protocol_one_keeps_the_newest_directory_rule_and_writes_no_binding() {
        let kind = ForgeKind::GitHub;
        let n = names(kind);
        let world = world(kind);
        let projects = world.scratch().join("home/.claude/projects");
        let cwd = std::env::current_dir().expect("cwd");
        let project = projects.join(project_key(&cwd));
        agent(&project.join("newer"), "b", "session 1");
        agent(&project.join("older"), "a", "session 1");
        let past = SystemTime::now() - Duration::from_secs(3600);
        fs::File::open(project.join("older/subagents"))
            .and_then(|dir| dir.set_modified(past))
            .expect("mtime");
        assert_eq!(
            find_transcripts(&world.run, None, "session 1"),
            Ok(project.join("newer"))
        );

        let transcript = world.claude_session(ID);
        agent(&transcript.with_extension(""), "s1", "session 1");
        let bound = binding(&world, n.epic, &transcript);
        write_binding(&bound).expect("binding");
        lines(block_on(checkpoint(
            world.dyn_forge(),
            &world.run,
            Some(&transcript.with_extension("")),
            false,
            false,
        )));
        assert_eq!(read_binding(KEY, n.epic).expect("read"), Some(bound));
        let costs = costs_comment(&world, n.epic);
        assert!(!costs.contains("\ntranscript "), "{costs}");
    }
}
