//! The cost tables of `audit-epic-run figures` (#9223), over the fixtures of
//! `figures_tests` and over cost rows crafted in their place.

#[cfg(test)]
pub(super) mod audit_epic_run_figures_cost_tests {
    use super::super::{
        figures_tests::audit_epic_run_figures_tests::{
            Fixture, LATE_ALONE, LOOP_OF_THREE, MIGRATED, PAID_CALLS, PROTOCOL_1,
            SUBSCRIPTION_REVIEW, TWO_SESSIONS, args, cells, of_sessions, on_each_forge, printed,
            world,
        },
        read_tests::audit_epic_run_read_tests::World,
    };
    use larch_core::implement_epic::forge::ForgeKind;
    use std::{collections::BTreeSet, fs};

    /// The one session of `PAID_CALLS`.
    const PAID: &str = "20260113T080000Z-00e1";
    const FIRST: &str = "20260106T080000Z-00a1";
    const SECOND: &str = "20260107T080000Z-00b2";
    const OPUS: (&str, &str) = ("model", "claude-opus-5-6");
    const PANEL: &str = "The panel's roles: *review-*";

    /// The values of `columns` in one row of the last figures written.
    pub fn values<const N: usize>(
        world: &World,
        table: &str,
        row: &str,
        columns: [&str; N],
    ) -> [String; N] {
        let cells = cells(world);
        columns.map(|column| {
            let key = [table, row, column].map(str::to_owned);
            cells.get(&key).unwrap_or_else(|| panic!("{key:?}"))[0].clone()
        })
    }

    /// The rows of one table.
    pub fn rows(world: &World, table: &str) -> BTreeSet<String> {
        cells(world)
            .into_keys()
            .filter(|[of, ..]| of == table)
            .map(|[_, row, _]| row)
            .collect()
    }

    /// The text under one heading.
    pub fn section<'a>(shown: &'a str, heading: &str) -> &'a str {
        let (_, rest) = shown
            .split_once(&format!("# {heading}\n"))
            .unwrap_or_else(|| panic!("{heading}"));
        rest.split_once("\n#").map_or(rest, |(section, _)| section)
    }

    /// Put `rows` in the place of the cost rows: the named cells, `0` for a
    /// count that is not named and `-` for any other.
    pub fn craft(world: &World, rows: &[&[(&str, &str)]]) {
        const COUNTS: [&str; 9] = [
            "requests", "over200k", "peak", "input", "output", "read", "write5m", "write1h",
            "rewrites",
        ];
        let table = world.file("agents.tsv");
        let header = table.lines().next().expect("a header");
        let mut text = format!("{header}\n");
        for row in rows {
            let line: Vec<&str> = header
                .split('\t')
                .map(|column| {
                    let unset = if COUNTS.contains(&column) { "0" } else { "-" };
                    row.iter()
                        .find(|(name, _)| *name == column)
                        .map_or(unset, |(_, value)| *value)
                })
                .collect();
            text.push_str(&line.join("\t"));
            text.push('\n');
        }
        fs::write(world.path().join("agents.tsv"), text).expect("agents");
    }

    pub fn replace(world: &World, file: &str, from: &str, to: &str) {
        let text = world.file(file);
        assert!(text.contains(from), "{file}: {from}");
        fs::write(world.path().join(file), text.replace(from, to)).expect("a table");
    }

    #[test]
    fn every_cell_of_every_fixture_has_one_line() {
        let fixtures: [Fixture; 7] = [
            LATE_ALONE,
            TWO_SESSIONS,
            LOOP_OF_THREE,
            SUBSCRIPTION_REVIEW,
            PAID_CALLS,
            PROTOCOL_1,
            MIGRATED,
        ];
        for fixture in fixtures {
            let world = world(ForgeKind::GitHub, fixture);
            printed(&args(&world));
            // `cells` refuses a second line of a cell.
            assert!(!cells(&world).is_empty());
        }
        let world = world(ForgeKind::GitHub, PROTOCOL_1);
        printed(&args(&world));
        assert_eq!(
            rows(&world, "The dearest agents"),
            ["", " (2)", " (3)"]
                .map(|number| format!("20251220T080000Z / -{number}"))
                .into()
        );
    }

    #[test]
    fn a_sessions_shares_add_up_and_the_all_rows_close_the_table() {
        on_each_forge(TWO_SESSIONS, |world| {
            let shown = printed(&args(world));
            let table: Vec<&str> = section(&shown, "By role")
                .lines()
                .filter(|line| line.starts_with("| "))
                .skip(1)
                .collect();
            let starts = [
                format!("| `{FIRST}` | own | 2 | 110 | 14.44 | 73.9% | 7.22 |"),
                format!("| `{FIRST}` | session | 1 | 40 | 5.10 | 26.1% | 5.10 |"),
                format!("| `{SECOND}` | own | 1 | 50 | 6.40 | 64.0% | 6.40 |"),
                format!("| `{SECOND}` | session | 1 | 30 | 3.60 | 36.0% | 3.60 |"),
                "| all | own | 3 | 160 | 20.84 | 70.5% | 6.95 |".to_owned(),
                "| all | session | 2 | 70 | 8.70 | 29.5% | 4.35 |".to_owned(),
            ];
            assert_eq!(table.len(), starts.len(), "{table:?}");
            for (line, start) in table.iter().zip(&starts) {
                assert!(line.starts_with(start), "{line}");
            }
        });
    }

    #[test]
    fn one_session_alone_has_no_all_row() {
        on_each_forge(TWO_SESSIONS, |world| {
            printed(&of_sessions(world, SECOND));
            for table in ["By role", "By model"] {
                for row in rows(world, table) {
                    assert!(row.starts_with(&format!("{SECOND} / ")), "{table}: {row}");
                }
            }
        });
    }

    #[test]
    fn each_line_is_priced_by_what_is_known_of_its_requests() {
        const MODELS: (&str, &str) = ("model", "claude-opus-5-6,claude-sonnet-5-6");
        const TOKENS: [(&str, &str); 5] = [
            ("input", "100000"),
            ("output", "10000"),
            ("read", "1000000"),
            ("write5m", "100000"),
            ("write1h", "50000"),
        ];
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        let line = |role, model: (&'static str, &'static str), cost, more: &[_]| {
            let mut row = vec![("session", PAID), ("role", role), model, ("cost", cost)];
            row.extend_from_slice(more);
            row
        };
        let long = |role, cost, counts: [&'static str; 4]| {
            let [requests, large, peak, read] = counts;
            line(
                role,
                ("model", "long-100"),
                cost,
                &[
                    ("requests", requests),
                    ("over200k", large),
                    ("peak", peak),
                    ("read", read),
                ],
            )
        };
        let mut past_300 = long("over-300", "0.1200", ["2", "2", "350000", "600000"]);
        past_300[2] = ("model", "long-300");
        let crafted = [
            line("exact", OPUS, "1.7000", &TOKENS),
            line("models", MODELS, "1.2000", &TOKENS),
            long("one", "0.0600", ["1", "0", "150000", "150000"]),
            long("large", "0.1800", ["2", "2", "250000", "450000"]),
            long("least", "0.8800", ["12", "0", "190000", "2200000"]),
            long("mixed", "0.1100", ["2", "1", "250000", "300000"]),
            past_300,
            line("unpriced", ("model", "later-1"), "3.0000", &TOKENS),
            long("unknown", "0.1000", ["-", "-", "150000", "250000"]),
        ];
        craft(&world, &crafted.each_ref().map(Vec::as_slice));
        printed(&args(&world));
        for (role, by_kind, recorded, difference, not_exact) in [
            ("exact", "1.70", "1.70", "0.00", "0"),
            ("models", "1.70", "1.20", "-0.50", "1"),
            ("one", "0.06", "0.06", "0.00", "0"),
            ("large", "0.18", "0.18", "0.00", "0"),
            ("least", "0.88", "0.88", "0.00", "0"),
            ("mixed", "0.06", "0.11", "0.05", "1"),
            ("over-300", "0.12", "0.12", "0.00", "1"),
            ("unpriced", "0.00", "3.00", "3.00", "1"),
            ("unknown", "0.05", "0.10", "0.05", "1"),
            ("all", "4.75", "7.35", "2.60", "5"),
        ] {
            assert_eq!(
                values(
                    &world,
                    "By token kind",
                    role,
                    ["By kind", "Recorded", "Difference", "Not exact"]
                ),
                [by_kind, recorded, difference, not_exact],
                "{role}"
            );
        }
        assert_eq!(
            values(
                &world,
                "By token kind",
                "exact",
                [
                    "Lines",
                    "Input",
                    "Output",
                    "Cache reads",
                    "5-minute writes",
                    "1-hour writes"
                ]
            ),
            ["1", "0.40", "0.20", "0.20", "0.50", "0.40"]
        );
    }

    #[test]
    fn a_difference_under_half_a_cent_has_no_sign() {
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        let row = |role, cost| {
            [
                ("session", PAID),
                ("role", role),
                OPUS,
                ("read", "1000000"),
                ("cost", cost),
            ]
        };
        craft(&world, &[&row("under", "0.1960"), &row("over", "0.2040")]);
        printed(&args(&world));
        for role in ["under", "over"] {
            let [difference] = values(&world, "By token kind", role, ["Difference"]);
            assert_eq!(difference, "0.00", "{role}");
        }
    }

    #[test]
    fn an_exact_half_cent_rounds_one_way_in_every_column() {
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        craft(
            &world,
            &[&[
                ("session", PAID),
                ("role", "exact"),
                OPUS,
                ("input", "5250"),
                ("output", "200"),
                ("cost", "0.0250"),
            ]],
        );
        printed(&args(&world));
        let [by_kind, recorded, difference, not_exact] = values(
            &world,
            "By token kind",
            "exact",
            ["By kind", "Recorded", "Difference", "Not exact"],
        );
        assert_eq!(by_kind, recorded);
        assert_eq!([difference, not_exact], ["0.00", "0"]);
        // The same dollars read the same in the other tables.
        let row = format!("{PAID} / exact");
        assert_eq!(values(&world, "By role", &row, ["Dollars"]), [recorded]);
    }

    #[test]
    fn calls_on_a_subscription_cost_nothing_and_are_no_agents() {
        on_each_forge(SUBSCRIPTION_REVIEW, |world| {
            let shown = printed(&args(world));
            let session = "20260112T080000Z-00d1";
            for role in ["review-codex", "review-cursor", "check-codex"] {
                let row = format!("{session} / {role}");
                assert_eq!(values(world, "By role", &row, ["Dollars"]), ["0.00"]);
                assert_eq!(
                    values(world, "By token kind", role, ["Difference", "Not exact"]),
                    ["0.00", "0"]
                );
            }
            assert_eq!(
                rows(world, "The dearest agents"),
                BTreeSet::from([format!("{session} / e2")])
            );
            assert_eq!(shown.matches(PANEL).count(), 1);
            assert!(
                section(&shown, "The dearest paid CLI calls")
                    .contains("None: no CLI call was priced over $0."),
                "{shown}"
            );
        });
        let world = world(ForgeKind::GitHub, TWO_SESSIONS);
        assert!(!printed(&args(&world)).contains(PANEL));
    }

    #[test]
    fn the_ten_dearest_paid_calls_are_listed_and_all_are_counted() {
        on_each_forge(PAID_CALLS, |world| {
            let calls: Vec<(String, String)> = (0..11)
                .map(|number| {
                    let cost = if number == 0 {
                        "0.0100".to_owned()
                    } else {
                        format!("{number}.0000")
                    };
                    (format!("cli:s1:check:{number}:codex:1:ok"), cost)
                })
                .collect();
            let crafted: Vec<[(&str, &str); 5]> = calls
                .iter()
                .map(|(call, cost)| {
                    [
                        ("session", PAID),
                        ("agent", call),
                        ("role", "check-codex"),
                        ("item", "s1"),
                        ("cost", cost),
                    ]
                })
                .collect();
            let crafted: Vec<&[(&str, &str)]> = crafted.iter().map(<[_; 5]>::as_slice).collect();
            craft(world, &crafted);
            let shown = printed(&args(world));
            let table = "The dearest paid CLI calls";
            let mut listed = rows(world, table);
            assert!(listed.remove("summary"));
            assert_eq!(listed.len(), 10);
            assert!(!listed.contains(&format!("{PAID} / {}", calls[0].0)));
            assert!(
                shown.contains("\nAll the paid CLI calls: 11, 55.01 dollars.\n"),
                "{shown}"
            );
            assert_eq!(
                values(
                    world,
                    table,
                    "summary",
                    ["Paid CLI calls", "Paid CLI calls, dollars"]
                ),
                ["11", "55.01"]
            );
            assert!(section(&shown, "The dearest agents").contains("\nNone.\n"));
        });
    }

    #[test]
    fn a_calls_recorded_dollars_say_how_it_was_billed() {
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        let call = |agent, role, cost| {
            [
                ("session", PAID),
                ("agent", agent),
                ("role", role),
                ("model", "gpt-6.3-astra"),
                ("requests", "1"),
                ("read", "1000000"),
                ("cost", cost),
            ]
        };
        craft(
            &world,
            &[
                &call("cli:s1:review:1:codex:1:ok", "review-codex", "2.0000"),
                &call("cli:s1:check:2:codex:1:ok", "check-codex", "0.0000"),
            ],
        );
        printed(&args(&world));
        let columns = ["By kind", "Difference", "Not exact"];
        assert_eq!(
            values(&world, "By token kind", "review-codex", columns),
            ["0.00", "2.00", "1"]
        );
        assert_eq!(
            values(&world, "By token kind", "check-codex", columns),
            ["0.00", "0.00", "0"]
        );
    }

    #[test]
    fn work_of_no_step_names_its_question_and_a_driver_is_never_among_it() {
        on_each_forge(PAID_CALLS, |world| {
            replace(world, "state.tsv", "\ns1\t", "\n1\t");
            let row = |agent, item, role, cost, description| {
                [
                    ("session", PAID),
                    ("agent", agent),
                    ("item", item),
                    ("role", role),
                    ("cost", cost),
                    ("requests", "2"),
                    ("description", description),
                ]
            };
            craft(
                world,
                &[
                    &row("a1", "1", "session", "9.0000", "session 1"),
                    &row("a2", "1", "own", "8.0000", "1 own"),
                    &row("a3", "q2", "other", "1.0000", "answer it"),
                    &row("a4", "-", "other", "2.0000", "q3 answer the operator"),
                    &row("a5", "s9", "own", "3.0000", "q4 own"),
                    &row(
                        "cli:@q5:review:1:codex:1:ok",
                        "@q5",
                        "review-codex",
                        "0.5000",
                        "@q5 review codex",
                    ),
                ],
            );
            let shown = printed(&args(world));
            let table = "Charged to no step";
            for (agent, question) in [
                ("a3", "q2"),
                ("a4", "q3"),
                ("a5", "-"),
                ("cli:@q5:review:1:codex:1:ok", "q5"),
            ] {
                let row = format!("{PAID} / {agent}");
                assert_eq!(values(world, table, &row, ["Question"]), [question]);
            }
            assert_eq!(rows(world, table).len(), 5);
            assert_eq!(
                values(world, table, "all / -", ["Requests", "Dollars", "Question"]),
                ["8", "6.50", "-"]
            );
            assert_eq!(
                rows(world, "The drivers apart"),
                [format!("{PAID} / session"), "summary".to_owned()].into()
            );
            assert!(shown.contains("\nThe loop driver's spend: - over 0 sessions.\n"));
        });
    }

    #[test]
    fn a_loops_spend_is_the_sum_of_its_sessions_intervals() {
        on_each_forge(LOOP_OF_THREE, |world| {
            let shown = printed(&args(world));
            assert!(
                shown.contains("\nThe loop driver's spend: 1.20 over 3 sessions.\n"),
                "{shown}"
            );
            assert!(!shown.contains("repeat an earlier one's"), "{shown}");
            // The second session's interval was counted in another's row.
            replace(world, "agents.tsv", "\t0.4000\t", "\t-\t");
            let shown = printed(&args(world));
            assert!(
                shown.contains("\nThe loop driver's spend: 0.80 over 2 sessions.\n"),
                "{shown}"
            );
            let columns = ["Agents", "Dollars", "Dollars an agent"];
            assert_eq!(
                values(
                    world,
                    "By role",
                    "20260109T100000Z-00c2 / loop",
                    ["Dollars"]
                ),
                ["-"]
            );
            assert_eq!(
                values(world, "By role", "all / loop", columns),
                ["3", "≥ 0.80", "≥ 0.27"]
            );
        });
    }

    #[test]
    fn protocol_one_rows_of_one_transcript_count_the_latest_alone() {
        on_each_forge(LOOP_OF_THREE, |world| {
            replace(world, "sessions.tsv", "\t2\t", "\t1\t");
            for day in ["09", "10"] {
                let first = format!("2026-01-{day}T10:00:00Z");
                replace(world, "agents.tsv", &first, "2026-01-08T10:00:00Z");
            }
            let shown = printed(&args(world));
            assert!(
                shown.contains(
                    "\nThe loop driver's spend: 0.45 over 3 sessions.\n\n2 loop driver rows of a protocol-1 record repeat an earlier one's transcript and are counted once.\n"
                ),
                "{shown}"
            );
            for (table, row) in [("By role", "all / loop"), ("By token kind", "loop")] {
                let column = if table == "By role" {
                    "Dollars"
                } else {
                    "Recorded"
                };
                assert_eq!(values(world, table, row, [column]), ["0.45"], "{table}");
            }
            // 4.10, 4.20 and 4.30 of the session agents beside it.
            assert_eq!(
                values(world, "The drivers apart", "all / -", ["Dollars"]),
                ["13.05"]
            );
            let alone = "20260108T100000Z-00c1";
            assert_eq!(
                values(world, "By role", &format!("{alone} / loop"), ["Dollars"]),
                ["0.35"]
            );
            let shown = printed(&of_sessions(world, alone));
            assert!(shown.contains("spend: 0.35 over 1 sessions."), "{shown}");
            assert!(!shown.contains("repeat an earlier one's"), "{shown}");
        });
    }

    #[test]
    fn the_latest_row_of_a_transcript_is_told_within_one_second() {
        on_each_forge(LOOP_OF_THREE, |world| {
            replace(world, "sessions.tsv", "\t2\t", "\t1\t");
            let row = |session, last, cost| {
                [
                    ("session", session),
                    ("agent", "loop"),
                    ("role", "loop"),
                    ("first", "2026-01-08T10:00:00.250Z"),
                    ("last", last),
                    ("cost", cost),
                ]
            };
            craft(
                world,
                &[
                    &row(
                        "20260108T100000Z-00c1",
                        "2026-01-09T10:00:00.900Z",
                        "2.0000",
                    ),
                    &row(
                        "20260109T100000Z-00c2",
                        "2026-01-09T10:00:00.100Z",
                        "1.0000",
                    ),
                ],
            );
            let shown = printed(&args(world));
            assert!(shown.contains("spend: 2.00 over 2 sessions."), "{shown}");
        });
    }

    #[test]
    fn a_run_with_no_cost_row_says_so_in_every_section() {
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        craft(&world, &[]);
        let shown = printed(&args(&world));
        let (costs, _) = shown.split_once("\n## Context\n").expect("the cost tables");
        assert_eq!(
            costs.matches("No cost row in the sessions covered").count(),
            7
        );
    }

    /// #9526: $0.0149 over three agents is under half a cent each: rounded
    /// once, it is no cent.
    #[test]
    fn an_average_is_rounded_once() {
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        let row = |cost| {
            [
                ("session", PAID),
                ("role", "own"),
                ("item", "s1"),
                ("cost", cost),
            ]
        };
        let row_of = |cost| values_of(&world, &[&row(cost), &row("0.0050"), &row("0.0050")]);
        assert_eq!(row_of("0.0049"), ["0.01", "0.00"]);
        assert_eq!(row_of("0.0051"), ["0.02", "0.01"]);
        assert_eq!(row_of("≥ 0.0050"), ["≥ 0.01", "?"]);
    }

    /// The dollars of role `own` over the crafted `rows`, and those an agent.
    fn values_of(world: &World, rows: &[&[(&str, &str)]]) -> [String; 2] {
        craft(world, rows);
        printed(&args(world));
        let row = format!("{PAID} / own");
        values(world, "By role", &row, ["Dollars", "Dollars an agent"])
    }

    /// #9526: a call of unknown cost is a paid call, apart from a free one.
    #[test]
    fn a_call_of_unknown_cost_is_among_the_paid() {
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        let call = |agent, cost| {
            [
                ("session", PAID),
                ("agent", agent),
                ("role", "check-codex"),
                ("item", "s1"),
                ("cost", cost),
            ]
        };
        let known = call("cli:s1:check:1:codex:1:ok", "4.0000");
        let unknown = call("cli:s1:check:2:codex:1:ok", "?");
        let free = call("cli:s1:check:3:codex:1:ok", "0.0000");
        let table = "The dearest paid CLI calls";
        for (calls, count, dollars) in [
            (vec![known.as_slice(), &unknown, &free], "2", "≥ 4.00"),
            (vec![unknown.as_slice(), &free], "1", "?"),
        ] {
            craft(&world, &calls);
            printed(&args(&world));
            let figures = ["Paid CLI calls", "Paid CLI calls, dollars"];
            assert_eq!(values(&world, table, "summary", figures), [count, dollars]);
        }
    }
}
