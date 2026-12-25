//! *Across sessions* of `audit-epic-run figures` over epics read from the
//! in-memory forge (#9222).

#[cfg(test)]
pub(super) mod audit_epic_run_across_tests {
    use super::super::{
        figures_tests::audit_epic_run_figures_tests::{args, cells, of_sessions, printed},
        read_tests::audit_epic_run_read_tests::World,
    };
    use larch_core::{
        audit_epic_run::{RUN_FILE, read_run},
        implement_epic::{cost::SESSION_HEADER, forge::ForgeKind},
    };
    use std::{fmt::Write as _, fs};

    const K1: &str = "20260101T080000Z-00a1";
    const K2: &str = "20260102T080000Z-00b2";
    const K3: &str = "20260103T080000Z-00c3";
    const OLD1: &str = "20251201T080000Z";
    const OLD2: &str = "20251202T080000Z";
    const OLD3: &str = "20251203T080000Z";

    const STATE_HEADER: &str = "step\tkind\tissue\tblocked_by\tmerge_after\tstate\tmr\thead\treview\trounds\tblocking\tother\tcapped\tred_after\tnote\tdecided_alone\n";
    const AGENTS_HEADER: &str =
        "key\tagent\titem\trole\trequests\tfirst\tlast\tcost\tdescription\n";
    const OLD_HEADER: &str = "key\titem\trole\trequests\tover_200k\tpeak\tinput\toutput\tcache_read\twrite_5m\twrite_1h\trewrites\tstarts\tnotices\tfirst\tlast\tcost\tdescription\n";

    /// An epic's body: its state block's lines above the tables, then
    /// `<step> <kind> <state>` for each step.
    fn body(lines: &str, steps: &[&str]) -> String {
        let mut table = STATE_HEADER.to_owned();
        for (number, step) in (10..).zip(steps) {
            let [step, kind, state] =
                <[&str; 3]>::try_from(step.split(' ').collect::<Vec<_>>()).expect("three words");
            let _ = writeln!(
                table,
                "{step}\t{kind}\tacme/app#{number}\t-\t-\t{state}\t-\t-\t-\t0\t0\t0\t0\t0\t-\t0"
            );
        }
        format!(
            "The epic.\n\n<!-- implement-epic:state:begin -->\nProtocol: 2\n{lines}\n```state.tsv\n{table}```\n<!-- implement-epic:state:end -->\n"
        )
    }

    /// The day the session `key` began.
    fn day(key: &str) -> String {
        format!("{}-{}-{}", &key[..4], &key[4..6], &key[6..8])
    }

    /// A protocol-2 costs comment: `<item> <role> <dollars>` for each agent,
    /// then `tail`'s parts.
    pub fn costs(key: &str, agents: &[&str], tail: &str) -> String {
        let mut text = format!("table agents\n{AGENTS_HEADER}");
        let day = day(key);
        for (number, agent) in (1..).zip(agents) {
            let [item, role, dollars] =
                <[&str; 3]>::try_from(agent.split(' ').collect::<Vec<_>>()).expect("three words");
            let (row_key, id) = if role == "loop" {
                (key.to_owned(), "loop".to_owned())
            } else {
                (format!("{key}.1"), format!("a{number}-{}", &key[4..8]))
            };
            let _ = writeln!(
                text,
                "{row_key}\t{id}\t{item}\t{role}\t5\t{day}T08:00:00Z\t{day}T09:00:00Z\t{dollars}\t{item} {role}"
            );
        }
        format!("{text}\n{tail}\n")
    }

    fn drain(key: &str) -> String {
        format!("table drains\nsession\ttime\tcontext\n{key}.1\t2026-01-01T10:00:00Z\t203456\n")
    }

    fn old_costs(key: &str, tail: &str) -> String {
        format!(
            "{OLD_HEADER}{key}.1\ts1\town\t35\t0\t99000\t90\t1500\t300000\t1000\t20000\t0\t1\t0\t2025-12-01T08:04:00Z\t2025-12-01T10:20:00Z\t3.15\ts1 own\n{tail}\n"
        )
    }

    /// [`costs`] as version 58 wrote them.
    fn old_agents(key: &str, agents: &[&str]) -> String {
        let mut text = OLD_HEADER.to_owned();
        let day = day(key);
        for agent in agents {
            let [item, role, dollars] =
                <[&str; 3]>::try_from(agent.split(' ').collect::<Vec<_>>()).expect("three words");
            let (row_key, role) = if role == "loop" {
                (key.to_owned(), "session")
            } else {
                (format!("{key}.1"), role)
            };
            let _ = writeln!(
                text,
                "{row_key}\t{item}\t{role}\t5\t0\t9\t1\t2\t3\t4\t5\t0\t1\t0\t{day}T08:04:00Z\t{day}T10:20:00Z\t{dollars}\t{item} {role}"
            );
        }
        text
    }

    /// `### <step>` with its lines, `<phase>: <text>`, one a minute.
    pub fn timeline(steps: &[(&str, &[&str])]) -> String {
        let mut text = String::new();
        for (step, lines) in steps {
            let _ = writeln!(text, "### {step}");
            for (minute, line) in (10..).zip(*lines) {
                let _ = writeln!(text, "- 2026-01-01T08:{minute}:00Z {line}");
            }
        }
        text
    }

    fn anomalies(texts: &[&str]) -> String {
        let mut text = String::new();
        for (number, what) in (1..).zip(texts) {
            let _ = writeln!(
                text,
                "A{number}. {what}\nWhere: land\nInstead: ran it again\nFiled as: - not a bug\n"
            );
        }
        text
    }

    /// The epic with these `(mark, text)` comments, read on one forge.
    pub fn world_on(kind: ForgeKind, body: &str, comments: &[(String, String)]) -> World {
        let world = World::new(kind, body);
        for (id, (mark, text)) in (1..).zip(comments) {
            world.post(&id.to_string(), mark, text);
        }
        world.read();
        world
    }

    fn world(body: &str, comments: &[(String, String)]) -> World {
        world_on(ForgeKind::GitHub, body, comments)
    }

    fn block(name: &str, key: &str, text: String) -> (String, String) {
        (format!("{name}:{key}"), text)
    }

    /// A session's costs and timeline comments.
    pub fn session(key: &str, costs: String, timeline: String) -> [(String, String); 2] {
        [block("costs", key, costs), block("timeline", key, timeline)]
    }

    fn close(world: &World) {
        let mut facts = read_run(&world.path()).expect("run.tsv");
        facts.open = false;
        fs::write(world.path().join(RUN_FILE), facts.render()).expect("run.tsv");
    }

    /// Whether `figures.md` holds the line `line`.
    fn shows(text: &str, line: &str) {
        assert!(text.lines().any(|other| other == line), "{line}\n\n{text}");
    }

    fn worked(step: &str) -> String {
        timeline(&[(step, &["start: own"])])
    }

    #[test]
    fn a_session_without_costs_is_broken_and_the_last_of_a_closed_epic_done() {
        let mut comments = session(K1, costs(K1, &["s1 own 1.0000"], ""), worked("s1")).to_vec();
        comments.push(block("timeline", K2, worked("s1")));
        comments.extend(session(K3, costs(K3, &["s1 own 1.0000"], ""), worked("s1")));
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let world = world_on(kind, &body("", &["s1 issue done"]), &comments);
            close(&world);
            let text = printed(&args(&world));
            for line in [
                format!(
                    "| `{K1}` | blocked | it neither drained nor broke, and a later session ran | `costs:{K1}`, `timeline:{K1}` |"
                ),
                format!(
                    "| `{K2}` | broken | a block is missing or unreadable (see its faults) | `timeline:{K2}` |"
                ),
                format!(
                    "| `{K3}` | done | the last session, and the epic is closed | `costs:{K3}`, `timeline:{K3}`, `state` |"
                ),
                format!("| `{K2}` | not recorded | - |"),
            ] {
                shows(&text, &line);
            }
        }
    }

    #[test]
    fn a_session_with_an_unreadable_timeline_is_broken_and_its_work_cannot_be_told() {
        let mut comments = vec![
            block("costs", K1, costs(K1, &["1 session 1.0000"], "")),
            // Its first part is gone.
            block("timeline", &format!("{K1}:2"), timeline(&[])),
        ];
        comments.extend(session(
            K2,
            costs(K2, &["s1 own 1.0000"], ""),
            timeline(&[("s1", &["note: own 2: session the last one ended"])]),
        ));
        let world = world(&body("", &["s1 issue doing"]), &comments);
        let text = printed(&args(&world));
        for line in [
            format!(
                "| `{K1}` | broken | a block is missing or unreadable (see its faults) | `costs:{K1}` |"
            ),
            format!(
                "- After `{K1}` (broken): cannot tell, its timeline is missing or unreadable (`timeline:{K1}`)."
            ),
        ] {
            shows(&text, &line);
        }
    }

    #[test]
    fn each_protocols_record_of_a_drain_ends_a_session_drained() {
        let ends = |key: &str, costs: String| {
            let mut comments = session(key, costs, worked("s1")).to_vec();
            comments.extend(session(K3, costs_of_next(), worked("s1")));
            let world = world(&body("", &["s1 issue done"]), &comments);
            let _ = printed(&args(&world));
            let cells = cells(&world);
            ["Ended", "Why"].map(|column| {
                let cell = ["How each session ended", key, column].map(str::to_owned);
                cells[&cell][0].clone()
            })
        };
        assert_eq!(
            ends(K1, costs(K1, &["s1 own 1.0000"], &drain(K1))),
            [
                "drained",
                "the session agent drained at 2026-01-01T10:00:00Z, at 203456 tokens"
            ]
        );
        let blocked = [
            "blocked",
            "it neither drained nor broke, and a later session ran",
        ];
        for (tail, ended) in [
            (
                "driver 2025-12-01T10:25:00Z 43 210000 9.80 1",
                [
                    "drained",
                    "the last driver line shows 210000 tokens, at least the 200000 limit",
                ],
            ),
            ("driver 2025-12-01T10:25:00Z 43 150000 9.80 1", blocked),
            (
                "driver 2025-12-01T10:25:00Z 43 210000 9.80 1\ncontext 150000 ok",
                blocked,
            ),
            (
                "driver 2025-12-01T10:25:00Z 43 150000 9.80 1\ncontext 212000 over",
                ["drained", "the session agent reached 212000 tokens"],
            ),
        ] {
            assert_eq!(ends(OLD1, old_costs(OLD1, tail)), ended, "{tail}");
        }
    }

    fn costs_of_next() -> String {
        costs(K3, &["s1 own 1.0000"], "")
    }

    #[test]
    fn a_session_ends_by_its_last_tripwire_line() {
        let mut comments = Vec::new();
        for (key, tail) in [
            (
                K1,
                "tripwire 30.00 ok\n\ntripwire 30.00 tripped finished 31.20\n",
            ),
            (
                K2,
                "tripwire 30.00 tripped finished 31.20\n\ntripwire 40.00 ok\n",
            ),
            (K3, "tripwire 30.00 tripped s1 33.00\n"),
        ] {
            comments.extend(session(
                key,
                costs(key, &["s1 own 1.0000"], tail),
                worked("s1"),
            ));
        }
        let world = world(&body("", &["s1 issue doing"]), &comments);
        let text = printed(&args(&world));
        for line in [
            format!(
                "| `{K1}` | tripwire | the finished average was 31.20 USD per step | `costs:{K1}`, `timeline:{K1}` |"
            ),
            format!(
                "| `{K3}` | tripwire | step s1 cost 33.00 USD | `costs:{K3}`, `timeline:{K3}` |"
            ),
            format!("| `{K1}` | tripped: finished average 31.20 USD | `costs:{K1}` |"),
            format!("| `{K2}` | ok | `costs:{K2}` |"),
            format!("| `{K3}` | tripped: step s1 cost 33.00 USD | `costs:{K3}` |"),
        ] {
            shows(&text, &line);
        }
    }

    #[test]
    fn a_limited_run_ends_limit_once_its_steps_started_and_none_is_under_way() {
        let ends = |started: &str, last: &str| {
            let mut comments = Vec::new();
            for key in [K1, K2] {
                comments.extend(session(
                    key,
                    costs(key, &["s4 own 1.0000"], ""),
                    worked("s4"),
                ));
            }
            let world = world(
                &body(
                    &format!("Limit: 2 steps from 20260102T030405Z; started: {started}"),
                    &["s4 issue merged", &format!("s5 issue {last}")],
                ),
                &comments,
            );
            let whole = printed(&args(&world));
            let row = |text: &str, key: &str| {
                text.lines()
                    .find(|line| line.starts_with(&format!("| `{key}` | ")))
                    .and_then(|_| {
                        text.split("### How each session ended")
                            .nth(1)?
                            .lines()
                            .find(|line| line.starts_with(&format!("| `{key}` | ")))
                    })
                    .expect("a row")
                    .to_owned()
            };
            assert!(row(&whole, K1).contains("| blocked |"), "{whole}");
            // The cut state lacks s5, which no agent of the selection worked.
            let cut = printed(&of_sessions(&world, K2));
            assert_eq!(row(&whole, K2), row(&cut, K2));
            row(&whole, K2)
        };
        assert_eq!(
            ends("s4, s5", "done"),
            format!(
                "| `{K2}` | limit | the run started its 2 steps and none is under way (--limit 2) | `costs:{K2}`, `timeline:{K2}`, `state` |"
            )
        );
        for (started, last) in [("s4, s5", "review"), ("s4", "todo"), ("s4, s4", "done")] {
            assert!(ends(started, last).contains("| blocked |"));
        }
    }

    #[test]
    fn an_anomaly_recurs_when_only_its_numbers_differ() {
        let mut comments = Vec::new();
        for (key, texts) in [
            (K1, &["CI red on #12", "a | b failed"][..]),
            (K2, &["Lock  held 3 s", "lock held 45 s"]),
            (K3, &["ci red on #13"]),
        ] {
            comments.extend(session(
                key,
                costs(key, &["s1 own 1.0000"], ""),
                worked("s1"),
            ));
            comments.push(block("anomalies", key, anomalies(texts)));
        }
        let world = world(&body("", &["s1 issue done"]), &comments);
        let text = printed(&args(&world));
        for line in [
            format!("| CI red on #12 | 2 | `{K1}` | `anomalies:{K1}#A1`, `anomalies:{K3}#A1` |"),
            "Seen in a single session (not a trend):".to_owned(),
            format!("| a \\| b failed | `{K1}` | 1 | `anomalies:{K1}#A2` |"),
            format!("| Lock  held 3 s | `{K2}` | 2 | `anomalies:{K2}#A1`, `anomalies:{K2}#A2` |"),
        ] {
            shows(&text, &line);
        }
        let cell =
            &cells(&world)[&["Recurring anomalies", "ci red on ##", "Sessions"].map(str::to_owned)];
        assert_eq!(cell[..2], ["2".to_owned(), format!("{K1},{K3}")]);

        let cut = printed(&of_sessions(&world, K1));
        shows(&cut, "None: no anomaly shows in two or more sessions.");
        shows(
            &cut,
            &format!("| CI red on #12 | `{K1}` | 1 | `anomalies:{K1}#A1` |"),
        );
    }

    #[test]
    fn a_step_under_way_in_a_drained_session_that_gets_a_new_owner_is_redone() {
        let mut comments = session(
            K1,
            costs(K1, &["s1 own 1.0000"], &drain(K1)),
            timeline(&[
                ("s1", &["start: s1 own"]),
                ("s2", &["start: s2 own", "merged: acme/app<pr>2 abc"]),
            ]),
        )
        .to_vec();
        // No agent of the second session was charged to s1.
        comments.extend(session(
            K2,
            costs(K2, &["1 session 1.0000"], ""),
            timeline(&[
                (
                    "s1",
                    &["note: own 2: session the last one drained", "note: s1 own"],
                ),
                ("s2", &["note: own 2: session the last one drained"]),
                ("s3", &["note: own 2: more context"]),
            ]),
        ));
        let world = world(&body("", &["s1 issue doing", "s2 issue done"]), &comments);
        let row = format!(
            "| s1 | `{K1}` (drained) | `{K2}` | note: own 2: session the last one drained | `timeline:{K1}`, `timeline:{K2}` |"
        );
        let text = printed(&args(&world));
        shows(&text, &row);
        assert_eq!(text.matches("| note: own 2: ").count(), 1, "{text}");
        let key = [
            "Work redone after a drain or a broken session",
            &format!("s1 / {K2}"),
            "After",
        ]
        .map(str::to_owned);
        assert_eq!(cells(&world)[&key][0], format!("{K1} (drained)"));
        assert!(!printed(&of_sessions(&world, K2)).contains(&row));
    }

    #[test]
    fn each_owner_a_redone_step_got_in_one_session_has_its_own_row() {
        let mut comments =
            session(K1, costs(K1, &["s1 own 1.0000"], &drain(K1)), worked("s1")).to_vec();
        let owners = ["own 2: session", "own 3: more", "own 4: more"];
        let notes = owners.map(|owner| format!("note: {owner}"));
        comments.extend(session(
            K2,
            costs(K2, &["s1 own 1.0000"], ""),
            timeline(&[("s1", &notes.each_ref().map(String::as_str))]),
        ));
        let world = world(&body("", &["s1 issue doing"]), &comments);
        let text = printed(&args(&world));
        let cells = cells(&world);
        for (note, row) in notes.iter().zip([
            format!("s1 / {K2}"),
            format!("s1 / {K2} (2)"),
            format!("s1 / {K2} (3)"),
        ]) {
            shows(
                &text,
                &format!(
                    "| s1 | `{K1}` (drained) | `{K2}` | {note} | `timeline:{K1}`, `timeline:{K2}` |"
                ),
            );
            let cell = |column: &str| {
                let table = "Work redone after a drain or a broken session";
                cells[&[table, &row, column].map(str::to_owned)][0].clone()
            };
            assert_eq!(cell("Owner line"), *note);
            assert_eq!(cell("Redone in"), K2);
        }
    }

    #[test]
    fn work_after_a_broken_session_of_protocol_one_is_redone_or_cannot_be_told() {
        let next = session(
            OLD2,
            old_costs(OLD2, ""),
            timeline(&[("s1", &["own 2: session"])]),
        );
        let after = |first: (String, String)| {
            let mut comments = vec![first];
            comments.extend(next.clone());
            printed(&args(&world(&body("", &["s1 issue done"]), &comments)))
        };
        shows(
            &after(block("costs", OLD1, "no costs at all\n".to_owned())),
            &format!(
                "- After `{OLD1}` (broken): cannot tell, its timeline is missing or unreadable (`timeline:{OLD1}`)."
            ),
        );
        shows(
            &after(block("timeline", OLD1, worked("s1"))),
            &format!(
                "| s1 | `{OLD1}` (broken) | `{OLD2}` | own 2: session | `timeline:{OLD1}`, `timeline:{OLD2}` |"
            ),
        );
    }

    #[test]
    fn a_step_in_three_sessions_timelines_is_listed_with_its_final_state() {
        let mut comments = Vec::new();
        for (key, step) in [(K1, "s2"), (K2, "s2"), (K3, "s9")] {
            comments.extend(session(
                key,
                costs(key, &["1 session 1.0000"], ""),
                timeline(&[
                    ("run", &["start: session"]),
                    ("s1", &["wait: ci"]),
                    (step, &["start: own"]),
                    ("x1", &["note: a step the state lacks"]),
                ]),
            ));
        }
        let world = world(&body("", &["s2 issue done", "s1 issue review"]), &comments);
        let text = printed(&args(&world));
        let row = |step: &str, state: &str| {
            format!(
                "| {step} | `{K1}`, `{K2}`, `{K3}` | {state} | `timeline:{K1}`, `timeline:{K2}`, `timeline:{K3}`, `state` |"
            )
        };
        shows(&text, &row("s1", "review"));
        shows(&text, &row("x1", "-"));
        let table = text
            .split("### Steps seen in 3 or more sessions")
            .nth(1)
            .expect("the table")
            .split("### ")
            .next()
            .expect("the table");
        assert_eq!(table.matches("\n| ").count(), 3, "{table}");
        shows(
            &printed(&of_sessions(&world, &format!("{K1},{K3}"))),
            "None: no step shows in 3 or more sessions.",
        );
    }

    #[test]
    fn a_cost_is_charged_to_its_steps_kind_and_a_drivers_to_the_run() {
        let mut comments = session(
            K1,
            costs(
                K1,
                &[
                    "- loop 0.5000",
                    "1 session 2.0000",
                    "1 own 3.0000",
                    "s2 own 4.0000",
                    "s8 own 6.0000",
                ],
                "",
            ),
            worked("1"),
        )
        .to_vec();
        comments.extend(session(
            K2,
            costs(K2, &["1 session 1.0000", "1 own 5.2500"], ""),
            worked("1"),
        ));
        comments.push(block("timeline", K3, worked("1")));
        let world = world(&body("", &["1 issue done", "s2 skill doing"]), &comments);
        let text = printed(&args(&world));
        let both = format!("`costs:{K1}`, `costs:{K2}`");
        for line in [
            format!("| Kind | `{K1}` | `{K2}` | `{K3}` | Total | Evidence |"),
            format!("| issue | 3.00 | 5.25 | - | ≥ 8.25 | {both}, `state` |"),
            format!("| run | 2.50 | 1.00 | - | ≥ 3.50 | {both} |"),
            format!("| skill | 4.00 | 0.00 | - | ≥ 4.00 | `costs:{K1}`, `state` |"),
            format!("| unknown step | 6.00 | 0.00 | - | ≥ 6.00 | `costs:{K1}`, `state` |"),
            "1 step(s) are still under way, so their cost is not final.".to_owned(),
        ] {
            shows(&text, &line);
        }
        let cells = cells(&world);
        let cell = |row: &str, column: &str| {
            cells[&["Cost by step kind", row, column].map(str::to_owned)].clone()
        };
        assert_eq!(
            cell("issue", K1),
            [
                "3.00".to_owned(),
                K1.to_owned(),
                format!("costs:{K1},state")
            ]
        );
        assert_eq!(
            cell("skill", K2),
            [
                "0.00".to_owned(),
                K2.to_owned(),
                format!("costs:{K2},state")
            ]
        );
        assert_eq!(
            cell("issue", "Total"),
            [
                "≥ 8.25".to_owned(),
                format!("{K1},{K2}"),
                format!("costs:{K1},costs:{K2},state")
            ]
        );
        assert_eq!(cell("summary", "Steps under way")[0], "1");
        shows(
            &printed(&of_sessions(&world, K3)),
            "No session has a readable costs block.",
        );
    }

    #[test]
    fn a_cost_that_was_not_recorded_is_unknown_and_no_total_rests_on_it() {
        let mut comments = session(
            K1,
            costs(K1, &["- loop 0.5000", "s1 own 3.0000"], ""),
            worked("s1"),
        )
        .to_vec();
        // Its agents table is missing; its drains table is still read.
        comments.extend(session(K2, drain(K2), worked("s1")));
        // Its agents table has no cost column.
        let uncosted = costs(K3, &["- loop 1.0000", "s1 own 1.0000"], "")
            .replace("\tcost\t", "\t")
            .replace("\t1.0000\t", "\t");
        comments.extend(session(K3, uncosted, worked("s1")));
        let world = world(&body("", &["s1 issue done"]), &comments);
        let text = printed(&args(&world));
        for line in [
            format!(
                "| `{K2}` | drained | the session agent drained at 2026-01-01T10:00:00Z, at 203456 tokens | `costs:{K2}`, `timeline:{K2}` |"
            ),
            format!("| issue | 3.00 | - | - | ≥ 3.00 | `costs:{K1}`, `state` |"),
            format!("| run | 0.50 | - | - | ≥ 0.50 | `costs:{K1}` |"),
        ] {
            shows(&text, &line);
        }
        assert!(text.contains("Sessions: 3, agents: 4, "), "{text}");
        let total = ["Cost by step kind", "issue", "Total"].map(str::to_owned);
        assert_eq!(cells(&world)[&total][1], K1);
        shows(
            &printed(&of_sessions(&world, K2)),
            "No session has a readable costs block.",
        );
    }

    #[test]
    fn a_kinds_only_row_with_an_unread_cost_makes_its_cell_unknown() {
        type Costs = fn(&str, &[&str]) -> String;
        let protocols: [([&str; 3], Costs); 2] = [
            ([OLD1, OLD2, OLD3], old_agents),
            ([K1, K2, K3], |key, agents| costs(key, agents, "")),
        ];
        for ([first, second, third], costs) in protocols {
            for unread in ["-", "4.x"] {
                let agents: [&[&str]; 3] = [
                    &["- loop 0.50", "s1 own 3.00", "s2 own 4.00"],
                    &[
                        "- loop 0.50",
                        "s1 own 1.00",
                        &format!("s2 own {unread}"),
                        &format!("s8 own {unread}"),
                    ],
                    &["- loop 0.50", "s1 own 2.00"],
                ];
                let mut comments = Vec::new();
                for (key, agents) in [first, second, third].into_iter().zip(agents) {
                    comments.extend(session(key, costs(key, agents), worked("s1")));
                }
                let world = world(&body("", &["s1 issue done", "s2 skill done"]), &comments);
                let text = printed(&args(&world));
                let all = format!("`costs:{first}`, `costs:{second}`, `costs:{third}`");
                for line in [
                    format!("| issue | 3.00 | 1.00 | 2.00 | 6.00 | {all}, `state` |"),
                    format!("| run | 0.50 | 0.50 | 0.50 | 1.50 | {all} |"),
                    format!("| skill | 4.00 | - | 0.00 | ≥ 4.00 | `costs:{first}`, `state` |"),
                    "| unknown step | 0.00 | - | 0.00 | - | `state` |".to_owned(),
                ] {
                    shows(&text, &line);
                }
                let faults = world.file("faults.tsv");
                assert!(
                    faults.contains(&format!(
                        "{second}\tcosts\tno\t2 line(s) match no writer's grammar"
                    )),
                    "{faults}"
                );
            }
        }
    }

    #[test]
    fn a_session_with_only_malformed_rows_has_no_figure_for_an_absent_kind() {
        type Costs = fn(&str, &[&str]) -> String;
        let protocols: [([&str; 2], Costs); 2] = [
            ([OLD1, OLD2], old_agents),
            ([K1, K2], |key, agents| costs(key, agents, "")),
        ];
        for ([first, second], costs) in protocols {
            let mut comments = session(
                first,
                costs(first, &["- loop 0.50", "s1 own 3.00", "s2 own 4.00"]),
                worked("s1"),
            )
            .to_vec();
            comments.extend(session(
                second,
                costs(second, &["- loop 0.x", "s1 own 1.x"]),
                worked("s1"),
            ));
            let world = world(&body("", &["s1 issue done", "s2 skill done"]), &comments);
            let text = printed(&args(&world));
            for line in [
                format!("| issue | 3.00 | - | ≥ 3.00 | `costs:{first}`, `state` |"),
                format!("| run | 0.50 | - | ≥ 0.50 | `costs:{first}` |"),
                format!("| skill | 4.00 | - | ≥ 4.00 | `costs:{first}`, `state` |"),
            ] {
                shows(&text, &line);
            }
            let agents = world.file("agents.tsv");
            assert_eq!(agents.matches(second).count(), 2, "{agents}");
            let alone = printed(&of_sessions(&world, second));
            for line in ["| issue | - | - | `state` |", "| run | - | - | - |"] {
                shows(&alone, line);
            }
        }
    }

    #[test]
    fn a_selected_session_ends_as_in_the_full_report() {
        let mut comments = Vec::new();
        for key in [K1, K2, K3] {
            comments.extend(session(
                key,
                costs(key, &["s1 own 1.0000"], ""),
                worked("s1"),
            ));
        }
        let world = world(&body("", &["s1 issue done"]), &comments);
        close(&world);
        shows(
            &printed(&of_sessions(&world, K2)),
            &format!(
                "| `{K2}` | blocked | it neither drained nor broke, and a later session ran | `costs:{K2}`, `timeline:{K2}` |"
            ),
        );
    }

    /// #9526: what may be any step's is missing from every step, kind and
    /// total of the session, and leaves no absent kind at zero.
    #[test]
    fn a_gap_of_no_step_makes_every_figure_of_its_session_lacking() {
        type Costs = fn(&str, &[&str], &str) -> String;
        let gap = "missing - agent a9 has no files";
        let protocols: [([&str; 2], Costs); 2] = [
            ([OLD1, OLD2], |key, agents, tail| {
                format!("{}\n{tail}\n", old_agents(key, agents))
            }),
            ([K1, K2], costs),
        ];
        for ([first, second], costs) in protocols {
            for (tail, short) in [("", false), (gap, true)] {
                let mut comments = session(
                    first,
                    costs(
                        first,
                        &["1 session 1.00", "s1 own 3.00", "s2 skill 4.00"],
                        "",
                    ),
                    worked("s1"),
                )
                .to_vec();
                comments.extend(session(
                    second,
                    costs(second, &["1 session 0.50", "s1 own 1.00"], tail),
                    worked("s1"),
                ));
                let world = world(&body("", &["s1 issue done", "s2 skill done"]), &comments);
                let faults = world.file("faults.tsv");
                assert!(!faults.contains("grammar"), "{faults}");
                printed(&args(&world));
                let cells = cells(&world);
                let cell = |table: &str, row: &str, column: &str| {
                    cells[&[table, row, column].map(str::to_owned)][0].clone()
                };
                let kind = |row: &str| {
                    [first, second, "Total"].map(|column| cell("Cost by step kind", row, column))
                };
                let step = |name: &str| cell("Steps", name, "Dollars");
                if short {
                    assert_eq!(kind("issue"), ["3.00", "≥ 1.00", "≥ 4.00"]);
                    assert_eq!(kind("skill"), ["4.00", "?", "≥ 4.00"]);
                    assert_eq!([step("s1"), step("s2")], ["≥ 4.00", "≥ 4.00"]);
                } else {
                    assert_eq!(kind("issue"), ["3.00", "1.00", "4.00"]);
                    assert_eq!(kind("skill"), ["4.00", "0.00", "4.00"]);
                    assert_eq!([step("s1"), step("s2")], ["4.00", "4.00"]);
                }
                if first == K1 {
                    let started = cell("Targets", "s2", "Dollars");
                    assert_eq!(started, if short { "?" } else { "0.00" });
                }
                if first == OLD1 {
                    let agents = cell("Sessions", second, "Agents");
                    assert_eq!(agents, if short { "≥ 1.00" } else { "1.00" });
                }
            }
        }
    }

    /// #9526: an agent two sessions both recorded counts once in each sum
    /// over them; two agents that begin with one request, as at least the
    /// dearer.
    #[test]
    fn what_two_sessions_recorded_counts_once_over_them() {
        const HEADER: &str =
            "key\tagent\titem\trole\trequests\tfirst\tlast\tcost\tdescription\tfirst_id\tlast_id\n";
        let costs = |key: &str, agent: &str, last: &str, dollars: &str| {
            format!(
                "table agents\n{HEADER}{key}.1\t{agent}\ts1\town\t5\t2026-01-01T08:00:00Z\t2026-01-01T09:00:00Z\t{dollars}\ts1 own\tmsg_1\t{last}\n\ntable session\n{SESSION_HEADER}\n{key}.1\t2026-01-01T08:00:00Z\t2026-01-01T09:00:00Z\t-\t5\t0\t0\t1.0000\t{dollars}\t9.0000{}\tsession 1\n",
                "\t-".repeat(6)
            )
        };
        for (agent, last, dollars, sum) in [
            ("a1", "msg_9", "3.0000", "3.00"),
            ("b1", "msg_9", "3.0000", "3.00"),
            ("b1", "msg_7", "2.0000", "≥ 3.00"),
        ] {
            let mut comments =
                session(K1, costs(K1, "a1", "msg_9", "3.0000"), worked("s1")).to_vec();
            comments.extend(session(K2, costs(K2, agent, last, dollars), worked("s1")));
            let world = world(&body("", &["s1 issue done"]), &comments);
            printed(&args(&world));
            let cells = cells(&world);
            for [table, row, column] in [
                ["Cost by step kind", "issue", "Total"],
                ["Steps", "s1", "Dollars"],
                ["Sessions", "all", "Agents"],
            ] {
                let key = [table, row, column].map(str::to_owned);
                let shown = &cells.get(&key).unwrap_or_else(|| panic!("{key:?}"))[0];
                assert_eq!(shown, sum, "{agent} {last}: {key:?}");
            }
        }
        // A session with no summary added nothing to take away again.
        for lost in [K1, K2] {
            let of = |key: &str| {
                let text = costs(key, "a1", "msg_9", "3.0000");
                let cut = text.find("\ntable session").filter(|_| key == lost);
                session(
                    key,
                    text[..cut.unwrap_or(text.len())].to_owned(),
                    worked("s1"),
                )
            };
            let world = world(&body("", &["s1 issue done"]), &[of(K1), of(K2)].concat());
            printed(&args(&world));
            let key = ["Sessions", "all", "Agents"].map(str::to_owned);
            assert_eq!(cells(&world)[&key][0], "≥ 3.00", "{lost}");
        }
    }
}
