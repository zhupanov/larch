//! `check-worker --kind answers` (#9182): protocol 2's grammar and checks
//! against the findings and the owner's decisions, and protocol 1's version-58
//! count check, whose `findings` also need a review's `heads:` and `read:`
//! lines (#9302).
#[cfg(test)]
mod answers_check_tests {
    use super::super::{
        World, lines, names,
        v58_fixtures::v58_fixture_tests::{fixture_dir, load, start_run_v58},
    };
    use crate::implement_epic_commands::{
        CheckWorkerArgs, Run, checkpoint::start_run, steps::check_worker,
    };
    use larch_core::implement_epic::forge::ForgeKind;
    use std::path::PathBuf;

    const FINDINGS: &str = "## 1. blocking: a\nsettled: blocking\n## 2. not blocking: b\nsettled: not blocking\n## 3. blocking: c\nsettled: blocking\n";

    fn world(protocol: u8) -> World {
        let world = World::new(ForgeKind::GitHub, names(ForgeKind::GitHub).epic);
        world
            .run
            .write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        world
    }

    fn file(world: &World, name: &str, text: &str) -> PathBuf {
        let path = world.run.step_dir("s1").expect("step").join(name);
        std::fs::write(&path, text).expect("file");
        path
    }

    fn args(world: &World, answers: &str, counts: [usize; 3]) -> CheckWorkerArgs {
        CheckWorkerArgs {
            file: Some(file(world, "answers-2.md", answers)),
            kind: "answers".to_owned(),
            counts: None,
            dir: None,
            round: None,
            run: Some(world.run.dir.clone()),
            step: Some("s1".to_owned()),
            fixed: Some(counts[0]),
            disputed: Some(counts[1]),
            later: Some(counts[2]),
            findings: Some(file(world, "findings-2.md", FINDINGS)),
            decisions: None,
            blocking: None,
            not_blocking: None,
            only: None,
        }
    }

    // Acceptance 1 and 2.
    #[test]
    fn protocol_two_checks_answers_against_their_findings() {
        let world = world(2);
        let passed = "## 1. fixed in abc1234\n## 2. later\n## 3. fixed in def5678\n";
        assert_eq!(
            lines(check_worker(&args(&world, passed, [2, 0, 1]))),
            vec!["answers-2.md: 2 fixed, 0 disputed, 1 later"]
        );
        let refused = check_worker(&args(
            &world,
            "## 1. later\n## 2. disputed\n## 3. fixed in def5678\n",
            [1, 1, 1],
        ))
        .expect("outcome");
        assert_eq!(refused.code, 1);
        assert_eq!(refused.lines.len(), 2, "{:?}", refused.lines);
        assert!(refused.lines[0].starts_with("answer 1 is `later` on a blocking finding"));
        assert!(refused.lines[1].starts_with("answer 2 is `disputed` on a settled finding"));
        let mut missing = args(&world, "", [0, 0, 0]);
        missing.file = Some(world.run.dir.join("steps/s1/answers-9.md"));
        assert_eq!(check_worker(&missing).expect("outcome").code, 1);
    }

    // Acceptance 6: a fixer's answers that swap the owner's decisions.
    #[test]
    fn protocol_two_holds_a_fixer_to_the_decisions() {
        let world = world(2);
        let findings = "## 1. blocking: a\nsettled: blocking\n## 2. not blocking: b\nsettled: not blocking\n## 3. not blocking: c (new)\n";
        let decisions = "## 2. later: a separate issue\n## 3. disputed: not a bug\n";
        let mut swapped = args(
            &world,
            "## 1. fixed in abc1234\n## 2. disputed\n## 3. later\n",
            [1, 1, 1],
        );
        swapped.findings = Some(file(&world, "findings-2-fixer.md", findings));
        swapped.decisions = Some(file(&world, "decisions-2.md", decisions));
        assert_eq!(check_worker(&swapped).expect("outcome").code, 1);
        let mut matching = args(
            &world,
            "## 1. fixed in abc1234\n## 2. later\n## 3. disputed\n",
            [1, 1, 1],
        );
        matching.findings = swapped.findings.clone();
        matching.decisions = swapped.decisions;
        assert_eq!(
            lines(check_worker(&matching)),
            vec!["answers-2.md: 1 fixed, 1 disputed, 1 later"]
        );
    }

    // Acceptance 9: a run started from the v58 fixture is protocol 1, and its
    // check is version 58's count check, disputes allowed.
    fn protocol_one_is_version_58s_count_check(kind: ForgeKind) {
        let n = names(kind);
        let world = load(kind, &fixture_dir(kind, "live"));
        let started = lines(start_run(&start_run_v58(
            &world.scratch().join("s2"),
            n.epic,
            2,
            &[],
        )));
        let run = Run {
            dir: PathBuf::from(started[0].strip_prefix("run ").expect("run line")),
        };
        assert_eq!(run.protocol(), Ok(1));
        let step = run.table().expect("table").steps[0].name.clone();
        let step_dir = run.step_dir(&step).expect("step dir");
        let write = |name: &str, text: &str| {
            let path = step_dir.join(name);
            std::fs::write(&path, text).expect("file");
            path
        };
        for with_run in [false, true] {
            let v58 = CheckWorkerArgs {
                file: Some(write(
                    "answers-2.md",
                    "## 1. disputed\n## 2. fixed in abc1234\n",
                )),
                kind: "answers".to_owned(),
                counts: Some("1,1,0".to_owned()),
                dir: None,
                round: None,
                run: with_run.then(|| run.dir.clone()),
                step: with_run.then(|| step.clone()),
                fixed: None,
                disputed: None,
                later: None,
                findings: None,
                decisions: None,
                blocking: None,
                not_blocking: None,
                only: None,
            };
            assert_eq!(lines(check_worker(&v58)), vec!["ok"]);
            let protocol_two_form = CheckWorkerArgs {
                file: Some(write("answers-2.md", "## 1. disputed\n")),
                kind: "answers".to_owned(),
                counts: None,
                dir: None,
                round: None,
                run: with_run.then(|| run.dir.clone()),
                step: with_run.then(|| step.clone()),
                fixed: Some(0),
                disputed: Some(1),
                later: Some(0),
                findings: Some(write("findings-2.md", FINDINGS)),
                decisions: None,
                blocking: None,
                not_blocking: None,
                only: None,
            };
            assert!(check_worker(&protocol_two_form).is_err());
            // #9302: an empty findings file is no review; one with its
            // `heads:` and `read:` lines and no finding is.
            let findings = |text: &str| CheckWorkerArgs {
                file: Some(write("findings-1.md", text)),
                kind: "findings".to_owned(),
                counts: Some("0,0".to_owned()),
                dir: None,
                round: None,
                run: with_run.then(|| run.dir.clone()),
                step: with_run.then(|| step.clone()),
                fixed: None,
                disputed: None,
                later: None,
                findings: None,
                decisions: None,
                blocking: None,
                not_blocking: None,
                only: None,
            };
            let empty = check_worker(&findings("")).expect_err("an empty file is refused");
            assert!(empty.contains("no `heads:` line"), "{empty}");
            assert!(check_worker(&findings("heads: abc1234\nread:\n")).is_err());
            assert_eq!(
                lines(check_worker(&findings(
                    "heads: abc1234\nread: src/a.rs docs/b.md\n"
                ))),
                vec!["ok"]
            );
        }
    }

    // #9302 leaves protocol 2's findings check as it was: counts only.
    #[test]
    fn protocol_two_findings_keep_their_count_check() {
        let world = world(2);
        let empty = CheckWorkerArgs {
            file: Some(file(&world, "findings-1.md", "")),
            kind: "findings".to_owned(),
            counts: Some("0,0".to_owned()),
            dir: None,
            round: None,
            run: Some(world.run.dir.clone()),
            step: Some("s1".to_owned()),
            fixed: None,
            disputed: None,
            later: None,
            findings: None,
            decisions: None,
            blocking: None,
            not_blocking: None,
            only: None,
        };
        assert_eq!(lines(check_worker(&empty)), vec!["ok"]);
    }

    #[test]
    fn protocol_one_is_version_58s_count_check_on_github() {
        protocol_one_is_version_58s_count_check(ForgeKind::GitHub);
    }

    #[test]
    fn protocol_one_is_version_58s_count_check_on_gitlab() {
        protocol_one_is_version_58s_count_check(ForgeKind::GitLab);
    }
}
