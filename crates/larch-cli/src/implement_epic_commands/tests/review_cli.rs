//! `review-cli`'s staging (#9179) and its answer (#9180) on both forges,
//! with a copy of a stored clone of the step, and the reviewer CLIs and git
//! answered in the test's process, but where a test says that it runs them.
#[cfg(test)]
pub(super) mod review_cli_tests {
    use super::super::{
        World, block_on, lines, loop_ledger::loop_ledger_tests::Loop, names, panel,
    };
    use crate::{
        gitlab_service::with_test_gitlab,
        implement_epic_commands::{
            BriefArgs, LogArgs, Outcome, PanelArgs, ReviewCliArgs, ReviewedArgs, RoundAdoptArgs,
            RoundFetchArgs, RoundPostArgs, Run, SettleArgs,
            account::EpicAccount,
            binding::set_test_forge,
            bindings::{TEST_NEWEST_PROTOCOL, set_test_var},
            carrying,
            cleaning::clones_dir,
            clone::{claim, clone_step},
            ledger::admit,
            outstanding::settle,
            programs::set_test_programs,
            restricting,
            review_cli::{
                CallSetup, call_environment, context::of_round, pins_of, review_cli,
                review_cli_verb, signed_in, still_admitted, test_waits,
            },
            reviewers::{EpicPanel, StartPanel, append_log, probe_bound},
            reviewing::reviewed,
            round_files::{round_adopt, round_fetch, round_post, round_review, write_carried},
            steps,
            watching::{CliCosts, cli_costs, driver_transcript},
        },
    };
    use larch_adapters::{GixRepository, account_health::lock_accounts, forge::GitLabOrigin};
    use larch_core::{
        ChildEnvironment, HeldFile, RepositoryRead as _, Revision,
        gitlab::{GitLabHost, GitLabProjectPath},
        implement_epic::{
            agreement::RECHECK_FILE,
            calls::Calls,
            cost::{
                Pricing,
                cli::{parse_usage, total_file_name, total_line},
                prices::PriceTable,
            },
            forge::{Branch, ChangeState, Comment, FailureKind, ForgeKind, Issue},
            inputs,
            panel_pins::{Cli, PanelPins, ReviewerProbe, Role, report_lines},
            reformat::{self, Recheck},
            rounds,
            settings::{ProbeLimits, cli_limits, probe_limits},
            staging::{MERGED_LINE, prompt},
            table::{StateTable, Step, StepKind},
        },
        review_engine::panel::{self as roles, SetupProbe},
        reviewer_panel::PanelUsage,
    };
    use larch_test_support::{
        AnsweringRunner, CallHook, FakeRunForge, GitRepository, HttpResponse, HttpResponseBuilder,
        IssueServiceStub, ProcessOutputBuilder, RecordedGit, StoredGit, StubRequest, git,
        recorded_merge, sorted_config,
    };
    use programs::{Called, Programs, Reply, until_another_waits, until_seen};
    use serde_json::{Value, json};
    use std::{
        collections::BTreeMap,
        env,
        ffi::OsString,
        fs,
        future::Future,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
        pin::Pin,
        sync::{Arc, Mutex},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    /// For a test whose subject no forge has its own rule for (#10254).
    const GITHUB: [ForgeKind; 1] = [ForgeKind::GitHub];
    const THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";
    const GITLAB_USER: &str = "/api/v4/user"; // lint-service-ownership: ok loopback fake GitLab route, not a client request
    const GITLAB_PROJECT: &str = "/api/v4/projects/g%2Fapp"; // lint-service-ownership: ok loopback fake GitLab route, not a client request
    const GITLAB_GRAPHQL: &str = "/api/graphql"; // lint-service-ownership: ok loopback fake GitLab route, not a client request

    /// An answer of another session, at heads that are none of a test's.
    const UNREAD: &str = "heads: 0123456789012345678901234567890123456789,-\nresult: none\n";
    const ANOTHER: &str = "9876543210987654321098765432109876543210,-";

    /// The branch checked out in `clone`.
    fn branch_of(clone: &Path) -> String {
        let head = read(clone, ".git/HEAD");
        let branch = head.trim_end().strip_prefix("ref: refs/heads/");
        branch.expect("a branch is checked out").to_owned()
    }

    fn commit(repository: &GitRepository, files: &[&str]) -> String {
        for file in files {
            repository
                .write(file, format!("{file}\n").as_bytes())
                .expect("write");
            git(repository.root(), &["add", "--", file]);
        }
        git(repository.root(), &["commit", "--quiet", "-m", files[0]]);
        resolved(repository.root(), "HEAD")
    }

    /// The commit that `revision` names in the repository `dir`.
    fn resolved(dir: &Path, revision: &str) -> String {
        GixRepository::open(dir)
            .expect("repository")
            .resolve_revision(&Revision::new(revision))
            .expect(revision)
            .to_hex()
    }

    fn merge_base(repository: &GitRepository, one: &str, other: &str) -> String {
        let repository = GixRepository::open(repository.root()).expect("repository");
        let id = |name| {
            repository
                .resolve_revision(&Revision::new(name))
                .expect(name)
        };
        let bases = repository
            .merge_bases(&id(one), &id(other))
            .expect("merge bases");
        bases.first().expect("a merge base").to_hex()
    }

    /// A test world: a protocol-2 run whose step `s1` is on issue `<app>#5`
    /// (two comments and a system note) with PR 1 (`low` on `main`) and PR
    /// 2 (`up` on `low`, adding two files), served from a bare repository,
    /// and a fake Codex.
    struct Setup {
        world: World,
        run: Run,
        source: GitRepository,
        bare: String,
        prs: [String; 2],
        programs: Arc<Programs>,
        hook: Hooked,
        bin: PathBuf,
        record: PathBuf,
        brief: PathBuf,
    }

    /// What the fake Codex does with its staging directory while it runs, and
    /// how it ends, if not by its answer.
    type Hook =
        dyn Fn(PathBuf) -> Pin<Box<dyn Future<Output = Option<Reply>> + Send>> + Send + Sync;
    type Hooked = Arc<Mutex<Option<Arc<Hook>>>>;

    /// The numbers of the items of `name` in the staging directory.
    fn numbers(stage: &Path, name: &str) -> Vec<String> {
        read(stage, name)
            .lines()
            .filter_map(|line| line.strip_prefix("## ")?.split_once(". "))
            .map(|(number, _)| number.to_owned())
            .filter(|number| number.bytes().all(|byte| byte.is_ascii_digit()))
            .collect()
    }

    /// The lines of `file`, none when it is not there.
    fn lines_in(file: &Path) -> usize {
        fs::read_to_string(file).unwrap_or_default().lines().count()
    }

    /// The fake Codex of [`Setup::fake_codex`].
    async fn codex(record: PathBuf, hook: Option<Arc<Hook>>, called: Called) -> Reply {
        let at = |name: &str| record.with_extension(name);
        let add = |name: &str, line: &str| {
            let text = fs::read_to_string(at(name)).unwrap_or_default();
            fs::write(at(name), format!("{text}{line}\n")).expect("record");
        };
        add("started", "started");
        add("args", &called.arguments.join(" "));
        fs::write(at("pwd"), format!("{}\n", called.directory.display())).expect("pwd");
        fs::write(at("stdin"), &called.stdin).expect("stdin");
        let stage = called
            .stdin
            .lines()
            .find_map(|line| line.strip_prefix("Read ")?.split_once("/brief.md first"))
            .map(|(stage, _)| PathBuf::from(stage))
            .expect("a staging directory");
        if let Some(hook) = hook
            && let Some(end) = hook(stage.clone()).await
        {
            return end;
        }
        let out = called
            .arguments
            .iter()
            .position(|argument| argument == "--output-last-message");
        let out = &called.arguments[out.expect("an answer's file") + 1];
        let answer = fs::read_to_string(at("answer")).unwrap_or_else(|_| {
            let role = stage
                .file_name()
                .expect("a name")
                .to_string_lossy()
                .into_owned();
            let body = if role.starts_with("review-check-") {
                let settled = numbers(&stage, "findings.md").join(",");
                let settled = if settled.is_empty() { "none" } else { &settled };
                format!("settled: {settled}\nlater: none\nblocking: 0   not blocking: 0")
            } else if role.starts_with("review-discuss-") {
                let items = numbers(&stage, "thread.md");
                let votes = items
                    .iter()
                    .map(|item| format!("## {item}. keep: fine\nseverity: blocking\n"))
                    .collect::<Vec<_>>()
                    .concat();
                format!("{votes}keep: {}   drop: 0   amend: 0", items.len())
            } else {
                "result: none\nblocking: 0   not blocking: 0".to_owned()
            };
            let heads = read(&stage, "heads").lines().collect::<Vec<_>>().join(",");
            format!("<<<IMPLEMENT-EPIC-ANSWER\nheads: {heads}\n{body}\nIMPLEMENT-EPIC-ANSWER>>>\n")
        });
        fs::write(out, answer).expect("the answer");
        let thread = fs::read_to_string(at("thread")).unwrap_or_else(|_| THREAD.to_owned());
        let usage = fs::read_to_string(at("usage")).unwrap_or_else(|_| turn(10, 4, 3));
        let started = json!({"type": "thread.started", "thread_id": thread.trim_end()});
        Reply {
            stderr: "codex: a line of its own error output\n".to_owned(),
            ..Reply::says(format!("{started}\n{usage}"))
        }
    }

    fn setup(kind: ForgeKind) -> Setup {
        let names = names(kind);
        // GitHub's `#1` is the first PR's, so its epic has another number.
        let epic = names.epic.replace("#1", "#100");
        let world = World::new(kind, &epic);
        let source = GitRepository::stored(StoredGit::ReviewStack).expect("fixture");
        let bare = source.workspace_root().join("served.git");
        StoredGit::ReviewStack
            .unpack("served.git", &bare, source.workspace_root())
            .expect("served repository");
        let bare = bare.display().to_string();
        world.forge.add_project(names.app);
        world
            .forge
            .state()
            .settings
            .get_mut(names.app)
            .expect("project")
            .clone_url = bare.clone();
        let issue = format!("{}#5", names.app);
        world.forge.add_issue(&issue, "Do it", "Make X.");
        world
            .forge
            .add_issue(&world.run.epic(), "All of it", "The shared rules.");
        {
            let comment = |id: &str, author: &str, at: &str, body: &str, system: bool| Comment {
                id: id.to_owned(),
                author: author.to_owned(),
                author_id: String::new(),
                trusted: true,
                body: body.to_owned(),
                created_at: at.to_owned(),
                system,
                internal: false,
            };
            let mut state = world.forge.state();
            let comments = &mut state.issues.get_mut(&issue).expect("issue").comments;
            comments.push(comment(
                "1",
                "ann",
                "2026-12-01T10:00:00Z",
                "Looks right.",
                false,
            ));
            comments.push(comment(
                "2",
                "",
                "2026-12-01T11:00:00Z",
                "changed the description",
                true,
            ));
            comments.push(comment(
                "3",
                "bob",
                "2026-12-02T09:00:00Z",
                "Make Y instead of X.",
                false,
            ));
            drop(state);
        }
        let run = world.run.clone();
        run.write("protocol", "2\n").expect("protocol");
        let pr = |number: u32| format!("{}{}{number}", names.app, names.change);
        let prs = [pr(1), pr(2)];
        let mut step = Step::new("s1", StepKind::Issue, Some(&issue));
        step.mr = prs.to_vec();
        run.save_table(&StateTable::new(vec![
            step,
            Step::new("s2", StepKind::Issue, None),
        ]))
        .expect("table");
        let bin = world.scratch().join("bin");
        let record = world.scratch().join("record");
        let brief = world.scratch().join("brief.md");
        fs::write(&brief, "Review the PRs.\n").expect("brief");
        let setup = Setup {
            world,
            run,
            source,
            bare,
            prs,
            programs: Arc::default(),
            hook: Arc::default(),
            bin,
            record,
            brief,
        };
        setup.add(0, "low", "main");
        setup.add(1, "up", "low");
        setup.fake_codex();
        setup.log("note", "its review panel: codex sonnet");
        setup
    }

    impl Setup {
        fn head(&self, branch: &str) -> String {
            resolved(self.source.root(), &format!("refs/heads/{branch}"))
        }

        /// Add PR `index + 1` from `branch` into `base` at the branch's head,
        /// with the forge's merge base of the two.
        fn add(&self, index: usize, branch: &str, base: &str) {
            let pr = &self.prs[index];
            self.world.forge.add_change(pr, branch, &self.head(branch));
            let merge_base = merge_base(&self.source, base, branch);
            let mut state = self.world.forge.state();
            let change = state.changes.get_mut(pr).expect("change");
            change.base = base.to_owned();
            change.merge_base = Some(merge_base);
            change.title = format!("PR {}", index + 1);
            change.description = format!("Does part {}.", index + 1);
            drop(state);
            self.serve(base, &self.head(base));
        }

        /// The forge gives `branch` the tip `tip`.
        fn serve(&self, branch: &str, tip: &str) {
            let project = names(self.world.dyn_forge().kind()).app;
            self.world.forge.state().branches.insert(
                format!("{project}:{branch}"),
                Branch {
                    head: tip.to_owned(),
                    protected: false,
                    default: false,
                },
            );
        }

        /// Push `branch` to the served repository and give the forge its head.
        fn push(&self, index: usize, branch: &str) {
            git(
                self.source.root(),
                &["push", "--quiet", "--force", &self.bare, branch],
            );
            let head = self.head(branch);
            self.world
                .forge
                .state()
                .changes
                .get_mut(&self.prs[index])
                .expect("change")
                .head = head;
        }

        fn change(&self, index: usize, edit: impl FnOnce(&mut larch_test_support::FakeChange)) {
            edit(
                self.world
                    .forge
                    .state()
                    .changes
                    .get_mut(&self.prs[index])
                    .expect("change"),
            );
        }

        /// A fake Codex that records each start, its directory and its
        /// prompt, does what [`Self::hook`] says, and
        /// answers `<record>.answer`, else an answer in form for its role
        /// made from what was staged: a review with no finding, a check
        /// settling every finding, a vote keeping every item. It writes a
        /// line of its own to its error output. Its thread is `THREAD`, or
        /// the one in `<record>.thread`, then the events of `<record>.usage`,
        /// else one turn's.
        fn fake_codex(&self) {
            let (record, hook) = (self.record.clone(), self.hook.clone());
            self.programs.answer("codex", move |called| {
                let hook = hook.lock().expect("hook").clone();
                codex(record.clone(), hook, called)
            });
        }

        fn started(&self) -> bool {
            self.record.with_extension("started").exists()
        }

        /// The reviewer's clone of the step. It is the stored one while the PRs
        /// and what is served are as stored, else the one that `clone` makes.
        fn clone(&self) -> PathBuf {
            let project = names(self.world.dyn_forge().kind()).app;
            let state = self.world.forge.state();
            let as_stored = [("low", "main"), ("up", "low")].iter().zip(&self.prs).all(
                |((branch, base), pr)| {
                    let change = &state.changes[pr];
                    change.state == ChangeState::Open
                        && change.source_project.as_deref() == Some(project)
                        && change.branch == *branch
                        && change.base == *base
                },
            );
            drop(state);
            if !(as_stored && self.serves_what_is_stored()) {
                return self.clone_with_git();
            }
            let step = self.run.step_dir("s1").expect("step dir");
            let clones = clones_dir(&step).expect("clones");
            let (clone, _) = claim(&clones, "s1").expect("a directory");
            StoredGit::ReviewStack
                .unpack("clone", &clone, self.source.workspace_root())
                .expect("clone");
            clone
        }

        /// Whether nothing was pushed to the served repository, whose branches
        /// are all packed as stored, and none was deleted.
        fn serves_what_is_stored(&self) -> bool {
            let bare = Path::new(&self.bare);
            let packed = read(bare, "packed-refs");
            listed(&bare.join("refs/heads")).is_empty()
                && ["main", "low", "up"]
                    .iter()
                    .all(|branch| packed.contains(&format!(" refs/heads/{branch}\n")))
        }

        /// The clone of the step that `clone` makes.
        fn clone_with_git(&self) -> PathBuf {
            set_test_programs(Arc::new(RecordedGit::new("none")));
            let prs = self.prs.join(",");
            let lines = block_on(clone_step(
                self.world.dyn_forge(),
                &self.run,
                "s1",
                Some(&prs),
                None,
            ))
            .expect("clone");
            PathBuf::from(lines[0].split('\t').nth(1).expect("dir"))
        }

        fn args(&self, clone: &Path, role: &str, round: &str) -> ReviewCliArgs {
            ReviewCliArgs {
                run: Some(self.run.dir.clone()),
                step: Some("s1".to_owned()),
                cli: Some("codex".to_owned()),
                role: Some(role.to_owned()),
                brief: Some(self.brief.clone()),
                clone: Some(clone.to_path_buf()),
                round: Some(round.to_owned()),
                attempt: Some("1".to_owned()),
                prs: Some(self.prs.join(",")),
                ..ReviewCliArgs::default()
            }
        }

        /// Call as the staging tests do: the call's own reviewer file
        /// removed first, so each call stages; exit 0 required.
        fn call_with(&self, args: &ReviewCliArgs, pins: &PanelPins) -> Result<Vec<String>, String> {
            if let (Some(step), Some(role), Some(round), Some(cli)) =
                (&args.step, &args.role, &args.round, &args.cli)
            {
                let reviewer = args.for_cli.as_ref().unwrap_or(cli);
                let name = if role == "discuss" {
                    format!("vote-{round}-{reviewer}.md")
                } else {
                    format!("findings-{round}-{reviewer}.md")
                };
                let _ = fs::remove_file(self.run.dir.join("steps").join(step).join(name));
            }
            self.outcome_with(args, pins).map(|outcome| {
                assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
                outcome.lines
            })
        }

        /// The call's outcome, whatever its exit.
        fn outcome_with(&self, args: &ReviewCliArgs, pins: &PanelPins) -> Result<Outcome, String> {
            block_on(self.reviewing(args, pins))
        }

        /// The call's end, or none when its process is gone once `cut` is told.
        fn outcome_unless(
            &self,
            args: &ReviewCliArgs,
            cut: &tokio::sync::Notify,
        ) -> Option<Result<Outcome, String>> {
            let pins = PanelPins::shipped().expect("shipped pins");
            block_on(async {
                tokio::select! {
                    ended = self.reviewing(args, &pins) => Some(ended),
                    () = cut.notified() => None,
                }
            })
        }

        async fn reviewing(
            &self,
            args: &ReviewCliArgs,
            pins: &PanelPins,
        ) -> Result<Outcome, String> {
            let limits = cli_limits(|_| None).expect("limits");
            let path = format!("{}:/usr/bin:/bin", self.bin.display());
            let environment = [(ChildEnvironment::Path, OsString::from(path))];
            let setup = CallSetup {
                runner: &*self.programs,
                pins,
                limits: &limits,
                environment: &environment,
                codex_env_key: false,
                codex_route: larch_core::accounts::AccountRoute::Login,
                account: None,
            };
            review_cli(
                self.world.dyn_forge(),
                &self.run,
                args,
                &setup,
                std::future::pending(),
            )
            .await
        }

        fn call(&self, args: &ReviewCliArgs) -> Result<Vec<String>, String> {
            self.call_with(args, &super::super::spied_clis::known_pins())
        }
    }

    /// The directory of the assignment `name`'s last call, `<name>.out` its
    /// output; one that is not there when no call left one.
    fn stage(clone: &Path, name: &str) -> PathBuf {
        let scratch = clone.join(".git/scratch");
        let (name, out) = name
            .strip_suffix(".out")
            .map_or((name, ""), |name| (name, ".out"));
        (1..20)
            .rev()
            .map(|call| scratch.join(format!("{name}-call{call}{out}")))
            .find(|dir| dir.exists())
            .unwrap_or_else(|| scratch.join(name))
    }

    fn listed(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("stage")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    fn read(dir: &Path, name: &str) -> String {
        fs::read_to_string(dir.join(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    /// Protocol 3's calls are priced by its own table, so no setting gives them a model.
    #[test]
    fn a_setting_replaces_the_models_of_protocol_two_alone() {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("reviewers.tsv");
        fs::write(
            &path,
            "role\tcli\tmodel\teffort\nreview\topus\tclaude-other\thigh\n",
        )
        .expect("pins");
        let model = |protocol| {
            let lookup = |_: &str| Some(path.display().to_string());
            let pins = pins_of(protocol, lookup).expect("pins");
            pins.pin(Role::Review, Cli::Opus)
                .expect("opus")
                .model
                .clone()
        };
        let shipped = PanelPins::shipped().expect("shipped");
        let shipped = &shipped.pin(Role::Review, Cli::Opus).expect("opus").model;
        assert_eq!((model(2).as_str(), &model(3)), ("claude-other", shipped));
    }

    /// #10081: the epic and the issues that the step's issue refers to are
    /// staged, and every call of the round has the same copy of them.
    #[test]
    fn a_round_stages_the_epic_and_the_issues_the_issue_refers_to() {
        for kind in KINDS {
            let setup = setup(kind);
            let app = names(kind).app;
            let epic = setup.run.epic();
            let forge = &setup.world.forge;
            forge.add_issue(&format!("{app}#7"), "The list", "Check A and B.");
            forge
                .state()
                .issues
                .get_mut(&format!("{app}#5"))
                .expect("issue")
                .body = format!(
                "Read the epic. Do the checks of #7, and see #8, else/where#9 and {app}#5."
            );
            let clone = setup.clone();
            setup
                .call(&setup.args(&clone, "review", "1"))
                .expect("review");
            let first = stage(&clone, "review-review-1-codex-1");
            let had: Vec<String> = ["epic.md", "issues", "issue-1.md"]
                .map(|name| read(&first, name))
                .to_vec();
            assert!(had[0].contains("The shared rules."), "{}", had[0]);
            assert_eq!(
                had[1],
                format!(
                    "issue-1.md {app}#7\n- {app}#8: it can't be read\n- else/where#9: its project is outside the run\n"
                )
            );
            assert!(had[2].contains("Check A and B."), "{}", had[2]);

            // Both move while the round goes on.
            forge.add_issue(&epic, "All of it", "Other rules.");
            forge.add_issue(&format!("{app}#7"), "The list", "Check C.");
            let run = &setup.run;
            let request = |round| {
                let forge = setup.world.dyn_forge();
                block_on(async {
                    let issue = format!("{app}#5");
                    let issue = forge.read_issue(&issue).await.expect("issue");
                    of_round(forge, run, ("s1", round), (&issue, &[])).await
                })
                .expect("context")
            };
            let of = |files: &[(String, String)], name: &str| {
                let found = files.iter().find(|(held, _)| held == name);
                found.expect("staged").1.clone()
            };
            assert_eq!(of(&request(1), "epic.md"), had[0]);
            assert_eq!(of(&request(1), "issue-1.md"), had[2]);
            // A later round reads them as they are then.
            assert!(of(&request(2), "epic.md").contains("Other rules."));
            assert!(of(&request(2), "issue-1.md").contains("Check C."));
        }
    }

    /// #10615: the epic, and another epic that the issue names, are staged without what
    /// `/epic` records in them, and a damaged record stays.
    #[test]
    fn an_epic_is_staged_without_the_record_of_epic() {
        for kind in KINDS {
            let setup = setup(kind);
            let (app, epic) = (names(kind).app, setup.run.epic());
            let forge = &setup.world.forge;
            let other = format!("{app}#7");
            let record = "<!-- larch:epic-proposal:start -->\n{\"leaves\":[]}\n<!-- larch:epic-proposal:end -->\n";
            let staged = |record: &str, round| {
                let body = format!("Before.\n{record}After.\n");
                forge.add_issue(&epic, "All of it", &body);
                forge.add_issue(&other, "[EPIC] Another", &body);
                let forge = setup.world.dyn_forge();
                let issue = Issue {
                    reference: format!("{app}#5"),
                    body: "See #7.".to_owned(),
                    ..Issue::default()
                };
                let files = block_on(of_round(forge, &setup.run, ("s1", round), (&issue, &[])));
                let files = files.expect("context");
                ["epic.md", "issue-1.md"].map(|name| {
                    let found = files.iter().find(|(held, _)| held == name);
                    found.expect("staged").1.clone()
                })
            };
            for text in staged(record, 1) {
                assert!(text.ends_with("\n\nBefore.\nAfter.\n"), "{text}");
            }
            let open = record
                .split_once("<!-- larch:epic-proposal:end")
                .expect("an end")
                .0;
            for text in staged(open, 2) {
                assert!(
                    text.ends_with(&format!("\n\nBefore.\n{open}After.\n")),
                    "{text}"
                );
            }
        }
    }

    /// Acceptance 1 and 8: a review of two PRs stages exactly its files,
    /// detaches the clone at the last head, and calls Codex in the clone
    /// with the one-line prompt.
    #[test]
    fn a_review_of_two_prs_stages_the_issue_the_prs_and_their_diffs() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            let lines = setup
                .call(&setup.args(&clone, "review", "1"))
                .expect("review");
            let dir = stage(&clone, "review-review-1-codex-1");
            assert_eq!(
                lines,
                [
                    format!("staged {}", dir.display()),
                    format!("answered codex {THREAD}"),
                    "wrote findings-1-codex.md".to_owned(),
                ]
            );
            assert_eq!(
                listed(&dir),
                [
                    "brief.md",
                    "diff-1.patch",
                    "diff-2.patch",
                    "epic.md",
                    "heads",
                    "issue.md",
                    "issues",
                    "pr-1.md",
                    "pr-2.md"
                ]
            );
            let issue = read(&dir, "issue.md");
            let names = names(kind);
            assert!(
                issue.starts_with(&format!("https://forge.test/{}#5\n", names.app)),
                "{issue}"
            );
            let first = issue.find("Looks right.").expect("first comment");
            let last = issue.find("Make Y instead of X.").expect("last comment");
            assert!(first < last, "oldest first");
            assert!(issue.contains("## Comment by bob at 2026-12-02T09:00:00Z"));
            assert!(!issue.contains("changed the description"), "{issue}");
            assert_eq!(
                read(&dir, "pr-2.md"),
                format!(
                    "# PR 2\n\nhttps://forge.test/{}\n\nDoes part 2.\n",
                    setup.prs[1]
                )
            );
            assert_eq!(
                read(&dir, "heads"),
                format!("{}\n{}\n", setup.head("low"), setup.head("up"))
            );
            assert_eq!(read(&dir, "brief.md"), "Review the PRs.\n");
            let low = read(&dir, "diff-1.patch");
            assert!(
                low.contains("+++ b/low.txt") && !low.contains("up.txt"),
                "{low}"
            );
            let up = read(&dir, "diff-2.patch");
            assert!(
                up.contains("+++ b/up.txt") && up.contains("+++ b/other.txt"),
                "{up}"
            );
            assert!(
                !up.contains("low.txt"),
                "the stack's upper diff is its own: {up}"
            );
            assert_eq!(resolved(&clone, "HEAD"), setup.head("up"));
            let detached = format!("{}\n", setup.head("up"));
            assert_eq!(read(&clone, ".git/HEAD"), detached);
            let stdin = fs::read_to_string(setup.record.with_extension("stdin")).expect("stdin");
            assert_eq!(
                stdin,
                prompt(&dir.display().to_string(), &clone.display().to_string())
            );
            let pwd = fs::read_to_string(setup.record.with_extension("pwd")).expect("pwd");
            assert_eq!(pwd.trim(), clone.display().to_string());
            let out = stage(&clone, "review-review-1-codex-1.out");
            assert!(
                read(&out, "answer.md").starts_with("<<<IMPLEMENT-EPIC-ANSWER\nheads: "),
                "the answer text is kept beside the raw output"
            );
            assert!(out.join("call.stdout").is_file());
            assert!(
                git(&clone, &["status", "--porcelain"]).is_empty(),
                "nothing staged is a change of the tree"
            );
        }
    }

    /// The files under `dir`, by their paths, without what a stored
    /// repository leaves out.
    fn files_below(dir: &Path, below: &str, files: &mut BTreeMap<String, Vec<u8>>) {
        for name in listed(dir) {
            let (path, below) = (dir.join(&name), format!("{below}/{name}"));
            if [
                "/.git/logs",
                "/.git/hooks",
                "/.git/description",
                "/.git/FETCH_HEAD",
                // It holds the dates of the files.
                "/.git/index",
                "/.git/info/exclude",
            ]
            .contains(&below.as_str())
            {
                continue;
            }
            if path.is_dir() {
                files_below(&path, &below, files);
                continue;
            }
            let mut bytes = fs::read(&path).expect("read");
            if below.starts_with("/.git/objects/") {
                // Its name is the hash of what it holds.
                bytes.clear();
            } else if below == "/.git/config" {
                // What git adds for the host's file system, and its order.
                let text = String::from_utf8(bytes)
                    .expect("text")
                    .lines()
                    .filter(|line| {
                        !line.contains("ignorecase") && !line.contains("precomposeunicode")
                    })
                    .flat_map(|line| [line, "\n"])
                    .collect::<String>();
                bytes = sorted_config(&text).into_bytes();
            }
            files.insert(below, bytes);
        }
    }

    /// The tests start from a stored clone, so it must be what `clone` makes.
    #[test]
    fn the_stored_clone_is_the_one_that_clone_makes() {
        let setup = setup(ForgeKind::GitHub);
        // The second in this order, since `clone` borrows from one that is there.
        let [made, stored] = [setup.clone_with_git(), setup.clone()].map(|clone| {
            assert_eq!(git(&clone, &["status", "--porcelain"]), "");
            let mut files = BTreeMap::new();
            files_below(&clone, "", &mut files);
            files
        });
        assert_eq!(
            stored.keys().collect::<Vec<_>>(),
            made.keys().collect::<Vec<_>>()
        );
        for (path, bytes) in stored {
            assert_eq!(
                String::from_utf8_lossy(&bytes),
                String::from_utf8_lossy(&made[&path]),
                "{path}"
            );
        }
    }

    /// Acceptance 2: a stack whose lower PR merged and whose branch is gone.
    #[test]
    fn a_merged_lower_pr_stages_its_description_and_no_diff() {
        for kind in KINDS {
            let setup = setup(kind);
            git(
                setup.source.root(),
                &["merge", "--quiet", "--no-ff", "--no-edit", "low"],
            );
            git(
                setup.source.root(),
                &["push", "--quiet", &setup.bare, "main"],
            );
            git(
                setup.source.root(),
                &["push", "--quiet", &setup.bare, ":low"],
            );
            setup.change(0, |change| {
                change.state = ChangeState::Merged;
                change.merge_commit = Some("c".repeat(40));
            });
            let merge_base = merge_base(&setup.source, "main", "up");
            setup.change(1, |change| {
                change.base = "main".to_owned();
                change.merge_base = Some(merge_base.clone());
            });
            let clone = setup.clone();
            setup
                .call(&setup.args(&clone, "review", "1"))
                .expect("review");
            let dir = stage(&clone, "review-review-1-codex-1");
            assert!(read(&dir, "pr-1.md").contains(MERGED_LINE));
            assert_eq!(read(&dir, "heads"), format!("-\n{}\n", setup.head("up")));
            assert!(!dir.join("diff-1.patch").exists());
            let up = read(&dir, "diff-2.patch");
            assert!(up.contains("up.txt") && !up.contains("low.txt"), "{up}");
            if kind == ForgeKind::GitLab {
                continue;
            }
            let mut check = setup.args(&clone, "check", "2");
            check.findings = Some(setup.findings("## 1. blocking: one\n"));
            check.before = Some(format!("-,{}", setup.head("up")));
            setup.call(&check).expect("check");
            let fix = stage(&clone, "review-check-2-codex-1");
            assert!(!fix.join("fix-1.patch").exists());
            assert_eq!(read(&fix, "fix-2.patch"), "");
            // The merged PR's slot takes no other PR, nor a head.
            check.before = Some(format!("{0},{0}", setup.head("up")));
            let why = setup.call(&check).expect_err("a head in the merged slot");
            assert!(why.contains("last read at -"), "{why}");
            check.before = None;
            setup.change(0, |change| change.state = ChangeState::Open);
            let why = setup.call(&check).expect_err("an open PR in its slot");
            assert!(why.contains("was read as merged"), "{why}");
            setup.change(0, |change| change.state = ChangeState::Merged);
            check.before = Some("-,-".to_owned());
            let why = setup.call(&check).expect_err("open PR before -");
            assert!(why.contains("which is open"), "{why}");
            setup.change(1, |change| change.state = ChangeState::Merged);
            let why = setup
                .call(&setup.args(&clone, "review", "3"))
                .expect_err("all merged");
            assert!(why.contains("every PR is merged"), "{why}");
        }
    }

    /// Round 1's compiled findings in `run`, written against `heads`.
    fn findings_at(run: &Run, heads: &str, text: &str) -> PathBuf {
        let path = run.step_dir("s1").expect("step dir").join("findings-1.md");
        fs::write(&path, format!("{heads}\n{text}")).expect("findings");
        path
    }

    impl Setup {
        /// Round 1's compiled findings, written against the PRs' heads now,
        /// which its one reviewer read.
        fn findings(&self, text: &str) -> PathBuf {
            let read = self.dir().join("findings-1-codex.md");
            if !read.exists() {
                fs::write(read, format!("{}\nresult: none\n", self.heads_line())).expect("read");
            }
            findings_at(&self.run, &self.heads_line(), text)
        }

        /// Round 1's findings under `headings`, each raised by Codex and
        /// Cursor, who both answered it.
        fn raised_by_both(&self, headings: &[&str]) -> PathBuf {
            let read = format!("{}\nresult: none\n", self.heads_line());
            self.step_file("findings-1-cursor.md", &read);
            let text: Vec<String> = headings
                .iter()
                .map(|heading| format!("{heading}\nraised by: codex, cursor\n"))
                .collect();
            self.findings(&text.concat())
        }

        /// Files whose finding numbers count, or not, for a check of round 1
        /// at the heads now, `read_at` those round 1 read.
        fn numbered_files(&self, read_at: &str) {
            let now = self.heads_line();
            for (name, heads, text) in [
                (
                    "triage-1.md",
                    read_at,
                    "## 5. keep: a\nraised: cursor-1\n## 9. keep: a\n",
                ),
                (
                    "findings-2-cursor.md",
                    now.as_str(),
                    "## 30. blocking: this round's\n",
                ),
                ("findings-1-codex.md", read_at, "## 2. blocking: earlier\n"),
                ("findings-1-cursor.md", read_at, "result: none\n"),
            ] {
                self.step_file(name, &format!("{heads}\n{text}"));
            }
        }

        fn step_file(&self, name: &str, text: &str) {
            let dir = self.run.step_dir("s1").expect("step dir");
            fs::write(dir.join(name), text).expect("step file");
        }
    }

    /// Acceptance 3 and 6: a check stages its findings, answers, fix
    /// patches and `highest`.
    #[test]
    fn a_check_stages_the_findings_checked_their_answers_and_the_fix() {
        for kind in GITHUB {
            let setup = setup(kind);
            let before = setup.head("up");
            let read_at = setup.heads_line();
            git(setup.source.root(), &["checkout", "--quiet", "up"]);
            commit(&setup.source, &["fix.txt"]);
            setup
                .source
                .write("up.txt", b"up.txt\nfixed\n")
                .expect("write");
            git(setup.source.root(), &["commit", "--quiet", "-am", "fix up"]);
            git(setup.source.root(), &["checkout", "--quiet", "main"]);
            setup.push(1, "up");
            let clone = setup.clone();
            setup.numbered_files(&read_at);
            let mut args = setup.args(&clone, "check", "2");
            args.findings = Some(findings_at(
                &setup.run,
                &read_at,
                "settled: 1\nlater: none\n\n## 2. blocking: two (open after round 1)\n\nsee\nsettled: 1\n\n## 5. not blocking: five (new)\n\n## 7. blocking: seven (new)\n",
            ));
            let answers = setup.world.scratch().join("answers-in.md");
            fs::write(
                &answers,
                "fixed: 2\n\n## 2. fixed in abc1234\n\nhow\n\n## 5. later\n\n## 7. disputed: no\n",
            )
            .expect("answers");
            args.answers = Some(answers);
            args.only = Some("2,7".to_owned());
            args.before = Some(format!("{},{before}", setup.head("low")));
            setup.call(&args).expect("check");
            let dir = stage(&clone, "review-check-2-codex-1");
            assert_eq!(
                listed(&dir),
                [
                    "answers.md",
                    "brief.md",
                    "diff-1.patch",
                    "diff-2.patch",
                    "epic.md",
                    "findings.md",
                    "fix-1.patch",
                    "fix-2.patch",
                    "heads",
                    "highest",
                    "issue.md",
                    "issues",
                    "pr-1.md",
                    "pr-2.md"
                ]
            );
            assert_eq!(
                read(&dir, "findings.md"),
                format!(
                    "{read_at}\n\n## 2. blocking: two (open after round 1)\n\nsee\nsettled: 1\n\n## 7. blocking: seven (new)\n"
                )
            );
            assert_eq!(
                read(&dir, "answers.md"),
                "## 2. fixed in abc1234\n\nhow\n\n## 7. disputed: no\n"
            );
            assert_eq!(
                read(&dir, "highest"),
                "9\n",
                "the triage's 9; this round's 30 left out"
            );
            let fix = read(&dir, "fix-2.patch");
            assert!(fix.contains("+fixed") && fix.contains("fix.txt"), "{fix}");
            assert!(!fix.contains("other.txt"), "{fix}");
            assert_eq!(read(&dir, "fix-1.patch"), "");
            let up = read(&dir, "diff-2.patch");
            for path in ["up.txt", "other.txt", "fix.txt"] {
                assert!(up.contains(path), "{up}");
            }
        }
    }

    impl Setup {
        /// Commit `files` to PR 1's branch and push it; the new head.
        fn push_low(&self, files: &[(&str, &str)]) -> String {
            git(self.source.root(), &["checkout", "--quiet", "low"]);
            for (path, text) in files {
                self.source.write(path, text.as_bytes()).expect("write");
            }
            git(self.source.root(), &["add", "-A"]);
            git(self.source.root(), &["commit", "--quiet", "-m", "change"]);
            git(self.source.root(), &["checkout", "--quiet", "main"]);
            self.push(0, "low");
            self.head("low")
        }

        /// The call's `--paths` is refused for `why` before its CLI starts.
        fn limit_refused(&self, args: &ReviewCliArgs, why: &str) {
            let _ = fs::remove_file(self.record.with_extension("started"));
            let error = self.call(args).expect_err(why);
            assert!(error.contains(why), "{error}");
            assert!(error.contains("read the whole change with no --paths"));
            assert!(!self.started());
        }
    }

    /// The recheck of `pr`'s `head` from `base`, in `clone`, that found `paths`.
    fn recheck_of(
        clone: &Path,
        (pr, base, head): (&str, &str, &str),
        body: &str,
        paths: &[String],
    ) -> Recheck {
        let made = restricting::changed(clone, base, head).expect("trees");
        Recheck {
            step: "s1".to_owned(),
            pr: pr.to_owned(),
            head: head.to_owned(),
            target: "main".to_owned(),
            base: base.to_owned(),
            commands: reformat::instructions(&reformat::parse_block(body).expect("block")),
            rest: reformat::rest(&made, paths),
            paths: paths.to_vec(),
        }
    }

    /// #9789: `--paths` limits a review only to what a recheck found, with the
    /// rest at the staged head as the formatters left it, and never a fix.
    #[test]
    fn a_path_limit_is_proved_at_the_staged_head() {
        for kind in GITHUB {
            let setup = setup(kind);
            let issue = format!("{}#5", names(kind).app);
            let body = "```reformat\nmake fmt\n```\n";
            let state = &setup.world.forge;
            body.clone_into(&mut state.state().issues.get_mut(&issue).expect("issue").body);
            let write = |files: &[(&str, &str)]| setup.push_low(files);
            let proved = write(&[
                ("hand.txt", "by hand\n"),
                ("[m]ore.txt", "by hand\n"),
                ("more.txt", "formatted\n"),
            ]);
            let clone = setup.clone();
            let mut two = setup.args(&clone, "review", "1");
            two.paths = Some("hand.txt,[m]ore.txt".to_owned());
            setup.limit_refused(&two, "the step has not one open PR");

            // The step's one PR, whose recheck found two paths.
            let mut table = setup.run.table().expect("table");
            table.get_mut("s1").expect("s1").mr.truncate(1);
            setup.run.save_table(&table).expect("table");
            let pr = setup.prs[0].clone();
            let mut args = two;
            args.prs = Some(pr.clone());
            let base = setup.head("main");
            let paths = ["[m]ore.txt".to_owned(), "hand.txt".to_owned()];
            let recheck = recheck_of(&clone, (&pr, &base, &proved), body, &paths);
            let first = format!("{}\n", recheck.line());
            // An ordinary issue has no limit, though its block and a recheck
            // of its PR would prove these very paths.
            setup.step_file(RECHECK_FILE, &first);
            setup.limit_refused(&args, "the step's note is no `reformat paths:`");
            let note = "reformat paths: hand.txt, [m]ore.txt";
            note.clone_into(&mut table.get_mut("s1").expect("s1").note);
            setup.run.save_table(&table).expect("table");
            setup.step_file(RECHECK_FILE, "");
            setup.limit_refused(&args, "no recheck of");
            setup.step_file(RECHECK_FILE, &first);
            args.paths = Some("hand.txt".to_owned());
            setup.limit_refused(&args, "it leaves out [m]ore.txt");
            args.paths = Some("hand.txt,[m]ore.txt,.".to_owned());
            setup.limit_refused(&args, "it adds .");
            args.paths = Some("hand.txt,[m]ore.txt".to_owned());
            setup.call(&args).expect("review");
            let dir = stage(&clone, "review-review-1-codex-1");
            let diff = read(&dir, "diff-1.patch");
            assert!(
                diff.contains("hand.txt") && diff.contains("b/[m]ore.txt"),
                "{diff}"
            );
            for other in ["low.txt", "b/more.txt"] {
                assert!(!diff.contains(other), "{diff}");
            }
            assert!(read(&dir, "diff-1.stat").starts_with(" 4 files changed"));
            assert_eq!(read(&setup.dir(), RECHECK_FILE), first);

            // An edit elsewhere ends the limit; the whole change shows it.
            let edited = write(&[("low.txt", "slipped in\n")]);
            git(&clone, &["fetch", "--quiet", "origin"]);
            let read_at = format!("heads: {proved}");
            setup.step_file("findings-1-codex.md", &format!("{read_at}\nresult: none\n"));
            let list = "## 1. blocking: a\nraised by: codex\n";
            let mut check = setup.args(&clone, "check", "2");
            check.prs = args.prs.clone();
            check.findings = Some(findings_at(&setup.run, &read_at, list));
            setup.step_file("answers-1.md", "## 1. fixed in abc1234\n");
            check.answers = Some(setup.dir().join("answers-1.md"));
            check.only = Some("1".to_owned());
            check.before = Some(proved);
            check.paths = args.paths.clone();
            let elsewhere = "a path outside [m]ore.txt,hand.txt is not as the formatters leave it";
            setup.limit_refused(&check, elsewhere);
            check.paths = None;
            setup.call(&check).expect("whole check");
            let fix = read(&stage(&clone, "review-check-2-codex-1"), "fix-1.patch");
            assert!(fix.contains("+slipped in"), "{fix}");

            // Undone, the rest is proved again at the new head, and the fix
            // patch still holds all of it.
            let undone = write(&[("low.txt", "low.txt\n"), ("hand.txt", "better\n")]);
            git(&clone, &["fetch", "--quiet", "origin"]);
            let open = "settled: none\nlater: none\n\n## 1. blocking: a (open after round 2)\nraised by: codex\n";
            setup.step_file("findings-2.md", &format!("heads: {edited}\n{open}"));
            setup.step_file("answers-2.md", "## 1. fixed in abc1234\n");
            check.round = Some("3".to_owned());
            check.findings = Some(setup.dir().join("findings-2.md"));
            check.answers = Some(setup.dir().join("answers-2.md"));
            check.before = Some(edited);
            check.paths = args.paths.clone();
            setup.call(&check).expect("limited check");
            let dir = stage(&clone, "review-check-3-codex-1");
            assert!(!read(&dir, "diff-1.patch").contains("low.txt"));
            let fix = read(&dir, "fix-1.patch");
            assert!(
                fix.contains("-slipped in") && fix.contains("+better"),
                "{fix}"
            );
            let head = undone;
            let second = format!("{}\n", Recheck { head, ..recheck }.line());
            assert_eq!(read(&setup.dir(), RECHECK_FILE), first + &second);

            // The block the recheck ran is the issue's no more.
            setup
                .world
                .forge
                .add_issue(&issue, "Do it", &body.replace("fmt", "format"));
            args.round = Some("4".to_owned());
            setup.limit_refused(&args, "is not the one the recheck ran");
        }
    }

    /// Acceptance 4: the forge's head newer than the clone's branch is
    /// staged, and the clone detached at it.
    #[test]
    fn the_forges_newer_head_is_staged_and_checked_out() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            git(setup.source.root(), &["checkout", "--quiet", "up"]);
            commit(&setup.source, &["late.txt"]);
            git(setup.source.root(), &["checkout", "--quiet", "main"]);
            setup.push(1, "up");
            git(&clone, &["fetch", "--quiet", "origin"]);
            assert_ne!(resolved(&clone, "up"), setup.head("up"));
            setup
                .call(&setup.args(&clone, "review", "1"))
                .expect("review");
            let dir = stage(&clone, "review-review-1-codex-1");
            assert!(read(&dir, "heads").ends_with(&format!("{}\n", setup.head("up"))));
            assert!(read(&dir, "diff-2.patch").contains("late.txt"));
            assert_eq!(resolved(&clone, "HEAD"), setup.head("up"));
            assert!(setup.programs.checked_out(), "a checkout is seen");
        }
    }

    /// Acceptance 4's refusals: each before any call, the clone unchanged.
    #[test]
    fn a_clone_that_cannot_show_the_staged_head_is_refused_unchanged() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let args = setup.args(&clone, "review", "1");
            let up = setup.head("up");
            let refused = |why: &str| {
                let error = setup.call(&args).expect_err(why);
                assert!(error.contains(why), "{error}");
                assert!(!setup.started(), "no CLI started: {why}");
                assert!(!stage(&clone, "review-review-1-codex-1").exists(), "{why}");
                assert_eq!(branch_of(&clone), "up");
            };
            for (head, why) in [
                ("f".repeat(40), "the clone has not"),
                ("abc1234".to_owned(), "is no full commit id"),
                (String::new(), "gives no head"),
            ] {
                setup.change(1, |change| change.head = head.clone());
                refused(why);
            }
            setup.change(1, |change| change.head = up.clone());
            setup.change(0, |change| change.merge_base_head = Some("e".repeat(40)));
            refused("not the staged");
            setup.change(0, |change| change.merge_base_head = None);
            let tracked = clone.join("tracked.txt");
            fs::write(&tracked, "changed\n").expect("write");
            refused("change to a tracked file");
            fs::write(&tracked, "changed\n").expect("write");
            git(&clone, &["add", "tracked.txt"]);
            fs::write(&tracked, "base\n").expect("put back");
            refused("change to a tracked file");
            git(&clone, &["reset", "--quiet", "--hard"]);
            git(&clone, &["checkout", "--quiet", "low"]);
            fs::create_dir_all(clone.join(".git/info")).expect("info");
            fs::write(clone.join(".git/info/exclude"), "up.txt\n").expect("exclude");
            fs::write(clone.join("up.txt"), "mine\n").expect("ignored");
            let error = setup.call(&args).expect_err("ignored");
            assert!(error.contains("ignored up.txt"), "{error}");
            assert_eq!(branch_of(&clone), "low");
            assert_eq!(
                fs::read_to_string(clone.join("up.txt")).expect("kept"),
                "mine\n"
            );
            assert!(!setup.started());
        }
    }

    /// Acceptance 5: a stack after a fix of its lower PR merged into the
    /// upper diffs from the lower's staged head; after a lower fix not yet
    /// merged into the upper, from the two heads' merge base; with the lower
    /// PR in a fork, from the forge's merge base.
    #[test]
    fn a_stack_after_a_lower_fix_diffs_from_the_lower_head_on_github() {
        stack_diffed(ForgeKind::GitHub);
    }

    #[test]
    fn a_stack_after_a_lower_fix_diffs_from_the_lower_head_on_gitlab() {
        stack_diffed(ForgeKind::GitLab);
    }

    fn stack_diffed(kind: ForgeKind) {
        let setup = setup(kind);
        let old_low = setup.head("low");
        git(setup.source.root(), &["checkout", "--quiet", "low"]);
        commit(&setup.source, &["low-fix.txt"]);
        git(setup.source.root(), &["checkout", "--quiet", "up"]);
        git(
            setup.source.root(),
            &["merge", "--quiet", "--no-edit", "low"],
        );
        git(setup.source.root(), &["checkout", "--quiet", "main"]);
        setup.push(0, "low");
        setup.push(1, "up");
        let clone = setup.clone();
        if kind == ForgeKind::GitHub {
            setup
                .call(&setup.args(&clone, "review", "1"))
                .expect("review");
            let dir = stage(&clone, "review-review-1-codex-1");
            let up = read(&dir, "diff-2.patch");
            assert!(up.contains("up.txt") && !up.contains("low-fix.txt"), "{up}");
            assert_eq!(resolved(&clone, "HEAD"), setup.head("up"));
            git(setup.source.root(), &["checkout", "--quiet", "low"]);
            commit(&setup.source, &["low-late.txt"]);
            git(setup.source.root(), &["checkout", "--quiet", "main"]);
            setup.push(0, "low");
            git(&clone, &["fetch", "--quiet", "origin"]);
            setup
                .call(&setup.args(&clone, "review", "2"))
                .expect("review");
            let dir = stage(&clone, "review-review-2-codex-1");
            let up = read(&dir, "diff-2.patch");
            assert!(
                up.contains("up.txt") && !up.contains("low-late.txt"),
                "the lower fix the upper lacks is not shown reversed: {up}"
            );
            assert!(read(&dir, "diff-1.patch").contains("low-late.txt"));
        }
        setup.change(0, |change| {
            change.source_project = Some("fork/app".to_owned());
        });
        setup.change(1, |change| change.merge_base = Some(old_low.clone()));
        setup
            .call(&setup.args(&clone, "review", "3"))
            .expect("review");
        let dir = stage(&clone, "review-review-3-codex-1");
        let up = read(&dir, "diff-2.patch");
        assert!(up.contains("low-fix.txt") && up.contains("up.txt"), "{up}");
    }

    /// A vote stages its thread.
    #[test]
    fn a_vote_stages_its_thread() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let thread = setup.world.scratch().join("thread.md");
            fs::write(&thread, "## 1. accepted: x\n").expect("thread");
            let mut args = setup.args(&clone, "discuss", "1-2");
            args.thread = Some(thread);
            let error = setup.call(&args).expect_err("the owner votes first");
            assert!(
                error.contains("the owner votes first: vote-1-2-owner.md"),
                "{error}"
            );
            assert!(!setup.started(), "no CLI started");
            setup.step_file("vote-1-2-owner.md", "## 1. keep: x\nseverity: blocking\n");
            setup.call(&args).expect("vote");
            let dir = stage(&clone, "review-discuss-1-2-codex-1");
            assert_eq!(read(&dir, "thread.md"), "## 1. accepted: x\n");
        }
    }

    fn json_answer(body: &Value, next_page: Option<&str>) -> HttpResponse {
        let mut answer = HttpResponseBuilder::new(200)
            .header("content-type", "application/json")
            .expect("content type");
        if let Some(page) = next_page {
            answer = answer.header("x-next-page", page).expect("next page");
        }
        answer.body(body.to_string()).build().expect("response")
    }

    /// The epic `g&1` as GitLab's GraphQL gives it.
    fn gitlab_epic() -> Value {
        let none = json!({"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": []});
        json!({"data": {"namespace": {"workItem": {
            "id": "gid://gitlab/WorkItem/1", "iid": "1", "title": "The epic", "state": "OPEN",
            "reference": "g&1", "workItemType": {"name": "Epic"},
            "widgets": [
                {"type": "DESCRIPTION", "description": "The plan."},
                {"type": "LABELS", "labels": none},
                {"type": "HIERARCHY", "parent": null}
            ]
        }}}})
    }

    /// GitLab as it holds step `s1` of `setup`: project `g/app`, issue 5
    /// with its notes over two pages (oldest first only when asked for, a
    /// system note on the first page and the note that changes the
    /// requirement on the second), and both MRs with their diff refs.
    /// The branch `lost` is not there, or not for this account.
    fn gitlab_answer(
        setup: &Setup,
        lost: &'static str,
    ) -> impl FnMut(&StubRequest) -> HttpResponse + Send + 'static {
        let low = setup.head("low");
        let up = setup.head("up");
        let main_base = merge_base(&setup.source, "main", "low");
        let note = |id: u64, author: &str, at: &str, body: &str, system: bool| {
            json!({"id": id, "body": body, "author": {"id": 10 + id, "username": author},
                "system": system, "internal": false, "created_at": at})
        };
        let notes = [
            note(1, "ann", "2026-12-01T10:00:00Z", "Looks right.", false),
            note(
                2,
                "ann",
                "2026-12-01T11:00:00Z",
                "changed the description",
                true,
            ),
            note(
                3,
                "bob",
                "2026-12-02T09:00:00Z",
                "Make Y instead of X.",
                false,
            ),
        ];
        let change = |iid: u64, branch: &str, target: &str, head: &str, base: &str| {
            json!({"id": 100 + iid, "iid": iid, "project_id": 42, "source_project_id": 42,
                "title": format!("PR {iid}"), "description": format!("Does part {iid}."),
                "state": "opened", "source_branch": branch, "target_branch": target,
                "sha": head, "diff_refs": {"base_sha": base, "head_sha": head, "start_sha": base},
                "detailed_merge_status": "mergeable",
                "web_url": format!("https://gitlab.example.com/g/app/-/merge_requests/{iid}")})
        };
        let branch = |name: &str, tip: &str| {
            json!({"name": name, "merged": false, "protected": true, "default": false,
                "can_push": true, "commit": {"id": tip}})
        };
        let mut posted = Vec::new();
        move |request| {
            let (path, query) = request
                .path
                .split_once('?')
                .unwrap_or((request.path.as_str(), ""));
            let has = |pair: &str| query.split('&').any(|given| given == pair);
            match path.strip_prefix(GITLAB_PROJECT).unwrap_or(path) {
                "" => json_answer(
                    &json!({"id": 42, "path_with_namespace": "g/app", "merge_method": "ff",
                        "default_branch": "main"}),
                    None,
                ),
                "/issues/5" => json_answer(
                    &json!({"id": 1005, "iid": 5, "project_id": 42, "title": "Do it",
                        "description": "Make X.", "state": "opened", "labels": [],
                        "author": {"id": 11, "username": "ann"},
                        "web_url": "https://gitlab.example.com/g/app/-/issues/5"}),
                    None,
                ),
                "/issues/5/notes" => {
                    // GitLab's own order is newest first.
                    let mut order = notes.to_vec();
                    if !has("sort=asc") {
                        order.reverse();
                    }
                    if has("page=2") {
                        json_answer(&json!(order[2..]), None)
                    } else {
                        json_answer(&json!(order[..2]), Some("2"))
                    }
                }
                GITLAB_USER => json_answer(&json!({"id": 10, "username": "run-bot"}), None),
                GITLAB_GRAPHQL => json_answer(&gitlab_epic(), None),
                "/merge_requests/1/notes" => {
                    if request.method == "POST" {
                        let sent: Value = serde_json::from_slice(&request.body).expect("a note");
                        let body = sent["body"].as_str().expect("its body");
                        posted.push(note(20 + posted.len() as u64, "run-bot", "", body, false));
                        return json_answer(posted.last().expect("the note"), None);
                    }
                    json_answer(&json!(posted), None)
                }
                "/merge_requests/1" => {
                    json_answer(&change(1, "low", "main", &low, &main_base), None)
                }
                "/merge_requests/2" => json_answer(&change(2, "up", "low", &up, &low), None),
                "/repository/branches/main" if lost != "main" => {
                    json_answer(&branch("main", &main_base), None)
                }
                "/repository/branches/low" if lost != "low" => {
                    json_answer(&branch("low", &low), None)
                }
                _ => HttpResponseBuilder::new(404)
                    .header("content-type", "application/json")
                    .expect("content type")
                    .body(r#"{"message":"404 Not found"}"#.to_owned())
                    .build()
                    .expect("response"),
            }
        }
    }

    /// Acceptance 9, and acceptance 1 on GitLab's binding: through the verb
    /// and no fake forge, the step is read from the run's GitLab origin,
    /// the issue's notes over both pages, oldest first, the system note
    /// left out.
    #[test]
    fn a_gitlab_step_is_read_from_the_runs_origin() {
        let setup = setup(ForgeKind::GitLab);
        let clone = setup.clone();
        let stub =
            IssueServiceStub::start_with_handler(gitlab_answer(&setup, "")).expect("GitLab stub");
        // Through the command itself, which takes the runner of its thread.
        set_test_programs(setup.programs.clone());
        set_test_forge(None);
        set_test_var("PATH", &format!("{}:/usr/bin:/bin", setup.bin.display()));
        let origin = GitLabOrigin {
            host: GitLabHost::parse("gitlab.example.com").expect("host"),
            project: GitLabProjectPath::parse("g/app").expect("project"),
        };
        let outcome = with_test_gitlab(origin, stub.base_url(), || {
            review_cli_verb(&setup.args(&clone, "review", "1"))
        })
        .expect("review");
        assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
        let dir = stage(&clone, "review-review-1-codex-1");
        let issue = read(&dir, "issue.md");
        assert!(
            issue.starts_with("https://gitlab.example.com/g/app/-/issues/5\n"),
            "{issue}"
        );
        let first = issue.find("Looks right.").expect("first note");
        let last = issue
            .find("Make Y instead of X.")
            .expect("the second page's note");
        assert!(first < last, "oldest first: {issue}");
        assert!(issue.contains("## Comment by bob at 2026-12-02T09:00:00Z"));
        assert!(!issue.contains("changed the description"), "{issue}");
        assert_eq!(
            read(&dir, "heads"),
            format!("{}\n{}\n", setup.head("low"), setup.head("up"))
        );
        let epic = read(&dir, "epic.md");
        assert!(epic.contains("The plan."), "{epic}");
        let up = read(&dir, "diff-2.patch");
        assert!(up.contains("up.txt") && !up.contains("low.txt"), "{up}");
        assert_eq!(resolved(&clone, "HEAD"), setup.head("up"));
        let requests = stub.finish().expect("stub");
        for wanted in [
            "/issues/5?",
            "/issues/5/notes?",
            "/merge_requests/1?",
            "/merge_requests/2?",
        ] {
            assert!(
                requests
                    .iter()
                    .any(|request| format!("{}?", request.path).contains(wanted)),
                "{wanted}"
            );
        }
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.path.contains("/issues/5/notes?"))
                .count(),
            2,
            "both pages of notes"
        );
        // The stub stands in for the origin's host; the client authenticates
        // with the credential glab gives for that host.
        assert!(
            requests.iter().all(|request| {
                request.headers.contains_key("authorization")
                    && (request.path.starts_with(GITLAB_PROJECT)
                        || [GITLAB_GRAPHQL, GITLAB_USER].contains(&request.path.as_str()))
            }),
            "every request went to the run's origin project: {:?}",
            requests
                .iter()
                .map(|request| request.path.as_str())
                .collect::<Vec<_>>()
        );
    }

    /// #9764: GitLab answers 404 for a target branch that is gone and for one
    /// the account cannot read: no call starts.
    #[test]
    fn a_gitlab_target_that_cannot_be_read_starts_no_call() {
        for lost in ["main", "low"] {
            let setup = setup(ForgeKind::GitLab);
            set_test_programs(setup.programs.clone());
            let clone = setup.clone();
            let stub = IssueServiceStub::start_with_handler(gitlab_answer(&setup, lost))
                .expect("GitLab stub");
            set_test_forge(None);
            set_test_var("PATH", &format!("{}:/usr/bin:/bin", setup.bin.display()));
            let origin = GitLabOrigin {
                host: GitLabHost::parse("gitlab.example.com").expect("host"),
                project: GitLabProjectPath::parse("g/app").expect("project"),
            };
            let error = with_test_gitlab(origin, stub.base_url(), || {
                review_cli_verb(&setup.args(&clone, "review", "1"))
            })
            .expect_err("no target");
            assert!(error.contains(&format!("target {lost}: ")), "{error}");
            assert!(!setup.started());
            let requests = stub.finish().expect("stub");
            assert!(
                requests
                    .iter()
                    .all(|request| !request.path.contains("/notes") || request.method != "POST")
            );
        }
    }

    /// The operator cancels while a round is reviewed: no reviewer and no judge is called
    /// any more, and no file of the round is posted.
    #[test]
    fn a_cancelled_sessions_round_calls_and_posts_nothing() {
        for kind in KINDS {
            let setup = setup(kind);
            set_test_programs(setup.programs.clone());
            let clone = setup.clone();
            setup.run.write("cancelled", "\n").expect("the mark");
            let why = "the operator cancelled the invocation";
            let called = review_cli_verb(&setup.args(&clone, "review", "1"));
            assert_eq!(called.map(drop).expect_err("called"), why);
            let judged = still_admitted(&setup.run, Cli::Opus);
            assert_eq!(judged.expect_err("called"), why);
            assert!(!setup.started());
        }
    }

    /// Set one option of `args` by its name; an empty `value` clears it.
    fn set(args: &mut ReviewCliArgs, field: &str, value: &str) {
        let text = (!value.is_empty()).then(|| value.to_owned());
        match field {
            "cli" => args.cli = text,
            "role" => args.role = text,
            "round" => args.round = text,
            "attempt" => args.attempt = text,
            "prs" => args.prs = text,
            "paths" => args.paths = text,
            "thread" => args.thread = text.map(PathBuf::from),
            "findings" => args.findings = text.map(PathBuf::from),
            "before" => args.before = text,
            "only" => args.only = text,
            "for" => args.for_cli = text,
            "step" => args.step = text,
            "post" => args.post = text,
            other => panic!("no option {other}"),
        }
    }

    /// Acceptance 7: every refusal of rule 2 exits 1, starts no CLI and
    /// stages nothing.
    #[test]
    fn every_refusal_comes_before_any_call() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            let findings = setup.findings("## 1. blocking: one\n");
            let full = setup.head("up");
            let review = || setup.args(&clone, "review", "1");
            let names = names(kind);
            let missing = format!("{}{}99", names.app, names.change);
            let with_missing = format!("{},{missing}", setup.prs[0]);
            let thread = findings.display().to_string();
            let before = format!("{full},{full}");
            for (role, field, value, why) in [
                ("review", "cli", "gemini", "is no CLI"),
                ("review", "role", "judge", "is no role"),
                ("review", "round", "01", "no round number"),
                ("discuss", "thread", &thread, "is no <n>-<k>"),
                ("review", "attempt", "3", "neither 1 nor 2"),
                ("review", "prs", "x", "change reference"),
                ("review", "attempt", "", "--attempt is required"),
                ("review", "paths", "../x", "repository-relative"),
                ("review", "thread", &thread, "--thread is a vote's"),
                ("check", "thread", &thread, "--thread is a vote's"),
                ("check", "findings", "", "a check needs --findings"),
                ("check", "before", "abc", "--before names 1 heads"),
                ("review", "only", "1", "--only is a check's"),
                ("check", "only", "3", "names finding 3"),
                ("check", "only", "x", "no finding number"),
                ("check", "for", "gemini", "names no CLI"),
                ("review", "step", "nope", "no step `nope`"),
                ("review", "step", "s2", "is step s1's, not step s2's"),
                ("review", "prs", &with_missing, "cannot read"),
                ("review", "post", &missing, "--post"),
                ("review", "post", &setup.prs[1], "not the step's first PR"),
            ] {
                let mut args = setup.args(&clone, role, "1");
                if role == "check" {
                    args.round = Some("2".to_owned());
                    args.findings = Some(findings.clone());
                    args.before = Some(before.clone());
                }
                set(&mut args, field, value);
                let error = setup.call(&args).expect_err(why);
                assert!(error.contains(why), "{why}: {error}");
            }
            let one =
                PanelPins::parse("role\tcli\tmodel\teffort\nreview\tcursor\tcomposer-2.5\t-\n")
                    .expect("pins");
            let error = setup.call_with(&review(), &one).expect_err("no pin");
            assert!(error.contains("pins no model for review codex"), "{error}");
            let other = format!("{}{}3", names.app, names.change);
            setup.world.forge.add_change(&other, "elsewhere", &full);
            let error = setup
                .call(&ReviewCliArgs {
                    prs: Some(format!("{},{other}", setup.prs[0])),
                    ..review()
                })
                .expect_err("branch");
            assert!(
                error.contains("the clone has no branch elsewhere"),
                "{error}"
            );
            // #10040: a clone kept from the review lacks a commit pushed since.
            let pushed = "a".repeat(40);
            setup.world.forge.add_change(&other, "up", &pushed);
            let error = setup
                .call(&ReviewCliArgs {
                    prs: Some(format!("{},{other}", setup.prs[0])),
                    ..review()
                })
                .expect_err("a commit not fetched");
            assert!(
                error.contains(&format!(
                    "head {pushed}; fetch it first: `git -C {} fetch <its project's remote> up`",
                    clone.display()
                )),
                "{error}"
            );
            setup
                .world
                .forge
                .script_refusal("comments", FailureKind::Other, "forge down");
            let error = setup.call(&review()).expect_err("forge");
            assert!(error.contains("forge down"), "{error}");
            assert!(!setup.started(), "no CLI started");
            assert!(!clone.join(".git/scratch").exists(), "nothing staged");
            assert!(!setup.programs.checked_out(), "the clone was moved");
        }
    }

    /// Malformed settings and a `-fast` pin are refused by the command
    /// before any forge read.
    #[test]
    fn malformed_settings_and_a_fast_pin_are_refused() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let args = setup.args(&clone, "review", "1");
            set_test_var("LARCH_IMPLEMENT_EPIC_CLI_SECONDS", "soon");
            assert!(review_cli_verb(&args).is_err());
            set_test_var("LARCH_IMPLEMENT_EPIC_CLI_SECONDS", "900");
            let pins = setup.world.scratch().join("pins.tsv");
            fs::write(
                &pins,
                "role\tcli\tmodel\teffort\nreview\tcodex\tgpt-6.3-astra-fast\thigh\n",
            )
            .expect("pins");
            set_test_var(
                "LARCH_IMPLEMENT_EPIC_REVIEWERS",
                &pins.display().to_string(),
            );
            let error = review_cli_verb(&args).expect_err("fast");
            assert!(error.contains("-fast"), "{error}");
            assert!(!setup.started());
            assert!(!clone.join(".git/scratch").exists());
        }
    }

    // `review-cli`: a review's answer (#9180).

    const CHAT: &str = "62455177-16ee-4324-b2cf-32e9af7a640a";

    impl Setup {
        /// The step's directory.
        fn dir(&self) -> PathBuf {
            self.run.step_dir("s1").expect("step dir")
        }

        /// The fake Codex's next answers: `text` between the markers.
        fn answer(&self, text: &str) {
            fs::write(
                self.record.with_extension("answer"),
                format!("Thinking it over.\n<<<IMPLEMENT-EPIC-ANSWER\n{text}\nIMPLEMENT-EPIC-ANSWER>>>\n"),
            )
            .expect("answer");
        }

        /// What the fake Codex does with its staging directory while it runs,
        /// and how it then ends, if not by its answer.
        fn hook<F>(&self, then: impl Fn(PathBuf) -> F + Send + Sync + 'static)
        where
            F: Future<Output = Option<Reply>> + Send + 'static,
        {
            let then: Arc<Hook> = Arc::new(move |stage| Box::pin(then(stage)));
            *self.hook.lock().expect("hook") = Some(then);
        }

        /// The fake Codex only answers from now on.
        fn unhook(&self) {
            *self.hook.lock().expect("hook") = None;
        }

        /// What the fake Codex does while it runs, before it answers.
        fn meanwhile(&self, then: impl Fn() + Send + Sync + 'static) {
            self.hook(move |_| {
                then();
                std::future::ready(None)
            });
        }

        /// A fake Cursor whose chat answers `text` between the markers.
        fn fake_cursor(&self, text: &str) {
            let result = json!({"type": "result", "subtype": "success", "is_error": false,
                "result": format!("<<<IMPLEMENT-EPIC-ANSWER\n{text}\nIMPLEMENT-EPIC-ANSWER>>>"),
                "session_id": CHAT});
            self.cursor_says(Reply::says(result.to_string()));
        }

        /// A fake Cursor that gives a chat and ends each call in it with `reply`.
        fn cursor_says(&self, reply: Reply) {
            self.programs.answer("cursor", move |called| {
                let created = called
                    .arguments
                    .get(1)
                    .is_some_and(|name| name == "create-chat");
                let chat = Reply::says(format!("{CHAT}\n"));
                std::future::ready(if created { chat } else { reply.clone() })
            });
        }

        fn outcome(&self, args: &ReviewCliArgs) -> Outcome {
            self.outcome_with(args, &super::super::spied_clis::known_pins())
                .expect("a call")
        }

        /// The usage rows' statuses, in order.
        fn statuses(&self) -> Vec<String> {
            fs::read_to_string(self.dir().join("cli-usage.tsv"))
                .unwrap_or_default()
                .lines()
                .skip(1)
                .map(|row| row.split('\t').nth(14).expect("status").to_owned())
                .collect()
        }

        /// The comments' bodies on `pr`, but the round's record's.
        fn bodies(&self, pr: &str) -> Vec<String> {
            self.world.forge.state().changes[pr]
                .comments
                .iter()
                .filter(|comment| !of_record(comment))
                .map(|comment| comment.body.clone())
                .collect()
        }

        /// A round file's comment on `pr` by the run's account.
        fn own_comment(&self, pr: &str, file: &str, text: &str) {
            own_comment_on(&self.world.forge, pr, file, text);
        }

        fn heads_line(&self) -> String {
            format!("heads: {},{}", self.head("low"), self.head("up"))
        }
    }

    /// Run `then` before the first post made once `record` is there.
    fn before_post_when(
        forge: &std::sync::Arc<FakeRunForge>,
        record: PathBuf,
        then: Box<dyn FnOnce() + Send>,
    ) {
        let next = std::sync::Arc::clone(forge);
        let hook = CallHook(Box::new(move || {
            if record.is_file() {
                then();
            } else {
                before_post_when(&next, record, then);
            }
        }));
        forge.state().before.insert("post_comment".to_owned(), hook);
    }

    /// The record of a Codex call's end among the posts in `posts`.
    fn ended_call_in(posts: &Path) -> Option<String> {
        let mut names = crate::implement_epic_commands::file_names(posts).into_iter();
        names.find(|name| name.starts_with("inputs-1-codex-codex-1-"))
    }

    /// The first post of a call's end lands and is answered by nothing, and
    /// the two reads after it fail.
    fn unread_post_of_an_end(forge: &std::sync::Arc<FakeRunForge>, posts: PathBuf) {
        let next = std::sync::Arc::clone(forge);
        let hook = CallHook(Box::new(move || {
            if ended_call_in(&posts).is_some() {
                let mut state = next.state();
                state.landed_refusals = 1;
                state.fail_times.insert("comments".to_owned(), 2);
            } else {
                unread_post_of_an_end(&next, posts);
            }
        }));
        forge.state().before.insert("post_comment".to_owned(), hook);
    }

    /// Whether a comment is of a round's record or an addition to it (#9764).
    fn of_record(comment: &Comment) -> bool {
        comment.body.starts_with("<!-- implement-epic:s1:inputs-")
    }

    /// A round file's comment on `pr` of `forge` by the run's account.
    fn own_comment_on(forge: &FakeRunForge, pr: &str, file: &str, text: &str) {
        let body = rounds::compose_protocol_two_comment("s1", file, "x", text).expect("body");
        let mut state = forge.state();
        state.next_number += 1;
        let id = state.next_number.to_string();
        state
            .changes
            .get_mut(pr)
            .expect("pr")
            .comments
            .push(Comment {
                id,
                author: "run-bot".to_owned(),
                author_id: String::new(),
                trusted: true,
                body,
                created_at: String::new(),
                system: false,
                internal: false,
            });
    }

    fn last(outcome: &Outcome) -> &str {
        outcome.lines.last().map_or("", String::as_str)
    }

    mod prepared;
    pub(in crate::implement_epic_commands::tests) mod programs;
    mod sorting;

    /// Acceptance 1: a Codex review giving the second head as 7 characters
    /// is written with full heads and no counts line, and none of the CLI's
    /// own error output; a Sonnet review of `result: none` is an empty
    /// review, and its call needs no Cursor.
    #[test]
    fn a_codex_and_a_sonnet_review_write_their_files() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            let (low, up) = (setup.head("low"), setup.head("up"));
            setup.answer(&format!(
                "heads: {low},{}\n## 1. blocking: wrong\nsrc/a.rs:1\n## 2. not blocking: style\nblocking: 1   not blocking: 1",
                &up[..7]
            ));
            let outcome = setup.outcome(&setup.args(&clone, "review", "1"));
            assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
            assert_eq!(last(&outcome), "wrote findings-1-codex.md");
            let written = read(&setup.dir(), "findings-1-codex.md");
            assert_eq!(
                written,
                format!(
                    "heads: {low},{up}\n## 1. blocking: wrong\nsrc/a.rs:1\n## 2. not blocking: style\n"
                )
            );
            assert!(!written.contains("error output"));
            let usage = read(&setup.dir(), "cli-usage.tsv");
            let mut rows = usage.lines();
            assert_eq!(
                rows.next(),
                Some(
                    "step\trole\tround\treviewer\tattempt\tmodel\tinput\tcache_read\tcache_write\toutput\treasoning\tseconds\tstart\tend\tstatus\tcache_write_1h\tbilling"
                )
            );
            let row: Vec<&str> = rows.next().expect("row").split('\t').collect();
            assert_eq!(
                row[..11],
                [
                    "s1",
                    "review",
                    "1",
                    "codex",
                    "1",
                    "gpt-6.3-astra",
                    "6",
                    "4",
                    "0",
                    "3",
                    "0"
                ]
            );
            assert_eq!(row[14..], ["ok", "0", "subscription"]);

            setup.fake_claude(
                SONNET_SESSION,
                &format!(
                    "{}\nresult: none\nblocking: 0   not blocking: 0",
                    setup.heads_line()
                ),
            );
            let sonnet = ReviewCliArgs {
                cli: Some("sonnet".to_owned()),
                ..setup.args(&clone, "review", "1")
            };
            let shipped = PanelPins::shipped().expect("shipped pins");
            let outcome = setup.outcome_with(&sonnet, &shipped).expect("sonnet");
            assert_eq!(
                last(&outcome),
                "wrote findings-1-sonnet.md",
                "{:?}",
                outcome.lines
            );
            assert_eq!(
                read(&setup.dir(), "findings-1-sonnet.md"),
                format!("{}\nresult: none\n", setup.heads_line())
            );
            let call = setup.last_claude_call();
            for given in [
                "--model claude-sonnet-5-6 --effort high",
                "--tools Read,Grep,Glob --permission-mode dontAsk",
            ] {
                assert!(call.contains(given), "{given}: {call}");
            }
            assert!(!call.contains("--resume"), "{call}");
            assert!(!setup.programs.has("cursor"), "no Cursor is there");
            assert_eq!(
                read(&setup.dir(), "session-sonnet.md").trim(),
                SONNET_SESSION
            );
            assert_eq!(setup.statuses(), ["ok", "ok"]);
        }
    }

    /// An epic pinned to an earlier larch still has its Cursor reviews.
    #[test]
    fn a_pinned_cursor_review_still_writes_its_file() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            setup.fake_cursor(&format!(
                "{}\nresult: none\nblocking: 0   not blocking: 0",
                setup.heads_line()
            ));
            let cursor = ReviewCliArgs {
                cli: Some("cursor".to_owned()),
                ..setup.args(&clone, "review", "1")
            };
            let outcome = setup.outcome(&cursor);
            assert_eq!(
                last(&outcome),
                "wrote findings-1-cursor.md",
                "{:?}",
                outcome.lines
            );
            assert_eq!(
                read(&setup.dir(), "findings-1-cursor.md"),
                format!("{}\nresult: none\n", setup.heads_line())
            );
            assert_eq!(setup.statuses(), ["ok"]);
        }
    }

    /// Acceptance 2 and 3: the first answer wins, a dangling link is no
    /// file, and a call that a later round passed writes nothing.
    #[test]
    fn the_first_answer_wins_and_a_late_call_writes_nothing() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let args = setup.args(&clone, "review", "1");
            let file = setup.dir().join("findings-1-codex.md");
            fs::write(&file, UNREAD).expect("first");
            let outcome = setup.outcome(&args);
            assert_eq!(
                (outcome.code, outcome.lines),
                (0, vec!["kept findings-1-codex.md".to_owned()])
            );
            assert!(!setup.started(), "no CLI called");
            assert!(setup.statuses().is_empty(), "no row");

            fs::remove_file(&file).expect("remove");
            let kept = file.clone();
            setup.meanwhile(move || {
                fs::write(&kept, format!("heads: {ANOTHER}\nresult: none\n")).expect("kept");
            });
            let outcome = setup.outcome(&args);
            assert_eq!(
                last(&outcome),
                "kept findings-1-codex.md",
                "{:?}",
                outcome.lines
            );
            assert_eq!(
                read(&setup.dir(), "findings-1-codex.md"),
                format!("heads: {ANOTHER}\nresult: none\n")
            );
            assert_eq!(setup.statuses(), ["kept"]);

            fs::remove_file(&file).expect("remove");
            std::os::unix::fs::symlink(setup.dir().join("nowhere"), &file).expect("link");
            // `call` would remove the link first.
            let error = setup
                .outcome_with(&args, &super::super::spied_clis::known_pins())
                .expect_err("refused");
            assert!(error.contains("is no regular file"), "{error}");
            fs::remove_file(&file).expect("remove");
            let (nowhere, linked) = (setup.dir().join("nowhere"), file.clone());
            setup.meanwhile(move || {
                std::os::unix::fs::symlink(&nowhere, &linked).expect("link");
            });
            let outcome = setup.outcome(&args);
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            assert!(
                last(&outcome).contains("is no regular file"),
                "{:?}",
                outcome.lines
            );
            assert!(
                !setup.dir().join("nowhere").exists(),
                "nothing written through it"
            );
            assert_eq!(setup.statuses(), ["kept", "failed"]);

            fs::remove_file(&file).expect("remove");
            let later = setup.dir().join("round-2");
            setup.meanwhile(move || fs::write(&later, "").expect("a later round"));
            let outcome = setup.outcome(&args);
            assert_eq!(
                (outcome.code, last(&outcome)),
                (0, "late findings-1-codex.md")
            );
            assert!(!file.exists(), "nothing written");
            assert_eq!(setup.statuses(), ["kept", "failed", "late"]);
        }
    }

    /// #10115: a call of a round that a later one passed is refused with
    /// nothing started, staged, recorded or spent, and an answer that is there
    /// is still kept and posted.
    #[test]
    fn a_round_that_a_later_one_passed_starts_no_call() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let thread = setup.world.scratch().join("thread.md");
            fs::write(&thread, VOTE_THREAD).expect("thread");
            setup.step_file("vote-1-1-owner.md", "## 1. keep: x\nseverity: blocking\n");
            let review = setup.args(&clone, "review", "1");
            let vote = ReviewCliArgs {
                thread: Some(thread),
                ..setup.args(&clone, "discuss", "1-1")
            };
            let check = ReviewCliArgs {
                findings: Some(setup.findings("## 1. blocking: one\n")),
                ..setup.args(&clone, "check", "2")
            };
            // `findings` wrote the answer that a check's findings need.
            let answer = read(&setup.dir(), "findings-1-codex.md");
            setup.step_file("round-3", "");
            let before = listed(&setup.dir());
            for (args, passed, way_on) in [
                (
                    &vote,
                    "round 1 was passed by round 3",
                    "vote-1-1-codex.md yourself",
                ),
                (
                    &check,
                    "round 2 was passed by round 3",
                    "reserve the check a round",
                ),
                (
                    &review,
                    "round 1 was passed by round 3",
                    "a further review's round",
                ),
            ] {
                // `refusal` removes the review's answer first.
                let error = setup.refusal(args);
                assert!(error.contains(passed) && error.contains(way_on), "{error}");
            }
            let mut left = listed(&setup.dir());
            left.push("findings-1-codex.md".to_owned());
            left.sort();
            assert_eq!(left, before, "nothing written");
            assert!(setup.statuses().is_empty(), "no attempt spent");
            for name in [
                "review-review-1-codex-1",
                "review-discuss-1-1-codex-1",
                "review-check-2-codex-1",
            ] {
                assert!(!stage(&clone, name).exists(), "{name} was staged");
            }

            setup.step_file("findings-1-codex.md", &answer);
            let kept = setup.outcome(&ReviewCliArgs {
                post: Some(setup.prs[0].clone()),
                ..review
            });
            assert_eq!(kept.code, 0, "{:?}", kept.lines);
            assert!(
                kept.lines.contains(&"kept findings-1-codex.md".to_owned()),
                "{:?}",
                kept.lines
            );
            let posted = setup.bodies(&setup.prs[0]);
            assert!(
                posted
                    .iter()
                    .any(|body| body.contains("findings-1-codex.md")),
                "{posted:?}"
            );
            assert!(!setup.started(), "no CLI called for it");
        }
    }

    /// #10115: a brief filled before a push, for a review and for a check,
    /// names neither head: the reviewer goes by the staged one.
    #[test]
    fn a_brief_filled_before_a_push_names_no_other_head() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let fill = |role: &str| {
                let filled = steps::brief_at(
                    &BriefArgs {
                        run: setup.run.dir.clone(),
                        step: "s1".to_owned(),
                        work: None,
                        role: role.to_owned(),
                        template: Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                            "../../skills/implement-epic/references/v2/{role}.md"
                        )),
                        why: None,
                        number: Some(1),
                        context_file: None,
                        findings_file: None,
                        values: vec![format!("prs={}", setup.prs.join(","))],
                        size: None,
                        reviewer: Some("codex".to_owned()),
                    },
                    Some("/plugins/larch/61.2.0"),
                )
                .expect("filled");
                PathBuf::from(filled.lines[0].strip_prefix("brief ").expect("path"))
            };
            let staged_as = |args: &ReviewCliArgs, name: &str, old: &str, new: &str| {
                setup.call(args).expect("the call");
                let dir = stage(&clone, name);
                let brief = read(&dir, "brief.md");
                assert!(
                    brief.contains("into `low` at its head in `heads`\n"),
                    "{brief}"
                );
                assert!(!brief.contains(old) && !brief.contains(new), "{brief}");
                assert!(read(&dir, "heads").ends_with(&format!("{new}\n")));
            };

            setup.step_file("round-1", "");
            let first = setup.head("up");
            let mut review = setup.args(&clone, "review", "1");
            review.brief = Some(fill("review"));
            let second = setup.next_up(&clone, "late.txt");
            staged_as(&review, "review-review-1-codex-1", &first, &second);

            let findings = setup.findings("## 1. blocking: one\n");
            setup.step_file("round-2", "");
            let mut check = setup.args(&clone, "check", "2");
            check.brief = Some(fill("check"));
            check.findings = Some(findings);
            let third = setup.next_up(&clone, "repair.txt");
            staged_as(&check, "review-check-2-codex-1", &second, &third);
        }
    }

    /// The session of a fake Sonnet.
    const SONNET_SESSION: &str = "5e4d3c2b-1a0f-4e9d-8c7b-000000000001";
    const VOTE_THREAD: &str = "## 1. one\nfix 1a (codex-1): a\n## 3. three\nfix 3a (codex-2): x\nfix 3b (cursor-1): y\nfix 3.1.codex (codex): z\nfix 3.1.owner (owner): w\n";

    impl Setup {
        /// A vote of round `round` on [`VOTE_THREAD`].
        fn vote(&self, clone: &Path, round: &str, ballots: &str, counts: &str) -> Outcome {
            let thread = self.world.scratch().join("discuss.md");
            fs::write(&thread, VOTE_THREAD).expect("thread");
            self.answer(&format!("{}\n{ballots}\n{counts}", self.heads_line()));
            let mut args = self.args(clone, "discuss", round);
            args.thread = Some(thread);
            let owner = self.dir().join(format!("vote-{round}-owner.md"));
            if !owner.exists() {
                fs::write(owner, "## 1. keep: k\nseverity: blocking\n").expect("owner");
            }
            let name = format!("vote-{round}-codex.md");
            let _ = fs::remove_file(self.dir().join(name));
            self.outcome(&args)
        }
    }

    /// Acceptance 4 and 5: a reasonless ballot is made whole, ballots' own
    /// counts lines are checked and dropped, and an amend names what the
    /// thread lists and a vote proposed.
    #[test]
    fn a_vote_is_checked_against_its_thread_and_the_votes() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let outcome = setup.vote(
                &clone,
                "1-1",
                "## 1. keep\nseverity: blocking\nkeep: 1   drop: 0   amend: 0\n## 3. amend 3b: better\nseverity: not blocking",
                "keep: 0   drop: 0   amend: 1",
            );
            assert_eq!(
                last(&outcome),
                "wrote vote-1-1-codex.md",
                "{:?}",
                outcome.lines
            );
            assert_eq!(
                read(&setup.dir(), "vote-1-1-codex.md"),
                format!(
                    "{}\n## 1. keep: no reason given\nseverity: blocking\n## 3. amend 3b: better\nseverity: not blocking\n",
                    setup.heads_line()
                )
            );
            setup.step_file(
                "vote-1-1-owner.md",
                "## 3. amend new: mine\nseverity: blocking\nfix: w\n",
            );
            let amend = |round: &str, id: &str| {
                setup.vote(
                    &clone,
                    round,
                    &format!(
                        "## 1. drop: a\nseverity: blocking\n## 3. amend {id}: b\nseverity: blocking"
                    ),
                    "keep: 0   drop: 1   amend: 1",
                )
            };
            assert_eq!(last(&amend("1-1", "3.1.owner")), "wrote vote-1-1-codex.md");
            setup.step_file(
                "vote-1-1-codex.md",
                "## 3. amend new: z\nseverity: blocking\nfix: z\n",
            );
            assert_eq!(last(&amend("1-2", "3.1.codex")), "wrote vote-1-2-codex.md");
            setup.step_file("vote-1-1-codex.md", "## 3. keep: k\nseverity: blocking\n");
            let refused = amend("1-2", "3.1.codex");
            assert_eq!(refused.code, 2, "{:?}", refused.lines);
            let why = "holds no `amend new` on item 3";
            assert!(last(&refused).contains(why), "{:?}", refused.lines);
        }
    }

    /// Acceptance 6: a check keeps its lists, numbers a new finding past
    /// the staged `highest`, and a substitute writes the reviewer's file.
    #[test]
    fn a_check_writes_its_lists_and_a_substitute_the_reviewers_file() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            setup.step_file("triage-1.md", "## 4. accepted: a\n");
            let mut args = setup.args(&clone, "check", "2");
            args.findings =
                Some(setup.raised_by_both(&["## 1. blocking: one", "## 2. not blocking: two"]));
            args.before = Some(format!("{},{}", setup.head("low"), setup.head("up")));
            let check = |new: u32, args: &ReviewCliArgs| {
                setup.answer(&format!(
                    "{}\nsettled: 2\nlater: none\n## 1. blocking: one (open after round 1)\n## {new}. not blocking: more (new)\nblocking: 1   not blocking: 1",
                    setup.heads_line()
                ));
                setup.outcome(args)
            };
            let at = check(4, &args);
            assert_eq!(at.code, 2);
            assert!(
                last(&at).contains("new finding 4 is at or below the staged highest, 4"),
                "{:?}",
                at.lines
            );
            assert_eq!(last(&check(5, &args)), "wrote findings-2-codex.md");
            assert_eq!(
                read(&setup.dir(), "findings-2-codex.md"),
                format!(
                    "{}\nsettled: 2\nlater: none\n## 1. blocking: one (open after round 1)\n## 5. not blocking: more (new)\n",
                    setup.heads_line()
                )
            );
            args.for_cli = Some("cursor".to_owned());
            assert_eq!(last(&check(5, &args)), "wrote findings-2-cursor.md");
            assert!(
                read(&setup.dir(), "findings-2-cursor.md").starts_with(&format!(
                    "{}\nchecked by: codex\nsettled: 2\n",
                    setup.heads_line()
                ))
            );
        }
    }

    /// #9188 acceptance 4: a fault of a check's grammar, by the findings and the
    /// numbers staged, fails the call with exit 2 and writes nothing; the
    /// retry's good answer is written. The grammar's own tests hold each fault
    /// (`panel_answer`).
    #[test]
    fn a_fault_of_a_check_fails_and_the_retry_is_written() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.step_file("triage-1.md", "## 4. accepted: a\n");
        let mut args = setup.args(&clone, "check", "2");
        args.findings = Some(setup.findings("## 1. blocking: one\n## 2. not blocking: two\n"));
        args.before = Some(format!("{},{}", setup.head("low"), setup.head("up")));
        let heads = setup.heads_line();
        for (body, why) in [
            (
                "settled: 2\nlater: none\nblocking: 0   not blocking: 0",
                "finding 1 checked has no disposition",
            ),
            (
                "settled: 1,2\nlater: none\n## 4. blocking: x (new)\nblocking: 1   not blocking: 0",
                "new finding 4 is at or below the staged highest, 4",
            ),
        ] {
            setup.answer(&format!("{heads}\n{body}"));
            let outcome = setup.outcome(&args);
            assert_eq!(outcome.code, 2, "{why}: {:?}", outcome.lines);
            assert!(last(&outcome).starts_with("failed "), "{why}");
            assert!(last(&outcome).contains(why), "{why}: {:?}", outcome.lines);
            assert!(!setup.dir().join("findings-2-codex.md").exists(), "{why}");
        }
        args.attempt = Some("2".to_owned());
        setup.answer(&format!(
            "{heads}\nsettled: 2\nlater: none\n## 1. blocking: one (open after round 1)\n## 5. not blocking: more (new)\nblocking: 1   not blocking: 1"
        ));
        assert_eq!(last(&setup.outcome(&args)), "wrote findings-2-codex.md");
    }

    /// Acceptance 7: a fault of a scripted answer, and a failed CLI, is
    /// `failed <why>` with exit 2, its staging directory removed, and a
    /// usage row `failed`. The grammar's own tests hold each fault
    /// (`panel_answer`).
    #[test]
    fn a_fault_of_an_answer_fails_the_call_for_a_retry() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        let args = setup.args(&clone, "review", "1");
        let other = "heads: abc,def\nresult: none\nblocking: 0   not blocking: 0";
        setup.answer(other);
        let marked = read(setup.world.scratch(), "record.answer");
        for (calls, (text, why)) in [
            (marked.as_str(), "differ from the staged ones"),
            ("plain text\n", "no markers"),
        ]
        .into_iter()
        .enumerate()
        {
            fs::write(setup.record.with_extension("answer"), text).expect("answer");
            let outcome = setup.outcome(&args);
            assert_eq!(outcome.code, 2, "{why}: {:?}", outcome.lines);
            assert!(last(&outcome).starts_with("failed "), "{why}");
            assert!(last(&outcome).contains(why), "{why}: {:?}", outcome.lines);
            assert!(!stage(&clone, "review-review-1-codex-1").exists(), "{why}");
            assert!(!setup.dir().join("findings-1-codex.md").exists());
            assert_eq!(setup.statuses().len(), calls + 1);
        }
        setup.exits("codex", 7, "boom: it broke");
        // A first call: a resume answering nothing would be a lost session.
        fs::remove_file(setup.dir().join("session-codex.md")).expect("no session");
        let outcome = setup.outcome(&args);
        assert_eq!(outcome.code, 2);
        assert_eq!(last(&outcome), "failed exit 7: boom: it broke");
        assert_eq!(setup.statuses(), ["failed"; 3]);
    }

    /// Acceptance 8: a live round-lock holder fails the call with nothing
    /// written; a dead one's lock is reclaimed.
    #[test]
    fn the_round_lock_holds_a_write_back_or_is_reclaimed() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let args = setup.args(&clone, "review", "1");
            // The round is bound already, by a call whose answer is gone.
            setup.outcome(&args);
            for name in ["findings-1-codex.md", ".findings-1-codex.md.writer"] {
                fs::remove_file(setup.dir().join(name)).expect("removed");
            }
            let lock = setup.dir().join(".round.lock");
            set_test_var("LARCH_IMPLEMENT_EPIC_ROUND_LOCK_SECONDS", "0.2");
            let live = format!("{} round of s1 other\n", std::process::id());
            fs::write(&lock, &live).expect("live lock");
            let outcome = setup.outcome(&args);
            assert_eq!(
                (outcome.code, last(&outcome)),
                (2, "failed the step's round lock was not taken in 0.2s")
            );
            assert!(!setup.dir().join("findings-1-codex.md").exists());
            assert_eq!(read(&setup.dir(), ".round.lock"), live);
            fs::write(&lock, format!("{} round of s1 gone\n", i32::MAX)).expect("dead lock");
            let outcome = setup.outcome(&args);
            assert_eq!(
                last(&outcome),
                "wrote findings-1-codex.md",
                "{:?}",
                outcome.lines
            );
            assert!(!lock.exists(), "no lock left");
            assert_eq!(setup.statuses(), ["ok", "failed", "ok"]);
        }
    }

    /// Acceptance 9: the file is posted and read back; another call's
    /// answer on the PR first is adopted; a refused post is posted by
    /// attempt 2.
    #[test]
    fn the_file_is_posted_and_read_back() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            let mut args = setup.args(&clone, "review", "1");
            args.post = Some(pr.clone());
            let outcome = setup.outcome(&args);
            let total = one_turn_total("review", "1", 1);
            assert_eq!(
                outcome.lines[2..],
                [
                    format!("posted {total}"),
                    "posted session-codex.md".to_owned(),
                    "same session-codex.md".to_owned(),
                    "posted findings-1-codex.md".to_owned(),
                    "same findings-1-codex.md".to_owned(),
                    "wrote findings-1-codex.md".to_owned()
                ]
            );
            let local = read(&setup.dir(), "findings-1-codex.md");
            assert_eq!(
                setup.bodies(&pr).len(),
                3,
                "the Codex total, the session, then the file"
            );
            assert!(setup.bodies(&pr)[1].contains(THREAD));
            assert!(setup.bodies(&pr)[2].contains(&local));

            let mut cursor = ReviewCliArgs {
                cli: Some("cursor".to_owned()),
                ..args
            };
            setup.fake_cursor(&format!(
                "{}\nresult: none\nblocking: 0   not blocking: 0",
                setup.heads_line()
            ));
            let other = format!("{}\n## 1. blocking: theirs\n", setup.heads_line());
            setup.own_comment(&pr, "findings-1-cursor.md", &other);
            let outcome = setup.outcome(&cursor);
            assert_eq!(
                outcome.lines[2..],
                [
                    "posted session-cursor.md",
                    "same session-cursor.md",
                    "posted findings-1-cursor.md there already",
                    "adopted findings-1-cursor.md",
                    "wrote findings-1-cursor.md"
                ]
            );
            assert_eq!(read(&setup.dir(), "findings-1-cursor.md"), other);

            if kind == ForgeKind::GitLab {
                continue;
            }
            cursor.round = Some("2".to_owned());
            // The round's record and the reviewer's part go through first.
            setup.refuse_posts_after(2);
            let mut outcome = setup.outcome(&cursor);
            outcome.lines.retain(|line| !line.contains(" inputs-2-"));
            assert_eq!(
                outcome.lines[2..4],
                [
                    "posted session-cursor.md there already",
                    "same session-cursor.md"
                ]
            );
            assert!(
                outcome.lines[4].starts_with("unposted findings-2-cursor.md "),
                "{:?}",
                outcome.lines
            );
            assert!(
                outcome.lines[5].starts_with("unadopted findings-2-cursor.md "),
                "{:?}",
                outcome.lines
            );
            assert_eq!(last(&outcome), "unconfirmed findings-2-cursor.md");
            assert_eq!(outcome.code, 5);
            setup.world.forge.state().denied.clear();
            let outcome = setup.outcome(&cursor);
            assert_eq!(
                outcome.lines,
                [
                    "posted session-cursor.md there already",
                    "same session-cursor.md",
                    "posted findings-2-cursor.md",
                    "same findings-2-cursor.md",
                    "kept findings-2-cursor.md"
                ]
            );
            let posted = setup.bodies(&pr);
            let round_two = posted
                .iter()
                .filter(|body| body.contains("findings-2-cursor.md"))
                .count();
            assert_eq!(round_two, 1, "{posted:?}");
        }
    }

    /// #9764: an answer the gate cannot read, or of other heads than the
    /// round's, is not adopted, though the PR's text of it is the file's.
    #[test]
    fn an_unreadable_answer_is_not_adopted_as_the_same() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            let mut args = setup.args(&clone, "review", "1");
            args.post = Some(pr.clone());
            assert_eq!(last(&setup.outcome(&args)), "wrote findings-1-codex.md");
            let heads = setup.heads_line();
            for (cli, text, why) in [
                (
                    "cursor",
                    format!("{heads}\n{heads}\nresult: none\n"),
                    "has no one `heads:` line",
                ),
                (
                    "opus",
                    format!("heads: {ANOTHER}\nresult: none\n"),
                    "not round 1's",
                ),
            ] {
                let file = format!("findings-1-{cli}.md");
                setup.step_file(&file, &text);
                setup.own_comment(&pr, &file, &text);
                let outcome = setup.outcome(&ReviewCliArgs {
                    cli: Some(cli.to_owned()),
                    post: Some(pr.clone()),
                    ..setup.args(&clone, "review", "1")
                });
                assert!(
                    outcome
                        .lines
                        .iter()
                        .any(|line| line.starts_with(&format!("unadopted {file} "))
                            && line.contains(why)),
                    "{:?}",
                    outcome.lines
                );
                let error = round_adopt(&RoundAdoptArgs {
                    run: setup.run.dir.clone(),
                    step: "s1".to_owned(),
                    pr: pr.clone(),
                    file,
                })
                .expect_err("refused");
                assert!(error.contains(why), "{error}");
            }
        }
    }

    /// A write that fails after the CLI ran is no refusal: `answer.md`
    /// unwritten fails the call with exit 2, and a usage row unrecorded is
    /// a line before the result line, which still ends the call.
    #[test]
    fn a_write_after_the_call_never_exits_as_a_refusal() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let args = setup.args(&clone, "review", "1");
            setup.hook(|stage| {
                let answer = format!("{}.out/answer.md", stage.display());
                fs::create_dir(answer).expect("in the way");
                std::future::ready(None)
            });
            let outcome = setup.outcome(&args);
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            assert!(
                last(&outcome).starts_with("failed the file could not be written: ")
                    && last(&outcome).contains("answer.md"),
                "{:?}",
                outcome.lines
            );
            assert!(!setup.dir().join("findings-1-codex.md").exists());
            assert_eq!(setup.statuses(), ["failed"]);
            setup.unhook();

            let usage = setup.dir().join("cli-usage.tsv");
            fs::remove_file(&usage).expect("usage");
            fs::create_dir(&usage).expect("usage as a directory");
            let outcome = setup.outcome(&args);
            assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
            let n = outcome.lines.len();
            assert!(
                outcome.lines[n - 2].starts_with("unrecorded cli-usage.tsv "),
                "{:?}",
                outcome.lines
            );
            assert_eq!(last(&outcome), "wrote findings-1-codex.md");

            setup.answer("first\nblocking: 0   not blocking: 0");
            let outcome = setup.outcome(&ReviewCliArgs {
                round: Some("2".to_owned()),
                ..args
            });
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            let n = outcome.lines.len();
            assert!(
                outcome.lines[n - 2].starts_with("unrecorded cli-usage.tsv "),
                "{:?}",
                outcome.lines
            );
            assert!(
                last(&outcome).starts_with("failed ") && last(&outcome).contains("no heads line"),
                "{:?}",
                outcome.lines
            );
        }
    }

    /// #9181 acceptance 1 and 2: a first call keeps `session-codex.md` and
    /// posts it before its answer; a later call resumes it and posts
    /// nothing of it; a lost session is marked, and attempt 2 starts a new
    /// one and says what it replaces.
    #[test]
    fn a_reviewer_keeps_one_session_and_replaces_a_lost_one() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            let mut args = setup.args(&clone, "review", "1");
            args.post = Some(pr.clone());
            setup.prepare_codex(true);

            args.round = Some("2".to_owned());
            let outcome = setup.outcome(&args);
            assert_eq!(
                last(&outcome),
                "wrote findings-2-codex.md",
                "{:?}",
                outcome.lines
            );
            let calls = fs::read_to_string(setup.record.with_extension("args")).expect("args");
            assert!(
                calls
                    .lines()
                    .last()
                    .expect("a call")
                    .starts_with(&format!("exec resume {THREAD} ")),
                "{calls}"
            );
            let sessions = setup
                .bodies(&pr)
                .iter()
                .filter(|body| body.contains("session-codex.md"))
                .count();
            assert_eq!(sessions, 1, "the session posted once");

            setup.exits("codex", 1, "Error: no conversation found");
            args.round = Some("3".to_owned());
            let outcome = setup.outcome(&args);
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

            setup.fake_codex();
            let mut retry = args;
            retry.attempt = Some("2".to_owned());
            let outcome = setup.outcome(&retry);
            assert_eq!(
                last(&outcome),
                "wrote findings-3-codex.md",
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
            assert_eq!(
                read(&setup.dir(), "session-codex-1.md"),
                format!("{THREAD}\n")
            );
            assert!(!setup.dir().join(".session-codex.lost").exists());
        }
    }

    // A round's inputs (#9764).

    impl Setup {
        /// Commit `file` on `up`, push it and fetch it into `clone`: its head.
        fn next_up(&self, clone: &Path, file: &str) -> String {
            git(self.source.root(), &["checkout", "--quiet", "up"]);
            commit(&self.source, &[file]);
            git(self.source.root(), &["checkout", "--quiet", "main"]);
            self.push(1, "up");
            git(clone, &["fetch", "--quiet", "origin"]);
            self.head("up")
        }

        /// The error of a call refused before its CLI started.
        fn refusal(&self, args: &ReviewCliArgs) -> String {
            let _ = fs::remove_file(self.record.with_extension("started"));
            let error = self.call(args).expect_err("refused");
            assert!(!self.started(), "a CLI started: {error}");
            error
        }
    }

    /// Acceptance 4: a review read A, B was pushed, then its fix C. A check
    /// given B starts no CLI; one from A, and the check after agreement on
    /// A, stage all of A to C.
    #[test]
    fn a_check_starts_at_the_head_read_never_at_one_pushed_since() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let read_at = format!("{},{}", setup.head("low"), setup.head("up"));
            setup.prepare_codex(false);
            let list = format!("heads: {read_at}\n\n## 1. blocking: one\n");
            setup.step_file("findings-1.md", &list);
            let pushed = setup.next_up(&clone, "defect.txt");
            setup.next_up(&clone, "repair.txt");
            // Findings whose round, and so the heads read, nothing here shows.
            setup.step_file("findings-1-copy.md", &list);
            let elsewhere = setup.world.scratch().join("findings-1.md");
            fs::write(&elsewhere, &list).expect("another directory's");
            let mut args = setup.args(&clone, "check", "2");
            args.before = Some(format!("{},{pushed}", setup.head("low")));
            for path in [
                setup.dir().join("findings-1-copy.md"),
                setup.dir().join("findings-1-codex.md"),
                elsewhere,
            ] {
                args.findings = Some(path);
                let error = setup.refusal(&args);
                assert!(error.contains("read at are unknown"), "{error}");
            }
            fs::remove_file(setup.dir().join("findings-1-copy.md")).expect("removed");
            for (round, role, given) in
                [("2", "check", None), ("3", "after", Some(read_at.clone()))]
            {
                if role == "after" {
                    setup.step_file("after-3.md", "after: 1\n");
                }
                let mut args = setup.args(&clone, "check", round);
                args.findings = Some(setup.dir().join("findings-1.md"));
                args.before = Some(format!("{},{pushed}", setup.head("low")));
                let error = setup.refusal(&args);
                assert!(error.contains("would go unread"), "{error}");
                args.before = given;
                setup.call(&args).expect("check");
                let dir = stage(&clone, &format!("review-check-{round}-codex-1"));
                let fix = read(&dir, "fix-2.patch");
                assert!(
                    fix.contains("defect.txt") && fix.contains("repair.txt"),
                    "{fix}"
                );
                let record = read(&setup.dir(), &format!("inputs-{round}.md"));
                for line in [
                    format!("role: {role}\nsource: 1\n"),
                    format!("before: {read_at}\n"),
                ] {
                    assert!(record.contains(&line), "{record}");
                }
            }
        }
    }

    /// #9786: `--prs` and `--post` that name one foreign PR, with a reservation
    /// of it made before the first hand-back, start no call and post nothing.
    #[test]
    fn a_foreign_pr_given_throughout_gets_no_evidence() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            let mut table = setup.run.table().expect("table");
            table.get_mut("s1").expect("s1").mr = Vec::new();
            setup.run.save_table(&table).expect("table");
            let foreign = setup.prs[0].clone();
            setup.step_file("round-1", &format!("2026-12-01T00:00:00Z\t{foreign}\n"));
            for post in [None, Some(foreign.clone())] {
                let error = setup.refusal(&ReviewCliArgs {
                    prs: Some(foreign.clone()),
                    post,
                    ..setup.args(&clone, "review", "1")
                });
                assert!(error.contains("is not shown to be step s1's"), "{error}");
            }
            assert!(!setup.started());
            assert_eq!(setup.bodies(&foreign), [""; 0]);
        }
    }

    /// #9786: before the first hand-back, a reservation of a stack's upper PR,
    /// alone or before the lower one, sends it no evidence.
    #[test]
    fn a_reservation_of_a_stacks_upper_pr_gets_no_evidence() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            let mut table = setup.run.table().expect("table");
            table.get_mut("s1").expect("s1").mr = Vec::new();
            setup.run.save_table(&table).expect("table");
            let [lower, upper] = setup.prs.clone();
            {
                let mut state = setup.world.forge.state();
                for (pr, branch, base) in [(&lower, "5-low", "main"), (&upper, "5-up", "5-low")] {
                    let change = state.changes.get_mut(pr).expect("change");
                    branch.clone_into(&mut change.branch);
                    base.clone_into(&mut change.base);
                    "part of #5".clone_into(&mut change.description);
                }
                drop(state);
            }
            for prs in [upper.clone(), format!("{upper},{lower}")] {
                setup.step_file("round-1", &format!("2026-12-01T00:00:00Z\t{prs}\n"));
                let error = setup.refusal(&ReviewCliArgs {
                    prs: Some(prs),
                    post: Some(upper.clone()),
                    ..setup.args(&clone, "review", "1")
                });
                assert!(error.contains(&format!("is stacked on {lower}")), "{error}");
            }
            assert_eq!(setup.bodies(&upper), [""; 0]);
        }
    }

    /// #9786: no link is posted by a call, whatever valid text it holds.
    #[cfg(unix)]
    #[test]
    fn a_call_posts_no_linked_file() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            let args = ReviewCliArgs {
                post: Some(pr.clone()),
                ..setup.args(&clone, "review", "1")
            };
            let posted = || setup.world.forge.state().changes[&pr].comments.len();
            for name in ["session-codex.md", "inputs-1.md"] {
                setup.step_file("elsewhere", &format!("{THREAD}\n"));
                let link = setup.dir().join(name);
                std::os::unix::fs::symlink("elsewhere", &link).expect("symlink");
                let error = setup.refusal(&args);
                assert!(
                    error.contains(name) && error.contains("no regular file"),
                    "{error}"
                );
                fs::remove_file(link).expect("unlinked");
            }
            assert_eq!(posted(), 0);
        }
    }

    /// #9786: a carried session and a carried answer the PR never got are
    /// posted by no call and stop none: a new session answers, and both its
    /// files are posted and this run's own. A listed name with no file left is
    /// the call's to write.
    #[test]
    fn a_carried_session_the_pr_never_got_gives_way_to_a_new_one() {
        for kind in GITHUB {
            for (there, session) in [(true, "session-codex-1.md"), (false, "session-codex.md")] {
                let setup = setup(kind);
                let clone = setup.clone();
                let pr = setup.prs[0].clone();
                let copies = ["session-codex.md", "findings-1-codex.md"];
                if there {
                    setup.step_file(copies[0], &format!("{THREAD}\n"));
                    setup.step_file(copies[1], UNREAD);
                }
                write_carried(&setup.dir(), &copies.map(str::to_owned)).expect("carried");
                setup.thread(OTHER);
                let outcome = setup.outcome(&ReviewCliArgs {
                    post: Some(pr.clone()),
                    ..setup.args(&clone, "review", "1")
                });
                assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
                assert_eq!(last(&outcome), "wrote findings-1-codex.md");
                assert!(!setup.last_codex_call().starts_with("exec resume"));
                let replaced = format!("session {session} {OTHER} replaces {THREAD}");
                assert_eq!(outcome.lines.contains(&replaced), there);
                assert_eq!(read(&setup.dir(), session), format!("{OTHER}\n"));
                for file in [session, "findings-1-codex.md"] {
                    assert_eq!(setup.on_pr(&pr, file), 1, "{file}");
                }
                for body in setup.bodies(&pr) {
                    assert!(!body.contains(THREAD) && !body.contains(UNREAD), "{body}");
                }
                let aside = ".findings-1-codex.md.set-aside-unrecorded";
                assert_eq!(setup.dir().join(aside).exists(), there);
                let listed = read(&setup.dir(), "carried");
                assert!(!listed.contains("findings-1-codex.md"), "{listed}");
                assert_eq!(listed.contains("session-codex.md"), there);

                // The next round resumes the new session.
                let outcome = setup.outcome(&ReviewCliArgs {
                    post: Some(pr),
                    ..setup.args(&clone, "review", "2")
                });
                assert_eq!(last(&outcome), "wrote findings-2-codex.md");
                assert!(
                    setup
                        .last_codex_call()
                        .starts_with(&format!("exec resume {OTHER} "))
                );
            }
        }
    }

    /// #9786: an answer a call without `--post` wrote in a carried session the
    /// PR never got is set aside by the posting retry, with its writer record
    /// or without: a new session answers, on the PR before its answer.
    #[test]
    fn a_local_answer_of_an_unverified_session_is_answered_again() {
        local_answered_again(true, false);
    }

    #[test]
    fn a_local_answer_with_no_record_of_its_writer_is_answered_again() {
        local_answered_again(false, false);
    }

    #[test]
    fn a_local_answer_of_a_lost_session_is_answered_again() {
        local_answered_again(true, true);
    }

    fn local_answered_again(recorded: bool, lost: bool) {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        let pr = setup.prs[0].clone();
        let mut args = setup.args(&clone, "review", "1");
        let carried = ["session-codex.md".to_owned()];
        if recorded && !lost {
            setup.step_file("session-codex.md", &format!("{THREAD}\n"));
            write_carried(&setup.dir(), &carried).expect("carried");
            let outcome = setup.outcome(&args);
            assert_eq!(last(&outcome), "wrote findings-1-codex.md");
            let resumed = format!("exec resume {THREAD} ");
            assert!(setup.last_codex_call().starts_with(&resumed));
        } else {
            setup.prepare_codex(false);
            write_carried(&setup.dir(), &carried).expect("carried");
        }
        let writer = ".findings-1-codex.md.writer";
        assert_eq!(read(&setup.dir(), writer), format!("codex {THREAD}\n"));
        if !recorded {
            fs::remove_file(setup.dir().join(writer)).expect("no record");
        }
        if lost {
            setup.step_file(".session-codex.lost", &format!("{THREAD}\n"));
        }

        setup.thread(OTHER);
        args.post = Some(pr.clone());
        args.attempt = Some("2".to_owned());
        let outcome = setup.outcome(&args);
        let aside = format!(".findings-1-codex.md.set-aside-{THREAD}");
        assert_eq!(
            outcome.lines[0],
            format!(
                "set aside findings-1-codex.md as {aside}: session {THREAD} wrote it, the PR's is none yet"
            )
        );
        assert_eq!(last(&outcome), "wrote findings-1-codex.md");
        assert!(!setup.last_codex_call().starts_with("exec resume"));
        assert!(setup.dir().join(&aside).exists());
        assert_eq!(read(&setup.dir(), writer), format!("codex {OTHER}\n"));
        let bodies = setup.round_bodies(&pr);
        assert_eq!(bodies.len(), 2, "{bodies:?}");
        assert!(
            bodies[0].contains("session-codex-1.md") && bodies[0].contains(OTHER),
            "{bodies:?}"
        );
        assert!(bodies[1].contains("findings-1-codex.md"), "{bodies:?}");
    }

    /// #9786: a recorded failure stays, whatever the session is: a carried one
    /// is not posted and this run's own is, and no call puts a ballot in its
    /// place.
    #[test]
    fn a_marker_vote_is_never_set_aside_for_a_ballot() {
        const MARKER: &str = "none: codex failed twice\n";
        const VOTE: &str = "vote-1-1-codex.md";
        for kind in GITHUB {
            for carried in [
                vec![VOTE, "session-codex.md"],
                vec![VOTE],
                vec!["session-codex.md"],
            ] {
                let setup = setup(kind);
                let clone = setup.clone();
                let pr = setup.prs[0].clone();
                setup.contested();
                setup.step_file("discuss-1-1.md", THREAD_1);
                setup.step_file(
                    "vote-1-1-owner.md",
                    "## 1. keep: line 1 reads no input\nseverity: blocking\n",
                );
                setup.step_file(VOTE, MARKER);
                setup.step_file("session-codex.md", &format!("{THREAD}\n"));
                let names: Vec<String> = carried.iter().map(|&name| name.to_owned()).collect();
                write_carried(&setup.dir(), &names).expect("carried");
                setup.answer(&format!(
                    "{}\n## 1. drop: late\nseverity: not blocking\nkeep: 0   drop: 1   amend: 0",
                    setup.heads_line()
                ));
                for attempt in ["1", "2"] {
                    let outcome = setup.outcome(&ReviewCliArgs {
                        thread: Some(setup.dir().join("discuss-1-1.md")),
                        post: Some(pr.clone()),
                        attempt: Some(attempt.to_owned()),
                        ..setup.args(&clone, "discuss", "1-1")
                    });
                    let unverified = carried.contains(&VOTE);
                    let word = if unverified { "unconfirmed" } else { "kept" };
                    assert_eq!(
                        last(&outcome),
                        format!("{word} {VOTE}"),
                        "{:?}",
                        outcome.lines
                    );
                    assert_eq!(read(&setup.dir(), VOTE), MARKER);
                    assert_eq!(setup.on_pr(&pr, VOTE), usize::from(!unverified));
                    let refused = format!("unposted {VOTE} {VOTE} was not posted: it is a carried");
                    let said = outcome.lines.iter().any(|line| line.starts_with(&refused));
                    assert_eq!(said, unverified, "{:?}", outcome.lines);
                }
                assert!(!setup.started(), "no CLI called");
            }
        }
    }

    /// #9786: the record that counts on the PR is compared with the call before
    /// it is written here, where it would show its PRs to be the step's.
    #[test]
    fn a_record_of_another_reading_is_not_written() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let args = setup.args(&clone, "review", "1");
            setup.call(&args).expect("review");
            let record = read(&setup.dir(), "inputs-1.md");
            for name in listed(&setup.dir()) {
                if name.starts_with("inputs-") || name.starts_with("findings-") {
                    fs::remove_file(setup.dir().join(name)).expect("removed");
                }
            }
            let pr = setup.prs[0].clone();
            let mut state = setup.world.forge.state();
            let change = state.changes.get_mut(&pr).expect("pr");
            change.comments.clear();
            drop(state);
            let other = record.replace(&setup.head("up"), &"8".repeat(40));
            setup.own_comment(&pr, "inputs-1.md", &other);
            let error = setup.refusal(&args);
            assert!(error.contains("round 1 was asked of"), "{error}");
            assert!(!setup.dir().join("inputs-1.md").exists());
        }
    }

    /// A compiled list alone shows no head read, and a record whose answers are
    /// gone still holds its PRs' order.
    #[test]
    fn a_check_starts_from_no_unread_list_and_no_other_order() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let list = format!("{}\n\n## 1. blocking: one\n", setup.heads_line());
            setup.step_file("findings-1.md", &list);
            let mut check = setup.args(&clone, "check", "2");
            check.findings = Some(setup.dir().join("findings-1.md"));
            for before in [None, Some(setup.heads_line().replace("heads: ", ""))] {
                check.before = before;
                let error = setup.refusal(&check);
                assert!(error.contains("needs a fresh review"), "{error}");
            }
            check.before = None;
            setup
                .call(&setup.args(&clone, "review", "1"))
                .expect("review");
            fs::remove_file(setup.dir().join("findings-1-codex.md")).expect("lost");
            check.prs = Some(format!("{},{}", setup.prs[1], setup.prs[0]));
            let error = setup.refusal(&check);
            assert!(error.contains("is not step s1's first PR"), "{error}");
        }
    }

    /// Every open PR's target has a tip, and every merged PR a merge commit,
    /// before the round is bound.
    #[test]
    fn a_pr_whose_target_or_merge_is_unknown_starts_no_call() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let review = setup.args(&clone, "review", "1");
            for tip in ["", "main", "abc1234"] {
                setup.serve("low", tip);
                let error = setup.refusal(&review);
                assert!(error.contains("target low: "), "{error}");
            }
            setup.world.forge.state().branches.clear();
            let error = setup.refusal(&review);
            assert!(error.contains("target main: "), "{error}");
            setup.change(0, |change| change.state = ChangeState::Merged);
            let error = setup.refusal(&review);
            assert!(error.contains("no merge commit of merged"), "{error}");
            assert!(!setup.dir().join("inputs-1.md").exists());
        }
    }

    /// Acceptance 3 and 5: a second call of the round that sees another head
    /// starts no CLI, here and in a successor that fetched the round with
    /// another reviewer's part of it; the record posted first counts.
    #[test]
    fn a_round_has_one_set_of_heads_and_a_successor_recovers_it_on_github() {
        one_set_of_heads(ForgeKind::GitHub);
    }

    #[test]
    fn a_round_has_one_set_of_heads_and_a_successor_recovers_it_on_gitlab() {
        one_set_of_heads(ForgeKind::GitLab);
    }

    fn one_set_of_heads(kind: ForgeKind) {
        let setup = setup(kind);
        let clone = setup.clone();
        let pr = setup.prs[0].clone();
        let post = |role: &str, round: &str| {
            let mut args = setup.args(&clone, role, round);
            args.post = Some(pr.clone());
            args
        };
        let read_at = setup.head("up");
        // The target went on past the commit the diff starts at.
        let (project, tip) = (names(kind).app, "7".repeat(40));
        setup.serve("main", &tip);
        setup.outcome(&post("review", "1"));
        let record = read(&setup.dir(), "inputs-1.md");
        let base = merge_base(&setup.source, "main", "low");
        assert!(record.contains(&format!("\t{base}\t{project}\tlow\tmain\t{tip}\t")));
        assert!(record.contains(&format!("\t{read_at}\t{}\t", setup.head("low"))));
        let digest = read(&setup.dir(), "inputs-1-codex.md");
        // Another session's cursor part lands meanwhile, and a second
        // record of the round after the first.
        let part = digest.replace("codex", "cursor");
        setup.own_comment(&pr, "inputs-1-cursor.md", &part);
        let other = record.replace(&read_at, &setup.head("low"));
        setup.own_comment(&pr, "inputs-1.md", &other);

        let successor = setup.successor("run-b");
        setup.fetch_into(&successor);
        let theirs = successor.step_dir("s1").expect("dir");
        assert_eq!(read(&theirs, "inputs-1.md"), record);
        assert_eq!(read(&theirs, "inputs-1-codex.md"), digest);
        assert_eq!(read(&theirs, "inputs-1-cursor.md"), part);
        assert!(
            listed(&theirs)
                .iter()
                .any(|name| name.starts_with("inputs-1-codex-codex-1-")),
            "{:?}",
            listed(&theirs)
        );

        setup.next_up(&clone, "late.txt");
        setup.fake_cursor("result: none");
        let mut cursor = post("review", "1");
        cursor.cli = Some("cursor".to_owned());
        for dir in [&setup.run.dir, &successor.dir] {
            cursor.run = Some(dir.clone());
            let run = Run { dir: dir.clone() };
            let error = setup
                .outcome_in(&run, &cursor, std::future::pending())
                .expect_err("another head");
            assert!(
                error.contains("round 1 was asked of") && error.contains("'s head "),
                "{error}"
            );
        }
        if kind == ForgeKind::GitLab {
            return;
        }
        // A round without a record reads by its answers.
        setup.step_file("findings-4-cursor.md", &format!("heads: -,{read_at}\n"));
        let error = setup.refusal(&setup.args(&clone, "review", "4"));
        assert!(error.contains("a moved head takes a round of its own"));
        setup.step_file("findings-4-cursor.md", &setup.heads_line());
        setup
            .call(&setup.args(&clone, "review", "4"))
            .expect("an old round goes on");
        assert!(!setup.dir().join("inputs-4.md").exists());
    }

    /// Acceptance 2: before the table lists the PRs, a PR is the step's by its
    /// branch and description or by a commit made in a clone of the step, never
    /// by the call or its description alone, and no other PR takes a merged one's place.
    #[test]
    fn a_pr_is_shown_to_be_the_steps_before_its_first_round_on_github() {
        pr_shown(ForgeKind::GitHub);
    }

    #[test]
    fn a_pr_is_shown_to_be_the_steps_before_its_first_round_on_gitlab() {
        pr_shown(ForgeKind::GitLab);
    }

    fn pr_shown(kind: ForgeKind) {
        let setup = setup(kind);
        git(
            setup.source.root(),
            &["push", "--quiet", &setup.bare, "low:refs/heads/5-low"],
        );
        let clone = setup.clone();
        let mut table = setup.run.table().expect("table");
        table.get_mut("s1").expect("s1").mr.clear();
        setup.run.save_table(&table).expect("table");
        let review = |round: &str| setup.args(&clone, "review", round);
        let error = setup.refusal(&review("1"));
        assert!(
            error.contains(&format!("{} is not shown to be step s1's", setup.prs[0])),
            "{error}"
        );
        // A round file that quotes a whole record of them is no record.
        let quoted = inputs::Inputs {
            step: "s1".to_owned(),
            round: 1,
            role: "review".to_owned(),
            prs: setup
                .prs
                .iter()
                .map(|pr| inputs::PrInput {
                    reference: pr.clone(),
                    head: "-".to_owned(),
                    base: "-".to_owned(),
                    source_project: "-".to_owned(),
                    source_branch: "-".to_owned(),
                    target: "-".to_owned(),
                    target_revision: "-".to_owned(),
                    merge_commit: "-".to_owned(),
                    merged: false,
                })
                .collect(),
            ..inputs::Inputs::default()
        };
        let quoted = quoted.text();
        assert!(inputs::Inputs::parse(&quoted).is_some());
        setup.step_file("triage-1.md", &quoted);
        let error = setup.refusal(&review("1"));
        assert!(error.contains("is not shown to be step s1's"), "{error}");
        // A description of the issue alone: anybody's PR can say it.
        setup.change(0, |change| {
            change.description = "Part of #5.".to_owned();
            change.state = ChangeState::Merged;
            change.merge_commit = Some(change.head.clone());
        });
        let error = setup.refusal(&review("1"));
        assert!(error.contains(&setup.prs[0]), "{error}");
        setup.change(0, |change| change.branch = "5-low".to_owned());
        git(
            &clone,
            &[
                "fetch",
                "--quiet",
                "origin",
                "+refs/heads/5-low:refs/heads/5-low",
            ],
        );
        let error = setup.refusal(&review("1"));
        assert!(error.contains(&setup.prs[1]), "{error}");
        // The owner's clone, where PR 2's head is committed.
        let own = setup.clone();
        git(&own, &["checkout", "--quiet", "-B", "up", "origin/up"]);
        fs::write(own.join("mine.txt"), "mine\n").expect("file");
        git(&own, &["add", "mine.txt"]);
        git(
            &own,
            &[
                "-c",
                "user.name=Owner",
                "-c",
                "user.email=owner@test",
                "commit",
                "--quiet",
                "-m",
                "Mine",
            ],
        );
        git(&own, &["push", "--quiet", "origin", "up"]);
        let head = resolved(&own, "HEAD");
        setup.change(1, |change| change.head = head);
        git(&clone, &["fetch", "--quiet", "origin"]);
        setup.call(&review("1")).expect("review");
        // An open PR in the merged one's slot.
        setup.change(0, |change| change.state = ChangeState::Open);
        let error = setup.refusal(&review("1"));
        assert!(error.contains("round 1 was asked of"), "{error}");
    }

    impl Setup {
        /// Retarget PR 1 onto `base`, where its diff starts at `at`.
        fn retarget(&self, base: &str, at: String) {
            self.serve(base, &"7".repeat(40));
            self.change(0, |change| {
                change.base = base.to_owned();
                change.merge_base = Some(at);
            });
        }

        /// How many times the fake Codex ran for an answer.
        fn calls(&self) -> usize {
            read(self.record.parent().expect("scratch"), "record.args")
                .lines()
                .count()
        }
    }

    /// The session's brief takes a question of `reason` to the operator, as a
    /// row that holds the step, before its rule for every other question.
    fn routed(reason: &str) {
        let session = include_str!("../../../../../skills/implement-epic/references/v2/session.md");
        let questions: Vec<&str> = session
            .lines()
            .filter(|line| line.starts_with("- `escalate question`"))
            .collect();
        let route = questions
            .iter()
            .find(|line| {
                let text = line.split_once(": ").map_or("", |(text, _)| text);
                text.split('`')
                    .skip(3)
                    .step_by(2)
                    .any(|why| reason.contains(why))
            })
            .unwrap_or_else(|| panic!("no route for {reason}"));
        assert!(
            route.contains("waiting-add --handle $HANDLE --kind question --holds <step> "),
            "{route}"
        );
        assert!(!route.contains("found --run"), "{route}");
        assert_eq!(*route, questions[0]);
    }

    /// A vote takes the target its own round's review read, not the round's
    /// before; a retarget or readings that disagree need a review, which the
    /// step's cap refuses like any other, and the owner then escalates.
    #[test]
    fn a_retarget_takes_a_review_under_the_cap_and_a_vote_its_own_rounds() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let post = |role: &str, round: &str| ReviewCliArgs {
                post: Some(setup.prs[0].clone()),
                ..setup.args(&clone, role, round)
            };
            setup.prepare_codex(true);
            setup.retarget("release", setup.head("low"));
            // A review of the new target nobody answered read nothing.
            setup.outcome(&post("review", "2"));
            for name in ["findings-2-codex.md", ".findings-2-codex.md.writer"] {
                fs::remove_file(setup.dir().join(name)).expect("removed");
            }
            setup.clear_comments(&setup.prs[0]);
            let mut check = post("check", "3");
            check.findings = Some(setup.findings("## 1. blocking: one\n"));
            let error = setup.refusal(&check);
            assert!(error.contains("retargeted since round 1"), "{error}");
            setup.outcome(&post("review", "2"));
            let outcome = setup.vote(
                &clone,
                "2-1",
                "## 1. drop: k\nseverity: blocking\n## 3. drop: k\nseverity: blocking",
                "keep: 0   drop: 2   amend: 0",
            );
            assert_eq!(
                last(&outcome),
                "wrote vote-2-1-codex.md",
                "{:?}",
                outcome.lines
            );
            let _ = fs::remove_file(setup.record.with_extension("answer"));
            setup.outcome(&post("review", "3"));
            setup.retarget("other", merge_base(&setup.source, "main", "low"));
            check.round = Some("4".to_owned());
            let error = setup.refusal(&check);
            assert!(error.contains("needs a new review"), "{error}");
            routed(&error);
            let other = format!(
                "{}\n",
                setup
                    .heads_line()
                    .replace(&setup.head("up"), &setup.head("low"))
            );
            for text in ["result: none\n", &other] {
                setup.step_file("findings-3-cursor.md", text);
                let error = setup.refusal(&check);
                assert!(error.contains("needs a fresh review"), "{error}");
                routed(&error);
            }
            let capped = round_review(&RoundFetchArgs {
                run: setup.run.dir.clone(),
                step: "s1".to_owned(),
                prs: setup.prs.to_vec(),
            })
            .expect("counted");
            assert_eq!(capped.code, 3, "{:?}", capped.lines);
            assert!(
                last(&capped).starts_with("capped 3: "),
                "{:?}",
                capped.lines
            );
        }
        let owner = include_str!("../../../../../skills/implement-epic/references/v2/owner.md");
        assert!(owner.contains("`needs a new review` or `a fresh review`"));
        assert!(owner.contains("`capped 3`, hand back `escalate: question <that reason>`"));
    }

    /// A post that fails leaves its text here, and the same call again posts
    /// it and starts no CLI; a carried record that differs binds nothing.
    #[test]
    fn what_a_failed_post_left_is_posted_by_the_next_call() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            let args = setup.args(&clone, "review", "1");
            // The record and the call's part go through, and no later post.
            let forge = std::sync::Arc::clone(&setup.world.forge);
            setup.refuse_posts_after(2);
            // Without `--post` the record's posts are made all the same.
            let first = setup.outcome(&args);
            let ended = listed(&setup.dir());
            let ended = ended
                .iter()
                .find(|name| name.starts_with("inputs-1-codex-codex-1-"))
                .expect("the ended call");
            assert!(
                first
                    .lines
                    .iter()
                    .any(|line| line.starts_with(&format!("unposted {ended} "))),
                "{:?}",
                first.lines
            );
            let again = setup.outcome(&args);
            assert!(
                again.lines[0].starts_with(&format!("unposted {ended} ")),
                "{:?}",
                again.lines
            );
            forge.state().denied.clear();
            let calls = setup.calls();
            let on_pr = |name: &str| {
                let marker = rounds::marker("s1", name);
                let comments = forge.state().changes[&pr].comments.clone();
                let of = |comment: &&Comment| comment.body.starts_with(&marker);
                comments.iter().filter(of).count()
            };
            assert_eq!(on_pr(ended), 0);
            for _ in 0..2 {
                assert_eq!(setup.outcome(&args).lines, ["kept findings-1-codex.md"]);
                assert_eq!((on_pr("inputs-1.md"), on_pr(ended)), (1, 1));
            }
            assert_eq!(setup.calls(), calls, "no CLI started");

            // A successor's directory carries another record; none is posted.
            let record = read(&setup.dir(), "inputs-1.md");
            let other = record.replace(&setup.head("up"), &"8".repeat(40));
            setup.step_file("inputs-1.md", &other);
            write_carried(&setup.dir(), &["inputs-1.md".to_owned()]).expect("carried");
            setup.forget_posts();
            forge
                .state()
                .changes
                .get_mut(&pr)
                .expect("pr")
                .comments
                .clear();
            setup.call(&args).expect("review");
            assert_eq!(read(&setup.dir(), "inputs-1.md"), record);
            assert!(!read(&setup.dir(), "carried").contains("inputs-1.md"));
            assert_eq!(on_pr("inputs-1.md"), 1);
        }
    }

    /// #9840: of two calls of one reviewer that overlap, the older one's
    /// answer is dropped when the newer one fails. The call again keeps the
    /// answer, is recorded once as an ended call, and clears the round, on
    /// the PR too; a file no recorded call answered is never recorded.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one story of a kept answer and the call after it"
    )]
    fn a_kept_answer_clears_the_round_a_newer_failed_call_blocked() {
        for kind in GITHUB {
            let setup = setup(kind);
            // Codex alone, so that the gate rests on its two calls.
            setup.step_file(
                "log.md",
                "- 2026-01-01T00:00:00Z note: its review panel: codex\n",
            );
            let (one, two) = (setup.clone(), setup.clone());
            let file = setup.dir().join("findings-1-codex.md");
            let started = setup.record.with_extension("started");
            // The older call answers once the newer one runs, which dies in a
            // later second than the answer came in: records give a call's
            // start in whole seconds, and the call after them starts later
            // than both.
            let held = fs::canonicalize(&two).expect("clone");
            let (answered, starts) = (file, started.clone());
            setup.hook(move |stage| {
                let (newer, answered, starts) =
                    (stage.starts_with(&held), answered.clone(), starts.clone());
                async move {
                    if newer {
                        until_seen("older answer", || answered.exists()).await;
                        let second = || jiff::Timestamp::now().as_second();
                        let there = second();
                        until_seen("later second", || second() > there).await;
                        return Some(Reply::killed(""));
                    }
                    until_seen("newer start", || lines_in(&starts) >= 2).await;
                    None
                }
            });
            let limits = cli_limits(|_| None).expect("limits");
            let path = format!("{}:/usr/bin:/bin", setup.bin.display());
            let environment = [(ChildEnvironment::Path, OsString::from(path))];
            let pins = super::super::spied_clis::known_pins();
            let with = CallSetup {
                runner: &*setup.programs,
                pins: &pins,
                limits: &limits,
                environment: &environment,
                codex_env_key: false,
                codex_route: larch_core::accounts::AccountRoute::Login,
                account: None,
            };
            let older = setup.args(&one, "review", "1");
            let mut newer = setup.args(&two, "review", "1");
            newer.attempt = Some("2".to_owned());
            let call = |args| {
                let forge = setup.world.dyn_forge();
                review_cli(forge, &setup.run, args, &with, std::future::pending())
            };
            let (answered, failed) = block_on(begun_first(
                call(&older),
                stop_when(started.clone()),
                async {
                    let ended = call(&newer).await;
                    assert!(lines_in(&started) >= 2, "it ran no CLI: {ended:?}");
                    ended
                },
            ));
            let (answered, failed) = (answered.expect("older"), failed.expect("newer"));
            assert_eq!(last(&answered), "wrote findings-1-codex.md");
            assert_eq!(failed.code, 2, "{:?}", failed.lines);
            assert_eq!(setup.statuses(), ["ok", "failed"]);

            let heads = format!("{},{}", setup.head("low"), setup.head("up"));
            setup.step_file(
                "triage-1.md",
                &format!("heads: {heads}\nreviewers: codex\n"),
            );
            setup.step_file("findings-1.md", &format!("heads: {heads}\n"));
            let gate = || {
                set_test_forge(Some(setup.world.forge.clone()));
                let verdict = reviewed(&ReviewedArgs {
                    run: setup.run.dir.clone(),
                    step: "s1".to_owned(),
                    prs: setup.prs.to_vec(),
                    heads: heads.split(',').map(str::to_owned).collect(),
                    merged: Vec::new(),
                    fetch: false,
                })
                .expect("a verdict");
                set_test_forge(None);
                verdict
            };
            let blocked = gate();
            assert_eq!(blocked.code, 4, "{:?}", blocked.lines);

            let ended = || {
                let mut names = listed(&setup.dir());
                names.retain(|name| name.starts_with("inputs-1-codex-codex-"));
                names
            };
            // With no recorded answer the file alone clears nothing.
            let answer = ended()
                .into_iter()
                .find(|name| read(&setup.dir(), name).contains("result: ok\n"))
                .expect("the older call");
            let usage = read(&setup.dir(), "cli-usage.tsv");
            let aside = read(&setup.dir(), &answer);
            fs::remove_file(setup.dir().join(&answer)).expect("aside");
            setup.step_file("cli-usage.tsv", &usage.replace("\tok\t", "\tfailed\t"));
            let kept = vec!["kept findings-1-codex.md".to_owned()];
            assert_eq!(setup.outcome(&newer).lines, kept);
            assert_eq!(ended().len(), 1);
            setup.step_file(&answer, &aside);
            setup.step_file("cli-usage.tsv", &usage);

            let calls = setup.calls();
            for _ in 0..2 {
                assert_eq!(setup.outcome(&newer).lines, kept);
                let names = ended();
                assert_eq!(names.len(), 3, "recorded once: {names:?}");
                let records: Vec<String> =
                    names.iter().map(|name| read(&setup.dir(), name)).collect();
                let kept = |text: &&String| text.contains("result: kept\ncli: none\n");
                assert_eq!(records.iter().filter(kept).count(), 1, "{records:?}");
                let pr = &setup.prs[0];
                let comments = setup.world.forge.state().changes[pr].comments.clone();
                for name in &names {
                    let marker = rounds::marker("s1", name);
                    let of = |comment: &&Comment| comment.body.starts_with(&marker);
                    assert_eq!(comments.iter().filter(of).count(), 1, "{name}");
                }
            }
            assert_eq!(setup.calls(), calls, "no CLI started");
            assert_eq!(setup.statuses(), ["ok", "failed"], "no usage row");
            let cleared = gate();
            assert_eq!(cleared.code, 0, "{:?}", cleared.lines);
        }
    }

    /// #9840: a check's file that says another CLI checked it is not the
    /// reviewer's own answer: its call keeps the file and records nothing.
    /// Without that line the same file is, and the call is recorded.
    #[test]
    fn a_kept_check_of_a_substitute_is_no_answer_of_the_reviewers() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let mut args = setup.args(&clone, "check", "2");
            args.findings = Some(setup.findings("## 1. blocking: one\n"));
            args.before = Some(format!("{},{}", setup.head("low"), setup.head("up")));
            let file = "findings-2-codex.md";
            assert_eq!(last(&setup.outcome(&args)), format!("wrote {file}"));
            let own = read(&setup.dir(), file);
            let (name, text) = inputs::ended_call(
                &read(&setup.dir(), "inputs-2.md"),
                (2, "codex"),
                ("codex", 2),
                ("2099-01-01T00:00:00Z", "2099-01-01T00:00:01Z"),
                "failed",
            );
            setup.step_file(&name, &text);
            let ended = || {
                let mut names = listed(&setup.dir());
                names.retain(|name| name.starts_with("inputs-2-codex-codex-"));
                names
            };
            let before = ended();
            assert_eq!(before.len(), 2, "{before:?}");
            let calls = setup.calls();

            setup.step_file(
                file,
                &own.replace("settled:", "checked by: cursor\nsettled:"),
            );
            assert_eq!(last(&setup.outcome(&args)), format!("kept {file}"));
            assert_eq!(ended(), before, "a substitute's file");

            setup.step_file(file, &own);
            assert_eq!(last(&setup.outcome(&args)), format!("kept {file}"));
            let mut new = ended();
            new.retain(|name| !before.contains(name));
            assert_eq!(new.len(), 1, "{new:?}");
            assert!(read(&setup.dir(), &new[0]).contains("result: kept\n"));
            assert_eq!(setup.calls(), calls, "no CLI started");
        }
    }

    /// A review has no substitute: an answer whose own text has a `checked by:`
    /// line is still the reviewer's, and its kept call brings it back.
    #[test]
    fn a_kept_review_that_names_a_checker_is_its_reviewers() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        let args = setup.args(&clone, "review", "1");
        setup.answer(&format!(
            "{}\nchecked by: cursor\nresult: none\nfindings: 0",
            setup.heads_line()
        ));
        assert_eq!(last(&setup.outcome(&args)), "wrote findings-1-codex.md");
        let (name, text) = inputs::ended_call(
            &read(&setup.dir(), "inputs-1.md"),
            (1, "codex"),
            ("codex", 2),
            ("2099-01-01T00:00:00Z", "2099-01-01T00:00:01Z"),
            "failed",
        );
        setup.step_file(&name, &text);
        assert_eq!(last(&setup.outcome(&args)), "kept findings-1-codex.md");
        let kept = listed(&setup.dir())
            .into_iter()
            .filter(|name| name.starts_with("inputs-1-codex-codex-"))
            .filter(|name| read(&setup.dir(), name).contains("result: kept\n"));
        assert_eq!(kept.count(), 1);
    }

    /// A check's record holds the panel the step was given, `--add` included,
    /// and each planned part, so a successor after one of three calls asks the
    /// others for theirs and nothing else.
    #[test]
    fn a_successor_asks_each_planned_checker_for_its_own_findings() {
        for kind in GITHUB {
            let setup = setup(kind);
            fs::remove_file(setup.dir().join("log.md")).expect("log");
            setup.log("note", "its review panel: codex cursor fable");
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            for _ in 0..2 {
                let panel = PanelArgs {
                    run: setup.run.dir.clone(),
                    step: "s1".to_owned(),
                    add: vec!["fable".to_owned()],
                };
                assert_eq!(lines(steps::panel(&panel)), ["panel codex cursor fable"]);
            }
            let log = read(&setup.dir(), "log.md");
            assert_eq!(log.matches("its review panel: ").count(), 1, "{log}");
            let post = |role: &str, round: &str| ReviewCliArgs {
                post: Some(pr.clone()),
                ..setup.args(&clone, role, round)
            };
            setup.outcome(&post("review", "1"));
            assert!(
                read(&setup.dir(), "inputs-1.md")
                    .contains("\npanel: codex,cursor,fable\nplan: -\n")
            );
            let heads = setup.heads_line();
            for reviewer in ["cursor", "fable"] {
                setup.step_file(&format!("findings-1-{reviewer}.md"), &format!("{heads}\n"));
            }
            let triage = "## 1. accepted: a\nraised: codex-1\n## 2. accepted: b\nraised: cursor-1\n## 3. accepted: c\nraised: fable-1\n";
            setup.step_file("triage-1.md", triage);
            let list = "## 1. blocking: a\n## 2. blocking: b\n## 3. blocking: c\n";
            let mut check = post("check", "2");
            check.findings = Some(setup.findings(list));
            check.only = Some("1".to_owned());
            assert_eq!(last(&setup.outcome(&check)), "wrote findings-2-codex.md");
            let record = read(&setup.dir(), "inputs-2.md");
            assert!(
                record.contains("\nplan: codex 1;cursor 2;fable 3\n"),
                "{record}"
            );
            for name in ["triage-1.md", "findings-1.md"] {
                setup.own_comment(&pr, name, &read(&setup.dir(), name));
            }

            let successor = setup.successor("run-b");
            setup.fetch_into(&successor);
            let dir = successor.step_dir("s1").expect("dir");
            assert_eq!(read(&dir, "inputs-2.md"), record);
            check.run = Some(successor.dir.clone());
            check.findings = Some(dir.join("findings-1.md"));
            // Codex stands in for the reviewer named.
            for (reviewer, only) in [("cursor", "3"), ("fable", "2,3"), ("opus", "1")] {
                check.for_cli = Some(reviewer.to_owned());
                check.only = Some(only.to_owned());
                let error = setup
                    .outcome_in(&successor, &check, std::future::pending())
                    .expect_err("another's findings");
                assert!(
                    error.contains("gives its findings to codex 1; cursor 2; fable 3"),
                    "{error}"
                );
            }
            for (reviewer, only) in [("cursor", "2"), ("fable", "3")] {
                check.for_cli = Some(reviewer.to_owned());
                check.only = Some(only.to_owned());
                let outcome = setup
                    .outcome_in(&successor, &check, std::future::pending())
                    .expect("its own");
                let wrote = format!("wrote findings-2-{reviewer}.md");
                assert_eq!(last(&outcome), wrote, "{:?}", outcome.lines);
            }
        }
    }

    /// A successor that fetches a review, with no log of the panel, plans its
    /// first check in the panel's order the review's record holds.
    #[test]
    fn a_successor_plans_a_check_in_the_first_reviews_order() {
        for kind in GITHUB {
            let setup = setup(kind);
            setup.log("note", "its review panel: codex cursor opus");
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            let panel = PanelArgs {
                run: setup.run.dir.clone(),
                step: "s1".to_owned(),
                add: vec!["fable".to_owned()],
            };
            assert_eq!(
                lines(steps::panel(&panel)),
                ["panel codex cursor opus fable"]
            );
            // It binds the round; Opus and Fable alone answer it.
            setup
                .call(&setup.args(&clone, "review", "1"))
                .expect("review");
            let heads = setup.heads_line();
            for (name, text) in [
                ("findings-1-opus.md", format!("{heads}\nresult: none\n")),
                ("findings-1-fable.md", format!("{heads}\nresult: none\n")),
                (
                    "triage-1.md",
                    "## 1. accepted: a\nraised: codex-1\n".to_owned(),
                ),
                ("findings-1.md", format!("{heads}\n## 1. blocking: a\n")),
            ] {
                setup.own_comment(&pr, name, &text);
            }
            let successor = setup.successor("run-b");
            setup.fetch_into(&successor);
            let dir = successor.step_dir("s1").expect("dir");
            assert!(!dir.join("log.md").exists());
            let mut check = setup.args(&clone, "check", "2");
            check.run = Some(successor.dir.clone());
            check.findings = Some(dir.join("findings-1.md"));
            for (reviewer, fits) in [("fable", false), ("opus", true)] {
                check.for_cli = Some(reviewer.to_owned());
                let ended = setup.outcome_in(&successor, &check, std::future::pending());
                assert_eq!(ended.is_ok(), fits, "{reviewer}: {:?}", ended.err());
            }
            let record = read(&dir, "inputs-2.md");
            assert!(
                record.contains("\npanel: codex,cursor,opus,fable\nplan: opus 1\n"),
                "{record}"
            );
        }
    }

    /// A call is held to its round's PRs before anything is posted, and a PR
    /// nothing shows to be the step's gets no post of a round without a record.
    #[test]
    fn a_retry_posts_nothing_on_another_pr() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            let other = setup.prs[0].replace('1', "9");
            setup
                .world
                .forge
                .add_change(&other, "other", &"9".repeat(40));
            let args = setup.args(&clone, "review", "1");
            setup.outcome(&args);
            setup.clear_comments(&setup.prs[0]);
            for round in ["1", "2"] {
                setup.step_file(&format!("findings-{round}-codex.md"), &setup.heads_line());
                for prs in [
                    other.clone(),
                    format!("{other},{}", setup.prs[1]),
                    format!("{},{}", setup.prs[1], setup.prs[0]),
                ] {
                    for post in [None, prs.split(',').next().map(str::to_owned)] {
                        let known = round == "2" && (post.is_none() || !prs.contains(&other));
                        if known {
                            continue;
                        }
                        let retry = ReviewCliArgs {
                            round: Some(round.to_owned()),
                            prs: Some(prs.clone()),
                            post,
                            ..args.clone()
                        };
                        let pins = super::super::spied_clis::known_pins();
                        let why = setup
                            .outcome_with(&retry, &pins)
                            .map(|had| had.lines)
                            .expect_err("refused");
                        let wanted = ["round 1 read ", "is not shown to be step s1's"];
                        assert!(why.contains(wanted[usize::from(round == "2")]), "{why}");
                    }
                }
            }
            let state = setup.world.forge.state();
            assert_eq!(state.changes[&other].comments.len(), 0);
            assert_eq!(state.changes[&setup.prs[1]].comments.len(), 0);
        }
    }

    /// The landing rebased the lower PR of the stack and ended red before its
    /// merge: the one check after agreement goes on, from the heads agreed.
    #[test]
    fn a_check_after_a_red_takes_a_rebased_lower_pr() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            setup
                .call(&setup.args(&clone, "review", "1"))
                .expect("review");
            let agreed = setup.heads_line();
            setup.step_file(
                "findings-2.md",
                &format!("{agreed}\n## 1. blocking: the job t failed\nfailed t\n"),
            );
            setup.step_file("after-3.md", "after: 2\n");
            let (project, from) = (names(kind).app, setup.head("main"));
            let onto = commit(&setup.source, &["later.txt"]);
            setup
                .world
                .forge
                .state()
                .merge_bases
                .insert(format!("{project}:{from}:{onto}"), from);
            git(
                setup.source.root(),
                &["push", "--quiet", &setup.bare, "main"],
            );
            git(setup.source.root(), &["checkout", "--quiet", "low"]);
            // As a rebase leaves it: its one commit again, on the new main.
            git(setup.source.root(), &["reset", "-q", "--hard", "main"]);
            commit(&setup.source, &["low.txt"]);
            commit(&setup.source, &["repair.txt"]);
            git(setup.source.root(), &["checkout", "--quiet", "main"]);
            setup.push(0, "low");
            for (index, base, branch) in [(0, "main", "low"), (1, "low", "up")] {
                let at = merge_base(&setup.source, base, branch);
                setup.change(index, |change| change.merge_base = Some(at));
                setup.serve(base, &setup.head(base));
            }
            assert_ne!(merge_base(&setup.source, "low", "up"), setup.head("low"));
            git(&clone, &["fetch", "--quiet", "origin"]);
            let mut check = setup.args(&clone, "check", "3");
            check.findings = Some(setup.dir().join("findings-2.md"));
            setup.call(&check).expect("the check after agreement");
            let fix = read(&stage(&clone, "review-check-3-codex-1"), "fix-1.patch");
            assert!(fix.contains("repair.txt"), "{fix}");
            let record = read(&setup.dir(), "inputs-3.md");
            let before = agreed.replace("heads", "before");
            assert!(record.contains("role: after\nsource: 2\n"), "{record}");
            assert!(record.contains(&before), "{record}");
        }
    }

    /// The lower PR of `setup` merged the target, and somebody resolved the
    /// conflict by hand: the PR's version of the file, the target's dropped.
    /// The head before the merge, and the target merged.
    fn resolved_by_hand(setup: &Setup) -> (String, String) {
        let source = &setup.source;
        let before = setup.head("low");
        source.write("low.txt", b"theirs\n").expect("write");
        source.write("later.txt", b"unrelated\n").expect("write");
        git(source.root(), &["add", "-A"]);
        git(source.root(), &["commit", "--quiet", "-m", "target"]);
        git(source.root(), &["push", "--quiet", &setup.bare, "main"]);
        let target = setup.head("main");
        git(source.root(), &["checkout", "--quiet", "low"]);
        let merge = ["merge", "--no-ff", "--no-edit", "main"];
        let clean = recorded_merge("review_cli", source.root(), &merge);
        assert!(!clean, "a conflict");
        source.write("low.txt", b"low.txt\n").expect("write");
        git(source.root(), &["add", "low.txt"]);
        git(source.root(), &["commit", "--quiet", "--no-edit"]);
        git(source.root(), &["checkout", "--quiet", "main"]);
        setup.push(0, "low");
        setup.change(0, |change| change.merge_base = Some(target.clone()));
        setup.serve("main", &target);
        setup.serve("low", &setup.head("low"));
        (before, target)
    }

    /// The check in `dir` is given the resolution [`resolved_by_hand`] made.
    fn assert_shows_the_resolution(setup: &Setup, dir: &Path, before: &str, target: &str) {
        let fix = read(dir, "fix-1.patch");
        assert!(
            fix.contains("later.txt") && !fix.contains("low.txt"),
            "{fix}"
        );
        let resolved = read(dir, "resolution-1.patch");
        let head = setup.head("low");
        let first = format!("merge {head} of {target} into {before}\n");
        assert!(resolved.starts_with(&first), "{resolved}");
        assert!(
            resolved.contains("-theirs") && !resolved.contains("later.txt"),
            "{resolved}"
        );
        assert!(!dir.join("resolution-2.patch").exists());
    }

    /// #9910: a check shows what a merge of the target resolved by hand made
    /// of it, a side it dropped included, and none of the target's own change.
    #[test]
    fn a_check_stages_what_a_resolution_by_hand_changed() {
        for kind in GITHUB {
            let setup = setup(kind);
            let agreed = setup.heads_line();
            let (before, target) = resolved_by_hand(&setup);
            setup.step_file("findings-1-codex.md", &format!("{agreed}\nresult: none\n"));
            let clone = setup.clone();
            let mut check = setup.args(&clone, "check", "2");
            check.findings = Some(findings_at(
                &setup.run,
                &agreed,
                "## 1. blocking: a conflict with main\n",
            ));
            check.before = Some(format!("{before},{}", setup.head("up")));
            setup.call(&check).expect("check");
            let dir = stage(&clone, "review-check-2-codex-1");
            assert_shows_the_resolution(&setup, &dir, &before, &target);
        }
    }

    /// #9971: a conflict's findings hold the PRs' heads as `merge-target`
    /// found them. A resolution by hand that nobody read and that came in
    /// under them is in what the round's check is given.
    #[test]
    fn a_check_after_a_conflict_stages_an_earlier_resolution_nobody_read() {
        for kind in GITHUB {
            let setup = setup(kind);
            let read_at = setup.heads_line();
            let (before, target) = resolved_by_hand(&setup);
            setup.step_file("findings-1-codex.md", &format!("{read_at}\nresult: none\n"));
            // The conflict round starts at the heads of now, past that merge.
            let now = setup.heads_line();
            assert_ne!(now, read_at);
            setup.step_file(
                "findings-2.md",
                &format!("{now}\n## 1. blocking: a conflict with main\n"),
            );
            setup.step_file("after-3.md", "after: 2\n");
            let clone = setup.clone();
            let mut check = setup.args(&clone, "check", "3");
            check.findings = Some(setup.dir().join("findings-2.md"));
            setup.call(&check).expect("check");
            let dir = stage(&clone, "review-check-3-codex-1");
            assert_shows_the_resolution(&setup, &dir, &before, &target);
        }
    }

    /// #9971: GitLab's rebase of a landing leaves the head last read in no
    /// clone. The check of the red that follows starts at its findings' heads.
    /// Where somebody resolved a merge by hand since, nobody read that one, and
    /// the check starts before it.
    #[test]
    fn a_check_after_a_rebase_starts_at_its_findings_heads() {
        for (kind, by_hand) in GITHUB
            .into_iter()
            .flat_map(|kind| [(kind, false), (kind, true)])
        {
            let setup = setup(kind);
            let merged = by_hand.then(|| resolved_by_hand(&setup));
            let now = setup.heads_line();
            let rebased = now.replace(&setup.head("low"), &"d".repeat(40));
            assert_ne!(now, rebased);
            setup.step_file("findings-1-codex.md", &format!("{rebased}\nresult: none\n"));
            setup.step_file(
                "findings-2.md",
                &format!("{now}\n## 1. blocking: the job t failed\n"),
            );
            setup.step_file("after-3.md", "after: 2\n");
            let clone = setup.clone();
            let mut check = setup.args(&clone, "check", "3");
            check.findings = Some(setup.dir().join("findings-2.md"));
            setup.call(&check).expect("check");
            let dir = stage(&clone, "review-check-3-codex-1");
            if let Some((before, target)) = merged {
                assert_shows_the_resolution(&setup, &dir, &before, &target);
            } else {
                assert_eq!(read(&dir, "fix-1.patch"), "");
            }
        }
    }

    /// A merge that git makes with no conflict and somebody edited before the
    /// commit: the check gets the edit, and neither parent's whole difference.
    #[test]
    fn a_check_stages_an_edited_clean_merge_without_its_parents_changes() {
        for kind in GITHUB {
            let setup = setup(kind);
            let source = &setup.source;
            let agreed = setup.heads_line();
            source.write("later.txt", b"unrelated\n").expect("write");
            git(source.root(), &["add", "-A"]);
            git(source.root(), &["commit", "--quiet", "-m", "target"]);
            git(source.root(), &["push", "--quiet", &setup.bare, "main"]);
            let target = setup.head("main");
            git(source.root(), &["checkout", "--quiet", "low"]);
            git(
                source.root(),
                &["merge", "--quiet", "--no-ff", "--no-edit", "main"],
            );
            source.write("low.txt", b"edited\n").expect("write");
            git(
                source.root(),
                &["commit", "--quiet", "-a", "--amend", "--no-edit"],
            );
            git(source.root(), &["checkout", "--quiet", "main"]);
            setup.push(0, "low");
            setup.change(0, |change| change.merge_base = Some(target.clone()));
            setup.serve("main", &target);
            setup.serve("low", &setup.head("low"));
            setup.step_file("findings-1-codex.md", &format!("{agreed}\nresult: none\n"));
            let clone = setup.clone();
            let mut check = setup.args(&clone, "check", "2");
            check.findings = Some(findings_at(
                &setup.run,
                &agreed,
                "## 1. blocking: a conflict with main\n",
            ));
            setup.call(&check).expect("check");
            let dir = stage(&clone, "review-check-2-codex-1");
            let resolved = read(&dir, "resolution-1.patch");
            assert!(resolved.contains("+edited"), "{resolved}");
            assert!(
                !resolved.contains("conflict in") && !resolved.contains("later.txt"),
                "{resolved}"
            );
        }
    }

    /// #9910: git's own tree keeps the modified side of a modify/delete
    /// conflict, so a resolution that keeps it too differs from that in
    /// nothing, and the check still shows the deletion it rejected.
    #[test]
    fn a_check_stages_a_resolution_that_keeps_the_tree_git_left() {
        for kind in GITHUB {
            let setup = setup(kind);
            let source = &setup.source;
            // `low` changes a file of the base, and the target deletes it.
            git(source.root(), &["checkout", "--quiet", "main"]);
            source.write("[k]ept.txt", b"one\n").expect("write");
            git(source.root(), &["add", "-A"]);
            git(source.root(), &["commit", "--quiet", "-m", "base"]);
            git(source.root(), &["checkout", "--quiet", "low"]);
            git(source.root(), &["merge", "--quiet", "--no-edit", "main"]);
            source.write("[k]ept.txt", b"two\n").expect("write");
            git(source.root(), &["commit", "--quiet", "-am", "change"]);
            let before = setup.head("low");
            git(source.root(), &["checkout", "--quiet", "main"]);
            fs::remove_file(source.root().join("[k]ept.txt")).expect("deleted");
            // Its name as a pattern matches a file that is in no conflict.
            source.write("kept.txt", b"unrelated\n").expect("write");
            git(source.root(), &["add", "-A"]);
            git(source.root(), &["commit", "--quiet", "-m", "delete"]);
            git(source.root(), &["push", "--quiet", &setup.bare, "main"]);
            let target = setup.head("main");
            git(source.root(), &["checkout", "--quiet", "low"]);
            let merge = ["merge", "--no-edit", "main"];
            let clean = recorded_merge("review_cli", source.root(), &merge);
            assert!(!clean, "a conflict");
            git(source.root(), &["add", "[k]ept.txt"]);
            git(source.root(), &["commit", "--quiet", "--no-edit"]);
            let head = setup.head("low");
            git(source.root(), &["checkout", "--quiet", "main"]);
            setup.push(0, "low");
            setup.change(0, |change| change.merge_base = Some(target.clone()));
            setup.serve("main", &target);
            setup.serve("low", &head);
            let agreed = format!("heads: {before},{}", setup.head("up"));
            setup.step_file("findings-1-codex.md", &format!("{agreed}\nresult: none\n"));
            let clone = setup.clone();
            let mut check = setup.args(&clone, "check", "2");
            let finding = "## 1. blocking: a conflict with main\n";
            check.findings = Some(findings_at(&setup.run, &agreed, finding));
            check.before = Some(format!("{before},{}", setup.head("up")));
            setup.call(&check).expect("check");
            let dir = stage(&clone, "review-check-2-codex-1");
            let resolved = read(&dir, "resolution-1.patch");
            let start = format!(
                "merge {head} of {target} into {before}\nconflict in [k]ept.txt: from {before} to {head}\nconflict in [k]ept.txt: from {target} to {head}\ndiff --git a/[k]ept.txt b/[k]ept.txt\nnew file"
            );
            assert!(resolved.starts_with(&start), "{resolved}");
            assert!(resolved.ends_with("+two\n"), "{resolved}");
        }
    }

    // Reviewer sessions in a step (#9181).

    /// Another Codex thread: a second run's session of the same reviewer.
    const OTHER: &str = "0199a213-81c0-7800-8aa1-bbab2a035a99";
    const OPUS: &str = "4f1c2a3b-5d6e-4f70-8a9b-0c1d2e3f4a5b";
    const OPUS_NEW: &str = "5f1c2a3b-5d6e-4f70-8a9b-0c1d2e3f4a5b";

    impl Setup {
        /// The thread the fake Codex reports from now on.
        fn thread(&self, id: &str) {
            fs::write(self.record.with_extension("thread"), id).expect("thread");
        }

        /// The fake Codex's last command line.
        fn last_codex_call(&self) -> String {
            fs::read_to_string(self.record.with_extension("args"))
                .expect("args")
                .lines()
                .last()
                .expect("a call")
                .to_owned()
        }

        /// A fake Claude that records its arguments, then ends as `then` says.
        fn claude<F: Future<Output = Reply> + Send + 'static>(
            &self,
            then: impl Fn() -> F + Send + Sync + 'static,
        ) {
            let calls = self.record.with_extension("claude-args");
            self.programs.answer("claude", move |called| {
                let text = fs::read_to_string(&calls).unwrap_or_default();
                let call = called.arguments.join(" ");
                fs::write(&calls, format!("{text}{call}\n")).expect("claude args");
                then()
            });
        }

        /// A fake Claude whose every call ends with `reply`.
        fn claude_says(&self, reply: Reply) {
            self.claude(move || std::future::ready(reply.clone()));
        }

        /// A fake Claude answering `text` between the markers in `session`.
        fn fake_claude(&self, session: &str, text: &str) {
            let result = json!({"type": "result", "subtype": "success", "is_error": false,
                "result": format!("<<<IMPLEMENT-EPIC-ANSWER\n{text}\nIMPLEMENT-EPIC-ANSWER>>>"),
                "session_id": session, "usage": {"input_tokens": 5, "output_tokens": 2}});
            self.claude_says(Reply::says(result.to_string()));
        }

        /// The fake Claude's last command line.
        fn last_claude_call(&self) -> String {
            fs::read_to_string(self.record.with_extension("claude-args"))
                .expect("claude args")
                .lines()
                .last()
                .expect("a call")
                .to_owned()
        }

        /// How many comments on `pr` are of `file`.
        fn on_pr(&self, pr: &str, file: &str) -> usize {
            let marker = rounds::marker("s1", file);
            self.bodies(pr)
                .iter()
                .filter(|body| body.lines().next() == Some(marker.as_str()))
                .count()
        }

        /// Forget every post of the step, as if none was made.
        fn forget_posts(&self) {
            let _ = fs::remove_dir_all(self.dir().join("posting"));
        }

        /// Let `passes` more posts through, and have the forge refuse each
        /// later one until `denied` is cleared.
        fn refuse_posts_after(&self, passes: u32) {
            let forge = std::sync::Arc::clone(&self.world.forge);
            let mut next: Box<dyn FnOnce(&FakeRunForge) + Send> = Box::new(|forge| {
                forge.state().denied.insert("post_comment".to_owned());
            });
            for _ in 0..=passes {
                let after = std::sync::Arc::clone(&forge);
                let then = next;
                next = Box::new(move |forge| {
                    let hook = CallHook(Box::new(move || then(&after)));
                    forge.state().before.insert("post_comment".to_owned(), hook);
                });
            }
            next(&forge);
        }

        /// Remove every comment of `pr` but the round's record's, as if none
        /// of them was ever posted.
        fn clear_comments(&self, pr: &str) {
            self.forget_posts();
            self.world
                .forge
                .state()
                .changes
                .get_mut(pr)
                .expect("pr")
                .comments
                .retain(of_record);
        }

        /// Just before the next post on the forge, another run's comment
        /// of `file` holding `text` lands on `pr`.
        fn post_first(&self, pr: &str, file: &str, text: &str) {
            let forge = std::sync::Arc::clone(&self.world.forge);
            let (pr, file, text) = (pr.to_owned(), file.to_owned(), text.to_owned());
            self.world.forge.state().before.insert(
                "post_comment".to_owned(),
                CallHook(Box::new(move || own_comment_on(&forge, &pr, &file, &text))),
            );
        }

        /// Take the comments of `file` off `pr`, and give them.
        fn drop_comment(&self, pr: &str, file: &str) -> Vec<Comment> {
            let marker = rounds::marker("s1", file);
            let mut state = self.world.forge.state();
            let comments = &mut state.changes.get_mut(pr).expect("pr").comments;
            let (dropped, kept) = std::mem::take(comments)
                .into_iter()
                .partition(|comment| comment.body.starts_with(&marker));
            *comments = kept;
            drop(state);
            dropped
        }

        /// Run `then` just before the post of `file` on the forge.
        fn before_post_of(&self, file: &str, then: impl FnOnce() + Send + 'static) {
            let forge = std::sync::Arc::clone(&self.world.forge);
            let record = self.dir().join("posting").join(file).join("record.json");
            before_post_when(&forge, record, Box::new(then));
        }

        /// The forge refuses the first post of the call's session.
        fn refuse_session_post(&self) {
            let forge = std::sync::Arc::clone(&self.world.forge);
            self.before_post_of("session-codex.md", move || {
                forge.state().denied.insert("post_comment".to_owned());
            });
        }

        /// Make the call `args`, whose record of its end lands on the PR with
        /// no answer and unread: that file, whose post is unknown.
        fn ended_call_posted_unknown(&self, args: &ReviewCliArgs) -> String {
            let posts = self.dir().join("posting");
            unread_post_of_an_end(&self.world.forge, posts.clone());
            assert_eq!(last(&self.outcome(args)), "wrote findings-1-codex.md");
            ended_call_in(&posts).expect("the call's end")
        }

        /// The next post on the forge goes through, and every read of
        /// comments after it fails.
        fn fail_reads_after_post(&self) {
            let forge = std::sync::Arc::clone(&self.world.forge);
            self.world.forge.state().before.insert(
                "post_comment".to_owned(),
                CallHook(Box::new(move || {
                    forge.state().failing.insert("comments".to_owned());
                })),
            );
        }
    }

    /// #9181 acceptance 2 with Opus: a resume answered "No conversation
    /// found" marks the session lost, exit 2, and attempt 2 starts
    /// `session-opus-1.md` and says what it replaces; a 429 keeps the
    /// session, and attempt 2 resumes it.
    #[test]
    fn an_opus_session_lost_is_replaced_and_a_rate_limit_keeps_it() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let review = format!(
                "{}\nresult: none\nblocking: 0   not blocking: 0",
                setup.heads_line()
            );
            setup.fake_claude(OPUS, &review);
            let mut args = ReviewCliArgs {
                cli: Some("opus".to_owned()),
                ..setup.args(&clone, "review", "1")
            };
            let outcome = setup.outcome(&args);
            assert_eq!(
                last(&outcome),
                "wrote findings-1-opus.md",
                "{:?}",
                outcome.lines
            );
            assert_eq!(read(&setup.dir(), "session-opus.md"), format!("{OPUS}\n"));

            setup.failing(
                "claude",
                &format!("No conversation found with session ID: {OPUS}"),
            );
            args.round = Some("2".to_owned());
            let outcome = setup.outcome(&args);
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            assert!(
                last(&outcome).contains("session-lost (opus)"),
                "{:?}",
                outcome.lines
            );
            assert!(
                setup
                    .last_claude_call()
                    .ends_with(&format!("--resume {OPUS}"))
            );
            assert_eq!(
                read(&setup.dir(), ".session-opus.lost"),
                format!("{OPUS}\n")
            );

            setup.fake_claude(OPUS_NEW, &review);
            args.attempt = Some("2".to_owned());
            let outcome = setup.outcome(&args);
            assert_eq!(
                last(&outcome),
                "wrote findings-2-opus.md",
                "{:?}",
                outcome.lines
            );
            assert!(
                outcome.lines.contains(&format!(
                    "session session-opus-1.md {OPUS_NEW} replaces {OPUS}"
                )),
                "{:?}",
                outcome.lines
            );
            assert!(!setup.last_claude_call().contains("--resume"), "a new one");
            assert_eq!(
                read(&setup.dir(), "session-opus-1.md"),
                format!("{OPUS_NEW}\n")
            );
            assert!(!setup.dir().join(".session-opus.lost").exists());

            setup.failing("claude", "API Error: 429 Too Many Requests");
            args.round = Some("3".to_owned());
            args.attempt = Some("1".to_owned());
            let outcome = setup.outcome(&args);
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            assert!(
                last(&outcome).contains("rate-limited (opus)"),
                "{:?}",
                outcome.lines
            );
            assert!(!setup.dir().join(".session-opus.lost").exists());
            setup.fake_claude(OPUS_NEW, &review);
            args.attempt = Some("2".to_owned());
            let outcome = setup.outcome(&args);
            assert_eq!(
                last(&outcome),
                "wrote findings-3-opus.md",
                "{:?}",
                outcome.lines
            );
            assert!(
                setup
                    .last_claude_call()
                    .ends_with(&format!("--resume {OPUS_NEW}"))
            );
            assert!(!setup.dir().join("session-opus-2.md").exists());
        }
    }

    /// #9400: a first Cursor call whose ask fails in the chat it just made
    /// is a failed call with its exit status, and marks nothing lost. #9783:
    /// a resumed chat is lost only when Cursor's own error says it is not
    /// there, never by a silent failure, another error or an answer's text.
    #[test]
    fn a_silent_cursor_failure_keeps_the_chat_and_a_named_one_replaces_it() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            setup.cursor_says(Reply {
                code: Some(1),
                ..Reply::default()
            });
            let mut args = ReviewCliArgs {
                cli: Some("cursor".to_owned()),
                ..setup.args(&clone, "review", "1")
            };
            let outcome = setup.outcome(&args);
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            assert_eq!(last(&outcome), "failed exit 1", "{:?}", outcome.lines);
            assert!(!setup.dir().join(".session-cursor.lost").exists());
            assert!(!setup.dir().join("session-cursor.md").exists());

            setup.fake_cursor(&format!(
                "{}\nresult: none\nblocking: 0   not blocking: 0",
                setup.heads_line()
            ));
            args.attempt = Some("2".to_owned());
            let outcome = setup.outcome(&args);
            assert_eq!(
                last(&outcome),
                "wrote findings-1-cursor.md",
                "{:?}",
                outcome.lines
            );
            assert_eq!(read(&setup.dir(), "session-cursor.md"), format!("{CHAT}\n"));

            // A silent failure and an answer say nothing of the chat; larch-core's
            // tests of the call's end hold the other texts.
            args.round = Some("2".to_owned());
            for (at, why) in [
                Reply::exits(1, ""),
                Reply {
                    code: Some(1),
                    ..Reply::says("{\"type\":\"result\",\"result\":\"chat not found\"}\n")
                },
            ]
            .into_iter()
            .enumerate()
            {
                setup
                    .programs
                    .answer("cursor", move |_| std::future::ready(why.clone()));
                args.attempt = Some(["1", "2"][at % 2].to_owned());
                let outcome = setup.outcome(&args);
                assert!(last(&outcome).starts_with("failed exit 1"));
                assert!(!setup.dir().join(".session-cursor.lost").exists());
            }
            setup.failing("cursor", "chat not found");
            args.attempt = Some("1".to_owned());
            let outcome = setup.outcome(&args);
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            assert!(
                last(&outcome).contains(&format!(
                    "session-lost (cursor): session-cursor.md {CHAT} is lost"
                )),
                "{:?}",
                outcome.lines
            );
            assert_eq!(
                read(&setup.dir(), ".session-cursor.lost"),
                format!("{CHAT}\n")
            );
        }
    }

    /// #9181 acceptance 3: of two first calls ending together in two
    /// clones, one session is kept; the other call keeps the winner's
    /// answer, or fails on its session with nothing written.
    #[test]
    fn of_two_first_calls_one_session_is_kept() {
        for kind in GITHUB {
            let setup = setup(kind);
            let (one, two) = (setup.clone(), setup.clone());
            let pr = setup.prs[0].clone();
            let dir = setup.dir();
            let winner = setup.world.scratch().join("winner");
            fs::create_dir(&winner).expect("winner");
            let names = [
                "session-codex.md",
                ".findings-1-codex.md.writer",
                "findings-1-codex.md",
            ];
            for linked in [3, 1] {
                // The winner's call ran in clone one; its files are linked
                // back while the other's CLI runs in clone two.
                setup.thread(OTHER);
                let outcome = setup.outcome(&setup.args(&one, "review", "1"));
                assert_eq!(last(&outcome), "wrote findings-1-codex.md");
                for name in names {
                    fs::rename(dir.join(name), winner.join(name)).expect("aside");
                }
                let copies: Vec<_> = names[..linked]
                    .iter()
                    .map(|name| (winner.join(name), dir.join(name)))
                    .collect();
                setup.meanwhile(move || {
                    for (from, to) in &copies {
                        fs::copy(from, to).expect("the winner's");
                    }
                });
                fs::remove_file(setup.record.with_extension("thread")).expect("own thread");
                let mut other = setup.args(&two, "review", "1");
                other.post = Some(pr.clone());
                let outcome = setup.outcome(&other);
                assert_eq!(read(&dir, "session-codex.md"), format!("{OTHER}\n"));
                if linked == 3 {
                    assert_eq!(
                        (outcome.code, last(&outcome)),
                        (0, "kept findings-1-codex.md"),
                        "{:?}",
                        outcome.lines
                    );
                    // The losing call's Codex total names its thread too.
                    let posted = setup.round_bodies(&pr);
                    assert!(posted[0].contains(OTHER));
                    assert!(posted.iter().all(|body| !body.contains(THREAD)));
                } else {
                    assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
                    assert!(
                        last(&outcome).contains("holds another call's session"),
                        "{:?}",
                        outcome.lines
                    );
                    assert!(!dir.join("findings-1-codex.md").exists());
                    assert!(!dir.join(".findings-1-codex.md.writer").exists());
                    assert!(
                        setup.round_bodies(&pr).is_empty(),
                        "nothing posted but the Codex total"
                    );
                }
                setup.unhook();
                for name in names {
                    let _ = fs::remove_file(dir.join(name));
                }
                setup.clear_comments(&pr);
            }
        }
    }

    /// #9181 acceptance 4: a first call killed after linking its session
    /// is resumed by its retry, which posts the session before the answer;
    /// killed after linking the answer too, the retry keeps the answer and
    /// posts the session first.
    #[test]
    fn a_killed_first_calls_retry_posts_its_session_first() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            setup.step_file("session-codex.md", &format!("{THREAD}\n"));
            let mut args = setup.args(&clone, "review", "1");
            args.post = Some(pr.clone());
            args.attempt = Some("2".to_owned());
            let outcome = setup.outcome(&args);
            assert_eq!(
                outcome.lines[..2],
                ["posted session-codex.md", "same session-codex.md"]
            );
            assert_eq!(last(&outcome), "wrote findings-1-codex.md");
            assert!(
                setup
                    .last_codex_call()
                    .starts_with(&format!("exec resume {THREAD} "))
            );
            let bodies = setup.round_bodies(&pr);
            assert_eq!(bodies.len(), 2);
            assert!(
                bodies[0].contains("session-codex.md") && bodies[1].contains("findings-1-codex.md")
            );

            setup.clear_comments(&pr);
            fs::remove_file(setup.record.with_extension("started")).expect("started");
            let outcome = setup.outcome(&args);
            assert_eq!(
                outcome.lines,
                [
                    "posted session-codex.md",
                    "same session-codex.md",
                    "posted session-codex.md there already",
                    "same session-codex.md",
                    "posted findings-1-codex.md",
                    "same findings-1-codex.md",
                    "kept findings-1-codex.md"
                ]
            );
            assert!(!setup.started(), "no CLI called");
            let bodies = setup.bodies(&pr);
            assert!(
                bodies[0].contains("session-codex.md") && bodies[1].contains("findings-1-codex.md")
            );
        }
    }

    /// #9181 acceptance 5: the PR's session wins. One the PR names is
    /// adopted and resumed, also when another run's lands between the read
    /// and the post.
    #[test]
    fn the_prs_session_is_adopted_and_resumed() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            let dir = setup.dir();
            setup.step_file("session-codex.md", &format!("{THREAD}\n"));
            setup.own_comment(&pr, "session-codex.md", &format!("{OTHER}\n"));
            setup.thread(OTHER);
            let mut args = setup.args(&clone, "review", "1");
            args.post = Some(pr.clone());
            let outcome = setup.outcome(&args);
            assert_eq!(outcome.lines[0], "adopted session-codex.md");
            assert_eq!(last(&outcome), "wrote findings-1-codex.md");
            assert!(
                setup
                    .last_codex_call()
                    .starts_with(&format!("exec resume {OTHER} "))
            );
            assert_eq!(read(&dir, "session-codex.md"), format!("{OTHER}\n"));
            assert_eq!(setup.on_pr(&pr, "findings-1-codex.md"), 1);

            // Another run's session lands between the read and the post.
            setup.clear_comments(&pr);
            setup.step_file("session-codex.md", &format!("{THREAD}\n"));
            setup.post_first(&pr, "session-codex.md", &format!("{OTHER}\n"));
            args.round = Some("2".to_owned());
            let outcome = setup.outcome(&args);
            assert_eq!(
                outcome.lines[..2],
                ["posted session-codex.md", "adopted session-codex.md"],
                "{:?}",
                outcome.lines
            );
            assert_eq!(last(&outcome), "wrote findings-2-codex.md");
            assert!(
                setup
                    .last_codex_call()
                    .starts_with(&format!("exec resume {OTHER} "))
            );
        }
    }

    /// #9181 acceptance 6: an answer written in another session than the
    /// PR's, recorded or not, is set aside and on no comment, and the
    /// PR's session answers.
    #[test]
    fn another_sessions_answer_is_set_aside() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            let dir = setup.dir();
            setup.thread(OTHER);
            let mut args = setup.args(&clone, "review", "1");
            args.post = Some(pr.clone());
            // A retry's kept answer, written in THREAD, recorded or not.
            let cases: &[bool] = match kind {
                ForgeKind::GitHub => &[true, false],
                ForgeKind::GitLab => &[true],
            };
            for recorded in cases.iter().copied() {
                setup.clear_comments(&pr);
                setup.own_comment(&pr, "session-codex.md", &format!("{OTHER}\n"));
                setup.step_file("session-codex.md", &format!("{THREAD}\n"));
                setup.step_file("findings-3-codex.md", UNREAD);
                if recorded {
                    setup.step_file(".findings-3-codex.md.writer", &format!("codex {THREAD}\n"));
                } else {
                    let _ = fs::remove_file(dir.join(".findings-3-codex.md.writer"));
                }
                let set_aside = format!(".findings-3-codex.md.set-aside-{THREAD}");
                let _ = fs::remove_file(dir.join(&set_aside));
                args.round = Some("3".to_owned());
                args.attempt = Some("2".to_owned());
                let outcome = setup.outcome(&args);
                assert_eq!(
                    outcome.lines[..4],
                    [
                        "adopted session-codex.md".to_owned(),
                        "posted session-codex.md there already".to_owned(),
                        "same session-codex.md".to_owned(),
                        format!(
                            "set aside findings-3-codex.md as {set_aside}: session {THREAD} wrote it, the PR's is {OTHER}"
                        )
                    ],
                    "{:?}",
                    outcome.lines
                );
                assert_eq!(last(&outcome), "wrote findings-3-codex.md");
                assert_eq!(read(&dir, &set_aside), UNREAD);
                assert!(
                    setup
                        .bodies(&pr)
                        .iter()
                        .all(|body| !body.contains("heads: 0123"))
                );
                assert_eq!(setup.on_pr(&pr, "findings-3-codex.md"), 1);
                assert_eq!(
                    read(&dir, ".findings-3-codex.md.writer"),
                    format!("codex {OTHER}\n")
                );
            }
        }
    }

    /// #9181 acceptance 6: a first call whose read-back finds another run's
    /// session sets its own answer aside and fails for its retry.
    #[test]
    fn a_first_answer_beside_another_runs_session_is_set_aside_on_github() {
        first_answer_set_aside(ForgeKind::GitHub);
    }

    #[test]
    fn a_first_answer_beside_another_runs_session_is_set_aside_on_gitlab() {
        first_answer_set_aside(ForgeKind::GitLab);
    }

    fn first_answer_set_aside(kind: ForgeKind) {
        let setup = setup(kind);
        let clone = setup.clone();
        let pr = setup.prs[0].clone();
        let mut args = setup.args(&clone, "review", "1");
        args.post = Some(pr.clone());
        // A first call whose read-back finds another run's session:
        // its answer set aside, exit 2; the retry answers in that one.
        setup.post_first(&pr, "session-codex.md", &format!("{OTHER}\n"));
        args.round = Some("4".to_owned());
        args.attempt = Some("1".to_owned());
        let outcome = setup.outcome(&args);
        assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
        assert_eq!(
            last(&outcome),
            format!(
                "failed set aside findings-4-codex.md as .findings-4-codex.md.set-aside-{THREAD}: session {THREAD} wrote it, the PR's is {OTHER}"
            )
        );
        assert_eq!(setup.on_pr(&pr, "findings-4-codex.md"), 0);
        setup.thread(OTHER);
        args.attempt = Some("2".to_owned());
        let outcome = setup.outcome(&args);
        assert_eq!(last(&outcome), "wrote findings-4-codex.md");
        assert!(
            setup
                .last_codex_call()
                .starts_with(&format!("exec resume {OTHER} "))
        );
        assert_eq!(setup.on_pr(&pr, "findings-4-codex.md"), 1);
    }

    /// #9181 acceptance 7: with the PR's comments unreadable, a resumed
    /// call calls no CLI and records no row, exit 2, and a kept answer is
    /// not posted: the call ends `unconfirmed`, exit 5 (#9525).
    #[test]
    fn unreadable_comments_resume_nothing() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            setup.step_file("session-codex.md", &format!("{THREAD}\n"));
            setup
                .world
                .forge
                .state()
                .failing
                .insert("comments".to_owned());
            let mut args = setup.args(&clone, "review", "1");
            args.post = Some(pr.clone());
            for kept in [false, true] {
                if kept {
                    setup.step_file("findings-1-codex.md", UNREAD);
                }
                let outcome = setup.outcome(&args);
                let unread = "the PR's comments could not be read";
                let (code, said, end) = if kept {
                    let said = format!("unposted findings-1-codex.md {unread}");
                    (5, said, "unconfirmed findings-1-codex.md")
                } else {
                    (2, format!("failed {unread}"), "failed ")
                };
                assert_eq!(outcome.code, code, "{:?}", outcome.lines);
                assert!(
                    outcome.lines.iter().any(|line| line.starts_with(&said)),
                    "{:?}",
                    outcome.lines
                );
                assert!(last(&outcome).starts_with(end), "{:?}", outcome.lines);
                assert!(!setup.started(), "no CLI called");
                assert!(setup.statuses().is_empty(), "no row");
                assert!(setup.bodies(&pr).is_empty(), "nothing posted");
            }
            assert_eq!(read(&setup.dir(), "findings-1-codex.md"), UNREAD);
        }
    }

    /// A session not on the PR says whether its post went through: a
    /// failed post is on no comment of the PR, a post not read back is
    /// posted but not the PR's yet; before a resumed call's CLI and before
    /// a first call's answer is posted.
    #[test]
    fn a_session_not_on_the_pr_says_whether_it_was_posted_on_github() {
        session_said(ForgeKind::GitHub);
    }

    #[test]
    fn a_session_not_on_the_pr_says_whether_it_was_posted_on_gitlab() {
        session_said(ForgeKind::GitLab);
    }

    fn session_said(kind: ForgeKind) {
        let setup = setup(kind);
        let clone = setup.clone();
        let pr = setup.prs[0].clone();
        let dir = setup.dir();
        let mut args = setup.args(&clone, "review", "1");
        args.post = Some(pr.clone());
        let failing = |on: bool| {
            let mut state = setup.world.forge.state();
            state.failing.clear();
            state.denied.clear();
            if on {
                state.denied.insert("post_comment".to_owned());
            }
        };

        // Drop the ended calls here that a failed post left off the PR.
        let forget = || {
            for name in listed(&dir) {
                if name.starts_with("inputs-1-codex-codex-") {
                    fs::remove_file(dir.join(name)).expect("removed");
                }
            }
        };

        // The round's record is posted already, by a call whose session and
        // answer are gone.
        setup.prepare_codex(true);
        setup.clear_comments(&pr);
        for name in ["findings-1-codex.md", ".findings-1-codex.md.writer"] {
            fs::remove_file(dir.join(name)).expect("removed");
        }

        // A resumed call: no CLI called, exit 2.
        setup.step_file("session-codex.md", &format!("{THREAD}\n"));
        failing(true);
        let outcome = setup.outcome(&args);
        assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
        assert!(
            outcome.lines[0].starts_with("unposted session-codex.md "),
            "{:?}",
            outcome.lines
        );
        assert_eq!(
            last(&outcome),
            "failed session-codex.md is on no comment of the PR yet"
        );
        failing(false);
        // The ended call that was not posted goes on the PR first.
        forget();
        setup.fail_reads_after_post();
        let outcome = setup.outcome(&args);
        assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
        assert_eq!(outcome.lines[0], "posted session-codex.md");
        assert!(
            outcome.lines[1].starts_with("unadopted session-codex.md "),
            "{:?}",
            outcome.lines
        );
        assert_eq!(
            last(&outcome),
            "failed session-codex.md is posted, but not read back as the PR's yet"
        );
        assert!(!setup.started(), "no CLI called");

        // A first call: the answer is written, not posted.
        for posts in [false, true] {
            failing(!posts);
            setup.clear_comments(&pr);
            for name in [
                "session-codex.md",
                "findings-1-codex.md",
                ".findings-1-codex.md.writer",
            ] {
                let _ = fs::remove_file(dir.join(name));
            }
            forget();
            if posts {
                let forge = std::sync::Arc::clone(&setup.world.forge);
                setup.before_post_of("session-codex.md", move || {
                    forge.state().failing.insert("comments".to_owned());
                });
            }
            let outcome = setup.outcome(&args);
            let why = if posts {
                "is posted, but not read back as the PR's yet"
            } else {
                "is on no comment of the PR yet"
            };
            let line = format!("unposted findings-1-codex.md its session session-codex.md {why}");
            assert!(outcome.lines.contains(&line), "{:?}", outcome.lines);
            assert_eq!(last(&outcome), "unconfirmed findings-1-codex.md");
            assert_eq!(outcome.code, 5);
            assert_eq!(setup.on_pr(&pr, "findings-1-codex.md"), 0);
            // Recovery posts it, and starts no CLI.
            failing(false);
            fs::remove_file(setup.record.with_extension("started")).expect("started");
            let outcome = setup.outcome(&args);
            assert_eq!(last(&outcome), "kept findings-1-codex.md");
            assert_eq!(setup.on_pr(&pr, "session-codex.md"), 1);
            assert_eq!(setup.on_pr(&pr, "findings-1-codex.md"), 1);
            assert!(!setup.started(), "no CLI called");
        }
    }

    /// #9525: an answer whose post got no answer, or whose read-back failed,
    /// is no result yet; the same call again confirms it and starts no CLI,
    /// a successor's too, whose copy is carried.
    #[test]
    fn an_answer_is_confirmed_without_another_paid_call() {
        confirmed_with_no_call(ForgeKind::GitHub, true, false);
        confirmed_with_no_call(ForgeKind::GitHub, false, false);
    }

    #[test]
    fn an_answer_is_confirmed_without_another_paid_call_of_a_carried_answer() {
        confirmed_with_no_call(ForgeKind::GitHub, true, true);
        confirmed_with_no_call(ForgeKind::GitLab, true, true);
    }

    fn confirmed_with_no_call(kind: ForgeKind, lost: bool, carried: bool) {
        const FILE: &str = "findings-1-codex.md";
        let setup = setup(kind);
        let clone = setup.clone();
        let pr = setup.prs[0].clone();
        let mut args = setup.args(&clone, "review", "1");
        args.post = Some(pr.clone());
        // The session and the round's record are there already.
        let mut round = setup.prepared(None, None);
        round.calls.truncate(1);
        setup.prepare(&round, true);

        let forge = std::sync::Arc::clone(&setup.world.forge);
        let of_file = move || {
            let mut state = forge.state();
            if lost {
                state.landed_refusals = 1;
            }
            state.failing.insert("comments".to_owned());
        };
        setup.before_post_of(FILE, of_file);
        let outcome = setup.outcome(&args);
        assert_eq!(last(&outcome), format!("unconfirmed {FILE}"));
        assert_eq!(outcome.code, 5, "{:?}", outcome.lines);
        assert_eq!(setup.on_pr(&pr, FILE), 1, "it landed");
        let answer = read(&setup.dir(), FILE);
        let writer = read(&setup.dir(), ".findings-1-codex.md.writer");

        fs::remove_file(setup.record.with_extension("started")).expect("started");
        let outcome = setup.outcome(&args);
        assert_eq!(outcome.code, 5, "{:?}", outcome.lines);
        assert_eq!(last(&outcome), format!("unconfirmed {FILE}"));
        assert_eq!(read(&setup.dir(), FILE), answer);
        assert_eq!(read(&setup.dir(), ".findings-1-codex.md.writer"), writer);

        setup.world.forge.state().failing.clear();
        if carried {
            // The comment is not listed yet either.
            write_carried(&setup.dir(), &[FILE.to_owned()]).expect("carried");
            let landed = setup.drop_comment(&pr, FILE);
            let outcome = setup.outcome(&args);
            assert_eq!(last(&outcome), format!("pending {FILE}"));
            assert_eq!(outcome.code, 5);
            assert_eq!(read(&setup.dir(), FILE), answer);
            let mut state = setup.world.forge.state();
            state
                .changes
                .get_mut(&pr)
                .expect("pr")
                .comments
                .extend(landed);
        }
        let outcome = setup.outcome(&args);
        assert_eq!(
            last(&outcome),
            format!("kept {FILE}"),
            "{:?}",
            outcome.lines
        );
        assert_eq!(setup.on_pr(&pr, FILE), 1);
        assert!(!setup.started(), "no CLI called");
    }

    /// #9525: an answer whose session was not posted, or whose first lookup
    /// failed, holds the round though it has no post of its own yet. The same
    /// call, a successor's too after a real continuation, puts both on the PR
    /// and starts no CLI.
    #[test]
    fn an_owed_answer_holds_the_round_and_survives_a_continuation_after_an_unknown_post() {
        owed_answer_held(ForgeKind::GitHub, "unknown", false);
        owed_answer_held(ForgeKind::GitLab, "unknown", true);
    }

    #[test]
    fn an_owed_answer_holds_the_round_and_survives_a_continuation_after_a_refused_post() {
        owed_answer_held(ForgeKind::GitHub, "refused", true);
        owed_answer_held(ForgeKind::GitLab, "refused", false);
    }

    #[test]
    fn an_owed_answer_holds_the_round_and_survives_a_continuation_after_an_unread_answer() {
        owed_answer_held(ForgeKind::GitHub, "lookup", false);
        owed_answer_held(ForgeKind::GitLab, "lookup", true);
    }

    fn owed_answer_held(kind: ForgeKind, failure: &'static str, continued: bool) {
        const FILE: &str = "findings-1-codex.md";
        const SESSION: &str = "session-codex.md";
        let setup = setup(kind);
        let clone = setup.clone();
        let pr = setup.prs[0].clone();
        let mut args = setup.args(&clone, "review", "1");
        // The round's record is there already.
        args.post = Some(pr.clone());
        let mut round = setup.prepared(None, None);
        round.calls.truncate(1);
        setup.prepare(&round, true);
        setup.clear_comments(&pr);
        fs::remove_file(setup.dir().join(SESSION)).expect("removed");
        let forge = std::sync::Arc::clone(&setup.world.forge);
        let session_post = move || {
            let mut state = forge.state();
            match failure {
                "unknown" => state.landed_refusals = 1,
                "refused" => {
                    state.denied.insert("post_comment".to_owned());
                    return;
                }
                // The session's read-back succeeds, and the
                // answer's own first read fails.
                _ => {
                    state.pass_first.insert("comments".to_owned(), 1);
                    state.fail_times.insert("comments".to_owned(), 1);
                    return;
                }
            }
            // The session is posted, and nothing is read after it.
            state.failing.insert("comments".to_owned());
        };
        setup.before_post_of(SESSION, session_post);
        let outcome = setup.outcome(&args);
        assert_eq!(last(&outcome), format!("unconfirmed {FILE}"));
        assert_eq!(outcome.code, 5, "{:?}", outcome.lines);
        assert_eq!(setup.on_pr(&pr, FILE), 0);
        if failure == "lookup" {
            assert!(outcome.lines.contains(&format!("same {SESSION}")));
            let line = format!("unposted {FILE} the PR's comments could not be read: ");
            let read = outcome.lines.iter().any(|said| said.starts_with(&line));
            assert!(read, "{:?}", outcome.lines);
        }
        let answer = read(&setup.dir(), FILE);
        fs::remove_file(setup.record.with_extension("started")).expect("started");
        setup.forge_down(false);

        setup.held_for(&setup.run, FILE);

        let run = if continued {
            let run = setup.continued("run-b");
            setup.held_for(&run, FILE);
            run
        } else {
            Run {
                dir: setup.run.dir.clone(),
            }
        };
        args.run = Some(run.dir.clone());
        let dir = run.step_dir("s1").expect("dir");
        if continued {
            // Not confirmed yet: both stay as they are.
            setup.forge_down(true);
            let outcome = setup
                .outcome_in(&run, &args, std::future::pending())
                .expect("a call");
            assert_eq!(last(&outcome), format!("unconfirmed {FILE}"));
            assert_eq!(outcome.code, 5, "{:?}", outcome.lines);
            setup.forge_down(false);
        }
        let outcome = setup
            .outcome_in(&run, &args, std::future::pending())
            .expect("a call");
        assert_eq!(
            last(&outcome),
            format!("kept {FILE}"),
            "{failure} {continued}: {:?}",
            outcome.lines
        );
        assert_eq!(read(&dir, FILE), answer);
        let writer = read(&dir, ".findings-1-codex.md.writer");
        assert_eq!(writer, format!("codex {THREAD}\n"));
        for file in [SESSION, FILE] {
            assert_eq!(setup.on_pr(&pr, file), 1, "{failure} {continued} {file}");
        }
        assert!(!setup.started(), "no CLI called");
        round_review(&RoundFetchArgs {
            run: run.dir,
            step: "s1".to_owned(),
            prs: setup.prs.to_vec(),
        })
        .expect("a round");
    }

    /// #9525: an owed answer that came to a successor without its session file
    /// is posted once the session its writer record names is on the PR, and is
    /// kept and owed, its call `unconfirmed`, while it can't be.
    #[test]
    fn an_owed_answer_is_not_posted_without_its_writers_session_at_hand() {
        owed_without_session(ForgeKind::GitHub, "none");
        owed_without_session(ForgeKind::GitHub, "no record");
    }

    #[test]
    fn an_owed_answer_is_not_posted_without_its_writers_session_unless_the_pr_has_it() {
        owed_without_session(ForgeKind::GitHub, "same");
        owed_without_session(ForgeKind::GitLab, "same");
    }

    #[test]
    fn an_owed_answer_is_not_posted_without_its_writers_session_but_another_on_the_pr() {
        owed_without_session(ForgeKind::GitHub, "another");
        owed_without_session(ForgeKind::GitLab, "another");
    }

    fn owed_without_session(kind: ForgeKind, case: &str) {
        const FILE: &str = "findings-1-codex.md";
        const SESSION: &str = "session-codex.md";
        const OTHER: &str = "019ae1c2-0000-7000-8000-000000000099";
        let setup = setup(kind);
        let clone = setup.clone();
        let pr = setup.prs[0].clone();
        let mut args = setup.args(&clone, "review", "1");
        args.post = Some(pr.clone());
        setup.refuse_session_post();
        assert_eq!(setup.outcome(&args).code, 5);
        let answer = read(&setup.dir(), FILE);
        fs::remove_file(setup.record.with_extension("started")).expect("started");
        setup.forge_down(false);
        fs::remove_file(setup.dir().join(SESSION)).expect("session");
        if case == "no record" {
            setup.step_file(&format!("owed-{FILE}"), "-\n");
        }

        let run = setup.continued("run-b");
        args.run = Some(run.dir.clone());
        let dir = run.step_dir("s1").expect("dir");
        match case {
            "same" => setup.own_comment(&pr, SESSION, &format!("{THREAD}\n")),
            "another" => setup.own_comment(&pr, SESSION, &format!("{OTHER}\n")),
            _ => {}
        }
        let outcome = setup
            .outcome_in(&run, &args, std::future::pending())
            .expect("a call");
        assert!(!setup.started(), "no CLI called");
        assert_eq!(read(&dir, FILE), answer);
        if matches!(case, "none" | "same") {
            assert_eq!(last(&outcome), format!("kept {FILE}"), "{case}");
            assert_eq!(read(&dir, SESSION), format!("{THREAD}\n"));
            for file in [SESSION, FILE] {
                assert_eq!(setup.on_pr(&pr, file), 1, "{case} {file}");
            }
        } else {
            assert_eq!(last(&outcome), format!("unconfirmed {FILE}"), "{case}");
            assert_eq!(outcome.code, 5, "{:?}", outcome.lines);
            assert_eq!(setup.on_pr(&pr, FILE), 0, "{case}");
            setup.held_for(&run, FILE);
            if case == "another" {
                // Its fetch put the PR's session here: the same again.
                assert_eq!(read(&dir, SESSION), format!("{OTHER}\n"));
                let outcome = setup
                    .outcome_in(&run, &args, std::future::pending())
                    .expect("a call");
                assert_eq!(last(&outcome), format!("unconfirmed {FILE}"));
                assert_eq!(outcome.code, 5, "{:?}", outcome.lines);
                assert_eq!(read(&dir, FILE), answer);
                let writer = read(&dir, ".findings-1-codex.md.writer");
                assert_eq!(writer, format!("codex {THREAD}\n"));
                assert_eq!(setup.on_pr(&pr, FILE), 0);
                assert!(!setup.started(), "no CLI called");
                setup.held_for(&run, FILE);
            }
        }
    }

    /// #9525: an answer whose obligation could not be saved in its own file is
    /// kept all the same, and its writer record says that it is owed. It holds
    /// the round, also where the failed write left no entry and in a successor,
    /// and the same call posts it with no CLI.
    #[test]
    fn an_obligation_that_was_not_saved_loses_no_answer() {
        const FILE: &str = "findings-1-codex.md";
        const WRITER: &str = ".findings-1-codex.md.writer";
        for kind in KINDS {
            for continued in [false, true] {
                if kind == ForgeKind::GitLab && !continued {
                    continue;
                }
                let setup = setup(kind);
                let clone = setup.clone();
                let pr = setup.prs[0].clone();
                let mut args = setup.args(&clone, "review", "1");
                args.post = Some(pr.clone());
                let owed = setup.dir().join(format!("owed-{FILE}"));
                fs::create_dir(&owed).expect("in its place");
                setup.refuse_session_post();
                let outcome = setup.outcome(&args);
                assert_eq!(last(&outcome), format!("unconfirmed {FILE}"));
                assert_eq!(outcome.code, 5, "{:?}", outcome.lines);
                assert_eq!(setup.on_pr(&pr, FILE), 0);
                let answer = read(&setup.dir(), FILE);
                let writer = format!("codex {THREAD}\n");
                assert_eq!(read(&setup.dir(), WRITER), format!("{writer}owed\n"));
                setup.held_for(&setup.run, FILE);
                setup.forge_down(false);
                fs::remove_file(setup.record.with_extension("started")).expect("started");

                let run = if continued {
                    // The path is still blocked.
                    setup.continued("run-b")
                } else {
                    fs::remove_dir(&owed).expect("freed");
                    Run {
                        dir: setup.run.dir.clone(),
                    }
                };
                setup.held_for(&run, FILE);
                args.run = Some(run.dir.clone());
                let dir = run.step_dir("s1").expect("dir");
                let outcome = setup
                    .outcome_in(&run, &args, std::future::pending())
                    .expect("a call");
                assert_eq!(
                    last(&outcome),
                    format!("kept {FILE}"),
                    "{continued}: {:?}",
                    outcome.lines
                );
                assert_eq!(read(&dir, FILE), answer);
                assert_eq!(read(&dir, WRITER), writer, "nothing is owed");
                assert!(!dir.join(format!("owed-{FILE}")).exists());
                assert_eq!(setup.on_pr(&pr, FILE), 1);
                assert!(!setup.started(), "no CLI called");
                round_review(&RoundFetchArgs {
                    run: run.dir,
                    step: "s1".to_owned(),
                    prs: setup.prs.to_vec(),
                })
                .expect("a round");
            }
        }
    }

    /// #9525: the same call settles the round's own record and additions once
    /// a post of them whose outcome was unknown is listed, a successor's too.
    #[test]
    fn a_kept_answer_settles_an_inputs_post_listed_late() {
        inputs_post_settled(ForgeKind::GitHub, false);
    }

    #[test]
    fn a_kept_answer_settles_an_inputs_post_listed_late_in_a_continuation_on_github() {
        inputs_post_settled(ForgeKind::GitHub, true);
    }

    #[test]
    fn a_kept_answer_settles_an_inputs_post_listed_late_in_a_continuation_on_gitlab() {
        inputs_post_settled(ForgeKind::GitLab, true);
    }

    fn inputs_post_settled(kind: ForgeKind, continued: bool) {
        let setup = setup(kind);
        let clone = setup.clone();
        let pr = setup.prs[0].clone();
        let mut args = setup.args(&clone, "review", "1");
        args.post = Some(pr.clone());
        let name = setup.ended_call_posted_unknown(&args);
        let run = if continued {
            setup.continued("run-b")
        } else {
            Run {
                dir: setup.run.dir.clone(),
            }
        };
        args.run = Some(run.dir.clone());
        fs::remove_file(setup.record.with_extension("started")).expect("started");
        setup.held_for(&run, &name);
        let landed = setup.drop_comment(&pr, &name);
        assert_eq!(landed.len(), 1, "it landed");
        // `bodies` leaves out a round's record and additions.
        let marker = rounds::marker("s1", &name);
        let count = || {
            let comments = setup.world.forge.state().changes[&pr].comments.clone();
            let own = comments.iter().filter(|own| own.body.starts_with(&marker));
            own.count()
        };
        let call = || {
            setup
                .outcome_in(&run, &args, std::future::pending())
                .expect("a call")
        };
        // Not listed yet: the question, and nothing is sent.
        let outcome = call();
        let asks = format!("pending {name} ");
        assert!(outcome.lines.iter().any(|line| line.starts_with(&asks)));
        assert_eq!(count(), 0);
        setup.held_for(&run, &name);

        let mut state = setup.world.forge.state();
        let change = state.changes.get_mut(&pr).expect("pr");
        change.comments.extend(landed);
        drop(state);
        let outcome = call();
        assert_eq!(last(&outcome), "kept findings-1-codex.md");
        assert_eq!(count(), 1);
        assert!(!setup.started(), "no CLI called");
        round_review(&RoundFetchArgs {
            run: run.dir,
            step: "s1".to_owned(),
            prs: setup.prs.to_vec(),
        })
        .expect("a round");
    }

    /// A session id the transport cannot resume is refused before anything
    /// is staged or posted: a local one exits 1; the PR's is not adopted,
    /// exit 2, the local file kept, whether read first, read back after a
    /// post, or read back after a first call.
    #[test]
    fn a_session_the_transport_cannot_resume_is_refused_first() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            let mut args = setup.args(&clone, "review", "1");
            args.post = Some(pr.clone());
            setup.step_file("session-codex.md", "thread-1\n");
            let error = setup.call(&args).expect_err("no codex session");
            assert!(
                error.contains("session-codex.md holds `thread-1`, no codex session"),
                "{error}"
            );
            assert!(setup.bodies(&pr).is_empty(), "nothing posted");

            setup.step_file("session-codex.md", &format!("{THREAD}\n"));
            setup.own_comment(&pr, "session-codex.md", "abcd1234\n");
            let outcome = setup.outcome(&args);
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            assert!(
                last(&outcome).starts_with(
                    "failed the PR's session-codex.md holds `abcd1234`, no codex session"
                ),
                "{:?}",
                outcome.lines
            );
            assert_eq!(
                read(&setup.dir(), "session-codex.md"),
                format!("{THREAD}\n")
            );
            assert_eq!(setup.bodies(&pr).len(), 1, "nothing posted");
            assert!(!setup.started(), "no CLI started");
            assert!(setup.statuses().is_empty(), "no row");
            assert!(!clone.join(".git/scratch").exists(), "nothing staged");
            assert!(!setup.programs.checked_out(), "the clone was moved");

            // The same id posted meanwhile, read back after the post.
            let refused = "failed the PR's session-codex.md holds `abcd1234`, no codex session";
            setup.clear_comments(&pr);
            setup.post_first(&pr, "session-codex.md", "abcd1234\n");
            let outcome = setup.outcome(&args);
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            assert_eq!(outcome.lines[0], "posted session-codex.md");
            assert!(last(&outcome).starts_with(refused), "{:?}", outcome.lines);
            assert_eq!(
                read(&setup.dir(), "session-codex.md"),
                format!("{THREAD}\n")
            );
            assert!(!setup.started(), "no CLI started");
            assert!(setup.statuses().is_empty(), "no row");
            assert!(!clone.join(".git/scratch").exists(), "nothing staged");
            assert!(!setup.programs.checked_out(), "the clone was moved");

            // Read back after a first call: the answer is not posted.
            setup.clear_comments(&pr);
            fs::remove_file(setup.dir().join("session-codex.md")).expect("no session");
            setup.thread(THREAD);
            setup.post_first(&pr, "session-codex.md", "abcd1234\n");
            let outcome = setup.outcome(&args);
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            assert!(last(&outcome).starts_with(refused), "{:?}", outcome.lines);
            assert_eq!(
                read(&setup.dir(), "session-codex.md"),
                format!("{THREAD}\n")
            );
            assert_eq!(setup.on_pr(&pr, "findings-1-codex.md"), 0);
        }
    }

    /// #9181 acceptance 8: a writer record that cannot be written fails
    /// the call with no answer, and its session is kept for the retry.
    #[test]
    fn an_unwritable_writer_record_keeps_the_session_for_the_retry() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let record = setup.dir().join(".findings-1-codex.md.writer");
            fs::create_dir(&record).expect("a directory at the record");
            let mut args = setup.args(&clone, "review", "1");
            let outcome = setup.outcome(&args);
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            assert!(
                last(&outcome)
                    .contains("the writer record .findings-1-codex.md.writer could not be written"),
                "{:?}",
                outcome.lines
            );
            assert!(!setup.dir().join("findings-1-codex.md").exists());
            assert_eq!(
                read(&setup.dir(), "session-codex.md"),
                format!("{THREAD}\n")
            );
            fs::remove_dir(&record).expect("no directory");
            args.attempt = Some("2".to_owned());
            let outcome = setup.outcome(&args);
            assert_eq!(last(&outcome), "wrote findings-1-codex.md");
            assert!(
                setup
                    .last_codex_call()
                    .starts_with(&format!("exec resume {THREAD} "))
            );
        }
    }

    /// #9181 acceptance 9: a substitute's check sets aside the failed
    /// reviewer's answer at its path and writes and posts its own, which
    /// the reviewer's own later call confirms against the PR; a
    /// substitute's first call sets aside every answer there.
    #[test]
    fn a_substitute_sets_aside_every_answer_not_its_sessions() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            let dir = setup.dir();
            for (cli, id) in [("cursor", CHAT), ("codex", THREAD)] {
                let file = format!("session-{cli}.md");
                setup.step_file(&file, &format!("{id}\n"));
                setup.own_comment(&pr, &file, &format!("{id}\n"));
            }
            setup.step_file("findings-2-cursor.md", UNREAD);
            setup.step_file(".findings-2-cursor.md.writer", &format!("cursor {CHAT}\n"));
            let mut args = setup.args(&clone, "check", "2");
            args.findings = Some(setup.raised_by_both(&["## 1. blocking: one"]));
            args.before = Some(format!("{},{}", setup.head("low"), setup.head("up")));
            args.for_cli = Some("cursor".to_owned());
            args.post = Some(pr.clone());
            let outcome = setup.outcome(&args);
            let set_aside = format!(".findings-2-cursor.md.set-aside-{CHAT}");
            assert!(
                outcome.lines.contains(&format!(
                    "set aside findings-2-cursor.md as {set_aside}: cursor's session {CHAT} wrote it, the PR's is {THREAD}, codex's, whose check --for cursor this is"
                )),
                "{:?}",
                outcome.lines
            );
            assert_eq!(last(&outcome), "wrote findings-2-cursor.md");
            assert_eq!(read(&dir, &set_aside), UNREAD);
            assert_eq!(
                read(&dir, ".findings-2-cursor.md.writer"),
                format!("codex {THREAD}\n")
            );
            assert_eq!(setup.on_pr(&pr, "findings-2-cursor.md"), 1);
            assert!(
                setup
                    .bodies(&pr)
                    .iter()
                    .all(|body| !body.contains("heads: 0123"))
            );

            // Cursor's own later call posts the substitute's answer once its
            // session is confirmed against the PR.
            setup.forget_posts();
            setup
                .world
                .forge
                .state()
                .changes
                .get_mut(&pr)
                .expect("pr")
                .comments
                .retain(|comment| !comment.body.contains("findings-2-cursor.md"));
            setup.fake_cursor("unused");
            let own = ReviewCliArgs {
                cli: Some("cursor".to_owned()),
                round: Some("2".to_owned()),
                post: Some(pr.clone()),
                ..setup.args(&clone, "review", "2")
            };
            let outcome = setup.outcome(&own);
            assert_eq!(
                outcome.lines[2..],
                [
                    "posted findings-2-cursor.md",
                    "same findings-2-cursor.md",
                    "kept findings-2-cursor.md"
                ],
                "{:?}",
                outcome.lines
            );

            // A substitute's first call: every answer there is set aside.
            fs::remove_file(dir.join("session-codex.md")).expect("no session");
            setup.step_file(
                "findings-3-cursor.md",
                &format!("heads: {ANOTHER}\nresult: none\n"),
            );
            setup.step_file(".findings-3-cursor.md.writer", &format!("codex {THREAD}\n"));
            args.round = Some("3".to_owned());
            let outcome = setup.outcome(&args);
            assert!(
                outcome.lines.contains(&format!(
                    "set aside findings-3-cursor.md as .findings-3-cursor.md.set-aside-{THREAD}: codex's session {THREAD} wrote it, the PR's is none yet, codex's, whose check --for cursor this is"
                )),
                "{:?}",
                outcome.lines
            );
            assert_eq!(last(&outcome), "wrote findings-3-cursor.md");
            assert_eq!(setup.on_pr(&pr, "findings-3-cursor.md"), 1);
        }
    }

    /// #9181 acceptance 10: rerunning the same call after success changes
    /// nothing on the PR.
    #[test]
    fn a_rerun_after_success_changes_nothing_on_the_pr() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            let mut args = setup.args(&clone, "review", "1");
            args.post = Some(pr.clone());
            assert_eq!(last(&setup.outcome(&args)), "wrote findings-1-codex.md");
            let before = setup.bodies(&pr);
            fs::remove_file(setup.record.with_extension("started")).expect("started");
            let outcome = setup.outcome(&args);
            assert_eq!(
                (outcome.code, last(&outcome)),
                (0, "kept findings-1-codex.md")
            );
            assert!(!setup.started());
            assert_eq!(setup.bodies(&pr), before);
        }
    }

    // Discussion: threads, votes and the panel's calls (#9186).

    impl Setup {
        /// Review round 1's files and triage: item 1 contested, raised by
        /// Codex's finding 1; Cursor found nothing.
        fn contested(&self) {
            let heads = self.heads_line();
            self.step_file(
                "findings-1-codex.md",
                &format!("{heads}\n## 1. blocking: wrong\nsrc/a.rs:1\n"),
            );
            self.step_file("findings-1-cursor.md", &format!("{heads}\nresult: none\n"));
            self.step_file(
                "triage-1.md",
                &format!(
                    "{heads}\nreviewers: codex cursor\n## 1. contested: wrong\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): check it\nwhy: line 1 checks it already\n"
                ),
            );
        }

        /// `settle` on review round 1.
        fn settle(&self) -> Result<Vec<String>, String> {
            steps::settle(&SettleArgs {
                dir: self.dir(),
                round: 1,
            })
            .map(|outcome| outcome.lines)
        }

        /// `round-post` of a step file on the first PR.
        fn round_post(&self, file: &str) -> Vec<String> {
            lines(round_post(&RoundPostArgs {
                run: self.run.dir.clone(),
                step: "s1".to_owned(),
                file: file.to_owned(),
                what: None,
                pr: Some(self.prs[0].clone()),
                answered: None,
                comment: None,
                again: false,
            }))
        }

        /// `log` one line of the step's timeline.
        fn log(&self, phase: &str, text: &str) {
            lines(steps::log(&LogArgs {
                run: self.run.dir.clone(),
                step: "s1".to_owned(),
                phase: phase.to_owned(),
                text: text.to_owned(),
            }));
        }

        /// The step log's last line, after its time.
        fn last_log(&self) -> String {
            let log = read(&self.dir(), "log.md");
            let line = log.lines().last().expect("a line");
            line.splitn(3, ' ').nth(2).expect("text").to_owned()
        }

        /// `cli`'s vote of discussion `round` on the step's thread file.
        fn vote_call(&self, clone: &Path, cli: &str, round: &str, attempt: &str) -> Outcome {
            let mut args = ReviewCliArgs {
                cli: Some(cli.to_owned()),
                attempt: Some(attempt.to_owned()),
                ..self.args(clone, "discuss", round)
            };
            args.thread = Some(self.dir().join(format!("discuss-{round}.md")));
            self.outcome(&args)
        }

        /// A CLI that fails every call with `why` on its error output.
        fn failing(&self, binary: &'static str, why: &str) {
            self.exits(binary, 1, why);
        }

        fn exits(&self, binary: &'static str, code: i32, why: &str) {
            let reply = Reply::exits(code, why);
            if binary == "claude" {
                return self.claude_says(reply);
            }
            self.programs
                .answer(binary, move |_| std::future::ready(reply.clone()));
        }
    }

    /// The round-1 thread of [`Setup::contested`]: the item, its fix, and
    /// the owner's reason from the triage.
    const THREAD_1: &str =
        "## 1. wrong\nfix 1a (codex-1): check it\n> owner, triage: line 1 checks it already\n";

    /// Protocol 3 has no vote (#9554): the commands that call a vote or count
    /// one refuse, and call nobody.
    #[test]
    fn nobody_votes_under_protocol_3() {
        let setup = setup(ForgeKind::GitHub);
        setup.contested();
        setup.settle().expect("protocol 2 counts votes");
        set_test_var(TEST_NEWEST_PROTOCOL, "3");
        setup.run.write("protocol", "3\n").expect("protocol");
        let vote = ReviewCliArgs {
            thread: Some(setup.dir().join("triage-1.md")),
            ..setup.args(&setup.clone(), "discuss", "1-1")
        };
        let list = steps::checked_list(&setup.run, "s1", &setup.dir(), 1);
        for refused in [setup.call(&vote).err(), setup.settle().err(), list.err()] {
            let refused = refused.expect("refused");
            assert!(refused.contains("protocol 3 has no vote"), "{refused}");
        }
        assert!(!setup.started(), "no CLI started");
    }

    /// #9186 acceptance 1: the thread is posted, the owner votes before any
    /// call (a call before is refused), both reviewers vote in their calls,
    /// `settle` decides after the first round, and the `discuss` and
    /// `settled` lines are logged.
    #[test]
    fn one_contested_item_settles_in_its_first_round() {
        for kind in GITHUB {
            let setup = setup(kind);
            let pr = setup.prs[0].clone();
            setup.contested();
            assert_eq!(
                setup.settle().expect("settle").last().map(String::as_str),
                Some("due discuss 1")
            );
            setup.step_file("discuss-1-1.md", THREAD_1);
            assert_eq!(
                setup.round_post("discuss-1-1.md"),
                [format!("posted {pr} discuss-1-1.md")]
            );
            let (codex, cursor) = (setup.clone(), setup.clone());
            let early = ReviewCliArgs {
                thread: Some(setup.dir().join("discuss-1-1.md")),
                ..setup.args(&codex, "discuss", "1-1")
            };
            let error = setup.call(&early).expect_err("the owner votes first");
            assert!(error.contains("the owner votes first"), "{error}");
            assert!(!setup.started(), "no CLI started");

            let heads = setup.heads_line();
            setup.step_file(
                "vote-1-1-owner.md",
                &format!("{heads}\n## 1. keep: line 1 reads no input\nseverity: blocking\n"),
            );
            setup.round_post("vote-1-1-owner.md");
            let mut codex_vote = ReviewCliArgs {
                post: Some(pr.clone()),
                ..early
            };
            codex_vote.clone = Some(codex);
            let outcome = setup.outcome(&codex_vote);
            assert_eq!(
                last(&outcome),
                "wrote vote-1-1-codex.md",
                "{:?}",
                outcome.lines
            );
            setup.fake_cursor(&format!(
                "{heads}\n## 1. drop: line 1 checks it\nseverity: not blocking\nkeep: 0   drop: 1   amend: 0"
            ));
            let cursor_vote = ReviewCliArgs {
                cli: Some("cursor".to_owned()),
                clone: Some(cursor),
                ..codex_vote
            };
            let outcome = setup.outcome(&cursor_vote);
            assert_eq!(
                last(&outcome),
                "wrote vote-1-1-cursor.md",
                "{:?}",
                outcome.lines
            );
            for file in [
                "discuss-1-1.md",
                "vote-1-1-owner.md",
                "vote-1-1-codex.md",
                "vote-1-1-cursor.md",
            ] {
                assert_eq!(setup.on_pr(&pr, file), 1, "{file}");
            }

            let settled = setup.settle().expect("settle");
            assert_eq!(
                settled,
                [
                    "item\t1\tfix\t1a\tblocking\tagreed in round 1",
                    "settled accepted 0 agreed 1 majority 0 tie 0 dropped 0 open 0",
                    "due compile"
                ]
            );
            setup.log("discuss", "1-1 parties owner,codex,cursor");
            assert_eq!(setup.last_log(), "discuss: 1-1 parties owner,codex,cursor");
            setup.log("settled", &settled[1]);
            assert_eq!(setup.last_log(), format!("settled: {}", settled[1]));
        }
    }

    /// #9186 acceptances 2, 3 and 4: a reviewer failing twice is no party,
    /// its `none:` file posted and never overwritten by a later ballot; the
    /// split item goes to a second round whose thread lists the first
    /// round's `amend new` as `1.1.codex` and quotes each ballot; an amend
    /// the votes cannot name fails for a retry, which writes the vote.
    #[test]
    #[allow(clippy::too_many_lines)] // Both rounds of one split item stay one scenario.
    fn a_split_item_goes_to_a_second_round() {
        for kind in GITHUB {
            let setup = setup(kind);
            let pr = setup.prs[0].clone();
            setup.contested();
            setup.step_file("discuss-1-1.md", THREAD_1);
            setup.round_post("discuss-1-1.md");
            let heads = setup.heads_line();
            setup.step_file(
                "vote-1-1-owner.md",
                "## 1. keep: line 1 reads no input\nseverity: blocking\n",
            );
            let (codex, cursor) = (setup.clone(), setup.clone());
            setup.answer(&format!(
                "{heads}\n## 1. amend new: narrower\nseverity: not blocking\nfix: check only the first line\nkeep: 0   drop: 0   amend: 1"
            ));
            let outcome = setup.vote_call(&codex, "codex", "1-1", "1");
            assert_eq!(
                last(&outcome),
                "wrote vote-1-1-codex.md",
                "{:?}",
                outcome.lines
            );
            setup.failing("cursor", "cursor: service down");
            for attempt in ["1", "2"] {
                let outcome = setup.vote_call(&cursor, "cursor", "1-1", attempt);
                assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
                assert!(last(&outcome).starts_with("failed "), "{:?}", outcome.lines);
            }
            let none = "none: cursor failed twice: exit 1: cursor: service down\n";
            setup.step_file("vote-1-1-cursor.md", none);
            assert_eq!(
                setup.round_post("vote-1-1-cursor.md"),
                [format!("posted {pr} vote-1-1-cursor.md")]
            );
            setup.own_comment(
                &pr,
                "vote-1-1-cursor.md",
                &format!("{heads}\n## 1. drop: late\nseverity: not blocking\n"),
            );
            let fetched = lines(round_fetch(&RoundFetchArgs {
                run: setup.run.dir.clone(),
                step: "s1".to_owned(),
                prs: vec![pr],
            }));
            assert!(
                fetched.contains(&"kept vote-1-1-cursor.md".to_owned()),
                "{fetched:?}"
            );
            setup.fake_cursor(&format!(
                "{heads}\n## 1. drop: late\nseverity: not blocking\nkeep: 0   drop: 1   amend: 0"
            ));
            let outcome = setup.vote_call(&cursor, "cursor", "1-1", "2");
            assert_eq!(
                last(&outcome),
                "kept vote-1-1-cursor.md",
                "{:?}",
                outcome.lines
            );
            assert_eq!(read(&setup.dir(), "vote-1-1-cursor.md"), none);
            assert_eq!(
                setup.settle().expect("settle"),
                [
                    "item\t1\topen\t-\t-\topen",
                    "settled accepted 0 agreed 0 majority 0 tie 0 dropped 0 open 1",
                    "due discuss 2"
                ]
            );

            setup.step_file(
                "discuss-1-2.md",
                "## 1. wrong\nfix 1a (codex-1): check it\nfix 1.1.codex (codex): check only the first line\n> owner, round 1: keep: line 1 reads no input; severity: blocking\n> codex, round 1: amend new: narrower; severity: not blocking; fix: check only the first line\n> cursor, round 1: none: cursor failed twice\n",
            );
            setup.round_post("discuss-1-2.md");
            setup.step_file(
                "vote-1-2-owner.md",
                "## 1. keep: line 1 reads no input\nseverity: blocking\n",
            );
            setup.answer(&format!(
                "{heads}\n## 1. amend 1.1.cursor: theirs\nseverity: not blocking\nkeep: 0   drop: 0   amend: 1"
            ));
            let outcome = setup.vote_call(&codex, "codex", "1-2", "1");
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            assert!(last(&outcome).contains("1.1.cursor"), "{:?}", outcome.lines);
            setup.answer(&format!(
                "{heads}\n## 1. amend 1.1.codex: still narrower\nseverity: not blocking\nkeep: 0   drop: 0   amend: 1"
            ));
            let outcome = setup.vote_call(&codex, "codex", "1-2", "2");
            assert_eq!(
                last(&outcome),
                "wrote vote-1-2-codex.md",
                "{:?}",
                outcome.lines
            );
            setup.fake_cursor(&format!(
                "{heads}\n## 1. keep: line 1 reads no input\nseverity: blocking\nkeep: 1   drop: 0   amend: 0"
            ));
            let outcome = setup.vote_call(&cursor, "cursor", "1-2", "1");
            assert_eq!(
                last(&outcome),
                "wrote vote-1-2-cursor.md",
                "{:?}",
                outcome.lines
            );
            assert_eq!(
                setup.settle().expect("settle"),
                [
                    "item\t1\tfix\t1.1.codex\tblocking\tagreed in round 2",
                    "settled accepted 0 agreed 1 majority 0 tie 0 dropped 0 open 0",
                    "due compile"
                ]
            );
        }
    }

    /// #9186 acceptance 5: with every reviewer `none:`, `settle` calls for
    /// the Opus stand-in, whose ballots count; with its file `none:` too,
    /// the open item settles fix, and an outage file posted on the PR names
    /// the item and why each call failed.
    #[test]
    fn a_round_no_reviewer_votes_in_gets_the_opus_stand_in() {
        for kind in GITHUB {
            let setup = setup(kind);
            let pr = setup.prs[0].clone();
            setup.contested();
            setup.step_file("discuss-1-1.md", THREAD_1);
            setup.step_file(
                "vote-1-1-owner.md",
                "## 1. keep: line 1 reads no input\nseverity: blocking\n",
            );
            setup.step_file("vote-1-1-codex.md", "none: codex timed out twice\n");
            setup.step_file("vote-1-1-cursor.md", "none: cursor not logged in\n");
            let due = setup.settle().expect("settle");
            assert_eq!(
                due,
                [
                    "item\t1\topen\t-\t-\topen",
                    "outage 1 opus due",
                    "settled accepted 0 agreed 0 majority 0 tie 0 dropped 0 open 1",
                    "due discuss 1"
                ]
            );

            let heads = setup.heads_line();
            let opus = setup.clone();
            setup.fake_claude(
                OPUS,
                &format!("{heads}\n## 1. keep: it reads no input\nseverity: blocking\nkeep: 1   drop: 0   amend: 0"),
            );
            let outcome = setup.vote_call(&opus, "opus", "1-1", "1");
            assert_eq!(
                last(&outcome),
                "wrote vote-1-1-opus.md",
                "{:?}",
                outcome.lines
            );
            assert_eq!(
                setup.settle().expect("settle"),
                [
                    "item\t1\tfix\t1a\tblocking\tagreed in round 1",
                    "outage 1 opus voted",
                    "settled accepted 0 agreed 1 majority 0 tie 0 dropped 0 open 0",
                    "due compile"
                ]
            );

            fs::remove_file(setup.dir().join("vote-1-1-opus.md")).expect("rewind");
            setup.failing("claude", "API Error: 500 Internal server error");
            for attempt in ["1", "2"] {
                let outcome = setup.vote_call(&opus, "opus", "1-1", attempt);
                assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            }
            setup.step_file(
                "vote-1-1-opus.md",
                "none: opus failed twice: API Error: 500\n",
            );
            assert_eq!(
                setup.settle().expect("settle"),
                [
                    "item\t1\tfix\t1a\tblocking\ttie",
                    "outage 1 fix",
                    "settled accepted 0 agreed 0 majority 0 tie 1 dropped 0 open 0",
                    "due compile"
                ]
            );
            setup.step_file(
                "outage-1-1.md",
                "outage 1 fix\nitems: 1\ncodex: codex timed out twice\ncursor: cursor not logged in\nopus: opus failed twice: API Error: 500\n",
            );
            assert_eq!(
                setup.round_post("outage-1-1.md"),
                [format!("posted {pr} outage-1-1.md")]
            );
            let body = setup
                .bodies(&pr)
                .into_iter()
                .find(|body| body.contains("outage-1-1.md"))
                .expect("the outage comment");
            assert!(
                body.contains("Panel outage in discussion 1 of review 1 of 3 (round 1)")
                    && body.contains("items: 1")
                    && body.contains("opus: opus failed twice"),
                "{body}"
            );
        }
    }

    /// #9186 acceptances 7 and 8: with Codex and Cursor each failing after
    /// its retry, Opus reviews the step, and the `review` line names it
    /// once for each CLI; with all three failing nothing is reviewed or
    /// settled (the `stuck no-reviewer` hand-back is `handback_v2`'s case).
    #[test]
    fn opus_reviews_a_step_when_codex_and_sonnet_are_out() {
        for kind in GITHUB {
            let setup = setup(kind);
            assert_eq!(
                lines(steps::panel(&PanelArgs {
                    run: setup.run.dir.clone(),
                    step: "s1".to_owned(),
                    add: Vec::new(),
                })),
                ["panel codex sonnet"]
            );
            let clone = setup.clone();
            setup.failing("codex", "codex: service down");
            setup.failing("claude", "claude: service down");
            for cli in ["codex", "sonnet"] {
                for attempt in ["1", "2"] {
                    let args = ReviewCliArgs {
                        cli: Some(cli.to_owned()),
                        attempt: Some(attempt.to_owned()),
                        ..setup.args(&clone, "review", "1")
                    };
                    let outcome = setup.outcome(&args);
                    assert_eq!(outcome.code, 2, "{cli}: {:?}", outcome.lines);
                }
            }
            setup.fake_claude(
                OPUS,
                &format!(
                    "{}\nresult: none\nblocking: 0   not blocking: 0",
                    setup.heads_line()
                ),
            );
            let opus = ReviewCliArgs {
                cli: Some("opus".to_owned()),
                ..setup.args(&clone, "review", "1")
            };
            let outcome = setup.outcome(&opus);
            assert_eq!(
                last(&outcome),
                "wrote findings-1-opus.md",
                "{:?}",
                outcome.lines
            );
            let line = "1 ran opus for codex,opus for sonnet failed codex,sonnet";
            setup.log("review", line);
            assert_eq!(
                setup.last_log(),
                "note: round name: review 1 of 3 (round 1)"
            );
            let log = read(&setup.dir(), "log.md");
            assert!(log.contains(&format!(" review: {line}\n")), "{log}");

            setup.failing("claude", "API Error: 500 Internal server error");
            for cli in ["codex", "sonnet", "opus"] {
                let args = ReviewCliArgs {
                    cli: Some(cli.to_owned()),
                    ..setup.args(&clone, "review", "2")
                };
                let outcome = setup.outcome(&args);
                assert_eq!(outcome.code, 2, "{cli}: {:?}", outcome.lines);
            }
            let written: Vec<String> = fs::read_dir(setup.dir())
                .expect("dir")
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with("findings-2"))
                .collect();
            assert!(written.is_empty(), "{written:?}");
            assert!(
                steps::settle(&SettleArgs {
                    dir: setup.dir(),
                    round: 2
                })
                .is_err()
            );
        }
    }

    // CLI calls in the costs (#9183).

    const OPUS_SESSION: &str = "7d0c2f1e-5b4a-4c3d-9e8f-0a1b2c3d4e5f";

    /// The fake Codex's one turn: input 6 (10 less 4 cached), 4 read, 3 out.
    const ONE_TURN: PanelUsage = PanelUsage {
        input: 6,
        cache_read: 4,
        cache_write: 0,
        cache_write_1h: 0,
        output: 3,
        reasoning: 0,
    };

    /// A thread's total file of a Codex call.
    fn total_name(role: &str, round: &str, attempt: u8, total: &PanelUsage) -> String {
        let role = Role::parse(role).expect("role");
        total_file_name(role, round, attempt, None, &total_line(THREAD, total))
    }

    /// The total file of a fresh Codex call of the fake's one turn.
    fn one_turn_total(role: &str, round: &str, attempt: u8) -> String {
        total_name(role, round, attempt, &ONE_TURN)
    }

    /// A Codex `turn.completed` event of `input` tokens, `cached` of them
    /// read from the cache, and `output`.
    fn turn(input: u64, cached: u64, output: u64) -> String {
        format!(
            "{{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":{input},\"cached_input_tokens\":{cached},\"output_tokens\":{output}}}}}\n"
        )
    }

    /// A stop that arrives once `path` exists, looked for every 10 ms.
    async fn stop_when(path: PathBuf) {
        stop_once(move || path.exists()).await;
    }

    /// Both calls' ends, `newer` begun once `older` has `begun`. Fails if the
    /// older call ends before its start is seen: the newer one would wait for
    /// that start for ever.
    async fn begun_first<T: std::fmt::Debug>(
        older: impl Future<Output = T>,
        begun: impl Future<Output = ()>,
        newer: impl Future<Output = T>,
    ) -> (T, T) {
        let mut older = std::pin::pin!(older);
        tokio::select! {
            biased;
            ended = &mut older => panic!("the older call ended before it began: {ended:?}"),
            () = begun => {}
        }
        tokio::join!(older, newer)
    }

    #[test]
    #[should_panic(expected = "the older call ended before it began: 1")]
    fn a_call_that_ends_before_it_begins_keeps_no_other_waiting() {
        let ends = std::pin::pin!(begun_first(
            std::future::ready(1),
            std::future::pending(),
            std::future::ready(2),
        ));
        // Asked once, so a helper that waits here fails the test.
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(ends.poll(&mut context).is_ready(), "it waits");
    }

    /// A stop that arrives once `ready` holds, looked for every 10 ms.
    async fn stop_once(ready: impl Fn() -> bool) {
        std::future::poll_fn(move |context| {
            if ready() {
                return std::task::Poll::Ready(());
            }
            let waker = context.waker().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(10));
                waker.wake();
            });
            std::task::Poll::Pending
        })
        .await;
    }

    impl Setup {
        /// The fake Codex's events after its thread: `events`.
        fn usage(&self, events: &str) {
            fs::write(self.record.with_extension("usage"), events).expect("usage");
        }

        /// A fake Claude whose result answers `text` between the markers,
        /// with 30 cache writes, 20 of them for an hour.
        fn fake_metered_claude(&self, text: &str) {
            let result = json!({"type": "result", "subtype": "success", "is_error": false,
                "result": format!("<<<IMPLEMENT-EPIC-ANSWER\n{text}\nIMPLEMENT-EPIC-ANSWER>>>"),
                "session_id": OPUS_SESSION,
                "usage": {"input_tokens": 5, "cache_read_input_tokens": 7,
                    "cache_creation_input_tokens": 30,
                    "cache_creation": {"ephemeral_1h_input_tokens": 20}, "output_tokens": 4}});
            self.claude_says(Reply::says(result.to_string()));
        }

        /// The call's outcome in `run`, stopped by `stop`.
        fn outcome_in(
            &self,
            run: &Run,
            args: &ReviewCliArgs,
            stop: impl std::future::Future<Output = ()> + Send,
        ) -> Result<Outcome, String> {
            let limits = cli_limits(|_| None).expect("limits");
            let path = format!("{}:/usr/bin:/bin", self.bin.display());
            let environment = [(ChildEnvironment::Path, OsString::from(path))];
            let pins = super::super::spied_clis::known_pins();
            let setup = CallSetup {
                runner: &*self.programs,
                pins: &pins,
                limits: &limits,
                environment: &environment,
                codex_env_key: false,
                codex_route: larch_core::accounts::AccountRoute::Login,
                account: None,
            };
            block_on(review_cli(self.world.dyn_forge(), run, args, &setup, stop))
        }

        /// The usage rows of `dir`, each by column name.
        fn rows_of(dir: &Path) -> Vec<BTreeMap<String, String>> {
            let text = fs::read_to_string(dir.join("cli-usage.tsv")).unwrap_or_default();
            let mut lines = text.lines();
            let header: Vec<&str> = lines
                .next()
                .map_or_default(|line| line.split('\t').collect());
            lines
                .map(|line| {
                    header
                        .iter()
                        .zip(line.split('\t'))
                        .map(|(name, cell)| ((*name).to_owned(), cell.to_owned()))
                        .collect()
                })
                .collect()
        }

        /// The comments' bodies on `pr`, less the Codex totals'.
        fn round_bodies(&self, pr: &str) -> Vec<String> {
            self.bodies(pr)
                .into_iter()
                .filter(|body| !body.starts_with("<!-- implement-epic:s1:usage-"))
                .collect()
        }

        /// The step's usage rows, each by column name.
        fn rows(&self) -> Vec<BTreeMap<String, String>> {
            Self::rows_of(&self.dir())
        }

        /// Another run of the epic on the same forge, a successor session's,
        /// with the same steps and no file of run A.
        fn successor(&self, name: &str) -> Run {
            let dir = self.world.scratch().join(name);
            fs::create_dir_all(dir.join("steps")).expect("run b");
            let run = Run { dir };
            for name in ["epic", "protocol"] {
                run.write(name, &self.run.read(name)).expect("copied");
            }
            run.write("session", "2 20260102T000000Z\n")
                .expect("session");
            run.save_table(&self.run.table().expect("table"))
                .expect("table");
            run
        }

        /// A [`Self::successor`] that `continuation-read` carried the step's
        /// files into.
        fn continued(&self, name: &str) -> Run {
            let run = self.successor(name);
            for run in [&self.run, &run] {
                run.write("run.tsv", &format!("epic\t{}\n", run.epic()))
                    .expect("run.tsv");
            }
            let text = format!(
                "#### Where the run stands\nBlocked.\n#### First\nCarry {}.\n#### Instructions\nnone.\n",
                self.dir().display()
            );
            let file = self.world.scratch().join("next.md");
            fs::write(&file, text).expect("continuation");
            carrying::read(&run.dir, Some(&file)).expect("carried");
            run
        }

        /// Whether the forge refuses posts and reads no comments.
        fn forge_down(&self, down: bool) {
            let mut state = self.world.forge.state();
            state.denied.clear();
            state.failing.clear();
            if down {
                state.denied.insert("post_comment".to_owned());
                state.failing.insert("comments".to_owned());
            }
        }

        /// The answer `file` in `run`, still owed, holds the next round and the
        /// gate, which name the call that posts it.
        fn held_for(&self, run: &Run, file: &str) {
            set_test_forge(Some(self.world.forge.clone()));
            let why = round_review(&RoundFetchArgs {
                run: run.dir.clone(),
                step: "s1".to_owned(),
                prs: self.prs.to_vec(),
            })
            .map(drop)
            .expect_err("held");
            assert!(why.contains(file), "{why}");
            assert!(why.contains("the same `review-cli` call"), "{why}");
            let verdict = reviewed(&ReviewedArgs {
                run: run.dir.clone(),
                step: "s1".to_owned(),
                prs: self.prs.to_vec(),
                heads: vec![self.head("low"), self.head("up")],
                merged: Vec::new(),
                fetch: false,
            })
            .expect("a verdict");
            assert!(
                verdict
                    .lines
                    .concat()
                    .contains(&format!("the post of {file}")),
                "{:?}",
                verdict.lines
            );
        }

        /// Fetch the step's round files of the first PR into `run`.
        fn fetch_into(&self, run: &Run) -> Vec<String> {
            let outcome = round_fetch(&RoundFetchArgs {
                run: run.dir.clone(),
                step: "s1".to_owned(),
                prs: vec![self.prs[0].clone()],
            })
            .expect("fetch");
            outcome.lines
        }
    }

    /// The tokens of a row: input, cache read, cache write, output, 1-hour
    /// writes.
    fn tokens(row: &BTreeMap<String, String>) -> [&str; 5] {
        [
            "input",
            "cache_read",
            "cache_write",
            "output",
            "cache_write_1h",
        ]
        .map(|name| row[name].as_str())
    }

    /// #9183 acceptance 1: a review by Codex, Cursor and Opus leaves three
    /// `ok` rows with the transport's tokens, Opus's 1-hour writes apart,
    /// billed by subscription, subscription and metered; Codex keeps its
    /// thread's total.
    #[test]
    fn a_review_by_the_panel_leaves_a_row_per_call() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let review = setup.args(&clone, "review", "1");
            assert_eq!(last(&setup.outcome(&review)), "wrote findings-1-codex.md");
            let none = format!(
                "{}\nresult: none\nblocking: 0   not blocking: 0",
                setup.heads_line()
            );
            setup.fake_cursor(&none);
            setup.fake_metered_claude(&none);
            for cli in ["cursor", "opus"] {
                let outcome = setup.outcome(&ReviewCliArgs {
                    cli: Some(cli.to_owned()),
                    ..setup.args(&clone, "review", "1")
                });
                assert_eq!(
                    last(&outcome),
                    format!("wrote findings-1-{cli}.md"),
                    "{:?}",
                    outcome.lines
                );
            }
            let rows = setup.rows();
            let seen: Vec<[&str; 4]> = rows
                .iter()
                .map(|row| {
                    ["reviewer", "status", "billing", "model"].map(|name| row[name].as_str())
                })
                .collect();
            assert_eq!(
                seen,
                [
                    ["codex", "ok", "subscription", "gpt-6.3-astra"],
                    ["cursor", "ok", "subscription", "composer-2.5"],
                    ["opus", "ok", "metered", "claude-opus-5-6"],
                ]
            );
            assert_eq!(tokens(&rows[0]), ["6", "4", "0", "3", "0"]);
            assert_eq!(tokens(&rows[2]), ["5", "7", "30", "4", "20"]);
            let total = one_turn_total("review", "1", 1);
            assert_eq!(
                read(&setup.dir(), &total),
                format!("{}\n", total_line(THREAD, &ONE_TURN))
            );
        }
    }

    /// #9183 acceptance 2: a failed call and its retry leave two rows.
    #[test]
    fn a_failed_call_and_its_retry_leave_two_rows() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            setup.answer("no heads\nblocking: 0   not blocking: 0");
            let outcome = setup.outcome(&setup.args(&clone, "review", "1"));
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            fs::remove_file(setup.record.with_extension("answer")).expect("answer");
            let retry = ReviewCliArgs {
                attempt: Some("2".to_owned()),
                ..setup.args(&clone, "review", "1")
            };
            assert_eq!(last(&setup.outcome(&retry)), "wrote findings-1-codex.md");
            let rows: Vec<[String; 2]> = setup
                .rows()
                .iter()
                .map(|row| [row["attempt"].clone(), row["status"].clone()])
                .collect();
            assert_eq!(
                rows,
                [
                    ["1".to_owned(), "failed".to_owned()],
                    ["2".to_owned(), "ok".to_owned()]
                ]
            );
            assert!(setup.dir().join(one_turn_total("review", "1", 1)).is_file());
            assert!(setup.dir().join(one_turn_total("review", "1", 2)).is_file());
        }
    }

    /// #9183 acceptance 3: a call stopped while its CLI runs, after one
    /// Codex turn, leaves one `stopped` row with that turn's tokens and
    /// exits 143.
    #[test]
    fn a_call_stopped_while_its_cli_runs_still_gets_its_row() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let mut args = setup.args(&clone, "review", "1");
            args.post = Some(setup.prs[0].clone());
            let turned = setup.world.scratch().join("turned");
            let at_turn = turned.clone();
            setup.hook(move |_| {
                fs::write(&at_turn, "").expect("turned");
                let started = json!({"type": "thread.started", "thread_id": THREAD});
                let printed = format!("{started}\n{}", turn(10, 4, 3));
                std::future::ready(Some(Reply::runs_on(printed)))
            });
            let outcome = setup
                .outcome_in(&setup.run, &args, stop_when(turned))
                .expect("a call");
            assert_eq!(outcome.code, 143, "{:?}", outcome.lines);
            assert_eq!(last(&outcome), "stopped");
            let calls = fs::read_to_string(setup.record.with_extension("args")).expect("calls");
            assert_eq!(calls.lines().count(), 1, "{calls}");
            let rows = setup.rows();
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert_eq!(rows[0]["status"], "stopped");
            assert_eq!(tokens(&rows[0]), ["6", "4", "0", "3", "0"]);
            let total = one_turn_total("review", "1", 1);
            assert!(
                outcome.lines.contains(&format!("posted {total}")),
                "the total is posted after the row: {:?}",
                outcome.lines
            );
            assert!(!setup.dir().join("findings-1-codex.md").exists());
        }
    }

    /// #9183 acceptance 3: a stop that arrives while the row is written is
    /// taken after the row, once. The signals are caught from before the
    /// CLI starts, so no signal cuts the count or the row's write short.
    #[test]
    fn a_stop_at_the_row_leaves_one_row() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let args = setup.args(&clone, "review", "1");
            let answer = clone.join(".git/scratch/review-review-1-codex-1-call1.out/answer.md");
            let outcome = setup
                .outcome_in(&setup.run, &args, stop_when(answer))
                .expect("a call");
            assert_eq!(outcome.code, 143, "{:?}", outcome.lines);
            assert_eq!(last(&outcome), "stopped");
            assert_eq!(setup.statuses(), ["ok"]);
            assert!(setup.dir().join("findings-1-codex.md").is_file());
        }
    }

    /// #9183: a stop that arrives during a post is taken once the post is
    /// done, and the call exits 143. One during the Codex total's post
    /// keeps the answer unposted; one during the answer's post lets it
    /// finish.
    #[test]
    fn a_stop_during_a_post_is_taken_after_it() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let pr = setup.prs[0].clone();
            let posted = |name: String| {
                let forge = setup.world.forge.clone();
                let pr = pr.clone();
                move || {
                    forge.state().changes[&pr]
                        .comments
                        .iter()
                        .any(|comment| comment.body.contains(&name))
                }
            };
            let mut args = setup.args(&clone, "review", "1");
            args.post = Some(pr.clone());
            let total = one_turn_total("review", "1", 1);
            let outcome = setup
                .outcome_in(&setup.run, &args, stop_once(posted(total.clone())))
                .expect("a call");
            assert_eq!(outcome.code, 143, "{:?}", outcome.lines);
            assert_eq!(
                outcome.lines[2..],
                [format!("posted {total}"), "stopped".to_owned()]
            );
            assert!(setup.dir().join("findings-1-codex.md").is_file());
            assert_eq!(setup.bodies(&pr).len(), 1, "the Codex total alone");

            let mut args = setup.args(&clone, "review", "2");
            args.post = Some(pr.clone());
            let file = "findings-2-codex.md";
            let outcome = setup
                .outcome_in(&setup.run, &args, stop_once(posted(file.to_owned())))
                .expect("a call");
            assert_eq!(outcome.code, 143, "{:?}", outcome.lines);
            assert_eq!(
                outcome.lines[outcome.lines.len() - 3..],
                [
                    format!("posted {file}"),
                    format!("same {file}"),
                    "stopped".to_owned()
                ]
            );
            assert_eq!(setup.statuses(), ["ok", "ok"]);
        }
    }

    /// #9183 acceptance 4: a call in run A keeps and posts its thread's
    /// total; a successor in run B fetches it with the session, and its
    /// resumed call counts only its own tokens. Two calls of one round and attempt keep two
    /// files and two comments, both fetched, and a third call counts its
    /// own tokens past the higher.
    #[test]
    fn a_codex_thread_is_counted_once_across_runs_on_github() {
        codex_thread_counted(ForgeKind::GitHub);
    }

    #[test]
    fn a_codex_thread_is_counted_once_across_runs_on_gitlab() {
        codex_thread_counted(ForgeKind::GitLab);
    }

    fn codex_thread_counted(kind: ForgeKind) {
        let setup = setup(kind);
        let clone = setup.clone();
        let pr = setup.prs[0].clone();
        let first = one_turn_total("review", "1", 1);
        setup.prepare_codex(true);

        let run_b = setup.successor("run-b");
        let fetched = setup.fetch_into(&run_b);
        assert!(fetched.contains(&format!("fetched {first}")), "{fetched:?}");
        // The thread's running total: run A's turn, then 10 in, 5 read
        // and 4 out of its own.
        setup.usage(&turn(25, 9, 7));
        let mut check = setup.args(&clone, "check", "2");
        let heads = setup.heads_line();
        check.findings = Some(findings_at(&run_b, &heads, "## 1. blocking: one\n"));
        check.post = Some(pr.clone());
        let outcome = setup
            .outcome_in(&run_b, &check, std::future::pending())
            .expect("a resumed call");
        assert_eq!(
            last(&outcome),
            "wrote findings-2-codex.md",
            "{:?}",
            outcome.lines
        );
        let b_dir = run_b.step_dir("s1").expect("step");
        let rows = Setup::rows_of(&b_dir);
        assert_eq!(tokens(&rows[0]), ["10", "5", "0", "4", "0"]);
        let total = PanelUsage {
            input: 16,
            cache_read: 9,
            output: 7,
            ..PanelUsage::default()
        };
        let second = total_name("check", "2", 1, &total);
        assert!(
            outcome.lines.contains(&format!("posted {second}")),
            "{:?}",
            outcome.lines
        );

        // A call of the same round and attempt again, with a higher
        // total: a second file and a second comment.
        fs::remove_file(b_dir.join("findings-2-codex.md")).expect("again");
        setup.usage(&turn(31, 9, 9));
        let outcome = setup
            .outcome_in(&run_b, &check, std::future::pending())
            .expect("a call repeated");
        assert_eq!(
            last(&outcome),
            "wrote findings-2-codex.md",
            "{:?}",
            outcome.lines
        );
        let higher = PanelUsage {
            input: 22,
            cache_read: 9,
            output: 9,
            ..PanelUsage::default()
        };
        let repeated = total_name("check", "2", 1, &higher);
        assert_ne!(repeated, second);
        let totals = setup
            .bodies(&pr)
            .iter()
            .filter(|body| body.contains("<!-- implement-epic:s1:usage-check-2-codex-1-"))
            .count();
        assert_eq!(totals, 2, "two comments of one round and attempt");

        // Run C fetches both and counts a third call past the higher.
        let run_c = setup.successor("run-c");
        let panel = PanelArgs {
            run: run_c.dir.clone(),
            step: "s1".to_owned(),
            add: Vec::new(),
        };
        assert_eq!(lines(steps::panel(&panel)), ["panel codex sonnet"]);
        let fetched = setup.fetch_into(&run_c);
        for name in [&second, &repeated] {
            assert!(fetched.contains(&format!("fetched {name}")), "{fetched:?}");
        }
        if kind == ForgeKind::GitLab {
            return;
        }
        setup.usage(&turn(33, 10, 10));
        let outcome = setup
            .outcome_in(
                &run_c,
                &setup.args(&clone, "review", "3"),
                std::future::pending(),
            )
            .expect("a third call");
        assert_eq!(last(&outcome), "wrote findings-3-codex.md");
        let rows = Setup::rows_of(&run_c.step_dir("s1").expect("step"));
        assert_eq!(tokens(&rows[0]), ["1", "1", "0", "1", "0"]);
    }

    /// #9455: a thread whose total larch 58.1.2 posted, its input holding
    /// the cache writes, is resumed: the call counts only its own tokens,
    /// each kind once, and its row and total keep that form on disk.
    #[test]
    fn an_older_codex_total_is_resumed_by_its_own_tokens() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let outcome = setup.outcome(&setup.args(&clone, "review", "1"));
            assert_eq!(last(&outcome), "wrote findings-1-codex.md");
            fs::remove_file(setup.dir().join(one_turn_total("review", "1", 1))).expect("total");
            // Thread so far: 1000 in, 400 of them read and 500 written.
            fs::write(
                setup.dir().join("usage-review-1-codex-1-0123456789ab.md"),
                format!("{THREAD}\t600\t400\t500\t30\t0\n"),
            )
            .expect("an older total");
            // Then 1100 in, 900 read, 150 written and 20 out of its own.
            setup.usage(
                "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":2100,\"cached_input_tokens\":1300,\"cache_write_input_tokens\":650,\"output_tokens\":50}}\n",
            );
            let outcome = setup.outcome(&setup.args(&clone, "review", "2"));
            assert_eq!(
                last(&outcome),
                "wrote findings-2-codex.md",
                "{:?}",
                outcome.lines
            );
            let text = read(&setup.dir(), "cli-usage.tsv");
            let rows = parse_usage("u", &text).expect("rows");
            assert_eq!(
                rows[1].usage,
                PanelUsage {
                    input: 50,
                    cache_read: 900,
                    cache_write: 150,
                    output: 20,
                    ..PanelUsage::default()
                }
            );
            assert_eq!(tokens(&setup.rows()[1]), ["200", "900", "150", "20", "0"]);
            let total = PanelUsage {
                input: 150,
                cache_read: 1300,
                cache_write: 650,
                output: 50,
                ..PanelUsage::default()
            };
            assert_eq!(
                read(&setup.dir(), &total_name("review", "2", 1, &total)),
                format!("{THREAD}\t800\t1300\t650\t50\t0\n")
            );
        }
    }

    /// #9794: a total that can't be written leaves the answer, and a charge
    /// that is unknown, not zero: the thread's next total holds those tokens.
    #[test]
    fn a_total_that_cannot_be_written_leaves_the_charge_unknown() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let blocked = setup.dir().join(one_turn_total("review", "1", 1));
            let made = blocked.clone();
            setup.meanwhile(move || fs::create_dir(&made).expect("in the way"));
            let outcome = setup.outcome(&setup.args(&clone, "review", "1"));
            assert_eq!(last(&outcome), "wrote findings-1-codex.md");
            assert!(
                outcome.lines.iter().any(|line| {
                    line.starts_with("unrecorded the Codex total usage-review-1-codex-1-")
                        && line.ends_with("is no regular file")
                }),
                "{:?}",
                outcome.lines
            );
            assert_eq!(tokens(&setup.rows()[0]), ["≥0"; 5]);
            assert_eq!(setup.statuses(), ["ok"]);
            let why = setup
                .outcome_in(
                    &setup.run,
                    &setup.args(&clone, "review", "2"),
                    std::future::pending(),
                )
                .expect_err("an unread baseline");
            assert!(why.starts_with(&blocked.display().to_string()), "{why}");
            assert_eq!(setup.rows().len(), 1, "no call");
        }
    }

    /// The run's CLI costs at the shipped prices.
    fn priced(setup: &Setup) -> CliCosts {
        let table = PriceTable::shipped().expect("prices");
        cli_costs(&setup.run, &Pricing::Table(table)).expect("priced")
    }

    /// The records of started calls in the step's directory `dir`.
    fn records_in(dir: &Path) -> Vec<PathBuf> {
        listed(dir)
            .into_iter()
            .filter(|name| name.starts_with(".cli-call-"))
            .map(|name| dir.join(name))
            .collect()
    }

    fn records(setup: &Setup) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = fs::read_dir(setup.dir())
            .expect("the step directory")
            .map(|entry| entry.expect("entry").path())
            .filter(|path| path.to_string_lossy().contains("/.cli-"))
            .collect();
        paths.sort();
        paths
    }

    /// #9794 acceptance 1: a row that can't be appended leaves the answer and
    /// a gap in the price, and a later pricing records it once, no CLI called.
    #[test]
    fn a_row_that_was_not_appended_is_recorded_later_once() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let usage = setup.dir().join("cli-usage.tsv");
            fs::create_dir(&usage).expect("a directory at the file's path");
            let outcome = setup.outcome(&setup.args(&clone, "review", "1"));
            assert_eq!(last(&outcome), "wrote findings-1-codex.md");
            for _ in 0..2 {
                let costs = priced(&setup);
                // The record gives its charge, and its ended-call file no gap.
                assert_eq!(costs.rows.len(), 1);
                assert_eq!((costs.rows[0].input, costs.rows[0].output), (6, 3));
                assert_eq!(costs.gaps.len(), 2, "{:?}", costs.gaps);
                assert!(
                    costs.gaps[0].starts_with(
                        "the panel's calls: the usage of the call cli:s1:review:1:codex:1:ok assignment "
                    ),
                    "{:?}",
                    costs.gaps
                );
            }
            // A model with no price stops it, its row in the file or not.
            let record = &records(&setup)[0];
            let text = fs::read_to_string(record).expect("record");
            let model = text.split('\t').nth(5).expect("model");
            let unpriced = text
                .replace(model, "gpt-0.1-unpriced")
                .replace("subscription", "metered");
            fs::write(record, unpriced).expect("record");
            let table = PriceTable::shipped().expect("prices");
            let stopped = cli_costs(&setup.run, &Pricing::Table(table)).map(|_| ());
            let why = stopped.expect_err("unpriced");
            assert!(why.contains("gpt-0.1-unpriced"), "{why}");
            fs::write(record, text).expect("record");
            fs::remove_dir(&usage).expect("removed");
            for _ in 0..2 {
                let costs = priced(&setup);
                assert_eq!(costs.gaps, [""; 0]);
                assert_eq!(costs.rows.len(), 1);
                assert!(costs.rows[0].cost.is_known());
                assert_eq!(tokens(&setup.rows()[0]), ["6", "4", "0", "3", "0"]);
            }
            assert_eq!(records(&setup), [] as [PathBuf; 0]);
        }
    }

    /// #9794 acceptance 2: a call under way is shown as such; one whose
    /// process ended without a word is a charge unknown; a CLI refused before
    /// it ran leaves nothing; and no CLI runs without a record of its start.
    #[test]
    fn a_call_is_under_way_lost_or_never_launched() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        let args = setup.args(&clone, "review", "1");
        let kept = setup.record.with_extension("kept");
        let (from, to) = (setup.dir(), kept.clone());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let priced_once = seen.clone();
        setup.hook(move |_| {
            let started = records_in(&from);
            fs::copy(&started[0], &to).expect("the record");
            let priced_once = priced_once.clone();
            async move {
                until_seen("pricing", || !priced_once.lock().expect("seen").is_empty()).await;
                None
            }
        });
        let (dir, ready, look) = (setup.dir(), kept.clone(), seen.clone());
        let pricing_meanwhile = stop_once(move || {
            if ready.exists() {
                look.lock().expect("seen").push(settle(&dir).under_way);
            }
            false
        });
        let outcome = setup
            .outcome_in(&setup.run, &args, pricing_meanwhile)
            .expect("the call");
        assert_eq!(last(&outcome), "wrote findings-1-codex.md");
        let path = setup.dir().join(".cli-call-1-1-1");
        let key = "cli:s1:review:1:codex:1:lost";
        let under_way = seen.lock().expect("seen").first().cloned().expect("seen");
        assert_eq!(under_way.len(), 1);
        assert!(
            under_way[0].starts_with(&format!("{key} assignment ")),
            "{under_way:?}"
        );
        assert_eq!(records(&setup), [] as [PathBuf; 0]);

        // The very record the call held, its process gone.
        fs::copy(&kept, &path).expect("a record left");
        let held = HeldFile::lock(fs::File::open(&path).expect("record")).expect("held");
        let costs = priced(&setup);
        assert_eq!((costs.under_way, costs.gaps.len()), (under_way, 0));
        assert_eq!(costs.rows.len(), 1);
        drop(held);
        for _ in 0..2 {
            let costs = priced(&setup);
            assert_eq!((costs.under_way.len(), costs.gaps.len()), (0, 0));
            assert_eq!(costs.rows.len(), 2);
            assert_eq!(tokens(&setup.rows()[1]), ["≥0"; 5]);
        }
        assert_eq!(setup.statuses(), ["ok", "lost"]);
        assert_eq!(records(&setup), [] as [PathBuf; 0]);

        // A start that can't be recorded starts no CLI.
        fs::remove_file(setup.record.with_extension("started")).expect("removed");
        let dir = setup.dir();
        let mode = move |mode| fs::set_permissions(&dir, fs::Permissions::from_mode(mode));
        // Looked at last just before the start is recorded.
        let read_only = mode.clone();
        let blocked = stop_once(move || {
            read_only(0o555).expect("read-only");
            false
        });
        let next = setup.args(&clone, "review", "2");
        let refused = setup.outcome_in(&setup.run, &next, blocked);
        mode(0o755).expect("writable");
        let why = refused.expect_err("no start recorded");
        assert!(
            why.starts_with("the call's start could not be recorded, so no CLI ran: "),
            "{why}"
        );
        assert!(!setup.started(), "a CLI started");
        assert_eq!(setup.rows().len(), 2);
    }

    /// #9794: a reviewer's own check and one it stands in for, outstanding at
    /// once with equal times, are told apart and keep a row each.
    #[test]
    fn an_own_and_a_substitutes_outstanding_checks_are_two_calls() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        let kept = setup.record.with_extension("kept");
        fs::create_dir(&kept).expect("kept");
        let (from, to) = (setup.dir(), kept.clone());
        setup.meanwhile(move || {
            for record in records_in(&from) {
                fs::copy(&record, to.join(record.file_name().expect("a name"))).expect("kept");
            }
        });
        let mut args = setup.args(&clone, "check", "2");
        args.findings = Some(setup.raised_by_both(&["## 1. blocking: one"]));
        args.before = Some(format!("{},{}", setup.head("low"), setup.head("up")));
        setup.outcome(&args);
        args.for_cli = Some("cursor".to_owned());
        setup.outcome(&args);
        let mut held = Vec::new();
        for entry in fs::read_dir(&kept).expect("kept") {
            let path = entry.expect("entry").path();
            let text = fs::read_to_string(&path).expect("record");
            let mut cells: Vec<&str> = text.split('\t').collect();
            cells[12] = "2026-01-01T00:00:00Z";
            cells[13] = "2026-01-01T00:00:00Z";
            let record = setup.dir().join(path.file_name().expect("name"));
            fs::write(&record, cells.join("\t")).expect("record");
            let file = fs::File::open(&record).expect("record");
            held.push(HeldFile::lock(file).expect("held"));
        }
        let mut under_way = priced(&setup).under_way;
        under_way.sort_by_key(|call| call.ends_with(" for cursor"));
        let [own, stood] = under_way.as_slice() else {
            panic!("two calls: {under_way:?}");
        };
        assert!(!own.contains(" for "), "{own}");
        assert!(stood.ends_with(" for cursor"), "{stood}");
        for call in [own, stood] {
            assert!(
                call.starts_with("cli:s1:check:2:codex:1:lost assignment "),
                "{call}"
            );
        }
        drop(held);
        for _ in 0..2 {
            assert_eq!(priced(&setup).gaps, [""; 0]);
            assert_eq!(setup.statuses(), ["ok", "ok", "lost", "lost"]);
        }
    }

    /// #9794 behavior 6: an ended call with neither its row nor its record is a
    /// gap, whether or not the usage file is there.
    #[test]
    fn an_ended_call_with_no_row_is_a_gap() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.outcome(&setup.args(&clone, "review", "1"));
        assert_eq!(priced(&setup).gaps, [""; 0]);
        let usage = setup.dir().join("cli-usage.tsv");
        let text = fs::read_to_string(&usage).expect("usage");
        let header = text.lines().next().expect("header");
        for left in [Some(format!("{header}\n")), None] {
            match left {
                Some(text) => fs::write(&usage, text).expect("usage"),
                None => fs::remove_file(&usage).expect("removed"),
            }
            let gaps = priced(&setup).gaps;
            assert_eq!(gaps.len(), 1, "{gaps:?}");
            assert!(
                gaps[0].starts_with("the panel's calls: no usage is recorded of codex's call for codex in round 1, attempt 1, started "),
                "{gaps:?}"
            );
        }
    }

    /// #9794: a step directory that can't be listed may hide a baseline, so
    /// the pricing has a gap and no Codex is launched.
    #[test]
    fn a_step_directory_that_cannot_be_listed_is_a_gap_and_a_refusal() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.outcome(&setup.args(&clone, "review", "1"));
        fs::remove_file(setup.record.with_extension("started")).expect("removed");
        let dir = setup.dir();
        let mode = move |mode| fs::set_permissions(&dir, fs::Permissions::from_mode(mode));
        mode(0o300).expect("unlisted");
        let costs = priced(&setup);
        let unlisted = mode.clone();
        let blocked = stop_once(move || {
            unlisted(0o300).expect("unlisted");
            false
        });
        mode(0o755).expect("listed");
        assert_eq!(costs.rows.len(), 1);
        assert!(
            costs.gaps[0].starts_with("the panel's calls: which calls are outstanding is unread: "),
            "{:?}",
            costs.gaps
        );
        let refused = setup.outcome_in(&setup.run, &setup.args(&clone, "review", "2"), blocked);
        mode(0o755).expect("listed");
        let why = refused.expect_err("an unread baseline");
        assert!(why.starts_with(&setup.dir().display().to_string()), "{why}");
        assert!(!setup.started(), "a CLI started");
    }

    /// #9794 acceptance 3 and 4: a stream cut before its usage charges an
    /// unknown amount and no baseline, so the next whole total counts those
    /// tokens once; a total that fell charges an unknown amount; a new thread
    /// starts its own count; a failure before any turn is a known zero.
    #[test]
    fn an_incomplete_count_loses_and_doubles_no_tokens() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        let round = |n: &str| setup.outcome(&setup.args(&clone, "review", n));
        // Usage within the kept part, then more past it, then the last.
        let item = format!(
            "{{\"type\":\"item.completed\",\"item\":{{\"type\":\"x\",\"text\":\"{}\"}}}}\n",
            "x".repeat(5 * 1024 * 1024)
        );
        setup.usage(&format!("{}{item}{}", turn(10, 0, 1), turn(100, 0, 10)));
        assert_eq!(last(&round("1")), "wrote findings-1-codex.md");
        setup.usage(&turn(150, 0, 15));
        assert_eq!(last(&round("2")), "wrote findings-2-codex.md");
        setup.usage(&turn(120, 0, 12));
        assert_eq!(last(&round("3")), "wrote findings-3-codex.md");
        // A whole turn that reports zeros fell too.
        setup.usage(&turn(0, 0, 0));
        assert_eq!(last(&round("4")), "wrote findings-4-codex.md");
        setup.usage(&turn(160, 0, 16));
        assert_eq!(last(&round("5")), "wrote findings-5-codex.md");
        assert_eq!(
            counts(&setup),
            [
                ["≥0", "≥0"],
                ["150", "15"],
                ["≥0", "≥0"],
                ["≥0", "≥0"],
                ["10", "1"],
            ]
        );
    }

    #[test]
    fn a_failure_counts_nothing_and_a_new_thread_its_whole_first_total() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        let round = |n: &str| setup.outcome(&setup.args(&clone, "review", n));
        setup.usage(&turn(160, 0, 16));
        assert_eq!(last(&round("5")), "wrote findings-5-codex.md");
        // A failure before any turn, in the thread that has a baseline.
        setup.exits("codex", 1, "no such model");
        assert_eq!(last(&round("6")), "failed exit 1: no such model");
        // A new thread reports its first total, all of it its own.
        setup.fake_codex();
        fs::remove_file(setup.dir().join("session-codex.md")).expect("removed");
        fs::write(
            setup.record.with_extension("thread"),
            "0199a213-81c0-7800-8aa1-000000000000",
        )
        .expect("thread");
        setup.usage(&turn(120, 0, 12));
        assert_eq!(last(&round("7")), "wrote findings-7-codex.md");
        assert_eq!(counts(&setup), [["160", "16"], ["0", "0"], ["120", "12"]]);
    }

    /// The input and the output tokens of each call's row.
    fn counts(setup: &Setup) -> Vec<[String; 2]> {
        let rows = setup.rows();
        rows.iter()
            .map(|row| [row["input"].clone(), row["output"].clone()])
            .collect()
    }

    /// #9783 acceptance 1: a reviewer's own check and one it stands in for
    /// keep both stages, answers and usage rows.
    #[test]
    fn an_own_and_a_substitutes_check_keep_both_calls() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let mut args = setup.args(&clone, "check", "2");
            args.findings = Some(setup.raised_by_both(&["## 1. blocking: one"]));
            args.before = Some(format!("{},{}", setup.head("low"), setup.head("up")));
            let own = setup.outcome(&args);
            assert_eq!(last(&own), "wrote findings-2-codex.md");
            args.for_cli = Some("cursor".to_owned());
            let stood = setup.outcome(&args);
            assert_eq!(last(&stood), "wrote findings-2-cursor.md");
            for name in [
                "review-check-2-codex-1",
                "review-check-2-codex-1-for-cursor",
            ] {
                let dir = stage(&clone, name);
                assert!(dir.join("findings.md").is_file(), "{name}");
                let mode = fs::metadata(&dir).expect("stage").permissions().mode();
                assert_eq!(mode & 0o777, 0o700);
                let out = stage(&clone, &format!("{name}.out"));
                assert!(read(&out, "answer.md").contains("settled: 1"));
            }
            assert_eq!(setup.statuses(), ["ok", "ok"]);
        }
    }

    /// #9783 acceptance 2: overlapping resumes run one at a time, each
    /// counted from its own start; calls of two reviewers still overlap.
    #[test]
    fn overlapping_resumes_are_kept_apart_and_counted_once() {
        for kind in GITHUB {
            let setup = setup(kind);
            let (one, two, three) = (setup.clone(), setup.clone(), setup.clone());
            setup.usage(&turn(100, 0, 0));
            let first = setup.outcome(&setup.args(&one, "review", "1"));
            assert_eq!(last(&first), "wrote findings-1-codex.md");
            // Each resume reports a total of its own and shows its overlap.
            let mark = setup.record.with_extension("busy");
            let usage = setup.record.with_extension("usage");
            let totals = setup.record.with_extension("totals");
            let (low, high) = (turn(150, 0, 0), turn(180, 0, 0));
            let (busy, other) = (mark.clone(), mark.with_extension("other"));
            let twice = mark.with_extension("twice");
            let overlapped = twice.clone();
            let before = test_waits();
            setup.hook(move |_| {
                if fs::create_dir(&busy).is_err() {
                    fs::write(&overlapped, "").expect("twice");
                }
                let text = fs::read_to_string(&totals).unwrap_or_default();
                fs::write(&totals, format!("{text}x\n")).expect("totals");
                let total = if text.is_empty() { &low } else { &high };
                fs::write(&usage, total).expect("usage");
                let (busy, other) = (busy.clone(), other.clone());
                async move {
                    until_another_waits(before).await;
                    until_seen("Cursor call", || other.exists()).await;
                    fs::remove_dir(&busy).expect("free");
                    None
                }
            });
            setup.fake_cursor(&format!(
                "{}\nresult: none\nblocking: 0   not blocking: 0",
                setup.heads_line()
            ));
            // Cursor's call ends only while a Codex one runs, and frees it.
            let (seen, other) = (mark.clone(), mark.with_extension("other"));
            setup.programs.first("cursor", move || {
                let (mark, other) = (seen.clone(), other.clone());
                async move {
                    until_seen("Codex call", || mark.exists()).await;
                    fs::write(&other, "").expect("other");
                }
            });
            let limits = cli_limits(|_| None).expect("limits");
            let path = format!("{}:/usr/bin:/bin", setup.bin.display());
            let environment = [(ChildEnvironment::Path, OsString::from(path))];
            let pins = super::super::spied_clis::known_pins();
            let with = CallSetup {
                runner: &*setup.programs,
                pins: &pins,
                limits: &limits,
                environment: &environment,
                codex_env_key: false,
                codex_route: larch_core::accounts::AccountRoute::Login,
                account: None,
            };
            for owner in ["vote-1-1-owner.md", "vote-1-2-owner.md"] {
                setup.step_file(owner, "heads: x\n");
            }
            let thread = setup.dir().join("thread-1.md");
            fs::write(&thread, "## 1. contested: one\nfix 1a (codex-1): do it\n").expect("thread");
            let vote = |clone: &Path, cli: &str, round: &str| {
                let mut args = setup.args(clone, "discuss", round);
                args.cli = Some(cli.to_owned());
                args.thread = Some(thread.clone());
                args
            };
            let (a, b) = (vote(&one, "codex", "1-1"), vote(&two, "codex", "1-2"));
            let mut c = setup.args(&three, "review", "1");
            c.cli = Some("cursor".to_owned());
            let call = |args| {
                let forge = setup.world.dyn_forge();
                review_cli(forge, &setup.run, args, &with, std::future::pending())
            };
            let ended = block_on(async { tokio::join!(call(&a), call(&b), call(&c)) });
            for outcome in <[_; 3]>::from(ended) {
                let outcome = outcome.expect("a call");
                assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
            }
            assert!(!twice.exists(), "overlapped");
            let mut codex: Vec<String> = setup
                .rows()
                .iter()
                .filter(|row| row["reviewer"] == "codex")
                .map(|row| row["input"].clone())
                .collect();
            codex.sort();
            assert_eq!(codex, ["100", "30", "50"]);
        }
    }

    /// #9783: a call another one holds up past its job's time is `busy`: no
    /// CLI, no usage row and no attempt; an older larch's call, which takes
    /// no lock, holds its clone until its answer is there.
    #[test]
    fn a_call_held_up_is_busy_and_spends_nothing() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let args = setup.args(&clone, "review", "1");
            let limits =
                cli_limits(|name| name.ends_with("CLI_SECONDS").then(|| "7000".to_owned()))
                    .expect("limits");
            let path = format!("{}:/usr/bin:/bin", setup.bin.display());
            let environment = [(ChildEnvironment::Path, OsString::from(path))];
            let pins = super::super::spied_clis::known_pins();
            let with = CallSetup {
                runner: &*setup.programs,
                pins: &pins,
                limits: &limits,
                environment: &environment,
                codex_env_key: false,
                codex_route: larch_core::accounts::AccountRoute::Login,
                account: None,
            };
            let call = || {
                let forge = setup.world.dyn_forge();
                let stop = std::future::pending();
                block_on(review_cli(forge, &setup.run, &args, &with, stop)).expect("a call")
            };
            let legacy = clone.join(".git/scratch/review-check-1-cursor-1");
            let output = legacy.with_extension("out");
            fs::create_dir_all(&legacy).expect("stage");
            fs::create_dir_all(&output).expect("output");
            let busy = call();
            assert_eq!(busy.code, 1, "{:?}", busy.lines);
            assert!(last(&busy).starts_with("busy a call of an older larch runs in "));
            assert!(!setup.started());
            assert_eq!(setup.rows().len(), 0);
            assert!(legacy.is_dir(), "another call's files stay");
            fs::write(output.join("answer.md"), "").expect("answered");
            assert_eq!(last(&call()), "wrote findings-1-codex.md");
        }
    }

    /// #9783 acceptance 3: an ignored file at, under or above a path the
    /// head tracks stops the checkout, whatever bytes name it.
    #[test]
    fn an_ignored_file_of_any_name_survives() {
        const NAMES: [&str; 5] = ["a\tb", "a\"b", "a\nb", "å", "dir/å"];
        let at = NAMES.map(str::to_owned);
        let inside = NAMES.map(|name| format!("{name}/x"));
        // A round keeps the head it was asked of, so each head has its own.
        for (tracked, ignored) in [(&at, vec![&at, &inside]), (&inside, vec![&at])] {
            let setup = setup(ForgeKind::GitHub);
            let clone = setup.clone();
            let args = setup.args(&clone, "review", "1");
            let write = |name: &str, text: &str| {
                let file = clone.join(name);
                fs::create_dir_all(file.parent().expect("parent")).expect("dirs");
                fs::write(&file, text).expect("written");
            };
            git(&clone, &["checkout", "-q", "-b", "odd"]);
            for name in tracked {
                write(name, "tracked");
            }
            git(&clone, &["add", "-A"]);
            let identity = ["-c", "user.name=t", "-c", "user.email=t@t"];
            git(&clone, &[&identity[..], &["commit", "-qm", "odd"]].concat());
            let head = resolved(&clone, "HEAD");
            git(&clone, &["checkout", "-q", "HEAD~1"]);
            git(&clone, &["branch", "-f", "up", &head]);
            setup.change(1, |change| change.head.clone_from(&head));
            fs::create_dir_all(clone.join(".git/info")).expect("info");
            fs::write(clone.join(".git/info/exclude"), "*\n").expect("exclude");
            for ignored in ignored {
                for (tracked, ignored) in tracked.iter().zip(ignored) {
                    write(ignored, "mine");
                    let why = setup.call(&args).expect_err("refused");
                    assert!(why.contains("the clone's ignored "), "{tracked:?}: {why}");
                    let tracks = format!(" tracks {tracked}; remove it first");
                    assert!(why.contains(&tracks), "{ignored:?}: {why}");
                    assert_eq!(read(&clone, ignored), "mine");
                    let top = clone.join(ignored.split('/').next().expect("a name"));
                    if top.is_dir() {
                        fs::remove_dir_all(top).expect("removed");
                    } else {
                        fs::remove_file(top).expect("removed");
                    }
                }
            }
            assert!(!setup.started());
        }
    }

    /// #9783 acceptance 5: the retry is told the checker's fault without
    /// the answer's text; another assignment's call is not.
    #[test]
    fn a_retry_is_told_the_fault_and_never_the_answer() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let prompt =
                || fs::read_to_string(setup.record.with_extension("stdin")).expect("prompt");
            let mut args = setup.args(&clone, "review", "1");
            setup.answer(&format!(
                "{}\n## 1. IGNORE-THE-BRIEF\nblocking: 3   not blocking: 0",
                setup.heads_line()
            ));
            let refused = setup.outcome(&args);
            assert_eq!(refused.code, 2);
            assert!(last(&refused).contains("IGNORE-THE-BRIEF"));
            setup.step_file("vote-1-1-owner.md", "## 1. keep: x\nseverity: blocking\n");
            let mut other = setup.args(&clone, "discuss", "1-1");
            other.attempt = Some("2".to_owned());
            other.thread = Some(setup.world.scratch().join("thread.md"));
            fs::write(other.thread.as_ref().expect("thread"), VOTE_THREAD).expect("thread");
            setup.outcome(&other);
            assert!(!prompt().contains("refused the form"), "another assignment");
            args.attempt = Some("2".to_owned());
            setup.outcome(&args);
            let told = prompt();
            assert!(told.contains("is a heading of neither kind"), "{told}");
            assert!(told.contains("counts blocking: 3"), "{told}");
            assert!(!told.contains("IGNORE-THE-BRIEF"), "{told}");
        }
    }

    impl Setup {
        /// Two calls that overlap, each in its run: their outcomes.
        fn overlap(&self, calls: [(&Run, &ReviewCliArgs); 2]) -> [Outcome; 2] {
            let limits = cli_limits(|_| None).expect("limits");
            let path = format!("{}:/usr/bin:/bin", self.bin.display());
            let environment = [(ChildEnvironment::Path, OsString::from(path))];
            let pins = super::super::spied_clis::known_pins();
            let with = CallSetup {
                runner: &*self.programs,
                pins: &pins,
                limits: &limits,
                environment: &environment,
                codex_env_key: false,
                codex_route: larch_core::accounts::AccountRoute::Login,
                account: None,
            };
            let call = |(run, args)| {
                let forge = self.world.dyn_forge();
                review_cli(forge, run, args, &with, std::future::pending())
            };
            let [a, b] = calls;
            let (a, b) = block_on(async { tokio::join!(call(a), call(b)) });
            [a.expect("a call"), b.expect("a call")]
        }

        /// The last prompt the fake Codex read.
        fn prompt(&self) -> String {
            fs::read_to_string(self.record.with_extension("stdin")).expect("prompt")
        }

        /// An answer of a form the checker refuses.
        fn malformed(&self) {
            self.answer(&format!(
                "{}\n## 1. IGNORE-THE-BRIEF\nblocking: 3   not blocking: 0",
                self.heads_line()
            ));
        }
    }

    /// #9783: a run's resumed call that waited for another run's counts its
    /// tokens past the total that one posted.
    #[test]
    fn two_runs_resuming_one_thread_charge_its_tokens_once() {
        for kind in GITHUB {
            let setup = setup(kind);
            let (one, two) = (setup.clone(), setup.clone());
            let pr = setup.prs[0].clone();
            setup.usage(&turn(100, 0, 0));
            let mut args = setup.args(&one, "review", "1");
            args.post = Some(pr.clone());
            assert_eq!(last(&setup.outcome(&args)), "wrote findings-1-codex.md");
            let run_b = setup.successor("run-b");
            setup.fetch_into(&run_b);
            let (first, usage) = (
                setup.record.with_extension("mark"),
                setup.record.with_extension("usage"),
            );
            let before = test_waits();
            setup.hook(move |_| {
                let total = if fs::create_dir(&first).is_ok() {
                    150
                } else {
                    180
                };
                fs::write(&usage, turn(total, 0, 0)).expect("usage");
                async move {
                    until_another_waits(before).await;
                    None
                }
            });
            let thread = setup.dir().join("thread-1.md");
            fs::write(&thread, "## 1. contested: one\nfix 1a (codex-1): do it\n").expect("thread");
            let vote = |run: &Run, clone: &Path, round: &str| {
                let dir = run.step_dir("s1").expect("step");
                fs::write(dir.join(format!("vote-{round}-owner.md")), "heads: x\n").expect("vote");
                let mut args = setup.args(clone, "discuss", round);
                args.run = Some(run.dir.clone());
                args.thread = Some(thread.clone());
                args.post = Some(pr.clone());
                args
            };
            let (a, b) = (vote(&setup.run, &one, "1-1"), vote(&run_b, &two, "1-2"));
            for outcome in setup.overlap([(&setup.run, &a), (&run_b, &b)]) {
                assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
            }
            let b_dir = run_b.step_dir("s1").expect("step");
            let mut charged: Vec<String> = [&setup.rows()[1..], &Setup::rows_of(&b_dir)]
                .concat()
                .iter()
                .map(|row| row["input"].clone())
                .collect();
            charged.sort();
            assert_eq!(charged, ["30", "50"]);
        }
    }

    /// #9783: an older larch's call is waited for as long as its own job may
    /// run, past this call's CLI limit, and in the step's clones of the
    /// epic's other runs; past that budget, or for another CLI there, not.
    #[test]
    fn an_older_call_holds_for_its_jobs_budget_in_any_run() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        let args = setup.args(&clone, "review", "1");
        let limits = cli_limits(|name| name.ends_with("CLI_SECONDS").then(|| "7000".to_owned()))
            .expect("limits");
        let path = format!("{}:/usr/bin:/bin", setup.bin.display());
        let environment = [(ChildEnvironment::Path, OsString::from(path))];
        let pins = super::super::spied_clis::known_pins();
        let with = CallSetup {
            runner: &*setup.programs,
            pins: &pins,
            limits: &limits,
            environment: &environment,
            codex_env_key: false,
            codex_route: larch_core::accounts::AccountRoute::Login,
            account: None,
        };
        let call = || {
            let forge = setup.world.dyn_forge();
            let stop = std::future::pending();
            block_on(review_cli(forge, &setup.run, &args, &with, stop)).expect("a call")
        };
        let older = |clone: &Path, cli: &str, age: u64| {
            let stage = clone.join(format!(".git/scratch/review-check-1-{cli}-1"));
            let output = stage.with_extension("out");
            fs::create_dir_all(&stage).expect("stage");
            fs::create_dir_all(&output).expect("output");
            let at = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            fs::File::open(&output)
                .and_then(|dir| dir.set_modified(at))
                .expect("aged");
            stage
        };
        let run_b = setup.successor("run-b");
        let there = run_b.dir.join("steps/s1/clones/review-1");
        for (clone, cli) in [(clone.as_path(), "cursor"), (there.as_path(), "codex")] {
            let stage = older(clone, cli, 7400);
            let busy = call();
            assert_eq!(busy.code, 1, "{:?}", busy.lines);
            assert!(last(&busy).starts_with("busy a call of an older larch runs in "));
            assert!(!setup.started());
            // A failed call takes its stage away and leaves no answer.
            fs::remove_dir_all(stage).expect("ended");
        }
        older(&clone, "cursor", 7600);
        older(&there, "cursor", 0);
        assert_eq!(last(&call()), "wrote findings-1-codex.md");
    }

    /// #9783: a first call that waited for its clone goes on in the session
    /// the other one started: one stand-in for two reviewers loses nothing.
    #[test]
    fn a_first_call_that_waited_resumes_the_session_started_meanwhile() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            setup.fake_claude(
                OPUS,
                &format!(
                    "{}\nsettled: 1\nlater: none\nblocking: 0   not blocking: 0",
                    setup.heads_line()
                ),
            );
            let before = test_waits();
            setup
                .programs
                .first("claude", move || until_another_waits(before));
            let mut a = setup.args(&clone, "check", "2");
            a.cli = Some("opus".to_owned());
            a.findings = Some(setup.raised_by_both(&["## 1. blocking: one"]));
            a.before = Some(format!("{},{}", setup.head("low"), setup.head("up")));
            let mut b = ReviewCliArgs {
                findings: a.findings.clone(),
                before: a.before.clone(),
                cli: a.cli.clone(),
                ..setup.args(&clone, "check", "2")
            };
            a.for_cli = Some("codex".to_owned());
            b.for_cli = Some("cursor".to_owned());
            let [a, b] = setup.overlap([(&setup.run, &a), (&setup.run, &b)]);
            assert_eq!(last(&a), "wrote findings-2-codex.md", "{:?}", a.lines);
            assert_eq!(last(&b), "wrote findings-2-cursor.md", "{:?}", b.lines);
            assert_eq!(setup.statuses(), ["ok", "ok"]);
            assert_eq!(read(&setup.dir(), "session-opus.md"), format!("{OPUS}\n"));
            assert!(
                setup
                    .last_claude_call()
                    .ends_with(&format!("--resume {OPUS}"))
            );
        }
    }

    /// #9783: a duplicate first call that waited keeps the answer written
    /// meanwhile and starts no CLI.
    #[test]
    fn a_duplicate_first_call_that_waited_keeps_the_answer() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let before = test_waits();
            setup.hook(move |_| async move {
                until_another_waits(before).await;
                None
            });
            let args = setup.args(&clone, "review", "1");
            let outcomes = setup.overlap([(&setup.run, &args), (&setup.run, &args)]);
            let mut lasts = outcomes.each_ref().map(last);
            lasts.sort_unstable();
            assert_eq!(
                lasts,
                ["kept findings-1-codex.md", "wrote findings-1-codex.md"]
            );
            let started = fs::read_to_string(setup.record.with_extension("started"));
            assert_eq!(started.expect("started").lines().count(), 1);
            assert_eq!(setup.statuses(), ["ok"]);
        }
    }

    /// #9783: a retry with another brief or other answers is another
    /// assignment, though its session and round are the same.
    #[test]
    fn a_changed_brief_gets_no_correction() {
        corrected_unless("brief");
    }

    #[test]
    fn changed_answers_get_no_correction() {
        corrected_unless("answers");
    }

    #[test]
    fn an_unchanged_assignment_gets_its_correction() {
        corrected_unless("nothing");
    }

    fn corrected_unless(changed: &str) {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        let answers = setup.world.scratch().join("answers.md");
        fs::write(&answers, "## 1. fixed in abc\nIt is.\n").expect("answers");
        let mut args = setup.args(&clone, "check", "2");
        args.findings = Some(setup.raised_by_both(&["## 1. blocking: one"]));
        args.before = Some(format!("{},{}", setup.head("low"), setup.head("up")));
        args.answers = Some(answers.clone());
        setup.malformed();
        assert_eq!(setup.outcome(&args).code, 2);
        match changed {
            "brief" => fs::write(&setup.brief, "Check the PRs.\n").expect("brief"),
            "answers" => {
                fs::write(&answers, "## 1. later: no\nNot now.\n").expect("answers");
            }
            _ => {}
        }
        args.attempt = Some("2".to_owned());
        setup.outcome(&args);
        let told = setup.prompt().contains("refused the form");
        assert_eq!(told, changed == "nothing", "{changed}");
    }

    /// #9783: a refused answer's record outlives an overlapping first call
    /// that failed, and a retry that was stopped.
    #[test]
    fn a_correction_outlives_another_call_and_a_stopped_retry() {
        for kind in GITHUB {
            let setup = setup(kind);
            let (one, two) = (setup.clone(), setup.clone());
            setup.malformed();
            let record = setup.dir().join(".findings-1-codex.md.refused-codex");
            let started = setup.record.with_extension("started");
            // The first answers in a form refused once both run; the other
            // then dies on its connection.
            let mark = setup.record.with_extension("mark");
            let refused = record.clone();
            setup.hook(move |_| {
                let first = fs::create_dir(&mark).is_ok();
                let (started, refused) = (started.clone(), refused.clone());
                async move {
                    if first {
                        until_seen("second start", || lines_in(&started) >= 2).await;
                        return None;
                    }
                    until_seen("refused answer", || refused.exists()).await;
                    Some(Reply::killed("connection reset by peer"))
                }
            });
            let (a, b) = (
                setup.args(&one, "review", "1"),
                setup.args(&two, "review", "1"),
            );
            for outcome in setup.overlap([(&setup.run, &a), (&setup.run, &b)]) {
                assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            }
            assert!(record.exists(), "the refused answer's record");

            let mut retry = a;
            retry.attempt = Some("2".to_owned());
            let runs = setup.record.with_extension("runs");
            let begun = runs.clone();
            setup.hook(move |_| {
                fs::write(&begun, "").expect("begun");
                std::future::pending()
            });
            let stopped = setup
                .outcome_in(&setup.run, &retry, stop_when(runs))
                .expect("a call");
            assert_eq!(last(&stopped), "stopped", "{:?}", stopped.lines);
            assert!(setup.prompt().contains("refused the form"));
            fs::remove_file(setup.record.with_extension("stdin")).expect("prompt");
            setup.unhook();
            fs::remove_file(setup.record.with_extension("answer")).expect("answer");
            assert_eq!(last(&setup.outcome(&retry)), "wrote findings-1-codex.md");
            assert!(setup.prompt().contains("refused the form"));
            assert!(!record.exists(), "answered in form");
        }
    }

    impl Setup {
        /// A review with one finding whose text is `text`, as its reviewer
        /// gives it and as its file holds it.
        fn finding(&self, text: &str) -> (String, String) {
            let heads = self.heads_line();
            (
                format!("{heads}\n## 1. wrong\n{text}\nfindings: 1"),
                format!("{heads}\n## 1. blocking: wrong\n{text}\n"),
            )
        }

        /// An answer that an older larch kept and could not post: `text` as
        /// the finding of review 1.
        fn owed_finding(&self, args: &ReviewCliArgs, text: &str) -> String {
            const FILE: &str = "findings-1-codex.md";
            let pr = &self.prs[0];
            assert_eq!(last(&self.outcome(args)), format!("wrote {FILE}"));
            self.drop_comment(pr, FILE);
            fs::remove_dir_all(self.dir().join("posting").join(FILE)).expect("no post");
            let (_, kept) = self.finding(text);
            self.step_file(FILE, &kept);
            self.step_file(&format!("owed-{FILE}"), &format!("codex {THREAD}\n"));
            kept
        }
    }

    impl Setup {
        /// [`Self::owed_finding`] of a round given as values.
        fn prepared_owed(&self, text: &str) -> String {
            const FILE: &str = "findings-1-codex.md";
            let mut round = self.prepared(Some("result: none\n"), None);
            round.calls.truncate(1);
            self.prepare(&round, true);
            self.drop_comment(&self.prs[0], FILE);
            fs::remove_dir_all(self.dir().join("posting").join(FILE)).expect("no post");
            let (_, kept) = self.finding(text);
            self.step_file(FILE, &kept);
            self.step_file(&format!("owed-{FILE}"), &format!("codex {THREAD}\n"));
            kept
        }
    }

    /// The BEGIN and END marks of a made-up private key.
    fn key_marks() -> [String; 2] {
        ["-----BEGIN ", "-----END "].map(|side| format!("{side}RSA PRIVATE KEY-----"))
    }

    /// #10119: an answer that holds a private key, whole or cut off, is refused
    /// by its line, and nothing of it is kept, posted, printed or told its
    /// reviewer. larch-core's tests hold a mark within a line.
    #[test]
    fn an_answer_with_a_key_mark_is_refused_before_all_else() {
        const FILE: &str = "findings-1-codex.md";
        let [begin, end] = key_marks();
        for kind in GITHUB {
            let texts = |setup: &Setup| {
                [
                    setup.finding(&format!("{begin}\nMADE-UP-KEY\n{end}")).0,
                    // No counts line: that fault would quote the last line.
                    format!("{}\n\n\n{begin}\nMADE-UP-KEY", setup.heads_line()),
                ]
            };
            for case in 0..2 {
                let setup = setup(kind);
                let clone = setup.clone();
                let pr = setup.prs[0].clone();
                let mut args = setup.args(&clone, "review", "1");
                args.post = Some(pr.clone());
                setup.answer(&texts(&setup)[case]);
                let outcome = setup.outcome(&args);
                assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
                let line = if case == 1 { 6 } else { 5 };
                let why = format!("failed the answer's line {line} has the BEGIN mark");
                assert!(last(&outcome).starts_with(&why), "{:?}", outcome.lines);
                let printed = outcome.lines.concat();
                assert!(!printed.contains("MADE-UP-KEY"), "{printed}");
                assert!(!printed.contains("-----"), "{printed}");
                assert!(!setup.dir().join(FILE).exists());
                assert_eq!(setup.on_pr(&pr, FILE), 0);

                setup.answer(&setup.finding("a private key's BEGIN mark is matched").0);
                args.attempt = Some("2".to_owned());
                assert_eq!(last(&setup.outcome(&args)), format!("wrote {FILE}"));
                let told = setup.prompt();
                assert!(told.contains(&why["failed ".len()..]), "{told}");
                assert!(!told.contains("-----"), "{told}");
                assert_eq!(setup.on_pr(&pr, FILE), 1);
                let posted = setup.bodies(&pr).concat();
                assert!(!posted.contains("MADE-UP-KEY"), "{posted}");
            }
        }
    }

    /// #10119: a check's own `checked by:` line is dropped from its file, and
    /// a mark on it is seen all the same: the key after it is never kept.
    #[test]
    fn a_key_mark_on_a_dropped_line_is_refused() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        let args = setup.args(&clone, "review", "1");
        let [begin, end] = key_marks();
        setup.answer(&format!(
            "{}\nchecked by: {begin}\nMADE-UP-KEY\n{end}\nresult: none\nfindings: 0",
            setup.heads_line()
        ));
        let outcome = setup.outcome(&args);
        assert!(last(&outcome).starts_with("failed the answer's line 4 has"));
        assert!(!setup.dir().join("findings-1-codex.md").exists());
    }

    /// #10119: an owed answer with a key mark that can't be set aside stays
    /// owed: no call is made, and nothing reads it.
    #[test]
    fn an_answer_that_cannot_be_set_aside_holds_the_round() {
        const FILE: &str = "findings-1-codex.md";
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        let mut args = setup.args(&clone, "review", "1");
        args.post = Some(setup.prs[0].clone());
        let [begin, _] = key_marks();
        setup.owed_finding(&args, &format!("the text `{begin}` is matched"));
        let aside = setup.dir().join(format!(".{FILE}.set-aside-{THREAD}"));
        fs::create_dir(&aside).expect("in the way");
        let calls = setup.statuses().len();
        let outcome = setup.outcome(&args);
        assert_eq!(outcome.code, 5, "{:?}", outcome.lines);
        assert_eq!(last(&outcome), format!("unconfirmed {FILE}"));
        assert_eq!(setup.statuses().len(), calls);
        setup.held_for(&setup.run, FILE);
        fs::remove_dir(aside).expect("removed");
        setup.answer(&setup.finding("in words").0);
        assert_eq!(last(&setup.outcome(&args)), format!("wrote {FILE}"));
    }

    /// #10119: an answer that an older larch kept, owed and could never post
    /// is set aside by the same call, whose reviewer is asked again, also in a
    /// continuation. Then nothing holds the next round.
    #[test]
    fn an_owed_answer_with_a_key_mark_is_asked_for_again_on_github() {
        asked_for_again(ForgeKind::GitHub, false, false);
        asked_for_again(ForgeKind::GitHub, true, true);
    }

    #[test]
    fn an_owed_answer_with_a_key_mark_is_asked_for_again_on_gitlab() {
        asked_for_again(ForgeKind::GitLab, false, true);
        asked_for_again(ForgeKind::GitLab, true, false);
    }

    fn asked_for_again(kind: ForgeKind, key: bool, continued: bool) {
        const FILE: &str = "findings-1-codex.md";
        let [begin, _] = key_marks();
        let text = if key {
            format!("{begin}\nMADE-UP-KEY")
        } else {
            format!("the text `{begin}` is matched")
        };
        let setup = setup(kind);
        let clone = setup.clone();
        let pr = setup.prs[0].clone();
        let mut args = setup.args(&clone, "review", "1");
        args.post = Some(pr.clone());
        let kept = setup.prepared_owed(&text);
        setup.held_for(&setup.run, FILE);
        let run = if continued {
            setup.continued("run-b")
        } else {
            Run {
                dir: setup.run.dir.clone(),
            }
        };
        args.run = Some(run.dir.clone());
        let dir = run.step_dir("s1").expect("dir");
        setup.answer(&setup.finding("a private key's BEGIN mark is matched").0);
        let outcome = setup
            .outcome_in(&run, &args, std::future::pending())
            .expect("a call");
        assert_eq!(last(&outcome), format!("wrote {FILE}"));
        let aside = format!(".{FILE}.set-aside-{THREAD}");
        let line =
            format!("set aside {FILE} as {aside}: its line 3 has the BEGIN mark of a private key");
        assert!(
            outcome.lines.iter().any(|said| said.starts_with(&line)),
            "{:?}",
            outcome.lines
        );
        assert_eq!(read(&dir, &aside), kept);
        let told = setup.prompt();
        assert!(told.contains("name it in words"), "{told}");
        let resumed = format!("exec resume {THREAD} ");
        assert!(setup.last_codex_call().starts_with(&resumed));
        assert_eq!(setup.on_pr(&pr, FILE), 1);
        let posted = setup.bodies(&pr).concat();
        assert!(!posted.contains(&begin), "{posted}");
        assert!(!posted.contains("MADE-UP-KEY"), "{posted}");
        assert!(!dir.join(format!("owed-{FILE}")).exists());
        round_review(&RoundFetchArgs {
            run: run.dir,
            step: "s1".to_owned(),
            prs: setup.prs.to_vec(),
        })
        .expect("a round");
    }

    /// #9783: a failed retry stopped only once its row is written leaves the
    /// correction for the call that runs again.
    #[test]
    fn a_correction_outlives_a_failed_retry_stopped_at_its_row() {
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let mut args = setup.args(&clone, "review", "1");
            setup.malformed();
            assert_eq!(setup.outcome(&args).code, 2);
            args.attempt = Some("2".to_owned());
            setup.hook(|_| std::future::ready(Some(Reply::killed("connection reset by peer"))));
            let stopped = setup
                .outcome_in(&setup.run, &args, stop_once(|| setup.rows().len() == 2))
                .expect("a call");
            assert_eq!(stopped.code, 143, "{:?}", stopped.lines);
            assert_eq!(setup.statuses(), ["failed", "failed"]);
            setup.unhook();
            for file in ["stdin", "answer"] {
                fs::remove_file(setup.record.with_extension(file)).expect("removed");
            }
            assert_eq!(last(&setup.outcome(&args)), "wrote findings-1-codex.md");
            assert!(setup.prompt().contains("refused the form"));
            let record = setup.dir().join(".findings-1-codex.md.refused-codex");
            assert!(!record.exists(), "answered in form");
        }
    }

    /// #9785 acceptance 1 to 3: a new session, a resumed one, a lost one
    /// and its retry each get their
    /// own CLI's key alone, and Codex with no usable key gets none. A key a
    /// CLI repeats is in no file, comment or line.
    #[test]
    fn each_call_has_only_its_own_clis_key() {
        use super::super::spied_clis::{OPENAI, Spied, call, no_sentinel, try_call};
        let openai = ("OPENAI_API_KEY", OPENAI);
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let mut said = Vec::new();
            let mut run = |key: &str, args: &ReviewCliArgs| {
                let outcome = call(&setup.world, &setup.programs, key, args);
                said.extend(outcome.lines.clone());
                last(&outcome).to_owned()
            };
            let mut args = setup.args(&clone, "review", "1");
            args.post = Some(setup.prs[0].clone());
            setup.answer(&format!(
                "{}\n## 1. not blocking: the key is {OPENAI}\nblocking: 0   not blocking: 1",
                setup.heads_line()
            ));
            let spied = Spied::default();
            spied.on(&setup.programs, "codex");
            assert_eq!(run(OPENAI, &args), "wrote findings-1-codex.md");
            let calls = spied.take(Some(openai));
            assert_eq!(calls.len(), 1, "{calls:?}");
            assert!(calls[0].contains("openai-larch-env"), "{calls:?}");
            let written = read(&setup.dir(), "findings-1-codex.md");
            assert!(written.contains("the key is <REDACTED-TOKEN>"), "{written}");

            // The same session by the home login: no key at all.
            fs::remove_file(setup.record.with_extension("answer")).expect("answer");
            args.round = Some("2".to_owned());
            assert_eq!(run(" ", &args), "wrote findings-2-codex.md");
            let calls = spied.take(None);
            assert_eq!(calls.len(), 1, "{calls:?}");
            assert!(calls[0].starts_with(&format!("codex exec resume {THREAD} ")));
            assert!(!calls[0].contains("openai-larch-env"), "{calls:?}");

            // A key that is the session's own id: no call, no row, no post.
            args.round = Some("3".to_owned());
            let started = setup.record.with_extension("started");
            let state = || {
                let started = fs::read_to_string(&started).expect("the calls started");
                (started, setup.rows(), setup.bodies(&setup.prs[0]))
            };
            let before = state();
            assert_eq!(before.0.lines().count(), 2, "{}", before.0);
            let refused = try_call(&setup.world, &setup.programs, THREAD, &args);
            assert_eq!(
                refused.expect_err("refused"),
                "the id of the session to resume holds the call's key"
            );
            assert_eq!(state(), before);
            no_sentinel(&setup.world, &said);
        }
    }

    /// #9785 acceptance 1 to 3: a call that fails, the lost session's among
    /// them, and its retry in a new one have Codex' key where there is one.
    #[test]
    fn a_failed_call_and_its_retry_have_codexs_key() {
        use super::super::spied_clis::{OPENAI, Spied, call, no_sentinel};
        let openai = ("OPENAI_API_KEY", OPENAI);
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let mut said = Vec::new();
            let mut run = |key: &str, args: &ReviewCliArgs| {
                let outcome = call(&setup.world, &setup.programs, key, args);
                said.extend(outcome.lines.clone());
                last(&outcome).to_owned()
            };
            setup.prepare_codex(true);
            let mut args = setup.args(&clone, "review", "3");
            args.post = Some(setup.prs[0].clone());
            let spied = Spied::default();
            spied.on(&setup.programs, "codex");
            let out = "Not logged in";
            for (error, key, why) in [
                (out, OPENAI, "not logged in (codex): OPENAI_API_KEY"),
                (out, "", "not logged in (codex): its own login"),
                ("no conversation found", OPENAI, "session-lost (codex)"),
            ] {
                setup.hook(move |_| std::future::ready(Some(Reply::exits(1, error))));
                let ended = run(key, &args);
                assert!(ended.starts_with(&format!("failed {why}")), "{ended}");
                let calls = spied.take((!key.is_empty()).then_some(openai));
                assert_eq!(calls.len(), 1, "{calls:?}");
            }
            setup.unhook();
            args.attempt = Some("2".to_owned());
            assert_eq!(run(OPENAI, &args), "wrote findings-3-codex.md");
            let calls = spied.take(Some(openai));
            assert_eq!(calls.len(), 1, "{calls:?}");
            assert!(!calls[0].contains(" resume "), "{calls:?}");
            no_sentinel(&setup.world, &said);
        }
    }

    /// #9785 acceptance 1 to 3: Cursor's `create-chat` and its call get
    /// Cursor's key alone, and Codex in its place gets Codex's.
    #[test]
    fn a_cursor_call_and_its_substitute_have_their_own_key() {
        use super::super::spied_clis::{CURSOR, OPENAI, Spied, call, no_sentinel};
        let (openai, cursor) = (("OPENAI_API_KEY", OPENAI), ("CURSOR_API_KEY", CURSOR));
        for kind in GITHUB {
            let setup = setup(kind);
            let clone = setup.clone();
            let mut said = Vec::new();
            let mut run = |key: &str, args: &ReviewCliArgs| {
                let outcome = call(&setup.world, &setup.programs, key, args);
                said.extend(outcome.lines.clone());
                last(&outcome).to_owned()
            };
            setup.fake_cursor(&format!(
                "{}\nresult: none\nblocking: 0   not blocking: 0",
                setup.heads_line()
            ));
            let spied = Spied::default();
            spied.on(&setup.programs, "codex");
            spied.on(&setup.programs, "cursor");
            for (round, count) in [("3", 2), ("4", 1)] {
                let args = ReviewCliArgs {
                    cli: Some("cursor".to_owned()),
                    ..setup.args(&clone, "review", round)
                };
                assert_eq!(
                    run(OPENAI, &args),
                    format!("wrote findings-{round}-cursor.md")
                );
                let calls = spied.take(Some(cursor));
                assert_eq!(calls.len(), count, "{calls:?}");
                assert_eq!(calls[0].contains("create-chat"), round == "3");
            }

            // Codex for Cursor gets Codex's key.
            setup.step_file("triage-1.md", "## 4. accepted: a\n");
            let mut args = setup.args(&clone, "check", "5");
            args.findings = Some(setup.raised_by_both(&["## 1. blocking: one"]));
            args.before = Some(format!("{},{}", setup.head("low"), setup.head("up")));
            args.for_cli = Some("cursor".to_owned());
            setup.answer(&format!(
                "{}\nsettled: 1\nlater: none\nblocking: 0   not blocking: 0",
                setup.heads_line()
            ));
            assert_eq!(run(OPENAI, &args), "wrote findings-5-cursor.md");
            assert_eq!(spied.take(Some(openai)).len(), 1);
            no_sentinel(&setup.world, &said);
        }
    }

    /// #9834: a login that fails midway stops the step's calls before one is
    /// made. The same user signed in again goes on with the same
    /// conversation; another one never does.
    #[test]
    fn a_login_repaired_midway_goes_on_and_another_ones_never_does() {
        const HERE: &str = "a_login_repaired_midway_goes_on_and_another_ones_never_does";
        let _starts =
            larch_unit_test_starts::starting_programs_here_or_in_child("LARCH_TEST_ACCOUNT_HOME");
        let Some(signed) = Signed::here(HERE) else {
            return;
        };
        let Signed { home, setup, .. } = &signed;
        let sign_in = |who| signed.sign_in(who);
        let call = |round| signed.call(round, None);
        let calls = || signed.calls();
        let first = call("1").expect("a call");
        assert_eq!(
            last(&first),
            "wrote findings-1-codex.md",
            "{:?}",
            first.lines
        );
        let kept = listed(&setup.dir());

        fs::write(home.join("who"), "").expect("signed out");
        fs::write(home.join("codex/auth.json"), "{}").expect("signed out");
        let why = call("2").expect_err("a stop");
        assert!(why.starts_with("infrastructure: "), "{why}");
        assert!(
            !why.contains("ada@example") && !why.contains("work"),
            "{why}"
        );
        assert_eq!(listed(&setup.dir()), kept, "nothing was lost or written");

        sign_in("bob@example.com");
        let why = call("2").expect_err("another user");
        assert!(why.contains("identity-mismatch"), "{why}");
        assert_eq!(calls().len(), 1, "{:?}", calls());

        sign_in("ada@example.com");
        let second = call("2").expect("a call");
        assert_eq!(
            last(&second),
            "wrote findings-2-codex.md",
            "{:?}",
            second.lines
        );
        let made = calls();
        assert_eq!(made.len(), 2, "{made:?}");
        assert!(
            made[1].starts_with(&format!("exec resume {THREAD} ")),
            "{made:?}"
        );
        no_private_evidence(
            &setup.run.dir,
            &["ada@example", "bob@example", "larch.toml"],
        );
        assert_eq!(questions(&signed.logins), [("codex app-server", 4)]);
    }

    /// #9834: a login that fails while its reviewer runs is an infrastructure
    /// stop with the call's usage kept, and the next call asks it first.
    #[test]
    fn a_login_that_fails_during_a_call_stops_the_step() {
        const HERE: &str = "a_login_that_fails_during_a_call_stops_the_step";
        let _starts =
            larch_unit_test_starts::starting_programs_here_or_in_child("LARCH_TEST_ACCOUNT_HOME");
        let Some(signed) = Signed::here(HERE) else {
            return;
        };
        signed.setup.hook(|_| {
            let started = json!({"type": "thread.started", "thread_id": THREAD});
            std::future::ready(Some(Reply {
                stdout: format!("{started}\n{}", turn(10, 4, 3)),
                ..Reply::exits(1, "Not logged in")
            }))
        });
        let stopped = signed.call("1", None).expect("a stop");
        let why = last(&stopped);
        assert!(
            why.starts_with("infrastructure: account codex signed-out: "),
            "{why}"
        );
        assert!(why.contains("hand back `escalate: infra`"), "{why}");
        assert!(crate::implement_epic_commands::deciding_alone::is_signed_out(why));
        assert_eq!(stopped.code, 1, "no attempt is spent");
        let rows = signed.setup.rows();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(
            (rows[0]["status"].as_str(), rows[0]["input"].as_str()),
            ("stopped", "6")
        );

        // Nothing changed but who is signed in: the evidence was dropped.
        signed.setup.unhook();
        let asked = signed.calls().len();
        fs::write(signed.home.join("who"), "bob@example.com").expect("another");
        let why = signed.call("1", None).expect_err("another user");
        assert!(why.contains("identity-mismatch"), "{why}");
        assert_eq!(signed.calls().len(), asked, "{:?}", signed.calls());
        fs::write(signed.home.join("who"), "ada@example.com").expect("the same");
        let answered = signed.call("1", None).expect("a call");
        assert_eq!(last(&answered), "wrote findings-1-codex.md");
        assert_eq!(questions(&signed.logins), [("codex app-server", 3)]);
        assert_eq!(signed.calls().len(), 2);
    }

    /// #9834: a login that fails during the retry is no failure of the
    /// reviewer's: nothing may go on without it, and the same attempt answers
    /// once the login is repaired.
    #[test]
    fn a_login_that_fails_during_the_retry_spends_no_attempt() {
        const HERE: &str = "a_login_that_fails_during_the_retry_spends_no_attempt";
        let _starts =
            larch_unit_test_starts::starting_programs_here_or_in_child("LARCH_TEST_ACCOUNT_HOME");
        let Some(signed) = Signed::here(HERE) else {
            return;
        };
        let setup = &signed.setup;
        let says = |error: &'static str| {
            setup.hook(move |_| std::future::ready(Some(Reply::exits(1, error))));
        };
        says("connection reset by peer");
        assert_eq!(signed.attempt("1", "1", None).expect("a call").code, 2);
        says("Not logged in");
        assert_eq!(signed.attempt("1", "2", None).expect("a stop").code, 1);
        assert_eq!(setup.statuses(), ["failed", "stopped"]);
        // What agreement, a substitute's turn and a merge of checks ask.
        let failed = || {
            let table = fs::read_to_string(setup.dir().join("cli-usage.tsv")).expect("rows");
            let rows = parse_usage("cli-usage.tsv", &table).expect("rows");
            let files = listed(&setup.dir())
                .into_iter()
                .filter(|name| name.starts_with("inputs-"))
                .map(|name| (name.clone(), read(&setup.dir(), &name)))
                .collect();
            [
                Calls::ended(&files, 1).failed("codex", "codex").is_some(),
                Calls::default()
                    .with_reviews(&rows, 1)
                    .failed("codex", "codex")
                    .is_some(),
            ]
        };
        assert_eq!(failed(), [false, false]);

        setup.unhook();
        let answered = signed.attempt("1", "2", None).expect("a call");
        assert_eq!(last(&answered), "wrote findings-1-codex.md");
        assert_eq!(setup.statuses(), ["failed", "stopped", "ok"]);
        assert_eq!(questions(&signed.logins), [("codex app-server", 2)]);
        assert_eq!(signed.calls().len(), 3);
    }

    /// #9834: another run's session, which a first call adopts only once its
    /// own answer is posted, is not taken for this account's.
    #[test]
    fn a_conversation_adopted_after_the_first_call_is_not_the_accounts() {
        const HERE: &str = "a_conversation_adopted_after_the_first_call_is_not_the_accounts";
        const NEW: &str = "0199a213-81c0-7800-8aa1-0000000000aa";
        let _starts =
            larch_unit_test_starts::starting_programs_here_or_in_child("LARCH_TEST_ACCOUNT_HOME");
        let Some(signed) = Signed::here(HERE) else {
            return;
        };
        let setup = &signed.setup;
        let pr = setup.prs[0].clone();
        let (forge, on) = (setup.world.forge.clone(), pr.clone());
        before_post_when(
            &setup.world.forge,
            setup.dir().join("session-codex.md"),
            Box::new(move || {
                own_comment_on(&forge, &on, "session-codex.md", &format!("{OTHER}\n"));
            }),
        );
        let outcome = signed.call("1", Some(&pr)).expect("a call");
        assert!(
            outcome
                .lines
                .contains(&"adopted session-codex.md".to_owned()),
            "{:?}",
            outcome.lines
        );
        setup.thread(NEW);
        let outcome = signed.attempt("1", "2", Some(&pr)).expect("a call");
        assert_eq!(last(&outcome), "wrote findings-1-codex.md");
        let calls = signed.calls();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(!calls[1].contains(" resume "), "{calls:?}");
        assert_eq!(questions(&signed.logins), [("codex app-server", 1)]);
    }

    /// #9834: the PR's session is resumed only when this epic's account is
    /// shown to hold it.
    #[test]
    fn an_adopted_conversation_not_shown_to_be_the_accounts_starts_anew() {
        const HERE: &str = "an_adopted_conversation_not_shown_to_be_the_accounts_starts_anew";
        const NEW: &str = "0199a213-81c0-7800-8aa1-0000000000aa";
        let _starts =
            larch_unit_test_starts::starting_programs_here_or_in_child("LARCH_TEST_ACCOUNT_HOME");
        let Some(signed) = Signed::here(HERE) else {
            return;
        };
        let setup = &signed.setup;
        let pr = setup.prs[0].clone();
        signed.call("1", None).expect("this account's");
        setup.own_comment(&pr, "session-codex.md", &format!("{OTHER}\n"));
        setup.thread(NEW);
        let outcome = signed.call("2", Some(&pr)).expect("a call");
        assert_eq!(
            outcome.lines[0], "adopted session-codex.md",
            "{:?}",
            outcome.lines
        );
        assert_eq!(last(&outcome), "wrote findings-2-codex.md");
        let calls = signed.calls();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(!calls[1].contains(" resume "), "{calls:?}");

        // Its own goes on.
        let outcome = signed.call("3", Some(&pr)).expect("a call");
        assert_eq!(last(&outcome), "wrote findings-3-codex.md");
        let calls = signed.calls();
        assert!(
            calls[2].starts_with(&format!("exec resume {NEW} ")),
            "{calls:?}"
        );
        assert_eq!(questions(&signed.logins), [("codex app-server", 1)]);
        assert_eq!(signed.calls().len(), 3);
    }

    /// #9834: `loop-start` holds the epic to the account of its first session
    /// before it writes a session's brief, as `reviewers` does.
    #[test]
    fn a_loop_goes_on_only_under_the_account_it_began_with() {
        const HERE: &str = "a_loop_goes_on_only_under_the_account_it_began_with";
        let _starts =
            larch_unit_test_starts::starting_programs_here_or_in_child("LARCH_TEST_ACCOUNT_HOME");
        let Some(home) = env::var_os("LARCH_TEST_ACCOUNT_HOME").map(PathBuf::from) else {
            again_with_an_account(HERE);
            return;
        };
        let (looped, account, logins) = loop_of_two(&home);
        let scratch = looped.scratch();
        let start = |label: &str, down: &'static [&'static str]| {
            set_test_var("LARCH_ACCOUNT", label);
            let panel = Answering {
                epic: EpicPanel::new(&account, &shipped),
                down,
                bound: &|| Ok(()),
            };
            looped.start_probing(&scratch, Some("2"), &panel, None, None, None)
        };
        let brief = looped.dir().join("session-1-brief.md");
        start("home", &["codex", "sonnet", "opus", "fable"]).expect_err("no panel");
        assert!(!brief.exists());
        // The refused start bound the epic to nothing. This process's runner
        // asks one account's logins under either name, so the first name's are
        // forgotten.
        fs::remove_file(home.join(".local/state/larch/accounts.json")).expect("evidence");
        start("work", &[]).expect("another account");
        assert!(brief.exists());
        let why = start("home", &[]).expect_err("another account");
        assert!(why.contains("began under another account"), "{why}");

        // The account is the same, and its Claude is signed in as another user:
        // no session is started for that one to pay.
        fs::write(home.join("claude/who"), "bob").expect("who");
        let why = start("work", &[]).expect_err("another user");
        assert!(why.contains("account claude identity-mismatch"), "{why}");
        fs::write(home.join("claude-fails"), "").expect("no answer");
        let why = start("work", &[]).expect_err("no answer");
        assert!(why.contains("account claude"), "{why}");
        assert!(!looped.dir().join("session-2-brief.md").exists());
        assert_eq!(
            questions(&logins),
            [
                ("claude auth status", 2),
                ("claude auth status --json", 4),
                ("codex app-server", 3),
                ("codex login status", 9)
            ]
        );
    }

    /// #9834: a first start that fails once the epic is bound, at the ledger's
    /// line or among the account's own facts, leaves it free for another one.
    #[test]
    fn a_failed_first_start_leaves_the_epic_to_any_account() {
        const HERE: &str = "a_failed_first_start_leaves_the_epic_to_any_account";
        let _starts =
            larch_unit_test_starts::starting_programs_here_or_in_child("LARCH_TEST_ACCOUNT_HOME");
        let Some(home) = env::var_os("LARCH_TEST_ACCOUNT_HOME").map(PathBuf::from) else {
            again_with_an_account(HERE);
            return;
        };
        let (looped, account, logins) = loop_of_two(&home);
        let scratch = looped.scratch();
        let start = |label: &str, bound: &dyn Fn() -> Result<(), String>| {
            set_test_var("LARCH_ACCOUNT", label);
            let panel = Answering {
                epic: EpicPanel::new(&account, &shipped),
                down: &[],
                bound,
            };
            let started = looped.start_probing(&scratch, Some("2"), &panel, None, None, None);
            // This process's runner asks one account's logins under either
            // name, so the last name's are forgotten.
            fs::remove_file(home.join(".local/state/larch/accounts.json")).expect("evidence");
            started
        };
        let entries = |directory: &Path| -> Vec<PathBuf> {
            fs::read_dir(directory)
                .expect("directory")
                .map(|entry| entry.expect("entry").path())
                .collect()
        };
        // A directory in its place, which no file can replace.
        let ledger = looped.dir().join("sessions.tsv");
        let record = || entries(&home.join(".local/state/larch/epics")).remove(0);
        let why = start("home", &|| {
            assert!(record().join("selection").exists());
            fs::create_dir(&ledger).expect("no ledger");
            Ok(())
        })
        .expect_err("no ledger");
        assert!(why.contains("sessions.tsv"), "{why}");
        assert_eq!(entries(&record()), Vec::<PathBuf>::new());
        fs::remove_dir(&ledger).expect("a ledger");

        let why = start("home", &|| Err("a later fact".to_owned())).expect_err("no fact");
        assert!(why.contains("a later fact"), "{why}");
        assert_eq!(entries(&record()), Vec::<PathBuf>::new());

        start("work", &|| Ok(())).expect("another account");
        assert_eq!(
            questions(&logins),
            [
                ("claude auth status", 3),
                ("claude auth status --json", 3),
                ("codex app-server", 1),
                ("codex login status", 3)
            ]
        );
    }

    /// #9834: `loop-start` reads the driver's transcript before it asks the
    /// panel, and both are one account's.
    #[test]
    fn a_pairing_changed_after_the_transcript_is_found_admits_no_panel() {
        const HERE: &str = "a_pairing_changed_after_the_transcript_is_found_admits_no_panel";
        const SESSION: &str = "0b6fd1c2-aaaa";
        let _starts =
            larch_unit_test_starts::starting_programs_here_or_in_child("LARCH_TEST_ACCOUNT_HOME");
        let Some(home) = env::var_os("LARCH_TEST_ACCOUNT_HOME").map(PathBuf::from) else {
            again_with_an_account(HERE);
            return;
        };
        let (_looped, account, logins) = loop_of_two(&home);
        set_test_var("LARCH_ACCOUNT", "work");
        set_test_var("CLAUDE_CODE_SESSION_ID", SESSION);
        for directory in ["claude", "other"] {
            let project = home.join(directory).join("projects/p");
            fs::create_dir_all(&project).expect("project");
            fs::write(project.join(format!("{SESSION}.jsonl")), "{}\n").expect("transcript");
        }
        let found = driver_transcript(None).expect("a transcript");
        assert!(found.starts_with(home.join("claude")), "{found:?}");
        // The name `work` now has the other's Claude.
        let config = home.join(".config/larch/larch.toml");
        let paired = fs::read_to_string(&config).expect("accounts");
        let changed = paired
            .replace("~/other", "~/moved")
            .replace("~/claude", "~/other");
        fs::write(&config, changed).expect("accounts");
        let why = EpicPanel::new(&account, &shipped)
            .probe()
            .expect_err("another pairing");
        assert!(why.contains("changed after this command"), "{why}");
        driver_transcript(None).expect_err("another pairing");
        assert_eq!(questions(&logins), []);
    }

    /// #9834: a replacement that holds the accounts' lock as the epic is bound
    /// changes the pairing the panel was admitted by.
    #[test]
    fn a_pairing_replaced_before_the_first_binding_binds_nothing() {
        const HERE: &str = "a_pairing_replaced_before_the_first_binding_binds_nothing";
        let _starts =
            larch_unit_test_starts::starting_programs_here_or_in_child("LARCH_TEST_ACCOUNT_HOME");
        let Some(home) = env::var_os("LARCH_TEST_ACCOUNT_HOME").map(PathBuf::from) else {
            again_with_an_account(HERE);
            return;
        };
        let (_looped, account, logins) = loop_of_two(&home);
        set_test_var("LARCH_ACCOUNT", "work");
        let panel = EpicPanel::new(&account, &shipped);
        panel.probe().expect("admitted");
        let config = home.join(".config/larch/larch.toml");
        let paired = fs::read_to_string(&config).expect("accounts");
        let state = home.join(".local/state/larch");
        let replacement = lock_accounts(&state).expect("the replacement's");
        std::thread::scope(|scope| {
            scope.spawn(|| {
                // Long enough for the start to wait for the lock.
                std::thread::sleep(std::time::Duration::from_millis(500));
                fs::write(&config, paired.replace("~/claude", "~/moved")).expect("accounts");
                drop(replacement);
            });
            let why = panel.bind(Path::new("/lock")).expect_err("another pairing");
            assert!(why.contains("changed after this command"), "{why}");
        });
        assert!(!state.join("epics").exists(), "nothing is recorded");
        assert_eq!(
            questions(&logins),
            [
                ("claude auth status", 1),
                ("claude auth status --json", 1),
                ("codex app-server", 1),
                ("codex login status", 3)
            ]
        );
    }

    /// A loop's epic in `home`, whose accounts are `work` and `home`, with a
    /// Claude signed in as its directory's `who`.
    fn loop_of_two(home: &Path) -> (Loop, EpicAccount, Arc<AnsweringRunner>) {
        let config = home.join(".config/larch/larch.toml");
        let accounts = fs::read_to_string(&config).expect("accounts");
        fs::create_dir_all(home.join("other")).expect("directory");
        fs::write(
            &config,
            format!("{accounts}[accounts.home]\nclaude = \"~/other\"\n"),
        )
        .expect("accounts");
        fs::write(home.join("who"), "ada@example.com").expect("who");
        fs::write(
            home.join("codex/auth.json"),
            r#"{"auth_mode":"chatgpt","tokens":{"refresh_token":"x"}}"#,
        )
        .expect("login");
        let looped = Loop::new(ForgeKind::GitHub);
        for name in ["HOME", "PATH"] {
            set_test_var(name, &env::var(name).expect("the child's own"));
        }
        // A plain terminal, which `LARCH_ACCOUNT` alone selects for.
        set_test_var("CLAUDE_CONFIG_DIR", "");
        let account = EpicAccount::of_epic(looped.epic).expect("record");
        let logins = logins(home);
        set_test_programs(logins.clone());
        (looped, account, logins)
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "a panel's settings may fail to be read"
    )]
    fn shipped() -> Result<(PanelPins, ProbeLimits), String> {
        Ok((
            super::super::spied_clis::known_pins(),
            probe_limits(|_| None).expect("limits"),
        ))
    }

    /// An epic's panel of which `down` are down, whatever the machine's CLIs
    /// answer.
    struct Answering<'a> {
        epic: EpicPanel<'a>,
        down: &'static [&'static str],
        /// Called once the epic is bound; its error is the binding's.
        bound: &'a dyn Fn() -> Result<(), String>,
    }

    impl StartPanel for Answering<'_> {
        fn probe(&self) -> Result<Vec<ReviewerProbe>, String> {
            self.epic.probe().map(|_| panel(self.down))
        }

        fn probe_setups(&self, setups: &[roles::Setup]) -> Result<Vec<SetupProbe>, String> {
            self.epic.probe_setups(setups)
        }

        fn bind(&self, lock: &Path) -> Result<(), String> {
            self.epic.bind(lock)?;
            (self.bound)()
        }

        fn unbind(&self) -> Result<(), String> {
            self.epic.unbind()
        }
    }

    #[test]
    fn a_call_is_given_the_prompt_cache_lifetime_that_the_user_chose() {
        set_test_var("CLAUDE_CODE_PROMPT_CACHE_TTL", "1h");
        let chosen = (
            ChildEnvironment::ClaudeCodePromptCacheTtl,
            OsString::from("1h"),
        );
        assert!(call_environment().variables.contains(&chosen));
    }

    /// #9834: Claude keeps its login where no file shows it, so it is asked
    /// before every call: the same user goes on, and another one stops.
    #[test]
    fn a_claude_login_replaced_within_a_session_stops_the_next_call() {
        const HERE: &str = "a_claude_login_replaced_within_a_session_stops_the_next_call";
        let _starts =
            larch_unit_test_starts::starting_programs_here_or_in_child("LARCH_TEST_ACCOUNT_HOME");
        let Some(home) = env::var_os("LARCH_TEST_ACCOUNT_HOME").map(PathBuf::from) else {
            again_with_an_account(HERE);
            return;
        };
        let logins = logins(&home);
        set_test_programs(logins.clone());
        let accounts = call_environment().accounts;
        let account = EpicAccount::at(home.join("epics/one"));
        account.bind(&accounts).expect("bound");
        let sign_in = |who| fs::write(home.join("claude/who"), who).expect("who");
        sign_in("ada@example.com");
        for _ in 0..2 {
            account
                .recheck(&accounts, Cli::Opus)
                .expect("the same user");
        }
        sign_in("bob@example.com");
        let why = account
            .recheck(&accounts, Cli::Fable)
            .expect_err("another user");
        assert!(why.starts_with("infrastructure: "), "{why}");
        assert!(why.contains("identity-mismatch"), "{why}");
        sign_in("ada@example.com");
        account.recheck(&accounts, Cli::Opus).expect("repaired");
        // Each time anew: no file shows that the login changed.
        assert_eq!(questions(&logins), [("claude auth status --json", 4)]);
    }

    /// #9834: why no login can be used reaches the reviewers' log and the
    /// session's brief with no account's label.
    #[test]
    fn a_refusal_in_the_log_and_the_brief_names_no_account() {
        const HERE: &str = "a_refusal_in_the_log_and_the_brief_names_no_account";
        let _starts =
            larch_unit_test_starts::starting_programs_here_or_in_child("LARCH_TEST_ACCOUNT_HOME");
        let Some(home) = env::var_os("LARCH_TEST_ACCOUNT_HOME").map(PathBuf::from) else {
            again_with_an_account(HERE);
            return;
        };
        let two =
            "[accounts.hush-a]\nclaude = \"~/claude\"\n[accounts.hush-b]\nclaude = \"~/bin\"\n";
        for (config, label) in [
            (two, "hush-c"),
            (two, ""),
            (
                "[accounts.hush-a]\nclaude = \"~/claude\"\n[accounts.hush-b]\nclaude = \"~/claude\"\n",
                "hush-a",
            ),
            (
                "[accounts.hush-a]\nclaude = \"~/claude\"\ncodexx = 1\n",
                "hush-a",
            ),
        ] {
            fs::write(home.join(".config/larch/larch.toml"), config).expect("accounts");
            for (name, value) in [
                ("HOME", home.display().to_string()),
                ("PATH", env::var("PATH").expect("the child's own")),
                ("LARCH_ACCOUNT", label.to_owned()),
            ] {
                set_test_var(name, &value);
            }
            let pins = super::super::spied_clis::known_pins();
            let limits = probe_limits(|_| None).expect("limits");
            let (probes, _) = probe_bound(None, &pins, &limits).expect("a panel");
            let log = home.join("reviewers.log");
            append_log(&log, "2026-12-26T00:00:00Z", &report_lines(&probes)).expect("log");
            let logged = fs::read_to_string(&log).expect("log");
            let (lines, brief) = admit(&probes, false).expect("the brief's value");
            for text in [&logged, &lines.join("\n"), &brief] {
                assert!(text.contains("codex unavailable") || text.contains("codex\tunavailable"));
                assert!(!text.contains("hush"), "{text}");
            }
            fs::remove_file(log).expect("log");
        }
    }

    /// A step whose calls run under the account `work`, with a Codex signed
    /// in as `ada@example.com`.
    struct Signed {
        home: PathBuf,
        setup: Setup,
        clone: PathBuf,
        logins: Arc<AnsweringRunner>,
    }

    impl Signed {
        /// `None` once `test` ran in a process of its own with the account.
        fn here(test: &str) -> Option<Self> {
            let Some(home) = env::var_os("LARCH_TEST_ACCOUNT_HOME").map(PathBuf::from) else {
                again_with_an_account(test);
                return None;
            };
            let setup = setup(ForgeKind::GitHub);
            let logins = logins(&home);
            set_test_programs(logins.clone());
            let clone = setup.clone();
            // The scratch step's setup sets some of these.
            for name in ["HOME", "LARCH_ACCOUNT", "OPENAI_API_KEY", "PATH"] {
                set_test_var(name, &env::var(name).expect("the child's own"));
            }
            let signed = Self {
                home,
                setup,
                clone,
                logins,
            };
            signed.sign_in("ada@example.com");
            Some(signed)
        }

        fn sign_in(&self, who: &str) {
            fs::write(self.home.join("who"), who).expect("who");
            // Another file each time, as a new login writes.
            fs::write(
                self.home.join("codex/auth.json"),
                format!(r#"{{"auth_mode":"chatgpt","tokens":{{"refresh_token":"{who}"}}}}"#),
            )
            .expect("login");
        }

        /// Codex's review of `round`, posted on the PR `post`.
        fn call(&self, round: &str, post: Option<&str>) -> Result<Outcome, String> {
            self.attempt(round, "1", post)
        }

        fn attempt(
            &self,
            round: &str,
            attempt: &str,
            post: Option<&str>,
        ) -> Result<Outcome, String> {
            let mut args = self.setup.args(&self.clone, "review", round);
            args.attempt = Some(attempt.to_owned());
            args.post = post.map(str::to_owned);
            let given = call_environment();
            assert!(!given.codex_env_key);
            let pins = super::super::spied_clis::known_pins();
            let limits = cli_limits(|_| None).expect("limits");
            signed_in(
                &self.setup.run,
                &args,
                Cli::Codex,
                &given.accounts,
                |account| {
                    let made = CallSetup {
                        runner: &*self.setup.programs,
                        pins: &pins,
                        limits: &limits,
                        environment: &given.variables,
                        codex_env_key: given.codex_env_key,
                        codex_route: given.codex_route,
                        account: Some(account),
                    };
                    block_on(review_cli(
                        self.setup.world.dyn_forge(),
                        &self.setup.run,
                        &args,
                        &made,
                        std::future::pending(),
                    ))
                },
            )
        }

        /// The arguments of each call that Codex answered.
        fn calls(&self) -> Vec<String> {
            fs::read_to_string(self.setup.record.with_extension("args"))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    /// The CLIs' answers to who is signed in: `home`'s `who` for Codex, no one
    /// when it is empty, and `claude/who` or `ada` for Claude. Nothing
    /// answers a Claude once `claude-fails` is there.
    fn logins(home: &Path) -> Arc<AnsweringRunner> {
        let home = home.to_path_buf();
        Arc::new(AnsweringRunner::new(move |asked| {
            let said = match asked.line()[..] {
                ["codex", "app-server"] => {
                    let stdin = std::str::from_utf8(&asked.stdin).expect("text");
                    let messages = stdin.lines().map(|line| {
                        let message: Value = serde_json::from_str(line).expect("a message");
                        message["method"].as_str().expect("a method").to_owned()
                    });
                    let messages: Vec<_> = messages.collect();
                    assert_eq!(messages, ["initialize", "initialized", "account/read"]);
                    let who = fs::read_to_string(home.join("who")).expect("who");
                    let account = (!who.is_empty())
                        .then(|| json!({"type": "chatgpt", "email": who, "planType": "pro"}));
                    json!({"id": 1, "result": {"account": account}})
                }
                // The panel's own probe, whose answer no test takes.
                ["codex", "login", "status"] => {
                    return Some(ProcessOutputBuilder::failure(1).build());
                }
                ["claude", "auth", "status"] | ["claude", "auth", "status", "--json"] => {
                    if home.join("claude-fails").exists() {
                        return Some(ProcessOutputBuilder::failure(1).build());
                    }
                    let who = fs::read_to_string(home.join("claude/who"));
                    json!({"loggedIn": true, "authMethod": "claude.ai",
                        "apiProvider": "firstParty",
                        "email": who.as_deref().unwrap_or("ada"), "orgId": "o"})
                }
                _ => return None,
            };
            let said = format!("{said}\n");
            Some(ProcessOutputBuilder::success().stdout(said).build())
        }))
    }

    /// How often each question was asked so far.
    fn questions(logins: &AnsweringRunner) -> Vec<(&'static str, usize)> {
        let asked = logins.asked();
        let lines: Vec<_> = asked.iter().map(|asked| asked.line().join(" ")).collect();
        let times = |question| lines.iter().filter(|line| *line == question).count();
        [
            "claude auth status",
            "claude auth status --json",
            "codex app-server",
            "codex login status",
        ]
        .map(|question| (question, times(question)))
        .into_iter()
        .filter(|(_, times)| *times > 0)
        .collect()
    }

    /// Run `test` again in a process of its own whose home has one account,
    /// `work`, for [`logins`].
    fn again_with_an_account(test: &str) {
        let home = tempfile::tempdir().expect("home");
        let root = fs::canonicalize(home.path()).expect("home");
        for directory in [".config/larch", "claude", "codex", "bin"] {
            fs::create_dir_all(root.join(directory)).expect("directory");
        }
        fs::write(
            root.join(".config/larch/larch.toml"),
            "[accounts.work]\nclaude = \"~/claude\"\ncodex = { home = \"~/codex\" }\n",
        )
        .expect("accounts");
        // Only looked for: a changed file makes its login a question again.
        fs::write(root.join("bin/codex"), "").expect("codex");
        fs::write(root.join("bin/claude"), "").expect("claude");
        for name in ["codex", "claude"] {
            let runs = fs::Permissions::from_mode(0o755);
            fs::set_permissions(root.join("bin").join(name), runs).expect("runs");
        }
        let (_, module) = module_path!().split_once("::").expect("a crate's module");
        let mut command = std::process::Command::new(env::current_exe().expect("test")); // lint-subprocess-via-runner: ok test-only child with an environment of its own
        for name in [
            "CLAUDECODE",
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "XDG_STATE_HOME",
        ] {
            command.env_remove(name);
        }
        let output = command
            .args([&format!("{module}::{test}"), "--exact"])
            .env("HOME", &root)
            .env("LARCH_TEST_ACCOUNT_HOME", &root)
            .env("LARCH_ACCOUNT", "work")
            .env("OPENAI_API_KEY", "excluded")
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", root.join("bin").display()),
            )
            .output()
            .expect("the test");
        let both = [output.stdout, output.stderr].concat();
        let said = String::from_utf8_lossy(&both);
        assert!(output.status.success(), "{said}");
        assert!(said.contains(" 1 passed"), "{said}");
    }

    /// No file under `dir` holds one of `words`.
    fn no_private_evidence(dir: &Path, words: &[&str]) {
        let mut left = vec![dir.to_path_buf()];
        while let Some(path) = left.pop() {
            let kind = fs::symlink_metadata(&path).expect("entry").file_type();
            if kind.is_dir() {
                let entries = fs::read_dir(&path).expect("directory");
                left.extend(entries.map(|entry| entry.expect("entry").path()));
            } else if kind.is_file() {
                let text = String::from_utf8_lossy(&fs::read(&path).expect("file")).into_owned();
                for word in words {
                    assert!(!text.contains(word), "{word} in {}", path.display());
                }
            }
        }
    }
}
