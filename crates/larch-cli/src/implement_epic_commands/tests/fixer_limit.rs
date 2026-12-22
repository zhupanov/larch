//! The fixer past the limit (#9175): `brief --role fixer` under protocol 2
//! (the fixer limit, the decisions file, two fixers a round), `await-file`,
//! and `fixer-check`; protocol 1's fixer refused (#9212). On both forges.
#[cfg(test)]
mod fixer_limit_tests {
    use super::super::{World, block_on, lines, names};
    use crate::implement_epic_commands::{
        AwaitFileArgs, BriefArgs, FixerCheckArgs, Outcome, Run,
        fixing::{await_file_paced, fixer_check},
        steps,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        settings::Settings,
        table::{StateTable, Step, StepKind, StepState},
    };
    use serde_json::json;
    use std::fmt::Write as _;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER: &str = "89abcdef0123456789abcdef0123456789abcdef";
    const FINDINGS: &str = "## 1. blocking: a\nsettled: blocking\n## 2. not blocking: b\nsettled: not blocking\n## 3. not blocking: c\nsettled: not blocking\n## 4. blocking: d\nsettled: blocking\n";
    const TEMPLATE: &str = "Fix {{step}} round {{round}}: {{prs}}.\n";
    const ROOT: &str = "/tmp/x/larch/58.1.0";

    /// A protocol-`protocol` world with step `s4` in review on two PRs.
    fn world(kind: ForgeKind, protocol: u8) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world
            .run
            .write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        let mut step = Step::new("s4", StepKind::Issue, Some(&format!("{}#5", n.app)));
        step.state = StepState::Review;
        step.mr = vec![
            format!("{}{}9", n.app, n.change),
            format!("{}{}10", n.lib, n.change),
        ];
        step.head = vec![HEAD.to_owned(), OTHER.to_owned()];
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        world
    }

    fn dir(world: &World) -> PathBuf {
        world.run.step_dir("s4").expect("step dir")
    }

    fn put(world: &World, name: &str, text: &str) -> PathBuf {
        let path = dir(world).join(name);
        fs::write(&path, text).expect(name);
        path
    }

    fn log_line(world: &World, text: &str) {
        let path = dir(world).join("log.md");
        let mut log = fs::read_to_string(&path).unwrap_or_default();
        let _ = writeln!(log, "- 2026-01-02T00:00:00Z {text}");
        fs::write(path, log).expect("log");
    }

    fn log(world: &World) -> String {
        fs::read_to_string(dir(world).join("log.md")).unwrap_or_default()
    }

    fn fixer_brief(world: &World, number: Option<u32>) -> Result<Outcome, String> {
        let template = world.scratch().join("fix.md");
        fs::write(&template, TEMPLATE).expect("template");
        steps::brief_at(
            &BriefArgs {
                run: world.run.dir.clone(),
                step: "s4".to_owned(),
                work: None,
                role: "fixer".to_owned(),
                template,
                why: None,
                number,
                context_file: None,
                findings_file: None,
                values: Vec::new(),
                size: None,
                reviewer: None,
            },
            Some(ROOT),
        )
    }

    // Acceptance 1 and 3: only past the fixer limit, at most two a round.
    fn the_limit_and_two_fixers_a_round(kind: ForgeKind) {
        let world = world(kind, 2);
        put(&world, "findings-3.md", FINDINGS);
        put(&world, "decisions-3.md", "");
        let refused = fixer_brief(&world, Some(3)).expect_err("no reading");
        assert!(refused.contains("no context reading"), "{refused}");
        log_line(&world, "note: context go-on 1000 1: s4 own");
        let refused = fixer_brief(&world, Some(3)).expect_err("go-on");
        assert!(refused.contains("says go-on"), "{refused}");
        assert!(!dir(&world).join("brief-fix-3.md").exists());

        log_line(&world, "note: context fixer 150000 2: s4 own");
        let first = lines(fixer_brief(&world, Some(3)));
        assert_eq!(
            first[0],
            format!("brief {}", dir(&world).join("brief-fix-3.md").display())
        );
        assert_eq!(first[1], "description s4 fix 3");
        let n = names(kind);
        assert_eq!(
            fs::read_to_string(dir(&world).join("brief-fix-3.md")).expect("brief"),
            format!(
                "Fix s4 round 3: {}{}9,{}{}10.\n",
                n.app, n.change, n.lib, n.change
            )
        );
        assert!(fixer_brief(&world, None).is_err(), "no --number");

        let second = lines(fixer_brief(&world, Some(3)));
        assert_eq!(
            second[0],
            format!("brief {}", dir(&world).join("brief-fix-3-2.md").display())
        );
        assert_eq!(second[1], "description s4 fix 3");
        let third = fixer_brief(&world, Some(3)).expect_err("third");
        assert!(third.contains("no third fixer"), "{third}");

        // A new owner's own line: its predecessor's reading no longer counts;
        // a hand-back reading of its own does.
        log_line(&world, "note: own 2: more");
        put(&world, "findings-4.md", FINDINGS);
        put(&world, "decisions-4.md", "");
        assert!(fixer_brief(&world, Some(4)).is_err());
        log_line(&world, "note: context hand-back 260000 3: s4 own 2");
        assert_eq!(
            lines(fixer_brief(&world, Some(4)))[1],
            "description s4 fix 4"
        );
    }

    #[test]
    fn a_fixer_starts_only_past_the_limit_twice_a_round_on_github() {
        the_limit_and_two_fixers_a_round(ForgeKind::GitHub);
    }

    #[test]
    fn a_fixer_starts_only_past_the_limit_twice_a_round_on_gitlab() {
        the_limit_and_two_fixers_a_round(ForgeKind::GitLab);
    }

    // Acceptance 2: the decisions file.
    fn the_decisions_file(kind: ForgeKind) {
        let world = world(kind, 2);
        put(&world, "findings-3.md", FINDINGS);
        log_line(&world, "note: context fixer 150000 2: s4 own");
        let missing = fixer_brief(&world, Some(3)).expect_err("missing");
        assert!(missing.contains("decisions-3.md is missing"), "{missing}");
        for (decisions, fault) in [
            ("## 9. later: elsewhere\n", "decision 9 decides no finding"),
            (
                "## 1. later: elsewhere\n",
                "decision 1 is `later` on a blocking finding",
            ),
            ("## 2. later:\n", "gives no why"),
            ("## 2. later: x\n## 2. later: y\n", "answered twice"),
            ("## 2. maybe: x\n", "has no kind"),
            (
                "## 2. disputed: not a bug\n",
                "`disputed` on a settled finding",
            ),
        ] {
            put(&world, "decisions-3.md", decisions);
            let refused = fixer_brief(&world, Some(3)).expect_err(decisions);
            assert!(refused.contains(fault), "{decisions}: {refused}");
            assert!(!dir(&world).join("brief-fix-3.md").exists());
        }
        put(&world, "decisions-3.md", "");
        lines(fixer_brief(&world, Some(3)));
        put(&world, "decisions-3.md", "## 2. later: a separate issue\n");
        lines(fixer_brief(&world, Some(3)));
    }

    #[test]
    fn the_decisions_file_binds_the_fixer_on_github() {
        the_decisions_file(ForgeKind::GitHub);
    }

    #[test]
    fn the_decisions_file_binds_the_fixer_on_gitlab() {
        the_decisions_file(ForgeKind::GitLab);
    }

    /// A transcripts directory with the run's session agent `s1` and the one
    /// owner of `s4` it started, `o1`, at 160,000 tokens.
    fn transcripts(world: &World) -> PathBuf {
        let subagents = world.scratch().join("t/subagents");
        fs::create_dir_all(&subagents).expect("subagents");
        session_agent(&subagents, "s1", "2026-01-01T00:00:00Z", "tu-o1");
        let request = json!({
            "type": "assistant",
            "timestamp": "2026-01-02T00:00:00Z",
            "message": {
                "id": "m-o1",
                "model": "claude-opus-5-5",
                "content": [],
                "usage": {"input_tokens": 160_000, "output_tokens": 10},
            },
        });
        fs::write(subagents.join("agent-o1.jsonl"), format!("{request}\n")).expect("agent");
        fs::write(
            subagents.join("agent-o1.meta.json"),
            json!({ "description": "s4 own", "toolUseId": "tu-o1", "parentAgentId": "s1" })
                .to_string(),
        )
        .expect("meta");
        world.scratch().join("t")
    }

    /// A session agent `id` described `session 1` under `subagents`, first
    /// seen at `time`, that started the agent of tool use `started`.
    fn session_agent(subagents: &Path, id: &str, time: &str, started: &str) {
        let request = json!({
            "type": "assistant",
            "timestamp": time,
            "message": {
                "id": format!("m-{id}"),
                "model": "claude-opus-5-5",
                "content": [{"type": "tool_use", "name": "Agent", "id": started}],
                "usage": {"input_tokens": 1000, "output_tokens": 10},
            },
        });
        fs::write(
            subagents.join(format!("agent-{id}.jsonl")),
            format!("{request}\n"),
        )
        .expect("session agent");
        fs::write(
            subagents.join(format!("agent-{id}.meta.json")),
            json!({ "description": "session 1" }).to_string(),
        )
        .expect("session meta");
    }

    fn await_args(world: &World, file: &Path, ended: bool) -> AwaitFileArgs {
        AwaitFileArgs {
            run: world.run.dir.clone(),
            step: "s4".to_owned(),
            file: file.to_path_buf(),
            ended,
            attempt: None,
            transcripts: Some(transcripts(world)),
        }
    }

    fn await_with(world: &World, args: &AwaitFileArgs, tick: impl FnMut()) -> Outcome {
        block_on(await_file_paced(
            args,
            &world.pace,
            &Settings::default(),
            tick,
        ))
        .expect("await-file")
    }

    /// Every file of the step directory with its contents and time.
    fn snapshot(world: &World) -> Vec<(String, String, std::time::SystemTime)> {
        let mut files: Vec<_> = fs::read_dir(dir(world))
            .expect("dir")
            .flatten()
            .filter(|entry| entry.path().is_file())
            .map(|entry| {
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    fs::read_to_string(entry.path()).unwrap_or_default(),
                    entry
                        .metadata()
                        .and_then(|meta| meta.modified())
                        .expect("time"),
                )
            })
            .collect();
        files.sort();
        files
    }

    const FIXER_FILE: &str = "round: 3\nhead: HEADS\nanswers: CANDIDATE fixed 2 disputed 0 later 2\nchanged: fixed 1 and 4\nchecks: cargo test: ok\n";

    fn fixer_file(world: &World, round: &str, heads: &str) -> String {
        let candidate = dir(world).join("candidate-answers-3.md");
        FIXER_FILE
            .replace("round: 3", &format!("round: {round}"))
            .replace("HEADS", heads)
            .replace("CANDIDATE", &candidate.display().to_string())
    }

    // Acceptance 4 and 5: waiting for the file.
    fn waiting_for_the_file(kind: ForgeKind) {
        let world = world(kind, 2);
        let file = dir(&world).join("fixer-3.md");
        let first = await_with(&world, &await_args(&world, &file, false), || {});
        assert_eq!(first.code, 0);
        assert_eq!(
            first.lines,
            vec!["context fixer 160000 1 s4 own", "await: running"]
        );
        assert!(dir(&world).join("fixer-3.md.context").exists());

        let before = snapshot(&world);
        let again = await_with(&world, &await_args(&world, &file, false), || {});
        assert_eq!(again.lines, vec!["await: running"]);
        assert_eq!(
            snapshot(&world),
            before,
            "the wait touched the step directory"
        );

        // The fixer writes under its clone, then moves the file onto its name.
        let text = fixer_file(&world, "3", &format!("{HEAD},{OTHER}"));
        let staged = world.scratch().join("fixer-3.md.part");
        fs::write(&staged, &text).expect("staged");
        let mut ticks = 0;
        let moved = await_with(&world, &await_args(&world, &file, false), || {
            ticks += 1;
            if ticks == 2 {
                fs::rename(&staged, &file).expect("move");
            }
        });
        let mut expected: Vec<String> = text.lines().map(str::to_owned).collect();
        expected.push("await: exit 0".to_owned());
        assert_eq!(moved.lines, expected);
        assert_eq!(moved.code, 0);

        let ended = await_with(&world, &await_args(&world, &file, true), || {});
        assert_eq!(ended.lines, expected, "--ended with the file prints it");

        let missing = dir(&world).join("fixer-4.md");
        let failed = await_with(&world, &await_args(&world, &missing, true), || {
            panic!("--ended looks once");
        });
        assert_eq!(failed.code, 1);
        assert_eq!(
            failed.lines.last().map(String::as_str),
            Some("await: fix 4 attempt 1: ended with no file")
        );
        assert!(
            log(&world).contains(" handback: fix 4 attempt 1: ended with no file\n"),
            "{}",
            log(&world)
        );

        for refused in [
            world.scratch().join("fixer-3.md"),
            dir(&world).join("answers-3.md"),
            dir(&world).join("fixer-x.md"),
        ] {
            assert!(
                block_on(await_file_paced(
                    &await_args(&world, &refused, false),
                    &world.pace,
                    &Settings::default(),
                    || {},
                ))
                .is_err(),
                "{}",
                refused.display()
            );
        }
    }

    #[test]
    fn the_owner_waits_for_the_fixers_file_on_github() {
        waiting_for_the_file(ForgeKind::GitHub);
    }

    #[test]
    fn the_owner_waits_for_the_fixers_file_on_gitlab() {
        waiting_for_the_file(ForgeKind::GitLab);
    }

    /// A fixer agent `id` described `description` in the transcripts
    /// `dir`, started by the owner `o1`, its call ended when `finished`.
    fn fixer_agent(dir: &Path, id: &str, description: &str, finished: bool) {
        agent_under(dir, id, description, "o1", finished);
    }

    /// An agent `id` described `description` that `parent` started, its
    /// call ended when `finished`.
    fn agent_under(dir: &Path, id: &str, description: &str, parent: &str, finished: bool) {
        let mut meta = json!({ "description": description, "parentAgentId": parent });
        if finished {
            meta["finished"] = json!(true);
        }
        fs::write(
            dir.join(format!("subagents/agent-{id}.meta.json")),
            meta.to_string(),
        )
        .expect("fixer meta");
    }

    // #9444: a fixer that ends with no file for any reason, here a crash
    // mid-fix rather than a failed clone, fails the wait with no `--ended`.
    fn a_fixer_ending_with_no_file(kind: ForgeKind) {
        let world = world(kind, 2);
        let args = await_args(&world, &dir(&world).join("fixer-3.md"), false);
        let session = args.transcripts.clone().expect("transcripts");
        put(&world, "brief-fix-3.md", "brief");
        fixer_agent(&session, "f1", "s4 fix 3", false);
        // Another round's ended fixer is not this one.
        fixer_agent(&session, "f0", "s4 fix 2", true);
        let running = await_with(&world, &args, || {});
        assert_eq!(running.code, 0);
        assert_eq!(
            running.lines.last().map(String::as_str),
            Some("await: running")
        );

        // The fixer's call ends mid-wait, with no file written.
        let mut ticks = 0;
        let ended = await_with(&world, &args, || {
            ticks += 1;
            if ticks == 2 {
                fixer_agent(&session, "f1", "s4 fix 3", true);
            }
        });
        assert_eq!(ended.code, 1);
        assert_eq!(
            ended.lines,
            vec!["await: fix 3 attempt 1: ended with no file"]
        );
        assert!(
            log(&world).contains(" handback: fix 3 attempt 1: ended with no file\n"),
            "{}",
            log(&world)
        );

        // The successor's brief is written: its agent, not listed yet, then
        // running, is waited for beside its ended predecessor.
        put(&world, "brief-fix-3-2.md", "brief");
        let waited = await_with(&world, &args, || {});
        assert_eq!(waited.lines, vec!["await: running"]);
        fixer_agent(&session, "f2", "s4 fix 3", false);
        let waited = await_with(&world, &args, || {});
        assert_eq!(waited.lines, vec!["await: running"]);

        // An ended fixer that left its file has its file printed.
        let text = fixer_file(&world, "3", &format!("{HEAD},{OTHER}"));
        put(&world, "fixer-3.md", &text);
        fixer_agent(&session, "f2", "s4 fix 3", true);
        let printed = await_with(&world, &args, || {});
        assert_eq!(printed.code, 0);
        assert_eq!(
            printed.lines.last().map(String::as_str),
            Some("await: exit 0")
        );

        // Round 1's fixer is described with no number.
        let first = await_args(&world, &dir(&world).join("fixer-1.md"), false);
        fixer_agent(&session, "g1", "s4 fix", true);
        let failed = await_with(&world, &first, || {});
        assert_eq!(failed.code, 1);
        assert_eq!(
            failed.lines.last().map(String::as_str),
            Some("await: fix 1 attempt 1: ended with no file")
        );
    }

    #[test]
    fn a_fixer_ending_with_no_file_fails_the_wait_on_github() {
        a_fixer_ending_with_no_file(ForgeKind::GitHub);
    }

    #[test]
    fn a_fixer_ending_with_no_file_fails_the_wait_on_gitlab() {
        a_fixer_ending_with_no_file(ForgeKind::GitLab);
    }

    // #9444: another session's or run's fixers of the same description in
    // the same transcript, ended or not, decide nothing about this wait.
    fn another_lineage(kind: ForgeKind) {
        let world = world(kind, 2);
        let args = await_args(&world, &dir(&world).join("fixer-3.md"), false);
        let session = args.transcripts.clone().expect("transcripts");
        let subagents = session.join("subagents");
        // An earlier session 1 (another run's, or this run's before) with
        // its own owner of `s4` and a fixer of each kind.
        session_agent(&subagents, "s0", "2025-06-01T00:00:00Z", "tu-o9");
        agent_under(&session, "o9", "s4 own", "s0", true);
        agent_under(&session, "x1", "s4 fix 3", "o9", true);
        put(&world, "brief-fix-3.md", "brief");
        let first = await_with(&world, &args, || {});
        assert_eq!(
            first.lines,
            vec!["context fixer 160000 1 s4 own", "await: running"],
            "an earlier session's ended fixer is not this one"
        );
        assert!(
            !log(&world).contains("ended with no file"),
            "{}",
            log(&world)
        );

        // With the run's own session start unread, or tied with the
        // earlier one, the lineage is uncertain: the end is unread, and the
        // earlier session's ended fixer ends nothing.
        let own = subagents.join("agent-s1.jsonl");
        let kept = fs::read_to_string(&own).expect("own session");
        fs::remove_file(&own).expect("unread start");
        let unread = await_with(&world, &args, || {});
        assert_eq!(unread.code, 0);
        let last = unread.lines.last().expect("a line");
        assert!(
            last.starts_with("await: end unread: ") && last.contains("agent-s1's start is unread"),
            "{last}"
        );
        // A transcript whose entries hold no `timestamp` key names the key.
        fs::write(
            &own,
            format!("{}\n", json!({ "time": "2026-01-01T00:00:00Z" })),
        )
        .expect("renamed key");
        let renamed = await_with(&world, &args, || {});
        let last = renamed.lines.last().expect("a line");
        assert!(
            last.contains(
                "agent-s1's start is unknown: its transcript has no entry with a `timestamp` key, which Claude Code may have renamed or dropped"
            ),
            "{last}"
        );
        // A transcript that opens but fails to read before its first timed
        // entry, here on invalid UTF-8, is unread, never a missing key.
        let mut broken = b"\xff\xfe\n".to_vec();
        broken.extend_from_slice(kept.as_bytes());
        fs::write(&own, broken).expect("unreadable bytes");
        let garbled = await_with(&world, &args, || {});
        let last = garbled.lines.last().expect("a line");
        assert!(
            last.starts_with("await: end unread: ")
                && last.contains("agent-s1's start is unread")
                && !last.contains("`timestamp` key"),
            "{last}"
        );
        fs::write(&own, &kept).expect("own session back");
        session_agent(&subagents, "s0", "2026-01-01T00:00:00Z", "tu-o9");
        let tied = await_with(&world, &args, || {});
        let last = tied.lines.last().expect("a line");
        assert!(
            last.starts_with("await: end unread: ")
                && last.contains("started at 2026-01-01T00:00:00Z"),
            "{last}"
        );
        session_agent(&subagents, "s0", "2025-06-01T00:00:00Z", "tu-o9");
        // An empty start is invalid, never ordered before the earlier one.
        session_agent(&subagents, "s1", "", "tu-o1");
        let invalid = await_with(&world, &args, || {});
        let last = invalid.lines.last().expect("a line");
        assert!(
            last.starts_with("await: end unread: ")
                && last.contains("agent-s1's start `` is invalid"),
            "{last}"
        );
        session_agent(&subagents, "s1", "2026-01-01T00:00:00Z", "tu-o1");
        assert!(
            !log(&world).contains("ended with no file"),
            "{}",
            log(&world)
        );

        // An unfinished one of the other lineage keeps nothing waiting.
        agent_under(&session, "x2", "s4 fix 3", "o9", false);
        // Nor does a fixer of an owner that another session agent started.
        agent_under(&session, "x3", "s4 fix 3", "s9", false);
        fixer_agent(&session, "f1", "s4 fix 3", true);
        let ended = await_with(&world, &args, || {});
        assert_eq!(ended.code, 1);
        assert_eq!(
            ended.lines,
            vec!["await: fix 3 attempt 1: ended with no file"]
        );
    }

    #[test]
    fn another_lineages_fixers_decide_nothing_on_github() {
        another_lineage(ForgeKind::GitHub);
    }

    #[test]
    fn another_lineages_fixers_decide_nothing_on_gitlab() {
        another_lineage(ForgeKind::GitLab);
    }

    fn relayed(world: &World, attempt: u32) -> AwaitFileArgs {
        let mut args = await_args(world, &dir(world).join("fixer-3.md"), true);
        args.attempt = Some(attempt);
        args
    }

    // #9444: a delayed relay of a handled attempt ends no successor.
    fn a_late_relay(kind: ForgeKind) {
        let world = world(kind, 2);
        let args = await_args(&world, &dir(&world).join("fixer-3.md"), false);
        let session = args.transcripts.clone().expect("transcripts");
        put(&world, "brief-fix-3.md", "brief");
        fixer_agent(&session, "f1", "s4 fix 3", true);
        let ended = await_with(&world, &args, || {});
        assert_eq!(
            ended.lines.last().map(String::as_str),
            Some("await: fix 3 attempt 1: ended with no file")
        );
        // The relay arrives before the successor's brief: handled already,
        // and the end is not logged twice.
        let again = await_with(&world, &relayed(&world, 1), || {});
        assert_eq!(
            again.lines,
            vec![
                "await: fix 3 attempt 1: handled already",
                "await: fix 3 attempt 1: ended with no file",
            ]
        );
        assert_eq!(log(&world).matches("ended with no file").count(), 1);

        // The successor runs; the first attempt's relay arrives late.
        put(&world, "brief-fix-3-2.md", "brief");
        fixer_agent(&session, "f2", "s4 fix 3", false);
        let late = await_with(&world, &relayed(&world, 1), || {});
        assert_eq!(late.code, 0);
        assert_eq!(
            late.lines,
            vec!["await: fix 3 attempt 1: handled already", "await: running"]
        );
        assert!(!log(&world).contains("attempt 2"), "{}", log(&world));

        // The successor's own relay fails it, once.
        let failed = await_with(&world, &relayed(&world, 2), || {
            panic!("--ended looks once");
        });
        assert_eq!(failed.code, 1);
        assert_eq!(
            failed.lines,
            vec!["await: fix 3 attempt 2: ended with no file"]
        );
        assert!(
            log(&world).contains(" handback: fix 3 attempt 2: ended with no file\n"),
            "{}",
            log(&world)
        );

        // An attempt the round has no brief for is refused.
        let mut none = await_args(&world, &dir(&world).join("fixer-5.md"), true);
        none.attempt = Some(2);
        assert!(
            block_on(await_file_paced(
                &none,
                &world.pace,
                &Settings::default(),
                || {}
            ))
            .is_err()
        );
    }

    #[test]
    fn a_late_relay_ends_no_successor_on_github() {
        a_late_relay(ForgeKind::GitHub);
    }

    #[test]
    fn a_late_relay_ends_no_successor_on_gitlab() {
        a_late_relay(ForgeKind::GitLab);
    }

    // #9444: a transcript the wait cannot read is surfaced, never read as a
    // fixer running.
    fn an_unread_end(kind: ForgeKind) {
        let world = world(kind, 2);
        put(&world, "brief-fix-3.md", "brief");
        let mut args = await_args(&world, &dir(&world).join("fixer-3.md"), false);
        let missing = world.scratch().join("gone");
        args.transcripts = Some(missing.clone());
        let unread = await_with(&world, &args, || {});
        assert_eq!(unread.code, 0);
        let last = unread.lines.last().expect("a line");
        assert!(
            last.starts_with(&format!(
                "await: end unread: {}: ",
                missing.join("subagents").display()
            )),
            "{last}"
        );
        assert!(!unread.lines.contains(&"await: running".to_owned()));
        let again = await_with(&world, &args, || {});
        assert_eq!(again.lines.last(), Some(last));
        assert_eq!(log(&world).matches(" note: fix 3: end unread: ").count(), 1);

        // A transcript with no session agent of the run: unread too.
        let bare = world.scratch().join("bare");
        fs::create_dir_all(bare.join("subagents")).expect("bare");
        agent_under(&bare, "f1", "s4 fix 3", "o1", true);
        args.transcripts = Some(bare);
        let bare = await_with(&world, &args, || {});
        let last = bare.lines.last().expect("a line");
        assert!(
            last.contains("holds no agent described `session 1`"),
            "{last}"
        );

        // A valid session and owner with a fixer metadata file that cannot
        // be parsed: unread, never a fixer missing and a wait running.
        let session = transcripts(&world);
        let broken = session.join("subagents/agent-f1.meta.json");
        fs::write(&broken, "{\"description\": \"s4 fix 3\"").expect("broken meta");
        args.transcripts = Some(session);
        let malformed = await_with(&world, &args, || {});
        assert_eq!(malformed.code, 0);
        let last = malformed.lines.last().expect("a line");
        assert!(
            last.starts_with(&format!("await: end unread: {}: ", broken.display())),
            "{last}"
        );
        assert!(!malformed.lines.contains(&"await: running".to_owned()));

        // A relayed report still ends the wait.
        args.ended = true;
        let ended = await_with(&world, &args, || {});
        assert_eq!(ended.code, 1);

        // A finished fixer of the lineage beside an unrelated agent's
        // metadata that cannot be parsed: the fixer has ended.
        args.ended = false;
        let session = args.transcripts.clone().expect("transcripts");
        fixer_agent(&session, "f1", "s4 fix 3", true);
        let unrelated = session.join("subagents/agent-u1.meta.json");
        fs::write(&unrelated, "{\"description\"").expect("unrelated meta");
        let ended = await_with(&world, &args, || {});
        assert_eq!(ended.code, 1);
        assert_eq!(
            ended.lines.last().map(String::as_str),
            Some("await: fix 3 attempt 1: ended with no file")
        );

        // The unread agent started an owner of `s4` after the run's session
        // agent, or at an unread time: it may be a newer session agent.
        agent_under(&session, "o2", "s4 own", "u1", false);
        let uncertain = await_with(&world, &args, || {});
        assert_eq!(uncertain.code, 0);
        let last = uncertain.lines.last().expect("a line");
        assert!(
            last.starts_with("await: end unread: agent-u1 started owner agent-o2 of step s4: ")
                && last.contains(&unrelated.display().to_string()),
            "{last}"
        );
        let started = |time: &str| {
            fs::write(
                session.join("subagents/agent-u1.jsonl"),
                format!("{}\n", json!({ "timestamp": time })),
            )
            .expect("unread agent's transcript");
        };
        started("2026-06-01T00:00:00Z");
        let newer = await_with(&world, &args, || {});
        assert!(
            newer
                .lines
                .last()
                .is_some_and(|last| last.starts_with("await: end unread: agent-u1")),
            "{:?}",
            newer.lines
        );
        // Started before it, it is an earlier session's agent.
        started("2025-01-01T00:00:00Z");
        let older = await_with(&world, &args, || {});
        assert_eq!(older.code, 1);

        // A running fixer the unread agent started may be the lineage's.
        agent_under(&session, "o2", "s4 own", "s1", true);
        agent_under(&session, "f9", "s4 fix 3", "u1", false);
        let running = await_with(&world, &args, || {});
        assert_eq!(running.code, 0);
        let last = running.lines.last().expect("a line");
        assert!(
            last.starts_with("await: end unread: agent-u1 started running fixer agent-f9: "),
            "{last}"
        );
    }

    #[test]
    fn an_unread_end_is_surfaced_on_github() {
        an_unread_end(ForgeKind::GitHub);
    }

    #[test]
    fn an_unread_end_is_surfaced_on_gitlab() {
        an_unread_end(ForgeKind::GitLab);
    }

    /// Set the time of the fixer `id`'s files under `session` to `ago`
    /// seconds back.
    fn quiet_for(session: &Path, id: &str, ago: u64) {
        let then = std::time::SystemTime::now() - std::time::Duration::from_secs(ago);
        for suffix in [".meta.json", ".jsonl"] {
            let path = session.join(format!("subagents/agent-{id}{suffix}"));
            if !path.exists() {
                fs::write(&path, "").expect("fixer transcript");
            }
            fs::File::options()
                .write(true)
                .open(&path)
                .and_then(|file| file.set_modified(then))
                .expect("set time");
        }
    }

    // #9446: Claude Code documents no end field. A fixer's `.meta.json`
    // with no `finished` key reads as running only while its files change;
    // left unchanged past the quiet time, or with a `finished` value that is
    // not a boolean, its end is unread and the key named, never a wait
    // running for ever.
    fn an_unmarked_end(kind: ForgeKind) {
        let world = world(kind, 2);
        put(&world, "brief-fix-3.md", "brief");
        let args = await_args(&world, &dir(&world).join("fixer-3.md"), false);
        let session = args.transcripts.clone().expect("transcripts");
        fixer_agent(&session, "f1", "s4 fix 3", false);
        let meta =
            fs::read_to_string(session.join("subagents/agent-f1.meta.json")).expect("fixer meta");
        assert!(!meta.contains("finished"), "{meta}");
        let running = await_with(&world, &args, || {});
        assert_eq!(
            running.lines.last().map(String::as_str),
            Some("await: running")
        );

        // Quiet just under the limit, it is still running.
        quiet_for(&session, "f1", 800);
        let running = await_with(&world, &args, || {});
        assert_eq!(
            running.lines.last().map(String::as_str),
            Some("await: running")
        );

        quiet_for(&session, "f1", 3600);
        let quiet = await_with(&world, &args, || {});
        assert_eq!(quiet.code, 0);
        let last = quiet.lines.last().expect("a line");
        assert_eq!(
            last,
            "await: end unread: agent-f1's .meta.json has no `\"finished\": true`, yet its files are unchanged for 900 s or more: Claude Code may have renamed or dropped the key, or the agent stopped without it"
        );
        assert!(
            !log(&world).contains("ended with no file"),
            "{}",
            log(&world)
        );
        // Quiet longer at a later wait, the same note is not logged again.
        quiet_for(&session, "f1", 7200);
        let again = await_with(&world, &args, || {});
        assert_eq!(again.code, 0);
        assert_eq!(again.lines.last(), Some(last));
        assert_eq!(
            log(&world)
                .matches(" note: fix 3: end unread: agent-f1's .meta.json has no ")
                .count(),
            1
        );

        // A successor whose files change keeps the round running.
        put(&world, "brief-fix-3-2.md", "brief");
        fixer_agent(&session, "f2", "s4 fix 3", false);
        let running = await_with(&world, &args, || {});
        assert_eq!(
            running.lines.last().map(String::as_str),
            Some("await: running")
        );

        // A `finished` value of another type is named at once.
        fixer_agent(&session, "f2", "s4 fix 3", true);
        let mut changed = json!({ "description": "s4 fix 3", "parentAgentId": "o1" });
        changed["finished"] = json!("yes");
        fs::write(
            session.join("subagents/agent-f1.meta.json"),
            changed.to_string(),
        )
        .expect("changed meta");
        let invalid = await_with(&world, &args, || {});
        assert_eq!(
            invalid.lines.last().map(String::as_str),
            Some(
                "await: end unread: agent-f1's .meta.json has `\"finished\": \"yes\"`, not true or false: Claude Code may have changed the key"
            )
        );

        // Marked ended, the round's fixers have ended.
        fixer_agent(&session, "f1", "s4 fix 3", true);
        let ended = await_with(&world, &args, || {});
        assert_eq!(ended.code, 1);
        assert_eq!(
            ended.lines.last().map(String::as_str),
            Some("await: fix 3 attempt 2: ended with no file")
        );
    }

    #[test]
    fn an_unmarked_end_is_named_on_github() {
        an_unmarked_end(ForgeKind::GitHub);
    }

    #[test]
    fn an_unmarked_end_is_named_on_gitlab() {
        an_unmarked_end(ForgeKind::GitLab);
    }

    fn check(world: &World) -> Outcome {
        fixer_check(&FixerCheckArgs {
            run: world.run.dir.clone(),
            step: "s4".to_owned(),
            round: 3,
            prs: Vec::new(),
        })
        .expect("fixer-check")
    }

    // Acceptance 6 and 7: checking the fixer's files.
    fn checking_the_fixer(kind: ForgeKind) {
        let world = world(kind, 2);
        put(&world, "findings-3.md", FINDINGS);
        put(&world, "decisions-3.md", "## 3. later: a separate issue\n");
        let candidate = dir(&world).join("candidate-answers-3.md");
        let answers = dir(&world).join("answers-3.md");

        // Swapped: finding 2 `later` and 3 `fixed`, the decisions the reverse.
        put(
            &world,
            "fixer-3.md",
            &fixer_file(&world, "3", &format!("{HEAD},{OTHER}"))
                .replace("fixed 2 disputed 0 later 2", "fixed 3 disputed 0 later 1"),
        );
        put(
            &world,
            "candidate-answers-3.md",
            "## 1. fixed in abc1234\n## 2. later\n## 3. fixed in abc1234\n## 4. fixed in abc1234\n",
        );
        let swapped = check(&world);
        assert_eq!(swapped.code, 1, "{:?}", swapped.lines);
        assert!(
            swapped
                .lines
                .iter()
                .any(|line| line == "answer 3 is fixed, the owner decided later"),
            "{:?}",
            swapped.lines
        );
        assert!(candidate.exists() && !answers.exists());
        assert!(!log(&world).contains("handback:"));

        // Out of form: a short head, another round, a head per PR.
        for (round, heads, fault) in [
            ("3", format!("{HEAD},0123456"), "neither 40 hex digits"),
            ("4", format!("{HEAD},{OTHER}"), "its round is 4, not 3"),
            ("3", HEAD.to_owned(), "1 heads for the step's 2 PRs"),
        ] {
            put(&world, "fixer-3.md", &fixer_file(&world, round, &heads));
            let refused = check(&world);
            assert_eq!(refused.code, 1);
            assert!(refused.lines[0].contains(fault), "{:?}", refused.lines);
            assert!(candidate.exists() && !answers.exists());
        }

        // A good file.
        let good = "## 1. fixed in abc1234\n## 2. later: a separate issue\n## 3. later\n## 4. fixed in abc1234\n";
        put(&world, "candidate-answers-3.md", good);
        put(
            &world,
            "fixer-3.md",
            &fixer_file(&world, "3", &format!("{HEAD},-")),
        );
        put(&world, "decisions-3.md", "## 2. later: x\n## 3. later: y\n");
        let passed = check(&world);
        assert_eq!(
            passed.lines,
            vec![
                format!("answers {}", answers.display()),
                format!("heads {HEAD},-"),
            ]
        );
        assert_eq!(passed.code, 0);
        assert!(!candidate.exists());
        assert_eq!(fs::read_to_string(&answers).expect("answers"), good);
        let logged = format!(" handback: fix 3 {HEAD},- fixed 2 disputed 0 later 2\n");
        assert_eq!(log(&world).matches(&logged).count(), 1, "{}", log(&world));

        // Run again: the same answers, logged once.
        assert_eq!(check(&world).lines, passed.lines);
        assert_eq!(log(&world).matches(&logged).count(), 1);

        // A candidate that differs from answers already there: refused.
        put(
            &world,
            "candidate-answers-3.md",
            &good.replace("## 1. fixed in abc1234", "## 1. fixed in def5678"),
        );
        let other = check(&world);
        assert_eq!(other.code, 1);
        assert!(
            other.lines[0].contains("other content"),
            "{:?}",
            other.lines
        );
        assert!(candidate.exists());
        assert_eq!(fs::read_to_string(&answers).expect("answers"), good);
    }

    #[test]
    fn fixer_check_holds_the_fixer_to_the_decisions_on_github() {
        checking_the_fixer(ForgeKind::GitHub);
    }

    #[test]
    fn fixer_check_holds_the_fixer_to_the_decisions_on_gitlab() {
        checking_the_fixer(ForgeKind::GitLab);
    }

    // #9467: a hand-back taken in frees the build output of the round's
    // fixers, both attempts', and of no fixer with none taken in.
    #[test]
    fn fixer_check_frees_the_build_output_of_the_rounds_fixers_alone() {
        let world = world(ForgeKind::GitHub, 2);
        let clones = dir(&world).join("clones");
        let target = |name: &str| clones.join(name).join("target");
        for name in ["fix-1", "fix-2", "fix-3", "fix-20", "s4-1"] {
            fs::create_dir_all(target(name)).expect("target");
            fs::write(clones.join(name).join("main.rs"), "source").expect("source");
            fs::write(target(name).join("CACHEDIR.TAG"), "mark").expect("mark");
            let init = std::process::Command::new("git") // lint-subprocess-via-runner: ok test fixture builds a throwaway repo
                .args(["init", "-q"])
                .current_dir(clones.join(name))
                .status()
                .expect("git runs");
            assert!(init.success());
        }
        let brief = |name: &str| format!("a fresh clone at {}.\n", clones.join(name).display());
        put(&world, "brief-fix-2.md", &brief("fix-1"));
        put(&world, "brief-fix-3.md", &brief("fix-2"));
        put(&world, "brief-fix-3-2.md", &brief("fix-3"));
        put(&world, "brief-fix-4.md", &brief("fix-20"));
        put(&world, "findings-3.md", FINDINGS);
        put(&world, "decisions-3.md", "");
        put(
            &world,
            "candidate-answers-3.md",
            "## 1. fixed in abc1234\n## 2. fixed in abc1234\n## 3. fixed in abc1234\n## 4. fixed in abc1234\n",
        );
        put(
            &world,
            "fixer-3.md",
            &fixer_file(&world, "3", &format!("{HEAD},{OTHER}")),
        );
        // Refused, the hand-back is not taken in: nothing goes.
        assert_eq!(check(&world).code, 1);
        assert!(target("fix-2").is_dir() && target("fix-3").is_dir());
        put(
            &world,
            "fixer-3.md",
            &fixer_file(&world, "3", &format!("{HEAD},{OTHER}"))
                .replace("fixed 2 disputed 0 later 2", "fixed 4 disputed 0 later 0"),
        );
        let passed = check(&world);
        assert_eq!(passed.code, 0, "{:?}", passed.lines);
        assert_eq!(
            passed.lines[2..],
            [
                format!("removed {} 4", target("fix-2").display()),
                format!("removed {} 4", target("fix-3").display()),
                "freed s4 8".to_owned(),
            ]
        );
        for (name, kept) in [
            ("fix-1", true),
            ("fix-2", false),
            ("fix-3", false),
            ("fix-20", true),
            ("s4-1", true),
        ] {
            assert_eq!(target(name).exists(), kept, "{name}");
            assert!(clones.join(name).join("main.rs").is_file());
        }
        assert_eq!(check(&world).lines, passed.lines[..2]);
    }

    // Acceptance 8: protocol 1 on the resumed version-58 fixture: refused.
    fn protocol_one(kind: ForgeKind) {
        use super::super::v58_fixtures::v58_fixture_tests::{fixture_dir, load, start_run_v58};
        let n = names(kind);
        let world = load(kind, &fixture_dir(kind, "live"));
        let started = crate::implement_epic_commands::checkpoint::start_run(&start_run_v58(
            &world.scratch().join("s2"),
            n.epic,
            2,
            &[],
        ))
        .expect("start-run");
        let run = Run {
            dir: PathBuf::from(started.lines[0].strip_prefix("run ").expect("run line")),
        };
        assert_eq!(run.protocol(), Ok(1));
        let step = run.table().expect("table").steps[0].name.clone();
        let step_dir = run.step_dir(&step).expect("step dir");
        // #9212: version 58's fixer brief went with protocol 1, so `brief`
        // refuses its run.
        let template = world.scratch().join("fixer.md");
        fs::write(&template, "{{description}}: fix {{prs}}.\n").expect("template");
        let refused = steps::brief(&BriefArgs {
            run: run.dir.clone(),
            step: step.clone(),
            work: None,
            role: "fixer".to_owned(),
            template,
            why: None,
            number: Some(1),
            context_file: None,
            findings_file: None,
            values: Vec::new(),
            size: None,
            reviewer: None,
        })
        .expect_err("protocol 1's brief");
        assert!(
            refused.starts_with("protocol 1 was removed in larch "),
            "{refused}"
        );
        assert!(!step_dir.join("brief-fix.md").exists());
        for refused in [
            fixer_check(&FixerCheckArgs {
                run: run.dir.clone(),
                step: step.clone(),
                round: 2,
                prs: Vec::new(),
            }),
            block_on(await_file_paced(
                &AwaitFileArgs {
                    run: run.dir,
                    step,
                    file: step_dir.join("fixer-2.md"),
                    ended: true,
                    attempt: None,
                    transcripts: None,
                },
                &world.pace,
                &Settings::default(),
                || {},
            )),
        ] {
            assert!(refused.is_err());
        }
    }

    #[test]
    fn protocol_one_refuses_version_58s_fixer_on_github() {
        protocol_one(ForgeKind::GitHub);
    }

    #[test]
    fn protocol_one_refuses_version_58s_fixer_on_gitlab() {
        protocol_one(ForgeKind::GitLab);
    }
}
