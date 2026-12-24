//! Finding transcripts (#9150): the loop driver's transcript by name or by
//! Claude Code's session id, the path rules, session numbers unique in a
//! transcript, the binding's agent lines, and the costs comment's
//! `transcript` line. On both forges where a forge is touched.
#[cfg(test)]
mod transcript_tests {
    use super::super::{World, block_on, lines, names};
    use crate::audit_epic_run_commands::audited::audited;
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
            limit: None,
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
            limit: None,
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

    /// Protocol 1 numbers from the ledger alone.
    #[test]
    fn protocol_one_numbers_from_the_ledger_alone() {
        let world = world(ForgeKind::GitHub);
        let transcript = world.claude_session(ID);
        agent(&transcript.with_extension(""), "b", "session 3");
        let old = world.scratch().join("old");
        fs::create_dir_all(&old).expect("old");
        fs::write(old.join("sessions"), "1\n").expect("ledger");
        let printed = prepare(
            &old,
            "o/r#1",
            None,
            "steps none",
            "Session {{session}}.\n",
            &old,
        )
        .expect("prepare");
        assert_eq!(printed[1], "session 2", "{printed:?}");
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

    /// A request of 250,000 input tokens, $1, appended to an agent's transcript.
    fn spend(dir: &Path, id: &str) {
        let path = dir.join("subagents").join(format!("agent-{id}.jsonl"));
        let line = serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-01-01T00:01:00Z",
            "message": {
                "id": format!("msg_{id}"), "model": "claude-opus-5-5", "content": [],
                "usage": {"input_tokens": 250_000, "output_tokens": 0}
            }
        });
        let earlier = fs::read_to_string(&path).expect("transcript");
        fs::write(&path, format!("{earlier}{line}\n")).expect("transcript");
    }

    /// The session agent's own dollars in a costs comment: its last
    /// checkpoint's, and its session row's `driver` cell.
    fn own_dollars(costs: &str) -> [String; 2] {
        let cell = |table: &str, column: &str| {
            let (_, rest) = costs.split_once(&format!("table {table}\n")).expect(table);
            let mut lines = rest.lines().take_while(|line| !line.is_empty());
            let at = lines
                .next()
                .and_then(|header| header.split('\t').position(|name| name == column))
                .expect(column);
            let row = lines
                .filter(|line| line.starts_with(&format!("{KEY}.1\t")))
                .last()
                .expect("the session's row");
            row.split('\t').nth(at).expect(column).to_owned()
        };
        [cell("checkpoints", "dollars"), cell("session", "driver")]
    }

    /// #9526: what one agent's files lose is named, the rest stays priced,
    /// what an earlier checkpoint charged stays, and the audit reads what
    /// the checkpoint wrote.
    #[test]
    fn a_checkpoint_shows_what_the_transcripts_lack() {
        type Damage = fn(&Path);
        fn no_root(dir: &Path) {
            for end in ["jsonl", "meta.json"] {
                fs::remove_file(dir.join(format!("agent-s1.{end}"))).expect("root");
            }
        }
        let damages: [(&str, Damage, &str, [&str; 3]); 5] = [
            (
                "nothing",
                |_| {},
                "spend 2.00",
                ["1.00", "1.0000", "1.0000"],
            ),
            (
                "the root's files",
                no_root,
                "spend ≥ 2.00",
                ["≥ 1.00", "≥ 1.0000", "≥ 1.0000"],
            ),
            (
                "the root's files and the run's priced rows",
                no_root,
                "spend ≥ 1.00",
                ["?", "?", "?"],
            ),
            (
                "the owner's transcript",
                |dir| fs::write(dir.join("agent-a0.jsonl"), "{\"type\":\n").expect("transcript"),
                "spend ≥ 2.00",
                ["1.00", "1.0000", "1.0000"],
            ),
            (
                "the owner's metadata",
                |dir| fs::write(dir.join("agent-a0.meta.json"), "{").expect("metadata"),
                "spend ≥ 2.00",
                ["1.00", "1.0000", "1.0000"],
            ),
        ];
        for (what, damage, spend_line, [own, dollars, driver]) in damages {
            let n = names(ForgeKind::GitHub);
            let world = world(ForgeKind::GitHub);
            let transcript = world.claude_session(ID);
            let dir = transcript.with_extension("");
            started_agent(&dir, "s1", "session 1", None, Some("t1"));
            started_agent(&dir, "a0", "s1 own", Some("t1"), None);
            // Another session's agent whose model has no price stops nothing.
            started_agent(&dir, "x9", "session 9", None, None);
            for id in ["s1", "a0", "x9"] {
                spend(&dir, id);
            }
            let other = dir.join("subagents/agent-x9.jsonl");
            let text = fs::read_to_string(&other).expect("transcript");
            fs::write(&other, text.replace("claude-opus-5-5", "claude-unknown-9")).expect("model");
            world.run.write("protocol", "2\n").expect("protocol");
            world
                .run
                .write("transcript", &format!("{}\n", transcript.display()))
                .expect("transcript");
            write_binding(&binding(&world, n.epic, &transcript)).expect("binding");
            run_checkpoint(&world);
            damage(&dir.join("subagents"));
            if what.ends_with("priced rows") {
                fs::remove_file(world.run.dir.join("priced-rows.tsv")).expect("priced rows");
            }
            let printed = run_checkpoint(&world);
            assert!(
                printed.iter().any(|line| line == spend_line),
                "{what}: {printed:?}"
            );
            assert!(
                printed.contains(&format!("session {own}")),
                "{what}: {printed:?}"
            );
            let whole = what == "nothing";
            let costs = costs_comment(&world, n.epic);
            assert_eq!(own_dollars(&costs), [dollars, driver], "{what}: {costs}");
            for text in [printed.join("\n"), costs.clone()] {
                assert_eq!(text.contains("\nmissing "), !whole, "{what}: {text}");
                assert_eq!(text.contains(" can't tell: "), !whole, "{what}: {text}");
            }
            assert!(!world.run.exists("tripped"), "{what}");
            let audit =
                audited(&world.forge, n.epic, &world.scratch().join("audit")).expect("audit");
            assert_eq!(
                audit.faults("costs"),
                Vec::<String>::new(),
                "{what}: {costs}"
            );
        }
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
        let audit = audited(&world.forge, n.epic, &world.scratch().join("audit")).expect("audit");
        assert_eq!(audit.faults("costs"), Vec::<String>::new());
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
