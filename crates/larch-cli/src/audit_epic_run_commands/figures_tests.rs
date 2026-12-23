//! `audit-epic-run figures` over epics read from the in-memory forge (#9221).
//!
//! Each fixture under `fixtures/figures` is one epic: `<name>.epic.txt` holds
//! its body and its session comments, each after a line `=== <mark>`, with
//! `<pr>` for the forge's change separator and `<pipelines>` for what stands
//! before the id in a CI run's URL. The expected files are
//! `<name>.figures.md.golden.txt` and `<name>.figures.tsv.golden.txt`, with
//! the same marks and `<epic>` for the epic's reference.

#[cfg(test)]
pub(super) mod audit_epic_run_figures_tests {
    use super::super::{
        FiguresArgs, read_tests::audit_epic_run_read_tests::World, stage, thread::ThreadArgs,
        usage_refusal, write_figures,
    };
    use clap::{Parser, Subcommand};
    use larch_core::{
        audit_epic_run::figures::run::{Run, cell},
        implement_epic::{cost::prices::PriceTable, forge::ForgeKind},
    };
    use std::{collections::BTreeMap, ffi::OsString, fs};

    /// A fixture's input and expected files.
    pub type Fixture = [&'static str; 3];

    macro_rules! fixture {
        ($name:literal) => {
            [
                include_str!(concat!("fixtures/figures/", $name, ".epic.txt")),
                include_str!(concat!(
                    "fixtures/figures/",
                    $name,
                    ".figures.md.golden.txt"
                )),
                include_str!(concat!(
                    "fixtures/figures/",
                    $name,
                    ".figures.tsv.golden.txt"
                )),
            ]
        };
    }

    pub const LATE_ALONE: Fixture = fixture!("late-alone");
    pub const TWO_SESSIONS: Fixture = fixture!("two-sessions");
    pub const LOOP_OF_THREE: Fixture = fixture!("loop-of-three");
    pub const SUBSCRIPTION_REVIEW: Fixture = fixture!("subscription-review");
    pub const PAID_CALLS: Fixture = fixture!("paid-calls");
    pub const PROTOCOL_1: Fixture = fixture!("protocol-1");
    pub const MIGRATED: Fixture = fixture!("migrated");
    pub const TIMELINES: Fixture = fixture!("timelines");
    pub const DRIVER: Fixture = fixture!("driver");
    pub const LANDINGS: Fixture = fixture!("landings");
    pub const ANOMALIES: Fixture = fixture!("anomalies");
    pub const SKILL_STEPS: Fixture = fixture!("skill-steps");

    /// `TWO_SESSIONS`' keys.
    const FIRST: &str = "20260106T080000Z-00a1";
    const SECOND: &str = "20260107T080000Z-00b2";

    /// The tests' own prices, so that a change of the shipped ones moves no
    /// golden file. The two `long` models cost twice as much past their size.
    const PRICES: &str = "\
# read 2026-01-01
model\tmode\tinput\toutput\tcache_read\tcache_write_5m\tcache_write_1h\tover\tfactor
claude-opus-5-6\tmetered\t4\t20\t0.20\t5\t8\t-\t-
claude-sonnet-5-6\tmetered\t2\t10\t0.10\t2.50\t4\t-\t-
long-100\tmetered\t4\t20\t0.20\t5\t8\t100000\t2
long-300\tmetered\t4\t20\t0.20\t5\t8\t300000\t2
gpt-6.3-astra\tsubscription\t0\t0\t0\t0\t0\t-\t-
composer-3\tsubscription\t0\t0\t0\t0\t0\t-\t-
";

    pub fn prices() -> PriceTable {
        PriceTable::parse(PRICES).expect("prices")
    }

    /// The fixture's epic on one fake forge, read into a run directory.
    pub fn world(kind: ForgeKind, fixture: Fixture) -> World {
        world_with(kind, fixture, |_| {})
    }

    /// [`world`], whose forge `prepare` filled before it was read.
    pub fn world_with(kind: ForgeKind, fixture: Fixture, prepare: impl FnOnce(&World)) -> World {
        let world = unread(kind, fixture);
        prepare(&world);
        world.read();
        world
    }

    /// The fixture's epic on one fake forge, not read yet.
    pub fn unread(kind: ForgeKind, [input, ..]: Fixture) -> World {
        let mut parts = input
            .strip_prefix("=== ")
            .expect("a first mark")
            .split("\n=== ")
            .map(|part| part.split_once('\n').expect("a mark's text"));
        let (mark, body) = parts.next().expect("a body");
        assert_eq!(mark, "body");
        let world = World::new(kind, body);
        for (id, (mark, text)) in (1..).zip(parts) {
            world.post(
                &id.to_string(),
                mark,
                &format!("{}\n", text.trim_end_matches('\n')),
            );
        }
        world
    }

    pub fn args(world: &World) -> FiguresArgs {
        FiguresArgs {
            run: world.path(),
            session: None,
            beside: None,
            path: false,
        }
    }

    pub fn of_sessions(world: &World, keys: &str) -> FiguresArgs {
        FiguresArgs {
            session: Some(keys.to_owned()),
            ..args(world)
        }
    }

    pub fn printed(args: &FiguresArgs) -> String {
        write_figures(args, |_| None, &prices(), stage)
            .expect("figures")
            .lines
            .join("\n")
            + "\n"
    }

    pub fn refused(args: &FiguresArgs) -> String {
        write_figures(args, |_| None, &prices(), stage).expect_err("a refusal")
    }

    /// Neither file is in the run directory.
    fn wrote_nothing(world: &World) {
        for name in ["figures.md", "figures.tsv"] {
            assert!(!world.path().join(name).is_file(), "{name}");
        }
    }

    /// `figures.tsv` by table, row and column: value, sessions and evidence.
    pub fn cells(world: &World) -> BTreeMap<[String; 3], [String; 3]> {
        let text = world.file("figures.tsv");
        let mut lines = text.lines();
        assert_eq!(
            lines.next(),
            Some("table\trow\tcolumn\tvalue\tsessions\tevidence")
        );
        let mut cells = BTreeMap::new();
        for line in lines {
            let fields: Vec<String> = line.split('\t').map(str::to_owned).collect();
            let [table, row, column, value, sessions, evidence] =
                <[String; 6]>::try_from(fields).expect("six fields");
            let earlier = cells.insert([table, row, column], [value, sessions, evidence]);
            assert_eq!(earlier, None, "one line a cell: {line}");
        }
        cells
    }

    /// A *Sessions* cell: its value and the sessions it rests on.
    fn session_cell(world: &World, row: &str, column: &str) -> [String; 2] {
        let key = ["Sessions", row, column].map(str::to_owned);
        let [value, sessions, _] = cells(world)
            .remove(&key)
            .unwrap_or_else(|| panic!("{key:?}"));
        [value, sessions]
    }

    /// How many cells each row of *Sessions* has.
    fn session_rows(world: &World) -> BTreeMap<String, usize> {
        let mut rows = BTreeMap::new();
        for [table, row, _] in cells(world).into_keys() {
            if table == "Sessions" {
                *rows.entry(row).or_default() += 1;
            }
        }
        rows
    }

    pub fn on_each_forge(fixture: Fixture, test: impl Fn(&World)) {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            test(&world(kind, fixture));
        }
    }

    fn matches_golden(fixture: Fixture) {
        on_each_forge(fixture, |world| {
            shows_golden(world, fixture);
            assert_eq!(
                world.file("faults.tsv").lines().count(),
                1 + usize::from(fixture == LATE_ALONE) + 2 * usize::from(fixture == DRIVER)
            );
        });
    }

    /// The figures of `world` are the fixture's expected files.
    pub fn shows_golden(world: &World, [_, figures, tsv]: Fixture) {
        let shown = printed(&args(world));
        let text = world.file("figures.md");
        assert_eq!(shown, text);
        let own = |golden: &str| world.own(golden).replace("<epic>", world.epic());
        assert_eq!(text, own(figures), "{text}");
        let cells = world.file("figures.tsv");
        assert_eq!(cells, own(tsv), "{cells}");
    }

    #[test]
    fn a_session_no_checkpoint_recorded_matches_its_golden_files() {
        matches_golden(LATE_ALONE);
    }

    #[test]
    fn two_sessions_match_their_golden_files() {
        matches_golden(TWO_SESSIONS);
    }

    #[test]
    fn a_loop_of_three_sessions_matches_its_golden_files() {
        matches_golden(LOOP_OF_THREE);
    }

    #[test]
    fn a_step_reviewed_on_a_subscription_matches_its_golden_files() {
        matches_golden(SUBSCRIPTION_REVIEW);
    }

    #[test]
    fn paid_calls_match_their_golden_files() {
        matches_golden(PAID_CALLS);
    }

    #[test]
    fn a_protocol_one_epic_matches_its_golden_files() {
        matches_golden(PROTOCOL_1);
    }

    #[test]
    fn an_epic_migrated_from_protocol_one_matches_its_golden_files() {
        matches_golden(MIGRATED);
    }

    #[test]
    fn steps_that_wait_and_land_match_their_golden_files() {
        matches_golden(TIMELINES);
    }

    #[test]
    fn a_loop_that_asked_and_lost_sessions_matches_its_golden_files() {
        matches_golden(DRIVER);
    }

    #[test]
    fn two_steps_landing_in_one_project_match_their_golden_files() {
        matches_golden(LANDINGS);
    }

    #[test]
    fn a_late_session_shows_what_its_last_checkpoint_recorded() {
        let columns = [
            "Average finished",
            "Average started",
            "Targets counted",
            "Average a target",
        ];
        on_each_forge(LATE_ALONE, |world| {
            let shown = printed(&args(world));
            assert!(shown.contains("steps: none."), "{shown}");
            assert!(shown.contains("*Recorded late*: written by"), "{shown}");
            let key = "20260105T090000Z-1a2b";
            assert_eq!(session_cell(world, key, "Recorded")[0], "recorded late");
            for column in columns {
                assert_eq!(session_cell(world, key, column)[0], "-", "{column}");
            }
        });
        on_each_forge(TWO_SESSIONS, |world| {
            printed(&args(world));
            assert_eq!(session_cell(world, FIRST, "Recorded")[0], "in a run");
            assert_eq!(session_cell(world, SECOND, "Recorded")[0], "recorded late");
            let recorded = columns.map(|column| session_cell(world, SECOND, column)[0].clone());
            assert_eq!(recorded, ["8.00", "8.00", "2", "1.25"]);
        });
    }

    #[test]
    fn a_protocol_one_session_sums_its_cost_rows() {
        on_each_forge(PROTOCOL_1, |world| {
            printed(&args(world));
            let key = "20251220T080000Z";
            let agents = world.file("agents.tsv");
            let requests: u64 = agents
                .lines()
                .skip(1)
                .map(|row| row.split('\t').nth(5).expect("requests"))
                .map(|cell| cell.parse::<u64>().expect("a count"))
                .sum();
            for (column, value) in [
                ("Recorded", "protocol 1"),
                ("Skill", "-"),
                ("Requests", &requests.to_string()),
            ] {
                assert_eq!(session_cell(world, key, column)[0], value, "{column}");
            }
        });
    }

    #[test]
    fn a_cell_rests_on_its_own_rows_sessions() {
        on_each_forge(TWO_SESSIONS, |world| {
            printed(&args(world));
            let rests = |row: &str| session_cell(world, row, "Requests")[1].clone();
            assert_eq!(rests("all"), format!("{FIRST},{SECOND}"));
            assert_eq!(rests(FIRST), FIRST);
            assert_eq!(rests(SECOND), SECOND);
        });
    }

    #[test]
    fn a_selected_session_is_shown_alone() {
        on_each_forge(TWO_SESSIONS, |world| {
            let shown = printed(&of_sessions(world, SECOND));
            let covers = format!(
                "Covers `{SECOND}` alone, of the epic's `{FIRST}`, `{SECOND}` (--session): every table counts their agents alone, and Steps and Quality the steps those agents were charged to.\n"
            );
            assert!(shown.contains(&covers), "{shown}");
            // The one step its agents were charged to, and its two agents.
            assert!(
                shown.contains("Sessions: 1, agents: 2, steps: 1."),
                "{shown}"
            );
            for ([table, row, _], [value, sessions, _]) in cells(world) {
                // A step's lines are kept whole, whichever session wrote them.
                // The gap before a session rests on both it lies between.
                let whole = [
                    "By step",
                    "Each line",
                    "Between sessions",
                    "Steps with more than one owner",
                ];
                if whole.contains(&table.as_str()) {
                    continue;
                }
                // The loop driver's spend is unknown here, so it rests on none,
                // and what the state block alone gives is no session's.
                let states = ["Quality", "Bugs filed during the run"].contains(&table.as_str());
                assert!(
                    sessions == SECOND || value == "-" || states,
                    "{table}: {row}"
                );
            }
            assert_eq!(
                session_rows(world),
                BTreeMap::from([(SECOND.to_owned(), 17)])
            );
        });
    }

    #[test]
    fn the_forges_answers_and_the_skills_history_survive_a_cut() {
        let world = world(ForgeKind::GitHub, TWO_SESSIONS);
        let issues = "issue\tstep\tkind\tstate\tclosed_as\tclosed\tarchived\n\
acme/app#7\ts1\t-\topened\t-\t-\tno\nacme/app#8\ts2\t-\topened\t-\t-\tno\n";
        for (name, text) in [
            ("bugs.tsv", issues),
            ("followups.tsv", issues),
            (
                "merges.tsv",
                "project\tbranch\tcommit\ttime\trun\nacme/app\tmain\t-\t-\t-\n",
            ),
            (
                "skill-marks.tsv",
                "commit\tmark\tkey\tsession\tanomaly\n1234567\tworth a look\tnames acme/app#8\t20260106T080000Z-00a1\tA1\n",
            ),
        ] {
            fs::write(world.path().join(name), text).expect("a table");
        }
        let run = Run::load(&world.path()).expect("a run directory");
        for name in ["bugs.tsv", "followups.tsv"] {
            assert_eq!(run.rows(name).len(), 2, "{name}");
        }
        assert_eq!(run.table("run.tsv"), None);
        let cut = run.select(SECOND).expect("a session");
        // The second session's step found the second issue alone.
        for name in ["bugs.tsv", "followups.tsv"] {
            let issues: Vec<&str> = cut
                .rows(name)
                .iter()
                .map(|row| cell(row, "issue"))
                .collect();
            assert_eq!(issues, ["acme/app#8"], "{name}");
        }
        let kept = ["merges.tsv", "skill-marks.tsv"].map(|name| cut.rows(name).len());
        assert_eq!(kept, [1, 1]);
    }

    #[test]
    fn only_a_tagged_line_records_a_session_late() {
        let world = world(ForgeKind::GitHub, SUBSCRIPTION_REVIEW);
        let key = "20260112T080000Z-00d1";
        let costs = world.path().join("sessions").join(key).join("costs.md");
        let text = fs::read_to_string(&costs).expect("costs");
        let table = "\ntable others\nnote\nrecorded-late 2026-01-12T12:00:00Z\n";
        fs::write(&costs, format!("{text}{table}")).expect("costs");
        printed(&args(&world));
        assert_eq!(session_cell(&world, key, "Recorded")[0], "in a run");
    }

    #[test]
    fn a_key_that_would_name_a_path_is_refused() {
        let world = world(ForgeKind::GitHub, SUBSCRIPTION_REVIEW);
        let table = world.path().join("sessions.tsv");
        let text = world.file("sessions.tsv");
        for key in ["../../outside", "/outside"] {
            fs::write(&table, text.replace("20260112T080000Z-00d1", key)).expect("sessions");
            assert_eq!(
                refused(&args(&world)),
                format!("{} names '{key}', which is no session key", table.display())
            );
        }
        wrote_nothing(&world);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_leaves_the_earlier_pair() {
        use std::os::unix::fs::PermissionsExt as _;

        let world = world(ForgeKind::GitHub, TWO_SESSIONS);
        printed(&args(&world));
        let pair = || ["figures.md", "figures.tsv"].map(|name| world.file(name));
        let earlier = pair();
        let mode = |mode| {
            fs::set_permissions(world.path(), fs::Permissions::from_mode(mode)).expect("mode");
        };
        mode(0o500);
        let why = refused(&of_sessions(&world, SECOND));
        mode(0o700);
        assert!(why.starts_with("cannot write in "), "{why}");
        assert_eq!(pair(), earlier);
        // Nothing in the place of a fixed temporary name stands in the way.
        fs::create_dir(world.path().join("figures.tsv.tmp")).expect("directory");
        printed(&of_sessions(&world, SECOND));
        assert_ne!(pair(), earlier);
    }

    #[test]
    fn a_failed_second_staging_leaves_the_earlier_pair() {
        let world = world(ForgeKind::GitHub, TWO_SESSIONS);
        printed(&args(&world));
        let pair = || ["figures.md", "figures.tsv"].map(|name| world.file(name));
        let earlier = pair();
        let mut calls = 0;
        let refusal = write_figures(
            &of_sessions(&world, SECOND),
            |_| None,
            &prices(),
            |dir, text| {
                calls += 1;
                if calls == 2 {
                    return Err("no space left".to_owned());
                }
                stage(dir, text)
            },
        );
        assert_eq!(refusal.expect_err("a refusal"), "no space left");
        assert_eq!(calls, 2);
        assert_eq!(pair(), earlier);
    }

    #[test]
    fn a_key_that_is_no_session_is_refused_with_the_epics_sessions() {
        on_each_forge(TWO_SESSIONS, |world| {
            let empty_between = format!("{FIRST},,{SECOND}");
            for (keys, named) in [
                ("20260101T000000Z", "20260101T000000Z"),
                (empty_between.as_str(), ""),
                ("", ""),
            ] {
                assert_eq!(
                    refused(&of_sessions(world, keys)),
                    format!(
                        "no session '{named}' in {}: its sessions are `{FIRST}`, `{SECOND}`",
                        world.epic()
                    )
                );
            }
            wrote_nothing(world);
        });
    }

    #[test]
    fn path_prints_the_files_path_alone_and_each_call_writes_anew() {
        on_each_forge(TWO_SESSIONS, |world| {
            let whole = printed(&args(world));
            let path = world.path().join("figures.md");
            fs::write(&path, "stale").expect("stale");
            fs::write(world.path().join("figures.tsv"), "stale").expect("stale");
            for session in [None, Some(SECOND.to_owned())] {
                let with_path = FiguresArgs {
                    path: true,
                    session: session.clone(),
                    ..args(world)
                };
                assert_eq!(printed(&with_path), format!("{}\n", path.display()));
                let written = world.file("figures.md");
                assert_eq!(
                    session_rows(world).len(),
                    if session.is_none() { 3 } else { 1 }
                );
                if session.is_none() {
                    assert_eq!(written, whole);
                }
                assert_eq!(
                    printed(&FiguresArgs {
                        path: false,
                        ..with_path
                    }),
                    written
                );
            }
        });
    }

    #[test]
    fn a_directory_in_a_files_place_is_refused_and_nothing_written() {
        for name in ["figures.md", "figures.tsv"] {
            let world = world(ForgeKind::GitHub, TWO_SESSIONS);
            let taken = world.path().join(name);
            fs::create_dir(&taken).expect("directory");
            assert_eq!(
                refused(&args(&world)),
                format!("{} is a directory", taken.display())
            );
            wrote_nothing(&world);
        }
    }

    #[test]
    fn a_directory_read_did_not_fill_is_refused() {
        on_each_forge(TWO_SESSIONS, |world| {
            let other = tempfile::tempdir().expect("other"); // lint-tempfile-dir: ok a disposable run directory per test
            let copy = |left_out: &str| {
                for name in ["run.tsv", "sessions.tsv", "agents.tsv"] {
                    let _ = fs::remove_file(other.path().join(name));
                    if name != left_out {
                        fs::write(other.path().join(name), world.file(name)).expect("copy");
                    }
                }
            };
            let missing = format!(
                "no sessions.tsv, agents.tsv or run.tsv in {}: `read` writes them",
                other.path().display()
            );
            for name in ["run.tsv", "sessions.tsv", "agents.tsv"] {
                copy(name);
                let alone = FiguresArgs {
                    run: other.path().to_path_buf(),
                    ..args(world)
                };
                assert_eq!(refused(&alone), missing, "{name}");
                let beside = FiguresArgs {
                    beside: Some(other.path().to_path_buf()),
                    ..args(world)
                };
                assert_eq!(
                    refused(&beside),
                    format!("--beside is no audit run: {missing}"),
                    "{name}"
                );
                wrote_nothing(world);
            }

            let timeline = world.path().join("timeline.tsv");
            let text = world.file("timeline.tsv");
            fs::write(&timeline, text.replacen("label", "step", 1)).expect("timeline");
            assert_eq!(
                refused(&args(world)),
                format!("{}'s first line is not read's header", timeline.display())
            );
            wrote_nothing(world);
        });
    }

    #[test]
    fn a_run_beside_is_named_and_changes_no_earlier_figure() {
        let other = world(ForgeKind::GitLab, LATE_ALONE);
        let world = world(ForgeKind::GitHub, TWO_SESSIONS);
        for session in [None, Some(SECOND.to_owned())] {
            let alone = FiguresArgs {
                session,
                ..args(&world)
            };
            let before = printed(&alone);
            let tsv = world.file("figures.tsv");
            let after = printed(&FiguresArgs {
                beside: Some(other.path()),
                ..alone
            });
            let line = "\nBeside them (--beside): acme&1's sessions, `acme&1:20260105T090000Z-1a2b`, as columns of Session against session, and its lock requests in the Timelines' Overtakes.";
            assert!(after.contains(line), "{after}");
            // Its sessions are columns of the last table alone.
            let earlier = |text: &str| {
                let table = "Session against session";
                let (figures, _) = text.split_once(&format!("\n## {table}\n")).expect(table);
                figures.to_owned()
            };
            assert_eq!(earlier(&after.replace(line, "")), earlier(&before));
            let cells = |text: &str| -> Vec<String> {
                text.lines()
                    .filter(|line| !line.starts_with("Session against session\t"))
                    .map(str::to_owned)
                    .collect()
            };
            assert_eq!(cells(&world.file("figures.tsv")), cells(&tsv));
        }
    }

    #[test]
    fn only_a_malformed_driver_limit_is_refused() {
        let world = world(ForgeKind::GitHub, PROTOCOL_1);
        let with = |name: &str, value: &str| {
            write_figures(
                &args(&world),
                |asked| (asked == name).then(|| value.to_owned()),
                &prices(),
                stage,
            )
        };
        assert_eq!(
            with("LARCH_IMPLEMENT_EPIC_DRIVER_CONTEXT", "lots").expect_err("a refusal"),
            "LARCH_IMPLEMENT_EPIC_DRIVER_CONTEXT must be a positive integer"
        );
        wrote_nothing(&world);
        let other = with("LARCH_IMPLEMENT_EPIC_MERGE_METHOD", "fast").expect("figures");
        assert_eq!(other.lines.join("\n") + "\n", printed(&args(&world)));
    }

    #[test]
    fn an_epic_with_no_session_says_so() {
        let world = World::new(ForgeKind::GitHub, "The epic.\n");
        world.read();
        let shown = printed(&args(&world));
        assert!(
            shown.contains("Covers every session of the epic: none."),
            "{shown}"
        );
        assert!(
            shown.contains("## Sessions\n\nNo session in the epic:"),
            "{shown}"
        );
        assert!(cells(&world).is_empty());
    }

    #[test]
    fn a_command_line_it_cannot_read_is_one_line_with_the_usage() {
        #[derive(Parser)]
        struct Cli {
            #[command(subcommand)]
            domain: Domain,
        }
        #[derive(Subcommand)]
        enum Domain {
            AuditEpicRun {
                #[command(subcommand)]
                verb: Verb,
            },
        }
        #[derive(Subcommand)]
        enum Verb {
            Figures(FiguresArgs),
            Thread(ThreadArgs),
            Start,
        }
        let usage = |line: &[&str]| {
            let line: Vec<OsString> = ["larch", "audit-epic-run"]
                .iter()
                .chain(line)
                .map(OsString::from)
                .collect();
            let error = Cli::try_parse_from(&line).err().expect("a refusal");
            usage_refusal(&line, &error)
        };
        for extra in ["--steps", "--session", "--beside"] {
            let refusal = usage(&["figures", "--run", "x", extra]).expect("a line");
            assert!(refusal.starts_with("refused "), "{refusal}");
            assert!(
                refusal.ends_with(": usage: larch audit-epic-run figures --run <dir> [--session <key>[,<key>...]] [--beside <other run directory>] [--path]"),
                "{refusal}"
            );
            assert_eq!(refusal.lines().count(), 1);
        }
        for round in [&[][..], &["--round"], &["--round", "-1"]] {
            let line = [&["thread", "--run", "x"], round].concat();
            let refusal = usage(&line).expect("a line");
            assert!(refusal.starts_with("refused "), "{refusal}");
            assert!(
                refusal.ends_with(": usage: larch audit-epic-run thread --run <dir> --round <k>"),
                "{refusal}"
            );
            assert_eq!(refusal.lines().count(), 1);
        }
        assert_eq!(usage(&["thread", "--help"]), None);
        assert_eq!(usage(&["figures", "--help"]), None);
        assert_eq!(usage(&["start", "--steps"]), None);
    }
}
