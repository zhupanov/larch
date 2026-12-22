//! The context tables of `audit-epic-run figures` (#9224), over the fixtures
//! of `figures_tests` and over cost rows and timeline lines crafted in their
//! place.

#[cfg(test)]
mod audit_epic_run_figures_context_tests {
    use super::super::{
        figures_cost_tests::audit_epic_run_figures_cost_tests::{craft, rows, section, values},
        figures_tests::audit_epic_run_figures_tests::{
            LOOP_OF_THREE, PAID_CALLS, PROTOCOL_1, TWO_SESSIONS, args, cells, of_sessions,
            on_each_forge, printed, world,
        },
        read_tests::audit_epic_run_read_tests::World,
    };
    use larch_core::implement_epic::forge::ForgeKind;
    use std::{collections::BTreeSet, fs};

    /// The sessions of `TWO_SESSIONS`, and of `LOOP_OF_THREE`.
    const FIRST: &str = "20260106T080000Z-00a1";
    const SECOND: &str = "20260107T080000Z-00b2";
    const LOOP: [&str; 3] = [
        "20260108T100000Z-00c1",
        "20260109T100000Z-00c2",
        "20260110T100000Z-00c3",
    ];
    /// The one session of `PAID_CALLS`, and its owner's prices: $0.20 a
    /// million tokens read, $5 and $8 written.
    const PAID: &str = "20260113T080000Z-00e1";
    const OPUS: (&str, &str) = ("model", "claude-opus-5-6");
    const BANDS: [(&str, &str); 4] = [
        ("to150k", "10"),
        ("to200k", "0"),
        ("to250k", "0"),
        ("past250k", "0"),
    ];
    const WRITTEN_AGAIN: &str = "Written again, by session";
    const PAST_LIMIT: &str = "Agents past the fixer limit (150,000)";
    const STARTED_AGAIN: &str = "Agents started more than once";
    const BY_CONTEXT: &str = "Requests by context";
    const BY_OPERATION: &str = "Contexts written again, by the operation before";
    const HEAD: &str = "1111111111111111111111111111111111111111";

    /// An owner's row of `PAID_CALLS`' session, with `more` cells in the place
    /// of its own.
    fn owner<'a>(agent: &'a str, more: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
        let mut row = more.to_vec();
        row.extend([
            ("session", PAID),
            ("agent", agent),
            ("role", "own"),
            ("item", "s1"),
            OPUS,
            ("requests", "10"),
            ("cost", "1.0000"),
            ("first", "2026-01-13T08:00:00Z"),
            ("last", "2026-01-13T18:00:00Z"),
        ]);
        row
    }

    fn craft_rows(world: &World, rows: &[Vec<(&str, &str)>]) {
        let rows: Vec<&[(&str, &str)]> = rows.iter().map(Vec::as_slice).collect();
        craft(world, &rows);
    }

    /// Put `lines` (time of the day, phase, text) of step `s1` in the place of
    /// the timeline.
    fn log(world: &World, lines: &[(&str, &str, &str)]) {
        let table = world.file("timeline.tsv");
        let header = table.lines().next().expect("a header");
        let mut text = format!("{header}\n");
        for (time, phase, words) in lines {
            let line: Vec<String> = header
                .split('\t')
                .map(|column| match column {
                    "session" => PAID.to_owned(),
                    "label" => "s1".to_owned(),
                    "time" => format!("2026-01-13T{time}Z"),
                    "phase" => (*phase).to_owned(),
                    "text" => (*words).to_owned(),
                    other => panic!("{other}"),
                })
                .collect();
            text.push_str(&line.join("\t"));
            text.push('\n');
        }
        fs::write(world.path().join("timeline.tsv"), text).expect("timeline");
    }

    #[test]
    fn the_drivers_have_no_fixer_limit_and_each_role_its_bands() {
        on_each_forge(LOOP_OF_THREE, |world| {
            let shown = printed(&args(world));
            let contexts: Vec<&str> = section(&shown, "Context")
                .lines()
                .filter(|line| line.starts_with("| "))
                .skip(1)
                .collect();
            let starts = [
                "| own | 3 | 180 | 0 (0.0%) | 130000 | 130000 | 0 | 3 | 90000 | 0.72 | - |",
                "| session | 3 | 96 | 6 (6.2%) | 210000 | 200000 | - | 0 | 0 | 0.00 | - |",
                "| loop | 3 | 18 | 0 (0.0%) | 53000 | 52000 | - | 1 | 30000 | 0.24 | - |",
            ];
            assert_eq!(contexts.len(), starts.len(), "{contexts:?}");
            for (line, start) in contexts.iter().zip(starts) {
                assert!(line.starts_with(start), "{line}");
            }
            let bands = [
                "Agents counted",
                "Requests",
                "Under 150k",
                "150k to 200k",
                "200k to 250k",
                "250k or more",
                "Past the limit",
            ];
            for (role, counts) in [
                ("own", ["3", "180", "180", "0", "0", "0", "0.0%"]),
                ("session", ["3", "96", "90", "0", "6", "0", "0.0%"]),
                ("loop", ["3", "18", "18", "0", "0", "0", "0.0%"]),
            ] {
                assert_eq!(values(world, BY_CONTEXT, role, bands), counts, "{role}");
            }
            let mut told: BTreeSet<String> = LOOP
                .iter()
                .flat_map(|session| {
                    ["own", "session", "loop"].map(|role| format!("{session} / {role}"))
                })
                .collect();
            told.extend(["all / own", "all / session", "all / loop"].map(str::to_owned));
            assert_eq!(rows(world, "Notice turns"), told);
        });
    }

    #[test]
    fn a_protocol_one_record_keeps_its_peaks_and_has_no_bands() {
        on_each_forge(PROTOCOL_1, |world| {
            let shown = printed(&args(world));
            for (table, sentence) in [
                (
                    BY_CONTEXT,
                    "None counted: every agent was recorded before its bands.",
                ),
                (
                    BY_OPERATION,
                    "None counted: every owner was recorded before its rewrite times.",
                ),
            ] {
                assert_eq!(section(&shown, table).trim(), sentence);
            }
            let columns = [
                "Largest peak",
                "Written again",
                "Tokens written again",
                "Their cost, estimated",
                "Waits, priced",
            ];
            assert_eq!(
                values(world, "Context", "session", columns),
                ["212000", "1", "-", "-", "-"]
            );
            assert_eq!(
                values(world, "Context", "own", columns),
                ["99000", "0", "-", "-", "-"]
            );
        });
    }

    #[test]
    fn the_loop_driver_of_a_protocol_one_record_is_counted_once() {
        let world = world(ForgeKind::GitHub, PROTOCOL_1);
        let session = "20251220T080000Z";
        let row = |last, requests| {
            vec![
                ("session", session),
                ("agent", "loop"),
                ("role", "loop"),
                ("requests", requests),
                ("peak", "50000"),
                ("notices", "1"),
                ("cost", "1.0000"),
                ("first", "2025-12-20T08:00:00Z"),
                ("last", last),
            ]
        };
        craft_rows(
            &world,
            &[
                row("2025-12-20T09:00:00Z", "6"),
                row("2025-12-20T10:00:00Z", "9"),
            ],
        );
        printed(&args(&world));
        assert_eq!(
            values(&world, "Context", "loop", ["Agents", "Requests"]),
            ["1", "9"]
        );
    }

    #[test]
    fn a_wait_is_priced_by_the_owners_mean_context() {
        let reading = "context go-on 80000 9: s1 own";
        let wait = format!("acme/app#1 {HEAD}");
        on_each_forge(PAID_CALLS, |world| {
            craft_rows(
                world,
                &[
                    owner("e2", &[("peak", "80000")]),
                    owner("e3", &[("peak", "90000")]),
                ],
            );
            // 20 minutes past a reading, 5 minutes, and one that never ended.
            log(
                world,
                &[
                    ("09:00:00", "wait", &wait),
                    ("09:00:06", "note", reading),
                    ("09:20:00", "pipeline", "green"),
                    ("10:00:00", "wait", &wait),
                    ("10:05:00", "pipeline", "green"),
                    ("11:00:00", "wait", &wait),
                    ("11:30:00", "note", reading),
                ],
            );
            let at = |column: &str| {
                let key = ["Context", "own", column].map(str::to_owned);
                cells(world).get(&key).expect("a cell").clone()
            };
            let costs = format!("costs:{PAID}");
            let waits = |figure: &str| {
                [
                    figure.to_owned(),
                    PAID.to_owned(),
                    format!("{costs},timeline:{PAID}"),
                ]
            };
            printed(&args(world));
            assert_eq!(at("Waits, priced"), waits("0.17 (0:25:00)"));
            assert_eq!(at("Mean peak")[0], "85000");
            assert_eq!(at("Mean peak")[2], costs);

            log(
                world,
                &[("11:00:00", "wait", &wait), ("11:30:00", "note", reading)],
            );
            printed(&args(world));
            // The wait line tells that there was a wait and no time for it.
            assert_eq!(at("Waits, priced"), waits("-"));
            log(world, &[("11:00:00", "pipeline", "green")]);
            printed(&args(world));
            assert_eq!(at("Waits, priced")[2], costs);
        });
    }

    #[test]
    fn peaks_that_add_up_past_a_u64_have_one_mean() {
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        let peak = [("peak", "10000000000000000000")];
        craft_rows(&world, &[owner("e2", &peak), owner("e3", &peak)]);
        let wait = format!("acme/app#1 {HEAD}");
        log(
            &world,
            &[
                ("09:00:00", "wait", &wait),
                ("09:05:00", "pipeline", "green"),
            ],
        );
        printed(&args(&world));
        assert_eq!(
            values(&world, "Context", "own", ["Mean peak", "Waits, priced"]),
            // 300 / 150 x the mean x 0.20 / 1,000,000
            ["10000000000000000000", "4000000000000.00 (0:05:00)"]
        );
    }

    #[test]
    fn a_context_written_again_costs_the_write_prices_in_the_rows_own_mix() {
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        let row = |agent, role, short, long, rewritten| {
            owner(
                agent,
                &[
                    ("role", role),
                    ("rewrites", "1"),
                    ("rewritten", rewritten),
                    ("write5m", short),
                    ("write1h", long),
                ],
            )
        };
        let most = u64::MAX.to_string();
        craft_rows(
            &world,
            &[
                row("e1", "mixed", "32000", "8000", "40000"),
                row("e2", "hour", "0", "50000", "40000"),
                row("e3", "unwritten", "0", "0", "40000"),
                row("e4", "half-cent", "46000", "5000", "25500"),
                row("e5", "large", "10000000000000", "0", "9000000000000"),
                row("e6", "largest", &most, &most, &most),
            ],
        );
        printed(&args(&world));
        for (role, cost) in [
            // 40,000 x (5 x 32,000 + 8 x 8,000) / 40,000 / 1,000,000
            ("mixed", "0.22"),
            ("hour", "0.32"),
            ("unwritten", "0.32"),
            // 25,500 x (5 x 46,000 + 8 x 5,000) / 51,000 / 1,000,000 = 0.135,
            // the price a token a fraction without end.
            ("half-cent", "0.14"),
            ("large", "45000000.00"),
            // The largest count at the mean of $5 and $8.
            ("largest", "119903836479112.09"),
        ] {
            let column = ["Their cost, estimated"];
            assert_eq!(values(&world, "Context", role, column), [cost]);
            let row = format!("{PAID} / {role}");
            assert_eq!(values(&world, WRITTEN_AGAIN, &row, column), [cost]);
        }
    }

    #[test]
    fn an_owner_whose_model_has_no_price_leaves_both_estimates_unknown() {
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        let wait = format!("acme/app#1 {HEAD}");
        log(
            &world,
            &[
                ("09:00:00", "wait", &wait),
                ("09:20:00", "pipeline", "green"),
            ],
        );
        let columns = ["Their cost, estimated", "Waits, priced"];
        let written = [("rewrites", "1"), ("rewritten", "40000"), ("peak", "75000")];
        let priced = owner("e2", &written);
        // One that sent no request names no model, and needs no price.
        let idle = owner(
            "e3",
            &[
                ("model", "-"),
                ("requests", "0"),
                ("rewritten", "0"),
                ("peak", "75000"),
            ],
        );
        craft_rows(&world, &[priced.clone(), idle]);
        printed(&args(&world));
        assert_eq!(
            values(&world, "Context", "own", columns),
            ["0.32", "0.12 (0:20:00)"]
        );
        let unpriced = owner("e3", &[("model", "later-1"), ("rewritten", "0")]);
        craft_rows(&world, &[priced, unpriced]);
        printed(&args(&world));
        assert_eq!(values(&world, "Context", "own", columns), ["-", "-"]);
    }

    #[test]
    fn a_cli_call_has_no_context() {
        on_each_forge(PAID_CALLS, |world| {
            let shown = printed(&args(world));
            assert_eq!(
                values(
                    world,
                    "Context",
                    "review-codex",
                    [
                        "Agents",
                        "Requests",
                        "Over 200k",
                        "Largest peak",
                        "Mean peak",
                        "Past 150,000"
                    ]
                ),
                ["2", "2", "-", "-", "-", "-"]
            );
            assert_eq!(
                rows(world, BY_CONTEXT),
                ["own", "session"].map(str::to_owned).into()
            );
            // The owner's 190,000 and no call's.
            assert_eq!(
                rows(world, PAST_LIMIT),
                BTreeSet::from([format!("{PAID} / e2")])
            );
            assert!(section(&shown, WRITTEN_AGAIN).contains("\nNone.\n"));
            assert!(
                section(&shown, BY_OPERATION)
                    .contains("\nNone: no owner's context was written again.\n")
            );
        });
    }

    #[test]
    fn the_agents_past_the_limit_are_listed_by_their_peaks() {
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        craft_rows(
            &world,
            &[
                owner("e5", &[("peak", "150000")]),
                owner("e4", &[("peak", "150001")]),
                owner("e3", &[("peak", "170000")]),
                owner("e2", &[("peak", "170000")]),
                owner("e1", &[("peak", "190000"), ("role", "session")]),
            ],
        );
        let shown = printed(&args(&world));
        let agents: Vec<&str> = section(&shown, PAST_LIMIT)
            .lines()
            .filter(|line| line.starts_with("| `"))
            .map(|line| line.split('`').nth(3).expect("an agent"))
            .collect();
        assert_eq!(agents, ["e2", "e3", "e4"]);
        assert_eq!(values(&world, "Context", "own", ["Past 150,000"]), ["3"]);
    }

    #[test]
    fn a_resumed_agent_is_listed_and_a_driver_is_not() {
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        craft_rows(
            &world,
            &[
                owner("e1", &[("starts", "3"), ("role", "session")]),
                owner("e2", &[("starts", "3")]),
                owner("e3", &[("starts", "1")]),
            ],
        );
        printed(&args(&world));
        assert_eq!(
            rows(&world, STARTED_AGAIN),
            BTreeSet::from([format!("{PAID} / e2")])
        );
    }

    #[test]
    fn notices_are_counted_where_they_were_recorded() {
        on_each_forge(TWO_SESSIONS, |world| {
            printed(&args(world));
            let columns = ["Notices", "Of their requests", "Notices an agent"];
            for (row, counts) in [
                (format!("{FIRST} / session"), ["2", "5.0%", "2.00"]),
                (format!("{SECOND} / session"), ["0", "0.0%", "0.00"]),
                ("all / session".to_owned(), ["2", "2.9%", "1.00"]),
            ] {
                assert_eq!(values(world, "Notice turns", &row, columns), counts);
            }
            printed(&of_sessions(world, FIRST));
            assert_eq!(
                rows(world, "Notice turns"),
                ["own", "session"]
                    .map(|role| format!("{FIRST} / {role}"))
                    .into()
            );
        });
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        craft_rows(&world, &[owner("e2", &[])]);
        let shown = printed(&args(&world));
        assert_eq!(
            section(&shown, "Notice turns").trim(),
            "None counted: every agent was recorded before its notices column."
        );
    }

    #[test]
    fn a_context_written_again_is_charged_to_the_operation_before() {
        let wait = format!("acme/app#1 {HEAD}");
        on_each_forge(PAID_CALLS, |world| {
            let mut first = vec![(
                "written_at",
                "2026-01-13T07:59:00Z/20000,2026-01-13T08:59:00Z/21000,2026-01-13T10:00:00Z/22000,-/30000,2026-01-13T12:00:00Z/23000",
            )];
            first.extend(BANDS);
            let mut second = vec![
                ("written_at", "2026-01-13T19:30:00Z/24000"),
                ("first", "2026-01-13T19:00:00Z"),
                ("last", "2026-01-13T20:00:00Z"),
            ];
            second.extend(BANDS);
            craft_rows(world, &[owner("e2", &first), owner("e3", &second)]);
            log(
                world,
                &[
                    ("08:00:00", "start", "s1 own"),
                    ("08:30:00", "risk", "easy one file"),
                    ("08:58:00", "note", "context go-on 80000 9: s1 own"),
                    ("08:59:30", "review", "1 ran codex failed -"),
                    ("09:00:00", "wait", &wait),
                    // None of these is the owner's own.
                    ("09:01:00", "note", "context go-on 80000 9: s1 own"),
                    ("09:02:00", "ask", "q1 holds s1: Keep it?"),
                    ("09:03:00", "answer", "q1 holds s1: yes"),
                    ("09:04:00", "escalate", "held for acme/app#9: its api"),
                    ("09:05:00", "note", "own 2: more"),
                    ("09:06:00", "start", "s1 fix 2"),
                    ("09:07:00", "start", "s1 fix"),
                    (
                        "09:08:00",
                        "handback",
                        "fix 2 attempt 1: ended with no file",
                    ),
                    ("09:09:00", "handback", "fix 2: fixed 3"),
                    ("11:00:00", "handback", "fix the rest: more"),
                    // The next owner's, after this one's last request.
                    ("18:30:00", "review", "2 ran codex failed -"),
                    ("19:00:00", "start", "s1 own 2"),
                ],
            );
            let shown = printed(&args(world));
            let table: Vec<Vec<&str>> = section(&shown, BY_OPERATION)
                .lines()
                .filter(|line| line.starts_with("| "))
                .skip(1)
                .map(|line| line.split(" | ").take(4).collect())
                .collect();
            assert_eq!(
                table,
                [
                    ["| unknown", "2", "50000", "1"],
                    ["| review", "1", "21000", "1"],
                    ["| wait", "1", "22000", "1"],
                    ["| handback", "1", "23000", "1"],
                    ["| start", "1", "24000", "1"],
                ]
            );
            let cells = cells(world);
            let rests = |row: &str| {
                let key = [BY_OPERATION, row, "Tokens"].map(str::to_owned);
                cells[&key][2].clone()
            };
            assert_eq!(rests("unknown"), format!("costs:{PAID}"));
            assert_eq!(rests("wait"), format!("costs:{PAID},timeline:{PAID}"));
        });
    }

    #[test]
    fn two_rows_of_one_owner_are_one_owner_of_an_operation() {
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        let row = |agent, written| {
            let mut more = vec![("written_at", written)];
            more.extend(BANDS);
            owner(agent, &more)
        };
        craft_rows(
            &world,
            &[
                row("e2", "2026-01-13T09:00:00Z/20000"),
                row("e3", "2026-01-13T10:00:00Z/21000"),
                row("e2", "2026-01-13T11:00:00Z/22000"),
            ],
        );
        log(&world, &[("08:00:00", "start", "s1 own")]);
        printed(&args(&world));
        assert_eq!(
            values(
                &world,
                BY_OPERATION,
                "start",
                ["Written again", "Tokens", "Owners"]
            ),
            ["3", "63000", "2"]
        );
        let key = [BY_OPERATION, "start", "Owners"].map(str::to_owned);
        assert_eq!(
            cells(&world)[&key][2],
            format!("costs:{PAID},timeline:{PAID}")
        );
    }

    #[test]
    fn a_cell_of_one_session_rests_on_it_alone() {
        on_each_forge(TWO_SESSIONS, |world| {
            printed(&args(world));
            let sessions: BTreeSet<String> = cells(world)
                .into_iter()
                .filter(|([table, ..], _)| table == WRITTEN_AGAIN)
                .map(|([_, row, _], [_, sessions, _])| {
                    assert!(row.starts_with(&format!("{sessions} / ")), "{row}");
                    sessions
                })
                .collect();
            assert_eq!(sessions, [FIRST, SECOND].map(str::to_owned).into());
        });
    }

    #[test]
    fn a_run_with_no_cost_row_says_so_in_each_section() {
        let world = world(ForgeKind::GitHub, PAID_CALLS);
        craft_rows(&world, &[]);
        let shown = printed(&args(&world));
        for table in [
            "Context",
            WRITTEN_AGAIN,
            PAST_LIMIT,
            STARTED_AGAIN,
            "Notice turns",
            BY_CONTEXT,
            BY_OPERATION,
        ] {
            assert!(
                section(&shown, table)
                    .trim()
                    .starts_with("No cost row in the sessions covered"),
                "{table}"
            );
        }
    }
}
