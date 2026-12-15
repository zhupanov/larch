#[cfg(test)]
mod reply_tests {
    use super::super::*;
    use crate::implement_epic::table::{Step, StepKind, StepState};

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    fn reply(head: &str) -> String {
        [
            "step: s4",
            "verdict: agreed",
            "mr: o/r#51",
            &format!("head: {head}"),
            "merged: -",
            "landing: -",
            "approvals: none",
            "done_by: -",
            "red_after: 0",
            "risk: moderate the parser",
            "reviewers: -",
            "contested: 0",
            "settled: -",
            "rounds: 1",
            "blocking: 0",
            "other: 0",
            "capped: 0",
            "decided_alone: 0",
            "escalate: none",
            "found: none",
            "next: -",
            "left: none",
        ]
        .join("\n")
    }

    fn table() -> StateTable {
        let mut step = Step::new("s4", StepKind::Issue, Some("o/r#4"));
        step.state = StepState::Review;
        step.mr = vec!["o/r#51".to_owned()];
        step.head = vec![HEAD.to_owned()];
        step.decided_alone = Some(0);
        StateTable::new(vec![step])
    }

    #[test]
    fn a_reply_in_form_passes_and_changes_nothing() {
        let table = table();
        let before = table.clone();
        let handback = check(&table, &reply(HEAD), "s4").expect("in form");
        assert_eq!(handback.owner.verdict.as_str(), "agreed");
        assert_eq!(table, before);
    }

    #[test]
    fn a_sentence_a_short_head_and_another_step_are_out_of_form() {
        let table = table();
        let sentence = check(&table, "I could not finish: the prompt was too long.", "s4");
        assert!(sentence.is_err());
        let short = check(&table, &reply("0123456"), "s4").expect_err("short head");
        assert!(short.contains("no full head"), "{short}");
        let other = check(&table, &reply(HEAD), "s5").expect_err("other step");
        assert!(other.contains("not `s5`"), "{other}");
    }

    #[test]
    fn a_started_fixer_runs_until_its_file_or_its_hand_back() {
        let log = "- 2026-12-15T10:00:00Z start: s4 own\n\
                   - 2026-12-15T10:05:00Z start: s4 fix 2\n";
        assert_eq!(running_fixers(log, "s4", |_| false), [2]);
        assert_eq!(
            running_fixers(log, "s4", |number| number == 2),
            [] as [u32; 0]
        );
        assert_eq!(running_fixers(log, "s5", |_| false), [] as [u32; 0]);
        let ended = format!("{log}- 2026-12-15T10:09:00Z handback: fix 2: ended with no file\n");
        assert_eq!(running_fixers(&ended, "s4", |_| false), [] as [u32; 0]);
        let restarted = format!("{ended}- 2026-12-15T10:10:00Z start: s4 fix 2\n");
        assert_eq!(running_fixers(&restarted, "s4", |_| false), [2]);
    }

    #[test]
    fn a_hand_back_before_the_start_or_of_another_fixer_does_not_end_it() {
        let log = "- 2026-12-15T10:00:00Z handback: fix 3 answers-3.md\n\
                   - 2026-12-15T10:05:00Z start: s4 fix 3: round 3\n\
                   - 2026-12-15T10:06:00Z start: s4 fix\n\
                   - 2026-12-15T10:07:00Z handback: fix 12 answers-12.md\n\
                   - 2026-12-15T10:08:00Z handback: fixed nothing\n";
        assert_eq!(running_fixers(log, "s4", |_| false), [1, 3]);
        let one = format!("{log}- 2026-12-15T10:09:00Z handback: fix: answers-1.md\n");
        assert_eq!(running_fixers(&one, "s4", |_| false), [3]);
    }
}
