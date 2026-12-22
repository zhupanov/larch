#[cfg(test)]
mod price_table_tests {
    use super::super::super::{Pricing, Request, cents, parse_prices_read_line, prices_read_line};
    use super::super::*;
    use crate::implement_epic::panel_pins::{Cli, PanelPins};

    const DATED: &str = "# Prices, read 2026-11-14.\n";

    fn table(rows: &str) -> Result<PriceTable, String> {
        PriceTable::parse(&format!("{DATED}{HEADER}\n{rows}"))
    }

    fn haiku(context: u64) -> Request {
        // Every token kind present; the context is input + read + both writes.
        let each = context / 4;
        Request {
            model: "claude-haiku-5-5".to_owned(),
            input: each,
            cache_read: each,
            write_5m: each,
            write_1h: context - 3 * each,
            output: 1_000,
            ..Request::default()
        }
    }

    /// The Codex and Cursor models the shipped `reviewers.tsv` pins, read by
    /// the one pins parser.
    fn reviewer_pins() -> Vec<String> {
        let pins = PanelPins::shipped().expect("the shipped reviewers.tsv parses");
        [Cli::Codex, Cli::Cursor]
            .into_iter()
            .flat_map(|cli| pins.models(cli))
            .collect()
    }

    #[test]
    fn the_shipped_file_parses_dated_with_its_rows_per_pin() {
        let shipped = PriceTable::shipped().expect("the shipped prices.tsv parses");
        assert_eq!(shipped.read_date(), "2026-12-21");
        let pins = reviewer_pins();
        assert!(pins.len() >= 2, "a Codex and a Cursor pin: {pins:?}");
        for model in pins {
            let rate = shipped
                .lookup(&model, Billing::Subscription)
                .unwrap_or_else(|why| panic!("reviewers.tsv pins {model}: {why}"));
            assert_eq!(rate.cost(&haiku(1_000_000)), 0, "{model}");
        }
        // Codex runs on a subscription or an API key, so its pins need both.
        for model in PanelPins::shipped().expect("pins").models(Cli::Codex) {
            shipped
                .lookup(&model, Billing::Metered)
                .unwrap_or_else(|why| panic!("reviewers.tsv pins {model}: {why}"));
        }
        assert_eq!(
            shipped.lookup("gpt-6.3-astra", Billing::Metered),
            Ok(Rate {
                input: 8_000_000,
                output: 40_000_000,
                cache_read: 400_000,
                write_5m: 10_000_000,
                write_1h: 20_000_000,
                long: None,
            })
        );
        for (model, price) in super::super::super::PRICES {
            let rate = shipped.lookup(model, Billing::Metered).expect(model);
            assert_eq!(
                (
                    rate.input,
                    rate.output,
                    rate.cache_read,
                    rate.write_5m,
                    rate.write_1h
                ),
                (
                    price.input,
                    price.output,
                    price.cache_read,
                    price.write_5m,
                    price.write_1h
                ),
                "{model} keeps protocol 1's rates"
            );
        }
    }

    #[test]
    fn the_shipped_file_prices_the_claude_5_6_models() {
        let shipped = PriceTable::shipped().expect("shipped");
        for (model, input, output, cache_read, write_5m, write_1h) in [
            (
                "claude-opus-5-6",
                4_000_000,
                20_000_000,
                200_000,
                5_000_000,
                8_000_000,
            ),
            (
                "claude-sonnet-5-6",
                2_000_000,
                10_000_000,
                100_000,
                2_500_000,
                4_000_000,
            ),
        ] {
            let expected = Rate {
                input,
                output,
                cache_read,
                write_5m,
                write_1h,
                long: None,
            };
            assert_eq!(
                shipped.lookup(model, Billing::Metered),
                Ok(expected),
                "{model}"
            );
        }
    }

    #[test]
    fn a_long_context_prices_the_whole_request_at_the_factor() {
        let shipped = PriceTable::shipped().expect("shipped");
        let rate = shipped
            .lookup("claude-haiku-5-5", Billing::Metered)
            .expect("haiku");
        let base = Rate { long: None, ..rate };
        let over = haiku(100_001);
        assert_eq!(over.context(), 100_001);
        assert_eq!(rate.cost(&over), 5 * base.cost(&over));
        for kind in 0..5 {
            let mut one = Request {
                model: over.model.clone(),
                input: 100_001,
                ..Request::default()
            };
            // The same context, but only one kind of token priced apart.
            match kind {
                0 => {}
                1 => one.output = 7,
                2 => (one.input, one.cache_read) = (1, 100_000),
                3 => (one.input, one.write_5m) = (1, 100_000),
                _ => (one.input, one.write_1h) = (1, 100_000),
            }
            assert_eq!(rate.cost(&one), 5 * base.cost(&one), "kind {kind}");
        }
        let at = haiku(100_000);
        assert_eq!(at.context(), 100_000);
        assert_eq!(rate.cost(&at), base.cost(&at), "exactly `over`: base price");
    }

    #[test]
    fn protocol_one_keeps_the_one_hour_write_surcharge() {
        let over = haiku(100_001);
        let compiled = over.priced(&Pricing::Compiled).expect("priced");
        assert_eq!(compiled, over.cost().expect("priced"));
        let table = Pricing::Table(PriceTable::shipped().expect("shipped"));
        let whole = over.priced(&table).expect("priced");
        assert!(compiled < whole, "{compiled} < {whole}");
        // Version 58's figure: only the 1-hour writes at 5 times their rate.
        let expected = u128::from(over.input) * 100_000
            + u128::from(over.output) * 500_000
            + u128::from(over.cache_read) * 10_000
            + u128::from(over.write_5m) * 125_000
            + u128::from(over.write_1h) * 200_000 * 5;
        assert_eq!(compiled, expected);
    }

    #[test]
    fn lookups_by_model_and_billing_mode() {
        let shipped = PriceTable::shipped().expect("shipped");
        assert_eq!(
            shipped
                .lookup("gpt-6.3-astra", Billing::Subscription)
                .map(|rate| rate.cost(&haiku(500))),
            Ok(0)
        );
        assert_eq!(
            shipped.lookup("gpt-0.1-unpriced", Billing::Metered),
            Err("model gpt-0.1-unpriced (metered): add its row to prices.tsv".to_owned())
        );
        assert_eq!(
            shipped.lookup("claude-opus-5-5[1m]", Billing::Metered),
            shipped.lookup("claude-opus-5-5", Billing::Metered)
        );
        let pricing = Pricing::Table(shipped);
        let opus = Request {
            model: "claude-opus-5-5[1m]".to_owned(),
            input: 1_000_000,
            ..Request::default()
        };
        assert_eq!(opus.priced(&pricing).map(cents), Ok(400));
        let unknown = Request {
            model: "claude-mystery-1".to_owned(),
            ..Request::default()
        };
        assert_eq!(
            unknown.priced(&pricing),
            Err("model claude-mystery-1 (metered): add its row to prices.tsv".to_owned())
        );
    }

    #[test]
    fn another_file_prices_its_own_models() {
        let custom =
            table("gpt-6.3-astra\tmetered\t1.25\t10\t0.125\t0\t0\t-\t-\n").expect("custom table");
        let rate = custom
            .lookup("gpt-6.3-astra", Billing::Metered)
            .expect("priced");
        assert_eq!(
            (rate.input, rate.output, rate.cache_read),
            (1_250_000, 10_000_000, 125_000)
        );
        assert!(custom.lookup("claude-opus-5-5", Billing::Metered).is_err());
        let half = table("m\tmetered\t1\t1\t1\t1\t1\t10\t1.5\n").expect("fractional factor");
        let rate = half.lookup("m", Billing::Metered).expect("m");
        let request = Request {
            input: 11,
            ..Request::default()
        };
        assert_eq!(rate.cost(&request), 11 * 1_000_000 * 3 / 2);
    }

    #[test]
    fn faults_are_refused_with_their_line_numbers() {
        let row = "m\tmetered\t1\t1\t1\t1\t1\t-\t-";
        for (text, fault) in [
            (format!("{DATED}{row}\n"), "line 2: the header is not"),
            (
                format!("{DATED}{HEADER}\nm\tmetered\t1\t1\t1\t1\t1\t-\n"),
                "line 3: 8 fields, not 9",
            ),
            (
                format!("{DATED}{HEADER}\nm\tapi\t1\t1\t1\t1\t1\t-\t-\n"),
                "line 3: mode `api` is not `metered` or `subscription`",
            ),
            (
                format!("{DATED}{HEADER}\nm\tmetered\t-1\t1\t1\t1\t1\t-\t-\n"),
                "line 3: input `-1` is not a non-negative decimal",
            ),
            (
                format!("{DATED}{HEADER}\nm\tmetered\t1\t1\t1\t1\t1\t100\t-\n"),
                "line 3: over `100` and factor `-` must both be `-` or both numbers",
            ),
            (
                format!("{DATED}{HEADER}\nm\tmetered\t1\t1\t1\t1\t1\t0\t5\n"),
                "line 3: over `0` is not a whole number of at least 1",
            ),
            (
                format!("{DATED}{HEADER}\nm\tmetered\t1\t1\t1\t1\t1\t9\t0\n"),
                "line 3: factor `0` is not a decimal greater than 0",
            ),
            (
                format!("{DATED}{HEADER}\n{row}\n{row}\n"),
                "line 4: m metered is priced twice",
            ),
            (
                format!("{DATED}{HEADER}\nm\tsubscription\t0\t0.01\t0\t0\t0\t-\t-\n"),
                "line 3: m subscription has a price other than 0",
            ),
            (
                format!("# Prices, undated.\n{HEADER}\n{row}\n"),
                "no comment line names the date the prices were read",
            ),
            (
                format!("# Prices, read 2026-02-30.\n{HEADER}\n{row}\n"),
                "no comment line names the date the prices were read",
            ),
            (DATED.to_owned(), "no header"),
        ] {
            let refused = PriceTable::parse(&text).expect_err(&text);
            assert!(refused.contains(fault), "{refused} should name {fault}");
        }
        // Every fault is named, not only the first.
        let refused = PriceTable::parse(&format!(
            "{HEADER}\nm\tapi\t1\t1\t1\t1\t1\t-\t-\nn\tmetered\t1.1234567\t1\t1\t1\t1\t-\t-\n"
        ))
        .expect_err("faults");
        assert!(refused.contains("line 2: mode `api`"), "{refused}");
        assert!(refused.contains("line 3: input `1.1234567`"), "{refused}");
        assert!(
            refused.contains("no comment line names the date"),
            "{refused}"
        );
    }

    #[test]
    fn the_first_read_date_counts_and_is_recorded() {
        let text = format!(
            "# bread 2025-01-01 is no date\n# Prices read 2026-11-14.\n# Corrected, read 2026-12-01.\n{HEADER}\n"
        );
        let table = PriceTable::parse(&text).expect("table");
        assert_eq!(table.read_date(), "2026-11-14");
        assert_eq!(
            prices_read_line(table.read_date()),
            "prices read 2026-11-14"
        );
        assert_eq!(
            parse_prices_read_line("prices read 2026-11-14"),
            Some("2026-11-14".to_owned())
        );
        assert_eq!(parse_prices_read_line("prices read soon"), None);
    }
}
