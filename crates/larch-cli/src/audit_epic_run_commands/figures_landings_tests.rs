//! *Landings*, *Conflicts at landing*, *Overtakes* and *Merges into the
//! default branch* of `audit-epic-run figures` over epics read from the
//! in-memory forge (#9229).

#[cfg(test)]
mod audit_epic_run_landings_tests {
    use super::super::{
        FiguresArgs,
        figures_tests::audit_epic_run_figures_tests::{
            LANDINGS, args, cells, of_sessions, on_each_forge, printed,
        },
        figures_timelines_tests::audit_epic_run_timelines_tests::{
            FIRST, SECOND, costs, each_forge, epic, rows, section, timeline, values,
        },
        read_tests::audit_epic_run_read_tests::{World, commit},
    };
    use larch_core::implement_epic::forge::ForgeKind;
    use std::{fmt::Write as _, fs};

    const BRANCHES: &str = "Merges into the default branch";
    const CONFLICTS: &str = "Conflicts at landing";
    const NO_LANDING: &str = "### Landings\n\nNo landing took a lock in the timeline: the pipelines a landing waited on are unknown.\n";
    const NO_CONFLICT: &str = "### Conflicts at landing\n\nNo note `landing: ends conflict <PR>: <why>` in the timeline: no landing ended in conflict, or each was logged before the note existed; paths and resolution unknown.\n";
    const NO_REQUEST: &str = "### Overtakes\n\nNo lock request by its waiter in the timeline: the overtakes are unknown.\n";
    const NO_MERGED: &str = "### Merges into the default branch\n\nNo merged line in the timeline: the run's merges into each default branch, and others' meanwhile, are unknown.\n";
    const NO_TIMELINE: &str = "No timeline in the epic: no checkpoint has recorded a step owner's log, so the steps' phases and their durations are unknown.\n";
    const HEAD: &str = "1111111111111111111111111111111111111111";

    fn assert_has(text: &str, part: &str) {
        assert!(text.contains(part), "{part}\nis not in\n{text}");
    }

    #[test]
    fn an_owner_whose_model_has_no_price_leaves_the_owners_wait_unpriced() {
        on_each_forge(LANDINGS, |world| {
            let priced = |step: &str| {
                values(
                    world,
                    "Landings",
                    step,
                    ["The owners'", "The owners', priced"],
                )
            };
            printed(&args(world));
            assert_eq!(priced("all"), ["0:07:00", "0.14"]);
            let agents: String = world
                .file("agents.tsv")
                .lines()
                .map(|row| {
                    let model = if row.contains("\tc12\t") {
                        "new"
                    } else {
                        "claude-opus-5-6"
                    };
                    row.replace("claude-opus-5-6", model) + "\n"
                })
                .collect();
            fs::write(world.path().join("agents.tsv"), agents).expect("agents");
            printed(&args(world));
            for (step, waited) in [("s1", "0:06:00"), ("s2", "0:01:00"), ("all", "0:07:00")] {
                assert_eq!(priced(step), [waited, "-"], "{step}");
            }
        });
    }

    #[test]
    fn a_request_alone_is_no_landing_and_a_missing_landing_no_average() {
        let comments = [
            costs(FIRST, "s1"),
            timeline(
                FIRST,
                &[
                    "05T08:10:00Z note: landing: asks for the lock of acme/app as owner, asked 2026-01-05T08:10:00Z, process 7",
                ],
            ),
        ];
        each_forge(&comments, |world| {
            let text = printed(&args(world));
            assert_eq!(
                values(
                    world,
                    "Landings",
                    "s1",
                    [
                        "Landings",
                        "Waits",
                        "Waits a landing",
                        "Waited for the lock",
                        "The owners', priced"
                    ]
                ),
                ["0", "0", "-", "-", "-"]
            );
            assert_eq!(rows(world, "Landings"), ["s1"], "no row for one step's sum");
            assert_has(
                &text,
                "Unknown: none of the 1 requests by their waiter has a known end, so none could be compared.\n",
            );
        });
    }

    /// What follows one conflict of `acme/app<pr>4` in a step, and the row it
    /// makes: *Paths*, *Resolved by*, *Dollars* and *Until the next*.
    type Case = (&'static str, &'static [&'static str], [&'static str; 4]);

    const WAIT: &str = "wait: acme/app<pr>4 1111111111111111111111111111111111111111";
    const LEFT: &str = "note: conflict 2 acme/app<pr>4: merged 1111111111111111111111111111111111111111, conflicts a%2Cb.rs,c%20d.rs";

    /// Each line is a minute after the one before it, the conflict's own at
    /// the hour.
    const CASES: [Case; 14] = [
        (
            "rows",
            &["note: rows: clean; merged a%20b.md a`b.md %2D", WAIT],
            [
                "merged: a b.md, a`b.md, -; left: -",
                "rows",
                "0.00",
                "0:02:00",
            ],
        ),
        (
            "late",
            &[
                "note: rows: clean; merged a%20b.md",
                "review: 2 ran codex failed -",
                "start: late fix 3",
                WAIT,
            ],
            ["merged: a b.md; left: -", "rows", "0.00", "0:04:00"],
        ),
        (
            "fixed",
            &[
                "note: rows: conflicts src/a.rs; merged a%20b.md",
                "start: fixed fix 2",
                "handback: fix 2 1111111111111111111111111111111111111111 fixed 1 disputed 0 later 0",
                "merged: acme/app<pr>4 1111111111111111111111111111111111111111",
            ],
            [
                "merged: a b.md; left: src/a.rs",
                "fixer fixed fix 2",
                "2.50",
                "0:04:00",
            ],
        ),
        (
            "second",
            &[
                LEFT,
                "start: second fix 2",
                "handback: fix 2 attempt 1: ended with no file",
                "start: second fix 2",
                "handback: fix 2 1111111111111111111111111111111111111111 fixed 1 disputed 0 later 0",
                WAIT,
            ],
            [
                "merged: -; left: a,b.rs, c d.rs",
                "fixer second fix 2",
                "unknown",
                "0:06:00",
            ],
        ),
        (
            "none",
            &[
                LEFT,
                "start: none fix 2",
                "handback: fix 2 1111111111111111111111111111111111111111 fixed 0 disputed 1 later 0",
                WAIT,
            ],
            [
                "merged: -; left: a,b.rs, c d.rs",
                "unknown: fixer none fix 2 fixed none",
                "2.50",
                "0:04:00",
            ],
        ),
        (
            "nofile",
            &[
                "start: nofile fix 2",
                "handback: fix 2: ended with no file",
                WAIT,
            ],
            [
                "unknown",
                "unknown: fixer nofile fix 2 ended with no file",
                "2.50",
                "0:03:00",
            ],
        ),
        (
            "silent",
            &["start: silent fix 2", WAIT],
            [
                "unknown",
                "unknown: fixer silent fix 2 handed back nothing",
                "unknown",
                "0:02:00",
            ],
        ),
        (
            "inline",
            &[
                LEFT,
                "note: checked 2: 1 fixed settled",
                "start: inline fix 3",
                WAIT,
            ],
            [
                "merged: -; left: a,b.rs, c d.rs",
                "the owner, in line",
                "unknown",
                "0:04:00",
            ],
        ),
        (
            "dash",
            &[
                "note: conflict 2 acme/app<pr>4: merged 1111111111111111111111111111111111111111, conflicts -%2Cfile",
                WAIT,
            ],
            [
                "merged: -; left: -,file",
                "the owner, in line",
                "unknown",
                "0:02:00",
            ],
        ),
        (
            "git",
            &[
                "note: conflict 2 acme/app<pr>4: merged 1111111111111111111111111111111111111111, clean -",
                WAIT,
            ],
            ["merged: -; left: -", "git", "0.00", "0:02:00"],
        ),
        (
            "bare",
            &["note: the panel is told", WAIT],
            ["unknown", "unknown", "unknown", "0:02:00"],
        ),
        (
            "open",
            &["note: the panel is told"],
            [
                "unknown",
                "unknown: no wait or merge after it",
                "unknown",
                "-",
            ],
        ),
        // In a stack, neither another PR's wait nor its merge ends the span.
        (
            "stack",
            &[
                "wait: acme/app<pr>41 1111111111111111111111111111111111111111",
                "note: conflict 2 acme/app<pr>41: merged 1111111111111111111111111111111111111111, clean -",
            ],
            [
                "unknown",
                "unknown: no wait or merge after it",
                "unknown",
                "-",
            ],
        ),
        (
            "again",
            &["note: landing: ends conflict acme/app<pr>5: moved", WAIT],
            [
                "unknown",
                "unknown: no wait or merge after it",
                "unknown",
                "0:01:00",
            ],
        ),
    ];

    /// The epic of [`CASES`], and of a step `owned` whose owner was started
    /// for a conflict no note of it names.
    fn conflicts() -> [(String, String); 2] {
        let (mark, mut costs) = costs(FIRST, "rows");
        for step in ["fixed", "none", "nofile"] {
            let _ = writeln!(
                costs,
                "{FIRST}.1\t{step}\t{step}\tfix\t5\t2026-01-05T08:00:00Z\t2026-01-05T09:00:00Z\t2.5000\t{step} fix 2"
            );
        }
        let mut text = String::new();
        for (step, lines, _) in CASES {
            let _ = writeln!(text, "### {step}");
            let first = "note: landing: ends conflict acme/app<pr>4: dirty";
            for (minute, line) in std::iter::once(&first).chain(lines).enumerate() {
                let _ = writeln!(text, "- 2026-01-05T08:{minute:02}:00Z {line}");
            }
        }
        text.push_str("### owned\n- 2026-01-05T08:00:00Z note: own 2: conflict acme/app<pr>4\n");
        // One with a note before it is that note's.
        text.push_str("### known\n- 2026-01-05T08:00:00Z note: landing: ends conflict acme/app<pr>4: dirty\n- 2026-01-05T08:01:00Z note: own 2: conflict acme/app<pr>4\n");
        [(mark, costs), (format!("timeline:{FIRST}"), text)]
    }

    #[test]
    fn a_conflict_shows_its_paths_and_who_resolved_it() {
        each_forge(&conflicts(), |world| {
            let text = printed(&args(world));
            for (step, _, expected) in CASES {
                assert_eq!(
                    values(
                        world,
                        CONFLICTS,
                        &format!("{step} / 2026-01-05T08:00:00Z"),
                        ["Paths", "Resolved by", "Dollars", "Until the next"]
                    ),
                    expected,
                    "{step}"
                );
            }
            // The next conflict of `again` is one of its own.
            assert_eq!(
                values(
                    world,
                    CONFLICTS,
                    "again / 2026-01-05T08:01:00Z",
                    ["Why", "Until the next"]
                ),
                ["moved", "-"]
            );
            assert_has(&text, "| merged: `a b.md`, `` a`b.md ``, `-`; left: - |");
            assert_has(&text, "| fixer `fixed fix 2` |");
            assert_has(
                &text,
                "Besides them, 1 owners were started for a conflict with no note of it before them: owned; their paths, who resolved them and at what cost unknown.\n",
            );
            let costs = format!("timeline:{FIRST},costs:{FIRST}");
            let evidence = |step: &str| {
                let row = format!("{step} / 2026-01-05T08:00:00Z");
                let key = [CONFLICTS, row.as_str(), "Dollars"].map(str::to_owned);
                cells(world)[&key][2].clone()
            };
            assert_eq!(evidence("fixed"), costs);
            assert_eq!(evidence("rows"), format!("timeline:{FIRST}"));
        });
    }

    #[test]
    fn the_paths_rows_notes_name_are_counted_over_the_conflicts() {
        each_forge(&conflicts(), |world| {
            let text = printed(&args(world));
            let of = |path: &str| {
                values(
                    world,
                    CONFLICTS,
                    path,
                    ["Conflicts", "Merged by rows", "Left"],
                )
            };
            assert_eq!(of("a b.md"), ["3", "3", "0"]);
            assert_eq!(of("src/a.rs"), ["1", "0", "1"]);
            // Those of `CASES`, the second of `again`, and `known`'s.
            assert_has(
                &text,
                "; 13 of the 16 conflicts with no rows note, their paths unknown.",
            );
        });
    }

    #[test]
    fn paths_stand_in_the_notes_order_each_under_a_key_of_its_own() {
        let comments = [
            costs(FIRST, "s1"),
            timeline(
                FIRST,
                &[
                    "05T08:00:00Z note: landing: ends conflict acme/app<pr>4: dirty",
                    "05T08:01:00Z note: rows: conflicts left.rs a%09b; merged done.md a%20b",
                ],
            ),
        ];
        each_forge(&comments, |world| {
            printed(&args(world));
            assert_eq!(
                rows(world, CONFLICTS),
                [
                    "s1 / 2026-01-05T08:00:00Z",
                    "left.rs",
                    "a b",
                    "done.md",
                    "a b (2)",
                    "summary"
                ]
            );
            let of = |path: &str| values(world, CONFLICTS, path, ["Merged by rows", "Left"]);
            assert_eq!(of("a b"), ["0", "1"]);
            assert_eq!(of("a b (2)"), ["1", "0"]);
        });
    }

    #[test]
    fn a_numbered_key_is_never_another_paths_own() {
        let comments = [
            costs(FIRST, "s1"),
            timeline(
                FIRST,
                &[
                    "05T08:00:00Z note: landing: ends conflict acme/app<pr>4: dirty",
                    "05T08:01:00Z note: rows: conflicts a%09b.md a%20b.md%20(2); merged a%20b.md",
                ],
            ),
        ];
        each_forge(&comments, |world| {
            printed(&args(world));
            assert_eq!(
                rows(world, CONFLICTS),
                [
                    "s1 / 2026-01-05T08:00:00Z",
                    "a b.md",
                    "a b.md (2)",
                    "a b.md (3)",
                    "summary"
                ]
            );
            let of = |path: &str| values(world, CONFLICTS, path, ["Merged by rows", "Left"]);
            assert_eq!(of("a b.md"), ["0", "1"]);
            assert_eq!(of("a b.md (2)"), ["0", "1"]);
            assert_eq!(of("a b.md (3)"), ["1", "0"]);
        });
    }

    #[test]
    fn an_owner_started_for_a_conflict_not_noted_is_counted_alone() {
        let comments = [
            costs(FIRST, "s1"),
            timeline(FIRST, &["05T08:10:00Z note: own 2: conflict acme/app<pr>4"]),
        ];
        each_forge(&comments, |world| {
            let text = printed(&args(world));
            assert_has(&text, NO_CONFLICT);
            assert_has(
                &text,
                "Besides them, 1 owners were started for a conflict with no note of it before them: s1; ",
            );
        });
    }

    fn request(verb: &str, project: &str, asked: &str, end: &str) -> String {
        format!(
            "note: landing: {verb} the lock of {project} as owner, asked 2026-01-05T{asked}Z, process 7{end}"
        )
    }

    /// An epic whose step `s1` asked for the lock of `acme/app` at 08:00, took
    /// it 30 minutes later, and has another request with no known end.
    fn overtaken() -> [(String, String); 2] {
        let asks = request("asks for", "acme/app", "08:00:00", "");
        let takes = request("takes", "acme/app", "08:00:00", ", after 1800s");
        let open = request("asks for", "acme/app", "09:00:00", "");
        [
            costs(FIRST, "s1"),
            timeline(
                FIRST,
                &[
                    &format!("05T08:00:00Z {asks}"),
                    &format!("05T08:30:00Z {takes}"),
                    &format!("05T09:00:00Z {open}"),
                ],
            ),
        ]
    }

    /// Another epic, whose step `s1` asked later and took the lock sooner.
    fn overtaker() -> World {
        let takes = request("takes", "acme/app", "08:10:00", ", after 60s");
        epic(
            ForgeKind::GitLab,
            &[
                costs(SECOND, "s1"),
                timeline(SECOND, &[&format!("05T08:11:00Z {takes}")]),
            ],
        )
    }

    #[test]
    fn the_lines_of_no_step_are_in_no_table() {
        let takes = |asked: &str, after: u32| {
            let end = format!(", after {after}s");
            request("takes", "acme/app", asked, &end)
        };
        let none = format!(
            "### -\n- 2026-01-05T08:11:00Z {}\n- 2026-01-05T08:12:00Z note: landing: ends conflict acme/app<pr>5: dirty\n- 2026-01-05T08:13:00Z merged: acme/gone<pr>5 {HEAD}\n",
            takes("08:10:00", 60)
        );
        let step = format!(
            "### s1\n- 2026-01-05T08:30:00Z {}\n- 2026-01-05T08:40:00Z merged: acme/app<pr>4 {HEAD}\n",
            takes("08:00:00", 1800)
        );
        let mark = format!("timeline:{FIRST}");
        let both = [costs(FIRST, "s1"), (mark.clone(), format!("{none}{step}"))];
        let other = epic(ForgeKind::GitLab, &both);
        each_forge(&both, |world| {
            for (run, requests) in [(args(world), 1), (beside(world, &other), 2)] {
                let text = printed(&run);
                assert_eq!(rows(world, "By step"), ["s1"]);
                assert_eq!(rows(world, "Landings"), ["s1"]);
                assert_has(&text, NO_CONFLICT);
                assert_has(&text, &format!("None: of the {requests} requests "));
                assert_eq!(rows(world, BRANCHES), ["acme/app"]);
            }
        });
        each_forge(&[costs(FIRST, "s1"), (mark, none)], |world| {
            let text = printed(&args(world));
            assert_eq!(section(&text), NO_TIMELINE);
            assert_has(
                &text,
                "Unknown: the run has no timeline, so no successor's reason can be read.\n",
            );
        });
    }

    fn beside(world: &World, other: &World) -> FiguresArgs {
        FiguresArgs {
            beside: Some(other.path()),
            ..args(world)
        }
    }

    #[test]
    fn a_request_with_no_end_is_listed_and_compared_with_none() {
        each_forge(&overtaken(), |world| {
            let text = printed(&args(world));
            assert_has(
                &text,
                "None: of the 1 requests by their waiter with a known end, none took the lock before a request of its project that asked earlier. The 1 below, with no known end, were compared with none.\n\n| Project | Step | Its waiter | Asked | Ended | Evidence |\n",
            );
            assert_eq!(
                values(
                    world,
                    "Overtakes",
                    "acme/app / s1 / owner / 2026-01-05T09:00:00Z",
                    ["Ended"]
                ),
                ["unknown"]
            );
            assert_eq!(
                values(
                    world,
                    "Overtakes",
                    "summary",
                    ["Overtakes", "Requests with a known end"]
                ),
                ["0", "1"]
            );
        });
    }

    #[test]
    fn the_requests_of_a_run_beside_join_this_ones() {
        let other = overtaker();
        each_forge(&overtaken(), |world| {
            let text = printed(&beside(world, &other));
            let row = "acme/app / s1 / 2026-01-05T08:00:00Z / acme&1:s1 / 2026-01-05T08:10:00Z";
            assert_eq!(
                values(
                    world,
                    "Overtakes",
                    row,
                    [
                        "Waited",
                        "Ended",
                        "Its waiter, the overtaker's",
                        "Waited, the overtaker's"
                    ]
                ),
                ["0:30:00", "taken", "owner", "0:01:00"]
            );
            assert_has(
                &text,
                "1 overtakes, of the 2 requests by their waiter with a known end. The 1 below, with no known end, were compared with none.\n",
            );
            let key = ["Overtakes", row, "Waited"].map(str::to_owned);
            assert_eq!(
                cells(world)[&key][1..],
                [
                    format!("{FIRST},acme&1:{SECOND}"),
                    format!("timeline:{FIRST},acme&1:timeline:{SECOND}")
                ]
            );
        });
    }

    #[test]
    fn with_no_line_of_its_own_a_run_shows_the_other_ones_requests() {
        let other = overtaker();
        // An epic with no timeline, and one with none of the session's steps.
        let alone = [costs(FIRST, "s1")];
        each_forge(&alone, |world| {
            assert_eq!(section(&printed(&args(world))), NO_TIMELINE);
            let text = printed(&beside(world, &other));
            assert_has(
                section(&text),
                &format!("{NO_TIMELINE}\n### Overtakes\n\nNone: of the 1 requests "),
            );
            assert!(!text.contains("### Landings"), "{text}");
        });
        let [charged, lines] = overtaken();
        each_forge(&[charged, lines, costs(SECOND, "s2")], |world| {
            let selected = FiguresArgs {
                beside: Some(other.path()),
                ..of_sessions(world, SECOND)
            };
            let text = printed(&selected);
            assert_has(section(&text), "### Overtakes\n\nNone: of the 1 requests ");
        });
    }

    const MERGE_COLUMNS: [&str; 6] = ["Branch", "From", "To", "Span", "The run's", "Others'"];

    /// An epic whose steps merged into `acme/app`, which others merged into
    /// too, and into `acme/gone`, which the forge can't answer for.
    fn merging(kind: ForgeKind) -> World {
        let world = World::new(kind, "The epic.\n");
        let two = "2".repeat(40);
        let texts = [
            costs(FIRST, "s1"),
            (
                format!("timeline:{FIRST}"),
                format!(
                    "### s1\n- 2026-01-02T09:00:00Z merged: acme/app<pr>4 {HEAD}\n- 2026-01-02T09:30:00Z merged: acme/gone<pr>1 {HEAD}\n"
                ),
            ),
            costs(SECOND, "s2"),
            (
                format!("timeline:{SECOND}"),
                format!("### s2\n- 2026-01-02T12:00:00Z merged: acme/app<pr>5 {two}\n"),
            ),
        ];
        for (id, (mark, text)) in (1..).zip(&texts) {
            world.post(&id.to_string(), mark, text);
        }
        world.forge.add_project("acme/app");
        world.forge.state().branch_commits.insert(
            "acme/app:main".to_owned(),
            vec![
                commit("late", "13:00:00", &[&two]),
                commit(&two, "11:59:50", &["other"]),
                commit("other", "10:00:00", &["another"]),
                commit("another", "09:10:00", &[HEAD]),
                commit(HEAD, "08:59:50", &[]),
            ],
        );
        world.read();
        world
    }

    #[test]
    fn the_runs_merges_stand_beside_the_others_in_the_same_span() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let world = merging(kind);
            // One more past the span, which no `read` would write.
            let mut table = world.file("merges.tsv");
            table.push_str("acme/app\tmain\tlate\t2026-01-02T13:00:00Z\tno\n");
            fs::write(world.path().join("merges.tsv"), table).expect("merges");
            printed(&args(&world));
            assert_eq!(rows(&world, BRANCHES), ["acme/app", "acme/gone"]);
            let of = |project: &str| values(&world, BRANCHES, project, MERGE_COLUMNS);
            let [from, to, gone] =
                ["09:00", "12:00", "09:30"].map(|time| format!("2026-01-02T{time}:00Z"));
            assert_eq!(of("acme/app"), ["main", &from, &to, "3:00:00", "2", "2"]);
            assert_eq!(of("acme/gone"), ["-", &gone, &gone, "0:00:00", "1", "-"]);
            // A session's steps' merges alone, whose span is the second's.
            printed(&of_sessions(&world, SECOND));
            assert_eq!(rows(&world, BRANCHES), ["acme/app"]);
            assert_eq!(of("acme/app"), ["main", &to, &to, "0:00:00", "1", "0"]);
            fs::remove_file(world.path().join("merges.tsv")).expect("merges");
            printed(&args(&world));
            assert_eq!(of("acme/app"), ["-", &from, &to, "3:00:00", "2", "-"]);
        }
    }

    #[test]
    fn a_protocol_one_epic_says_each_figure_is_unknown() {
        const OLD: &str = "20260105T080000Z";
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
                    "05T08:10:00Z wait: landing lock held by 4 s2 of a/app#1",
                    "05T08:15:00Z wait: CI on acme/app<pr>4 abc1234",
                ],
            ),
        ];
        each_forge(&comments, |world| {
            let text = printed(&args(world));
            assert_has(
                &text,
                &format!("{NO_LANDING}\n{NO_CONFLICT}\n{NO_REQUEST}\n{NO_MERGED}"),
            );
        });
    }
}
