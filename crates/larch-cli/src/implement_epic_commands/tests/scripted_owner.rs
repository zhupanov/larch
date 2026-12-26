//! A scripted protocol-2 owner (#9207 acceptances 4 and 5) on both fake
//! forges: it follows `references/v2/owner.md` in order, each step through
//! the verbs as their command lines, the owner's judgment played by the
//! test. A clone made by `clone` from a local bare repository, a fake Codex
//! and a fake Cursor stand in for the forge's git and the panel; each long
//! command runs inline, where an owner would run it as a `bgjob` job.
#[cfg(test)]
mod scripted_owner_tests {
    use super::super::{World, check, names};
    use crate::implement_epic_commands::{
        ImplementEpicCommand, Outcome, dispatch,
        fixing::await_file_paced,
        review_cli::{CallSetup, review_cli},
        round_files::is_counted,
        steps,
    };
    use clap::Parser;
    use larch_core::{
        ChildEnvironment,
        implement_epic::{
            brief::NextPhase,
            ci::Conclusion,
            forge::{Branch, ForgeKind},
            panel_pins::PanelPins,
            settings::{Settings, cli_limits},
            table::{StateTable, Step, StepKind, StepState},
        },
    };
    use larch_test_support::{FakePipeline, GitFixture, GitRepository};
    use serde_json::json;
    use std::fmt::Write as _;
    use std::{
        ffi::OsString,
        fs,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
    };

    const ROOT: &str = "/plugins/larch/59.0.0";
    const THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";
    const CHAT: &str = "62455177-16ee-4324-b2cf-32e9af7a640a";
    const SESSION: &str = "4d3c2b1a-0f9e-4d8c-a7b6-5a4b3c2d1e0f";

    /// One command line of `implement-epic`.
    #[derive(Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    fn git(dir: &Path, arguments: &[&str]) -> String {
        let output = std::process::Command::new("git") // lint-subprocess-via-runner: ok test-only git in the scripted owner's clone
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=Owner", "-c", "user.email=owner@test"])
            .args(arguments)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn references(name: &str) -> String {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../skills/implement-epic/references")
            .join(name)
            .display()
            .to_string()
    }

    /// A protocol-2 run whose new step `s1` is on issue `<app>#5`, the app
    /// served from a bare repository, with a fake Codex and Cursor on the
    /// calls' `PATH` and the session's transcripts where `context` reads.
    struct Owner {
        world: World,
        kind: ForgeKind,
        /// Kept so the served repository lives as long as the owner.
        _source: GitRepository,
        bin: PathBuf,
        transcripts: PathBuf,
        run: String,
        dir: PathBuf,
        pr: String,
    }

    impl Owner {
        fn new(kind: ForgeKind) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.keep_installation();
            let source = GitRepository::builder(GitFixture::Refs)
                .build()
                .expect("fixture");
            let bare = source.workspace_root().join("served.git");
            let root = source.root().display().to_string();
            git(
                source.root(),
                &[
                    "clone",
                    "--quiet",
                    "--bare",
                    &root,
                    &bare.display().to_string(),
                ],
            );
            world.forge.add_project(n.app);
            world
                .forge
                .state()
                .settings
                .get_mut(n.app)
                .expect("project")
                .clone_url = bare.display().to_string();
            world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
            world
                .forge
                .add_issue(&format!("{}#5", n.app), "Do it", "Make X.");
            world.run.write("protocol", "2\n").expect("protocol");
            world
                .run
                .save_table(&StateTable::new(vec![Step::new(
                    "s1",
                    StepKind::Issue,
                    Some(&format!("{}#5", n.app)),
                )]))
                .expect("table");
            world.run.write("running", "s1\n").expect("running");
            let transcript = world.claude_session(SESSION);
            world
                .run
                .write("transcript", &format!("{}\n", transcript.display()))
                .expect("transcript");
            let transcripts = transcript.with_extension("").join("subagents");
            let bin = world.scratch().join("bin");
            let run = world.run.dir.display().to_string();
            let dir = world.run.step_dir("s1").expect("step dir");
            let pr = format!("{}{}7", n.app, n.change);
            let owner = Self {
                world,
                kind,
                _source: source,
                bin,
                transcripts,
                run,
                dir,
                pr,
            };
            owner.fake_codex();
            owner.context(1_000);
            owner
        }

        fn at(&self, name: &str) -> String {
            self.dir.join(name).display().to_string()
        }

        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.dir.join(name))
                .unwrap_or_else(|error| panic!("{name}: {error}"))
        }

        /// Write a file of the step directory, as the owner's heredoc does.
        fn write(&self, name: &str, text: &str) {
            fs::write(self.dir.join(name), text).expect(name);
        }

        /// The owner's last request read `tokens`.
        fn context(&self, tokens: u64) {
            fs::create_dir_all(&self.transcripts).expect("subagents");
            let request = json!({
                "type": "assistant",
                "timestamp": "2026-01-02T00:00:00Z",
                "message": {
                    "id": format!("m-{tokens}"),
                    "model": "claude-opus-5-5",
                    "content": [],
                    "usage": {"input_tokens": tokens, "output_tokens": 10},
                },
            });
            fs::write(
                self.transcripts.join("agent-o1.jsonl"),
                format!("{request}\n"),
            )
            .expect("agent");
            fs::write(
                self.transcripts.join("agent-o1.meta.json"),
                json!({ "description": "s1 own", "parentAgentId": "sa" }).to_string(),
            )
            .expect("meta");
            // The run's session agent, which started the owner (#9444).
            fs::write(
                self.transcripts.join("agent-sa.meta.json"),
                json!({ "description": "session 1" }).to_string(),
            )
            .expect("session meta");
        }

        /// A fake Codex answering `<bin>/codex.answer` between the markers.
        fn fake_codex(&self) {
            fs::create_dir_all(&self.bin).expect("bin");
            let script = r#"#!/bin/sh
cat > /dev/null
while [ $# -gt 0 ]; do [ "$1" = --output-last-message ] && out="$2"; shift; done
cp 'ANSWER' "$out"
echo '{"type":"thread.started","thread_id":"THREAD"}'
echo '{"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":4,"output_tokens":3}}'
"#
            .replace("ANSWER", &self.bin.join("codex.answer").display().to_string())
            .replace("THREAD", THREAD);
            let path = self.bin.join("codex");
            fs::write(&path, script).expect("fake codex");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
        }

        /// Codex's next answer is `text`.
        fn codex_says(&self, text: &str) {
            fs::write(
                self.bin.join("codex.answer"),
                format!("<<<IMPLEMENT-EPIC-ANSWER\n{text}\nIMPLEMENT-EPIC-ANSWER>>>\n"),
            )
            .expect("answer");
        }

        /// A fake Cursor whose chat answers `text`.
        fn cursor_says(&self, text: &str) {
            let result = json!({"type": "result", "subtype": "success", "is_error": false,
                "result": format!("<<<IMPLEMENT-EPIC-ANSWER\n{text}\nIMPLEMENT-EPIC-ANSWER>>>"),
                "session_id": CHAT});
            let answer = self.bin.join("cursor.json");
            fs::write(&answer, result.to_string()).expect("cursor answer");
            let script = format!(
                "#!/bin/sh\nif [ \"$2\" = create-chat ]; then echo '{CHAT}'; exit 0; fi\ncat '{}'\n",
                answer.display()
            );
            let path = self.bin.join("cursor");
            fs::write(&path, script).expect("fake cursor");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
        }

        /// Run one command line: `brief` with the plugin root, `review-cli`
        /// with the fake CLIs, every other verb as the binary dispatches it.
        fn verb(&self, argv: &[&str]) -> Outcome {
            let line =
                Line::try_parse_from(std::iter::once("implement-epic").chain(argv.iter().copied()))
                    .unwrap_or_else(|error| panic!("{argv:?}: {error}"));
            let result =
                match line.verb {
                    ImplementEpicCommand::Brief(brief) => steps::brief_at(&brief, Some(ROOT)),
                    ImplementEpicCommand::ReviewCli(call) => {
                        let limits = cli_limits(|_| None).expect("limits");
                        let path = format!("{}:/usr/bin:/bin", self.bin.display());
                        let environment = [(ChildEnvironment::Path, OsString::from(path))];
                        let pins = PanelPins::shipped().expect("pins");
                        let setup = CallSetup {
                            pins: &pins,
                            limits: &limits,
                            environment: &environment,
                            codex_env_key: false,
                            codex_route: larch_core::accounts::AccountRoute::Login,
                            account: None,
                        };
                        super::super::block_on(review_cli(
                            self.world.dyn_forge(),
                            &self.world.run,
                            &call,
                            &setup,
                            std::future::pending(),
                        ))
                    }
                    ImplementEpicCommand::AwaitFile(wait) => super::super::block_on(
                        await_file_paced(&wait, &self.world.pace, &Settings::default(), || {}),
                    ),
                    verb => dispatch(verb),
                };
            result.unwrap_or_else(|error| panic!("{argv:?}: {error}"))
        }

        /// [`Owner::verb`], which must exit 0.
        fn ok(&self, argv: &[&str]) -> Vec<String> {
            let outcome = self.verb(argv);
            assert_eq!(outcome.code, 0, "{argv:?}: {:?}", outcome.lines);
            outcome.lines
        }

        /// [`Owner::ok`] of a verb of the step: `--run` and `--step` added.
        fn s1(&self, verb: &str, rest: &[&str]) -> Vec<String> {
            let mut argv = vec![verb, "--run", &self.run, "--step", "s1"];
            argv.extend_from_slice(rest);
            self.ok(&argv)
        }

        fn log(&self, phase: &str, text: &str) {
            self.ok(&[
                "log", "--run", &self.run, "--step", "s1", "--phase", phase, "--text", text,
            ]);
        }

        /// `context` for the step: its verdict.
        fn read_context(&self) -> String {
            let lines = self.ok(&["context", "--run", &self.run, "--step", "s1"]);
            lines[0].split(' ').next().expect("verdict").to_owned()
        }

        fn post(&self, file: &str) {
            assert_eq!(
                self.ok(&[
                    "round-post",
                    "--run",
                    &self.run,
                    "--step",
                    "s1",
                    "--file",
                    file,
                    "--pr",
                    &self.pr,
                ]),
                [format!("posted {} {file}", self.pr)]
            );
        }

        /// A reviewer's clone of the step's PR.
        fn reviewer_clone(&self) -> String {
            let lines = self.ok(&[
                "clone", "--run", &self.run, "--step", "s1", "--prs", &self.pr,
            ]);
            lines[0].split('\t').nth(1).expect("dir").to_owned()
        }

        /// Push the clone's branch, and give the PR its new head with CI
        /// green there.
        fn push(&self, clone: &Path, what: &str) -> String {
            git(clone, &["push", "--quiet", "origin", "HEAD"]);
            let head = git(clone, &["rev-parse", "HEAD"]);
            let project = names(self.kind).app;
            let mut state = self.world.forge.state();
            if let Some(change) = state.changes.get_mut(&self.pr) {
                change.head.clone_from(&head);
            }
            state.contents.insert(
                format!("{project}:{head}:.gitlab-ci.yml"),
                b"test: {}".to_vec(),
            );
            drop(state);
            self.world.forge.script_checks(
                project,
                &head,
                vec![vec![check("test", Conclusion::Success)]],
            );
            let iid = self.pr.rsplit_once(['#', '!']).map_or("", |(_, iid)| iid);
            self.world.forge.set_head_pipeline(
                &self.pr,
                &head[..8],
                FakePipeline {
                    change: self.pr.clone(),
                    project: project.to_owned(),
                    sha: Some(head.clone()),
                    git_ref: format!("refs/merge-requests/{iid}/head"),
                    seconds: Some(60),
                    ..FakePipeline::default()
                },
            );
            self.log("note", &format!("pushed {head}: {what}"));
            head
        }

        /// Commit `file` with `text` in `clone`.
        fn commit(clone: &Path, file: &str, text: &str, message: &str) {
            fs::write(clone.join(file), text).expect("file");
            git(clone, &["add", "--", file]);
            git(clone, &["commit", "--quiet", "-m", message]);
        }

        /// Step 2: the pipeline at `head`, green.
        fn pipeline(&self, head: &str) {
            self.log("wait", &format!("{} {head}", self.pr));
            let waited = self.ok(&[
                "ci-wait", "--run", &self.run, "--pr", &self.pr, "--head", head,
            ]);
            assert!(waited[0].starts_with("green "), "{waited:?}");
            self.log("pipeline", &format!("{} {head}", waited[0]));
        }

        /// Every counted round file of the step directory is a comment on
        /// the PR.
        fn every_round_file_posted(&self) {
            let bodies: Vec<String> = self.world.forge.state().changes[&self.pr]
                .comments
                .iter()
                .map(|comment| comment.body.clone())
                .collect();
            let mut counted: Vec<String> = fs::read_dir(&self.dir)
                .expect("dir")
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| is_counted(name))
                .collect();
            counted.sort();
            assert!(counted.len() > 8, "{counted:?}");
            for name in counted {
                let text = self.read(&name);
                assert!(
                    bodies
                        .iter()
                        .any(|body| body.contains(&name) && body.contains(text.trim_end())),
                    "{name} not posted"
                );
            }
        }
    }

    /// The last line of a call's output.
    fn last(lines: &[String]) -> &str {
        lines.last().map_or("", String::as_str)
    }

    /// The session agent's brief and start, then step 1 of the brief:
    /// implement in a clone at the default branch, push, open the PR.
    /// Returns the owner's clone and the PR's head.
    fn implement(owner: &Owner) -> (PathBuf, String) {
        let template = references("v2/owner.md");
        let brief = owner.s1("brief", &["--role", "owner", "--template", &template]);
        assert_eq!(brief[1], "description s1 own");
        let text = fs::read_to_string(brief[0].strip_prefix("brief ").expect("brief"))
            .expect("brief file");
        let start = "**Start**: New step: start at the default branch.";
        assert!(text.contains(start), "{text}");
        // The session agent starts the step: `doing`, with no PR yet.
        owner.ok(&["step", "--run", &owner.run, "start", "s1"]);

        let cloned = owner.s1("clone", &[]);
        let clone = PathBuf::from(cloned[0].split('\t').nth(1).expect("dir"));
        git(&clone, &["checkout", "--quiet", "-b", "5-make-x"]);
        Owner::commit(&clone, "x.txt", "X\n", "Make X (part of #5)");
        let base = git(&clone, &["rev-parse", "HEAD~1"]);
        let head = git(&clone, &["rev-parse", "HEAD"]);
        // The PR, as `pr create` opens it; its description closes the issue.
        owner.world.forge.add_change(&owner.pr, "5-make-x", &head);
        let mut state = owner.world.forge.state();
        let change = state.changes.get_mut(&owner.pr).expect("pr");
        change.merge_base = Some(base.clone());
        "Make X".clone_into(&mut change.title);
        "Closes #5.\n\n## What is left\n\nnone\n".clone_into(&mut change.description);
        state.branches.insert(
            format!("{}:main", owner.pr.rsplit_once(['#', '!']).expect("a PR").0),
            Branch {
                head: base,
                protected: true,
                default: true,
            },
        );
        drop(state);
        let head = owner.push(&clone, "make X");
        assert_eq!(owner.read_context(), "go-on");
        (clone, head)
    }

    /// Step 4's first review at `head`: both reviewers' briefs and calls,
    /// Codex finding two things and Cursor none.
    fn first_review(owner: &Owner, head: &str) {
        let reserved = owner.s1("round-review", &["--prs", &owner.pr]);
        assert!(reserved.ends_with(&["review 1 of 3".to_owned(), "round 1".to_owned()]));
        owner.codex_says(&format!(
            "heads: {head}\n## 1. blocking: X loses its last line\nx.txt:1\n## 2. not blocking: name it Y\nx.txt:1\nblocking: 1   not blocking: 1"
        ));
        owner.cursor_says(&format!(
            "heads: {head}\nresult: none\nblocking: 0   not blocking: 0"
        ));
        let template = references("v2/review.md");
        let prs = format!("prs={}", owner.pr);
        for cli in ["codex", "cursor"] {
            let printed = owner.s1(
                "brief",
                &[
                    "--role",
                    "review",
                    "--reviewer",
                    cli,
                    "--number",
                    "1",
                    "--template",
                    &template,
                    "--set",
                    &prs,
                ],
            );
            let brief = printed[0].strip_prefix("brief ").expect("brief");
            let clone = owner.reviewer_clone();
            let lines = owner.s1(
                "review-cli",
                &[
                    "--cli",
                    cli,
                    "--role",
                    "review",
                    "--round",
                    "1",
                    "--attempt",
                    "1",
                    "--brief",
                    brief,
                    "--clone",
                    &clone,
                    "--prs",
                    &owner.pr,
                    "--post",
                    &owner.pr,
                ],
            );
            assert_eq!(
                last(&lines),
                format!("wrote findings-1-{cli}.md"),
                "{lines:?}"
            );
        }
        owner.log("review", "1 ran codex,cursor failed -");
    }

    /// Triage of round 1 at `head` (finding 1 accepted, 2 contested), the
    /// discussion of the contested item, and the compiled list.
    fn triage_to_compiled(owner: &Owner, head: &str) {
        assert_eq!(owner.read_context(), "go-on");
        owner.write(
            "triage-1.md",
            &format!(
                "heads: {head}\nreviewers: codex cursor\n## 1. accepted: X loses its last line\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): keep the last line\nwhy: it drops a line\n## 2. contested: name it Y\nraised: codex-2\nseverity: not blocking\nfix 2a (codex-2): rename X to Y\nwhy: X is the issue's word\n"
            ),
        );
        owner.post("triage-1.md");
        owner.log("triage", "1 accepted 1 contested 1");
        let dir = owner.dir.display().to_string();
        let due = owner.ok(&["settle", "--dir", &dir, "--round", "1"]);
        assert_eq!(last(&due), "due discuss 1", "{due:?}");

        // The thread posted, the owner's vote before the panel's.
        owner.write(
            "discuss-1-1.md",
            "## 2. name it Y\nfix 2a (codex-2): rename X to Y\n> owner, triage: X is the issue's word\n",
        );
        owner.post("discuss-1-1.md");
        owner.write(
            "vote-1-1-owner.md",
            &format!("heads: {head}\n## 2. drop: X is the issue's word\nseverity: not blocking\n"),
        );
        owner.post("vote-1-1-owner.md");
        let ballot = format!(
            "heads: {head}\n## 2. drop: the issue says X\nseverity: not blocking\nkeep: 0   drop: 1   amend: 0"
        );
        owner.codex_says(&ballot);
        owner.cursor_says(&ballot);
        let template = references("v2/discuss.md");
        let prs = format!("prs={}", owner.pr);
        let thread = owner.at("discuss-1-1.md");
        for cli in ["codex", "cursor"] {
            let printed = owner.s1(
                "brief",
                &[
                    "--role",
                    "discuss",
                    "--reviewer",
                    cli,
                    "--number",
                    "1",
                    "--template",
                    &template,
                    "--set",
                    &prs,
                ],
            );
            let brief = printed[0].strip_prefix("brief ").expect("brief");
            let clone = owner.reviewer_clone();
            let lines = owner.s1(
                "review-cli",
                &[
                    "--cli",
                    cli,
                    "--role",
                    "discuss",
                    "--round",
                    "1-1",
                    "--attempt",
                    "1",
                    "--brief",
                    brief,
                    "--clone",
                    &clone,
                    "--prs",
                    &owner.pr,
                    "--thread",
                    &thread,
                    "--post",
                    &owner.pr,
                ],
            );
            assert_eq!(
                last(&lines),
                format!("wrote vote-1-1-{cli}.md"),
                "{lines:?}"
            );
        }
        owner.log("discuss", "1-1 parties owner,codex,cursor");
        let settled = owner.ok(&["settle", "--dir", &dir, "--round", "1"]);
        assert_eq!(last(&settled), "due compile", "{settled:?}");
        owner.log("settled", &settled[settled.len() - 2]);

        // The compiled list: finding 1 kept, 2 dropped.
        owner.write(
            "findings-1.md",
            &format!(
                "heads: {head}\n## 1. blocking: X loses its last line\nx.txt:1\nit drops a line\nFix 1a: keep the last line\nsettled: accepted\n"
            ),
        );
        let checked = owner.ok(&[
            "check-worker",
            "--kind",
            "compiled",
            "--dir",
            &dir,
            "--round",
            "1",
        ]);
        assert_eq!(last(&checked), "findings-1.md: 1 blocking, 0 not blocking");
        owner.post("findings-1.md");
    }

    /// The step from its start to its first review's compiled list, as the
    /// brief orders it: implement, pipeline, risk and panel, the panel's
    /// review, triage with one contested item, its discussion, and the
    /// compiled list. Returns the owner's clone and the reviewed head.
    fn to_the_compiled_list(owner: &Owner) -> (PathBuf, String) {
        let (clone, head) = implement(owner);
        owner.pipeline(&head);
        assert_eq!(owner.read_context(), "go-on");
        owner.log("risk", "moderate one new file of the parser");
        assert_eq!(owner.s1("panel", &[]), ["panel codex cursor"]);
        first_review(owner, &head);
        triage_to_compiled(owner, &head);
        (clone, head)
    }

    /// The check of round 1's fix at `head`, from `before`, by Codex, which
    /// raised the finding; the check's list written and posted.
    fn check_the_fix(owner: &Owner, before: &str, head: &str) {
        let reserved = owner.s1("round-review", &["--prs", &owner.pr]);
        assert!(reserved.ends_with(&["review 2 of 3".to_owned(), "round 2".to_owned()]));
        let dir = owner.dir.display().to_string();
        let plan = owner.ok(&[
            "checks", "plan", "--dir", &dir, "--round", "1", "codex", "cursor",
        ]);
        assert_eq!(plan, ["codex 1"]);
        let template = references("v2/check.md");
        let prs = format!("prs={}", owner.pr);
        let printed = owner.s1(
            "brief",
            &[
                "--role",
                "check",
                "--reviewer",
                "codex",
                "--number",
                "1",
                "--template",
                &template,
                "--set",
                &prs,
            ],
        );
        let brief = printed[0].strip_prefix("brief ").expect("brief");
        let clone = owner.reviewer_clone();
        owner.codex_says(&format!(
            "heads: {head}\nsettled: 1\nlater: none\nblocking: 0   not blocking: 0"
        ));
        let (findings, answers) = (owner.at("findings-1.md"), owner.at("answers-1.md"));
        let lines = owner.s1(
            "review-cli",
            &[
                "--cli",
                "codex",
                "--role",
                "check",
                "--round",
                "2",
                "--attempt",
                "1",
                "--brief",
                brief,
                "--clone",
                &clone,
                "--prs",
                &owner.pr,
                "--findings",
                &findings,
                "--answers",
                &answers,
                "--before",
                before,
                "--only",
                "1",
                "--post",
                &owner.pr,
            ],
        );
        assert_eq!(last(&lines), "wrote findings-2-codex.md", "{lines:?}");
        let merged = owner.ok(&[
            "checks", "merge", "--dir", &dir, "--round", "1", "--into", "2", "codex",
        ]);
        assert_eq!(
            merged,
            ["wrote findings-2.md", "blocking: 0   not blocking: 0"]
        );
        owner.post("findings-2.md");
        owner.log("review", "2 ran codex failed -");
    }

    /// Write the hand-back of the step's end, rule 21's keys in order, each
    /// `-` unless `values` gives it.
    fn handback(owner: &Owner, verdict: &str, values: &[(&str, &str)]) -> String {
        let mut text = String::new();
        for key in [
            "step",
            "verdict",
            "mr",
            "head",
            "merged",
            "landing",
            "approvals",
            "done_by",
            "red_after",
            "risk",
            "reviewers",
            "contested",
            "settled",
            "rounds",
            "blocking",
            "other",
            "capped",
            "decided_alone",
            "escalate",
            "found",
            "next",
            "left",
        ] {
            let value = match key {
                "step" => "s1",
                "verdict" => verdict,
                _ => values
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map_or("-", |(_, value)| *value),
            };
            let _ = writeln!(text, "{key}: {value}");
        }
        assert!(text.lines().count() <= 25, "{text}");
        owner.write("handback.md", &text);
        text
    }

    /// The counts every hand-back of this step carries after round 1.
    const COUNTS: [(&str, &str); 10] = [
        ("red_after", "0"),
        ("risk", "moderate one new file of the parser"),
        ("contested", "1"),
        ("settled", "accepted 1 agreed 0 majority 0 tie 0 dropped 1"),
        ("blocking", "1"),
        ("other", "0"),
        ("capped", "0"),
        ("decided_alone", "0"),
        ("escalate", "none"),
        ("found", "none"),
    ];

    /// Step 5: the owner lands at `head` and hands back `merged`.
    fn land_and_hand_back(owner: &Owner, head: &str) {
        let agreed = format!("{head} rounds 2 blocking 1 other 0 capped 0 decided_alone 0");
        owner.log("agreed", &agreed);
        let landed = owner.s1("land", &["--prs", &owner.pr, "--heads", head]);
        let landing = last(&landed);
        assert!(landing.starts_with("merged"), "{landed:?}");
        let merge = owner.world.forge.state().changes[&owner.pr]
            .merge_commit
            .clone()
            .expect("merged");
        // The landing merged: the step's clones go before the hand-back.
        let clones = owner
            .world
            .run
            .step_dir("s1")
            .expect("step dir")
            .join("clones");
        assert!(fs::read_dir(&clones).expect("clones").next().is_some());
        let cleaned = owner.s1("clean", &["--prs", &owner.pr]);
        assert_eq!(
            last(&cleaned).split(' ').take(2).collect::<Vec<_>>(),
            ["freed", "s1"],
            "{cleaned:?}"
        );
        assert!(
            fs::read_dir(&clones).expect("clones").next().is_none(),
            "{cleaned:?}"
        );
        assert!(
            cleaned.iter().any(|line| line.starts_with("removed "))
                && !cleaned
                    .iter()
                    .any(|line| line.starts_with("busy ") || line.starts_with("kept ")),
            "{cleaned:?}"
        );
        let approvals: Vec<String> = landed
            .iter()
            .filter(|line| line.starts_with("approvals"))
            .map(|line| line.replace('\t', "|"))
            .collect();
        let approvals = if approvals.is_empty() {
            "none".to_owned()
        } else {
            approvals.join("\n")
        };
        let mut values = vec![
            ("mr", owner.pr.as_str()),
            ("head", head),
            ("merged", &merge),
            ("landing", landing),
            ("approvals", &approvals),
            ("reviewers", "review 1 codex cursor; check 2 codex"),
            ("rounds", "2"),
            ("left", "none"),
        ];
        values.extend(COUNTS);
        handback(owner, "merged", &values);
        let recorded = owner.s1("record", &[]);
        assert_eq!(last(&recorded), "next merged", "{recorded:?}");
        let table = owner.world.run.table().expect("table");
        assert_eq!(table.get("s1").expect("s1").state, StepState::Merged);
    }

    // Acceptance 4: the whole step, landed by its owner, every round file
    // on the PR.
    fn a_step_to_its_landing(kind: ForgeKind) {
        let owner = Owner::new(kind);
        let (clone, before) = to_the_compiled_list(&owner);

        // One fix round, made by the owner, then its pipeline and check.
        assert_eq!(owner.read_context(), "go-on");
        Owner::commit(
            &clone,
            "x.txt",
            "X\nlast\n",
            "Keep X's last line (part of #5)",
        );
        let head = owner.push(&clone, "keep the last line");
        owner.write("answers-1.md", &format!("## 1. fixed in {}\n", &head[..12]));
        let (answers, findings) = (owner.at("answers-1.md"), owner.at("findings-1.md"));
        owner.s1(
            "check-worker",
            &[
                "--kind",
                "answers",
                "--file",
                &answers,
                "--fixed",
                "1",
                "--disputed",
                "0",
                "--later",
                "0",
                "--findings",
                &findings,
            ],
        );
        owner.post("answers-1.md");
        owner.pipeline(&head);
        check_the_fix(&owner, &before, &head);

        land_and_hand_back(&owner, &head);
        owner.every_round_file_posted();
    }

    #[test]
    fn a_scripted_owner_lands_its_step_on_github() {
        a_step_to_its_landing(ForgeKind::GitHub);
    }

    #[test]
    fn a_scripted_owner_lands_its_step_on_gitlab() {
        a_step_to_its_landing(ForgeKind::GitLab);
    }

    /// Past the fixer limit at round 1's fix: the decisions posted, the
    /// fixer's brief, a wait on its file, the fixer's work (played by the
    /// test), and `fixer-check`. Returns the fixer's head.
    fn a_fixers_round(owner: &Owner, own: &Path) -> String {
        owner.context(150_000);
        assert_eq!(owner.read_context(), "fixer");
        owner.write("decisions-1.md", "");
        owner.post("decisions-1.md");
        let template = references("v2/fix.md");
        let prs = format!("prs={}", owner.pr);
        let handed = format!("clone={}", own.display());
        let printed = owner.s1(
            "brief",
            &[
                "--role",
                "fixer",
                "--number",
                "1",
                "--template",
                &template,
                "--set",
                &prs,
                "--set",
                &handed,
            ],
        );
        // Round 1's fixer is `<step> fix`, a later round's `<step> fix <n>`.
        assert_eq!(printed[1], "description s1 fix", "{printed:?}");
        owner.log("start", "s1 fix");
        let file = owner.at("fixer-1.md");
        let waited = owner.s1("await-file", &["--file", &file]);
        assert_eq!(last(&waited), "await: running");
        assert!(!owner.dir.join("handback.md").exists());

        // The fixer: in its owner's clone, the fix pushed, its answers and
        // file.
        assert_eq!(printed.len(), 4, "no `clone fresh:` line: {printed:?}");
        let brief = fs::read_to_string(printed[0].strip_prefix("brief ").expect("brief"))
            .expect("the brief");
        let clone = fs::canonicalize(own).expect("clone");
        assert!(brief.contains(&format!("in the clone at {}.", clone.display())));
        Owner::commit(
            &clone,
            "x.txt",
            "X\nlast\n",
            "Keep X's last line (part of #5)",
        );
        let head = owner.push(&clone, "keep the last line");
        let candidate = owner.at("candidate-answers-1.md");
        owner.write(
            "candidate-answers-1.md",
            &format!("## 1. fixed in {}\n", &head[..12]),
        );
        owner.write(
            "fixer-1.md",
            &format!(
                "round: 1\nhead: {head}\nanswers: {candidate} fixed 1 disputed 0 later 0\nchanged: kept X's last line\nchecks: none\n"
            ),
        );

        // Its call ended: the file, then its check.
        let waited = owner.s1("await-file", &["--file", &file, "--ended"]);
        assert_eq!(last(&waited), "await: exit 0");
        let checked = owner.s1("fixer-check", &["--round", "1", "--prs", &owner.pr]);
        assert_eq!(checked[1], format!("heads {head}"), "{checked:?}");
        assert!(
            owner
                .read("log.md")
                .contains(&format!(" handback: fix 1 {head} "))
        );
        owner.post("answers-1.md");
        head
    }

    // Acceptance 5: past the fixer limit at the first fix a fixer makes the
    // round's fixes; past the hand-back limit the owner hands back `more`,
    // and the successor's brief starts at the phase named.
    fn a_fixer_then_a_successor(kind: ForgeKind) {
        let owner = Owner::new(kind);
        let (clone, _) = to_the_compiled_list(&owner);
        let head = a_fixers_round(&owner, &clone);
        owner.pipeline(&head);

        // At the check, past the hand-back limit: hand back `more`.
        owner.context(250_000);
        assert_eq!(owner.read_context(), "hand-back");
        let next = "round 1 check: Codex checks finding 1";
        let mut values = vec![
            ("mr", owner.pr.as_str()),
            ("head", &head),
            ("approvals", "none"),
            ("reviewers", "review 1 codex cursor"),
            ("rounds", "1"),
            ("next", next),
        ];
        values.extend(COUNTS);
        handback(&owner, "more", &values);
        assert_eq!(owner.s1("record", &[]), ["next more"]);
        let template = references("v2/owner.md");
        let printed = owner.s1(
            "brief",
            &["--role", "owner", "--template", &template, "--why", "more"],
        );
        let text = fs::read_to_string(printed[0].strip_prefix("brief ").expect("brief"))
            .expect("brief file");
        let start = NextPhase::parse(next).expect("phase").start_line(
            &owner.dir.display().to_string(),
            std::slice::from_ref(&owner.pr),
            std::slice::from_ref(&head),
        );
        assert!(text.contains(&format!("**Start**: {start}")), "{text}");
    }

    #[test]
    fn past_the_limits_a_fixer_fixes_and_a_successor_goes_on_on_github() {
        a_fixer_then_a_successor(ForgeKind::GitHub);
    }

    #[test]
    fn past_the_limits_a_fixer_fixes_and_a_successor_goes_on_on_gitlab() {
        a_fixer_then_a_successor(ForgeKind::GitLab);
    }
}
