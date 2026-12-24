//! `clone` (#9169) on both forges, against local bare repositories.
#[cfg(test)]
mod clone_tests {
    use super::super::{World, block_on, names};
    use crate::implement_epic_commands::{
        BriefArgs, CloneArgs, Run,
        clone::{clone_step, clone_verb},
        steps,
    };
    use larch_core::implement_epic::{
        forge::{ChangeState, ForgeKind},
        table::{StateTable, Step, StepKind},
    };
    use larch_test_support::{GitFixture, GitRepository};
    use std::{
        path::{Path, PathBuf},
        sync::Arc,
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// A test world: a run directory with a space in its path, the project's
    /// source repository, and its bare remote behind the fake forge.
    struct Setup {
        world: World,
        run: Run,
        source: GitRepository,
        app: &'static str,
        change: char,
    }

    fn git(repository: &GitRepository, arguments: &[&str]) -> String {
        let output = repository.git(arguments).expect("run git");
        assert!(
            output.success(),
            "git {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn commit_on(repository: &GitRepository, branch: &str, file: &str) {
        git(repository, &["checkout", "--quiet", "-b", branch]);
        repository.write(file, b"x\n").expect("write");
        git(repository, &["add", "--", file]);
        git(repository, &["commit", "--quiet", "-m", file]);
    }

    /// Serve `source` as `project` on the forge, from a bare clone beside it.
    fn serve(world: &World, source: &GitRepository, project: &str) {
        let bare = source.workspace_root().join("served.git");
        let bare_text = bare.display().to_string();
        let root = source.root().display().to_string();
        git(source, &["clone", "--quiet", "--bare", &root, &bare_text]);
        world.forge.add_project(project);
        world
            .forge
            .state()
            .settings
            .get_mut(project)
            .expect("project")
            .clone_url = bare_text;
    }

    /// Branches `main`, `topic`, `fmt` on `main`, and `stack` on `fmt`; a step
    /// `s1` on issue `<app>#5` with no PR, and a step `s2` with no issue.
    fn setup(kind: ForgeKind) -> Setup {
        let names = names(kind);
        let world = World::new(kind, names.epic);
        let source = GitRepository::builder(GitFixture::Refs)
            .build()
            .expect("fixture");
        commit_on(&source, "fmt", "fmt.txt");
        commit_on(&source, "stack", "stack.txt");
        git(&source, &["checkout", "--quiet", "main"]);
        serve(&world, &source, names.app);
        let issue = format!("{}#5", names.app);
        world.forge.add_issue(&issue, "Do it", "");
        let dir = world.scratch().join("run dir");
        std::fs::create_dir_all(&dir).expect("run dir");
        let run = Run { dir };
        run.write("epic", &world.run.read("epic")).expect("epic");
        run.save_table(&StateTable::new(vec![
            Step::new("s1", StepKind::Issue, Some(&issue)),
            Step::new("s2", StepKind::Issue, None),
        ]))
        .expect("table");
        Setup {
            world,
            run,
            source,
            app: names.app,
            change: names.change,
        }
    }

    impl Setup {
        fn pr(&self, number: u32) -> String {
            format!("{}{}{number}", self.app, self.change)
        }

        /// Add PR `number` from `branch` into `base`.
        fn add(&self, number: u32, branch: &str, base: &str) -> String {
            let pr = self.pr(number);
            self.world.forge.add_change(&pr, branch, "f0f0f0f");
            self.world
                .forge
                .state()
                .changes
                .get_mut(&pr)
                .expect("change")
                .base = base.to_owned();
            pr
        }

        /// Another project on the forge whose `branch` has a commit of its
        /// own; the returned source must outlive the test's clones.
        fn add_project(&self, project: &str, branch: &str) -> GitRepository {
            let source = GitRepository::builder(GitFixture::Refs)
                .build()
                .expect("fixture");
            commit_on(&source, branch, "elsewhere.txt");
            serve(&self.world, &source, project);
            source
        }

        /// Set the project PR `pr`'s branch lives in; `None` for a deleted fork.
        fn set_source(&self, pr: &str, project: Option<&str>) {
            self.world
                .forge
                .state()
                .changes
                .get_mut(pr)
                .expect("change")
                .source_project = project.map(str::to_owned);
        }

        fn merge(&self, pr: &str) {
            self.world
                .forge
                .state()
                .changes
                .get_mut(pr)
                .expect("change")
                .state = ChangeState::Merged;
        }

        fn head(&self, branch: &str) -> String {
            git(
                &self.source,
                &["rev-parse", &format!("refs/heads/{branch}")],
            )
        }

        fn run_clone(
            &self,
            prs: Option<&str>,
            branch: Option<&str>,
        ) -> Result<Vec<String>, String> {
            block_on(clone_step(
                self.world.dyn_forge(),
                &self.run,
                "s1",
                prs,
                branch,
            ))
        }

        fn clones(&self) -> PathBuf {
            std::path::absolute(self.run.dir.join("steps/s1/clones")).expect("absolute")
        }
    }

    fn in_clone(dir: &Path, arguments: &[&str]) -> String {
        let output = std::process::Command::new("git") // lint-subprocess-via-runner: ok test-only check of the clone the verb made
            .arg("-C")
            .arg(dir)
            .args(arguments)
            .output()
            .expect("git");
        assert!(output.status.success(), "git {arguments:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    /// The `cloned` line's directory and commit, checking the line is whole.
    fn cloned(setup: &Setup, line: &str, number: u32) -> (PathBuf, String) {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 3, "{line}");
        assert_eq!(fields[0], "cloned");
        let dir = setup.clones().join(format!("s1-{number}"));
        assert_eq!(fields[1], dir.display().to_string());
        assert!(fields[1].contains("run dir"));
        (dir, fields[2].to_owned())
    }

    #[test]
    fn a_stack_checks_out_its_top_and_tracks_the_lower_branch() {
        for kind in KINDS {
            let setup = setup(kind);
            let low = setup.add(12, "fmt", "main");
            let top = setup.add(13, "stack", "fmt");
            setup
                .run
                .save_table(&{
                    let mut table = setup.run.table().expect("table");
                    table.get_mut("s1").expect("s1").mr = vec![low.clone(), top.clone()];
                    table
                })
                .expect("table");
            let lines = setup.run_clone(None, None).expect("clone");
            let (dir, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(commit, setup.head("stack"));
            assert_eq!(
                in_clone(&dir, &["symbolic-ref", "--short", "HEAD"]),
                "stack"
            );
            assert_eq!(
                in_clone(&dir, &["rev-parse", "--abbrev-ref", "fmt@{upstream}"]),
                "origin/fmt"
            );
            assert_eq!(
                in_clone(&dir, &["rev-parse", "--abbrev-ref", "stack@{upstream}"]),
                "origin/stack"
            );
            assert_eq!(
                lines[1..],
                [
                    format!("pr\t{low}\tfmt\tmain\t{}", setup.head("fmt")),
                    format!("pr\t{top}\tstack\tfmt\t{}", setup.head("stack")),
                ]
            );
        }
    }

    #[test]
    fn one_pr_is_checked_out() {
        for kind in KINDS {
            let setup = setup(kind);
            let pr = setup.add(12, "fmt", "main");
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            let (dir, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(commit, setup.head("fmt"));
            assert_eq!(in_clone(&dir, &["symbolic-ref", "--short", "HEAD"]), "fmt");
            assert_eq!(
                lines[1..],
                [format!("pr\t{pr}\tfmt\tmain\t{}", setup.head("fmt"))]
            );
        }
    }

    #[test]
    fn a_merged_pr_is_not_fetched() {
        for kind in KINDS {
            let setup = setup(kind);
            let low = setup.add(12, "gone", "main");
            let top = setup.add(13, "stack", "main");
            setup.merge(&low);
            let lines = setup
                .run_clone(Some(&format!("{low},{top}")), None)
                .expect("clone");
            let (dir, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(commit, setup.head("stack"));
            assert_eq!(
                lines[1..],
                [
                    format!("pr\t{low}\tgone\tmain\t-"),
                    format!("pr\t{top}\tstack\tmain\t{}", setup.head("stack")),
                ]
            );
            assert_eq!(
                in_clone(&dir, &["branch", "--list", "gone"]),
                "",
                "a merged PR's branch is never fetched"
            );
        }
    }

    #[test]
    fn with_every_pr_merged_the_default_branch() {
        for kind in KINDS {
            let setup = setup(kind);
            let low = setup.add(12, "fmt", "main");
            let top = setup.add(13, "stack", "fmt");
            setup.merge(&low);
            setup.merge(&top);
            let lines = setup
                .run_clone(Some(&format!("{low},{top}")), None)
                .expect("clone");
            let (dir, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(commit, setup.head("main"));
            assert_eq!(in_clone(&dir, &["symbolic-ref", "--short", "HEAD"]), "main");
            assert_eq!(
                lines[1..],
                [
                    format!("pr\t{low}\tfmt\tmain\t-"),
                    format!("pr\t{top}\tstack\tfmt\t-"),
                ]
            );
        }
    }

    #[test]
    fn with_no_pr_the_default_or_named_branch_alone() {
        for kind in KINDS {
            let setup = setup(kind);
            let lines = setup.run_clone(None, None).expect("clone");
            assert_eq!(lines.len(), 1, "{lines:?}");
            let (_, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(commit, setup.head("main"));
            let lines = setup.run_clone(None, Some("topic")).expect("clone");
            assert_eq!(lines.len(), 1, "{lines:?}");
            let (dir, commit) = cloned(&setup, &lines[0], 2);
            assert_eq!(commit, setup.head("topic"));
            assert_eq!(
                in_clone(&dir, &["symbolic-ref", "--short", "HEAD"]),
                "topic"
            );
        }
    }

    #[test]
    fn named_prs_replace_the_state_and_bad_items_claim_nothing() {
        for kind in KINDS {
            let setup = setup(kind);
            let pr = setup.add(12, "fmt", "main");
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            assert_eq!(lines.len(), 2, "{lines:?}");
            let other = if kind == ForgeKind::GitHub { '!' } else { '#' };
            for bad in [format!("{pr},12"), format!("{}{other}12", setup.app)] {
                let error = setup.run_clone(Some(&bad), None).expect_err("refused");
                assert!(error.contains("change reference"), "{error}");
            }
            assert!(
                !setup.clones().join("s1-2").exists(),
                "no directory claimed"
            );
        }
    }

    #[test]
    fn a_step_with_no_issue_is_refused() {
        for kind in KINDS {
            let setup = setup(kind);
            let error = block_on(clone_step(
                setup.world.dyn_forge(),
                &setup.run,
                "s2",
                None,
                None,
            ))
            .expect_err("refused");
            assert_eq!(error, "step s2 has no issue, so no project to clone");
        }
    }

    #[test]
    fn a_gone_branch_or_an_unnamed_one_is_refused() {
        for kind in KINDS {
            let setup = setup(kind);
            let gone = setup.add(12, "gone", "main");
            let error = setup.run_clone(Some(&gone), None).expect_err("refused");
            assert!(
                error.starts_with("git cannot check out gone: \""),
                "{error}"
            );
            assert!(setup.clones().join("s1-1").is_dir(), "a failed clone stays");
            let unnamed = setup.add(13, "", "main");
            let error = setup.run_clone(Some(&unnamed), None).expect_err("refused");
            assert!(error.contains("no source branch"), "{error}");
            let unread = setup.pr(99);
            let error = setup.run_clone(Some(&unread), None).expect_err("refused");
            assert!(
                error.starts_with(&format!("cannot read {unread}")),
                "{error}"
            );
            let lower_gone = setup.add(14, "gone", "main");
            let top = setup.add(15, "stack", "gone");
            let error = setup
                .run_clone(Some(&format!("{lower_gone},{top}")), None)
                .expect_err("refused");
            assert!(error.starts_with("git cannot fetch gone: \""), "{error}");
            assert!(setup.clones().join("s1-2").is_dir(), "the next number");
        }
    }

    /// Two unmerged PRs in two projects that both have a branch `fmt`: the
    /// lower PR's `fmt` comes from its own project, untracked.
    #[test]
    fn each_branch_is_read_from_its_prs_own_project() {
        for kind in KINDS {
            let setup = setup(kind);
            let lib_project = names(kind).lib;
            let lib = setup.add_project(lib_project, "fmt");
            let low = format!("{lib_project}{}3", setup.change);
            setup.world.forge.add_change(&low, "fmt", "f0f0f0f");
            let top = setup.add(4, "stack", "main");
            let lib_fmt = git(&lib, &["rev-parse", "refs/heads/fmt"]);
            assert_ne!(lib_fmt, setup.head("fmt"), "each project has its own fmt");
            let lines = setup
                .run_clone(Some(&format!("{low},{top}")), None)
                .expect("clone");
            let (dir, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(commit, setup.head("stack"));
            assert_eq!(
                lines[1..],
                [
                    format!("pr\t{low}\tfmt\tmain\t{lib_fmt}"),
                    format!("pr\t{top}\tstack\tmain\t{}", setup.head("stack")),
                ]
            );
            assert_eq!(
                in_clone(
                    &dir,
                    &["for-each-ref", "--format=%(upstream)", "refs/heads/fmt"]
                ),
                "",
                "a branch of another project is untracked"
            );
            assert_eq!(
                in_clone(&dir, &["rev-parse", "--abbrev-ref", "stack@{upstream}"]),
                "origin/stack"
            );
        }
    }

    /// A project git refuses as a remote name, `<owner>/x.lock`, still has its
    /// branch fetched, from a remote named `project-1`.
    #[test]
    fn a_project_git_refuses_as_a_remote_name_is_fetched() {
        for kind in KINDS {
            let setup = setup(kind);
            let owner = setup.app.split('/').next().expect("owner");
            let refused = format!("{owner}/x.lock");
            let other = setup.add_project(&refused, "fmt");
            let low = format!("{refused}{}3", setup.change);
            setup.world.forge.add_change(&low, "fmt", "f0f0f0f");
            let top = setup.add(4, "stack", "main");
            let other_fmt = git(&other, &["rev-parse", "refs/heads/fmt"]);
            let lines = setup
                .run_clone(Some(&format!("{low},{top}")), None)
                .expect("clone");
            let (dir, _) = cloned(&setup, &lines[0], 1);
            assert_eq!(lines[1], format!("pr\t{low}\tfmt\tmain\t{other_fmt}"));
            assert_eq!(in_clone(&dir, &["remote"]), "origin\nproject-1");
        }
    }

    /// A fork PR's branch is read from the fork, which is cloned, though the
    /// PR's own project has a branch of the same name.
    #[test]
    fn a_fork_prs_branch_is_read_from_the_fork() {
        for kind in KINDS {
            let setup = setup(kind);
            let owner = setup.app.split('/').next().expect("owner");
            let fork_project = format!("{owner}/fork");
            let fork = setup.add_project(&fork_project, "fmt");
            let pr = setup.add(12, "fmt", "main");
            setup.set_source(&pr, Some(&fork_project));
            let fork_fmt = git(&fork, &["rev-parse", "refs/heads/fmt"]);
            assert_ne!(fork_fmt, setup.head("fmt"), "each project has its own fmt");
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            let (dir, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(commit, fork_fmt);
            assert_eq!(lines[1..], [format!("pr\t{pr}\tfmt\tmain\t{fork_fmt}")]);
            assert_eq!(
                in_clone(&dir, &["rev-parse", "--abbrev-ref", "fmt@{upstream}"]),
                "origin/fmt"
            );
        }
    }

    /// Rule 8: an unmerged PR whose fork is deleted names no branch to read,
    /// so it is refused with exit 1 before any directory is claimed.
    #[test]
    fn a_pr_of_a_deleted_fork_is_refused_and_nothing_cloned() {
        for kind in KINDS {
            let setup = setup(kind);
            let pr = setup.add(12, "fmt", "main");
            setup.set_source(&pr, None);
            let error = setup.run_clone(Some(&pr), None).expect_err("refused");
            assert_eq!(
                error,
                format!("the forge names no source project for {pr}, as for a deleted fork")
            );
            let args = CloneArgs {
                run: setup.run.dir.clone(),
                step: "s1".to_owned(),
                prs: Some(pr),
                branch: None,
            };
            assert!(clone_verb(&args).is_err(), "exit 1");
            assert!(!setup.clones().exists(), "nothing cloned");
        }
    }

    #[test]
    fn numbers_are_claimed_in_turn_and_never_shared() {
        for kind in KINDS {
            let setup = setup(kind);
            cloned(&setup, &setup.run_clone(None, None).expect("first")[0], 1);
            cloned(&setup, &setup.run_clone(None, None).expect("second")[0], 2);
            std::fs::remove_dir_all(setup.clones().join("s1-1")).expect("delete");
            cloned(&setup, &setup.run_clone(None, None).expect("third")[0], 1);
            let spawn = || {
                let forge = Arc::clone(&setup.world.forge);
                let run = setup.run.clone();
                std::thread::spawn(move || {
                    block_on(clone_step(forge.as_ref(), &run, "s1", None, None))
                        .expect("clone")
                        .remove(0)
                })
            };
            let threads = [spawn(), spawn()];
            let mut dirs: Vec<String> = threads
                .into_iter()
                .map(|thread| thread.join().expect("thread"))
                .map(|line| line.split('\t').nth(1).expect("dir").to_owned())
                .collect();
            dirs.sort();
            dirs.dedup();
            assert_eq!(dirs.len(), 2, "{dirs:?}");
        }
    }

    #[test]
    fn the_verb_refuses_with_exit_one() {
        let setup = setup(ForgeKind::GitHub);
        let args = CloneArgs {
            run: setup.run.dir,
            step: "s2".to_owned(),
            prs: None,
            branch: None,
        };
        assert!(clone_verb(&args).is_err());
        let args = CloneArgs {
            step: "s1".to_owned(),
            ..args
        };
        let outcome = clone_verb(&args).expect("clone");
        assert_eq!(outcome.code, 0);
        assert_eq!(outcome.lines.len(), 1);
    }

    /// The served repository, its URL one git fetches from by its protocol,
    /// not by copying files as for a path.
    fn served(setup: &Setup) -> PathBuf {
        let bare = setup.source.workspace_root().join("served.git");
        setup
            .world
            .forge
            .state()
            .settings
            .get_mut(setup.app)
            .expect("project")
            .clone_url = format!("file://{}", bare.display());
        bare
    }

    /// Unpack every object of the repository at `git_dir`, and delete the
    /// one `revision` names.
    fn lose(git_dir: &Path, revision: &str) {
        let id = in_clone(git_dir, &["rev-parse", revision]);
        let packs = git_dir.join("objects/pack");
        let aside = git_dir.join("aside");
        std::fs::rename(&packs, &aside).expect("aside");
        std::fs::create_dir(&packs).expect("packs");
        for entry in std::fs::read_dir(&aside).expect("aside") {
            let path = entry.expect("entry").path();
            if path.extension().is_some_and(|kind| kind == "pack") {
                let status = std::process::Command::new("git") // lint-subprocess-via-runner: ok test-only unpacking of a fixture repository
                    .arg("-C")
                    .arg(git_dir)
                    .args(["unpack-objects", "-q"])
                    .stdin(std::fs::File::open(&path).expect("pack"))
                    .status()
                    .expect("git");
                assert!(status.success());
            }
        }
        std::fs::remove_file(git_dir.join("objects").join(&id[..2]).join(&id[2..]))
            .expect("the object");
    }

    /// A step's next clone copies the objects a sibling has: the server has
    /// lost one, so it comes from nowhere else. It needs the sibling no more.
    #[test]
    fn a_next_clone_copies_its_siblings_objects() {
        for kind in KINDS {
            let setup = setup(kind);
            let bare = served(&setup);
            let pr = setup.add(12, "fmt", "main");
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            let (first, commit) = cloned(&setup, &lines[0], 1);
            lose(&bare, "refs/heads/fmt:fmt.txt");
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            let (dir, next) = cloned(&setup, &lines[0], 2);
            assert_eq!(next, commit);
            std::fs::remove_dir_all(&first).expect("the sibling goes");
            assert!(!dir.join(".git/objects/info/alternates").exists());
            in_clone(&dir, &["fsck", "--connectivity-only"]);
            assert_eq!(in_clone(&dir, &["show", "HEAD:fmt.txt"]), "x");
        }
    }

    /// A sibling that lacks an object fails the clone that borrows from it;
    /// a plain one in the next directory takes its place.
    #[test]
    fn a_broken_sibling_costs_a_directory_alone() {
        for kind in KINDS {
            let setup = setup(kind);
            served(&setup);
            let pr = setup.add(12, "fmt", "main");
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            let (first, commit) = cloned(&setup, &lines[0], 1);
            lose(&first.join(".git"), "HEAD:fmt.txt");
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            let (dir, next) = cloned(&setup, &lines[0], 3);
            assert_eq!(next, commit);
            in_clone(&dir, &["fsck", "--connectivity-only"]);
        }
    }

    /// Round `round`'s next fixer brief, its owner handing over `given`.
    fn fixer_brief(
        setup: &Setup,
        round: u32,
        prs: &str,
        given: &Path,
    ) -> Result<Vec<String>, String> {
        let dir = setup.run.step_dir("s1").expect("dir");
        let put = |name: &str, text: &str| std::fs::write(dir.join(name), text).expect("file");
        setup.run.write("protocol", "2\n").expect("protocol");
        put(
            &format!("findings-{round}.md"),
            "## 1. blocking: a\nsettled: blocking\n",
        );
        put(&format!("decisions-{round}.md"), "");
        put(
            "log.md",
            "- 2026-01-02T00:00:00Z note: context fixer 150000 2: s1 own\n",
        );
        let template = setup.world.scratch().join("fix.md");
        std::fs::write(&template, "In {{clone}}\n{{pr_lines}}\n").expect("template");
        steps::brief_at(
            &BriefArgs {
                run: setup.run.dir.clone(),
                step: "s1".to_owned(),
                work: None,
                role: "fixer".to_owned(),
                template,
                why: None,
                number: Some(round),
                context_file: None,
                findings_file: None,
                values: vec![format!("prs={prs}"), format!("clone={}", given.display())],
                size: None,
                reviewer: None,
            },
            Some("/tmp/x/larch/58.1.0"),
        )
        .map(|outcome| outcome.lines)
    }

    /// The clone [`fixer_brief`] names, and its lines.
    fn fixer_clone(setup: &Setup, round: u32, prs: &str, given: &Path) -> (PathBuf, Vec<String>) {
        let lines = fixer_brief(setup, round, prs, given).expect("brief");
        let brief = std::fs::read_to_string(lines[0].strip_prefix("brief ").expect("brief"))
            .expect("the brief");
        let clone = brief
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("In "))
            .expect("clone");
        (PathBuf::from(clone), lines)
    }

    /// A round's first fixer works in the clone its owner hands over; its
    /// second one, and one whose owner's clone is in doubt, in a new one.
    #[test]
    fn a_first_fixer_gets_its_owners_clone_and_a_doubt_a_new_one() {
        for kind in KINDS {
            let setup = setup(kind);
            let low = setup.add(12, "fmt", "main");
            let top = setup.add(13, "stack", "fmt");
            let at = |pr: &str, head: String| {
                let mut state = setup.world.forge.state();
                state.changes.get_mut(pr).expect("change").head = head;
            };
            at(&low, setup.head("fmt"));
            at(&top, setup.head("stack"));
            let prs = format!("{low},{top}");
            let lines = setup.run_clone(Some(&prs), None).expect("clone");
            let own = std::fs::canonicalize(cloned(&setup, &lines[0], 1).0).expect("clone");
            // Untracked output, as a build's, is no doubt.
            std::fs::write(own.join("built"), "x").expect("built");

            let (clone, lines) = fixer_clone(&setup, 1, &prs, &own);
            assert_eq!(clone, own);
            assert_eq!(lines.len(), 4, "{lines:?}");
            assert!(!setup.clones().join("fix-1").exists());

            let mut round = 1;
            let mut fresh = |given: &Path, why: &str| {
                let (clone, lines) = fixer_clone(&setup, round, &prs, given);
                round += 1;
                assert_ne!(clone, own, "{why}");
                assert!(
                    std::fs::read_dir(&clone).expect("dir").next().is_none(),
                    "{why}"
                );
                let last = lines.last().expect("line");
                assert!(
                    last.starts_with("clone fresh: ") && last.contains(why),
                    "{why}: {last}"
                );
            };
            fresh(&own, "second fixer");
            fresh(setup.source.root(), "no clone of the step's owner");
            fresh(
                &setup.clones().join("fix-1"),
                "no clone of the step's owner",
            );
            std::fs::write(own.join("fmt.txt"), "half\n").expect("edit");
            fresh(&own, "uncommitted changes");
            in_clone(&own, &["checkout", "--", "fmt.txt"]);
            std::fs::write(own.join(".git/MERGE_HEAD"), "").expect("merge");
            fresh(&own, "MERGE_HEAD");
            std::fs::remove_file(own.join(".git/MERGE_HEAD")).expect("merge");
            in_clone(&own, &["checkout", "--quiet", "--detach"]);
            fresh(&own, "no open PR's branch");
            in_clone(&own, &["checkout", "--quiet", "stack"]);
            // The lower branch counts too, not HEAD's alone.
            at(&low, setup.head("main"));
            fresh(&own, "head");
            at(&low, setup.head("fmt"));
            setup.set_source(&top, None);
            fresh(&own, "told apart");
            setup.set_source(&top, Some(setup.app));
            let staged = own.join(".git/scratch/review-check-1-codex-1");
            std::fs::create_dir_all(&staged).expect("staged");
            fresh(&own, "a reviewer's");
            std::fs::remove_dir_all(own.join(".git/scratch")).expect("staged");
            // A scratch directory that cannot be listed tells nothing.
            std::fs::write(own.join(".git/scratch"), "").expect("scratch");
            fresh(&own, "no directory");
            std::fs::remove_file(own.join(".git/scratch")).expect("scratch");
            // An earlier session's clone of the same name is not this run's.
            let earlier = setup.world.scratch().join("earlier/steps/s1/clones/s1-1");
            std::fs::create_dir_all(earlier.join(".git")).expect("earlier");
            fresh(&earlier, "no clone of the step's owner");
            // A failed fixer pushed part of its work and left half an edit.
            std::fs::write(own.join("part.txt"), "part\n").expect("part");
            commit(&own, "part.txt");
            // Committed and not pushed, then pushed with the edit left.
            fresh(&own, "head");
            in_clone(&own, &["push", "--quiet", "origin", "stack:stack"]);
            at(&top, in_clone(&own, &["rev-parse", "HEAD"]));
            std::fs::write(own.join("part.txt"), "half\n").expect("edit");
            fresh(&own, "uncommitted changes");
            in_clone(&own, &["checkout", "--", "part.txt"]);
            // The next round's first fixer gets the clone, pushes half its
            // work and fails; the round's second starts at what was pushed.
            assert_eq!(fixer_clone(&setup, round, &prs, &own).0, own);
            std::fs::write(own.join("part.txt"), "more\n").expect("part");
            commit(&own, "part.txt");
            in_clone(&own, &["push", "--quiet", "origin", "stack:stack"]);
            let pushed = in_clone(&own, &["rev-parse", "HEAD"]);
            at(&top, pushed.clone());
            std::fs::write(own.join("part.txt"), "half\n").expect("edit");
            let (second, lines) = fixer_clone(&setup, round, &prs, &own);
            assert_ne!(second, own);
            assert!(lines[0].ends_with("-2.md"), "{lines:?}");
            let url = in_clone(&own, &["remote", "get-url", "origin"]);
            in_clone(
                &second,
                &["clone", "--quiet", "--branch", "stack", &url, "."],
            );
            assert_eq!(in_clone(&second, &["rev-parse", "HEAD"]), pushed);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_scratch_tells_nothing() {
        let setup = setup(ForgeKind::GitHub);
        let pr = setup.add(12, "fmt", "main");
        let lines = setup.run_clone(Some(&pr), None).expect("clone");
        let own = cloned(&setup, &lines[0], 1).0;
        let scratch = own.join(".git/scratch");
        let elsewhere = setup.world.scratch().join("elsewhere");
        for (round, there) in [(1, false), (2, true)] {
            if there {
                std::fs::create_dir(&elsewhere).expect("elsewhere");
            }
            let _ = std::fs::remove_file(&scratch);
            std::os::unix::fs::symlink(&elsewhere, &scratch).expect("link");
            let (_, lines) = fixer_clone(&setup, round, &pr, &own);
            assert!(lines[4].contains("no directory"), "{lines:?}");
        }
    }

    /// Commit `file` in `clone`.
    fn commit(clone: &Path, file: &str) {
        in_clone(clone, &["add", file]);
        in_clone(
            clone,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "-qm",
                file,
            ],
        );
    }

    /// No symlink stands for the owner's clone or the clones' directory.
    #[cfg(unix)]
    #[test]
    fn a_symlink_is_no_owners_clone() {
        let setup = setup(ForgeKind::GitHub);
        let pr = setup.add(12, "fmt", "main");
        setup
            .world
            .forge
            .state()
            .changes
            .get_mut(&pr)
            .expect("change")
            .head = setup.head("fmt");
        let lines = setup.run_clone(Some(&pr), None).expect("clone");
        let own = cloned(&setup, &lines[0], 1).0;
        let link = setup.clones().join("s1-9");
        std::os::unix::fs::symlink(&own, &link).expect("link");
        let (clone, lines) = fixer_clone(&setup, 1, &pr, &link);
        assert_ne!(clone, own);
        assert!(
            lines[4].contains("no clone of the step's owner"),
            "{lines:?}"
        );
        let moved = setup.world.scratch().join("moved");
        std::fs::rename(setup.clones(), &moved).expect("move");
        std::os::unix::fs::symlink(&moved, setup.clones()).expect("link");
        let refused = fixer_brief(&setup, 2, &pr, &own).expect_err("refused");
        assert!(refused.contains("no directory of the run"), "{refused}");
        assert!(!moved.join("fix-2").exists(), "nothing is made through it");
        let refused = setup.run_clone(Some(&pr), None).expect_err("refused");
        assert!(refused.contains("no directory of the run"), "{refused}");
        assert!(!moved.join("s1-2").exists(), "nor cloned");
    }

    /// A stack across two projects is handed over whole, and the branch with
    /// no upstream is pushed by name to its own project's remote.
    #[test]
    fn a_cross_project_stack_is_handed_over_and_pushed_by_name() {
        for kind in KINDS {
            let setup = setup(kind);
            let project = names(kind).lib;
            let lib = setup.add_project(project, "fmt");
            let low = format!("{project}{}3", setup.change);
            let fmt = git(&lib, &["rev-parse", "refs/heads/fmt"]);
            setup.world.forge.add_change(&low, "fmt", &fmt);
            let top = setup.add(4, "stack", "main");
            setup
                .world
                .forge
                .state()
                .changes
                .get_mut(&top)
                .expect("change")
                .head = setup.head("stack");
            let prs = format!("{low},{top}");
            let lines = setup.run_clone(Some(&prs), None).expect("clone");
            let own = std::fs::canonicalize(cloned(&setup, &lines[0], 1).0).expect("clone");
            assert_eq!(fixer_clone(&setup, 1, &prs, &own).0, own);
            in_clone(&own, &["checkout", "--quiet", "fmt"]);
            std::fs::write(own.join("more.txt"), "more\n").expect("more");
            commit(&own, "more.txt");
            in_clone(&own, &["push", "--quiet", "project-1", "fmt:fmt"]);
            let served = lib.workspace_root().join("served.git");
            assert_eq!(
                in_clone(&served, &["rev-parse", "refs/heads/fmt"]),
                in_clone(&own, &["rev-parse", "HEAD"])
            );
        }
    }
}
