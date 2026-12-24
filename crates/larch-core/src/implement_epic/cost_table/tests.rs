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
            cost: Amount::Known(cost.into()),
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
                ..Charged::default()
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

    /// Work outside steps (#9184) gets its own row, `@<qref>`, after the
    /// steps, its agents and its CLI calls together; it is no step's and
    /// no shared cost.
    #[test]
    fn a_work_outside_steps_is_its_own_item() {
        let key = "K";
        let rows = vec![
            row("K.1", "s1", "own", 30_000, &[]),
            row("K.2", "@q6", "review", 12_000, &[]),
            row(
                "cli:@q6:review:1:codex:1:ok",
                "@q6",
                "review-codex",
                3_000,
                &[("input", "2000"), ("cache_read", "0"), ("output", "1000")],
            ),
            row("K.3", "-", "other", 1_000, &[]),
        ];
        let inputs = Inputs {
            own: key.to_owned(),
            sessions: vec![Charged {
                key: key.to_owned(),
                rows,
                ..Charged::default()
            }],
            started: vec!["s1".to_owned()],
            steps: vec![step("s1", Some(100)), step("q6", None)],
            ..Inputs::default()
        };
        let lines = render(&inputs);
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
        let work = cells("@q6");
        assert_eq!(
            work[..6],
            ["@q6", "-", "-", "work", "-", "1.50"],
            "{work:?}"
        );
        assert_eq!(work.last().map(String::as_str), Some("-"));
        assert_eq!(work[work.len() - 2], "2/0/1");
        // The step named q6 is not charged the work's cost.
        assert!(
            !lines.iter().any(|line| line.starts_with("q6  ")),
            "{lines:?}"
        );
        assert_eq!(
            cells("shared: charged to no step"),
            ["shared: charged to no step", "0.10"]
        );
        // The mean is the steps' alone: s1's 3.00.
        assert_eq!(cells("mean")[2], "3.00");
    }

    /// Whole-transcript loop rows fold by transcript: the same `first`, and
    /// the same `first_id` when both rows have one. Interval rows sum.
    #[test]
    fn whole_transcript_loop_rows_fold_by_transcript() {
        let looped = |key: &str, cost: u64, first: &str, last: &str, id: &str| {
            let mut row = row(key, "-", "loop", cost, &[("first_id", id)]);
            row.first = first.to_owned();
            row.last = last.to_owned();
            row
        };
        let session = |key: &str, row: CostRow, whole_loop: bool| Charged {
            key: key.to_owned(),
            rows: vec![row],
            whole_loop,
            ..Charged::default()
        };
        let t1 = "2026-01-01T00:00:00Z";
        let t2 = "2026-01-02T00:00:00Z";
        let inputs = Inputs {
            all: true,
            sessions: vec![
                // Transcript 1: a version-58 row with no id, then two with it.
                session(
                    "A",
                    looped("A", 10_000, t1, "2026-01-01T01:00:00Z", "-"),
                    true,
                ),
                session(
                    "B",
                    looped("B", 20_000, t1, "2026-01-01T02:00:00Z", "r1"),
                    true,
                ),
                session(
                    "C",
                    looped("C", 30_000, t1, "2026-01-01T03:00:00Z", "r1"),
                    true,
                ),
                // The same first time but another first request: transcript 2.
                session(
                    "D",
                    looped("D", 4_000, t1, "2026-01-01T04:00:00Z", "r9"),
                    true,
                ),
                // Transcript 3, alone: counted, named in no clause.
                session(
                    "E",
                    looped("E", 5_000, t2, "2026-01-02T01:00:00Z", "r2"),
                    true,
                ),
                // An interval row: summed.
                session(
                    "F",
                    looped("F", 600, t2, "2026-01-02T02:00:00Z", "r3"),
                    false,
                ),
            ],
            ..Inputs::default()
        };
        let (spend, clauses) = loop_spend(&inputs);
        assert_eq!(spend, Amount::Known(30_000 + 4_000 + 5_000 + 600));
        assert_eq!(
            clauses,
            [
                "the loop driver of the version-58 sessions A, B, C from its newest row (session C's)"
            ]
        );
    }

    fn charged(key: &str, rows: Vec<CostRow>, missing: &[&str]) -> Charged {
        Charged {
            key: key.to_owned(),
            rows,
            missing: missing.iter().map(|what| (*what).to_owned()).collect(),
            ..Charged::default()
        }
    }

    /// The dollars of the row `label`: the `Dollars` cell of a step or work,
    /// the only cell of a shared row.
    fn shown(inputs: &Inputs, label: &str) -> String {
        let lines = render(inputs);
        let line = lines
            .iter()
            .find(|line| line.starts_with(&format!("{label}  ")))
            .unwrap_or_else(|| panic!("no {label}: {lines:?}"));
        let cells: Vec<&str> = line
            .split("  ")
            .map(str::trim)
            .filter(|cell| !cell.is_empty())
            .collect();
        (*cells.get(DOLLARS).unwrap_or(&cells[1])).to_owned()
    }

    #[test]
    fn a_work_beside_an_incomplete_session_is_at_least_what_is_shown() {
        let work = || vec![row("A.1", "@q6", "own", 12_000, &[])];
        let inputs = |second: Charged| Inputs {
            sessions: vec![charged("A", work(), &[]), second],
            ..Inputs::default()
        };
        let whole = inputs(charged("B", Vec::new(), &[]));
        assert_eq!(shown(&whole, "@q6"), "1.20");
        let short = inputs(charged("B", Vec::new(), &["a costs comment"]));
        assert_eq!(shown(&short, "@q6"), "≥ 1.20");
    }

    #[test]
    fn an_unpriced_own_session_leaves_the_shared_rows_lacking() {
        let mut inputs = Inputs {
            own: "B".to_owned(),
            own_unpriced: true,
            started: vec!["s1".to_owned()],
            steps: vec![step("s1", None)],
            ..Inputs::default()
        };
        let labels = [
            "shared: the session agents",
            "shared, in all",
            "shared, a step",
        ];
        for label in labels {
            assert_eq!(shown(&inputs, label), "?", "{label}");
        }
        let rows = vec![row("A.1", "1", "session", 20_000, &[])];
        inputs.sessions = vec![charged("A", rows, &[])];
        for label in labels {
            assert_eq!(shown(&inputs, label), "≥ 2.00", "{label}");
        }
    }

    #[test]
    fn what_two_sessions_recorded_counts_once() {
        let own = |key: &str, agent: &str, first_id: &str, cost: u64| {
            let ids = [
                ("agent", agent),
                ("first_id", first_id),
                ("last_id", "msg_9"),
            ];
            CostRow {
                first: "2026-01-01T00:01:00Z".to_owned(),
                last: "2026-01-01T00:02:00Z".to_owned(),
                ..row(key, "s1", "own", cost, &ids)
            }
        };
        let two = |one: CostRow, other: CostRow| Inputs {
            all: true,
            sessions: vec![charged("A", vec![one], &[]), charged("B", vec![other], &[])],
            steps: vec![step("s1", None)],
            ..Inputs::default()
        };
        let first = || own("A.1", "a", "msg_1", 20_000);
        for (other, dollars) in [
            (own("B.2", "a", "msg_1", 20_000), "2.00"),
            (own("B.2", "a", "msg_1", 10_000), "≥ 2.00"),
            (own("B.2", "b", "msg_1", 20_000), "2.00"),
            (own("B.2", "b", "msg_1", 30_000), "≥ 3.00"),
            (own("B.2", "b", "msg_2", 30_000), "5.00"),
            // An older record that names no agent.
            (own("B.2", "-", "-", 30_000), "≥ 3.00"),
        ] {
            let table = two(first(), other.clone());
            assert_eq!(shown(&table, "s1"), dollars, "{other:?}");
        }
        // Charged to two steps it is neither's, and counts once beside them.
        let other = CostRow {
            item: "s2".to_owned(),
            ..own("B.2", "a", "msg_1", 30_000)
        };
        let mut table = two(first(), other);
        table.steps.push(step("s2", None));
        for step in ["s1", "s2"] {
            assert_eq!(shown(&table, step), "?");
        }
        assert_eq!(shown(&table, "shared, in all"), "3.00");
    }
}
