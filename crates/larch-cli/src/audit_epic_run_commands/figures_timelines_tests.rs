//! *Timelines* of `audit-epic-run figures` over epics read from the in-memory
//! forge (#9228).

#[cfg(test)]
pub(super) mod audit_epic_run_timelines_tests {
    use super::super::{
        figures_tests::audit_epic_run_figures_tests::{
            TIMELINES, args, cells, of_sessions, on_each_forge, printed,
        },
        read_tests::audit_epic_run_read_tests::World,
    };
    use larch_core::implement_epic::forge::ForgeKind;
    use std::fmt::Write as _;

    /// `TIMELINES`' keys.
    pub const FIRST: &str = "20260105T080000Z-00a1";
    pub const SECOND: &str = "20260106T080000Z-00b2";
    const OLD: &str = "20260105T080000Z";

    const NO_WAIT: &str = "No wait line in the timeline: the pipelines' times are unknown.";

    /// The values of `columns` in the row `row` of `table`.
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

    const WAITS: [&str; 6] = [
        "Pipelines",
        "Median",
        "Longest",
        "Timed by the forge",
        "Median, the forge's",
        "Longest, the forge's",
    ];

    /// The rows of `table`, in order.
    pub fn rows(world: &World, table: &str) -> Vec<String> {
        let mut rows: Vec<String> = Vec::new();
        for line in world.file("figures.tsv").lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields[0] == table && rows.last().is_none_or(|row| row != fields[1]) {
                rows.push(fields[1].to_owned());
            }
        }
        rows
    }

    /// The text of the section `## Timelines`.
    pub fn section(text: &str) -> &str {
        let after = text.split_once("## Timelines\n\n").expect("the section").1;
        let section = after.split_once("\n## The driver\n");
        section.expect("the next section").0
    }

    /// An epic of the comments `<mark>`, `<text>`, read on `kind`'s forge.
    pub fn epic(kind: ForgeKind, comments: &[(String, String)]) -> World {
        let world = World::new(kind, "The epic.\n");
        for (id, (mark, text)) in (1..).zip(comments) {
            world.post(&id.to_string(), mark, text);
        }
        world.read();
        world
    }

    pub fn each_forge(comments: &[(String, String)], test: impl Fn(&World)) {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            test(&epic(kind, comments));
        }
    }

    /// The costs comment of a session whose owner was charged to `step`.
    pub fn costs(key: &str, step: &str) -> (String, String) {
        (
            format!("costs:{key}"),
            format!(
                "table agents\nkey\tagent\titem\trole\trequests\tfirst\tlast\tcost\tdescription\n{key}.1\ta1\t{step}\town\t5\t2026-01-05T08:00:00Z\t2026-01-05T09:00:00Z\t1.0000\t{step} own\n"
            ),
        )
    }

    /// The timeline comment of `key` with the lines `<time> <phase>: <text>`
    /// of step `s1`.
    pub fn timeline(key: &str, lines: &[&str]) -> (String, String) {
        let mut text = "### s1\n".to_owned();
        for line in lines {
            let _ = writeln!(text, "- 2026-01-{line}");
        }
        (format!("timeline:{key}"), text)
    }

    #[test]
    fn a_step_shows_its_time_after_each_phase_and_to_its_last_merge() {
        on_each_forge(TIMELINES, |world| {
            printed(&args(world));
            let of = |step: &str| {
                values(
                    world,
                    "By step",
                    step,
                    ["Elapsed", "After wait", "After review", "Agreed to merged"],
                )
            };
            assert_eq!(of("p1"), ["1:00:00", "2, 0:27:00", "-", "0:05:00"]);
            // Agreed by a note, by its `end` in an earlier session, and never.
            assert_eq!(of("p2"), ["0:20:00", "1, 0:05:00", "-", "0:08:00"]);
            assert_eq!(of("p3"), ["21:36:00", "2, 0:05:00", "-", "21:05:00"]);
            assert_eq!(of("p4"), ["0:15:06", "1, -", "-", "-"]);
            assert_eq!(of("all"), ["24:20:06", "6, 0:37:00", "-", "3, 21:18:00"]);
            // A step the state hasn't is after the state's.
            assert_eq!(
                rows(world, "By step"),
                ["p1", "p2", "p3", "p4", "x9", "all"]
            );
        });
    }

    #[test]
    fn a_waits_reading_has_no_time_of_its_own() {
        on_each_forge(TIMELINES, |world| {
            printed(&args(world));
            let until = |row: &str| values(world, "Each line", row, ["Until the next"]);
            assert_eq!(until("p1 / 2026-01-05T08:10:00Z / wait"), ["0:20:00"]);
            assert_eq!(until("p1 / 2026-01-05T08:10:06Z / note"), ["-"]);
            assert_eq!(until("p4 / 2026-01-06T08:25:00Z / wait"), ["-"]);
            assert_eq!(until("p3 / 2026-01-06T08:06:00Z / note"), ["0:00:00"]);
            assert_eq!(until("p3 / 2026-01-06T08:06:00Z / note (2)"), ["-"]);
        });
    }

    #[test]
    fn a_sessions_waits_stand_beside_what_the_forge_measured() {
        on_each_forge(TIMELINES, |world| {
            printed(&args(world));
            // The pipeline line with no URL is not counted.
            assert_eq!(
                values(
                    world,
                    "Pipeline waits",
                    &format!("acme/widgets / {FIRST}"),
                    WAITS
                ),
                ["3", "0:07:00", "0:20:00", "2", "0:20:00", "0:20:50"]
            );
            assert_eq!(
                values(
                    world,
                    "Pipeline waits",
                    &format!("acme/gadgets / {SECOND}"),
                    WAITS
                ),
                ["1", "-", "-", "0", "-", "-"]
            );
        });
    }

    #[test]
    fn a_selected_sessions_waits_are_those_of_the_full_figures() {
        on_each_forge(TIMELINES, |world| {
            printed(&args(world));
            let row = format!("acme/app / {SECOND}");
            let whole = values(world, "Pipeline waits", &row, WAITS);
            assert_eq!(
                whole,
                ["1", "0:02:00", "0:02:00", "1", "0:01:50", "0:01:50"]
            );
            printed(&of_sessions(world, SECOND));
            assert_eq!(values(world, "Pipeline waits", &row, WAITS), whole);
            assert_eq!(
                rows(world, "Pipeline waits"),
                [row, format!("acme/gadgets / {SECOND}")]
            );
            // Its step's lines are whole, whichever session wrote them.
            assert_eq!(
                values(world, "By step", "p3", ["First", "After wait"]),
                ["2026-01-05T10:30:00Z", "2, 0:05:00"]
            );
        });
    }

    #[test]
    fn a_selected_session_keeps_its_waits_on_a_step_it_was_not_charged_to() {
        let (mark, mut landing) = timeline(
            SECOND,
            &[
                "06T08:10:00Z wait: acme/app<pr>4 1111111111111111111111111111111111111111",
                "06T08:14:00Z pipeline: green success https://forge.test/acme/app<pipelines>7 200 1111111111111111111111111111111111111111",
                "06T08:15:00Z merged: acme/app<pr>4 2222222222222222222222222222222222222222",
            ],
        );
        landing.push_str("### s2\n- 2026-01-06T08:20:00Z start: s2 own\n");
        let comments = [
            costs(FIRST, "s1"),
            timeline(
                FIRST,
                &[
                    "05T08:00:00Z start: s1 own",
                    "05T08:10:00Z wait: acme/app<pr>4 1111111111111111111111111111111111111111",
                    "05T08:20:00Z agreed: 1111111111111111111111111111111111111111 rounds 1 blocking 0 other 0 capped 0 decided_alone 0",
                ],
            ),
            costs(SECOND, "s2"),
            (mark, landing),
        ];
        each_forge(&comments, |world| {
            let row = format!("acme/app / {SECOND}");
            printed(&args(world));
            let whole = values(world, "Pipeline waits", &row, WAITS);
            assert_eq!(
                whole,
                ["1", "0:04:00", "0:04:00", "1", "0:03:20", "0:03:20"]
            );
            printed(&of_sessions(world, SECOND));
            assert_eq!(values(world, "Pipeline waits", &row, WAITS), whole);
            assert_eq!(rows(world, "Pipeline waits"), [row]);
            // The other tables stay on the steps its agents were charged to.
            assert_eq!(rows(world, "By step"), ["s2"]);
            assert_eq!(
                rows(world, "Each line"),
                ["s2 / 2026-01-06T08:20:00Z / start"]
            );
        });
    }

    #[test]
    fn a_wait_on_the_landing_lock_counts_for_no_project() {
        let comments = [
            costs(FIRST, "s1"),
            timeline(
                FIRST,
                &[
                    "05T08:00:00Z wait: landing lock held by 4 s2 of a/app#1",
                    "05T08:05:00Z wait: CI on acme/app<pr>4 abc1234",
                    "05T08:15:00Z merged: acme/app<pr>4 def5678",
                ],
            ),
        ];
        each_forge(&comments, |world| {
            printed(&args(world));
            let locked = format!("- / {FIRST}");
            assert_eq!(
                rows(world, "Pipeline waits"),
                [locked.clone(), format!("acme/app / {FIRST}")]
            );
            assert_eq!(
                values(world, "Pipeline waits", &locked, ["Pipelines", "Longest"]),
                ["1", "0:05:00"]
            );
        });
    }

    #[test]
    fn waits_of_other_sessions_alone_are_left_out_and_said() {
        let comments = [
            costs(FIRST, "s1"),
            timeline(
                FIRST,
                &[
                    "04T08:00:00Z wait: acme/app<pr>4 1111111111111111111111111111111111111111",
                    "05T08:10:00Z wait: acme/app<pr>4 1111111111111111111111111111111111111111",
                    "05T08:20:00Z pipeline: green success https://forge.test/acme/app<pipelines>7 500 1111111111111111111111111111111111111111",
                ],
            ),
            costs(SECOND, "s1"),
            timeline(SECOND, &["06T08:10:00Z note: went on"]),
        ];
        each_forge(&comments, |world| {
            let text = printed(&of_sessions(world, SECOND));
            assert!(
                section(&text).contains("### Pipeline waits\n\nNone of the timeline's 3 wait lines and pipeline lines timed by the forge fell in the sessions covered: each fell in another session, or before any.\n"),
                "{text}"
            );
            assert!(!text.contains(NO_WAIT), "{text}");
            printed(&args(world));
            assert_eq!(
                rows(world, "Pipeline waits"),
                ["acme/app / -".to_owned(), format!("acme/app / {FIRST}")]
            );
        });
    }

    #[test]
    fn a_protocol_one_timeline_is_read_in_its_own_forms() {
        let header = "key\titem\trole\trequests\tover_200k\tpeak\tinput\toutput\tcache_read\twrite_5m\twrite_1h\trewrites\tstarts\tnotices\tfirst\tlast\tcost\tdescription";
        let comments = [
            (
                format!("costs:{OLD}"),
                format!(
                    "{header}\n{OLD}.1\ts1\town\t35\t0\t99000\t90\t1500\t300000\t1000\t20000\t0\t1\t0\t2026-01-05T08:04:00Z\t2026-01-05T10:20:00Z\t3.15\ts1 own\n"
                ),
            ),
            timeline(
                OLD,
                &[
                    "05T08:00:00Z own 1: new",
                    "05T08:10:00Z wait: CI on acme/widgets<pr>12 abc1234",
                    "05T08:22:00Z pipeline: CI green on abc1234",
                    "05T08:30:00Z own 2: more",
                    "05T08:31:00Z implement 1: s1 implement",
                    "05T08:40:00Z wait: waiting for the hand-back",
                    "05T08:45:00Z agreed: agreed abc1234 rounds 1",
                    "05T08:55:00Z merged: acme/widgets<pr>12 def5678",
                ],
            ),
        ];
        each_forge(&comments, |world| {
            printed(&args(world));
            assert_eq!(
                values(
                    world,
                    "By step",
                    "s1",
                    ["After start", "After wait", "Agreed to merged"]
                ),
                ["2, 0:11:00", "2, 0:17:00", "0:10:00"]
            );
            assert_eq!(
                rows(world, "Pipeline waits"),
                [format!("acme/widgets / {OLD}"), format!("- / {OLD}")]
            );
            // A phase of no column is a line all the same.
            assert_eq!(
                values(
                    world,
                    "Each line",
                    "s1 / 2026-01-05T08:31:00Z / implement 1",
                    ["Until the next"]
                ),
                ["0:09:00"]
            );
        });
    }

    #[test]
    fn a_github_pipeline_is_told_by_the_url_a_ci_wait_prints_there() {
        let line = |time: &str, url: &str, seconds: &str| {
            format!("05T08:{time}:00Z pipeline: green success {url} {seconds} abc")
        };
        let lines = [
            "05T08:01:00Z wait: acme/app#4 abc".to_owned(),
            line("02", "https://forge.test/acme/app/pull/4", "100"),
            line(
                "03",
                "https://forge.test/acme/app/actions/runs/5/job/6",
                "200",
            ),
            line("04", "https://forge.test/acme/app/pull/4", "-"),
            line("05", "https://forge.test/acme/app/issues/4", "300"),
            line("06", "https://forge.test/runs/1", "300"),
            line("07", "https://forge.test/a/b/c/-/pipelines/7", "300"),
        ];
        let lines = lines.each_ref().map(String::as_str);
        // Protocol 2 would refuse none of them on reading.
        let world = epic(
            ForgeKind::GitHub,
            &[costs(FIRST, "s1"), timeline(FIRST, &lines)],
        );
        printed(&args(&world));
        assert_eq!(
            values(
                &world,
                "Pipeline waits",
                &format!("acme/app / {FIRST}"),
                WAITS
            ),
            ["1", "0:01:00", "0:01:00", "2", "0:02:30", "0:03:20"]
        );
        // A GitLab project may lie in nested groups.
        assert_eq!(
            rows(&world, "Pipeline waits"),
            [format!("acme/app / {FIRST}"), format!("a/b/c / {FIRST}")]
        );
    }

    #[test]
    fn a_timeline_with_no_wait_or_no_step_covered_says_so() {
        let comments = [
            costs(FIRST, "s1"),
            timeline(FIRST, &["05T08:10:00Z start: s1 own"]),
            costs(SECOND, "s2"),
        ];
        each_forge(&comments, |world| {
            let text = printed(&args(world));
            assert!(
                text.contains(&format!("### Pipeline waits\n\n{NO_WAIT}\n")),
                "{text}"
            );
            assert_eq!(
                section(&printed(&of_sessions(world, SECOND))),
                format!(
                    "None of the steps the agents of `{SECOND}` were charged to has a line in the epic's timeline, so their phases and their durations are unknown.\n"
                )
            );
        });
    }

    #[test]
    fn an_epic_with_no_step_line_says_so_alone() {
        let run_alone = (
            format!("timeline:{FIRST}"),
            "### run\n- 2026-01-05T08:02:00Z note: panel 1: codex\n".to_owned(),
        );
        let costs = costs(FIRST, "s1");
        for comments in [vec![costs.clone()], vec![costs, run_alone]] {
            each_forge(&comments, |world| {
                for args in [args(world), of_sessions(world, FIRST)] {
                    assert_eq!(
                        section(&printed(&args)),
                        "No timeline in the epic: no checkpoint has recorded a step owner's log, so the steps' phases and their durations are unknown.\n"
                    );
                }
            });
        }
    }
}
