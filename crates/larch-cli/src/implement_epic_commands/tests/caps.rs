//! Caps and the end path under protocol 2 (#9189) on both fake forges: the
//! step's review count from a predecessor's posted rounds, and `decide`.
#[cfg(test)]
mod caps_tests {
    use super::super::{World, lines, names};
    use crate::implement_epic_commands::{
        BriefArgs, CheckWorkerArgs, DecideArgs, RoundFetchArgs,
        deciding::decide,
        round_files::{round_count, round_fetch, round_review, write_carried},
        steps::{brief_at, check_worker},
    };
    use larch_core::implement_epic::{
        forge::{Comment, ForgeKind},
        rounds::compose_comment,
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::{fs, path::PathBuf};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// A protocol-2 world with step `s1` on one PR; returns it and the PR.
    fn world(kind: ForgeKind) -> (World, String) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.run.write("protocol", "2\n").expect("protocol");
        world.forge.add_project(n.lib);
        let pr = format!("{}{}7", n.lib, n.change);
        world.forge.add_change(&pr, "one", "abcdef1");
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{}#2", n.lib)));
        step.state = StepState::Review;
        step.mr = vec![pr.clone()];
        step.head = vec!["abcdef1".to_owned()];
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        (world, pr)
    }

    fn dir(world: &World) -> PathBuf {
        world.run.step_dir("s1").expect("step dir")
    }

    /// A round file posted on `pr` by the run's account.
    fn own(world: &World, pr: &str, file: &str, content: &str) {
        let mut state = world.forge.state();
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
                body: compose_comment("s1", file, "x", content).expect("body"),
                created_at: String::new(),
                system: false,
            });
    }

    fn bodies(world: &World, pr: &str) -> Vec<String> {
        world.forge.state().changes[pr]
            .comments
            .iter()
            .map(|comment| comment.body.clone())
            .collect()
    }

    fn fetch_args(world: &World) -> RoundFetchArgs {
        RoundFetchArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: Vec::new(),
        }
    }

    /// The heads the panel read, its last fix, and the head its check read.
    const KEPT: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const FIX: &str = "ffffffffffffffffffffffffffffffffffffffff";
    const CHECKED: &str = "dddddddddddddddddddddddddddddddddddddddd";

    /// The PR at `head`, its commits from its target `commits`; `FIX` and
    /// `KEPT` are commits of the project, and `FIX` in `CHECKED`'s history.
    fn history(world: &World, pr: &str, head: &str, commits: &[&str]) {
        let project = pr.split(['#', '!']).next().expect("project").to_owned();
        let mut state = world.forge.state();
        let change = state.changes.get_mut(pr).expect("pr");
        change.head = head.to_owned();
        let base = change.base.clone();
        state.histories.insert(
            format!("{project}:{base}...{head}"),
            commits.iter().map(|id| (*id).to_owned()).collect(),
        );
        for (id, parent) in [(KEPT, "0"), (FIX, KEPT)] {
            state.parents.insert(
                format!("{project}@{id}"),
                vec![parent.repeat(40 / parent.len())],
            );
        }
        for (left, right, base) in [(FIX, KEPT, KEPT), (FIX, CHECKED, FIX)] {
            state
                .merge_bases
                .insert(format!("{project}:{left}:{right}"), base.to_owned());
        }
        state
            .histories
            .insert(format!("{project}:{base}...{KEPT}"), vec![KEPT.to_owned()]);
        for (id, line) in [(FIX, "fix"), (KEPT, "kept"), (CHECKED, "checked")] {
            state.trees.insert(id.to_owned(), line.to_owned());
        }
        drop(state);
    }

    const CHECK_3: &str = "heads: b\nsettled: none\nlater: none\n## 1. blocking: a (open after round 1)\nraised by: codex\n";
    const CHECK_4: &str = "heads: c\nsettled: none\nlater: none\n## 1. blocking: a (open after round 3)\nraised by: codex\n";

    /// Acceptance 3 and 4: a first review and its compiled list, a red
    /// pipeline's round 2, checks in rounds 3 and 4, and an after-agreement
    /// check in round 6, posted by a predecessor, count `1,3,4`.
    #[test]
    fn a_predecessors_posted_rounds_reach_the_step_cap() {
        for kind in KINDS {
            let (world, pr) = world(kind);
            for (file, text) in [
                ("findings-1-codex.md", "## 1. blocking: a\n"),
                ("findings-1.md", "heads: a\n## 1. blocking: a\n"),
                (
                    "findings-2.md",
                    "heads: a\n## 1. blocking: the job ci failed\n",
                ),
                ("findings-3-codex.md", CHECK_3),
                ("findings-3.md", CHECK_3),
                ("findings-4-codex.md", CHECK_4),
                ("findings-4.md", CHECK_4),
                ("findings-6-codex.md", "settled: 1\nlater: none\n"),
                ("findings-6.md", "after: 5\nsettled: 1\nlater: none\n"),
            ] {
                own(&world, &pr, file, text);
            }
            let counted = lines(round_count(&fetch_args(&world)));
            assert_eq!(
                counted.last().map(String::as_str),
                Some("reviews 3 of 3: 1,3,4")
            );
            let capped = round_review(&fetch_args(&world)).expect("capped");
            assert_eq!(capped.code, 3);
            assert_eq!(
                capped.lines.last().map(String::as_str),
                Some("capped 3: review rounds 1,3,4")
            );
            let reserved = fs::read_dir(dir(&world))
                .expect("dir")
                .filter_map(Result::ok)
                .any(|entry| entry.file_name().to_string_lossy().starts_with("round-"));
            assert!(!reserved, "round-review reserved a round at the cap");
        }
    }

    /// A panel round 5 that kept finding 1, its last fix checked in round 7
    /// and still held short.
    fn kept_and_short(world: &World) {
        let step_dir = dir(world);
        for (name, text) in [
            ("findings-1-codex.md", "## 1. blocking: a\n"),
            ("findings-3.md", CHECK_3),
            ("findings-4.md", CHECK_4),
            (
                "triage-5.md",
                "heads: cccccccccccccccccccccccccccccccccccccccc\nreviewers: codex cursor\n## 1. contested: a\nraised: check-1\nseverity: blocking\nfix 1a (check-1): fix a\n",
            ),
            (
                "findings-5.md",
                "heads: c\n## 1. blocking: a\nFix 1a: fix a\nsettled: agreed in round 1\n",
            ),
            ("answers-5.md", "## 1. fixed in fffffff\n"),
            (
                "findings-7.md",
                "heads: dddddddddddddddddddddddddddddddddddddddd\nsettled: none\nlater: none\n## 1. blocking: a (open after round 5)\n",
            ),
        ] {
            fs::write(step_dir.join(name), text).expect(name);
        }
        let pr = world.run.table().expect("table").get("s1").expect("s1").mr[0].clone();
        history(world, &pr, CHECKED, &[KEPT, FIX, CHECKED]);
    }

    fn args(world: &World, why: &str) -> DecideArgs {
        DecideArgs {
            dir: dir(world),
            round: 7,
            finding: 1,
            why: why.to_owned(),
            pr: None,
        }
    }

    /// Acceptance 2: the checker holds the last fix short; `decide` writes,
    /// logs, posts and comments once, and a run again changes nothing.
    #[test]
    fn decide_records_a_finding_decided_alone_once() {
        const WHY: &str = "the check wants a rewrite the issue rules out";
        for kind in KINDS {
            let (world, pr) = world(kind);
            kept_and_short(&world);
            assert_eq!(
                lines(decide(&args(&world, WHY))),
                [
                    "wrote decided-7.md".to_owned(),
                    format!("logged decided 7 1 {WHY}"),
                    format!("posted {pr} decided-7.md"),
                    format!("commented {pr}"),
                    "decided 7 1".to_owned(),
                ]
            );
            assert_eq!(
                fs::read_to_string(dir(&world).join("decided-7.md")).expect("decided"),
                format!("## 1. {WHY}\nfix: {FIX} {pr}\n")
            );
            let log = fs::read_to_string(dir(&world).join("log.md")).expect("log");
            assert!(log.contains(&format!(" decided: 7 1 {WHY}\n")), "{log}");
            let posted = bodies(&world, &pr);
            assert_eq!(posted.len(), 2);
            assert!(posted[0].starts_with("<!-- implement-epic:s1:decided-7.md -->"));
            assert_eq!(
                posted[1],
                format!(
                    "Step s1: finding 1 of round 7 was decided by the step's owner alone, after the panel's last fix: {WHY}"
                )
            );
            assert_eq!(
                lines(decide(&args(&world, WHY))),
                [
                    "kept decided-7.md".to_owned(),
                    "logged already".to_owned(),
                    format!("there {pr} decided-7.md"),
                    format!("commented {pr} there already"),
                    "decided 7 1".to_owned(),
                ]
            );
            assert_eq!(bodies(&world, &pr).len(), 2);
            let other = decide(&args(&world, "other words")).expect_err("other words");
            assert!(other.contains("decides finding 1 already"), "{other}");
        }
    }

    /// #9525: a decision whose post got no answer is pending, and never sent
    /// again; once its comment is seen the decision goes through.
    #[test]
    fn a_decision_whose_post_is_unknown_is_pending() {
        for kind in KINDS {
            let (world, pr) = world(kind);
            kept_and_short(&world);
            let fails = ("post_comment".to_owned(), 1);
            world.forge.state().fail_times.extend([fails]);
            for _ in 0..2 {
                let outcome = decide(&args(&world, "a rewrite")).expect("outcome");
                assert_eq!(outcome.code, 5, "{:?}", outcome.lines);
                let last = outcome.lines.last().expect("line");
                let pending = format!("pending {pr} decided-7.md Whether {pr} holds step s1's ");
                assert!(last.starts_with(&pending), "{last}");
                assert_eq!(bodies(&world, &pr), Vec::<String>::new());
            }
        }
    }

    /// #9784: the published decision, fetched, holds the words in their public
    /// form, and the same `decide` again keeps it; other words are refused and
    /// neither is repeated.
    #[test]
    fn decide_again_after_a_fetch_keeps_the_published_decision() {
        for kind in KINDS {
            let (world, pr) = world(kind);
            kept_and_short(&world);
            let token = format!("ghp_{}", "a".repeat(24));
            let why = format!("the check wants {token} kept");
            lines(decide(&args(&world, &why)));
            let path = dir(&world).join("decided-7.md");
            fs::remove_file(&path).expect("a new session's directory");
            lines(round_fetch(&fetch_args(&world)));
            let fetched = fs::read_to_string(&path).expect("fetched");
            assert!(!fetched.contains(&token), "{fetched}");
            assert_eq!(
                lines(decide(&args(&world, &why))),
                [
                    "kept decided-7.md".to_owned(),
                    "logged already".to_owned(),
                    format!("there {pr} decided-7.md"),
                    format!("commented {pr} there already"),
                    "decided 7 1".to_owned(),
                ]
            );
            assert_eq!(fs::read_to_string(&path).expect("kept"), fetched);
            assert_eq!(bodies(&world, &pr).len(), 2);
            let other = decide(&args(&world, "other words here")).expect_err("other words");
            assert_eq!(
                other,
                "decided-7.md decides finding 1 already, with other words"
            );
        }
    }

    /// #9190's outcome: a blocking finding the check after agreement raises
    /// gets one last fix with no check, and what the owner finds short of it
    /// is decided alone in that check's round, with no panel.
    #[test]
    fn decide_takes_the_check_after_agreement() {
        const WHY: &str = "the fix is short and no check is left";
        for kind in KINDS {
            let (world, pr) = world(kind);
            let step_dir = dir(&world);
            for (name, text) in [
                ("findings-1-codex.md", "## 1. blocking: a\n"),
                (
                    "findings-2.md",
                    "heads: a\n## 1. blocking: the job ci failed\n",
                ),
                ("after-3.md", "after: 2\n"),
                (
                    "findings-3.md",
                    "heads: cccccccccccccccccccccccccccccccccccccccc\nafter: 2\nsettled: 1\nlater: none\n## 2. blocking: z (new)\n",
                ),
            ] {
                fs::write(step_dir.join(name), text).expect(name);
            }
            history(&world, &pr, FIX, &[KEPT, FIX]);
            let decided = DecideArgs {
                dir: step_dir,
                round: 3,
                finding: 2,
                why: WHY.to_owned(),
                pr: None,
            };
            let fault = decide(&decided).expect_err("no last fix");
            assert!(
                fault.contains("answers-3.md does not answer finding 2"),
                "{fault}"
            );
            fs::write(
                dir(&world).join("answers-3.md"),
                format!("## 2. fixed in {FIX}\n"),
            )
            .expect("answers");
            assert_eq!(
                lines(decide(&decided)),
                [
                    "wrote decided-3.md".to_owned(),
                    format!("logged decided 3 2 {WHY}"),
                    format!("posted {pr} decided-3.md"),
                    format!("commented {pr}"),
                    "decided 3 2".to_owned(),
                ]
            );
            assert_eq!(
                bodies(&world, &pr).last().map(String::as_str),
                Some(
                    format!(
                        "Step s1: finding 2 of round 3 was decided by the step's owner alone, after the last fix after the check after agreement: {WHY}"
                    )
                    .as_str()
                )
            );
        }
    }

    /// #9766: the last fix must be the finding's own, of this PR, made since
    /// the panel kept the finding, and read by the check that holds it short.
    #[test]
    fn decide_refuses_a_fix_that_is_no_repair_of_the_finding() {
        for kind in KINDS {
            let (world, pr) = world(kind);
            kept_and_short(&world);
            let answers = |text: &str| {
                fs::write(dir(&world).join("answers-5.md"), text).expect("answers");
            };
            let refused = |want: &str| {
                let fault = decide(&args(&world, "x")).expect_err(want);
                assert!(fault.contains(want), "want `{want}` in `{fault}`");
                assert!(!dir(&world).join("decided-7.md").exists());
                assert_eq!(bodies(&world, &pr), Vec::<String>::new());
            };
            answers(&format!("## 2. fixed in {FIX}\n"));
            refused("answers-5.md does not answer finding 1 once, `fixed in <sha>`");
            answers(&format!("## 1. fixed in {KEPT}\n"));
            refused("already, where the finding was kept");
            answers(&format!("## 1. fixed in {FIX}\n"));
            history(&world, &pr, CHECKED, &[KEPT, CHECKED]);
            refused(&format!("is no commit of {pr}"));
            // The change of the head the finding was kept at, under a new id.
            {
                let mut state = world.forge.state();
                state.trees.insert(FIX.to_owned(), "kept".to_owned());
                let project = pr.split(['#', '!']).next().expect("project");
                let parents = state.parents[&format!("{project}@{KEPT}")].clone();
                state.parents.insert(format!("{project}@{FIX}"), parents);
                drop(state);
            }
            refused("already, where the finding was kept");
            let landed = "e".repeat(40);
            history(&world, &pr, CHECKED, &[KEPT, CHECKED]);
            history(&world, &pr, &landed, &[KEPT, FIX, &landed]);
            let project = pr.split(['#', '!']).next().expect("project");
            world
                .forge
                .state()
                .merge_bases
                .insert(format!("{project}:{FIX}:{CHECKED}"), KEPT.to_owned());
            refused("which its check read");
        }
    }

    /// #9766: a carried decision nothing verified neither skips the proof nor
    /// is posted, and a carried answer is no last fix.
    #[test]
    fn decide_takes_no_carried_copy() {
        for kind in KINDS {
            let (world, pr) = world(kind);
            kept_and_short(&world);
            write_carried(&dir(&world), &["answers-5.md".to_owned()]).expect("carried");
            let fault = decide(&args(&world, "x")).expect_err("carried answer");
            assert!(fault.contains("does not answer finding 1"), "{fault}");
            fs::write(dir(&world).join("decided-7.md"), "## 1. x\n").expect("decided");
            write_carried(&dir(&world), &["decided-7.md".to_owned()]).expect("carried");
            let fault = decide(&args(&world, "x")).expect_err("carried decision");
            assert!(fault.contains("decided-7.md is a carried copy"), "{fault}");
            assert_eq!(bodies(&world, &pr), Vec::<String>::new());
        }
    }

    #[test]
    fn decide_refuses_what_no_panel_kept_and_protocol_one() {
        for kind in KINDS {
            let (world, pr) = world(kind);
            kept_and_short(&world);
            fs::remove_file(dir(&world).join("triage-5.md")).expect("triage");
            let fault = decide(&args(&world, "x")).expect_err("no panel");
            assert!(fault.contains("kept by no panel round"), "{fault}");
            assert!(!dir(&world).join("decided-7.md").exists());
            assert_eq!(bodies(&world, &pr), Vec::<String>::new());
            world.run.write("protocol", "1\n").expect("protocol");
            let fault = decide(&args(&world, "x")).expect_err("protocol 1");
            assert!(fault.contains("decide is protocol 2's"), "{fault}");
        }
    }

    /// Acceptance 1: a panel's kept finding is answered `fixed`, never
    /// `later`, whatever severity the panel gave it.
    #[test]
    fn a_panels_kept_finding_is_never_answered_later() {
        let (world, _) = world(ForgeKind::GitHub);
        kept_and_short(&world);
        fs::write(
            dir(&world).join("findings-5.md"),
            "heads: c\n## 1. not blocking: a\nFix 1a: fix a\nsettled: agreed in round 1\n",
        )
        .expect("list");
        let args = |answer: &str, counts: [usize; 2]| {
            fs::write(dir(&world).join("answers-5.md"), answer).expect("answers");
            CheckWorkerArgs {
                prs: None,
                file: Some(dir(&world).join("answers-5.md")),
                kind: "answers".to_owned(),
                counts: None,
                dir: None,
                round: None,
                run: Some(world.run.dir.clone()),
                step: Some("s1".to_owned()),
                fixed: Some(counts[0]),
                disputed: Some(0),
                later: Some(counts[1]),
                findings: Some(dir(&world).join("findings-5.md")),
                decisions: None,
                blocking: None,
                not_blocking: None,
                only: None,
            }
        };
        assert_eq!(
            lines(check_worker(&args("## 1. fixed in abc1234\n", [1, 0]))),
            ["answers-5.md: 1 fixed, 0 disputed, 0 later"]
        );
        let refused = check_worker(&args("## 1. later\n", [0, 1])).expect("outcome");
        assert_eq!(refused.code, 1);
        assert_eq!(
            refused.lines,
            ["answer 1 is `later` on a panel's kept finding: its last fix is answered `fixed`"]
        );
    }

    /// Acceptance 1 for a fixer: `brief --role fixer` refuses a `later`
    /// decision on a panel round's list, and takes the same decisions on a
    /// round that is no panel's.
    #[test]
    fn a_fixer_brief_refuses_a_later_decision_on_a_panels_kept_finding() {
        const LIST: &str =
            "heads: c\n## 1. not blocking: a\nFix 1a: fix a\nsettled: agreed in round 1\n";
        let (world, _) = world(ForgeKind::GitHub);
        kept_and_short(&world);
        let step_dir = dir(&world);
        fs::write(
            step_dir.join("log.md"),
            "- 2026-01-02T00:00:00Z note: context fixer 150000 2: s1 own\n",
        )
        .expect("log");
        let template = world.scratch().join("fix.md");
        fs::write(&template, "Fix {{step}} round {{round}}.\n").expect("template");
        let brief = |round: u32| {
            fs::write(step_dir.join(format!("findings-{round}.md")), LIST).expect("list");
            fs::write(
                step_dir.join(format!("decisions-{round}.md")),
                "## 1. later: a rewrite the issue rules out\n",
            )
            .expect("decisions");
            brief_at(
                &BriefArgs {
                    run: world.run.dir.clone(),
                    step: "s1".to_owned(),
                    work: None,
                    role: "fixer".to_owned(),
                    template: template.clone(),
                    why: None,
                    number: Some(round),
                    context_file: None,
                    findings_file: None,
                    values: Vec::new(),
                    size: None,
                    reviewer: None,
                },
                Some("/tmp/x/larch/58.1.0"),
            )
        };
        let refused = brief(5).expect_err("panel round");
        assert!(
            refused.contains("decision 1 is `later` on a panel's kept finding"),
            "{refused}"
        );
        assert!(!step_dir.join("brief-fix-5.md").exists());
        let taken = lines(brief(8));
        assert_eq!(
            taken[0],
            format!("brief {}", step_dir.join("brief-fix-8.md").display())
        );
    }
}
