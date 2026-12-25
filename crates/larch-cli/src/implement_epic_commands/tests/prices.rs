//! Prices as a dated data file, by billing mode (#9149): a protocol-2
//! checkpoint prices from `prices.tsv` and records its date, an unpriced
//! model stops the pricing, and protocol 1 prices as version 58 did. On both
//! forges.
#[cfg(test)]
mod prices_tests {
    use super::super::{World, block_on, lines, names};
    use crate::audit_epic_run_commands::audited::audited;
    use crate::implement_epic_commands::{
        ContextArgs, PriceArgs,
        binding::Pace,
        checkpoint::{checkpoint, checkpoint_with},
        watching::{EXIT_UNPRICED, context, price, price_table},
    };
    use larch_core::implement_epic::{
        blocks,
        cost::{
            AGENTS_HEADER, CHECKPOINTS_HEADER, ROWS_HEADER, SESSION_HEADER, cli, parse_drain,
            prices::Billing,
        },
        forge::ForgeKind,
        settings::Settings,
        table::{StateTable, Step, StepKind},
    };
    use serde_json::json;
    use std::path::{Path, PathBuf};

    const UNPRICED: &str = "unpriced model claude-mystery-1 (metered): add its row to prices.tsv";

    fn world(kind: ForgeKind, protocol: Option<u8>) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        if let Some(protocol) = protocol {
            world
                .run
                .write("protocol", &format!("{protocol}\n"))
                .expect("protocol");
        }
        let table = StateTable::new(vec![Step::new(
            "s1",
            StepKind::Issue,
            Some(&format!("{}#2", n.app)),
        )]);
        world.run.save_table(&table).expect("table");
        world
    }

    /// A session agent's transcript with one request of `model`: a context of
    /// 100,001 tokens and a million output tokens.
    fn transcripts(world: &World, model: &str) -> PathBuf {
        let dir = world.scratch().join("transcripts");
        std::fs::create_dir_all(dir.join("subagents")).expect("transcripts");
        let request = json!({
            "type": "assistant",
            "timestamp": "2026-01-01T00:01:00Z",
            "message": {
                "id": "m1",
                "model": model,
                "content": [],
                "usage": {"input_tokens": 100_001, "output_tokens": 1_000_000},
            },
        });
        std::fs::write(dir.join("subagents/a1.jsonl"), format!("{request}\n")).expect("jsonl");
        std::fs::write(
            dir.join("subagents/a1.meta.json"),
            json!({"description": "session 1"}).to_string(),
        )
        .expect("meta");
        dir
    }

    fn run_checkpoint(world: &World, dir: &Path) -> (Vec<String>, u8) {
        let outcome = block_on(checkpoint(
            world.dyn_forge(),
            &world.run,
            Some(dir),
            false,
            false,
        ))
        .expect("checkpoint");
        (outcome.lines, outcome.code)
    }

    fn costs_comment(world: &World, epic: &str) -> Option<String> {
        world.forge.state().issues[epic]
            .comments
            .iter()
            .find(|comment| comment.body.contains("implement-epic:costs:"))
            // The publication line's id is new for each write.
            .and_then(|comment| {
                comment
                    .body
                    .split("<!-- implement-epic:publication:")
                    .next()
            })
            .map(str::to_owned)
    }

    fn the_agent_row(costs: &str) -> String {
        costs
            .lines()
            .find(|line| line.ends_with("\tsession 1"))
            .expect("the session agent's row")
            .to_owned()
    }

    /// A protocol-2 agents table row by column name: the session agent's.
    fn agents_cell(costs: &str, name: &str) -> String {
        let column = AGENTS_HEADER
            .split('\t')
            .position(|column| column == name)
            .expect("a column");
        let row = costs
            .lines()
            .find(|line| line.contains("\tsession 1\t"))
            .expect("the session agent's row");
        row.split('\t').nth(column).expect("a cell").to_owned()
    }

    /// A protocol-2 checkpoint: the long-context Haiku request costs 5 times
    /// its base price (0.51) in every kind, the date is recorded, and the
    /// audit reads the comment with no malformed line.
    fn protocol_two_costs(kind: ForgeKind) -> String {
        let n = names(kind);
        let world = world(kind, Some(2));
        let dir = transcripts(&world, "claude-haiku-5-5");
        let (written, code) = run_checkpoint(&world, &dir);
        assert_eq!(code, 0, "{written:?}");
        let costs = costs_comment(&world, n.epic).expect("costs comment");
        assert!(costs.contains("\n\nprices read 2026-12-21\n"), "{costs}");
        assert!(
            costs.contains(&format!("\ntable agents\n{AGENTS_HEADER}\n")),
            "{costs}"
        );
        assert_eq!(agents_cell(&costs, "cost"), "2.5500", "{costs}");
        assert_eq!(agents_cell(&costs, "agent"), "a1", "{costs}");
        assert_eq!(agents_cell(&costs, "model"), "claude-haiku-5-5");
        assert_eq!(agents_cell(&costs, "first_id"), "m1");
        let audit = audited(&world.forge, n.epic, &world.scratch().join("audit")).expect("audit");
        assert_eq!(audit.faults("costs"), Vec::<String>::new());
        costs
    }

    #[test]
    fn protocol_two_prices_from_the_file_alike_on_both_forges() {
        assert_eq!(
            protocol_two_costs(ForgeKind::GitHub),
            protocol_two_costs(ForgeKind::GitLab)
        );
    }

    fn noted(world: &World, dir: &Path, late: bool, note: Option<&str>) -> Result<u8, String> {
        block_on(checkpoint_with(
            world.dyn_forge(),
            &Pace::fake(0),
            &world.run,
            Some(dir),
            late,
            false,
            note,
        ))
        .map(|outcome| outcome.code)
    }

    /// Protocol 2 (#9152): the session table carries the note, a checkpoint
    /// line is added, a bad note or `--late` is refused with nothing written.
    #[test]
    fn protocol_two_session_row_and_note_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, Some(2));
            let dir = transcripts(&world, "claude-haiku-5-5");
            for bad in ["a|b", "a\tb", "a\nb"] {
                assert!(noted(&world, &dir, false, Some(bad)).is_err());
            }
            let late = noted(&world, &dir, true, None).expect_err("late refused");
            assert!(late.contains("record-session"), "{late}");
            assert_eq!(costs_comment(&world, n.epic), None);
            assert_eq!(noted(&world, &dir, false, Some("gave up s4")), Ok(0));
            let costs = costs_comment(&world, n.epic).expect("costs comment");
            assert!(
                costs.contains(&format!("\ntable session\n{SESSION_HEADER}\n")),
                "{costs}"
            );
            // The session table's row keyed `<key><key_end>`.
            let row = |costs: &str, key_end: &str| {
                costs
                    .split("table session\n")
                    .nth(1)?
                    .lines()
                    .take_while(|line| !line.is_empty())
                    .find(|line| {
                        line.split('\t')
                            .next()
                            .is_some_and(|key| key.ends_with(key_end))
                    })
                    .map(str::to_owned)
            };
            let session = row(&costs, ".1").expect("the session row");
            assert!(session.ends_with("\tgave up s4"), "{session}");
            assert!(session.contains("\t2.5500\t0.0000\t2.5500\t"), "{session}");
            assert!(
                costs.contains(&format!("\ntable checkpoints\n{CHECKPOINTS_HEADER}\n")),
                "{costs}"
            );
            assert!(
                costs.contains("\t2026-01-01T00:01:00Z\t1\t100001\t2.5500\t0\n"),
                "{costs}"
            );
            assert!(!costs.contains("table drains"), "{costs}");
            assert_eq!(noted(&world, &dir, false, None), Ok(0));
            let costs = costs_comment(&world, n.epic).expect("costs comment");
            assert!(row(&costs, ".1").expect("row").ends_with("\t-"), "{costs}");
        }
    }

    /// Protocol 2: a drain record's line survives later checkpoints
    /// unchanged; an empty record gives no drain line.
    #[test]
    fn protocol_two_drain_line_is_kept_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, Some(2));
            let dir = transcripts(&world, "claude-haiku-5-5");
            world.run.write("draining", "\n").expect("empty record");
            assert_eq!(noted(&world, &dir, false, None), Ok(0));
            let costs = costs_comment(&world, n.epic).expect("costs comment");
            assert!(!costs.contains("table drains"), "{costs}");
            world
                .run
                .write("draining", "2026-01-01T00:02:00Z\t210000\n")
                .expect("record");
            for _ in 0..3 {
                assert_eq!(noted(&world, &dir, false, None), Ok(0));
                let costs = costs_comment(&world, n.epic).expect("costs comment");
                assert!(
                    costs.contains("\ntable drains\nsession\ttime\tcontext\n"),
                    "{costs}"
                );
                assert!(
                    costs.contains(".1\t2026-01-01T00:02:00Z\t210000\n"),
                    "{costs}"
                );
            }
        }
    }

    /// A session agent whose one request's context is `context` tokens.
    fn at_context(world: &World, context: u64) -> PathBuf {
        let dir = world.scratch().join(format!("context-{context}"));
        std::fs::create_dir_all(dir.join("subagents")).expect("transcripts");
        let request = json!({
            "type": "assistant",
            "timestamp": "2026-01-01T00:01:00Z",
            "message": {
                "id": "m1",
                "model": "claude-haiku-5-5",
                "content": [],
                "usage": {"input_tokens": context, "output_tokens": 1},
            },
        });
        std::fs::write(dir.join("subagents/a1.jsonl"), format!("{request}\n")).expect("jsonl");
        std::fs::write(
            dir.join("subagents/a1.meta.json"),
            json!({"description": "session 1"}).to_string(),
        )
        .expect("meta");
        dir
    }

    /// Acceptance 3: the first checkpoint at or over the driver limit
    /// (200,000 by default) writes `draining` as its time and context, once.
    #[test]
    fn the_first_checkpoint_over_the_limit_records_the_drain_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, Some(2));
            assert_eq!(
                noted(&world, &at_context(&world, 150_000), false, None),
                Ok(0)
            );
            assert!(!world.run.exists("draining"));
            let before = larch_core::implement_epic::utc_now();
            assert_eq!(
                noted(&world, &at_context(&world, 210_000), false, None),
                Ok(0)
            );
            let record = world.run.read("draining");
            let (time, tokens) = parse_drain(&record).expect("a drain record");
            assert_eq!(tokens, 210_000);
            assert!(time >= before, "{time} {before}");
            let later = at_context(&world, 230_000);
            for _ in 0..3 {
                assert_eq!(noted(&world, &later, false, None), Ok(0));
                assert_eq!(world.run.read("draining"), record);
                let costs = costs_comment(&world, n.epic).expect("costs comment");
                assert!(costs.contains(&format!(".1\t{time}\t210000\n")), "{costs}");
            }
        }
    }

    /// `context --driver`: under protocol 2 it writes the same two fields,
    /// once; under protocol 1 an empty record.
    #[test]
    fn context_driver_records_the_drain_by_protocol() {
        for protocol in [Some(2), None] {
            let world = world(ForgeKind::GitHub, protocol);
            let measure = |context_tokens: u64| {
                lines(context(&ContextArgs {
                    run: world.run.dir.clone(),
                    description: Some("session 1".to_owned()),
                    step: None,
                    transcripts: Some(at_context(&world, context_tokens)),
                    driver: true,
                }))
            };
            assert_eq!(measure(210_000), ["hand-back 210000 1"]);
            let record = world.run.read("draining");
            if protocol.is_some() {
                assert_eq!(
                    parse_drain(&record).map(|(_, tokens)| tokens),
                    Some(210_000)
                );
                measure(230_000);
                assert_eq!(world.run.read("draining"), record);
            } else {
                assert_eq!(record, "\n");
            }
        }
    }

    /// Acceptance 11: protocol 1 keeps version 58's comment, its driver
    /// lines thinned by the wall clock, and `checkpoint --late`.
    #[test]
    fn protocol_one_keeps_driver_lines_and_late_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, None);
            assert_eq!(
                noted(&world, &at_context(&world, 150_000), false, None),
                Ok(0)
            );
            assert_eq!(
                noted(&world, &at_context(&world, 160_000), false, None),
                Ok(0)
            );
            // Both fall in one wall-clock window: the run keeps the first
            // driver line, and the comment shows it and the latest.
            assert_eq!(world.run.read("driver-lines").lines().count(), 1);
            let costs = costs_comment(&world, n.epic).expect("costs comment");
            assert!(costs.contains(&format!("\n{ROWS_HEADER}\n")), "{costs}");
            assert!(!costs.contains("table "), "{costs}");
            let drivers = costs.lines().filter(|line| line.starts_with("driver "));
            assert_eq!(drivers.count(), 2, "{costs}");
            assert_eq!(
                noted(&world, &at_context(&world, 170_000), true, None),
                Ok(0)
            );
            let costs = costs_comment(&world, n.epic).expect("costs comment");
            assert!(
                !costs.contains("\ntripwire "),
                "a late checkpoint drops the averages: {costs}"
            );
            assert!(costs.contains("\ncontext 170000 ok\n"), "{costs}");
        }
    }

    #[test]
    fn protocol_one_prices_as_version_58() {
        for (kind, protocol) in [(ForgeKind::GitHub, None), (ForgeKind::GitLab, Some(1))] {
            let world = world(kind, protocol);
            let dir = transcripts(&world, "claude-haiku-5-5");
            let (written, code) = run_checkpoint(&world, &dir);
            assert_eq!(code, 0, "{written:?}");
            let costs = costs_comment(&world, names(kind).epic).expect("costs comment");
            assert!(!costs.contains("prices read"), "{costs}");
            assert!(costs.contains(&format!("\n{ROWS_HEADER}\n")), "{costs}");
            assert!(!costs.contains("table agents"), "{costs}");
            // Only 1-hour writes carry the surcharge, and there are none.
            assert!(
                the_agent_row(&costs).ends_with("\t0.51\tsession 1"),
                "{costs}"
            );
        }
    }

    #[test]
    fn an_unpriced_model_stops_the_pricing() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, Some(2));
            let dir = transcripts(&world, "claude-mystery-1");
            let (written, code) = run_checkpoint(&world, &dir);
            assert_eq!(code, EXIT_UNPRICED, "{written:?}");
            assert!(
                written.contains(&format!("tripwire - {UNPRICED}")),
                "{written:?}"
            );
            let body = world.forge.state().issues[n.epic].body.clone();
            assert!(
                blocks::read_block(&body, "state").is_some(),
                "the state is written"
            );
            assert_eq!(costs_comment(&world, n.epic), None, "no costs are written");
            let priced = price(&PriceArgs {
                run: Some(world.run.dir.clone()),
                transcripts: Some(dir),
                date: false,
            })
            .expect("price");
            assert_eq!((priced.lines, priced.code), (vec![UNPRICED.to_owned()], 1));
        }
    }

    #[test]
    fn price_date_prints_the_read_date_alone() {
        let printed = price(&PriceArgs {
            run: None,
            transcripts: None,
            date: true,
        });
        assert_eq!(lines(printed), ["2026-12-21"]);
    }

    #[test]
    fn the_prices_setting_names_another_file() {
        let scratch = tempfile::tempdir().expect("scratch"); // lint-tempfile-dir: ok a disposable prices fixture
        let path = scratch.path().join("prices.tsv");
        let extra = format!(
            "# Operator's corrections, read 2026-12-01.\n{}\ngpt-6.3-astra\tmetered\t1.25\t10\t0.125\t0\t0\t-\t-\n",
            larch_core::implement_epic::cost::prices::HEADER
        );
        std::fs::write(&path, extra).expect("fixture");
        let settings = Settings {
            prices: Some(path.display().to_string()),
            ..Settings::default()
        };
        let table = price_table(&settings).expect("fixture parses");
        assert_eq!(table.read_date(), "2026-12-01");
        let rate = table
            .lookup("gpt-6.3-astra", Billing::Metered)
            .expect("priced");
        assert_eq!(rate.input, 1_250_000);
        let missing = scratch.path().join("missing.tsv").display().to_string();
        let refused = price_table(&Settings {
            prices: Some(missing.clone()),
            ..Settings::default()
        })
        .expect_err("missing file");
        assert!(refused.starts_with(&format!("{missing}: ")), "{refused}");
    }

    // The panel's CLI calls in the costs (#9183).

    /// Step `s1`'s usage rows: a Codex review on its subscription and an
    /// Opus check of a million tokens each kind, a quarter of its writes
    /// for an hour.
    fn usage_rows(world: &World, codex_model: &str, codex_billing: &str) {
        let at = "2026-01-01T00:02:00Z";
        let usage = format!(
            "{}\ns1\treview\t1\tcodex\t1\t{codex_model}\t6\t4\t0\t3\t0\t9\t{at}\t{at}\tok\t0\t{codex_billing}\ns1\tcheck\t2\topus\t1\tclaude-opus-5-5\t1000000\t1000000\t4000000\t1000000\t0\t9\t{at}\t{at}\tstopped\t1000000\tmetered\n",
            cli::USAGE_HEADER
        );
        let dir = world.run.step_dir("s1").expect("step dir");
        std::fs::write(dir.join(cli::USAGE_FILE), usage).expect("usage rows");
    }

    /// A protocol-2 agents table row by its key.
    fn keyed_cell(costs: &str, key: &str, name: &str) -> String {
        let column = AGENTS_HEADER
            .split('\t')
            .position(|column| column == name)
            .expect("a column");
        let mut rows = costs
            .lines()
            .filter(|line| line.starts_with(&format!("{key}\t")));
        let row = rows
            .next()
            .unwrap_or_else(|| panic!("no row {key}: {costs}"));
        assert!(rows.next().is_none(), "{key} counted once: {costs}");
        row.split('\t').nth(column).expect("a cell").to_owned()
    }

    /// #9183 acceptance 5: a protocol-2 checkpoint adds a `cli:` row per
    /// usage row, Opus at its list prices with its 1-hour writes apart and
    /// Codex's subscription at 0, read again at each pricing; the audit
    /// reads them without fault.
    fn cli_costs_of(kind: ForgeKind) -> String {
        let n = names(kind);
        let world = world(kind, Some(2));
        let dir = transcripts(&world, "claude-haiku-5-5");
        usage_rows(&world, "gpt-6.3-astra", "subscription");
        for _ in 0..2 {
            let (written, code) = run_checkpoint(&world, &dir);
            assert_eq!(code, 0, "{written:?}");
        }
        let costs = costs_comment(&world, n.epic).expect("costs comment");
        let codex = "cli:s1:review:1:codex:1:ok";
        let opus = "cli:s1:check:2:opus:1:stopped";
        assert_eq!(keyed_cell(&costs, codex, "cost"), "0.0000");
        assert_eq!(keyed_cell(&costs, codex, "role"), "review-codex");
        assert_eq!(keyed_cell(&costs, codex, "description"), "s1 review codex");
        assert_eq!(keyed_cell(&costs, codex, "agent"), "-");
        // Input 4, read 0.20, 3 million 5-minute writes at 5, a million
        // 1-hour writes at 8, output 20.
        assert_eq!(keyed_cell(&costs, opus, "cost"), "47.2000");
        assert_eq!(keyed_cell(&costs, opus, "write_5m"), "3000000");
        assert_eq!(keyed_cell(&costs, opus, "write_1h"), "1000000");
        assert_eq!(keyed_cell(&costs, opus, "description"), "s1 check 2 opus");
        assert_eq!(keyed_cell(&costs, opus, "to_150k"), "-");
        let priced = price(&PriceArgs {
            run: Some(world.run.dir.clone()),
            transcripts: Some(dir),
            date: false,
        })
        .expect("price");
        // The session agent's 2.55 and the Opus check's 47.20.
        assert_eq!(priced.lines[0], "spend 49.75", "{:?}", priced.lines);
        let audit = audited(&world.forge, n.epic, &world.scratch().join("audit")).expect("audit");
        assert_eq!(audit.faults("costs"), Vec::<String>::new());
        for (role, cost) in [("check-opus", "47.2000"), ("review-codex", "0.0000")] {
            assert_eq!(audit.cell("agents.tsv", "role", role, "cost"), cost);
            assert_eq!(audit.cell("agents.tsv", "role", role, "requests"), "1");
        }
        costs
    }

    #[test]
    fn cli_calls_are_priced_alike_on_both_forges() {
        assert_eq!(
            cli_costs_of(ForgeKind::GitHub),
            cli_costs_of(ForgeKind::GitLab)
        );
    }

    /// #9183 acceptance 5 and 7: a metered Codex call with no metered price,
    /// and a usage file that is malformed, stop the pricing as an unpriced
    /// model does: the checkpoint exits 4 and `price` 1.
    #[test]
    fn an_unpriced_or_malformed_usage_row_stops_the_pricing() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, Some(2));
            let dir = transcripts(&world, "claude-haiku-5-5");
            usage_rows(&world, "gpt-0.1-unpriced", "metered");
            let unpriced = "unpriced model gpt-0.1-unpriced (metered): add its row to prices.tsv";
            let (written, code) = run_checkpoint(&world, &dir);
            assert_eq!(code, EXIT_UNPRICED, "{written:?}");
            assert!(
                written.contains(&format!("tripwire - {unpriced}")),
                "{written:?}"
            );
            assert_eq!(costs_comment(&world, n.epic), None, "no costs are written");
            let price_now = || {
                price(&PriceArgs {
                    run: Some(world.run.dir.clone()),
                    transcripts: Some(dir.clone()),
                    date: false,
                })
                .expect("price")
            };
            let priced = price_now();
            assert_eq!((priced.lines, priced.code), (vec![unpriced.to_owned()], 1));
            let path = world
                .run
                .step_dir("s1")
                .expect("step")
                .join(cli::USAGE_FILE);
            std::fs::write(&path, format!("{}\ns1\treview\n", cli::USAGE_HEADER))
                .expect("short row");
            // A step's row that can't be read makes the charge incomplete.
            let priced = price_now();
            assert_eq!(priced.code, 0, "{:?}", priced.lines);
            let costs = crate::implement_epic_commands::watching::cli_costs(
                &world.run,
                &larch_core::implement_epic::cost::Pricing::Table(
                    larch_core::implement_epic::cost::prices::PriceTable::shipped()
                        .expect("prices"),
                ),
            )
            .expect("priced");
            assert_eq!(
                costs.gaps,
                [format!(
                    "the panel's calls: {} line 2: 2 fields where the header has 17",
                    path.display()
                )]
            );
        }
    }
}
