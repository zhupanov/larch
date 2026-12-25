//! A scripted protocol-2 session agent (#9208 acceptances 3, 4 and 6) on
//! both fake forges: it follows `references/v2/session.md`, each step through
//! the verbs as their command lines, the session agent's judgment and the
//! owners' hand-backs played by the test. A late owner is asked to stop and
//! its `more` recorded, with no second owner while its call runs; a reply
//! with no file is recorded in form, or gets a successor `--why stale` once
//! its fixer's file is there; and a `stuck split` hand-back ends with the
//! parts filed once each and a successor on part 1, its note kept whole so
//! `close` still waits for part 2. A step in review gets an owner at its
//! round with no `step start`, and an owner's landing that left an approval
//! lifted ends the session `blocked`.
#[cfg(test)]
mod scripted_session_tests {
    use super::super::approvals_restore::approvals_restore_tests::killed_lift;
    use super::super::{World, block_on, names, reviewed_for};
    use crate::implement_epic_commands::{
        COUNTED_FILE, ImplementEpicCommand, LIMIT_FILE, Outcome, Run, allowance,
        binding::Pace,
        dispatch,
        ledger::{RUN_TSV, read_pairs},
        steps,
        watching::{EXIT_LATE, watch_once},
    };
    use clap::Parser;
    use larch_core::implement_epic::{
        forge::ForgeKind,
        limit::RunLimit,
        settings::Settings,
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::{fmt::Write as _, fs, path::Path};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const ROOT: &str = "/plugins/larch/59.0.0";
    const SENTENCE: &str = "I ran out of room before writing the hand-back.";
    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    /// The shipped session agent's brief, the one this script follows.
    fn session_brief() -> String {
        fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../skills/implement-epic/references/v2/session.md"),
        )
        .expect("session brief")
    }

    /// The brief's bullet that starts with `start`, one line.
    fn bullet(start: &str) -> String {
        session_brief()
            .lines()
            .find(|line| line.starts_with(start))
            .unwrap_or_else(|| panic!("the brief has no bullet `{start}`"))
            .to_owned()
    }

    /// One command line of `implement-epic`.
    #[derive(Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    fn owner_template() -> String {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../skills/implement-epic/references/v2/owner.md")
            .display()
            .to_string()
    }

    /// One verb as its command line, refused or not.
    fn run(argv: &[&str]) -> Result<Outcome, String> {
        let line =
            Line::try_parse_from(std::iter::once("implement-epic").chain(argv.iter().copied()))
                .unwrap_or_else(|error| panic!("{argv:?}: {error}"));
        match line.verb {
            ImplementEpicCommand::Brief(brief) => steps::brief_at(&brief, Some(ROOT)),
            verb => dispatch(verb),
        }
    }

    /// One verb as its command line.
    fn verb(argv: &[&str]) -> Outcome {
        run(argv).unwrap_or_else(|error| panic!("{argv:?}: {error}"))
    }

    /// [`run`], which must refuse: its why.
    fn refused(argv: &[&str]) -> String {
        match run(argv) {
            Err(why) => why,
            Ok(outcome) => panic!("{argv:?} ran: {:?}", outcome.lines),
        }
    }

    /// [`verb`], which must exit 0.
    fn ok(argv: &[&str]) -> Vec<String> {
        let outcome = verb(argv);
        assert_eq!(outcome.code, 0, "{argv:?}: {:?}", outcome.lines);
        outcome.lines
    }

    /// A protocol-2 run of `steps`, each a `todo` issue step on its own issue
    /// `<app>#<n>`, a child of the epic.
    struct Session {
        world: World,
        run: String,
        kind: ForgeKind,
    }

    impl Session {
        fn new(kind: ForgeKind, steps: &[(&str, u32)]) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.forge.add_project(n.app);
            world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
            let mut table = Vec::new();
            for (name, number) in steps {
                let issue = format!("{}#{number}", n.app);
                world
                    .forge
                    .add_issue(&issue, &format!("Leaf {number}"), "A leaf.\n");
                world
                    .forge
                    .state()
                    .issues
                    .get_mut(&issue)
                    .expect("child")
                    .parent = Some(n.epic.to_owned());
                table.push(Step::new(name, StepKind::Issue, Some(&issue)));
            }
            world.run.write("protocol", "2\n").expect("protocol");
            let mut table = StateTable::new(table);
            table.protocol = 2;
            world.run.save_table(&table).expect("table");
            world.keep_installation();
            let run = world.run.dir.display().to_string();
            Self { world, run, kind }
        }

        /// The step in `review` at PR `<app>#<number>`, its head [`HEAD`],
        /// as an earlier session left it; returns the PR.
        fn in_review(&self, step: &str, number: u32) -> String {
            let n = names(self.kind);
            let pr = format!("{}{}{number}", n.app, n.change);
            self.world.forge.add_change(&pr, "leaf", HEAD);
            let mut table = self.world.run.table().expect("table");
            let row = table.get_mut(step).expect("step");
            row.state = StepState::Review;
            row.mr = vec![pr.clone()];
            row.head = vec![HEAD.to_owned()];
            self.world.run.save_table(&table).expect("table");
            pr
        }

        /// `review <step>`, a review owner as the brief says: `step review`,
        /// `round-fetch`, `brief --why`, `deadline`, and the Agent call's
        /// description, which this returns. No `step start`.
        fn review_owner(&self, step: &str, why: &str) -> String {
            ok(&["step", "--run", &self.run, "review", step]);
            ok(&["round-fetch", "--run", &self.run, "--step", step]);
            let template = owner_template();
            let printed = ok(&[
                "brief",
                "--run",
                &self.run,
                "--step",
                step,
                "--role",
                "owner",
                "--template",
                &template,
                "--why",
                why,
            ]);
            ok(&["deadline", "--run", &self.run, "--step", step, "--ci"]);
            printed[1]
                .strip_prefix("description ")
                .expect("description")
                .to_owned()
        }

        fn next(&self) -> Vec<String> {
            ok(&["next", "--run", &self.run])
        }

        fn dir(&self, step: &str) -> std::path::PathBuf {
            self.world.run.step_dir(step).expect("step dir")
        }

        /// `start <step> issue`, as the brief says: `brief` (with `--why` for
        /// a successor), `step start`, `deadline`, and the Agent call's
        /// description, which this returns.
        fn start_owner(&self, step: &str, why: Option<&str>) -> String {
            let template = owner_template();
            let mut argv = vec![
                "brief",
                "--run",
                &self.run,
                "--step",
                step,
                "--role",
                "owner",
                "--template",
                &template,
            ];
            if let Some(why) = why {
                argv.extend(["--why", why]);
            }
            let printed = ok(&argv);
            assert!(printed[0].starts_with("brief "), "{printed:?}");
            assert_eq!(printed[2], "model opus", "{printed:?}");
            ok(&["step", "--run", &self.run, "start", step]);
            ok(&["deadline", "--run", &self.run, "--step", step, "--ci"]);
            printed[1]
                .strip_prefix("description ")
                .expect("description")
                .to_owned()
        }

        /// `watch --run $RUN` once, at `ahead` seconds from now.
        fn watch(&self, ahead: i64) -> Outcome {
            let now = jiff::Timestamp::now().as_second();
            block_on(watch_once(
                &self.world.run,
                &Pace::fake(now + ahead),
                &Settings {
                    await_seconds: 0,
                    ..Settings::default()
                },
                None,
                false,
            ))
            .expect("watch")
        }

        /// A full protocol-2 hand-back of `verdict` for `step` with no PR,
        /// `extra` replacing the form's lines of the same keys.
        fn handback(step: &str, verdict: &str, extra: &[(&str, &str)]) -> String {
            let mut fields = vec![
                ("step", step),
                ("verdict", verdict),
                ("mr", "-"),
                ("head", "-"),
                ("merged", "-"),
                ("landing", "-"),
                ("approvals", "none"),
                ("done_by", "-"),
                ("red_after", "0"),
                ("risk", "-"),
                ("reviewers", "-"),
                ("contested", "0"),
                ("settled", "-"),
                ("rounds", "0"),
                ("blocking", "-"),
                ("other", "-"),
                ("capped", "0"),
                ("decided_alone", "0"),
                ("escalate", "none"),
                ("found", "none"),
                ("next", "-"),
                ("left", "none"),
            ];
            for (key, value) in extra {
                if let Some(field) = fields.iter_mut().find(|(k, _)| k == key) {
                    field.1 = value;
                }
            }
            let mut text = String::new();
            for (key, value) in fields {
                let _ = writeln!(text, "{key}: {value}");
            }
            text
        }

        fn more(step: &str) -> String {
            Self::handback(step, "more", &[("next", "first review")])
        }

        /// The owner writes its hand-back file, as its brief says.
        fn hand_back(&self, step: &str, text: &str) {
            fs::write(self.dir(step).join("handback.md"), text).expect("handback");
        }

        /// The reply of an owner's Agent call that came with no hand-back,
        /// written unchanged to `<run>/reply-<step>.md`, then `record
        /// --reply`.
        fn record_reply(&self, step: &str, reply: &str) -> Vec<String> {
            let path = self.world.run.dir.join(format!("reply-{step}.md"));
            fs::write(&path, reply).expect("reply");
            let path = path.display().to_string();
            ok(&[
                "record", "--run", &self.run, "--step", step, "--reply", &path,
            ])
        }
    }

    /// Acceptance 3: a late owner is asked to stop by a message, never by
    /// `TaskStop`; no second owner starts while its call runs; its `more`
    /// is recorded and only then does a successor start.
    fn late_owner(kind: ForgeKind) {
        let session = Session::new(kind, &[("s4", 4)]);
        assert_eq!(session.next(), ["start s4 issue", "go"]);
        assert_eq!(session.start_owner("s4", None), "s4 own");
        assert_eq!(session.next(), ["wait"]);

        // Past its deadline with no hand-back: `late`.
        let late = session.watch(3 * 3600);
        assert_eq!(late.code, EXIT_LATE, "{:?}", late.lines);
        assert!(late.lines[0].starts_with("late s4 "), "{:?}", late.lines);
        // The brief's stop: 10 more minutes, which would name a hand-back
        // that is there, a `stop:` message to `s4 own` (the harness's
        // SendMessage, outside this test), and no successor before its call
        // has returned. The brief must say so.
        let stop = session_brief()
            .lines()
            .find(|line| line.starts_with("- On `deadline <step> <time>`, send the owner"))
            .expect("the late-owner stop")
            .to_owned();
        for said in [
            "`SendMessage` to `<step> own`",
            "`stop: past your deadline, your log's last line <line>: hand back more now`",
            "Start no successor before its Agent call has returned",
        ] {
            assert!(stop.contains(said), "{said}: {stop}");
        }
        assert!(!session.dir("s4").join("handback.md").exists());
        let more = ok(&[
            "deadline",
            "--run",
            &session.run,
            "--step",
            "s4",
            "--minutes",
            "10",
        ]);
        assert!(more[0].starts_with("deadline s4 "), "{more:?}");
        // No successor while the first owner's call runs.
        assert_eq!(session.next(), ["wait"]);
        assert!(!session.dir("s4").join("brief-own-2.md").exists());

        // The stopped owner hands back `more`; the watcher sees it.
        session.hand_back("s4", &Session::more("s4"));
        let seen = session.watch(0);
        assert_eq!(seen.lines, ["handback s4"]);
        let recorded = ok(&["record", "--run", &session.run, "--step", "s4"]);
        assert_eq!(
            recorded.last().map(String::as_str),
            Some("next more"),
            "{recorded:?}"
        );
        // Only now a successor, `--why stale` for one asked to stop.
        assert_eq!(session.next(), ["start s4 issue", "go"]);
        assert_eq!(session.start_owner("s4", Some("stale")), "s4 own 2");
        assert_eq!(session.next(), ["wait"]);
    }

    #[test]
    fn a_late_owner_is_asked_to_stop_and_its_more_recorded_on_both_forges() {
        for kind in KINDS {
            late_owner(kind);
        }
    }

    /// Acceptance 4: a reply in form is recorded from `reply-<step>.md`; one
    /// out of form, with a fixer still able to push, waits for the fixer's
    /// file, then gets a successor `--why stale`.
    fn replies(kind: ForgeKind) {
        let session = Session::new(kind, &[("s4", 4), ("s5", 5)]);
        assert_eq!(session.next(), ["start s4 issue", "start s5 issue", "go"]);
        assert_eq!(session.start_owner("s4", None), "s4 own");
        assert_eq!(session.start_owner("s5", None), "s5 own");

        // s4's call returned with its hand-back as the reply, no file.
        let printed = session.record_reply("s4", &Session::more("s4"));
        assert_eq!(printed, ["form s4 more", "next more"]);
        assert_eq!(
            fs::read_to_string(session.dir("s4").join("handback.md")).expect("file"),
            Session::more("s4")
        );

        // s5's call returned a sentence while its fixer may still push.
        // The owner logged its fixer's start, as its brief says.
        ok(&[
            "log",
            "--run",
            &session.run,
            "--step",
            "s5",
            "--phase",
            "start",
            "--text",
            "s5 fix 2",
        ]);
        assert_eq!(
            session.record_reply("s5", SENTENCE),
            [
                format!("no-handback s5: `{SENTENCE}` is not `key: value`"),
                "fixer s5 fix 2 may run".to_owned(),
            ]
        );
        // The late-owner path: no successor yet.
        assert!(!session.dir("s5").join("brief-own-2.md").exists());
        // Once the fixer's file is there, the same record starts one.
        fs::write(session.dir("s5").join("fixer-2.md"), "fixed: 2\n").expect("fixer file");
        assert_eq!(
            session.record_reply("s5", SENTENCE),
            [
                format!("no-handback s5: `{SENTENCE}` is not `key: value`"),
                "successor s5 why=stale".to_owned(),
            ]
        );
        assert_eq!(session.start_owner("s5", Some("stale")), "s5 own 2");
    }

    #[test]
    fn a_reply_with_no_file_is_recorded_or_waits_for_its_fixer_on_both_forges() {
        for kind in KINDS {
            replies(kind);
        }
    }

    /// Acceptance 6: a `stuck split` hand-back with a valid file ends with
    /// the parts filed once each and a successor on part 1.
    fn split(kind: ForgeKind) {
        let session = Session::new(kind, &[("s4", 4)]);
        assert_eq!(session.start_owner("s4", None), "s4 own");
        let dir = session.dir("s4");
        fs::write(
            dir.join("split.md"),
            "## 1. The parser\nneeds: -\n- it parses\n\n## 2. The verb\nneeds: 1\n- it files\n",
        )
        .expect("split");
        fs::write(
            dir.join("part-2.md"),
            "Part 2 of #4, split at its start (over the plan's size: 900 lines against 400 changed lines)\n\nIt changes one thing.\n",
        )
        .expect("part 2");
        let file = dir.join("split.md").display().to_string();
        let escalate = format!("stuck split {file}");
        session.hand_back(
            "s4",
            &Session::handback("s4", "escalate", &[("escalate", &escalate)]),
        );
        assert_eq!(session.watch(0).lines, ["handback s4"]);
        let recorded = ok(&["record", "--run", &session.run, "--step", "s4"]);
        assert!(
            recorded.contains(&format!("escalate {escalate}")),
            "{recorded:?}"
        );
        assert_eq!(recorded.last().map(String::as_str), Some("next escalate"));

        let created = |session: &Session| {
            session
                .world
                .forge
                .state()
                .calls
                .iter()
                .filter(|call| call.starts_with("create-issue "))
                .count()
        };
        let split = ok(&["split-start", "--run", &session.run, "--step", "s4"]);
        assert_eq!(
            split.last().map(String::as_str),
            Some("split s4 2 parts"),
            "{split:?}"
        );
        assert_eq!(created(&session), 1);
        // A run again files nothing more.
        let again = ok(&["split-start", "--run", &session.run, "--step", "s4"]);
        assert_eq!(
            again.last().map(String::as_str),
            Some("split s4 2 parts"),
            "{again:?}"
        );
        assert_eq!(created(&session), 1);
        // The successor works part 1, the step itself.
        assert_eq!(session.start_owner("s4", Some("stuck split")), "s4 own 2");
        // Part 2 waits for part 1, whose owner is under way.
        assert_eq!(session.next(), ["wait"]);
        let note = session
            .world
            .run
            .table()
            .expect("table")
            .get("s4")
            .expect("s4")
            .note
            .clone();
        assert!(note.contains("left: parts s4-p2"), "{note}");

        // Part 1 merges with its Done-when unmet: the brief appends what is
        // left to the note, which keeps the split, so `close` still waits
        // for part 2.
        assert!(
            bullet("- `close <step>`").contains("'note=<its note>; left: <what>'"),
            "the close line appends"
        );
        let mut table = session.world.run.table().expect("table");
        table.get_mut("s4").expect("s4").state = StepState::Merged;
        session.world.run.save_table(&table).expect("table");
        let appended = format!("note={note}; left: the docs");
        ok(&["set", "--run", &session.run, "s4", &appended]);
        let kept = session.world.run.table().expect("table");
        let kept = &kept.get("s4").expect("s4").note;
        assert!(
            kept.starts_with(&note) && kept.ends_with("; left: the docs"),
            "{kept}"
        );
        let why = refused(&["step", "--run", &session.run, "close", "s4"]);
        assert!(why.contains("parts s4-p2 not merged"), "{why}");
    }

    #[test]
    fn a_stuck_split_files_its_parts_once_and_a_successor_works_part_one_on_both_forges() {
        for kind in KINDS {
            split(kind);
        }
    }

    /// Finding 17 of #9391's review: the brief's note-append form, filled
    /// in with a rule note that holds double quotes and a `'`, reaches
    /// `set` through a shell as one word.
    #[test]
    fn the_note_append_form_passes_a_rule_note_through_a_shell_whole() {
        let rules = bullet("- `set` replaces the whole note");
        let form = rules
            .split('`')
            .find(|span| span.starts_with("set --run $RUN <step> '"))
            .expect("the note-append form");
        assert!(
            rules.contains("each `'` in the note written `'\\''`"),
            "{rules}"
        );
        let note =
            "\"merge acme/widgets#12 by hand, it's urgent\" (2026-01-02, step s4, answering q3)";
        let line = form
            .replace("set --run $RUN <step> ", "")
            .replace("<its note>", &note.replace('\'', "'\\''"))
            .replace("<what you add>", "left: the docs");
        let printed = std::process::Command::new("/bin/sh") // lint-subprocess-via-runner: ok test-only shell oracle for the brief's quoting
            .arg("-c")
            .arg(format!("printf '%s\\n' {line}"))
            .output()
            .expect("sh");
        assert_eq!(
            String::from_utf8_lossy(&printed.stdout),
            format!("note={note}; left: the docs\n")
        );
    }

    /// Finding 1 of #9391's review: `review <step>` gets an owner at its
    /// round with no `step start`, which refuses a step in review.
    fn review_round(kind: ForgeKind) {
        let review = bullet("- `review <step>`");
        assert!(review.contains("Run no `step start`"), "{review}");
        let session = Session::new(kind, &[("s4", 4)]);
        session.in_review("s4", 51);
        assert_eq!(session.next(), ["review s4", "go"]);
        let why = refused(&["step", "--run", &session.run, "start", "s4"]);
        assert!(why.contains("cannot start from review"), "{why}");
        assert_eq!(session.review_owner("s4", "other"), "s4 own");
        assert_eq!(session.next(), ["wait"]);
        assert_eq!(
            session
                .world
                .run
                .table()
                .expect("table")
                .get("s4")
                .expect("s4")
                .state,
            StepState::Review
        );
    }

    #[test]
    fn a_step_in_review_gets_an_owner_with_no_step_start_on_both_forges() {
        for kind in KINDS {
            review_round(kind);
        }
    }

    /// Finding 3 of #9391's review: an owner's landing that left an
    /// approval lifted records as `landing blocked left-lifted ...` before
    /// `next agreed`, and the brief ends the session `blocked` on that line
    /// rather than landing again.
    fn left_lifted(kind: ForgeKind) {
        let rule = bullet("- `landing blocked left-lifted …`");
        assert!(
            rule.contains("Wind the session down `blocked`") && rule.contains("land nothing more"),
            "{rule}"
        );
        let session = Session::new(kind, &[("s4", 4)]);
        let pr = session.in_review("s4", 51);
        session.review_owner("s4", "other");
        let landing = format!(
            "blocked left-lifted {pr}: rule Security 0 set `rule Security` back to 2; issue not filed"
        );
        let text = Session::handback(
            "s4",
            "agreed",
            &[
                ("mr", &pr),
                ("head", HEAD),
                ("landing", &landing),
                ("risk", "moderate the parser"),
                ("reviewers", "review 1 codex cursor"),
                ("rounds", "2"),
                ("blocking", "1"),
                ("other", "0"),
            ],
        );
        reviewed_for(&session.dir("s4"), &text);
        session.hand_back("s4", &text);
        assert_eq!(session.watch(0).lines, ["handback s4"]);
        let recorded = ok(&["record", "--run", &session.run, "--step", "s4"]);
        assert_eq!(
            recorded,
            [format!("landing {landing}"), "next agreed".to_owned()]
        );
    }

    #[test]
    fn an_owners_left_lifted_landing_ends_the_session_blocked_on_both_forges() {
        for kind in KINDS {
            left_lifted(kind);
        }
    }

    /// The brief's one rule for a session that ends early, and the
    /// pre-launch checkpoint's pointer to it.
    fn ending_early_rule() {
        let rule = bullet("- **Ending early.**");
        for said in [
            "A drain, the tripwire (exit 3 or 4) and a wind-down `blocked`",
            "Let the owners under way hand back",
            "starting no successor",
            "Every step left on the running list that no owner will hand back for in this session is given up with `step --run $RUN give-up <step>`, whatever left it there",
            "one briefed but not yet given its Agent call (a review owner's too, and it gets no Agent call)",
            "one whose `record` was refused (`blocked no review of <head>`)",
            "one whose reply out of form leaves it running (`successor <step> why=stale`)",
            "one a stop question holds",
            "`give-up` takes the step off the running list and changes nothing else: the step keeps its state, PR and round, an issue step `doing` with no PR recorded too, since its owner may have opened one, and a row that holds it still does",
            "A skill step whose agent was never given its Agent call is the one exception: with no PR recorded and nothing in its step directory from an agent of it (no `called`, the file its agent writes before it runs its skill; no `handback.md`; no file its agent keeps; no finish agent's brief), its skill never started, so `give-up` sends it back to `todo`, and the next session's `next` prints `start <step> skill` for it.",
            "One whose agent ran stays `doing`, since its skill may still be running, and the next session's `close <step>` briefs a finish agent.",
            "Name each one's directory in the continuation",
            "`tripwire`, or `blocked`, the line in its why.",
        ] {
            assert!(rule.contains(said), "{said}: {rule}");
        }
        let launch = bullet("- A limited run");
        assert!(
            launch.contains("`step start`s and `step review`s are made")
                && launch.contains("exits 3 or 4, or winds the session down `blocked`")
                && launch.contains("*Ending early*"),
            "{launch}"
        );
        let trip = bullet("- Exit 3 or 4 from `watch` or `checkpoint`");
        assert!(trip.contains("end early (*Ending early*)"), "{trip}");
        let late = bullet("- Late again with no hand-back");
        assert!(
            late.contains("While ending early, start none: give the step up (*Ending early*)"),
            "{late}"
        );
        let refusal = bullet("- Exit 1 is a refusal.");
        assert!(
            refusal
                .contains("while ending early, start none and give the step up (*Ending early*)"),
            "{refusal}"
        );
    }

    /// A continuation of a session that ended early, naming `under_way`'s
    /// directories, and its `continuation` command line.
    fn continuation_naming(session: &Session, under_way: &[&str]) -> Vec<String> {
        let mut stands = "The session ended early.".to_owned();
        for step in under_way {
            let _ = write!(stands, " {} is under way.", session.dir(step).display());
        }
        let path = session.world.run.dir.join("continue.md");
        fs::write(
            &path,
            format!("#### Where the run stands\n{stands}\n#### First\nSee what holds the run.\n#### Instructions\nnone.\n"),
        )
        .expect("continuation");
        vec![
            "continuation".to_owned(),
            "--run".to_owned(),
            session.run.clone(),
            "--file".to_owned(),
            path.display().to_string(),
        ]
    }

    fn state(session: &Session, step: &str) -> StepState {
        session
            .world
            .run
            .table()
            .expect("table")
            .get(step)
            .expect("step")
            .state
    }

    /// Finding 15 of #9391's review: the pass's checkpoint before its Agent
    /// calls prints `approvals left …`. The session winds down `blocked`:
    /// each step briefed is given up, a review owner's too, with no Agent
    /// call, and the continuation it then writes passes the check, which
    /// refuses it while those steps are still on the running list. Finding
    /// 21: the review step given up stays in review, and `next` gives it a
    /// review owner at its round.
    fn left_at_launch(kind: ForgeKind) {
        ending_early_rule();
        let session = Session::new(kind, &[("s4", 4), ("s5", 5)]);
        session.in_review("s5", 51);
        assert_eq!(session.next(), ["start s4 issue", "review s5", "go"]);
        assert_eq!(session.start_owner("s4", None), "s4 own");
        assert_eq!(session.review_owner("s5", "other"), "s5 own");

        // A lift a killed landing left, which the checkpoint can't restore.
        let file = killed_lift(&session.world);
        session
            .world
            .forge
            .state()
            .failing
            .insert("write_approval".to_owned());
        let checkpoint = verb(&["checkpoint", "--run", &session.run]);
        let left = format!("approvals\tleft {} rule Security", file.display());
        assert!(checkpoint.lines.contains(&left), "{:?}", checkpoint.lines);

        // Ending at once leaves both steps running: the check refuses it.
        let keep = continuation_naming(&session, &["s4", "s5"]);
        let keep: Vec<&str> = keep.iter().map(String::as_str).collect();
        let why = refused(&keep);
        assert!(
            why.contains("s4 is still running") && why.contains("s5 is still running"),
            "{why}"
        );

        // The wind-down: each step briefed is given up, no Agent call.
        for step in ["s4", "s5"] {
            ok(&["step", "--run", &session.run, "give-up", step]);
        }
        assert_eq!(ok(&keep), ["continuation ok"]);
        assert_eq!(state(&session, "s4"), StepState::Doing);
        assert_eq!(state(&session, "s5"), StepState::Review);
        // The next pass gives s5 a review owner at its round, no `step start`.
        assert!(
            session.next().contains(&"review s5".to_owned()),
            "{:?}",
            session.next()
        );
    }

    #[test]
    fn approvals_left_at_a_pass_checkpoint_give_its_steps_up_on_both_forges() {
        for kind in KINDS {
            left_at_launch(kind);
        }
    }

    /// `start <step> skill` as the brief's *A skill step* says, up to the
    /// Agent call: `brief --role skill`, then `step start`.
    fn start_skill(session: &Session, step: &str) {
        let template = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../skills/implement-epic/references/v2/skill-step.md")
            .display()
            .to_string();
        let printed = ok(&[
            "brief",
            "--run",
            &session.run,
            "--step",
            step,
            "--role",
            "skill",
            "--template",
            &template,
        ]);
        assert_eq!(
            printed[1],
            format!("description {step} skill"),
            "{printed:?}"
        );
        ok(&["step", "--run", &session.run, "start", step]);
    }

    /// Finding 29 of #9391's review: a limited run's checkpoint before its
    /// Agent calls prints `approvals left …`, and the skill step it briefed
    /// and started is given up with no Agent call. With no PR recorded it
    /// goes back to `todo`, its count kept, and the next session's pass
    /// prints `start k skill` for it; its `step start` counts it no more.
    fn skill_given_up_at_launch(kind: ForgeKind) {
        let session = Session::new(kind, &[]);
        let mut skill = Step::new("k", StepKind::Skill, None);
        skill.note = "skill: release".to_owned();
        let mut table = StateTable::new(vec![skill]);
        table.protocol = 2;
        session.world.run.save_table(&table).expect("table");
        limited(&session.world.run, "2/20260102T030405Z");
        assert_eq!(session.next(), ["start k skill", "go"]);
        start_skill(&session, "k");
        assert_eq!(
            session
                .world
                .run
                .allowance()
                .expect("allowance")
                .expect("limited")
                .counted,
            ["k"]
        );

        // The launch checkpoint winds the session down `blocked`.
        killed_lift(&session.world);
        session
            .world
            .forge
            .state()
            .failing
            .insert("write_approval".to_owned());
        let checkpoint = verb(&["checkpoint", "--run", &session.run]);
        assert!(
            checkpoint
                .lines
                .iter()
                .any(|line| line.starts_with("approvals\tleft ")),
            "{:?}",
            checkpoint.lines
        );
        let keep = continuation_naming(&session, &["k"]);
        let keep: Vec<&str> = keep.iter().map(String::as_str).collect();
        let why = refused(&keep);
        assert!(why.contains("k is still running"), "{why}");
        ok(&["step", "--run", &session.run, "give-up", "k"]);
        assert_eq!(ok(&keep), ["continuation ok"]);
        assert_eq!(state(&session, "k"), StepState::Todo);
        assert_eq!(
            session
                .world
                .run
                .allowance()
                .expect("allowance")
                .expect("limited")
                .counted,
            ["k"],
            "the count stays"
        );

        // The next session's pass starts the skill agent again, at no
        // further cost.
        session.world.forge.state().failing.clear();
        let next = session.next();
        assert!(next.contains(&"start k skill".to_owned()), "{next:?}");
        start_skill(&session, "k");
        assert_eq!(state(&session, "k"), StepState::Doing);
        assert_eq!(
            session
                .world
                .run
                .allowance()
                .expect("allowance")
                .expect("limited")
                .counted,
            ["k"],
            "counted once"
        );
    }

    /// Make `run` the limited run `limit`, as `loop-start --limit` and
    /// `start-run --limit` do.
    fn limited(run: &Run, limit: &str) {
        run.write(LIMIT_FILE, &format!("{limit}\n")).expect("limit");
        run.write(COUNTED_FILE, "").expect("counted");
        let pairs = run.read(RUN_TSV);
        run.write(RUN_TSV, &format!("{pairs}limit\t{limit}\n"))
            .expect("run.tsv");
        let looped = read_pairs(&run.dir.join(RUN_TSV))
            .remove("loop")
            .expect("loop");
        let looped = Path::new(&looped);
        let (n, id) = run.session();
        let row = format!(
            "session\tid\tloop\tlaunched\tcontinuation\tverdict\twhy\n{n}\t{id}\tl\tt\tepic\t-\t-\n"
        );
        fs::write(looped.join("sessions.tsv"), row).expect("ledger");
        fs::write(looped.join(LIMIT_FILE), format!("{limit}\n")).expect("limit");
        allowance::issue(looped, n, RunLimit::parse(limit).ok().as_ref()).expect("issued");
        allowance::note_run(looped, n, &run.dir).expect("noted");
    }

    #[test]
    fn a_skill_step_given_up_at_a_limited_runs_launch_is_started_again_on_both_forges() {
        for kind in KINDS {
            skill_given_up_at_launch(kind);
        }
    }

    /// A finish agent as the brief's `close <step>` line says for a skill
    /// step `doing` that is not finished: `brief --role skill --number <n>`,
    /// no `step start`. Returns the Agent call's description.
    fn brief_finish(session: &Session, step: &str, number: u32) -> String {
        let close = bullet("- `close <step>`:");
        for said in [
            "A skill step `doing` whose `<step dir>/handback.md` does not say `finished: yes` was started by an earlier session and not finished: brief a finish agent instead",
            "`<n>` one more than the highest `brief-skill-<n>.md` in its step directory (2 after `brief-skill.md`)",
            "with no `step start`",
        ] {
            assert!(close.contains(said), "{said}: {close}");
        }
        let template = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../skills/implement-epic/references/v2/skill-step.md")
            .display()
            .to_string();
        let number = number.to_string();
        let printed = ok(&[
            "brief",
            "--run",
            &session.run,
            "--step",
            step,
            "--role",
            "skill",
            "--template",
            &template,
            "--number",
            &number,
        ]);
        printed[1]
            .strip_prefix("description ")
            .unwrap_or_else(|| panic!("{printed:?}"))
            .to_owned()
    }

    /// Finding 30 of #9391's review: a skill step whose agent ran is not
    /// sent back to `todo` when it is given up. `k`'s first agent hands back
    /// `finished: no` and its finish agent is briefed, then the session ends
    /// early before the finish agent's Agent call; `m`'s agent ran but its
    /// `handback.md` is out of form, so `skill-record` refuses it; `n`'s
    /// agent wrote only `called`, its first act, and ended before any other
    /// file, so `skill-record` finds no `handback.md`. Each is given up and
    /// stays `doing` with no PR recorded, and the next session's pass prints
    /// `close` for each, on which a finish agent is briefed, not a new first
    /// agent, and nothing more is counted.
    fn skill_given_up_after_its_agent_ran(kind: ForgeKind) {
        let session = Session::new(kind, &[]);
        let mut first = Step::new("k", StepKind::Skill, None);
        first.note = "skill: release".to_owned();
        let mut second = Step::new("m", StepKind::Skill, None);
        second.note = "skill: publish".to_owned();
        let mut third = Step::new("n", StepKind::Skill, None);
        third.note = "skill: deploy".to_owned();
        let mut table = StateTable::new(vec![first, second, third]);
        table.protocol = 2;
        session.world.run.save_table(&table).expect("table");
        limited(&session.world.run, "3/20260102T030405Z");
        let next = session.next();
        for step in ["k", "m", "n"] {
            let start = format!("start {step} skill");
            assert!(next.contains(&start), "{next:?}");
            start_skill(&session, step);
        }
        assert_eq!(
            session
                .world
                .run
                .allowance()
                .expect("allowance")
                .expect("limited")
                .counted,
            ["k", "m", "n"]
        );

        // k's first agent ends before its skill does; its finish agent is
        // briefed. m's agent writes a hand-back out of form.
        session.hand_back("k", "step: k\nfinished: no\nwaiting for: the release tag\n");
        assert_eq!(
            ok(&["skill-record", "--run", &session.run, "--step", "k"]),
            ["next finish"]
        );
        assert_eq!(brief_finish(&session, "k", 2), "k skill 2");
        session.hand_back("m", "step: m\nfinished: maybe\n");
        let why = refused(&["skill-record", "--run", &session.run, "--step", "m"]);
        assert!(why.contains("finished must be yes or no"), "{why}");
        // n's agent writes `called` first, as its brief says, then ends.
        let template = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../skills/implement-epic/references/v2/skill-step.md"),
        )
        .expect("template");
        assert!(
            template.contains("Your first act, before you run or resume the skill, is to write `{{step_dir}}/called`"),
            "{template}"
        );
        fs::write(session.dir("n").join("called"), "n skill\n").expect("called");
        let why = refused(&["skill-record", "--run", &session.run, "--step", "n"]);
        assert!(why.contains("handback.md"), "{why}");

        // The session ends early: each is given up and stays `doing`.
        for step in ["k", "m", "n"] {
            ok(&["step", "--run", &session.run, "give-up", step]);
            assert_eq!(state(&session, step), StepState::Doing, "{step}");
        }
        assert_eq!(session.world.run.lists().running.len(), 0);

        // The next session's pass closes or finishes each, starting no new
        // first agent, at no further cost.
        let next = session.next();
        assert!(next.contains(&"close k".to_owned()), "{next:?}");
        assert!(next.contains(&"close m".to_owned()), "{next:?}");
        assert!(next.contains(&"close n".to_owned()), "{next:?}");
        assert!(
            !next.iter().any(|line| line.starts_with("start ")),
            "{next:?}"
        );
        assert_eq!(brief_finish(&session, "k", 3), "k skill 3");
        assert_eq!(brief_finish(&session, "m", 2), "m skill 2");
        assert_eq!(brief_finish(&session, "n", 2), "n skill 2");
        assert_eq!(session.world.run.lists().running, ["k", "m", "n"]);
        for step in ["k", "m", "n"] {
            assert_eq!(state(&session, step), StepState::Doing, "{step}");
        }
        assert_eq!(
            session
                .world
                .run
                .allowance()
                .expect("allowance")
                .expect("limited")
                .counted,
            ["k", "m", "n"],
            "counted once"
        );
    }

    #[test]
    fn a_skill_step_given_up_after_its_agent_ran_gets_a_finish_agent_on_both_forges() {
        for kind in KINDS {
            skill_given_up_after_its_agent_ran(kind);
        }
    }

    /// Step `step`'s owner in `transcripts`, with one Opus request of
    /// `output` tokens, and the session agent's Agent call that started it.
    fn costly_owner(transcripts: &Path, step: &str, output: u64) {
        let subagents = transcripts.join("subagents");
        fs::create_dir_all(&subagents).expect("subagents");
        let call =
            serde_json::json!({"type": "tool_use", "name": "Agent", "id": format!("t-{step}")});
        fs::write(
            subagents.join("agent-root.jsonl"),
            serde_json::json!({"type": "assistant", "message": {"content": [call]}}).to_string()
                + "\n",
        )
        .expect("session agent");
        fs::write(
            subagents.join("agent-root.meta.json"),
            serde_json::json!({"description": "session 1"}).to_string(),
        )
        .expect("meta");
        let request = serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-01-01T00:01:00Z",
            "message": {
                "id": format!("m-{step}"),
                "model": "claude-opus-5-5",
                "content": [],
                "usage": {"input_tokens": 0, "output_tokens": output},
            },
        });
        fs::write(
            subagents.join(format!("agent-{step}.jsonl")),
            format!("{request}\n"),
        )
        .expect("owner");
        fs::write(
            subagents.join(format!("agent-{step}.meta.json")),
            serde_json::json!({"description": format!("{step} own"), "toolUseId": format!("t-{step}")})
                .to_string(),
        )
        .expect("meta");
    }

    /// Findings 20 to 22 of #9391's review: s3's owner is under way when a
    /// later pass briefs s4 and a review owner for s5, and the checkpoint
    /// before their Agent calls exits 3, the tripwire. The session ends
    /// early: s4 and s5 are given up with no Agent call, s5 staying in
    /// review. s3's call then returns out of form, and `record --reply`
    /// leaves it running with `successor s3 why=stale`: no successor, s3 is
    /// given up too. The continuation, refused while any of them runs, then
    /// passes. Finding 24: s3 has a PR, so it stays `doing`, and its next
    /// owner's brief goes on at the PR's branch.
    fn tripped_at_launch(kind: ForgeKind) {
        ending_early_rule();
        let session = Session::new(kind, &[("s3", 3), ("s4", 4), ("s5", 5)]);
        // s4 and s5 join the plan after s3's owner starts.
        let mut table = session.world.run.table().expect("table");
        let later: Vec<Step> = table.steps.drain(1..).collect();
        session.world.run.save_table(&table).expect("table");
        assert_eq!(session.next(), ["start s3 issue", "go"]);
        assert_eq!(session.start_owner("s3", None), "s3 own");
        let mut table = session.world.run.table().expect("table");
        // An earlier `more` hand-back of s3's owner recorded its PR.
        let pr = format!("{}{}31", names(kind).app, names(kind).change);
        table.get_mut("s3").expect("s3").mr = vec![pr.clone()];
        table.steps.extend(later);
        session.world.run.save_table(&table).expect("table");
        session.in_review("s5", 51);

        // The next pass: s4's start and s5's review owner, briefed.
        assert_eq!(session.next(), ["start s4 issue", "review s5", "go"]);
        assert_eq!(session.start_owner("s4", None), "s4 own");
        assert_eq!(session.review_owner("s5", "other"), "s5 own");

        // s3's owner has cost 125 dollars, over the 100-dollar tripwire.
        let transcripts = session.world.scratch().join("transcripts");
        costly_owner(&transcripts, "s3", 6_250_000);
        let transcripts = transcripts.display().to_string();
        let tripped = verb(&[
            "checkpoint",
            "--run",
            &session.run,
            "--transcripts",
            &transcripts,
        ]);
        assert_eq!(tripped.code, 3, "{:?}", tripped.lines);

        // Ending early: s4 and s5 are given up, with no Agent call, each
        // staying under way, so the continuation names them and s3.
        let keep = continuation_naming(&session, &["s3", "s4", "s5"]);
        let keep: Vec<&str> = keep.iter().map(String::as_str).collect();
        for step in ["s4", "s5"] {
            ok(&["step", "--run", &session.run, "give-up", step]);
        }
        let why = refused(&keep);
        assert!(why.contains("s3 is still running"), "{why}");
        assert!(
            !why.contains("s4 is still") && !why.contains("s5 is still"),
            "{why}"
        );

        // s3's call returns out of form: no successor, s3 is given up.
        assert_eq!(
            session.record_reply("s3", SENTENCE),
            [
                format!("no-handback s3: `{SENTENCE}` is not `key: value`"),
                "successor s3 why=stale".to_owned(),
            ]
        );
        assert_eq!(refused(&keep), why, "still running after the reply");
        ok(&["step", "--run", &session.run, "give-up", "s3"]);
        assert_eq!(ok(&keep), ["continuation ok"]);
        assert_eq!(state(&session, "s3"), StepState::Doing);
        assert_eq!(state(&session, "s4"), StepState::Doing);
        assert_eq!(state(&session, "s5"), StepState::Review);
        assert!(!session.dir("s3").join("brief-own-2.md").exists());
        let next = session.next();
        assert!(
            next.contains(&"start s3 issue".to_owned()) && next.contains(&"review s5".to_owned()),
            "{next:?}"
        );
        // The next session's owner of s3 goes on at its PR's branch.
        let template = owner_template();
        let printed = ok(&[
            "brief",
            "--run",
            &session.run,
            "--step",
            "s3",
            "--role",
            "owner",
            "--template",
            &template,
            "--why",
            "session",
        ]);
        let path = printed[0].strip_prefix("brief ").expect("brief line");
        let brief = fs::read_to_string(path).expect("brief");
        assert!(
            brief.contains(&format!(
                "PR {pr}: continue the implementation on its branch."
            )),
            "{brief}"
        );
        assert!(
            !brief.contains("New step: start at the default branch."),
            "{brief}"
        );
    }

    #[test]
    fn a_tripwire_at_a_pass_checkpoint_gives_its_steps_up_on_both_forges() {
        for kind in KINDS {
            tripped_at_launch(kind);
        }
    }

    /// Finding 25 of #9391's review: in a drain, an owner late again with
    /// no hand-back gets a question row holding its step, which the drain
    /// count skips. Its step is given up: it keeps its PR and stays held,
    /// `next` starts no successor, and the continuation, refused while the
    /// step is on the running list, passes.
    fn late_in_a_drain(kind: ForgeKind) {
        ending_early_rule();
        let session = Session::new(kind, &[("s4", 4)]);
        assert_eq!(session.start_owner("s4", None), "s4 own");
        let pr = format!("{}{}41", names(kind).app, names(kind).change);
        let mut table = session.world.run.table().expect("table");
        table.get_mut("s4").expect("s4").mr = vec![pr.clone()];
        session.world.run.save_table(&table).expect("table");
        session
            .world
            .run
            .write("draining", "t\t1\n")
            .expect("draining");
        assert_eq!(session.next(), ["drain 1"]);

        // Late, asked to stop, and late again with no hand-back.
        let late = session.watch(3 * 3600);
        assert_eq!(late.code, EXIT_LATE, "{:?}", late.lines);
        ok(&[
            "deadline",
            "--run",
            &session.run,
            "--step",
            "s4",
            "--minutes",
            "10",
        ]);
        let again = session.watch(4 * 3600);
        assert_eq!(again.code, EXIT_LATE, "{:?}", again.lines);
        assert!(again.lines[0].starts_with("late s4 "), "{:?}", again.lines);
        ok(&["stop-jobs", "--run", &session.run, "--step", "s4"]);
        ok(&[
            "waiting-add",
            "--run",
            &session.run,
            "--kind",
            "question",
            "--holds",
            "s4",
            "--why",
            "Stop s4 own and say when it has.",
        ]);
        assert_eq!(session.next().last().map(String::as_str), Some("drain 0"));

        let keep = continuation_naming(&session, &["s4"]);
        let keep: Vec<&str> = keep.iter().map(String::as_str).collect();
        let why = refused(&keep);
        assert!(why.contains("s4 is still running"), "{why}");
        ok(&["step", "--run", &session.run, "give-up", "s4"]);
        assert_eq!(ok(&keep), ["continuation ok"]);
        assert_eq!(state(&session, "s4"), StepState::Doing);
        let table = session.world.run.table().expect("table");
        assert_eq!(table.get("s4").expect("s4").mr, [pr]);
        let next = session.next();
        assert!(!next.contains(&"start s4 issue".to_owned()), "{next:?}");
        assert_eq!(next.last().map(String::as_str), Some("drain 0"));
        let shown = ok(&["waiting-show", "--run", &session.run]);
        assert!(shown.iter().any(|row| row.contains("s4")), "{shown:?}");
        assert!(!session.dir("s4").join("brief-own-2.md").exists());
    }

    #[test]
    fn a_late_owner_held_by_a_stop_question_in_a_drain_is_given_up_on_both_forges() {
        for kind in KINDS {
            late_in_a_drain(kind);
        }
    }

    /// Finding 25 of #9391's review, round 10: an owner late again in a
    /// drain has usually never handed back, so no PR is recorded for its
    /// step. Given up, the step stays `doing` all the same, off the running
    /// list: the next owner's brief looks for the PR the stopped owner may
    /// have opened rather than starting at the default branch, and the
    /// stopped owner's late `agreed` hand-back, naming that PR, records.
    fn late_with_no_pr_in_a_drain(kind: ForgeKind) {
        let session = Session::new(kind, &[("s4", 4)]);
        assert_eq!(session.start_owner("s4", None), "s4 own");
        session
            .world
            .run
            .write("draining", "t\t1\n")
            .expect("draining");
        assert_eq!(session.next(), ["drain 1"]);
        let late = session.watch(3 * 3600);
        assert_eq!(late.code, EXIT_LATE, "{:?}", late.lines);
        ok(&[
            "deadline",
            "--run",
            &session.run,
            "--step",
            "s4",
            "--minutes",
            "10",
        ]);
        let again = session.watch(4 * 3600);
        assert_eq!(again.code, EXIT_LATE, "{:?}", again.lines);
        ok(&["stop-jobs", "--run", &session.run, "--step", "s4"]);
        ok(&[
            "waiting-add",
            "--run",
            &session.run,
            "--kind",
            "question",
            "--holds",
            "s4",
            "--why",
            "Stop s4 own and say when it has.",
        ]);

        let keep = continuation_naming(&session, &["s4"]);
        let keep: Vec<&str> = keep.iter().map(String::as_str).collect();
        ok(&["step", "--run", &session.run, "give-up", "s4"]);
        assert_eq!(ok(&keep), ["continuation ok"]);
        assert_eq!(state(&session, "s4"), StepState::Doing);
        let table = session.world.run.table().expect("table");
        assert_eq!(table.get("s4").expect("s4").mr, Vec::<String>::new());
        assert_eq!(session.next().last().map(String::as_str), Some("drain 0"));

        // The successor `--why stale`, once the operator confirms the stop,
        // looks for the stopped owner's PR.
        let template = owner_template();
        let printed = ok(&[
            "brief",
            "--run",
            &session.run,
            "--step",
            "s4",
            "--role",
            "owner",
            "--template",
            &template,
            "--why",
            "stale",
        ]);
        let path = printed[0].strip_prefix("brief ").expect("brief line");
        let brief = fs::read_to_string(path).expect("brief");
        assert!(
            brief.contains("An earlier session left the step under way with no PR recorded: look for an open PR and branch of the issue."),
            "{brief}"
        );
        assert!(
            !brief.contains("New step: start at the default branch."),
            "{brief}"
        );

        // The stopped owner's late `agreed` hand-back names the PR it
        // opened, and records.
        let n = names(kind);
        let pr = format!("{}{}41", n.app, n.change);
        session.world.forge.add_change(&pr, "leaf", HEAD);
        let text = Session::handback(
            "s4",
            "agreed",
            &[
                ("mr", &pr),
                ("head", HEAD),
                ("risk", "moderate the parser"),
                ("reviewers", "review 1 codex cursor"),
                ("rounds", "2"),
                ("blocking", "1"),
                ("other", "0"),
            ],
        );
        reviewed_for(&session.dir("s4"), &text);
        session.hand_back("s4", &text);
        let recorded = ok(&["record", "--run", &session.run, "--step", "s4"]);
        assert_eq!(
            recorded.last().map(String::as_str),
            Some("next agreed"),
            "{recorded:?}"
        );
        assert_eq!(state(&session, "s4"), StepState::Agreed);
        let table = session.world.run.table().expect("table");
        assert_eq!(table.get("s4").expect("s4").mr, [pr]);
    }

    #[test]
    fn a_late_owner_with_no_pr_recorded_given_up_in_a_drain_stays_resumable_on_both_forges() {
        for kind in KINDS {
            late_with_no_pr_in_a_drain(kind);
        }
    }

    /// Finding 28 of #9391's review, since protocol 1's removal (#9212 rule
    /// 5): under protocol 1, `step give-up` is refused as removed, and the
    /// table is left as it was.
    fn give_up_under_protocol_1(kind: ForgeKind) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        let mut doing = Step::new("p", StepKind::Issue, Some(&format!("{}#4", n.app)));
        doing.state = StepState::Doing;
        doing.mr = vec![format!("{}{}41", n.app, n.change)];
        let mut review = Step::new("r", StepKind::Issue, Some(&format!("{}#5", n.app)));
        review.state = StepState::Review;
        review.mr = vec![format!("{}{}51", n.app, n.change)];
        review.head = vec![HEAD.to_owned()];
        let mut agreed = review.clone();
        agreed.name = "g".to_owned();
        agreed.issue = Some(format!("{}#6", n.app));
        agreed.state = StepState::Agreed;
        world
            .run
            .save_table(&StateTable::new(vec![doing, review, agreed]))
            .expect("table");
        let run = world.run.dir.display().to_string();
        for step in ["p", "r", "g"] {
            let why = refused(&["step", "--run", &run, "give-up", step]);
            assert!(why.starts_with("protocol 1 was removed in larch "), "{why}");
        }
        let table = world.run.table().expect("table");
        assert_eq!(table.protocol, 1);
        assert_eq!(table.get("p").expect("p").state, StepState::Doing);
        assert_eq!(table.get("r").expect("r").state, StepState::Review);
    }

    #[test]
    fn give_up_under_protocol_1_is_refused_on_both_forges() {
        for kind in KINDS {
            give_up_under_protocol_1(kind);
        }
    }

    /// Finding 26 of #9391's review: in a drain, a review owner's agreed
    /// hand-back with no review is refused (`blocked no review of <head>`),
    /// which leaves its step on the running list and in the drain's count.
    /// No successor starts: the step is given up, stays in review, and the
    /// drain reaches 0 with a continuation the check accepts.
    fn no_review_in_a_drain(kind: ForgeKind) {
        ending_early_rule();
        let session = Session::new(kind, &[("s4", 4)]);
        let pr = session.in_review("s4", 51);
        assert_eq!(session.review_owner("s4", "other"), "s4 own");
        session
            .world
            .run
            .write("draining", "t\t1\n")
            .expect("draining");
        assert_eq!(session.next(), ["drain 1"]);

        let text = Session::handback(
            "s4",
            "agreed",
            &[
                ("mr", &pr),
                ("head", HEAD),
                ("risk", "moderate the parser"),
                ("reviewers", "review 1 codex cursor"),
                ("rounds", "2"),
                ("blocking", "1"),
                ("other", "0"),
            ],
        );
        session.hand_back("s4", &text);
        assert_eq!(session.watch(0).lines, ["handback s4"]);
        let why = refused(&["record", "--run", &session.run, "--step", "s4"]);
        assert!(why.contains(&format!("no review of {HEAD}")), "{why}");
        assert_eq!(session.next(), ["drain 1"]);

        let keep = continuation_naming(&session, &["s4"]);
        let keep: Vec<&str> = keep.iter().map(String::as_str).collect();
        let refusal = refused(&keep);
        assert!(refusal.contains("s4 is still running"), "{refusal}");
        ok(&["step", "--run", &session.run, "give-up", "s4"]);
        assert_eq!(session.next(), ["drain 0"]);
        assert_eq!(ok(&keep), ["continuation ok"]);
        assert_eq!(state(&session, "s4"), StepState::Review);
        assert!(!session.dir("s4").join("brief-own-2.md").exists());
    }

    #[test]
    fn a_refused_no_review_record_in_a_drain_is_given_up_on_both_forges() {
        for kind in KINDS {
            no_review_in_a_drain(kind);
        }
    }
}
