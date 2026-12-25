//! *By reviewer* and *Calls by reviewer* of `audit-epic-run figures`, over
//! epics read from the in-memory forge (#9227).

#[cfg(test)]
mod audit_epic_run_figures_reviewers_tests {
    use super::super::{
        across_tests::audit_epic_run_across_tests::{costs, session, timeline, world_on},
        figures_cost_tests::audit_epic_run_figures_cost_tests::{craft, rows, section, values},
        figures_tests::audit_epic_run_figures_tests::{
            PROTOCOL_1, args, cells, of_sessions, on_each_forge, printed,
        },
        read_tests::audit_epic_run_read_tests::World,
    };
    use larch_core::implement_epic::forge::ForgeKind;

    const K1: &str = "20260101T080000Z-00a1";
    const K2: &str = "20260102T080000Z-00b2";
    const FOUND: [&str; 4] = ["Findings raised", "Alone", "Blocking", "Kept"];
    const REVIEWS: [&str; 3] = ["Reviews", "With no finding", "No record"];
    const CALLS: [&str; 5] = ["Calls", "Failed", "Late", "Seconds", "Seconds a call"];

    /// Two sessions, each with its steps' timeline lines and an owner of each
    /// step.
    fn worlds(first: &[(&str, &[&str])], second: &[(&str, &[&str])]) -> [World; 2] {
        [ForgeKind::GitHub, ForgeKind::GitLab].map(|kind| {
            let comments: Vec<(String, String)> = [(K1, first), (K2, second)]
                .into_iter()
                .flat_map(|(key, steps)| {
                    let owners: Vec<String> = steps
                        .iter()
                        .map(|(step, _)| format!("{step} own 1.0000"))
                        .collect();
                    let owners: Vec<&str> = owners.iter().map(String::as_str).collect();
                    session(key, costs(key, &owners, ""), timeline(steps))
                })
                .collect();
            let world = world_on(kind, "The epic.\n", &comments);
            let faults = world.file("faults.tsv");
            assert!(!faults.contains("\ttimeline\t"), "{faults}");
            world
        })
    }

    /// Put these calls in the place of the cost rows: `<session> <key>
    /// <dollars>`, then the start's and the end's minute, if any.
    fn calls(world: &World, calls: &[&str]) {
        let split: Vec<Vec<String>> = calls
            .iter()
            .map(|call| {
                let words: Vec<&str> = call.split(' ').collect();
                let fields: Vec<&str> = words[1].split(':').collect();
                let time = |index: usize| {
                    words.get(index).map_or_else(
                        || "-".to_owned(),
                        |minute| format!("2026-01-01T08:{minute}:00Z"),
                    )
                };
                vec![
                    words[0].to_owned(),
                    words[1].to_owned(),
                    fields[1].to_owned(),
                    format!("{}-{}", fields[2], fields[4]),
                    words[2].to_owned(),
                    time(3),
                    time(4),
                ]
            })
            .collect();
        let columns = ["session", "agent", "item", "role", "cost", "first", "last"];
        let rows: Vec<Vec<(&str, &str)>> = split
            .iter()
            .map(|cells| {
                columns
                    .into_iter()
                    .zip(cells.iter().map(String::as_str))
                    .collect()
            })
            .collect();
        craft(world, &rows.iter().map(Vec::as_slice).collect::<Vec<_>>());
    }

    fn found(world: &World, reviewer: &str) -> [String; 4] {
        values(world, "By reviewer", reviewer, FOUND)
    }

    fn called<const N: usize>(world: &World, reviewer: &str, columns: [&str; N]) -> [String; N] {
        values(world, "Calls by reviewer", reviewer, columns)
    }

    fn evidence(world: &World, table: &str, row: &str, column: &str) -> String {
        cells(world)[&[table, row, column].map(str::to_owned)][2].clone()
    }

    /// A table's rows, in its order.
    fn order(shown: &str, table: &str) -> Vec<String> {
        section(shown, table)
            .lines()
            .filter(|line| line.starts_with("| "))
            .skip(1)
            .filter_map(|line| line.split(' ').nth(1).map(str::to_owned))
            .collect()
    }

    fn says(shown: &str, sentence: &str) {
        assert!(
            shown.lines().any(|line| line == sentence),
            "{sentence}\n{shown}"
        );
    }

    #[test]
    fn a_finding_counts_once_for_each_that_raised_it_and_once_in_all() {
        let lines = [
            "note: findings 1: 1 fable fix blocking accepted; 2 fable fix blocking accepted",
            "note: findings 1: 1 codex,opus fix blocking accepted; 2 cursor fix not-blocking accepted; 3 cursor drop - majority",
            "note: findings 2: none fable",
        ];
        for world in worlds(&[("s1", &lines)], &[]) {
            let shown = printed(&args(&world));
            assert_eq!(
                order(&shown, "By reviewer"),
                ["codex", "cursor", "opus", "fable", "all"]
            );
            assert_eq!(found(&world, "codex"), ["1", "0", "1", "1"]);
            assert_eq!(found(&world, "opus"), ["1", "0", "1", "1"]);
            assert_eq!(found(&world, "cursor"), ["2", "2", "0", "1"]);
            assert_eq!(found(&world, "fable"), ["0", "0", "0", "0"]);
            assert_eq!(found(&world, "all"), ["3", "2", "1", "2"]);
            says(&shown, "Recorded: 2 round(s) of 1 step(s).");
            assert_eq!(values(&world, "By reviewer", "all", ["Dollars"]), ["-"]);
            assert!(!shown.contains("a check raised new:"), "{shown}");
        }
    }

    #[test]
    fn another_reviewer_a_record_names_follows_the_panels_own() {
        let lines = [
            "note: findings 1: 1 zed fix blocking accepted; 2 amp,opus fix blocking accepted; 3 - fix blocking accepted",
        ];
        for world in worlds(&[("s1", &lines)], &[]) {
            let shown = printed(&args(&world));
            assert_eq!(order(&shown, "By reviewer"), ["opus", "zed", "amp", "all"]);
            assert_eq!(found(&world, "all"), ["3", "1", "3", "3"]);
        }
    }

    /// One new finding for each way a record settles it, and two settled by
    /// none.
    const CHECKS: [&str; 5] = [
        "note: findings 1: 1 codex fix blocking accepted",
        "note: checked 2: 1 fixed settled; 2 new codex blocking; 3 new codex not-blocking; 4 new codex not-blocking; 5 new codex blocking; 6 new codex blocking; 7 new codex not-blocking",
        "note: checked 3: 2 disputed settled; 3 later later; 4 fixed open; 5 - settled; 6 fixed open",
        "note: panel 4: 4 fix blocking majority",
        "review: 5 ran codex failed -",
    ];
    const RAISED: &str = "6 findings a check raised new: ";

    #[test]
    fn a_new_finding_is_settled_by_the_first_later_record_that_settles_it() {
        for end in [
            "agreed: 0123456789012345678901234567890123456789 rounds 1 blocking 1 other 0 capped 0 decided_alone 0",
            "end: agreed acme/app#4",
            "note: agreed acme/app#4",
        ] {
            let lines: Vec<&str> = CHECKS.into_iter().chain([end]).collect();
            for world in worlds(&[("s1", &lines)], &[]) {
                let shown = printed(&args(&world));
                says(&shown, "Recorded: 2 round(s) and 2 check(s) of 1 step(s).");
                says(
                    &shown,
                    &format!(
                        "{RAISED}1 not blocking settled by no record after it, kept as left for later; 0 not blocking settled by none in a step not agreed since its check, still open, in neither; 1 blocking settled by none, in neither; 1 settled with no answer recorded, of unknown outcome, in neither."
                    ),
                );
                // Kept: the round's own, 3, 4 as the panel kept it, and 7.
                assert_eq!(found(&world, "codex"), ["7", "7", "2", "4"], "{end}");
                assert_eq!(
                    values(
                        &world,
                        "By reviewer",
                        "summary",
                        [
                            "Findings a check raised new",
                            "Raised new, left for later",
                            "Raised new, still open",
                            "Raised new, blocking, settled by none",
                            "Raised new, settled with no answer recorded",
                        ]
                    ),
                    ["6", "1", "0", "1", "1"]
                );
            }
        }
    }

    #[test]
    fn a_new_finding_is_still_open_until_its_step_is_agreed_after_it() {
        let agreed = "end: agreed acme/app#4";
        let [first, rest @ ..] = CHECKS;
        let before: Vec<&str> = [first, agreed].into_iter().chain(rest).collect();
        for lines in [CHECKS.to_vec(), before.clone()] {
            // Another step's agreement is not its own.
            for world in worlds(&[("s1", &lines), ("s2", &[agreed])], &[]) {
                let shown = printed(&args(&world));
                assert_eq!(found(&world, "codex"), ["7", "7", "2", "3"]);
                assert!(
                    shown.contains(&format!(
                        "{RAISED}0 not blocking settled by no record after it, kept as left for later; 1 not blocking"
                    )),
                    "{shown}"
                );
            }
        }
        let merged = "merged: acme/app#4 0123456789012345678901234567890123456789";
        let since: Vec<&str> = before.into_iter().chain([merged]).collect();
        for world in worlds(&[("s1", &since)], &[]) {
            printed(&args(&world));
            assert_eq!(found(&world, "codex"), ["7", "7", "2", "4"]);
        }
    }

    #[test]
    fn a_later_rounds_item_of_the_same_number_is_another_finding() {
        let lines = [
            "note: findings 1: 1 codex fix blocking accepted",
            "note: checked 2: 1 fixed settled; 2 new codex not-blocking",
            "note: findings 3: 1 opus fix blocking accepted; 2 opus fix blocking accepted",
            "note: checked 4: 1 fixed settled; 2 disputed settled",
            "end: agreed acme/app#4",
        ];
        for world in worlds(&[("s1", &lines)], &[]) {
            printed(&args(&world));
            assert_eq!(found(&world, "codex"), ["2", "2", "1", "2"]);
        }
        // The panel of the same round names the check's finding.
        let lines = [
            "note: checked 2: 1 fixed settled; 2 new codex blocking",
            "note: findings 3: 2 opus fix blocking accepted",
            "note: panel 3: 2 drop - majority",
        ];
        for world in worlds(&[("s1", &lines)], &[]) {
            let shown = printed(&args(&world));
            assert_eq!(found(&world, "codex"), ["1", "1", "0", "0"]);
            assert!(shown.contains("; 0 blocking settled by none"), "{shown}");
        }
    }

    #[test]
    fn a_reviewers_dollars_are_its_calls_and_no_agents() {
        for world in worlds(&[("s1", &["start: own"])], &[]) {
            calls(
                &world,
                &[
                    &format!("{K1} cli:s1:review:1:opus:1:ok 1.0000 10 11"),
                    &format!("{K1} cli:s1:check:2:opus:1:ok 0.5000 12 13"),
                    &format!("{K1} cli:s1:discuss:1-1:opus:1:ok 0.2500 14 15"),
                    &format!("{K1} cli:s1:review:1:codex:1:ok 0.0000 10 11"),
                ],
            );
            let review: &[(&str, &str)] = &[
                ("session", K1),
                ("agent", "a1"),
                ("item", "s1"),
                ("role", "review/sub"),
                ("cost", "3.0000"),
            ];
            let table = world.file("agents.tsv");
            craft(&world, &[review]);
            let agent = world.file("agents.tsv");
            let agent = agent.lines().nth(1).expect("a row");
            std::fs::write(world.path().join("agents.tsv"), format!("{table}{agent}\n"))
                .expect("agents");
            let shown = printed(&args(&world));
            let spent = |name| values(&world, "By reviewer", name, ["Dollars"])[0].clone();
            assert_eq!(
                ["codex", "opus", "all"].map(spent),
                ["0.00", "1.75", "1.75"]
            );
            assert_eq!(found(&world, "opus"), ["-"; 4]);
            says(&shown, "Recorded: none, so the findings are unknown.");
            says(
                &shown,
                "Beside them, 1 review agent(s) naming no reviewer (role review, from before the panel): 3.00.",
            );
        }
    }

    #[test]
    fn a_call_that_failed_was_stopped_or_came_late_is_no_review() {
        for world in worlds(&[("s1", &["start: own"])], &[]) {
            calls(
                &world,
                &[
                    &format!("{K1} cli:s1:discuss:1-1:codex:1:failed 0.0000 10 11"),
                    &format!("{K1} cli:s1:discuss:1-1:codex:2:failed 0.0000 11 12"),
                    &format!("{K1} cli:s1:review:1:cursor:1:stopped 0.0000 10 11"),
                    &format!("{K1} cli:s1:check:2:cursor:1:late 0.0000 12 13"),
                    &format!("{K1} cli:s1:review:1:opus:1:kept 0.0000 10 11"),
                    &format!("{K1} cli:s1:review:1:opus:2:ok 0.0000 10 11"),
                ],
            );
            printed(&args(&world));
            let went = |name| called(&world, name, ["Reviews", "Calls", "Failed", "Late"]);
            assert_eq!(went("codex"), ["0", "2", "2", "0"]);
            assert_eq!(went("cursor"), ["0", "2", "1", "1"]);
            assert_eq!(went("opus"), ["1", "2", "0", "0"]);
            assert_eq!(went("all"), ["1", "6", "3", "1"]);
        }
    }

    #[test]
    fn seconds_are_those_of_the_calls_with_both_times() {
        for world in worlds(&[("s1", &["start: own"])], &[]) {
            let twice = format!("{K1} cli:s1:check:2:cursor:1:ok 0.0000 10 11");
            let six = "cli:s1:review:1:codex:1";
            calls(
                &world,
                &[
                    &format!("{K1} cli:s1:check:2:codex:1:failed 0.0000 10 11"),
                    &format!("{K1} cli:s1:check:2:codex:2:ok 0.0000 11 12"),
                    &twice,
                    &twice,
                    &format!("{K1} cli:s1:check:3:cursor:1:ok 0.0000"),
                    &format!("{K1} cli:s1:check:3:fable:1:ok 0.0000"),
                    &format!("{K1} {six} 9.0000 10 11"),
                ],
            );
            let shown = printed(&args(&world));
            assert_eq!(called(&world, "codex", CALLS), ["2", "1", "0", "120", "60"]);
            assert_eq!(
                called(&world, "cursor", CALLS),
                ["3", "0", "0", "120", "60"]
            );
            assert_eq!(called(&world, "fable", CALLS), ["1", "0", "0", "-", "-"]);
            assert_eq!(called(&world, "all", CALLS), ["6", "1", "0", "240", "60"]);
            says(&shown, "2 call(s) with no start or end, in no seconds.");
            says(
                &shown,
                &format!("1 CLI call row(s) whose key could not be read: `{six}`."),
            );
            assert_eq!(
                values(&world, "By reviewer", "codex", ["Dollars"]),
                ["0.00"]
            );
        }
    }

    #[test]
    fn a_review_with_no_finding_is_told_from_one_with_no_record() {
        let lines = [
            "note: findings 1: none codex,cursor",
            "note: findings 3: 1 codex drop - tie",
        ];
        for world in worlds(&[("s1", &lines)], &[]) {
            let review = |round: u32, name: &str| {
                format!("{K1} cli:s1:review:{round}:{name}:1:ok 0.0000 10 11")
            };
            let made: Vec<String> = [1, 3, 5]
                .into_iter()
                .flat_map(|round| ["codex", "cursor"].map(|name| review(round, name)))
                .collect();
            calls(&world, &made.iter().map(String::as_str).collect::<Vec<_>>());
            printed(&args(&world));
            assert_eq!(called(&world, "codex", REVIEWS), ["3", "1", "1"]);
            assert_eq!(called(&world, "cursor", REVIEWS), ["3", "2", "1"]);
            assert_eq!(called(&world, "all", REVIEWS), ["6", "3", "2"]);
        }
    }

    #[test]
    fn a_protocol_one_epic_has_no_reviewer_and_its_review_agents_apart() {
        on_each_forge(PROTOCOL_1, |world| {
            let shown = printed(&args(world));
            let none = "No reviewer of the panel: no review, check or discuss call named one, and no round was recorded.";
            let text = section(&shown, "By reviewer");
            assert!(text.contains(none), "{text}");
            assert!(
                text.contains("Beside them, 2 review agent(s) naming no reviewer (role review, from before the panel): "),
                "{text}"
            );
            assert_eq!(
                section(&shown, "Calls by reviewer").trim(),
                "None: no call of a reviewer was recorded."
            );
            assert!(rows(world, "Calls by reviewer").is_empty());
        });
    }

    #[test]
    fn a_row_cites_the_comments_it_was_computed_from() {
        let first = [
            "note: findings 1: 1 codex fix blocking accepted",
            "note: checked 2: 1 fixed settled; 2 new opus not-blocking",
        ];
        let second = ["note: findings 1: none cursor"];
        for world in worlds(
            &[("s1", &first)],
            &[("s1", &["end: agreed acme/app#4"]), ("s2", &second)],
        ) {
            calls(
                &world,
                &[
                    &format!("{K1} cli:s1:review:1:codex:1:ok 1.0000 10 11"),
                    &format!("{K2} cli:s2:review:1:cursor:1:ok 1.0000 10 11"),
                    &format!("{K2} cli:s2:review:1:fable:1:ok - 10 11"),
                ],
            );
            // The epic's sessions write in turn; this fixture's minutes don't.
            let table = world
                .file("timeline.tsv")
                .replace("2026-01-01T08:10:00Z\tend", "2026-01-02T08:10:00Z\tend");
            std::fs::write(world.path().join("timeline.tsv"), table).expect("timeline");
            printed(&args(&world));
            let cites = |row| evidence(&world, "By reviewer", row, "Findings raised");
            assert_eq!(cites("codex"), format!("costs:{K1},timeline:{K1}"));
            assert_eq!(cites("cursor"), format!("costs:{K2},timeline:{K2}"));
            // The line that agreed its finding's step is the second's.
            assert_eq!(cites("opus"), format!("timeline:{K1},timeline:{K2}"));
            // No record names it, but its call's cost is unknown.
            assert_eq!(
                cites("fable"),
                format!("costs:{K2},timeline:{K1},timeline:{K2}")
            );
            let cites = |row| evidence(&world, "Calls by reviewer", row, "Reviews");
            assert_eq!(cites("codex"), format!("costs:{K1},timeline:{K1}"));
            assert_eq!(cites("fable"), format!("costs:{K2},timeline:{K2}"));
        }
    }

    #[test]
    fn a_selected_session_counts_its_steps_records_and_its_own_dollars() {
        let review = |step: &str| {
            format!("note: findings 1: 1 codex fix blocking accepted; 2 {step} drop - tie")
        };
        let [one, two] = ["opus", "cursor"].map(review);
        for world in worlds(
            &[("s1", &[one.as_str()]), ("s3", &[two.as_str()])],
            &[("s1", &["start: own"])],
        ) {
            calls(
                &world,
                &[
                    &format!("{K1} cli:s1:review:1:codex:1:ok 1.0000 10 11"),
                    &format!("{K1} cli:s3:review:1:codex:1:ok 1.0000 10 11"),
                    &format!("{K2} cli:s1:check:2:codex:1:ok 0.2500 10 11"),
                ],
            );
            let shown = printed(&of_sessions(&world, K2));
            says(
                &shown,
                &format!(
                    "With --session, the findings are those of the records of the steps the agents of `{K2}` were charged to, whatever session logged them, and the dollars those sessions' alone."
                ),
            );
            assert_eq!(order(&shown, "By reviewer"), ["codex", "opus", "all"]);
            assert_eq!(found(&world, "codex"), ["1", "1", "1", "1"]);
            assert_eq!(
                values(&world, "By reviewer", "codex", ["Dollars"]),
                ["0.25"]
            );
            assert_eq!(
                evidence(&world, "By reviewer", "codex", "Kept"),
                format!("costs:{K2},timeline:{K1}")
            );
            assert!(!printed(&args(&world)).contains("With --session, the findings"));
        }
    }

    #[test]
    fn a_protocol_one_note_in_a_records_form_is_no_record() {
        let old = [
            "note: findings 1: none zed",
            "note: findings 2: 1 amp fix blocking accepted",
        ];
        let new = ["note: findings 1: 1 codex fix blocking accepted"];
        for world in worlds(&[("s1", &old)], &[("s1", &new)]) {
            let table = world.file("sessions.tsv");
            let crafted = table.replace(&format!("{K1}\t2\t"), &format!("{K1}\t1\t"));
            assert_ne!(table, crafted, "the first session's protocol");
            std::fs::write(world.path().join("sessions.tsv"), crafted).expect("sessions");
            // Each session worked on the step, so its lines are both's: the
            // one left out keeps its protocol.
            for args in [
                args(&world),
                of_sessions(&world, K1),
                of_sessions(&world, K2),
            ] {
                let shown = printed(&args);
                assert_eq!(order(&shown, "By reviewer"), ["codex", "all"]);
                assert_eq!(found(&world, "all"), ["1", "1", "1", "1"]);
                says(&shown, "Recorded: 1 round(s) of 1 step(s).");
            }
        }
    }

    #[test]
    fn a_reviewer_only_the_records_name_has_a_row_of_no_call() {
        let lines = ["note: findings 1: 1 opus fix blocking accepted"];
        for world in worlds(&[("s1", &lines)], &[("s2", &["start: own"])]) {
            calls(
                &world,
                &[
                    &format!("{K1} cli:s1:review:1:codex:1:ok 1.0000 10 11"),
                    &format!("{K2} cli:s2:check:2:codex:1:ok 1.0000 10 11"),
                ],
            );
            let shown = printed(&args(&world));
            assert_eq!(order(&shown, "Calls by reviewer"), ["codex", "opus", "all"]);
            assert_eq!(called(&world, "opus", REVIEWS), ["0", "0", "0"]);
            assert_eq!(called(&world, "opus", CALLS), ["0", "0", "0", "-", "-"]);
            assert_eq!(
                evidence(&world, "Calls by reviewer", "opus", "Calls"),
                format!("costs:{K1},costs:{K2}")
            );
        }
    }

    /// #9526: a call of unknown cost leaves its reviewer's total lacking,
    /// and unknown when it has no other.
    #[test]
    fn a_reviewers_unknown_calls_are_in_its_total() {
        let first =
            ["note: findings 1: 1 codex fix blocking accepted; 2 cursor fix blocking accepted"];
        for world in worlds(&[("s1", &first)], &[]) {
            calls(
                &world,
                &[
                    &format!("{K1} cli:s1:review:1:codex:1:ok 4.0000 10 11"),
                    &format!("{K1} cli:s1:check:2:codex:1:ok ? 10 11"),
                    &format!("{K1} cli:s1:review:1:cursor:1:ok ? 10 11"),
                ],
            );
            printed(&args(&world));
            let dollars = |row| values(&world, "By reviewer", row, ["Dollars"]);
            assert_eq!(dollars("codex"), ["≥ 4.00"]);
            assert_eq!(dollars("cursor"), ["?"]);
            assert_eq!(dollars("all"), ["≥ 4.00"]);
        }
    }
}
