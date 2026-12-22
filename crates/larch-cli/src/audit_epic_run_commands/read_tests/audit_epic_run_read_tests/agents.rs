//! The owners' and skill-step agents' transcripts `read` finds beside the
//! loop driver's (#9220).

#[cfg(test)]
mod agent_transcript_tests {
    use super::super::{LOOP_ROW, NEW, OLD, body, costs, old_costs, state_text};
    use super::super::{
        World,
        drivers::driver_transcript_tests::{
            PRIVATE, bash, call, compaction, keep, line, plain_loop, result, said, sent, text,
            written,
        },
        on_each_forge,
    };
    use larch_core::implement_epic::bindings::Binding;
    use serde_json::{Value, json};
    use std::{fmt::Write as _, fs};

    const TABLES: [&str; 4] = [
        "owner-contexts.tsv",
        "owner-gaps.tsv",
        "skill-handoffs.tsv",
        "notices.tsv",
    ];
    /// Each agent's id, item and role.
    const AGENTS: [(&str, &str, &str); 3] = [
        ("own1", "s1", "own"),
        ("own2", "s2", "own"),
        ("skill1", "s3", "skill"),
    ];

    /// The costs of `NEW` with a row for each of `agents`.
    fn costs_with(agents: &[(&str, &str, &str)]) -> String {
        let costs = costs(NEW, 1, LOOP_ROW);
        let session = costs
            .lines()
            .find(|line| line.contains("\taaaa\t1\tsession\t"))
            .expect("the session's row");
        let mut rows = session.to_owned();
        for (id, item, role) in agents {
            let row = session
                .replace("\taaaa\t1\tsession\t", &format!("\t{id}\t{item}\t{role}\t"))
                .replace("the session", &format!("{item} {role}"));
            write!(rows, "\n{row}").expect("write to a string");
        }
        costs.replace(session, &rows)
    }

    impl World {
        /// Post `NEW`'s costs with a row for each of `agents`, bind them, and
        /// lay the loop driver's transcript.
        fn bind_agents(&self, agents: &[(&str, &str, &str)]) {
            self.post("11", &format!("costs:{NEW}"), &costs_with(agents));
            let ids = agents.iter().map(|(id, ..)| (*id).to_owned());
            let binding = Binding {
                agents: ids.collect(),
                ..self.binding()
            };
            self.bind(NEW, &binding);
            keep(&self.loop_transcript(), &plain_loop());
        }

        fn lay(&self, agent: &str, lines: &[Value]) {
            let directory = self.loop_transcript().with_extension("");
            keep(
                &directory.join(format!("subagents/agent-{agent}.jsonl")),
                lines,
            );
        }

        /// `read`'s two lines that count agents.
        fn counted(&self) -> Vec<String> {
            let mut lines = self.read();
            lines.retain(|line| line.starts_with("owners") || line.starts_with("skill-agents"));
            lines
        }
    }

    /// `entry` at `time`, to any precision.
    fn at(time: &str, mut entry: Value) -> Value {
        entry["timestamp"] = json!(format!("2026-01-02T{time}Z"));
        entry
    }

    /// A request that wrote `written` tokens and read `read`.
    fn wrote(time: &str, id: &str, written: u64, read: u64) -> Value {
        let mut entry = sent(time, id, 100, &text("again"));
        entry["message"]["usage"] = json!({
            "input_tokens": 0,
            "output_tokens": 1,
            "cache_read_input_tokens": read,
            "cache_creation_input_tokens": written,
        });
        entry
    }

    fn file(id: &str, path: &str) -> Value {
        call(id, "Read", &json!({"file_path": path}))
    }

    const NOTICE: &str = concat!("task", "-notification");
    const WAITS: &str = "is waiting on its own background work";

    /// A notification of the agent `task`, whose result names another task.
    fn notification(task: &str, agent: &str, what: &str) -> String {
        format!(
            "{PRIVATE}\n<{NOTICE}>\n{task}<status>completed</status>\n\
             <summary>Agent \"{agent}\" {what}</summary>\n\
             <result>{PRIVATE}<task-id>quoted</task-id></result>\n</{NOTICE}>"
        )
    }

    fn notified(time: &str, text: &str) -> Value {
        said(time, &json!({"kind": NOTICE}), text)
    }

    /// A notice that the agent `task` waits.
    fn waits(time: &str, task: &str, agent: &str) -> Value {
        notified(time, &notification(task, agent, WAITS))
    }

    /// What Claude Code writes in an agent's place.
    fn synthetic(time: &str, block: &Value) -> Value {
        let message = json!({
            "id": "x", "model": "<synthetic>", "usage": {}, "content": [block],
        });
        line(time, "assistant", json!({"message": message}))
    }

    fn handback(time: &str, message: &str) -> Value {
        let input = json!({"message": message});
        sent(time, "h", 100, &call("h", "SubagentHandback", &input))
    }

    fn first_owner() -> Vec<Value> {
        vec![
            said("03:06:00", &Value::Null, PRIVATE),
            sent(
                "03:06:05",
                "r1",
                30_000,
                &bash("a1", "/x/larch.sh implement-epic log --text marmalade"),
            ),
            result("03:06:06", "a1", "logged"),
            sent(
                "03:06:07",
                "r2",
                30_000,
                &bash("a2", "bash /x/check.sh lint"),
            ),
            result("03:06:08", "a2", "linted"),
            sent(
                "03:06:09",
                "r3",
                30_000,
                &bash("a3", "git commit -m 'marmalade; larch.sh pr create'"),
            ),
            result("03:06:10", "a3", "done"),
            sent(
                "03:06:11",
                "r4",
                30_000,
                &file("a4", "/marmalade/findings-1.md"),
            ),
            result("03:06:12", "a4", PRIVATE),
            compaction("03:06:13"),
            sent(
                "03:06:14",
                "r5",
                30_000,
                &file("a5", "/marmalade/findings-23.md"),
            ),
            result("03:06:15", "a5", "fixed"),
            sent(
                "03:06:16",
                "r6",
                30_000,
                &call("a6", "Grep", &json!({"pattern": PRIVATE})),
            ),
            result("03:06:17", "a6", "a match"),
            sent("03:06:18", "r7", 30_000, &text(PRIVATE)),
        ]
    }

    fn second_owner() -> Vec<Value> {
        vec![
            sent(
                "03:10:00",
                "r1",
                60_000,
                &bash("a1", "larch implement-epic wait"),
            ),
            // Exactly 300 seconds is no gap; any time past it is.
            sent(
                "03:15:00",
                "r2",
                60_000,
                &bash("a2", "cd /x && ./ci.sh wait"),
            ),
            at(
                "03:20:00.0008",
                sent("", "r3", 60_000, &file("a3", "/x/b2.log")),
            ),
            wrote("03:20:01", "r4", 25_000, 29_999),
            wrote("03:20:02", "r5", 19_999, 0),
            wrote("03:20:03", "r6", 25_000, 10_000),
        ]
    }

    fn skill_agent() -> Vec<Value> {
        vec![
            waits("03:30:00", "<task-id>kid1</task-id>", "s3 lane 1"),
            waits("03:31:00", "<task-id>kid2</task-id>", "s3 lane 2"),
            waits("03:32:00", "", "s3 lane 3"),
            waits("03:33:00", "<task-id>gone</task-id>", "s3 lane 4"),
            handback(
                "03:40:00",
                "marmalade\nfinished: no\nwaiting: acme/widgets#12, none\nwaiting for: CI on #13",
            ),
            sent("03:41:00", "z", 100, &text("finished: yes")),
        ]
    }

    fn in_background(id: &str, command: &str) -> Value {
        let input = json!({"command": command, "run_in_background": true});
        call(id, "Bash", &input)
    }

    fn lay_children(world: &World) {
        world.lay(
            "kid1",
            &[
                sent(
                    "03:20:00",
                    "r1",
                    100,
                    &in_background("a1", "larch bgjob wait"),
                ),
                sent("03:21:00", "r2", 100, &bash("a2", "git status")),
                at(
                    "03:30:00.000000001",
                    sent("", "r3", 100, &in_background("a3", "make")),
                ),
            ],
        );
        let mut moved = result("03:30:59", "a2", "Command was moved to the background");
        moved["toolUseResult"] = json!({"backgroundTaskId": "b1"});
        world.lay(
            "kid2",
            &[
                sent("03:20:00", "r1", 100, &bash("a2", "/x/test.sh all")),
                sent("03:20:30", "r2", 100, &in_background("a1", "make")),
                moved,
            ],
        );
    }

    #[test]
    fn agents_transcripts_read_as_their_golden_file_on_each_forge() {
        let golden = include_str!("../../fixtures/agent-transcripts.golden.txt");
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&AGENTS);
            world.lay("own1", &first_owner());
            world.lay("own2", &second_owner());
            world.lay("skill1", &skill_agent());
            lay_children(world);
            let mut got = world.counted().join("\n") + "\n";
            for name in TABLES {
                write!(got, "== {name}\n{}", world.file(name)).expect("write to a string");
            }
            assert_eq!(got, golden, "{got}");
            assert_eq!(world.refusals(), Vec::<String>::new());
            // No word of any message, or path of a file read, is in any file.
            for (path, text) in written(&world.path()) {
                assert!(!text.contains(PRIVATE), "{}", path.display());
            }
            assert_eq!(world.forge.state().calls, Vec::<String>::new());
        });
    }

    #[test]
    fn an_agent_whose_transcript_is_not_found_has_dashes() {
        on_each_forge(&body(&state_text()), |world| {
            // No binding, a version-58 row, an id that is a path, and ones the
            // binding, which lists another agent, doesn't.
            world.post("21", &format!("costs:{OLD}"), &old_costs(OLD));
            let agents = [
                ("x/own1", "s1", "own"),
                ("own2", "s2", "own"),
                ("skill1", "s3", "skill"),
                ("skill2", "s4", "skill"),
            ];
            world.bind_agents(&agents);
            let binding = Binding {
                agents: vec!["skill2".to_owned()],
                ..world.binding()
            };
            world.bind(NEW, &binding);
            for agent in ["x/own1", "own2", "skill1", "skill2"] {
                world.lay(agent, &second_owner());
            }
            assert_eq!(world.counted(), ["owners 0 of 3", "skill-agents 1 of 2"]);
            assert_eq!(world.refusals(), Vec::<String>::new());
            assert_eq!(
                world.cells("owner-contexts.tsv", ""),
                [
                    "- s1 s1 own no - - - - -",
                    "x/own1 s1 s1 own no - - - - -",
                    "own2 s2 s2 own no - - - - -",
                ]
            );
            assert_eq!(
                world.cells("skill-handoffs.tsv", ""),
                ["skill1 s3 s3 skill no - -", "skill2 s4 s4 skill yes - -"]
            );
            for name in ["owner-gaps.tsv", "notices.tsv"] {
                assert_eq!(world.cells(name, ""), Vec::<String>::new());
                assert!(world.file(name).starts_with("session\tagent\t"), "{name}");
            }
        });
    }

    #[test]
    fn a_malformed_binding_finds_no_agent() {
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&[("own1", "s1", "own"), ("x/own2", "s2", "own")]);
            world.lay("own1", &first_owner());
            assert_eq!(world.counted(), ["owners 0 of 2", "skill-agents 0 of 0"]);
            assert_eq!(
                world.refusals(),
                ["the session's binding is unreadable or malformed"]
            );
        });
    }

    #[test]
    fn what_claude_code_writes_in_an_owners_place_is_skipped() {
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&AGENTS[..1]);
            world.lay(
                "own1",
                &[
                    sent("03:10:00", "r1", 100, &bash("a1", "git status")),
                    synthetic("03:10:01", &text("API Error")),
                    synthetic("03:10:02", &bash("a2", "make")),
                    sent("03:15:01", "r2", 100, &text("four")),
                ],
            );
            assert_eq!(world.counted(), ["owners 1 of 1", "skill-agents 0 of 0"]);
            assert_eq!(
                world.cells("owner-contexts.tsv", ""),
                [
                    "own1 s1 s1 own yes text - 1 4 0",
                    "own1 s1 s1 own yes calls - 1 24 24",
                ]
            );
            assert_eq!(
                world.cells("owner-gaps.tsv", ""),
                ["own1 s1 s1 own 2026-01-02T03:15:01Z 301 - command git"]
            );
        });
    }

    #[test]
    fn a_wait_notice_is_its_own_notifications() {
        let one = "<task-id>kid1</task-id>";
        let two = "<task-id>kid2</task-id>";
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&AGENTS[2..]);
            let ended = notification(one, "a", "completed");
            let waits = |task: &str, agent: &str| notification(task, agent, WAITS);
            world.lay(
                "skill1",
                &[
                    notified("03:30:58", &(ended + &waits(two, "b"))),
                    notified("03:31:00", &(waits(one, "a") + &waits(two, "b"))),
                    notified("03:32:00", &waits("", "c")),
                ],
            );
            // With no `toolUseResult`, a result's words say it was moved.
            let moved = "a line\nCommand did not complete within its 120s timeout and \
                         was moved to the background (ID: b1). Output is being written to: f";
            world.lay(
                "kid2",
                &[
                    sent("03:20:00", "r1", 100, &bash("a2", "/x/test.sh all")),
                    sent("03:20:30", "r2", 100, &in_background("a1", "make")),
                    result("03:30:59", "a2", moved),
                ],
            );
            let agent = json!({"description": "d"});
            world.lay(
                "kid1",
                &[
                    sent("03:20:00", "r1", 100, &call("a1", "Agent", &agent)),
                    result("03:20:01", "a1", "Async agent launched successfully."),
                ],
            );
            world.read();
            assert_eq!(
                world.cells("notices.tsv", ""),
                [
                    "skill1 s3 2026-01-02T03:30:58Z kid2 b command make",
                    "skill1 s3 2026-01-02T03:31:00Z kid1 a tool Agent",
                    "skill1 s3 2026-01-02T03:31:00Z kid2 b script test.sh all",
                    "skill1 s3 2026-01-02T03:32:00Z - c unknown",
                ]
            );
        });
    }

    #[test]
    fn a_search_that_returns_the_harness_words_puts_nothing_in_the_background() {
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&AGENTS[2..]);
            world.lay(
                "skill1",
                &[waits("03:31:00", "<task-id>kid1</task-id>", "a")],
            );
            let pattern = json!({"pattern": "background"});
            world.lay(
                "kid1",
                &[
                    sent("03:20:00", "r1", 100, &in_background("a1", "make")),
                    sent("03:21:00", "r2", 100, &call("a2", "Grep", &pattern)),
                    result("03:21:01", "a2", "Command was moved to the background"),
                    sent("03:22:00", "r3", 100, &call("a3", "Grep", &pattern)),
                    result("03:22:01", "a3", "Async agent launched successfully."),
                    // Nor does either tool in the other's words.
                    sent("03:23:00", "r4", 100, &bash("a4", "cat f")),
                    result("03:23:01", "a4", "Async agent launched successfully."),
                    sent("03:24:00", "r5", 100, &call("a5", "Agent", &json!({}))),
                    result("03:24:01", "a5", "Command was moved to the background"),
                ],
            );
            world.read();
            assert_eq!(
                world.cells("notices.tsv", ""),
                ["skill1 s3 2026-01-02T03:31:00Z kid1 a command make"]
            );
        });
    }

    #[test]
    fn an_unreadable_transcript_is_that_agents_fault_alone() {
        on_each_forge(&body(&state_text()), |world| {
            world.bind_agents(&AGENTS);
            world.lay("own1", &first_owner());
            let unread = world
                .loop_transcript()
                .with_file_name("feed/subagents/agent-own2.jsonl");
            fs::create_dir_all(unread).expect("a directory");
            world.lay("skill1", &skill_agent());
            assert_eq!(world.counted(), ["owners 1 of 2", "skill-agents 1 of 1"]);
            let refusals = world.refusals();
            assert_eq!(refusals.len(), 1, "{refusals:?}");
            assert!(refusals[0].starts_with("the agent own2's transcript is"));
            assert_eq!(
                world.cells("owner-contexts.tsv", "own2"),
                ["own2 s2 s2 own no - - - - -"]
            );
        });
    }

    #[test]
    fn a_hand_off_says_whether_the_skill_finished() {
        for (lines, cells) in [
            (
                vec![handback("03:40:00", "finished: yes\nwaiting: a#1")],
                "yes -",
            ),
            (
                vec![handback(
                    "03:40:00",
                    "finished: no\nwaiting: none\nwaiting for:",
                )],
                "no none",
            ),
            (
                vec![handback("03:40:00", "stopped: the skill refused its input")],
                "stopped -",
            ),
            (
                vec![handback("03:40:00", "finished: maybe\nstopped: none")],
                "- -",
            ),
            // With no hand-back, its last text, which an API error is not.
            (
                vec![
                    sent("03:40:00", "r1", 100, &text("finished: no\nwaiting for: a")),
                    sent("03:41:00", "r2", 100, &text(" ")),
                    synthetic("03:50:00", &text("API Error")),
                ],
                "no a",
            ),
            (vec![said("03:40:00", &Value::Null, "go")], "- -"),
        ] {
            on_each_forge(&body(&state_text()), |world| {
                world.bind_agents(&AGENTS[2..]);
                world.lay("skill1", &lines);
                assert_eq!(world.counted(), ["owners 0 of 0", "skill-agents 1 of 1"]);
                assert_eq!(
                    world.cells("skill-handoffs.tsv", ""),
                    [format!("skill1 s3 s3 skill yes {cells}")]
                );
            });
        }
    }
}
