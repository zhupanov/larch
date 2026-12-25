#[cfg(test)]
mod left_tests {
    use super::super::*;
    use crate::implement_epic::forge::{MergeResult, Review, ReviewKind};

    fn report(lines: &[&str], left_lifted: bool) -> LiftReport {
        LiftReport {
            result: MergeResult::ReviewRequired(Review::new(ReviewKind::Approval, "x")),
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
            left_lifted,
            merge_failure: None,
            again: false,
        }
    }

    const LEFT: &str = "left lifted\trule Security\t0\tset `rule Security` back to 2";

    #[test]
    fn a_finished_restore_leaves_nothing() {
        assert_eq!(
            LeftBehind::of(&report(
                &["paused\t!14", "restored\trule Security\t3"],
                false
            )),
            None
        );
    }

    #[test]
    fn a_setting_left_lifted_names_it_and_the_paused_mrs() {
        let left = LeftBehind::of(&report(&["paused\t!14,!15", LEFT], true)).expect("left");
        assert_eq!(left.title(), SETTING_TITLE);
        assert_eq!(
            left.blocked_line("g/p!12", Some("https://h/g/p/-/issues/3")),
            "blocked left-lifted g/p!12: rule Security 0 set `rule Security` back to 2; paused !14,!15; issue https://h/g/p/-/issues/3"
        );
        let body = left.body("g/p!12", "s1");
        assert!(body.starts_with(
            "The approval requirement of this project was lifted by `/implement-epic`'s landing of `!12` (step `s1`), to merge it without an approval, and the lift couldn't restore all of it."
        ));
        assert!(body.contains(
            "then run `larch implement-epic approvals restore` on the machine that ran the landing"
        ));
        assert!(
            body.contains("- `rule Security` is `0`. Restore it: set `rule Security` back to 2\n")
        );
        assert!(
            body.contains(
                "\nThe lift paused the auto-merge of these MRs: !14, !15. They stay paused"
            )
        );
        assert!(!body.contains("g/p"), "{body}");
    }

    #[test]
    fn auto_merge_unresolved_alone_asks_to_check_those_mrs() {
        let left = LeftBehind::of(&report(
            &[
                "paused\t!14,!15",
                "auto-merge unresolved\t!15: a read timed out",
            ],
            true,
        ))
        .expect("left");
        assert_eq!(left.title(), AUTO_MERGE_TITLE);
        assert_eq!(
            left.blocked_line("g/p!12", None),
            "blocked left-lifted g/p!12: !15: a read timed out; issue not filed"
        );
        let body = left.body("g/p!12", "s1");
        assert!(body.contains("Its settings were restored, but the auto-merge state of the MRs below couldn't be told. Check each one's auto-merge"));
        assert!(body.contains("- !15: a read timed out\n"));
        assert!(!body.contains("!14"), "{body}");
    }

    #[test]
    fn an_unfinished_end_naming_neither_asks_only_for_the_restore() {
        let left = LeftBehind::of(&report(&["paused\t!14"], true)).expect("left");
        assert_eq!(left.title(), AUTO_MERGE_TITLE);
        assert_eq!(
            left.blocked_line("g/p!12", Some("u")),
            "blocked left-lifted g/p!12: paused !14; issue u"
        );
        let body = left.body("g/p!12", "s1");
        assert!(body.contains("the lift ended before its restore finished. Run `larch implement-epic approvals restore` on the machine that ran the landing."));
        assert!(!body.contains("Check each"), "{body}");
        let bare = LeftBehind::of(&report(&[], true)).expect("left");
        assert_eq!(
            bare.blocked_line("g/p!12", Some("u")),
            "blocked left-lifted g/p!12: issue u"
        );
    }

    #[test]
    fn a_restored_line_becomes_the_step_note() {
        assert_eq!(
            restored_note("approvals\trestored\trule r (1)\t12").as_deref(),
            Some("approvals restored rule r (1), lifted 12s")
        );
        assert_eq!(
            restored_note("approvals|restored|rule a|b, MR rule c|3").as_deref(),
            Some("approvals restored rule a/b, MR rule c, lifted 3s")
        );
        assert_eq!(restored_note("approvals|restored|x|later"), None);
        assert_eq!(restored_note("approvals|bypassed|x|https://u"), None);
        let added = restored_note("approvals\trestored\trule r (1)\t12").expect("note");
        assert_eq!(
            super::super::super::with_note("x", &added),
            "x; approvals restored rule r (1), lifted 12s"
        );
    }

    #[test]
    fn a_window_line_is_printed_whole() {
        assert_eq!(
            window_line("approvals\tmerged in the window\t!15").as_deref(),
            Some("approvals\tmerged in the window\t!15")
        );
        assert_eq!(
            window_line("approvals|merged in the window|!15,!16").as_deref(),
            Some("approvals\tmerged in the window\t!15,!16")
        );
        assert_eq!(window_line("approvals|paused|!15"), None);
    }
}
