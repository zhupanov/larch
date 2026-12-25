#[cfg(test)]
mod panel_sessions_tests {
    use super::super::*;

    #[test]
    fn session_ids_are_a_letter_or_digit_then_the_id_characters() {
        assert!(is_session_id("019ae1c2-7d4b-4c1a-9e2f-0b6d8a5c4e21"));
        assert!(is_session_id("a.b_c:d-e"));
        assert!(!is_session_id(""));
        assert!(!is_session_id("-flag"));
        assert!(!is_session_id("two words"));
        assert!(!is_session_id("id/with/slash"));
    }

    #[test]
    fn a_session_file_without_a_valid_id_is_refused() {
        assert_eq!(
            session_id("session-codex.md", "thread-1\nmore\n").as_deref(),
            Ok("thread-1")
        );
        assert!(session_id("session-codex.md", "").is_err());
        assert!(session_id("session-codex.md", "not an id\n").is_err());
    }

    #[test]
    fn a_session_file_holds_one_id_and_nothing_else() {
        assert!(session_in_form("019ae1c2-session\n"));
        assert!(session_in_form("3f2c9a1e-7d4b-4c1a-9e2f-0b6d8a5c4e21\n"));
        for other in [
            "",
            "none\n",
            "Reviewer session unavailable\n",
            "Codex failed: timeout exceeded\n",
            "error 019ae1c2-session\n",
            "019ae1c2-session\nfree text\n",
            "\n019ae1c2-session\n",
        ] {
            assert!(!session_in_form(other), "{other}");
        }
    }

    #[test]
    fn the_last_session_file_is_the_reviewers_session() {
        let names = [
            "session-codex.md",
            "session-opus.md",
            "session-opus-1.md",
            "session-opus-2.md",
            "session-opus-02.md",
            "session-opusx.md",
            "findings-1-opus.md",
        ];
        assert_eq!(generation("opus", "session-opus-02.md"), None);
        assert_eq!(generation("opus", "session-opusx.md"), None);
        assert_eq!(
            last_session_file("opus", names).as_deref(),
            Some("session-opus-2.md")
        );
        assert_eq!(next_session_file("opus", names), "session-opus-3.md");
        assert_eq!(next_session_file("cursor", names), "session-cursor.md");
        assert_eq!(next_session_file("codex", names), "session-codex-1.md");
        assert_eq!(last_session_file("fable", names), None);
        assert_eq!(lost_file("opus"), ".session-opus.lost");
        assert_eq!(
            replaces_line("session-opus-1.md", "b2", "a1"),
            "session session-opus-1.md b2 replaces a1"
        );
    }

    #[test]
    fn writer_records_read_back_only_in_their_form() {
        let writer = Writer::new("codex", "t-1");
        assert_eq!(writer.text(), "codex t-1\n");
        assert_eq!(writer.owing_text(), "codex t-1\nowed\n");
        assert_eq!(Writer::parse(&writer.owing_text()).as_ref(), Some(&writer));
        assert_eq!(
            Writer::parse_owing(&writer.owing_text()).as_ref(),
            Some(&writer)
        );
        assert_eq!(Writer::parse_owing(&writer.text()), None);
        assert_eq!(Writer::parse(&writer.text()), Some(writer));
        assert_eq!(Writer::parse("codex\n"), None);
        assert_eq!(Writer::parse("Codex t-1\n"), None);
        assert_eq!(Writer::parse("codex t 1\n"), None);
        assert_eq!(Writer::parse("codex t-1\nextra\n"), None);
        assert_eq!(Writer::parse("codex t-1\nowed\nextra\n"), None);
        assert_eq!(
            writer_file("findings-1-codex.md"),
            ".findings-1-codex.md.writer"
        );
        assert_eq!(
            written_answer(".findings-1-codex.md.writer"),
            Some("findings-1-codex.md")
        );
        assert_eq!(written_answer("findings-1-codex.md"), None);
    }

    #[test]
    fn the_prs_session_wins() {
        assert_eq!(session_choice("a", None), SessionChoice::Post);
        assert_eq!(session_choice("a", Some("a")), SessionChoice::Resume);
        assert_eq!(
            session_choice("a", Some("b")),
            SessionChoice::Adopt("b".to_owned())
        );
    }

    #[test]
    fn an_answer_of_another_session_is_set_aside() {
        let none = |_: &str| None;
        assert_eq!(
            own_disposition(
                "findings-1-codex.md",
                "codex",
                &Writer::new("codex", "b"),
                "b",
                none
            ),
            Disposition::Post
        );
        assert_eq!(
            own_disposition(
                "findings-1-codex.md",
                "codex",
                &Writer::new("codex", "a"),
                "b",
                none
            ),
            Disposition::SetAside {
                new_name: ".findings-1-codex.md.set-aside-a".to_owned(),
                line: "set aside findings-1-codex.md as .findings-1-codex.md.set-aside-a: \
                   session a wrote it, the PR's is b"
                    .to_owned(),
            }
        );
    }

    #[test]
    fn a_reviewer_posts_a_substitutes_answer_only_of_its_confirmed_session() {
        let cursor = |cli: &str| (cli == "cursor").then(|| "c2".to_owned());
        let file = "findings-2-codex.md";
        assert_eq!(
            own_disposition(file, "codex", &Writer::new("cursor", "c2"), "b", cursor),
            Disposition::Post
        );
        let Disposition::SetAside { new_name, line } =
            own_disposition(file, "codex", &Writer::new("cursor", "c1"), "b", cursor)
        else {
            panic!("an old substitute session's answer is set aside");
        };
        assert_eq!(new_name, ".findings-2-codex.md.set-aside-c1");
        assert!(line.contains("cursor's session c1 wrote it"));
    }

    #[test]
    fn a_substitute_posts_only_its_own_prs_session() {
        let file = "findings-2-codex.md";
        let own = Writer::new("cursor", "c2");
        assert_eq!(
            substitute_disposition(file, "cursor", "codex", Some(&own), Some("c2")),
            Disposition::Post
        );
        assert_eq!(
        substitute_disposition(file, "cursor", "codex", Some(&Writer::new("codex", "x")), Some("c2")),
        Disposition::SetAside {
            new_name: ".findings-2-codex.md.set-aside-x".to_owned(),
            line: "set aside findings-2-codex.md as .findings-2-codex.md.set-aside-x: \
                   codex's session x wrote it, the PR's is c2, cursor's, whose check --for codex this is"
                .to_owned(),
        }
    );
        let Disposition::SetAside { new_name, line } =
            substitute_disposition(file, "cursor", "codex", None, Some("c2"))
        else {
            panic!("an unrecorded answer is set aside");
        };
        assert_eq!(new_name, ".findings-2-codex.md.set-aside-unrecorded");
        assert!(line.contains("an unrecorded session wrote it"));
        let Disposition::SetAside { line, .. } =
            substitute_disposition(file, "cursor", "codex", Some(&own), None)
        else {
            panic!("a substitute with no session yet sets every answer aside");
        };
        assert!(line.contains("the PR's is none yet"));
    }
}
