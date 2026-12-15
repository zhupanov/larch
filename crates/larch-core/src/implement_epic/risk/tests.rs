#[cfg(test)]
mod risk_tests {
    use super::super::*;

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn levels_are_ordered() {
        assert!(Level::Easy < Level::Moderate);
        assert!(Level::Moderate < Level::Hard);
        assert!(Level::Hard < Level::Risky);
    }

    #[test]
    fn check_takes_one_lower_case_level_and_a_one_line_reason() {
        let risk = check("easy one-line docs change", "").expect("easy");
        assert_eq!(risk.level, Level::Easy);
        assert_eq!(risk.reason, "one-line docs change");
        for text in [
            "Easy x",
            "low x",
            "hard",
            "hard ",
            "hard   ",
            "hard  two spaces",
            "hard first line\nsecond line",
            "hard first line\r\nsecond line",
            "",
        ] {
            assert_eq!(check(text, ""), Err(WANT.to_owned()), "{text:?}");
        }
    }

    #[test]
    fn a_note_forces_the_level_up() {
        let error = check("moderate small", "risk: hard").expect_err("moderate");
        assert!(error.contains("`risk: hard`"), "{error}");
        assert!(error.contains("`hard` or higher"), "{error}");
        assert_eq!(
            check("hard x", "risk: hard").map(|r| r.level),
            Ok(Level::Hard)
        );
        assert_eq!(
            check("risky x", "risk: hard").map(|r| r.level),
            Ok(Level::Risky)
        );

        let note = "per the plan: RISK: Risky";
        let error = check("hard x", note).expect_err("hard under risky");
        assert!(
            error.contains(note) && error.contains("`RISK: Risky`"),
            "{error}"
        );
        assert_eq!(check("risky x", note).map(|r| r.level), Ok(Level::Risky));

        // Both named: the higher wins.
        assert_eq!(
            note_floor("risk: hard; later risk: risky").map(|(level, _)| level),
            Some(Level::Risky)
        );
        // No floor: other words, lower levels, or a longer word.
        for note in [
            "",
            "-",
            "risk: moderate",
            "risk: easy",
            "risk: hardly",
            "nrisk: hard",
        ] {
            assert_eq!(note_floor(note), None, "{note}");
        }
        assert_eq!(
            check("easy x", "risk: moderate").map(|r| r.level),
            Ok(Level::Easy)
        );
    }

    #[test]
    fn the_last_risk_line_is_the_steps_risk() {
        assert_eq!(last_risk(""), None);
        let log = "- 2026-01-01T00:00:00Z start: s1 own\n\
                   - 2026-01-01T00:01:00Z risk: easy first look\n\
                   - 2026-01-01T00:02:00Z note: risk: risky is only a note\n\
                   - 2026-01-01T00:03:00Z risk: hard it touches the landing\n\
                   - 2026-01-01T00:04:00Z note: pushed\n";
        let risk = last_risk(log).expect("risk");
        assert_eq!(risk.level, Level::Hard);
        assert_eq!(risk.reason, "it touches the landing");
    }

    #[test]
    fn the_panel_follows_the_level_and_adds_each_reviewer_once() {
        let line = |level, added: &[Cli]| panel_line(&panel(level, added));
        assert_eq!(line(Level::Easy, &[]), "panel codex cursor");
        assert_eq!(line(Level::Moderate, &[]), "panel codex cursor");
        assert_eq!(line(Level::Hard, &[]), "panel codex cursor opus");
        assert_eq!(line(Level::Risky, &[]), "panel codex cursor opus");
        assert_eq!(
            line(Level::Risky, &[Cli::Fable]),
            "panel codex cursor opus fable"
        );
        assert_eq!(
            line(Level::Risky, &[Cli::Fable, Cli::Fable]),
            "panel codex cursor opus fable"
        );
        assert_eq!(line(Level::Easy, &[Cli::Fable]), "panel codex cursor fable");
        assert_eq!(line(Level::Easy, &[Cli::Opus]), "panel codex cursor opus");
        assert_eq!(line(Level::Hard, &[Cli::Opus]), "panel codex cursor opus");
    }

    #[test]
    fn an_added_reviewer_is_one_the_pins_list() {
        let pins = PanelPins::shipped().expect("pins");
        assert_eq!(
            reviewers(&names(&["fable", "opus"]), &pins),
            Ok(vec![Cli::Fable, Cli::Opus])
        );
        assert_eq!(
            reviewers(&names(&["gemini"]), &pins),
            Err(
                "unknown reviewer `gemini`: reviewers.tsv lists codex cursor opus fable".to_owned()
            )
        );
        let pins = PanelPins::parse(
            "role\tcli\tmodel\teffort\nreview\tcodex\tgpt-6.3-astra\thigh\nreview\tcursor\tcomposer-2.5\t-\n",
        )
        .expect("pins");
        assert_eq!(
            reviewers(&names(&["fable"]), &pins),
            Err("unknown reviewer `fable`: reviewers.tsv lists codex cursor".to_owned())
        );
    }

    #[test]
    fn no_risk_names_the_step() {
        assert_eq!(
            no_risk("s4"),
            "no risk logged for s4: log its risk before the first review"
        );
    }
}
