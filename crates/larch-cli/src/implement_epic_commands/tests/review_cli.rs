//! `review-cli`'s staging (#9179) on both forges, with a scratch clone made
//! by `clone` from local bare repositories and a fake Codex.
#[cfg(test)]
mod review_cli_tests {
    use super::super::{World, block_on, names};
    use crate::{
        gitlab_service::with_test_gitlab,
        implement_epic_commands::{
            ReviewCliArgs, Run,
            binding::set_test_forge,
            bindings::set_test_var,
            clone::clone_step,
            review_cli::{CallSetup, review_cli, review_cli_verb},
        },
    };
    use larch_adapters::forge::GitLabOrigin;
    use larch_core::{
        ChildEnvironment,
        gitlab::{GitLabHost, GitLabProjectPath},
        implement_epic::{
            forge::{ChangeState, Comment, FailureKind, ForgeKind},
            panel_pins::PanelPins,
            settings::cli_limits,
            staging::{MERGED_LINE, prompt},
            table::{StateTable, Step, StepKind},
        },
    };
    use larch_test_support::{
        GitFixture, GitRepository, HttpResponse, HttpResponseBuilder, IssueServiceStub, StubRequest,
    };
    use serde_json::{Value, json};
    use std::{
        ffi::OsString,
        fs,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";
    const GITLAB_PROJECT: &str = "/api/v4/projects/g%2Fapp"; // lint-service-ownership: ok loopback fake GitLab route, not a client request
    const GITLAB_GRAPHQL: &str = "/api/graphql"; // lint-service-ownership: ok loopback fake GitLab route, not a client request

    fn git(repository: &GitRepository, arguments: &[&str]) -> String {
        let output = repository.git(arguments).expect("run git");
        assert!(
            output.success(),
            "git {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn in_clone(dir: &Path, arguments: &[&str]) -> String {
        let output = std::process::Command::new("git") // lint-subprocess-via-runner: ok test-only setup and check of the reviewer's clone
            .arg("-C")
            .arg(dir)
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

    fn commit(repository: &GitRepository, files: &[&str]) -> String {
        for file in files {
            repository
                .write(file, format!("{file}\n").as_bytes())
                .expect("write");
            git(repository, &["add", "--", file]);
        }
        git(repository, &["commit", "--quiet", "-m", files[0]]);
        git(repository, &["rev-parse", "HEAD"])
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
        bin: PathBuf,
        record: PathBuf,
        brief: PathBuf,
    }

    fn setup(kind: ForgeKind) -> Setup {
        let names = names(kind);
        let world = World::new(kind, names.epic);
        let source = GitRepository::builder(GitFixture::Refs)
            .build()
            .expect("fixture");
        git(&source, &["checkout", "--quiet", "-b", "low"]);
        commit(&source, &["low.txt"]);
        git(&source, &["checkout", "--quiet", "-b", "up"]);
        commit(&source, &["up.txt", "other.txt"]);
        git(&source, &["checkout", "--quiet", "main"]);
        let bare = source.workspace_root().join("served.git");
        let bare = bare.display().to_string();
        let root = source.root().display().to_string();
        git(&source, &["clone", "--quiet", "--bare", &root, &bare]);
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
        {
            let comment = |id: &str, author: &str, at: &str, body: &str, system: bool| Comment {
                id: id.to_owned(),
                author: author.to_owned(),
                trusted: true,
                body: body.to_owned(),
                created_at: at.to_owned(),
                system,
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
        run.save_table(&StateTable::new(vec![
            Step::new("s1", StepKind::Issue, Some(&issue)),
            Step::new("s2", StepKind::Issue, None),
        ]))
        .expect("table");
        let pr = |number: u32| format!("{}{}{number}", names.app, names.change);
        let prs = [pr(1), pr(2)];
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
            bin,
            record,
            brief,
        };
        setup.add(0, "low", "main");
        setup.add(1, "up", "low");
        setup.fake_codex();
        setup
    }

    impl Setup {
        fn head(&self, branch: &str) -> String {
            git(
                &self.source,
                &["rev-parse", &format!("refs/heads/{branch}")],
            )
        }

        /// Add PR `index + 1` from `branch` into `base` at the branch's head,
        /// with the forge's merge base of the two.
        fn add(&self, index: usize, branch: &str, base: &str) {
            let pr = &self.prs[index];
            self.world.forge.add_change(pr, branch, &self.head(branch));
            let merge_base = git(&self.source, &["merge-base", base, branch]);
            let mut state = self.world.forge.state();
            let change = state.changes.get_mut(pr).expect("change");
            change.base = base.to_owned();
            change.merge_base = Some(merge_base);
            change.title = format!("PR {}", index + 1);
            change.description = format!("Does part {}.", index + 1);
            drop(state);
        }

        /// Push `branch` to the served repository and give the forge its head.
        fn push(&self, index: usize, branch: &str) {
            git(
                &self.source,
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
        /// prompt, and answers.
        fn fake_codex(&self) {
            fs::create_dir_all(&self.bin).expect("bin");
            let record = self.record.display();
            let script = format!(
                r#"#!/bin/sh
echo started >> '{record}.started'
pwd > '{record}.pwd'
cat > '{record}.stdin'
while [ $# -gt 0 ]; do [ "$1" = --output-last-message ] && out="$2"; shift; done
printf 'the answer\n' > "$out"
echo '{{"type":"thread.started","thread_id":"{THREAD}"}}'
echo '{{"type":"turn.completed","usage":{{"input_tokens":10,"cached_input_tokens":4,"output_tokens":3}}}}'
"#
            );
            let path = self.bin.join("codex");
            fs::write(&path, script).expect("fake codex");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
        }

        fn started(&self) -> bool {
            self.record.with_extension("started").exists()
        }

        /// The reviewer's clone of the step, as `clone` makes it.
        fn clone(&self) -> PathBuf {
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

        fn call_with(&self, args: &ReviewCliArgs, pins: &PanelPins) -> Result<Vec<String>, String> {
            let limits = cli_limits(|_| None).expect("limits");
            let path = format!("{}:/usr/bin:/bin", self.bin.display());
            let environment = [(ChildEnvironment::Path, OsString::from(path))];
            let setup = CallSetup {
                pins,
                limits: &limits,
                environment: &environment,
                codex_env_key: false,
            };
            block_on(review_cli(
                self.world.dyn_forge(),
                &self.run,
                args,
                &setup,
                std::future::pending(),
            ))
            .map(|outcome| {
                assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
                outcome.lines
            })
        }

        fn call(&self, args: &ReviewCliArgs) -> Result<Vec<String>, String> {
            self.call_with(args, &PanelPins::shipped().expect("pins"))
        }
    }

    fn stage(clone: &Path, name: &str) -> PathBuf {
        clone.join(".git/scratch").join(name)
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
                ]
            );
            assert_eq!(
                listed(&dir),
                [
                    "brief.md",
                    "diff-1.patch",
                    "diff-2.patch",
                    "heads",
                    "issue.md",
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
            assert_eq!(in_clone(&clone, &["rev-parse", "HEAD"]), setup.head("up"));
            assert!(
                in_clone(&clone, &["status", "--porcelain=2", "--branch"])
                    .contains("# branch.head (detached)")
            );
            let stdin = fs::read_to_string(setup.record.with_extension("stdin")).expect("stdin");
            assert_eq!(
                stdin,
                prompt(&dir.display().to_string(), &clone.display().to_string())
            );
            let pwd = fs::read_to_string(setup.record.with_extension("pwd")).expect("pwd");
            assert_eq!(pwd.trim(), clone.display().to_string());
            let out = stage(&clone, "review-review-1-codex-1.out");
            assert_eq!(read(&out, "answer.md"), "the answer");
            assert!(out.join("call.stdout").is_file());
            assert!(
                in_clone(&clone, &["status", "--porcelain"]).is_empty(),
                "nothing staged is a change of the tree"
            );
        }
    }

    /// Acceptance 2: a stack whose lower PR merged and whose branch is gone.
    #[test]
    fn a_merged_lower_pr_stages_its_description_and_no_diff() {
        for kind in KINDS {
            let setup = setup(kind);
            git(
                &setup.source,
                &["merge", "--quiet", "--no-ff", "--no-edit", "low"],
            );
            git(&setup.source, &["push", "--quiet", &setup.bare, "main"]);
            git(&setup.source, &["push", "--quiet", &setup.bare, ":low"]);
            setup.change(0, |change| change.state = ChangeState::Merged);
            let merge_base = git(&setup.source, &["merge-base", "main", "up"]);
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
            let mut check = setup.args(&clone, "check", "2");
            check.findings = Some(setup.findings("## 1. blocking: one\n"));
            check.before = Some(format!("-,{}", setup.head("up")));
            setup.call(&check).expect("check");
            let fix = stage(&clone, "review-check-2-codex-1");
            assert!(!fix.join("fix-1.patch").exists());
            assert_eq!(read(&fix, "fix-2.patch"), "");
            check.before = Some("-,-".to_owned());
            let why = setup.call(&check).expect_err("open PR before -");
            assert!(why.contains("which is open"), "{why}");
            setup.change(1, |change| change.state = ChangeState::Merged);
            let why = setup
                .call(&setup.args(&clone, "review", "1"))
                .expect_err("all merged");
            assert!(why.contains("every PR is merged"), "{why}");
        }
    }

    impl Setup {
        fn findings(&self, text: &str) -> PathBuf {
            let path = self.world.scratch().join("findings-in.md");
            fs::write(&path, text).expect("findings");
            path
        }

        fn step_file(&self, name: &str, text: &str) {
            let dir = self.run.step_dir("s1").expect("step dir");
            fs::write(dir.join(name), text).expect("step file");
        }
    }

    /// Acceptance 3 and 6: a check stages its findings, answers, fix
    /// patches and `highest`; `--paths` limits the patches and adds the
    /// whole diff's short statistics.
    #[test]
    fn a_check_stages_the_findings_checked_their_answers_and_the_fix() {
        for kind in KINDS {
            let setup = setup(kind);
            let before = setup.head("up");
            git(&setup.source, &["checkout", "--quiet", "up"]);
            commit(&setup.source, &["fix.txt"]);
            setup
                .source
                .write("up.txt", b"up.txt\nfixed\n")
                .expect("write");
            git(&setup.source, &["commit", "--quiet", "-am", "fix up"]);
            git(&setup.source, &["checkout", "--quiet", "main"]);
            setup.push(1, "up");
            let clone = setup.clone();
            setup.step_file("triage-1.md", "## 9. keep: a\n## 4. drop: b\n");
            setup.step_file("findings-2-cursor.md", "## 30. blocking: this round's\n");
            setup.step_file("findings-1-codex.md", "## 2. blocking: earlier\n");
            let mut args = setup.args(&clone, "check", "2");
            args.findings = Some(setup.findings(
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
            args.paths = Some("up.txt,low.txt".to_owned());
            setup.call(&args).expect("check");
            let dir = stage(&clone, "review-check-2-codex-1");
            assert_eq!(
                listed(&dir),
                [
                    "answers.md",
                    "brief.md",
                    "diff-1.patch",
                    "diff-1.stat",
                    "diff-2.patch",
                    "diff-2.stat",
                    "findings.md",
                    "fix-1.patch",
                    "fix-2.patch",
                    "heads",
                    "highest",
                    "issue.md",
                    "pr-1.md",
                    "pr-2.md"
                ]
            );
            assert_eq!(
                read(&dir, "findings.md"),
                "## 2. blocking: two (open after round 1)\n\nsee\nsettled: 1\n\n## 7. blocking: seven (new)\n"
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
            assert!(fix.contains("+fixed") && !fix.contains("fix.txt"), "{fix}");
            assert!(!fix.contains("other.txt"), "{fix}");
            assert_eq!(read(&dir, "fix-1.patch"), "");
            let up = read(&dir, "diff-2.patch");
            assert!(up.contains("up.txt") && !up.contains("other.txt") && !up.contains("fix.txt"));
            assert_eq!(
                read(&dir, "diff-2.stat"),
                " 3 files changed, 4 insertions(+)\n",
                "the whole diff's counts"
            );
            let whole = in_clone(
                &clone,
                &["diff", "--shortstat", &setup.head("low"), &setup.head("up")],
            );
            assert_eq!(read(&dir, "diff-2.stat").trim(), whole);
            assert_eq!(
                read(&dir, "diff-1.stat"),
                " 1 file changed, 1 insertion(+)\n"
            );
        }
    }

    /// Acceptance 4: the forge's head newer than the clone's branch is
    /// staged, and the clone detached at it.
    #[test]
    fn the_forges_newer_head_is_staged_and_checked_out() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            git(&setup.source, &["checkout", "--quiet", "up"]);
            commit(&setup.source, &["late.txt"]);
            git(&setup.source, &["checkout", "--quiet", "main"]);
            setup.push(1, "up");
            in_clone(&clone, &["fetch", "--quiet", "origin"]);
            assert_ne!(in_clone(&clone, &["rev-parse", "up"]), setup.head("up"));
            setup
                .call(&setup.args(&clone, "review", "1"))
                .expect("review");
            let dir = stage(&clone, "review-review-1-codex-1");
            assert!(read(&dir, "heads").ends_with(&format!("{}\n", setup.head("up"))));
            assert!(read(&dir, "diff-2.patch").contains("late.txt"));
            assert_eq!(in_clone(&clone, &["rev-parse", "HEAD"]), setup.head("up"));
        }
    }

    /// Acceptance 4's refusals: each before any call, the clone unchanged.
    #[test]
    fn a_clone_that_cannot_show_the_staged_head_is_refused_unchanged() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            let args = setup.args(&clone, "review", "1");
            let up = setup.head("up");
            let refused = |why: &str| {
                let error = setup.call(&args).expect_err(why);
                assert!(error.contains(why), "{error}");
                assert!(!setup.started(), "no CLI started: {why}");
                assert!(!stage(&clone, "review-review-1-codex-1").exists(), "{why}");
                assert_eq!(in_clone(&clone, &["symbolic-ref", "--short", "HEAD"]), "up");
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
            in_clone(&clone, &["add", "tracked.txt"]);
            fs::write(&tracked, "base\n").expect("put back");
            refused("change to a tracked file");
            in_clone(&clone, &["reset", "--quiet", "--hard"]);
            in_clone(&clone, &["checkout", "--quiet", "low"]);
            fs::write(clone.join(".git/info/exclude"), "up.txt\n").expect("exclude");
            fs::write(clone.join("up.txt"), "mine\n").expect("ignored");
            let error = setup.call(&args).expect_err("ignored");
            assert!(error.contains("ignored up.txt"), "{error}");
            assert_eq!(
                in_clone(&clone, &["symbolic-ref", "--short", "HEAD"]),
                "low"
            );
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
    fn a_stack_after_a_lower_fix_diffs_from_the_lower_head() {
        for kind in KINDS {
            let setup = setup(kind);
            let old_low = setup.head("low");
            git(&setup.source, &["checkout", "--quiet", "low"]);
            commit(&setup.source, &["low-fix.txt"]);
            git(&setup.source, &["checkout", "--quiet", "up"]);
            git(&setup.source, &["merge", "--quiet", "--no-edit", "low"]);
            git(&setup.source, &["checkout", "--quiet", "main"]);
            setup.push(0, "low");
            setup.push(1, "up");
            let clone = setup.clone();
            setup
                .call(&setup.args(&clone, "review", "1"))
                .expect("review");
            let dir = stage(&clone, "review-review-1-codex-1");
            let up = read(&dir, "diff-2.patch");
            assert!(up.contains("up.txt") && !up.contains("low-fix.txt"), "{up}");
            assert_eq!(in_clone(&clone, &["rev-parse", "HEAD"]), setup.head("up"));
            git(&setup.source, &["checkout", "--quiet", "low"]);
            commit(&setup.source, &["low-late.txt"]);
            git(&setup.source, &["checkout", "--quiet", "main"]);
            setup.push(0, "low");
            in_clone(&clone, &["fetch", "--quiet", "origin"]);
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
            setup.change(0, |change| {
                change.source_project = Some("fork/app".to_owned());
            });
            setup.change(1, |change| change.merge_base = Some(old_low.clone()));
            let mut again = setup.args(&clone, "review", "1");
            again.attempt = Some("2".to_owned());
            setup.call(&again).expect("review");
            let dir = stage(&clone, "review-review-1-codex-2");
            let up = read(&dir, "diff-2.patch");
            assert!(up.contains("low-fix.txt") && up.contains("up.txt"), "{up}");
        }
    }

    /// A vote stages its thread.
    #[test]
    fn a_vote_stages_its_thread() {
        for kind in KINDS {
            let setup = setup(kind);
            let clone = setup.clone();
            let thread = setup.world.scratch().join("thread.md");
            fs::write(&thread, "## 1. accepted: x\n").expect("thread");
            let mut args = setup.args(&clone, "discuss", "1-2");
            args.thread = Some(thread);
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

    /// GitLab as it holds step `s1` of `setup`: project `g/app`, issue 5
    /// with its notes over two pages (oldest first only when asked for, a
    /// system note on the first page and the note that changes the
    /// requirement on the second), and both MRs with their diff refs.
    fn gitlab_answer(setup: &Setup) -> impl FnMut(&StubRequest) -> HttpResponse + Send + 'static {
        let low = setup.head("low");
        let up = setup.head("up");
        let main_base = git(&setup.source, &["merge-base", "main", "low"]);
        let note = |id: u64, author: &str, at: &str, body: &str, system: bool| {
            json!({"id": id, "body": body, "author": {"id": 10 + id, "username": author},
                "system": system, "created_at": at})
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
        move |request| {
            let (path, query) = request
                .path
                .split_once('?')
                .unwrap_or((request.path.as_str(), ""));
            let has = |pair: &str| query.split('&').any(|given| given == pair);
            match path.strip_prefix(GITLAB_PROJECT).unwrap_or(path) {
                "" => json_answer(
                    &json!({"id": 42, "path_with_namespace": "g/app", "merge_method": "ff"}),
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
                "/merge_requests/1" => {
                    json_answer(&change(1, "low", "main", &low, &main_base), None)
                }
                "/merge_requests/2" => json_answer(&change(2, "up", "low", &up, &low), None),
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
            IssueServiceStub::start_with_handler(gitlab_answer(&setup)).expect("GitLab stub");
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
        let up = read(&dir, "diff-2.patch");
        assert!(up.contains("up.txt") && !up.contains("low.txt"), "{up}");
        assert_eq!(in_clone(&clone, &["rev-parse", "HEAD"]), setup.head("up"));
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
                    && (request.path.starts_with(GITLAB_PROJECT) || request.path == GITLAB_GRAPHQL)
            }),
            "every request went to the run's origin project: {:?}",
            requests
                .iter()
                .map(|request| request.path.as_str())
                .collect::<Vec<_>>()
        );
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
                ("check", "before", "", "needs --before and --findings"),
                ("check", "findings", "", "needs --before and --findings"),
                ("check", "before", "abc", "--before names 1 heads"),
                ("review", "only", "1", "--only is a check's"),
                ("check", "only", "3", "names finding 3"),
                ("check", "only", "x", "no finding number"),
                ("check", "for", "gemini", "names no CLI"),
                ("review", "step", "nope", "no step `nope`"),
                ("review", "step", "s2", "has no issue"),
                ("review", "prs", &missing, "cannot read"),
                ("review", "post", &missing, "--post"),
            ] {
                let mut args = setup.args(&clone, role, "1");
                if role == "check" {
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
            setup
                .world
                .forge
                .script_refusal("comments", FailureKind::Other, "forge down");
            let error = setup.call(&review()).expect_err("forge");
            assert!(error.contains("forge down"), "{error}");
            assert!(!setup.started(), "no CLI started");
            assert!(!clone.join(".git/scratch").exists(), "nothing staged");
            assert_eq!(in_clone(&clone, &["symbolic-ref", "--short", "HEAD"]), "up");
        }
    }

    /// Malformed settings and a `-fast` pin are refused by the command
    /// before any forge read.
    #[test]
    fn malformed_settings_and_a_fast_pin_are_refused() {
        for kind in KINDS {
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

    /// Protocol 1 never calls it.
    #[test]
    fn a_protocol_one_run_is_refused() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.run.write("protocol", "1\n").expect("protocol");
        let error = setup
            .call(&setup.args(&clone, "review", "1"))
            .expect_err("protocol 1");
        assert!(error.contains("protocol 2's"), "{error}");
    }
}
