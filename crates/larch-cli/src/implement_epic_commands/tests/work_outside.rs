//! Work the operator orders outside steps (#9184): its briefs and
//! directory, its agents' context, its panel's calls, answers, rounds and
//! cap, and its costs with a checkpoint before each further paid call. On
//! both fake forges, with fake CLIs and fake transcripts.
#[cfg(test)]
mod work_outside_tests {
    use super::super::{World, block_on, names};
    use crate::implement_epic_commands::{
        BriefArgs, ContextArgs, ImplementEpicCommand, Outcome, ReviewCliArgs, WorkRoundArgs,
        checkpoint::checkpoint,
        review_cli::{CallSetup, review_cli},
        steps,
        watching::{EXIT_UNPRICED, context},
        work::work_round,
    };
    use clap::Parser;
    use larch_core::{
        ChildEnvironment,
        implement_epic::{
            cost::{AGENTS_HEADER, cli},
            forge::ForgeKind,
            panel_pins::{PanelPins, Role},
            settings::cli_limits,
            table::{StateTable, Step, StepKind, WaitingKind, WaitingRow},
        },
        reviewer_panel::PanelUsage,
    };
    use serde_json::json;
    use std::{
        ffi::OsString,
        fmt::Write as _,
        fs,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";
    const CHAT: &str = "62455177-16ee-4324-b2cf-32e9af7a640a";
    const ROOT: &str = "/tmp/x/larch/58.1.0";

    /// A protocol-2 run with question `q6` waiting, a step named `q6`, a
    /// fake Codex and a fake Cursor, and a transcripts directory holding the
    /// session agent.
    struct Setup {
        world: World,
        bin: PathBuf,
        record: PathBuf,
        brief: PathBuf,
        inputs: Vec<PathBuf>,
        transcripts: PathBuf,
    }

    fn setup(kind: ForgeKind, protocol: u8) -> Setup {
        setup_with(kind, protocol, "q6")
    }

    /// As [`setup`], with the run's one step named `step`.
    fn setup_with(kind: ForgeKind, protocol: u8, step: &str) -> Setup {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        world
            .forge
            .add_issue(&format!("{}#2", n.app), "The step", "Do it.\n");
        let run = &world.run;
        run.write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        run.save_table(&StateTable::new(vec![Step::new(
            step,
            StepKind::Issue,
            Some(&format!("{}#2", n.app)),
        )]))
        .expect("table");
        run.save_waiting(&[WaitingRow {
            kind: WaitingKind::Question,
            reference: "q6".to_owned(),
            holds: Vec::new(),
            since: "2026-12-01T00:00:00Z".to_owned(),
            why: "Rewrite issues 3 and 4 until the panel agrees".to_owned(),
        }])
        .expect("waiting");
        let scratch = world.scratch().to_path_buf();
        let brief = scratch.join("brief.md");
        fs::write(&brief, "Check the rewritten issues.\n").expect("brief");
        let inputs = ["issue-3.md", "issue-4.md"]
            .iter()
            .map(|name| {
                let path = scratch.join(name);
                fs::write(&path, format!("The text of {name}.\n")).expect("input");
                path
            })
            .collect();
        let setup = Setup {
            bin: scratch.join("bin"),
            record: scratch.join("record"),
            transcripts: scratch.join("transcripts"),
            world,
            brief,
            inputs,
        };
        setup.fake_codex();
        setup.fake_cursor("result: agreed");
        setup.agent("s1", "session 1", 1_000, None, Some("t-work"));
        setup
    }

    impl Setup {
        fn dir(&self) -> PathBuf {
            self.world.run.dir.join("steps/@q6")
        }

        /// A fake Codex: records its arguments, directory and prompt, answers
        /// `<record>.answer`, thread `THREAD`, one turn's usage.
        fn fake_codex(&self) {
            fs::create_dir_all(&self.bin).expect("bin");
            let script = r#"#!/bin/sh
echo "$*" >> 'RECORD.args'
pwd > 'RECORD.pwd'
cat > 'RECORD.stdin'
while [ $# -gt 0 ]; do [ "$1" = --output-last-message ] && out="$2"; shift; done
cp 'RECORD.answer' "$out"
echo '{"type":"thread.started","thread_id":"THREAD"}'
echo '{"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":4,"output_tokens":3}}'
"#
            .replace("RECORD", &self.record.display().to_string())
            .replace("THREAD", THREAD);
            let path = self.bin.join("codex");
            fs::write(&path, script).expect("fake codex");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
            self.codex_says("result: agreed");
        }

        fn codex_says(&self, body: &str) {
            fs::write(
                self.record.with_extension("answer"),
                format!("<<<IMPLEMENT-EPIC-ANSWER\n{body}\nIMPLEMENT-EPIC-ANSWER>>>\n"),
            )
            .expect("answer");
        }

        fn fake_cursor(&self, body: &str) {
            fs::create_dir_all(&self.bin).expect("bin");
            let result = json!({"type": "result", "subtype": "success", "is_error": false,
                "result": format!("<<<IMPLEMENT-EPIC-ANSWER\n{body}\nIMPLEMENT-EPIC-ANSWER>>>"),
                "session_id": CHAT});
            let json = self.record.with_extension("cursor.json");
            fs::write(&json, result.to_string()).expect("cursor answer");
            let script = format!(
                "#!/bin/sh\nif [ \"$2\" = create-chat ]; then echo '{CHAT}'; exit 0; fi\ncat '{}'\n",
                json.display()
            );
            let path = self.bin.join("cursor");
            fs::write(&path, script).expect("fake cursor");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
        }

        /// An agent `agent-<id>` described `description` with one Opus
        /// request reading `tokens`, started by the Agent call `by`, itself
        /// making the Agent call `calls`.
        fn agent(
            &self,
            id: &str,
            description: &str,
            tokens: u64,
            by: Option<&str>,
            calls: Option<&str>,
        ) {
            let subagents = self.transcripts.join("subagents");
            fs::create_dir_all(&subagents).expect("subagents");
            let mut text = String::new();
            let request = json!({
                "type": "assistant",
                "timestamp": "2026-01-01T00:01:00Z",
                "message": {
                    "id": format!("m-{id}"),
                    "model": "claude-opus-5-5",
                    "content": [],
                    "usage": {"input_tokens": tokens, "output_tokens": 10},
                },
            });
            let _ = writeln!(text, "{request}");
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

        fn args(&self, cli: &str, round: u32, attempt: u8) -> ReviewCliArgs {
            ReviewCliArgs {
                run: Some(self.world.run.dir.clone()),
                work: Some("q6".to_owned()),
                cli: Some(cli.to_owned()),
                role: Some("review".to_owned()),
                brief: Some(self.brief.clone()),
                round: Some(round.to_string()),
                attempt: Some(attempt.to_string()),
                inputs: Some(
                    self.inputs
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect::<Vec<_>>()
                        .join(","),
                ),
                ..ReviewCliArgs::default()
            }
        }

        fn call(&self, args: &ReviewCliArgs) -> Result<Outcome, String> {
            self.call_until(args, std::future::pending())
        }

        /// The call's outcome, stopped by `stop`.
        fn call_until(
            &self,
            args: &ReviewCliArgs,
            stop: impl Future<Output = ()> + Send,
        ) -> Result<Outcome, String> {
            let pins = PanelPins::shipped().expect("pins");
            let limits = cli_limits(|_| None).expect("limits");
            let path = format!("{}:/usr/bin:/bin", self.bin.display());
            let environment = [(ChildEnvironment::Path, OsString::from(path))];
            let setup = CallSetup {
                pins: &pins,
                limits: &limits,
                environment: &environment,
                codex_env_key: false,
                codex_route: larch_core::accounts::AccountRoute::Login,
                account: None,
            };
            block_on(review_cli(
                self.world.dyn_forge(),
                &self.world.run,
                args,
                &setup,
                stop,
            ))
        }

        fn checkpoint(&self) -> (Vec<String>, u8) {
            let outcome = block_on(checkpoint(
                self.world.dyn_forge(),
                &self.world.run,
                Some(&self.transcripts),
                false,
                false,
            ))
            .expect("checkpoint");
            (outcome.lines, outcome.code)
        }

        /// A call that must succeed, then the checkpoint after it.
        fn answered(&self, cli: &str, round: u32) -> Vec<String> {
            let outcome = self.call(&self.args(cli, round, 1)).expect("a call");
            assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
            let (lines, code) = self.checkpoint();
            assert_eq!(code, 0, "{lines:?}");
            outcome.lines
        }

        fn round(&self, round: u32, rule: &str, cap_rule: bool) -> Result<Vec<String>, String> {
            work_round(&WorkRoundArgs {
                run: self.world.run.dir.clone(),
                work: "q6".to_owned(),
                round,
                reviewers: "codex,cursor".to_owned(),
                rule: rule.to_owned(),
                cap_rule,
            })
            .map(|outcome| outcome.lines)
        }

        fn brief_args(&self, work: Option<&str>, step: &str, role: &str) -> BriefArgs {
            let template = self.world.scratch().join("template.md");
            fs::write(
                &template,
                "You are {{description}}, on {{work_key}}: {{question}}. Hand back to {{handback_file}}; at the limit write {{left_file}}.\n{{predecessor_line}}\n",
            )
            .expect("template");
            BriefArgs {
                run: self.world.run.dir.clone(),
                step: step.to_owned(),
                work: work.map(str::to_owned),
                role: role.to_owned(),
                template,
                why: None,
                number: None,
                context_file: None,
                findings_file: None,
                values: Vec::new(),
                size: None,
                reviewer: None,
            }
        }

        /// Each agent row of the last costs comment on `epic`: its item,
        /// role and description.
        fn charged(&self, epic: &str) -> Vec<(String, String, String)> {
            let costs = self.world.forge.state().issues[epic]
                .comments
                .iter()
                .rev()
                .find(|comment| comment.body.contains("implement-epic:costs:"))
                .map(|comment| comment.body.clone())
                .expect("a costs comment");
            let column = |name: &str| {
                AGENTS_HEADER
                    .split('\t')
                    .position(|column| column == name)
                    .expect("a column")
            };
            costs
                .lines()
                .map(|line| line.split('\t').collect::<Vec<_>>())
                .filter(|cells| cells.len() == AGENTS_HEADER.split('\t').count())
                .map(|cells| {
                    (
                        cells[column("item")].to_owned(),
                        cells[column("role")].to_owned(),
                        cells[column("description")].to_owned(),
                    )
                })
                .collect()
        }

        fn statuses(&self) -> Vec<String> {
            fs::read_to_string(self.dir().join(cli::USAGE_FILE))
                .unwrap_or_default()
                .lines()
                .skip(1)
                .map(|row| row.split('\t').nth(14).expect("status").to_owned())
                .collect()
        }
    }

    fn last(outcome: &Outcome) -> &str {
        outcome.lines.last().map_or("", String::as_str)
    }

    fn read(dir: &Path, name: &str) -> String {
        fs::read_to_string(dir.join(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    /// Acceptance 1 and 2: `brief --work` writes the work's brief in its own
    /// directory and refuses what is no work of the run; a successor's brief
    /// names its predecessor's files; `context` reads a work agent against
    /// the hand-back limit.
    #[test]
    fn a_works_briefs_and_context() {
        for kind in KINDS {
            let setup = setup_with(kind, 2, "s1");
            let lines = steps::brief_at(&setup.brief_args(Some("q6"), "", "review"), Some(ROOT))
                .expect("brief")
                .lines;
            let path = setup.dir().join("review-brief.md");
            assert_eq!(
                lines,
                [
                    format!("brief {}", path.display()),
                    "description q6 review".to_owned(),
                    "model opus".to_owned(),
                    format!(
                        "prompt Read the brief at {} in full and follow it exactly.",
                        path.display()
                    ),
                ]
            );
            let text = read(&setup.dir(), "review-brief.md");
            assert!(
                text.starts_with("You are q6 review, on @q6: Rewrite issues 3 and 4"),
                "{text}"
            );
            for (args, why) in [
                (
                    setup.brief_args(Some("q99"), "", "review"),
                    "no question q99",
                ),
                (
                    setup.brief_args(Some("q6"), "q6", "review"),
                    "refused with --step",
                ),
                (setup.brief_args(Some("q6"), "", "own"), "a step's role"),
                (
                    BriefArgs {
                        reviewer: Some("codex".to_owned()),
                        ..setup.brief_args(Some("q6"), "", "review")
                    },
                    "--reviewer is a step's, not the work's",
                ),
            ] {
                let error = steps::brief_at(&args, Some(ROOT)).expect_err(why);
                assert!(error.contains(why), "{error}");
            }
            // A step named q6 keeps its own directory, and its own reviewer
            // `q6 review`: the work takes another role.
            let named = setup_with(kind, 2, "q6");
            let error = steps::brief_at(&named.brief_args(Some("q6"), "", "review"), Some(ROOT))
                .expect_err("step q6's reviewer is `q6 review`");
            assert!(error.contains("give the work another role"), "{error}");
            steps::brief_at(&named.brief_args(Some("q6"), "", "rewrite"), Some(ROOT))
                .expect("another role");
            assert!(named.dir().join("rewrite-brief.md").is_file());
            let mut own = named.brief_args(None, "q6", "owner");
            fs::write(&own.template, "Own {{step}}.\n").expect("template");
            own.work = None;
            steps::brief_at(&own, Some(ROOT)).expect("the step's brief");
            assert!(named.world.run.dir.join("steps/q6/brief-own.md").is_file());
            assert!(!named.dir().join("brief-own.md").exists());

            // A successor needs its predecessor's file of what is left.
            let mut second = setup.brief_args(Some("q6"), "", "review");
            second.number = Some(2);
            let error = steps::brief_at(&second, Some(ROOT)).expect_err("no left file");
            assert!(error.contains("review-left.md"), "{error}");
            fs::write(setup.dir().join("review-left.md"), "Issue 4 is left.\n").expect("left");
            let lines = steps::brief_at(&second, Some(ROOT))
                .expect("successor")
                .lines;
            assert_eq!(lines[1], "description q6 review 2");
            let text = read(&setup.dir(), "review-brief-2.md");
            for name in ["review-handback.md", "review-left.md", "review-left-2.md"] {
                assert!(
                    text.contains(&setup.dir().join(name).display().to_string()),
                    "{name}: {text}"
                );
            }

            // Context: the owner's hand-back limit, no fixer tier.
            for (description, tokens, verdict) in [
                ("q6 review", 250_001, "hand-back"),
                ("q6 review 2", 200_000, "go-on"),
            ] {
                let id = description.replace(' ', "-");
                setup.agent(&id, description, tokens, Some("t-work"), None);
                let line = context(&ContextArgs {
                    run: setup.world.run.dir.clone(),
                    description: Some(description.to_owned()),
                    step: None,
                    transcripts: Some(setup.transcripts.clone()),
                    driver: false,
                })
                .expect("context")
                .lines;
                assert_eq!(line, [format!("{verdict} {tokens} 1")], "{description}");
            }
        }
    }

    /// Acceptance 3, 5 and 6: two reviewers, one open point in round 1
    /// under rule all, both agreed in round 2; the second round resumes
    /// Codex's session; each call is a row of the work's usage file and the
    /// costs comment charges the agents and the calls to `@q6`.
    #[test]
    fn two_reviewers_agree_in_round_two() {
        for kind in KINDS {
            let n = names(kind);
            let setup = setup(kind, 2);
            setup.agent("w1", "q6 rewrite", 5_000, Some("t-work"), None);
            let lines = setup.answered("codex", 1);
            let stage = setup.dir().join("stage-1-codex-1-call1");
            assert_eq!(lines[0], format!("staged {}", stage.display()));
            assert_eq!(
                lines.last().map(String::as_str),
                Some("wrote answer-1-codex.md")
            );
            let pwd = fs::read_to_string(setup.record.with_extension("pwd")).expect("pwd");
            assert_eq!(pwd.trim(), stage.display().to_string());
            assert_eq!(read(&stage, "issue-3.md"), "The text of issue-3.md.\n");
            assert_eq!(read(&stage, "brief.md"), "Check the rewritten issues.\n");
            assert_eq!(
                read(&setup.dir(), "session-codex.md"),
                format!("{THREAD}\n")
            );
            setup.fake_cursor("## 1. open: issue 4 still says X");
            setup.answered("cursor", 1);
            assert_eq!(
                read(&setup.dir(), "answer-1-cursor.md"),
                "## 1. open: issue 4 still says X\n"
            );
            assert_eq!(
                setup.round(1, "all", false).expect("round 1"),
                [
                    "answer codex agreed",
                    "answer cursor open 1",
                    "open 1 next 2"
                ]
            );

            setup.answered("codex", 2);
            let calls = fs::read_to_string(setup.record.with_extension("args")).expect("args");
            assert!(
                calls
                    .lines()
                    .last()
                    .expect("a call")
                    .starts_with(&format!("exec resume {THREAD} ")),
                "{calls}"
            );
            setup.fake_cursor("result: agreed");
            setup.answered("cursor", 2);
            assert_eq!(
                setup.round(2, "all", false).expect("round 2"),
                ["answer codex agreed", "answer cursor agreed", "agreed 2"]
            );
            assert_eq!(read(&setup.dir(), "result"), "agreed 2\n");
            let error = setup.call(&setup.args("codex", 3, 1)).expect_err("ended");
            assert!(error.contains("has ended: agreed 2"), "{error}");
            assert_eq!(setup.statuses(), ["ok", "ok", "ok", "ok"]);

            let charged: Vec<(String, String, String)> = setup
                .charged(n.epic)
                .into_iter()
                .filter(|(item, _, _)| item == "@q6")
                .collect();
            assert!(
                charged
                    .iter()
                    .any(|(_, role, description)| role == "rewrite" && description == "q6 rewrite"),
                "{charged:?}"
            );
            for description in [
                "@q6 review codex",
                "@q6 review cursor",
                "@q6 review 2 codex",
                "@q6 review 2 cursor",
            ] {
                assert!(
                    charged.iter().any(|(_, _, there)| there == description),
                    "{description}: {charged:?}"
                );
            }
            assert_eq!(read(&setup.dir(), "priced-rows"), "4\n");
        }
    }

    /// Behavior 2: a step named like the question keeps its own reviewer,
    /// `q6 review`, in the costs; the work's agent of another role is the
    /// work's.
    #[test]
    fn a_step_named_like_the_question_keeps_its_reviewer() {
        for kind in KINDS {
            let n = names(kind);
            let setup = setup(kind, 2);
            setup.agent("w1", "q6 rewrite", 5_000, Some("t-work"), None);
            setup.agent("r1", "q6 review", 3_000, Some("t-work"), None);
            setup.answered("codex", 1);
            let charged = setup.charged(n.epic);
            for (item, role, description) in [
                ("q6", "review", "q6 review"),
                ("@q6", "rewrite", "q6 rewrite"),
            ] {
                assert!(
                    charged.contains(&(item.to_owned(), role.to_owned(), description.to_owned())),
                    "{description}: {charged:?}"
                );
            }
        }
    }

    /// Acceptance 3: rule all-but-one with two reviewers agrees in round 1.
    #[test]
    fn all_but_one_agrees_in_round_one() {
        let setup = setup(ForgeKind::GitHub, 2);
        setup.answered("codex", 1);
        setup.fake_cursor("## 1. open: the title");
        setup.answered("cursor", 1);
        assert_eq!(
            setup.round(1, "all-but-one", false).expect("round 1"),
            ["answer codex agreed", "answer cursor open 1", "agreed 1"]
        );
    }

    /// Acceptance 4: three rounds without agreement add a question with
    /// each open point and each reviewer's position, and no fourth round
    /// runs.
    #[test]
    fn three_rounds_without_agreement_go_back_as_a_question() {
        for kind in KINDS {
            let setup = setup(kind, 2);
            setup.fake_cursor("## 1. open: issue 4 still says X\n## 2. open: the scope");
            for round in 1..=3 {
                setup.answered("codex", round);
                setup.answered("cursor", round);
                let lines = setup.round(round, "all", false).expect("a round");
                if round < 3 {
                    assert_eq!(
                        lines.last().expect("a line"),
                        &format!("open {round} next {}", round + 1)
                    );
                } else {
                    assert_eq!(lines.last().expect("a line"), "capped 3 question q7");
                }
            }
            let waiting = setup.world.run.waiting().expect("waiting");
            let row = waiting
                .iter()
                .find(|row| row.reference == "q7")
                .expect("the cap's question");
            assert_eq!(row.kind, WaitingKind::Question);
            for part in [
                "codex agreed, cursor holds 2 open",
                "cursor 1. issue 4 still says X (codex agreed)",
                "cursor 2. the scope (codex agreed)",
            ] {
                assert!(row.why.contains(part), "{part}: {}", row.why);
            }
            assert_eq!(
                setup.round(3, "all", false).expect("again"),
                ["ended capped 3 question q7"]
            );
            assert_eq!(setup.world.run.waiting().expect("waiting").len(), 2);
            let error = setup.call(&setup.args("codex", 4, 1)).expect_err("round 4");
            assert!(error.contains("at most 3 rounds"), "{error}");
        }
    }

    /// Acceptance 4: with the operator's word on the cap, no question.
    #[test]
    fn the_operators_cap_rule_adds_no_question() {
        let setup = setup(ForgeKind::GitLab, 2);
        setup.fake_cursor("## 1. open: the title");
        for round in 1..=3 {
            setup.answered("codex", round);
            setup.answered("cursor", round);
        }
        assert_eq!(
            setup
                .round(3, "all", true)
                .expect("round 3")
                .last()
                .map(String::as_str),
            Some("capped 3 operator")
        );
        assert_eq!(setup.world.run.waiting().expect("waiting").len(), 1);
    }

    /// Acceptance 5: a lost session is marked, and the retry starts a new
    /// one that says what it replaces.
    #[test]
    fn a_lost_session_is_replaced_on_the_retry() {
        for kind in KINDS {
            let setup = setup(kind, 2);
            setup.answered("codex", 1);
            fs::write(
                setup.bin.join("codex"),
                "#!/bin/sh\ncat >/dev/null\necho 'Error: no conversation found' >&2\nexit 1\n",
            )
            .expect("lost codex");
            let outcome = setup.call(&setup.args("codex", 2, 1)).expect("a call");
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            assert!(
                last(&outcome).contains("session-lost"),
                "{:?}",
                outcome.lines
            );
            assert_eq!(
                read(&setup.dir(), ".session-codex.lost"),
                format!("{THREAD}\n")
            );
            setup.checkpoint();
            setup.fake_codex();
            let outcome = setup.call(&setup.args("codex", 2, 2)).expect("the retry");
            assert_eq!(
                last(&outcome),
                "wrote answer-2-codex.md",
                "{:?}",
                outcome.lines
            );
            assert!(
                outcome.lines.contains(&format!(
                    "session session-codex-1.md {THREAD} replaces {THREAD}"
                )),
                "{:?}",
                outcome.lines
            );
            assert!(!setup.dir().join(".session-codex.lost").exists());
        }
    }

    /// #9783: the retry of a refused answer is told why, unless its brief is
    /// another one.
    #[test]
    fn a_retry_with_another_brief_gets_no_correction() {
        for changed in [false, true] {
            let setup = setup(ForgeKind::GitHub, 2);
            setup.codex_says("no position");
            let refused = setup.call(&setup.args("codex", 1, 1)).expect("a call");
            assert_eq!(refused.code, 2, "{:?}", refused.lines);
            setup.checkpoint();
            if changed {
                fs::write(&setup.brief, "Check the titles alone.\n").expect("brief");
            }
            setup.codex_says("result: agreed");
            let outcome = setup.call(&setup.args("codex", 1, 2)).expect("the retry");
            assert_eq!(last(&outcome), "wrote answer-1-codex.md");
            let prompt = fs::read_to_string(setup.record.with_extension("stdin")).expect("prompt");
            assert_eq!(prompt.contains("refused the form"), !changed, "{prompt}");
        }
    }

    /// #9783: a failed retry stopped only once its row is written leaves the
    /// correction for the call that runs again.
    #[test]
    fn a_correction_outlives_a_failed_retry_stopped_at_its_row() {
        let setup = setup(ForgeKind::GitHub, 2);
        setup.codex_says("no position");
        let refused = setup.call(&setup.args("codex", 1, 1)).expect("a call");
        assert_eq!(refused.code, 2, "{:?}", refused.lines);
        setup.checkpoint();
        fs::write(
            setup.bin.join("codex"),
            "#!/bin/sh\ncat >/dev/null\necho 'connection reset by peer' >&2\nexit 1\n",
        )
        .expect("failing codex");
        let at_the_row = std::future::poll_fn(|_| {
            if setup.statuses().len() == 2 {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        });
        let retry = setup.args("codex", 1, 2);
        let stopped = setup.call_until(&retry, at_the_row).expect("a call");
        assert_eq!(stopped.code, 143, "{:?}", stopped.lines);
        assert_eq!(setup.statuses(), ["failed", "failed"]);
        setup.checkpoint();
        setup.fake_codex();
        let outcome = setup.call(&retry).expect("the retry");
        assert_eq!(last(&outcome), "wrote answer-1-codex.md");
        let prompt = fs::read_to_string(setup.record.with_extension("stdin")).expect("prompt");
        assert!(prompt.contains("refused the form"), "{prompt}");
        assert!(
            !setup
                .dir()
                .join(".answer-1-codex.md.refused-codex")
                .exists()
        );
    }

    /// Acceptance 7: a second call waits for the first's row and a
    /// checkpoint.
    #[test]
    fn a_checkpoint_runs_between_two_calls() {
        for kind in KINDS {
            let setup = setup(kind, 2);
            let outcome = setup.call(&setup.args("codex", 1, 1)).expect("first");
            assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
            assert!(!setup.dir().join("calling").exists(), "the hold given back");
            let error = setup
                .call(&setup.args("cursor", 1, 1))
                .expect_err("unpriced");
            assert!(
                error.contains("1 of the work's 1 usage rows not priced yet"),
                "{error}"
            );
            let error = steps::brief_at(&setup.brief_args(Some("q6"), "", "rewrite"), Some(ROOT))
                .expect_err("no agent either");
            assert!(error.contains("not priced yet"), "{error}");
            assert!(!setup.dir().join("stage-1-cursor-1-call1").exists());
            setup.checkpoint();
            let outcome = setup.call(&setup.args("cursor", 1, 1)).expect("second");
            assert_eq!(
                last(&outcome),
                "wrote answer-1-cursor.md",
                "{:?}",
                outcome.lines
            );
            // An answer already there is kept, with no call.
            let outcome = setup.call(&setup.args("cursor", 1, 1)).expect("kept");
            assert_eq!(outcome.lines, ["kept answer-1-cursor.md"]);
        }
    }

    /// Acceptance 7: a call under way holds the work, so a second call and
    /// an agent's brief started meanwhile are refused; once its process is
    /// gone with neither its row nor that said, the call is unpriced.
    #[test]
    fn a_call_under_way_holds_the_work() {
        for kind in KINDS {
            let setup = setup(kind, 2);
            fs::create_dir_all(setup.dir()).expect("dir");
            let calling = setup.dir().join("calling");
            fs::write(
                &calling,
                format!("{} round 1 cursor attempt 1\n", std::process::id()),
            )
            .expect("calling");
            let error = setup
                .call(&setup.args("codex", 1, 1))
                .expect_err("under way");
            assert!(error.contains("a call of the work is under way"), "{error}");
            assert!(!setup.record.with_extension("args").exists(), "no CLI ran");
            assert!(!setup.dir().join("stage-1-codex-1-call1").exists());
            let error = steps::brief_at(&setup.brief_args(Some("q6"), "", "rewrite"), Some(ROOT))
                .expect_err("no agent either");
            assert!(error.contains("under way"), "{error}");
            // A live call is priced by a later checkpoint.
            let (lines, code) = setup.checkpoint();
            assert_eq!(code, 0, "{lines:?}");
            fs::write(&calling, "2147483646 round 1 cursor attempt 1\n").expect("gone");
            let (lines, code) = setup.checkpoint();
            assert_eq!(code, EXIT_UNPRICED, "{lines:?}");
            assert!(
                lines
                    .iter()
                    .any(|line| line.contains("a call ended with no usage row")),
                "{lines:?}"
            );
        }
    }

    /// An answer path that is no regular file fails the call, exit 2, as a
    /// step's does, and calls nothing.
    #[test]
    fn an_answer_path_that_is_no_file_fails() {
        let setup = setup(ForgeKind::GitHub, 2);
        fs::create_dir_all(setup.dir().join("answer-1-codex.md")).expect("a directory");
        let outcome = setup.call(&setup.args("codex", 1, 1)).expect("a call");
        assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
        assert!(
            last(&outcome).contains("is no regular file"),
            "{:?}",
            outcome.lines
        );
        assert!(!setup.record.with_extension("args").exists(), "no CLI ran");
    }

    /// A stopped retry is the session's stop, not the reviewer's failure:
    /// the round waits for it to run again, and only a failed retry is out.
    #[test]
    fn a_stopped_retry_counts_no_reviewer_out() {
        let setup = setup(ForgeKind::GitLab, 2);
        setup.answered("cursor", 1);
        let path = setup.dir().join(cli::USAGE_FILE);
        let at = "2026-01-01T00:02:00Z";
        let row = |attempt: u8, status: &str| {
            format!(
                "@q6\treview\t1\tcodex\t{attempt}\tgpt-6.3-astra\t6\t4\t0\t3\t0\t9\t{at}\t{at}\t{status}\t0\tsubscription\n"
            )
        };
        let mut text = read(&setup.dir(), cli::USAGE_FILE);
        text.push_str(&row(1, "failed"));
        text.push_str(&row(2, "stopped"));
        fs::write(&path, &text).expect("usage");
        let error = setup.round(1, "all", false).expect_err("a stopped retry");
        assert!(error.contains("its retry stopped"), "{error}");
        text.push_str(&row(2, "failed"));
        fs::write(&path, &text).expect("usage");
        assert_eq!(
            setup.round(1, "all", false).expect("round 1"),
            ["answer codex out", "answer cursor agreed", "agreed 1"]
        );
    }

    /// Acceptance 8: a metered call with no price stops the checkpoint, exit
    /// 4, and no further call or agent of the work starts.
    #[test]
    fn a_metered_call_with_no_price_stops_the_work() {
        for kind in KINDS {
            let setup = setup(kind, 2);
            let at = "2026-01-01T00:02:00Z";
            fs::create_dir_all(setup.dir()).expect("dir");
            fs::write(
                setup.dir().join(cli::USAGE_FILE),
                format!(
                    "{}\n@q6\treview\t1\tcodex\t1\tgpt-0.1-unpriced\t6\t4\t0\t3\t0\t9\t{at}\t{at}\tok\t0\tmetered\n",
                    cli::USAGE_HEADER
                ),
            )
            .expect("usage");
            let (lines, code) = setup.checkpoint();
            assert_eq!(code, EXIT_UNPRICED, "{lines:?}");
            let error = setup
                .call(&setup.args("cursor", 1, 1))
                .expect_err("unpriced");
            assert!(error.contains("not priced yet"), "{error}");
            assert!(!setup.record.with_extension("args").exists(), "no CLI ran");
            let error = steps::brief_at(&setup.brief_args(Some("q6"), "", "rewrite"), Some(ROOT))
                .expect_err("no agent");
            assert!(error.contains("not priced yet"), "{error}");
        }
    }

    /// Acceptance 9: a malformed answer fails, exit 2, and is retried once;
    /// out after the retry, the rule is applied to the others.
    #[test]
    fn a_malformed_answer_is_retried_once_then_out() {
        for kind in KINDS {
            let setup = setup(kind, 2);
            setup.codex_says("result: none");
            for attempt in [1, 2] {
                let outcome = setup
                    .call(&setup.args("codex", 1, attempt))
                    .expect("a call");
                assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
                assert!(
                    last(&outcome).starts_with("failed malformed answer:"),
                    "{:?}",
                    outcome.lines
                );
                setup.checkpoint();
            }
            assert_eq!(setup.statuses(), ["failed", "failed"]);
            // The first call's session was kept despite its malformed
            // answer, so the retry resumed it.
            let args = fs::read_to_string(setup.record.with_extension("args")).expect("args");
            assert!(
                args.lines()
                    .last()
                    .expect("a call")
                    .starts_with(&format!("exec resume {THREAD} ")),
                "{args}"
            );
            let error = setup.round(1, "all", false).expect_err("cursor not yet");
            assert!(error.contains("cursor has not answered round 1"), "{error}");
            setup.answered("cursor", 1);
            assert_eq!(
                setup.round(1, "all", false).expect("round 1"),
                ["answer codex out", "answer cursor agreed", "agreed 1"]
            );
        }
    }

    /// #9794: a Codex total that can't be written leaves the answer, and the
    /// work's pricing stops on a charge that is unknown.
    #[test]
    fn a_total_that_cannot_be_written_leaves_the_answer_and_stops_the_work() {
        let setup = setup(ForgeKind::GitHub, 2);
        let line = cli::total_line(
            THREAD,
            &PanelUsage {
                input: 6,
                cache_read: 4,
                output: 3,
                ..PanelUsage::default()
            },
        );
        let total = cli::total_file_name(Role::Review, "1", 1, None, &line);
        let codex = setup.bin.join("codex");
        let script = fs::read_to_string(&codex).expect("codex");
        let blocked = format!(
            "#!/bin/sh\nmkdir '{}'\n",
            setup.dir().join(&total).display()
        );
        fs::write(&codex, script.replacen("#!/bin/sh\n", &blocked, 1)).expect("blocked codex");
        let outcome = setup.call(&setup.args("codex", 1, 1)).expect("a call");
        assert_eq!(last(&outcome), "wrote answer-1-codex.md");
        let unrecorded = format!("unrecorded the Codex total {total} could not be written: ");
        assert!(
            outcome
                .lines
                .iter()
                .any(|line| line.starts_with(&unrecorded)),
            "{:?}",
            outcome.lines
        );
        assert_eq!(setup.statuses(), ["ok"]);
        assert!(!setup.dir().join("calling").exists(), "the hold given back");
        assert!(read(&setup.dir(), "unrecorded-calls").contains(&unrecorded));
        let (lines, code) = setup.checkpoint();
        assert_eq!(code, EXIT_UNPRICED, "{lines:?}");
    }

    /// A call that has no usage row stops the pricing as unpriced.
    #[test]
    fn a_call_with_no_row_is_unpriced() {
        let setup = setup(ForgeKind::GitHub, 2);
        // A step's own `unrecorded`, a hand-back `record` left half made, is
        // no call of a work.
        let step = setup.world.run.dir.join("steps/q6");
        fs::create_dir_all(&step).expect("step dir");
        fs::write(
            step.join("unrecorded"),
            "unrecorded q6: the forge was down\n",
        )
        .expect("step's");
        let (lines, code) = setup.checkpoint();
        assert_ne!(code, EXIT_UNPRICED, "{lines:?}");
        fs::create_dir_all(setup.dir()).expect("dir");
        fs::write(
            setup.dir().join("unrecorded-calls"),
            "round 1 codex attempt 1: unrecorded cli-usage.tsv disk full\n",
        )
        .expect("unrecorded");
        let (lines, code) = setup.checkpoint();
        assert_eq!(code, EXIT_UNPRICED, "{lines:?}");
        assert!(
            lines
                .iter()
                .any(|line| line.contains("a call has no usage row")),
            "{lines:?}"
        );
        let error = setup
            .call(&setup.args("codex", 1, 1))
            .expect_err("unpriced");
        assert!(
            error.starts_with("unpriced: a call of the work has no usage row"),
            "{error}"
        );
    }

    /// The verbs as the command line parses them.
    #[derive(Parser)]
    struct Line {
        #[command(subcommand)]
        command: ImplementEpicCommand,
    }

    /// Acceptance 10: under protocol 1, `brief` refuses a description with
    /// no step, as version 58 does, and `--work` with it.
    #[test]
    fn protocol_one_briefs_name_a_step() {
        let setup = setup(ForgeKind::GitHub, 1);
        let error = steps::brief_at(&setup.brief_args(Some("q6"), "", "review"), Some(ROOT))
            .expect_err("protocol 1");
        assert!(error.contains("protocol 2's"), "{error}");
        let parsed = Line::try_parse_from([
            "larch",
            "brief",
            "--run",
            "r",
            "--role",
            "review",
            "--template",
            "t",
        ]);
        let error = parsed.err().expect("no step").to_string();
        assert!(error.contains("required"), "{error}");
        assert!(
            Line::try_parse_from([
                "larch",
                "brief",
                "--run",
                "r",
                "--step",
                "s1",
                "--role",
                "own",
                "--template",
                "t",
            ])
            .is_ok()
        );
        let error = setup
            .call(&setup.args("codex", 1, 1))
            .expect_err("protocol 1");
        assert!(error.contains("protocol 2's"), "{error}");
    }

    /// #9785 acceptance 2: a work's calls, `create-chat` included, each get
    /// their own CLI's key alone.
    #[test]
    fn a_works_call_has_only_its_own_clis_key() {
        use super::super::spied_clis::{CURSOR, OPENAI, call, no_sentinel, spied, spy};
        for kind in KINDS {
            let setup = setup(kind, 2);
            for (cli, key, count) in [
                ("codex", ("OPENAI_API_KEY", OPENAI), 1),
                ("cursor", ("CURSOR_API_KEY", CURSOR), 2),
            ] {
                spy(&setup.bin, cli);
                let args = setup.args(cli, 1, 1);
                let outcome = call(&setup.world, &setup.bin, OPENAI, &args);
                assert_eq!(last(&outcome), format!("wrote answer-1-{cli}.md"));
                assert_eq!(spied(&setup.bin, Some(key)).len(), count);
                no_sentinel(&setup.world, &outcome.lines);
                setup.checkpoint();
            }
        }
    }

    #[test]
    fn no_works_call_has_the_operators_agent_or_forge_credentials() {
        super::super::spied_clis::again_with_ambient(
            module_path!(),
            "a_works_call_has_only_its_own_clis_key",
        );
    }
}
