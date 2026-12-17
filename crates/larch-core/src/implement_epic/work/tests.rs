#[cfg(test)]
mod work_tests {
    use super::super::*;
    use crate::implement_epic::panel_answer::{CLOSE, OPEN};

    fn marked(body: &str) -> String {
        format!("Here it is.\n{OPEN}\n{body}\n{CLOSE}\n")
    }

    #[test]
    fn keys_and_questions() {
        assert!(is_qref("q6"));
        assert!(is_qref("q12"));
        assert!(!is_qref("q"));
        assert!(!is_qref("q06"));
        assert!(!is_qref("6"));
        assert!(!is_qref("s6"));
        assert_eq!(key("q6"), "@q6");
        assert_eq!(qref_of("@q6"), Some("q6"));
        assert_eq!(qref_of("q6"), None);
        assert_eq!(qref_of("@s1"), None);
        assert!(is_key("@q6"));
        assert!(!crate::implement_epic::is_token("@q6"));
    }

    #[test]
    fn work_roles_are_words_that_no_step_takes() {
        assert!(check_role("review").is_ok());
        assert!(check_role("rewrite").is_ok());
        assert!(check_role("fact-check").is_ok());
        for refused in ["own", "fix", "skill", "session", "implement", "check"] {
            assert!(check_role(refused).is_err(), "{refused}");
        }
        assert!(check_role("loop").is_err());
        assert!(check_role("other").is_err());
        for refused in ["", "Review", "re view", "-x", "r2", &"a".repeat(25)] {
            assert!(check_role(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn descriptions_and_files_of_a_work_agent() {
        assert_eq!(description("q6", "review", 1), "q6 review");
        assert_eq!(description("q6", "review", 2), "q6 review 2");
        assert_eq!(parse_description("q6 review"), Some(("q6", "review", 1)));
        assert_eq!(
            parse_description("q6 rewrite 3"),
            Some(("q6", "rewrite", 3))
        );
        assert_eq!(parse_description("q6 own"), None);
        assert_eq!(parse_description("q6 loop"), None);
        assert_eq!(parse_description("q6 other"), None);
        assert_eq!(parse_description("s6 review"), None);
        assert_eq!(parse_description("q6 review 02"), None);
        assert_eq!(parse_description("q6 review x"), None);
        assert_eq!(brief_name("review", 1), "review-brief.md");
        assert_eq!(brief_name("review", 2), "review-brief-2.md");
        assert_eq!(handback_name("review", 1), "review-handback.md");
        assert_eq!(left_name("review", 3), "review-left-3.md");
        assert_eq!(predecessor_line("q6", "review", 1, "/d"), "");
        let line = predecessor_line("q6", "review", 2, "/d");
        assert!(line.contains("`q6 review`"), "{line}");
        assert!(line.contains("/d/review-handback.md"), "{line}");
        assert!(line.contains("/d/review-left.md"), "{line}");
        assert_eq!(answer_name(2, "codex"), "answer-2-codex.md");
        assert_eq!(stage_name(2, "codex", 1), "stage-2-codex-1");
    }

    #[test]
    fn an_answer_is_agreed_or_numbered_open_points() {
        assert_eq!(parse_answer(&marked(AGREED)), Ok(Position::Agreed));
        assert_eq!(
            parse_answer(&marked("## 1. open: the title\n\n## 2. open: the scope")),
            Ok(Position::Open(vec![
                "the title".to_owned(),
                "the scope".to_owned()
            ]))
        );
        for bad in [
            "",
            "result: agreed\n## 1. open: x",
            "## 2. open: x",
            "## 1. open: ",
            "## 1. open: x\nmore words",
            "result: none",
        ] {
            assert!(parse_answer(&marked(bad)).is_err(), "{bad:?}");
        }
        assert!(parse_answer("result: agreed").is_err(), "no markers");
        let open = Position::Open(vec!["a".to_owned()]);
        assert_eq!(parse_file(&answer_text(&open)), Ok(open));
        assert_eq!(
            parse_file(&answer_text(&Position::Agreed)),
            Ok(Position::Agreed)
        );
    }

    #[test]
    fn agreement_by_the_operators_rule() {
        let open = || Position::Open(vec!["x".to_owned()]);
        let one_open = [Position::Agreed, open()];
        assert!(!agreed(Rule::All, &one_open));
        assert!(agreed(Rule::AllButOne, &one_open));
        assert!(!agreed(Rule::Majority, &one_open));
        assert!(agreed(Rule::All, &[Position::Agreed, Position::Agreed]));
        // A reviewer out counts for no one.
        assert!(agreed(Rule::All, &[Position::Agreed, Position::Out]));
        assert!(!agreed(Rule::All, &[Position::Out, Position::Out]));
        assert!(!agreed(Rule::AllButOne, &[open()]));
        assert!(agreed(
            Rule::Majority,
            &[Position::Agreed, Position::Agreed, open()]
        ));
        assert_eq!(Rule::parse("all-but-one"), Some(Rule::AllButOne));
        assert_eq!(Rule::parse("most"), None);
    }

    #[test]
    fn the_works_cap_is_the_steps_review_round_cap() {
        assert_eq!(
            usize::try_from(ROUND_CAP).ok(),
            Some(crate::implement_epic::caps::REVIEW_CAP)
        );
    }

    #[test]
    fn the_caps_question_gives_each_point_and_each_reviewers_position() {
        let text = cap_question(
            "@q6",
            3,
            &[
                ("codex".to_owned(), Position::Agreed),
                (
                    "cursor".to_owned(),
                    Position::Open(vec!["the title".to_owned(), "the scope".to_owned()]),
                ),
            ],
        );
        assert!(!text.contains('\n'));
        assert!(
            text.starts_with("work @q6 not agreed after round 3 of 3"),
            "{text}"
        );
        assert!(text.contains("codex agreed, cursor holds 2 open"), "{text}");
        assert!(
            text.contains("cursor 1. the title (codex agreed)"),
            "{text}"
        );
        assert!(
            text.contains("cursor 2. the scope (codex agreed)"),
            "{text}"
        );
    }
}
