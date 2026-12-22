#[cfg(test)]
mod decisions_tests {
    use super::super::{Decision, Disposition, above_zero, sections};

    const ID: &str = "20261101T000000Z-00aa";
    const OTHER: &str = "20261102T000000Z-00bb";

    fn section(id: &str, items: &str, end: &str) -> String {
        format!(
            "<!-- larch:audit-epic-run-decisions:start {id} -->\n## The operator's decisions (2026-11-01)\n\n{items}<!-- larch:audit-epic-run-decisions:end {end} -->\n"
        )
    }

    const TAKEN: &str = "1. taken: Cut the poll\n   words: yes,\\nplease\n";

    /// The first bad line of the one section in `text`.
    fn bad(text: &str) -> String {
        match sections(text).as_slice() {
            [Err(line)] => line.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_section_round_trips_with_its_escapes() {
        let items = format!(
            "{TAKEN}2. not taken: Drop a reviewer\n   words: -\n3. changed: Wait 5 m\n   to: Wait 10 m\n   changes: {OTHER} 12\n   words: longer\n"
        );
        let text = format!(
            "Before.\n\n{}\nAfter.",
            section(ID, &items, ID).replace('\n', "\r\n")
        );
        let found = sections(&text);
        let [Ok(read)] = found.as_slice() else {
            panic!("{found:?}")
        };
        assert_eq!(
            (read.audit.as_str(), read.date.as_str()),
            (ID, "2026-11-01")
        );
        assert_eq!(read.decisions[2].disposition, Disposition::Changed);
        assert_eq!(read.decisions[2].changes, Some((OTHER.to_owned(), 12)));
        let lines = read.decisions.iter().flat_map(Decision::lines);
        assert_eq!(lines.collect::<Vec<_>>().join("\n") + "\n", items);
    }

    #[test]
    fn marks_in_a_fence_are_text() {
        let whole = section(ID, TAKEN, ID);
        for (open, close) in [
            ("```text", "```"),
            ("   ~~~", "~~~~"),
            ("~~~~\n```\n~~~", "~~~~"),
            ("```\n``` text", "```"),
            ("```", "never closed"),
        ] {
            assert_eq!(sections(&format!("{open}\n{whole}{close}\n")), [], "{open}");
        }
        for no_fence in ["``` a`b", "    ```", "``"] {
            let found = sections(&format!("{no_fence}\n{whole}"));
            assert!(matches!(found.as_slice(), [Ok(_)]), "{no_fence}");
        }
        assert_eq!(sections("## What not to change\n\n1. taken: x\n"), []);
    }

    #[test]
    fn a_malformed_section_names_its_first_bad_line() {
        let begin = format!("<!-- larch:audit-epic-run-decisions:start {ID} -->");
        let whole = section(ID, TAKEN, ID);
        let endless = whole
            .split("<!-- larch:audit-epic-run-decisions:end")
            .next();
        assert_eq!(bad(endless.expect("text")), begin);
        let other_end = format!("<!-- larch:audit-epic-run-decisions:end {OTHER} -->");
        assert_eq!(bad(&section(ID, TAKEN, OTHER)), other_end);
        for (items, line) in [
            ("1. taken: x\n", "1. taken: x"),
            ("1. taken: x\n2. taken: y\n   words: -\n", "1. taken: x"),
            ("1. changed: x\n   words: -\n", "1. changed: x"),
            ("1. taken: x\n   to: y\n   words: -\n", "to: y"),
            ("1. taken: x\n   words: -\n   words: -\n", "words: -"),
            (
                "1. taken: x\n   words: -\n1. taken: x\n   words: -\n",
                "1. taken: x",
            ),
            (
                "1. taken: x\n   changes: nobody 1\n   words: -\n",
                "changes: nobody 1",
            ),
            ("01. taken: x\n   words: -\n", "01. taken: x"),
            ("```\n1. taken: x\n   words: -\n```\n", "```"),
            ("Prose.\n", "Prose."),
            (
                "",
                "<!-- larch:audit-epic-run-decisions:end 20261101T000000Z-00aa -->",
            ),
        ] {
            assert_eq!(bad(&section(ID, items, ID)), line, "{items}");
        }
        assert_eq!(
            bad(&section(ID, &format!("{}\n", "é".repeat(90)), ID)),
            "é".repeat(80)
        );
        let dated = whole.replace("2026-11-01)", "2026-11-31)");
        assert_eq!(bad(&dated), "## The operator's decisions (2026-11-31)");
        assert!(bad(&section("someone", TAKEN, "someone")).ends_with("start someone -->"));
    }

    #[test]
    fn the_operators_words_hold_only_the_three_escapes() {
        for words in [r"a\nb\tc\\d", r"\\q", "-", "plain  "] {
            let text = section(ID, &format!("1. taken: x\n   words: {words}\n"), ID);
            for text in [text.replace('\n', "\r\n"), text] {
                let found = sections(&text);
                let [Ok(read)] = found.as_slice() else {
                    panic!("{words}: {found:?}")
                };
                assert_eq!(read.decisions[0].words, words.trim_end());
            }
        }
        for words in [
            "a\tb", "a\t", "a\rb", "a\r\r", r"a\q", r"a\", r"a\\\", r"a\ ",
        ] {
            let text = section(ID, &format!("1. taken: x\n   words: {words}\n"), ID);
            assert!(bad(&text).starts_with("words: a"), "{words:?}");
        }
    }

    #[test]
    fn an_unended_section_does_not_hide_the_next() {
        let whole = section(OTHER, TAKEN, OTHER);
        let cut = section(ID, TAKEN, ID);
        let cut = cut.rsplit_once("<!--").expect("an end").0;
        let found = sections(&format!("{cut}{whole}"));
        let [Err(line), Ok(next)] = found.as_slice() else {
            panic!("{found:?}")
        };
        assert!(line.contains(OTHER), "{line}");
        assert_eq!(next.audit, OTHER);
    }

    #[test]
    fn a_whole_number_is_plain_digits_above_zero() {
        assert_eq!(above_zero("12"), Some(12));
        for text in ["", "0", "+5", "-1", "two", "99999999999999999999999"] {
            assert_eq!(above_zero(text), None, "{text}");
        }
    }
}
