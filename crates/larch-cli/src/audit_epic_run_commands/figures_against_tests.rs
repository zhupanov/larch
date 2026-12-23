//! *Session against session* of `audit-epic-run figures`, over epics read
//! from the in-memory forge (#9234).
//!
//! The expected files hold the section of `figures.md`, then its lines of
//! `figures.tsv`: `against.alone.golden.txt` for the fixture's epic, and
//! `against.beside.golden.txt` with `PROTOCOL_1`'s epic beside it, whose
//! reference is `<other>` there.

#[cfg(test)]
mod audit_epic_run_figures_against_tests {
    use super::super::{
        FiguresArgs,
        figures_cost_tests::audit_epic_run_figures_cost_tests::{replace, rows, section, values},
        figures_tests::audit_epic_run_figures_tests::{
            Fixture, LATE_ALONE, PROTOCOL_1, args, cells, of_sessions, on_each_forge, printed,
            refused, world,
        },
        read_tests::audit_epic_run_read_tests::World,
    };
    use larch_core::implement_epic::forge::ForgeKind;
    use std::{collections::BTreeSet, fs};

    const TABLE: &str = "Session against session";
    /// Three sessions. The first and the second worked s1, the second s2 too.
    /// The third, recorded late, worked s3, which no reviewer was charged to.
    const AGAINST: Fixture = [include_str!("fixtures/figures/against.epic.txt"), "", ""];
    const ALONE: &str = include_str!("fixtures/figures/against.alone.golden.txt");
    const BESIDE: &str = include_str!("fixtures/figures/against.beside.golden.txt");
    const K1: &str = "20260106T080000Z-00a1";
    const K2: &str = "20260107T080000Z-00b2";
    const K3: &str = "20260108T080000Z-00c3";
    /// `PROTOCOL_1`'s and `LATE_ALONE`'s only sessions.
    const OLD: &str = "20251220T080000Z";
    const LATE: &str = "20260105T090000Z-1a2b";
    /// The rows of the sessions' reviewed steps, *Decided alone* among them.
    const REVIEWS: [&str; 6] = [
        "Mean rounds a step",
        "Findings that block",
        "Findings that don't",
        "Reached the cap",
        "Decided alone",
        "Red after agreed",
    ];
    const WORKED: [&str; 2] = ["Steps its agents worked", "Of them reviewed"];
    const BUGS: [&str; 2] = [
        "Bugs its own review left against them",
        "Bugs found against them afterwards",
    ];

    fn beside(world: &World, other: &World) -> FiguresArgs {
        FiguresArgs {
            beside: Some(other.path()),
            ..args(world)
        }
    }

    /// The figures of `rows` in one session's column.
    fn column<const N: usize>(world: &World, session: &str, rows: [&str; N]) -> [String; N] {
        rows.map(|row| {
            let [value] = values(world, TABLE, row, [session]);
            value
        })
    }

    /// The sessions the table has a column for.
    fn columns(world: &World) -> BTreeSet<String> {
        cells(world)
            .into_keys()
            .filter(|[table, _, column]| table == TABLE && column != "Figure")
            .map(|[_, _, column]| column)
            .collect()
    }

    fn set(columns: &[&str]) -> BTreeSet<String> {
        columns.iter().map(|column| (*column).to_owned()).collect()
    }

    fn both_ways(test: impl Fn(ForgeKind, ForgeKind)) {
        let kinds = [ForgeKind::GitHub, ForgeKind::GitLab];
        for one in kinds {
            for other in kinds {
                test(one, other);
            }
        }
    }

    /// The section just printed and its cells.
    fn shown(world: &World, figures: &str) -> String {
        let cells = world.file("figures.tsv");
        let own: Vec<&str> = cells
            .lines()
            .filter(|line| line.starts_with(&format!("{TABLE}\t")))
            .collect();
        format!("{}\n{}\n", section(figures, TABLE), own.join("\n"))
    }

    #[test]
    fn three_sessions_match_their_golden_table() {
        on_each_forge(AGAINST, |world| {
            let text = shown(world, &printed(&args(world)));
            assert_eq!(text, ALONE, "{text}");
        });
    }

    #[test]
    fn another_epics_session_matches_its_golden_table_across_the_forges() {
        both_ways(|kind, others| {
            let (world, other) = (world(kind, AGAINST), world(others, PROTOCOL_1));
            let text = shown(&world, &printed(&beside(&world, &other)));
            assert_eq!(text, BESIDE.replace("<other>", other.epic()), "{text}");
        });
    }

    #[test]
    fn the_table_closes_the_figures() {
        on_each_forge(AGAINST, |world| {
            let text = printed(&args(world));
            let last = text.lines().rfind(|line| line.starts_with('#'));
            assert_eq!(last, Some("## Session against session"));
        });
    }

    #[test]
    fn a_step_counts_in_each_session_that_worked_it() {
        on_each_forge(AGAINST, |world| {
            printed(&args(world));
            assert_eq!(column(world, K1, WORKED), ["1", "1"]);
            assert_eq!(column(world, K2, WORKED), ["2", "2"]);
            assert_eq!(
                column(world, K1, REVIEWS),
                ["3.00", "2", "4", "1", "0", "1"]
            );
            assert_eq!(
                column(world, K2, REVIEWS),
                ["2.50", "3", "4", "1", "1", "1"]
            );
            // The bugs against s1, and none of those against no step.
            assert_eq!(column(world, K1, BUGS), ["1", "2"]);
            assert_eq!(column(world, K2, BUGS), ["1", "2"]);
        });
    }

    #[test]
    fn what_no_reviewer_state_or_found_table_tells_is_unknown() {
        on_each_forge(AGAINST, |world| {
            printed(&args(world));
            assert_eq!(column(world, K3, WORKED), ["1", "0"]);
            assert_eq!(column(world, K3, REVIEWS), ["-"; 6]);
            assert_eq!(column(world, K3, BUGS), ["0", "0"]);

            replace(world, "state.md", "```found.tsv", "```other.tsv");
            printed(&args(world));
            assert_eq!(column(world, K1, WORKED), ["1", "1"]);
            assert_eq!(column(world, K1, BUGS), ["-", "-"]);

            fs::remove_file(world.path().join("state.md")).expect("the state");
            printed(&args(world));
            for session in [K1, K2, K3] {
                assert_eq!(column(world, session, WORKED), ["-"; 2]);
                assert_eq!(column(world, session, REVIEWS), ["-"; 6]);
                assert_eq!(column(world, session, BUGS), ["-"; 2]);
            }
        });
    }

    #[test]
    fn a_late_session_that_charged_no_item_has_no_known_item_or_step() {
        const ITEMS: [&str; 1] = ["Items its agents were charged to"];
        on_each_forge(AGAINST, |world| {
            replace(world, "agents.tsv", "\ts3\t", "\t-\t");
            printed(&args(world));
            assert_eq!(column(world, K3, ITEMS), ["-"]);
            assert_eq!(column(world, K3, WORKED), ["-"; 2]);
            assert_eq!(column(world, K3, BUGS), ["-"; 2]);

            // A checkpoint would have recorded one.
            let costs = format!("sessions/{K3}/costs.md");
            replace(world, &costs, "recorded-late ", "");
            printed(&args(world));
            assert_eq!(column(world, K3, ITEMS), ["0"]);
            assert_eq!(column(world, K3, WORKED), ["0"; 2]);
            assert_eq!(column(world, K3, REVIEWS), ["-"; 6]);
            assert_eq!(column(world, K3, BUGS), ["-"; 2]);
        });
    }

    #[test]
    fn a_session_with_no_costs_comment_counted_nothing() {
        on_each_forge(AGAINST, |world| {
            let table = world.file("agents.tsv");
            let others: Vec<&str> = table.lines().filter(|line| !line.contains(K1)).collect();
            fs::write(world.path().join("agents.tsv"), others.join("\n") + "\n").expect("agents");
            let costs = world.path().join("sessions").join(K1).join("costs.md");
            fs::remove_file(costs).expect("costs");
            printed(&args(world));
            let counted = [
                "Recorded",
                "Agents, the driver apart",
                "Dollars an agent",
                "Mean peak of an agent",
                "Agents past 150,000",
                "Agents started more than once",
                "Paid CLI calls",
                "Paid CLI calls, dollars",
                "Items its agents were charged to",
                "Steps its agents worked",
                "Of them reviewed",
            ];
            assert_eq!(column(world, K1, counted), ["-"; 11]);
        });
    }

    #[test]
    fn a_costs_comment_with_no_agents_table_counts_none() {
        let [input, ..] = AGAINST;
        let (before, comment) = input
            .split_once(&format!("=== costs:{K2}\n"))
            .expect("the comment");
        let (_, after) = comment.split_once("\ntable session\n").expect("a table");
        let text: &'static str = format!("{before}=== costs:{K2}\ntable session\n{after}").leak();
        on_each_forge([text, "", ""], |world| {
            printed(&args(world));
            // Its session row was read, and no agent's.
            assert_eq!(
                column(world, K2, ["Requests", "Total, dollars"]),
                ["170", "24.50"]
            );
            let counted = [
                "Agents, the driver apart",
                "Paid CLI calls",
                "Paid CLI calls, dollars",
                "Items its agents were charged to",
            ];
            assert_eq!(column(world, K2, counted), ["-"; 4]);
            assert_eq!(column(world, K2, WORKED), ["-"; 2]);
            assert_eq!(column(world, K2, REVIEWS), ["-"; 6]);
            assert_eq!(column(world, K2, BUGS), ["-"; 2]);
            assert_eq!(column(world, K1, WORKED), ["1", "1"]);
        });
    }

    #[test]
    fn a_row_names_every_columns_session_whatever_its_evidence() {
        let [input, ..] = AGAINST;
        let (before, comment) = input
            .split_once(&format!("=== costs:{K2}\n"))
            .expect("the comment");
        let (_, after) = comment.split_once("=== timeline:").expect("a timeline");
        let text: &'static str = format!("{before}=== timeline:{after}").leak();
        on_each_forge([text, "", ""], |world| {
            printed(&args(world));
            assert_eq!(columns(world), set(&[K1, K2, K3]));
            let mut seen = 0;
            for ([table, row, column], [_, sessions, evidence]) in cells(world) {
                if table == TABLE && column == "Figure" {
                    assert_eq!(sessions, format!("{K1},{K2},{K3}"), "{row}");
                    assert!(!evidence.contains(K2), "{row}: {evidence}");
                    seen += 1;
                }
            }
            assert_eq!(seen, 32);
        });
    }

    #[test]
    fn a_step_of_another_epic_keeps_its_own_state() {
        both_ways(|kind, others| {
            let (world, other) = (world(kind, AGAINST), world(others, PROTOCOL_1));
            printed(&beside(&world, &other));
            let old = format!("{}:{OLD}", other.epic());
            // Both epics have a step s1, and a protocol-1 state has no
            // `decided_alone`.
            assert_eq!(
                column(&world, K1, REVIEWS),
                ["3.00", "2", "4", "1", "0", "1"]
            );
            assert_eq!(
                column(&world, &old, REVIEWS),
                ["2.00", "1", "1", "0", "-", "0"]
            );
            assert_eq!(column(&world, &old, BUGS), ["1", "0"]);
        });
    }

    #[test]
    fn another_epic_with_no_state_has_no_quality() {
        both_ways(|kind, others| {
            let (world, other) = (world(kind, AGAINST), world(others, LATE_ALONE));
            printed(&beside(&world, &other));
            let late = format!("{}:{LATE}", other.epic());
            assert_eq!(column(&world, &late, WORKED), ["-"; 2]);
            assert_eq!(column(&world, &late, REVIEWS), ["-"; 6]);
            assert_eq!(column(&world, &late, BUGS), ["-"; 2]);
            assert_eq!(column(&world, K1, WORKED), ["1", "1"]);
        });
    }

    #[test]
    fn selected_sessions_are_the_columns_and_the_other_epics_stay() {
        both_ways(|kind, others| {
            let (world, other) = (world(kind, AGAINST), world(others, PROTOCOL_1));
            printed(&args(&world));
            let whole = cells(&world);
            let selected = of_sessions(&world, &format!("{K1},{K3}"));
            printed(&selected);
            assert_eq!(columns(&world), set(&[K1, K3]));
            for (key, cell) in cells(&world) {
                if key[0] == TABLE && key[2] != "Figure" {
                    assert_eq!(whole.get(&key), Some(&cell), "{key:?}");
                }
            }

            let old = format!("{}:{OLD}", other.epic());
            for (keys, kept) in [
                (format!("{K1},{K3}"), vec![K1, K3, &old]),
                (K2.to_owned(), vec![K2, &old]),
            ] {
                printed(&FiguresArgs {
                    session: Some(keys),
                    ..beside(&world, &other)
                });
                assert_eq!(columns(&world), set(&kept));
            }
        });
    }

    #[test]
    fn one_session_has_nothing_to_be_compared_with() {
        on_each_forge(AGAINST, |world| {
            let text = printed(&of_sessions(world, K2));
            assert_eq!(
                section(&text, TABLE).trim(),
                "One session covered: nothing to compare it with."
            );
            assert_eq!(rows(world, TABLE), BTreeSet::new());
        });
    }

    #[test]
    fn a_cell_rests_on_its_columns_session_alone() {
        both_ways(|kind, others| {
            let (world, other) = (world(kind, AGAINST), world(others, PROTOCOL_1));
            printed(&beside(&world, &other));
            let epic = other.epic();
            let old = format!("{epic}:{OLD}");
            let mut seen = BTreeSet::new();
            for ([table, row, column], [_, sessions, evidence]) in cells(&world) {
                if table != TABLE || column == "Figure" {
                    continue;
                }
                assert_eq!(sessions, column, "{row}");
                let of_state = WORKED.contains(&row.as_str())
                    || REVIEWS.contains(&row.as_str())
                    || BUGS.contains(&row.as_str());
                let (costs, state) = if column == old {
                    (format!("{epic}:costs:{OLD}"), format!("{epic}:state"))
                } else {
                    (format!("costs:{column}"), "state".to_owned())
                };
                let rests = if of_state {
                    format!("{costs},{state}")
                } else {
                    costs
                };
                assert_eq!(evidence, rests, "{row}");
                seen.insert(row);
            }
            assert_eq!(seen.len(), 32);
        });
    }

    #[test]
    fn a_run_beside_with_another_header_is_refused() {
        both_ways(|kind, others| {
            let (world, other) = (world(kind, AGAINST), world(others, PROTOCOL_1));
            replace(&other, "state.tsv", "blocking", "blockers");
            assert_eq!(
                refused(&beside(&world, &other)),
                format!(
                    "--beside is no audit run: {}'s first line is not read's header",
                    other.path().join("state.tsv").display()
                )
            );
            for name in ["figures.md", "figures.tsv"] {
                assert!(!world.path().join(name).exists(), "{name}");
            }
        });
    }
}
