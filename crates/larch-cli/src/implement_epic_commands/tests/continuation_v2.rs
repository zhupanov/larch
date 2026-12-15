//! The continuation check by protocol (#9168): protocol 2's form and step
//! paths under the run root; protocol 1 accepts what version 58 accepted.
#[cfg(test)]
mod continuation_v2_tests {
    use crate::implement_epic_commands::{FileArgs, Run, steps};
    use larch_core::implement_epic::table::{StateTable, Step, StepKind, StepState};
    use std::fs;

    const OLD: &str =
        "#### Where the run stands\n\nSee steps/s3/fix.patch.\n#### First\n#### Instructions\n";

    fn run(protocol: u8) -> (tempfile::TempDir, Run) {
        let temp = tempfile::tempdir().expect("tmp");
        let dir = temp.path().join("r2");
        fs::create_dir(&dir).expect("run");
        let run = Run { dir };
        run.write("epic", "acme/tools#9\n").expect("epic");
        run.write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        let mut table =
            StateTable::new(vec![Step::new("s3", StepKind::Issue, Some("acme/tools#3"))]);
        table.protocol = protocol;
        run.save_table(&table).expect("table");
        (temp, run)
    }

    fn check(run: &Run, text: &str) -> Result<(), String> {
        let file = run.dir.join("in.md");
        fs::write(&file, text).expect("file");
        steps::continuation(&FileArgs {
            run: run.dir.clone(),
            file,
        })
        .map(|_| ())
    }

    #[test]
    fn protocol_one_keeps_version_58s_check() {
        let (_temp, run) = run(1);
        assert_eq!(check(&run, OLD), Ok(()));
        assert_eq!(run.read("continue.md"), OLD);
    }

    #[test]
    fn protocol_two_checks_form_and_paths() {
        let (_temp, run) = run(2);
        let refused = check(&run, OLD).expect_err("old form");
        assert!(refused.contains("has no text under it"), "{refused}");
        let root = fs::canonicalize(run.dir.parent().expect("root"))
            .expect("real root")
            .display()
            .to_string();
        let good = format!(
            "#### Where the run stands\nCarry {root}/r1/steps/s3/fix.patch.\n#### First\nx\n#### Instructions\nnone.\n"
        );
        assert_eq!(check(&run, &good), Ok(()));
        let bare = good.replace(&format!("{root}/r1/"), "");
        let refused = check(&run, &bare).expect_err("bare path");
        assert!(
            refused.contains("`steps/s3/fix.patch.` on line 2"),
            "{refused}"
        );
        let unknown = good.replace("steps/s3/", "steps/s9/");
        assert!(
            check(&run, &unknown)
                .expect_err("s9")
                .contains("`s9` is not a step")
        );
    }

    #[test]
    fn protocol_two_holds_a_continuation_to_its_run() {
        let (_temp, run) = run(2);
        let mut table = StateTable::new(
            ["s2", "s5", "s6"]
                .iter()
                .map(|name| Step::new(name, StepKind::Issue, Some("acme/tools#3")))
                .collect(),
        );
        table.protocol = 2;
        table.steps[0].state = StepState::Doing;
        table.steps[1].state = StepState::Review;
        run.save_table(&table).expect("table");
        run.write("running", "s2\n").expect("running");
        for step in ["s5", "s6"] {
            fs::create_dir_all(run.dir.join("steps").join(step)).expect("dir");
        }
        fs::write(run.dir.join("steps/s6/recorded.tsv"), "x\n").expect("recorded");
        let text = "#### Where the run stands\nx\n#### First\nx\n#### Instructions\nnone.\n";
        let refused = check(&run, text).expect_err("held");
        assert!(refused.contains("s2 is still running"), "{refused}");
        assert!(refused.contains("s5 is under way"), "{refused}");
        assert!(refused.contains("s6's hand-back was recorded"), "{refused}");
        // Written outside the run, the file is not held to it.
        let outside = run.dir.parent().expect("root").join("elsewhere.md");
        fs::write(&outside, text).expect("outside");
        assert!(
            steps::continuation(&FileArgs {
                run: run.dir,
                file: outside,
            })
            .is_ok()
        );
    }
}
