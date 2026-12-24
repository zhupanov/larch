#[cfg(test)]
mod compiled_tests {
    use super::super::*;

    type Files = BTreeMap<String, String>;

    const TRIAGE: &str = "heads: abc123\nreviewers: codex cursor\n\
## 1. accepted: the parser drops a line\nraised: codex-1, cursor-1\nseverity: blocking\nfix 1a (codex-1, cursor-1): guard the empty line\n\
## 2. contested: the helper's name\nraised: codex-2\nseverity: not blocking\nfix 2a (codex-2): rename the helper\nwhy: the name is the crate's\n\
## 3. contested: the read fails once\nraised: cursor-2\nseverity: blocking\nfix 3a (cursor-2): retry the read\nwhy: it is not blocking\n";

    const ONE: &str = "## 1. blocking: the parser drops a line\nsrc/a.rs:12\nthe empty line is lost\nFix 1a: guard the empty line\nsettled: accepted\n";
    const THREE: &str = "## 3. not blocking: the read fails once\nsrc/b.rs:3\na transient error fails the run\nFix 3.1.owner: read twice\nsettled: agreed in round 1\n";

    /// Round 1: item 1 accepted, item 2 dropped in discussion 1, item 3
    /// settled not blocking with the owner's `amend new`, and the list.
    fn world(list: &str) -> Files {
        let mut files = Files::new();
        files.insert("triage-1.md".to_owned(), TRIAGE.to_owned());
        files.insert(
            "findings-1-codex.md".to_owned(),
            "## 1. blocking: a\n## 2. not blocking: b\n".to_owned(),
        );
        files.insert(
            "findings-1-cursor.md".to_owned(),
            "## 1. blocking: a\n## 2. blocking: c\n".to_owned(),
        );
        let drop = "## 2. drop: the name is the crate's\nseverity: not blocking\n";
        for (party, three) in [
            (
                "owner",
                "## 3. amend new: read twice\nseverity: not blocking\nfix: read twice\n",
            ),
            (
                "codex",
                "## 3. amend 3.1.owner: simpler\nseverity: not blocking\n",
            ),
            ("cursor", "## 3. keep: fine\nseverity: not blocking\n"),
        ] {
            files.insert(format!("vote-1-1-{party}.md"), format!("{drop}{three}"));
        }
        files.insert("findings-1.md".to_owned(), list.to_owned());
        files
    }

    fn list() -> String {
        format!("heads: abc123\n{ONE}{THREE}")
    }

    fn refused(files: &Files, want: &str) {
        match check(1, files, false) {
            Ok(compiled) => panic!("not refused: {compiled:?}"),
            Err(faults) => assert!(
                faults.iter().any(|fault| fault.contains(want)),
                "want `{want}` among {faults:?}"
            ),
        }
    }

    fn with(list: &str, want: &str) {
        refused(&world(list), want);
    }

    // Acceptance 1 and 5.

    #[test]
    fn a_list_matching_the_tally_passes_with_its_counts_and_records() {
        let compiled = check(1, &world(&list()), false).expect("passes");
        assert_eq!((compiled.blocking, compiled.not_blocking), (1, 1));
        assert!(!compiled.panel);
        assert_eq!(
            compiled.notes,
            [
                "findings 1: 1 codex,cursor fix blocking accepted; 2 codex drop - agreed-1; 3 cursor fix not-blocking agreed-1"
            ]
        );
    }

    #[test]
    fn a_dropped_item_is_recorded_and_refused_in_the_list() {
        let compiled = check(1, &world(&list()), false).expect("passes");
        assert!(compiled.notes[0].contains("; 2 codex drop - agreed-1;"));
        with(
            &format!(
                "{}## 2. not blocking: the helper's name\nFix 2a: rename the helper\nsettled: agreed in round 1\n",
                list()
            ),
            "heading 2 is a dropped item",
        );
    }

    // Acceptance 2: each refusal of rule 2.

    #[test]
    fn refuses_a_missing_list() {
        let mut files = world("");
        files.remove("findings-1.md");
        refused(&files, "no findings-1.md");
    }

    #[test]
    fn refuses_a_round_settle_refuses() {
        let mut files = world(&list());
        files.insert("findings-1-opus.md".to_owned(), String::new());
        refused(
            &files,
            "settle refuses round 1: findings-1-opus.md is of a reviewer",
        );
    }

    #[test]
    fn refuses_a_round_not_due_compile() {
        let mut files = world(&list());
        files.remove("vote-1-1-cursor.md");
        refused(&files, "settle says `due discuss 1`, not `due compile`");
    }

    #[test]
    fn refuses_a_fix_item_with_no_heading() {
        with(
            &format!("heads: abc123\n{ONE}"),
            "item 3 settled fix 3.1.owner has no heading",
        );
    }

    #[test]
    fn refuses_a_heading_of_no_item() {
        with(
            &format!(
                "{}## 9. blocking: x\nFix 9a: y\nsettled: accepted\n",
                list()
            ),
            "heading 9 is no item of the triage",
        );
        with(
            &format!("{}## Notes\n", list()),
            "`## Notes` is no finding heading",
        );
    }

    #[test]
    fn refuses_a_heading_of_neither_severity_or_another() {
        with(
            &list().replace("## 1. blocking:", "## 1. urgent:"),
            "finding 1's heading is neither `blocking: ` nor `not blocking: `",
        );
        // The gate reads no finding in it, so it would hide a blocker.
        with(
            &list().replace("## 1. blocking: ", "## 1. blocking:"),
            "finding 1's heading is neither `blocking: ` nor `not blocking: `",
        );
        with(
            &list().replace("## 3. not blocking:", "## 3. blocking:"),
            "finding 3's heading is blocking, but it settled not blocking",
        );
    }

    #[test]
    fn refuses_a_finding_with_two_headings() {
        with(&format!("{}{ONE}", list()), "finding 1 has two headings");
    }

    #[test]
    fn refuses_a_missing_wrong_double_or_unnumbered_fix_line() {
        with(
            &list().replace("Fix 1a: guard the empty line\n", ""),
            "finding 1 has no `Fix 1a:` line",
        );
        with(
            &list().replace("Fix 1a:", "Fix 1b:"),
            "finding 1's Fix is `1b`, but it settled with fix 1a",
        );
        with(
            &list().replace(
                "Fix 1a: guard the empty line\n",
                "Fix 1a: guard the empty line\nFix 1a: again\n",
            ),
            "finding 1 has 2 Fix lines",
        );
        with(
            &list().replace("Fix 1a:", "Fix:"),
            "finding 1's `Fix: guard the empty line` is an unnumbered `Fix:` line",
        );
    }

    #[test]
    fn refuses_a_fix_text_that_differs_but_not_one_trimmed() {
        with(
            &list().replace("guard the empty line", "guard every line"),
            "finding 1's Fix 1a text differs from the settled fix's text `guard the empty line`",
        );
        assert!(
            check(
                1,
                &world(&list().replace("Fix 1a: guard", "Fix 1a:   guard")),
                false
            )
            .is_ok()
        );
    }

    // Acceptance 3.

    #[test]
    fn an_amend_new_fix_carries_its_votes_fix_text() {
        with(
            &list().replace("Fix 3.1.owner: read twice", "Fix 3.1.owner: retry the read"),
            "finding 3's Fix 3.1.owner text differs from the settled fix's text `read twice`",
        );
    }

    #[test]
    fn refuses_a_settled_fix_with_no_text() {
        let mut files = world(&list());
        files.insert(
            "triage-1.md".to_owned(),
            TRIAGE.replace(": guard the empty line", ":"),
        );
        refused(
            &files,
            "item 1's settled fix 1a has no text in the triage or the votes",
        );
    }

    #[test]
    fn refuses_a_missing_double_or_wrong_settled_line() {
        with(
            &list().replace("settled: accepted\n", ""),
            "finding 1 has no `settled:` line: want `settled: accepted`",
        );
        with(
            &list().replace(
                "settled: accepted\n",
                "settled: accepted\nsettled: accepted\n",
            ),
            "finding 1 has two `settled:` lines",
        );
        with(
            &list().replace("settled: agreed in round 1", "settled: agreed 1"),
            "finding 3 is `settled: agreed 1`, but settle says `agreed in round 1`",
        );
    }

    // Acceptance 4.

    const CHECK: &str =
        "settled: 2\nlater: none\n## 1. blocking: still slow\n## 3. blocking: new fault\n";

    /// A panel past the step's 3 review rounds (#9189): each blocking
    /// finding of the last check a contested item, agreed in round 1.
    #[test]
    fn a_panel_round_is_recorded_by_the_checks_finding_numbers() {
        let mut files = Files::new();
        files.insert(
            "findings-1-codex.md".to_owned(),
            "## 1. blocking: x\n".to_owned(),
        );
        files.insert("findings-2.md".to_owned(), CHECK.to_owned());
        files.insert("findings-3.md".to_owned(), CHECK.to_owned());
        files.insert(
            "triage-4.md".to_owned(),
            "reviewers: codex cursor\n## 1. contested: still slow\nraised: check-1\nseverity: blocking\nfix 1a (check-1): cache it\nwhy: it is fast enough\n## 3. contested: new fault\nraised: check-3\nseverity: blocking\nfix 3a (check-3): guard it\nwhy: it cannot happen\n".to_owned(),
        );
        for party in ["owner", "codex", "cursor"] {
            files.insert(
                format!("vote-4-1-{party}.md"),
                "## 1. keep: slow\nseverity: not blocking\n## 3. keep: real\nseverity: blocking\n"
                    .to_owned(),
            );
        }
        files.insert(
            "findings-4.md".to_owned(),
            "heads: abc\n## 1. not blocking: still slow\nFix 1a: cache it\nsettled: agreed in round 1\n## 3. blocking: new fault\nFix 3a: guard it\nsettled: agreed in round 1\n".to_owned(),
        );
        let compiled = check(4, &files, false).expect("passes");
        assert!(compiled.panel);
        assert_eq!(
            compiled.notes,
            ["panel 4: 1 fix not-blocking agreed-1; 3 fix blocking agreed-1"]
        );
    }

    #[test]
    fn a_clean_review_records_its_reviewers() {
        let mut files = Files::new();
        files.insert(
            "triage-1.md".to_owned(),
            "heads: abc\nreviewers: codex cursor\n".to_owned(),
        );
        files.insert("findings-1-codex.md".to_owned(), String::new());
        files.insert("findings-1-cursor.md".to_owned(), String::new());
        files.insert("findings-1.md".to_owned(), "heads: abc\n".to_owned());
        let compiled = check(1, &files, false).expect("passes");
        assert_eq!((compiled.blocking, compiled.not_blocking), (0, 0));
        assert_eq!(compiled.notes, ["findings 1: none codex,cursor"]);
    }

    // Acceptance 8: rule 7.

    fn compiled(blocking: usize, not_blocking: usize, panel: bool) -> Compiled {
        Compiled {
            blocking,
            not_blocking,
            panel,
            notes: Vec::new(),
        }
    }

    #[test]
    fn nothing_blocking_goes_to_agreement_and_a_panels_kept_item_to_a_last_fix() {
        assert_eq!(next(&compiled(0, 2, false), true), Next::Agreement);
        assert_eq!(next(&compiled(0, 0, false), true), Next::Agreement);
        assert_eq!(next(&compiled(0, 2, false), false), Next::Pipeline);
        assert_eq!(next(&compiled(1, 2, false), true), Next::FixRound);
        assert_eq!(next(&compiled(0, 1, true), true), Next::LastFix);
        assert_eq!(next(&compiled(1, 0, true), true), Next::LastFix);
        assert_eq!(next(&compiled(0, 0, true), true), Next::Agreement);
    }
}
