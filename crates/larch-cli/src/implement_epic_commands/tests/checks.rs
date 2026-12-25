//! Checks of fixes (#9188): `checks plan`, `substitute` and `merge` on a
//! step directory, the `checked` note written once, and `check-worker
//! --kind checked`; protocol 1 refuses both.
#[cfg(test)]
mod checks_tests {
    use super::super::World;
    use crate::implement_epic_commands::{
        CheckWorkerArgs, Outcome, Verb,
        checks::{self, ChecksArgs},
        steps,
    };
    use clap::Parser;
    use larch_core::implement_epic::{forge::ForgeKind, inputs::ended_call};
    use std::{fs, path::Path};

    const H: &str = "heads: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[derive(Parser)]
    struct ChecksCli {
        #[command(flatten)]
        args: ChecksArgs,
    }

    fn run(argv: &[&str]) -> Verb {
        let cli = ChecksCli::try_parse_from(std::iter::once("checks").chain(argv.iter().copied()))
            .expect("parses");
        checks::checks(&cli.args)
    }

    fn ok(argv: &[&str]) -> Vec<String> {
        let outcome = run(argv).expect("verb");
        assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
        outcome.lines
    }

    fn write(dir: &Path, name: &str, text: &str) {
        fs::write(dir.join(name), text).expect("write");
    }

    fn notes(dir: &Path) -> Vec<String> {
        fs::read_to_string(dir.join("log.md"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| Some(line.split_once(" note: ")?.1.to_owned()))
            .collect()
    }

    /// A run of `protocol` whose step `s1` was reviewed and fixed in round
    /// 1 (codex and cursor raised 1, cursor 2, opus 3; codex's review
    /// numbered up to 4) and checked in round 2 by all three.
    fn world(protocol: &str) -> World {
        let world = World::new(ForgeKind::GitHub, "a/app#1");
        if !protocol.is_empty() {
            world.run.write("protocol", protocol).expect("protocol");
        }
        let dir = world.run.step_dir("s1").expect("step");
        write(
            &dir,
            "triage-1.md",
            "reviewers: codex cursor opus\n## 1. accepted: a\nraised: codex-1, cursor-2\n## 2. accepted: b\nraised: cursor-1\n## 3. accepted: c\nraised: opus-1\n",
        );
        write(
            &dir,
            "findings-1.md",
            "## 1. blocking: a\n## 2. not blocking: b\n## 3. not blocking: c\n",
        );
        write(&dir, "findings-1-cursor.md", "heads: a\nresult: none\n");
        write(&dir, "findings-1-opus.md", "heads: a\nresult: none\n");
        write(
            &dir,
            "findings-1-codex.md",
            "heads: x\n## 1. blocking: a\n## 2. not blocking: x\n## 3. not blocking: y\n## 4. not blocking: z\n",
        );
        write(
            &dir,
            "answers-1.md",
            "## 1. fixed in abc1234\n## 2. later: a separate issue\n## 3. fixed in abc1234\n",
        );
        write(
            &dir,
            "findings-2-codex.md",
            &format!(
                "{H}\nsettled: 1\nlater: none\n## 5. not blocking: codex new (new)\nsrc/a.rs:1\n"
            ),
        );
        write(
            &dir,
            "findings-2-cursor.md",
            &format!(
                "{H}\nsettled: none\nlater: 2\n## 1. blocking: a still (open after round 1)\n## 5. blocking: cursor new (new)\n"
            ),
        );
        write(
            &dir,
            "findings-2-opus.md",
            &format!(
                "{H}\nsettled: none\nlater: none\n## 3. not blocking: c still (open after round 1)\n## 6. not blocking: opus new (new)\n"
            ),
        );
        world
    }

    const NOTE: &str = "checked 2: 1 fixed open; 2 later later; 3 fixed open; 5 new codex not-blocking; 6 new cursor blocking; 7 new opus not-blocking";

    /// Acceptance 2 and 6 through the verbs: the plan, the merge written
    /// then kept, and the `checked` note written once with each answer's
    /// word.
    #[test]
    fn a_round_is_planned_merged_and_recorded_once() {
        let world = world("2\n");
        let dir = world.run.step_dir("s1").expect("step");
        let at = dir.display().to_string();
        let reviewers = ["codex", "cursor", "opus"];
        let plan: Vec<&str> = ["plan", "--dir", &at, "--round", "1"]
            .into_iter()
            .chain(reviewers)
            .collect();
        assert_eq!(ok(&plan), ["codex 1", "cursor 1,2", "opus 3"]);
        let merge: Vec<&str> = ["merge", "--dir", &at, "--round", "1", "--into", "2"]
            .into_iter()
            .chain(reviewers)
            .collect();
        assert_eq!(
            ok(&merge),
            ["wrote findings-2.md", "blocking: 2   not blocking: 3"]
        );
        let merged = fs::read_to_string(dir.join("findings-2.md")).expect("merged");
        assert!(
            merged.starts_with(&format!(
                "{H}\nsettled: none\nlater: 2\n## 1. blocking: a still (open after round 1)\nraised by: cursor\n"
            )),
            "{merged}"
        );
        assert!(merged.ends_with("## 7. not blocking: opus new (new)\nraised by: opus\n"));
        assert_eq!(notes(&dir), [NOTE]);
        assert_eq!(
            ok(&merge),
            ["kept findings-2.md", "blocking: 2   not blocking: 3"]
        );
        assert_eq!(notes(&dir), [NOTE], "the note is written once");
        // The next round's plan reads the merged file's `raised by:`.
        let next: Vec<&str> = ["plan", "--dir", &at, "--round", "2"]
            .into_iter()
            .chain(reviewers)
            .collect();
        assert_eq!(ok(&next), ["codex 5", "cursor 1,6", "opus 3,7"]);
    }

    /// #9765: `merge` reads who answered the round's calls.
    #[test]
    fn a_merge_reads_the_rounds_calls() {
        let world = world("2\n");
        let dir = world.run.step_dir("s1").expect("step");
        let at = dir.display().to_string();
        let record = "step: s1\nround: 2\nrole: check\nsource: 1\npanel: codex,cursor,opus\nplan: codex 1;cursor 1,2;opus 3\npaths: -\nbefore: -\npr: a/app#2\topen\ta\tb\ta/app\tf\tmain\t-\t-\n";
        write(&dir, "inputs-2.md", record);
        let merge = [
            "merge", "--dir", &at, "--round", "1", "--into", "2", "codex", "cursor", "opus",
        ];
        let ended = |reviewer: &str| {
            let (name, text) =
                ended_call(record, (2, reviewer), (reviewer, 1), ("now", "now"), "ok");
            write(&dir, &name, &text);
        };
        ended("codex");
        ended("opus");
        let refused = run(&merge).expect_err("cursor's call is not recorded");
        assert!(
            refused.starts_with("findings-2-cursor.md is checked by cursor, and no "),
            "{refused}"
        );
        assert!(!dir.join("findings-2.md").exists());
        ended("cursor");
        assert_eq!(ok(&merge)[0], "wrote findings-2.md");
    }

    /// Acceptance 3's verb-level refusals: a round that is no whole number,
    /// and a merge under protocol 1.
    #[test]
    fn a_round_that_is_no_whole_number_is_refused() {
        let world = world("2\n");
        let at = world
            .run
            .step_dir("s1")
            .expect("step")
            .display()
            .to_string();
        for (round, into) in [("x", "2"), ("1", "0"), ("01", "2"), ("1", "2.5")] {
            let refused = run(&[
                "merge", "--dir", &at, "--round", round, "--into", into, "codex",
            ])
            .expect_err("refused");
            assert!(refused.contains("is no whole number"), "{refused}");
        }
        assert!(
            run(&["plan", "--dir", &at, "--round", "one", "codex"])
                .expect_err("refused")
                .contains("--round `one` is no whole number")
        );
        let v1 = self::world("");
        let at = v1.run.step_dir("s1").expect("step").display().to_string();
        assert_eq!(
            run(&[
                "merge", "--dir", &at, "--round", "1", "--into", "2", "codex", "cursor", "opus",
            ]),
            Err("checks merge is protocol 2's; this run is protocol 1".to_owned())
        );
        assert!(
            !v1.run
                .step_dir("s1")
                .expect("step")
                .join("findings-2.md")
                .exists()
        );
    }

    /// Acceptance 5 and 7: a substitute, and no reviewer left exiting 1
    /// naming who failed, the round's file never written.
    #[test]
    fn a_substitute_or_no_reviewer_left() {
        assert_eq!(
            ok(&["substitute", "codex", "codex", "cursor", "opus"]),
            ["cursor"]
        );
        assert_eq!(
            run(&["substitute", "codex,cursor,opus", "codex", "cursor", "opus"]),
            Ok(Outcome::with_code(
                vec!["no reviewer left: codex,cursor,opus failed".to_owned()],
                1
            ))
        );
        let world = world("2\n");
        let dir = world.run.step_dir("s1").expect("step");
        fs::remove_file(dir.join("findings-2-opus.md")).expect("opus failed");
        let at = dir.display().to_string();
        assert_eq!(
            run(&[
                "merge", "--dir", &at, "--round", "1", "--into", "2", "codex", "cursor", "opus",
            ]),
            Err("planned reviewer opus has no findings-2-opus.md".to_owned())
        );
        assert!(
            !dir.join("findings-2.md").exists(),
            "an unchecked round lands nothing"
        );
        assert_eq!(notes(&dir), Vec::<String>::new());
    }

    fn checked(
        dir: &Path,
        file: &str,
        blocking: u32,
        not_blocking: u32,
        only: Option<&str>,
    ) -> Verb {
        steps::check_worker(&CheckWorkerArgs {
            prs: None,
            file: Some(dir.join(file)),
            kind: "checked".to_owned(),
            counts: None,
            dir: None,
            round: None,
            run: None,
            step: None,
            fixed: None,
            disputed: None,
            later: None,
            findings: Some(dir.join("findings-1.md")),
            decisions: None,
            blocking: Some(blocking),
            not_blocking: Some(not_blocking),
            only: only.map(str::to_owned),
        })
    }

    /// `check-worker --kind checked`: a written check passes with its
    /// counts, before and after the merge; every fault on its own line,
    /// exit 1; protocol 1 refuses the kind and keeps its own forms.
    #[test]
    fn check_worker_checks_a_written_check() {
        let world = world("2\n");
        let dir = world.run.step_dir("s1").expect("step");
        assert_eq!(
            checked(&dir, "findings-2-cursor.md", 2, 0, Some("1,2")).expect("ok"),
            Outcome::ok(vec![
                "findings-2-cursor.md: 2 blocking, 0 not blocking".to_owned()
            ])
        );
        write(
            &dir,
            "findings-2-bad.md",
            &format!("{H}\nsettled: 1\nlater: none\n## 4. not blocking: dup (new)\n"),
        );
        let bad = checked(&dir, "findings-2-bad.md", 1, 1, Some("1")).expect("outcome");
        assert_eq!(bad.code, 1);
        assert_eq!(
            bad.lines,
            [
                "new finding 4 is at or below the staged highest, 4",
                "counts blocking: 1 not blocking: 1 differ from the headings, blocking: 0 not blocking: 1",
            ]
        );
        fs::remove_file(dir.join("findings-2-bad.md")).expect("remove");
        let at = dir.display().to_string();
        ok(&[
            "merge", "--dir", &at, "--round", "1", "--into", "2", "codex", "cursor", "opus",
        ]);
        assert_eq!(
            checked(&dir, "findings-2-opus.md", 0, 2, Some("3"))
                .expect("ok")
                .code,
            0,
            "the merged file is the round's own"
        );
        let v1 = self::world("");
        let dir = v1.run.step_dir("s1").expect("step");
        assert_eq!(
            checked(&dir, "findings-2-cursor.md", 2, 0, None),
            Err(
                "findings takes 2 counts; answers, compiled and checked take their own flags"
                    .to_owned()
            )
        );
        let v58 = steps::check_worker(&CheckWorkerArgs {
            prs: None,
            file: Some(dir.join("findings-1-codex.md")),
            kind: "findings".to_owned(),
            counts: Some("1,3".to_owned()),
            dir: None,
            round: None,
            run: None,
            step: None,
            fixed: None,
            disputed: None,
            later: None,
            findings: None,
            decisions: None,
            blocking: None,
            not_blocking: Some(3),
            only: None,
        });
        assert_eq!(
            v58,
            Err("--blocking, --not-blocking and --only are protocol 2's --kind checked".to_owned())
        );
    }
}
