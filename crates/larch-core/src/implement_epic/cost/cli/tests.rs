#[cfg(test)]
mod cli_cost_tests {
    use super::super::super::{AGENTS_HEADER, Amount, render_agents, show4};
    use super::super::*;

    const START: &str = "2026-12-01T10:00:00Z";
    const END: &str = "2026-12-01T10:02:30Z";

    fn row(fields: &[(&str, &str)]) -> String {
        let mut cells: BTreeMap<&str, &str> = [
            ("step", "7"),
            ("role", "review"),
            ("round", "1"),
            ("reviewer", "codex"),
            ("attempt", "1"),
            ("model", "gpt-6.3-astra"),
            ("input", "100"),
            ("cache_read", "40"),
            ("cache_write", "0"),
            ("output", "30"),
            ("reasoning", "10"),
            ("seconds", "150"),
            ("start", START),
            ("end", END),
            ("status", "ok"),
            ("cache_write_1h", "0"),
            ("billing", "subscription"),
        ]
        .into_iter()
        .collect();
        cells.extend(fields.iter().copied());
        USAGE_HEADER
            .split('\t')
            .map(|name| cells[name])
            .collect::<Vec<_>>()
            .join("\t")
    }

    fn file(rows: &[String]) -> String {
        let mut text = format!("{USAGE_HEADER}\n");
        for row in rows {
            text.push_str(row);
            text.push('\n');
        }
        text
    }

    fn shipped() -> PriceTable {
        PriceTable::shipped().expect("the shipped prices")
    }

    #[test]
    fn a_key_is_read_by_the_form_its_writer_gives_it() {
        for written in [
            row(&[]),
            row(&[("step", "@q6"), ("role", "discuss"), ("round", "2-3")]),
        ] {
            let key = parse_usage("u", &file(&[written])).expect("a row")[0].key();
            assert!(is_cli_key(&key), "{key}");
        }
        for bad in [
            "cli:",
            "cli:junk",
            "7:review:1:codex:1:ok",
            "cli:7:review:1:codex:1",
            "cli:7:review:1:codex:1:ok:x",
            "cli:a b:review:1:codex:1:ok",
            "cli:7:own:1:codex:1:ok",
            "cli:7:review:1-2-3:codex:1:ok",
            "cli:7:review:x:codex:1:ok",
            "cli:7:review:1:gemini:1:ok",
            "cli:7:review:1:codex:-:ok",
            "cli:7:review:1:codex:1:fine",
        ] {
            assert!(!is_cli_key(bad), "{bad}");
        }
    }

    /// Acceptance 5: an Opus review priced at its list prices with its
    /// 1-hour writes apart, and a Codex call on its subscription at 0.
    #[test]
    fn a_row_is_priced_by_its_model_and_billing_mode() {
        let text = file(&[
            row(&[
                ("reviewer", "opus"),
                ("model", "claude-opus-5-5"),
                ("input", "1000000"),
                ("cache_read", "1000000"),
                ("cache_write", "3000000"),
                ("cache_write_1h", "1000000"),
                ("output", "1000000"),
                ("billing", "metered"),
            ]),
            row(&[]),
        ]);
        let rows = parse_usage("steps/7/cli-usage.tsv", &text).expect("parses");
        let priced = price_usage(&rows, &shipped()).expect("priced");
        // input 4 + read 0.20 + 5m writes 2 x 5 + 1h write 8 + output 20.
        assert_eq!(show4(priced[0].cost), "42.2000");
        assert_eq!(priced[0].write_5m, 2_000_000);
        assert_eq!(priced[0].write_1h, 1_000_000);
        assert_eq!(priced[0].role, "review-opus");
        assert_eq!(show4(priced[1].cost), "0.0000");
        assert_eq!(priced[1].role, "review-codex");
    }

    /// #9794: an incomplete metered row costs at least what it shows, or an
    /// unknown amount; one on a subscription still costs nothing.
    #[test]
    fn an_incomplete_row_costs_an_unknown_amount_unless_on_a_subscription() {
        for (billing, output, cost) in [
            ("metered", "≥0", "?"),
            ("metered", "≥1000000", "≥ 40.0000"),
            ("subscription", "≥0", "0.0000"),
        ] {
            let text = file(&[row(&[
                ("input", "≥0"),
                ("cache_read", "≥0"),
                ("cache_write", "≥0"),
                ("output", output),
                ("billing", billing),
            ])]);
            let rows = parse_usage("u", &text).expect("parses");
            assert!(!rows[0].whole);
            let priced = price_usage(&rows, &shipped()).expect("priced");
            assert_eq!(show4(priced[0].cost), cost, "{billing} {output}");
        }
    }

    /// Acceptance 5: a metered Codex call with no metered price is
    /// unpriced, naming the model and mode.
    #[test]
    fn a_metered_call_with_no_price_is_unpriced() {
        let text = file(&[row(&[
            ("model", "gpt-0.1-unpriced"),
            ("billing", "metered"),
        ])]);
        let rows = parse_usage("u", &text).expect("parses");
        let why = price_usage(&rows, &shipped()).expect_err("unpriced");
        assert_eq!(
            why,
            "model gpt-0.1-unpriced (metered): add its row to prices.tsv"
        );
    }

    /// #9834: an attempt that used nothing stays metered. It costs nothing
    /// only at its metered price, so without one the session is unpriced.
    #[test]
    fn a_metered_attempt_of_no_tokens_stays_metered() {
        let none = |model| {
            row(&[
                ("model", model),
                ("billing", "metered"),
                ("input", "0"),
                ("cache_read", "0"),
                ("cache_write", "0"),
                ("cache_write_1h", "0"),
                ("output", "0"),
                ("reasoning", "0"),
            ])
        };
        let rows = parse_usage("u", &file(&[none("gpt-0.1-unpriced")])).expect("parses");
        assert_eq!(rows[0].billing, Billing::Metered);
        let why = price_usage(&rows, &shipped()).expect_err("unpriced");
        assert!(why.contains("(metered)"), "{why}");
        let rows = parse_usage("u", &file(&[none("claude-opus-5-6")])).expect("parses");
        let priced = price_usage(&rows, &shipped()).expect("priced");
        assert_eq!(priced[0].cost, Amount::Known(0));
    }

    /// #9455: a metered Codex call's row, as larch 58.1.2 wrote it and as
    /// larch writes it now, its input cell holding the cache writes: each
    /// token is priced once and counts once in the peak.
    #[test]
    fn a_metered_codex_call_pays_for_each_token_once() {
        let text = file(&[row(&[
            ("input", "87694"),
            ("cache_read", "985670"),
            ("cache_write", "87634"),
            ("output", "1000"),
            ("billing", "metered"),
        ])]);
        let rows = parse_usage("u", &text).expect("parses");
        assert_eq!(rows[0].usage.input, 60);
        assert_eq!(input_cell(Cli::Codex, &rows[0].usage), 87_694);
        assert_eq!(input_cell(Cli::Opus, &rows[0].usage), 60);
        let priced = price_usage(&rows, &shipped()).expect("priced");
        assert_eq!(
            priced[0].cost,
            Amount::Known(
                60 * 8_000_000 + 985_670 * 400_000 + 87_634 * 10_000_000 + 1_000 * 40_000_000
            )
        );
        assert_eq!(priced[0].peak, 60 + 985_670 + 87_634);
        assert_eq!(priced[0].input, 60);
    }

    /// Acceptance 6: a file without `billing` prices Codex and Cursor as
    /// subscriptions and Opus and Fable as metered.
    #[test]
    fn an_older_file_without_billing_takes_the_default() {
        let header = USAGE_HEADER.trim_end_matches("\tbilling");
        let strip = |line: String| {
            line.rsplit_once('\t')
                .map(|(rest, _)| rest.to_owned())
                .expect("a billing cell")
        };
        let text = format!(
            "{header}\n{}\n{}\n{}\n",
            strip(row(&[])),
            strip(row(&[("reviewer", "cursor"), ("model", "composer-2.5")])),
            strip(row(&[("reviewer", "fable"), ("model", "claude-fable-5-2")])),
        );
        let rows = parse_usage("u", &text).expect("parses");
        let billing: Vec<Billing> = rows.iter().map(|row| row.billing).collect();
        assert_eq!(
            billing,
            [
                Billing::Subscription,
                Billing::Subscription,
                Billing::Metered
            ]
        );
        let priced = price_usage(&rows, &shipped()).expect("priced");
        // Fable: 100 input at 8, 40 read at 0.20, 30 output at 40 a million.
        assert_eq!(
            priced[2].cost,
            Amount::Known(100 * 8_000_000 + 40 * 200_000 + 30 * 40_000_000)
        );
    }

    /// Acceptance 7: a broken header, a short row and a 1-hour write above
    /// the writes each fail, naming the file and the line.
    #[test]
    fn a_malformed_file_names_its_file_and_line() {
        let name = "/run/steps/7/cli-usage.tsv";
        let broken = USAGE_HEADER.replace("model", "models");
        let why = parse_usage(name, &format!("{broken}\n")).expect_err("header");
        assert!(
            why.starts_with(&format!("{name} line 1: no usage header")),
            "{why}"
        );
        let short = file(&[row(&[]), "7\treview\t1".to_owned()]);
        let why = parse_usage(name, &short).expect_err("short");
        assert_eq!(
            why,
            format!("{name} line 3: 3 fields where the header has 17")
        );
        let over = file(&[row(&[("cache_write", "5"), ("cache_write_1h", "6")])]);
        let why = parse_usage(name, &over).expect_err("1h above");
        assert_eq!(
            why,
            format!("{name} line 2: cache_write_1h 6 is above cache_write 5")
        );
        for (field, value) in [
            ("role", "fix"),
            ("reviewer", "gemini"),
            ("status", "done"),
            ("billing", "free"),
            ("input", "-1"),
            ("round", "2-"),
        ] {
            let bad = file(&[row(&[(field, value)])]);
            let why = parse_usage(name, &bad).expect_err(field);
            assert!(
                why.starts_with(&format!("{name} line 2: {field} ")),
                "{why}"
            );
        }
        assert!(parse_usage(name, "").is_err(), "no header");
    }

    /// Rule 6: the key, role and description of a review, a later review, a
    /// vote and a check.
    #[test]
    fn a_row_is_keyed_and_described_by_its_call() {
        let text = file(&[
            row(&[]),
            row(&[("round", "4"), ("status", "failed"), ("attempt", "2")]),
            row(&[
                ("role", "discuss"),
                ("round", "3-2"),
                ("reviewer", "cursor"),
            ]),
            row(&[("role", "check"), ("round", "3"), ("status", "stopped")]),
        ]);
        let rows = parse_usage("u", &text).expect("parses");
        let described: Vec<(String, String, String)> = rows
            .iter()
            .map(|row| (row.key(), row.cost_role(), row.description()))
            .collect();
        assert_eq!(
            described,
            [
                (
                    "cli:7:review:1:codex:1:ok".to_owned(),
                    "review-codex".to_owned(),
                    "7 review codex".to_owned()
                ),
                (
                    "cli:7:review:4:codex:2:failed".to_owned(),
                    "review-codex".to_owned(),
                    "7 review 4 codex".to_owned()
                ),
                (
                    "cli:7:discuss:3-2:cursor:1:ok".to_owned(),
                    "discuss-cursor".to_owned(),
                    "7 discuss 2 cursor".to_owned()
                ),
                (
                    "cli:7:check:3:codex:1:stopped".to_owned(),
                    "check-codex".to_owned(),
                    "7 check 3 codex".to_owned()
                ),
            ]
        );
        assert!(is_cli_role("check-opus"));
        assert!(!is_cli_role("review"));
        assert!(!is_cli_role("own-codex"));
    }

    /// A work outside steps (#9184) keeps its rows under item `@<qref>`; any
    /// other name that is no step's is still refused.
    #[test]
    fn a_work_row_is_charged_to_its_work() {
        let rows =
            parse_usage("u", &file(&[row(&[("step", "@q6"), ("round", "2")])])).expect("parses");
        assert_eq!(rows[0].key(), "cli:@q6:review:2:codex:1:ok");
        assert_eq!(rows[0].description(), "@q6 review 2 codex");
        let priced = price_usage(&rows, &shipped()).expect("priced");
        assert_eq!(priced[0].item, "@q6");
        for bad in ["@s1", "@q06", "@"] {
            assert!(
                parse_usage("u", &file(&[row(&[("step", bad)])])).is_err(),
                "{bad}"
            );
        }
    }

    /// Acceptance 5: a `cli:` row fills every column of the agents table.
    #[test]
    fn a_cli_row_renders_every_column_of_the_agents_table() {
        let text = file(&[row(&[
            ("reviewer", "opus"),
            ("model", "claude-opus-5-5"),
            ("cache_write", "50"),
            ("cache_write_1h", "20"),
            ("billing", "metered"),
        ])]);
        let rows = parse_usage("u", &text).expect("parses");
        let priced = price_usage(&rows, &shipped()).expect("priced");
        let rendered = render_agents("K", 3, &priced, None);
        let mut lines = rendered.lines();
        assert_eq!(lines.next(), Some("table agents"));
        let header: Vec<&str> = lines.next().expect("header").split('\t').collect();
        assert_eq!(header.join("\t"), AGENTS_HEADER);
        let cells: Vec<&str> = lines.next().expect("row").split('\t').collect();
        let cell: BTreeMap<&str, &str> = header.iter().copied().zip(cells).collect();
        let expected = [
            ("key", "cli:7:review:1:opus:1:ok"),
            ("agent", "-"),
            ("item", "7"),
            ("role", "review-opus"),
            ("model", "claude-opus-5-5"),
            ("requests", "1"),
            ("over_200k", "0"),
            ("peak", "190"),
            ("input", "100"),
            ("output", "30"),
            ("cache_read", "40"),
            ("write_5m", "30"),
            ("write_1h", "20"),
            ("rewrites", "0"),
            ("rewritten", "0"),
            ("starts", "1"),
            ("notices", "0"),
            ("first", START),
            ("last", END),
            ("cost", "0.0013"),
            ("description", "7 review opus"),
            ("to_150k", "-"),
            ("to_200k", "-"),
            ("to_250k", "-"),
            ("past_250k", "-"),
            ("opening", "-"),
            ("written_at", "-"),
            ("first_id", "-"),
            ("last_id", "-"),
            ("held_ids", "-"),
            ("billing", "metered"),
        ];
        assert_eq!(cell, expected.into_iter().collect());
    }

    /// Rule 5: a total's line, its file name, and a baseline that takes
    /// the highest total of its own thread field by field.
    #[test]
    fn a_thread_total_round_trips_and_sets_the_baseline() {
        let total = PanelUsage {
            input: 10,
            cache_read: 4,
            cache_write: 1,
            output: 3,
            reasoning: 2,
            ..PanelUsage::default()
        };
        let line = total_line("thread-1", &total);
        // The input cell holds the cache write too, as every version wrote it.
        assert_eq!(line, "thread-1\t11\t4\t1\t3\t2");
        assert_eq!(
            parse_total(&format!("{line}\n")),
            Some(("thread-1".to_owned(), total))
        );
        assert_eq!(parse_total("thread-1\t1\t2"), None);
        assert_eq!(parse_total(&format!("{line}\n{line}\n")), None);
        let name = total_file_name(Role::Check, "3", 2, Some(Cli::Cursor), &line);
        let digest = name
            .strip_prefix("usage-check-3-codex-2-for-cursor-")
            .and_then(|rest| rest.strip_suffix(".md"))
            .unwrap_or_else(|| panic!("{name}"));
        assert_eq!(digest.len(), 12, "{name}");
        assert!(crate::implement_epic::rounds::is_codex_total(&name));
        let other = total_file_name(
            Role::Check,
            "3",
            2,
            Some(Cli::Cursor),
            "thread-1\t12\t4\t1\t3\t2",
        );
        assert_ne!(name, other, "two totals of one call keep two files");
        let later = "thread-1\t21\t2\t1\t9\t2\n";
        let elsewhere = "thread-2\t99\t99\t99\t99\t99\n";
        assert_eq!(
            baseline("thread-1", [line.as_str(), later, elsewhere, "junk"]),
            PanelUsage {
                input: 20,
                cache_read: 4,
                cache_write: 1,
                output: 9,
                reasoning: 2,
                ..PanelUsage::default()
            }
        );
        assert_eq!(baseline("thread-3", [line.as_str()]), PanelUsage::default());
    }
}
