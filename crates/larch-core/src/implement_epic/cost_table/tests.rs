#[cfg(test)]
mod cost_table_tests {
    use super::super::*;
    use std::collections::BTreeMap;

    /// A row keyed under session `key`, charged to `item` as `role`.
    fn row(key: &str, item: &str, role: &str, cost: u64, columns: &[(&str, &str)]) -> CostRow {
        let columns: BTreeMap<String, String> = columns
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        CostRow {
            key: key.to_owned(),
            item: item.to_owned(),
            role: role.to_owned(),
            cost,
            description: format!("{item} {role}"),
            columns,
            ..CostRow::default()
        }
    }

    fn step(name: &str, lines: Option<u64>) -> StepInput {
        StepInput {
            name: name.to_owned(),
            state: StepState::Done,
            issue: Some(format!("o/widgets#{}", name.trim_start_matches('s'))),
            prs: vec![format!("o/widgets#1{}", name.trim_start_matches('s'))],
            kind: "-".to_owned(),
            lines,
            counts: [Some(1), Some(0), Some(0), Some(0), None],
        }
    }

    #[test]
    fn ratios_round_half_up_and_references_are_shortened() {
        assert_eq!(ratio(5, 10, 0), "1");
        assert_eq!(ratio(1, 8, 2), "0.13");
        assert_eq!(ratio(41_000, DOLLAR, 2), "4.10");
        assert_eq!(short_reference("g/sub/widgets!3"), "widgets!3");
        assert_eq!(short_reference("o/widgets#12"), "widgets#12");
        assert_eq!(thousands(1499), 1);
        assert_eq!(thousands(1500), 2);
    }

    #[test]
    fn an_even_median_is_the_mean_of_the_middle_two_in_numeric_order() {
        // 9.50 sorts before 10.53 by number, not by text.
        let mut values = vec![105_300, 95_000, 200_000, 10_000];
        let (mean, median) = mean_median(&mut values, DOLLAR).expect("figures");
        assert_eq!(median.show(2), "10.02");
        assert_eq!(mean.show(2), "10.26");
        assert!(mean_median(&mut [], DOLLAR).is_none());
    }

    #[test]
    fn columns_align_with_two_spaces_and_no_trailing_space() {
        let table = vec![
            vec!["a".to_owned(), "bb".to_owned(), "c".to_owned()],
            vec!["ddd".to_owned(), String::new(), String::new()],
        ];
        assert_eq!(align(&table), ["a    bb  c", "ddd"]);
    }

    #[test]
    fn a_session_table_counts_its_steps_and_its_shared_rows() {
        let key = "K";
        let rows = vec![
            row("K", "-", "loop", 10_000, &[]),
            row("K.1", "1", "session", 20_000, &[]),
            row(
                "K.1",
                "s1",
                "own",
                30_000,
                &[
                    ("peak", "151500"),
                    ("over_200k", "0"),
                    ("to_200k", "2"),
                    ("to_250k", "0"),
                    ("past_250k", "0"),
                ],
            ),
            row("K.1", "s1", "fix", 5_000, &[]),
            row("K.1", "-", "other", 1_000, &[]),
        ];
        let inputs = Inputs {
            own: key.to_owned(),
            sessions: vec![Charged {
                key: key.to_owned(),
                rows,
                floor: None,
                whole_loop: false,
            }],
            started: vec!["s1".to_owned(), "s2".to_owned()],
            prices_read: Some("2026-12-01".to_owned()),
            steps: vec![step("s1", Some(100)), step("s2", None), step("s3", None)],
            ..Inputs::default()
        };
        let lines = render(&inputs);
        assert_eq!(
            lines[0],
            "Each step's cost, over session K; no cost recorded for step s2 (its dollars -) (dollars at list prices read 2026-12-01; k: thousands of tokens):"
        );
        let body = lines.join("\n");
        assert!(body.contains("\ns1  "), "{body}");
        assert!(!body.contains("\ns3  "), "{body}");
        let cells = |label: &str| -> Vec<String> {
            lines
                .iter()
                .find(|line| line.starts_with(&format!("{label}  ")))
                .expect(label)
                .split("  ")
                .filter(|cell| !cell.is_empty())
                .map(|cell| cell.trim().to_owned())
                .collect()
        };
        assert_eq!(
            cells("s1"),
            [
                "s1",
                "widgets#1",
                "widgets#11",
                "-",
                "100",
                "3.50",
                "3.00",
                "0.50",
                "0.00",
                "0.00",
                "0.00",
                "1",
                "0",
                "0",
                "0",
                "-",
                "152",
                "2",
                "0",
                "0",
                "-",
                "-"
            ]
        );
        assert_eq!(
            cells("shared: the session agents"),
            ["shared: the session agents", "2.00"]
        );
        assert_eq!(
            cells("shared: the loop driver"),
            ["shared: the loop driver", "1.00"]
        );
        assert_eq!(
            cells("shared: charged to no step"),
            ["shared: charged to no step", "0.10"]
        );
        assert_eq!(cells("shared, in all"), ["shared, in all", "3.10"]);
        assert_eq!(cells("shared, a step"), ["shared, a step", "1.55"]);
        assert_eq!(
            cells("mean, the shared in"),
            ["mean, the shared in", "5.05"]
        );
        assert_eq!(cells("per 1,000 lines"), ["per 1,000 lines", "35.00"]);
        assert_eq!(
            cells("per 1,000 lines, the shared in"),
            ["per 1,000 lines, the shared in", "50.50"]
        );
    }
}
