#[cfg(test)]
mod split_tests {
    use super::super::*;
    use crate::implement_epic::ops::{Op, RunLists, apply};

    const SPLIT: &str = "Over the size.\n\n## 1. The parser\nneeds: -\n- it parses\n\n## 2. The verb\nneeds: 1\n- it files\n\n## 3. The docs\nneeds: 1,2\n- it is written down\n- and checked\n";

    fn body(part: u32) -> String {
        format!(
            "Part {part} of #4, split at its start (over the plan's size: 900 lines against 400 changed lines)\n\nWhat it changes.\n"
        )
    }

    fn bodies() -> Vec<Option<String>> {
        vec![Some(body(2)), Some(body(3))]
    }

    /// `s4` doing on `acme/widgets#4`, with `s7` blocked by it and `s8`
    /// merging after its agreement.
    fn table() -> StateTable {
        let mut s4 = Step::new("s4", StepKind::Issue, Some("acme/widgets#4"));
        s4.state = StepState::Doing;
        s4.merge_after = vec!["s1".to_owned()];
        let s1 = Step::new("s1", StepKind::Issue, Some("acme/widgets#1"));
        let mut s7 = Step::new("s7", StepKind::Issue, Some("acme/widgets#7"));
        s7.blocked_by = vec!["s4".to_owned()];
        let mut s8 = Step::new("s8", StepKind::Issue, Some("acme/widgets#8"));
        s8.merge_after = vec!["s4:agreed".to_owned()];
        let mut table = StateTable::new(vec![s1, s4, s7, s8]);
        table.protocol = 2;
        table
    }

    fn refused(text: &str) -> String {
        parse(text).expect_err(text)
    }

    #[test]
    fn a_split_reads_its_parts_needs_and_done_when() {
        let parts = parse(SPLIT).expect("split");
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].title, "The parser");
        assert_eq!(parts[2].needs, [1, 2]);
        assert_eq!(parts[2].done_when, ["it is written down", "and checked"]);
    }

    #[test]
    fn each_fault_of_split_md_is_named() {
        let cases = [
            ("no heading\n", "split.md has no part headings"),
            ("## 1. One\nneeds: -\n- a\n", "split.md has 1 part"),
            (
                "## 1. One\nneeds: -\n- a\n## 3. Three\nneeds: 1\n- c\n",
                "the part headings are not numbered 1, 2, ... in order",
            ),
            (
                "## 1. One\nneeds: 2\n- a\n## 2. Two\nneeds: -\n- b\n",
                "part 1 needs `2`; part 1 needs nothing",
            ),
            (
                "## 1. One\nneeds: -\n- a\n## 2. Two\nneeds: 3\n- b\n## 3. Three\nneeds: 1\n- c\n",
                "part 2 needs part 3, which comes after it",
            ),
            (
                "## 1. One\nneeds: -\n- a\n## 2. Two\nneeds: 2\n- b\n",
                "part 2 needs itself",
            ),
            (
                "## 1. One\nneeds: -\n- a\n## 2. Two\nneeds: one\n- b\n",
                "part 2 needs `one`, which is no part number",
            ),
            (
                "## 1. One\n- a\n## 2. Two\nneeds: 1\n- b\n",
                "part 1 has no `needs:` line",
            ),
            (
                "## 1. One\nneeds: -\nneeds: -\n- a\n## 2. Two\nneeds: 1\n- b\n",
                "part 1 has 2 `needs:` lines",
            ),
            (
                "## 1. One\nneeds: -\n- a\n## 2. Two\nneeds: 1\n",
                "part 2 has no `- ` Done-when line",
            ),
            (
                "## 1. One | two\nneeds: -\n- a\n## 2. Two\nneeds: 1\n- b\n",
                "part 1's title holds a tab or a `|`",
            ),
        ];
        for (text, why) in cases {
            let error = refused(text);
            assert!(error.starts_with(why), "{text:?}: {error}");
        }
    }

    #[test]
    fn a_part_body_starts_with_its_line() {
        assert_eq!(check_body(2, 4, &body(2)), Ok(()));
        for wrong in [
            String::new(),
            "  \n".to_owned(),
            body(3),
            "Part 2 of #5, split at its start (over the plan's size: a against b)\n".to_owned(),
            "Part 2 of #4, split at its start (over the plan's size:  against b)\n".to_owned(),
            "Part 2 of #4, split at its start\n".to_owned(),
        ] {
            assert!(check_body(2, 4, &wrong).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn the_whole_split_changes_the_table_as_the_issue_says() {
        let mut table = table();
        let parts = parse(SPLIT).expect("split");
        let plan = plan(&table, "s4", &parts, &bodies(), &[]).expect("plan");
        assert_eq!(plan.issue, "acme/widgets#4");
        assert_eq!(plan.parts, ["s4-p2", "s4-p3"]);
        let issues = [
            Some("acme/widgets#20".to_owned()),
            Some("acme/widgets#21".to_owned()),
        ];
        let lines = change_table(&mut table, "s4", &parts, &issues).expect("changed");
        assert_eq!(
            lines,
            [
                "dependent s7 blocked_by s4-p2,s4-p3",
                "dependent s8 merge_after s4-p2:agreed,s4-p3:agreed",
            ]
        );
        let names: Vec<&str> = table.steps.iter().map(|step| step.name.as_str()).collect();
        assert_eq!(names, ["s4-p3", "s4-p2", "s1", "s4", "s7", "s8"]);
        let p2 = table.get("s4-p2").expect("p2");
        assert_eq!(p2.blocked_by, ["s4"]);
        assert_eq!(p2.merge_after, ["s1"]);
        assert_eq!(p2.issue.as_deref(), Some("acme/widgets#20"));
        assert_eq!(table.get("s4-p3").expect("p3").blocked_by, ["s4", "s4-p2"]);
        assert_eq!(
            table.get("s7").expect("s7").blocked_by,
            ["s4", "s4-p2", "s4-p3"]
        );
        assert_eq!(
            table.get("s8").expect("s8").merge_after,
            ["s4:agreed", "s4-p2:agreed", "s4-p3:agreed"]
        );
        let note = "split: part 1 of the split posted on acme/widgets#4; parts s4-p2,s4-p3; left: parts s4-p2,s4-p3";
        assert_eq!(table.get("s4").expect("s4").note, note);

        // Again: nothing more is added, and the note stays.
        let before = table.clone();
        let again = change_table(&mut table, "s4", &parts, &issues).expect("again");
        assert!(again.is_empty(), "{again:?}");
        assert_eq!(table, before);
    }

    #[test]
    fn a_rerun_whose_parts_differ_from_the_note_is_refused() {
        let mut table = table();
        let parts = parse(SPLIT).expect("split");
        let issues = [
            Some("acme/widgets#20".to_owned()),
            Some("acme/widgets#21".to_owned()),
        ];
        change_table(&mut table, "s4", &parts, &issues).expect("changed");
        let rows = [
            Row {
                part: 2,
                issue: "acme/widgets#20".to_owned(),
                step: "s4-p2".to_owned(),
            },
            Row {
                part: 3,
                issue: "acme/widgets#21".to_owned(),
                step: "s4-p3".to_owned(),
            },
        ];
        // The same split again is checked as before.
        assert!(plan(&table, "s4", &parts, &bodies(), &rows).is_ok());
        // A part 4 added after the full run is refused: the note would not name it.
        let more = format!("{SPLIT}\n## 4. The tests\nneeds: 3\n- it is tested\n");
        let parts = parse(&more).expect("four parts");
        let bodies = [Some(body(2)), Some(body(3)), Some(body(4))];
        assert_eq!(
            plan(&table, "s4", &parts, &bodies, &rows),
            Err(
                "step s4's note names parts s4-p2,s4-p3, but split.md gives parts s4-p2,s4-p3,s4-p4"
                    .to_owned()
            )
        );
    }

    #[test]
    fn a_note_keeps_what_it_held() {
        let parts = ["a-p2".to_owned()];
        assert_eq!(
            split_note("fixed x", "o/r#4", &parts),
            "fixed x; split: part 1 of the split posted on o/r#4; parts a-p2; left: parts a-p2"
        );
        let noted = split_note("-", "o/r#4", &parts);
        assert_eq!(split_note(&noted, "o/r#4", &parts), noted);
        assert_eq!(noted_parts(&noted), Some(vec!["a-p2".to_owned()]));
        assert_eq!(noted_parts("fixed x; left: parts a-p2"), None);
    }

    #[test]
    fn a_part_step_is_named_after_its_split_step() {
        assert!(is_part_step("s4", "s4-p2"));
        assert!(is_part_step("s4-p2", "s4-p2-p3"));
        for other in [
            "s4", "s4-rest", "s4-p1", "s4-p02", "s4-p", "s5-p2", "s4-p2-p3",
        ] {
            assert!(!is_part_step("s4", other), "{other}");
        }
    }

    #[test]
    fn the_step_and_its_part_names_are_checked() {
        let parts = parse(SPLIT).expect("split");
        let mut table = table();
        table.get_mut("s4").expect("s4").state = StepState::Todo;
        let error = plan(&table, "s4", &parts, &bodies(), &[]).expect_err("todo");
        assert!(error.contains("doing or review with no PR"), "{error}");

        let mut table = self::table();
        table.get_mut("s4").expect("s4").issue = None;
        assert_eq!(
            plan(&table, "s4", &parts, &bodies(), &[]),
            Err("step s4 has no issue".to_owned())
        );

        let table = self::table();
        assert_eq!(
            plan(&table, "s4", &parts, &[Some(body(2)), None], &[]),
            Err("part-3.md is missing or empty".to_owned())
        );

        // A step of that name that is no part of this split.
        let mut table = self::table();
        table
            .steps
            .push(Step::new("s4-p2", StepKind::Issue, Some("acme/widgets#9")));
        let error = plan(&table, "s4", &parts, &bodies(), &[]).expect_err("taken");
        assert!(error.contains("is taken by a step"), "{error}");
        // ... unless split.tsv records it as this split's part.
        let row = Row {
            part: 2,
            issue: "acme/widgets#9".to_owned(),
            step: "s4-p2".to_owned(),
        };
        assert!(plan(&table, "s4", &parts, &bodies(), &[row]).is_ok());
    }

    #[test]
    fn a_part_is_known_by_its_marker_and_first_line() {
        let id = PartId {
            epic: "acme/widgets#1",
            source: "acme/widgets#4",
            step: "s4",
            part: 2,
        };
        let of = |marker: &str| id.judge(&format!("{}\n{marker}\r\n\nadded\n", body(2)));
        assert_eq!(of(&id.marker()), Claim::Ours);
        assert_eq!(
            of("<!-- implement-epic:split:s4:part-2 of Acme/Widgets#4 in ACME/widgets#1 -->"),
            Claim::Ours
        );
        assert_eq!(of("<!-- implement-epic:split:s4:part-2 -->"), Claim::Old);
        for other in [
            "<!-- implement-epic:split:s4:part-2 of acme/widgets#4 in acme/widgets#2 -->",
            "<!-- implement-epic:split:s4:part-2 of acme/gears#4 in acme/widgets#1 -->",
            "<!-- implement-epic:split:s4:part-3 of acme/widgets#4 in acme/widgets#1 -->",
            "<!-- implement-epic:split:s5:part-2 of acme/widgets#4 in acme/widgets#1 -->",
            "<!-- implement-epic:split:s5:part-2 -->",
        ] {
            assert_eq!(of(other), Claim::Other, "{other}");
            let both = of(&format!("{other}\n{}", id.marker()));
            assert!(matches!(both, Claim::Unclear(_)), "{other}: {both:?}");
            let old = of(&format!("<!-- implement-epic:split:s4:part-2 -->\n{other}"));
            assert!(matches!(old, Claim::Unclear(_)), "{other}: {old:?}");
        }
        assert_eq!(of(&format!("{} \t", id.marker())), Claim::Ours);
        // A marker line that reads as none leaves only the first line.
        let broken = of("<!-- implement-epic:split:s4:part-2 of acme/widgets#4 -->");
        assert!(matches!(broken, Claim::Unclear(_)), "{broken:?}");
        assert_eq!(id.judge("Someone's verb.\n"), Claim::Other);
        let old = "<!-- implement-epic:split:s4:part-2 -->";
        assert_eq!(id.judge(&format!("{}{old}\n", body(3))), Claim::Other);
    }

    #[test]
    fn rows_round_trip() {
        let rows = vec![Row {
            part: 2,
            issue: "o/r#5".to_owned(),
            step: "a-p2".to_owned(),
        }];
        assert_eq!(parse_rows(&render_rows(&rows)), Ok(rows));
        assert_eq!(parse_rows(""), Ok(Vec::new()));
        assert!(parse_rows("a\tb\n").is_err());
    }

    /// Acceptance 7: under protocol 2 `close` waits for every part; under
    /// protocol 1 it closes at once.
    #[test]
    fn close_waits_for_every_part_under_protocol_two() {
        let parts = parse(SPLIT).expect("split");
        let mut table = table();
        let issues = [
            Some("acme/widgets#20".to_owned()),
            Some("acme/widgets#21".to_owned()),
        ];
        change_table(&mut table, "s4", &parts, &issues).expect("split");
        let mut lists = RunLists::default();
        let s4 = table.get_mut("s4").expect("s4");
        s4.state = StepState::Merged;
        table.get_mut("s4-p2").expect("p2").state = StepState::Review;
        table.get_mut("s4-p3").expect("p3").state = StepState::Merged;
        let unchanged = table.clone();
        assert_eq!(
            apply(&mut table, &mut lists, "s4", &Op::Close),
            Err("close refused: parts s4-p2 not merged".to_owned())
        );
        assert_eq!(table, unchanged);

        // Protocol 1 knows no `<step>:agreed` item.
        let mut one = table.clone();
        one.protocol = 1;
        for step in &mut one.steps {
            step.merge_after.retain(|item| !item.ends_with(":agreed"));
        }
        apply(&mut one, &mut lists, "s4", &Op::Close).expect("protocol 1 closes");

        table.get_mut("s4-p2").expect("p2").state = StepState::Merged;
        apply(&mut table, &mut lists, "s4", &Op::Close).expect("close");
        assert_eq!(table.get("s4").expect("s4").state, StepState::Done);
    }
}
