//! The drivers' transcripts `read` finds by a session's binding (#9219),
//! laid out on disk as Claude Code lays them.

#[cfg(test)]
pub(super) mod driver_transcript_tests {
    use super::super::{
        LOOP_ROW, NEW, NEXT, OLD, ReadArgs, World, body, costs, old_costs, on_each_forge,
        post_protocol_two, read, state_text,
    };
    use crate::implement_epic_commands::bindings::set_test_var;
    use larch_core::implement_epic::{
        bindings::{Binding, render_binding},
        forge::ForgeKind,
    };
    use serde_json::{Value, json};
    use std::{
        fmt::Write as _,
        fs,
        os::unix::fs::symlink,
        path::{Path, PathBuf},
    };

    /// A word of the operator's that no file of the audit may hold.
    pub const PRIVATE: &str = "marmalade";
    const TABLES: [&str; 6] = [
        "contexts.tsv",
        "compactions.tsv",
        "drivers.tsv",
        "messages.tsv",
        "loop-turns.tsv",
        "loop-requests.tsv",
    ];
    const BINDINGS: &str = ".local/state/larch/implement-epic/bindings";

    /// A transcript line of `kind` at `time` of the session's day.
    pub fn line(time: &str, kind: &str, rest: Value) -> Value {
        let mut entry = rest;
        entry["type"] = json!(kind);
        entry["timestamp"] = json!(format!("2026-01-02T{time}.000Z"));
        entry
    }

    /// A prompt, from `origin` when it isn't null.
    pub fn said(time: &str, origin: &Value, text: &str) -> Value {
        let message = json!({"role": "user", "content": text});
        line(time, "user", json!({"origin": origin, "message": message}))
    }

    fn operator(time: &str, text: &str) -> Value {
        said(time, &json!({"kind": "human"}), text)
    }

    fn handback(from: &str) -> Value {
        json!({"kind": "peer", "from": from, "handback": true})
    }

    fn notice(time: &str) -> Value {
        let kind = concat!("task", "-notification");
        said(time, &json!({"kind": kind}), "a task ended")
    }

    fn queued(time: &str, origin: &Value, text: &str) -> Value {
        let attachment = json!({"type": "queued_command", "origin": origin, "prompt": text});
        line(time, "attachment", json!({"attachment": attachment}))
    }

    /// A line of request `id`, whose context is `context` tokens.
    pub fn sent(time: &str, id: &str, context: u64, block: &Value) -> Value {
        let usage = json!({
            "input_tokens": 1,
            "output_tokens": 7,
            "cache_read_input_tokens": context - 31,
            "cache_creation_input_tokens": 30,
            "cache_creation": {"ephemeral_5m_input_tokens": 10, "ephemeral_1h_input_tokens": 20},
        });
        let message =
            json!({"id": id, "model": "claude-opus-5-6", "usage": usage, "content": [block]});
        line(time, "assistant", json!({"message": message}))
    }

    pub fn text(text: &str) -> Value {
        json!({"type": "text", "text": text})
    }

    pub fn call(id: &str, name: &str, input: &Value) -> Value {
        json!({"type": "tool_use", "id": id, "name": name, "input": input})
    }

    pub fn bash(id: &str, command: &str) -> Value {
        call(id, "Bash", &json!({"command": command}))
    }

    pub fn result(time: &str, id: &str, text: &str) -> Value {
        let block = json!({"type": "tool_result", "tool_use_id": id, "content": text});
        line(
            time,
            "user",
            json!({"message": {"role": "user", "content": [block]}}),
        )
    }

    pub fn compaction(time: &str) -> Value {
        let said = json!({"trigger": "auto", "preTokens": 206_195, "postTokens": 9_000});
        line(
            time,
            "system",
            json!({"subtype": "compact_boundary", "compactMetadata": said}),
        )
    }

    impl World {
        /// An epic with one costs comment whose loop driver's row priced the
        /// requests `req_l1` to `req_l2`, its binding, and no transcript yet.
        fn bound() -> Self {
            Self::bound_with(|costs| costs)
        }

        /// [`Self::bound`] with its costs comment changed.
        pub fn bound_with(change: impl Fn(String) -> String) -> Self {
            let world = Self::new(ForgeKind::GitHub, &body(&state_text()));
            world.post(
                "11",
                &format!("costs:{NEW}"),
                &change(costs(NEW, 1, LOOP_ROW)),
            );
            world.bind(NEW, &world.binding());
            world
        }

        fn home(&self) -> PathBuf {
            self.path().join("home")
        }

        pub fn loop_transcript(&self) -> PathBuf {
            self.home().join(".claude/projects/-app/feed.jsonl")
        }

        fn agent_transcript(&self) -> PathBuf {
            self.home()
                .join(".claude/projects/-app/feed/subagents/agent-aaaa.jsonl")
        }

        /// The binding `loop-start` writes for the session `NEW`.
        pub fn binding(&self) -> Binding {
            Binding {
                epic: self.epic().to_owned(),
                loop_dir: "/tmp/loops/app-1-9f3a".to_owned(),
                session: NEW.to_owned(),
                number: 1,
                transcript: self.loop_transcript().display().to_string(),
                transcript_id: "feed".to_owned(),
                loop_id: Some(NEW.to_owned()),
                launched: None,
                agents: vec!["aaaa".to_owned()],
            }
        }

        pub fn bind(&self, file: &str, binding: &Binding) {
            put(
                &self.home().join(BINDINGS).join(file),
                &render_binding(binding),
            );
        }

        /// The rows of the six tables, each led by its table's name.
        fn transcript_rows(&self) -> Vec<String> {
            TABLES.iter().flat_map(|name| self.rows(name)).collect()
        }

        /// The cells of `name`'s rows that start with `lead`, past the session.
        pub fn cells(&self, name: &str, lead: &str) -> Vec<String> {
            self.rows(name)
                .iter()
                .filter_map(|row| row.split_once('\t'))
                .map(|(_, row)| row.replace('\t', " "))
                .filter(|row| row.starts_with(lead))
                .collect()
        }

        /// The transcript faults, without their session.
        pub fn refusals(&self) -> Vec<String> {
            self.rows("faults.tsv")
                .iter()
                .filter_map(|row| row.split_once("\ttranscript\tyes\t"))
                .map(|(_, why)| why.to_owned())
                .collect()
        }
    }

    fn put(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("a parent")).expect("directory");
        fs::write(path, text).expect("write");
    }

    /// Write a transcript, its last line cut off as a running session leaves it.
    pub fn keep(path: &Path, lines: &[Value]) {
        let mut text = lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        text.push_str("\n{\"type\":\"assistant\",\"mess");
        put(path, &text);
    }

    /// The two requests the loop driver's row priced, after its launch prompt.
    pub fn plain_loop() -> Vec<Value> {
        vec![
            operator("03:04:00", "launch"),
            sent("03:04:05", "req_l1", 100, &text("one")),
            sent("04:00:59", "req_l2", 200, &text("two")),
        ]
    }

    /// Every file `read` wrote, the machine's own home left out.
    pub fn written(directory: &Path) -> Vec<(PathBuf, String)> {
        let mut files = Vec::new();
        for entry in fs::read_dir(directory).expect("directory").flatten() {
            let path = entry.path();
            if path.is_dir() {
                if entry.file_name() != "home" {
                    files.extend(written(&path));
                }
            } else {
                let text = fs::read_to_string(&path).expect("text");
                files.push((path, text));
            }
        }
        files
    }

    /// A conversation of the operator's: the priced interval of `NEW`, between
    /// what came before it and a later session of `epic`.
    fn whole_conversation(epic: &str) -> Vec<Value> {
        let start = |id: &str, number: u32, prompt: &str| {
            let input = json!({"description": format!("session {number}"), "prompt": prompt});
            call(id, "Agent", &input)
        };
        let mut twice = operator("03:32:00", PRIVATE);
        twice["uuid"] = json!("u1");
        vec![
            // The operator's conversation before the loop.
            operator("02:50:00", &format!("{PRIVATE} before")),
            sent("02:50:05", "req_l0", 5_000, &text("an earlier answer")),
            // The launch, and the interval the costs comment priced.
            operator("03:04:00", &format!("run it, {PRIVATE}")),
            line(
                "03:04:01",
                "attachment",
                json!({"attachment": {"type": "date", "content": "today"}}),
            ),
            sent("03:04:05", "req_l1", 40_000, &text("Starting.")),
            sent(
                "03:04:06",
                "req_l1",
                40_000,
                &bash("t1", "\"$L\" implement-epic loop-start --epic 1"),
            ),
            result("03:04:20", "t1", "started"),
            sent(
                "03:04:21",
                "req_l1",
                40_000,
                &start("t2", 1, "Read /tmp/loops/app-1-9f3a/brief.md."),
            ),
            result("03:04:30", "t2", "Async agent launched successfully."),
            sent(
                "03:04:31",
                "req_l1",
                40_000,
                &start("t3", 2, "Run the epic other/app#1."),
            ),
            result("03:21:00", "t3", "Async agent launched successfully."),
            compaction("03:30:00"),
            line(
                "03:30:01",
                "user",
                json!({"isCompactSummary": true, "message": {"content": "So far."}}),
            ),
            twice.clone(),
            twice,
            said("04:00:50", &handback("aaaa"), "session 1 ended"),
            sent(
                "04:00:59",
                "req_l2",
                50_000,
                &bash("t4", "larch implement-epic loop-end"),
            ),
            // A later session's requests, in the same conversation.
            operator("04:10:00", &format!("again, {PRIVATE}")),
            sent(
                "04:10:05",
                "req_l3",
                60_000,
                &start("t5", 2, &format!("Epic {epic}.")),
            ),
        ]
    }

    #[test]
    fn both_drivers_transcripts_read_as_their_golden_file_on_each_forge() {
        let golden = include_str!("../../fixtures/transcripts.golden.txt");
        on_each_forge(&body(&state_text()), |world| {
            post_protocol_two(world);
            world.bind(NEW, &world.binding());
            keep(&world.loop_transcript(), &whole_conversation(world.epic()));
            keep(
                &world.agent_transcript(),
                &[
                    said("03:05:00", &Value::Null, "Read the brief."),
                    sent(
                        "03:05:05",
                        "req_1",
                        30_000,
                        &bash("s1", "larch implement-epic checkpoint --run r"),
                    ),
                    result("03:20:00", "s1", "checkpoint printed"),
                    said("03:40:00", &handback("bbbb"), "s1 merged"),
                    sent("03:59:00", "req/2", 210_000, &text("Done.")),
                ],
            );
            let lines = world.read();
            let mut got = String::new();
            for line in &lines {
                if line.starts_with("bindings") || line.starts_with("transcripts") {
                    writeln!(got, "{line}").expect("write to a string");
                }
            }
            for name in TABLES {
                write!(got, "== {name}\n{}", world.file(name)).expect("write to a string");
            }
            assert_eq!(got, golden, "{got}");
            assert_eq!(world.refusals(), Vec::<String>::new());
            // No word of the operator's, or path of theirs, is in any file.
            for (path, text) in written(&world.path()) {
                for word in [PRIVATE, "feed.jsonl", "/tmp/loops"] {
                    assert!(!text.contains(word), "{} holds {word}", path.display());
                }
            }
            assert_eq!(world.forge.state().calls, Vec::<String>::new());
        });
    }

    #[test]
    fn a_session_whose_binding_does_not_answer_has_rows_of_dashes() {
        let world = World::new(ForgeKind::GitHub, &body(&state_text()));
        post_protocol_two(&world);
        world.post("31", &format!("costs:{OLD}"), &old_costs(OLD));
        keep(&world.loop_transcript(), &plain_loop());
        keep(&world.agent_transcript(), &plain_loop());
        // NEW has none, NEXT's is another epic's, and OLD's another session's.
        world.bind(
            NEXT,
            &Binding {
                epic: "acme/app#2".to_owned(),
                session: NEXT.to_owned(),
                ..world.binding()
            },
        );
        world.bind(OLD, &world.binding());
        let lines = world.read();
        assert!(lines.contains(&"bindings 0 of 3".to_owned()), "{lines:?}");
        assert!(
            lines.contains(&"transcripts 0 of 0".to_owned()),
            "{lines:?}"
        );
        for name in TABLES {
            let rows = world.rows(name);
            for session in [OLD, NEW, NEXT] {
                assert!(
                    rows.iter().any(|row| row.starts_with(session)),
                    "{name}: {rows:?}"
                );
            }
            if name != "drivers.tsv" {
                for row in &rows {
                    let known = row
                        .split('\t')
                        .skip(1)
                        .any(|cell| !matches!(cell, "-" | "loop" | "session"));
                    assert!(!known, "{name}: {row}");
                }
            }
        }
        assert_eq!(world.cells("drivers.tsv", "loop no").len(), 3);
        assert_eq!(world.refusals(), Vec::<String>::new());
    }

    #[test]
    fn a_malformed_binding_is_a_fault_that_quotes_nothing() {
        let world = World::bound();
        let path = world.home().join(BINDINGS).join(NEW);
        put(&path, &format!("{}\n", world.loop_transcript().display()));
        keep(&world.loop_transcript(), &plain_loop());
        let lines = world.read();
        assert!(lines.contains(&"bindings 0 of 1".to_owned()), "{lines:?}");
        assert_eq!(
            world.refusals(),
            ["the session's binding is unreadable or malformed"]
        );
    }

    #[test]
    fn a_transcript_the_path_rules_refuse_is_never_read() {
        type Lay = fn(&World, &mut Binding);
        let cases: [(Lay, &str); 6] = [
            (
                |world, _| {
                    let real = world.home().join(".claude/projects/-app/real.jsonl");
                    fs::rename(world.loop_transcript(), &real).expect("rename");
                    symlink(&real, world.loop_transcript()).expect("symlink");
                },
                "is a symbolic link; a transcript must be a regular file",
            ),
            (
                |world, binding| {
                    let outside = world.home().join("elsewhere/feed.jsonl");
                    keep(&outside, &plain_loop());
                    binding.transcript = outside.display().to_string();
                },
                "lies outside the transcript root",
            ),
            (
                |world, binding| {
                    let outside = world.home().join("elsewhere/feed.jsonl");
                    keep(&outside, &plain_loop());
                    let around = ".claude/projects/-app/../../../elsewhere/feed.jsonl";
                    binding.transcript = world.home().join(around).display().to_string();
                },
                "lies outside the transcript root",
            ),
            (
                |world, binding| {
                    let outside = world.home().join("elsewhere");
                    keep(&outside.join("feed.jsonl"), &plain_loop());
                    let linked = world.home().join(".claude/projects/-linked");
                    symlink(&outside, &linked).expect("symlink");
                    binding.transcript = linked.join("feed.jsonl").display().to_string();
                },
                "lies outside the transcript root",
            ),
            (
                // A path that finds the file from the audit's own directory.
                |world, binding| {
                    let up: PathBuf = std::env::current_dir()
                        .expect("a directory")
                        .components()
                        .skip(1)
                        .map(|_| "..")
                        .collect();
                    let transcript = world.loop_transcript();
                    let relative = up.join(transcript.strip_prefix("/").expect("absolute"));
                    assert!(relative.is_file());
                    binding.transcript = relative.display().to_string();
                },
                "is not an absolute path",
            ),
            (
                |_, binding| binding.transcript_id = "other".to_owned(),
                "is not named <transcript_id>.jsonl, by the binding's transcript_id",
            ),
        ];
        for (lay, why) in cases {
            let world = World::bound();
            keep(&world.loop_transcript(), &plain_loop());
            keep(&world.agent_transcript(), &plain_loop());
            let mut binding = world.binding();
            lay(&world, &mut binding);
            world.bind(NEW, &binding);
            let lines = world.read();
            assert!(lines.contains(&"bindings 1 of 1".to_owned()), "{lines:?}");
            assert!(lines.contains(&"transcripts 0 of 2".to_owned()), "{why}");
            assert_eq!(
                world.refusals(),
                [format!("the loop driver's transcript {why}")]
            );
            assert!(
                world
                    .transcript_rows()
                    .iter()
                    .all(|row| !row.contains("yes")),
                "{why}"
            );
        }
    }

    #[test]
    fn the_session_agents_transcript_has_the_same_rules_and_must_be_bound() {
        let world = World::bound();
        keep(&world.loop_transcript(), &plain_loop());
        let real = world.home().join("agent-aaaa.jsonl");
        keep(&real, &plain_loop());
        fs::create_dir_all(world.agent_transcript().parent().expect("parent")).expect("directory");
        symlink(&real, world.agent_transcript()).expect("symlink");
        let lines = world.read();
        assert!(
            lines.contains(&"transcripts 1 of 2".to_owned()),
            "{lines:?}"
        );
        assert_eq!(
            world.refusals(),
            [
                "the session agent's transcript is a symbolic link; a transcript must be a regular file"
            ]
        );
        assert_eq!(world.cells("drivers.tsv", "loop"), ["loop yes 100 - - -"]);

        // An agent the binding doesn't list is not looked for.
        let world = World::bound();
        keep(&world.loop_transcript(), &plain_loop());
        keep(&world.agent_transcript(), &plain_loop());
        world.bind(
            NEW,
            &Binding {
                agents: vec!["bbbb".to_owned()],
                ..world.binding()
            },
        );
        let lines = world.read();
        assert!(
            lines.contains(&"transcripts 1 of 1".to_owned()),
            "{lines:?}"
        );
        assert_eq!(world.refusals(), Vec::<String>::new());
    }

    #[test]
    fn the_root_and_the_bindings_follow_the_environment() {
        // `CLAUDE_CONFIG_DIR` moves the root, and leaves the default one outside.
        for (moved, read) in [(false, "transcripts 0 of 2"), (true, "transcripts 1 of 2")] {
            let world = World::bound();
            let config = world.home().join("config");
            fs::create_dir_all(config.join("projects/-app")).expect("root");
            set_test_var("CLAUDE_CONFIG_DIR", &config.display().to_string());
            let mut binding = world.binding();
            if moved {
                let transcript = config.join("projects/-app/feed.jsonl");
                binding.transcript = transcript.display().to_string();
            }
            keep(Path::new(&binding.transcript), &plain_loop());
            world.bind(NEW, &binding);
            let lines = world.read();
            assert!(lines.contains(&read.to_owned()), "{lines:?}");
            assert_eq!(world.refusals().is_empty(), moved);
        }
        // A relative `XDG_STATE_HOME` is as good as none; an absolute one is used.
        for (state, bound) in [
            ("state", "bindings 1 of 1"),
            ("/nowhere", "bindings 0 of 1"),
        ] {
            let world = World::bound();
            set_test_var("XDG_STATE_HOME", state);
            let lines = world.read();
            assert!(lines.contains(&bound.to_owned()), "{state}: {lines:?}");
        }
    }

    #[test]
    fn an_empty_transcript_and_a_missing_root_read_as_no_transcript() {
        for is_empty in [false, true] {
            let world = World::bound();
            if is_empty {
                put(&world.loop_transcript(), "");
                put(&world.agent_transcript(), "");
            }
            let lines = world.read();
            assert!(lines.contains(&"bindings 1 of 1".to_owned()), "{lines:?}");
            assert!(
                lines.contains(&"transcripts 0 of 2".to_owned()),
                "{lines:?}"
            );
            assert_eq!(world.refusals(), Vec::<String>::new());
            assert_eq!(
                world.cells("drivers.tsv", ""),
                [
                    "loop no - - - -",
                    // The cost row's opening, and the drain it recorded.
                    "session no 30000 2026-01-02T03:55:00Z 210000 recorded",
                ]
            );
        }
    }

    #[test]
    fn a_request_replayed_after_the_launch_prompt_is_not_the_intervals() {
        // With no compaction, no line closes the earlier request before its replay.
        for between in [vec![compaction("02:55:00")], vec![]] {
            let world = World::bound();
            let mut lines = vec![
                operator("02:50:00", "before"),
                sent("02:50:05", "req_l0", 5_000, &text("earlier")),
            ];
            lines.extend(between);
            lines.extend([
                operator("03:04:00", "launch"),
                sent("03:04:01", "req_l0", 5_000, &text("earlier")),
            ]);
            lines.extend(plain_loop().split_off(1));
            keep(&world.loop_transcript(), &lines);
            world.read();
            assert_eq!(
                world.cells("contexts.tsv", "loop"),
                [
                    "loop 1 2026-01-02T03:04:00Z 2026-01-02T03:04:05Z first checkpoint 6 0 0 3 0 0 0",
                    "loop 2 2026-01-02T04:00:59Z 2026-01-02T04:00:59Z end 0 0 0 3 0 0 0",
                ]
            );
            assert_eq!(world.cells("compactions.tsv", "loop"), Vec::<String>::new());
            assert_eq!(world.rows("loop-requests.tsv").len(), 2);
        }
    }

    #[test]
    fn a_request_that_runs_on_past_the_launch_prompt_does_not_hide_it() {
        let world = World::bound();
        let mut lines = vec![
            sent("03:03:00", "req_l0", 5_000, &text("earlier")),
            operator("03:04:00", "launch"),
            sent("03:04:01", "req_l0", 5_000, &text("more")),
        ];
        lines.extend(plain_loop().split_off(1));
        keep(&world.loop_transcript(), &lines);
        world.read();
        assert_eq!(
            world.cells("contexts.tsv", "loop 1"),
            ["loop 1 2026-01-02T03:04:00Z 2026-01-02T03:04:05Z first checkpoint 6 0 0 7 0 0 0"]
        );
    }

    #[test]
    fn a_replay_past_the_first_checkpoint_splits_no_span() {
        let first = bash("t1", "larch implement-epic loop-start");
        let second = bash("t2", "larch implement-epic loop-hold");
        let world = World::bound();
        keep(
            &world.loop_transcript(),
            &[
                operator("03:04:00", "launch"),
                sent("03:04:05", "req_l1", 100, &first),
                sent("03:04:10", "req_m", 100, &second),
                // The first checkpoint was at 03:20:00.
                sent("03:25:00", "req_l1", 100, &first),
                sent("03:25:01", "req_m", 100, &second),
                compaction("03:30:00"),
                sent("03:31:00", "req_m", 100, &second),
                sent("04:00:59", "req_l2", 200, &text("two")),
            ],
        );
        world.read();
        let calls = 2 * json!({"command": "larch implement-epic loop-hold"})
            .to_string()
            .len()
            + 1;
        assert_eq!(
            world.cells("contexts.tsv", "loop"),
            [
                format!(
                    "loop 1 2026-01-02T03:04:00Z 2026-01-02T03:04:10Z compaction 6 0 0 0 {calls} 0 0"
                ),
                "loop 2 2026-01-02T03:30:00Z 2026-01-02T04:00:59Z end 0 0 0 3 0 0 0".to_owned(),
            ]
        );
        assert_eq!(world.rows("loop-requests.tsv").len(), 3);
    }

    #[test]
    fn equal_text_twice_in_a_response_counts_twice() {
        let said = |time: &str, uuid: &str, block: &Value| {
            let mut line = sent(time, "req_l2", 200, block);
            line["uuid"] = json!(uuid);
            line
        };
        let mut empty = said("04:00:59", "u3", &text(""));
        empty["message"]["content"] = json!([]);
        let world = World::bound();
        keep(
            &world.loop_transcript(),
            &[
                operator("03:04:00", "launch"),
                sent("03:04:05", "req_l1", 100, &text("one")),
                said("04:00:50", "u1", &text("two")),
                said("04:00:55", "u2", &text("two")),
                empty,
            ],
        );
        world.read();
        assert_eq!(
            world.cells("contexts.tsv", "loop 2"),
            ["loop 2 2026-01-02T04:00:50Z 2026-01-02T04:00:59Z end 0 0 0 6 0 0 0"]
        );
        assert_eq!(world.rows("loop-requests.tsv").len(), 2);
    }

    #[test]
    fn a_human_message_with_no_text_is_an_operator_message() {
        let image = json!({"type": "image", "source": {"type": "base64", "data": "AAAA"}});
        let human = json!({"kind": "human"});
        let message = json!({"role": "user", "content": [image]});
        let world = World::bound();
        keep(
            &world.loop_transcript(),
            &[
                operator("03:04:00", "launch"),
                sent("03:04:05", "req_l1", 100, &bash("t1", "ls")),
                result("03:04:06", "t1", ""),
                line(
                    "03:05:00",
                    "user",
                    json!({"origin": human, "message": message}),
                ),
                sent("04:00:59", "req_l2", 200, &text("two")),
            ],
        );
        world.read();
        assert_eq!(
            world.cells("messages.tsv", ""),
            [
                "2026-01-02T03:04:00Z operator -",
                "2026-01-02T03:05:00Z operator -",
            ]
        );
        assert_eq!(
            world.cells("loop-turns.tsv", "2"),
            ["2 2026-01-02T03:05:00Z operator - operator@2026-01-02T03:05:00Z"]
        );
    }

    #[test]
    fn a_session_agent_counts_only_when_its_prompt_names_the_whole_epic() {
        let world = World::bound();
        let mut lines = plain_loop();
        for (number, prompt) in [
            "Run other-acme/app#1.",
            "Run my.acme/app#1.",
            "Run my_acme/app#1.",
            "Run group/acme/app#1.",
            "Run acme/app#12.",
            "Run acme/app#1.",
            "Run (acme/app#1).",
        ]
        .iter()
        .zip(1..)
        .map(|(prompt, number)| (number, prompt))
        {
            let input = json!({"description": format!("session {number}"), "prompt": prompt});
            let id = format!("t{number}");
            lines.push(sent("04:10:00", &id, 100, &call(&id, "Agent", &input)));
        }
        keep(&world.loop_transcript(), &lines);
        world.read();
        assert_eq!(
            world.cells("messages.tsv", "2026-01-02T04:10:00Z"),
            [
                "2026-01-02T04:10:00Z session 6",
                "2026-01-02T04:10:00Z session 7",
            ]
        );
    }

    #[test]
    fn an_interval_the_row_does_not_name_is_empty() {
        let ids = "req_l1\treq_l2";
        for (row_ids, times) in [
            ("-\treq_l2", None),
            ("req_l1\t-", None),
            ("req_l1\treq_gone", None),
            ("req_gone\treq_l2", None),
            ("req_l2\treq_l1", None),
            // The first request before the row's `first`, the last after `last`.
            (ids, Some(("2026-01-02T03:04:05Z", "2026-01-02T03:04:06Z"))),
            (ids, Some(("2026-01-02T04:01:00Z", "2026-01-02T04:00:58Z"))),
        ] {
            let world = World::bound_with(|costs| {
                let costs = costs.replacen(ids, row_ids, 1);
                match times {
                    Some((time, other)) => costs.replacen(time, other, 1),
                    None => costs,
                }
            });
            keep(&world.loop_transcript(), &plain_loop());
            keep(&world.agent_transcript(), &plain_loop());
            world.read();
            let known: Vec<String> = ["contexts.tsv", "compactions.tsv"]
                .iter()
                .flat_map(|name| world.cells(name, "loop"))
                .chain(world.cells("loop-turns.tsv", ""))
                .chain(world.cells("loop-requests.tsv", ""))
                .collect();
            assert_eq!(
                known,
                [
                    "loop - - - - - - - - - - -",
                    "loop - - - -",
                    "- - - - -",
                    "- - - - - - - -",
                ],
                "{row_ids} {times:?}"
            );
            // The session agent's figures are still read.
            assert_eq!(
                world.cells("drivers.tsv", ""),
                [
                    "loop yes - - - -",
                    "session yes 100 2026-01-02T03:55:00Z 210000 recorded",
                ]
            );
            assert_eq!(world.cells("contexts.tsv", "session").len(), 2);
        }
    }

    #[test]
    fn windows_of_the_same_second_are_told_apart_by_the_ids() {
        let world = World::bound();
        keep(
            &world.loop_transcript(),
            &[
                operator("03:04:05", "other"),
                sent("03:04:05", "req_a1", 1_000, &text("a")),
                sent("03:04:05", "req_a2", 2_000, &text("a")),
                operator("03:04:05", "launch"),
                sent("03:04:05", "req_l1", 3_000, &text("b")),
                sent("03:04:05", "req_l2", 4_000, &text("b")),
            ],
        );
        world.read();
        assert_eq!(
            world.cells("loop-requests.tsv", ""),
            [
                "2 2026-01-02T03:04:05Z claude-opus-5-6 1 7 2969 10 20",
                "2 2026-01-02T03:04:05Z claude-opus-5-6 1 7 3969 10 20",
            ]
        );
    }

    /// The session agent's transcript whose checkpoints printed `results`.
    fn checkpoints(results: &[Option<&str>]) -> Vec<Value> {
        let mut lines = vec![
            said("03:05:00", &Value::Null, "go"),
            sent("03:05:05", "r1", 100, &text("Reading.")),
        ];
        for (at, printed) in results.iter().enumerate() {
            let id = format!("c{at}");
            let command = "larch implement-epic checkpoint --run r";
            lines.push(sent("03:19:00", &id, 100, &bash(&id, command)));
            lines.extend(printed.map(|printed| result("03:20:00", &id, printed)));
        }
        lines
    }

    #[test]
    fn the_drain_is_the_first_that_tells() {
        let ok = "checkpoint 2026-01-02T03:20:00Z acme/app#1\ndriver 90000 ok";
        let over = "checkpoint 2026-01-02T03:20:00Z acme/app#1\ndriver 205000 over";
        let others = "checkpoint 2026-01-02T03:20:00Z acme/app#12\ndriver 205000 over";
        let from_checkpoint = "2026-01-02T03:50:00Z 210000 checkpoint";
        let recorded = |costs: String| costs;
        let unrecorded = |costs: String| {
            let drain = format!("{NEW}.1\t2026-01-02T03:55:00Z\t210000\n");
            assert!(costs.contains(&drain));
            costs.replace(&drain, "")
        };
        let read = |costs: &dyn Fn(String) -> String, limit: &str, results: &[Option<&str>]| {
            let world = World::bound_with(costs);
            set_test_var("LARCH_IMPLEMENT_EPIC_DRIVER_CONTEXT", limit);
            keep(&world.agent_transcript(), &checkpoints(results));
            world.read();
            let rows = world.cells("drivers.tsv", "session");
            rows[0]
                .strip_prefix("session yes 100 ")
                .unwrap_or_else(|| panic!("{limit} {results:?}: {rows:?}"))
                .to_owned()
        };
        assert_eq!(
            read(&recorded, "", &[Some(over)]),
            "2026-01-02T03:55:00Z 210000 recorded"
        );
        for (limit, results, drained) in [
            (
                "",
                &[Some(ok), Some(over)][..],
                "2026-01-02T03:20:00Z 205000 transcript",
            ),
            ("", &[Some(ok), Some(ok)], "none - -"),
            // A call with no result, or another epic's, tells nothing.
            ("", &[Some(ok), None], from_checkpoint),
            ("", &[Some(others)], from_checkpoint),
            ("", &[], from_checkpoint),
            ("210000", &[], from_checkpoint),
            ("210001", &[], "- - -"),
            ("90000", &[], "2026-01-02T03:20:00Z 90000 checkpoint"),
        ] {
            assert_eq!(
                read(&unrecorded, limit, results),
                drained,
                "{limit} {results:?}"
            );
        }

        let world = World::bound();
        set_test_var("LARCH_IMPLEMENT_EPIC_DRIVER_CONTEXT", "x");
        let refused = read_error(&world);
        assert!(
            refused.contains("LARCH_IMPLEMENT_EPIC_DRIVER_CONTEXT must be a positive integer"),
            "{refused}"
        );
    }

    /// Why `read` refuses, having written nothing.
    fn read_error(world: &World) -> String {
        let refused = read(&ReadArgs { run: world.path() }).expect_err("refused");
        assert!(!world.path().join("drivers.tsv").exists());
        refused
    }

    #[test]
    fn each_source_lands_in_its_column() {
        let world = World::bound();
        let of = |count: usize| "x".repeat(count);
        let attached =
            |attachment: Value| line("03:06:00", "attachment", json!({"attachment": attachment}));
        let reminder = json!({"type": "critical_system_reminder", "content": "note"});
        let peer = json!({"kind": "peer", "from": "bbbb"});
        let time = "03:06:00";
        keep(
            &world.agent_transcript(),
            &[
                // Its starter's prompt has no origin.
                said(time, &Value::Null, &of(1)),
                said(time, &peer, &of(20)),
                said(time, &json!({"kind": "coordinator"}), &of(300)),
                queued(time, &peer, &of(4_000)),
                operator(time, &of(2)),
                queued(time, &json!({"kind": "human"}), &of(30)),
                said(time, &handback("bbbb"), &of(3)),
                queued(time, &handback("bbbb"), &of(40)),
                sent(time, "r1", 100, &text(&of(5))),
                sent(
                    time,
                    "r1",
                    100,
                    &json!({"type": "thinking", "thinking": "unseen"}),
                ),
                sent(time, "r1", 100, &call("a1", "Agent", &json!({"p": 1}))),
                sent(time, "r1", 100, &call("a2", "Task", &json!({"p": 2}))),
                sent(time, "r1", 100, &call("a3", "Read", &json!({"p": 3}))),
                // An acknowledgement is a result, an agent's answer a hand-back.
                result(time, "a1", "Async agent launched"),
                result(time, "a2", &of(500)),
                result(time, "a3", &of(6)),
                notice(time),
                line(
                    time,
                    "user",
                    json!({"isCompactSummary": true, "message": {"content": of(100)}}),
                ),
                attached(reminder.clone()),
                attached(json!({"type": "prompt_snapshot", "content": of(9)})),
                attached(json!({"type": "deferred_tools_record", "content": of(9)})),
            ],
        );
        world.read();
        let harness = "a task ended".len() + 100 + reminder.to_string().len();
        let calls = 3 * "{\"p\":1}".len();
        let results = "Async agent launched".len() + 6;
        assert_eq!(
            world.cells("contexts.tsv", "session"),
            [format!(
                "session 1 2026-01-02T03:06:00Z 2026-01-02T03:06:00Z end 32 4321 543 5 {calls} {results} {harness}"
            )]
        );
    }

    #[test]
    fn a_turn_is_named_by_what_began_it_and_by_what_it_did() {
        let world = World::bound();
        let ask = |id: &str| call(id, "AskUserQuestion", &json!({"questions": []}));
        let send = call("m1", "SendMessage", &json!({"to": "aaaa"}));
        let quoted = "gh issue comment --body \"ran; larch implement-epic loop-answer\"";
        let answers = "larch implement-epic loop-hold && larch implement-epic loop-answer --run r";
        let peer = json!({"kind": "peer", "from": "cccc"});
        keep(
            &world.loop_transcript(),
            &[
                // No input came before the first.
                sent("03:04:05", "req_l1", 100, &text("one")),
                operator("03:10:00", "hello"),
                queued("03:10:01", &handback("aaaa"), "session 1 ended"),
                sent("03:10:05", "r2", 100, &bash("b1", quoted)),
                // The result of its own call begins no turn.
                result("03:10:06", "b1", "posted"),
                sent("03:10:07", "r3", 100, &ask("q1")),
                result("03:11:00", "q1", "yes"),
                sent("03:11:05", "r4", 100, &bash("b2", answers)),
                sent("03:11:06", "r4", 100, &send),
                notice("03:12:00"),
                sent("03:12:05", "r5", 100, &text("noted")),
                said("03:13:00", &peer, "a note"),
                sent("03:13:05", "r6", 100, &text("read")),
                said("03:14:00", &handback("aaaa"), "session 1 ended"),
                sent("04:00:59", "req_l2", 100, &text("two")),
            ],
        );
        world.read();
        assert_eq!(
            world.cells("loop-turns.tsv", ""),
            [
                "1 2026-01-02T03:04:05Z other - -",
                "2 2026-01-02T03:10:00Z operator ask operator@2026-01-02T03:10:00Z",
                "3 2026-01-02T03:11:00Z answer answer,hold,relay answer@2026-01-02T03:11:00Z",
                "4 2026-01-02T03:12:00Z notice - -",
                "5 2026-01-02T03:13:00Z relay - -",
                "6 2026-01-02T03:14:00Z checkpoint - -",
            ]
        );
        let turns: Vec<String> = world
            .cells("loop-requests.tsv", "")
            .iter()
            .map(|row| row[..1].to_owned())
            .collect();
        assert_eq!(turns, ["1", "2", "2", "3", "4", "5", "6"]);
    }

    #[test]
    fn a_session_agent_that_ran_in_the_foreground_hands_back_with_its_result() {
        let input = json!({"description": "session 1", "prompt": "Run acme/app#1."});
        let answer = |status: &str, is_error: bool, text: &str| {
            let mut entry = result("03:50:00", "t1", text);
            entry["toolUseResult"] = json!({"status": status, "agentId": "aaaa"});
            entry["message"]["content"][0]["is_error"] = json!(is_error);
            entry
        };
        let launch = "1 2026-01-02T03:04:00Z operator - operator@2026-01-02T03:04:00Z";
        let whole = "1 2026-01-02T03:04:00Z operator end operator@2026-01-02T03:04:00Z";
        let ended = "2 2026-01-02T03:50:00Z checkpoint end -";
        for (answered, turns) in [
            (
                answer("completed", false, "session 1 ended"),
                &[launch, ended][..],
            ),
            // An acknowledgement and a failed call hand nothing back.
            (answer("async_launched", false, "Launched."), &[whole]),
            (answer("", true, "The call was rejected."), &[whole]),
        ] {
            let world = World::bound();
            keep(
                &world.loop_transcript(),
                &[
                    operator("03:04:00", "launch"),
                    sent("03:04:05", "req_l1", 100, &call("t1", "Agent", &input)),
                    answered,
                    sent(
                        "04:00:59",
                        "req_l2",
                        200,
                        &bash("t2", "larch implement-epic loop-end"),
                    ),
                ],
            );
            world.read();
            assert_eq!(world.cells("loop-turns.tsv", ""), turns);
        }
    }
}
