#[cfg(test)]
mod continuation_tests {
    use super::super::*;

    const GOOD: &str =
        "#### Where the run stands\nx\n#### First\nnone.\n#### Instructions\nnone.\n";

    fn fault(text: &str) -> String {
        check_form(text).expect_err(text)
    }

    #[test]
    fn the_form_names_each_fault() {
        assert_eq!(check_form(GOOD), Ok(()));
        assert!(
            fault("#### Where the run stands\nx\n#### Instructions\nnone.\n")
                .contains("`#### First` is missing")
        );
        assert!(
            fault("#### First\nx\n#### Where the run stands\nx\n#### Instructions\nnone.\n")
                .contains("order")
        );
        assert!(
            fault("#### Where the run stands\nx\n#### First\n\n#### Instructions\nnone.\n")
                .contains("`#### First` has no text under it")
        );
        assert!(fault(&format!("{GOOD}#### Instructions\nmore\n")).contains("more than once"));
        assert!(
            fault(&format!("\nlead\n{GOOD}")).contains("line 2 is text before the first heading")
        );
        assert!(
            fault(&format!("{GOOD}### Status\n"))
                .contains("`### Status` is a level 1 to 3 heading")
        );
        assert!(fault(&format!("{GOOD}<!-- implement-epic:state:begin -->\n")).contains("marker"));
        assert!(fault(&format!("{GOOD}<!-- larch:x -->\n")).contains("marker"));
        let long = format!("{GOOD}{}", "line\n".repeat(55));
        assert!(fault(&long).contains("61 lines, more than 60"));
        assert_eq!(
            check_form(&format!("{GOOD}{}", "line\n".repeat(54))),
            Ok(())
        );
        assert_eq!(check_form(&format!("\n{GOOD}#hashtag\n")), Ok(()));
    }

    fn paths(text: &str) -> Result<Vec<Named>, String> {
        let roots = ["/root".to_owned(), "/private/root".to_owned()];
        let steps = ["s3".to_owned(), "s4".to_owned()];
        check_paths(text, &roots, &steps)
    }

    #[test]
    fn step_files_are_named_by_their_whole_path() {
        let named = paths(
            "See /root/r1/steps/s3/fix.patch, then `/root/r 1/steps/s3/a b.patch`.\n\
             Carry /private/root/r2/steps/s4 and /root/r1/steps/s3/fix.patch!\n",
        )
        .expect("good paths");
        let flat: Vec<(&str, &str, &str)> = named
            .iter()
            .map(|n| (n.run_dir.as_str(), n.step.as_str(), n.path.as_str()))
            .collect();
        assert_eq!(
            flat,
            [
                ("r1", "s3", "fix.patch"),
                ("r 1", "s3", "a b.patch"),
                ("r2", "s4", ""),
            ]
        );
        for (bad, why) in [
            (
                "steps/s3/fix.patch",
                "`steps/s3/fix.patch` on line 2: it is not under",
            ),
            ("../x.bundle", "`../x.bundle` on line 2: it is not under"),
            ("/root/r1/steps/s3/../s4/a", "a path segment is `..`"),
            (
                "/root/r1/steps/s9/a",
                "`s9` is not a step of the state table",
            ),
            ("/root/r1/steps/s3/..", "a path segment is `.` or `..`"),
            ("/root/r1/steps/s3/...", "a path segment is `.` or `..`"),
            (
                "/root/r1/notes/x.patch",
                "it is not `<run root>/<run dir>/steps/<step>",
            ),
            ("/root/r1/steps/s3/a.patch", ""),
        ] {
            let result = paths(&format!("one\n{bad}\n"));
            if why.is_empty() {
                assert!(result.is_ok(), "{bad}");
            } else {
                let error = result.expect_err(bad);
                assert!(
                    error.contains(why) && error.contains("line 2"),
                    "{bad}: {error}"
                );
            }
        }
        assert_eq!(paths("an epic.patch-free line, a patch."), Ok(Vec::new()));
    }

    /// A work outside steps (#9184) is named like a step, by its key, which
    /// a new run takes by its form: it has no directory of the work yet.
    #[test]
    fn a_work_is_named_by_its_key() {
        let roots = ["/root".to_owned()];
        let steps = ["s3".to_owned()];
        let named = check_paths("Carry /root/r1/steps/@q6/review-left.md.\n", &roots, &steps)
            .expect("a work's file");
        assert_eq!(named[0].step, "@q6");
        assert_eq!(named[0].path, "review-left.md");
        for bad in [
            "/root/r1/steps/@q07/a",
            "/root/r1/steps/@s3/a",
            "/root/r1/steps/s4/a",
        ] {
            assert!(check_paths(bad, &roots, &steps).is_err(), "{bad}");
        }
    }

    #[test]
    fn some_files_are_never_carried() {
        for name in [
            ".tmp",
            "landing.lock",
            "deadline",
            "stopped",
            "carried",
            "CARRIED",
            "Cli-Usage.tsv",
            "cli-usage.tsv",
            "lift-123",
            "binding",
            "grant.tsv",
            "pid",
            "owner.pid",
            "priced-rows",
            "unrecorded-calls",
            "calling",
        ] {
            assert!(never_carried(name), "{name}");
        }
        for name in ["handback.md", "fix.patch", "log.md", "recorded.tsv"] {
            assert!(!never_carried(name), "{name}");
        }
    }

    #[test]
    fn the_replay_record_is_trimmed_to_the_epic_copy() {
        let line = |when: &str| format!("abc/3\t/x/handback.md\tagreed\t{when}\n");
        let text = format!(
            "{}{}",
            line("2026-12-15T09:00:00.000000000Z"),
            line("2026-12-15T10:00:00.000000000Z")
        );
        let before: jiff::Timestamp = "2026-12-15T09:30:00Z".parse().expect("time");
        assert_eq!(
            trim_recorded(&text, before),
            Some(line("2026-12-15T09:00:00.000000000Z"))
        );
        let early: jiff::Timestamp = "2026-12-15T08:00:00Z".parse().expect("time");
        assert_eq!(trim_recorded(&text, early), None);
    }
}
