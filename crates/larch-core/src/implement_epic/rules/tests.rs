#[cfg(test)]
mod rules_tests {
    use super::super::*;

    const PLAN: &str = "<!-- implement-epic:plan:begin -->\n| Step | Status |\n|---|---|\n<!-- implement-epic:plan:end -->\n";
    const STATE: &str = "<!-- implement-epic:state:begin -->\n```state.tsv\nstep\n```\n<!-- implement-epic:state:end -->\n";
    const PROPOSAL: &str =
        "<!-- larch:epic-proposal:start -->\n{\"leaves\":[1]}\n<!-- larch:epic-proposal:end -->\n";

    fn rule(text: &str) -> Vec<String> {
        entry("2026-01-02", "step s4", "q3", text).expect("entry")
    }

    /// The section a first rule makes, without its trailing line end.
    fn section(entry: &[String]) -> String {
        format!("{HEADING}\n\n{INTRO}\n\n{}", entry.join("\n"))
    }

    #[test]
    fn the_entry_quotes_each_line_and_names_its_date_scope_and_question() {
        assert_eq!(
            rule("merge acme/widgets#12 by hand\n"),
            vec![
                "(2026-01-02, step s4, answering q3):",
                "",
                "> merge acme/widgets#12 by hand",
            ]
        );
        assert_eq!(
            entry("2026-01-02", "step s4", "-", "\n\nfirst\n\n  second\r\n\n").expect("entry"),
            vec!["(2026-01-02, step s4):", "", "> first", ">", ">   second"]
        );
    }

    #[test]
    fn refusals_name_the_argument() {
        for (date, scope, question, text) in [
            ("2026-13-01", "step s4", "q3", "rule"),
            ("2026-00-10", "step s4", "q3", "rule"),
            ("2026-01-32", "step s4", "q3", "rule"),
            ("26-01-01", "step s4", "q3", "rule"),
            ("2026-01-02", "step | s4", "q3", "rule"),
            ("2026-01-02", "step\ts4", "q3", "rule"),
            ("2026-01-02", "step\ns4", "q3", "rule"),
            ("2026-01-02", " ", "q3", "rule"),
            ("2026-01-02", "step s4", "q 3", "rule"),
            ("2026-01-02", "step s4", "", "rule"),
            ("2026-01-02", "step s4", "q3", " \n\n \n"),
            ("2026-01-02", "step s4", "q3", ""),
        ] {
            assert!(
                entry(date, scope, question, text).is_err(),
                "{date} {scope} {question} {text:?}"
            );
        }
        assert!(check_date("2026-12-31").is_ok());
        assert!(check_question("q_3-a").is_ok());
    }

    #[test]
    fn a_description_with_no_section_and_no_block_gets_it_at_its_end() {
        let entry = rule("merge acme/widgets#12 by hand");
        let body = "Goal.\n";
        let written = insert_entry(body, &entry).expect("insert");
        assert_eq!(written, format!("Goal.\n\n{}\n", section(&entry)));
        assert!(holds(&written, &entry).expect("holds"));
        assert!(!holds(body, &entry).expect("holds"));
        assert_eq!(
            insert_entry("", &entry).expect("insert"),
            format!("{}\n", section(&entry))
        );
    }

    #[test]
    fn the_new_section_goes_between_the_plan_and_the_state_blocks() {
        let entry = rule("land first");
        let body = format!(
            "Goal.\n\n{PLAN}{STATE}<!-- implement-epic:continuation:begin -->\nx\n<!-- implement-epic:continuation:end -->\n"
        );
        let written = insert_entry(&body, &entry).expect("insert");
        assert_eq!(
            written,
            body.replace(STATE, &format!("\n{}\n\n{STATE}", section(&entry)))
        );
    }

    #[test]
    fn a_second_rule_goes_at_the_end_of_the_section_before_the_next_heading() {
        let first = rule("land first");
        let second = entry("2026-01-03", "the run", "-", "one\ntwo").expect("entry");
        let body = format!("{}\n\n## Exit\n\n- done\n", section(&first));
        let written = insert_entry(&body, &second).expect("insert");
        assert_eq!(
            written,
            format!(
                "{}\n\n{}\n\n## Exit\n\n- done\n",
                section(&first),
                second.join("\n")
            )
        );
        assert!(holds(&written, &first).expect("first"));
        assert!(holds(&written, &second).expect("second"));
        // Right before a block mark, a blank line keeps the quote off the mark.
        let body = format!("{}\n{STATE}", section(&first));
        let written = insert_entry(&body, &second).expect("insert");
        assert_eq!(
            written,
            format!("{}\n\n{}\n\n{STATE}", section(&first), second.join("\n"))
        );
    }

    #[test]
    fn a_setext_heading_ends_the_section() {
        let first = rule("land first");
        let second = rule("then merge");
        // A list item that can't interrupt a paragraph, or one indented
        // four columns or more, carries it on.
        for heading in [
            "Notes\n---",
            "Notes\nmore notes\n===  ",
            "Para\n2. item\n---",
            "Para\n* \n---",
            "Para\n    - item\n---",
            "Para\n    1. item\n---",
        ] {
            let body = format!("{}\n\n{heading}\n\n- done\n", section(&first));
            let written = insert_entry(&body, &second).expect("insert");
            assert_eq!(
                written,
                format!(
                    "{}\n\n{}\n\n{heading}\n\n- done\n",
                    section(&first),
                    second.join("\n")
                )
            );
            let after = format!(
                "{}\n\n{heading}\n\n{}\n",
                section(&first),
                second.join("\n")
            );
            assert!(!holds(&after, &second).expect("after"));
        }
        // A rule break after a blank line, a quote, a list item, indented
        // code, or a paragraph a list item interrupts is no underline.
        for rest in [
            "\n---\n\nNotes\n",
            "---\nNotes\n",
            "\n- keep short\n---\n",
            "\n    code\n---\n",
            "\nPara\n- item\n---\n",
            "\nPara\n1. item\n---\n",
        ] {
            let body = format!("{}\n{rest}", section(&first));
            let written = insert_entry(&body, &second).expect("insert");
            assert!(
                written.ends_with(&format!("{}\n", second.join("\n"))),
                "{written}"
            );
            assert!(holds(&written, &second).expect("held"), "{written}");
        }
        assert!(is_underline("---") && is_underline("   =\t") && !is_underline("    ---"));
        assert!(!is_underline("-=-") && !is_underline("- -") && !is_underline(""));
        assert!(is_list_item("- a") && is_list_item("12)\tb") && is_list_item("  * c"));
        assert!(!is_list_item("-a") && !is_list_item("1234567890. d") && !is_list_item(". e"));
        assert!(interrupts_paragraph("* a") && interrupts_paragraph("01) b"));
        assert!(!interrupts_paragraph("2. c") && !interrupts_paragraph("- \t"));
        assert!(!interrupts_paragraph("    - d") && !interrupts_paragraph("\t1. e"));
    }

    #[test]
    fn a_shorter_rule_that_begins_a_longer_one_is_no_match() {
        let short = rule("merge first");
        let long = rule("merge first\nthen land");
        let body = format!("{}\n", section(&short));
        assert!(holds(&body, &short).expect("short"));
        assert!(!holds(&body, &long).expect("long"));
        let written = insert_entry(&body, &long).expect("insert");
        assert!(holds(&written, &long).expect("long"));
        let longer_first = format!("{}\n", section(&long));
        assert!(!holds(&longer_first, &short).expect("short"));
    }

    #[test]
    fn a_copy_outside_the_section_or_fenced_is_none() {
        let entry = rule("merge first");
        let fenced = format!(
            "Example:\n\n````markdown\n{}\n````\n\n{STATE}",
            section(&entry)
        );
        assert!(!holds(&fenced, &entry).expect("fenced"));
        let written = insert_entry(&fenced, &entry).expect("insert");
        assert_eq!(
            written,
            fenced.replace(STATE, &format!("{}\n\n{STATE}", section(&entry)))
        );
        assert!(holds(&written, &entry).expect("real"));
        let elsewhere = format!(
            "{}\n\n# Other\n\n{}\n",
            section(&rule("x")),
            entry.join("\n")
        );
        assert!(!holds(&elsewhere, &entry).expect("elsewhere"));
    }

    #[test]
    fn a_description_ending_inside_an_open_fence_gets_the_section_before_it() {
        let entry = rule("merge first");
        let body = format!("Goal.\n\n```text\nan example\n{HEADING}\n");
        let written = insert_entry(&body, &entry).expect("insert");
        assert_eq!(
            written,
            format!(
                "Goal.\n\n{}\n\n```text\nan example\n{HEADING}\n",
                section(&entry)
            )
        );
        assert!(holds(&written, &entry).expect("holds"));
    }

    #[test]
    fn a_last_line_with_no_line_end_is_kept_without_one() {
        let entry = rule("merge first");
        let written = insert_entry("Goal.", &entry).expect("insert");
        assert_eq!(written, format!("Goal.\n\n{}", section(&entry)));
        let again = rule("then land");
        let twice = insert_entry(&written, &again).expect("insert");
        assert_eq!(
            twice,
            format!("Goal.\n\n{}\n\n{}", section(&entry), again.join("\n"))
        );
        let state = STATE.trim_end();
        let body = format!("Goal.\n\n{state}");
        let written = insert_entry(&body, &entry).expect("insert");
        assert_eq!(written, format!("Goal.\n\n{}\n\n{state}", section(&entry)));
    }

    #[test]
    fn crlf_lines_and_the_proposal_block_come_through_byte_for_byte() {
        let entry = rule("merge first");
        let body = format!("Goal.\r\n\r\n{PLAN}{STATE}\n{PROPOSAL}");
        let written = insert_entry(&body, &entry).expect("insert");
        assert!(written.starts_with(&format!("Goal.\r\n\r\n{PLAN}\n{}", section(&entry))));
        assert!(written.ends_with(&format!("{STATE}\n{PROPOSAL}")));
        assert_eq!(
            crate::epic_proposal_block(&written),
            crate::epic_proposal_block(&body)
        );
        let crlf_section = format!("{}\r\n", section(&entry).replace('\n', "\r\n"));
        assert!(holds(&crlf_section, &entry).expect("crlf"));
    }

    #[test]
    fn the_proposal_block_first_takes_the_section_before_it() {
        let entry = rule("merge first");
        let body = format!("Goal.\n\n{PROPOSAL}");
        let written = insert_entry(&body, &entry).expect("insert");
        assert_eq!(
            written,
            format!("Goal.\n\n{}\n\n{PROPOSAL}", section(&entry))
        );
    }

    #[test]
    fn a_malformed_description_is_refused() {
        let body = "<!-- implement-epic:state:begin -->\nstate\n";
        assert!(insert_entry(body, &rule("x")).is_err());
        assert!(holds(body, &rule("x")).is_err());
    }

    #[test]
    fn a_heading_inside_a_block_or_a_fence_is_no_section() {
        let entry = rule("merge first");
        let inside = format!(
            "<!-- implement-epic:continuation:begin -->\n{HEADING}\n<!-- implement-epic:continuation:end -->\n"
        );
        let written = insert_entry(&inside, &entry).expect("insert");
        assert_eq!(written, format!("{}\n\n{inside}", section(&entry)));
        assert!(is_heading("### x") && is_heading("   # x") && is_heading("#"));
        assert!(!is_heading("#x") && !is_heading("    # x") && !is_heading("####### x"));
    }
}
