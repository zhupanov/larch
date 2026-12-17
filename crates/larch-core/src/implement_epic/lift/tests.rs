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
}
