//! The owners' tables of `audit-epic-run figures` (#9225), over the fixtures
//! of `figures_tests` and over cost rows, timeline lines and transcript
//! tables crafted in their place.

#[cfg(test)]
mod audit_epic_run_figures_owners_tests {
    use super::super::{
        figures_cost_tests::audit_epic_run_figures_cost_tests::{craft, rows, section, values},
        figures_tests::audit_epic_run_figures_tests::{
            TWO_SESSIONS, args, cells, of_sessions, printed, world,
        },
        read_tests::audit_epic_run_read_tests::World,
    };
    use larch_core::implement_epic::forge::ForgeKind;
    use std::fs;

    /// The sessions of `TWO_SESSIONS`.
    const FIRST: &str = "20260106T080000Z-00a1";
    const SECOND: &str = "20260107T080000Z-00b2";
    const CONTEXTS: &str = "Owners' contexts";
    const START: &str = "Successors' start";
    const LIMITED: &str = "Limit successors before the first review";
    const SHARED: &str = "Steps with more than one owner";
    const BY_SOURCE: &str = "Owners' context by source";
    const BY_CALL: &str = "Owners' gaps, by the call before";
    const PUSHED: &str = "pushed 1111111111111111111111111111111111111111: the reader";

    /// A cost row: its session, agent, description, and the hours of the day
    /// it sent its first and last request at.
    type Own<'a> = (&'a str, &'a str, &'a str, &'a str, &'a str);
    /// A timeline line: its session, time of the day, phase and text.
    type Logged<'a> = (&'a str, &'a str, &'a str, &'a str);

    /// The epic with `owners` as its cost rows, each of the step its
    /// description names, and `lines` as step `s1`'s timeline. A row whose
    /// agent starts with `old` has no opening and no bands.
    fn crafted(owners: &[Own<'_>], lines: &[Logged<'_>]) -> World {
        let world = world(ForgeKind::GitHub, TWO_SESSIONS);
        let times: Vec<[String; 2]> = owners
            .iter()
            .map(|(.., first, last)| [first, last].map(|time| at(time)))
            .collect();
        let table: Vec<Vec<(&str, &str)>> = owners
            .iter()
            .zip(&times)
            .map(|((session, agent, description, ..), [first, last])| {
                let mut row = vec![
                    ("session", *session),
                    ("agent", *agent),
                    ("role", "own"),
                    ("item", description.split(' ').next().expect("a step")),
                    ("description", *description),
                    ("requests", "10"),
                    ("cost", "1.5000"),
                    ("first", first.as_str()),
                    ("last", last.as_str()),
                ];
                if !agent.starts_with("old") {
                    row.extend(["to150k", "to200k", "to250k", "past250k"].map(|band| (band, "0")));
                    row.push(("opening", "21000"));
                }
                row
            })
            .collect();
        let table: Vec<&[(&str, &str)]> = table.iter().map(Vec::as_slice).collect();
        craft(&world, &table);
        let lines: Vec<String> = lines
            .iter()
            .map(|(session, time, phase, text)| {
                format!("{session}\ts1\t{}\t{phase}\t{text}", at(time))
            })
            .collect();
        put(&world, "timeline.tsv", &lines);
        world
    }

    fn at(time: &str) -> String {
        if time == "-" {
            return time.to_owned();
        }
        format!("2026-01-06T{time}:00Z")
    }

    /// Put `lines` in the place of the table's own.
    fn put(world: &World, table: &str, lines: &[String]) {
        let text = world.file(table);
        let header = text.lines().next().expect("a header");
        let text = format!("{header}\n{}\n", lines.join("\n"));
        fs::write(world.path().join(table), text.trim_end().to_owned() + "\n").expect("a table");
    }

    fn figures(world: &World) -> String {
        printed(&args(world))
    }

    /// The *Why* of step `s1`'s successor `agent`.
    fn why(world: &World, agent: &str) -> String {
        figures(world);
        let [why] = values(world, SHARED, &format!("s1 / {agent}"), ["Why"]);
        why
    }

    const CONTEXT_COLUMNS: [&str; 4] = [
        "At its first request",
        "At its risk line",
        "Its last reading",
        "Its end",
    ];
    const START_COLUMNS: [&str; 4] = [
        "Requests",
        "Its first commit or review",
        "Requests to then",
        "Its context then",
    ];

    /// An owner past its limit in the first session, its successor in the
    /// second.
    fn past_its_limit() -> World {
        crafted(
            &[
                (FIRST, "a", "s1 own", "08:00", "09:00"),
                (SECOND, "b", "s1 own 2", "10:00", "12:00"),
            ],
            &[
                (FIRST, "08:00", "start", "s1 own"),
                (FIRST, "08:10", "note", "context go-on 60000 9: s1 own"),
                (FIRST, "08:20", "risk", "hard a new table"),
                (FIRST, "08:30", "note", "wrote the reader"),
                (FIRST, "08:40", "note", "context hand-back 90000 9: s1 fix"),
                (FIRST, "08:50", "note", "context fixer 140000 30: s1 own"),
                (FIRST, "08:55", "end", "more next: implement the page"),
                (SECOND, "10:00", "note", "own 2: more"),
                (SECOND, "10:01", "start", "s1 own 2"),
                (SECOND, "10:05", "note", "context go-on 30000 3: s1 own 2"),
                (SECOND, "11:00", "note", PUSHED),
                (SECOND, "11:01", "note", "context go-on 80000 41: s1 own 2"),
                (SECOND, "11:30", "review", "1 ran codex failed -"),
            ],
        )
    }

    #[test]
    fn an_owner_shows_its_context_as_it_grew() {
        let world = past_its_limit();
        figures(&world);
        assert_eq!(
            values(&world, CONTEXTS, "s1 / s1 own", CONTEXT_COLUMNS),
            ["21000", "60000 (go-on)", "fixer 140000", "more"]
        );
        assert_eq!(
            values(&world, CONTEXTS, "s1 / s1 own 2", CONTEXT_COLUMNS),
            ["21000", "-", "go-on 80000", "-"]
        );
        let key = [CONTEXTS, "s1 / s1 own", "Its end"].map(str::to_owned);
        assert_eq!(
            cells(&world)[&key][2],
            format!("costs:{FIRST},timeline:{FIRST}")
        );
    }

    #[test]
    fn a_limit_successor_is_found_with_its_session_alone() {
        let world = past_its_limit();
        for args in [args(&world), of_sessions(&world, SECOND)] {
            printed(&args);
            assert_eq!(
                values(&world, START, "s1 / s1 own 2", START_COLUMNS),
                ["10", "note 2026-01-06T11:00:00Z", "41", "80000"]
            );
            assert_eq!(
                values(
                    &world,
                    LIMITED,
                    "s1 / s1 own 2",
                    ["Started", "The predecessor's last note before its more"]
                ),
                ["2026-01-06T10:00:00Z", "wrote the reader"]
            );
            assert_eq!(
                values(
                    &world,
                    SHARED,
                    "s1 / b",
                    ["Owners", "Successor", "Started", "Why", "Dollars"]
                ),
                ["2", "2nd", "2026-01-06T10:00:00Z", "limit", "1.50"]
            );
        }
        assert_eq!(rows(&world, CONTEXTS), ["s1 / s1 own 2".to_owned()].into());
        let shown = printed(&of_sessions(&world, FIRST));
        assert_eq!(
            section(&shown, START).trim(),
            "None: no step had a successor."
        );
        assert_eq!(section(&shown, SHARED).trim(), "None.");
    }

    #[test]
    fn only_a_limit_before_the_first_review_is_listed() {
        let owners = [
            (FIRST, "a", "s1 own", "08:00", "09:00"),
            (FIRST, "b", "s1 own 2", "10:00", "12:00"),
        ];
        let ended = (FIRST, "08:55", "end", "more");
        let more = (FIRST, "10:00", "note", "own 2: more");
        let none = "None: no successor started for its predecessor's limit before its step's first review.";
        let unknown = "Unknown for 1 successor(s), whose start no note `own <n>:` in the timeline explains: s1 own 2 at 2026-01-06T10:00:00Z.";
        for (lines, sentence) in [
            (
                vec![
                    (FIRST, "08:30", "review", "1 ran codex failed -"),
                    ended,
                    more,
                ],
                none,
            ),
            (vec![ended, (FIRST, "09:59", "note", "own 2: stale")], none),
            (
                vec![ended, (FIRST, "09:59", "note", "own 2: interrupted")],
                none,
            ),
            // Another owner's, one logged too late, and none at all.
            (
                vec![ended, (FIRST, "09:59", "note", "own 3: more")],
                unknown,
            ),
            (
                vec![ended, (FIRST, "10:01", "note", "own 2: more")],
                unknown,
            ),
            (vec![ended], unknown),
        ] {
            let world = crafted(&owners, &lines);
            assert_eq!(section(&figures(&world), LIMITED).trim(), sentence);
        }
        // Without its end or a note before it there is no last note.
        for lines in [
            vec![(FIRST, "08:30", "note", "work"), more],
            vec![(FIRST, "07:30", "note", "another's"), ended, more],
        ] {
            let world = crafted(&owners, &lines);
            figures(&world);
            let last = "The predecessor's last note before its more";
            assert_eq!(values(&world, LIMITED, "s1 / s1 own 2", [last]), ["-"]);
        }
    }

    #[test]
    fn with_no_timeline_what_its_lines_tell_is_unknown() {
        let world = crafted(
            &[
                (FIRST, "a", "s1 own", "08:00", "09:00"),
                (FIRST, "b", "s1 own 2", "10:00", "12:00"),
            ],
            &[],
        );
        let shown = figures(&world);
        assert_eq!(
            values(&world, CONTEXTS, "s1 / s1 own", CONTEXT_COLUMNS),
            ["21000", "?", "?", "?"]
        );
        assert_eq!(
            values(&world, START, "s1 / s1 own 2", START_COLUMNS),
            ["10", "?", "?", "?"]
        );
        assert_eq!(
            section(&shown, LIMITED).trim(),
            "Unknown: the run has no timeline, so no successor's reason can be read."
        );
        assert_eq!(why(&world, "b"), "unknown: no line");
    }

    #[test]
    fn a_successor_recorded_before_its_bands_is_counted() {
        let owners = [
            (FIRST, "old1", "s1 own", "08:00", "09:00"),
            (FIRST, "old2", "s1 own 2", "10:00", "11:00"),
            (FIRST, "c", "s1 own 3", "12:00", "13:00"),
        ];
        let shown = figures(&crafted(&owners[..2], &[]));
        assert_eq!(
            section(&shown, CONTEXTS).trim(),
            "None: every owner was recorded before its opening context and its logged readings."
        );
        assert_eq!(
            section(&shown, START).trim(),
            "None counted: every successor was recorded before its bands."
        );
        let world = crafted(&owners, &[]);
        let shown = figures(&world);
        assert!(
            section(&shown, START)
                .ends_with("Not shown: 1 successor(s) recorded before their bands.\n"),
            "{shown}"
        );
        assert_eq!(
            rows(&world, START),
            ["s1 / s1 own 3", "summary"].map(str::to_owned).into()
        );
    }

    #[test]
    fn a_logged_reason_says_why_an_owner_was_started() {
        let owners = [
            (FIRST, "a", "s1 own", "08:00", "09:00"),
            (FIRST, "b", "s1 own 2", "10:00", "11:00"),
        ];
        for (phase, text, shown) in [
            ("note", "own 2: more", "limit"),
            ("note", "own 2: stale", "stall"),
            (
                "note",
                "own 2: stuck the operator must choose",
                "escalation: stuck the operator must choose",
            ),
            ("note", "own 2: answered q1", "escalation: answered q1"),
            ("note", "own 2: conflict", "conflict after agreed"),
            ("own 2", "red", "red after agreed"),
            ("own 2", "session: 1 drained", "earlier session"),
            (
                "note",
                "own 2: other the disk was full",
                "unknown: the disk was full",
            ),
            ("note", "own 2: other", "unknown: other"),
            ("own 2", "it went away", "unknown: it went away"),
            ("note", "own 2: interrupted", "unknown: interrupted"),
        ] {
            let world = crafted(&owners, &[(FIRST, "09:30", phase, text)]);
            assert_eq!(why(&world, "b"), shown, "{phase}: {text}");
        }
        // The previous owner's own reason, of its first second, is not this
        // one's.
        let world = crafted(
            &[
                (FIRST, "a", "s1 own", "08:00", "09:00"),
                (FIRST, "b", "s1 own 2", "10:00", "11:00"),
                (FIRST, "c", "s1 own 3", "12:00", "13:00"),
            ],
            &[
                (FIRST, "10:00", "note", "own 2: stale"),
                (FIRST, "11:00", "end", "more"),
            ],
        );
        assert_eq!(why(&world, "c"), "limit");
        assert_eq!(values(&world, SHARED, "s1 / c", ["Successor"]), ["3rd"]);
    }

    /// Each session numbers its owners from 1.
    #[test]
    fn owners_of_one_name_in_two_sessions_are_told_apart() {
        let owners = [
            (FIRST, "a", "s1 own", "08:00", "09:00"),
            (SECOND, "b", "s1 own", "10:00", "11:00"),
            (SECOND, "c", "s1 own 2", "12:00", "13:00"),
        ];
        let world = crafted(
            &owners,
            &[
                (FIRST, "08:00", "note", "own 1: other the first"),
                (FIRST, "08:10", "note", "context go-on 60000 9: s1 own"),
                (FIRST, "08:50", "note", "context fixer 160000 30: s1 own"),
                (FIRST, "08:55", "end", "agreed"),
                (SECOND, "09:59", "note", "own 1: session"),
                (SECOND, "10:05", "risk", "hard a new table"),
                (SECOND, "10:06", "note", PUSHED),
                (SECOND, "10:10", "note", "context go-on 40000 7: s1 own"),
            ],
        );
        assert_eq!(why(&world, "b"), "earlier session");
        let table = |name: &str| -> Vec<String> {
            section(&figures(&world), name)
                .lines()
                .filter(|line| line.starts_with("| s1 | s1 own |"))
                .map(str::to_owned)
                .collect()
        };
        let contexts = table(CONTEXTS);
        assert!(
            contexts[0].starts_with("| s1 | s1 own | 21000 | - | fixer 160000 | agreed |"),
            "{contexts:?}"
        );
        assert!(
            contexts[1].starts_with("| s1 | s1 own | 21000 | - | go-on 40000 | - |"),
            "{contexts:?}"
        );
        // The evidence of each is its own session's.
        assert!(!contexts[0].contains(SECOND) && !contexts[1].contains(FIRST));

        // A first owner with no reading after its commit takes no later one's.
        let world = crafted(
            &[
                (FIRST, "z", "s1 own", "07:00", "07:30"),
                (FIRST, "a", "s1 own 2", "08:00", "09:00"),
                (SECOND, "b", "s1 own 2", "10:00", "11:00"),
            ],
            &[
                (FIRST, "08:00", "note", "own 2: more"),
                (FIRST, "08:10", "note", PUSHED),
                (SECOND, "10:10", "note", "context go-on 40000 7: s1 own 2"),
            ],
        );
        let shown = figures(&world);
        assert!(
            section(&shown, START)
                .contains("| s1 | s1 own 2 | 10 | note 2026-01-06T08:10:00Z | - | - |"),
            "{shown}"
        );
        // The predecessor's own reason isn't the successor's.
        assert_eq!(why(&world, "b"), "unknown: no line");
    }

    #[test]
    fn with_no_reason_logged_the_line_before_the_start_tells_it() {
        let owners = [
            (FIRST, "a", "s1 own", "08:00", "09:00"),
            (FIRST, "b", "s1 own 2", "10:00", "11:00"),
        ];
        let start = ("10:01", "start", "s1 own 2");
        for (lines, shown) in [
            (vec![], "unknown: no line"),
            (vec![("08:30", "note", "work"), start], "unknown: no line"),
            (
                vec![
                    ("08:50", "agreed", "1111"),
                    ("08:55", "note", "landing: conflict acme/app#2"),
                    ("08:56", "wait", "for the lock"),
                    start,
                ],
                "conflict after agreed",
            ),
            (
                vec![
                    ("08:50", "end", "agreed"),
                    ("10:01", "start", "s1 own 2, a conflict"),
                ],
                "conflict after agreed",
            ),
            (
                vec![("08:50", "agreed", "1111"), start],
                "unknown: agreed: 1111",
            ),
            (
                vec![
                    ("08:50", "ask", "q1 holds s1: Which?"),
                    ("09:10", "answer", "q1 holds s1: this"),
                    start,
                ],
                "escalation: q1 holds s1: Which?",
            ),
            (
                vec![
                    ("08:50", "escalate", "stuck no key"),
                    ("08:51", "end", "escalate"),
                    start,
                ],
                "escalation: stuck no key",
            ),
            // With no start of its own, the last line before its first request;
            // a fixer's start is another agent's.
            (
                vec![("08:51", "end", "more"), ("10:30", "start", "s1 fix 2")],
                "limit",
            ),
            (
                vec![("08:51", "review", "1 ran codex failed -")],
                "unknown: review: 1 ran codex failed -",
            ),
        ] {
            let lines: Vec<_> = lines
                .into_iter()
                .map(|(time, phase, text)| (FIRST, time, phase, text))
                .collect();
            assert_eq!(why(&crafted(&owners, &lines), "b"), shown, "{lines:?}");
        }
    }

    #[test]
    fn the_steps_with_successors_are_summed_by_reason() {
        let world = crafted(
            &[
                (SECOND, "d", "s1 own 4", "-", "-"),
                (FIRST, "a", "s1 own", "08:00", "09:00"),
                (FIRST, "b", "s1 own 2", "10:00", "11:00"),
                (SECOND, "c", "s1 own 3", "12:00", "13:00"),
                (SECOND, "e", "s2 own", "12:00", "13:00"),
            ],
            &[
                (FIRST, "09:30", "note", "own 2: more"),
                (SECOND, "11:30", "note", "own 3: more"),
            ],
        );
        let shown = figures(&world);
        assert!(
            section(&shown, SHARED)
                .ends_with("4 owners, 1 steps, 3 successors: 2 limit (3.00), 1 unknown (1.50).\n"),
            "{shown}"
        );
        assert_eq!(
            rows(&world, SHARED),
            ["s1 / b", "s1 / c", "s1 / d", "summary"]
                .map(str::to_owned)
                .into()
        );
        assert_eq!(
            values(&world, SHARED, "summary", ["limit", "limit, dollars"]),
            ["2", "3.00"]
        );
        // A kind's count and dollars rest on the lines that told it.
        for column in ["limit", "limit, dollars"] {
            let key = [SHARED, "summary", column].map(str::to_owned);
            assert_eq!(
                cells(&world)[&key][2],
                format!("costs:{FIRST},costs:{SECOND},timeline:{FIRST},timeline:{SECOND}")
            );
        }
        assert_eq!(
            values(&world, SHARED, "s1 / d", ["Successor", "Started", "Why"]),
            ["4th", "-", "unknown: no line"]
        );
    }

    /// An `owner-contexts.tsv` line after its session and item.
    fn source(agent: &str, rest: &str) -> String {
        format!(
            "{FIRST}\t{agent}\ts1\ts1 own {agent}\t{}",
            rest.replace(' ', "\t")
        )
    }

    #[test]
    fn the_sources_are_ranked_and_past_twenty_summed() {
        let world = world(ForgeKind::GitHub, TWO_SESSIONS);
        let mut lines = vec![
            source("a", "yes larch log 2 500 9000"),
            // Two that only their characters, and two that only their names,
            // tell apart.
            source("a", "yes command git 1 40 800"),
            source("a", "yes file x.md 1 50 800"),
        ];
        lines.extend((10..29).map(|n| source("a", &format!("yes tool t{n} 1 10 100"))));
        lines.extend([
            source("b", "yes larch log 1 300 5000"),
            source("b", "yes text - 1 100 5000"),
            source("c", "yes - - - - -"),
            source("d", "no - - - - -"),
        ]);
        put(&world, "owner-contexts.tsv", &lines);
        let shown = figures(&world);
        let table: Vec<&str> = section(&shown, BY_SOURCE)
            .lines()
            .filter(|line| line.starts_with("| "))
            .collect();
        assert!(table[1].starts_with("| larch | `log` | 2 | 3 | 800 | 67.8% | 14000 | 62.2% |"));
        for (place, name) in [(2, "text"), (3, "file"), (4, "command"), (5, "tool")] {
            assert!(
                table[place].starts_with(&format!("| {name} |")),
                "{table:?}"
            );
        }
        assert!(
            table[21].starts_with("| the rest | 3 more | - | 3 | 30 | 2.5% | 300 | 1.3% |"),
            "{table:?}"
        );
        assert!(
            shown.contains(
                "\n3 of 4 owners' transcripts read: 1180 characters, 22500 read again.\n"
            ),
            "{shown}"
        );
        let columns = [
            "Transcript",
            "Characters",
            "Read again",
            "Its largest three",
        ];
        for (agent, figures) in [
            (
                "a",
                [
                    "found",
                    "780",
                    "12500",
                    "larch log 72.0%, file x.md 6.4%, command git 6.4%",
                ],
            ),
            (
                "b",
                ["found", "400", "10000", "larch log 50.0%, text - 50.0%"],
            ),
            ("c", ["found", "0", "0", "none"]),
            ("d", ["not found", "-", "-", "-"]),
        ] {
            let row = format!("{FIRST} / s1 / s1 own {agent}");
            assert_eq!(values(&world, BY_SOURCE, &row, columns), figures);
        }
    }

    #[test]
    fn a_gap_counts_past_five_minutes() {
        let world = world(ForgeKind::GitHub, TWO_SESSIONS);
        put(
            &world,
            "owner-contexts.tsv",
            &[source("a", "yes text - 1 1 1")],
        );
        let gap = |rest: &str| format!("{FIRST}\ta\ts1\ts1 own\t{}", rest.replace(' ', "\t"));
        put(
            &world,
            "owner-gaps.tsv",
            &[
                gap("2026-01-06T09:00:00Z 300.8 - command git"),
                gap("2026-01-06T09:10:00Z 300 30000 command git"),
                gap("2026-01-06T09:20:00Z 300.8 40000 larch log"),
                gap("- - 50000 - -"),
            ],
        );
        let shown = figures(&world);
        let table: Vec<&str> = section(&shown, BY_CALL)
            .lines()
            .filter(|line| line.starts_with("| "))
            .collect();
        for (line, start) in table[1..4].iter().zip([
            "| `larch log` | 1 | 0:05:00 | 0:05:00 | 1 | 40000 |",
            "| `command git` | 1 | 0:05:00 | 0:05:00 | 1 | 30000 |",
            "| - | 0 | - | - | 1 | 50000 |",
        ]) {
            assert!(line.starts_with(start), "{line}");
        }
        assert!(
            shown.contains(
                "\n1 of 1 owners' transcripts read: 2 gaps past 5 minutes, 0:10:01; 3 contexts written again, 120000 tokens.\n"
            ),
            "{shown}"
        );
        let columns = ["Gap", "Written again", "The call before"];
        for (time, figures) in [
            ("2026-01-06T09:00:00Z", ["0:05:00", "-", "command git"]),
            ("2026-01-06T09:10:00Z", ["0:05:00", "30000", "command git"]),
            ("-", ["-", "50000", "-"]),
        ] {
            let row = format!("{FIRST} / s1 / s1 own / {time}");
            assert_eq!(values(&world, BY_CALL, &row, columns), figures);
        }
        put(&world, "owner-gaps.tsv", &[]);
        assert_eq!(
            section(&figures(&world), BY_CALL).trim(),
            "None: no owner's request came more than 5 minutes after its request before, or wrote its context again (1 of 1 owners' transcripts read)."
        );
    }

    #[test]
    fn transcripts_not_read_or_not_found_are_unknown() {
        let world = world(ForgeKind::GitHub, TWO_SESSIONS);
        let both = |lines: &[String], sentences: [&str; 2]| {
            put(&world, "owner-contexts.tsv", lines);
            let shown = figures(&world);
            for (table, sentence) in [BY_SOURCE, BY_CALL].into_iter().zip(sentences) {
                assert_eq!(section(&shown, table).trim(), sentence);
            }
        };
        both(
            &[source("a", "no - - - - -"), source("b", "no - - - - -")],
            ["Unknown: no owner's transcript was found on the machine that read the epic (2 owners).";
                2],
        );
        both(&[], ["None: no owner in the sessions covered."; 2]);
        fs::remove_file(world.path().join("owner-contexts.tsv")).expect("the table");
        let shown = figures(&world);
        for (table, what) in [
            (BY_SOURCE, "what filled their contexts is unknown"),
            (BY_CALL, "their gaps are unknown"),
        ] {
            assert_eq!(
                section(&shown, table).trim(),
                format!(
                    "The audit run was read before its reader took in the owners' transcripts: {what}."
                )
            );
        }
    }
}
