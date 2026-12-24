//! The per-step cost table and protocol 2's done summary (#9156), on both
//! fake forges.
#[cfg(test)]
mod cost_table_tests {
    use super::super::{
        World, block_on, lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names,
    };
    use crate::implement_epic_commands::{
        FileArgs, Run, TableArgs,
        checkpoint::{finish, finish_epic, web_host},
        cost_table::{done_lines, table_lines, table_verb},
    };
    use larch_core::implement_epic::{
        blocks::compose_comments,
        cost::{AGENTS_HEADER, ROWS_HEADER},
        forge::{ChangeSize, Comment, ForgeKind},
        sync::{NotChild, unadopted_comment},
        table::{FoundRow, StateTable, Step, StepKind, StepState},
    };
    use std::fs;

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const K0: &str = "20251231T000000Z";
    const K1: &str = "20260101T000000Z";
    const K2: &str = "20260102T000000Z-ab12";
    const K3: &str = "20260103T000000Z-cd34";

    /// One row of protocol 2's agents table. `bands` `None` is a CLI call's.
    #[allow(clippy::too_many_arguments)] // the row's figures
    fn agent(
        key: &str,
        item: &str,
        role: &str,
        cost: &str,
        peak: u64,
        over: u64,
        bands: Option<[u64; 4]>,
        tokens: [u64; 3],
        last: &str,
        description: &str,
    ) -> String {
        let bands = bands.map_or_else(
            || vec!["-".to_owned(); 4],
            |bands| bands.map(|band| band.to_string()).to_vec(),
        );
        let agent = if bands[0] == "-" {
            "-".to_owned()
        } else {
            format!("a-{key}-{item}-{role}")
        };
        let [input, cache, output] = tokens;
        let mut cells = vec![
            key.to_owned(),
            agent,
            item.to_owned(),
            role.to_owned(),
            "claude-opus".to_owned(),
            "3".to_owned(),
            over.to_string(),
            peak.to_string(),
            input.to_string(),
            output.to_string(),
            cache.to_string(),
            "0".to_owned(),
            "0".to_owned(),
            "0".to_owned(),
            "0".to_owned(),
            "1".to_owned(),
            "0".to_owned(),
            "2026-01-01T00:00:00Z".to_owned(),
            last.to_owned(),
            cost.to_owned(),
            description.to_owned(),
        ];
        cells.extend(bands);
        cells.extend(["-", "-", "-", "-", "-"].map(str::to_owned));
        assert_eq!(cells.len(), AGENTS_HEADER.split('\t').count());
        cells.join("\t")
    }

    fn own(
        key: &str,
        item: &str,
        cost: &str,
        peak: u64,
        over: u64,
        bands: [u64; 4],
        last: &str,
    ) -> String {
        agent(
            key,
            item,
            "own",
            cost,
            peak,
            over,
            Some(bands),
            [0; 3],
            last,
            &format!("{item} own"),
        )
    }

    fn other(key: &str, item: &str, role: &str, cost: &str, description: &str) -> String {
        agent(
            key,
            item,
            role,
            cost,
            0,
            0,
            Some([1, 0, 0, 0]),
            [0; 3],
            "2026-01-02T06:00:00Z",
            description,
        )
    }

    fn cli(step: &str, role: &str, reviewer: &str, cost: &str, tokens: [u64; 3]) -> String {
        let key = format!("cli:{step}:{role}:1:{reviewer}:1:ok");
        let role = format!("{role}-{reviewer}");
        agent(
            &key,
            step,
            &role,
            cost,
            0,
            0,
            None,
            tokens,
            "2026-01-02T06:00:00Z",
            &format!("{step} {role}"),
        )
    }

    /// Session 1's version-58 costs: the loop driver, the session agent, and
    /// s1's owner with no context bands.
    fn costs_one() -> String {
        let row = |key: &str,
                   item: &str,
                   role: &str,
                   over: u64,
                   peak: u64,
                   cost: &str,
                   description: &str| {
            format!(
                "{key}\t{item}\t{role}\t5\t{over}\t{peak}\t1\t2\t3\t0\t0\t0\t1\t0\t2026-01-01T00:00:00Z\t2026-01-01T01:00:00Z\t{cost}\t{description}"
            )
        };
        [
            ROWS_HEADER.to_owned(),
            row(K1, "-", "other", 0, 50_000, "1.00", "loop driver"),
            row(
                &format!("{K1}.1"),
                "1",
                "session",
                0,
                90_000,
                "2.00",
                "session 1",
            ),
            row(
                &format!("{K1}.1"),
                "s1",
                "own",
                1,
                210_000,
                "4.00",
                "s1 own",
            ),
        ]
        .join("\n")
            + "\n"
    }

    /// A version-58 session before session 1: its loop row prices its
    /// transcript from `first` to `last`. With session 1's `first`, it is
    /// session 1's transcript, which session 1's row holds again.
    fn costs_zero(first: &str, last: &str) -> String {
        format!(
            "{ROWS_HEADER}\n{K0}\t-\tother\t2\t0\t1\t1\t2\t3\t0\t0\t0\t1\t0\t{first}\t{last}\t0.80\tloop driver\n{K0}.1\t1\tsession\t2\t0\t1\t1\t2\t3\t0\t0\t0\t1\t0\t2025-12-31T00:00:00Z\t2025-12-31T01:00:00Z\t0.40\tsession 1\n"
        )
    }

    fn costs_two() -> String {
        let k = format!("{K2}.2");
        let rows = [
            agent(
                K2,
                "-",
                "loop",
                "1.5000",
                0,
                0,
                Some([4, 0, 0, 0]),
                [0; 3],
                "2026-01-02T06:00:00Z",
                "loop driver",
            ),
            other(&k, "2", "session", "3.0000", "session 2"),
            own(
                &k,
                "s1",
                "5.0000",
                180_000,
                0,
                [10, 5, 0, 0],
                "2026-01-02T06:00:00Z",
            ),
            other(&k, "s1", "fix", "1.0000", "s1 fix 1"),
            other(&k, "s1", "fix", "0.5000", "s1 fix 1"),
            cli("s1", "review", "opus", "0.8000", [12_000, 30_000, 2_000]),
            cli("s1", "review", "codex", "0.0000", [40_400, 100_000, 5_600]),
            cli("s1", "discuss", "cursor", "0.0000", [1_499, 0, 500]),
            own(
                &k,
                "s2",
                "2.0000",
                90_000,
                0,
                [20, 0, 0, 0],
                "2026-01-02T06:00:00Z",
            ),
            own(
                &k,
                "s4",
                "1.0000",
                120_000,
                0,
                [7, 0, 0, 0],
                "2026-01-02T06:00:00Z",
            ),
            other(&k, "-", "other", "0.2500", "a helper"),
        ];
        format!(
            "table agents\n{AGENTS_HEADER}\n{}\n\nprices read 2025-12-01\ndriver-interval L1 - 2026-01-02T06:00:00.000Z\n",
            rows.join("\n")
        )
    }

    fn costs_three() -> String {
        let k = format!("{K3}.3");
        let rows = [
            agent(
                K3,
                "-",
                "loop",
                "0.5000",
                0,
                0,
                Some([2, 0, 0, 0]),
                [0; 3],
                "2026-01-03T02:00:00Z",
                "loop driver",
            ),
            other(&k, "3", "session", "2.5000", "session 3"),
            own(
                &k,
                "s4",
                "3.0000",
                160_000,
                1,
                [3, 2, 1, 0],
                "2026-01-03T02:00:00Z",
            ),
            other(&k, "s9", "own", "0.7500", "s9 own"),
        ];
        format!(
            "table agents\n{AGENTS_HEADER}\n{}\n\nprices read 2026-01-02\ndriver-interval L1 2026-01-02T06:00:00.000Z 2026-01-03T02:00:00.000Z\n",
            rows.join("\n")
        )
    }

    fn post(world: &World, epic: &str, name: &str, key: &str, text: &str) {
        for body in compose_comments(name, key, text) {
            world
                .forge
                .state()
                .issues
                .get_mut(epic)
                .expect("epic")
                .comments
                .push(Comment {
                    id: format!("c{}", body.len()),
                    author: "run-bot".to_owned(),
                    author_id: String::new(),
                    trusted: true,
                    body,
                    created_at: String::new(),
                    system: false,
                });
        }
    }

    /// Three sessions, four shown steps: s1 with a `hard` risk line, two
    /// PRs and a fixer started twice for round 1; s2 with no risk line and a
    /// PR the forge gives no size for; a reformat no session charged; s4
    /// charged in two sessions. The run is session 3's, which can't be
    /// priced now (no transcripts) and reads its comment. `late` and
    /// `own_late` log a line after session 2's or session 3's comment ends.
    fn fixture(kind: ForgeKind, own_comment: bool, late: bool, own_late: bool) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        let pr = |project: &str, number: u32| format!("{project}{}{number}", n.change);
        for (reference, size) in [
            (pr(n.app, 11), Some((30, 10))),
            (pr(n.lib, 12), Some((5, 5))),
            (pr(n.app, 13), None),
            (pr(n.app, 14), Some((3, 1))),
        ] {
            world.forge.add_change(&reference, "b", "h");
            world
                .forge
                .state()
                .changes
                .get_mut(&reference)
                .expect("change")
                .size = size.map(|(additions, deletions)| ChangeSize {
                additions,
                deletions,
            });
        }
        let issue = |number: u32| format!("{}#{number}", n.app);
        let mut s1 = Step::new("s1", StepKind::Issue, Some(&issue(2)));
        s1.state = StepState::Done;
        s1.mr = vec![pr(n.app, 11), pr(n.lib, 12)];
        (s1.rounds, s1.blocking, s1.other) = (2, 1, 3);
        let mut s2 = Step::new("s2", StepKind::Issue, Some(&issue(3)));
        s2.state = StepState::Merged;
        s2.mr = vec![pr(n.app, 13)];
        s2.rounds = 1;
        let mut s3 = Step::new("s3", StepKind::Reformat, Some(&issue(4)));
        s3.state = StepState::Done;
        s3.mr = vec![pr(n.app, 14)];
        let mut s4 = Step::new("s4", StepKind::Issue, Some(&issue(5)));
        s4.state = StepState::Doing;
        s4.rounds = 1;
        let s5 = Step::new("s5", StepKind::Issue, Some(&issue(6)));
        world.run.write("protocol", "2\n").expect("protocol");
        world
            .run
            .write("session", &format!("3 {K3}\n"))
            .expect("session");
        world.run.write("started", "s4\n").expect("started");
        world
            .run
            .save_table(&StateTable::new(vec![s1, s2, s3, s4, s5]))
            .expect("state");
        post(&world, n.epic, "costs", K1, &costs_one());
        let mut timeline = "### s1\n- 2026-01-02T00:30:00Z risk: hard touches the merge path\n### s4\n- 2026-01-02T05:00:00Z risk: easy one file\n".to_owned();
        if late {
            // Logged after session 2's last costs comment.
            timeline.push_str("- 2026-01-02T07:00:00Z note: after the checkpoint\n");
        }
        post(&world, n.epic, "timeline", K2, &timeline);
        post(&world, n.epic, "costs", K2, &costs_two());
        let mut own_timeline =
            "### s4\n- 2026-01-03T01:00:00Z risk: moderate two files\n".to_owned();
        if own_late {
            own_timeline.push_str("- 2026-01-03T03:00:00Z note: after the checkpoint\n");
        }
        post(&world, n.epic, "timeline", K3, &own_timeline);
        if own_comment {
            post(&world, n.epic, "costs", K3, &costs_three());
        }
        world
    }

    /// The expected table, `%` for the forge's change separator.
    const TABLE: &str = "\
Step                            Issue  PRs            Kind      Lines  Dollars  Own   Fix   Review-opus  Discuss-opus  Other  Rounds/3  Blocking  Not blocking  Capped  Alone  Peak k  Over 150k  Over 200k  Fixer rounds  Codex k in/cached/out  Cursor k in/cached/out
s1                              app#2  app%11,lib%12  hard      50     11.30    9.00  1.50  0.80         0.00          0.00   2         1         3             0       0      210     -          1          1             40/100/6               1/0/1
s2                              app#3  app%13         -         -      2.00     2.00  0.00  0.00         0.00          0.00   1         0         0             0       0      90      0          0          0             -                      -
s3                              app#4  app%14         reformat  4      -        -     -     -            -             -      0         0         0             0       0      -       -          -          -             -                      -
s4                              app#5  -              moderate  -      4.00     4.00  0.00  0.00         0.00          0.00   1         0         0             0       0      160     3          1          0             -                      -
shared: the session agents                                             7.50
shared: the loop driver                                                3.00
shared: charged to no step                                             1.00
shared, in all                                                         11.50
shared, a step                                                         2.88
mean                                                            27.0   5.77     5.00  0.50  0.27         0.00          0.00   1.0       0.3       0.8           0.0     0.0    153.3   1.5        0.7        0.3
mean, the shared in                                                    8.64
median                                                          27.0   4.00     4.00  0.00  0.00         0.00          0.00   1.0       0.0       0.0           0.0     0.0    160.0   1.5        1.0        0.0
median, the shared in                                                  6.88
per 1,000 lines                                                        226.00
per 1,000 lines, the shared in                                         283.50";

    /// The cells of the row labelled `label`, split on runs of spaces.
    fn cells(printed: &[String], label: &str) -> Vec<String> {
        printed
            .iter()
            .find(|line| line.starts_with(&format!("{label}  ")))
            .unwrap_or_else(|| panic!("no `{label}` row in {printed:?}"))
            .split("  ")
            .map(str::trim)
            .filter(|cell| !cell.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// Acceptance 1, 2, 6 and 10: the whole text over three sessions, a
    /// version-58 comment among them, its shared rows apart.
    #[test]
    fn the_table_over_every_session_prints_exactly_on_both_forges() {
        for kind in KINDS {
            let world = fixture(kind, true, false, false);
            let printed = lines(table_verb(&TableArgs {
                run: world.run.dir.clone(),
                all: true,
            }));
            let table = TABLE.replace('%', &names(kind).change.to_string());
            let expected = format!(
                "Each step's cost, over every session of the epic, {K1}, {K2}, {K3}; no cost recorded for step s3 (its dollars -) (dollars at list prices read 2026-01-02; k: thousands of tokens):\n```\n{table}\n```"
            );
            assert_eq!(printed.join("\n"), expected);
            assert!(printed.iter().all(|line| line == line.trim_end()));
        }
    }

    /// A version-58 loop row prices its conversation's whole transcript and
    /// holds every earlier row of that transcript: in one transcript the
    /// newest counts once, and the first line names its sessions. A loop
    /// resumed in a new conversation has a new transcript, whose row holds
    /// none of the earlier one's: both count, and no clause is written.
    /// Protocol 2's rows, each its own interval, still sum.
    #[test]
    fn version_58_loop_rows_count_the_newest_once() {
        for kind in KINDS {
            let world = fixture(kind, true, false, false);
            let costs = costs_zero("2026-01-01T00:00:00Z", "2026-01-01T00:30:00Z");
            post(&world, names(kind).epic, "costs", K0, &costs);
            let printed = table_lines(&world.run, true).expect("table");
            assert!(
                printed[0].contains(&format!(
                    "; the loop driver of the version-58 sessions {K0}, {K1} from its newest row (session {K1}'s); no cost recorded"
                )),
                "{}",
                printed[0]
            );
            // Session 1's 1.00, not session 0's 0.80 too, plus 1.50 and 0.50.
            assert_eq!(cells(&printed, "shared: the loop driver")[1], "3.00");
            assert_eq!(cells(&printed, "shared: the session agents")[1], "7.90");

            let world = fixture(kind, true, false, false);
            let costs = costs_zero("2025-12-31T00:00:00Z", "2025-12-31T01:00:00Z");
            post(&world, names(kind).epic, "costs", K0, &costs);
            let printed = table_lines(&world.run, true).expect("table");
            assert!(!printed[0].contains("the loop driver of"), "{}", printed[0]);
            // Session 0's 0.80 and session 1's 1.00, plus 1.50 and 0.50.
            assert_eq!(cells(&printed, "shared: the loop driver")[1], "3.80");
        }
    }

    /// Acceptance 5: without `--all`, the session's own step alone.
    #[test]
    fn one_session_leaves_out_a_step_only_an_earlier_session_worked() {
        for kind in KINDS {
            let world = fixture(kind, true, false, false);
            let printed = table_lines(&world.run, false).expect("table");
            assert_eq!(
                printed[0],
                format!(
                    "Each step's cost, over session {K3} (dollars at list prices read 2026-01-02; k: thousands of tokens):"
                )
            );
            assert!(
                !printed.iter().any(|line| line.starts_with("s1 ")),
                "{printed:?}"
            );
            assert_eq!(cells(&printed, "s4")[4..7], ["-", "3.00", "3.00"]);
            assert_eq!(cells(&printed, "shared: charged to no step")[1], "0.75");
            assert_eq!(cells(&printed, "shared, in all")[1], "3.75");
            assert_eq!(cells(&printed, "shared, a step")[1], "3.75");
        }
    }

    /// Acceptance 4: an unpriced session with no comment; a comment that
    /// ends before its timeline.
    #[test]
    fn unknown_dollars_are_dashes_and_floors_are_named() {
        for kind in KINDS {
            let world = fixture(kind, false, false, false);
            let printed = table_lines(&world.run, true).expect("table");
            assert!(
                printed[0].contains(&format!(
                    "; session {K3} unpriced (the dollars of the steps it started -)"
                )),
                "{}",
                printed[0]
            );
            assert_eq!(cells(&printed, "s4")[5..11], ["-"; 6]);
            // s4 is out of the dollars' mean: (11.30 + 2.00) / 2.
            assert_eq!(cells(&printed, "mean")[2], "6.65");

            let world = fixture(kind, true, true, false);
            let printed = table_lines(&world.run, true).expect("table");
            assert!(
                // The floor clause comes before the `no cost recorded` one.
                printed[0].contains(&format!("; session {K2} to its last checkpoint (2026-01-02T06:00:00Z): the dollars of steps s1, s2, s4 at least those shown (≥); no cost recorded for step s3 (its dollars -) (dollars at")),
                "{}",
                printed[0]
            );
            assert_eq!(cells(&printed, "s1")[5], "≥ 11.30");
            assert_eq!(cells(&printed, "mean")[2], "-");
            assert_eq!(cells(&printed, "mean, the shared in")[1], "-");
            assert_eq!(cells(&printed, "per 1,000 lines")[1], "-");

            // The run's own session, read from its comment, is a floor too.
            let world = fixture(kind, true, false, true);
            let printed = table_lines(&world.run, true).expect("table");
            assert!(
                printed[0].contains(&format!("; session {K3} to its last checkpoint (2026-01-03T02:00:00Z): the dollars of steps s4 at least those shown (≥)")),
                "{}",
                printed[0]
            );
            assert_eq!(cells(&printed, "s4")[5], "≥ 4.00");
            assert_eq!(cells(&printed, "s1")[5], "11.30");
        }
    }

    #[test]
    fn a_run_with_no_state_or_an_unreadable_costs_comment_is_refused() {
        for kind in KINDS {
            let world = fixture(kind, true, false, false);
            world.run.write("state.tsv", "").expect("state");
            assert!(table_lines(&world.run, true).is_err());
            assert!(
                done_lines(&world.run.dir.display().to_string())[0]
                    .starts_with("Each step's cost: none, ")
            );

            let world = fixture(kind, true, false, false);
            post(
                &world,
                names(kind).epic,
                "costs",
                "20260104T000000Z",
                "not a costs block\n",
            );
            let refused = table_lines(&world.run, true).expect_err("refused");
            assert!(refused.contains("20260104T000000Z"), "{refused}");
        }
        assert_eq!(
            done_lines(" "),
            ["Each step's cost: none, the hand-back names no run directory"]
        );
    }

    /// The header the summary repeats.
    fn header(kind: ForgeKind) -> String {
        let n = names(kind);
        format!(
            "FYI: Epic done: https://forge.test/{}\n[EPIC] Ship it\nChild Issues: 1\nAffected Repos:\nhttps://forge.test/{}\n",
            n.epic, n.app
        )
    }

    /// An epic whose one child is closed, an issue step and a skill step
    /// done, the skill step's PR in a project with no child issue, and a
    /// found issue past the child limit.
    fn done_world(kind: ForgeKind, protocol: u8) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        let child = format!("{}#2", n.app);
        world.forge.add_issue(&child, "Leaf", "A leaf.\n");
        let found = format!("{}#9", n.lib);
        world.forge.add_issue(&found, "Found", "A bug.\n");
        if let Some(issue) = world.forge.state().issues.get_mut(&child) {
            issue.parent = Some(n.epic.to_owned());
            issue.open = false;
        }
        world
            .run
            .write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        let mut s1 = Step::new("s1", StepKind::Issue, Some(&child));
        s1.state = StepState::Done;
        let tool = n.app.replace("app", "tool");
        let mut k1 = Step::new("k1", StepKind::Skill, None);
        k1.state = StepState::Done;
        k1.mr = vec![format!("{tool}{}7", n.change)];
        k1.note = "skill: release".to_owned();
        world
            .run
            .save_table(&StateTable::new(vec![s1, k1]))
            .expect("state");
        let mut row = FoundRow::new(&found, "s1", None);
        row.child_limit = true;
        world.run.save_found(&[row]).expect("found");
        // A plan issue the epic's marker comment records past the child
        // limit, and one with another parent (#9356).
        for (number, why) in [(10, NotChild::ChildLimit), (11, NotChild::OtherParent)] {
            let issue = format!("{}#{number}", n.lib);
            world.forge.add_issue(&issue, "Planned", "A leaf.\n");
            block_on(
                world
                    .dyn_forge()
                    .post_comment(n.epic, &unadopted_comment(&issue, why, false)),
            )
            .expect("comment");
        }
        world
    }

    /// Acceptance 7, 8 and 10: every affected repository, the issue past the
    /// child limit, one header; a header-only file is refused.
    #[test]
    fn the_done_summary_lists_every_repository_and_the_children_it_could_not_make() {
        for kind in KINDS {
            let n = names(kind);
            let world = done_world(kind, 2);
            let file = world.scratch().join("summary-in.md");
            fs::write(&file, format!("{}Summary: Shipped.\n", header(kind))).expect("file");
            // A header alone is refused, with nothing closed or written.
            let alone = world.scratch().join("alone.md");
            fs::write(&alone, header(kind)).expect("alone");
            let refused = finish(&FileArgs {
                run: world.run.dir.clone(),
                file: alone,
            });
            assert!(refused.is_err(), "{refused:?}");
            assert!(world.forge.state().issues[n.epic].open);
            assert!(!world.run.exists("summary.md"));
            // A marked issue that is a child now is not listed (#9356).
            let child = format!("{}#2", n.app);
            block_on(world.dyn_forge().post_comment(
                n.epic,
                &unadopted_comment(&child, NotChild::ChildLimit, false),
            ))
            .expect("comment");

            let printed = lines(finish(&FileArgs {
                run: world.run.dir.clone(),
                file,
            }));
            assert_eq!(printed[0], format!("closed {}", n.epic));
            let tool = n.app.replace("app", "tool");
            assert_eq!(
                world.run.read("summary.md"),
                format!(
                    "FYI: Epic done: https://forge.test/{}\n[EPIC] Ship it\nChild Issues: 1\nAffected Repos:\nhttps://forge.test/{}\nhttps://forge.test/{tool}\nNot children (the forge's child limit):\nhttps://forge.test/{}#9\nhttps://forge.test/{}#10\nSummary: Shipped.\n",
                    n.epic, n.app, n.lib, n.lib
                )
            );
        }
    }

    /// A GitLab group epic's host is its URL up to `/groups/`, a relative
    /// URL root kept; any other URL's is its scheme and host.
    #[test]
    fn the_web_host_keeps_gitlabs_url_root() {
        for (kind, url, host) in [
            (
                ForgeKind::GitLab,
                "https://gitlab.example.com/groups/g/sub/-/epics/1",
                "https://gitlab.example.com",
            ),
            (
                ForgeKind::GitLab,
                "https://h.example/gitlab/groups/g/-/epics/1",
                "https://h.example/gitlab",
            ),
            (
                ForgeKind::GitHub,
                "https://github.com/o/widgets/issues/12",
                "https://github.com",
            ),
        ] {
            assert_eq!(web_host(kind, url), host, "{url}");
        }
    }

    /// Acceptance 11: protocol 1's summary is version 58's, the file as written.
    #[test]
    fn protocol_one_writes_version_58s_summary() {
        for kind in KINDS {
            let n = names(kind);
            let world = done_world(kind, 1);
            let text = format!("{}Summary: Shipped.", header(kind));
            let outcome =
                block_on(finish_epic(world.dyn_forge(), &world.run, &text)).expect("finish");
            assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
            let host = if kind == ForgeKind::GitHub {
                "https://github.com".to_owned()
            } else {
                format!("https://forge.test/{}", n.epic)
            };
            assert_eq!(
                world.run.read("summary.md"),
                format!(
                    "FYI: Epic done: https://forge.test/{}\n[EPIC] Ship it\nChild Issues: 1\nAffected Repos:\n{host}/{}\nSummary: {text}\n",
                    n.epic, n.app
                )
            );
        }
    }

    /// Acceptance 9: `loop-end` at done prints the summary, a blank line,
    /// then the table; a table that fails prints why and the summary still.
    #[test]
    fn loop_end_at_done_ends_with_the_table() {
        for kind in KINDS {
            for with_state in [false, true] {
                let looped = Loop::new(kind);
                let id = value(&looped.start(), "id").to_owned();
                let run = looped.run(1, &id);
                if with_state {
                    let open = Run::open(&run).expect("run");
                    let mut step = Step::new("s1", StepKind::Issue, None);
                    step.state = StepState::Done;
                    open.save_table(&StateTable::new(vec![step]))
                        .expect("state");
                }
                let summary = run.join("summary.md");
                fs::write(&summary, "FYI: Epic done: u\nAll done.\n").expect("summary");
                looped.hand_back(1, "done", &run, "none", &summary.display().to_string());
                let printed = looped.end();
                assert_eq!(
                    printed[..4],
                    ["done", "FYI: Epic done: u", "All done.", ""],
                    "{printed:?}"
                );
                if with_state {
                    assert!(
                        printed[4].starts_with(&format!(
                            "Each step's cost, over every session of the epic, {id}"
                        )),
                        "{printed:?}"
                    );
                    assert_eq!(printed[5], "```");
                    assert_eq!(printed.last().map(String::as_str), Some("```"));
                } else {
                    assert_eq!(printed.len(), 5, "{printed:?}");
                    assert!(
                        printed[4].starts_with("Each step's cost: none, "),
                        "{printed:?}"
                    );
                    assert!(printed[4].ends_with("has no state"), "{printed:?}");
                }
            }
        }
    }
}
