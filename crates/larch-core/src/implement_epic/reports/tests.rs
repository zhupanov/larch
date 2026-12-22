#[cfg(test)]
mod reports_tests {
    use super::super::*;

    fn targets(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn targets_and_kinds_are_one_token() {
        for good in ["a", "o/app", "g/sub/project", "lane-3"] {
            assert!(is_target(good), "{good}");
        }
        for bad in ["", "a b", "../x", "o/", "/o", "a\tb", ".x"] {
            assert!(!is_target(bad), "{bad}");
        }
        assert_eq!(file_part("g/sub/project"), "g%2Fsub%2Fproject");
        for good in ["fix", "release-note", "a1"] {
            assert!(is_kind(good), "{good}");
        }
        for bad in ["", "Fix", "1a", "a_b", "a b", "-a"] {
            assert!(!is_kind(bad), "{bad}");
        }
    }

    #[test]
    fn a_report_reads_its_target_and_optional_fields() {
        let report = Report::parse(
            "target: o/app\n\nDone.\nfix: maybe\nfix: yes\nfollow-up: o/app#4 flaky-test\nfollow-up: nope x\n\n",
        )
        .expect("report");
        assert_eq!(report.target, "o/app");
        assert_eq!(
            report.body,
            "Done.\nfix: maybe\nfix: yes\nfollow-up: o/app#4 flaky-test\nfollow-up: nope x"
        );
        let fields = report.fields();
        assert_eq!(fields.fix, Some(true));
        assert_eq!(
            fields.follow_ups,
            [FollowUp {
                issue: "o/app#4".to_owned(),
                kind: "flaky-test".to_owned()
            }]
        );
        assert_eq!(
            report_row(&report, Source::Gathered),
            ["o/app", "gathered", "yes", "o/app#4=flaky-test"]
        );
        let plain = Report::parse("target: lib\nAll green.").expect("plain");
        assert_eq!(plain.fields(), Fields::default());
        assert_eq!(
            report_row(&plain, Source::Relayed),
            ["lib", "relayed", "-", "-"]
        );
        for bad in ["", "Done.\n", "target:\n", "target: a b\n", "Target: a\n"] {
            assert!(Report::parse(bad).is_err(), "{bad:?}");
        }
        let none = Report::parse(&format!("target: lib\n{NO_REPORT}\n")).expect("none");
        assert!(none.is_no_report());
        assert!(!plain.is_no_report());
        assert_eq!(none.render(), format!("target: lib\n{NO_REPORT}\n"));
    }

    #[test]
    fn blocks_are_read_by_target_heading_and_compared_without_blank_lines() {
        let a = Report::parse("target: a\nFirst.\n## Summary\nok").expect("a");
        let b = Report::parse("target: b\nB.").expect("b");
        let book = append(&append("", &a), &b);
        assert_eq!(book, "## a\n\nFirst.\n## Summary\nok\n\n## b\n\nB.\n");
        let known = targets(&["a", "b"]);
        assert_eq!(blocks(&book, "a", &known), ["First.\n## Summary\nok"]);
        assert_eq!(blocks(&book, "b", &known), ["B."]);
        assert_eq!(blocks(&book, "c", &known), Vec::<String>::new());
        let again = append(&book, &Report::parse("target: a\nSecond.").expect("a2"));
        assert_eq!(
            blocks(&again, "a", &known),
            ["First.\n## Summary\nok", "Second."]
        );
        assert!(same("x\n\ny\n", "x\ny"));
        assert!(!same("x\ny", "y\nx"));
        // A book written by hand, with no blank line after it.
        assert_eq!(append("## a\nx", &b), "## a\nx\n\n## b\n\nB.\n");
    }

    #[test]
    fn ledgers_and_the_section_read_back_the_same() {
        let ledger = add_ledger_row(
            "",
            &REPORT_COLUMNS,
            &[
                "a".to_owned(),
                "gathered".to_owned(),
                "yes".to_owned(),
                "-".to_owned(),
            ],
        );
        assert_eq!(
            ledger,
            "target\treport\tfix\tfollow_ups\na\tgathered\tyes\t-\n"
        );
        assert_eq!(
            parse_ledger(&ledger, &REPORT_COLUMNS),
            Ok(vec![vec![
                "a".to_owned(),
                "gathered".to_owned(),
                "yes".to_owned(),
                "-".to_owned()
            ]])
        );
        let tables = SkillSteps {
            handbacks: vec![
                [
                    "k", "k skill", "yes", "2", "o/a#1", "none", "none", "none", "-", "none",
                ]
                .map(str::to_owned)
                .to_vec(),
            ],
            reports: vec![
                ["k", "a", "gathered", "yes", "-"]
                    .map(str::to_owned)
                    .to_vec(),
                ["k", "b", "none", "-", "-"].map(str::to_owned).to_vec(),
            ],
        };
        let section = tables.render();
        assert!(section.starts_with("### skill steps\n```handbacks.tsv\nstep\tagent\t"));
        let comment = format!("### run\n- 2026-12-14T10:00:00Z start: k skill\n{section}");
        assert_eq!(SkillSteps::parse(&comment), Ok(Some(tables)));
        assert_eq!(SkillSteps::parse("### run\n"), Ok(None));
        let (entries, bad) = crate::implement_epic::timeline::parse_timeline(&comment);
        assert_eq!(
            (entries.len(), bad.len()),
            (1, 0),
            "the timeline reader skips it"
        );
        // A table that lost its closing line is named, and hides no other.
        let cut = comment.replacen("```\n", "", 1);
        let section = section_tables(&cut).expect("a section");
        assert_eq!(section.unclosed, [HANDBACK_FENCE]);
        assert_eq!(section.tables.len(), 1);
        assert_eq!(section.tables[0].0, REPORT_FENCE);
        assert!(SkillSteps::parse(&cut).is_err());
        let cut = comment.trim_end().trim_end_matches('`');
        for text in [cut.to_owned(), format!("{cut}### s1\n```\n")] {
            let section = section_tables(&text).expect("a section");
            assert_eq!(section.unclosed, [REPORT_FENCE]);
            assert_eq!(section.tables.len(), 1);
        }
        assert_eq!(cell(" a\tb | c\n"), "a b / c");
        assert_eq!(cell(""), "-");
    }
}
