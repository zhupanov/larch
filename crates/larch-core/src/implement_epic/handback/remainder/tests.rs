#[cfg(test)]
mod remainder_tests {
    use super::super::*;

    fn step(name: &str, issue: &str, state: StepState) -> Step {
        let mut step = Step::new(name, StepKind::Issue, Some(issue));
        step.state = state;
        step
    }

    fn names(steps: &[&str]) -> Vec<String> {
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
        let (line, steps) = link(&mut table, "s4", "the GitLab half", None).expect("link");
        assert_eq!(line, "remainder linked s7");
        assert_eq!(steps, ["s7"]);
        let note = "commits kept; left: the GitLab half, in step s7";
        assert_eq!(table.get("s4").expect("s4").note, note);
        let _ = link(&mut table, "s4", "the GitLab half", None).expect("again");
        assert_eq!(table.get("s4").expect("s4").note, note);
    }

    #[test]
    fn with_none_the_session_adds_the_first_free_rest_step() {
        let mut table = StateTable::new(vec![step("s4", "o/r#4", StepState::Merged)]);
        let (line, steps) = link(&mut table, "s4", "the\tdocs", None).expect("link");
        assert_eq!(
            line,
            "remainder add s4-rest o/r#4 s4 the rest of o/r#4 after step s4: the docs"
        );
        assert_eq!(steps, ["s4-rest"]);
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
        let mut table = StateTable::new(vec![step("s4", "o/r#4", StepState::Agreed)]);
        let (add, chosen) = link(&mut table, "s4", "the docs", None).expect("link");
        table.steps.push(step("s7", "o/r#4", StepState::Todo));
        let again = |table: &mut StateTable| link_again(table, "s4", "the docs", &chosen);
        assert_eq!(again(&mut table), Ok(add));
        table.steps.push(step("s4-rest", "o/r#9", StepState::Todo));
        let why = again(&mut table).expect_err("taken");
        assert!(why.contains("to step s4-rest, which does not hold it now"));
        table.get_mut("s4-rest").expect("rest").issue = Some("o/r#4".to_owned());
        assert_eq!(again(&mut table), Ok("remainder linked s4-rest".to_owned()));
        assert_eq!(
            table.get("s4").expect("s4").note,
            "left: the docs, in step s4-rest"
        );
        // A split part is on its own issue.
        table.get_mut("s4").expect("s4").note = "split: x; parts s4-p2".to_owned();
        table.steps.push(step("s4-p2", "o/r#20", StepState::Merged));
        let linked = link_again(&mut table, "s4", "the docs", &names(&["s4-p2"]));
        assert_eq!(linked, Ok("remainder linked s4-p2".to_owned()));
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
        let (line, _) = link(&mut table, "s4", "parts 2 and 3", None).expect("link");
        assert_eq!(line, "remainder linked s4-p2,s4-p3");
        assert_eq!(
            split_parts("left: parts s4-p2 s4-p3; other"),
            names(&["s4-p2", "s4-p3"])
        );
    }

    #[test]
    fn a_recorded_step_on_the_issue_holds_the_rest_in_any_status() {
        let mut table = StateTable::new(vec![
            step("s4", "o/r#4", StepState::Merged),
            step("s4-rest", "o/r#4", StepState::Merged),
        ]);
        let recorded = names(&["s4-rest"]);
        let (line, _) = link(&mut table, "s4", "the docs", Some(&recorded)).expect("link");
        assert_eq!(line, "remainder linked s4-rest");
    }

    #[test]
    fn left_tsv_keeps_one_line_per_text() {
        let first = keep("", "the docs", &names(&["s7"]));
        assert_eq!(first, "the docs\ts7\n");
        let both = keep(&first, "the tests", &names(&["s4-rest"]));
        let again = keep(&both, "the docs", &names(&["s8", "s9"]));
        assert_eq!(again, "the tests\ts4-rest\nthe docs\ts8,s9\n");
        assert_eq!(recorded(&again, "the docs"), Some(names(&["s8", "s9"])));
        assert_eq!(recorded(&again, "the code"), None);
    }

    #[test]
    fn a_replay_adds_again_until_the_step_is_added() {
        let mut table = StateTable::new(vec![step("s4", "o/r#4", StepState::Merged)]);
        let recorded = names(&["s4-rest"]);
        let (line, new) = replay(&table, "s4", "the docs", &recorded)
            .expect("replay")
            .expect("line");
        assert_eq!(new, "s4-rest");
        assert!(
            line.starts_with("remainder add s4-rest o/r#4 s4 "),
            "{line}"
        );
        table.steps.push(step("s4-rest", "o/r#9", StepState::Todo));
        let (_, taken) = replay(&table, "s4", "the docs", &recorded)
            .expect("replay")
            .expect("line");
        assert_eq!(taken, "s4-rest2");
        table.get_mut("s4-rest").expect("rest").issue = Some("o/r#4".to_owned());
        assert_eq!(replay(&table, "s4", "the docs", &recorded), Ok(None));
    }

    #[test]
    fn a_bar_in_the_text_is_written_as_a_slash_in_the_note() {
        assert_eq!(
            noted("-", "a | b", &names(&["s7"])),
            Some("left: a / b, in step s7".to_owned())
        );
    }
}
