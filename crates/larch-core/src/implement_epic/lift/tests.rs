#[cfg(test)]
mod lift_tests {
    use super::super::*;
    use crate::implement_epic::forge::Kept;

    fn owed() -> Vec<Owed> {
        vec![Owed::RulesetReviews {
            name: "main".to_owned(),
            reviews: 1,
        }]
    }

    #[test]
    fn none_prints_nothing_and_kept_prints_one_unmarked_line() {
        assert_eq!(text_for(ForgeKind::GitHub, "main", &Requirement::None), "");
        let kept = text_for(
            ForgeKind::GitLab,
            "main",
            &Requirement::Kept(Kept::Unreadable("PR".to_owned())),
        );
        assert_eq!(kept.lines().count(), 1);
        assert!(kept.starts_with("Its PR needs a person's approval to merge: larch keeps"));
        assert!(!kept.contains(LIFT_MARKER));
    }

    #[test]
    fn the_section_ends_in_the_marker_with_each_forges_sentence() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let text = text_for(kind, "main", &Requirement::Lift(owed()));
            assert!(text.starts_with(HEADING));
            assert!(text.contains(
                "This project requires an approval to merge into `main`: ruleset main: 1 approving review(s)."
            ));
            assert!(text.contains(forge_sentence(kind)));
            assert_eq!(text.trim_end().lines().last(), Some(LIFT_MARKER));
        }
        assert_ne!(
            forge_sentence(ForgeKind::GitHub),
            forge_sentence(ForgeKind::GitLab)
        );
    }

    #[test]
    fn a_filing_marker_counts_only_after_the_lift_marker() {
        let marker = filed_by("issue", "run-1", "1").expect("marker");
        let good = format!("body\n\n{LIFT_MARKER}\n{marker}\n");
        assert_eq!(markers_missing("o/r#1", &good), None);
        assert_eq!(
            markers_missing("o/r#1", "body"),
            Some("o/r#1 has no approvals-lift section".to_owned())
        );
        let before = format!("{marker}\n{LIFT_MARKER}\n");
        assert_eq!(
            markers_missing("o/r#1", &before),
            Some("o/r#1's approvals-lift section has no filing marker after it".to_owned())
        );
        let other = format!("{LIFT_MARKER}\n<!-- larch:filed-by someone run 1 -->\n");
        assert!(markers_missing("o/r#1", &other).is_some());
    }

    #[test]
    fn filed_by_takes_single_tokens_from_the_filing_skills() {
        assert_eq!(
            filed_by("implement-epic", "o/r#9", "-").as_deref(),
            Some("<!-- larch:filed-by implement-epic o/r#9 - -->")
        );
        assert_eq!(filed_by("design", "r", "1"), None);
        assert_eq!(filed_by("epic", "a b", "1"), None);
        assert_eq!(filed_by("epic", "r", ""), None);
    }

    #[test]
    fn an_addition_reads_each_output_and_ends_a_body_with_it() {
        let none = Addition::parse("").expect("none");
        assert_eq!(none.name(), "none");
        assert_eq!(
            none.apply("body\n", "issue", "run-1", "1"),
            Ok("body\n".to_owned())
        );

        let kept_text = kept_note("PR");
        let kept = Addition::parse(&kept_text).expect("kept");
        assert_eq!(kept.name(), "kept");
        assert_eq!(
            kept.apply("body\n", "issue", "run-1", "1"),
            Ok(format!("body\n\n{}", kept_text.trim_end()))
        );

        let section = text_for(ForgeKind::GitHub, "main", &Requirement::Lift(owed()));
        let lift = Addition::parse(&section).expect("lift");
        assert_eq!(lift.name(), "lift");
        let body = lift.apply("body", "epic", "run-1", "2").expect("lifted");
        assert_eq!(
            body,
            format!(
                "body\n\n{}\n<!-- larch:filed-by epic run-1 2 -->",
                section.trim_end()
            )
        );
        assert_eq!(markers_missing("o/r#1", &body), None);
        assert!(lift.apply("body", "epic", "a b", "2").is_err());
    }

    #[test]
    fn text_that_is_no_lift_section_output_is_refused() {
        for text in [
            "hello",
            "## Merging without an approval\n\nno marker",
            "Its PR needs a person's approval to merge: larch keeps this project's requirement (a).\nmore",
            &format!("{HEADING}\n{LIFT_MARKER}\n{LIFT_MARKER}\n"),
        ] {
            assert!(Addition::parse(text).is_err(), "{text}");
        }
    }
}
