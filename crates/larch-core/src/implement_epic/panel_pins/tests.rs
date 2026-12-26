#[cfg(test)]
mod panel_pins_tests {
    use super::super::*;

    fn table(rows: &str) -> Result<PanelPins, String> {
        PanelPins::parse(&format!("# pins\n{HEADER}\n{rows}"))
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn the_shipped_file_pins_every_role_for_every_cli() {
        let shipped = PanelPins::shipped().expect("the shipped reviewers.tsv parses");
        for role in Role::ALL {
            for cli in Cli::ALL {
                let pin = shipped
                    .pin(role, cli)
                    .unwrap_or_else(|| panic!("{} {} is pinned", role.as_str(), cli.as_str()));
                assert_eq!(pin.effort.is_some(), cli != Cli::Cursor, "{pin:?}");
            }
        }
        assert_eq!(shipped.pins().len(), 12);
        assert_eq!(shipped.models(Cli::Codex), ["gpt-6.3-astra"]);
        assert_eq!(shipped.models(Cli::Cursor), ["composer-2.5"]);
        assert_eq!(shipped.models(Cli::Opus), [crate::CLAUDE_OPUS_MODEL]);
        assert_eq!(shipped.models(Cli::Fable), ["claude-fable-5-2"]);
        assert!(
            SHIPPED
                .lines()
                .any(|line| line.starts_with('#') && line.contains("2026-12-14"))
        );
    }

    #[test]
    fn models_are_distinct_in_table_order() {
        let pins = table("review\tcodex\tgpt-6.3-astra\thigh\ncheck\tcodex\tgpt-6.1-astra\tlow\ndiscuss\tcodex\tgpt-6.3-astra\thigh\n")
            .expect("pins");
        assert_eq!(pins.models(Cli::Codex), ["gpt-6.3-astra", "gpt-6.1-astra"]);
        assert_eq!(pins.models(Cli::Cursor), Vec::<String>::new());
        assert_eq!(
            pins.pin(Role::Check, Cli::Codex)
                .map(|pin| pin.effort.as_deref()),
            Some(Some("low"))
        );
    }

    #[test]
    fn a_broken_table_names_every_fault() {
        let text = "# c\nrole\tcli\tmodel\n\
                    review\tcodex\tgpt-6.3-astra\n\
                    vote\tgemini\tcomposer-2.5-fast\t-\n\
                    review\tcodex\tgpt-6.3-astra\thigh\n\
                    review\tcodex\tgpt-6.4-astra\thigh\n\
                    check\tcursor\t\t-\n";
        assert_eq!(
            PanelPins::parse(text),
            Err([
                "line 2: the header is not `role cli model effort`",
                "line 3: a row needs 4 non-empty fields, not `review codex gpt-6.3-astra`",
                "line 4: `vote` is no role (review, discuss, check)",
                "line 4: `gemini` is no CLI (codex, cursor, opus, fable)",
                "line 4: `composer-2.5-fast` is a dearer -fast mode; pin the model itself",
                "line 6: review codex is pinned twice",
                "line 7: a row needs 4 non-empty fields, not `check cursor  -`",
            ]
            .join("; "))
        );
        assert_eq!(
            PanelPins::parse("# only comments\n\n"),
            Err("no header: the file needs `role cli model effort`".to_owned())
        );
        assert!(table("review\tcursor\tcomposer-2.5-fast\t-\n").is_err());
        assert!(table("review\tcursor\tcomposer-2.5\t-\textra\n").is_err());
        assert_eq!(table("").expect("a header alone").pins(), &[] as &[Pin]);
    }

    #[test]
    fn newer_codex_models_are_later_versions_of_a_pinned_family() {
        let listed = strings(&[
            "gpt-6.3-astra",
            "gpt-6.10-astra",
            "gpt-6.1-astra",
            "gpt-7-terra",
            "gpt-6.4-astra",
            "gpt-6.10-astra",
            "gpt-6.4.0-astra",
            "o9-mini",
            "gpt-x-astra",
        ]);
        assert_eq!(
            newer_models(&strings(&["gpt-6.3-astra"]), &listed),
            ["gpt-6.4-astra", "gpt-6.4.0-astra", "gpt-6.10-astra"]
        );
        assert_eq!(
            newer_models(
                &strings(&["gpt-6.2-astra"]),
                &strings(&[
                    "gpt-6.3-astra",
                    "gpt-6.10-astra",
                    "gpt-6.1-astra",
                    "gpt-7-terra",
                ])
            ),
            ["gpt-6.3-astra", "gpt-6.10-astra"]
        );
        // The latest pin of a family is the bar; another family is never listed.
        assert_eq!(
            newer_models(
                &strings(&["gpt-6.1-astra", "gpt-6.10-astra", "gpt-7-terra"]),
                &listed
            ),
            Vec::<String>::new()
        );
        assert_eq!(
            newer_models(&strings(&["composer-2.5"]), &listed),
            Vec::<String>::new()
        );
    }

    #[test]
    fn codex_model_lists_read_their_slugs() {
        assert_eq!(
            parse_codex_models(
                r#"{"models":[{"slug":"gpt-6.3-astra","x":1},{"slug":"gpt-6.4-astra"}]}"#
            ),
            Some(strings(&["gpt-6.3-astra", "gpt-6.4-astra"]))
        );
        assert_eq!(parse_codex_models(r#"{"models":[]}"#), Some(Vec::new()));
        assert_eq!(parse_codex_models(r#"{"models":[{"name":"x"}]}"#), None);
        assert_eq!(parse_codex_models("not json"), None);
        assert_eq!(parse_codex_models(r#"{"items":[]}"#), None);
    }

    #[test]
    fn status_output_decides_the_attempt_class() {
        assert_eq!(
            status_attempt_rc(Cli::Codex, 0, "Logged in using ChatGPT\n", ""),
            0
        );
        assert_eq!(
            status_attempt_rc(Cli::Codex, 1, "Not logged in\n", ""),
            PROBE_AUTH_RETRY_RC
        );
        // A status that exits 0 but says it is logged out.
        assert_eq!(
            status_attempt_rc(Cli::Cursor, 0, "\x1b[31mNot logged in\x1b[0m\n", ""),
            PROBE_AUTH_RETRY_RC
        );
        assert_eq!(
            status_attempt_rc(Cli::Cursor, 0, "\u{2713} Logged in as someone\n", ""),
            0
        );
        assert_eq!(
            status_attempt_rc(Cli::Opus, 0, r#"{"loggedIn": false}"#, ""),
            PROBE_AUTH_RETRY_RC
        );
        assert_eq!(
            status_attempt_rc(Cli::Fable, 0, r#"{"loggedIn": true}"#, ""),
            0
        );
        assert_eq!(
            status_attempt_rc(Cli::Codex, 7, "", "network unreachable"),
            crate::PROBE_TRANSIENT_RC
        );
    }

    #[test]
    fn reasons_quote_one_bounded_line() {
        assert_eq!(
            first_line("\n  \n\x1b[1m hello \x1b[0m\nworld"),
            Some("hello".to_owned())
        );
        assert_eq!(first_line(" \n"), None);
        // Built at run time so that no scanner reads a token in this file.
        let token = format!("{}{}", "ghp_", "A1b2".repeat(9));
        let quoted = first_line(&format!("bad token {token}")).expect("a line");
        assert!(
            quoted.starts_with("bad token ") && !quoted.contains(&token),
            "{quoted}"
        );
        assert_eq!(
            first_line(&"x".repeat(400)).map(|line| line.chars().count()),
            Some(QUOTE_LIMIT)
        );
        assert_eq!(
            why::not_logged_in("codex login status", "\nNot logged in\nmore"),
            "not logged in (codex login status): Not logged in"
        );
        assert_eq!(
            why::not_logged_in("claude auth status", ""),
            "not logged in (claude auth status): no output"
        );
        assert_eq!(
            why::timed_out("codex login status", "0.2"),
            "codex login status timed out after 0.2s"
        );
        assert_eq!(
            why::failed(
                "codex debug models",
                "error: unrecognized subcommand 'debug'\n\nUsage"
            ),
            "codex debug models failed: error: unrecognized subcommand 'debug'"
        );
        assert_eq!(
            why::not_installed("claude"),
            "not installed: no claude on PATH"
        );
        assert_eq!(
            check_listed(
                &strings(&["composer-2.5", "composer-3"]),
                &strings(&["composer-2.5"]),
                "cursor agent models"
            ),
            Err("the pinned composer-3 is not listed by cursor agent models".to_owned())
        );
        assert_eq!(
            command_text(Cli::Opus, Cli::Opus.status_command()),
            "claude auth status"
        );
    }

    #[test]
    fn billing_and_report_lines() {
        assert_eq!(
            Cli::Codex.billing(crate::accounts::AccountRoute::ApiKey),
            Billing::Metered
        );
        assert_eq!(
            Cli::Codex.billing(crate::accounts::AccountRoute::Login),
            Billing::Subscription
        );
        assert_eq!(
            Cli::Cursor.billing(crate::accounts::AccountRoute::ApiKey),
            Billing::Subscription
        );
        assert_eq!(
            Cli::Opus.billing(crate::accounts::AccountRoute::Login),
            Billing::Metered
        );
        let probe =
            |cli: Cli, models: &[&str], unavailable: Option<&str>, newer: &[&str]| ReviewerProbe {
                cli,
                models: strings(models),
                unavailable: unavailable.map(str::to_owned),
                billing: cli.billing(crate::accounts::AccountRoute::Login),
                newer: strings(newer),
            };
        let probes = [
            probe(Cli::Codex, &["gpt-6.3-astra"], None, &["gpt-6.4-astra"]),
            probe(
                Cli::Cursor,
                &["composer-2.5"],
                Some("not installed: no cursor on PATH"),
                &[],
            ),
            probe(Cli::Opus, &["claude-opus-5-5"], None, &[]),
            probe(Cli::Fable, &[], Some(NO_PIN), &[]),
        ];
        assert!(probes[0].available());
        assert!(!probes[1].available());
        assert_eq!(
            report_lines(&probes),
            [
                "reviewer codex ok gpt-6.3-astra",
                "newer codex gpt-6.4-astra",
                "reviewer cursor unavailable not installed: no cursor on PATH",
                "reviewer opus ok claude-opus-5-5",
                "reviewer fable unavailable reviewers.tsv pins no model for it",
                "billing codex subscription",
                "billing cursor subscription",
                "billing opus metered",
                "billing fable metered",
            ]
        );
    }
}
