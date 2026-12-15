//! `check-worker --kind answers` (#9182): protocol 2's grammar and checks
//! against the findings and the owner's decisions, and protocol 1's version-58
//! count check unchanged.
#[cfg(test)]
mod answers_check_tests {
    use super::super::{World, lines, names};
    use crate::implement_epic_commands::{CheckWorkerArgs, steps::check_worker};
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
            file: file(world, "answers-2.md", answers),
            kind: "answers".to_owned(),
            counts: None,
            run: Some(world.run.dir.clone()),
            step: Some("s1".to_owned()),
            fixed: Some(counts[0]),
            disputed: Some(counts[1]),
            later: Some(counts[2]),
            findings: Some(file(world, "findings-2.md", FINDINGS)),
            decisions: None,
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
        missing.file = world.run.dir.join("steps/s1/answers-9.md");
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

    // Acceptance 9: protocol 1 is version 58's count check, disputes allowed.
    #[test]
    fn protocol_one_is_version_58s_count_check() {
        for with_run in [false, true] {
            let world = world(1);
            let v58 = CheckWorkerArgs {
                file: file(
                    &world,
                    "answers-2.md",
                    "## 1. disputed\n## 2. fixed in abc1234\n",
                ),
                kind: "answers".to_owned(),
                counts: Some("1,1,0".to_owned()),
                run: with_run.then(|| world.run.dir.clone()),
                step: with_run.then(|| "s1".to_owned()),
                fixed: None,
                disputed: None,
                later: None,
                findings: None,
                decisions: None,
            };
            assert_eq!(lines(check_worker(&v58)), vec!["ok"]);
            let mut protocol_two_form = args(&world, "## 1. disputed\n", [0, 1, 0]);
            protocol_two_form.run = with_run.then(|| world.run.dir.clone());
            protocol_two_form.step = with_run.then(|| "s1".to_owned());
            assert!(check_worker(&protocol_two_form).is_err());
        }
    }
}
