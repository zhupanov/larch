//! `record-session` (#9152): a session that ended without its last
//! checkpoint, recorded from its transcripts on both forges.
#[cfg(test)]
mod record_session_tests {
    use super::super::{World, block_on, lines, names};
    use crate::audit_epic_run_commands::audited::audited;
    use crate::implement_epic_commands::{
        RecordSessionArgs, bindings::write_binding, record_session::record_session,
    };
    use larch_core::implement_epic::{
        bindings::Binding,
        blocks::{self, DurableState, comment_marker, compose_comments},
        cost::{
            AGENTS_HEADER, AgentRow, CheckpointLine, Driver, SESSION_HEADER, Skills, StepFigures,
            render_agents, render_checkpoints, render_session,
        },
        forge::{Comment, ForgeKind},
        table::{StateTable, Step, StepKind},
    };
    use serde_json::json;
    use std::{collections::BTreeSet, fs, path::PathBuf};

    const ID: &str = "0b6fd1c2";
    const KEY: &str = "20260101T000000Z";

    /// A protocol-2 world whose loop driver's transcript (one request of
    /// $1.00) holds `session 1` with two requests of $0.50 each, the second
    /// after the session's last checkpoint. The transcript's path.
    fn world(kind: ForgeKind, model: &str) -> (World, PathBuf) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        world.run.write("protocol", "2\n").expect("protocol");
        let transcript = world.claude_session(ID);
        let request = |id: &str, at: &str, output: u64| {
            json!({
                "type": "assistant",
                "timestamp": at,
                "message": {
                    "id": id,
                    "model": model,
                    "content": [],
                    "usage": {"input_tokens": 0, "output_tokens": output},
                },
            })
            .to_string()
                + "\n"
        };
        fs::write(
            &transcript,
            request("d1", "2026-01-01T00:00:30Z", 2_000_000),
        )
        .expect("driver");
        let subagents = transcript.with_extension("").join("subagents");
        fs::write(
            subagents.join("agent-a1.jsonl"),
            request("m1", "2026-01-01T00:01:00Z", 1_000_000)
                + &request("m2", "2026-01-01T00:20:00Z", 1_000_000),
        )
        .expect("agent");
        fs::write(
            subagents.join("agent-a1.meta.json"),
            json!({"description": "session 1"}).to_string(),
        )
        .expect("meta");
        (world, transcript)
    }

    fn args(epic: &str, run: Option<PathBuf>, key: Option<&str>) -> RecordSessionArgs {
        RecordSessionArgs {
            epic: epic.to_owned(),
            session: 1,
            run,
            key: key.map(str::to_owned),
            transcript: None,
            note: "recorded late".to_owned(),
        }
    }

    fn post(world: &World, epic: &str, body: &str) {
        block_on(world.dyn_forge().post_comment(epic, body)).expect("comment");
    }

    /// What the session's last checkpoint recorded: its `agents` rows, its
    /// session row (skills and step figures), one checkpoint line, its
    /// context, skill and tripwire lines.
    fn earlier_costs(world: &World, epic: &str, agents: &[AgentRow]) {
        earlier_costs_with(world, epic, agents, "");
    }

    /// [`earlier_costs`], with the lines `more`.
    fn earlier_costs_with(world: &World, epic: &str, agents: &[AgentRow], more: &str) {
        let figures = StepFigures(["2", "1.5000", "3", "1.0000", "0", "-"].map(str::to_owned));
        let text = [
            render_agents(KEY, 1, agents, None),
            render_session(
                KEY,
                1,
                &[],
                Driver::Priced(None),
                "session 1",
                Skills {
                    session: "skill-v1",
                    loop_driver: "58.0.0",
                },
                &figures,
                "old",
                true,
            ),
            render_checkpoints(
                &format!("{KEY}.1"),
                &[CheckpointLine {
                    time: "2026-01-01T00:01:00Z".to_owned(),
                    requests: 1,
                    context: 1000,
                    dollars: "0.5000".to_owned(),
                    finished: 2,
                }],
            ),
            "context 1000 ok\n".to_owned(),
            "skill 58.1.0 - -\n".to_owned(),
            "tripwire 20.00 ok\n".to_owned(),
            more.to_owned(),
        ]
        .join("\n");
        for part in compose_comments("costs", KEY, &text) {
            post(world, epic, &part);
        }
    }

    fn comments(world: &World, epic: &str) -> Vec<Comment> {
        world.forge.state().issues[epic].comments.clone()
    }

    fn marked(world: &World, epic: &str, name: &str, key: &str) -> Vec<Comment> {
        let marker = comment_marker(name, key, 1);
        comments(world, epic)
            .into_iter()
            .filter(|comment| comment.body.lines().next() == Some(marker.as_str()))
            .collect()
    }

    /// The session table's row keyed `<key>.1`.
    fn session_row(costs: &str, key: &str) -> String {
        costs
            .split(&format!("table session\n{SESSION_HEADER}\n"))
            .nth(1)
            .and_then(|rest| {
                rest.lines()
                    .find(|line| line.starts_with(&format!("{key}.1\t")))
            })
            .expect("the session row")
            .to_owned()
    }

    /// Acceptance 5: the later spend, the earlier row's skill and figures,
    /// its checkpoint line, context and tripwire kept, the run's anomalies
    /// and drain, and the output line.
    #[test]
    fn a_run_records_its_missed_spend_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let epic = names(kind).epic;
            let (world, transcript) = world(kind, "claude-haiku-5-5");
            world
                .run
                .write("transcript", &format!("{}\n", transcript.display()))
                .expect("record");
            world
                .run
                .write("draining", "2026-01-01T00:15:00Z\t210000\n")
                .expect("drain");
            world
                .run
                .write(
                    "anomalies.md",
                    "A1. the session died\nWhere: run\nInstead: a checkpoint\nFiled as: -\n",
                )
                .expect("anomalies");
            earlier_costs(&world, epic, &[]);
            for part in compose_comments("anomalies", KEY, "A1. stale\n") {
                post(&world, epic, &part);
            }
            let printed = lines(record_session(&args(
                epic,
                Some(world.run.dir.clone()),
                None,
            )));
            assert_eq!(printed, [format!("recorded {KEY} 1.00 {epic}")]);
            let costs = marked(&world, epic, "costs", KEY);
            assert_eq!(costs.len(), 1, "edited in place");
            let costs = &costs[0].body;
            assert_eq!(
                session_row(costs, KEY),
                format!(
                    "{KEY}.1\t2026-01-01T00:01:00Z\t2026-01-01T00:20:00Z\tskill-v1\t2\t0\t0\t1.0000\t0.0000\t1.0000\t2\t1.5000\t3\t1.0000\t0\t-\trecorded late"
                )
            );
            assert!(
                costs.contains(&format!(
                    "\n{KEY}.1\t2026-01-01T00:01:00Z\t1\t1000\t0.5000\t2\n"
                )),
                "{costs}"
            );
            assert!(
                costs.contains(&format!(
                    "\ntable drains\nsession\ttime\tcontext\n{KEY}.1\t2026-01-01T00:15:00Z\t210000\n"
                )),
                "{costs}"
            );
            let driver_skill = costs
                .lines()
                .find(|line| {
                    line.starts_with(&format!("{KEY}\t"))
                        && line.ends_with("\tloop driver: no loop recorded")
                })
                .and_then(|line| line.split('\t').nth(3));
            assert_eq!(
                driver_skill,
                Some("58.0.0"),
                "the loop driver's skill kept: {costs}"
            );
            for line in [
                "\ncontext 1000 ok\n",
                "\nskill 58.1.0 - -\n",
                "\ntripwire 20.00 ok\n",
                "\nrecorded-late 20",
            ] {
                assert!(costs.contains(line), "{line} in {costs}");
            }
            let anomalies = marked(&world, epic, "anomalies", KEY);
            assert_eq!(anomalies.len(), 1);
            assert!(
                anomalies[0].body.contains("A1. the session died\n")
                    && !anomalies[0].body.contains("stale"),
                "{}",
                anomalies[0].body
            );
            let audit = audited(&world.forge, epic, &world.scratch().join("audit")).expect("audit");
            assert_eq!(audit.faults("costs"), Vec::<String>::new());
            let sessions = audit.file("sessions.tsv");
            assert!(sessions.contains("\trecorded late"), "{sessions}");
        }
    }

    /// Acceptance 6: a session the epic has no comment of, found by its
    /// binding, gets a new comment with every step and average cell `-`.
    #[test]
    fn a_key_never_recorded_gets_a_new_comment_on_both_forges() {
        const LATER: &str = "20260102T000000Z";
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let epic = names(kind).epic;
            let (world, transcript) = world(kind, "claude-haiku-5-5");
            write_binding(&Binding {
                epic: epic.to_owned(),
                loop_dir: world.scratch().join("loop").display().to_string(),
                session: LATER.to_owned(),
                number: 1,
                transcript: transcript.display().to_string(),
                transcript_id: ID.to_owned(),
                loop_id: None,
                launched: None,
                agents: Vec::new(),
            })
            .expect("binding");
            let printed = lines(record_session(&args(epic, None, Some(LATER))));
            assert_eq!(printed, [format!("recorded {LATER} 1.00 {epic}")]);
            let costs = marked(&world, epic, "costs", LATER);
            assert_eq!(costs.len(), 1);
            assert!(
                session_row(&costs[0].body, LATER).ends_with("\t-\t-\t-\t-\t-\t-\trecorded late"),
                "{}",
                costs[0].body
            );
            assert!(session_row(&costs[0].body, LATER).contains("\t-\t2\t"));
            assert!(!costs[0].body.contains("table drains"));
            assert!(costs[0].body.contains(&format!("\ntranscript {ID}\n")));
        }
    }

    /// #9183: with `--key` and no run directory, the `cli:` rows the
    /// session's last checkpoint recorded are kept as they were, and their
    /// cost counts in the session's total.
    #[test]
    fn a_key_keeps_the_recorded_cli_rows_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let epic = names(kind).epic;
            let (world, transcript) = world(kind, "claude-haiku-5-5");
            write_binding(&Binding {
                epic: epic.to_owned(),
                loop_dir: world.scratch().join("loop").display().to_string(),
                session: KEY.to_owned(),
                number: 1,
                transcript: transcript.display().to_string(),
                transcript_id: ID.to_owned(),
                loop_id: None,
                launched: None,
                agents: Vec::new(),
            })
            .expect("binding");
            let at = "2026-01-01T00:02:00Z";
            let cli = AgentRow {
                id: "-".to_owned(),
                cli_key: Some("cli:s1:check:2:opus:1:ok".to_owned()),
                description: "s1 check 2 opus".to_owned(),
                item: "s1".to_owned(),
                role: "check-opus".to_owned(),
                requests: 1,
                peak: 6_000_000,
                input: 1_000_000,
                output: 1_000_000,
                cache_read: 1_000_000,
                write_5m: 3_000_000,
                write_1h: 1_000_000,
                starts: 1,
                first: at.to_owned(),
                last: at.to_owned(),
                // $47.20 in picodollars.
                cost: larch_core::implement_epic::cost::Amount::Known(47_200_000_000_000),
                models: BTreeSet::from(["claude-opus-5-5".to_owned()]),
                ..AgentRow::default()
            };
            earlier_costs(&world, epic, std::slice::from_ref(&cli));
            let printed = lines(record_session(&args(epic, None, Some(KEY))));
            assert_eq!(printed, [format!("recorded {KEY} 48.20 {epic}")]);
            let costs = marked(&world, epic, "costs", KEY);
            assert_eq!(costs.len(), 1, "edited in place");
            let costs = &costs[0].body;
            let agents = render_agents(KEY, 1, std::slice::from_ref(&cli), None);
            let row = agents.lines().nth(2).expect("the cli row");
            assert!(costs.contains(&format!("\n{row}\n")), "{row} in {costs}");
            assert_eq!(
                session_row(costs, KEY).split('\t').nth(9),
                Some("48.2000"),
                "{costs}"
            );
        }
    }

    /// #9184: with `--key` and no run directory, a step's agent stays the
    /// step's by the state table the run kept in the epic: step `q6`'s
    /// reviewer `q6 review` is charged to `q6`, a `q6 rewrite` to `@q6`.
    #[test]
    fn a_key_keeps_a_steps_agent_by_the_epics_state_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let epic = n.epic;
            let (world, transcript) = world(kind, "claude-haiku-5-5");
            let state = DurableState {
                table: StateTable::new(vec![Step::new(
                    "q6",
                    StepKind::Issue,
                    Some(&format!("{}#2", n.app)),
                )]),
                ..DurableState::default()
            };
            let content = blocks::render_state_for(&state, 2);
            world.forge.state().issues.get_mut(epic).expect("epic").body =
                blocks::write_block("Plan.\n", "state", Some(&content)).expect("body");
            let subagents = transcript.with_extension("").join("subagents");
            let call = json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "name": "Agent", "id": "t-work"}]}
            });
            let session = subagents.join("agent-a1.jsonl");
            let text = fs::read_to_string(&session).expect("session") + &format!("{call}\n");
            fs::write(&session, text).expect("the session's Agent call");
            for (id, description) in [("r1", "q6 review"), ("w1", "q6 rewrite")] {
                let request = json!({
                    "type": "assistant",
                    "timestamp": "2026-01-01T00:05:00Z",
                    "message": {
                        "id": format!("m-{id}"),
                        "model": "claude-haiku-5-5",
                        "content": [],
                        "usage": {"input_tokens": 0, "output_tokens": 10},
                    },
                });
                fs::write(
                    subagents.join(format!("agent-{id}.jsonl")),
                    format!("{request}\n"),
                )
                .expect("agent");
                fs::write(
                    subagents.join(format!("agent-{id}.meta.json")),
                    json!({"description": description, "toolUseId": "t-work"}).to_string(),
                )
                .expect("meta");
            }
            write_binding(&Binding {
                epic: epic.to_owned(),
                loop_dir: world.scratch().join("loop").display().to_string(),
                session: KEY.to_owned(),
                number: 1,
                transcript: transcript.display().to_string(),
                transcript_id: ID.to_owned(),
                loop_id: None,
                launched: None,
                agents: Vec::new(),
            })
            .expect("binding");
            lines(record_session(&args(epic, None, Some(KEY))));
            let costs = marked(&world, epic, "costs", KEY);
            assert_eq!(costs.len(), 1);
            let column = |name: &str| {
                AGENTS_HEADER
                    .split('\t')
                    .position(|column| column == name)
                    .expect("a column")
            };
            let charged: Vec<(String, String, String)> = costs[0]
                .body
                .lines()
                .map(|line| line.split('\t').collect::<Vec<_>>())
                .filter(|cells| cells.len() == AGENTS_HEADER.split('\t').count())
                .map(|cells| {
                    (
                        cells[column("item")].to_owned(),
                        cells[column("role")].to_owned(),
                        cells[column("description")].to_owned(),
                    )
                })
                .collect();
            for (item, role, description) in [
                ("q6", "review", "q6 review"),
                ("@q6", "rewrite", "q6 rewrite"),
            ] {
                let row = (item.to_owned(), role.to_owned(), description.to_owned());
                assert!(charged.contains(&row), "{description}: {charged:?}");
            }
        }
    }

    /// Acceptance 7: an unpriced transcript exits 1 with `price`'s message
    /// and leaves the epic's comments as they were.
    #[test]
    fn an_unpriced_session_changes_nothing_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let epic = names(kind).epic;
            let (world, transcript) = world(kind, "claude-mystery-1");
            earlier_costs(&world, epic, &[]);
            let before = comments(&world, epic);
            let mut given = args(epic, None, Some(KEY));
            given.transcript = Some(transcript);
            let outcome = record_session(&given).expect("an outcome");
            assert_eq!(
                (outcome.lines, outcome.code),
                (
                    vec![
                        "unpriced model claude-mystery-1 (metered): add its row to prices.tsv"
                            .to_owned()
                    ],
                    1
                )
            );
            assert_eq!(comments(&world, epic), before);
        }
    }

    /// A costs comment whose replacement was cut short refuses a session
    /// with no run directory, and is replaced and said with one.
    #[test]
    fn a_replacement_cut_short_is_recorded_again_from_the_run_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let epic = names(kind).epic;
            let (world, transcript) = world(kind, "claude-haiku-5-5");
            let id = "0123456789abcdef0123456789abcdef";
            let long = "x\n".repeat(40_000);
            post(
                &world,
                epic,
                &blocks::compose_publication("costs", KEY, id, &long)[0],
            );
            let mut given = args(epic, None, Some(KEY));
            given.transcript = Some(transcript);
            let refused = record_session(&given).expect_err("no run");
            assert!(refused.contains("--run"), "{refused}");
            given.run = Some(world.run.dir.clone());
            let printed = lines(record_session(&given));
            assert!(printed[0].starts_with(&format!("earlier unread {KEY}: ")));
            assert_eq!(printed[1], format!("recorded {KEY} 1.00 {epic}"));
            assert_eq!(marked(&world, epic, "costs", KEY).len(), 1);
        }
    }

    /// Acceptance 8, and the refusals: an unreadable `anomalies.md` fails
    /// before the forge is read (the epic here doesn't exist on it), as do
    /// a bad key and a bad note.
    #[test]
    fn refusals_come_before_the_forge_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.run.write("protocol", "2\n").expect("protocol");
            fs::create_dir_all(world.run.dir.join("anomalies.md")).expect("a directory");
            let refused = record_session(&args(n.epic, Some(world.run.dir.clone()), None))
                .expect_err("unreadable anomalies");
            assert!(refused.contains("anomalies.md"), "{refused}");
            let dir = world.run.dir.to_string_lossy();
            assert!(!refused.contains(&*dir), "{refused}");
            let refused =
                record_session(&args(n.epic, None, Some("later"))).expect_err("not a key");
            assert!(refused.contains("no session key"), "{refused}");
            for bad in ["a|b", "a\tb", "a\nb"] {
                let mut given = args(n.epic, None, Some(KEY));
                given.note = bad.to_owned();
                assert!(record_session(&given).is_err(), "{bad:?}");
            }
            assert!(!world.forge.state().issues.contains_key(n.epic));
        }
    }

    /// Acceptance 10: a comment with the session's marker by an untrusted
    /// account is left alone, and a new comment is written beside it.
    #[test]
    fn an_untrusted_marker_is_left_alone_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let epic = names(kind).epic;
            let (world, transcript) = world(kind, "claude-haiku-5-5");
            let forged = Comment {
                id: "c-forged".to_owned(),
                author: "someone".to_owned(),
                author_id: String::new(),
                trusted: false,
                body: format!("{}\n```text\nrow\n```\n", comment_marker("costs", KEY, 1)),
                created_at: String::new(),
                system: false,
            };
            world
                .forge
                .state()
                .issues
                .get_mut(epic)
                .expect("epic")
                .comments
                .push(forged.clone());
            let mut given = args(epic, None, Some(KEY));
            given.transcript = Some(transcript);
            lines(record_session(&given));
            let costs = marked(&world, epic, "costs", KEY);
            assert_eq!(costs.len(), 2, "a new comment beside it");
            assert_eq!(costs[0], forged);
            assert!(costs[1].trusted && costs[1].body.contains("table session"));
        }
    }

    /// #9794: recorded again with no run directory, a session keeps the gaps
    /// its reviewer calls had, and so a total of at least what it shows.
    #[test]
    fn a_session_recorded_without_its_run_keeps_its_calls_gaps() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let epic = names(kind).epic;
            let (world, transcript) = world(kind, "claude-haiku-5-5");
            let gap = "missing - the panel's calls: the usage of the call cli:s1:review:1:opus:1:ok assignment 0123456789ab is not recorded: disk full\n";
            let other = "missing - the agent `s1 own` has no files\n";
            earlier_costs_with(&world, epic, &[], &format!("{gap}{other}"));
            let mut args = args(epic, None, Some(KEY));
            args.transcript = Some(transcript);
            for _ in 0..2 {
                let printed = lines(record_session(&args));
                assert_eq!(printed, [format!("recorded {KEY} ≥ 1.00 {epic}")]);
                let costs = &marked(&world, epic, "costs", KEY)[0].body;
                assert_eq!(costs.matches(gap).count(), 1, "{costs}");
                assert!(!costs.contains(other), "{costs}");
            }
            let audit = audited(&world.forge, epic, &world.scratch().join("audit")).expect("audit");
            assert_eq!(audit.faults("costs"), Vec::<String>::new());
            let sessions = audit.file("sessions.tsv");
            let row = sessions
                .lines()
                .find(|line| line.contains(KEY))
                .expect("row");
            assert!(row.contains("\t≥ 1.0000\t"), "{sessions}");
        }
    }

    /// #9526: with the session agent's files and the binding both gone, the
    /// earlier costs comment shows that the session started, and its agents'
    /// and its calls' charges stay.
    #[test]
    fn an_earlier_comment_alone_records_a_session_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let epic = names(kind).epic;
            let (world, transcript) = world(kind, "claude-haiku-5-5");
            let subagents = transcript.with_extension("").join("subagents");
            for end in ["jsonl", "meta.json"] {
                fs::remove_file(subagents.join(format!("agent-a1.{end}"))).expect("root");
            }
            let mut args = args(epic, None, Some(KEY));
            args.transcript = Some(transcript);
            let refused = record_session(&args).expect_err("nothing shows the session");
            assert!(refused.contains("no agent described"), "{refused}");
            let at = "2026-01-01T00:02:00Z";
            let row = |id: &str, item: &str, role: &str, dollars: u128| AgentRow {
                id: id.to_owned(),
                item: item.to_owned(),
                role: role.to_owned(),
                description: format!("{item} {role}"),
                requests: 1,
                first: at.to_owned(),
                last: at.to_owned(),
                cost: larch_core::implement_epic::cost::Amount::Known(dollars * 1_000_000_000_000),
                ..AgentRow::default()
            };
            let mut root = row("a1", "1", "session", 2);
            root.description = "session 1".to_owned();
            let mut call = row("-", "s1", "check-opus", 4);
            call.cli_key = Some("cli:s1:check:2:opus:1:ok".to_owned());
            // A comment of calls alone doesn't account for the session agent.
            earlier_costs(&world, epic, std::slice::from_ref(&call));
            for _ in 0..2 {
                let printed = lines(record_session(&args));
                assert_eq!(printed, [format!("recorded {KEY} ≥ 4.00 {epic}")]);
                let costs = marked(&world, epic, "costs", KEY);
                let costs = &costs[0].body;
                let row = session_row(costs, KEY);
                let cells: Vec<&str> = row.split('\t').skip(7).take(3).collect();
                assert_eq!(cells, ["?", "≥ 4.0000", "≥ 4.0000"], "{costs}");
                let gap = "\nmissing - the agent `session 1` has no files";
                assert!(costs.contains(gap), "{costs}");
            }
            let read = marked(&world, epic, "costs", KEY);
            world
                .forge
                .state()
                .issues
                .get_mut(epic)
                .expect("epic")
                .comments
                .retain(|comment| read.iter().all(|one| one.id != comment.id));
            earlier_costs(&world, epic, &[root, row("a2", "s1", "own", 3), call]);
            // Again from its own comment: nothing it kept is lost.
            for _ in 0..2 {
                let printed = lines(record_session(&args));
                assert_eq!(printed, [format!("recorded {KEY} ≥ 9.00 {epic}")]);
                let costs = marked(&world, epic, "costs", KEY);
                let costs = &costs[0].body;
                let row = session_row(costs, KEY);
                let cells: Vec<&str> = row.split('\t').skip(7).take(3).collect();
                assert_eq!(cells, ["≥ 2.0000", "≥ 7.0000", "≥ 9.0000"], "{costs}");
                assert!(costs.contains("\nmissing "), "{costs}");
            }
        }
    }
}
