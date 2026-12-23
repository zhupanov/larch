//! *Skill steps* of `audit-epic-run figures`, over an epic read from the
//! in-memory forge (#9231).
//!
//! In its fixture `k1` ran a skill that gave every optional field, in two
//! sessions, and `k2` one that gave none and never handed back. `s1` is no
//! skill step. No test has a scratch directory or a transcript of the run; the
//! tables that `read` fills from transcripts are written by hand.

#[cfg(test)]
mod audit_epic_run_figures_skill_steps_tests {
    use super::super::{
        figures_cost_tests::audit_epic_run_figures_cost_tests::{replace, rows, section, values},
        figures_tests::audit_epic_run_figures_tests::{
            LATE_ALONE, SKILL_STEPS, TWO_SESSIONS, args, cells, of_sessions, on_each_forge,
            printed, shows_golden, world_with,
        },
        read_tests::audit_epic_run_read_tests::{World, closed_issue},
    };
    use larch_core::implement_epic::forge::{ForgeKind, Resolution};
    use std::{fmt::Write as _, fs};

    const FIRST: &str = "20260210T080000Z-00e1";
    const SECOND: &str = "20260211T080000Z-00f2";
    const TARGET: [&str; 3] = ["Reports", "Last report", "Fix made"];
    const STARTED: [&str; 4] = ["Agents", "Starts", "Dollars", "Targets given"];
    const HANDED: [&str; 5] = [
        "Started as",
        "Dollars",
        "Notices",
        "Finished",
        "Outstanding",
    ];
    const ISSUES: [&str; 7] = [
        "Issues",
        "Open",
        "Closed",
        "Unknown",
        "Won't do",
        "Archived",
        "Last closed",
    ];

    /// The fixture on both forges. `#7` is open, `#8` closed as won't do,
    /// `acme/old#1` closed in an archived repository, and no forge can answer
    /// for `#9`. `#10` was found in s1.
    fn worlds() -> [World; 2] {
        [ForgeKind::GitHub, ForgeKind::GitLab].map(|kind| {
            world_with(kind, SKILL_STEPS, |world| {
                for issue in ["acme/app#7", "acme/app#10"] {
                    world.forge.add_issue(issue, "Found", "");
                }
                closed_issue(world, "acme/app#8", Some(Resolution::NotPlanned));
                closed_issue(world, "acme/old#1", Some(Resolution::Completed));
                for (project, archived) in [("acme/app", false), ("acme/old", true)] {
                    world
                        .forge
                        .state()
                        .archived
                        .insert(project.to_owned(), archived);
                }
            })
        })
    }

    /// What `read` found of the agents' transcripts: c5's says it did not
    /// finish, and c7's was not read.
    fn write_transcripts(world: &World) {
        let handoffs = format!(
            "session\tagent\titem\tdescription\ttranscript\tfinished\toutstanding
{FIRST}\tc2\tk1\tk1 skill\tyes\tyes\t-
{FIRST}\tc5\tk2\tk2 skill\tyes\tno\tCI on acme/app#5
{SECOND}\tc7\tk1\tk1 skill 2\tno\t-\t-
"
        );
        let mut notices =
            "session\tagent\titem\ttime\tchild\tchild_description\toperation\n".to_owned();
        for (child, operation) in [
            ("kid1", "larch bgjob wait"),
            ("kid2", "larch bgjob wait"),
            ("kid1", "larch bgjob wait"),
            ("kid1", "command make"),
            ("-", "unknown"),
        ] {
            writeln!(
                notices,
                "{FIRST}\tc2\tk1\t2026-02-10T09:00:00Z\t{child}\tacme/app sweep\t{operation}"
            )
            .expect("write");
        }
        for (name, text) in [("skill-handoffs.tsv", handoffs), ("notices.tsv", notices)] {
            fs::write(world.path().join(name), text).expect(name);
        }
    }

    /// The first cells of each row of the tables under a heading.
    fn firsts(shown: &str, heading: &str, columns: usize) -> Vec<String> {
        section(shown, heading)
            .lines()
            .filter(|line| line.starts_with("| ") && !line.starts_with("| Skill step"))
            .map(|line| {
                let cells: Vec<&str> = line.split(" | ").take(columns).collect();
                cells.join(" | ").trim_start_matches("| ").to_owned()
            })
            .collect()
    }

    #[test]
    fn two_skills_match_their_golden_files() {
        for world in worlds() {
            shows_golden(&world, SKILL_STEPS);
            let faults = world.file("faults.tsv");
            assert_eq!(faults.lines().count(), 1, "{faults}");
        }
    }

    #[test]
    fn a_targets_reports_count_over_the_sessions_and_the_last_one_names_how() {
        for world in worlds() {
            let shown = printed(&args(&world));
            let target = |row: &str| values(&world, "Targets", &format!("k1 / {row}"), TARGET);
            // The later report, which says nothing of a fix, takes none away.
            assert_eq!(target("acme/app"), ["2", "relayed", "yes"]);
            assert_eq!(target("acme/lib"), ["1", "none", "-"]);
            assert_eq!(target("acme/web"), ["1", "gathered", "no"]);
            assert_eq!(values(&world, "Targets", "k2 / -", TARGET), ["-"; 3]);
            assert_eq!(
                firsts(&shown, "Targets", 2),
                [
                    "k1 | `acme/app`",
                    "k1 | `acme/lib`",
                    "k1 | `acme/web`",
                    "k2 | -",
                    "k1 | 3",
                    "k2 | 0"
                ]
            );
        }
    }

    #[test]
    fn a_steps_started_agents_are_summed_and_its_own_are_not() {
        for world in worlds() {
            printed(&args(&world));
            let started = |step| values(&world, "Targets", step, STARTED);
            assert_eq!(started("k1"), ["3", "4", "1.40", "3"]);
            // Its agent was recorded, and started none.
            assert_eq!(started("k2"), ["0", "0", "0.00", "-"]);
            let rests = |step: &str, column: &str| {
                cells(&world)[&["Targets", step, column].map(str::to_owned)][2].clone()
            };
            assert_eq!(
                rests("k1", "Dollars"),
                format!("costs:{FIRST},costs:{SECOND}")
            );
            assert_eq!(rests("k1", "Targets given"), format!("timeline:{SECOND}"));
            assert_eq!(rests("k2", "Agents"), format!("costs:{FIRST}"));
        }
    }

    #[test]
    fn a_step_with_no_cost_row_is_unknown_in_every_table() {
        for world in worlds() {
            replace(&world, "agents.tsv", "\tk2\tskill\t", "\tk3\tskill\t");
            let shown = printed(&args(&world));
            assert_eq!(values(&world, "Targets", "k2", STARTED), ["-"; 4]);
            assert_eq!(values(&world, "Hand-offs", "k2 / -", HANDED), ["-"; 5]);
            assert_eq!(
                firsts(&shown, "Notices by child", 5).last().expect("a row"),
                "k2 | - | - | - | -"
            );
        }
    }

    #[test]
    fn a_recorded_hand_back_goes_before_what_the_transcript_says() {
        for world in worlds() {
            // Nothing but the epic: k2's agent never handed back.
            printed(&args(&world));
            let handed = |row: &str| values(&world, "Hand-offs", row, HANDED);
            let unfinished =
                world.own("acme/web<pr>42; the review of acme/web; acme/lib: no report");
            let first = ["k1 skill", "1.50", "3", "no", &unfinished];
            assert_eq!(handed("k1 / c2"), first);
            assert_eq!(handed("k1 / c7"), ["k1 skill 2", "0.60", "0", "yes", "-"]);
            assert_eq!(handed("k2 / c5"), ["k2 skill", "0.50", "0", "-", "-"]);
            write_transcripts(&world);
            let shown = printed(&args(&world));
            assert_eq!(handed("k1 / c2"), first);
            assert_eq!(handed("k2 / c5")[3..], ["no", "CI on acme/app#5"]);
            assert_eq!(
                firsts(&shown, "Hand-offs", 2),
                ["k1 | `c2`", "k1 | `c7`", "k2 | `c5`"]
            );
        }
    }

    #[test]
    fn an_unfinished_hand_back_leaves_each_cell_it_gave() {
        let [world, _] = worlds();
        let outstanding = || {
            printed(&args(&world));
            let [left] = values(&world, "Hand-offs", "k1 / c2", ["Outstanding"]);
            left
        };
        let given =
            "acme/web#42\tacme/lib: no report\tacme/app#7,acme/app#8\tthe review of acme/web";
        let some = "none\tacme/lib: no report\tacme/app#7,acme/app#8\t-";
        replace(&world, "skill-steps.tsv", given, some);
        assert_eq!(outstanding(), "none; acme/lib: no report");
        replace(&world, "skill-steps.tsv", some, "none\t-\t-\tnone");
        assert_eq!(outstanding(), "none; none");
        // It gave no cell, so what its transcript says stands.
        replace(&world, "skill-steps.tsv", "none\t-\t-\tnone", "-\t-\t-\t-");
        assert_eq!(outstanding(), "-");
        write_transcripts(&world);
        replace(
            &world,
            "skill-handoffs.tsv",
            "k1 skill\tyes\tyes\t-",
            "k1 skill\tyes\tno\tCI on acme/web#42",
        );
        assert_eq!(outstanding(), "CI on acme/web#42");
    }

    #[test]
    fn a_finished_hand_back_keeps_what_the_transcript_left_outstanding() {
        let [world, _] = worlds();
        write_transcripts(&world);
        replace(
            &world,
            "skill-handoffs.tsv",
            "k1 skill 2\tno\t-\t-",
            "k1 skill 2\tyes\tno\tCI on acme/app#41",
        );
        printed(&args(&world));
        assert_eq!(
            values(&world, "Hand-offs", "k1 / c7", HANDED)[3..],
            ["yes", "CI on acme/app#41"]
        );
    }

    #[test]
    fn agents_stand_by_their_first_request_then_their_id() {
        let [world, _] = worlds();
        // Later by a fraction, then none at all.
        replace(
            &world,
            "agents.tsv",
            "2026-02-11T08:05:00Z",
            "2026-02-10T08:04:59.5Z",
        );
        let shown = printed(&args(&world));
        assert_eq!(
            firsts(&shown, "Hand-offs", 2)[..2],
            ["k1 | `c7`", "k1 | `c2`"]
        );
        replace(
            &world,
            "agents.tsv",
            "2026-02-10T08:04:59.5Z",
            "2026-02-10T08:05:00Z",
        );
        let shown = printed(&args(&world));
        assert_eq!(
            firsts(&shown, "Hand-offs", 2)[..2],
            ["k1 | `c2`", "k1 | `c7`"]
        );
    }

    #[test]
    fn notices_group_by_the_child_and_what_it_waited_on() {
        for world in worlds() {
            printed(&args(&world));
            let unread = |agent, count: &str| {
                let row = format!("{agent} / unknown / unknown");
                assert_eq!(
                    values(&world, "Notices by child", &row, ["Notices"]),
                    [count]
                );
            };
            unread("k1 / k1 skill", "3");
            unread("k2 / k2 skill", "0");
            write_transcripts(&world);
            let shown = printed(&args(&world));
            assert_eq!(
                firsts(&shown, "Notices by child", 5),
                [
                    "k1 | k1 skill | acme/app sweep (`kid1`) | larch bgjob wait | 2",
                    "k1 | k1 skill | acme/app sweep (`kid2`) | larch bgjob wait | 1",
                    "k1 | k1 skill | acme/app sweep (`kid1`) | command make | 1",
                    "k1 | k1 skill | acme/app sweep | unknown | 1",
                    "k1 | k1 skill 2 | unknown | unknown | 0",
                    "k2 | k2 skill | none | - | 0",
                ]
            );
        }
    }

    #[test]
    fn follow_ups_count_by_kind_and_the_unanswered_apart() {
        for world in worlds() {
            printed(&args(&world));
            let kind = |row: &str| values(&world, "Follow-up issues", row, ISSUES);
            assert_eq!(kind("k1 / -"), ["1", "0", "0", "1", "0", "0", "-"]);
            assert_eq!(
                kind("k1 / follow-up"),
                ["2", "1", "1", "0", "1", "0", "2026-01-02"]
            );
            assert_eq!(
                kind("k1 / upstream"),
                ["1", "0", "1", "0", "0", "1", "2026-01-02"]
            );
            assert_eq!(
                kind("k1 / all"),
                ["4", "1", "2", "1", "1", "1", "2026-01-02"]
            );
            assert_eq!(kind("k2 / all"), ["0", "0", "0", "0", "0", "0", "-"]);
            assert_eq!(rows(&world, "Follow-up issues").len(), 5);
            let key = ["Follow-up issues", "k1 / all", "Open"].map(str::to_owned);
            assert_eq!(cells(&world)[&key][1..], ["-", "state"]);
        }
    }

    #[test]
    fn an_unknown_archived_flag_or_closing_day_is_no_figure() {
        let [world, _] = worlds();
        let closed = "acme/old#1\tk1\tupstream\tclosed\tdone\t2026-01-02\tyes";
        let undated = "acme/old#1\tk1\tupstream\tclosed\tdone\t?\tyes";
        let kind = |row: &str| {
            printed(&args(&world));
            values(&world, "Follow-up issues", row, ISSUES)
        };
        replace(&world, "followups.tsv", closed, undated);
        assert_eq!(kind("k1 / upstream")[6], "-");
        assert_eq!(kind("k1 / all")[6], "2026-01-02");
        // Of two known days the later one, which stands second.
        let later = "acme/old#1\tk1\tupstream\tclosed\tdone\t2026-01-05\tyes";
        replace(&world, "followups.tsv", undated, later);
        assert_eq!(kind("k1 / all")[6], "2026-01-05");
        replace(&world, "followups.tsv", later, undated);
        let unarchived = "acme/old#1\tk1\tall\tclosed\tdone\t2026-01-02\t?";
        replace(&world, "followups.tsv", undated, unarchived);
        // A skill may name a kind as the row of them all is.
        assert_eq!(
            kind("k1 / all, a kind"),
            ["1", "0", "0", "1", "0", "0", "-"]
        );
        assert_eq!(kind("k1 / all")[..4], ["4", "1", "1", "2"]);
    }

    #[test]
    fn an_audit_read_before_the_forge_was_asked_knows_no_follow_up() {
        for world in worlds() {
            fs::remove_file(world.path().join("followups.tsv")).expect("followups.tsv");
            printed(&args(&world));
            for step in ["k1 / -", "k2 / -"] {
                assert_eq!(values(&world, "Follow-up issues", step, ISSUES), ["-"; 7]);
            }
            assert_eq!(rows(&world, "Follow-up issues").len(), 2);
        }
    }

    #[test]
    fn a_selected_session_shows_its_own_agents_and_records() {
        for world in worlds() {
            printed(&of_sessions(&world, SECOND));
            let kept = |table: &str| rows(&world, table).into_iter().collect::<Vec<_>>();
            assert_eq!(kept("Targets"), ["k1", "k1 / acme/app"]);
            assert_eq!(
                values(&world, "Targets", "k1 / acme/app", TARGET),
                ["1", "relayed", "-"]
            );
            assert_eq!(
                values(&world, "Targets", "k1", STARTED),
                ["1", "1", "0.40", "3"]
            );
            assert_eq!(kept("Hand-offs"), ["k1 / c7"]);
            assert_eq!(
                values(&world, "Follow-up issues", "k1 / all", ["Issues"]),
                ["4"]
            );
        }
    }

    #[test]
    fn a_selected_sessions_records_show_a_step_none_of_its_agents_was_charged_to() {
        let [world, _] = worlds();
        // The second session's costs comment is lost, its timeline is not.
        let agents = world.file("agents.tsv");
        let kept: Vec<&str> = agents
            .lines()
            .filter(|line| !line.starts_with(SECOND))
            .collect();
        fs::write(world.path().join("agents.tsv"), kept.join("\n") + "\n").expect("agents");
        printed(&of_sessions(&world, SECOND));
        assert_eq!(
            values(&world, "Targets", "k1", STARTED),
            ["-", "-", "-", "3"]
        );
        assert_eq!(
            values(&world, "Follow-up issues", "k1 / -", ISSUES),
            ["-"; 7]
        );
        assert_eq!(rows(&world, "Hand-offs").len(), 1);
        for name in ["skill-steps.tsv", "skill-reports.tsv"] {
            replace(
                &world,
                name,
                &format!("\n{SECOND}\tk1\t"),
                &format!("\n{FIRST}\tk1\t"),
            );
        }
        let shown = printed(&of_sessions(&world, SECOND));
        assert_eq!(
            section(&shown, "Skill steps").trim(),
            format!(
                "None of the state's skill steps was worked in `{SECOND}`: no agent of theirs was charged to one, and they recorded no hand-back or report of one."
            )
        );
    }

    #[test]
    fn with_no_skill_step_there_is_one_sentence() {
        let says = |world: &World, sentence: &str| {
            let shown = printed(&args(world));
            assert_eq!(section(&shown, "Skill steps").trim(), sentence);
        };
        on_each_forge(LATE_ALONE, |world| {
            says(world, "No state in the epic: no skill step to read.");
        });
        on_each_forge(TWO_SESSIONS, |world| {
            says(world, "No skill step in the state.");
            fs::remove_file(world.path().join("state.tsv")).expect("state.tsv");
            says(
                world,
                "The epic's state block can't be read: no skill step to read.",
            );
        });
    }
}
