#[cfg(test)]
mod parts_tests {
    use super::super::*;
    use crate::implement_epic::blocks::{
        DurableState, PlanRow, render_plan, render_state_for, write_block,
    };
    use crate::implement_epic::table::{StateTable, Step, StepKind, StepState};
    use std::fmt::Write as _;

    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn line(name: &str, k: usize, n: usize, id: &str) -> String {
        Listing {
            name: name.to_owned(),
            k,
            n,
            id: id.to_owned(),
            hash: HASH.to_owned(),
        }
        .render()
    }

    /// A protocol-2 state of `count` steps, each with a note of `note` bytes.
    fn state(count: usize, note: usize) -> String {
        let steps = (1..=count)
            .map(|index| {
                let mut step = Step::new(
                    &format!("s{index}"),
                    StepKind::Issue,
                    Some(&format!("o/r#{index}")),
                );
                step.note = "n".repeat(note);
                step.state = if index % 2 == 0 {
                    StepState::Done
                } else {
                    StepState::Todo
                };
                step
            })
            .collect();
        let state = DurableState {
            table: StateTable::new(steps),
            ..DurableState::default()
        };
        format!(
            "<!-- implement-epic:writer 20260101T000000Z 2026-01-01T00:00:00Z -->\n{}",
            render_state_for(&state, 2)
        )
    }

    fn plan(count: usize, what: usize) -> String {
        let rows: Vec<PlanRow> = (1..=count)
            .map(|index| PlanRow {
                step: format!("s{index}"),
                status: if index % 2 == 0 { "Done" } else { "Todo" }.to_owned(),
                issue: format!("o/r#{index}"),
                blocked_by: if index > 1 {
                    format!("s{}", index - 1)
                } else {
                    "-".to_owned()
                },
                what: "w".repeat(what),
            })
            .collect();
        render_plan(&rows)
    }

    fn body(text: &str, plan_text: &str, state_text: &str) -> String {
        let body = write_block(text, "plan", Some(plan_text)).expect("plan");
        write_block(&body, "state", Some(state_text)).expect("state")
    }

    fn ids(plan: &FoldPlan) -> Vec<String> {
        (0..plan.parts().count())
            .map(|index| (1000 + index).to_string())
            .collect()
    }

    #[test]
    fn a_part_list_reads_back_and_its_numbers_must_run_without_a_gap() {
        let good = format!(
            "{}\n{}\n",
            line("state", 1, 2, "11"),
            line("state", 2, 2, "12")
        );
        let listed = parse_list("state", &format!("Protocol: 2\n\n{good}")).expect("list");
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[1].render(), line("state", 2, 2, "12"));
        assert_eq!(parse_list("state", "Protocol: 2\n"), Ok(Vec::new()));
        let refused = |content: &str, why: &str| {
            assert_eq!(
                parse_list("state", content),
                Err(format!(
                    "the state block's part list is broken: {why}: the state can't be read"
                ))
            );
        };
        refused(
            &format!(
                "{}\n{}\n",
                line("state", 1, 3, "11"),
                line("state", 3, 3, "12")
            ),
            "its numbers don't run 1 to n without a gap",
        );
        refused(
            &format!(
                "{}\n{}\n",
                line("state", 1, 1, "11"),
                line("state", 1, 1, "12")
            ),
            "it names part state 1/1 twice",
        );
        refused(
            &format!("{}\n", line("plan", 1, 1, "11")),
            "it lists part plan, not part state",
        );
        refused(
            "- part state 1/1 x sha256:00\n",
            "`- part state 1/1 x sha256:00` is no part line",
        );
        // A line inside a fence is no part line.
        assert_eq!(
            parse_list(
                "state",
                &format!("```text\n{}\n```\n", line("state", 2, 2, "1"))
            ),
            Ok(Vec::new())
        );
    }

    #[test]
    fn a_part_is_cut_at_whole_lines_and_reads_back_exactly() {
        let payload = (0..2_000).fold(String::new(), |mut text, index| {
            let _ = writeln!(text, "row {index}\t{}", "x".repeat(40));
            text
        });
        let parts = split_part("state", &payload).expect("split");
        assert_eq!(parts.len(), 2);
        let mut joined = String::new();
        for part in &parts {
            assert!(
                part.text.len() <= limits::COMMENT_SPLIT,
                "{}",
                part.text.len()
            );
            assert!(part.text.starts_with(&format!(
                "{}\n{PART_SENTENCE}\n",
                part_marker("state", part.k, 2)
            )));
            let (name, k, n, read) = read_part(&part.text).expect("part");
            assert_eq!((name.as_str(), k, n), ("state", part.k, 2));
            assert_eq!(read, part.payload);
            assert_eq!(payload_hash(&read), part.hash);
            assert!(read.ends_with('\n'));
            joined.push_str(&read);
        }
        assert_eq!(joined, payload);
        // A payload holding fences is held in a longer one.
        let fenced = split_part("state", "```state.tsv\nrow\n```\n").expect("split");
        assert!(
            fenced[0].text.contains("````text\n```state.tsv\n"),
            "{}",
            fenced[0].text
        );
        assert_eq!(
            read_part(&fenced[0].text).map(|part| part.3),
            Some("```state.tsv\nrow\n```\n".to_owned())
        );
        assert!(split_part("plan", &format!("{}\n", "x".repeat(70_000))).is_err());
        assert_eq!(
            parse_part_marker("<!-- implement-epic:part:plan:2/3 -->"),
            Some(("plan".to_owned(), 2, 3))
        );
        assert_eq!(
            parse_part_marker("<!-- implement-epic:part:other:1/1 -->"),
            None
        );
        assert_eq!(
            parse_part_marker("<!-- implement-epic:part:plan:4/3 -->"),
            None
        );
    }

    #[test]
    fn comment_ids_are_decimal() {
        assert_eq!(comment_number("123"), Some("123".to_owned()));
        assert_eq!(
            comment_number("gid://gitlab/Note/77"),
            Some("77".to_owned())
        );
        assert_eq!(comment_number("gid://gitlab/Note/x"), None);
        assert_eq!(comment_number("c-1"), None);
    }

    #[test]
    fn a_body_that_fits_is_left_unfolded_and_sizes_count_by_forge() {
        let text = "€".repeat(30_000);
        let small = body(&text, &plan(2, 10), &state(2, 10));
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let plan = plan_fold(&small, kind).expect("fits");
            assert_eq!(plan.fold, Fold::None);
            assert_eq!(plan.render(&[]).expect("render"), small);
        }
        assert!(size(&small, ForgeKind::GitHub) < 31_000);
        assert!(size(&small, ForgeKind::GitLab) > 90_000);
        assert_eq!(limit(ForgeKind::GitHub), (65_536, "characters"));
        assert_eq!(limit(ForgeKind::GitLab), (900_000, "bytes"));
        // 70,000 three-byte characters fit GitLab's bytes but not GitHub's characters.
        let wide = body(&"€".repeat(70_000), &plan(2, 10), &state(2, 10));
        assert_eq!(
            plan_fold(&wide, ForgeKind::GitLab)
                .map(|plan| plan.fold)
                .ok(),
            Some(Fold::None)
        );
        assert!(plan_fold(&wide, ForgeKind::GitHub).is_err());
    }

    #[test]
    fn the_state_tables_fold_first_and_come_back_exactly() {
        let state_text = state(100, 550);
        let full = body("Epic.\n", &plan(100, 50), &state_text);
        assert!(size(&full, ForgeKind::GitHub) > 65_536);
        let plan = plan_fold(&full, ForgeKind::GitHub).expect("fold");
        assert_eq!(plan.fold, Fold::State);
        assert_eq!(plan.parts().count(), 1);
        let written = plan.render(&ids(&plan)).expect("render");
        assert!(size(&written, ForgeKind::GitHub) <= 65_536);
        let folded = read_block(&written, "state").expect("state");
        assert!(folded.starts_with(
            "<!-- implement-epic:writer 20260101T000000Z 2026-01-01T00:00:00Z -->\nProtocol: 2\n\n- part state 1/1 1000 sha256:"
        ), "{folded}");
        assert!(!folded.contains("state.tsv"));
        assert_eq!(read_block(&written, "plan"), read_block(&full, "plan"));
        let payload: String = plan.parts().map(|part| part.payload.clone()).collect();
        assert_eq!(restore("state", &folded, &payload), state_text);
        assert_eq!(parse_list("state", &folded).map(|list| list.len()), Ok(1));
        assert!(has_list(&folded));
        // The shared reader refuses a block whose parts are not put back.
        assert!(crate::implement_epic::blocks::read_state(&written, 2).is_err());
    }

    #[test]
    fn finished_plan_rows_fold_next_and_come_back_after_the_unfinished_rows() {
        let plan_text = plan(100, 700);
        let full = body("Epic.\n", &plan_text, &state(100, 300));
        let plan = plan_fold(&full, ForgeKind::GitHub).expect("fold");
        assert_eq!(plan.fold, Fold::StatePlan);
        let written = plan.render(&ids(&plan)).expect("render");
        assert!(size(&written, ForgeKind::GitHub) <= 65_536);
        let folded = read_block(&written, "plan").expect("plan");
        assert!(
            folded.contains("\nFinished steps: 50, in the part listed below.\n- part plan 1/"),
            "{folded}"
        );
        assert!(!folded.contains("| Done |"));
        let payload: String = plan
            .parts()
            .filter(|part| part.name == "plan")
            .map(|part| part.payload.clone())
            .collect();
        let restored = restore("plan", &folded, &payload);
        let mut rows = crate::implement_epic::blocks::parse_plan(&restored);
        let mut original = crate::implement_epic::blocks::parse_plan(&plan_text);
        assert_eq!(rows.len(), 100);
        rows.sort_by(|left, right| left.step.cmp(&right.step));
        original.sort_by(|left, right| left.step.cmp(&right.step));
        assert_eq!(rows, original);
        assert!(!restored.contains("Finished steps"));
    }

    #[test]
    fn a_body_over_the_limit_fully_folded_is_refused() {
        let full = body(&"e".repeat(70_000), &plan(4, 10), &state(4, 10));
        let refused = plan_fold(&full, ForgeKind::GitHub).expect_err("refused");
        assert!(
            refused.starts_with("the epic body would be ")
                && refused.ends_with(
                    " characters with the state tables and finished plan rows folded, over 65536: the epic is left as it is"
                ),
            "{refused}"
        );
        assert_eq!(
            plan_fold(&full, ForgeKind::GitLab)
                .map(|plan| plan.fold)
                .ok(),
            Some(Fold::None)
        );
    }
}
