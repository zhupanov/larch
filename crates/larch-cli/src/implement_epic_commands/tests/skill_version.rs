//! The skill's version in the record (#9153): a protocol-2 checkpoint writes
//! the `skill` line, the session table's `skill` cells and the state block's
//! `Written by larch` line; protocol-2 `loop-start` prints its `skill` line
//! and keeps the loop's first version; protocol 1 does none of this. On both
//! fake forges.
#[cfg(test)]
mod skill_version_tests {
    use super::super::{World, block_on, names};
    use crate::audit_epic_run_commands::audited::audited;
    use crate::implement_epic_commands::{
        Run,
        binding::Pace,
        bindings::set_test_var,
        checkpoint::checkpoint,
        ledger::v2_loop_dir,
        looping::{LoopPlace, Stops, loop_dir, start_loop},
        version::{Release, set_test_release},
    };
    use larch_core::implement_epic::{
        blocks::{self, DurableState},
        cost::SESSION_HEADER,
        forge::ForgeKind,
        settings::{protocol_1_loop_removed, protocol_1_removed},
        table::{StateTable, Step, StepKind},
    };
    use larch_test_support::{GitFixture, GitRepository};
    use serde_json::json;
    use std::{
        collections::BTreeMap,
        fs,
        path::{Path, PathBuf},
    };

    const PROJECTION: &str = "1111111111111111111111111111111111111111";
    const SOURCE: &str = "2222222222222222222222222222222222222222";
    const KEY_1: &str = "20260101T000000Z";
    const KEY_2: &str = "20260101T010000Z";
    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// Write a `plugin.json` saying `version` under `dir`.
    fn plugin_json(dir: &Path, version: &str) {
        fs::create_dir_all(dir.join(".claude-plugin")).expect("plugin dir");
        fs::write(
            dir.join(".claude-plugin/plugin.json"),
            format!("{{\n  \"name\": \"larch\",\n  \"version\": \"{version}\"\n}}\n"),
        )
        .expect("plugin.json");
    }

    /// An installed plugin root of `version` with both session briefs.
    fn plugin_root(world: &World, version: &str) -> PathBuf {
        let root = world.scratch().join("plugin");
        let references = root.join("skills/implement-epic/references");
        fs::create_dir_all(references.join("v2")).expect("references");
        fs::write(references.join("session.md"), "Session {{session}}.\n").expect("brief");
        fs::write(
            references.join("v2/session.md"),
            "Session {{session}}, v2.\n",
        )
        .expect("v2 brief");
        plugin_json(&root, version);
        root
    }

    fn world(kind: ForgeKind) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        world
    }

    /// A run of session `session` keyed `key` under
    /// `<scratch>/implement-epic`, beside its loop's directory.
    fn run(world: &World, kind: ForgeKind, session: u32, key: &str, protocol: u8) -> Run {
        let n = names(kind);
        let dir = world
            .scratch()
            .join("implement-epic")
            .join(format!("run-{session}"));
        fs::create_dir_all(dir.join("steps")).expect("run dir");
        let run = Run { dir };
        run.write("epic", &format!("{}\n", n.epic)).expect("epic");
        run.write("session", &format!("{session} {key}\n"))
            .expect("session");
        run.write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        let table = StateTable::new(vec![Step::new(
            "s1",
            StepKind::Issue,
            Some(&format!("{}#2", n.app)),
        )]);
        run.save_table(&table).expect("table");
        run
    }

    /// Session `session`'s agent: one Haiku request.
    fn transcripts(world: &World, session: u32) -> PathBuf {
        let dir = world.scratch().join(format!("transcripts-{session}"));
        fs::create_dir_all(dir.join("subagents")).expect("transcripts");
        let request = json!({
            "type": "assistant",
            "timestamp": format!("2026-01-01T0{session}:01:00Z"),
            "message": {
                "id": format!("m{session}"),
                "model": "claude-haiku-5-5",
                "content": [],
                "usage": {"input_tokens": 1000, "output_tokens": 1000},
            },
        });
        fs::write(dir.join("subagents/a1.jsonl"), format!("{request}\n")).expect("jsonl");
        fs::write(
            dir.join("subagents/a1.meta.json"),
            json!({"description": format!("session {session}")}).to_string(),
        )
        .expect("meta");
        dir
    }

    fn checkpointed(world: &World, run: &Run, session: u32) {
        let outcome = block_on(checkpoint(
            world.dyn_forge(),
            run,
            Some(&transcripts(world, session)),
            false,
            false,
        ))
        .expect("checkpoint");
        assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
    }

    fn costs(world: &World, epic: &str, key: &str) -> String {
        world.forge.state().issues[epic]
            .comments
            .iter()
            .find(|comment| {
                comment
                    .body
                    .contains(&format!("implement-epic:costs:{key}"))
            })
            .map(|comment| comment.body.clone())
            .expect("costs comment")
    }

    fn body(world: &World, epic: &str) -> String {
        world.forge.state().issues[epic].body.clone()
    }

    /// The `skill` cell of the session table's row keyed `row`.
    fn skill_cell(costs: &str, row: &str) -> String {
        let column = SESSION_HEADER
            .split('\t')
            .position(|name| name == "skill")
            .expect("skill column");
        costs
            .split(&format!("table session\n{SESSION_HEADER}\n"))
            .nth(1)
            .and_then(|rest| {
                rest.lines()
                    .find(|line| line.split('\t').next() == Some(row))
            })
            .and_then(|line| line.split('\t').nth(column))
            .expect("the row's skill cell")
            .to_owned()
    }

    fn released() {
        set_test_release(Some(Release {
            projection: Some(PROJECTION.to_owned()),
            source: Some(SOURCE.to_owned()),
        }));
    }

    /// Acceptance 1, 5, 6 and 9: a loop started on 58.1.0 whose second
    /// session runs 58.2.0.
    #[test]
    fn checkpoints_record_the_version_on_both_forges() {
        for kind in KINDS {
            let epic = names(kind).epic;
            let world = world(kind);
            released();
            let root = plugin_root(&world, "58.1.0");
            set_test_var("CLAUDE_PLUGIN_ROOT", &root.display().to_string());
            let looped = loop_dir(world.scratch(), epic);
            fs::create_dir_all(&looped).expect("loop dir");
            fs::write(looped.join("skill"), "58.1.0\n").expect("loop skill");

            checkpointed(&world, &run(&world, kind, 1, KEY_1, 2), 1);
            let first = costs(&world, epic, KEY_1);
            assert!(
                first.contains(&format!("\n\nskill 58.1.0 {PROJECTION} {SOURCE}\n")),
                "{first}"
            );
            assert_eq!(skill_cell(&first, &format!("{KEY_1}.1")), "58.1.0");
            assert_eq!(skill_cell(&first, KEY_1), "58.1.0");
            assert!(
                body(&world, epic).contains("Protocol: 2\n\nWritten by larch 58.1.0.\n\n"),
                "{}",
                body(&world, epic)
            );

            plugin_json(&root, "58.2.0");
            checkpointed(&world, &run(&world, kind, 2, KEY_2, 2), 2);
            let second = costs(&world, epic, KEY_2);
            assert_eq!(skill_cell(&second, &format!("{KEY_2}.2")), "58.2.0");
            assert_eq!(skill_cell(&second, KEY_2), "58.1.0", "{second}");
            assert_eq!(skill_cell(&costs(&world, epic, KEY_1), KEY_1), "58.1.0");
            assert!(body(&world, epic).contains("\nWritten by larch 58.2.0.\n"));
            assert!(!body(&world, epic).contains("Written by larch 58.1.0."));

            let audit = audited(&world.forge, epic, &world.scratch().join("audit")).expect("audit");
            assert_eq!(audit.faults("costs"), Vec::<String>::new());
            set_test_release(None);
        }
    }

    /// Acceptance 2: a development build records `-` for both commits; a
    /// loop directory without a `skill` file gives the loop driver's row `-`.
    #[test]
    fn a_development_build_records_neither_commit_on_both_forges() {
        for kind in KINDS {
            let epic = names(kind).epic;
            let world = world(kind);
            let root = plugin_root(&world, "58.1.0");
            set_test_var("CLAUDE_PLUGIN_ROOT", &root.display().to_string());
            checkpointed(&world, &run(&world, kind, 1, KEY_1, 2), 1);
            let text = costs(&world, epic, KEY_1);
            assert!(text.contains("\n\nskill 58.1.0 - -\n"), "{text}");
            assert_eq!(skill_cell(&text, KEY_1), "-");
        }
    }

    /// Acceptance 8: protocol 1's checkpoint writes neither version line.
    #[test]
    fn protocol_one_checkpoints_write_no_version_on_both_forges() {
        for kind in KINDS {
            let epic = names(kind).epic;
            let world = world(kind);
            released();
            let root = plugin_root(&world, "58.1.0");
            set_test_var("CLAUDE_PLUGIN_ROOT", &root.display().to_string());
            checkpointed(&world, &run(&world, kind, 1, KEY_1, 1), 1);
            let text = costs(&world, epic, KEY_1);
            assert!(
                !text.lines().any(|line| line.starts_with("skill ")),
                "{text}"
            );
            assert!(!body(&world, epic).contains("Written by larch"));
            set_test_release(None);
        }
    }

    struct NoStops;

    impl Stops for NoStops {
        fn watch(&self) -> Result<(), String> {
            Ok(())
        }

        fn stopped(&self) -> bool {
            false
        }
    }

    /// A protocol-2 state block recorded by `version`, if any.
    fn recorded_body(version: Option<&str>) -> String {
        let state = DurableState::default();
        let content = version.map_or_else(
            || blocks::render_state_for(&state, 2),
            |version| blocks::render_state_written(&state, version),
        );
        blocks::write_block("Plan.\n", "state", Some(&content)).expect("body")
    }

    /// `loop-start` in the `world`'s loop under `protocol`, from `workdir`.
    fn start(world: &World, root: &Path, workdir: &Path, protocol: Option<u8>) -> Vec<String> {
        try_start(world, root, workdir, protocol).expect("loop-start")
    }

    /// [`start`], refused or not.
    fn try_start(
        world: &World,
        root: &Path,
        workdir: &Path,
        protocol: Option<u8>,
    ) -> Result<Vec<String>, String> {
        let epic = names(world.dyn_forge().kind()).epic;
        let mut settings = BTreeMap::new();
        settings.insert(
            "LARCH_IMPLEMENT_EPIC_LOOP_PID".to_owned(),
            std::process::id().to_string(),
        );
        if let Some(protocol) = protocol {
            settings.insert(
                "LARCH_IMPLEMENT_EPIC_PROTOCOL".to_owned(),
                protocol.to_string(),
            );
        }
        let scratch = world.scratch();
        start_loop(
            &LoopPlace {
                scratch,
                epic,
                root,
                workdir,
                limit: None,
            },
            None,
            &|| Ok(scratch.join("driver.jsonl")),
            &|name: &str| settings.get(name).cloned(),
            &Pace::fake(0),
            &NoStops,
            &|| Ok(super::super::panel(&[])),
        )
    }

    /// `loop-start`'s `skill` line, checked to come just before the
    /// `description` line.
    fn skill_line(printed: &[String]) -> String {
        let at = printed
            .iter()
            .position(|line| line.starts_with("skill"))
            .expect("a skill line");
        // A new run's `pinned` line (#9735) comes between.
        let next = if printed[at + 1].starts_with("pinned\t") {
            at + 2
        } else {
            at + 1
        };
        assert!(
            printed[next].starts_with("description\tsession "),
            "{printed:?}"
        );
        printed[at].clone()
    }

    /// Acceptance 3: the recorded version against the running one.
    #[test]
    fn loop_start_says_older_by_numbers_on_both_forges() {
        for kind in KINDS {
            for (running, recorded, expected) in [
                (
                    "58.1.0",
                    Some("58.2.0"),
                    "skill\t58.1.0\tolder than the run's 58.2.0",
                ),
                ("58.1.0", Some("58.1.0"), "skill\t58.1.0"),
                ("58.1.0", Some("57.9.9"), "skill\t58.1.0"),
                (
                    "58.9.0",
                    Some("58.10.0"),
                    "skill\t58.9.0\tolder than the run's 58.10.0",
                ),
                ("58.1.0", None, "skill\t58.1.0"),
            ] {
                let epic = names(kind).epic;
                let world = world(kind);
                world.forge.state().issues.get_mut(epic).expect("epic").body =
                    recorded_body(recorded);
                let root = plugin_root(&world, running);
                let printed = start(&world, &root, world.scratch(), Some(2));
                assert_eq!(skill_line(&printed), expected, "{printed:?}");
            }
        }
    }

    /// Acceptance 4 and the loop's first version kept for its later sessions.
    #[test]
    fn loop_start_says_stale_only_in_a_larch_checkout_ahead() {
        for kind in KINDS {
            let world = world(kind);
            let root = plugin_root(&world, "58.1.0");
            let checkout = GitRepository::builder(GitFixture::Refs)
                .build()
                .expect("git fixture");
            checkout
                .write(
                    ".claude-plugin/plugin.json",
                    b"{\n  \"name\": \"larch\",\n  \"version\": \"58.2.0\"\n}\n",
                )
                .expect("plugin.json");
            let printed = start(&world, &root, checkout.root(), Some(2));
            assert_eq!(skill_line(&printed), "skill\t58.1.0", "no larch dev clone");
            checkout
                .write("skills/implement/SKILL.md", b"x\n")
                .expect("dev clone marker");
            let printed = start(&world, &root, checkout.root(), Some(2));
            assert_eq!(
                skill_line(&printed),
                "skill\t58.1.0\tstale working tree 58.2.0 ahead of installed 58.1.0"
            );
            let looped = v2_loop_dir(world.scratch(), "forge.test", names(kind).epic);
            assert_eq!(
                fs::read_to_string(looped.join("skill")).expect("skill"),
                "58.1.0\n"
            );
            plugin_json(&root, "58.2.0");
            let why = try_start(&world, &root, checkout.root(), Some(2)).expect_err("replaced");
            assert!(why.contains("found larch 58.2.0"), "{why}");
            assert_eq!(
                fs::read_to_string(looped.join("skill")).expect("skill"),
                "58.1.0\n",
                "the loop keeps the version it started with"
            );
        }
    }

    /// #9212 rules 3 and 6: a start asked for protocol 1, and the next
    /// start of a version-58 loop still running, are refused naming the
    /// running larch's version, and neither writes a `skill` file.
    #[test]
    fn protocol_one_is_refused_naming_the_running_version_on_both_forges() {
        for kind in KINDS {
            let world = world(kind);
            let root = plugin_root(&world, "59.0.0");
            let refused = try_start(&world, &root, world.scratch(), Some(1)).expect_err("refused");
            assert_eq!(refused, protocol_1_removed("59.0.0"));
            let old = loop_dir(world.scratch(), names(kind).epic);
            fs::create_dir_all(&old).expect("v58 loop");
            fs::write(old.join("epic"), format!("{}\n", names(kind).epic)).expect("epic");
            fs::write(old.join("sessions"), "1\n").expect("sessions");
            let refused = try_start(&world, &root, world.scratch(), None).expect_err("refused");
            assert_eq!(refused, protocol_1_loop_removed("59.0.0", names(kind).epic));
            assert!(!old.join("skill").exists());
        }
    }
}
