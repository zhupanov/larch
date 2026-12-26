#[cfg(test)]
mod remainder_tests {
    use super::super::*;
    use crate::implement_epic::split::split_note;

    fn step(name: &str, issue: &str, state: StepState) -> Step {
        let mut step = Step::new(name, StepKind::Issue, Some(issue));
        step.state = state;
        step
    }

    fn list(steps: &[&str]) -> Vec<String> {
        steps.iter().map(|step| (*step).to_owned()).collect()
    }

    #[test]
    fn another_open_step_on_the_issue_holds_the_rest_and_is_noted_once() {
        let mut table = StateTable::new(vec![
            step("s4", "o/r#4", StepState::Agreed),
            step("s6", "o/r#4", StepState::Merged),
            step("s7", "o/r#4", StepState::Todo),
            step("s8", "o/r#8", StepState::Todo),
        ]);
        table.get_mut("s4").expect("s4").note = "commits kept".to_owned();
        let (line, steps) = link(&mut table, "s4", "the GitLab half", "").expect("link");
        assert_eq!(line, "remainder linked s7");
        let held = "s7".to_owned();
        assert_eq!(steps, [Chosen::Sibling { step: held }]);
        let note = "commits kept; left: the GitLab half, in step s7";
        assert_eq!(table.get("s4").expect("s4").note, note);
        let _ = link(&mut table, "s4", "the GitLab half", "").expect("again");
        assert_eq!(table.get("s4").expect("s4").note, note);
    }

    #[test]
    fn with_none_the_session_adds_the_first_free_rest_step() {
        let mut table = StateTable::new(vec![step("s4", "o/r#4", StepState::Merged)]);
        let (line, steps) = link(&mut table, "s4", "the\tdocs", "").expect("link");
        assert_eq!(
            line,
            "remainder add s4-rest o/r#4 s4 the rest of o/r#4 after step s4: the docs"
        );
        let held = "s4-rest".to_owned();
        assert_eq!(steps, [Chosen::Proposed { step: held }]);
        assert_eq!(
            table.get("s4").expect("s4").note,
            "left: the docs, in step s4-rest"
        );
        table.steps.push(step("s4-rest", "o/r#9", StepState::Todo));
        assert_eq!(rest_name(&table, "s4"), "s4-rest2");
        table.steps.push(step("s4-rest2", "o/r#9", StepState::Todo));
        assert_eq!(rest_name(&table, "s4"), "s4-rest3");
    }

    #[test]
    fn a_recording_again_keeps_the_step_it_proposed_or_refuses() {
        // The note's entry of this text reads as one naming split parts.
        let text = "parts still needed";
        let mut table = StateTable::new(vec![step("s4", "o/r#4", StepState::Agreed)]);
        let (add, chosen) = link(&mut table, "s4", text, "").expect("link");
        table.steps.push(step("s7", "o/r#4", StepState::Todo));
        let again = |table: &mut StateTable| link_again(table, "s4", text, &chosen);
        assert_eq!(again(&mut table), Ok(add));
        table.steps.push(step("s4-rest", "o/r#9", StepState::Todo));
        let why = again(&mut table).expect_err("taken");
        assert!(why.contains("to step s4-rest, which does not hold it now"));
        table.get_mut("s4-rest").expect("rest").issue = Some("o/r#4".to_owned());
        assert_eq!(again(&mut table), Ok("remainder linked s4-rest".to_owned()));
        assert_eq!(
            table.get("s4").expect("s4").note,
            "left: parts still needed, in step s4-rest"
        );
    }

    #[test]
    fn a_recording_again_keeps_a_split_part_on_its_own_issue() {
        let mut table = StateTable::new(vec![step("s4", "o/r#4", StepState::Agreed)]);
        table.get_mut("s4").expect("s4").note =
            "split: part 1 of the split posted on o/r#4; parts s4-p2".to_owned();
        table.steps.push(step("s4-p2", "o/r#20", StepState::Merged));
        let (linked, chosen) = link(&mut table, "s4", "the docs", "").expect("link");
        assert_eq!(linked, "remainder linked s4-p2");
        let again = |table: &mut StateTable| link_again(table, "s4", "the docs", &chosen);
        assert_eq!(again(&mut table), Ok(linked));
        table.get_mut("s4-p2").expect("part").issue = Some("o/r#9".to_owned());
        again(&mut table).expect_err("on another issue");
    }

    #[test]
    fn split_parts_hold_the_rest_a_merged_one_among_them() {
        let mut table = StateTable::new(vec![
            step("s4", "o/r#4", StepState::Merged),
            step("s4-p2", "o/r#20", StepState::Merged),
            step("s4-p3", "o/r#21", StepState::Review),
        ]);
        table.get_mut("s4").expect("s4").note =
            "split: part 1 of the split posted on o/r#4; parts s4-p2,s4-p3; left: parts s4-p2,s4-p3"
                .to_owned();
        let (line, _) = link(&mut table, "s4", "parts 2 and 3", "").expect("link");
        assert_eq!(line, "remainder linked s4-p2,s4-p3");
    }

    #[test]
    fn a_recorded_step_on_the_issue_holds_the_rest_in_any_status() {
        let mut table = StateTable::new(vec![
            step("s4", "o/r#4", StepState::Merged),
            step("s4-rest", "o/r#4", StepState::Merged),
        ]);
        let tsv = keep("", "the docs", &list(&["s4-rest"]));
        let (line, _) = link(&mut table, "s4", "the docs", &tsv).expect("link");
        assert_eq!(line, "remainder linked s4-rest");
    }

    #[test]
    fn left_tsv_keeps_one_line_per_text() {
        let first = keep("", "the docs", &list(&["s7"]));
        assert_eq!(first, "the docs\ts7\n");
        let both = keep(&first, "the tests", &list(&["s4-rest"]));
        let again = keep(&both, "the docs", &list(&["s8", "s9"]));
        assert_eq!(again, "the tests\ts4-rest\nthe docs\ts8,s9\n");
        assert_eq!(recorded(&again, "the docs"), Some(list(&["s8", "s9"])));
        assert_eq!(recorded(&again, "the code"), None);
    }

    #[test]
    fn a_replay_adds_again_until_the_step_is_added() {
        let mut table = StateTable::new(vec![step("s4", "o/r#4", StepState::Merged)]);
        let tsv = keep("", "the docs", &list(&["s4-rest"]));
        let (line, new) = replay(&table, "s4", "the docs", &tsv)
            .expect("replay")
            .expect("line");
        assert_eq!(new, "s4-rest");
        assert!(
            line.starts_with("remainder add s4-rest o/r#4 s4 "),
            "{line}"
        );
        table.steps.push(step("s4-rest", "o/r#9", StepState::Todo));
        let (_, taken) = replay(&table, "s4", "the docs", &tsv)
            .expect("replay")
            .expect("line");
        assert_eq!(taken, "s4-rest2");
        table.get_mut("s4-rest").expect("rest").issue = Some("o/r#4".to_owned());
        assert_eq!(replay(&table, "s4", "the docs", &tsv), Ok(None));
    }

    #[test]
    fn a_replay_takes_no_step_the_hand_backs_own_text_names_for_a_split_part() {
        // The note's entry of each text reads as one naming split parts.
        for text in [
            "parts of s4-p2 still needed",
            "split: part 1 of the split posted on o/r#4; parts s4-p2,s4-rest; left: parts s4-p2",
            "the docs; split: part 1 of the split posted on o/r#4; parts s4-p2,s4-rest",
        ] {
            for note in ["-", "commits kept"] {
                let mut table = StateTable::new(vec![step("s4", "o/r#4", StepState::Merged)]);
                table.get_mut("s4").expect("s4").note = note.to_owned();
                let (_, chosen) = link(&mut table, "s4", text, "").expect("link");
                assert_eq!(names(&chosen), ["s4-rest"]);
                let tsv = keep("", text, &names(&chosen));
                let added = |table: &StateTable| {
                    replay(table, "s4", text, &tsv)
                        .expect("replay")
                        .map(|(_, new)| new)
                };
                table.steps.push(step("s4-p2", "o/r#7", StepState::Todo));
                assert_eq!(added(&table), Some("s4-rest".to_owned()), "{text}");
                table.steps.push(step("s4-rest", "o/r#9", StepState::Todo));
                assert_eq!(added(&table), Some("s4-rest2".to_owned()), "{text}");
                table.get_mut("s4-rest").expect("rest").issue = Some("o/r#4".to_owned());
                assert_eq!(added(&table), None, "{text}");
            }
        }
    }

    #[test]
    fn a_replay_asks_for_no_step_while_a_split_part_holds_the_rest() {
        let mut table = StateTable::new(vec![
            step("s4", "o/r#4", StepState::Merged),
            step("s4-p2", "o/r#20", StepState::Merged),
        ]);
        table.get_mut("s4").expect("s4").note =
            "split: part 1 of the split posted on o/r#4; parts s4-p2; left: parts s4-p2".to_owned();
        let (line, chosen) = link(&mut table, "s4", "parts still needed", "").expect("link");
        assert_eq!(line, "remainder linked s4-p2");
        let tsv = keep("", "parts still needed", &names(&chosen));
        assert_eq!(replay(&table, "s4", "parts still needed", &tsv), Ok(None));
    }

    #[test]
    fn a_left_in_the_note_before_the_split_hides_no_split_part() {
        let parts = list(&["s4-p2"]);
        for held in ["left: docs", "commits kept; left: docs"] {
            let mut table = StateTable::new(vec![
                step("s4", "o/r#4", StepState::Merged),
                step("s4-p2", "o/r#20", StepState::Merged),
            ]);
            table.get_mut("s4").expect("s4").note = split_note(held, "o/r#4", &parts);
            // An earlier hand-back's text and a later one's, a `|` in it.
            let mut tsv = String::new();
            for text in ["parts | still needed", "the docs"] {
                let (line, chosen) = link(&mut table, "s4", text, &tsv).expect("link");
                assert_eq!(line, "remainder linked s4-p2", "{held}");
                tsv = keep(&tsv, text, &names(&chosen));
                assert_eq!(replay(&table, "s4", text, &tsv), Ok(None), "{held}");
            }
        }
    }

    #[test]
    fn the_note_is_cut_at_the_first_entry_of_a_kept_text_alone() {
        let steps = list(&["s7"]);
        let tsv = keep(&keep("", "b", &steps), "a | b", &steps);
        let held = "left: b; x";
        let first = noted(held, "a | b", &steps).expect("first");
        let both = noted(&first, "b", &steps).expect("both");
        assert_eq!(before_left(&both, &tsv), held);
        assert_eq!(before_left(&both, ""), both);
        assert_eq!(before_left("left: b, in step s7; x", &tsv), "");
    }

    #[test]
    fn a_bar_in_the_text_is_written_as_a_slash_in_the_note() {
        assert_eq!(
            noted("-", "a | b", &list(&["s7"])),
            Some("left: a / b, in step s7".to_owned())
        );
    }
}
