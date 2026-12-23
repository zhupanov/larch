#[cfg(test)]
mod filing_tests {
    use super::super::{
        Intent, Write, body, check_size, comment_url, dispositions, link, title, voted_items,
    };
    use crate::{
        audit_epic_run::{Destination, RunFacts, decisions::sections},
        implement_epic::forge::ForgeKind,
    };

    const AUDIT: &str = "20261213T101500Z-9f3a";
    const EARLIER: &str = "20261201T101500Z-4c2e";
    const HEADER: &str = "item\tdisposition\tto\tchanges\twords\n";
    const VOTED: &str = "# The voted list\n\nVoted by codex.\n\n## Included\n### 3. Cap the review\nincluded form a (round 1)\nform a: cap it\n\n## Discarded\n### 2. Cut the panel\n\n## Undecided: for the person\n### 4. Drop the poll\n";

    fn facts(forge: ForgeKind) -> RunFacts {
        RunFacts {
            audit: AUDIT.to_owned(),
            epic: "acme/widgets#12".to_owned(),
            forge,
            host: "forge.test".to_owned(),
            open: true,
            url: "https://forge.test/12".to_owned(),
            title: "-".to_owned(),
            started: 0,
            larch: "-".to_owned(),
            dry_run: false,
            destination: Destination {
                place: Some("acme/audits".to_owned()),
                key: None,
            },
            read: None,
        }
    }

    #[test]
    fn the_voted_items_come_from_every_section_in_number_order() {
        let items = voted_items(VOTED).expect("items");
        let expected = [
            (2, "Cut the panel".to_owned()),
            (3, "Cap the review".to_owned()),
            (4, "Drop the poll".to_owned()),
        ];
        assert_eq!(items, expected);
        let none = "# The voted list\n\nNone: the proposal proposes no change, and no review found anything.\n";
        assert_eq!(voted_items(none), Ok(Vec::new()));
        for (text, why) in [
            ("# Another\n", "does not start with"),
            ("# The voted list\n### x\n", "no item: ### x"),
            ("# The voted list\n### 1. a\n### 1. b\n", "item 1 twice"),
        ] {
            assert!(voted_items(text).expect_err(text).contains(why), "{text}");
        }
    }

    #[test]
    fn each_disposition_fault_is_named() {
        let items = [(1, "One".to_owned()), (2, "Two".to_owned())];
        let good = "1\ttaken\t-\t-\tyes\n";
        let missing = "no row for item 2";
        for (row, why) in [
            (String::new(), missing.to_owned()),
            (
                "1\ttaken\t-\t-\tno\n".to_owned(),
                format!("two rows for item 1; {missing}"),
            ),
            (
                "9\ttaken\t-\t-\tno\n".to_owned(),
                format!("item 9, which voted.md has not; {missing}"),
            ),
            (
                "2\tmaybe\t-\t-\tno\n".to_owned(),
                "item 2: `maybe` is no disposition: want taken, not taken or changed".to_owned(),
            ),
            (
                "2\tchanged\t-\t-\tno\n".to_owned(),
                "item 2: changed, with no `to`".to_owned(),
            ),
            (
                "2\tchanged\t \t-\tno\n".to_owned(),
                "item 2: changed, with no `to`".to_owned(),
            ),
            (
                "2\ttaken\tless\t-\tno\n".to_owned(),
                "item 2: a `to`, which only `changed` has".to_owned(),
            ),
            (
                format!("2\ttaken\t-\t{EARLIER}\tno\n"),
                format!("item 2: changes `{EARLIER}`, which is no `<audit id> <item number>`"),
            ),
            (
                "2\ttaken\t-\tlast 3\tno\n".to_owned(),
                "item 2: changes `last 3`, which is no `<audit id> <item number>`".to_owned(),
            ),
            (
                "2\ttaken\t-\t-\t\n".to_owned(),
                "item 2: no words".to_owned(),
            ),
            (
                "2\ttaken\t-\t-\t \\n\\t\n".to_owned(),
                "item 2: no words".to_owned(),
            ),
            (
                "2\ttaken\t-\t-\ta\\b\n".to_owned(),
                "item 2: words with an escape other than \\n, \\t and \\\\".to_owned(),
            ),
            (
                "2\ttaken\t-\t-\n".to_owned(),
                format!("a row of 4 columns, want 5: 2 taken - -; {missing}"),
            ),
        ] {
            let text = format!("{HEADER}{good}{row}");
            assert_eq!(dispositions(&text, &items), Err(why), "{row}");
        }
        let why = dispositions("1\ttaken\t-\t-\tyes\n", &items).expect_err("no header");
        assert!(why.starts_with("the header is not"), "{why}");
        assert_eq!(dispositions(HEADER, &[]), Ok(Vec::new()));
    }

    #[test]
    fn the_section_written_reads_back_with_its_words() {
        let rows = format!(
            "{HEADER}4\ttaken\t-\t{EARLIER} 3\t  this time\r\n2\tnot taken\t-\t-\ttoo dear\\nkeep it\\ta \\\\ b\n3\tchanged\tcap it at two\t-\t-\n"
        );
        let decisions = dispositions(&rows, &voted_items(VOTED).expect("items")).expect("rows");
        for forge in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let text = body(
                &facts(forge),
                "# P\n\nDo it.\n\n",
                VOTED,
                &decisions,
                "2026-12-14",
            )
            .expect("body");
            assert_eq!(
                text,
                format!(
                    "# P\n\nDo it.\n\n{}\n\n<!-- larch:audit-epic-run-decisions:start {AUDIT} -->\n## The operator's decisions (2026-12-14)\n\n2. not taken: Cut the panel\n   words: too dear\\nkeep it\\ta \\\\ b\n3. changed: Cap the review\n   to: cap it at two\n   words: -\n4. taken: Drop the poll\n   changes: {EARLIER} 3\n   words:   this time\n<!-- larch:audit-epic-run-decisions:end {AUDIT} -->",
                    VOTED.trim_end()
                )
            );
            let read = sections(&text);
            assert_eq!(read.len(), 1);
            let section = read[0].as_ref().expect("well formed");
            assert_eq!(
                (section.audit.as_str(), &section.decisions),
                (AUDIT, &decisions)
            );
        }
    }

    #[test]
    fn a_body_that_would_hide_or_forge_decisions_is_refused() {
        let items = voted_items("# The voted list\n### 1. One\n").expect("items");
        let voted = "# The voted list\n### 1. One\n";
        let decisions =
            dispositions(&format!("{HEADER}1\ttaken\t-\t-\tyes\n"), &items).expect("rows");
        let forged = format!(
            "<!-- larch:audit-epic-run-decisions:start {EARLIER} -->\n## The operator's decisions (2026-12-14)\n1. taken: x\n   words: -\n<!-- larch:audit-epic-run-decisions:end {EARLIER} -->"
        );
        // The real section's numbers and dispositions with other words, and a
        // fence that hides the real one.
        let own = forged.replace(EARLIER, AUDIT);
        let hiding = format!("{own}\n```");
        let facts = facts(ForgeKind::GitHub);
        for (proposal, decided) in [
            ("```\nopen", true),
            ("```\nopen", false),
            (&forged, true),
            (&forged, false),
            (&own, true),
            (&hiding, true),
        ] {
            let decided = if decided { &decisions[..] } else { &[] };
            let why = body(&facts, proposal, voted, decided, "2026-12-14").expect_err(proposal);
            assert!(why.contains("could not read the decisions back"), "{why}");
        }
        for voted in [format!("{voted}{hiding}"), format!("{voted}```\n")] {
            let why = body(&facts, "P", &voted, &decisions, "2026-12-14").expect_err(&voted);
            assert!(why.contains("could not read the decisions back"), "{why}");
        }
        // A fence the voted list would close is open all the same.
        let closing = format!("{voted}```\n");
        assert!(body(&facts, "```\nopen", &closing, &decisions, "2026-12-14").is_err());
        // An earlier section quoted in a closed fence is text.
        let quoted = format!("```\n{forged}\n```");
        assert!(body(&facts, &quoted, voted, &decisions, "2026-12-14").is_ok());
        // With nothing voted there is no section, since an empty one is malformed.
        let none = body(&facts, "P", "# The voted list\n", &[], "2026-12-14");
        assert_eq!(none, Ok("P\n\n# The voted list".to_owned()));
    }

    #[test]
    fn gitlab_runs_no_line_of_the_filed_text() {
        let voted = "# The voted list\n";
        let filed =
            |forge| body(&facts(forge), "/close it", voted, &[], "2026-12-14").expect("body");
        assert!(filed(ForgeKind::GitHub).starts_with("/close it\n"));
        assert!(filed(ForgeKind::GitLab).starts_with("\\/close it\n"));
        let said = "audit-epic-run filed what this epic's runs say to change in the skills: r u";
        let marker = Write::Link.marker(AUDIT);
        assert_eq!(
            link(&facts(ForgeKind::GitHub), "r", "u"),
            format!("{marker}\n/{said}")
        );
        assert_eq!(
            link(&facts(ForgeKind::GitLab), "r", "u"),
            format!("{marker}\n\\/{said}")
        );
    }

    #[test]
    fn the_size_is_counted_as_each_forge_counts_it() {
        assert_eq!(check_size(ForgeKind::GitHub, &"é".repeat(65_536)), Ok(()));
        assert_eq!(
            check_size(ForgeKind::GitHub, &"é".repeat(65_537)),
            Err(
                "the body has 65537 characters, over GitHub's limit of 65536: shorten the proposal"
                    .to_owned()
            )
        );
        assert_eq!(check_size(ForgeKind::GitLab, &"é".repeat(524_288)), Ok(()));
        assert_eq!(
            check_size(ForgeKind::GitLab, &"é".repeat(524_289)),
            Err(
                "the body has 1048578 bytes, over GitLab's limit of 1048576: shorten the proposal"
                    .to_owned()
            )
        );
    }

    #[test]
    fn an_intent_reads_back_and_a_comments_page_is_its_forges() {
        let intent = Intent {
            write: Write::Comment,
            target: "acme/audits#7".to_owned(),
            url: "https://forge.test/7".to_owned(),
        };
        let facts = facts(ForgeKind::GitHub);
        let text = intent.render(&facts);
        let title = title("acme/widgets#12");
        assert_eq!(
            text,
            format!(
                "write\tcomment\ntarget\tacme/audits#7\nurl\thttps://forge.test/7\ntitle\t{title}\nmarker\t<!-- larch:audit-epic-run-filing {AUDIT} comment -->\n"
            )
        );
        // The setting's case need not be the forge's.
        for place in ["acme/audits", "Acme/Audits"] {
            let read = Intent::parse(Write::Comment, &text, &facts, place);
            assert_eq!(read, Ok(intent.clone()));
        }
        assert_eq!(comment_url(ForgeKind::GitHub, "u", "5"), "u#issuecomment-5");
        let note = "gid://gitlab/Note/5";
        assert_eq!(comment_url(ForgeKind::GitLab, "u", note), "u#note_5");
    }

    #[test]
    fn an_intent_of_another_run_or_place_is_refused() {
        for forge in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let facts = facts(forge);
            let (mark, other) = match forge {
                ForgeKind::GitHub => ('#', '&'),
                ForgeKind::GitLab => ('&', '#'),
            };
            let good = [
                (Write::Item, "acme/audits".to_owned(), "-"),
                (Write::Comment, format!("acme/audits{mark}7"), "u"),
                (
                    Write::Comment,
                    format!("acme/audits{mark}{}", u64::MAX),
                    "u",
                ),
                (Write::Link, facts.epic.clone(), facts.url.as_str()),
            ];
            let text = |write, target: &str, url: &str| {
                let (target, url) = (target.to_owned(), url.to_owned());
                Intent { write, target, url }.render(&facts)
            };
            let parse = |write, text: &str| Intent::parse(write, text, &facts, "acme/audits");
            for (write, target, url) in &good {
                let good = text(*write, target, url);
                assert!(parse(*write, &good).is_ok(), "{good}");
                let name = write.name();
                for (from, to) in [
                    (format!("write\t{name}"), "write\tother".to_owned()),
                    ("title\t".to_owned(), "title\tNot ".to_owned()),
                    (AUDIT.to_owned(), EARLIER.to_owned()),
                ] {
                    let bad = good.replace(&from, &to);
                    assert_ne!(bad, good);
                    let why = parse(*write, &bad).expect_err(&bad);
                    assert!(why.starts_with("is not this run's"), "{why}");
                }
            }
            for (write, target, url) in [
                (Write::Item, "acme/others".to_owned(), "-"),
                (Write::Comment, format!("acme/others{mark}7"), "u"),
                (Write::Comment, format!("acme/audits/sub{mark}7"), "u"),
                (Write::Comment, format!("acme/audits{other}7"), "u"),
                (Write::Comment, format!("acme/audits{mark}x"), "u"),
                (Write::Comment, format!("acme/audits{mark}0"), "u"),
                (Write::Comment, format!("acme/audits{mark}07"), "u"),
                (Write::Comment, format!("acme/audits{mark}+7"), "u"),
                (Write::Link, format!("acme/widgets{mark}13"), &facts.url),
                (Write::Link, facts.epic.clone(), "https://forge.test/13"),
            ] {
                let bad = text(write, &target, url);
                assert!(parse(write, &bad).is_err(), "{bad}");
            }
        }
    }
}
