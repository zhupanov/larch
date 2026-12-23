//! *Anomalies* and *Skill since* of `audit-epic-run figures` over a faked
//! history of the skill (#9233).

#[cfg(test)]
mod audit_epic_run_anomalies_tests {
    use super::super::{
        figures_tests::audit_epic_run_figures_tests::{
            ANOMALIES, args, of_sessions, printed, shows_golden, world, world_with,
        },
        read_tests::audit_epic_run_read_tests::{
            LARCH, SKILL, World, closed_issue, epic_names, upstream,
        },
    };
    use larch_core::implement_epic::forge::ForgeKind;
    use std::fs;

    /// `ANOMALIES`' sessions. The third recorded anomalies alone, and upstream
    /// doesn't have the fourth's source commit.
    const ONE: &str = "20260102T080000Z-00a1";
    const TWO: &str = "20260102T100000Z-00b2";
    const THREE: &str = "20260102T110000Z-00c3";
    const FOUR: &str = "20260102T120000Z-00d4";

    /// `ANOMALIES` on one forge, beside larch's own history on GitHub.
    fn beside_upstream(kind: ForgeKind) -> World {
        let id = |pair: &str| pair.repeat(20);
        let [base, fix, plain, other, merge, both] = ["10", "20", "30", "40", "50", "60"].map(id);
        world_with(kind, ANOMALIES, |world| {
            world.forge.add_issue("acme/app#5", "The wait", "");
            closed_issue(world, "acme/app#6", None);
            let github = upstream(
                LARCH,
                &[
                    (
                        &both,
                        "11:30:00",
                        "Fix the reviewer (#47)\n\nFixes #43. See #40, #44.",
                        &[SKILL],
                    ),
                    (
                        &merge,
                        "11:20:00",
                        "Merge pull request #42 from acme/x\n\nTell a late | relay",
                        &[SKILL],
                    ),
                    (&other, "10:30:00", "Not the skill's", &["README.md"]),
                    (&plain, "09:30:00", "Reword a line", &[SKILL]),
                    (&fix, "08:30:00", "Free the queue\n\nFixes #41", &[SKILL]),
                    (&base, "07:00:00", "Release", &[SKILL]),
                ],
            );
            let (_, url, _) = epic_names(kind);
            github.add_issue("zhupanov/larch#40", "The queue", "Stood still");
            github.add_issue("zhupanov/larch#41", "The lock", "Fixes #40");
            github.add_issue("zhupanov/larch#42", "Relays", &format!("Seen in {url}."));
            github.add_issue("zhupanov/larch#43", "The reviewer", "Said nothing");
            let mut state = github.state();
            for issue in ["zhupanov/larch#41", "zhupanov/larch#43"] {
                state.issues.get_mut(issue).expect("an issue").open = false;
            }
        })
    }

    fn on_each_forge(test: impl Fn(&World)) {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            test(&beside_upstream(kind));
        }
    }

    /// The text under the heading `name`, its table's rows without their
    /// header.
    fn section(world: &World, name: &str) -> Vec<String> {
        let text = world.file("figures.md");
        let (_, rest) = text
            .split_once(&format!("# {name}\n\n"))
            .unwrap_or_else(|| panic!("no {name}: {text}"));
        let own = rest.split("\n#").next().unwrap_or_default();
        let rule = own.lines().position(|line| line.starts_with("|---"));
        own.lines()
            .skip(rule.map_or(0, |at| at + 1))
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// The cells of a table's row.
    fn cells(row: &str) -> Vec<&str> {
        row.trim_matches('|').split(" | ").map(str::trim).collect()
    }

    #[test]
    fn anomalies_and_the_skills_history_match_their_golden_files() {
        on_each_forge(|world| shows_golden(world, ANOMALIES));
    }

    #[test]
    fn a_selected_session_marks_the_commits_by_its_own_anomalies() {
        on_each_forge(|world| {
            // The last commit closes the second session's anomaly's issue, and
            // names the first's.
            let last = |session: &str| {
                printed(&of_sessions(world, session));
                let rows = section(world, "Later commits to the skill");
                let row = rows.iter().find(|row| row.starts_with("| `6060"));
                let row = cells(row.expect("the last commit"));
                [row[5], row[6], row[7]].map(str::to_owned)
            };
            assert_eq!(
                last(ONE),
                [
                    "worth a look".to_owned(),
                    format!("names zhupanov/larch#40: {ONE} A3"),
                    format!("`anomalies:{ONE}#A3`"),
                ]
            );
            assert!(
                section(world, "Later commits to the skill")
                    .contains(&"Explicit fix: 1. Worth a look: 2. Neither: 1.".to_owned())
            );
            assert_eq!(
                section(world, "Worth a look, their issues")[..5],
                [
                    "| `50505050` | #42 | open | - |".to_owned(),
                    format!("| `60606060` | #43 | closed | `anomalies:{ONE}#A3` |"),
                    format!("| `60606060` | #47 | unknown | `anomalies:{ONE}#A3` |"),
                    format!("| `60606060` | #40 | open | `anomalies:{ONE}#A3` |"),
                    format!("| `60606060` | #44 | unknown | `anomalies:{ONE}#A3` |"),
                ]
            );
            assert_eq!(
                last(TWO),
                [
                    "explicit fix".to_owned(),
                    format!("zhupanov/larch#43: {TWO} A3"),
                    format!("`anomalies:{TWO}#A3`"),
                ]
            );
            assert_eq!(last(THREE), ["-", "-", "-"]);
            // It started after them all, and its source commit has no time.
            printed(&of_sessions(world, FOUR));
            assert_eq!(section(world, "Later commits to the skill"), ["None."]);
        });
    }

    #[test]
    fn a_selected_sessions_later_commits_start_at_its_own_baseline() {
        on_each_forge(|world| {
            // It recorded no source commit, so its baseline is its start.
            printed(&of_sessions(world, THREE));
            let rows = section(world, "Later commits to the skill");
            let commits: Vec<&str> = rows[..2].iter().map(|row| cells(row)[0]).collect();
            assert_eq!(commits, ["`50505050`", "`60606060`"]);
            assert_eq!(rows[2], "Explicit fix: 0. Worth a look: 1. Neither: 1.");
            assert_eq!(section(world, "Anomalies").len(), 2);
        });
    }

    #[test]
    fn a_selected_session_with_no_anomaly_has_none_covered() {
        on_each_forge(|world| {
            printed(&of_sessions(world, FOUR));
            assert_eq!(
                section(world, "Anomalies"),
                ["None in the sessions covered."]
            );
        });
    }

    #[test]
    fn a_read_from_before_a_table_gives_its_unknown() {
        on_each_forge(|world| {
            let remove = |name: &str| fs::remove_file(world.path().join(name)).expect("a table");
            remove("skill-issues.tsv");
            printed(&args(world));
            assert_eq!(
                section(world, "Worth a look, their issues"),
                ["Unknown: the audit was read before the issues' states were."]
            );

            remove("skill-marks.tsv");
            printed(&of_sessions(world, ONE));
            let rows = section(world, "Later commits to the skill");
            assert_eq!(
                cells(&rows[0])[5..],
                [
                    "?",
                    "unknown for these sessions: no mark evidence, read the epic again",
                    "-"
                ]
            );
            assert_eq!(
                rows[4],
                "Explicit fix: ?. Worth a look: ?. Neither: ?. Unknown: 4."
            );
            assert_eq!(
                section(world, "Worth a look, their issues"),
                [
                    "Unknown: the commits' marks are unknown for these sessions, read the epic again."
                ]
            );

            remove("skill-commits.tsv");
            remove("skills.tsv");
            printed(&args(world));
            for (name, sentence) in [
                (
                    "Skill since",
                    "Unknown: the audit was read before the sessions' skills were.",
                ),
                (
                    "Later commits to the skill",
                    "Unknown: the audit was read before the skill's commits were.",
                ),
            ] {
                assert_eq!(section(world, name), [sentence]);
            }
        });
    }

    #[test]
    fn a_comment_that_cannot_be_read_leaves_its_anomalies_unknown() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let epic = "=== body\nThe epic.\n=== timeline:20260102T080000Z-00a1\n### run\n=== anomalies:20260102T080000Z-00a1:2\nA1. x\n";
            let world = world(kind, [epic, "", ""]);
            printed(&args(&world));
            assert_eq!(
                section(&world, "Anomalies"),
                [format!(
                    "Unknown: the anomalies of `{ONE}`, whose anomalies comment can't be read."
                )]
            );
            assert_eq!(
                section(&world, "By state")[0],
                format!("| `{ONE}` | - | - | - | - | - | - | `timeline:{ONE}` |")
            );
        }
    }

    #[test]
    fn a_read_from_before_the_anomalies_leaves_them_unknown() {
        on_each_forge(|world| {
            fs::remove_file(world.path().join("anomalies.tsv")).expect("a table");
            printed(&args(world));
            assert_eq!(
                section(world, "Anomalies"),
                ["Unknown: the audit was read before the anomalies were."]
            );
            let rows = section(world, "By state");
            assert_eq!(rows.len(), 4, "{rows:?}");
            for row in rows {
                assert_eq!(cells(&row)[1..7], ["-"; 6], "{row}");
            }
        });
    }

    #[test]
    fn a_session_whose_only_comment_is_broken_keeps_its_session() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let epic = "=== body\nThe epic.\n=== anomalies:20260102T080000Z-00a1:2\nA1. x\n";
            let world = world(kind, [epic, "", ""]);
            printed(&args(&world));
            let text = world.file("figures.tsv");
            for table in ["By state", "Skill since"] {
                let own: Vec<&str> = text
                    .lines()
                    .filter(|line| line.starts_with(&format!("{table}\t{ONE}\t")))
                    .collect();
                assert!(!own.is_empty(), "no {table}: {text}");
                for line in own {
                    assert!(line.ends_with(&format!("\t{ONE}\t-")), "{line}");
                }
            }
        }
    }
}
