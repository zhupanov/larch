//! Context tiers and the next phase (#9170): an owner's context read against
//! two limits, found by its step and logged as a note; the free reading at a
//! job's first wait; the `next-phase` file and the start lines it gives a
//! successor; protocol 2's reasons. Protocol 1 keeps version 58's `context`,
//! `brief` and reasons. On both forges where a forge is touched.
#[cfg(test)]
mod context_tier_tests {
    use super::super::{World, lines, names};
    use crate::implement_epic_commands::{
        BriefArgs, ContextArgs, JobWaitArgs, Run,
        bindings::set_test_var,
        steps::{self, keep_next_phase},
        watching::{context, job_wait},
    };
    use larch_core::implement_epic::{
        brief::NextPhase,
        forge::ForgeKind,
        handback::Verdict,
        table::{StateTable, Step, StepKind, StepState},
    };
    use serde_json::json;
    use std::fmt::Write as _;
    use std::{
        fs,
        path::{Path, PathBuf},
        time::{Duration, SystemTime},
    };

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    /// A world whose run is of `protocol`, with step `s4` in `state`, its PR
    /// and head recorded when `pr`.
    fn world(kind: ForgeKind, protocol: u8, state: StepState, pr: bool) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world
            .run
            .write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        let mut step = Step::new("s4", StepKind::Issue, Some(&format!("{}#5", n.app)));
        step.state = state;
        if pr {
            step.mr = vec![format!("{}{}9", n.app, n.change)];
            step.head = vec![HEAD.to_owned()];
        }
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        world
    }

    /// An agent `agent-<id>` described `description`: one request reading
    /// `tokens` at `time` when given, started by the Agent call `by`, itself
    /// making the Agent call `calls`.
    fn agent(
        dir: &Path,
        id: &str,
        description: &str,
        reading: Option<(u64, &str)>,
        by: Option<&str>,
        calls: Option<&str>,
    ) {
        let subagents = dir.join("subagents");
        fs::create_dir_all(&subagents).expect("subagents");
        let mut text = String::new();
        if let Some((tokens, time)) = reading {
            let request = json!({
                "type": "assistant",
                "timestamp": time,
                "message": {
                    "id": format!("m-{id}"),
                    "model": "claude-opus-5-5",
                    "content": [],
                    "usage": {"input_tokens": tokens, "output_tokens": 10},
                },
            });
            let _ = writeln!(text, "{request}");
        }
        if let Some(tool_use) = calls {
            let call = json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "name": "Agent", "id": tool_use}]}
            });
            let _ = writeln!(text, "{call}");
        }
        fs::write(subagents.join(format!("agent-{id}.jsonl")), text).expect("agent");
        fs::write(
            subagents.join(format!("agent-{id}.meta.json")),
            json!({ "description": description, "toolUseId": by }).to_string(),
        )
        .expect("meta");
    }

    /// A transcripts directory holding one owner of `s4` at `tokens`.
    fn one_owner(world: &World, name: &str, tokens: u64) -> PathBuf {
        let dir = world.scratch().join(name);
        agent(
            &dir,
            "o1",
            "s4 own",
            Some((tokens, "2026-01-02T00:00:00Z")),
            None,
            None,
        );
        dir
    }

    fn read_context(run: &Run, step: &str, dir: &Path) -> Result<Vec<String>, String> {
        context(&ContextArgs {
            run: run.dir.clone(),
            description: None,
            step: Some(step.to_owned()),
            transcripts: Some(dir.to_path_buf()),
            driver: false,
        })
        .map(|outcome| outcome.lines)
    }

    fn log(run: &Run, step: &str) -> String {
        fs::read_to_string(run.dir.join("steps").join(step).join("log.md")).unwrap_or_default()
    }

    fn notes(run: &Run, step: &str, prefix: &str) -> Vec<String> {
        log(run, step)
            .lines()
            .filter_map(|line| line.split_once(" note: ").map(|(_, text)| text.to_owned()))
            .filter(|text| text.starts_with(prefix))
            .collect()
    }

    /// Acceptance 1: the four readings around the limits, each logged once.
    fn three_tiers(kind: ForgeKind) {
        let world = world(kind, 2, StepState::Doing, true);
        let cases = [
            (149_999, "go-on"),
            (150_000, "fixer"),
            (249_999, "fixer"),
            (250_000, "hand-back"),
        ];
        for (at, (tokens, verdict)) in cases.iter().enumerate() {
            let dir = one_owner(&world, &format!("t{at}"), *tokens);
            assert_eq!(
                read_context(&world.run, "s4", &dir),
                Ok(vec![format!("{verdict} {tokens} 1 s4 own")])
            );
        }
        let expected: Vec<String> = cases
            .iter()
            .map(|(tokens, verdict)| format!("context {verdict} {tokens} 1: s4 own"))
            .collect();
        assert_eq!(notes(&world.run, "s4", "context "), expected);

        // `--description` reads an owner by the same tiers, and logs nothing.
        let dir = one_owner(&world, "described", 200_000);
        let described = context(&ContextArgs {
            run: world.run.dir.clone(),
            description: Some("s4 own".to_owned()),
            step: None,
            transcripts: Some(dir),
            driver: false,
        });
        assert_eq!(
            described.map(|outcome| outcome.lines),
            Ok(vec!["fixer 200000 1".to_owned()])
        );
        assert_eq!(notes(&world.run, "s4", "context ").len(), 4);
    }

    #[test]
    fn an_owner_reads_three_tiers_on_github() {
        three_tiers(ForgeKind::GitHub);
    }

    #[test]
    fn an_owner_reads_three_tiers_on_gitlab() {
        three_tiers(ForgeKind::GitLab);
    }

    #[test]
    fn a_fixer_limit_not_below_the_hand_back_limit_or_a_malformed_one_is_refused() {
        let world = world(ForgeKind::GitHub, 2, StepState::Doing, true);
        let dir = one_owner(&world, "t", 1_000);
        set_test_var("LARCH_IMPLEMENT_EPIC_FIXER_CONTEXT", "250000");
        assert_eq!(
            read_context(&world.run, "s4", &dir),
            Err("LARCH_IMPLEMENT_EPIC_FIXER_CONTEXT (250000) must be below LARCH_IMPLEMENT_EPIC_HANDBACK_CONTEXT (250000)".to_owned())
        );
        set_test_var("LARCH_IMPLEMENT_EPIC_FIXER_CONTEXT", "lots");
        assert_eq!(
            read_context(&world.run, "s4", &dir),
            Err("LARCH_IMPLEMENT_EPIC_FIXER_CONTEXT must be a positive integer".to_owned())
        );
        set_test_var("LARCH_IMPLEMENT_EPIC_FIXER_CONTEXT", "500");
        set_test_var("LARCH_IMPLEMENT_EPIC_HANDBACK_CONTEXT", "900");
        assert_eq!(
            read_context(&world.run, "s4", &dir),
            Ok(vec!["hand-back 1000 1 s4 own".to_owned()])
        );
        assert_eq!(notes(&world.run, "s4", "context ").len(), 1);
    }

    /// Acceptance 3: the newest owner, only the session agent's own, or none.
    fn finding_the_owner(kind: ForgeKind) {
        let world = world(kind, 2, StepState::Doing, true);
        // A session with no agent of its own: every owner counts.
        world
            .run
            .write("session", "3 20260101T000000Z\n")
            .expect("session");
        let dir = world.scratch().join("t");
        agent(&dir, "sess", "session 1", None, None, Some("tu-2"));
        agent(&dir, "old", "session 0", None, None, Some("tu-3"));
        agent(
            &dir,
            "o1",
            "s4 own",
            Some((90_000, "2026-01-01T00:00:00Z")),
            Some("tu-1"),
            None,
        );
        agent(
            &dir,
            "o2",
            "s4 own 2",
            Some((160_000, "2026-01-02T00:00:00Z")),
            Some("tu-2"),
            None,
        );
        agent(
            &dir,
            "f1",
            "s4 fix",
            Some((10, "2026-01-04T00:00:00Z")),
            Some("tu-2"),
            None,
        );
        assert_eq!(
            read_context(&world.run, "s4", &dir),
            Ok(vec!["fixer 160000 1 s4 own 2".to_owned()])
        );
        // An earlier session's owner of the same step started later still.
        agent(
            &dir,
            "o3",
            "s4 own 3",
            Some((5, "2026-01-03T00:00:00Z")),
            Some("tu-3"),
            None,
        );
        assert_eq!(
            read_context(&world.run, "s4", &dir),
            Ok(vec!["go-on 5 1 s4 own 3".to_owned()])
        );
        // Session 1's own agent `sess` started only `o1`, `o2` and `f1`.
        world
            .run
            .write("session", "1 20260101T000000Z\n")
            .expect("session");
        assert_eq!(
            read_context(&world.run, "s4", &dir),
            Ok(vec!["fixer 160000 1 s4 own 2".to_owned()])
        );
        assert_eq!(
            read_context(&world.run, "s5", &dir),
            Err("no owner of step s5 in this session".to_owned())
        );
        world
            .run
            .write("session", "0 20260101T000000Z\n")
            .expect("session");
        assert_eq!(
            read_context(&world.run, "s4", &dir),
            Ok(vec!["go-on 5 1 s4 own 3".to_owned()])
        );
    }

    #[test]
    fn the_step_finds_its_newest_owner_on_github() {
        finding_the_owner(ForgeKind::GitHub);
    }

    #[test]
    fn the_step_finds_its_newest_owner_on_gitlab() {
        finding_the_owner(ForgeKind::GitLab);
    }

    fn wait(run: &Run, job: &str, dir: &Path) -> Vec<String> {
        job_wait(&JobWaitArgs {
            run: run.dir.clone(),
            step: "s4".to_owned(),
            job: job.to_owned(),
            transcripts: Some(dir.to_path_buf()),
        })
        .expect("wait")
        .lines
    }

    /// Acceptance 4: the first wait of a job reads the context, a later one
    /// does not, and an unreadable transcript still waits.
    #[test]
    fn a_jobs_first_wait_prints_the_owners_context() {
        let world = world(ForgeKind::GitHub, 2, StepState::Doing, true);
        let dir = one_owner(&world, "t", 1_000);
        let first = wait(&world.run, "ci", &dir);
        assert_eq!(first[0], "context go-on 1000 1 s4 own", "{first:?}");
        assert!(
            first.len() > 1 && first[1].starts_with("BGJOB_"),
            "{first:?}"
        );
        let kept = world.run.dir.join("steps/s4/ci.context");
        assert_eq!(
            fs::read_to_string(&kept).expect("kept"),
            "context go-on 1000 1 s4 own\n"
        );
        let second = wait(&world.run, "ci", &dir);
        assert!(second[0].starts_with("BGJOB_"), "{second:?}");
        assert!(
            !second.iter().any(|line| line.starts_with("context")),
            "{second:?}"
        );
        assert_eq!(second, first[1..]);
        assert_eq!(
            notes(&world.run, "s4", "context "),
            ["context go-on 1000 1: s4 own"]
        );

        let missing = world.scratch().join("no-transcripts");
        let unread = wait(&world.run, "land", &missing);
        assert!(unread[0].starts_with("context unread: "), "{unread:?}");
        assert!(
            unread.len() > 1 && unread[1].starts_with("BGJOB_"),
            "{unread:?}"
        );
        assert!(world.run.dir.join("steps/s4/land.context").exists());
        assert!(
            job_wait(&JobWaitArgs {
                run: world.run.dir.clone(),
                step: "s4".to_owned(),
                job: "../x".to_owned(),
                transcripts: None,
            })
            .is_err()
        );
    }

    /// Acceptance 6: the keeping function.
    #[test]
    fn a_more_with_a_phase_keeps_it_and_any_other_hand_back_removes_it() {
        let temp = tempfile::tempdir().expect("tmp"); // lint-tempfile-dir: ok a disposable step directory
        let file = temp.path().join("next-phase");
        let next = NextPhase::parse("round 3 fix (start at finding 2)").expect("phase");
        keep_next_phase(temp.path(), Verdict::More, Some(&next)).expect("keep");
        assert_eq!(
            fs::read_to_string(&file).expect("file"),
            "round 3 fix\nstart at finding 2\n"
        );
        keep_next_phase(temp.path(), Verdict::Agreed, Some(&next)).expect("remove");
        assert!(!file.exists());
        keep_next_phase(temp.path(), Verdict::More, Some(&next)).expect("keep");
        keep_next_phase(temp.path(), Verdict::More, None).expect("remove");
        assert!(!file.exists());
        keep_next_phase(temp.path(), Verdict::Merged, None).expect("nothing to remove");
    }

    const TEMPLATE: &str = "{{description}}: {{start_line}}\n";

    fn brief(world: &World, why: Option<&str>, set: &[&str]) -> Result<String, String> {
        let template = world.scratch().join("owner.md");
        fs::write(&template, TEMPLATE).expect("template");
        let args = BriefArgs {
            run: world.run.dir.clone(),
            step: "s4".to_owned(),
            work: None,
            role: "owner".to_owned(),
            template,
            why: why.map(str::to_owned),
            number: None,
            context_file: None,
            findings_file: None,
            values: set.iter().map(|value| (*value).to_owned()).collect(),
            size: None,
            reviewer: None,
        };
        let outcome = steps::brief_at(&args, Some("/tmp/x/larch/58.1.0"))?;
        let path = outcome.lines[0].strip_prefix("brief ").expect("brief line");
        Ok(fs::read_to_string(path).expect("brief file"))
    }

    fn keep(world: &World, text: &str) {
        let next = NextPhase::parse(text).expect("phase");
        keep_next_phase(&world.run.dir.join("steps/s4"), Verdict::More, Some(&next)).expect("keep");
    }

    fn age(path: &Path, seconds_ago: u64) {
        let time = SystemTime::now() - Duration::from_secs(seconds_ago);
        fs::File::options()
            .write(true)
            .open(path)
            .expect("open")
            .set_modified(time)
            .expect("mtime");
    }

    /// Acceptance 7 and 8: start lines from `next-phase`, the refused
    /// `--set start_line`, a stale file ignored, and the reasons.
    fn successors(kind: ForgeKind) {
        let n = names(kind);
        let world = world(kind, 2, StepState::Review, true);
        let dir = world.run.dir.join("steps/s4");
        let pr = format!("{}{}9", n.app, n.change);
        keep(&world, "round 2 fix (start at finding 2)");
        let text = brief(&world, Some("more context 251000"), &[]).expect("more");
        let expected = NextPhase::parse("round 2 fix (start at finding 2)")
            .expect("phase")
            .start_line(
                &dir.display().to_string(),
                std::slice::from_ref(&pr),
                &[HEAD.to_owned()],
            );
        assert_eq!(text, format!("s4 own: {expected}\n"));
        assert!(expected.starts_with("The step is in review, at round 2, its fix next"));
        assert_eq!(
            notes(&world.run, "s4", "own "),
            ["own 1: more context 251000"]
        );
        assert!(dir.join("brief-own.md").exists());

        for phase in [
            "implement the docs",
            "first review: CI was slow",
            "round 3 triage",
            "round 3 check",
        ] {
            keep(&world, phase);
            let text = brief(&world, Some("more"), &[]).expect(phase);
            let expected = NextPhase::parse(phase).expect("phase").start_line(
                &dir.display().to_string(),
                std::slice::from_ref(&pr),
                &[HEAD.to_owned()],
            );
            assert!(
                text.ends_with(&format!(": {expected}\n")),
                "{phase}: {text}"
            );
        }
        assert_eq!(notes(&world.run, "s4", "own ").len(), 5);
        assert_eq!(
            brief(&world, Some("more"), &["start_line=go on"]).map(|_| ()),
            Err(format!(
                "the start line comes from {} under --why more: drop --set start_line",
                dir.join("next-phase").display()
            ))
        );

        // `--why stale`: a file older than another owner's brief is past.
        keep(&world, "implement the tests");
        age(&dir.join("next-phase"), 3_600);
        let stale = brief(&world, Some("stale"), &[]).expect("stale");
        assert!(
            stale.ends_with(": In review at round 1: continue at that round.\n"),
            "{stale}"
        );
        keep(&world, "implement the tests");
        for name in crate::implement_epic_commands::file_names(&dir) {
            if name.starts_with("brief-own") {
                age(&dir.join(name), 60);
            }
        }
        let late = brief(&world, Some("stale"), &[]).expect("late");
        assert!(late.contains("with this left: the tests."), "{late}");
        // Any other reason reads the state.
        let other = brief(&world, Some("conflict"), &[]).expect("conflict");
        assert!(
            other.ends_with(": In review at round 1: continue at that round.\n"),
            "{other}"
        );

        // Reasons: a word then free words, never a colon.
        assert_eq!(
            brief(&world, Some("other: x"), &[]),
            Err("write the word alone: --why other x".to_owned())
        );
        assert!(brief(&world, None, &[]).is_err());
        let owners = notes(&world.run, "s4", "own ");
        assert_eq!(owners.last().map(String::as_str), Some("own 8: conflict"));
    }

    #[test]
    fn successors_start_at_the_phase_named_on_github() {
        successors(ForgeKind::GitHub);
    }

    #[test]
    fn successors_start_at_the_phase_named_on_gitlab() {
        successors(ForgeKind::GitLab);
    }

    #[test]
    fn a_new_steps_first_owner_gives_no_reason_and_its_brief_makes_a_predecessor() {
        let world = world(ForgeKind::GitHub, 2, StepState::Todo, false);
        let text = brief(&world, None, &[]).expect("first owner");
        assert_eq!(text, "s4 own: New step: start at the default branch.\n");
        assert_eq!(log(&world.run, "s4"), "");
        assert_eq!(
            brief(&world, None, &[]),
            Err("this step has a predecessor: pass --why <reason>".to_owned())
        );
        let second = brief(&world, Some("stuck"), &[]).expect("second owner");
        assert!(second.starts_with("s4 own 2: "), "{second}");
        assert_eq!(notes(&world.run, "s4", "own "), ["own 2: stuck"]);
    }

    #[test]
    fn an_implement_phase_with_no_pr_looks_for_one() {
        let world = world(ForgeKind::GitHub, 2, StepState::Doing, false);
        keep(&world, "implement the parser");
        let text = brief(&world, Some("more"), &[]).expect("more");
        assert!(
            text.ends_with("look on the forge for an open PR of the issue and its branch, and go on at that branch, its What is left and git log read first; with none, as for a new step.\n"),
            "{text}"
        );
    }

    /// Acceptance 9: protocol 1 on the resumed version-58 fixture, with
    /// version 58's owner brief.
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
        // Protocol 2's limits are never read.
        set_test_var("LARCH_IMPLEMENT_EPIC_FIXER_CONTEXT", "x");

        // `context`: one limit, `CONTEXT`, and no note.
        let dir = world.scratch().join("t");
        agent(
            &dir,
            "o1",
            "s2 own",
            Some((200_000, "2026-01-02T00:00:00Z")),
            None,
            None,
        );
        let read = |description: &str| {
            context(&ContextArgs {
                run: run.dir.clone(),
                description: Some(description.to_owned()),
                step: None,
                transcripts: Some(dir.clone()),
                driver: false,
            })
            .map(|outcome| outcome.lines)
        };
        assert_eq!(read("s2 own"), Ok(vec!["hand-back 200000 1".to_owned()]));
        assert_eq!(
            read_context(&run, "s2", &dir),
            Err("context --step is protocol 2's; pass --description".to_owned())
        );
        assert!(
            job_wait(&JobWaitArgs {
                run: run.dir.clone(),
                step: "s2".to_owned(),
                job: "ci".to_owned(),
                transcripts: Some(dir.clone()),
            })
            .is_err()
        );
        assert_eq!(log(&run, "s2"), "");

        // `brief` with version 58's owner brief: today's reasons, start line and log.
        let template = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../skills/implement-epic/references/owner.md");
        let owner = |why: Option<&str>, set: &[&str]| {
            steps::brief(&BriefArgs {
                run: run.dir.clone(),
                step: "s2".to_owned(),
                work: None,
                role: "owner".to_owned(),
                template: template.clone(),
                why: why.map(str::to_owned),
                number: None,
                context_file: None,
                findings_file: None,
                values: set.iter().map(|value| (*value).to_owned()).collect(),
                size: None,
                reviewer: None,
            })
        };
        assert_eq!(
            owner(Some("more context 251000"), &[]).map(|_| ()),
            Err("unknown owner reason `more context 251000`".to_owned())
        );
        assert_eq!(
            owner(None, &[]).map(|_| ()),
            Err("this step has a predecessor: pass why=<reason>".to_owned())
        );
        // A `next-phase` file means nothing to protocol 1.
        let step_dir = run.dir.join("steps/s2");
        let next = NextPhase::parse("implement the docs").expect("phase");
        keep_next_phase(&step_dir, Verdict::More, Some(&next)).expect("keep");
        let printed = lines(owner(Some("more"), &[]));
        assert_eq!(printed[1], "description s2 own");
        let text = fs::read_to_string(step_dir.join("brief-own.md")).expect("brief");
        assert!(
            text.contains("**Start**: In review at round 1: continue at that round."),
            "{text}"
        );
        let printed = lines(owner(Some("stale"), &["start_line=go on"]));
        assert_eq!(printed[1], "description s2 own 2");
        let text = fs::read_to_string(step_dir.join("brief-own-2.md")).expect("brief");
        assert!(text.contains("**Start**: go on"), "{text}");
        let logged: Vec<String> = log(&run, "s2")
            .lines()
            .map(|line| line.splitn(3, ' ').nth(2).unwrap_or_default().to_owned())
            .collect();
        assert_eq!(logged, ["own 1: more", "own 2: stale"]);
    }

    #[test]
    fn protocol_one_keeps_version_58s_context_and_briefs_on_github() {
        protocol_one(ForgeKind::GitHub);
    }

    #[test]
    fn protocol_one_keeps_version_58s_context_and_briefs_on_gitlab() {
        protocol_one(ForgeKind::GitLab);
    }

    /// #9164 acceptance 6: `brief --size` opens the context with the size
    /// line under protocol 2, refuses a bad size and protocol 1, and writes
    /// no brief when it refuses.
    #[test]
    fn brief_size_opens_the_context_under_protocol_two() {
        let sized = |protocol: u8, size: Option<&str>, context: Option<&str>| {
            let world = world(ForgeKind::GitHub, protocol, StepState::Todo, false);
            let template = world.scratch().join("owner.md");
            fs::write(&template, "{{context}}").expect("template");
            let context_file = context.map(|text| {
                let path = world.scratch().join("context.md");
                fs::write(&path, text).expect("context");
                path
            });
            let args = BriefArgs {
                run: world.run.dir.clone(),
                step: "s4".to_owned(),
                work: None,
                role: "owner".to_owned(),
                template,
                why: None,
                number: None,
                context_file,
                findings_file: None,
                values: Vec::new(),
                size: size.map(str::to_owned),
                reviewer: None,
            };
            let brief = world.run.dir.join("steps/s4/brief-own.md");
            let result = steps::brief_at(&args, Some("/tmp/x/larch/58.1.0"))
                .map(|_| fs::read_to_string(&brief).expect("brief file"));
            if result.is_err() {
                assert!(!brief.exists(), "a refused brief writes no file");
            }
            result
        };
        assert_eq!(
            sized(2, Some("400 changed lines"), Some("parser first\n")),
            Ok("size: 400 changed lines\nparser first\n".to_owned())
        );
        assert_eq!(
            sized(2, Some("400 changed lines"), None),
            Ok("size: 400 changed lines\n".to_owned())
        );
        assert_eq!(
            sized(2, None, Some("parser first\n")),
            Ok("parser first\n".to_owned())
        );
        for bad in ["400\tlines", "400 | lines", "400\nlines", " "] {
            assert!(sized(2, Some(bad), None).is_err(), "{bad:?}");
        }
        assert_eq!(
            sized(1, Some("400 changed lines"), None),
            Err("brief --size is protocol 2's".to_owned())
        );
    }
}
