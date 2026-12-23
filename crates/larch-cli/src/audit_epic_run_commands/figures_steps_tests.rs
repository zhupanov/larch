//! *Steps*, *Quality* and the tables under them of `audit-epic-run figures`,
//! over epics read from the in-memory forge (#9226).

#[cfg(test)]
mod audit_epic_run_figures_steps_tests {
    use super::super::{
        across_tests::audit_epic_run_across_tests::{costs, session, timeline, world_on},
        figures_cost_tests::audit_epic_run_figures_cost_tests::{
            craft, replace, rows, section, values,
        },
        figures_tests::audit_epic_run_figures_tests::{
            LATE_ALONE, PROTOCOL_1, TWO_SESSIONS, args, cells, of_sessions, on_each_forge, printed,
        },
        read_tests::audit_epic_run_read_tests::World,
    };
    use larch_core::implement_epic::forge::ForgeKind;
    use std::{fmt::Write as _, fs};

    const K1: &str = "20260101T080000Z-00a1";
    const K2: &str = "20260102T080000Z-00b2";
    /// `TWO_SESSIONS`' second.
    const SECOND: &str = "20260107T080000Z-00b2";
    const REVIEW: [&str; 6] = [
        "Rounds",
        "Blocking",
        "Other",
        "Reached the cap",
        "Decided alone",
        "Red after agreed",
    ];
    const FOUND: [&str; 6] = [
        "Filed during the run",
        "A skill step's issues",
        "Bugs left by a step's own review",
        "Bugs found afterwards",
        "Against no step",
        "Against unknown",
    ];
    const BUG: [&str; 6] = [
        "Found in",
        "Against",
        "Filed",
        "Kind",
        "Worked by",
        "Issue state",
    ];

    /// `<step> <kind> <issue> <state> <review> <rounds> <blocking> <other>
    /// <capped> <red after> <decided alone>`.
    const STEPS: [&str; 7] = [
        "s1 issue 2 done agreed 2 1 3 1 1 0",
        "s2 issue 3 done - 0 0 0 0 0 0",
        "s3 issue 4 done agreed 1 5 5 5 5 5",
        "f1 reformat 5 done - 0 0 0 0 0 0",
        "k1 skill 6 done - 0 0 0 0 0 0",
        "2 issue 7 todo - 0 0 0 0 0 0",
        "s7 issue 21 merged - 0 0 0 0 0 0",
    ];
    /// `<issue> <found in> <against>`.
    const ISSUES: [&str; 6] = [
        "21 s1 s1",
        "22 s3 s1",
        "23 s2 none",
        "24 s2 unknown",
        "25 - -",
        "26 k1 none",
    ];

    fn body(steps: &[&str], found: Option<&[&str]>) -> String {
        let mut text = "The epic.\n\n<!-- implement-epic:state:begin -->\nProtocol: 2\n\n```state.tsv\nstep\tkind\tissue\tblocked_by\tmerge_after\tstate\tmr\thead\treview\trounds\tblocking\tother\tcapped\tred_after\tnote\tdecided_alone\n".to_owned();
        for step in steps {
            let [
                step,
                kind,
                issue,
                state,
                review,
                rounds,
                blocking,
                other,
                capped,
                red,
                alone,
            ] = <[&str; 11]>::try_from(step.split(' ').collect::<Vec<_>>()).expect("a step");
            let _ = writeln!(
                text,
                "{step}\t{kind}\tacme/app#{issue}\t-\t-\t{state}\t-\t-\t{review}\t{rounds}\t{blocking}\t{other}\t{capped}\t{red}\t-\t{alone}"
            );
        }
        text.push_str("```\n");
        if let Some(found) = found {
            text.push_str("\n```found.tsv\nissue\tfound_in\tagainst\tfiled\tadopt\n");
            for issue in found {
                let [issue, found_in, against] =
                    <[&str; 3]>::try_from(issue.split(' ').collect::<Vec<_>>()).expect("an issue");
                let _ = writeln!(
                    text,
                    "acme/app#{issue}\t{found_in}\t{against}\t2026-01-01\t-"
                );
            }
            text.push_str("```\n");
        }
        text + "<!-- implement-epic:state:end -->\n"
    }

    /// Two sessions of [`STEPS`]: s1 was reviewed in the first alone, and no
    /// reviewer was charged to s3. The second's session agent is number 2, the
    /// name of a step.
    fn worlds(found: Option<&[&str]>) -> [World; 2] {
        [ForgeKind::GitHub, ForgeKind::GitLab].map(|kind| {
            let first = session(
                K1,
                costs(
                    K1,
                    &[
                        "1 session 1.0000",
                        "s1 own 4.0000",
                        "s1 review-codex 0.5000",
                        "s1 own 1.0000",
                        "s2 own 2.0000",
                    ],
                    "",
                ),
                timeline(&[
                    ("s1", &["risk: moderate two modules"]),
                    ("s2", &["start: own"]),
                ]),
            );
            let second = session(
                K2,
                costs(
                    K2,
                    &[
                        "2 session 3.0000",
                        "s1 own 0.2500",
                        "s3 own 6.0000",
                        "s3 check-codex 0.2500",
                        "- other 0.5000",
                        "zz own 1.5000",
                    ],
                    "",
                ),
                timeline(&[
                    ("s1", &["start: own", "risk: hard: the landing"]),
                    ("s3", &["risk: easy a line"]),
                ]),
            );
            let world = world_on(
                kind,
                &body(&STEPS, found),
                &first.into_iter().chain(second).collect::<Vec<_>>(),
            );
            let faults = world.file("faults.tsv");
            assert!(!faults.contains("\tyes\t"), "{faults}");
            world
        })
    }

    fn step<const N: usize>(world: &World, step: &str, columns: [&str; N]) -> [String; N] {
        values(world, "Steps", step, columns)
    }

    fn quality<const N: usize>(world: &World, columns: [&str; N]) -> [String; N] {
        values(world, "Quality", "-", columns)
    }

    #[test]
    fn a_step_shows_review_figures_only_when_a_review_was_charged_to_it() {
        for world in worlds(Some(&ISSUES)) {
            let shown = printed(&args(&world));
            assert_eq!(step(&world, "s1", REVIEW), ["2", "1", "3", "1", "0", "1"]);
            // s3's state says a round, but it was charged a check alone.
            for unreviewed in ["s2", "s3", "f1", "k1", "2", "s7"] {
                assert_eq!(step(&world, unreviewed, REVIEW), ["-"; 6], "{unreviewed}");
            }
            assert_eq!(
                quality(
                    &world,
                    [
                        "Steps reviewed",
                        "Mean rounds a step",
                        "Findings that block",
                        "Findings that don't",
                        "Reached the cap",
                        "Decided alone",
                        "Red after agreed",
                    ]
                ),
                ["1", "2.00", "1", "3", "1", "0", "1"],
                "{shown}"
            );
            replace(&world, "agents.tsv", "\tcheck-codex\t", "\treview-cursor\t");
            printed(&args(&world));
            assert_eq!(step(&world, "s3", REVIEW), ["1", "5", "5", "5", "5", "5"]);
            assert_eq!(
                quality(&world, ["Steps reviewed", "Mean rounds a step"]),
                ["2", "1.50"]
            );
        }
    }

    #[test]
    fn a_step_in_review_with_no_figure_yet_counts_once_a_review_is_charged_to_it() {
        for world in worlds(None) {
            let s3 = "\tdone\t-\t-\tagreed\t1\t5\t5\t5\t5\t-\t5";
            replace(
                &world,
                "state.tsv",
                s3,
                "\treview\t-\t-\t-\t0\t0\t0\t0\t0\t-\t0",
            );
            printed(&args(&world));
            assert_eq!(step(&world, "s3", REVIEW), ["-"; 6]);
            let reviews = ["Steps reviewed", "Mean rounds a step"];
            assert_eq!(quality(&world, reviews), ["1", "2.00"]);
            replace(&world, "agents.tsv", "\tcheck-codex\t", "\treview-codex\t");
            printed(&args(&world));
            assert_eq!(step(&world, "s3", REVIEW), ["0"; 6]);
            assert_eq!(quality(&world, reviews), ["2", "1.00"]);
        }
    }

    #[test]
    fn a_steps_dollars_and_agents_are_its_rows_and_no_drivers() {
        for world in worlds(Some(&ISSUES)) {
            let shown = printed(&args(&world));
            assert_eq!(
                step(&world, "s1", ["Dollars", "Agents", "PRs"]),
                ["5.75", "own 3, review-codex 1", "-"]
            );
            // Session agent 2's row is no row of step 2.
            assert_eq!(step(&world, "2", ["Dollars", "Agents"]), ["-", "-"]);
            let kinds = |kind| {
                values(
                    &world,
                    "By kind",
                    kind,
                    ["Steps", "Dollars", "Dollars a step"],
                )
            };
            assert_eq!(kinds("issue"), ["5", "14.00", "2.80"]);
            assert_eq!(kinds("reformat"), ["1", "-", "-"]);
            for line in [
                "Charged to no step: 4.50, 22.5% of all (the drivers 4.00, the other agents 0.50).",
                "Charged to items the state has no step for: zz (1.50).",
            ] {
                assert!(shown.lines().any(|other| other == line), "{line}\n{shown}");
            }
            assert_eq!(
                values(
                    &world,
                    "By kind",
                    "summary",
                    [
                        "Charged to no step",
                        "Charged to no step, of all",
                        "Charged to no step, the drivers",
                        "Charged to no step, the other agents",
                    ]
                ),
                ["4.50", "22.5%", "4.00", "0.50"]
            );
        }
    }

    #[test]
    fn dollars_no_row_recorded_are_unknown() {
        for world in worlds(None) {
            craft(
                &world,
                &[&[("session", K1), ("item", "s1"), ("role", "own")]],
            );
            let shown = printed(&args(&world));
            assert_eq!(step(&world, "s1", ["Dollars", "Agents"]), ["-", "own 1"]);
            let line = "Charged to no step: -, - of all (the drivers -, the other agents -).";
            assert!(shown.lines().any(|other| other == line), "{shown}");
        }
    }

    #[test]
    fn a_steps_prs_are_the_states_comma_and_space_separated() {
        on_each_forge(TWO_SESSIONS, |world| {
            let state = world.file("state.tsv");
            let pr = state.lines().nth(1).and_then(|row| row.split('\t').nth(6));
            let pr = pr.expect("s1's PR").to_owned();
            replace(world, "state.tsv", &pr, &format!("{pr},{pr}9"));
            printed(&args(world));
            assert_eq!(step(world, "s1", ["PRs"]), [format!("{pr}, {pr}9")]);
        });
    }

    #[test]
    fn a_steps_risk_is_its_last_risk_line_and_the_unnamed_come_last() {
        for world in worlds(Some(&ISSUES)) {
            let shown = printed(&args(&world));
            let risk = |name| step(&world, name, ["Risk"])[0].clone();
            assert_eq!([risk("s1"), risk("s2"), risk("s3")], ["hard", "-", "easy"]);
            let order: Vec<&str> = section(&shown, "By risk")
                .lines()
                .filter(|line| line.starts_with("| "))
                .skip(1)
                .filter_map(|line| line.split(' ').nth(1))
                .collect();
            assert_eq!(order, ["easy", "hard", "-"], "{shown}");
            let figures = |level| {
                values(
                    &world,
                    "By risk",
                    level,
                    [
                        "Steps",
                        "Dollars",
                        "Steps reviewed",
                        "Mean rounds a step",
                        "Reached the cap",
                        "Bugs",
                    ],
                )
            };
            assert_eq!(figures("hard"), ["1", "5.75", "1", "2.00", "1", "2"]);
            assert_eq!(figures("easy"), ["1", "6.25", "0", "-", "-", "0"]);
            assert_eq!(figures("-"), ["5", "2.00", "0", "-", "-", "0"]);
            let key = ["Steps", "s1", "Risk"].map(str::to_owned);
            assert_eq!(
                cells(&world)[&key][2],
                format!("state,costs:{K1},costs:{K2},timeline:{K1},timeline:{K2}")
            );
        }
    }

    #[test]
    fn a_level_of_another_name_stands_before_the_unnamed() {
        let [world, _] = worlds(None);
        replace(&world, "timeline.tsv", "easy a line", "odd a line");
        let shown = printed(&args(&world));
        let text = section(&shown, "By risk");
        let at = |row: &str| {
            text.find(&format!("\n{row}"))
                .unwrap_or_else(|| panic!("{row}: {text}"))
        };
        assert!(at("| hard |") < at("| odd |") && at("| odd |") < at("| - |"));
    }

    #[test]
    fn a_state_from_before_decided_alone_leaves_it_unknown() {
        on_each_forge(PROTOCOL_1, |world| {
            printed(&args(world));
            assert_eq!(step(world, "s1", ["Rounds", "Decided alone"])[1], "-");
            assert_ne!(step(world, "s1", ["Rounds"]), ["-"], "it was reviewed");
            assert_eq!(quality(world, ["Decided alone"]), ["-"]);
        });
    }

    #[test]
    fn each_issue_the_run_filed_counts_by_the_step_it_is_against() {
        for world in worlds(Some(&ISSUES)) {
            fs::write(
                world.path().join("bugs.tsv"),
                "issue\tstep\tkind\tstate\tclosed_as\tclosed\tarchived\n\
acme/app#21\ts1\t-\topened\t-\t-\tno\nacme/app#22\ts3\t-\tclosed\tdone\t2026-01-03\tno\nacme/app#23\ts2\t-\tunknown\t-\t-\t?\n",
            )
            .expect("bugs.tsv");
            let shown = printed(&args(&world));
            assert_eq!(
                quality(&world, FOUND),
                ["5", "1", "1", "1", "1", "2"],
                "{shown}"
            );
            let bug = |number: u32| {
                values(
                    &world,
                    "Bugs filed during the run",
                    &format!("acme/app#{number}"),
                    BUG,
                )
            };
            assert_eq!(rows(&world, "Bugs filed during the run").len(), 5);
            let day = "2026-01-01";
            assert_eq!(
                bug(21),
                [
                    "s1",
                    "s1",
                    day,
                    "left by its own review",
                    "s7 merged",
                    "open"
                ]
            );
            assert_eq!(
                bug(22),
                ["s3", "s1", day, "found afterwards", "-", "closed"]
            );
            assert_eq!(
                bug(23),
                ["s2", "none", day, "against no step", "-", "unknown"]
            );
            assert_eq!(bug(24)[1..4], ["unknown", day, "unknown"]);
            assert_eq!(bug(25)[..4], ["-", "unknown", day, "unknown"]);
            // An audit read before larch asked the forge.
            for name in ["bugs.tsv", "followups.tsv"] {
                fs::remove_file(world.path().join(name)).expect(name);
            }
            printed(&args(&world));
            let key = "acme/app#21";
            let state = values(&world, "Bugs filed during the run", key, ["Issue state"]);
            assert_eq!(state, ["-"]);
        }
    }

    #[test]
    fn a_skill_steps_bug_of_a_step_is_listed_and_its_follow_up_is_not() {
        for world in worlds(Some(&["31 k1 s1", "32 k1 -"])) {
            printed(&args(&world));
            assert_eq!(quality(&world, FOUND), ["0", "2", "0", "1", "0", "0"]);
            let listed = rows(&world, "Bugs filed during the run");
            assert_eq!(listed.into_iter().collect::<Vec<_>>(), ["acme/app#31"]);
        }
    }

    #[test]
    fn a_state_with_no_found_table_leaves_the_bugs_unknown() {
        for world in worlds(None) {
            let shown = printed(&args(&world));
            assert_eq!(quality(&world, FOUND), ["-"; 6]);
            assert_eq!(
                section(&shown, "Bugs filed during the run").trim(),
                "No found list: the state block has none, so the bugs are unknown."
            );
            assert_eq!(values(&world, "By risk", "hard", ["Bugs"]), ["-"]);
        }
        for world in worlds(Some(&[])) {
            let shown = printed(&args(&world));
            assert_eq!(quality(&world, FOUND), ["0"; 6]);
            assert_eq!(section(&shown, "Bugs filed during the run").trim(), "None.");
        }
    }

    #[test]
    fn with_no_state_there_is_one_sentence_and_no_table() {
        let absent = "No state block in the epic: no run of /implement-epic has written one, so there are no steps to charge, and no review figures.";
        on_each_forge(LATE_ALONE, |world| {
            let shown = printed(&args(world));
            assert!(
                shown.contains(&format!("\n## Steps\n\n{absent}\n\n### By reviewer\n")),
                "{shown}"
            );
        });
        // A state block that can't be read is there.
        on_each_forge(TWO_SESSIONS, |world| {
            fs::remove_file(world.path().join("state.tsv")).expect("state.tsv");
            let shown = printed(&args(world));
            let unread = "The epic's state block can't be read, so there are no steps to charge, and no review figures.";
            assert!(
                shown.contains(&format!("\n## Steps\n\n{unread}\n\n### By reviewer\n")),
                "{shown}"
            );
        });
    }

    #[test]
    fn a_selected_session_shows_the_steps_its_agents_were_charged_to() {
        on_each_forge(TWO_SESSIONS, |world| {
            let shown = printed(&of_sessions(world, SECOND));
            let named = format!(
                "With --session, the steps the agents of `{SECOND}` were charged to alone: 1 of the state's 3, with those sessions' dollars and agents alone, and the state's figures, the run's latest, not what they were in those sessions; Quality counts the issues found in those steps, and the bugs against them."
            );
            assert!(shown.contains(&named), "{shown}");
            let over = format!("Over the steps the agents of `{SECOND}` were charged to (Steps).");
            assert!(shown.contains(&over), "{shown}");
            assert_eq!(rows(world, "Steps").into_iter().collect::<Vec<_>>(), ["s2"]);
            assert_eq!(step(world, "s2", ["Dollars"]), ["6.40"]);
            assert_eq!(quality(world, FOUND), ["1", "0", "0", "0", "1", "0"]);
        });
        for world in worlds(Some(&["21 s1 s1", "22 s3 s1", "23 s2 none", "24 s2 s3"])) {
            printed(&of_sessions(&world, K2));
            // s1's review was charged in the first session.
            assert_eq!(step(&world, "s1", ["Dollars", "Rounds"]), ["0.25", "2"]);
            assert_eq!(quality(&world, FOUND), ["2", "0", "1", "2", "0", "0"]);
            // s7 is no step of the session, and works its bug all the same.
            let bugs = "Bugs filed during the run";
            assert_eq!(rows(&world, bugs).len(), 3);
            let worked = values(&world, bugs, "acme/app#21", ["Worked by"]);
            assert_eq!(worked, ["s7 merged"]);
        }
    }

    #[test]
    fn a_selected_sessions_bugs_leave_out_a_step_the_state_no_longer_has() {
        // The second session's agents were charged to zz, no step of the state.
        for world in worlds(Some(&["21 zz none", "22 zz s1", "23 s1 zz", "24 s2 zz"])) {
            printed(&of_sessions(&world, K2));
            assert_eq!(quality(&world, FOUND), ["1", "0", "0", "1", "0", "0"]);
            let listed = rows(&world, "Bugs filed during the run");
            assert_eq!(
                listed.into_iter().collect::<Vec<_>>(),
                ["acme/app#22", "acme/app#23"]
            );
        }
    }

    #[test]
    fn a_selected_skill_steps_bug_is_listed_when_its_target_is_not_covered() {
        // The second session's agents were charged to k1 and not to s2.
        for world in worlds(Some(&["31 k1 s2", "32 k1 none"])) {
            replace(&world, "agents.tsv", "\tzz\t", "\tk1\t");
            printed(&of_sessions(&world, K2));
            assert_eq!(quality(&world, FOUND), ["0", "2", "0", "0", "0", "0"]);
            let listed = rows(&world, "Bugs filed during the run");
            assert_eq!(listed.into_iter().collect::<Vec<_>>(), ["acme/app#31"]);
        }
    }
}
