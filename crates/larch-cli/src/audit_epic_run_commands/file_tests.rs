//! `audit-epic-run file` against the in-memory forge, on both forges.

#[cfg(test)]
mod file_verb_tests {
    use super::super::{
        DecisionsArgs,
        file::{FileArgs, file},
        read_decisions,
    };
    use crate::implement_epic_commands::binding::set_test_forge;
    use larch_core::{
        audit_epic_run::{Destination, RUN_FILE, RunFacts},
        implement_epic::forge::{AccessTier, ForgeKind, RunForge},
    };
    use larch_test_support::{CallHook, FakeRunForge};
    use std::{fs, sync::Arc};

    const FORGES: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const PLACE: &str = "acme/audits";
    const AUDIT: &str = "20261213T101500Z-9f3a";
    const EARLIER: &str = "20261201T101500Z-4c2e";
    const VOTED: &str = "# The voted list\n\n## Included\n### 1. Cap the review\n\n## Undecided: for the person\n### 2. Drop the poll\n";
    const ROWS: &str = "item\tdisposition\tto\tchanges\twords\n1\tchanged\tcap it at two\t-\ttwo is\\nenough\n2\tnot taken\t-\t20261201T101500Z-4c2e 3\tno\n";

    struct World {
        kind: ForgeKind,
        forge: Arc<FakeRunForge>,
        run: tempfile::TempDir,
        epic: String,
        title: String,
    }

    impl World {
        fn new(kind: ForgeKind) -> Self {
            let forge = Arc::new(FakeRunForge::new(kind));
            let mark = if kind == ForgeKind::GitHub { '#' } else { '&' };
            let epic = format!("acme/widgets{mark}12");
            forge.add_issue(&epic, "An epic", "");
            let tiers = [("run-bot".to_owned(), AccessTier::Write)];
            forge.state().tiers.insert(PLACE.to_owned(), tiers.into());
            set_test_forge(Some(forge.clone() as Arc<dyn RunForge>));
            let run = tempfile::tempdir().expect("run"); // lint-tempfile-dir: ok a disposable run directory per test
            let title =
                format!("/audit-epic-run: {epic}: what its runs say to change in the skills");
            let world = Self {
                kind,
                forge,
                run,
                epic,
                title,
            };
            world.start(|_| {});
            world.write("proposal.md", "# Proposal\n\nCap it.\n");
            world.write("voted.md", VOTED);
            world.write("dispositions.tsv", ROWS);
            world
        }

        fn start(&self, change: impl FnOnce(&mut RunFacts)) {
            let mut facts = RunFacts {
                audit: AUDIT.to_owned(),
                epic: self.epic.clone(),
                forge: self.kind,
                host: "forge.test".to_owned(),
                open: true,
                url: format!("https://forge.test/{}", self.epic),
                title: "-".to_owned(),
                started: 0,
                larch: "-".to_owned(),
                dry_run: false,
                destination: Destination {
                    place: Some(PLACE.to_owned()),
                    key: None,
                },
                read: None,
            };
            change(&mut facts);
            self.write(RUN_FILE, &facts.render());
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.run.path().join(name), text).expect(name);
        }

        fn item(&self, number: u64) -> String {
            let mark = if self.kind == ForgeKind::GitHub {
                '#'
            } else {
                '&'
            };
            format!("{PLACE}{mark}{number}")
        }

        fn file(&self) -> Result<(Vec<String>, u8), String> {
            let run = self.run.path();
            file(&FileArgs {
                run: run.to_path_buf(),
                proposal: run.join("proposal.md"),
                dispositions: run.join("dispositions.tsv"),
            })
            .map(|outcome| (outcome.lines, outcome.code))
        }

        fn calls(&self) -> Vec<String> {
            self.forge.state().calls.clone()
        }

        fn comment_url(&self, reference: &str, id: &str) -> String {
            let anchor = if self.kind == ForgeKind::GitHub {
                "issuecomment-"
            } else {
                "note_"
            };
            format!("https://forge.test/{reference}#{anchor}{id}")
        }

        /// The id and body of the only comment on `reference`.
        fn comment(&self, reference: &str) -> (String, String) {
            let state = self.forge.state();
            let comments = state.issues[reference].comments.clone();
            drop(state);
            assert_eq!(comments.len(), 1, "{reference}");
            (comments[0].id.clone(), comments[0].body.clone())
        }

        fn linked(&self) -> String {
            let (id, _) = self.comment(&self.epic);
            format!(
                "linked\t{0}\t{1}",
                self.epic,
                self.comment_url(&self.epic, &id)
            )
        }

        /// A refusal, which wrote nothing to the forge.
        fn refused(&self) -> String {
            let why = self.file().expect_err("refused");
            assert_eq!(self.calls(), Vec::<String>::new());
            assert!(!self.run.path().join("filing").exists());
            why
        }
    }

    impl Drop for World {
        fn drop(&mut self) {
            set_test_forge(None);
        }
    }

    #[test]
    fn a_first_filing_makes_the_item_and_links_it() {
        for kind in FORGES {
            let world = World::new(kind);
            let (lines, code) = world.file().expect("filed");
            let item = world.item(101);
            let filed = format!("filed\t{item}\thttps://forge.test/{item}");
            assert_eq!((lines, code), (vec![filed, world.linked()], 0));
            assert_eq!(
                world.calls(),
                [
                    format!("create-item {item}"),
                    format!("comment {}", world.epic)
                ]
            );
            let state = world.forge.state();
            let made = state.issues[&item].clone();
            drop(state);
            assert_eq!((&made.title, made.parent), (&world.title, None));
            let start = format!(
                "<!-- larch:audit-epic-run-filing {AUDIT} item -->\n# Proposal\n\nCap it.\n\n{}\n\n<!-- larch:audit-epic-run-decisions:start {AUDIT} -->\n",
                VOTED.trim_end()
            );
            assert!(made.body.starts_with(&start), "{}", made.body);
            let slash = if kind == ForgeKind::GitHub {
                "/"
            } else {
                "\\/"
            };
            assert_eq!(
                world.comment(&world.epic).1,
                format!(
                    "<!-- larch:audit-epic-run-filing {AUDIT} link -->\n{slash}audit-epic-run filed what this epic's runs say to change in the skills: {item} https://forge.test/{item}"
                )
            );
        }
    }

    #[test]
    fn a_later_audit_counts_the_filed_decisions() {
        for kind in FORGES {
            let world = World::new(kind);
            world.file().expect("filed");
            let args = DecisionsArgs {
                run: world.run.path().to_path_buf(),
                count: "5".to_owned(),
            };
            let lines = read_decisions(&args, |_| None).expect("read").lines;
            assert_eq!(
                lines[1..3],
                [
                    format!("audits 1: {}", world.item(101)),
                    "not-counted 0".to_owned()
                ]
            );
            let text = fs::read_to_string(world.run.path().join("decisions.md")).expect("file");
            let items = format!(
                "1. changed: Cap the review\n   to: cap it at two\n   words: two is\\nenough\n2. not taken: Drop the poll\n   changes: {EARLIER} 3 (names no counted decision)\n   words: no\n"
            );
            assert!(text.ends_with(&items), "{text}");
            assert!(
                text.contains(&format!("### Audit {AUDIT}, body, ")),
                "{text}"
            );
        }
    }

    #[test]
    fn the_open_item_with_the_lowest_number_gets_a_comment() {
        for kind in FORGES {
            let world = World::new(kind);
            for number in [3, 7, 20] {
                world.forge.add_issue(&world.item(number), &world.title, "");
            }
            let other = format!("{} too", world.title);
            world.forge.add_issue(&world.item(2), &other, "");
            let closed = world.item(3);
            world
                .forge
                .state()
                .issues
                .get_mut(&closed)
                .expect("item")
                .open = false;
            let (lines, code) = world.file().expect("filed");
            let item = world.item(7);
            let (id, body) = world.comment(&item);
            let url = world.comment_url(&item, &id);
            assert_eq!(
                (lines, code),
                (vec![format!("commented\t{item}\t{url}"), world.linked()], 0)
            );
            assert!(body.starts_with(&format!(
                "<!-- larch:audit-epic-run-filing {AUDIT} comment -->\n# Proposal\n"
            )));
            assert!(
                world
                    .comment(&world.epic)
                    .1
                    .ends_with(&format!(": {item} {url}"))
            );
        }
    }

    #[test]
    fn a_lost_reply_is_found_by_its_marker_and_nothing_is_sent_twice() {
        for kind in FORGES {
            // The last number is over `u32::MAX`, which a forge's may be.
            for number in [None, Some(7), Some(4_294_967_296)] {
                let world = World::new(kind);
                if let Some(number) = number {
                    world.forge.add_issue(&world.item(number), &world.title, "");
                }
                let open = number.is_some();
                let write = if open { "comment" } else { "item" };
                world.forge.state().landed_refusals = 1;
                let (lines, code) = world.file().expect("lost");
                assert_eq!((lines.len(), code), (1, 1));
                assert!(
                    lines[0].starts_with(&format!("failed {write} rejected: ")),
                    "{lines:?}"
                );
                assert_eq!(world.calls().len(), 1);
                // The rerun finds the first write, and loses the link's reply.
                world.forge.state().landed_refusals = 1;
                let (lines, code) = world.file().expect("link lost");
                assert_eq!((lines.len(), code), (2, 1));
                assert!(lines[1].starts_with("failed link rejected: "), "{lines:?}");
                assert_eq!(world.calls().len(), 2);
                let first = lines[0].clone();
                let verb = if open { "commented" } else { "filed" };
                assert!(first.starts_with(&format!("{verb}\t")), "{first}");
                let done = (vec![first, world.linked()], 0);
                assert_eq!(world.file(), Ok(done.clone()));
                // With everything done, not even a read is needed.
                set_test_forge(None);
                assert_eq!(world.file(), Ok(done));
                assert_eq!(world.calls().len(), 2);
            }
        }
    }

    #[test]
    fn a_write_the_forge_never_took_is_sent_by_the_rerun() {
        for kind in FORGES {
            let world = World::new(kind);
            let fail = |operation: &str| {
                let failing = operation.to_owned();
                world.forge.state().fail_times.insert(failing, 1);
            };
            fail("create_audit_item");
            let (lines, code) = world.file().expect("failed");
            let why = "failed item failed: create_audit_item returned 502";
            assert_eq!((lines, code), (vec![why.to_owned()], 1));
            // An item opened since doesn't change the intent's choice.
            world.forge.add_issue(&world.item(7), &world.title, "");
            fail("post_comment");
            let (lines, code) = world.file().expect("link failed");
            assert_eq!(lines[1], "failed link failed: post_comment returned 502");
            assert!(lines[0].starts_with("filed\t") && code == 1, "{lines:?}");
            assert_eq!(world.file().expect("done").1, 0);
            assert_eq!(world.calls().len(), 2);
        }
    }

    #[test]
    fn a_run_that_may_not_file_is_refused() {
        for (kind, key) in [
            (ForgeKind::GitHub, "[larch-epics] epic_repo"),
            (ForgeKind::GitLab, "[larch-epics] epic_group_url"),
        ] {
            let world = World::new(kind);
            world.start(|facts| {
                facts.destination = Destination {
                    place: None,
                    key: Some(key.to_owned()),
                };
            });
            let why = format!("no destination for {}: set {key}", kind.as_str());
            assert_eq!(world.refused(), why);
            world.start(|facts| facts.dry_run = true);
            assert_eq!(
                world.refused(),
                "the audit is a dry run, which files nothing"
            );
            world.start(|facts| facts.epic = String::new());
            assert!(world.refused().ends_with("run.tsv names no epic"));
            fs::remove_file(world.run.path().join(RUN_FILE)).expect("no run");
            assert!(
                world
                    .refused()
                    .contains("has no run.tsv: run larch audit-epic-run start")
            );
        }
    }

    #[test]
    fn a_fault_in_a_file_or_a_body_over_the_limit_is_refused() {
        for kind in FORGES {
            let world = World::new(kind);
            world.write("dispositions.tsv", ROWS.rsplit_once("2\t").expect("rows").0);
            assert!(
                world
                    .refused()
                    .ends_with("dispositions.tsv: no row for item 2")
            );
            world.write("dispositions.tsv", ROWS);
            world.write("proposal.md", "```\nopen\n");
            assert!(
                world
                    .refused()
                    .contains("could not read the decisions back")
            );
            let over = match kind {
                ForgeKind::GitHub => "é".repeat(65_536),
                ForgeKind::GitLab => "é".repeat(524_288),
            };
            world.write("proposal.md", &over);
            let why = world.refused();
            let limit = match kind {
                ForgeKind::GitHub => "characters, over GitHub's limit of 65536",
                ForgeKind::GitLab => "bytes, over GitLab's limit of 1048576",
            };
            assert!(why.contains(limit), "{why}");
            world.write("proposal.md", " \n");
            assert!(world.refused().ends_with("proposal.md is empty"));
            fs::remove_file(world.run.path().join("proposal.md")).expect("removed");
            assert!(world.refused().contains("proposal.md: "));
        }
    }

    #[test]
    fn an_account_without_write_access_files_nothing() {
        for kind in FORGES {
            let world = World::new(kind);
            let tier = |tier| {
                let tiers = [("run-bot".to_owned(), tier)].into();
                world.forge.state().tiers.insert(PLACE.to_owned(), tiers);
            };
            tier(AccessTier::Read);
            assert_eq!(
                world.refused(),
                format!(
                    "run-bot has no write access in {PLACE}, so no later audit would count its decisions"
                )
            );
            tier(AccessTier::Write);
            for operation in ["current_user", "destination_access"] {
                let failing = operation.to_owned();
                world.forge.state().fail_times.insert(failing, 1);
                assert!(world.refused().contains("can't be read"), "{operation}");
            }
        }
    }

    #[test]
    fn a_link_alone_is_refused_once_write_access_is_lost() {
        for kind in FORGES {
            let world = World::new(kind);
            let failing = "post_comment".to_owned();
            world.forge.state().fail_times.insert(failing, 1);
            assert_eq!(world.file().expect("link failed").1, 1);
            let calls = world.calls();
            let tier = |tier| {
                let tiers = [("run-bot".to_owned(), tier)].into();
                world.forge.state().tiers.insert(PLACE.to_owned(), tiers);
            };
            tier(AccessTier::Read);
            let why = world.file().expect_err("refused");
            assert!(why.contains("run-bot has no write access"), "{why}");
            assert_eq!(world.calls(), calls);
            tier(AccessTier::Write);
            assert_eq!(world.file().expect("linked").1, 0);
        }
    }

    #[test]
    fn an_intent_that_is_not_the_runs_writes_nothing() {
        for kind in FORGES {
            for (operation, write, target) in [
                ("create_audit_item", "item", PLACE),
                ("post_comment", "link", "acme/widgets"),
            ] {
                let world = World::new(kind);
                let failing = operation.to_owned();
                world.forge.state().fail_times.insert(failing, 1);
                assert_eq!(world.file().expect("failed").1, 1);
                let calls = world.calls();
                let name = format!("filing/{write}.intent");
                let text = fs::read_to_string(world.run.path().join(&name)).expect("intent");
                let stale = text.replace(&format!("target\t{target}"), "target\tacme/elsewhere");
                assert_ne!(stale, text);
                world.write(&name, &stale);
                let why = world.file().expect_err("refused");
                assert!(why.contains("is not this run's"), "{why}");
                assert_eq!(world.calls(), calls);
            }
            // A stale link intent stops the first write too.
            let world = World::new(kind);
            fs::create_dir(world.run.path().join("filing")).expect("filing");
            world.write("filing/link.intent", "target\tacme/widgets#13\nurl\tu\n");
            assert!(
                world
                    .file()
                    .expect_err("refused")
                    .contains("not this run's")
            );
            assert_eq!(world.calls(), Vec::<String>::new());
        }
    }

    #[test]
    fn a_retry_during_a_retrys_write_sends_nothing() {
        for kind in FORGES {
            let world = World::new(kind);
            for operation in ["create_audit_item", "post_comment"] {
                // An intent with no result, whose marker isn't there.
                let failing = operation.to_owned();
                world.forge.state().fail_times.insert(failing, 1);
                assert_eq!(world.file().expect("failed").1, 1);
                let sent = world.calls().len();
                let run = world.run.path().to_path_buf();
                let forge = world.forge.clone() as Arc<dyn RunForge>;
                let overlap = move || {
                    set_test_forge(Some(forge));
                    let why = file(&FileArgs {
                        proposal: run.join("proposal.md"),
                        dispositions: run.join("dispositions.tsv"),
                        run,
                    })
                    .map(|outcome| outcome.lines)
                    .expect_err("refused");
                    assert!(why.contains("is at work"), "{why}");
                };
                let hook = CallHook(Box::new(move || {
                    std::thread::spawn(overlap).join().expect("overlap");
                }));
                let mut state = world.forge.state();
                state.before.insert(operation.to_owned(), hook);
                if operation == "create_audit_item" {
                    // Stop before the link, which is the next round's.
                    state.fail_times.insert("post_comment".to_owned(), 1);
                }
                drop(state);
                world.file().expect("retried");
                assert!(world.forge.state().before.is_empty(), "{operation}");
                assert_eq!(world.calls().len(), sent + 1, "{operation}");
            }
            assert_eq!(world.file().expect("done").1, 0);
            assert_eq!(world.calls().len(), 2);
        }
    }

    #[test]
    fn an_empty_vote_files_the_proposal_with_no_decisions() {
        for kind in FORGES {
            let world = World::new(kind);
            world.write("voted.md", "# The voted list\n\nNone: nothing.\n");
            world.write(
                "dispositions.tsv",
                "item\tdisposition\tto\tchanges\twords\n",
            );
            assert_eq!(world.file().expect("filed").1, 0);
            let body = world.forge.state().issues[&world.item(101)].body.clone();
            assert!(
                body.ends_with("\n\n# The voted list\n\nNone: nothing."),
                "{body}"
            );
        }
    }
}
