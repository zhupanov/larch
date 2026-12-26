//! `merge-target` (#9195) on the fake GitHub and GitLab forges, with local
//! git repositories standing in for the target project, a fork, and the
//! owner's clone; and `checks same` judging what it merged.
#[cfg(test)]
mod merge_target_tests {
    use super::super::{World, block_on, lines, names};
    use crate::implement_epic_commands::{
        MergeTargetArgs, RoundArgs, Run, Verb,
        checks::{self, ChecksArgs},
        landing::record_landing,
        merge_target::merge_target_verb,
        round_files::{reserve_kept, round},
    };
    use clap::Parser;
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::{
        fs,
        path::{Path, PathBuf},
        process::Command,
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const TABLE: &str = "# T\n\n| key | value |\n| --- | --- |\n| a | 1 |\n| b | 2 |\n";
    const SOURCE: &str = "fn a() {}\n// one\n";

    fn reserve_round(run: &Run, step: &str) -> Result<u32, String> {
        reserve_kept(run, step, None, &[], |_| Ok(()))
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git") // lint-subprocess-via-runner: ok test-only helper builds throwaway git repositories; the shared runner is product-only
            .args(["-c", "user.name=Larch test"])
            .args(["-c", "user.email=test@example.invalid"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("git");
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    /// Whether `git args` succeeds in `dir`.
    fn git_ok(dir: &Path, args: &[&str]) -> bool {
        Command::new("git") // lint-subprocess-via-runner: ok test-only helper probes a throwaway repository
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("git")
            .status
            .success()
    }

    /// Write `files` in `work`, commit them, and give the new head.
    fn commit(work: &Path, files: &[(&str, &str)]) -> String {
        for (name, text) in files {
            let path = work.join(name);
            fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
            fs::write(path, text).expect("write");
        }
        git(work, &["add", "-A"]);
        git(work, &["commit", "-q", "-m", "change"]);
        git(work, &["rev-parse", "HEAD"])
    }

    /// How the scratch repositories are laid out.
    #[derive(Clone, Copy, Default)]
    struct Shape {
        /// The PR comes from a fork, whose `main` stays at the base.
        fork: bool,
        /// The PR targets `lower`, a branch of the target project.
        stacked: bool,
    }

    /// The target project, a fork, and the owner's clone on `feature`.
    struct Repos {
        dir: tempfile::TempDir,
        feature: String,
        /// The tip of the PR's target branch in the target project.
        tip: String,
        /// The tip of `main` in the target project.
        main: String,
    }

    impl Repos {
        fn target(&self) -> PathBuf {
            self.dir.path().join("target.git")
        }

        fn clone(&self) -> PathBuf {
            self.dir.path().join("clone")
        }
    }

    /// Base files, then `feature` with `ours` and the target branch with
    /// `theirs`.
    fn repos(shape: Shape, ours: &[(&str, &str)], theirs: &[(&str, &str)]) -> Repos {
        let dir = tempfile::tempdir().expect("dir"); // lint-tempfile-dir: ok scratch repositories per test
        let root = dir.path();
        let target = root.join("target.git");
        let fork = root.join("fork.git");
        let work = root.join("work");
        for bare in [&target, &fork] {
            fs::create_dir_all(bare).expect("bare");
            git(bare, &["init", "-q", "--bare"]);
        }
        fs::create_dir_all(&work).expect("work");
        git(&work, &["init", "-q"]);
        commit(
            &work,
            &[("docs/t.md", TABLE), ("src/a.rs", SOURCE), ("g.txt", "g\n")],
        );
        let at = |path: &Path| path.to_str().expect("utf8").to_owned();
        git(&work, &["push", "-q", &at(&target), "main"]);
        git(&work, &["push", "-q", &at(&fork), "main"]);
        let base = if shape.stacked {
            git(&work, &["checkout", "-q", "-b", "lower"]);
            commit(&work, &[("lower.txt", "lower\n")]);
            git(&work, &["push", "-q", &at(&target), "lower"]);
            "lower"
        } else {
            "main"
        };
        git(&work, &["checkout", "-q", "-b", "feature"]);
        let feature = commit(&work, ours);
        let source = if shape.fork { &fork } else { &target };
        git(&work, &["push", "-q", &at(source), "feature"]);
        git(&work, &["checkout", "-q", base]);
        let tip = commit(&work, theirs);
        git(&work, &["push", "-q", &at(&target), base]);
        let main = if shape.stacked {
            git(&work, &["checkout", "-q", "main"]);
            let main = commit(&work, &[("main-only.txt", "main\n")]);
            git(&work, &["push", "-q", &at(&target), "main"]);
            main
        } else {
            tip.clone()
        };
        git(root, &["clone", "-q", &at(source), "clone"]);
        let clone = root.join("clone");
        git(&clone, &["checkout", "-q", "feature"]);
        for (key, value) in [
            ("user.name", "Larch test"),
            ("user.email", "test@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            git(&clone, &["config", key, value]);
        }
        Repos {
            dir,
            feature,
            tip,
            main,
        }
    }

    /// A protocol-2 run on `kind` whose step `s1` is in review at the PR
    /// from `repos`, its agreed head `feature`.
    fn world(kind: ForgeKind, repos: &Repos, stacked: bool) -> (World, String, String) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.run.write("protocol", "2\n").expect("protocol");
        let project = n.lib.to_owned();
        let pr = format!("{project}{}7", n.change);
        world.forge.add_project(&project);
        world.forge.add_change(&pr, "feature", &repos.feature);
        world.forge.add_issue(&format!("{project}#2"), "Do it", "");
        {
            let mut state = world.forge.state();
            state.settings.get_mut(&project).expect("project").clone_url =
                repos.target().display().to_string();
            if stacked {
                "lower".clone_into(&mut state.changes.get_mut(&pr).expect("pr").base);
            }
        }
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{project}#2")));
        step.state = StepState::Review;
        step.mr = vec![pr.clone()];
        step.head = vec![repos.feature.clone()];
        let mut table = StateTable::new(vec![step]);
        table.protocol = 2;
        world.run.save_table(&table).expect("table");
        (world, pr, project)
    }

    fn merge(world: &World, repos: &Repos, pr: &str, round: u32) -> Verb {
        merge_target_verb(&MergeTargetArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            round,
            pr: pr.to_owned(),
            clone: repos.clone(),
        })
    }

    fn step_file(world: &World, name: &str) -> String {
        fs::read_to_string(world.run.step_dir("s1").expect("dir").join(name)).unwrap_or_default()
    }

    fn findings(
        head: &str,
        project: &str,
        branch: &str,
        tip: &str,
        paths: &str,
        why: &str,
    ) -> String {
        format!(
            "heads: {head}\ntarget: {project} {branch} {tip}\npaths: {paths}\n## 1. blocking: a conflict with {branch}\n{why}\nFix: merge {branch} into feature; never a rebase or a force-push.\n"
        )
    }

    #[derive(Parser)]
    struct ChecksCli {
        #[command(flatten)]
        args: ChecksArgs,
    }

    /// A `checks` verb's lines.
    fn checks_lines(argv: &[&str]) -> Vec<String> {
        let cli = ChecksCli::try_parse_from(std::iter::once("checks").chain(argv.iter().copied()))
            .expect("parses");
        lines(checks::checks(&cli.args))
    }

    /// `checks same` in the owner's clone: its one line's first word.
    fn same(repos: &Repos, target: &str, before: &str, head: &str) -> String {
        let at = repos.clone().display().to_string();
        let lines = checks_lines(&[
            "same", "--clone", &at, "--target", target, "--before", before, "--head", head,
        ]);
        assert_eq!(lines.len(), 1, "{lines:?}");
        lines[0].split(' ').next().expect("word").to_owned()
    }

    /// Acceptance 1 and 10: rows added to one table on both sides are merged
    /// by `rows`, with no agent; the record names the agreed head, the target
    /// and the path; `checks same`'s replay resolves the same conflict and
    /// says `same`.
    #[test]
    fn a_table_conflict_is_resolved_by_rows() {
        for kind in KINDS {
            let ours = format!("{TABLE}| c | 3 |\n");
            let theirs = format!("{TABLE}| d | 4 |\n");
            let repos = repos(
                Shape::default(),
                &[("docs/t.md", &ours)],
                &[("docs/t.md", &theirs)],
            );
            let (world, pr, project) = world(kind, &repos, false);
            assert_eq!(reserve_round(&world.run, "s1"), Ok(1));
            world
                .run
                .log(
                    "s1",
                    &format!("- 2026-01-01T00:00:00Z note: landing: ends conflict {pr}: dirty"),
                )
                .expect("log");
            let printed = lines(merge(&world, &repos, &pr, 1));
            let clone = repos.clone();
            let head = git(&clone, &["rev-parse", "HEAD"]);
            assert_eq!(
                printed,
                ["resolver rows".to_owned(), format!("clean {head}")]
            );
            assert_eq!(
                git(
                    &clone,
                    &["rev-parse", &format!("{head}^1"), &format!("{head}^2")]
                ),
                format!("{}\n{}", repos.feature, repos.tip),
                "a merge commit keeping the agreed head"
            );
            assert_eq!(
                fs::read_to_string(clone.join("docs/t.md")).expect("table"),
                format!("{TABLE}| c | 3 |\n| d | 4 |\n")
            );
            assert_eq!(
                step_file(&world, "findings-1.md"),
                findings(
                    &repos.feature,
                    &project,
                    "main",
                    &repos.tip,
                    "docs/t.md",
                    "dirty"
                )
            );
            let log = step_file(&world, "log.md");
            assert!(log.contains(" note: rows: "), "{log}");
            assert!(
                log.contains(&format!(
                    " note: conflict 1 {pr}: merged {}, clean docs/t.md",
                    repos.tip
                )),
                "{log}"
            );
            assert_eq!(same(&repos, &repos.tip, &repos.feature, &head), "same");
            // A resolution that drops the PR's row is a different change.
            let other = commit(&clone, &[("docs/t.md", &theirs)]);
            assert_eq!(same(&repos, &repos.tip, &repos.feature, &other), "changed");
        }
    }

    /// Acceptance 2 and 10: a conflict in a source file is left, with the
    /// merge in progress, after `rows` merged the table; `checks same`'s
    /// replay of a source conflict is `changed`.
    #[test]
    fn a_source_conflict_is_left_in_progress() {
        for kind in KINDS {
            let repos = repos(
                Shape::default(),
                &[
                    ("src/a.rs", "fn a() {}\n// ours\n"),
                    ("docs/t.md", &format!("{TABLE}| c | 3 |\n")),
                ],
                &[
                    ("src/a.rs", "fn a() {}\n// theirs\n"),
                    ("docs/t.md", &format!("{TABLE}| d | 4 |\n")),
                ],
            );
            let (world, pr, project) = world(kind, &repos, false);
            reserve_round(&world.run, "s1").expect("round");
            assert_eq!(lines(merge(&world, &repos, &pr, 1)), ["conflicts src/a.rs"]);
            let clone = repos.clone();
            assert!(git_ok(
                &clone,
                &["rev-parse", "-q", "--verify", "MERGE_HEAD"]
            ));
            assert_eq!(git(&clone, &["rev-parse", "HEAD"]), repos.feature);
            assert_eq!(
                step_file(&world, "findings-1.md"),
                findings(
                    &repos.feature,
                    &project,
                    "main",
                    &repos.tip,
                    "docs/t.md,src/a.rs",
                    &format!("{pr} conflicts with main at landing")
                )
            );
            assert!(step_file(&world, "log.md").contains(&format!(
                " note: conflict 1 {pr}: merged {}, conflicts docs/t.md,src/a.rs",
                repos.tip
            )));
            fs::write(clone.join("src/a.rs"), "fn a() {}\n// ours\n// theirs\n").expect("fix");
            git(&clone, &["add", "src/a.rs"]);
            git(&clone, &["commit", "-q", "--no-edit"]);
            let head = git(&clone, &["rev-parse", "HEAD"]);
            assert_eq!(same(&repos, &repos.tip, &repos.feature, &head), "changed");
            // Acceptance 9: a different change gets the one check after
            // agreement, and its merged findings name the new head.
            let dir = world.run.step_dir("s1").expect("dir").display().to_string();
            assert_eq!(reserve_round(&world.run, "s1"), Ok(2));
            assert_eq!(
                checks_lines(&[
                    "after", "--dir", &dir, "--round", "1", "--into", "2", "codex",
                ]),
                ["codex 1"]
            );
            fs::write(
                world
                    .run
                    .step_dir("s1")
                    .expect("dir")
                    .join("findings-2-codex.md"),
                format!("heads: {head}\nchecked by: codex\nsettled: 1\nlater: none\n"),
            )
            .expect("check");
            checks_lines(&[
                "merge", "--dir", &dir, "--round", "1", "--into", "2", "codex",
            ]);
            assert_eq!(step_file(&world, "after-2.md"), "after: 1\n");
            assert!(
                step_file(&world, "findings-2.md").starts_with(&format!("heads: {head}\n")),
                "{}",
                step_file(&world, "findings-2.md")
            );
        }
    }

    /// Acceptance 3 and 9: a fork whose `main` is stale merges the target
    /// project's tip, and an equivalent clean merge is `same`.
    #[test]
    fn a_fork_merges_the_target_projects_tip() {
        for kind in KINDS {
            let repos = repos(
                Shape {
                    fork: true,
                    stacked: false,
                },
                &[("src/a.rs", "fn a() {}\n// ours\n")],
                &[("g.txt", "g grew\n")],
            );
            let (world, pr, project) = world(kind, &repos, false);
            reserve_round(&world.run, "s1").expect("round");
            let clone = repos.clone();
            let stale = git(&clone, &["rev-parse", "origin/main"]);
            assert_ne!(stale, repos.tip, "the fork's main is stale");
            let printed = lines(merge(&world, &repos, &pr, 1));
            let head = git(&clone, &["rev-parse", "HEAD"]);
            assert_eq!(
                printed,
                ["resolver git".to_owned(), format!("clean {head}")]
            );
            assert_eq!(git(&clone, &["rev-parse", &format!("{head}^2")]), repos.tip);
            assert_eq!(
                step_file(&world, "findings-1.md"),
                findings(
                    &repos.feature,
                    &project,
                    "main",
                    &repos.tip,
                    "-",
                    &format!("{pr} conflicts with main at landing")
                )
            );
            assert_eq!(same(&repos, &repos.tip, &repos.feature, &head), "same");
        }
    }

    /// Acceptance 10: a resolution whose no-context change matches the
    /// agreed one reaches the replay. A replay conflict in no `.md` path,
    /// and one in a `.md` path that `rows` leaves, are each `changed`.
    #[test]
    fn a_replay_conflict_rows_cannot_resolve_is_changed() {
        let cases: [(&str, &str, &str, &str, &str); 2] = [
            (
                "src/a.rs",
                "fn a() { 1 }\n// one\n",
                "fn a() {}\n// two\n",
                "fn a() { 1 }\n// two\n",
                "a source conflict",
            ),
            (
                "docs/t.md",
                &TABLE.replacen("# T\n", "# Title\n", 1),
                &TABLE.replacen("\n\n", "\nintro\n", 1),
                &TABLE.replacen("# T\n\n", "# Title\nintro\n", 1),
                "a markdown conflict that is not rows",
            ),
        ];
        for (path, ours, theirs, resolved, what) in cases {
            let repos = repos(Shape::default(), &[(path, ours)], &[(path, theirs)]);
            let clone = repos.clone();
            assert!(
                !git_ok(&clone, &["merge", "--no-ff", "--no-edit", &repos.tip]),
                "{what}: the merge conflicts"
            );
            fs::write(clone.join(path), resolved).expect("resolve");
            git(&clone, &["add", path]);
            git(&clone, &["commit", "-q", "--no-edit"]);
            let head = git(&clone, &["rev-parse", "HEAD"]);
            assert_eq!(
                same(&repos, &repos.tip, &repos.feature, &head),
                "changed",
                "{what}"
            );
        }
    }

    /// Acceptance 4: a stacked upper PR merges the lower PR's branch, not
    /// the default branch.
    #[test]
    fn a_stacked_pr_merges_its_lower_branch() {
        for kind in KINDS {
            let repos = repos(
                Shape {
                    fork: false,
                    stacked: true,
                },
                &[("src/a.rs", "fn a() {}\n// ours\n")],
                &[("lower.txt", "lower grew\n")],
            );
            let (world, pr, project) = world(kind, &repos, true);
            reserve_round(&world.run, "s1").expect("round");
            let printed = lines(merge(&world, &repos, &pr, 1));
            let clone = repos.clone();
            let head = git(&clone, &["rev-parse", "HEAD"]);
            assert_eq!(printed.last(), Some(&format!("clean {head}")));
            assert_eq!(git(&clone, &["rev-parse", &format!("{head}^2")]), repos.tip);
            assert!(!clone.join("main-only.txt").exists(), "main is not merged");
            assert_ne!(repos.tip, repos.main);
            assert!(step_file(&world, "findings-1.md").starts_with(&format!(
                "heads: {}\ntarget: {project} lower {}\n",
                repos.feature, repos.tip
            )));
        }
    }

    /// Acceptance 5: a clone with changes, at another head, or on the target
    /// branch is refused, and so is a round not reserved; nothing is written.
    #[test]
    fn a_clone_not_ready_is_refused() {
        for kind in KINDS {
            let repos = repos(
                Shape::default(),
                &[("src/a.rs", "fn a() {}\n// ours\n")],
                &[("g.txt", "g grew\n")],
            );
            let (world, pr, _) = world(kind, &repos, false);
            let clone = repos.clone();
            let refused = merge(&world, &repos, &pr, 1).expect_err("not reserved");
            assert!(refused.contains("is not reserved"), "{refused}");
            reserve_round(&world.run, "s1").expect("round");

            fs::write(clone.join("g.txt"), "dirty\n").expect("dirty");
            let refused = merge(&world, &repos, &pr, 1).expect_err("dirty");
            assert!(refused.contains("has uncommitted changes"), "{refused}");
            git(&clone, &["checkout", "-q", "--", "g.txt"]);

            let moved = commit(&clone, &[("h.txt", "h\n")]);
            let refused = merge(&world, &repos, &pr, 1).expect_err("moved");
            assert!(
                refused.contains(&format!("is at {moved}, not at {pr}'s current head")),
                "{refused}"
            );
            git(&clone, &["reset", "-q", "--hard", &repos.feature]);

            git(&clone, &["checkout", "-q", "main"]);
            let refused = merge(&world, &repos, &pr, 1).expect_err("target branch");
            assert!(
                refused.contains("is on the target branch main"),
                "{refused}"
            );
            assert_eq!(step_file(&world, "findings-1.md"), "");
            assert_eq!(step_file(&world, "log.md"), "");
        }
    }

    /// #9399: an owner's own landing writes no table, so its conflict round
    /// is accepted while the state lists none of the step's PRs, taking the
    /// PR from the logged conflict and the heads from the logged `agreed`
    /// line; and once the state lists the PRs but no head yet.
    #[test]
    fn an_owners_landing_is_accepted_before_the_state_lists_its_prs() {
        for kind in KINDS {
            let repos = repos(
                Shape::default(),
                &[("src/a.rs", "fn a() {}\n// ours\n")],
                &[("g.txt", "g grew\n")],
            );
            let (world, pr, project) = world(kind, &repos, false);
            let unlisted = |prs: Vec<String>| {
                let mut table = world.run.table().expect("table");
                let step = table.get_mut("s1").expect("s1");
                step.mr = prs;
                step.head = Vec::new();
                world.run.save_table(&table).expect("table");
            };
            unlisted(Vec::new());
            reserve_round(&world.run, "s1").expect("round");
            let refused = merge(&world, &repos, &pr, 1).expect_err("no landing logged");
            assert!(refused.contains("is none of s1's PRs"), "{refused}");
            for line in [
                format!(
                    "- 2026-01-01T00:00:00Z agreed: {} rounds 1 blocking 0 other 0 capped 0 decided_alone 0",
                    repos.feature
                ),
                format!("- 2026-01-01T00:00:01Z note: landing: ends conflict {pr}: dirty"),
            ] {
                world.run.log("s1", &line).expect("log");
            }
            let printed = lines(merge(&world, &repos, &pr, 1));
            let clone = repos.clone();
            let head = git(&clone, &["rev-parse", "HEAD"]);
            assert_eq!(
                printed,
                ["resolver git".to_owned(), format!("clean {head}")]
            );
            let expected = findings(&repos.feature, &project, "main", &repos.tip, "-", "dirty");
            assert_eq!(step_file(&world, "findings-1.md"), expected);

            git(&clone, &["reset", "-q", "--hard", &repos.feature]);
            unlisted(vec![pr.clone()]);
            reserve_round(&world.run, "s1").expect("round");
            assert_eq!(lines(merge(&world, &repos, &pr, 2)).len(), 2);
            assert_eq!(step_file(&world, "findings-2.md"), expected);
        }
    }

    /// #9399: an owner's conflict round from its own CI wait, before
    /// agreement: the state lists no PR or head, and nothing logs a landing
    /// or an `agreed` line. The PR the round's reservation lists
    /// (`round --prs`) is the step's, and the record names its current head.
    #[test]
    fn a_conflict_before_agreement_takes_the_reserved_pr_and_its_head() {
        for kind in KINDS {
            let repos = repos(
                Shape::default(),
                &[("src/a.rs", "fn a() {}\n// ours\n")],
                &[("g.txt", "g grew\n")],
            );
            let (world, pr, project) = world(kind, &repos, false);
            let mut table = world.run.table().expect("table");
            let step = table.get_mut("s1").expect("s1");
            step.mr = Vec::new();
            step.head = Vec::new();
            world.run.save_table(&table).expect("table");
            // The reservation takes a PR named for the step's issue.
            let named = |branch: &str| {
                let mut state = world.forge.state();
                let change = state.changes.get_mut(&pr).expect("pr");
                branch.clone_into(&mut change.branch);
                "part of #2".clone_into(&mut change.description);
                drop(state);
            };
            named("2-feature");
            let reserved = lines(round(&RoundArgs {
                dir: None,
                run: Some(world.run.dir.clone()),
                step: Some("s1".to_owned()),
                prs: vec![pr.clone()],
            }));
            assert_eq!(reserved.last(), Some(&"round 1".to_owned()), "{reserved:?}");
            named("feature");
            assert_eq!(lines(merge(&world, &repos, &pr, 1)).len(), 2);
            assert_eq!(
                step_file(&world, "findings-1.md"),
                findings(
                    &repos.feature,
                    &project,
                    "main",
                    &repos.tip,
                    "-",
                    &format!("{pr} conflicts with main at landing")
                )
            );
        }
    }

    /// #9399: the state lists the PR at an earlier owner's head; the
    /// successor agrees at a newer head and gives it to `land`. Its conflict
    /// round, reserved by `round`, names the logged `agreed` head, not the
    /// state's.
    #[test]
    fn a_reserved_round_takes_the_logged_agreed_head_over_the_states() {
        for kind in KINDS {
            let repos = repos(
                Shape::default(),
                &[("src/a.rs", "fn a() {}\n// ours\n")],
                &[("g.txt", "g grew\n")],
            );
            let (world, pr, project) = world(kind, &repos, false);
            let older = "1".repeat(40);
            let mut table = world.run.table().expect("table");
            table.get_mut("s1").expect("s1").head = vec![older.clone()];
            world.run.save_table(&table).expect("table");
            for line in [
                format!(
                    "- 2026-01-01T00:00:00Z agreed: {} rounds 2 blocking 0 other 0 capped 0 decided_alone 0",
                    repos.feature
                ),
                format!("- 2026-01-01T00:00:01Z note: landing: ends conflict {pr}: dirty"),
            ] {
                world.run.log("s1", &line).expect("log");
            }
            reserve_round(&world.run, "s1").expect("round");
            assert_eq!(lines(merge(&world, &repos, &pr, 1)).len(), 2);
            let written = step_file(&world, "findings-1.md");
            assert_eq!(
                written,
                findings(&repos.feature, &project, "main", &repos.tip, "-", "dirty")
            );
            assert!(!written.contains(&older), "{written}");
        }
    }

    /// Acceptance 6 and 12's protocol-2 side: land-record's conflict round is
    /// one past every round file, earlier ones untouched, and `merge-target`
    /// keeps its why.
    #[test]
    fn the_round_is_one_past_every_round_file() {
        for kind in KINDS {
            let repos = repos(
                Shape::default(),
                &[("src/a.rs", "fn a() {}\n// ours\n")],
                &[("g.txt", "g grew\n")],
            );
            let (world, pr, project) = world(kind, &repos, false);
            let mut table = world.run.table().expect("table");
            table.get_mut("s1").expect("s1").state = StepState::Agreed;
            world.run.save_table(&table).expect("table");
            let dir = world.run.step_dir("s1").expect("dir");
            fs::write(dir.join("findings-3.md"), "heads: a\n").expect("findings");
            fs::write(dir.join("after-4.md"), "after: 3\n").expect("after");
            let recorded = block_on(record_landing(
                world.dyn_forge(),
                &world.run,
                "s1",
                &format!("conflict {pr} dirty"),
            ))
            .expect("record");
            assert!(
                recorded.contains(&"findings s1 findings-5.md".to_owned()),
                "{recorded:?}"
            );
            assert_eq!(step_file(&world, "findings-3.md"), "heads: a\n");
            assert_eq!(step_file(&world, "after-4.md"), "after: 3\n");
            assert_eq!(step_file(&world, "fix-round"), "5\n");
            assert_eq!(
                step_file(&world, "findings-5.md"),
                format!(
                    "heads: {}\n## 1. blocking: a conflict with main\ndirty\nFix: merge main into feature; never a rebase or a force-push.\n",
                    repos.feature
                )
            );
            let refused = merge(&world, &repos, &pr, 3).expect_err("another round's");
            assert!(refused.contains("no conflict round's file"), "{refused}");
            assert_eq!(lines(merge(&world, &repos, &pr, 5)).len(), 2);
            assert_eq!(
                step_file(&world, "findings-5.md"),
                findings(&repos.feature, &project, "main", &repos.tip, "-", "dirty")
            );
            assert_eq!(step_file(&world, "findings-3.md"), "heads: a\n");
        }
    }
}
