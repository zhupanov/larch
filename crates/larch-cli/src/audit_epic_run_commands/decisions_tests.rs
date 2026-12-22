//! `audit-epic-run decisions` against the in-memory forge, on both forges.

#[cfg(test)]
mod decisions_verb_tests {
    use super::super::{DecisionsArgs, read_decisions};
    use crate::implement_epic_commands::{Verb, binding::set_test_forge};
    use larch_core::{
        audit_epic_run::{Destination, RUN_FILE, RunFacts},
        implement_epic::forge::{AccessTier, Account, Comment, FailureKind, ForgeKind, RunForge},
    };
    use larch_test_support::FakeRunForge;
    use std::{fs, path::PathBuf, sync::Arc};

    const FORGES: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const PLACE: &str = "acme/audits";
    const TITLE: &str =
        "/audit-epic-run: acme/widgets#12: what its runs say to change in the skills";
    const FIRST: &str = "20261101T000000Z-00aa";
    const SECOND: &str = "20261102T000000Z-00bb";

    fn section(id: &str, items: &str) -> String {
        format!(
            "<!-- larch:audit-epic-run-decisions:start {id} -->\n## The operator's decisions (2026-11-02)\n\n{items}<!-- larch:audit-epic-run-decisions:end {id} -->\n"
        )
    }

    fn taken(id: &str) -> String {
        section(id, "1. taken: Cut the poll\n   words: -\n")
    }

    fn account(login: &str) -> Account {
        Account {
            id: login.to_owned(),
            login: login.to_owned(),
        }
    }

    struct World {
        kind: ForgeKind,
        forge: Arc<FakeRunForge>,
        run: tempfile::TempDir,
    }

    impl World {
        fn new(kind: ForgeKind) -> Self {
            Self::filed(
                kind,
                Destination {
                    place: Some(PLACE.to_owned()),
                    key: None,
                },
            )
        }

        fn filed(kind: ForgeKind, destination: Destination) -> Self {
            let forge = Arc::new(FakeRunForge::new(kind));
            let tiers = [
                ("op".to_owned(), AccessTier::Write),
                ("eve".to_owned(), AccessTier::Read),
            ];
            forge.state().tiers.insert(PLACE.to_owned(), tiers.into());
            set_test_forge(Some(forge.clone() as Arc<dyn RunForge>));
            let run = tempfile::tempdir().expect("run"); // lint-tempfile-dir: ok a disposable run directory per test
            let facts = RunFacts {
                audit: "20261213T101500Z-9f3a".to_owned(),
                epic: "acme/widgets#12".to_owned(),
                forge: kind,
                host: "forge.test".to_owned(),
                open: true,
                url: "-".to_owned(),
                title: "-".to_owned(),
                started: 0,
                larch: "-".to_owned(),
                dry_run: false,
                destination,
                read: None,
            };
            fs::write(run.path().join(RUN_FILE), facts.render()).expect("facts");
            Self { kind, forge, run }
        }

        fn item(&self, number: u32) -> String {
            let mark = if self.kind == ForgeKind::GitHub {
                '#'
            } else {
                '&'
            };
            format!("{PLACE}{mark}{number}")
        }

        fn add(&self, number: u32, title: &str, author: &str, body: &str) {
            let item = self.item(number);
            self.forge.add_issue(&item, title, body);
            let mut state = self.forge.state();
            state.issues.get_mut(&item).expect("item").author = Some(account(author));
        }

        fn comment(&self, number: u32, id: &str, author: &str, body: &str) {
            let comment = Comment {
                id: id.to_owned(),
                author: author.to_owned(),
                author_id: String::new(),
                trusted: false,
                body: body.to_owned(),
                created_at: String::new(),
                system: false,
            };
            let mut state = self.forge.state();
            let item = state.issues.get_mut(&self.item(number)).expect("item");
            item.comments.push(comment);
            drop(state);
        }

        fn file(&self) -> PathBuf {
            self.run.path().join("decisions.md")
        }

        fn read_with(&self, count: &str, pages: Option<&str>) -> Verb {
            let args = DecisionsArgs {
                run: self.run.path().to_path_buf(),
                count: count.to_owned(),
            };
            read_decisions(&args, |name| {
                assert_eq!(name, "LARCH_AUDIT_EPIC_RUN_DECISION_PAGES");
                pages.map(str::to_owned)
            })
        }

        /// The lines after `wrote`, and `decisions.md`.
        fn read(&self) -> (Vec<String>, String) {
            let outcome = self.read_with("5", None).expect("read");
            assert_eq!(outcome.lines[0], format!("wrote {}", self.file().display()));
            let text = fs::read_to_string(self.file()).expect("file");
            (outcome.lines[1..].to_vec(), text)
        }
    }

    impl Drop for World {
        fn drop(&mut self) {
            set_test_forge(None);
            // The fake logs every call that writes: this verb makes none.
            if !std::thread::panicking() {
                assert_eq!(self.forge.state().calls, Vec::<String>::new());
            }
        }
    }

    #[test]
    fn the_newest_come_first_and_a_later_change_marks_the_earlier_item() {
        for kind in FORGES {
            let world = World::new(kind);
            world.add(1, TITLE, "op", &taken(FIRST));
            world.add(
                2,
                TITLE,
                "op",
                "## What not to change\n\n1. taken: x\n   words: -\n",
            );
            world.add(3, TITLE, "op", &taken(SECOND));
            let change = format!(
                "4. not taken: Cut the poll\n   changes: {FIRST} 1\n   words: no\n5. taken: x\n   changes: {FIRST} 9\n   words: -\n"
            );
            world.comment(3, "77", "op", &section("20261103T000000Z-00cc", &change));
            let (lines, text) = world.read();
            let (new, old) = (world.item(3), world.item(1));
            assert_eq!(
                lines,
                [
                    format!("audits 2: {new} {old}"),
                    "not-counted 0".to_owned(),
                    format!("destination {PLACE}")
                ]
            );
            assert_eq!(
                text,
                format!(
                    "# What the latest audits decided\n\n## {new}: {TITLE} (open)\n\nhttps://forge.test/{new}\n\n### Audit {SECOND}, body, 2026-11-02\n\n1. taken: Cut the poll\n   words: -\n\n### Audit 20261103T000000Z-00cc, comment 77, 2026-11-02\n\n4. not taken: Cut the poll\n   changes: {FIRST} 1\n   words: no\n5. taken: x\n   changes: {FIRST} 9 (names no counted decision)\n   words: -\n\n## {old}: {TITLE} (open)\n\nhttps://forge.test/{old}\n\n### Audit {FIRST}, body, 2026-11-02\n\n1. taken: Cut the poll (changed by 20261103T000000Z-00cc, item 4)\n   words: -\n"
                )
            );
        }
    }

    #[test]
    fn a_section_a_stranger_wrote_or_edited_is_listed_apart() {
        for kind in FORGES {
            let world = World::new(kind);
            world.add(1, TITLE, "op", &taken(FIRST));
            world.add(
                2,
                TITLE,
                "op",
                &format!("{}{}", taken(FIRST), taken(SECOND)),
            );
            world.add(3, TITLE, "eve", &taken(FIRST));
            world.add(4, "Another title", "op", &taken(FIRST));
            world.add(
                5,
                TITLE,
                "op",
                "<!-- larch:audit-epic-run-decisions:start x -->",
            );
            world.add(6, TITLE, "op", &taken(FIRST));
            world.comment(1, "77", "op", &taken(SECOND));
            {
                let mut state = world.forge.state();
                let edits = vec![Some(account("op")), Some(account("eve"))];
                state.issues.get_mut(&world.item(2)).expect("item").edits = edits;
                state.issues.get_mut(&world.item(6)).expect("item").edits = vec![None];
                state
                    .comment_edits
                    .insert("77".to_owned(), vec![account("eve")]);
            }
            let (lines, text) = world.read();
            assert_eq!(lines[0], format!("audits 1: {}", world.item(1)));
            assert_eq!(lines[1], "not-counted 6");
            let edited = format!("edited by eve, who has no write access in {PLACE}");
            let comment = match kind {
                ForgeKind::GitHub => edited.as_str(),
                ForgeKind::GitLab => "its editors can't be read",
            };
            let expected = format!(
                "## Not counted\n\n- {}, body: its editors can't be read\n- {}, body: malformed: <!-- larch:audit-epic-run-decisions:start x -->\n- {}, body: authored by eve, who has no write access in {PLACE}\n- {}, body: {edited}\n- {}, body: {edited}\n- {}, comment 77: {comment}\n",
                world.item(6),
                world.item(5),
                world.item(3),
                world.item(2),
                world.item(2),
                world.item(1)
            );
            assert!(text.ends_with(&expected), "{text}");
        }
    }

    #[test]
    fn an_access_level_that_cannot_be_read_counts_nothing() {
        let world = World::new(ForgeKind::GitHub);
        world.add(1, TITLE, "op", &taken(FIRST));
        let failing = "destination_access".to_owned();
        world.forge.state().failing.insert(failing);
        let (lines, text) = world.read();
        assert_eq!(lines[..2], ["audits 0: none", "not-counted 1"]);
        assert!(text.contains("\nNone.\n"), "{text}");
        assert!(text.contains("body: access of op can't be read"), "{text}");
    }

    #[test]
    fn a_login_that_changed_hands_lends_no_access() {
        let world = World::new(ForgeKind::GitHub);
        for (number, id) in [(2, "1"), (1, "2")] {
            world.add(number, TITLE, "op", &taken(FIRST));
            let author = Account {
                id: id.to_owned(),
                login: "op".to_owned(),
            };
            let mut state = world.forge.state();
            let item = state.issues.get_mut(&world.item(number)).expect("item");
            item.author = Some(author);
            state.login_holders.insert("op".to_owned(), "1".to_owned());
        }
        let (lines, text) = world.read();
        assert_eq!(lines[0], format!("audits 1: {}", world.item(2)));
        let expected = format!("- {}, body: access of op can't be read\n", world.item(1));
        assert!(text.ends_with(&expected), "{text}");
    }

    #[test]
    fn the_count_and_the_page_setting_bound_the_read() {
        for kind in FORGES {
            let world = World::new(kind);
            for number in 1..=120 {
                world.add(number, "Other", "op", "");
            }
            world.add(10, TITLE, "op", &taken(FIRST));
            world.add(120, TITLE, "op", &taken(SECOND));
            let pages = |count: &str, setting: Option<&str>| {
                world.forge.state().audit_pages.clear();
                let lines = world.read_with(count, setting).expect("read").lines;
                (world.forge.state().audit_pages.len(), lines[1].clone())
            };
            let newest = format!("audits 1: {}", world.item(120));
            assert_eq!(pages("1", None), (1, newest.clone()));
            assert_eq!(pages("5", Some("1")), (1, newest));
            let both = format!("audits 2: {} {}", world.item(120), world.item(10));
            assert_eq!(pages("5", None), (3, both));
            for (count, setting, name) in [
                ("0", None, "--count"),
                ("two", None, "--count"),
                ("5", Some("x"), "LARCH_AUDIT_EPIC_RUN_DECISION_PAGES"),
            ] {
                let why = world.read_with(count, setting).expect_err(count);
                assert_eq!(why, format!("{name} must be a whole number above 0"));
            }
        }
    }

    #[test]
    fn with_no_destination_nothing_is_read() {
        let world = World::filed(
            ForgeKind::GitHub,
            Destination {
                place: None,
                key: Some("[larch-epics] epic_repo".to_owned()),
            },
        );
        let (lines, text) = world.read();
        assert_eq!(
            lines,
            ["audits 0: none", "not-counted 0", "destination none"]
        );
        assert!(text.ends_with(
            "\nNone: no destination is configured for github; set [larch-epics] epic_repo.\n"
        ));
        assert_eq!(
            world.forge.state().audit_pages,
            Vec::<Option<String>>::new()
        );
    }

    #[test]
    fn a_pull_request_with_an_audits_title_is_skipped() {
        let world = World::new(ForgeKind::GitHub);
        world.add(1, TITLE, "op", &taken(FIRST));
        let pull = world.item(1);
        world.forge.state().listed_pulls.insert(pull);
        assert_eq!(world.read().0[0], "audits 0: none");
    }

    #[test]
    fn a_refused_read_leaves_no_file() {
        for kind in FORGES {
            for operation in ["list_audit_items", "comments"] {
                let world = World::new(kind);
                world.add(1, TITLE, "op", &taken(FIRST));
                world.read();
                world
                    .forge
                    .script_refusal(operation, FailureKind::Denied, "no scope");
                let why = world.read_with("5", None).expect_err(operation);
                assert!(why.contains("no scope"), "{why}");
                assert!(!world.file().exists());
            }
        }
    }
}
