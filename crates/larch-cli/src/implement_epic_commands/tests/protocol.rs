//! The run's protocol meeting the epic's records (#9140, rules 6, 7, 9, 10):
//! a protocol-2 checkpoint writes `Protocol: 2`, a session of the other
//! protocol is refused, an unknown protocol and unpaired marks are refused by
//! every reader, and `/audit-implement-epic` reports an unreadable state block
//! as a fault. On both forges.
#[cfg(test)]
mod protocol_tests {
    use super::super::{World, block_on, lines, names};
    use crate::audit_implement_epic_commands::{CollectArgs, collect};
    use crate::implement_epic_commands::{
        ImplementEpicCommand, StartRunArgs,
        checkpoint::{checkpoint, start_run},
        looping::steps_line,
        refuse_protocol_one,
        version::Identity,
    };
    use larch_core::implement_epic::{
        blocks::{self, DurableState},
        forge::ForgeKind,
        settings::protocol_1_removed,
        table::{StateTable, Step, StepKind},
    };

    const BROKEN: &str = "the epic's state block is broken: its begin and end marks don't pair. Mend the description by hand";
    const STATE_FAULT: &str = "| - | state | the state block is unreadable: ";
    const NEWER: &str = "this epic's records are protocol 9, newer than this larch reads";

    fn world(kind: ForgeKind) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        let child = format!("{}#2", n.app);
        world.forge.add_issue(&child, "Base", "A leaf.\n");
        world
            .forge
            .state()
            .issues
            .get_mut(&child)
            .expect("child")
            .parent = Some(n.epic.to_owned());
        world
    }

    fn body(world: &World, epic: &str) -> String {
        world.forge.state().issues[epic].body.clone()
    }

    fn set_body(world: &World, epic: &str, body: &str) {
        world.forge.state().issues.get_mut(epic).expect("epic").body = body.to_owned();
    }

    /// `body` with the first two columns of its `state.tsv` swapped.
    fn reorder(body: &str) -> String {
        let mut inside = false;
        let mut out = String::new();
        for line in body.lines() {
            if line.trim() == "```state.tsv" {
                inside = true;
            } else if line.trim() == "```" {
                inside = false;
            } else if inside {
                let mut cells: Vec<&str> = line.split('\t').collect();
                cells.swap(0, 1);
                out.push_str(&cells.join("\t"));
                out.push('\n');
                continue;
            }
            out.push_str(line);
            out.push('\n');
        }
        out
    }

    /// Rule 7 holds whatever the protocol-2 columns' order: a protocol-1
    /// session on `good` with its `state.tsv` columns reordered is refused,
    /// writing nothing.
    fn refuses_reordered(world: &World, epic: &str, good: &str) {
        let reordered = reorder(good);
        assert_ne!(reordered, good);
        set_body(world, epic, &reordered);
        assert_eq!(
            start(world, epic, "one-reordered", 1),
            Err(
                "this epic's records are protocol 2; a protocol-1 session cannot write them"
                    .to_owned()
            )
        );
        assert!(!world.scratch().join("one-reordered").exists());
        set_body(world, epic, good);
    }

    /// `start-run` of session 2 under `protocol` into the scratch `name`.
    fn second(world: &World, epic: &str, name: &str, protocol: u8) -> StartRunArgs {
        StartRunArgs {
            scratch: world.scratch().join(name),
            epic: epic.to_owned(),
            session: 2,
            protocol,
            transcript: None,
            session_id: None,
            loop_dir: None,
            limit: None,
        }
    }

    fn start(world: &World, epic: &str, name: &str, protocol: u8) -> Result<Vec<String>, String> {
        start_run(&second(world, epic, name, protocol)).map(|outcome| outcome.lines)
    }

    fn run_checkpoint(world: &World) -> Result<Vec<String>, String> {
        let transcripts = world.scratch().join("transcripts");
        std::fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
        block_on(checkpoint(
            world.dyn_forge(),
            &world.run,
            Some(&transcripts),
            false,
            false,
        ))
        .map(|outcome| outcome.lines)
    }

    fn audit(world: &World, epic: &str, name: &str) -> (Vec<String>, String) {
        let out = world.scratch().join(name);
        let collected = lines(collect(&CollectArgs {
            epic: epic.to_owned(),
            out: out.clone(),
        }));
        let summary = std::fs::read_to_string(out.join("summary.md")).expect("summary");
        (collected, summary)
    }

    fn records_meet(kind: ForgeKind) {
        let n = names(kind);
        let world = world(kind);
        world.claude_session("0b6fd1c2");
        assert!(
            lines(start_run(&StartRunArgs {
                scratch: world.scratch().join("first"),
                epic: n.epic.to_owned(),
                session: 1,
                protocol: 2,
                transcript: None,
                session_id: None,
                loop_dir: None,
                limit: None,
            }))
            .contains(&"state none".to_owned()),
            "an epic with no state block may start under protocol 2"
        );

        // Protocol 2's first checkpoint writes `Protocol: 2` first in the
        // block, past the hidden writer line (#9144).
        world.run.write("protocol", "2\n").expect("protocol");
        let table = StateTable::new(vec![Step::new(
            "s1",
            StepKind::Issue,
            Some(&format!("{}#2", n.app)),
        )]);
        world.run.save_table(&table).expect("table");
        let written = run_checkpoint(&world).expect("checkpoint");
        assert!(written[0].starts_with("checkpoint "), "{written:?}");
        let good = body(&world, n.epic);
        let state = blocks::read_block(&good, "state").expect("state block");
        assert!(
            state.starts_with(&format!(
                "{}\nProtocol: 2\n",
                blocks::writer_line("20260101T000000Z", "2026-01-01T00:00:00Z")
            )),
            "{state}"
        );
        assert_eq!(steps_line(&good, 2), Ok("steps 1 0 0 0 0 0 1 0".to_owned()));

        // A protocol-1 session is refused on protocol-2 records, writing nothing.
        assert_eq!(
            start(&world, n.epic, "one", 1),
            Err(
                "this epic's records are protocol 2; a protocol-1 session cannot write them"
                    .to_owned()
            )
        );
        assert!(!world.scratch().join("one").exists());
        refuses_reordered(&world, n.epic, &good);
        assert!(
            lines(start_run(&second(&world, n.epic, "two", 2)))
                .contains(&"state loaded".to_owned())
        );
        // The audit reads protocol-2 records: no state fault (the bare run
        // logged no timeline, a fault of its own).
        let (_, summary) = audit(&world, n.epic, "audit-2");
        assert!(!summary.contains(STATE_FAULT), "{summary}");

        // Marks that don't pair: refused by the reader and the checkpoint,
        // the body unchanged.
        let broken = format!("{good}\n<!-- implement-epic:state:begin -->\n");
        set_body(&world, n.epic, &broken);
        assert_eq!(run_checkpoint(&world), Err(BROKEN.to_owned()));
        assert_eq!(body(&world, n.epic), broken);
        assert_eq!(start(&world, n.epic, "broken", 2), Err(BROKEN.to_owned()));
        // `loop-start` fails with the reader's message, not `steps none`.
        assert_eq!(steps_line(&broken, 2), Err(BROKEN.to_owned()));
        let (_, summary) = audit(&world, n.epic, "audit-broken");
        assert!(summary.contains(STATE_FAULT), "{summary}");
        assert!(summary.contains(BROKEN), "{summary}");

        // Records of an unknown protocol: refused by every reader.
        let newer = good.replace("Protocol: 2", "Protocol: 9");
        set_body(&world, n.epic, &newer);
        for protocol in [1, 2] {
            assert_eq!(
                start(&world, n.epic, &format!("newer-{protocol}"), protocol),
                Err(NEWER.to_owned())
            );
            assert_eq!(steps_line(&newer, protocol), Err(NEWER.to_owned()));
        }
        let (_, summary) = audit(&world, n.epic, "audit-newer");
        assert!(summary.contains(STATE_FAULT), "{summary}");
        assert!(summary.contains(NEWER), "{summary}");

        // A protocol-2 session on protocol-1 records waits for the migration.
        let old = blocks::write_block(
            &good,
            "state",
            Some(&blocks::render_state(&DurableState {
                table,
                ..DurableState::default()
            })),
        )
        .expect("protocol-1 state");
        set_body(&world, n.epic, &old);
        assert_eq!(
            start(&world, n.epic, "migrate", 2),
            Err("protocol-1 records: the first loop-start of a protocol-2 loop, or `implement-epic migrate`, moves them to protocol 2 first".to_owned())
        );
        assert!(!world.scratch().join("migrate").exists());
        assert_eq!(body(&world, n.epic), old);
        assert!(
            lines(start_run(&second(&world, n.epic, "v58", 1)))
                .contains(&"state loaded".to_owned())
        );
    }

    #[derive(clap::Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    /// Rule 5's named verbs, then `checks` on a step directory, then
    /// `start-run` without `--protocol 2` and version 58's `round --dir`:
    /// `RUN`, `DIR` (a step directory), `FILE`, `SCRATCH` and `HEAD` stand
    /// for their paths and values.
    const RULE_5: [&str; 24] = [
        "next --run RUN",
        "brief --run RUN --step s1 --role owner --template FILE",
        "step --run RUN start s1",
        "watch --run RUN",
        "ci-wait --run RUN --pr acme/app#7 --head HEAD",
        "land --run RUN --step s1",
        "land-record --run RUN --step s1 --file FILE",
        "round --run RUN --step s1",
        "round-post --run RUN --step s1 --file x.md",
        "round-fetch --run RUN --step s1",
        "reformat-do --run RUN --step s1",
        "reformat-check --run RUN --step s1",
        "chore --run RUN --step s1",
        "skill-record --run RUN --step s1",
        "found --run RUN --kind bug --step s1 --project acme/app --title t --body-file FILE",
        "waiting-add --run RUN --kind question --why w",
        "continuation --run RUN --file FILE",
        "checks plan --dir DIR --round 1 codex",
        "checks merge --dir DIR --round 1 --into 2 codex",
        "checks after --dir DIR --round 1 --into 2 codex",
        "checks exhausted --dir DIR --round 1 --into 2",
        "checks red --dir DIR --round 2 --ci FILE",
        "start-run --scratch SCRATCH --epic acme/app#1 --session 1",
        "round --dir DIR",
    ];

    /// #9212 rule 5 at the protocol check: each of [`RULE_5`] against a run
    /// pinned to 1 gets the removal message; against a protocol-2 run, each
    /// but the last two passes the check.
    #[test]
    fn a_run_pinned_to_1_is_refused_every_verb_rule_5_names() {
        use clap::Parser;
        let world = world(ForgeKind::GitHub);
        let run = world.run.dir.display().to_string();
        let dir = world.run.dir.join("steps/s1").display().to_string();
        let file = world.scratch().join("x.md").display().to_string();
        let scratch = world.scratch().display().to_string();
        let head = "a".repeat(40);
        let check = |line: &str| {
            let argv = line.split(' ').map(|token| match token {
                "RUN" => run.as_str(),
                "DIR" => dir.as_str(),
                "FILE" => file.as_str(),
                "SCRATCH" => scratch.as_str(),
                "HEAD" => head.as_str(),
                other => other,
            });
            let parsed = Line::try_parse_from(std::iter::once("implement-epic").chain(argv))
                .unwrap_or_else(|error| panic!("{line}: {error}"));
            refuse_protocol_one(&parsed.verb)
        };
        let removed = protocol_1_removed(&Identity::running().version);
        for line in RULE_5 {
            assert_eq!(check(line), Err(removed.clone()), "{line}");
        }
        world.run.write("protocol", "2\n").expect("protocol");
        for line in &RULE_5[..RULE_5.len() - 2] {
            assert_eq!(check(line), Ok(()), "{line}");
        }
    }

    #[test]
    fn protocols_and_records_meet_on_github() {
        records_meet(ForgeKind::GitHub);
    }

    #[test]
    fn protocols_and_records_meet_on_gitlab() {
        records_meet(ForgeKind::GitLab);
    }
}
