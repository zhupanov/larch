//! What `round-post`, `decide`, `round-adopt` and a fetch take for a step's
//! round files, and on which PR (#9786), on both fake forges.
#[cfg(test)]
mod publishing_tests {
    use super::super::{World, lines, names};
    use crate::implement_epic_commands::{
        DecideArgs, Outcome, RoundAdoptArgs, RoundArgs, RoundFetchArgs, RoundPostArgs,
        deciding::decide,
        round_files::{round, round_adopt, round_fetch, round_post},
    };
    use larch_core::implement_epic::{
        cost::cli::total_file_name,
        forge::{Comment, ForgeKind},
        inputs::{Inputs, PrInput},
        panel_pins::{Cli, Role},
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::{fs, path::PathBuf};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const HEAD: &str = "abcdef1abcdef1abcdef1abcdef1abcdef1abcde";
    const SECRET: &str = "a private line";

    /// Step `s1` of issue #2 with no PR in the table yet, as before its first
    /// hand-back, and three PRs: its own two, stacked and named for its issue,
    /// and one that only says `part of` it.
    fn world(kind: ForgeKind) -> (World, [String; 3]) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.run.write("protocol", "2\n").expect("protocol");
        world.forge.add_project(n.lib);
        let prs = [7, 8, 9].map(|number| format!("{}{}{number}", n.lib, n.change));
        for (pr, branch, base) in [
            (&prs[0], "2-lower", "main"),
            (&prs[1], "2-upper", "2-lower"),
            (&prs[2], "elsewhere", "main"),
        ] {
            world.forge.add_change(pr, branch, HEAD);
            let mut state = world.forge.state();
            let change = state.changes.get_mut(pr).expect("pr");
            base.clone_into(&mut change.base);
            "part of #2".clone_into(&mut change.description);
            drop(state);
        }
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{}#2", n.lib)));
        step.state = StepState::Review;
        let other = Step::new("s3", StepKind::Issue, Some(&format!("{}#3", n.lib)));
        world
            .run
            .save_table(&StateTable::new(vec![step, other]))
            .expect("table");
        (world, prs)
    }

    /// Record `prs` as `step`'s in the table, as its first hand-back does.
    fn record(world: &World, step: &str, prs: &[String]) {
        let mut table = world.run.table().expect("table");
        let row = table.get_mut(step).expect("step");
        row.mr = prs.to_vec();
        row.head = vec![HEAD.to_owned(); prs.len()];
        world.run.save_table(&table).expect("table");
    }

    fn dir(world: &World) -> PathBuf {
        world.run.step_dir("s1").expect("step dir")
    }

    fn write(world: &World, file: &str, text: &str) {
        fs::write(dir(world).join(file), text).expect(file);
    }

    fn post(world: &World, pr: &str, file: &str) -> Result<Outcome, String> {
        round_post(&RoundPostArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            file: file.to_owned(),
            what: Some("a round file".to_owned()),
            pr: Some(pr.to_owned()),
        })
    }

    fn reserve(world: &World, prs: &[String]) -> Result<Outcome, String> {
        round(&RoundArgs {
            dir: None,
            run: Some(world.run.dir.clone()),
            step: Some("s1".to_owned()),
            prs: prs.to_vec(),
        })
    }

    fn fetch(world: &World, prs: &[String]) -> Result<Outcome, String> {
        round_fetch(&RoundFetchArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: prs.to_vec(),
        })
    }

    /// Every comment on any PR.
    fn comments(world: &World) -> usize {
        let state = world.forge.state();
        state.changes.values().map(|pr| pr.comments.len()).sum()
    }

    // Acceptance 1.
    #[test]
    fn a_private_unknown_linked_or_malformed_file_is_not_posted() {
        let malformed = [
            ("findings-1.md", "free text\n"),
            ("findings-1-codex.md", "free text\n"),
            ("triage-1.md", "free text\n"),
            ("discuss-1-1.md", "free text\n"),
            ("vote-1-1-codex.md", "free text\n"),
            ("outage-1-1.md", "outage 1 opus due\n"),
            ("answers-1.md", "## 1. perhaps\n"),
            ("decisions-1.md", "## 1. fixed in abcdef1\n"),
            ("decided-1.md", "free text\n"),
            ("after-1.md", "after: 1\n"),
            ("exhausted-2.md", "after: 1\n"),
            ("session-codex.md", "019ae1c2-session\nfree text\n"),
            ("usage-review-1-codex-1-0123456789ab.md", "free text\n"),
            ("inputs-1.md", "free text\n"),
        ];
        let unknown = [
            "log.md",
            "handback.md",
            "brief-own.md",
            "notes.md",
            "findings-01.md",
            "findings-1-gemini.md",
            "discuss-1-3.md",
            "vote-1-1-mallory.md",
            "session-codex-0.md",
            "usage-review-1-codex-1-ab12.md",
            "../s3/findings-1.md",
        ];
        for kind in KINDS {
            let (world, prs) = world(kind);
            record(&world, "s1", &prs[..2]);
            let refused = |file: &str| {
                let why = post(&world, &prs[0], file).expect_err(file);
                assert!(why.contains(file), "{why}");
                assert!(!why.contains(SECRET) && !why.contains("free text"), "{why}");
            };
            for file in unknown {
                if !file.contains('/') {
                    write(&world, file, SECRET);
                }
                refused(file);
            }
            for (file, text) in malformed {
                write(&world, file, text);
                refused(file);
                let path = dir(&world).join(file);
                assert_eq!(fs::read_to_string(&path).expect(file), text);
                fs::remove_file(path).expect("removed");
            }
            #[cfg(unix)]
            {
                let list = "## 1. blocking: a\n";
                write(&world, "log.md", list);
                std::os::unix::fs::symlink("log.md", dir(&world).join("findings-1-codex.md"))
                    .expect("symlink");
                refused("findings-1-codex.md");
            }
            fs::create_dir(dir(&world).join("findings-3-codex.md")).expect("directory");
            refused("findings-3-codex.md");
            assert_eq!(comments(&world), 0);
        }
    }

    // Acceptance 1 and 2.
    #[test]
    fn a_valid_file_goes_on_no_pr_but_the_steps_first() {
        let list = "## 1. blocking: a\n";
        for kind in KINDS {
            // Before the first hand-back, and with the PRs in the table.
            for handed_back in [false, true] {
                let (world, prs) = world(kind);
                record(&world, "s3", &prs[2..]);
                write(&world, "findings-1-codex.md", list);
                if handed_back {
                    record(&world, "s1", &prs[..2]);
                }
                for pr in &prs[1..] {
                    post(&world, pr, "findings-1-codex.md").expect_err("not its first PR");
                }
                assert_eq!(comments(&world), 0);
                post(&world, &prs[0], "findings-1-codex.md").expect("its first PR");
                assert_eq!(comments(&world), 1);
            }
        }
    }

    /// Acceptance 2: a call that names a foreign PR throughout reserves no
    /// round, and a reservation an earlier larch made with it shows nothing.
    #[test]
    fn a_reservation_with_a_foreign_pr_redirects_nothing() {
        for kind in KINDS {
            let (world, prs) = world(kind);
            let foreign = &prs[2..];
            reserve(&world, foreign).expect_err("a foreign PR");
            fetch(&world, foreign).expect_err("a foreign PR");
            assert!(!dir(&world).join("round-1").exists());
            write(&world, "findings-1-codex.md", "## 1. blocking: a\n");
            write(
                &world,
                "round-1",
                &format!("2026-12-01T00:00:00Z\t{}\n", prs[2]),
            );
            let why = post(&world, &prs[2], "findings-1-codex.md").expect_err("foreign");
            assert!(why.contains("is not shown to be step s1's"), "{why}");
            // The sources differ, so neither is taken.
            let why = post(&world, &prs[0], "findings-1-codex.md").expect_err("conflict");
            assert!(why.contains(&prs[2]) && why.contains("hand back"), "{why}");
            assert_eq!(comments(&world), 0);
            // The table settles it.
            record(&world, "s1", &prs[..2]);
            post(&world, &prs[0], "findings-1-codex.md").expect("posted");
        }
    }

    // Acceptance 2.
    #[test]
    fn a_decision_and_an_adoption_keep_to_the_steps_first_pr() {
        for kind in KINDS {
            let (world, prs) = world(kind);
            record(&world, "s1", &prs[..2]);
            write(&world, "findings-1-codex.md", "## 1. blocking: a\n");
            for pr in &prs[1..] {
                let adopted = round_adopt(&RoundAdoptArgs {
                    run: world.run.dir.clone(),
                    step: "s1".to_owned(),
                    pr: pr.clone(),
                    file: "findings-1-codex.md".to_owned(),
                });
                let why = adopted.expect_err("not its first PR");
                assert!(why.contains("is not step s1's first PR"), "{why}");
                let decided = decide(&DecideArgs {
                    dir: dir(&world),
                    round: 1,
                    finding: 1,
                    why: "so".to_owned(),
                    pr: Some(pr.clone()),
                });
                decided.expect_err("not its first PR");
            }
            assert!(!dir(&world).join("decided-1.md").exists());
            assert_eq!(comments(&world), 0);
        }
    }

    /// A step's files of every kind, each made from those before it.
    fn every_file(pr: &str) -> Vec<(String, String)> {
        let total = "019ae1c2-thread\t12\t4\t0\t3\t0";
        let inputs = Inputs {
            step: "s1".to_owned(),
            round: 5,
            role: "review".to_owned(),
            panel: vec!["codex".to_owned()],
            prs: vec![PrInput {
                reference: pr.to_owned(),
                head: HEAD.to_owned(),
                base: "main".to_owned(),
                source_project: "a/lib".to_owned(),
                source_branch: "2-lower".to_owned(),
                target: "main".to_owned(),
                target_revision: HEAD.to_owned(),
                merge_commit: "-".to_owned(),
                merged: false,
            }],
            ..Inputs::default()
        };
        let own = |file: &str, text: &str| (file.to_owned(), text.to_owned());
        vec![
            own(
                "findings-1-codex.md",
                &format!("heads: {HEAD}\n## 1. blocking: one\nsrc/a.rs:1\n"),
            ),
            own(
                "findings-1-cursor.md",
                &format!("heads: {HEAD}\nresult: none\n"),
            ),
            own(
                "triage-1.md",
                &format!(
                    "heads: {HEAD}\nreviewers: codex cursor\n\n## 1. accepted: one\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): guard it\nwhy: so\n"
                ),
            ),
            own(
                "findings-1.md",
                &format!(
                    "heads: {HEAD}\n## 1. blocking: one\nsrc/a.rs:1\nwhy\nFix 1a: guard it\nsettled: accepted\n"
                ),
            ),
            own("decisions-1.md", ""),
            own("answers-1.md", "## 1. fixed in abcdef1\n"),
            own("discuss-2-1.md", "## 1. one\nfix 1a (codex-1): guard it\n"),
            own("vote-2-1-owner.md", "## 1. keep: yes\nseverity: blocking\n"),
            own("vote-2-1-codex.md", "none: codex timed out\n"),
            own(
                "outage-2-1.md",
                "outage 1 fix\nitems: 1\ncodex: timed out twice\nopus: not logged in\n",
            ),
            // A check of the substitute of the reviewer it names.
            own(
                "findings-3-codex.md",
                &format!("heads: {HEAD}\nchecked by: opus\nsettled: 1\nlater: none\n"),
            ),
            own("after-3.md", "after: 1\n"),
            own("exhausted-4.md", "exhausted: 3\n"),
            own("decided-4.md", "## 1. the issue rules it out\n"),
            own("session-codex.md", "019ae1c2-session\n"),
            own("session-codex-1.md", "019ae1c3-session\n"),
            (
                total_file_name(Role::Review, "1", 1, None, total),
                format!("{total}\n"),
            ),
            (
                total_file_name(Role::Discuss, "2-1", 2, None, total),
                format!("{total}\n"),
            ),
            (
                total_file_name(Role::Check, "3", 1, Some(Cli::Cursor), total),
                format!("{total}\n"),
            ),
            (Inputs::file(5), inputs.text()),
        ]
    }

    /// Acceptance 3 and 4: each kind is posted before the table has the
    /// step's PRs, with an existing reservation, and fetched back whole.
    #[test]
    fn every_kind_is_posted_before_the_first_hand_back_and_fetched_back() {
        for kind in KINDS {
            let (world, prs) = world(kind);
            write(
                &world,
                "round-1",
                &format!("2026-12-01T00:00:00Z\t{}\n", prs[..2].join(",")),
            );
            let files = every_file(&prs[0]);
            for (file, text) in &files {
                write(&world, file, text);
                assert_eq!(
                    lines(post(&world, &prs[0], file)),
                    [format!("posted {} {file}", prs[0])]
                );
            }
            assert_eq!(comments(&world), files.len());
            for (file, _) in &files {
                fs::remove_file(dir(&world).join(file)).expect(file);
            }
            lines(fetch(&world, &prs[..2]));
            for (file, text) in &files {
                assert_eq!(
                    &fs::read_to_string(dir(&world).join(file)).expect(file),
                    text,
                    "{file}"
                );
            }
        }
    }

    /// Acceptance 4: neither a comment on a foreign PR nor another step's, nor
    /// one naming a private file, reaches the step's directory.
    #[test]
    fn a_foreign_comment_changes_no_local_file() {
        for kind in KINDS {
            let (world, prs) = world(kind);
            record(&world, "s1", &prs[..2]);
            let local = "## 1. blocking: local\n";
            write(&world, "findings-1-codex.md", local);
            write(&world, "log.md", SECRET);
            let place = |pr: &str, step: &str, file: &str| {
                let body = format!(
                    "<!-- implement-epic:{step}:{file} -->\nA round file.\n\n````text\n## 1. blocking: foreign\n````\n"
                );
                let mut state = world.forge.state();
                state.next_number += 1;
                let id = state.next_number.to_string();
                let comments = &mut state.changes.get_mut(pr).expect("pr").comments;
                comments.push(Comment {
                    id,
                    author: "run-bot".to_owned(),
                    author_id: String::new(),
                    trusted: true,
                    body,
                    created_at: String::new(),
                    system: false,
                });
                drop(state);
            };
            place(&prs[2], "s1", "findings-1-codex.md");
            place(&prs[0], "s3", "findings-1-codex.md");
            place(&prs[0], "s1", "log.md");
            fetch(&world, &prs[2..]).expect_err("a foreign PR");
            lines(fetch(&world, &[]));
            let read = |file: &str| fs::read_to_string(dir(&world).join(file)).expect(file);
            assert_eq!(read("findings-1-codex.md"), local);
            assert_eq!(read("log.md"), SECRET);
        }
    }
}
