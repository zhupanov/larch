//! `audit-epic-run read` and `rounds` against the in-memory forge (#9216).
//!
//! The records are written out by hand, as each version of `/implement-epic`
//! writes them, so a reader and a writer that drift together still fail here.

#[cfg(test)]
mod audit_epic_run_read_tests {
    use super::super::{ReadArgs, RoundsArgs, read, rounds};
    use crate::implement_epic_commands::binding::set_test_forge;
    use larch_core::{
        audit_epic_run::{Destination, RUN_FILE, RunFacts},
        implement_epic::{
            blocks::parts::split_part,
            forge::{Comment, ForgeKind, RunForge},
        },
    };
    use larch_test_support::FakeRunForge;
    use std::{
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
        sync::Arc,
    };

    const OLD: &str = "20260101T080000Z";
    const NEW: &str = "20260102T030405Z-9f3a";
    const NEXT: &str = "20260103T030405Z-00ab";

    const ROWS: &str = "key\titem\trole\trequests\tover_200k\tpeak\tinput\toutput\tcache_read\twrite_5m\twrite_1h\trewrites\tstarts\tnotices\tfirst\tlast\tcost\tdescription";
    const AGENTS: &str = "key\tagent\titem\trole\tmodel\trequests\tover_200k\tpeak\tinput\toutput\tcache_read\twrite_5m\twrite_1h\trewrites\trewritten\tstarts\tnotices\tfirst\tlast\tcost\tdescription\tto_150k\tto_200k\tto_250k\tpast_250k\topening\twritten_at\tfirst_id\tlast_id";
    const SESSION: &str = "session\tfirst\tlast\tskill\trequests\tover_200k\twritten_again\tdriver\tagents\ttotal\tsteps_finished\taverage_finished\tsteps_started\taverage_started\ttargets_counted\taverage_skills\tnote";

    /// One epic on one fake forge, and a run directory for it.
    struct World {
        forge: Arc<FakeRunForge>,
        kind: ForgeKind,
        run: tempfile::TempDir,
    }

    impl Drop for World {
        fn drop(&mut self) {
            set_test_forge(None);
        }
    }

    impl World {
        fn new(kind: ForgeKind, body: &str) -> Self {
            let forge = Arc::new(FakeRunForge::new(kind));
            let run = tempfile::tempdir().expect("run"); // lint-tempfile-dir: ok a disposable run directory per test
            let world = Self { forge, kind, run };
            world
                .forge
                .add_issue(world.epic(), "[EPIC] Ship", &world.own(body));
            set_test_forge(Some(world.forge.clone() as Arc<dyn RunForge>));
            world.fresh_run();
            world
        }

        fn epic(&self) -> &'static str {
            match self.kind {
                ForgeKind::GitHub => "acme/app#1",
                ForgeKind::GitLab => "acme&1",
            }
        }

        /// `text` with `<pr>` as the forge's change separator.
        fn own(&self, text: &str) -> String {
            let separator = match self.kind {
                ForgeKind::GitHub => "#",
                ForgeKind::GitLab => "!",
            };
            text.replace("<pr>", separator)
        }

        /// Give the audit an unread run directory.
        fn fresh_run(&self) {
            for entry in fs::read_dir(self.run.path()).expect("run").flatten() {
                if entry.path().is_dir() {
                    fs::remove_dir_all(entry.path()).expect("remove");
                } else {
                    fs::remove_file(entry.path()).expect("remove");
                }
            }
            let facts = RunFacts {
                audit: "20260201T000000Z-0001".to_owned(),
                epic: self.epic().to_owned(),
                forge: self.kind,
                host: "forge.test".to_owned(),
                open: true,
                url: "https://forge.test/1".to_owned(),
                title: "Ship".to_owned(),
                started: 1_000_000,
                larch: "58.1.2".to_owned(),
                dry_run: false,
                destination: Destination {
                    place: None,
                    key: Some("[larch-epics] epic_repo".to_owned()),
                },
            };
            fs::write(self.run.path().join(RUN_FILE), facts.render()).expect("run.tsv");
        }

        fn set_body(&self, body: &str) {
            let body = self.own(body);
            self.forge
                .state()
                .issues
                .get_mut(self.epic())
                .expect("epic")
                .body = body;
        }

        fn comment_on(&self, target: &str, id: &str, author: &str, trusted: bool, body: &str) {
            let comment = Comment {
                id: id.to_owned(),
                author: author.to_owned(),
                trusted,
                body: self.own(body),
                created_at: String::new(),
                system: false,
            };
            let mut state = self.forge.state();
            if let Some(issue) = state.issues.get_mut(target) {
                issue.comments.push(comment);
            } else {
                state
                    .changes
                    .get_mut(target)
                    .expect("a target")
                    .comments
                    .push(comment);
            }
        }

        /// A trusted session comment of the epic; `mark` is `<name>:<key>[:<part>]`.
        fn post(&self, id: &str, mark: &str, text: &str) {
            self.comment_on(self.epic(), id, "runner", true, &marked(mark, text));
        }

        fn read(&self) -> Vec<String> {
            read(&ReadArgs { run: self.path() }).expect("read").lines
        }

        fn rounds(&self, step: &str) -> Result<Vec<String>, String> {
            let base = format!("{}/", self.path().display());
            rounds(&RoundsArgs {
                run: self.path(),
                step: step.to_owned(),
            })
            .map(|outcome| {
                outcome
                    .lines
                    .iter()
                    .map(|line| line.replace(&base, ""))
                    .collect()
            })
        }

        fn path(&self) -> PathBuf {
            self.run.path().to_path_buf()
        }

        fn file(&self, name: &str) -> String {
            fs::read_to_string(self.run.path().join(name))
                .unwrap_or_else(|error| panic!("{name}: {error}"))
        }

        /// A table's rows without its header.
        fn rows(&self, name: &str) -> Vec<String> {
            self.file(name).lines().skip(1).map(str::to_owned).collect()
        }

        /// The first row of `name` as `column=value` pairs that aren't `-`.
        fn recorded(&self, name: &str, row: usize) -> Vec<String> {
            let text = self.file(name);
            let mut lines = text.lines();
            let header = lines.next().expect("header");
            let line = lines.nth(row).expect("row");
            header
                .split('\t')
                .zip(line.split('\t'))
                .filter(|(_, value)| *value != "-")
                .map(|(column, value)| format!("{column}={value}"))
                .collect()
        }
    }

    fn marked(mark: &str, text: &str) -> String {
        format!("<!-- implement-epic:{mark} -->\n````text\n{text}````\n")
    }

    fn on_each_forge(body: &str, test: impl Fn(&World)) {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            test(&World::new(kind, body));
        }
    }

    const STATE: &str = "\
step\tkind\tissue\tblocked_by\tmerge_after\tstate\tmr\thead\treview\trounds\tblocking\tother\tcapped\tred_after\tnote\tdecided_alone
s1\tissue\tacme/app#2\t-\t-\tdone\tacme/app<pr>4,acme/app<pr>5\t-\t-\t1\t0\t2\t0\t0\tfirst\t1
s2\tissue\tacme/app#3\ts1\t-\ttodo\t-\t-\t-\t0\t0\t0\t0\t0\t-\t0
";

    fn block(name: &str, text: &str) -> String {
        format!("<!-- implement-epic:{name}:begin -->\n{text}<!-- implement-epic:{name}:end -->\n")
    }

    const PLAN: &str = "| Step | Status | Issue | Blocked by | What |\n|---|---|---|---|---|\n| s1 | done | acme/app#2 | - | One |\n";

    fn state_text() -> String {
        format!(
            "<!-- implement-epic:writer {NEW} 2026-01-02T03:04:05Z -->\nProtocol: 2\n\nWritten by larch 58.1.0.\n\n{}",
            tables()
        )
    }

    fn tables() -> String {
        format!(
            "```state.tsv\n{STATE}```\n\n```waiting.tsv\nkind\tref\tholds\tsince\twhy\nperson\tacme/app#9\ts2\t2026-01-02\tneeds a release\n```\n\n```found.tsv\nissue\tfound_in\tagainst\tfiled\tadopt\nacme/app#7\ts1\tnone\t2026-01-02\tno: child limit\n```\n\n```moved.tsv\nissue\tto\nacme/app#8\t-\n```\n"
        )
    }

    fn body(state: &str) -> String {
        format!(
            "The epic.\n\n{}\n{}",
            block("plan", PLAN),
            block("state", state)
        )
    }

    /// Protocol 2's costs comment of `key`, whose session is number `n`.
    fn costs(key: &str, n: u32, loop_row: &str) -> String {
        format!(
            "table agents\n{AGENTS}\n{key}\tfeed\t-\tloop\t{loop_row}\tloop driver\t2\t0\t0\t0\t-\t-\treq_l1\treq_l2\n\
{key}.{n}\taaaa\t{n}\tsession\tclaude-opus-5-6\t10\t1\t210000\t5\t6\t7\t8\t9\t1\t900\t1\t3\t2026-01-02T03:05:00Z\t2026-01-02T04:00:00Z\t1.5000\tthe session\t8\t1\t1\t0\t30000\t2026-01-02T03:30:00Z/900\treq_1\treq%2F2\n\
cli:s1:review:1:codex:1:ok\t-\ts1\treview codex\tgpt-5\t3\t0\t0\t1\t2\t3\t0\t0\t0\t0\t1\t0\t2026-01-02T03:10:00Z\t2026-01-02T03:12:00Z\t0.2500\tcodex review 1\t-\t-\t-\t-\t-\t-\t-\t-\n\n\
table session\n{SESSION}\n{key}.{n}\t2026-01-02T03:05:00Z\t2026-01-02T04:00:00Z\t58.1.0\t13\t1\t1\t1.5000\t0.2500\t1.7500\t1\t1.7500\t1\t1.7500\t2\t0.8750\ta note\n{key}\t2026-01-02T03:04:05Z\t2026-01-02T04:01:00Z\t58.1.0\t2\t0\t0\t0.1000\t0.0000\t0.1000\t-\t-\t-\t-\t-\t-\t-\n\n\
table later\nwhat\tever\n1\t2\t3\n\n\
later 1 2\n\n\
table checkpoints\nsession\ttime\trequests\tcontext\tdollars\tfinished\n{key}.{n}\t2026-01-02T03:20:00Z\t5\t90000\t0.7000\t0\n{key}.{n}\t2026-01-02T03:50:00Z\t9\t210000\t1.4000\t1\n\n\
table drains\nsession\ttime\tcontext\n{key}.{n}\t2026-01-02T03:55:00Z\t210000\n\n\
context 210000 over\n\ntripwire on ok\n\nspend 1.85\nsession 1.85\n\ntranscript feed\n\nprices read 2026-01-01\n\n\
skill 58.1.0 a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1 b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2\n\n\
driver-interval 20260102T030000Z-aaaa - 2026-01-02T04:01:00.000Z\n"
        )
    }

    const LOOP_ROW: &str = "claude-opus-5-6\t2\t0\t40000\t1\t2\t3\t4\t5\t0\t0\t1\t0\t2026-01-02T03:04:05Z\t2026-01-02T04:01:00Z\t0.1000";

    const TIMELINE: &str = "\
### run
- 2026-01-02T03:05:00Z note: panel 1: codex, cursor
### s1
- 2026-01-02T03:06:00Z start: s1 own
- 2026-01-02T03:20:00Z risk: easy one file
### skill steps
```handbacks.tsv
step\tagent\tfinished\ttargets\tmerged\twaiting\tstopped\tissues\twaiting_for\tfollow_ups
s1\ts1 skill\t2026-01-02T03:59:00Z\ta,b\tacme/app<pr>4\t-\t-\t-\t-\tacme/app#7=bug
```
```reports.tsv
step\ttarget\treport\tfix\tfollow_ups
s1\ta\tfixed it\tacme/app<pr>4\t-
```
";

    const ANOMALIES: &str = "\
A1. The wait hung
Where: s1
Instead: waited again
Filed as: https://github.com/acme/larch/issues/12
A2. Two agents
Where: run
Instead: stopped one
Filed as: - no bug
A3. No line
Where: run
Instead: nothing
";

    /// The tables of the run directory, one after another, for a golden file.
    fn dump(world: &World, lines: &[String]) -> String {
        let base = world.path().display().to_string();
        let mut text = lines.join("\n") + "\n";
        let mut names: Vec<String> = fs::read_dir(world.run.path())
            .expect("run")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| {
                Path::new(name).extension().is_some_and(|ext| ext == "tsv") && name != RUN_FILE
                    || name == "anomalies.md"
            })
            .collect();
        names.sort();
        for name in names {
            write!(text, "== {name}\n{}", world.file(&name)).expect("write to a string");
        }
        text.replace(&base, "<run>")
            .replace(
                &format!("epic {} {}", world.epic(), world.kind.as_str()),
                "epic <epic> <forge>",
            )
            .replace(&world.own("acme/app<pr>4"), "acme/app<pr>4")
            .replace(&world.own("acme/app<pr>5"), "acme/app<pr>5")
    }

    fn post_protocol_two(world: &World) {
        world.post("11", &format!("costs:{NEW}"), &costs(NEW, 1, LOOP_ROW));
        world.post("12", &format!("timeline:{NEW}"), TIMELINE);
        world.post("13", &format!("anomalies:{NEW}"), ANOMALIES);
        let unbound = ["-"; 16].join("\t");
        world.post(
        "21",
        &format!("costs:{NEXT}"),
        &costs(NEXT, 2, &unbound).replace(
            "2026-01-02T03:04:05Z\t2026-01-02T04:01:00Z\t58.1.0\t2\t0\t0\t0.1000\t0.0000\t0.1000",
            "-\t-\t58.1.0\t-\t-\t-\t-\t-\t-",
        ),
    );
        world.post(
            "22",
            &format!("timeline:{NEXT}"),
            "### s2\n- 2026-01-03T03:06:00Z start: s2 own\n",
        );
    }

    #[test]
    fn a_protocol_two_epic_reads_as_its_golden_file_on_each_forge() {
        let golden = include_str!("fixtures/protocol-2.golden.txt");
        on_each_forge(&body(&state_text()), |world| {
            post_protocol_two(world);
            let lines = world.read();
            let got = dump(world, &lines);
            assert_eq!(got, golden, "{got}");
            // Nothing is written to the forge, and one directory holds one read.
            assert_eq!(world.forge.state().calls, Vec::<String>::new());
            let refused = read(&ReadArgs { run: world.path() }).expect_err("refused");
            assert!(refused.contains("was read already"), "{refused}");
            assert_eq!(dump(world, &lines), got);
        });
    }

    fn old_costs(key: &str) -> String {
        format!(
            "{ROWS}\n{key}\t-\tsession\t4\t0\t50000\t1\t2\t3\t4\t5\t0\t1\t0\t2026-01-01T08:00:00Z\t2026-01-01T09:00:00Z\t0.40\tloop driver\n\
{key}.1\t1\tsession\t20\t2\t220000\t1\t2\t3\t4\t5\t1\t1\t2\t2026-01-01T08:01:00Z\t2026-01-01T09:30:00.250Z\t3.10\tepic session 1\n\
{key}.1\ts1\town\t30\t0\t90000\t1\t2\t3\t4\t5\t0\t1\t0\t2026-01-01T08:02:00Z\t2026-01-01T09:10:00Z\t2.25\ts1 own\n\
driver 2026-01-01T08:40:00Z 9 100000 1.20 0\ndriver 2026-01-01T09:29:00Z 19 220000 3.00 1\ncontext 220000 over\n"
        )
    }

    const OLD_STATE: &str = "\
```state.tsv
step\tkind\tissue\tblocked_by\tmerge_after\tstate\tmr\thead\treview\trounds\tblocking\tother\tcapped\tred_after\tnote
s1\tissue\tacme/app#2\t-\t-\tdone\tacme/app<pr>4,acme/app<pr>5\t-\t-\t1\t0\t2\t0\t0\t-
```

```found.tsv
issue\tstep\tbug_of
acme/app#7\ts1\ts1
```
";

    #[test]
    fn a_version_58_epic_reads_with_unrecorded_columns_as_dashes() {
        on_each_forge(&body(OLD_STATE), |world| {
            world.post("1", &format!("costs:{OLD}"), &old_costs(OLD));
            world.post(
                "2",
                &format!("timeline:{OLD}"),
                "### s1\n- 2026-01-01T08:02:00Z own 1: fresh\n- 2026-01-01T08:03:00Z start: x\n",
            );
            let lines = world.read();
            assert!(lines.contains(&"protocols 1".to_owned()), "{lines:?}");
            assert!(
                lines.contains(&"faults 0".to_owned()),
                "{}",
                world.file("faults.tsv")
            );
            assert_eq!(
                world.recorded("sessions.tsv", 0),
                [
                    "session=20260101T080000Z",
                    "protocol=1",
                    "started=2026-01-01T08:00:00Z",
                    "ended=2026-01-01T09:30:00Z",
                    "requests=54",
                    "driver=3.50",
                    "agents=2.25",
                    "total=5.75",
                ]
            );
            let owner = world.recorded("agents.tsv", 2);
            for column in [
                "agent",
                "model",
                "rewritten",
                "to150k",
                "to200k",
                "to250k",
                "past250k",
                "opening",
                "written_at",
                "first_id",
                "last_id",
            ] {
                let given = format!("{column}=");
                assert!(
                    !owner.iter().any(|cell| cell.starts_with(&given)),
                    "{owner:?}"
                );
            }
            assert!(owner.contains(&"cost=2.25".to_owned()), "{owner:?}");
            assert!(
                world
                    .recorded("agents.tsv", 0)
                    .contains(&"role=loop".to_owned())
            );
            assert_eq!(world.rows("found.tsv"), ["acme/app#7\ts1\ts1\t-\t-"]);
            assert!(
                world
                    .recorded("state.tsv", 0)
                    .iter()
                    .all(|cell| !cell.starts_with("decided_alone"))
            );
            assert_eq!(world.rows("drains.tsv"), [format!("{OLD}\t-\t220000")]);
            assert_eq!(
                world.rows("checkpoints.tsv")[0],
                format!("{OLD}\t2026-01-01T08:40:00Z\t9\t100000\t1.20\t0")
            );
            // A phase protocol 2 dropped is read.
            assert_eq!(
                world.rows("timeline.tsv")[0],
                format!("{OLD}\ts1\t2026-01-01T08:02:00Z\town 1\tfresh")
            );
        });
    }

    #[test]
    fn a_migrated_epic_reads_both_protocols_in_start_order() {
        on_each_forge(&body(&state_text()), |world| {
            // A version-58 key equal to a protocol-2 key's time sorts first.
            let twin = &NEW[..16];
            post_protocol_two(world);
            world.post("1", &format!("costs:{OLD}"), &old_costs(OLD));
            world.post("2", &format!("costs:{twin}"), &old_costs(twin));
            let lines = world.read();
            assert!(lines.contains(&"protocols 1,2".to_owned()), "{lines:?}");
            let order: Vec<String> = world
                .rows("sessions.tsv")
                .iter()
                .map(|row| row.split('\t').take(2).collect::<Vec<_>>().join(" "))
                .collect();
            assert_eq!(
                order,
                [
                    format!("{OLD} 1"),
                    format!("{twin} 1"),
                    format!("{NEW} 2"),
                    format!("{NEXT} 2")
                ]
            );
        });
    }

    #[test]
    fn an_untrusted_comment_is_listed_and_moves_no_figure() {
        on_each_forge(&body(&state_text()), |world| {
            post_protocol_two(world);
            world.read();
            let before = world.file("sessions.tsv");
            world.fresh_run();
            let forged = marked(&format!("costs:{NEW}"), &old_costs(NEW));
            world.comment_on(world.epic(), "99", "mallory", false, &forged);
            let lines = world.read();
            assert!(lines.contains(&"ignored 1".to_owned()), "{lines:?}");
            assert_eq!(world.rows("ignored.tsv"), ["99\tmallory\tcosts"]);
            assert_eq!(world.file("sessions.tsv"), before);
        });
    }

    #[test]
    fn parts_join_in_order_and_a_gap_or_repeat_is_a_fault() {
        on_each_forge(&body(&state_text()), |world| {
            let line = |second: u32| format!("- 2026-01-02T03:06:0{second}Z note: line {second}\n");
            world.post("3", &format!("timeline:{NEW}:3"), &line(3));
            world.post(
                "1",
                &format!("timeline:{NEW}"),
                &format!("### s1\n{}", line(1)),
            );
            world.post("2", &format!("timeline:{NEW}:2"), &line(2));
            world.post("4", &format!("timeline:{NEW}:2"), &line(9));
            world.post("5", &format!("timeline:{NEXT}"), "### s1\n");
            world.post("6", &format!("timeline:{NEXT}:3"), &line(3));
            let lines = world.read();
            assert!(lines.contains(&"sessions 2".to_owned()), "{lines:?}");
            let texts: Vec<String> = world
                .rows("timeline.tsv")
                .iter()
                .map(|row| row.rsplit('\t').next().unwrap_or("").to_owned())
                .collect();
            assert_eq!(texts, ["line 1", "line 2", "line 3"]);
            let faults = world.file("faults.tsv");
            assert!(faults.contains(&format!("{NEW}\ttimeline\tno\tcomment 4 repeats part 2")));
            assert!(faults.contains(&format!("{NEXT}\ttimeline\tyes\tpart 2 is missing")));
            assert!(
                world
                    .file("evidence.tsv")
                    .contains(&format!("timeline:{NEW}\t{NEW}\t1,2,3\n"))
            );
        });
    }

    #[test]
    fn a_bad_line_is_a_fault_that_quotes_it_and_stops_nothing() {
        on_each_forge(&body(&state_text()), |world| {
            post_protocol_two(world);
            world.post(
            "31",
            "timeline:20260104T030405Z-0001",
            "### s1\nnot a line\n- 2026-01-04T03:06:00Z own 1: x\n- 2026-01-04T03:06:00Z note: kept\n",
        );
            world.post("32", "costs:nonsense", "x\n");
            world.read();
            let faults = world.file("faults.tsv");
            assert!(
                faults.contains("2 line(s) match no writer's grammar"),
                "{faults}"
            );
            assert!(
                faults.contains("`not a line`, `- 2026-01-04T03:06:00Z own 1: x`"),
                "{faults}"
            );
            assert!(
                faults.contains("-\tcosts\tyes\tcomment 32 names no session key"),
                "{faults}"
            );
            assert!(
                faults.contains("the session never finished a priced checkpoint"),
                "{faults}"
            );
            assert_eq!(world.rows("timeline.tsv").len(), 5);
        });
    }

    #[test]
    fn a_gap_in_a_costs_table_is_a_dash_and_a_bad_figure_a_fault() {
        on_each_forge(&body(&state_text()), |world| {
            world.post(
            "1",
            &format!("costs:{NEW}"),
            &format!(
                "table agents\nnovel\tkey\titem\trole\trequests\n\
x\t{NEW}.1\t1\tsession\t4\nx\t{NEW}.1\ts1\town\tmany\nx\t{NEW}.1\t\town\t1\nx\tother.1\ts1\town\t1\n\nskill x\n"
            ),
        );
            world.post("2", &format!("timeline:{NEW}"), "### run\n");
            world.read();
            assert_eq!(
                world.recorded("agents.tsv", 0),
                [
                    &format!("session={NEW}"),
                    "item=1",
                    "role=session",
                    "requests=4"
                ]
            );
            assert_eq!(world.rows("agents.tsv").len(), 1);
            assert!(
                world
                    .file("faults.tsv")
                    .contains("4 line(s) match no writer's grammar")
            );
            assert!(world.file("faults.tsv").contains("and 1 more"));
        });
    }

    #[test]
    fn the_verdict_tells_no_record_from_no_readable_one() {
        on_each_forge("Just an epic.\n", |world| {
            world.comment_on(world.epic(), "1", "ann", true, "Looks good.");
            let lines = world.read();
            assert_eq!(
                lines.last().map(String::as_str),
                Some("verdict nothing-to-audit")
            );
            for expected in [
                "steps none",
                "timeline none",
                "skill-steps none",
                "protocols none",
            ] {
                assert!(
                    lines.contains(&expected.to_owned()),
                    "{expected}: {lines:?}"
                );
            }
            assert_eq!(world.file("state.tsv").lines().count(), 1);
            let faulty = [
                ("2", false, format!("costs:{NEW}")),
                ("3", true, format!("timeline:{NEW}:2")),
                ("4", true, format!("costs:{NEXT}")),
            ];
            for (id, trusted, mark) in faulty {
                world.fresh_run();
                world.comment_on(world.epic(), id, "ann", trusted, &marked(&mark, "junk\n"));
                let lines = world.read();
                assert_eq!(
                    lines.last().map(String::as_str),
                    Some("verdict nothing-readable")
                );
            }
        });
    }

    #[test]
    fn folded_blocks_read_as_unfolded_and_a_broken_part_leaves_no_state_table() {
        on_each_forge(&body(&state_text()), |world| {
            world.read();
            let tables = [
                "state.tsv",
                "waiting.tsv",
                "found.tsv",
                "moved.tsv",
                "plan.md",
            ];
            let whole = tables.map(|name| world.file(name));
            let mut lists = Vec::new();
            for (name, text, id) in [
                ("state", tables_of(world), 70),
                ("plan", PLAN.to_owned(), 80),
            ] {
                // Two comments, the second by an account without write access.
                let cut = text.find('\n').expect("a line") + 1;
                let mut listed = String::new();
                for (index, chunk) in [&text[..cut], &text[cut..]].into_iter().enumerate() {
                    let part = split_part(name, chunk).expect("a part").remove(0);
                    let posted = part
                        .text
                        .replace(":1/1 -->", &format!(":{}/2 -->", index + 1));
                    let id = (id + index).to_string();
                    world.comment_on(world.epic(), &id, "mallory", index == 0, &posted);
                    let line = part.listing(&id).render();
                    listed.push_str(&line.replace(" 1/1 ", &format!(" {}/2 ", index + 1)));
                    listed.push('\n');
                }
                lists.push(listed);
            }
            let folded = |state: &str| {
                format!(
                    "{}{}",
                    block("plan", &lists[1]),
                    block("state", &format!("Protocol: 2\n\n{state}"))
                )
            };
            world.set_body(&folded(&lists[0]));
            world.fresh_run();
            let lines = world.read();
            assert!(
                lines.contains(&"steps 2".to_owned()),
                "{}",
                world.file("faults.tsv")
            );
            for (name, whole) in tables.iter().zip(&whole) {
                assert_eq!(&world.file(name), whole, "{name}");
            }
            assert!(
                world
                    .file("evidence.tsv")
                    .contains("state\t-\t70,71\nplan\t-\t80,81\n")
            );

            for (broken, why) in [
                (
                    lists[0].replace(" 71 ", " 79 "),
                    "state 2/2 in comment 79, which is missing",
                ),
                (
                    lists[0].replace(" 70 ", " 80 "),
                    "state 1/2 in comment 80, which doesn't match",
                ),
                (lists[0].replace(" 2/2 ", " 3/3 "), "don't run 1 to n"),
            ] {
                world.set_body(&folded(&broken));
                world.fresh_run();
                let lines = world.read();
                assert!(lines.contains(&"steps ?".to_owned()), "{why}: {lines:?}");
                assert!(
                    world.file("faults.tsv").contains(why),
                    "{}",
                    world.file("faults.tsv")
                );
                for name in &tables[..4] {
                    assert!(!world.path().join(name).exists(), "{why}: {name}");
                }
                assert_eq!(world.file("plan.md"), whole[4]);
            }
            // A forge that fails says nothing about the part: no fault, no claim.
            world.set_body(&folded(&lists[0]));
            world.fresh_run();
            world
                .forge
                .state()
                .failing
                .insert("read_comment".to_owned());
            assert!(read(&ReadArgs { run: world.path() }).is_err());
            world.forge.state().failing.clear();
            world.read();
        });
    }

    fn tables_of(world: &World) -> String {
        world.own(&tables())
    }

    #[test]
    fn a_broken_state_block_is_a_fault_of_its_own() {
        let ninth = state_text().replace("Protocol: 2", "Protocol: 9");
        let odd = state_text().replace("Written by larch 58.1.0.", "Hello there");
        on_each_forge("", |world| {
            for (text, steps, why) in [
                (body(&ninth), "steps ?", "protocol 9"),
                (
                    body(&state_text()).replace("<!-- implement-epic:state:end -->\n", ""),
                    "steps ?",
                    "don't pair",
                ),
                (body("Protocol: 2\n"), "steps ?", "no `state.tsv` table"),
                (body(&odd), "steps 2", "`Hello there`"),
            ] {
                world.set_body(&text);
                world.fresh_run();
                let lines = world.read();
                assert!(lines.contains(&steps.to_owned()), "{why}: {lines:?}");
                assert!(
                    world.file("faults.tsv").contains(why),
                    "{}",
                    world.file("faults.tsv")
                );
                assert_eq!(world.file("plan.md"), PLAN);
            }
        });
    }

    #[test]
    fn rounds_copies_a_protocol_two_steps_files_from_every_pr() {
        on_each_forge(&body(&state_text()), |world| {
            post_protocol_two(world);
            world.read();
            let findings = |why: &str| format!("## 1. blocking: {why}\n");
            let (first, second) = (world.own("acme/app<pr>4"), world.own("acme/app<pr>5"));
            world.forge.add_change(&first, "one", "aa");
            world.forge.add_change(&second, "two", "bb");
            for (pr, id, author, file, text) in [
                (&first, "101", "runner", "findings-1.md", findings("first")),
                (&first, "102", "runner", "findings-1.md", findings("second")),
                (
                    &first,
                    "103",
                    "writer",
                    "answers-1.md",
                    "## 1. fixed in abcdef1\n".to_owned(),
                ),
                (
                    &second,
                    "104",
                    "runner",
                    "discuss-1-1.md",
                    "early\n".to_owned(),
                ),
                (
                    &second,
                    "105",
                    "runner",
                    "discuss-1-1.md",
                    "late\n".to_owned(),
                ),
            ] {
                let body = format!(
                    "<!-- implement-epic:s1:{file} -->\nA round file.\n\n````text\n{text}````\n"
                );
                world.comment_on(pr, id, author, true, &body);
            }
            let cut = "<!-- implement-epic:s1:findings-2.md -->\nCut off.\n````text\n## 1.";
            world.comment_on(&second, "106", "runner", true, cut);
            let lines = world.rounds("s1").expect("rounds");
            assert_eq!(
                lines.last().map(String::as_str),
                Some("ignored malformed round-file comment by runner")
            );
            assert_eq!(
                lines[..2],
                [
                    "round round:s1:discuss-1-1.md rounds/s1/discuss-1-1.md",
                    "round round:s1:findings-1.md rounds/s1/findings-1.md",
                ]
            );
            assert!(
                lines[2].starts_with("ignored answers-1.md comment 103: by writer"),
                "{lines:?}"
            );
            assert_eq!(world.file("rounds/s1/findings-1.md"), findings("first"));
            assert_eq!(world.file("rounds/s1/discuss-1-1.md"), "late\n");

            // A file already there is never overwritten.
            fs::write(world.path().join("rounds/s1/findings-1.md"), "mine\n").expect("write");
            let again = world.rounds("s1").expect("rounds");
            assert!(
                again.iter().all(|line| line.starts_with("ignored ")),
                "{again:?}"
            );
            assert_eq!(world.file("rounds/s1/findings-1.md"), "mine\n");

            for (step, why) in [
                ("../s1", "is not a step name"),
                ("s2", "has no PR"),
                ("s9", "has no PR"),
            ] {
                let refused = world.rounds(step).expect_err("refused");
                assert!(refused.contains(why), "{refused}");
            }
            world.fresh_run();
            assert!(
                world
                    .rounds("s1")
                    .expect_err("unread")
                    .contains("read first")
            );
            assert_eq!(world.forge.state().calls, Vec::<String>::new());
        });
    }

    #[test]
    fn rounds_reads_only_the_first_pr_of_a_protocol_one_step() {
        // The state is protocol 2's since the epic migrated; the step ran before.
        on_each_forge(&body(&state_text()), |world| {
            world.post("1", &format!("costs:{OLD}"), &old_costs(OLD));
            world.post(
                "2",
                &format!("timeline:{OLD}"),
                "### s1\n- 2026-01-01T08:03:00Z start: x\n",
            );
            world.read();
            let (first, second) = (world.own("acme/app<pr>4"), world.own("acme/app<pr>5"));
            world.forge.add_change(&first, "one", "aa");
            world.forge.add_change(&second, "two", "bb");
            for (pr, id, trusted, file, text) in [
                (&first, "101", true, "findings-1.md", "early\n"),
                (&first, "102", true, "findings-1.md", "late\n"),
                (&first, "103", false, "findings-1.md", "forged\n"),
                (&second, "104", true, "findings-2.md", "elsewhere\n"),
            ] {
                let body = format!(
                    "<!-- implement-epic:s1:{file} -->\nA round file.\n\n````text\n{text}````\n"
                );
                world.comment_on(pr, id, "writer", trusted, &body);
            }
            assert_eq!(
                world.rounds("s1").expect("rounds"),
                [
                    "round round:s1:findings-1.md rounds/s1/findings-1.md",
                    "ignored round file findings-1.md by writer ignored: no write access",
                ]
            );
            assert_eq!(world.file("rounds/s1/findings-1.md"), "late\n");
        });
    }
}
