//! Merging the target into a PR's branch (#9148), in scratch git
//! repositories: a fork, a default branch, a moved branch, and a conflict.
#[cfg(test)]
mod merge_in_tests {
    use super::super::{World, block_on, names};
    use crate::implement_epic_commands::scripted::{
        LocalFuture, MergeInFailure, MergedTarget, Workspace, merge_target, merge_target_in,
        merged_in_line,
    };
    use larch_core::implement_epic::{
        forge::{ForgeKind, SourceClone},
        reformat::Command,
    };
    use larch_test_support::FakeRunForge;
    use std::{path::Path, process::Command as Process, sync::Arc};

    /// The real merge, with a committer named; `adopt` plays the forge
    /// noticing the push.
    struct Scratch {
        forge: Arc<FakeRunForge>,
        pr: String,
        adopt: bool,
    }

    impl Workspace for Scratch {
        fn merge_target<'a>(
            &'a self,
            source_url: &'a str,
            branch: &'a str,
            head: &'a str,
            target_url: &'a str,
            target: &'a str,
        ) -> LocalFuture<'a, MergedTarget> {
            Box::pin(async move {
                let merged = merge_target(
                    source_url,
                    branch,
                    head,
                    target_url,
                    target,
                    Some(("Larch test", "test@example.invalid")),
                )
                .await?;
                if let (true, MergedTarget::Pushed(new)) = (self.adopt, &merged) {
                    let mut state = self.forge.state();
                    new.clone_into(&mut state.changes.get_mut(&self.pr).expect("pr").head);
                }
                Ok(merged)
            })
        }

        fn merge_in<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str) -> LocalFuture<'a, bool> {
            Box::pin(std::future::ready(Err("unused".to_owned())))
        }

        fn format_branch<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: &'a [Command],
        ) -> LocalFuture<'a, super::super::Formatted> {
            Box::pin(std::future::ready(Err("unused".to_owned())))
        }

        fn recheck<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: &'a [Command],
        ) -> LocalFuture<'a, Vec<String>> {
            Box::pin(std::future::ready(Err("unused".to_owned())))
        }
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Process::new("git") // lint-subprocess-via-runner: ok test-only helper builds throwaway git repositories; the shared runner is product-only
            .args([
                "-c",
                "user.name=Larch test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git");
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn commit(work: &Path, path: &str, text: &str) -> String {
        std::fs::write(work.join(path), text).expect("write");
        git(work, &["add", path]);
        git(work, &["commit", "-q", "-m", path]);
        git(work, &["rev-parse", "HEAD"])
    }

    /// A target repository and a fork with `feature` one commit past the
    /// target's old tip; the target then moves on. `clash` makes both sides
    /// write the same two paths.
    struct Repos {
        target: String,
        fork: String,
        feature: String,
        tip: String,
        _dir: tempfile::TempDir,
    }

    fn scratch_repos(clash: bool) -> Repos {
        let dir = tempfile::tempdir().expect("dir"); // lint-tempfile-dir: ok scratch repositories per test
        let root = dir.path();
        let target = root.join("target.git");
        let fork = root.join("fork.git");
        let work = root.join("work");
        for bare in [&target, &fork] {
            std::fs::create_dir_all(bare).expect("bare");
            git(bare, &["init", "-q", "--bare"]);
        }
        std::fs::create_dir_all(&work).expect("work");
        git(&work, &["init", "-q"]);
        commit(&work, "base.txt", "base\n");
        git(
            &work,
            &["push", "-q", target.to_str().expect("utf8"), "main"],
        );
        git(&work, &["push", "-q", fork.to_str().expect("utf8"), "main"]);
        git(&work, &["checkout", "-q", "-b", "feature"]);
        if clash {
            commit(&work, "a.txt", "feature a\n");
            commit(&work, "b.txt", "feature b\n");
        }
        let feature = commit(&work, "feature.txt", "feature\n");
        git(
            &work,
            &["push", "-q", fork.to_str().expect("utf8"), "feature"],
        );
        git(&work, &["checkout", "-q", "main"]);
        if clash {
            commit(&work, "a.txt", "target a\n");
            commit(&work, "b.txt", "target b\n");
        }
        let tip = commit(&work, "target.txt", "target\n");
        git(
            &work,
            &["push", "-q", target.to_str().expect("utf8"), "main"],
        );
        Repos {
            target: target.to_string_lossy().into_owned(),
            fork: fork.to_string_lossy().into_owned(),
            feature,
            tip,
            _dir: dir,
        }
    }

    /// A fork PR on `kind` from `repos`, at `head`.
    fn fork_pr(kind: ForgeKind, repos: &Repos, head: &str) -> (World, String) {
        let names = names(kind);
        let world = World::new(kind, names.epic);
        let project = names.lib;
        let pr = format!("{project}{}7", names.change);
        world.forge.add_project(project);
        world.forge.add_change(&pr, "feature", head);
        let mut state = world.forge.state();
        repos
            .target
            .clone_into(&mut state.settings.get_mut(project).expect("p").clone_url);
        state.sources.insert(
            pr.clone(),
            SourceClone {
                clone_url: repos.fork.clone(),
                default_branch: "main".to_owned(),
            },
        );
        drop(state);
        (world, pr)
    }

    fn run(
        world: &World,
        pr: &str,
        adopt: bool,
        heads: &[String],
    ) -> Result<String, MergeInFailure> {
        let workspace = Scratch {
            forge: world.forge.clone(),
            pr: pr.to_owned(),
            adopt,
        };
        block_on(merge_target_in(
            world.dyn_forge(),
            &workspace,
            &world.pace,
            pr,
            heads,
        ))
    }

    #[test]
    fn a_fork_pr_merges_the_target_in_and_adopts_the_new_head() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let repos = scratch_repos(false);
            let (world, pr) = fork_pr(kind, &repos, &repos.feature);
            let head =
                run(&world, &pr, true, std::slice::from_ref(&repos.feature)).expect("merged in");
            assert_eq!(merged_in_line(&pr, &head), format!("merged-in {pr} {head}"));
            let fork = Path::new(&repos.fork);
            assert_eq!(git(fork, &["rev-parse", "refs/heads/feature"]), head);
            assert_eq!(
                git(
                    fork,
                    &["rev-parse", &format!("{head}^1"), &format!("{head}^2")]
                ),
                format!("{}\n{}", repos.feature, repos.tip),
                "a merge of the target's tip, keeping every commit"
            );
            assert_eq!(
                git(fork, &["log", "-1", "--format=%s", &head]),
                "Merge branch 'main' into feature"
            );
            // A PR that never shows the pushed head: ask again.
            let repos = scratch_repos(false);
            let (world, pr) = fork_pr(kind, &repos, &repos.feature);
            let failure =
                run(&world, &pr, false, std::slice::from_ref(&repos.feature)).unwrap_err();
            assert!(
                matches!(&failure, MergeInFailure::Timeout(why) if why.ends_with("ask again")),
                "{failure}"
            );
        }
    }

    #[test]
    fn a_conflict_lists_both_paths_and_pushes_nothing() {
        let repos = scratch_repos(true);
        let (world, pr) = fork_pr(ForgeKind::GitLab, &repos, &repos.feature);
        let failure = run(&world, &pr, true, std::slice::from_ref(&repos.feature)).unwrap_err();
        assert_eq!(
            failure,
            MergeInFailure::Conflict {
                pr,
                paths: vec!["a.txt".to_owned(), "b.txt".to_owned()],
            }
        );
        assert_eq!(
            git(Path::new(&repos.fork), &["rev-parse", "refs/heads/feature"]),
            repos.feature,
            "nothing pushed"
        );
    }

    #[test]
    fn a_moved_branch_another_head_and_a_default_branch_are_refused() {
        let repos = scratch_repos(false);
        // The PR says one head, the fork's branch is at another.
        let (world, pr) = fork_pr(ForgeKind::GitHub, &repos, &repos.tip);
        let failure = run(&world, &pr, true, std::slice::from_ref(&repos.tip)).unwrap_err();
        assert!(
            matches!(&failure, MergeInFailure::Refused(why) if why.contains(&format!("is at {}", repos.feature))),
            "{failure}"
        );
        // A head neither reviewed nor left by this landing.
        let (world, pr) = fork_pr(ForgeKind::GitHub, &repos, &repos.feature);
        let failure = run(&world, &pr, true, std::slice::from_ref(&repos.tip)).unwrap_err();
        assert!(
            matches!(&failure, MergeInFailure::Refused(why) if why.contains("neither the reviewed head")),
            "{failure}"
        );
        // The source project's default branch.
        let (world, pr) = fork_pr(ForgeKind::GitLab, &repos, &repos.feature);
        world
            .forge
            .state()
            .sources
            .get_mut(&pr)
            .expect("source")
            .default_branch = "feature".to_owned();
        let failure = run(&world, &pr, true, std::slice::from_ref(&repos.feature)).unwrap_err();
        assert!(
            matches!(&failure, MergeInFailure::Refused(why) if why.contains("default branch")),
            "{failure}"
        );
        assert_eq!(
            git(Path::new(&repos.fork), &["rev-parse", "refs/heads/feature"]),
            repos.feature,
            "nothing pushed"
        );
    }
}
