//! One comparison on complete trees (#9761), run on real repositories by
//! everything protocol 2 decides with it, on both fake forges: `checks same`,
//! the review gate, `land --check`, the landing, recording a landed head, and
//! the reuse of an operator's lift.
#[cfg(test)]
mod real_trees_tests {
    use super::super::{
        block_on,
        lift_carry::lift_carry_tests::git,
        lifts_landing::lifts_landing_tests::{By, Lifting},
        names, reviewed_at,
        reviewed_gate::reviewed_gate_tests::Gate,
    };
    use crate::implement_epic_commands::{
        CheckWorkerArgs, LandArgs, Outcome, ReviewedArgs,
        checks::{self, ChecksArgs},
        landing::{land_verb, record_landing},
        lift_carry::Bare,
        locks::set_test_locks,
        resolving::{ResolutionArgs, resolution},
        reviewing::reviewed,
        same::first_same,
        steps::check_worker,
    };
    use clap::Parser;
    use larch_core::implement_epic::{
        caps::LastFix,
        forge::{ChangeState, ForgeKind},
        identity::{ObjectSource, Target},
        reviewed as gate_rules,
        table::StepKind,
    };
    use std::{env, fs, os::unix::fs::PermissionsExt as _, path::PathBuf, process::Command};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    #[derive(Parser)]
    struct ChecksCli {
        #[command(flatten)]
        args: ChecksArgs,
    }

    /// What every caller must make of a new head.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Want {
        Same,
        Changed,
        /// The comparison could not be made.
        Unread,
    }

    /// The PR's work repository and the bare one its target is served from.
    struct Repo {
        dir: tempfile::TempDir,
        work: PathBuf,
        served: PathBuf,
    }

    impl Repo {
        /// `main` with `f` and `g`, checked out on the PR's branch `topic`.
        fn new(f: &str) -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let (work, served) = (dir.path().join("work"), dir.path().join("served.git"));
            fs::create_dir(&work).expect("work");
            git(&work, &["init", "-q", "-b", "main"]);
            git(dir.path(), &["init", "-q", "--bare", "served.git"]);
            git(
                &served,
                &["config", "uploadpack.allowAnySHA1InWant", "true"],
            );
            let repo = Self { dir, work, served };
            repo.commit(&[("f", f.as_bytes()), ("g", b"g\n")]);
            repo.git(&["checkout", "-q", "-b", "topic"]);
            repo
        }

        fn git(&self, args: &[&str]) -> String {
            git(&self.work, args)
        }

        fn commit(&self, files: &[(&str, &[u8])]) -> String {
            for (name, text) in files {
                fs::write(self.work.join(name), text).expect("write");
            }
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", "work"]);
            self.git(&["rev-parse", "HEAD"])
        }

        /// `files` committed on `main`; back on `topic`.
        fn advance(&self, files: &[(&str, &[u8])]) {
            self.git(&["checkout", "-q", "main"]);
            self.commit(files);
            self.git(&["checkout", "-q", "topic"]);
        }

        /// `main` merged into `topic`, or `topic` rebased on it.
        fn update(&self, how: &str) -> String {
            match how {
                "merge" => self.git(&["merge", "-q", "--no-ff", "--no-edit", "main"]),
                _ => self.git(&["rebase", "-q", "main"]),
            };
            assert_eq!(self.git(&["status", "--porcelain"]), "", "{how} was clean");
            self.git(&["rev-parse", "HEAD"])
        }

        /// `files` committed on `base` as another head of `topic`.
        fn instead(&self, base: &str, files: &[(&str, &[u8])]) -> String {
            self.git(&["checkout", "-q", "-B", "topic", base]);
            self.commit(files)
        }

        /// Push `main`, the PR's `head`, and its `reviewed` head, which the
        /// forge keeps when no branch names it now.
        fn source(&self, kind: ForgeKind, reviewed: &str, head: &str) -> ObjectSource {
            let served = self.served.display().to_string();
            let head_ref = match kind {
                ForgeKind::GitHub => "refs/pull/7/head",
                ForgeKind::GitLab => "refs/merge-requests/7/head",
            };
            self.git(&["push", "-q", "-f", &served, "main:refs/heads/main"]);
            self.git(&["push", "-q", "-f", &served, &format!("{head}:{head_ref}")]);
            let kept = format!("{reviewed}:refs/keep/{reviewed}");
            self.git(&["push", "-q", &served, &kept]);
            ObjectSource {
                url: served,
                head_ref: head_ref.to_owned(),
                target: Target::Branch("main".to_owned()),
            }
        }

        /// `checks same` in the owner's clone.
        fn checks_same(&self, reviewed: &str, head: &str) -> Want {
            let clone = self.work.display().to_string();
            let mut args = vec!["checks", "same", "--clone", &clone, "--target", "main"];
            args.extend(["--before", reviewed, "--head", head]);
            let cli = ChecksCli::try_parse_from(args).expect("parses");
            match checks::checks(&cli.args) {
                Err(_) => Want::Unread,
                Ok(outcome) if outcome.lines[0].starts_with("same ") => Want::Same,
                Ok(_) => Want::Changed,
            }
        }
    }

    /// A step reviewed at `reviewed` whose one PR stands at `head`, its
    /// approval lifted at that head.
    fn moved(repo: &Repo, kind: ForgeKind, reviewed: &str, head: &str) -> Lifting {
        let step = lifting(repo, kind, reviewed, head, head);
        let mut table = step.world.run.table().expect("table");
        table.get_mut("s1").expect("s1").head = vec![reviewed.to_owned()];
        step.world.run.save_table(&table).expect("table");
        reviewed_at(&step.world.run.step_dir("s1").expect("dir"), reviewed);
        step
    }

    fn lifting(repo: &Repo, kind: ForgeKind, reviewed: &str, lifted: &str, head: &str) -> Lifting {
        let step = Lifting::at(kind, StepKind::Issue, By::Answer, head, lifted);
        let source = repo.source(kind, reviewed, head);
        let mut state = step.world.forge.state();
        let settings = state.settings.get_mut(names(kind).lib);
        settings.expect("project").clone_url = source.url;
        state.tree_judge = Some(first_same);
        drop(state);
        step
    }

    fn gate(step: &Lifting, prs: &[&str], heads: &[&str]) -> Want {
        gate_merged(step, prs, heads, &[])
    }

    /// The gate with the merge commits a hand-back claims.
    fn gate_merged(step: &Lifting, prs: &[&str], heads: &[&str], merged: &[&str]) -> Want {
        let owned = |items: &[&str]| items.iter().map(|&item| item.to_owned()).collect();
        let outcome = reviewed(&ReviewedArgs {
            run: step.world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: owned(prs),
            heads: owned(heads),
            merged: owned(merged),
            fetch: false,
        });
        match outcome {
            Err(_) => Want::Unread,
            Ok(outcome) if outcome.code == 0 => Want::Same,
            Ok(_) => Want::Changed,
        }
    }

    fn last(lines: &[String]) -> String {
        lines.last().cloned().unwrap_or_default()
    }

    fn land_check(step: &Lifting, prs: &[&str], heads: &[&str]) -> String {
        let owned = |items: &[&str]| items.iter().map(|&item| item.to_owned()).collect();
        set_test_locks(Some(step.world.run.dir.join("locks")));
        let outcome = land_verb(&LandArgs {
            run: step.world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: owned(prs),
            heads: owned(heads),
            check: true,
        })
        .expect("check");
        set_test_locks(None);
        last(&outcome.lines)
    }

    /// The answer of `checks same` and of the comparison each forge is bound
    /// to, which the other callers share.
    fn compared(repo: &Repo, reviewed: &str, head: &str, want: Want) {
        assert_eq!(repo.checks_same(reviewed, head), want, "checks same");
        for kind in KINDS {
            let source = repo.source(kind, reviewed, head);
            let judged = first_same(&source, &[(reviewed.to_owned(), head.to_owned())]);
            let found = (want == Want::Same).then_some(0);
            assert_eq!(judged, Ok(found), "{kind:?}");
        }
    }

    /// Every caller's answer about `head`, for a change reviewed, and an
    /// approval lifted, at `reviewed`.
    fn everywhere(repo: &Repo, reviewed: &str, head: &str, want: Want) {
        assert_eq!(repo.checks_same(reviewed, head), want, "checks same");
        for kind in KINDS {
            let step = moved(repo, kind, reviewed, head);
            let pr = step.pr.as_str();
            let findings = step.world.run.dir.join("steps/s1/findings-1.md");
            let before = fs::read_to_string(&findings).expect("round file");
            assert_eq!(gate(&step, &[pr], &[head]), want, "{kind:?}: the gate");
            let after = fs::read_to_string(&findings).expect("round file");
            assert_eq!(after, before, "a run's own round files serve as they are");

            let line = land_check(&step, &[pr], &[reviewed]);
            let expected = match want {
                Want::Same => "approval ",
                Want::Changed => "blocked head-moved ",
                Want::Unread => "blocked the heads can't be compared: ",
            };
            assert!(line.starts_with(expected), "{kind:?}: land --check: {line}");

            let output = format!("head {pr} {head} -\nblocked tries 5\n");
            let recorded = record_landing(step.world.dyn_forge(), &step.world.run, "s1", &output);
            let recorded = block_on(recorded);
            assert_eq!(recorded.is_err(), want == Want::Unread, "{recorded:?}");
            let table = step.world.run.table().expect("table");
            let kept = if want == Want::Same { head } else { reviewed };
            assert_eq!(
                table.get("s1").expect("s1").head,
                [kept],
                "{kind:?}: record"
            );

            let step = moved(repo, kind, reviewed, head);
            let line = last(&step.land());
            let expected = match want {
                Want::Same => "merged s1".to_owned(),
                Want::Changed => format!("conflict {pr} {head} doesn't make the reviewed change"),
                Want::Unread => format!("blocked {pr} {head}: its change can't be read: "),
            };
            assert!(line.starts_with(&expected), "{kind:?}: land: {line}");

            // Only an equal tree reuses the lift with no `lift-carry`.
            let step = lifting(repo, kind, reviewed, reviewed, head);
            let line = last(&step.land());
            let record = step.world.run.dir.join("steps/s1/carry-1.txt");
            if want == Want::Same {
                assert_eq!(line, "merged s1", "{kind:?}: lift");
                assert!(step.lifted() && !record.exists(), "{kind:?}: lift");
            } else {
                let refused = format!("review-required {pr} lift not carried: ");
                assert!(line.starts_with(&refused), "{kind:?}: lift: {line}");
                assert!(!step.lifted(), "{kind:?}: lift");
            }
        }
    }

    /// Two settings blocks alike but for the names far from the limit.
    fn blocks(test: u8, production: u8) -> String {
        let block =
            |name: &str, limit: u8| format!("[{name}]\n#\n#\n#\n#\nlimit = {limit}\n#\n#\n#\n#\n");
        block("test", test) + &block("production", production)
    }

    #[test]
    fn an_edit_moved_between_identical_contexts_is_another_change_everywhere() {
        let repo = Repo::new(&blocks(1, 1));
        let base = repo.git(&["rev-parse", "main"]);
        let reviewed = repo.commit(&[("f", blocks(9, 1).as_bytes())]);
        let head = repo.instead(&base, &[("f", blocks(1, 9).as_bytes())]);
        everywhere(&repo, &reviewed, &head, Want::Changed);
        // The same tree on the same base, committed again, is the change.
        let tree = format!("{reviewed}^{{tree}}");
        let again = repo.git(&["commit-tree", "-p", &base, "-m", "again", &tree]);
        everywhere(&repo, &reviewed, &again, Want::Same);
    }

    #[test]
    fn reordered_additions_reuse_no_answer() {
        let repo = Repo::new("start\nend\n");
        let base = repo.git(&["rev-parse", "main"]);
        let reviewed = repo.commit(&[("f", b"start\ncheck()\ndelete()\nend\n")]);
        let head = repo.instead(&base, &[("f", b"start\ndelete()\ncheck()\nend\n")]);
        everywhere(&repo, &reviewed, &head, Want::Changed);
    }

    #[test]
    fn a_clean_update_or_rebase_is_the_same_change_and_a_kept_mode_and_binary_too() {
        for how in ["merge", "rebase"] {
            let repo = Repo::new(&blocks(1, 1));
            repo.commit(&[("b.bin", b"\0\x01pr")]);
            repo.git(&["update-index", "--chmod=+x", "f"]);
            repo.git(&["commit", "-q", "-m", "mode"]);
            repo.git(&["checkout", "-q", "--", "f"]);
            let reviewed = repo.git(&["rev-parse", "HEAD"]);
            repo.advance(&[("g", b"g grew\n")]);
            let head = repo.update(how);
            everywhere(&repo, &reviewed, &head, Want::Same);
        }
    }

    /// The step's forge holds `ids`, commits of `repo`: each one's parents, and
    /// the commits up to it that `main` lacks.
    fn history(repo: &Repo, step: &Lifting, ids: &[&String]) {
        let project = step.pr.split(['#', '!']).next().expect("project");
        let mut state = step.world.forge.state();
        let base = state.changes[&step.pr].base.clone();
        let lines = |text: String| text.lines().map(str::to_owned).collect();
        for id in ids {
            let commits = lines(repo.git(&["rev-list", "--reverse", &format!("main..{id}")]));
            let key = format!("{project}:{base}...{id}");
            state.histories.insert(key, commits);
            let parents = lines(repo.git(&["rev-parse", &format!("{id}^@")]));
            state.parents.insert(format!("{project}@{id}"), parents);
        }
        drop(state);
    }

    /// What `decide` makes of the last fix `sha` for a finding kept at
    /// `before`, the PR now at `head`.
    fn last_fix(
        step: &Lifting,
        before: &str,
        sha: &str,
        head: &String,
    ) -> Result<(String, String), String> {
        let fix = LastFix {
            round: 5,
            sha: sha.to_owned(),
            before: vec![before.to_owned()],
            checked: None,
        };
        let files = std::collections::BTreeMap::new();
        let judged = gate_rules::Step {
            name: "s1",
            kind: StepKind::Issue,
            files: &files,
            usage: None,
            prs: std::slice::from_ref(&step.pr),
            heads: std::slice::from_ref(head),
            migrated: false,
            recheck: None,
            issue: None,
        };
        let forge = step.world.dyn_forge();
        block_on(gate_rules::verify_fix(forge, &judged, &fix)).expect("read")
    }

    /// #9766: a commit the finding was kept at, rebased unchanged onto a
    /// target that moved, is no last fix; a new commit on top of it is.
    #[test]
    fn an_unchanged_rebase_is_no_last_fix() {
        let repo = Repo::new(&blocks(1, 1));
        let first = repo.commit(&[("f", blocks(9, 1).as_bytes())]);
        let kept = repo.commit(&[("h", b"h\n")]);
        repo.advance(&[("g", b"g grew\n")]);
        let rebased = repo.update("rebase");
        let below = repo.git(&["rev-parse", "HEAD~1"]);
        let head = repo.commit(&[("h", b"h, repaired\n")]);
        for kind in KINDS {
            let step = moved(&repo, kind, &kept, &head);
            history(&repo, &step, &[&first, &kept, &below, &rebased, &head]);
            let verify = |before: &str, sha: &str| last_fix(&step, before, sha, &head);
            // Kept before the rebase and cited after it, and the other way.
            for (before, sha) in [(&kept, &below), (&kept, &rebased), (&rebased, &first)] {
                let fault = verify(before, sha).expect_err("a rebase alone");
                assert!(
                    fault.contains("already, where the finding was kept"),
                    "{kind:?}: {fault}"
                );
            }
            let found = verify(&kept, &head);
            assert_eq!(found, Ok((head.clone(), step.pr.clone())), "{kind:?}");
        }
    }

    /// #9850: a merge of the target alone, whichever parent comes first, is no
    /// last fix. A fix before or after one is, as is a merge that brings a fix.
    #[test]
    fn a_merge_of_the_target_alone_is_no_last_fix() {
        let repo = Repo::new(&blocks(1, 1));
        let first = repo.commit(&[("f", blocks(9, 1).as_bytes())]);
        let kept = repo.commit(&[("h", b"h\n")]);
        repo.advance(&[("g", b"g grew\n")]);
        let merge = repo.update("merge");
        let fix = repo.commit(&[("h", b"h, repaired\n")]);
        repo.advance(&[("g", b"g grew more\n")]);
        let again = repo.update("merge");
        repo.git(&["checkout", "-q", "-b", "side"]);
        let side = repo.commit(&[("i", b"i\n")]);
        repo.git(&["checkout", "-q", "topic"]);
        repo.git(&["merge", "-q", "--no-ff", "--no-edit", "side"]);
        let brought = repo.git(&["rev-parse", "HEAD"]);
        repo.advance(&[("g", b"g grew most\n")]);
        repo.git(&["merge", "-q", "--no-ff", "--no-commit", "main"]);
        let edited = repo.commit(&[("h", b"h, repaired in a merge\n")]);
        repo.advance(&[("g", b"g is done\n")]);
        repo.git(&["checkout", "-q", "--detach", "main"]);
        repo.git(&["merge", "-q", "--no-ff", "--no-edit", "topic"]);
        let turned = repo.git(&["rev-parse", "HEAD"]);
        repo.git(&["checkout", "-q", "-B", "topic"]);
        let ids = [
            &first, &kept, &merge, &fix, &again, &side, &brought, &edited, &turned,
        ];
        for kind in KINDS {
            let step = moved(&repo, kind, &kept, &turned);
            history(&repo, &step, &ids);
            // The merge the only commit since, and later ones over a fix.
            for (sha, head) in [(&merge, &merge), (&again, &again), (&turned, &turned)] {
                let fault = last_fix(&step, &kept, sha, head).expect_err("a merge alone");
                let why = format!("fix {sha} of answers-5.md only merges the target");
                assert!(fault.starts_with(&why), "{kind:?}: {fault}");
            }
            for sha in [&fix, &side, &brought, &edited] {
                let found = last_fix(&step, &kept, sha, &turned);
                assert_eq!(found, Ok((sha.clone(), step.pr.clone())), "{kind:?}");
            }
        }
    }

    /// #9850: a merge of the target alone is no last fix either where the
    /// target holds both its parents. A commit after it is, as is such a merge
    /// that makes a change of its own.
    #[test]
    fn a_merge_whose_parents_the_target_holds_is_no_last_fix() {
        let repo = Repo::new(&blocks(1, 1));
        let kept = repo.commit(&[("h", b"h\n")]);
        repo.git(&["checkout", "-q", "main"]);
        repo.git(&["merge", "-q", "--ff-only", "topic"]);
        repo.advance(&[("g", b"g grew\n")]);
        let merge = repo.update("merge");
        let fix = repo.commit(&[("h", b"h, repaired\n")]);
        repo.git(&["checkout", "-q", "-B", "topic", &kept]);
        repo.git(&["merge", "-q", "--no-ff", "--no-commit", "main"]);
        let edited = repo.commit(&[("h", b"h, repaired in a merge\n")]);
        for kind in KINDS {
            let step = moved(&repo, kind, &kept, &fix);
            history(&repo, &step, &[&kept, &merge, &fix]);
            let fault = last_fix(&step, &kept, &merge, &fix).expect_err("a merge alone");
            let why = format!("fix {merge} of answers-5.md only merges the target");
            assert!(fault.starts_with(&why), "{kind:?}: {fault}");
            let found = last_fix(&step, &kept, &fix, &fix);
            assert_eq!(found, Ok((fix.clone(), step.pr)), "{kind:?}");

            let step = moved(&repo, kind, &kept, &edited);
            history(&repo, &step, &[&kept, &edited]);
            let found = last_fix(&step, &kept, &edited, &edited);
            assert_eq!(found, Ok((edited.clone(), step.pr)), "{kind:?}");
        }
    }

    #[derive(Parser)]
    struct WorkerCli {
        #[command(flatten)]
        args: CheckWorkerArgs,
    }

    /// A step past its cap, read at the first of `ids` and fixed in the second,
    /// its PR at the last; `ids` in order, each holding those before it.
    fn past_the_cap(repo: &Repo, kind: ForgeKind, ids: &[&String]) -> Lifting {
        let (read, fix, head) = (ids[0], ids[1], ids[ids.len() - 1]);
        let step = moved(repo, kind, read, head);
        let mut table = step.world.run.table().expect("table");
        table.get_mut("s1").expect("s1").head = vec![head.clone()];
        step.world.run.save_table(&table).expect("table");
        Gate::capped_at(&step.world.run.step_dir("s1").expect("dir"), read, fix);
        history(repo, &step, ids);
        let project = step.pr.split(['#', '!']).next().expect("project");
        let mut state = step.world.forge.state();
        for (at, id) in ids.iter().enumerate() {
            for later in &ids[at + 1..] {
                let key = format!("{project}:{id}:{later}");
                state.merge_bases.insert(key, (*id).clone());
            }
        }
        drop(state);
        step
    }

    fn write(step: &Lifting, name: &str, text: &str) {
        let dir = step.world.run.step_dir("s1").expect("dir");
        fs::write(dir.join(name), text).expect("round file");
    }

    /// The gate's own line at `head`.
    fn gate_line(step: &Lifting, head: &str) -> String {
        let outcome = reviewed(&ReviewedArgs {
            run: step.world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: vec![step.pr.clone()],
            heads: vec![head.to_owned()],
            merged: Vec::new(),
            fetch: false,
        });
        last(&outcome.expect("judged").lines)
    }

    /// The check a fixer runs on `answers` to round 4 before it ends.
    fn answers_check(step: &Lifting, answers: &str) -> Outcome {
        answers_check_of(step, 4, answers)
    }

    fn answers_check_of(step: &Lifting, round: u32, answers: &str) -> Outcome {
        write(step, &format!("candidate-answers-{round}.md"), answers);
        let run = step.world.run.dir.display().to_string();
        let dir = format!("{run}/steps/s1");
        let (file, findings) = (
            format!("{dir}/candidate-answers-{round}.md"),
            format!("{dir}/findings-{round}.md"),
        );
        let mut args = vec!["check", "--kind", "answers", "--run", &run, "--step", "s1"];
        args.extend(["--file", &file, "--findings", &findings, "--prs", &step.pr]);
        args.extend(["--fixed", "1", "--disputed", "0", "--later", "0"]);
        check_worker(&WorkerCli::try_parse_from(args).expect("parses").args).expect("checked")
    }

    /// `resolution` for the reserved round `round`: its lines.
    fn resolve(step: &Lifting, round: u32) -> Result<Vec<String>, String> {
        write(step, &format!("round-{round}"), "now\t-\n");
        resolution(&ResolutionArgs {
            run: step.world.run.dir.clone(),
            step: "s1".to_owned(),
            round,
            prs: step.pr.clone(),
        })
        .map(|outcome| outcome.lines)
    }

    /// The one check after agreement of round `round`, by Codex at `head`.
    fn read_after(step: &Lifting, round: u32, head: &str) {
        let into = round + 1;
        write(
            step,
            &format!("after-{into}.md"),
            &format!("after: {round}\n"),
        );
        let codex = format!("heads: {head}\nsettled: 1\nlater: none\n");
        write(step, &format!("findings-{into}-codex.md"), &codex);
        let merged = format!("heads: {head}\nafter: {round}\nsettled: 1\nlater: none\n");
        write(step, &format!("findings-{into}.md"), &merged);
    }

    /// A merge of the target into `topic` that git leaves in conflict,
    /// resolved by hand.
    fn merged_by_hand(repo: &Repo) -> String {
        repo.advance(&[("f", blocks(5, 1).as_bytes()), ("g", b"target\n")]);
        repo.git(&["merge", "-q", "--no-ff", "main"]);
        repo.commit(&[("f", blocks(7, 1).as_bytes())])
    }

    /// A PR read, then fixed past the cap: the repository and the two heads.
    fn fixed_past_the_cap() -> (Repo, String, String) {
        let repo = Repo::new(&blocks(1, 1));
        let read = repo.commit(&[("f", blocks(8, 1).as_bytes())]);
        let fix = repo.commit(&[("f", blocks(9, 1).as_bytes())]);
        (repo, read, fix)
    }

    /// #9910, acceptance 1: the fixer's file has the fix named, the target
    /// merged in after it, and the landing takes that.
    #[test]
    fn a_clean_merge_of_the_target_after_the_last_fix_lands() {
        let (repo, read, fix) = fixed_past_the_cap();
        repo.advance(&[("g", b"target\n")]);
        let head = repo.update("merge");
        for kind in KINDS {
            let step = past_the_cap(&repo, kind, &[&read, &fix, &head]);
            // The merge repairs nothing: the check says so to the fixer.
            let merge = answers_check(&step, &format!("## 1. fixed in {head}\n"));
            assert_eq!(merge.code, 1);
            assert!(
                merge.lines[0].contains("merges the target of"),
                "{:?}",
                merge.lines
            );
            let named = answers_check(&step, &format!("## 1. fixed in {fix}\n"));
            assert_eq!((named.code, named.lines.len()), (0, 1), "{:?}", named.lines);
            assert_eq!(last(&step.land()), "merged s1", "{kind:?}");
        }
    }

    /// #9910, acceptance 2: the resolution alone gets a round, and its one
    /// check lets the step land past the cap, with no new review round.
    #[test]
    fn a_resolution_by_hand_after_the_last_fix_is_held_until_it_is_read() {
        let (repo, read, fix) = fixed_past_the_cap();
        let head = merged_by_hand(&repo);
        for kind in KINDS {
            let step = past_the_cap(&repo, kind, &[&read, &fix, &head]);
            let unread = "resolved by hand, and no reviewer has read that";
            // No fault of the fixer's: its owner has the resolution read.
            let named = answers_check(&step, &format!("## 1. fixed in {fix}\n"));
            assert_eq!((named.code, named.lines.len()), (0, 2), "{:?}", named.lines);
            assert!(named.lines[1].starts_with(&format!("unread {head} ")));
            let line = last(&step.land());
            assert!(
                line.starts_with("blocked no review of "),
                "{kind:?}: {line}"
            );
            assert!(line.contains(unread), "{kind:?}: {line}");
            // Naming the merge as the fix is no way past the reading, and
            // the fixer's check refuses it.
            let refused = answers_check(&step, &format!("## 1. fixed in {head}\n"));
            assert_eq!(refused.code, 1, "{:?}", refused.lines);
            assert!(refused.lines[0].contains("name the commit that makes the fix"));
            write(&step, "answers-4.md", &format!("## 1. fixed in {head}\n"));
            assert!(gate_line(&step, &head).contains(unread));
            write(&step, "answers-4.md", &format!("## 1. fixed in {fix}\n"));

            let args = ResolutionArgs {
                run: step.world.run.dir.clone(),
                step: "s1".to_owned(),
                round: 5,
                prs: step.pr.clone(),
            };
            let refused = resolution(&args).map(|_| ()).expect_err("no round");
            assert!(
                refused.contains("round 5 of s1 is not reserved"),
                "{refused}"
            );
            let line = format!("read {} {fix} {head} f", step.pr);
            assert_eq!(
                resolve(&step, 5).expect("written"),
                ["wrote findings-5.md".to_owned(), line]
            );
            let answer = format!("## 1. fixed in {head}: resolved by fixer; both kept\n");
            // A conflict's finding is answered with the merge.
            let named = answers_check_of(&step, 5, &answer);
            assert_eq!((named.code, named.lines.len()), (0, 1), "{:?}", named.lines);
            write(&step, "answers-5.md", &answer);
            assert!(
                gate_line(&step, &head).contains(unread),
                "answered, not read"
            );
            read_after(&step, 5, &head);
            assert_eq!(last(&step.land()), "merged s1", "{kind:?}");

            // With no reviewer to be had, it stays held until a later round
            // has it read.
            let step = past_the_cap(&repo, kind, &[&read, &fix, &head]);
            resolve(&step, 5).expect("written");
            write(&step, "answers-5.md", &answer);
            write(&step, "after-6.md", "after: 5\n");
            write(&step, "exhausted-6.md", "exhausted: 5\n");
            let line = gate_line(&step, &head);
            assert!(line.contains(unread), "{kind:?}: {line}");
            resolve(&step, 7).expect("written again");
            write(&step, "answers-7.md", &answer);
            read_after(&step, 7, &head);
            assert_eq!(last(&step.land()), "merged s1", "{kind:?}");
        }
    }

    /// #9910: a fix pushed on a resolution by hand is the last fix, and the
    /// resolution's own round is answered with the merge under it.
    #[test]
    fn a_resolution_under_the_last_fix_is_read_and_lands() {
        let repo = Repo::new(&blocks(1, 1));
        let read = repo.commit(&[("f", blocks(8, 1).as_bytes())]);
        let merge = merged_by_hand(&repo);
        let fix = repo.commit(&[("h", b"fixed\n")]);
        for kind in KINDS {
            let step = past_the_cap(&repo, kind, &[&read, &merge, &fix]);
            let answer = format!("## 1. fixed in {fix}\n");
            let named = answers_check(&step, &answer);
            assert_eq!(named.code, 0, "{:?}", named.lines);
            assert!(named.lines[1].starts_with(&format!("unread {merge} ")));
            write(&step, "answers-4.md", &answer);
            let line = format!("read {} {read} {fix} f", step.pr);
            assert_eq!(resolve(&step, 5).expect("written")[1], line);
            let answer = format!("## 1. fixed in {merge}: resolved by owner; both kept\n");
            let named = answers_check_of(&step, 5, &answer);
            assert_eq!((named.code, named.lines.len()), (0, 1), "{:?}", named.lines);
            write(&step, "answers-5.md", &answer);
            read_after(&step, 5, &fix);
            assert_eq!(last(&step.land()), "merged s1", "{kind:?}");
        }
    }

    /// #9910: a red job can be repaired by the target alone, so a merge of it
    /// answers the job's finding, one a check held open too.
    #[test]
    fn a_red_job_is_fixed_by_a_merge_of_the_target() {
        let (repo, read, fix) = fixed_past_the_cap();
        repo.advance(&[("g", b"mended\n")]);
        let head = repo.update("merge");
        for kind in KINDS {
            let step = past_the_cap(&repo, kind, &[&read, &fix, &head]);
            let answer = format!("## 1. fixed in {head}\n");
            for open in [" (open after round 4)", ""] {
                let failed = format!("## 1. blocking: the job t failed{open}\nhttps://ci.test/1\n");
                write(&step, "findings-5.md", &failed);
                let named = answers_check_of(&step, 5, &answer);
                assert_eq!((named.code, named.lines.len()), (0, 1), "{:?}", named.lines);
            }
            write(&step, "answers-5.md", &answer);
            assert_eq!(last(&step.land()), "merged s1", "{kind:?}");
        }
    }

    /// #9910: a conflict a check held open or raised gets no further check, so
    /// its repair is held to the head as any last fix is.
    #[test]
    fn a_push_after_the_repair_of_a_conflict_in_a_checks_list_is_refused() {
        let (repo, read, fix) = fixed_past_the_cap();
        let repair = repo.commit(&[("f", blocks(6, 1).as_bytes())]);
        let push = repo.commit(&[("h", b"unread\n")]);
        for kind in KINDS {
            let step = past_the_cap(&repo, kind, &[&read, &fix, &repair, &push]);
            write(&step, "after-6.md", "after: 5\n");
            for (number, settled, how) in [(1, "none", "open after round 5"), (2, "1", "new")] {
                let open = format!("## {number}. blocking: a conflict with main ({how})\nshort\n");
                let text =
                    format!("heads: {fix}\nafter: 5\nsettled: {settled}\nlater: none\n{open}");
                write(&step, "findings-6.md", &text);
                let answer = |id: &str| format!("## {number}. fixed in {id}\n");
                let refused = answers_check_of(&step, 6, &answer(&repair));
                assert_eq!(refused.code, 1, "{:?}", refused.lines);
                assert!(refused.lines[0].contains("a push after the last fix"));
                let named = answers_check_of(&step, 6, &answer(&push));
                assert_eq!(named.code, 0, "{:?}", named.lines);
            }
        }
    }

    /// #9910: a PR the forge merged since its last reading is let go: a hold
    /// can't keep its resolution out, and no check stages it.
    #[test]
    fn a_resolution_in_a_pr_merged_since_its_reading_is_let_go() {
        let (repo, read, fix) = fixed_past_the_cap();
        let head = merged_by_hand(&repo);
        let base = repo.git(&["rev-parse", "main"]);
        for kind in KINDS {
            let step = past_the_cap(&repo, kind, &[&read, &fix, &head]);
            let line = gate_line(&step, &head);
            assert!(line.contains(&format!("{head} merges the target of")));
            let mut state = step.world.forge.state();
            let change = state.changes.get_mut(&step.pr).expect("change");
            change.state = ChangeState::Merged;
            change.merge_commit = Some("9".repeat(40));
            change.base_commit = Some(base.clone());
            drop(state);
            for given in ["-", &head] {
                let line = gate_line(&step, given);
                assert!(line.starts_with("reviewed\ts1\t"), "{kind:?}: {line}");
            }
            // The landing gives the merged PR's full head.
            assert_eq!(last(&step.land()), "already-merged s1", "{kind:?}");
        }
    }

    /// #9910: `resolution` writes no round for a step that the landing refuses
    /// for the owner's decision.
    #[test]
    fn a_resolution_gets_no_round_while_a_decision_blocks() {
        let (repo, read, fix) = fixed_past_the_cap();
        let head = merged_by_hand(&repo);
        for kind in KINDS {
            let step = past_the_cap(&repo, kind, &[&read, &fix, &head]);
            let decided = format!("## 1. fixed: enough\nfix: {read} {}\n", step.pr);
            write(&step, "decided-4.md", &decided);
            let blocked = "decided-4.md decides finding 1";
            let line = gate_line(&step, &head);
            assert!(line.contains(blocked), "{kind:?}: {line}");
            let why = resolve(&step, 5).expect_err("a blocked step");
            assert!(why.contains(blocked), "{kind:?}: {why}");
        }
    }

    /// #9910, acceptance 3: a commit past the last fix is refused as before,
    /// under a merge of the target too, and the fixer's check says it first.
    #[test]
    fn a_push_after_the_last_fix_that_is_no_merge_of_the_target_is_refused() {
        let (repo, read, fix) = fixed_past_the_cap();
        let push = repo.commit(&[("h", b"unread\n")]);
        repo.advance(&[("g", b"target\n")]);
        let merge = repo.update("merge");
        for kind in KINDS {
            for ids in [&[&read, &fix, &push][..], &[&read, &fix, &push, &merge]] {
                let step = past_the_cap(&repo, kind, ids);
                let refused = "a push after the last fix";
                let checked = answers_check(&step, &format!("## 1. fixed in {fix}\n"));
                assert_eq!(checked.code, 1);
                assert!(checked.lines[0].contains(refused), "{:?}", checked.lines);
                let line = last(&step.land());
                assert!(line.contains(refused), "{kind:?}: {line}");
                // Named as the fix, the last commit is what lands.
                let named = answers_check(&step, &format!("## 1. fixed in {push}\n"));
                assert_eq!(named.code, 0, "{:?}", named.lines);
            }
        }
    }

    #[test]
    fn a_changed_mode_binary_or_git_link_after_an_update_is_another_change() {
        let link = format!("160000,{},sub", "1".repeat(40));
        for change in [
            &["update-index", "--chmod=+x", "f"][..],
            &["add", "b.bin"],
            &["update-index", "--add", "--cacheinfo", &link],
        ] {
            let repo = Repo::new(&blocks(1, 1));
            let reviewed = repo.commit(&[("b.bin", b"\0\x01pr")]);
            repo.advance(&[("g", b"g grew\n")]);
            repo.update("merge");
            fs::write(repo.work.join("b.bin"), b"\0\x02pr").expect("write");
            repo.git(change);
            repo.git(&["commit", "-q", "-m", "more"]);
            let head = repo.git(&["rev-parse", "HEAD"]);
            compared(&repo, &reviewed, &head, Want::Changed);
        }
    }

    #[test]
    fn a_resolved_conflict_is_another_change() {
        let repo = Repo::new(&blocks(1, 1));
        let reviewed = repo.commit(&[("f", blocks(9, 1).as_bytes())]);
        repo.advance(&[("f", blocks(5, 1).as_bytes())]);
        repo.git(&["merge", "-q", "--no-ff", "main"]);
        let head = repo.commit(&[("f", blocks(9, 1).as_bytes())]);
        everywhere(&repo, &reviewed, &head, Want::Changed);
    }

    #[test]
    fn a_change_of_300_files_or_more_is_compared_whole() {
        for count in [300, 301] {
            let repo = Repo::new("f\n");
            let names: Vec<String> = (1..=count).map(|n| format!("n{n:03}")).collect();
            let files: Vec<(&str, &[u8])> = names
                .iter()
                .map(|name| (name.as_str(), &b"x\n"[..]))
                .collect();
            let reviewed = repo.commit(&files);
            repo.advance(&[("g", b"g grew\n")]);
            let head = repo.update("merge");
            compared(&repo, &reviewed, &head, Want::Same);
            if count == 301 {
                let head = repo.commit(&[("n301", b"y\n")]);
                compared(&repo, &reviewed, &head, Want::Changed);
            }
        }
    }

    #[test]
    fn a_missing_object_or_an_ambiguous_base_is_no_answer() {
        let repo = Repo::new("f\n");
        let head = repo.commit(&[("f", b"pr\n")]);
        everywhere(&repo, &"1".repeat(40), &head, Want::Unread);

        // `main` and `topic` each took the other's commit in.
        repo.advance(&[("g", b"g grew\n")]);
        let main = repo.git(&["rev-parse", "main"]);
        repo.git(&["checkout", "-q", "main"]);
        repo.git(&["merge", "-q", "--no-ff", "--no-edit", "topic"]);
        repo.git(&["checkout", "-q", "topic"]);
        repo.git(&["merge", "-q", "--no-ff", "--no-edit", &main]);
        let reviewed = repo.git(&["rev-parse", "HEAD"]);
        let head = repo.commit(&[("f", b"more\n")]);
        let bases = repo.git(&["merge-base", "--all", "main", "topic"]);
        assert_eq!(bases.lines().count(), 2, "{bases}");
        everywhere(&repo, &reviewed, &head, Want::Unread);
    }

    /// A round file may name anything as a head: a ref of the temporary
    /// clone's own would make the candidate its own reviewed head. The gate
    /// blocks on the file before it compares anything.
    #[test]
    fn a_reviewed_head_that_is_no_full_commit_id_is_no_answer() {
        let repo = Repo::new("f\n");
        let reviewed = repo.commit(&[("f", b"pr\n")]);
        let head = repo.commit(&[("f", b"more\n")]);
        for kind in KINDS {
            let source = repo.source(kind, &reviewed, &head);
            for name in ["refs/larch/head", "main", &reviewed[..12]] {
                let judged = first_same(&source, &[(name.to_owned(), head.clone())]);
                let why = format!("`{name}` is no full commit id");
                assert_eq!(judged, Err(why), "{kind:?}");
            }
            let step = moved(&repo, kind, &reviewed, &head);
            let dir = step.world.run.step_dir("s1").expect("dir");
            reviewed_at(&dir, "refs/larch/head");
            let judged = gate(&step, &[step.pr.as_str()], &[&head]);
            assert_eq!(judged, Want::Changed, "{kind:?}");
        }
    }

    const TABLE: &str = "| key | value |\n| --- | --- |\n| a | 1 |\n";

    #[test]
    fn a_conflict_of_table_rows_alone_is_the_same_change() {
        let repo = Repo::new("f\n");
        repo.advance(&[("t.md", TABLE.as_bytes())]);
        repo.update("rebase");
        let ours = format!("{TABLE}| b | 2 |\n");
        let reviewed = repo.commit(&[("t.md", ours.as_bytes())]);
        repo.advance(&[("t.md", format!("{TABLE}| c | 3 |\n").as_bytes())]);
        repo.git(&["merge", "-q", "--no-ff", "main"]);
        let head = repo.commit(&[("t.md", format!("{ours}| c | 3 |\n").as_bytes())]);
        compared(&repo, &reviewed, &head, Want::Same);
    }

    /// Two tests here, run again in a process whose user has a hook that
    /// refuses every ref update, whose Git may discover no bare repository,
    /// and whose environment names another worktree, index and object
    /// directory: they pass only if no temporary repository turns to any of
    /// them.
    #[test]
    fn the_users_hooks_and_the_callers_environment_reach_no_temporary_repository() {
        let other = tempfile::tempdir().expect("home");
        let home = other.path();
        git(home, &["init", "-q", "other"]);
        git(&home.join("other"), &["read-tree", "--empty"]);
        let hook = home.join("hooks/reference-transaction");
        fs::create_dir(home.join("hooks")).expect("hooks");
        fs::write(&hook, "#!/bin/sh\n: >\"$HOME/ran\"\nexit 1\n").expect("hook");
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("mode");
        let config = format!(
            "[core]\n\thooksPath = {}\n[safe]\n\tbareRepository = explicit\n",
            home.join("hooks").display()
        );
        fs::write(home.join(".gitconfig"), config).expect("config");
        let (_, module) = module_path!().split_once("::").expect("a crate's module");
        let mut command = Command::new(env::current_exe().expect("test executable")); // lint-subprocess-via-runner: ok test-only child
        let output = command
            .args([
                format!("{module}::a_merged_prs_recorded_base_serves_and_the_clone_is_removed"),
                format!("{module}::a_conflict_of_table_rows_alone_is_the_same_change"),
                "--exact".to_owned(),
            ])
            .env("HOME", home)
            .env("GIT_WORK_TREE", home.join("other"))
            .env("GIT_INDEX_FILE", home.join("other/.git/index"))
            .env("GIT_OBJECT_DIRECTORY", home.join("other/.git/objects"))
            .output()
            .expect("the tests above");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{text}");
        assert!(text.contains(" 2 passed"), "{text}");
        assert!(!home.join("ran").exists(), "a hook ran");
    }

    /// The upper PR `8` merged into the lower one's branch `feature`, which
    /// then took `main` in. An open upper PR admits nothing, whatever merge
    /// commit is claimed for it.
    #[test]
    fn a_stacks_lower_head_holding_the_upper_change_is_taken() {
        for kind in KINDS {
            for (last_file, want) in [(None, Want::Same), (Some(b"other\n"), Want::Changed)] {
                let repo = Repo::new("f\n");
                let lower = repo.commit(&[("lower", b"lower\n")]);
                let upper = repo.commit(&[("upper", b"upper\n")]);
                repo.git(&["reset", "-q", "--soft", &lower]);
                repo.git(&["commit", "-q", "-m", "squash"]);
                repo.advance(&[("g", b"g grew\n")]);
                let updated = repo.update("merge");
                let head = last_file.map_or(updated, |text| repo.commit(&[("upper", text)]));
                let served = repo.served.display().to_string();
                repo.git(&["push", "-q", &served, &format!("{upper}:refs/keep/upper")]);

                let step = moved(&repo, kind, &lower, &head);
                let forge = &step.world.forge;
                let project = names(kind).lib;
                let top = format!("{project}{}8", names(kind).change);
                forge.add_change(&top, "upper", &upper);
                let mut state = forge.state();
                let change = state.changes.get_mut(&top).expect("upper");
                "feature".clone_into(&mut change.base);
                state
                    .merge_bases
                    .insert(format!("{project}:{lower}:{upper}"), lower.clone());
                drop(state);
                let mut table = step.world.run.table().expect("table");
                let row = table.get_mut("s1").expect("s1");
                row.mr.insert(0, top.clone());
                row.head.insert(0, upper.clone());
                step.world.run.save_table(&table).expect("table");
                let heads = format!("{upper},{lower}");
                reviewed_at(&step.world.run.step_dir("s1").expect("dir"), &heads);

                let prs = [top.as_str(), step.pr.as_str()];
                let claimed = "9".repeat(40);
                let judged = gate_merged(&step, &prs, &[&upper, &head], &[&claimed, "-"]);
                assert_eq!(judged, Want::Changed, "{kind:?}: an open upper PR");
                let mut state = forge.state();
                let change = state.changes.get_mut(&top).expect("upper");
                change.state = ChangeState::Merged;
                change.merge_commit = Some(claimed);
                drop(state);

                let judged = gate(&step, &prs, &[&upper, &head]);
                assert_eq!(judged, want, "{kind:?}: the gate");
                let line = land_check(&step, &prs, &[&upper, &lower]);
                let taken = line.starts_with("approval ");
                assert_eq!(taken, want == Want::Same, "{kind:?}: {line}");
                let lines = step.land();
                let line = last(&lines);
                assert_eq!(line == "merged s1", want == Want::Same, "{kind:?}: {line}");

                // The landing's own output is recorded as it judged it, a
                // merged PR from the base commit the forge kept.
                let main = repo.git(&["rev-parse", "main"]);
                let mut state = forge.state();
                state.changes.get_mut(&step.pr).expect("lower").base_commit = Some(main);
                drop(state);
                let run = &step.world.run;
                let output = match want {
                    Want::Same => lines.join("\n"),
                    _ => format!("head {} {head} -\nblocked tries 5\n", step.pr),
                };
                let line = format!("head {} {head} ", step.pr);
                assert!(output.contains(&line), "{output}");
                block_on(record_landing(step.world.dyn_forge(), run, "s1", &output))
                    .expect("record");
                let kept = if want == Want::Same { &head } else { &lower };
                let table = run.table().expect("table");
                let heads = &table.get("s1").expect("s1").head;
                assert_eq!(heads, &[upper, kept.clone()], "{kind:?}: record");
            }
        }
    }

    /// A merged PR is compared from its recorded base, whatever `main` holds
    /// now, and the temporary clone goes with its reader.
    #[test]
    fn a_merged_prs_recorded_base_serves_and_the_clone_is_removed() {
        for kind in KINDS {
            let repo = Repo::new("f\n");
            let reviewed = repo.commit(&[("f", b"pr\n")]);
            repo.advance(&[("g", b"g grew\n")]);
            let base = repo.git(&["rev-parse", "main"]);
            let head = repo.update("merge");
            repo.advance(&[("f", b"pr\n")]);
            repo.git(&["checkout", "-q", "main"]);
            repo.git(&["merge", "-q", "--no-ff", "--no-edit", "topic"]);
            let mut source = repo.source(kind, &reviewed, &head);
            source.target = Target::Commit(base);
            let pairs = [(reviewed, head)];
            assert_eq!(first_same(&source, &pairs), Ok(Some(0)), "{kind:?}");

            let objects = Bare::fetch(&source).expect("bare clone");
            let dir = objects.dir().to_owned();
            assert!(dir.is_dir() && !dir.starts_with(repo.dir.path()));
            drop(objects);
            assert!(!dir.parent().expect("scratch").exists(), "removed");
        }
    }
}
