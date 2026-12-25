//! `check-worker --kind answers` (#9182): protocol 2's grammar and checks
//! against the findings and the owner's decisions; `--kind findings` by its
//! counts.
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
            prs: None,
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
            prs: None,
            decisions: None,
            blocking: None,
            not_blocking: None,
            only: None,
        };
        assert_eq!(lines(check_worker(&empty)), vec!["ok"]);
    }

    fn counted(world: &World, kind: &str, text: &str, counts: &str) -> CheckWorkerArgs {
        CheckWorkerArgs {
            file: Some(file(world, &format!("{kind}-1.md"), text)),
            kind: kind.to_owned(),
            counts: Some(counts.to_owned()),
            dir: None,
            round: None,
            run: Some(world.run.dir.clone()),
            step: Some("s1".to_owned()),
            fixed: None,
            disputed: None,
            later: None,
            findings: None,
            prs: None,
            decisions: None,
            blocking: None,
            not_blocking: None,
            only: None,
        }
    }

    // #9363 acceptance 1 to 4: only `## <n>. ` lines are a findings file's
    // headings; any other `## ` line is text.
    #[test]
    fn findings_read_an_unnumbered_heading_as_text() {
        let world = world(2);
        let check =
            |text: &str, counts: &str| check_worker(&counted(&world, "findings", text, counts));
        let findings = "## 1. blocking: a\nwhy a\n## 2. not blocking: b\nwhy b\n";
        // 1: a `## Summary` section passes, before the findings or after.
        for text in [
            format!("## Summary\nOne of each.\n{findings}"),
            format!("{findings}## Summary\nOne of each.\n"),
        ] {
            assert_eq!(lines(check(&text, "1,1")), vec!["ok"], "{text}");
        }
        // 3: `## 3 blocking: x` is text, so a hand-back counting it fails on
        // the count.
        let unnumbered = "## 3 blocking: x\n";
        let refused = check(unnumbered, "1,0").expect_err("counted text");
        assert_eq!(refused, "blocking: the hand-back says 1, the file has 0");
        assert_eq!(lines(check(unnumbered, "0,0")), vec!["ok"]);
        // 4: an unknown kind and a repeated number are still refused.
        let unknown =
            check("## 1. blocking: a\n## 2. maybe: x\n", "1,1").expect_err("unknown kind");
        assert_eq!(unknown, "heading `## 2. maybe: x` has an unknown kind");
        let twice =
            check("## 1. blocking: a\n## 1. not blocking: b\n", "1,1").expect_err("a number twice");
        assert_eq!(twice, "finding 1 appears twice");
    }

    // #9363 acceptance 5: protocol 2's answers grammar already read a
    // `## Notes` line as text, and still does.
    #[test]
    fn protocol_two_answers_still_read_an_unnumbered_heading_as_text() {
        let world = world(2);
        let notes = "## Notes\n## 1. fixed in abc1234\n## 2. later\n## 3. fixed in def5678\n";
        assert_eq!(
            lines(check_worker(&args(&world, notes, [2, 0, 1]))),
            vec!["answers-2.md: 2 fixed, 0 disputed, 1 later"]
        );
        let unnumbered = "## 1. fixed in abc1234\n## 2. later\n## 3 fixed in def5678\n";
        let refused = check_worker(&args(&world, unnumbered, [2, 0, 1])).expect("outcome");
        assert_eq!(refused.code, 1);
        assert_eq!(
            refused.lines,
            vec![
                "fixed: --fixed says 2, the file has 1",
                "finding 3 has no answer"
            ]
        );
    }
}
