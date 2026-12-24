//! A whole audit on each fake forge (#9242): every `larch audit-epic-run`
//! verb, in the skill's order, over one epic, one run directory and one fake
//! panel, so that a mismatch between two verbs shows here.
//!
//! The model's parts are the files of `fixtures/whole-audit`: the proposals,
//! the lists, the dispositions, and in `answers.txt` what each reviewer
//! answers and the session votes, after a line `=== <who>-<role>-<round>`,
//! with `-<attempt>` for one attempt alone. They hold `<epic>` for the epic's
//! reference, `<item>` for what stands before an audit item's number, `<pr>`
//! and `<pipelines>` as `fixtures/figures` do.

#[cfg(test)]
mod whole_audit {
    use super::super::{
        CheckArgs, DecisionsArgs, FiguresArgs, ReadArgs, RoundsArgs, StartArgs, check,
        figures_tests::audit_epic_run_figures_tests::{PROTOCOL_1, prices},
        file::{FileArgs, file},
        panel::{PanelArgs, panel},
        read, read_decisions,
        read_tests::audit_epic_run_read_tests::{LARCH, SKILL, upstream},
        rounds, stage, start,
        tally::{TallyArgs, tally},
        thread::{ThreadArgs, thread},
        write_figures,
    };
    use crate::{
        gitlab_service::with_test_gitlab,
        implement_epic_commands::{
            Verb,
            binding::{set_test_checkout, set_test_forge, set_test_github},
            bindings::{set_test_env, set_test_var},
        },
    };
    use larch_adapters::forge::GitLabOrigin;
    use larch_core::{
        gitlab::{GitLabHost, GitLabProjectPath},
        implement_epic::forge::{AccessTier, Account, Comment, ForgeKind, RunForge},
    };
    use larch_test_support::{
        AuditPanelClis, CLAUDE_SESSION, CODEX_THREAD, CURSOR_CHAT, FakeRunForge, run_account,
    };
    use std::{
        collections::BTreeMap,
        fs,
        path::{Path, PathBuf},
        process::Command,
        sync::Arc,
    };

    macro_rules! fixture {
        ($name:literal) => {
            include_str!(concat!("fixtures/whole-audit/", $name))
        };
    }

    const FORGES: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const REVIEWERS: [&str; 4] = ["codex", "cursor", "opus", "fable"];
    const EPIC: &str = fixture!("three-sessions.epic.txt");
    const FORGED_COSTS: &str = fixture!("forged-costs.txt");
    const FABLE_SESSION: &str = "7a1c2a3b-5d6e-4f70-8a9b-0c1d2e3f4a5b";
    const EPIC_TITLE: &str = "[EPIC] Ship";

    /// `EPIC`'s sessions: a normal end, a drain, and a broken record.
    const FIRST: &str = "20260106T080000Z-00a1";
    const SECOND: &str = "20260107T080000Z-00b2";
    const THIRD: &str = "20260108T080000Z-00c3";

    /// The audits: an earlier one filed at the destination, this one and the
    /// next, by the fake clock and the suffixes the tests give.
    const EARLIER: &str = "20251201T101500Z-4c2e";
    const AUDIT: &str = "19700112T134640Z-9f3a";
    const NEXT: &str = "19700112T134640Z-00b7";

    /// What the run directory holds after the vote: `run.tsv`, what `read`'s
    /// documentation names, and each later step's files.
    const RUN_FILES: &str = "accounts.tsv agents.tsv anomalies.md anomalies.tsv bugs.tsv checkpoints.tsv compactions.tsv contexts.tsv decisions.md drains.tsv drivers.tsv evidence.tsv faults.tsv figures.md figures.tsv followups.tsv found.tsv ignored.tsv list.md loop-requests.tsv loop-turns.tsv merges.tsv messages.tsv moved.tsv notices.tsv owner-contexts.tsv owner-gaps.tsv panel plan.md proposal.md review-codex.md review-cursor.md review-opus.md rounds run.tsv sessions sessions.tsv skill-commits.tsv skill-handoffs.tsv skill-issues.tsv skill-marks.tsv skill-reports.tsv skill-steps.tsv skills.tsv state.md state.tsv tally-1.md tally-2.md thread-1.md thread-2.md timeline.tsv vote-1-codex.md vote-1-cursor.md vote-1-fable.md vote-1-opus.md vote-1-session.md vote-2-codex.md vote-2-cursor.md vote-2-fable.md vote-2-opus.md vote-2-session.md voted.md waiting.tsv";

    /// What the model wrote for one epic.
    struct Script {
        epic: &'static str,
        proposal: &'static str,
        list: &'static str,
    }

    const THREE_SESSIONS: Script = Script {
        epic: EPIC,
        proposal: fixture!("proposal.md.txt"),
        list: fixture!("list.md.txt"),
    };
    const VERSION_58: Script = Script {
        epic: PROTOCOL_1[0],
        proposal: fixture!("protocol-1.proposal.md.txt"),
        list: fixture!("protocol-1.list.md.txt"),
    };

    /// Where an audit files, by `tools-config.toml`.
    #[derive(Clone, Copy, PartialEq)]
    enum Filing {
        Configured,
        DryRun,
        NoDestination,
    }

    /// The texts of a fixture after its lines `=== <mark>`.
    fn marked_parts(text: &str) -> Vec<(&str, String)> {
        text.strip_prefix("=== ")
            .expect("a first mark")
            .split("\n=== ")
            .map(|part| {
                let (mark, text) = part.split_once('\n').expect("a mark's text");
                (mark, format!("{}\n", text.trim_end_matches('\n')))
            })
            .collect()
    }

    fn answers() -> Vec<(&'static str, String)> {
        marked_parts(fixture!("answers.txt"))
    }

    /// Every file under `dir`, by path, but those under `without`.
    fn tree(dir: &Path, without: &[PathBuf]) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        for entry in fs::read_dir(dir).expect("directory").flatten() {
            let path = entry.path();
            if without.contains(&path) {
                continue;
            }
            if entry.file_type().expect("type").is_dir() {
                files.extend(tree(&path, without));
            } else {
                files.insert(path.clone(), fs::read(&path).expect("file"));
            }
        }
        files
    }

    /// One audited epic on one fake forge, a checkout to audit from, larch's
    /// own source, the fake panel, and the audit's run directory once `start`
    /// claimed it.
    struct World {
        kind: ForgeKind,
        forge: Arc<FakeRunForge>,
        root: tempfile::TempDir,
        clis: AuditPanelClis,
        /// The commit of larch's source, the snapshot.
        head: String,
        run: PathBuf,
        /// [`Self::outside`] before `start`.
        before: BTreeMap<PathBuf, Vec<u8>>,
        /// What the audit printed, a block a command, for the two forges to
        /// be compared.
        printed: String,
    }

    impl Drop for World {
        fn drop(&mut self) {
            set_test_forge(None);
            set_test_github(None);
            set_test_checkout(None);
            set_test_env(None);
        }
    }

    impl World {
        /// `epic` on a forge, with the untrusted comments beside its own.
        fn new(kind: ForgeKind, epic: &str, filing: Filing) -> Self {
            let world = Self::empty(kind, &marked_parts(epic)[0].1, filing);
            for (id, (mark, text)) in (1..).zip(marked_parts(epic).into_iter().skip(1)) {
                let body = format!("<!-- implement-epic:{mark} -->\n````text\n{text}````\n");
                world.comment(world.epic(), id, &run_account(), &body);
            }
            world
        }

        /// An epic of `body` with no comment.
        fn empty(kind: ForgeKind, body: &str, filing: Filing) -> Self {
            let root = tempfile::tempdir().expect("sandbox"); // lint-tempfile-dir: ok a disposable sandbox per test
            let path = root.path().canonicalize().expect("sandbox");
            for dir in ["home", "tmp", "checkout", "scratch", "larch"] {
                fs::create_dir(path.join(dir)).expect("sandbox dir");
            }
            let clis = AuditPanelClis::install(&path);
            let mut world = Self {
                kind,
                forge: Arc::new(FakeRunForge::new(kind)),
                root,
                clis,
                head: String::new(),
                run: PathBuf::new(),
                before: BTreeMap::new(),
                printed: String::new(),
            };
            world.head = world.larch_source();
            world.fill_forge(body);
            world.fill_panel();
            let config = match (filing, kind) {
                (Filing::NoDestination, _) => "",
                (_, ForgeKind::GitHub) => "[larch-epics]\nepic_repo = \"acme/audits\"\n",
                (_, ForgeKind::GitLab) => {
                    "[larch-epics]\nepic_group_url = \"https://forge.test/acme/audits\"\n"
                }
            };
            let checkout = world.path("checkout");
            fs::write(checkout.join("tools-config.toml"), config).expect("config");
            set_test_checkout(Some((checkout, Some("acme/widgets".to_owned()))));
            set_test_forge(Some(world.forge.clone() as Arc<dyn RunForge>));
            let var = |name: &str| world.path(name).display().to_string();
            set_test_env(Some(
                [
                    ("PATH", world.clis.path()),
                    ("HOME", var("home")),
                    ("TMPDIR", var("tmp")),
                    ("CLAUDE_PLUGIN_ROOT", var("larch")),
                    ("CURSOR_API_KEY", "fixture-cursor-credential".to_owned()),
                    ("LARCH_IMPLEMENT_EPIC_GRACE_SECONDS", "0.2".to_owned()),
                ]
                .map(|(name, value)| (name.to_owned(), value))
                .into(),
            ));
            world
        }

        /// A repository standing in for larch's upstream, and its commit: the
        /// same on every machine.
        fn larch_source(&self) -> String {
            for (name, text) in [
                ("crates/larch-core/Cargo.toml", "[package]\n"),
                (SKILL, "the skill\n"),
                ("docs/implement-epic.md", "the document\n"),
            ] {
                let file = self.path("larch").join(name);
                fs::create_dir_all(file.parent().expect("parent")).expect("dirs");
                fs::write(file, text).expect("source");
            }
            self.git("larch", &["init", "-q", "-b", "main"]);
            self.git("larch", &["add", "-A"]);
            self.git("larch", &["commit", "-qm", "first"]);
            self.git("larch", &["rev-parse", "HEAD"])
        }

        /// Git with no setting of the caller's: its environment and its
        /// configuration are the fixture's own.
        fn git(&self, dir: &str, args: &[&str]) -> String {
            let output = Command::new("git") // lint-subprocess-via-runner: ok test fixture builds a throwaway repo
                .current_dir(self.path(dir))
                .env_clear()
                .env("PATH", self.clis.path())
                .env("HOME", self.path("home"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
                .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .output()
                .expect("git");
            assert!(output.status.success(), "git {args:?}: {output:?}");
            String::from_utf8(output.stdout)
                .expect("text")
                .trim()
                .to_owned()
        }

        /// The epic, the PRs with the reviewed step's round files, the found
        /// issue, the anomalies' issues, one closed, the destination with an
        /// earlier audit, and larch's own repository on GitHub.
        fn fill_forge(&self, body: &str) {
            self.forge
                .add_issue(self.epic(), EPIC_TITLE, &self.own(body));
            self.forge.add_issue("acme/app#7", "A bug of s1", "");
            for (number, head) in [(11, "1"), (12, "2")] {
                let change = self.own(&format!("acme/app<pr>{number}"));
                self.forge
                    .add_change(&change, &format!("step-{number}"), &head.repeat(40));
            }
            let mut state = self.forge.state();
            // A member with read access alone passes for trusted on GitHub.
            for (account, tier) in [
                (run_account(), AccessTier::Write),
                (account("mallory"), AccessTier::Read),
            ] {
                for project in ["acme/widgets", "acme/app"] {
                    let tiers = state.tiers.entry(project.to_owned()).or_default();
                    tiers.insert(account.login.clone(), tier);
                }
                state.login_holders.insert(account.login, account.id);
            }
            let writers = ["run-bot", "op"].map(|login| (login.to_owned(), AccessTier::Write));
            state.tiers.insert("acme/audits".to_owned(), writers.into());
            drop(state);

            let earlier = self.own("<item>3");
            let section = format!(
                "The earlier proposal.\n\n<!-- larch:audit-epic-run-decisions:start {EARLIER} -->\n## The operator's decisions (2025-12-01)\n\n1. not taken: Drain at 180k\n   words: two runs show too little\n<!-- larch:audit-epic-run-decisions:end {EARLIER} -->\n"
            );
            self.forge
                .add_issue(&earlier, &self.audit_title(), &section);
            let mut state = self.forge.state();
            let item = state.issues.get_mut(&earlier).expect("item");
            item.open = false;
            item.author = Some(account("op"));
            drop(state);

            self.forge.add_issue("acme/app#5", "Two owners", "");
            self.forge.add_issue("acme/app#6", "The wait", "");
            let mut state = self.forge.state();
            state.issues.get_mut("acme/app#6").expect("issue").open = false;
            drop(state);
            upstream(LARCH, &[]);
        }

        /// The panel's answers: Fable's review never comes, and it keeps a
        /// session of its own once it votes.
        fn fill_panel(&self) {
            for (call, text) in answers() {
                self.clis.answer_to(call, &text);
            }
            self.clis.script(
                "claude",
                &format!(
                    "[ \"$reviewer-$task\" = fable-review-1 ] && sleep 60\n[ \"$reviewer\" = fable ] && json {FABLE_SESSION} || json {CLAUDE_SESSION}"
                ),
            );
        }

        /// Comments by an account that may not write: one imitates a session's
        /// costs at a lower price, one a round file, here and on the step's PR.
        fn forge_comments(&self) {
            let mallory = account("mallory");
            let costs =
                format!("<!-- implement-epic:costs:{FIRST} -->\n````text\n{FORGED_COSTS}````\n");
            self.comment(self.epic(), 901, &mallory, &costs);
            let round = round_file("findings-1.md", "## 1. other: nothing to see\n");
            self.comment(self.epic(), 902, &mallory, &round);
            self.comment(&self.own("acme/app<pr>11"), 903, &mallory, &round);
        }

        fn post_rounds(&self) {
            let change = self.own("acme/app<pr>11");
            for (id, name, text) in [
                (801, "findings-1.md", "## 1. blocking: no wait\n"),
                (
                    802,
                    "findings-2.md",
                    "## 1. blocking: the wait never ends\n",
                ),
            ] {
                self.comment(&change, id, &run_account(), &round_file(name, text));
            }
        }

        /// A comment by `author`. The GitHub binding reports every comment
        /// untrusted and the permission answer decides, so the `trusted` set
        /// here must not count; GitLab trusts an epic's notes by the run's
        /// account alone.
        fn comment(&self, target: &str, id: u32, author: &Account, body: &str) {
            let comment = Comment {
                id: id.to_string(),
                author: author.login.clone(),
                author_id: author.id.clone(),
                trusted: self.kind == ForgeKind::GitHub || author.id == run_account().id,
                body: self.own(body),
                created_at: String::new(),
                system: false,
            };
            let mut state = self.forge.state();
            if let Some(issue) = state.issues.get_mut(target) {
                issue.comments.push(comment);
            } else {
                let change = state.changes.get_mut(target).expect("a target");
                change.comments.push(comment);
            }
            drop(state);
        }

        const fn epic(&self) -> &'static str {
            match self.kind {
                ForgeKind::GitHub => "acme/widgets#12",
                ForgeKind::GitLab => "acme/tools&7",
            }
        }

        fn audit_title(&self) -> String {
            self.own("/audit-epic-run: <epic>: what its runs say to change in the skills")
        }

        /// What each mark of a fixture or a golden file is on this forge.
        fn marks(&self) -> Vec<(&'static str, &'static str)> {
            match self.kind {
                ForgeKind::GitHub => vec![
                    ("<epic>", self.epic()),
                    ("<item>", "acme/audits#"),
                    ("acme/app<pr>", "acme/app#"),
                    ("<pipelines>", "/actions/runs/"),
                    ("#<comment>", "#issuecomment-"),
                    ("<key>", "[larch-epics] epic_repo"),
                    ("<forge>", "github"),
                ],
                ForgeKind::GitLab => vec![
                    ("<epic>", self.epic()),
                    ("<item>", "acme/audits&"),
                    ("acme/app<pr>", "acme/app!"),
                    ("<pipelines>", "/-/pipelines/"),
                    ("#<comment>", "#note_"),
                    ("<key>", "[larch-epics] epic_group_url"),
                    ("<forge>", "gitlab"),
                ],
            }
        }

        /// `text` with its marks as this forge writes them.
        fn own(&self, text: &str) -> String {
            self.marks()
                .iter()
                .fold(text.to_owned(), |text, (mark, own)| text.replace(mark, own))
        }

        /// `text` with this forge's references as marks, and the paths of the
        /// run directory and larch's commit named.
        fn neutral(&self, text: &str) -> String {
            let text = text
                .replace(&self.run.display().to_string(), "<run>")
                .replace(&self.head, "<head>");
            self.marks().iter().fold(text, |text, (mark, own)| {
                // An issue of the app is written the same on both forges.
                if *mark == "acme/app<pr>" {
                    return text
                        .replace(&format!("{own}11"), "acme/app<pr>11")
                        .replace(&format!("{own}12"), "acme/app<pr>12");
                }
                text.replace(own, mark)
            })
        }

        fn path(&self, name: &str) -> PathBuf {
            self.root.path().canonicalize().expect("sandbox").join(name)
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.run.join(name), self.own(text)).expect(name);
        }

        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.run.join(name))
                .unwrap_or_else(|error| panic!("{name}: {error}"))
        }

        /// Every file but the run directory's and the fake CLIs' own records.
        fn outside(&self) -> BTreeMap<PathBuf, Vec<u8>> {
            let mut without = self.clis.records();
            without.push(self.run.clone());
            tree(&self.path(""), &without)
        }

        /// The audit has written nothing outside its run directory, from
        /// before `start` on.
        fn wrote_only_its_run(&self) {
            assert!(self.run.starts_with(self.path("scratch")));
            assert_eq!(
                self.outside(),
                self.before,
                "written outside the run directory"
            );
        }

        fn writes(&self) -> Vec<String> {
            self.forge.state().calls.clone()
        }

        /// The lines and the exit of a command that has written nothing to
        /// the forge, by the interface or by a CLI.
        fn quiet(&mut self, command: &str, verb: Verb) -> (Vec<String>, u8) {
            let outcome = verb.unwrap_or_else(|why| panic!("{command}: refused {why}"));
            assert_eq!(self.writes(), Vec::<String>::new(), "{command}");
            assert_eq!(self.clis.forge_calls(), "", "{command}");
            let lines = outcome.lines.join("\n");
            let text = self.neutral(&format!("$ {command}\n{lines}\nexit {}\n", outcome.code));
            self.printed.push_str(&text);
            (
                text.lines().skip(1).map(str::to_owned).collect(),
                outcome.code,
            )
        }

        /// The lines of a [`Self::quiet`] command, which must exit with 0,
        /// with this forge's references as marks.
        fn lines(&mut self, command: &str, verb: Verb) -> Vec<String> {
            let (mut lines, code) = self.quiet(command, verb);
            assert_eq!(code, 0, "{command}: {lines:?}");
            lines.pop();
            lines
        }

        /// `start`, whose audit id ends with `suffix`; the run directory is
        /// the audit's from here on.
        fn start(&mut self, suffix: u16, dry_run: bool) -> Vec<String> {
            let args = StartArgs {
                epic: self.epic().to_owned(),
                scratch: self.path("scratch"),
                dry_run,
            };
            // An earlier audit's run directory is outside this one's.
            self.run = PathBuf::new();
            self.before = self.outside();
            let begin = || start(&args, || suffix);
            let started = match self.kind {
                ForgeKind::GitHub => begin(),
                ForgeKind::GitLab => {
                    let origin = GitLabOrigin {
                        host: GitLabHost::parse("forge.test").expect("host"),
                        project: GitLabProjectPath::parse("acme/widgets").expect("project"),
                    };
                    with_test_gitlab(origin, "http://127.0.0.1:9", begin)
                }
            };
            if let Ok(outcome) = &started {
                let dir = outcome.lines[0].strip_prefix("run ").expect("run line");
                self.run = PathBuf::from(dir);
            }
            self.lines("start", started)
        }

        fn read_epic(&mut self) -> Vec<String> {
            let run = self.run.clone();
            self.lines("read", read(&ReadArgs { run }, |_| None))
        }

        fn figures(&mut self) {
            let args = FiguresArgs {
                run: self.run.clone(),
                session: None,
                beside: None,
                path: true,
            };
            let verb = write_figures(&args, |_| None, &prices(), stage);
            assert_eq!(self.lines("figures", verb), ["<run>/figures.md"]);
        }

        /// `check` of `text` as the proposal: its lines and exit.
        fn check(&mut self, text: &str) -> (Vec<String>, u8) {
            self.write("proposal.md", text);
            let verb = check(&CheckArgs {
                run: self.run.clone(),
                proposal: self.run.join("proposal.md"),
            });
            let (mut lines, code) = self.quiet("check", verb);
            lines.pop();
            (lines, code)
        }

        fn decisions(&mut self) -> Vec<String> {
            let args = DecisionsArgs {
                run: self.run.clone(),
                count: "5".to_owned(),
            };
            self.lines("decisions", read_decisions(&args, |_| None))
        }

        /// One call of a reviewer, which must run in its clone at the
        /// snapshot with read-only tools. A call that times out is killed at
        /// its limit, on a loaded machine before the fake has recorded all of
        /// it (#9823), so its record is not read.
        fn call(&mut self, reviewer: &str, role: &str, round: usize) -> (String, u8) {
            // Fable's review alone is meant to time out.
            let times_out = (reviewer, role) == ("fable", "review");
            let seconds = if times_out { "2" } else { "" };
            set_test_var("LARCH_AUDIT_EPIC_RUN_REVIEW_SECONDS", seconds);
            let before = self.logged();
            let verb = panel(&PanelArgs {
                run: Some(self.run.clone()),
                reviewer: Some(reviewer.to_owned()),
                role: Some(role.to_owned()),
                round: Some(round.to_string()),
            });
            let (mut lines, code) = self.quiet(&format!("panel {reviewer} {role} {round}"), verb);
            lines.pop();
            if !times_out {
                let after = self.logged();
                let new: Vec<&String> =
                    after.iter().filter(|call| !before.contains(call)).collect();
                assert_eq!(new.len(), 1, "calls of {reviewer}: {new:?}, {lines:?}");
                assert!(new[0].starts_with(&format!("{reviewer}-{role}-{round}-")));
                self.read_only(reviewer, new[0]);
            }
            (lines.pop().expect("a last line"), code)
        }

        /// The calls the fakes answered, `<reviewer>-<role>-<round>-<attempt>`.
        fn logged(&self) -> Vec<String> {
            let mut calls: Vec<String> = fs::read_dir(self.path("home/log"))
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().into_string().expect("name");
                    name.strip_suffix(".argv").map(str::to_owned)
                })
                .collect();
            calls.sort();
            calls
        }

        fn argv(&self, call: &str) -> String {
            fs::read_to_string(self.path("home/log").join(format!("{call}.argv")))
                .expect("arguments")
                .replace('\n', " ")
        }

        fn read_only(&self, reviewer: &str, call: &str) {
            let argv = self.argv(call);
            let limit = match reviewer {
                "codex" => "read-only",
                "cursor" => "--mode ask",
                _ => "--tools Read,Grep,Glob --permission-mode dontAsk",
            };
            assert!(argv.contains(limit), "{call}: {argv}");
            let log = self.path("home/log").join(format!("{call}.tree"));
            let clone = self.run.join("panel").join(reviewer).join("clone");
            assert_eq!(
                fs::read_to_string(log).expect("tree"),
                format!("{}\n{}\n", clone.display(), self.head),
                "{call}"
            );
        }

        /// The four reviews: Codex finds two things, Cursor none, Opus answers
        /// at its second call, and Fable never.
        fn reviews(&mut self) {
            for (reviewer, attempts) in [
                ("codex", &["wrote"][..]),
                ("cursor", &["wrote"]),
                ("opus", &["failed malformed answer", "wrote"]),
                ("fable", &["failed timed out", "failed timed out"]),
            ] {
                for said in attempts {
                    let (line, code) = self.call(reviewer, "review", 1);
                    assert!(line.starts_with(said), "{reviewer}: {line}");
                    assert_eq!(code, if *said == "wrote" { 0 } else { 2 });
                }
            }
            assert_eq!(
                self.read("panel/snapshot"),
                format!("snapshot commit {} checkout\n", self.head)
            );
            let review = |reviewer: &str| self.read(&format!("review-{reviewer}.md"));
            assert_eq!(review("codex").matches("\n## ").count(), 2);
            assert_eq!(review("cursor"), format!("head: {}\n", self.head));
            assert_eq!(review("opus").matches("\n## ").count(), 1);
            assert!(!self.run.join("review-fable.md").exists());
            let failed = |reviewer: &str| self.read(&format!("panel/{reviewer}/review-1.failed"));
            assert_eq!(failed("opus").lines().count(), 1);
            assert_eq!(failed("fable").lines().count(), 2);
            // The retry goes on in the session the malformed answer left.
            assert!(!self.argv("opus-review-1-1").contains("--resume"));
            assert!(
                self.argv("opus-review-1-2")
                    .contains(&format!("--resume {CLAUDE_SESSION}"))
            );
            assert!(!self.run.join("panel/session-fable").exists());
        }

        fn thread(&mut self, round: usize) -> Vec<String> {
            let mut faults = Vec::new();
            let verb = thread(
                &ThreadArgs {
                    run: self.run.clone(),
                    round: round.to_string(),
                },
                &mut faults,
            );
            assert_eq!(String::from_utf8(faults).expect("text"), "");
            self.lines("thread", verb)
        }

        /// The ballots of a round, the session's first, and their tally.
        fn vote(&mut self, round: usize) -> Vec<String> {
            let session = format!("session-vote-{round}");
            let (_, ballots) = answers()
                .into_iter()
                .find(|(call, _)| *call == session)
                .expect("the session's ballots");
            self.write(&format!("vote-{round}-session.md"), &ballots);
            for reviewer in REVIEWERS {
                let kept = format!("panel/session-{reviewer}");
                let had = self.run.join(&kept).exists();
                assert_eq!(had, reviewer != "fable" || round > 1, "{kept}");
                let (line, code) = self.call(reviewer, "vote", round);
                assert_eq!(
                    (line, code),
                    (format!("wrote <run>/vote-{round}-{reviewer}.md"), 0)
                );
                let session = match reviewer {
                    "codex" => CODEX_THREAD,
                    "cursor" => CURSOR_CHAT,
                    "opus" => CLAUDE_SESSION,
                    _ => FABLE_SESSION,
                };
                assert_eq!(self.read(&kept), format!("{session}\n"));
                // Cursor's chat is made before its first call, and named in it.
                if reviewer != "cursor" {
                    let argv = self.argv(&format!("{reviewer}-vote-{round}-1"));
                    assert_eq!(argv.contains(session), had, "{argv}");
                }
            }
            let mut faults = Vec::new();
            let verb = tally(
                &TallyArgs {
                    run: self.run.clone(),
                    round: round.to_string(),
                },
                |_| None,
                &mut faults,
            );
            assert_eq!(String::from_utf8(faults).expect("text"), "");
            self.lines("tally", verb)
        }

        /// `file`, run again while the run directory's lock is held: a process
        /// another test's thread starts inherits it until its `exec`.
        fn file(&self) -> Verb {
            let args = FileArgs {
                run: self.run.clone(),
                proposal: self.run.join("proposal.md"),
                dispositions: self.run.join("dispositions.tsv"),
            };
            for _ in 0..100 {
                match file(&args) {
                    Err(why) if why.contains(" is at work: ") => {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    verb => return verb,
                }
            }
            file(&args)
        }

        /// The steps from the checked proposal to the voted list.
        fn panel_and_vote(&mut self, list: &str) {
            self.reviews();
            self.write("list.md", list);
            assert_eq!(self.thread(1), ["wrote <run>/thread-1.md", "items 3"]);
            assert_eq!(
                self.vote(1),
                ["1 included form a", "2 open", "3 discarded", "due vote 2"]
            );
            let added = "form b (codex, cursor, session, round 1): Drain at 190k, once two sessions show it\n";
            assert!(self.read("list.md").contains(added));
            assert_eq!(self.thread(2), ["wrote <run>/thread-2.md", "items 1"]);
            assert_eq!(
                self.vote(2),
                [
                    "2 included form b",
                    "done included 2 discarded 1 undecided 0"
                ]
            );
        }

        /// `file` on the person's word: the lines of the first call, which a
        /// second one prints again, sending nothing.
        fn files(&self) -> Vec<String> {
            self.write("dispositions.tsv", fixture!("dispositions.tsv.txt"));
            assert_eq!(self.writes(), Vec::<String>::new());
            let first = self.file().expect("filed");
            assert_eq!(first.code, 0, "{:?}", first.lines);
            self.wrote_only_its_run();
            let writes = self.writes();
            assert_eq!(
                writes,
                [
                    self.own("create-item <item>101"),
                    self.own("comment <epic>")
                ]
            );
            let again = self.file().expect("filed already");
            assert_eq!((&again.lines, again.code), (&first.lines, 0));
            assert_eq!(self.writes(), writes);
            self.wrote_only_its_run();
            first.lines
        }

        /// `file`, called where the skill never calls it.
        fn refuses_to_file(&self) -> String {
            self.write("dispositions.tsv", fixture!("dispositions.tsv.txt"));
            let why = self.file().expect_err("refused");
            assert_eq!(self.writes(), Vec::<String>::new());
            assert!(!self.run.join("filing").exists());
            self.wrote_only_its_run();
            self.neutral(&why)
        }
    }

    /// An account of the forge other than the audit's own.
    fn account(login: &str) -> Account {
        Account {
            id: format!("id-{login}"),
            login: login.to_owned(),
        }
    }

    fn round_file(name: &str, text: &str) -> String {
        format!("<!-- implement-epic:s1:{name} -->\nA round file.\n\n````text\n{text}````\n")
    }

    /// `text` against a golden file, both forges' the same once neutral.
    fn matches(world: &World, text: &str, golden: &str) {
        let text = world.neutral(text);
        assert_eq!(text, golden, "{text}");
    }

    /// `start`'s lines, and what it keeps of them in `run.tsv`.
    fn starts(world: &mut World, filing: Filing) {
        let started = world.start(0x9f3a, filing == Filing::DryRun);
        let destination: &[&str] = if filing == Filing::NoDestination {
            &["destination none", "set <key>"]
        } else {
            &["destination acme/audits"]
        };
        assert_eq!(started[1], format!("audit {AUDIT}"));
        assert_eq!(started[2], "epic <epic> <forge> open");
        assert_eq!(started[3..], *destination);
        let facts = world.read("run.tsv");
        let dry = if filing == Filing::DryRun {
            "yes"
        } else {
            "no"
        };
        assert!(facts.contains(&format!("\ndry-run\t{dry}\n")), "{facts}");
        if filing == Filing::NoDestination {
            let key = world.own("\ndestination\tnone\ndestination-key\t<key>\n");
            assert!(facts.contains(&key), "{facts}");
        }
    }

    /// `read`: the sessions, the untrusted comment and the broken record's faults.
    fn reads(world: &mut World) {
        let read = world.read_epic();
        for line in ["sessions 3", "ignored 1", "faults 3", "verdict audit"] {
            assert!(read.iter().any(|said| said == line), "{line}: {read:?}");
        }
        assert_eq!(
            world.read("ignored.tsv"),
            "comment\tauthor\tblock\n901\tmallory\tcosts\n"
        );
        let faults = world.read("faults.tsv");
        for why in [
            "`table session`",
            "`table checkpoints`",
            "a line no writer wrote",
        ] {
            assert!(faults.contains(why), "{why}: {faults}");
        }
        assert!(
            faults.lines().skip(1).all(|fault| fault.starts_with(THIRD)),
            "{faults}"
        );
    }

    /// `figures` and `rounds`, with no figure from what is untrusted or unread.
    fn counts(world: &mut World) {
        world.figures();
        matches(
            world,
            &world.read("figures.md"),
            fixture!("figures.md.golden.txt"),
        );
        let cells = world.read("figures.tsv");
        matches(world, &cells, fixture!("figures.tsv.golden.txt"));
        let total = |value: &str, key: &str| {
            cells.contains(&format!(
                "Session against session\tTotal, dollars\t{key}\t{value}\t"
            ))
        };
        assert!(total("19.54", FIRST) && total("16.00", SECOND) && total("-", THIRD));

        let step = RoundsArgs {
            run: world.run.clone(),
            step: "s1".to_owned(),
        };
        let copied = world.lines("rounds", rounds(&step));
        assert_eq!(copied.len(), 3, "{copied:?}");
        assert!(copied[2].starts_with("ignored findings-1.md comment 903: by mallory"));
        assert!(world.read("rounds/s1/findings-1.md").contains("no wait"));
    }

    /// `check` of the proposal, and of one that calls a one-session cell a trend.
    fn checks_the_proposal(world: &mut World) {
        let proposal = THREE_SESSIONS.proposal;
        let trend = proposal.replace("**Scope**: single session", "**Scope**: trend");
        let (faults, code) = world.check(&trend);
        assert_eq!(
            (faults, code),
            (
                vec![
                    "check invalid".to_owned(),
                    "fault change 2: rests on 1 session, so its scope is `single session`, not `trend`"
                        .to_owned()
                ],
                2
            )
        );
        let checked = ["changes 2", "check ok"].map(str::to_owned).to_vec();
        assert_eq!(world.check(proposal), (checked, 0));
    }

    /// `decisions`, and the list the model writes after them.
    fn decides(world: &mut World, filing: Filing) -> String {
        let decided = world.decisions();
        let mut list = THREE_SESSIONS.list.to_owned();
        if filing == Filing::NoDestination {
            assert_eq!(decided[1], "audits 0: none");
            assert!(
                world
                    .read("decisions.md")
                    .contains("no destination is configured")
            );
            list = list.replace(
                "prior: <item>3: not taken: Drain at 180k; new since: a third session",
                "prior: none",
            );
        } else {
            assert_eq!(decided[1], "audits 1: <item>3");
            let held =
                format!("### Audit {EARLIER}, body, 2025-12-01\n\n1. not taken: Drain at 180k");
            assert!(world.read("decisions.md").contains(&held));
        }
        list
    }

    /// The audit of `EPIC` from `start` to the voted list, what each command
    /// left for the next one checked as it goes.
    fn audit(kind: ForgeKind, filing: Filing) -> World {
        let mut world = World::new(kind, EPIC, filing);
        world.post_rounds();
        world.forge_comments();
        starts(&mut world, filing);
        reads(&mut world);
        counts(&mut world);
        checks_the_proposal(&mut world);
        let list = decides(&mut world, filing);
        world.panel_and_vote(&list);
        if filing != Filing::NoDestination {
            matches(
                &world,
                &world.read("voted.md"),
                fixture!("voted.md.golden.txt"),
            );
        }
        world.wrote_only_its_run();
        let mut names: Vec<String> = fs::read_dir(&world.run)
            .expect("run")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .into_string()
                    .expect("name")
            })
            .collect();
        names.sort();
        assert_eq!(names.join(" "), RUN_FILES);
        world
    }

    #[test]
    fn a_whole_audit_is_filed_and_read_back_the_same_on_both_forges() {
        let printed = FORGES.map(|kind| {
            let mut world = audit(kind, Filing::Configured);
            let filed = world.files().join("\n") + "\n";
            let item = world.own("<item>101");
            let state = world.forge.state();
            let made = state.issues[&item].clone();
            let epic = state.issues[world.epic()].clone();
            drop(state);
            matches(&world, &made.body, fixture!("filed.md.golden.txt"));
            assert_eq!((made.title, made.parent), (world.audit_title(), None));
            let link = &epic.comments.last().expect("the link").body;
            let slash = if kind == ForgeKind::GitHub {
                "/"
            } else {
                "\\/"
            };
            assert_eq!(
                *link,
                format!(
                    "<!-- larch:audit-epic-run-filing {AUDIT} link -->\n{slash}audit-epic-run filed what this epic's runs say to change in the skills: {item} https://forge.test/{item}"
                )
            );
            let anchor = world.own("#<comment>");
            assert!(filed.contains(&format!("https://forge.test/{}{anchor}", world.epic())));
            let mut printed = world.neutral(&format!("{}{filed}", world.printed));

            // The next audit of the epic reads what this one filed. The calls
            // so far are `file`'s own.
            let writes = world.writes();
            world.forge.state().calls.clear();
            world.printed.clear();
            assert_eq!(world.start(0x00b7, false)[1], format!("audit {NEXT}"));
            assert_eq!(
                world.decisions()[1..3],
                ["audits 2: <item>101 <item>3", "not-counted 0"]
            );
            let decided = world.read("decisions.md");
            assert!(decided.contains(&format!("### Audit {AUDIT}, body, 1970-01-12\n")));
            assert!(
                decided.contains(&format!("(changed by {AUDIT}, item 2)")),
                "{decided}"
            );
            assert_eq!(writes.len(), 2);
            printed.push_str(&world.printed);
            printed.push_str(&world.neutral(&decided));
            printed
        });
        assert_eq!(printed[0], printed[1]);
    }

    #[test]
    fn a_dry_run_ends_with_the_voted_list_and_writes_nothing_to_the_forge() {
        for kind in FORGES {
            let world = audit(kind, Filing::DryRun);
            assert_eq!(
                world.refuses_to_file(),
                "the audit is a dry run, which files nothing"
            );
            assert!(world.run.join("voted.md").is_file());
        }
    }

    #[test]
    fn an_audit_with_no_destination_files_nothing_and_names_the_key() {
        for kind in FORGES {
            let world = audit(kind, Filing::NoDestination);
            assert_eq!(
                world.refuses_to_file(),
                "no destination for <forge>: set <key>"
            );
        }
    }

    #[test]
    fn a_version_58_epic_is_audited_voted_and_filed() {
        for kind in FORGES {
            let mut world = World::new(kind, VERSION_58.epic, Filing::Configured);
            world.start(0x9f3a, false);
            let read = world.read_epic();
            assert!(read.contains(&"protocols 1".to_owned()), "{read:?}");
            assert_eq!(read.last().map(String::as_str), Some("verdict audit"));
            world.figures();
            // What `figures` alone makes of it: `-` where nothing was recorded.
            for (name, golden) in [
                ("figures.md", PROTOCOL_1[1]),
                ("figures.tsv", PROTOCOL_1[2]),
            ] {
                assert_eq!(world.read(name), world.own(golden), "{name}");
            }
            let checked = ["changes 1", "check ok"].map(str::to_owned).to_vec();
            assert_eq!(world.check(VERSION_58.proposal), (checked, 0));
            world.decisions();
            world.panel_and_vote(VERSION_58.list);
            assert_eq!(world.files().len(), 2);
        }
    }

    #[test]
    fn an_epic_with_nothing_to_read_ends_before_any_reviewer() {
        let body = marked_parts(EPIC)[0].1.clone();
        for kind in FORGES {
            for (untrusted, verdict) in [
                (false, "verdict nothing-to-audit"),
                (true, "verdict nothing-readable"),
            ] {
                let mut world = World::empty(kind, &body, Filing::Configured);
                if untrusted {
                    world.forge_comments();
                }
                world.start(0x9f3a, false);
                let read = world.read_epic();
                assert_eq!(read.last().map(String::as_str), Some(verdict));
                let ignored = format!("ignored {}", u8::from(untrusted));
                assert!(read.contains(&ignored), "{read:?}");
                assert_eq!(world.clis.calls(), "");
            }
        }
    }
}
