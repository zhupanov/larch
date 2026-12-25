//! `audit-epic-run read` and `rounds` against the in-memory forge (#9216).
//!
//! The records are written out by hand, as each version of `/implement-epic`
//! writes them, so a reader and a writer that drift together still fail here.

#[cfg(test)]
pub(super) mod audit_epic_run_read_tests {
    mod agents;
    pub mod drivers;

    use super::super::{ReadArgs, RoundsArgs, read as read_with, rounds};
    use crate::implement_epic_commands::{
        Verb,
        binding::{set_test_forge, set_test_github, with_forge},
        bindings::set_test_env,
    };
    use larch_core::{
        audit_epic_run::{
            Destination, RUN_FILE, RunFacts,
            read::{Records, body::read_body, forge_part::ForgePart},
        },
        implement_epic::{
            blocks::parts::split_part,
            forge::{
                AccessTier, BranchCommit, Comment, FailureKind, ForgeKind, Resolution, RunForge,
            },
            parse_utc,
        },
    };
    use larch_test_support::FakeRunForge;
    use std::{
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
        sync::Arc,
    };

    /// `read` with every setting unset.
    fn read(args: &ReadArgs) -> Verb {
        read_with(args, |_| None)
    }

    const OLD: &str = "20260101T080000Z";
    const NEW: &str = "20260102T030405Z-9f3a";
    const NEXT: &str = "20260103T030405Z-00ab";

    const ROWS: &str = "key\titem\trole\trequests\tover_200k\tpeak\tinput\toutput\tcache_read\twrite_5m\twrite_1h\trewrites\tstarts\tnotices\tfirst\tlast\tcost\tdescription";
    const AGENTS: &str = "key\tagent\titem\trole\tmodel\trequests\tover_200k\tpeak\tinput\toutput\tcache_read\twrite_5m\twrite_1h\trewrites\trewritten\tstarts\tnotices\tfirst\tlast\tcost\tdescription\tto_150k\tto_200k\tto_250k\tpast_250k\topening\twritten_at\tfirst_id\tlast_id";
    const SESSION: &str = "session\tfirst\tlast\tskill\trequests\tover_200k\twritten_again\tdriver\tagents\ttotal\tsteps_finished\taverage_finished\tsteps_started\taverage_started\ttargets_counted\taverage_skills\tnote";

    /// One epic on one fake forge, and a run directory for it.
    pub struct World {
        pub forge: Arc<FakeRunForge>,
        pub kind: ForgeKind,
        run: tempfile::TempDir,
    }

    impl Drop for World {
        fn drop(&mut self) {
            set_test_forge(None);
            set_test_github(None);
            set_test_env(None);
        }
    }

    impl World {
        pub fn new(kind: ForgeKind, body: &str) -> Self {
            let forge = Arc::new(FakeRunForge::new(kind));
            let run = tempfile::tempdir().expect("run"); // lint-tempfile-dir: ok a disposable run directory per test
            let world = Self { forge, kind, run };
            world
                .forge
                .add_issue(world.epic(), "[EPIC] Ship", &world.own(body));
            for writer in ["runner", "writer", "ann"] {
                world.set_tier(writer, AccessTier::Write);
            }
            set_test_forge(Some(world.forge.clone() as Arc<dyn RunForge>));
            // No binding of this machine's own is found.
            let home = world.path().join("home").display().to_string();
            set_test_env(Some([("HOME".to_owned(), home)].into()));
            world.fresh_run();
            world
        }

        /// Give `login` an access tier on the project of the epic and its PRs.
        fn set_tier(&self, login: &str, tier: AccessTier) {
            self.forge
                .state()
                .tiers
                .entry("acme/app".to_owned())
                .or_default()
                .insert(login.to_owned(), tier);
            // The forge's answer must be about the comment's own account.
            self.forge
                .state()
                .login_holders
                .insert(login.to_owned(), format!("id-{login}"));
        }

        /// Take every comment off the epic.
        fn clear_comments(&self) {
            self.forge
                .state()
                .issues
                .get_mut(self.epic())
                .expect("epic")
                .comments
                .clear();
        }

        pub fn epic(&self) -> &'static str {
            match self.kind {
                ForgeKind::GitHub => "acme/app#1",
                ForgeKind::GitLab => "acme&1",
            }
        }

        /// `text` with `<pr>` as the forge's change separator, and
        /// `<pipelines>` as what stands before the id in a CI run's URL.
        pub fn own(&self, text: &str) -> String {
            let (separator, pipelines) = match self.kind {
                ForgeKind::GitHub => ("#", "/actions/runs/"),
                ForgeKind::GitLab => ("!", "/-/pipelines/"),
            };
            text.replace("<pr>", separator)
                .replace("<pipelines>", pipelines)
        }

        /// Give the audit an unread run directory.
        fn fresh_run(&self) {
            self.fresh_run_on("forge.test");
        }

        /// [`Self::fresh_run`] for an audit that started on `host`.
        fn fresh_run_on(&self, host: &str) {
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
                host: host.to_owned(),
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
                read: None,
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
                author_id: format!("id-{author}"),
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
        pub fn post(&self, id: &str, mark: &str, text: &str) {
            self.comment_on(self.epic(), id, "runner", true, &marked(mark, text));
        }

        pub fn read(&self) -> Vec<String> {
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

        pub fn path(&self) -> PathBuf {
            self.run.path().to_path_buf()
        }

        pub fn file(&self, name: &str) -> String {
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

    /// A round file's comment, as protocol 2 posts it.
    fn round_comment(step: &str, file: &str, text: &str) -> String {
        format!("<!-- implement-epic:{step}:{file} -->\nA round file.\n\n````text\n{text}````\n")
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
k1\tskill\t-\t-\t-\tdone\tacme/app<pr>6\t0123456789abcdef0123456789abcdef01234567\t-\t0\t0\t0\t0\t0\t-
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
            assert!(lines.contains(&"steps 2".to_owned()), "{lines:?}");
            assert_eq!(world.rows("found.tsv"), ["acme/app#7\ts1\ts1\t-\t-"]);
            assert!(world.rows("waiting.tsv").is_empty() && world.rows("moved.tsv").is_empty());
            // Version 58 recorded a skill step's commit, not its PR's state.
            assert!(
                world
                    .recorded("state.tsv", 1)
                    .contains(&"head=0123456789abcdef0123456789abcdef01234567".to_owned())
            );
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
            let pr = world.own("acme/app<pr>6");
            world.forge.add_change(&pr, "skill", "aa");
            world.comment_on(
                &pr,
                "61",
                "runner",
                true,
                &round_comment("k1", "log.md", "x\n"),
            );
            assert_eq!(
                world.rounds("k1").expect("rounds"),
                ["round round:k1:log.md rounds/k1/log.md"]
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

    /// GitHub calls an organization member with read access alone a member.
    #[test]
    fn a_member_who_cannot_write_is_ignored_and_an_unread_permission_refuses() {
        let world = World::new(ForgeKind::GitHub, &body(&state_text()));
        post_protocol_two(&world);
        world.read();
        let before = world.file("sessions.tsv");
        world.set_tier("reader", AccessTier::Read);
        for (id, author) in [("98", "reader"), ("99", "gone")] {
            let forged = marked(&format!("costs:{NEW}:2"), &old_costs(NEW));
            world.comment_on(world.epic(), id, author, true, &forged);
        }
        world.fresh_run();
        let lines = world.read();
        assert!(lines.contains(&"ignored 2".to_owned()), "{lines:?}");
        assert_eq!(
            world.rows("ignored.tsv"),
            ["98\treader\tcosts", "99\tgone\tcosts"]
        );
        assert_eq!(world.file("sessions.tsv"), before);
        assert_eq!(world.rows("accounts.tsv"), ["runner"]);

        // Protocol 2's round files, then protocol 1's.
        let pr = world.own("acme/app<pr>4");
        world.forge.add_change(&pr, "one", "aa");
        world
            .forge
            .add_change(&world.own("acme/app<pr>5"), "two", "bb");
        let forged = round_comment("s1", "findings-1.md", "## 1. blocking: forged\n");
        world.comment_on(&pr, "101", "reader", true, &forged);
        assert_eq!(
            world.rounds("s1").expect("rounds"),
            ["ignored findings-1.md comment 101: by reader, not the run's own account runner"]
        );
        fs::write(world.path().join("timeline.tsv"), "session\tlabel\n").expect("write");
        let old = world.own(OLD_STATE);
        fs::write(world.path().join("state.md"), old).expect("write");
        assert_eq!(
            world.rounds("s1").expect("rounds"),
            ["ignored round file findings-1.md by reader ignored: no write access"]
        );

        world
            .forge
            .state()
            .failing
            .insert("access_level".to_owned());
        assert!(world.rounds("s1").is_err());
        world.fresh_run();
        let refused = read(&ReadArgs { run: world.path() }).expect_err("refused");
        assert!(
            refused.contains("access to acme/app can't be read"),
            "{refused}"
        );
        assert!(!world.path().join("sessions").exists());
    }

    /// Only an answer that the account is unknown says that it can't write.
    #[test]
    fn an_unknown_author_is_ignored_and_a_rejected_permission_read_refuses() {
        let world = World::new(ForgeKind::GitHub, &body(&state_text()));
        let text = marked(&format!("timeline:{NEW}"), TIMELINE);
        // An author with no usable login is no writer, and is never asked for.
        for (id, author) in [("1", ""), ("2", "a/b"), ("3", "gone")] {
            world.comment_on(world.epic(), id, author, true, &text);
        }
        let failing = "access_level".to_owned();
        world.forge.state().failing.insert(failing);
        world
            .forge
            .script_refusal("access_level", FailureKind::NotFound, "returned 404");
        world.read();
        assert_eq!(
            world.rows("ignored.tsv"),
            ["1\t-\ttimeline", "2\ta/b\ttimeline", "3\tgone\ttimeline"]
        );
        assert_eq!(world.rows("accounts.tsv"), Vec::<String>::new());

        world.forge.state().failing.clear();
        world.fresh_run();
        for status in ["returned 405", "returned 422"] {
            world
                .forge
                .script_refusal("access_level", FailureKind::Rejected, status);
            let refused = read(&ReadArgs { run: world.path() }).expect_err("refused");
            assert!(
                refused.contains("gone's access to acme/app can't be read")
                    && refused.contains(status),
                "{refused}"
            );
            assert!(!world.path().join("sessions").exists());
        }
    }

    /// A login can change hands: its new holder's access is not the author's.
    #[test]
    fn a_login_that_changed_hands_refuses() {
        let world = World::new(ForgeKind::GitHub, &body(&state_text()));
        post_protocol_two(&world);
        let holder = "id-another".to_owned();
        let mut state = world.forge.state();
        state.login_holders.insert("runner".to_owned(), holder);
        drop(state);
        let refused = read(&ReadArgs { run: world.path() }).expect_err("refused");
        assert!(refused.contains("runner's access to acme/app"), "{refused}");
    }

    /// The hash is an overflow part's whole trust, and another step's round
    /// file is nobody's figure here, so neither author's permission is read.
    #[test]
    fn only_comments_that_count_have_their_authors_permission_read() {
        let world = World::new(ForgeKind::GitHub, "");
        let part = split_part("state", &tables_of(&world))
            .expect("a part")
            .remove(0);
        let listed = part.listing("70").render();
        world.set_body(&body(&format!("Protocol: 2\n\n{listed}\n")));
        world.comment_on(world.epic(), "70", "folder", true, &part.text);
        world.comment_on(world.epic(), "71", "stranger", true, &part.text);
        let failing = "access_level".to_owned();
        world.forge.state().failing.insert(failing);
        let lines = world.read();
        assert!(lines.contains(&"steps 2".to_owned()), "{lines:?}");
        assert!(lines.contains(&"faults 0".to_owned()), "{lines:?}");

        // Protocol 1's round files, whose authors `rounds` asks for.
        fs::write(world.path().join("state.md"), world.own(OLD_STATE)).expect("write");
        let pr = world.own("acme/app<pr>4");
        world.forge.add_change(&pr, "one", "aa");
        world.comment_on(&pr, "101", "folder", true, &part.text);
        let other = round_comment("k1", "log.md", "x\n");
        world.comment_on(&pr, "102", "stranger", true, &other);
        assert_eq!(world.rounds("s1").expect("rounds"), Vec::<String>::new());
        let own = round_comment("s1", "findings-1.md", "x\n");
        world.comment_on(&pr, "103", "stranger", true, &own);
        let refused = world.rounds("s1").expect_err("refused");
        assert!(
            refused.contains("stranger's access to acme/app"),
            "{refused}"
        );
    }

    #[test]
    fn a_checkout_of_another_host_is_refused_before_any_read() {
        on_each_forge(&body(&state_text()), |world| {
            world.read();
            let state = world.file("state.md");
            world.fresh_run_on("gitlab.elsewhere.test");
            fs::write(world.path().join("state.md"), state).expect("write");
            for name in ["sessions.tsv", "timeline.tsv", "accounts.tsv"] {
                fs::write(world.path().join(name), "x\n").expect("write");
            }
            for call in ["read_epic", "comments"] {
                world.forge.state().failing.insert(call.to_owned());
            }
            let refusals = [
                read(&ReadArgs { run: world.path() }).expect_err("read"),
                world.rounds("s1").expect_err("rounds"),
            ];
            for refused in refusals {
                assert!(
                    refused.contains("the audit started on gitlab.elsewhere.test"),
                    "{refused}"
                );
            }
        });
    }

    #[test]
    fn an_unfenced_comment_is_a_fault_and_gives_no_line() {
        on_each_forge(&body(&state_text()), |world| {
            let log = "### s1\n- 2026-01-02T03:06:00Z note: x\n";
            for (id, key, text) in [
                ("1", NEW, format!("any line\n{log}\n")),
                ("2", NEXT, format!("``text\n{log}``\n")),
            ] {
                let comment = format!("<!-- implement-epic:timeline:{key} -->\n{text}");
                world.comment_on(world.epic(), id, "runner", true, &comment);
            }
            let lines = world.read();
            assert_eq!(
                lines.last().map(String::as_str),
                Some("verdict nothing-readable")
            );
            assert_eq!(world.rows("timeline.tsv"), Vec::<String>::new());
            let faults = world.file("faults.tsv");
            for id in ["1", "2"] {
                assert!(
                    faults.contains(&format!("comment {id} has no closed fenced block")),
                    "{faults}"
                );
            }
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
            // The row with a bad figure still says whose cost is unknown.
            assert_eq!(
                world.recorded("agents.tsv", 1),
                [&format!("session={NEW}"), "item=s1", "role=own"]
            );
            assert_eq!(world.rows("agents.tsv").len(), 2);
            assert!(
                world
                    .file("faults.tsv")
                    .contains("4 line(s) match no writer's grammar")
            );
            assert!(world.file("faults.tsv").contains("and 1 more"));
        });
    }

    /// Without the role, a session agent's number would read as a step.
    #[test]
    fn a_bad_row_of_a_table_with_no_item_or_no_role_column_is_dropped() {
        on_each_forge(&body(&state_text()), |world| {
            for (header, bad) in [
                ("key\titem\tcost", "1\t1.x"),
                ("key\trole\tcost", "own\t1.x"),
            ] {
                world.fresh_run();
                world.clear_comments();
                let text = format!("table agents\n{header}\n{NEW}.1\t{bad}\n\nskill x\n");
                world.post("1", &format!("costs:{NEW}"), &text);
                world.read();
                assert_eq!(world.rows("agents.tsv"), Vec::<String>::new(), "{header}");
                let faults = world.file("faults.tsv");
                let quoted = format!("`{NEW}.1 {}`", bad.replace('\t', " "));
                assert!(faults.contains(&quoted), "{header}: {faults}");
            }
        });
    }

    #[test]
    fn a_costs_comment_with_a_broken_table_keeps_its_other_records() {
        let whole = costs(NEW, 1, LOOP_ROW);
        let tables = &whole[whole.find("table session").expect("a table")..];
        on_each_forge(&body(&state_text()), |world| {
            for (agents, why) in [
                ("", "no `table agents` part is there"),
                ("table agents\n\n", "`table agents` has no header"),
                (
                    "table agents\nsome\trow\n\n",
                    "`table agents`'s header `some row` names no `key` column",
                ),
                (
                    "table agents\nkey\titem\titem\nx\ty\tz\n\n",
                    "names a column twice, so its 1 row(s) can't be read",
                ),
                (
                    "table agents\nkey\titem\nbad line\n\n",
                    "were not counted: `bad line`",
                ),
            ] {
                world.fresh_run();
                world.clear_comments();
                world.post("1", &format!("costs:{NEW}"), &format!("{agents}{tables}"));
                let lines = world.read();
                // No timeline and no agent row: the other records alone.
                assert_eq!(
                    lines.last().map(String::as_str),
                    Some("verdict audit"),
                    "{why}"
                );
                assert!(lines.contains(&"agents 0".to_owned()), "{why}: {lines:?}");
                assert!(
                    lines.contains(&"checkpoints 2".to_owned()),
                    "{why}: {lines:?}"
                );
                assert_eq!(world.rows("drains.tsv").len(), 1, "{why}");
                let session = world.recorded("sessions.tsv", 0);
                for given in ["total=1.8500", "version=58.1.0"] {
                    assert!(session.contains(&given.to_owned()), "{why}: {session:?}");
                }
                let faults = world.file("faults.tsv");
                assert!(faults.contains(why), "{why}: {faults}");
            }
        });
    }

    #[test]
    fn a_costs_row_of_another_key_is_a_fault_and_gives_no_figure() {
        on_each_forge(&body(&state_text()), |world| {
            let costs = costs(NEW, 1, LOOP_ROW);
            let own = format!("{NEW}.1\t2026-01-02T03:05:00Z\t2026-01-02T04:00:00Z\t58.1.0");
            assert_eq!(costs.matches(&own).count(), 1);
            let point = format!("{NEW}.1\t2026-01-02T03:20:00Z");
            let drain = format!("{NEW}.1\t2026-01-02T03:55:00Z");
            let mut text = costs;
            for (row, key) in [(&own, "cli:junk"), (&point, NEXT), (&drain, NEW)] {
                let forged = row.replacen(&format!("{NEW}.1"), key, 1);
                let start = text.find(row.as_str()).expect("a row");
                let end = start + text[start..].find('\n').expect("a line") + 1;
                let line = text[start..end].replacen(row.as_str(), &forged, 1);
                text.insert_str(start, &line);
            }
            let text = text.replace("cli:s1:review:1:codex:1:ok", "cli:junk");
            world.post("1", &format!("costs:{NEW}"), &text);
            world.read();
            let session = world.recorded("sessions.tsv", 0);
            assert!(session.contains(&"total=1.8500".to_owned()), "{session:?}");
            assert_eq!(world.rows("agents.tsv").len(), 2);
            assert_eq!(world.rows("checkpoints.tsv").len(), 2);
            assert_eq!(world.rows("drains.tsv").len(), 1);
            let faults = world.file("faults.tsv");
            for quoted in [
                "4 line(s) match no writer's grammar",
                "`cli:junk - s1",
                "`cli:junk 2026-01-02T03:05:00Z",
                &format!("`{NEXT} 2026-01-02T03:20:00Z"),
            ] {
                assert!(faults.contains(quoted), "{quoted}: {faults}");
            }
        });
    }

    /// Every numbered row of a block has its session agent's number.
    #[test]
    fn a_costs_row_of_another_number_is_a_fault_and_gives_no_figure() {
        on_each_forge(&body(&state_text()), |world| {
            let mine = costs(NEW, 1, LOOP_ROW);
            world.post("1", &format!("costs:{NEW}"), &mine);
            world.read();
            let tables = [
                "sessions.tsv",
                "agents.tsv",
                "checkpoints.tsv",
                "drains.tsv",
            ];
            let whole = tables.map(|name| world.file(name));

            // A second row numbered 2 before each table's row numbered 1; the
            // session agent's own row stays the only one of its role.
            let forge_rows = |text: &str| -> String {
                let forged = |line: &str| {
                    line.replacen(&format!("{NEW}.1\t"), &format!("{NEW}.2\t"), 1)
                        .replace("\tsession\t", "\town\t")
                        .replace("1.7500", "9.7500")
                };
                text.split_inclusive('\n')
                    .map(|line| {
                        if line.starts_with(&format!("{NEW}.1\t")) {
                            forged(line) + line
                        } else {
                            line.to_owned()
                        }
                    })
                    .collect()
            };
            let text = forge_rows(&mine);
            // The agents table last: the number doesn't wait for its place.
            let at = text.find("table session").expect("a table");
            let last = format!("{}\n{}", &text[at..], &text[..at]);
            for text in [&text, &last] {
                world.clear_comments();
                world.post("1", &format!("costs:{NEW}"), text);
                world.fresh_run();
                world.read();
                for (name, whole) in tables.iter().zip(&whole) {
                    assert_eq!(&world.file(name), whole, "{name}");
                }
                let faults = world.file("faults.tsv");
                assert!(
                    faults.contains("5 line(s) match no writer's grammar"),
                    "{faults}"
                );
                assert!(faults.contains(&format!("`{NEW}.2 ")), "{faults}");
            }
        });
    }

    #[test]
    fn a_version_58_row_of_another_number_is_a_fault_and_gives_no_figure() {
        on_each_forge(&body(OLD_STATE), |world| {
            let mine = old_costs(OLD);
            let owner = mine
                .split_inclusive('\n')
                .find(|line| line.contains("\town\t"))
                .expect("an owner's row");
            let forged = owner.replacen(&format!("{OLD}.1\t"), &format!("{OLD}.2\t"), 1);
            let driver = format!("{ROWS}\n");
            let text = mine.replacen(&driver, &format!("{driver}{forged}"), 1);
            world.post("1", &format!("costs:{OLD}"), &text);
            world.read();
            let session = world.recorded("sessions.tsv", 0);
            assert!(session.contains(&"total=5.75".to_owned()), "{session:?}");
            assert_eq!(world.rows("agents.tsv").len(), 3);
            let faults = world.file("faults.tsv");
            assert!(faults.contains(&format!("`{OLD}.2 s1 own")), "{faults}");
        });
    }

    #[test]
    fn a_session_agents_bad_row_still_keeps_out_rows_of_another_number() {
        let old_owner = |cost: &str| {
            format!(
                "{OLD}.2\ts1\town\t30\t0\t90000\t1\t2\t3\t4\t5\t0\t1\t0\t2026-01-01T08:02:00Z\t2026-01-01T09:10:00Z\t{cost}\ts1 own\n"
            )
        };
        let new_owner = |cost: &str| {
            let figures = LOOP_ROW.replace("0.1000", cost);
            format!("{NEW}.2\tbbbb\ts1\town\t{figures}\ts1 own\t2\t0\t0\t0\t-\t-\treq_l1\treq_l2\n")
        };
        let old = old_costs(OLD).replace("\t3.10\t", "\t3.x\t");
        let new =
            costs(NEW, 1, LOOP_ROW).replacen("\t1.5000\tthe session", "\t1.x\tthe session", 1);
        on_each_forge(&body(&state_text()), |world| {
            for (old_cost, new_cost) in [("9.75", "9.7500"), ("9.x", "9.x")] {
                for (key, mine, header, foreign) in [
                    (OLD, &old, ROWS, old_owner(old_cost)),
                    (NEW, &new, AGENTS, new_owner(new_cost)),
                ] {
                    let read = |text: &str| {
                        world.fresh_run();
                        world.clear_comments();
                        world.post("1", &format!("costs:{key}"), text);
                        world.read();
                        (world.file("agents.tsv"), world.file("faults.tsv"))
                    };
                    let (alone, faults) = read(mine);
                    assert!(alone.contains("\t1\tsession\t-\t"), "{alone}");
                    assert!(!faults.contains(&format!("`{key}.2 ")), "{faults}");
                    // Before the session agent's own row.
                    let header = format!("{header}\n");
                    let text = mine.replacen(&header, &format!("{header}{foreign}"), 1);
                    let (agents, faults) = read(&text);
                    assert_eq!(agents, alone, "{new_cost}");
                    assert!(faults.contains(&format!("`{key}.2 ")), "{faults}");
                }
            }
        });
    }

    #[test]
    fn a_version_58_session_whose_agents_costs_are_unread_has_no_figure_for_them() {
        on_each_forge(&body(OLD_STATE), |world| {
            for unread in ["-", "2.x"] {
                world.fresh_run();
                world.clear_comments();
                let text = old_costs(OLD).replace("\t2.25\t", &format!("\t{unread}\t"));
                world.post("1", &format!("costs:{OLD}"), &text);
                let lines = world.read();
                assert!(lines.contains(&"agents 3".to_owned()), "{lines:?}");
                let session = world.recorded("sessions.tsv", 0);
                assert!(session.contains(&"driver=3.50".to_owned()), "{session:?}");
                assert!(
                    !session.iter().any(|cell| cell.starts_with("agents=")),
                    "{session:?}"
                );
                let faults = world.file("faults.tsv");
                assert!(faults.contains(&format!("`{OLD}.1 s1 own")), "{faults}");
            }
        });
    }

    #[test]
    fn a_broken_skill_step_table_is_a_fault_and_keeps_the_other() {
        let reports = TIMELINE.find("```reports.tsv").expect("reports");
        let handbacks = TIMELINE.find("```handbacks.tsv").expect("handbacks");
        on_each_forge(&body(&state_text()), |world| {
            for (text, steps, gathered, why) in [
                (
                    TIMELINE.trim_end().trim_end_matches('`').to_owned(),
                    1,
                    0,
                    "`reports.tsv` is never closed",
                ),
                (
                    TIMELINE.replacen("```\n", "", 1),
                    0,
                    1,
                    "`handbacks.tsv` is never closed",
                ),
                (
                    TIMELINE[..reports].to_owned(),
                    1,
                    0,
                    "its skill steps have no `reports.tsv`",
                ),
                (
                    TIMELINE[..handbacks].to_owned(),
                    0,
                    0,
                    "its skill steps have no `handbacks.tsv`",
                ),
                (
                    TIMELINE.replace("step\ttarget\treport\tfix\tfollow_ups\n", ""),
                    1,
                    0,
                    "names no `step` column, so its 0 row(s) can't be read",
                ),
                (
                    TIMELINE.replace(
                        "step\ttarget\treport\tfix\tfollow_ups\ns1\ta\tfixed it\tacme/app<pr>4\t-\n",
                        "",
                    ),
                    1,
                    0,
                    "`reports.tsv` has no header",
                ),
            ] {
                world.fresh_run();
                world.clear_comments();
                world.post("1", &format!("timeline:{NEW}"), &text);
                let lines = world.read();
                assert!(lines.contains(&format!("skill-steps {steps}")), "{why}: {lines:?}");
                assert_eq!(world.rows("skill-reports.tsv").len(), gathered, "{why}");
                assert_eq!(world.rows("timeline.tsv").len(), 3, "{why}");
                let faults = world.file("faults.tsv");
                assert!(faults.contains(why), "{why}: {faults}");
            }
            // Beside a bad line alone, the tables still make it readable.
            let section = TIMELINE.find("### skill steps").expect("a section");
            world.fresh_run();
            world.clear_comments();
            let text = format!("### s1\nnot a line\n{}", &TIMELINE[section..]);
            world.post("1", &format!("timeline:{NEW}"), &text);
            let lines = world.read();
            assert_eq!(world.rows("timeline.tsv"), Vec::<String>::new());
            assert_eq!(lines.last().map(String::as_str), Some("verdict audit"));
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

    /// The marker, the id and the listed hash all hold: only the text changed.
    #[test]
    fn a_part_whose_text_changed_leaves_no_state_table() {
        on_each_forge("", |world| {
            let part = split_part("state", &tables_of(world))
                .expect("a part")
                .remove(0);
            let listed = part.listing("70").render();
            world.set_body(&body(&format!("Protocol: 2\n\n{listed}\n")));
            let edited = part.text.replace("needs a release", "needs a rewrite");
            assert_ne!(edited, part.text);
            for (text, steps) in [(&part.text, "steps 2"), (&edited, "steps ?")] {
                world.clear_comments();
                world.comment_on(world.epic(), "70", "runner", true, text);
                world.fresh_run();
                let lines = world.read();
                assert!(lines.contains(&steps.to_owned()), "{steps}: {lines:?}");
                let whole = steps == "steps 2";
                assert_eq!(world.path().join("state.tsv").exists(), whole);
                assert_eq!(
                    world
                        .file("faults.tsv")
                        .contains("state 1/1 in comment 70, which doesn't match its hash"),
                    !whole
                );
            }
        });
    }

    fn tables_of(world: &World) -> String {
        world.own(&tables())
    }

    #[test]
    fn a_broken_state_block_is_a_fault_of_its_own() {
        let ninth = state_text().replace("Protocol: 2", "Protocol: 9");
        let first = state_text().replace("Protocol: 2", "Protocol: 1");
        let both = state_text().replace("Protocol: 2\n", "Protocol: 2\nProtocol: 9\n");
        let late = state_text()
            .replace("Protocol: 2\n", "")
            .replace("58.1.0.\n", "58.1.0.\nProtocol: 2\n");
        let odd = state_text().replace("Written by larch 58.1.0.", "Hello there");
        on_each_forge("", |world| {
            for (text, steps, why) in [
                (body(&ninth), "steps ?", "protocol 9"),
                (body(&first), "steps ?", "protocol 1"),
                (body(&both), "steps ?", "protocol 9"),
                (body(&late), "steps 2", "session\tblock"),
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
                let tables = ["state.tsv", "waiting.tsv", "found.tsv", "moved.tsv"];
                for name in tables {
                    let there = world.path().join(name).exists();
                    assert_eq!(there, steps == "steps 2", "{why}: {name}");
                }
            }
        });
    }

    #[test]
    fn a_part_number_no_writer_gives_makes_nobody_an_account() {
        on_each_forge(&body(&state_text()), |world| {
            let pr = world.own("acme/app<pr>4");
            world.forge.add_change(&pr, "one", "aa");
            world
                .forge
                .add_change(&world.own("acme/app<pr>5"), "two", "bb");
            let findings = round_comment("s1", "findings-1.md", "## 1. blocking: x\n");
            world.comment_on(&pr, "101", "writer", true, &findings);
            // The writer's only session comment, whole but for its number.
            for part in ["0", "1", "02"] {
                world.clear_comments();
                post_protocol_two(world);
                let odd = marked(&format!("anomalies:{NEXT}:{part}"), ANOMALIES);
                world.comment_on(world.epic(), "99", "writer", true, &odd);
                world.fresh_run();
                world.read();
                assert_eq!(world.rows("accounts.tsv"), ["runner"], "{part}");
                let faults = world.file("faults.tsv");
                assert!(
                    faults.contains("comment 99 gives part ")
                        && faults.contains("in a form no writer uses"),
                    "{part}: {faults}"
                );
                assert_eq!(
                    world.rounds("s1").expect("rounds"),
                    [
                        "ignored findings-1.md comment 101: by writer, not the run's own account runner"
                    ],
                    "{part}"
                );
            }
        });
    }

    #[test]
    fn rounds_copies_a_protocol_two_steps_files_from_every_pr() {
        on_each_forge(&body(&state_text()), |world| {
            post_protocol_two(world);
            // A marker that names no session makes nobody a session's author.
            let nonsense = marked("costs:nonsense", "x\n");
            world.comment_on(world.epic(), "97", "writer", true, &nonsense);
            let unfenced = format!("<!-- implement-epic:costs:{NEW}:2 -->\nx\n");
            world.comment_on(world.epic(), "98", "writer", true, &unfenced);
            world.read();
            assert_eq!(world.rows("accounts.tsv"), ["runner"]);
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
                    "## 1. early\n".to_owned(),
                ),
                (
                    &second,
                    "105",
                    "runner",
                    "discuss-1-1.md",
                    "## 1. late\n".to_owned(),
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
            assert_eq!(world.file("rounds/s1/discuss-1-1.md"), "## 1. late\n");

            // A file already there is never overwritten.
            fs::write(world.path().join("rounds/s1/findings-1.md"), "mine\n").expect("write");
            let again = world.rounds("s1").expect("rounds");
            assert_eq!(
                again,
                [
                    "ignored answers-1.md comment 103: by writer, not the run's own account runner",
                    "ignored discuss-1-1.md comment 104: a later post of the file counts",
                    "ignored findings-1.md comment 102: an earlier comment of the name counts",
                    "ignored malformed round-file comment by runner",
                    "ignored discuss-1-1.md comment 105: the run directory has the file already",
                    "ignored findings-1.md comment 101: the run directory has the file already",
                ]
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
                let author = if trusted { "writer" } else { "mallory" };
                world.comment_on(pr, id, author, trusted, &body);
            }
            assert_eq!(
                world.rounds("s1").expect("rounds"),
                [
                    "round round:s1:findings-1.md rounds/s1/findings-1.md",
                    "ignored round file findings-1.md by mallory ignored: no write access",
                    "ignored findings-1.md comment 101: a later comment of the name counts",
                ]
            );
            assert_eq!(world.file("rounds/s1/findings-1.md"), "late\n");
            assert_eq!(
                world.rounds("s1").expect("rounds"),
                [
                    "ignored round file findings-1.md by mallory ignored: no write access",
                    "ignored findings-1.md comment 101: a later comment of the name counts",
                    "ignored findings-1.md comment 102: the run directory has the file already",
                ]
            );
        });
    }

    #[test]
    fn concurrent_calls_of_rounds_publish_a_file_once() {
        let world = World::new(ForgeKind::GitHub, &body(&state_text()));
        post_protocol_two(&world);
        world.read();
        let pr = world.own("acme/app<pr>4");
        world.forge.add_change(&pr, "one", "aa");
        world
            .forge
            .add_change(&world.own("acme/app<pr>5"), "two", "bb");
        let text = "## 1. blocking: x\n".to_owned() + &"text\n".repeat(20_000);
        world.comment_on(
            &pr,
            "101",
            "runner",
            true,
            &round_comment("s1", "findings-1.md", &text),
        );
        let calls = 8;
        let start = std::sync::Barrier::new(calls);
        let (forge, run) = (&world.forge, world.path());
        let lines: Vec<String> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..calls)
                .map(|_| {
                    scope.spawn(|| {
                        set_test_forge(Some(forge.clone() as Arc<dyn RunForge>));
                        start.wait();
                        let args = RoundsArgs {
                            run: run.clone(),
                            step: "s1".to_owned(),
                        };
                        rounds(&args).expect("rounds").lines
                    })
                })
                .collect();
            threads
                .into_iter()
                .flat_map(|thread| thread.join().expect("a call"))
                .collect()
        });
        let made = lines.iter().filter(|line| line.starts_with("round "));
        assert_eq!(made.count(), 1, "{lines:?}");
        let kept = lines
            .iter()
            .filter(|line| line.ends_with("comment 101: the run directory has the file already"));
        assert_eq!(kept.count(), calls - 1, "{lines:?}");
        assert_eq!(world.file("rounds/s1/findings-1.md"), text);
        let left = fs::read_dir(run.join("rounds/s1")).expect("the directory");
        assert_eq!(left.count(), 1, "no file is left beside it");

        // A directory that can't be made is a refusal, never an empty listing.
        fs::remove_dir_all(run.join("rounds")).expect("remove");
        fs::write(run.join("rounds"), "a file\n").expect("write");
        assert!(world.rounds("s1").is_err());
    }

    /// The time of a clock reading on 2026-01-02, in Unix seconds.
    fn at(clock: &str) -> i64 {
        parse_utc(&format!("2026-01-02T{clock}Z")).expect("time")
    }

    /// Add `issue`, closed as `resolution` at noon.
    pub fn closed_issue(world: &World, issue: &str, resolution: Option<Resolution>) {
        world.forge.add_issue(issue, "Found", "");
        if let Some(item) = world.forge.state().issues.get_mut(issue) {
            item.open = false;
            item.resolution = resolution;
            item.closed_at = Some(at("12:00:00"));
        }
    }

    pub fn commit(sha: &str, clock: &str, parents: &[&str]) -> BranchCommit {
        BranchCommit {
            sha: sha.to_owned(),
            time: at(clock),
            parents: parents.iter().map(|&parent| parent.to_owned()).collect(),
            message: String::new(),
        }
    }

    /// A timeline whose `s1` merged at each clock reading.
    fn merges(world: &World, lines: &[(&str, &str)]) {
        let mut text = "### s1\n".to_owned();
        for (clock, merged) in lines {
            writeln!(text, "- 2026-01-02T{clock}Z merged: {}", world.own(merged)).expect("write");
        }
        world.post("12", &format!("timeline:{NEW}"), &text);
    }

    #[test]
    fn an_anomalys_issue_reads_open_closed_or_unknown() {
        on_each_forge(&body(&state_text()), |world| {
            world.forge.add_issue("acme/bugs#1", "Found", "");
            closed_issue(world, "acme/bugs#2", Some(Resolution::Completed));
            let filed = [
                "acme/bugs#1",
                "acme/bugs#2",
                "https://gitlab.other.com/acme/bugs/-/issues/2",
                "acme/bugs#3",
                "- no bug",
                "later",
            ];
            let mut text = String::new();
            for (n, filed) in filed.iter().enumerate() {
                write!(
                    text,
                    "A{}. x\nWhere: run\nInstead: y\nFiled as: {filed}\n",
                    n + 1
                )
                .expect("write");
            }
            world.post("13", &format!("anomalies:{NEW}"), &text);
            world.read();
            let states: Vec<String> = world
                .rows("anomalies.tsv")
                .iter()
                .map(|row| row.split('\t').nth(6).expect("state").to_owned())
                .collect();
            assert_eq!(states, ["opened", "closed", "unknown", "unknown", "-", "-"]);
            assert_eq!(world.forge.state().calls, Vec::<String>::new());
        });
    }

    #[test]
    fn found_issues_are_follow_ups_of_skill_steps_or_bugs_with_how_they_closed() {
        let state = state_text()
            .replace("s1\tissue\tacme/app#2", "s1\tskill\t-")
            .replace(
                "acme/app#7\ts1\tnone\t2026-01-02\tno: child limit\n",
                "acme/app#7\ts1\tnone\t-\t-\nacme/app#8\ts1\tnone\t-\t-\nacme/old#1\ts2\tnone\t-\t-\nacme/new#1\ts2\tnone\t-\t-\nacme/app#9\ts2\tnone\t-\t-\nacme/app#10\ts1\tnone\t-\t-\n",
            );
        on_each_forge(&body(&state), |world| {
            world.forge.add_issue("acme/app#7", "Found", "");
            closed_issue(world, "acme/app#8", Some(Resolution::Completed));
            closed_issue(world, "acme/old#1", Some(Resolution::NotPlanned));
            closed_issue(world, "acme/new#1", None);
            for (project, archived) in [("acme/app", false), ("acme/old", true)] {
                world
                    .forge
                    .state()
                    .archived
                    .insert(project.to_owned(), archived);
            }
            world.post("12", &format!("timeline:{NEW}"), TIMELINE);
            let lines = world.read();
            assert_eq!(
                world.rows("followups.tsv"),
                [
                    "acme/app#7\ts1\tbug\topened\t-\t-\tno",
                    "acme/app#8\ts1\t-\tclosed\tdone\t2026-01-02\tno",
                    "acme/app#10\ts1\t-\tunknown\t-\t-\t?",
                ]
            );
            assert_eq!(
                world.rows("bugs.tsv"),
                [
                    "acme/old#1\ts2\t-\tclosed\tnot-planned\t2026-01-02\tyes",
                    "acme/new#1\ts2\t-\tclosed\t-\t2026-01-02\t?",
                    "acme/app#9\ts2\t-\tunknown\t-\t-\t?",
                ]
            );
            for line in ["merges none", "followups 3", "bugs 3", "asked 9"] {
                assert!(lines.contains(&line.to_owned()), "{line}: {lines:?}");
            }
        });
    }

    #[test]
    fn merges_mark_the_runs_own_first_parent_commits() {
        let full = "abcdef1234567890abcdef1234567890abcdef12";
        on_each_forge(&body(&state_text()), |world| {
            merges(
                world,
                &[
                    ("09:00:00", &format!("acme/app<pr>4 {}", &full[..9])),
                    ("10:00:00", "acme/quiet<pr>1 1111111"),
                    ("11:00:00", "acme/gone<pr>1 2222222"),
                    (
                        "12:00:00",
                        "acme/app<pr>5 3333333333333333333333333333333333333333",
                    ),
                    ("12:30:00", "acme/empty<pr>1 4444444"),
                ],
            );
            for project in ["acme/app", "acme/quiet", "acme/empty"] {
                world.forge.add_project(project);
            }
            let three = "3".repeat(40);
            // `side` is a merged branch's own commit inside the span.
            let mut history = vec![
                commit("late", "13:00:00", &[&three]),
                commit(&three, "12:00:00", &["other", "side"]),
                commit("side", "11:30:00", &["old"]),
                commit("other", "10:00:00", &[full]),
                commit(full, "09:00:00", &["old"]),
                commit("old", "08:00:00", &[]),
            ];
            let mut state = world.forge.state();
            state
                .branch_commits
                .insert("acme/empty:main".to_owned(), Vec::new());
            state.branch_commits.insert(
                "acme/quiet:main".to_owned(),
                vec![commit("q", "08:00:00", &[])],
            );
            state
                .branch_commits
                .insert("acme/app:main".to_owned(), std::mem::take(&mut history));
            drop(state);
            let lines = world.read();
            assert_eq!(
                world.rows("merges.tsv"),
                [
                    format!("acme/app\tmain\t{full}\t2026-01-02T09:00:00Z\tyes"),
                    "acme/app\tmain\tother\t2026-01-02T10:00:00Z\tno".to_owned(),
                    format!("acme/app\tmain\t{three}\t2026-01-02T12:00:00Z\tyes"),
                    "acme/quiet\tmain\t-\t-\t-".to_owned(),
                    "acme/gone\t?\t?\t?\t?".to_owned(),
                    "acme/empty\tmain\t-\t-\t-".to_owned(),
                ]
            );
            assert!(lines.contains(&"merges 4".to_owned()), "{lines:?}");
            assert_eq!(
                world.forge.state().first_parent_reads[0],
                format!("acme/app main {} {} 20", at("09:00:00"), at("12:00:00"))
            );
            assert_eq!(world.forge.state().calls, Vec::<String>::new());
        });
    }

    #[test]
    fn a_walk_past_the_page_limit_loses_that_repository_alone() {
        let world = World::new(ForgeKind::GitHub, &body(&state_text()));
        merges(
            &world,
            &[
                ("09:00:00", "acme/busy#1 1111111"),
                ("09:00:00", "acme/app#4 aaaaaaa"),
            ],
        );
        world.forge.add_project("acme/busy");
        world.forge.add_project("acme/app");
        let busy = (0..150)
            .map(|n| commit(&format!("b{n}"), "10:00:00", &[&format!("b{}", n + 1)]))
            .collect();
        world.forge.state().branch_commits.extend([
            ("acme/busy:main".to_owned(), busy),
            (
                "acme/app:main".to_owned(),
                vec![commit("aaaaaaa1", "09:00:00", &[])],
            ),
        ]);
        let args = ReadArgs { run: world.path() };
        let pages = |value: &'static str| {
            move |name: &str| {
                (name == "LARCH_AUDIT_EPIC_RUN_COMMIT_PAGES").then(|| value.to_owned())
            }
        };
        let refused = read_with(&args, pages("0")).expect_err("a malformed limit");
        assert!(
            refused.contains("LARCH_AUDIT_EPIC_RUN_COMMIT_PAGES"),
            "{refused}"
        );
        read_with(&args, pages("1")).expect("read");
        assert_eq!(
            world.rows("merges.tsv"),
            [
                "acme/busy\t?\t?\t?\t?",
                "acme/app\tmain\taaaaaaa1\t2026-01-02T09:00:00Z\tyes",
            ]
        );
    }

    #[test]
    fn no_state_block_and_no_merge_ask_the_forge_nothing() {
        on_each_forge("The epic.\n", |world| {
            world.post(
                "22",
                &format!("timeline:{NEW}"),
                "### s2\n- 2026-01-02T03:06:00Z start: s2 own\n",
            );
            let lines = world.read();
            for line in ["merges none", "followups none", "bugs none", "asked 0"] {
                assert!(lines.contains(&line.to_owned()), "{line}: {lines:?}");
            }
            for name in ["merges.tsv", "followups.tsv", "bugs.tsv"] {
                assert_eq!(world.file(name).lines().count(), 1, "{name}");
            }
            assert_eq!(world.forge.state().first_parent_reads, Vec::<String>::new());
        });
    }

    #[test]
    fn a_failed_read_is_asked_again_and_an_outage_ends_as_unknown() {
        for (failures, cells) in [(4, "-\topened\t-\t-\t?"), (5, "-\tunknown\t-\t-\t?")] {
            let world = World::new(ForgeKind::GitHub, &body(&state_text()));
            world.forge.add_issue("acme/app#7", "Found", "");
            world
                .forge
                .state()
                .fail_times
                .insert("issue_closure".to_owned(), failures);
            world.read();
            assert_eq!(world.rows("bugs.tsv"), [format!("acme/app#7\ts1\t{cells}")]);
        }
    }

    #[test]
    fn an_outage_ends_the_pauses_until_the_forge_answers_again() {
        // Ask about four found issues whose closure reads fail `failures`
        // times: each one's state and archive, and the seconds paused.
        let ask = |failures: u32| {
            let state = state_text().replace(
                "acme/app#7\ts1\tnone\t2026-01-02\tno: child limit\n",
                "acme/a#1\ts1\tnone\t-\t-\nacme/b#1\ts1\tnone\t-\t-\nacme/c#1\ts1\tnone\t-\t-\nacme/d#1\ts1\tnone\t-\t-\n",
            );
            let world = World::new(ForgeKind::GitHub, &body(&state));
            for project in ["acme/a", "acme/b", "acme/c", "acme/d"] {
                world.forge.add_issue(&format!("{project}#1"), "Found", "");
                world
                    .forge
                    .state()
                    .archived
                    .insert(project.to_owned(), false);
            }
            let mut fake = world.forge.state();
            fake.fail_times.insert("issue_closure".to_owned(), failures);
            fake.fail_times.insert("repo_archived".to_owned(), 1);
            drop(fake);
            let paused = with_forge(world.epic(), async |forge, pace| {
                let view = forge.read_epic(world.epic()).await.expect("epic");
                let read = read_body(forge, world.epic(), &view.body).await?;
                let records = Records::read(read, &[]);
                let start = pace.now();
                let part = ForgePart::ask(forge, "github.com", &records, 20, async |seconds| {
                    pace.sleep(seconds).await;
                })
                .await;
                Ok((pace.now() - start, part.tables()[1].1.clone()))
            })
            .expect("ask");
            let cells: Vec<String> = paused
                .1
                .lines()
                .skip(1)
                .map(|row| {
                    let cells: Vec<&str> = row.split('\t').collect();
                    format!("{} {}", cells[3], cells[6])
                })
                .collect();
            (paused.0, cells)
        };
        let gone = "unknown ?";
        assert_eq!(
            ask(1000),
            (300, vec![gone.to_owned(); 4]),
            "an unbroken outage"
        );
        // The third issue's reads spend the last pause. The fourth's closure is
        // answered, so its archive read, which fails once, is asked again.
        assert_eq!(
            ask(13),
            (
                330,
                [gone, gone, gone, "opened no"].map(str::to_owned).to_vec()
            ),
            "answered after an outage"
        );
    }

    pub const LARCH: &str = "zhupanov/larch";
    pub const SKILL: &str = "skills/implement-epic/SKILL.md";

    /// A GitHub of larch's own, beside the epic's forge, whose default branch
    /// has `commits`, newest first: each its SHA, clock, message and files.
    /// Each one's parent is the next.
    pub fn upstream(project: &str, commits: &[(&str, &str, &str, &[&str])]) -> Arc<FakeRunForge> {
        let forge = Arc::new(FakeRunForge::new(ForgeKind::GitHub));
        forge.add_project(project);
        let history = commits
            .iter()
            .enumerate()
            .map(|(n, (sha, clock, message, _))| {
                let parents: Vec<&str> = commits.get(n + 1).iter().map(|next| next.0).collect();
                BranchCommit {
                    message: (*message).to_owned(),
                    ..commit(sha, clock, &parents)
                }
            })
            .collect();
        let mut state = forge.state();
        state
            .branch_commits
            .insert(format!("{project}:main"), history);
        for (sha, _, _, files) in commits {
            let files = files.iter().map(|&file| file.to_owned()).collect();
            state.commit_files.insert(format!("{project}@{sha}"), files);
        }
        drop(state);
        set_test_github(Some(forge.clone() as Arc<dyn RunForge>));
        forge
    }

    /// The costs comment of `key` for a session that ran `source`.
    fn costs_of(key: &str, source: &str) -> String {
        costs(key, 1, LOOP_ROW).replace(&"b2".repeat(20), source)
    }

    /// `text` as the anomalies comment of `key`, one entry per issue.
    fn anomalies(world: &World, id: &str, key: &str, filed: &[(u32, &str)]) {
        let mut text = String::new();
        for (n, filed) in filed {
            writeln!(text, "A{n}. x\nWhere: run\nInstead: y\nFiled as: {filed}").expect("write");
        }
        world.post(id, &format!("anomalies:{key}"), &text);
    }

    /// Two sessions of 2026-01-02, whose clock `commit` reads too.
    const EARLY: &str = "20260102T080000Z-4c2e";
    const LATE: &str = "20260102T120000Z-00ab";

    #[test]
    fn each_session_is_set_beside_the_skills_history() {
        on_each_forge(&body(&state_text()), |world| {
            let (one, two) = ("1".repeat(40), "2".repeat(40));
            let github = upstream(
                LARCH,
                &[
                    ("late", "12:30:00", "Late (#9)", &[SKILL]),
                    ("noon", "12:00:00", "Noon", &["README.md"]),
                    (
                        "merge",
                        "09:00:00",
                        "Merge pull request #7 from acme/x\n\nThe PR's\ttitle",
                        &[
                            "README.md",
                            "crates/larch-cli/src/implement_epic_commands.rs",
                        ],
                    ),
                    (&two, "07:30:00", "Two", &["docs/implement-epic.md"]),
                    (&one, "07:00:00", "One", &[SKILL]),
                ],
            );
            world.post("11", &format!("costs:{EARLY}"), &costs_of(EARLY, &one));
            world.post("21", &format!("costs:{LATE}"), &costs_of(LATE, &two));
            let lines = world.read();
            let a1 = "a1".repeat(20);
            assert_eq!(
                world.rows("skills.tsv"),
                [
                    format!(
                        "{EARLY}\t58.1.0\t{a1}\t{one}\t2026-01-02T07:00:00Z\t{two}\t2026-01-02T07:30:00Z"
                    ),
                    format!(
                        "{LATE}\t58.1.0\t{a1}\t{two}\t2026-01-02T07:30:00Z\tnoon\t2026-01-02T12:00:00Z"
                    ),
                ]
            );
            // The baseline is the first session's source commit, which is not
            // after itself; `noon` touches no path of the skill.
            assert_eq!(
                world.rows("skill-commits.tsv"),
                [
                    format!("{two}\t2026-01-02T07:30:00Z\tTwo\t-\t-\t-\t-"),
                    "merge\t2026-01-02T09:00:00Z\tThe PR's title\t-\t#7\t-\t-".to_owned(),
                    "late\t2026-01-02T12:30:00Z\tLate (#9)\t-\t#9\t-\t-".to_owned(),
                ]
            );
            assert_eq!(
                world.rows("skill-issues.tsv"),
                ["#7\tunknown", "#9\tunknown"]
            );
            assert_eq!(world.file("skill-marks.tsv").lines().count(), 1);
            let last = lines.iter().position(|line| line.starts_with("asked "));
            assert_eq!(lines[last.expect("asked") + 1], "skills 3", "{lines:?}");
            assert_eq!(world.forge.state().calls, Vec::<String>::new());
            assert_eq!(github.state().calls, Vec::<String>::new());
            // The walk starts at the head that was read, not at the branch.
            let walks = github.state().first_parent_reads.clone();
            assert_eq!(walks.len(), 1, "{walks:?}");
            assert!(walks[0].starts_with("zhupanov/larch late "), "{walks:?}");
        });
    }

    #[test]
    fn a_version_58_session_is_baselined_by_its_start() {
        let world = World::new(ForgeKind::GitHub, &body(&state_text()));
        let source = "2".repeat(40);
        upstream(
            LARCH,
            &[
                (&source, "10:00:00", "Two", &[SKILL]),
                ("mid", "08:30:00", "Mid", &[SKILL]),
                ("old", "07:00:00", "Old", &[SKILL]),
                ("older", "06:00:00", "Older", &[SKILL]),
            ],
        );
        let old = &EARLY[..16];
        world.post("11", &format!("timeline:{old}"), "### s1\n");
        world.post("21", &format!("costs:{LATE}"), &costs_of(LATE, &source));
        world.read();
        let rows = world.rows("skills.tsv");
        assert_eq!(
            rows[0],
            format!("{old}\t-\t-\t-\t-\told\t2026-01-02T07:00:00Z")
        );
        assert!(rows[1].ends_with(&format!("\t{source}\t2026-01-02T10:00:00Z")));
        let commits = world.rows("skill-commits.tsv");
        assert_eq!(commits.len(), 2, "{commits:?}");
        assert!(commits[0].starts_with("mid\t"), "{commits:?}");
    }

    #[test]
    fn a_session_after_every_commit_ran_the_branchs_head() {
        let world = World::new(ForgeKind::GitHub, &body(&state_text()));
        let github = upstream(LARCH, &[("head", "07:00:00", "Head", &[SKILL])]);
        // Upstream doesn't have the source commit of a local build.
        world.post(
            "11",
            &format!("costs:{EARLY}"),
            &costs_of(EARLY, &"9".repeat(40)),
        );
        let lines = world.read();
        assert!(
            world.rows("skills.tsv")[0].ends_with("\t?\thead\t2026-01-02T07:00:00Z"),
            "{:?}",
            world.rows("skills.tsv")
        );
        assert_eq!(world.file("skill-commits.tsv").lines().count(), 1);
        assert!(lines.contains(&"skills 0".to_owned()), "{lines:?}");
        let walks = github.state().first_parent_reads.clone();
        assert!(walks[0].starts_with("zhupanov/larch head "), "{walks:?}");
    }

    /// The epic's reference, its URL, and the URL of another host's epic.
    pub const fn epic_names(kind: ForgeKind) -> (&'static str, &'static str, &'static str) {
        match kind {
            ForgeKind::GitHub => (
                "acme/app#1",
                "https://github.com/acme/app/issues/1",
                "https://github.example.com/acme/app/issues/1",
            ),
            ForgeKind::GitLab => (
                "acme&1",
                "https://forge.test/groups/acme/-/epics/1",
                "https://other.test/groups/acme/-/epics/1",
            ),
        }
    }

    #[test]
    fn commits_are_marked_by_the_anomalies_and_the_epic_they_name() {
        on_each_forge(&body(&state_text()), |world| {
            let (epic, url, other) = epic_names(world.kind);
            let named = format!("For {url}");
            let foreign = format!("For {other}");
            let github = upstream(
                LARCH,
                &[
                    ("c7", "09:07:00", "Closes #43", &[SKILL]),
                    ("c6", "09:06:00", "About #42 and acme/widgets#40", &[SKILL]),
                    ("c5", "09:05:00", &foreign, &[SKILL]),
                    ("c4", "09:04:00", &named, &[SKILL]),
                    ("c3", "09:03:00", "Fix #41", &[SKILL]),
                    ("c2", "09:02:00", "Fixes ACME/widgets#40, #41", &[SKILL]),
                    ("c1", "07:00:00", "Before", &[SKILL]),
                ],
            );
            github.add_issue("zhupanov/larch#41", "Bug", "Fixes acme/widgets#40");
            github.add_issue("zhupanov/larch#42", "Found by a run", &format!("In {url}."));
            github.add_issue("zhupanov/larch#43", "Other", "Unrelated");
            github.add_issue("acme/widgets#40", "The wait", "Hung");
            let widget = "https://github.com/acme/widgets/issues/40";
            anomalies(world, "13", EARLY, &[(1, "- no bug"), (31, widget)]);
            anomalies(world, "23", LATE, &[(2, widget)]);
            world.read();
            let both = format!("{EARLY} A31, {LATE} A2");
            let row = |sha: &str, minute: u32, rest: &str| {
                format!("{sha}\t2026-01-02T09:0{minute}:00Z\t{rest}")
            };
            assert_eq!(
                world.rows("skill-commits.tsv"),
                [
                    row(
                        "c2",
                        2,
                        &format!(
                            "Fixes ACME/widgets#40, #41\tACME/widgets#40,#41\t-\texplicit fix\tacme/widgets#40: {both}; acme/widgets#40 by #41: {both}"
                        )
                    ),
                    row(
                        "c3",
                        3,
                        &format!("Fix #41\t#41\t-\texplicit fix\tacme/widgets#40 by #41: {both}")
                    ),
                    row(
                        "c4",
                        4,
                        &format!(
                            "{named}\t-\t{}\tworth a look\tthe commit names {epic}",
                            if world.kind == ForgeKind::GitHub {
                                epic
                            } else {
                                "-"
                            }
                        )
                    ),
                    row("c5", 5, &format!("{foreign}\t-\t-\t-\t-")),
                    row(
                        "c6",
                        6,
                        &format!(
                            "About #42 and acme/widgets#40\t-\t#42,acme/widgets#40\tworth a look\t#42 names {epic}; names acme/widgets#40: {both}"
                        )
                    ),
                    row("c7", 7, "Closes #43\t#43\t-\t-\t-"),
                ]
            );
            let marks = world.rows("skill-marks.tsv");
            assert_eq!(
                marks[..5],
                [
                    format!("c2\texplicit fix\tacme/widgets#40\t{EARLY}\tA31"),
                    format!("c2\texplicit fix\tacme/widgets#40\t{LATE}\tA2"),
                    format!("c2\texplicit fix\tacme/widgets#40 by #41\t{EARLY}\tA31"),
                    format!("c2\texplicit fix\tacme/widgets#40 by #41\t{LATE}\tA2"),
                    format!("c3\texplicit fix\tacme/widgets#40 by #41\t{EARLY}\tA31"),
                ]
            );
            assert_eq!(
                marks[6..],
                [
                    format!("c4\tworth a look\tthe commit names {epic}\t-\t-"),
                    format!("c6\tworth a look\t#42 names {epic}\t-\t-"),
                    format!("c6\tworth a look\tnames acme/widgets#40\t{EARLY}\tA31"),
                    format!("c6\tworth a look\tnames acme/widgets#40\t{LATE}\tA2"),
                ]
            );
            let issues = world.rows("skill-issues.tsv");
            assert_eq!(issues[..2], ["ACME/widgets#40\tunknown", "#41\topened"]);
            assert_eq!(world.forge.state().calls, Vec::<String>::new());
            assert_eq!(github.state().calls, Vec::<String>::new());
        });
    }

    #[test]
    fn an_explicit_fix_keeps_the_evidence_for_the_other_sessions() {
        let world = World::new(ForgeKind::GitHub, &body(&state_text()));
        let (epic, _, _) = epic_names(ForgeKind::GitHub);
        let message = format!("Fixes acme/widgets#40, for {epic}; see acme/widgets#44");
        upstream(
            LARCH,
            &[
                ("c1", "09:01:00", &message, &[SKILL]),
                ("c0", "07:00:00", "Before", &[SKILL]),
            ],
        );
        // The issue filed first is the one only named.
        anomalies(&world, "13", EARLY, &[(1, "acme/widgets#44")]);
        anomalies(&world, "23", LATE, &[(2, "acme/widgets#40")]);
        world.read();
        let rows = world.rows("skill-commits.tsv");
        let cells: Vec<&str> = rows[0].split('\t').skip(5).collect();
        let why = format!(
            "acme/widgets#40: {LATE} A2; the commit names {epic}; names acme/widgets#44: {EARLY} A1"
        );
        assert_eq!(cells, ["explicit fix", &why]);
        assert_eq!(
            world.rows("skill-marks.tsv"),
            [
                format!("c1\texplicit fix\tacme/widgets#40\t{LATE}\tA2"),
                format!("c1\tworth a look\tthe commit names {epic}\t-\t-"),
                format!("c1\tworth a look\tnames acme/widgets#44\t{EARLY}\tA1"),
            ]
        );
    }

    #[test]
    fn a_gitlab_issue_is_not_the_github_issue_of_its_reference() {
        let world = World::new(ForgeKind::GitLab, &body(&state_text()));
        let url = "See https://forge.test/acme/bugs/-/issues/5";
        upstream(
            LARCH,
            &[
                ("c2", "09:02:00", url, &[SKILL]),
                ("c1", "09:01:00", "Fixes acme/bugs#5", &[SKILL]),
                ("c0", "07:00:00", "Before", &[SKILL]),
            ],
        );
        anomalies(&world, "13", EARLY, &[(1, "acme/bugs#5")]);
        world.read();
        let marks: Vec<String> = world
            .rows("skill-commits.tsv")
            .iter()
            .map(|row| row.split('\t').skip(5).collect::<Vec<_>>().join(" "))
            .collect();
        assert_eq!(
            marks,
            [
                "- -".to_owned(),
                format!("worth a look names acme/bugs#5: {EARLY} A1")
            ]
        );
    }

    #[test]
    fn what_upstream_cant_say_is_unknown_and_stops_nothing() {
        let unread = "?\t?\t?\t?\t?\t?\t?";
        let ask = |set: &dyn Fn(&FakeRunForge), pages: &'static str| {
            let world = World::new(ForgeKind::GitHub, &body(&state_text()));
            let source = "1".repeat(40);
            let github = upstream(
                LARCH,
                &[
                    ("c1", "09:00:00", "Fixes #41", &["larch-logs/a"]),
                    (&source, "07:00:00", "One", &[SKILL]),
                ],
            );
            set(&github);
            world.post("11", &format!("costs:{EARLY}"), &costs_of(EARLY, &source));
            let args = ReadArgs { run: world.path() };
            let lines = read_with(&args, |name| {
                (name == "LARCH_AUDIT_EPIC_RUN_COMMIT_PAGES").then(|| pages.to_owned())
            })
            .expect("read")
            .lines;
            assert!(lines.contains(&"skills ?".to_owned()), "{lines:?}");
            assert!(lines.contains(&"verdict audit".to_owned()), "{lines:?}");
            assert_eq!(world.rows("skill-commits.tsv"), [unread]);
            for name in ["skill-issues.tsv", "skill-marks.tsv"] {
                assert_eq!(world.file(name).lines().count(), 1, "{name}");
            }
            assert_eq!(world.rows("sessions.tsv").len(), 1);
            let row = world.rows("skills.tsv").remove(0);
            row.split('\t').skip(4).collect::<Vec<_>>().join(" ")
        };
        let fail = |operation: &'static str| {
            move |github: &FakeRunForge| {
                let mut state = github.state();
                state.fail_times.insert(operation.to_owned(), 1000);
            }
        };
        let one = "1".repeat(40);
        let main = format!("{one} 2026-01-02T07:00:00Z");
        assert_eq!(ask(&|github| github.state().settings.clear(), "1"), "? ? ?");
        assert_eq!(ask(&|_| set_test_github(None), "1"), "? ? ?");
        assert_eq!(
            ask(&fail("first_parent_commits"), "1"),
            "2026-01-02T07:00:00Z ? ?"
        );
        assert_eq!(ask(&fail("read_commit"), "1"), "? ? ?");
        // One commit whose files aren't all listed may touch the skill.
        let cut = |github: &FakeRunForge| {
            let commit = format!("{LARCH}@c1");
            github.state().cut_files.insert(commit);
        };
        assert_eq!(ask(&cut, "1"), format!("2026-01-02T07:00:00Z {main}"));
        let long = |github: &FakeRunForge| {
            let commits = (0..150)
                .map(|n| commit(&format!("b{n}"), "10:00:00", &[&format!("b{}", n + 1)]))
                .collect();
            let main = format!("{LARCH}:main");
            github.state().branch_commits.insert(main, commits);
        };
        assert_eq!(ask(&long, "1"), "? ? ?", "past the page limit");
    }

    #[test]
    fn no_session_asks_upstream_nothing() {
        let world = World::new(ForgeKind::GitHub, &body(&state_text()));
        let github = upstream(LARCH, &[("head", "07:00:00", "Head", &[SKILL])]);
        let lines = world.read();
        assert!(lines.contains(&"skills none".to_owned()), "{lines:?}");
        for name in ["skills", "skill-commits", "skill-issues", "skill-marks"] {
            let file = world.file(&format!("{name}.tsv"));
            assert_eq!(file.lines().count(), 1, "{name}");
        }
        assert_eq!(github.state().first_parent_reads, Vec::<String>::new());
    }

    #[test]
    fn the_upstream_setting_names_the_repository_read() {
        let world = World::new(ForgeKind::GitHub, &body(&state_text()));
        upstream(
            "acme/larch-fork",
            &[
                ("fork", "09:00:00", "In a fork (#5)", &[SKILL]),
                ("base", "07:00:00", "Base", &[SKILL]),
            ],
        );
        world.post("11", &format!("costs:{EARLY}"), &costs_of(EARLY, "-"));
        let args = ReadArgs { run: world.path() };
        let set = |value: &'static str| {
            move |name: &str| (name == "LARCH_AUDIT_EPIC_RUN_UPSTREAM").then(|| value.to_owned())
        };
        let refused = read_with(&args, set("nope")).expect_err("a malformed repository");
        assert_eq!(refused, "LARCH_AUDIT_EPIC_RUN_UPSTREAM must be owner/repo");
        read_with(&args, set("acme/larch-fork")).expect("read");
        let rows = world.rows("skill-commits.tsv");
        assert!(rows[0].starts_with("fork\t2026-01-02T09:00:00Z\tIn a fork (#5)\t-\t#5\t"));
        assert!(world.rows("skills.tsv")[0].contains("\t-\t-\tbase\t"));
    }
}
