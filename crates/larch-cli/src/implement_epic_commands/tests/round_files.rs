//! Protocol 2's round files on a PR (#9178) on both fake forges: posting,
//! trust in the run's own account, which comment of a name counts, every PR
//! of the step, reservations under the round lock, the review cap; and
//! protocol 1's version-58 verbs on the version-58 fixture.
#[cfg(test)]
mod round_files_tests {
    use super::super::{
        World, block_on, lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names,
    };
    use crate::implement_epic_commands::{
        Outcome, RoundAdoptArgs, RoundArgs, RoundFetchArgs, RoundPostArgs, Run, SettleArgs,
        WaitingAddArgs,
        binding::{Pace, set_test_forge},
        bindings::set_test_var,
        looping::record_answer,
        posting,
        publishing::establish,
        round_files::{
            RoundLock, post_and_adopt, read_carried, round, round_adopt, round_count, round_fetch,
            round_post, round_review, set_test_before_lock, trusted_files, write_carried,
        },
        steps::{settle, waiting_add},
        waitlist::ask_once,
    };
    use larch_core::implement_epic::{
        cost::cli::total_file_name,
        forge::{Account, Comment, FailureKind, ForgeKind, RunForge},
        inputs::{Inputs, PrInput},
        panel_pins::Role,
        rounds::{compose_comment, compose_protocol_two_comment, parse_comment},
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_core::{hex_lower, redact_issue_text_outbound};
    use larch_test_support::CallHook;
    use sha2::{Digest as _, Sha256};
    use std::{
        fs,
        path::PathBuf,
        sync::{
            Arc, Barrier,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// A Codex thread's total, as its file holds it.
    const TOTAL: &str = "019ae1c2-thread\t12\t4\t0\t3\t0";

    /// A protocol-2 world with step `s1` on one PR; returns it, that PR, and a
    /// second PR of the step the state does not list.
    fn world(kind: ForgeKind) -> (World, String, String) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.run.write("protocol", "2\n").expect("protocol");
        world.forge.add_project(n.lib);
        let first = format!("{}{}7", n.lib, n.change);
        let second = format!("{}{}8", n.lib, n.change);
        world.forge.add_change(&first, "one", "abcdef1");
        world.forge.add_change(&second, "two", "abcdef2");
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{}#2", n.lib)));
        step.state = StepState::Review;
        step.mr = vec![first.clone()];
        step.head = vec!["abcdef1".to_owned()];
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        (world, first, second)
    }

    /// Name `pr`'s branch for the step's issue, which its description confirms.
    fn made_for_the_issue(world: &World, pr: &str) {
        let mut state = world.forge.state();
        let change = state.changes.get_mut(pr).expect("pr");
        "2-more".clone_into(&mut change.branch);
        "part of #2".clone_into(&mut change.description);
        drop(state);
    }

    fn dir(world: &World) -> PathBuf {
        world.run.step_dir("s1").expect("step dir")
    }

    /// A marked comment on `pr` by `author`, with the next comment id.
    fn comment(world: &World, pr: &str, author: &str, file: &str, content: &str) {
        let mut state = world.forge.state();
        state.next_number += 1;
        let id = state.next_number.to_string();
        state
            .changes
            .get_mut(pr)
            .expect("pr")
            .comments
            .push(Comment {
                id,
                author: author.to_owned(),
                author_id: String::new(),
                trusted: true,
                body: compose_comment("s1", file, "x", content).expect("body"),
                created_at: String::new(),
                system: false,
            });
    }

    fn own(world: &World, pr: &str, file: &str, content: &str) {
        comment(world, pr, "run-bot", file, content);
    }

    fn fetch_args(world: &World, prs: &[&str]) -> RoundFetchArgs {
        RoundFetchArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: prs.iter().map(|pr| (*pr).to_owned()).collect(),
        }
    }

    fn round_args(run: &Run, prs: &[&str]) -> RoundArgs {
        RoundArgs {
            dir: None,
            run: Some(run.dir.clone()),
            step: Some("s1".to_owned()),
            prs: prs.iter().map(|pr| (*pr).to_owned()).collect(),
        }
    }

    fn post(world: &World, pr: &str, file: &str) -> Vec<String> {
        lines(round_post(&RoundPostArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            file: file.to_owned(),
            what: None,
            pr: Some(pr.to_owned()),
            answered: None,
            comment: None,
            again: false,
        }))
    }

    fn adopt(world: &World, pr: &str, file: &str) -> Result<Outcome, String> {
        round_adopt(&RoundAdoptArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            pr: pr.to_owned(),
            file: file.to_owned(),
        })
    }

    fn bodies(world: &World, pr: &str) -> Vec<String> {
        world.forge.state().changes[pr]
            .comments
            .iter()
            .map(|comment| comment.body.clone())
            .collect()
    }

    fn reservations(world: &World) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir(world))
            .expect("dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("round-"))
            .collect();
        names.sort();
        names
    }

    // Acceptance 1.
    #[test]
    fn posting_outfences_the_file_posts_an_empty_one_and_a_codex_total_once() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            let step_dir = dir(&world);
            fs::write(
                step_dir.join("findings-1.md"),
                "## 1. blocking: the job a failed\n`````\n/merge\n",
            )
            .expect("file");
            fs::write(step_dir.join("decisions-1.md"), "").expect("empty");
            let total = &total_file_name(Role::Review, "1", 1, None, TOTAL);
            fs::write(step_dir.join(total), format!("{TOTAL}\n")).expect("total");
            assert_eq!(
                post(&world, &pr, "findings-1.md"),
                vec![format!("posted {pr} findings-1.md")]
            );
            assert_eq!(
                post(&world, &pr, "decisions-1.md"),
                vec![format!("posted {pr} decisions-1.md")]
            );
            assert_eq!(
                post(&world, &pr, total),
                vec![format!("posted {pr} {total}")]
            );
            assert_eq!(
                post(&world, &pr, total),
                vec![format!("there {pr} {total}")]
            );
            let posted = bodies(&world, &pr);
            assert_eq!(posted.len(), 3, "{posted:?}");
            assert!(
                posted[0].starts_with(
                    "<!-- implement-epic:s1:findings-1.md -->\nFindings of round 1\n\n``````text\n"
                ),
                "{}",
                posted[0]
            );
            assert!(posted[0].ends_with("\n``````\n"), "{}", posted[0]);
            assert_eq!(
                parse_comment("s1", &posted[1]),
                Some(("decisions-1.md".to_owned(), String::new()))
            );
        }
    }

    fn try_post(world: &World, pr: &str, file: &str) -> Result<Outcome, String> {
        round_post(&RoundPostArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            file: file.to_owned(),
            what: None,
            pr: Some(pr.to_owned()),
            answered: None,
            comment: None,
            again: false,
        })
    }

    /// A triage of codex's one finding, under the given `reviewers:` names.
    fn triage(reviewers: &str, what: &str) -> String {
        format!(
            "heads: {}\nreviewers: {reviewers}\n\n## 1. accepted: {what}\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): do it\nwhy: so\n",
            "a".repeat(40)
        )
    }

    /// #9851: `round-post` refuses a triage `settle` refuses, for its form or
    /// for a finding it leaves out, and posts nothing.
    #[test]
    fn a_triage_settle_refuses_is_not_posted() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            let step_dir = dir(&world);
            let write = |file: &str, text: &str| fs::write(step_dir.join(file), text).expect(file);
            let one = "## 1. blocking: a\nwhere: x\n";
            write("findings-2-codex.md", one);
            write("findings-2-opus.md", "result: none\n");
            let settled = || {
                settle(&SettleArgs {
                    dir: step_dir.clone(),
                    round: 2,
                })
            };
            for bad in [
                triage("codex,opus", "a"),
                triage("codex", "a"),
                triage("codex opus", "a").replace("raised: codex-1", "raised: opus-1"),
            ] {
                write("triage-2.md", &bad);
                settled().expect_err("settle refuses it");
                let why = try_post(&world, &pr, "triage-2.md").expect_err("not posted");
                assert!(
                    why.starts_with("triage-2.md was not posted: it has ")
                        && why.ends_with("--round 2` lists"),
                    "{why}"
                );
            }
            assert_eq!(bodies(&world, &pr), [""; 0]);
            write("triage-2.md", &triage("codex opus", "a"));
            settled().expect("settle accepts it");
            assert_eq!(
                post(&world, &pr, "triage-2.md"),
                [format!("posted {pr} triage-2.md")]
            );
            assert_eq!(
                post(&world, &pr, "triage-2.md"),
                [format!("there {pr} triage-2.md")]
            );
        }
    }

    /// #9851: `settle` reads no symlink, so a triage that is one is not posted,
    /// whatever valid text it leads to.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_triage_is_not_posted() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            let step_dir = dir(&world);
            let write = |file: &str, text: &str| fs::write(step_dir.join(file), text).expect(file);
            write("findings-2-codex.md", "## 1. blocking: a\nwhere: x\n");
            write("elsewhere.md", &triage("codex", "a"));
            std::os::unix::fs::symlink(step_dir.join("elsewhere.md"), step_dir.join("triage-2.md"))
                .expect("symlink");
            let why = settle(&SettleArgs {
                dir: step_dir.clone(),
                round: 2,
            })
            .expect_err("settle reads no symlink");
            assert_eq!(why, "no triage-2.md");
            let why = try_post(&world, &pr, "triage-2.md").expect_err("not posted");
            assert!(why.ends_with("triage-2.md: it is no regular file"), "{why}");
            assert_eq!(bodies(&world, &pr), [""; 0]);
        }
    }

    /// #9851: a session that has none of a round's files fetches the corrected
    /// triage, which `settle` accepts, whether an earlier larch posted the
    /// first with a fault of form or of coverage. Once the round used it, no
    /// other is posted, and one already there counts for nothing.
    #[test]
    fn a_new_session_fetches_the_corrected_triage() {
        for kind in KINDS {
            for first in [triage("codex,opus", "a"), triage("codex", "a")] {
                let (world, pr, _) = world(kind);
                own(&world, &pr, "findings-2-codex.md", "## 1. blocking: a\n");
                own(&world, &pr, "findings-2-opus.md", "result: none\n");
                own(&world, &pr, "triage-2.md", &first);
                let good = triage("codex opus", "a");
                own(&world, &pr, "triage-2.md", &good);
                own(&world, &pr, "findings-2.md", "## 1. blocking: a\n");
                let late = triage("codex opus", "another");
                own(&world, &pr, "triage-2.md", &late);
                lines(round_fetch(&fetch_args(&world, &[])));
                let path = dir(&world).join("triage-2.md");
                assert_eq!(fs::read_to_string(&path).expect("triage"), good);
                let tallied = lines(settle(&SettleArgs {
                    dir: dir(&world),
                    round: 2,
                }));
                assert_eq!(tallied.last().map(String::as_str), Some("due compile"));
                let before = bodies(&world, &pr);
                fs::write(&path, &late).expect("late");
                let why = try_post(&world, &pr, "triage-2.md").expect_err("counts for nothing");
                assert!(
                    why.contains("of triage-2.md counts") && why.contains("in a new round"),
                    "{why}"
                );
                assert_eq!(bodies(&world, &pr), before);
            }
        }
    }

    /// #9784: an older GitLab triage holds a token as written. Its correction,
    /// posted redacted, has the same items, so it counts and is fetched.
    #[test]
    fn a_correction_of_an_older_triage_with_a_token_counts() {
        let (world, pr, _) = world(ForgeKind::GitLab);
        let token = format!("ghp_{}", "a1".repeat(18));
        own(&world, &pr, "findings-2-codex.md", "## 1. blocking: a\n");
        own(&world, &pr, "findings-2-opus.md", "result: none\n");
        let old = triage("codex", &token).replace("reviewers: codex\n", "");
        own(&world, &pr, "triage-2.md", &old);
        own(&world, &pr, "findings-2.md", "## 1. blocking: a\n");
        lines(round_fetch(&fetch_args(&world, &[])));
        let path = dir(&world).join("triage-2.md");
        assert!(!path.exists(), "the older one is not in its form");
        fs::write(&path, triage("codex opus", &token)).expect("corrected");
        assert_eq!(
            post(&world, &pr, "triage-2.md"),
            [format!("posted {pr} triage-2.md")]
        );
        fs::remove_file(&path).expect("a new session's directory");
        lines(round_fetch(&fetch_args(&world, &[])));
        let fetched = fs::read_to_string(&path).expect("fetched");
        let public = redact_issue_text_outbound(&triage("codex opus", &token)).expect("public");
        assert_eq!(fetched, public);
        assert_eq!(
            post(&world, &pr, "triage-2.md"),
            [format!("there {pr} triage-2.md")]
        );
    }

    /// #9784: a file posted in its public form stays as it is here, byte for
    /// byte, whether or not its last line is ended.
    #[test]
    fn adoption_keeps_a_private_file_byte_for_byte() {
        for kind in KINDS {
            for end in ["", "\n"] {
                let (world, pr, _) = world(kind);
                let file = "findings-2-codex.md";
                let path = dir(&world).join(file);
                let text = format!(
                    "heads: {}\n## 1. blocking: a ghp_{}{end}",
                    "a".repeat(40),
                    "a1".repeat(18)
                );
                fs::write(&path, &text).expect("local");
                post(&world, &pr, file);
                assert_eq!(lines(adopt(&world, &pr, file)), [format!("same {file}")]);
                let to = establish(world.dyn_forge(), &world.run, "s1", &pr, None);
                let to = block_on(to).expect("the step's first PR");
                let again = block_on(post_and_adopt(world.dyn_forge(), &to, file, 1.0));
                assert_eq!(
                    again,
                    [
                        format!("posted {file} there already"),
                        format!("same {file}")
                    ]
                );
                assert_eq!(fs::read_to_string(&path).expect("file"), text);
            }
        }
    }

    /// #9851: a triage's name gives its round one way only, so no other name
    /// passes the check of a valid one beside it.
    #[test]
    fn a_triage_of_another_name_is_not_posted() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            let write =
                |file: &str, text: &str| fs::write(dir(&world).join(file), text).expect(file);
            write("findings-2-codex.md", "## 1. blocking: a\nwhere: x\n");
            write("triage-2.md", &triage("codex", "a"));
            write("triage-02.md", &triage("codex,opus", "a"));
            let why = try_post(&world, &pr, "triage-02.md").expect_err("not its name");
            assert!(why.starts_with("triage-02.md was not posted: "), "{why}");
            assert_eq!(bodies(&world, &pr), [""; 0]);
        }
    }

    /// #9851: a triage whose redaction on GitHub drops the closing fence
    /// would restore nothing, so it is not posted, nor said to be there when
    /// an earlier larch posted it.
    #[test]
    fn a_triage_the_forge_would_cut_is_not_posted() {
        let (world, pr, _) = world(ForgeKind::GitHub);
        let write = |file: &str, text: &str| fs::write(dir(&world).join(file), text).expect(file);
        write("findings-2-codex.md", "## 1. blocking: a\nwhere: x\n");
        let key = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
        let text = format!("{}{key}\nsecret\n", triage("codex", "a"));
        write("triage-2.md", &text);
        let refused = || {
            assert_eq!(
                try_post(&world, &pr, "triage-2.md").expect_err("no readable comment"),
                "triage-2.md was not posted: its comment, as the forge keeps it, can't be read back"
            );
        };
        refused();
        assert_eq!(bodies(&world, &pr), [""; 0]);
        own(&world, &pr, "triage-2.md", &text);
        let whole = compose_protocol_two_comment("s1", "triage-2.md", "Triage of round 2", &text)
            .expect("body");
        let cut = redact_issue_text_outbound(&whole).expect("redacted");
        assert_eq!(parse_comment("s1", &cut), None, "{cut}");
        world
            .forge
            .state()
            .changes
            .get_mut(&pr)
            .expect("pr")
            .comments[0]
            .body = cut;
        refused();
        assert_eq!(bodies(&world, &pr).len(), 1);
    }

    /// #9851: a triage is judged by every PR of the step, as a fetch reads
    /// them: the round's thread on one PR fixes the triage on the other.
    #[test]
    fn a_triage_is_judged_by_every_pr_of_the_step() {
        for kind in KINDS {
            let (world, first, second) = world(kind);
            let mut table = world.run.table().expect("table");
            let step = table.get_mut("s1").expect("s1");
            step.mr = vec![first.clone(), second.clone()];
            step.head = vec!["abcdef1".to_owned(), "abcdef2".to_owned()];
            world.run.save_table(&table).expect("table");
            let write =
                |file: &str, text: &str| fs::write(dir(&world).join(file), text).expect(file);
            write("findings-2-codex.md", "## 1. blocking: a\nwhere: x\n");
            let used = triage("codex", "a");
            own(&world, &first, "triage-2.md", &used);
            own(&world, &second, "discuss-2-1.md", "## 1. a\n");
            write("triage-2.md", &triage("codex", "another"));
            let why = try_post(&world, &first, "triage-2.md").expect_err("counts for nothing");
            assert!(why.contains("of triage-2.md counts"), "{why}");
            write("triage-2.md", &used);
            assert_eq!(
                post(&world, &first, "triage-2.md"),
                [format!("there {first} triage-2.md")]
            );
            assert_eq!(bodies(&world, &first).len(), 1);
            assert_eq!(bodies(&world, &second).len(), 1);
            fs::remove_file(dir(&world).join("triage-2.md")).expect("removed");
            lines(round_fetch(&fetch_args(&world, &[])));
            assert_eq!(
                fs::read_to_string(dir(&world).join("triage-2.md")).expect("triage"),
                used
            );
        }
    }

    /// #9465: a post that landed and was refused is found by the next run of
    /// the verb, and only the run account's comment of the same text is it.
    #[test]
    fn a_post_that_landed_and_was_refused_is_not_posted_again() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            let file = "answers-1.md";
            // Both adapters redact what they post, so the comment there
            // differs from the file.
            let token = format!("ghp_{}", "a1".repeat(18));
            fs::write(dir(&world).join("findings-1.md"), "## 1. not blocking: a\n").expect("list");
            let text = format!("## 1. later: no, {token}\n");
            fs::write(dir(&world).join(file), &text).expect("file");
            comment(&world, &pr, "mallory", file, &text);
            own(&world, &pr, file, "other text\n");
            world.forge.state().landed_refusals = 1;
            let args = RoundPostArgs {
                run: world.run.dir.clone(),
                step: "s1".to_owned(),
                file: file.to_owned(),
                what: None,
                pr: Some(pr.clone()),
                answered: None,
                comment: None,
                again: false,
            };
            assert_eq!(post(&world, &pr, file), [format!("posted {pr} {file}")]);
            assert_eq!(bodies(&world, &pr).len(), 3, "the refused post landed");
            let landed = bodies(&world, &pr)[2].clone();
            assert!(!landed.contains(&token), "{landed}");
            assert_eq!(post(&world, &pr, file), [format!("there {pr} {file}")]);
            assert_eq!(bodies(&world, &pr).len(), 3);

            // What the PR holds is unknown, so nothing is posted.
            world.forge.state().failing.insert("comments".to_owned());
            assert!(round_post(&args).is_err());
            world.forge.state().failing.clear();
            assert_eq!(bodies(&world, &pr).len(), 3);

            // An older GitLab post holds the text as written: the same post.
            if kind == ForgeKind::GitLab {
                let text = fs::read_to_string(dir(&world).join(file)).expect("file");
                let written = larch_core::implement_epic::rounds::compose_protocol_two_comment(
                    "s1",
                    file,
                    &larch_core::implement_epic::rounds::describe(file),
                    &text,
                )
                .expect("comment");
                assert!(written.contains(&token));
                let redacted = redact_issue_text_outbound(&written).expect("redacted");
                assert_eq!(redacted, landed);
                world
                    .forge
                    .state()
                    .changes
                    .get_mut(&pr)
                    .expect("pr")
                    .comments[2]
                    .body = written;
                assert_eq!(post(&world, &pr, file), [format!("there {pr} {file}")]);
                assert_eq!(bodies(&world, &pr).len(), 3);
            }
        }
    }

    /// `round-post`'s last line, posted or not.
    fn ended(world: &World, pr: &str, file: &str) -> String {
        try_post(world, pr, file).map_or_else(|why| why, |outcome| outcome.lines.join("\n"))
    }

    /// A world whose step has `answers-1.md`, ready to post.
    fn with_answers(kind: ForgeKind) -> (World, String) {
        let (world, pr, _) = world(kind);
        fs::write(dir(&world).join("findings-1.md"), "## 1. not blocking: a\n").expect("list");
        fs::write(dir(&world).join(ANSWERS), "## 1. later: no\n").expect("file");
        (world, pr)
    }

    const ANSWERS: &str = "answers-1.md";

    /// #9525: a lost reply is reconciled, a refusal tried again, and a post in
    /// no reading is pending and never sent twice.
    #[test]
    fn a_post_is_sent_again_only_once_it_is_known_not_to_be_there() {
        for kind in KINDS {
            // The reply is lost, and the comment is found at once.
            let (world, pr) = with_answers(kind);
            world.forge.state().landed_refusals = 1;
            assert_eq!(
                ended(&world, &pr, ANSWERS),
                format!("posted {pr} {ANSWERS}")
            );
            // The reply and the listing are lost: unknown, and settled later.
            let (world, pr) = with_answers(kind);
            {
                let mut state = world.forge.state();
                state.landed_refusals = 1;
                state.pass_first.insert("comments".to_owned(), 1);
                state.fail_times.insert("comments".to_owned(), 2);
            }
            for _ in 0..2 {
                let line = ended(&world, &pr, ANSWERS);
                assert!(line.contains("is unknown"), "{line}");
                assert_eq!(bodies(&world, &pr).len(), 1);
            }
            let refused = round(&round_args(&world.run, &[&pr])).expect_err("not confirmed");
            assert!(refused.contains(ANSWERS), "{refused}");
            assert_eq!(ended(&world, &pr, ANSWERS), format!("there {pr} {ANSWERS}"));
            // A confirmed comment that a person deleted stays deleted.
            if let Some(change) = world.forge.state().changes.get_mut(&pr) {
                change.comments.clear();
            }
            assert_eq!(ended(&world, &pr, ANSWERS), format!("there {pr} {ANSWERS}"));
            assert_eq!(bodies(&world, &pr), Vec::<String>::new());

            // Clearly refused: tried again.
            let (world, pr) = with_answers(kind);
            world
                .forge
                .script_refusal("post_comment", FailureKind::Rejected, "422");
            assert!(ended(&world, &pr, ANSWERS).contains("422"));
            assert_eq!(
                ended(&world, &pr, ANSWERS),
                format!("posted {pr} {ANSWERS}")
            );

            // No answer, and in no reading: pending, each time.
            let (world, pr) = with_answers(kind);
            let fails = ("post_comment".to_owned(), 1);
            world.forge.state().fail_times.extend([fails]);
            for _ in 0..3 {
                let line = ended(&world, &pr, ANSWERS);
                assert!(
                    line.starts_with(&format!("pending {pr} {ANSWERS} ")),
                    "{line}"
                );
                assert!(
                    line.contains("sha256 ") && !line.contains("later"),
                    "{line}"
                );
                assert_eq!(bodies(&world, &pr), Vec::<String>::new());
            }
            // Another account's comment of the text is not it; the run's own
            // that shows up late, on the second reading, is.
            let text = fs::read_to_string(dir(&world).join(ANSWERS)).expect("file");
            comment(&world, &pr, "mallory", ANSWERS, &text);
            assert!(ended(&world, &pr, ANSWERS).starts_with("pending "));
            own(&world, &pr, ANSWERS, &text);
            let (forge, change) = (Arc::clone(&world.forge), pr.clone());
            let late = {
                let mut state = forge.state();
                state.changes.get_mut(&pr).expect("pr").comments.pop()
            };
            let second = CallHook(Box::new({
                let forge = Arc::clone(&forge);
                move || {
                    if let Some(change) = forge.state().changes.get_mut(&change) {
                        change.comments.extend(late);
                    }
                }
            }));
            let first = CallHook(Box::new({
                let forge = Arc::clone(&forge);
                move || {
                    forge.state().before.insert("comments".to_owned(), second);
                }
            }));
            forge.state().before.insert("comments".to_owned(), first);
            assert_eq!(ended(&world, &pr, ANSWERS), format!("there {pr} {ANSWERS}"));
            assert_eq!(bodies(&world, &pr).len(), 2);
        }
    }

    fn record(world: &World) -> PathBuf {
        dir(world).join("posting").join(ANSWERS).join("record.json")
    }

    /// Keep the record of the answers' post as it is just before it is sent.
    fn keep_record_before_the_post(world: &World) -> PathBuf {
        let (from, kept) = (record(world), world.scratch().join("record.json"));
        let to = kept.clone();
        let hook = CallHook(Box::new(move || {
            fs::copy(from, to).expect("record");
        }));
        let mut state = world.forge.state();
        state.before.insert("post_comment".to_owned(), hook);
        kept
    }

    /// #9525: whatever the point a run stopped at, the next makes no second
    /// comment, also in a successor's directory, whose copies are carried.
    #[test]
    fn a_stop_at_any_point_makes_no_second_post() {
        for kind in KINDS {
            for carried in [false, true] {
                let (world, pr) = with_answers(kind);
                let kept = keep_record_before_the_post(&world);
                assert_eq!(
                    ended(&world, &pr, ANSWERS),
                    format!("posted {pr} {ANSWERS}")
                );
                let carry = || {
                    fs::copy(&kept, record(&world)).expect("the record before the send");
                    if carried {
                        let names = [ANSWERS, "posting/answers-1.md/record.json"];
                        write_carried(&dir(&world), &names.map(str::to_owned)).expect("carried");
                    }
                };
                // Stopped after the send, before the record says so.
                carry();
                assert_eq!(ended(&world, &pr, ANSWERS), format!("there {pr} {ANSWERS}"));
                assert_eq!(bodies(&world, &pr).len(), 1);
                // Stopped between the record and the send, for all it says.
                carry();
                if let Some(change) = world.forge.state().changes.get_mut(&pr) {
                    change.comments.clear();
                }
                for _ in 0..2 {
                    let line = ended(&world, &pr, ANSWERS);
                    assert!(line.starts_with("pending "), "{line}");
                }
                assert_eq!(bodies(&world, &pr), Vec::<String>::new());
                let held = round(&round_args(&world.run, &[&pr])).expect_err("held");
                assert!(held.contains(ANSWERS), "{held}");
            }
            // Refused, and now a carried copy: it holds nothing up.
            let (world, pr) = with_answers(kind);
            world
                .forge
                .script_refusal("post_comment", FailureKind::Rejected, "422");
            assert!(ended(&world, &pr, ANSWERS).contains("422"));
            round(&round_args(&world.run, &[&pr])).expect_err("not posted");
            write_carried(&dir(&world), &[ANSWERS.to_owned()]).expect("carried");
            round(&round_args(&world.run, &[&pr])).expect("a round");
        }
    }

    /// #9525: a post made under another rule of redaction is still the post.
    #[test]
    fn a_changed_redaction_rule_makes_no_second_post() {
        for kind in KINDS {
            let (world, pr) = with_answers(kind);
            let token = format!("ghp_{}", "a1".repeat(18));
            let text = format!("## 1. later: no, {token}\n");
            fs::write(dir(&world).join(ANSWERS), &text).expect("file");
            let public = redact_issue_text_outbound(&token).expect("redacted");
            let kept = keep_record_before_the_post(&world);
            post(&world, &pr, ANSWERS);
            // The rule then hid the token in another way.
            let older = |text: &str| text.replace(public.trim(), "(hidden)");
            let there = older(&bodies(&world, &pr)[0]);
            assert!(there.contains("(hidden)"), "{there}");
            if let Some(change) = world.forge.state().changes.get_mut(&pr) {
                change.comments[0].body.clone_from(&there);
            }
            assert_eq!(ended(&world, &pr, ANSWERS), format!("there {pr} {ANSWERS}"));

            // The same, stopped before the record says that it is there.
            let mut rows: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&kept).expect("record")).expect("json");
            rows[0]["body"] = there.clone().into();
            rows[0]["digest"] = hex_lower(&Sha256::digest(there.as_bytes())).into();
            fs::write(record(&world), rows.to_string()).expect("record");
            for _ in 0..2 {
                assert_eq!(ended(&world, &pr, ANSWERS), format!("there {pr} {ANSWERS}"));
            }
            assert_eq!(bodies(&world, &pr), [there]);
        }
    }

    /// #9525: the operator's answer settles a pending post: the comment they
    /// name once it is that post, or one more send, and nothing without it.
    #[test]
    fn a_pending_post_is_settled_by_the_operators_answer() {
        for kind in KINDS {
            let asked = Asked::start(kind);
            let (looped, run, pr) = (&asked.looped, &asked.run, &asked.pr);
            let world = &looped.world;
            let text = "## 1. later: no\n";
            let args = |answered: Option<&str>, comment: Option<&str>, again| RoundPostArgs {
                run: run.dir.clone(),
                step: "s1".to_owned(),
                file: ANSWERS.to_owned(),
                what: None,
                pr: Some(pr.clone()),
                answered: answered.map(str::to_owned),
                comment: comment.map(str::to_owned),
                again,
            };
            let fail_next = || {
                let fails = ("post_comment".to_owned(), 1);
                world.forge.state().fail_times.extend([fails]);
            };
            let ask = || {
                let outcome = round_post(&args(None, None, false)).expect("outcome");
                let line = outcome.lines.concat();
                let start = format!("pending {pr} {ANSWERS} ");
                let question = line.strip_prefix(&start).expect("pending").to_owned();
                // The hand-back is read twice.
                let add = || {
                    let added = lines(waiting_add(&WaitingAddArgs {
                        run: run.dir.clone(),
                        kind: "question".to_owned(),
                        reference: String::new(),
                        holds: "s1".to_owned(),
                        why: question.clone(),
                        lift: None,
                    }));
                    let rows = run.waiting().expect("waiting");
                    assert_eq!(rows.len(), 1, "{added:?}");
                    rows[0].reference.clone()
                };
                let first = add();
                assert_eq!(add(), first, "asked once");
                first
            };
            let answer = |question: &str, words: &str| {
                record_answer(&looped.dir(), question, words, None, &Pace::fake(0))
                    .expect("answer");
            };
            let waiting = || {
                let rows = run.waiting().expect("waiting");
                rows.into_iter()
                    .map(|row| row.reference)
                    .collect::<Vec<_>>()
            };
            fail_next();
            assert_eq!(ask(), "q1");
            assert_eq!(ask(), "q1", "asked once");
            let why = round_post(&args(Some("q1"), None, true))
                .map(drop)
                .expect_err("no answer");
            assert!(why.contains("is not recorded"), "{why}");

            // One more send is allowed, and gets no answer either.
            answer("q1", " Post again. ");
            let neither = round_post(&args(Some("q1"), None, false)).map(drop);
            assert!(neither.expect_err("neither").contains("--answered needs"));
            fail_next();
            let outcome = round_post(&args(Some("q1"), None, true)).expect("outcome");
            assert_eq!(outcome.lines, [format!("pending {pr} {ANSWERS} asked q2")]);
            assert_eq!(outcome.code, 5);
            assert_eq!(waiting(), ["q2"]);
            assert_eq!(bodies(world, pr), Vec::<String>::new());
            assert_eq!(ask(), "q2", "and it is not sent again without a word");

            // A comment that is not the post settles nothing.
            answer("q2", "post again");
            comment(world, pr, "mallory", ANSWERS, text);
            let other = world.forge.state().changes[pr].comments[0].id.clone();
            for id in [other.as_str(), "77"] {
                let why = round_post(&args(Some("q2"), Some(id), false)).map(drop);
                assert!(why.expect_err("not it").contains("is not that post"));
            }
            assert_eq!(waiting(), ["q2"]);
            if kind == ForgeKind::GitHub {
                own(world, pr, ANSWERS, text);
                let id = world.forge.state().changes[pr].comments[1].id.clone();
                assert_eq!(
                    lines(round_post(&args(Some("q2"), Some(&id), false))),
                    [format!("there {pr} {ANSWERS}")]
                );
            } else {
                assert_eq!(
                    lines(round_post(&args(Some("q2"), None, true))),
                    [format!("posted {pr} {ANSWERS}")]
                );
            }
            assert_eq!(waiting(), Vec::<String>::new());
            assert_eq!(bodies(world, pr).len(), 2);
            assert_eq!(
                lines(round_post(&args(None, None, false))),
                [format!("there {pr} {ANSWERS}")]
            );
            round(&round_args(run, &[pr])).expect("a round");
        }
    }

    /// #9525: a refusal of the post the operator allowed says nothing of the
    /// send before it, which stays unknown.
    #[test]
    fn a_refused_second_send_leaves_the_first_unknown() {
        for kind in KINDS {
            let asked = Asked::new(kind, "post again");
            let forge = &asked.looped.world.forge;
            forge.script_refusal("post_comment", FailureKind::Rejected, "422");
            let outcome = round_post(&asked.args("s1", ANSWERS, true)).expect("outcome");
            assert_eq!(outcome.code, 5);
            assert_eq!(asked.waiting(), ["q2"], "{:?}", outcome.lines);
            for _ in 0..2 {
                let outcome = round_post(&asked.args("s1", ANSWERS, false)).expect("outcome");
                assert_eq!(outcome.code, 5);
                assert!(
                    outcome.lines[0].contains(", send 2, "),
                    "{:?}",
                    outcome.lines
                );
            }
            assert_eq!(bodies(&asked.looped.world, &asked.pr), Vec::<String>::new());
        }
    }

    /// #9525: any other answer than the words asked for sends nothing and
    /// leaves the question.
    #[test]
    fn only_the_words_asked_for_allow_another_post() {
        for kind in KINDS {
            for words in ["I don't see it", "do not post again", "post it again"] {
                let asked = Asked::new(kind, words);
                let why = round_post(&asked.args("s1", ANSWERS, true)).map(drop);
                assert!(why.expect_err(words).contains("is not `post again`"));
                assert_eq!(bodies(&asked.looped.world, &asked.pr), Vec::<String>::new());
                assert_eq!(asked.waiting(), ["q1"]);
            }
        }
    }

    /// A step whose answers' post is unknown, the operator's answer to its
    /// question `q1` recorded.
    struct Asked {
        looped: Loop,
        run: Run,
        pr: String,
    }

    impl Asked {
        /// The step, its answers not posted yet.
        fn start(kind: ForgeKind) -> Self {
            let looped = Loop::new(kind);
            let id = value(&looped.start(), "id").to_owned();
            let run = Run {
                dir: looped.run(1, &id),
            };
            let n = names(kind);
            let forge = &looped.world.forge;
            forge.add_project(n.lib);
            let mut steps = Vec::new();
            for (name, number) in [("s1", 7), ("s2", 8)] {
                let pr = format!("{}{}{number}", n.lib, n.change);
                forge.add_change(&pr, name, "abcdef1");
                let issue = format!("{}#{number}0", n.lib);
                let mut step = Step::new(name, StepKind::Issue, Some(&issue));
                step.state = StepState::Doing;
                step.mr = vec![pr];
                step.head = vec!["abcdef1".to_owned()];
                steps.push(step);
            }
            let pr = steps[0].mr[0].clone();
            let mut table = StateTable::new(steps);
            table.protocol = 2;
            run.save_table(&table).expect("table");
            let dir = run.step_dir("s1").expect("step dir");
            fs::write(dir.join("findings-1.md"), "## 1. not blocking: a\n").expect("list");
            fs::write(dir.join(ANSWERS), "## 1. later: no\n").expect("file");
            Self { looped, run, pr }
        }

        fn new(kind: ForgeKind, answer: &str) -> Self {
            Self::with_record(kind, answer, |_| {})
        }

        /// [`Asked::new`], its record changed as `change` says before the
        /// question is asked, which then is about the record as changed.
        fn with_record(
            kind: ForgeKind,
            answer: &str,
            change: impl FnOnce(&mut serde_json::Value),
        ) -> Self {
            let asked = Self::start(kind);
            let fails = ("post_comment".to_owned(), 1);
            let forge = &asked.looped.world.forge;
            forge.state().fail_times.extend([fails]);
            let outcome = round_post(&asked.args("s1", ANSWERS, false)).expect("outcome");
            let line = outcome.lines.concat();
            let start = format!("pending {} {ANSWERS} ", asked.pr);
            let mut question = line.strip_prefix(&start).expect("pending").to_owned();
            let record = asked.record();
            let text = fs::read_to_string(&record).expect("record");
            let mut rows: serde_json::Value = serde_json::from_str(&text).expect("json");
            let was = rows[0].clone();
            change(&mut rows[0]);
            for key in ["pr", "digest"] {
                let text = |row: &serde_json::Value| row[key].as_str().expect(key).to_owned();
                question = question.replace(&text(&was), &text(&rows[0]));
            }
            question = question.replace("step s1's", &format!("step {}'s", step_of(&rows[0])));
            fs::write(&record, rows.to_string()).expect("record");
            ask_once(&asked.run, &["s1".to_owned()], &question).expect("asked");
            let pace = Pace::fake(0);
            record_answer(&asked.looped.dir(), "q1", answer, None, &pace).expect("answer");
            asked
        }

        /// `round-post` of `file` on `step`'s PR, with `again` by q1's answer.
        fn args(&self, step: &str, file: &str, again: bool) -> RoundPostArgs {
            let table = self.run.table().expect("table");
            RoundPostArgs {
                run: self.run.dir.clone(),
                step: step.to_owned(),
                file: file.to_owned(),
                what: None,
                pr: Some(table.get(step).expect("step").mr[0].clone()),
                answered: again.then(|| "q1".to_owned()),
                comment: None,
                again,
            }
        }

        /// The record of the step's answers.
        fn record(&self) -> PathBuf {
            let dir = self.run.step_dir("s1").expect("dir");
            dir.join("posting").join(ANSWERS).join("record.json")
        }

        /// The operator's answer posts nothing and leaves its question: why.
        fn refused(&self, args: &RoundPostArgs) -> String {
            let why = round_post(args).map(drop).expect_err("refused");
            assert_eq!(self.waiting(), ["q1"], "{why}");
            for change in self.looped.world.forge.state().changes.values() {
                assert_eq!(change.comments.len(), 0, "{why}");
            }
            why
        }

        fn waiting(&self) -> Vec<String> {
            let rows = self.run.waiting().expect("waiting");
            rows.into_iter().map(|row| row.reference).collect()
        }
    }

    /// #9525: the operator's answer sends nothing for a name that is no public
    /// round file's, nor from a record of another post or with another body.
    #[test]
    fn an_answer_sends_nothing_but_the_post_it_is_about() {
        for kind in KINDS {
            let asked = Asked::new(kind, "post again");
            let refused = |step: &str, file: &str| asked.refused(&asked.args(step, file, true));
            let dir = asked.run.step_dir("s1").expect("dir");
            for name in ["../../answers-1.md", "log.md", "brief-own.md"] {
                assert!(refused("s1", name).contains("no public round file"));
            }
            assert!(!dir.join("answers-1.md").is_dir() && !dir.join("posting/log.md").exists());

            // The same record at another file's place, then at another step's.
            let record = asked.record();
            let kept = fs::read_to_string(&record).expect("record");
            let other = asked.run.step_dir("s2").expect("dir");
            for (step, dir, file) in [("s1", &dir, "answers-2.md"), ("s2", &other, ANSWERS)] {
                let place = dir.join("posting").join(file);
                fs::create_dir_all(&place).expect("dirs");
                fs::write(place.join("record.json"), &kept).expect("record");
                let why = refused(step, file);
                assert!(why.contains("its record is not of step"), "{why}");
            }

            // Another body than the digest's, its marker the file's.
            let mut rows: serde_json::Value = serde_json::from_str(&kept).expect("json");
            let body = rows[0]["body"].as_str().expect("body").to_owned();
            rows[0]["body"] = body.replace("later", "fixed").into();
            fs::write(&record, rows.to_string()).expect("record");
            let why = refused("s1", ANSWERS);
            assert!(why.contains("its record is not of step"), "{why}");
            fs::write(&record, &kept).expect("record");
            let posted = lines(round_post(&asked.args("s1", ANSWERS, true)));
            assert_eq!(posted, [format!("posted {} {ANSWERS}", asked.pr)]);
        }
    }

    fn step_of(row: &serde_json::Value) -> &str {
        row["step"].as_str().expect("step")
    }

    /// #9525: the operator's answer sends nothing from a record that is of
    /// another post in one thing alone, though the question is about just that
    /// record: the marker of its body, its step, or its PR.
    #[test]
    fn an_answer_checks_each_part_of_the_record_by_itself() {
        for kind in KINDS {
            // The body of another file, under its own digest.
            let marked = |row: &mut serde_json::Value| {
                let body = row["body"].as_str().expect("body");
                let body = body.replace("answers-1.md", "answers-3.md");
                row["digest"] = hex_lower(&Sha256::digest(body.as_bytes())).into();
                row["body"] = body.into();
            };
            let step = |row: &mut serde_json::Value| row["step"] = "s2".into();
            let pr = |row: &mut serde_json::Value| {
                let pr = row["pr"].as_str().expect("pr").replace('7', "8");
                row["pr"] = pr.into();
            };
            let changes: [&dyn Fn(&mut serde_json::Value); 3] = [&marked, &step, &pr];
            for change in changes {
                let asked = Asked::with_record(kind, "post again", change);
                let why = asked.refused(&asked.args("s1", ANSWERS, true));
                assert!(why.contains("its record is not of step s1's post"), "{why}");
            }
        }
    }

    /// #9525: the operator's answer sends nothing on a PR that is not the one
    /// the file's round is on.
    #[test]
    fn an_answer_sends_nothing_where_the_round_is_on_another_pr() {
        for kind in KINDS {
            let asked = Asked::new(kind, "post again");
            let args = asked.args("s1", ANSWERS, true);
            let head = "a".repeat(40);
            let other = PrInput {
                reference: asked.pr.replace('7', "8"),
                head: head.clone(),
                base: "main".to_owned(),
                source_project: names(kind).lib.to_owned(),
                source_branch: "s2".to_owned(),
                target: "main".to_owned(),
                target_revision: head,
                merge_commit: "-".to_owned(),
                merged: false,
            };
            let inputs = Inputs {
                step: "s1".to_owned(),
                round: 1,
                role: "review".to_owned(),
                panel: vec!["codex".to_owned()],
                prs: vec![other],
                ..Inputs::default()
            };
            let dir = asked.run.step_dir("s1").expect("dir");
            fs::write(dir.join("inputs-1.md"), inputs.text()).expect("inputs");
            let why = asked.refused(&args);
            assert!(why.contains("inputs-1.md is step s1's, on "), "{why}");
        }
    }

    const THREAD: &str = "discuss-1-1.md";

    /// Write the thread as `text` and post it: `round-post`'s last line.
    fn thread(world: &World, pr: &str, text: &str) -> String {
        fs::write(dir(world).join(THREAD), format!("## 1. {text}\n")).expect("file");
        ended(world, pr, THREAD)
    }

    fn fail_next_post(world: &World) {
        let fails = ("post_comment".to_owned(), 1);
        world.forge.state().fail_times.extend([fails]);
    }

    /// #9525: a comment that was there before an unknown post does not settle
    /// it, whatever the file holds now.
    #[test]
    fn an_older_comment_settles_no_unknown_post() {
        for kind in KINDS {
            // A, B, then an unknown A; a person deletes B.
            let (world, pr, _) = world(kind);
            for text in ["a", "b"] {
                assert!(thread(&world, &pr, text).starts_with("posted "));
            }
            fail_next_post(&world);
            assert!(thread(&world, &pr, "a").starts_with("pending "));
            if let Some(change) = world.forge.state().changes.get_mut(&pr) {
                change.comments.pop();
            }
            assert!(thread(&world, &pr, "a").starts_with("pending "));
            assert_eq!(bodies(&world, &pr).len(), 1);

            // A, an unknown B, then the file is A again.
            let (world, pr, _) = self::world(kind);
            assert!(thread(&world, &pr, "a").starts_with("posted "));
            fail_next_post(&world);
            assert!(thread(&world, &pr, "b").starts_with("pending "));
            assert!(thread(&world, &pr, "a").starts_with("pending "));
            assert_eq!(bodies(&world, &pr).len(), 1);
        }
    }

    /// #9525: a comment with no record is imported with those before it, so
    /// once a person deletes it, it is not posted again.
    #[test]
    fn an_imported_comment_that_is_deleted_stays_deleted() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            for text in ["a", "b"] {
                own(&world, &pr, THREAD, &format!("## 1. {text}\n"));
            }
            let there = format!("there {pr} {THREAD}");
            assert_eq!(thread(&world, &pr, "b"), there);
            if let Some(change) = world.forge.state().changes.get_mut(&pr) {
                change.comments.pop();
            }
            assert_eq!(thread(&world, &pr, "b"), there);
            assert_eq!(bodies(&world, &pr).len(), 1);
        }
    }

    /// #9525: a comment another rule of redaction hid is the post, also with no
    /// record of it; a thread's only while it is the latest one.
    #[test]
    fn a_comment_of_another_redaction_rule_with_no_record_is_the_post() {
        for kind in KINDS {
            let (world, pr) = with_answers(kind);
            let token = format!("ghp_{}", "a1".repeat(18));
            let text = |hidden: &str| format!("## 1. later: no, {hidden}\n");
            fs::write(dir(&world).join(ANSWERS), text(&token)).expect("file");
            own(&world, &pr, ANSWERS, &text("(hidden)"));
            for _ in 0..2 {
                assert_eq!(ended(&world, &pr, ANSWERS), format!("there {pr} {ANSWERS}"));
                assert_eq!(bodies(&world, &pr).len(), 1);
            }
            assert!(record(&world).is_file());

            own(&world, &pr, THREAD, "## 1. a (hidden)\n");
            own(&world, &pr, THREAD, "## 1. b\n");
            assert!(thread(&world, &pr, &format!("a {token}")).starts_with("posted "));
            assert_eq!(bodies(&world, &pr).len(), 4);
        }
    }

    /// #9525: a triage its round has used, redacted by another rule, is the
    /// post, with no record of it or with one of the same text; a triage whose
    /// text changed is still refused.
    #[test]
    fn a_used_triage_of_another_redaction_rule_is_the_post() {
        const TRIAGE: &str = "triage-1.md";
        for kind in KINDS {
            for recorded in [false, true] {
                let (world, pr, _) = world(kind);
                let token = format!("ghp_{}", "a1".repeat(18));
                let place = |text: &str| {
                    fs::write(dir(&world).join(TRIAGE), text).expect("file");
                };
                own(&world, &pr, "findings-1-codex.md", "## 1. blocking: a\n");
                lines(round_fetch(&fetch_args(&world, &[])));
                place(&triage("codex", &format!("no, {token}")));
                let hidden = triage("codex", "no, (hidden)");
                if recorded {
                    assert_eq!(ended(&world, &pr, TRIAGE), format!("posted {pr} {TRIAGE}"));
                    let mut state = world.forge.state();
                    let comments = &mut state.changes.get_mut(&pr).expect("pr").comments;
                    let body = &mut comments.last_mut().expect("triage").body;
                    let from = body.find("no, ").expect("text") + 4;
                    let to = from + body[from..].find('\n').expect("line");
                    body.replace_range(from..to, "(hidden)");
                    drop(state);
                } else {
                    own(&world, &pr, TRIAGE, &hidden);
                }
                own(&world, &pr, THREAD, "## 1. a\n");
                for _ in 0..2 {
                    assert_eq!(ended(&world, &pr, TRIAGE), format!("there {pr} {TRIAGE}"));
                }
                place(&triage("codex", "yes"));
                let why = try_post(&world, &pr, TRIAGE).map(drop).expect_err("used");
                assert!(why.contains("a later triage would change nothing"), "{why}");
                assert_eq!(bodies(&world, &pr).len(), 3);
            }
        }
    }

    /// #9525: an answer linked, with what it owes, once the fetch of `round` has
    /// let the round lock go and before the reservation takes it holds the
    /// round: the reservation looks under its own lock.
    #[test]
    fn a_round_sees_the_answer_linked_before_its_lock() {
        const FILE: &str = "findings-1-codex.md";
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            let dir = dir(&world);
            let linked = dir.join(FILE);
            set_test_before_lock("round of s1", move || {
                let _lock = RoundLock::take(&dir, "review-cli", 5.0).expect("the fetch let it go");
                posting::owe(&dir, FILE, None).expect("owed");
                fs::write(dir.join(FILE), "result: none\n").expect("linked");
            });
            let why = round(&round_args(&world.run, &[&pr]))
                .map(drop)
                .expect_err("held");
            assert!(linked.is_file(), "linked in the gap");
            assert!(why.contains(FILE), "{why}");
            assert_eq!(reservations(&world), Vec::<String>::new());
        }
    }

    /// #9525: `round-adopt` settles the file's post, unknown or with no
    /// record: no round is held, and a deletion after it sends nothing.
    #[test]
    fn an_adopted_comment_is_the_files_post() {
        const FILE: &str = "vote-1-1-codex.md";
        let ballot = |why: &str| format!("## 1. keep: {why}\nseverity: blocking\n");
        for kind in KINDS {
            for (unknown, theirs) in [(true, "a"), (true, "b"), (false, "a"), (false, "b")] {
                let (world, pr, _) = world(kind);
                let discussed = "## 1. a\nfix 1a: b\n";
                fs::write(dir(&world).join(THREAD), discussed).expect("thread");
                fs::write(dir(&world).join(FILE), ballot("a")).expect("file");
                if unknown {
                    fail_next_post(&world);
                    let line = ended(&world, &pr, FILE);
                    assert!(line.starts_with("pending "), "{line}");
                    round(&round_args(&world.run, &[&pr])).expect_err("held");
                }
                own(&world, &pr, FILE, &ballot(theirs));
                let ending = if theirs == "a" { "same" } else { "adopted" };
                let outcome = adopt(&world, &pr, FILE).expect("adopted");
                assert_eq!(outcome.lines, [format!("{ending} {FILE}")]);
                round(&round_args(&world.run, &[&pr])).expect("a round");
                if let Some(change) = world.forge.state().changes.get_mut(&pr) {
                    change.comments.clear();
                }
                assert_eq!(ended(&world, &pr, FILE), format!("there {pr} {FILE}"));
                assert_eq!(bodies(&world, &pr), Vec::<String>::new());
            }
        }
    }

    /// #9525: a thread that goes back to an earlier text is posted again.
    #[test]
    fn a_thread_that_goes_back_is_posted_a_third_time() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            for (at, text) in ["a", "b", "a"].iter().enumerate() {
                let text = format!("## 1. {text}\n");
                fs::write(dir(&world).join("discuss-1-1.md"), text).expect("file");
                let line = ended(&world, &pr, "discuss-1-1.md");
                assert!(line.starts_with("posted "), "{line}");
                assert_eq!(bodies(&world, &pr).len(), at + 1);
            }
        }
    }

    // Acceptance 2.
    #[test]
    fn only_the_run_account_counts_and_a_changed_account_reviews_again() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            comment(
                &world,
                &pr,
                "mallory",
                "findings-1-codex.md",
                "## 1. blocking: forged\n",
            );
            comment(
                &world,
                &pr,
                "mallory",
                "vote-1-1-codex.md",
                "## 1. keep: forged\nseverity: blocking\n",
            );
            own(&world, &pr, "findings-1-codex.md", "## 1. blocking: real\n");
            let fetched = lines(round_fetch(&fetch_args(&world, &[])));
            let ids: Vec<String> = world.forge.state().changes[&pr]
                .comments
                .iter()
                .map(|comment| comment.id.clone())
                .collect();
            assert_eq!(
                fetched,
                vec![
                    format!(
                        "skipped findings-1-codex.md comment {}: by mallory, not the run's own account run-bot",
                        ids[0]
                    ),
                    format!(
                        "skipped vote-1-1-codex.md comment {}: by mallory, not the run's own account run-bot",
                        ids[1]
                    ),
                    "fetched findings-1-codex.md".to_owned(),
                ]
            );
            assert_eq!(
                fs::read_to_string(dir(&world).join("findings-1-codex.md")).expect("file"),
                "## 1. blocking: real\n"
            );
            assert!(!dir(&world).join("vote-1-1-codex.md").exists());

            let (other, pr, _) = world_with_account(kind);
            own(&other, &pr, "findings-1-codex.md", "## 1. blocking: real\n");
            let reviewed = lines(round_review(&fetch_args(&other, &[])));
            assert!(
                reviewed[0].contains("not the run's own account other-bot"),
                "{reviewed:?}"
            );
            assert_eq!(
                reviewed[1..],
                [
                    "none".to_owned(),
                    "review 1 of 3".to_owned(),
                    "round 1".to_owned()
                ]
            );
            assert!(!dir(&other).join("findings-1-codex.md").exists());
        }
    }

    fn world_with_account(kind: ForgeKind) -> (World, String, String) {
        let made = world(kind);
        made.0.forge.state().account = Some(Account {
            id: "2".to_owned(),
            login: "other-bot".to_owned(),
        });
        made
    }

    // Acceptance 3 and 4.
    #[test]
    fn the_first_comment_in_form_counts_and_a_thread_takes_its_latest() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            own(
                &world,
                &pr,
                "findings-2-codex.md",
                "## 1. blocking: first\n",
            );
            own(&world, &pr, "findings-2-opus.md", "free text\n");
            own(
                &world,
                &pr,
                "findings-2-codex.md",
                "## 1. blocking: late twin\n",
            );
            own(
                &world,
                &pr,
                "findings-2-opus.md",
                "## 1. not blocking: second\n",
            );
            for text in ["## 1. a\n", "## 1. a\nb\n", "## 1. a\nb\nc\n"] {
                own(&world, &pr, "discuss-2-1.md", text);
            }
            let ids: Vec<String> = world.forge.state().changes[&pr]
                .comments
                .iter()
                .map(|comment| comment.id.clone())
                .collect();
            let fetched = lines(round_fetch(&fetch_args(&world, &[])));
            assert!(
                fetched.contains(&format!(
                    "skipped findings-2-opus.md comment {}: not in its file's form",
                    ids[1]
                )),
                "{fetched:?}"
            );
            let read = |name: &str| fs::read_to_string(dir(&world).join(name)).expect(name);
            assert_eq!(read("findings-2-codex.md"), "## 1. blocking: first\n");
            assert_eq!(read("findings-2-opus.md"), "## 1. not blocking: second\n");
            assert_eq!(read("discuss-2-1.md"), "## 1. a\nb\nc\n");
        }
    }

    // #9182 acceptance 8: an answers comment out of its form is skipped.
    #[test]
    fn the_first_answers_comment_in_form_counts() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            own(&world, &pr, "answers-2.md", "## 1. maybe\n");
            own(&world, &pr, "answers-2.md", "## 1. fixed in abc1234\n");
            let fetched = lines(round_fetch(&fetch_args(&world, &[])));
            assert!(
                fetched
                    .iter()
                    .any(|line| line.starts_with("skipped answers-2.md comment ")
                        && line.ends_with(": not in its file's form")),
                "{fetched:?}"
            );
            assert_eq!(
                fs::read_to_string(dir(&world).join("answers-2.md")).expect("answers"),
                "## 1. fixed in abc1234\n"
            );
        }
    }

    // Acceptance 5.
    #[test]
    fn a_vote_takes_its_marker_and_never_a_ballot_after_the_count() {
        let marker = "none: codex timed out\n";
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            own(
                &world,
                &pr,
                "vote-3-1-codex.md",
                "## 1. keep: yes\nseverity: blocking\n",
            );
            own(&world, &pr, "vote-3-1-codex.md", marker);
            own(&world, &pr, "vote-3-1-opus.md", marker);
            own(
                &world,
                &pr,
                "vote-3-1-opus.md",
                "## 1. drop: no\nseverity: blocking\n",
            );
            own(
                &world,
                &pr,
                "vote-4-1-codex.md",
                "## 1. keep: yes\nseverity: blocking\n",
            );
            own(&world, &pr, "findings-4.md", "## 1. blocking: a\n");
            own(
                &world,
                &pr,
                "vote-4-1-codex.md",
                "## 1. drop: no\nseverity: blocking\n",
            );
            lines(round_fetch(&fetch_args(&world, &[])));
            let read = |name: &str| fs::read_to_string(dir(&world).join(name)).expect(name);
            assert_eq!(read("vote-3-1-codex.md"), marker);
            assert_eq!(read("vote-3-1-opus.md"), marker);
            assert_eq!(
                read("vote-4-1-codex.md"),
                "## 1. keep: yes\nseverity: blocking\n"
            );
        }
    }

    // Acceptance 6.
    #[test]
    fn fetch_reads_every_pr_and_keeps_local_files_but_not_carried_copies() {
        for kind in KINDS {
            let (world, first, second) = world(kind);
            made_for_the_issue(&world, &second);
            let step_dir = dir(&world);
            own(&world, &second, "triage-1.md", "reviewers: codex\n");
            own(
                &world,
                &first,
                "findings-1-codex.md",
                "## 1. blocking: pr\n",
            );
            own(&world, &first, "findings-1-opus.md", "## 1. blocking: pr\n");
            own(
                &world,
                &first,
                "vote-1-1-codex.md",
                "## 1. keep: yes\nseverity: blocking\n",
            );
            fs::write(
                step_dir.join("findings-1-codex.md"),
                "## 1. blocking: local\n",
            )
            .expect("local");
            fs::write(
                step_dir.join("findings-1-opus.md"),
                "## 1. blocking: carried\n",
            )
            .expect("carried");
            fs::write(step_dir.join("vote-1-1-codex.md"), "none: codex failed\n").expect("marker");
            fs::write(
                step_dir.join("carried"),
                "findings-1-opus.md\nvote-1-1-codex.md\n",
            )
            .expect("carried list");
            let fetched = lines(round_fetch(&fetch_args(&world, &[&second])));
            assert_eq!(
                fetched,
                vec![
                    "kept findings-1-codex.md".to_owned(),
                    "fetched findings-1-opus.md over its carried copy".to_owned(),
                    "fetched triage-1.md".to_owned(),
                    "kept vote-1-1-codex.md".to_owned(),
                ]
            );
            let read = |name: &str| fs::read_to_string(step_dir.join(name)).expect(name);
            assert_eq!(read("findings-1-opus.md"), "## 1. blocking: pr\n");
            assert_eq!(read("findings-1-codex.md"), "## 1. blocking: local\n");
            assert_eq!(read("vote-1-1-codex.md"), "none: codex failed\n");
            let carried = read_carried(&step_dir).expect("list");
            assert_eq!(carried.names, ["vote-1-1-codex.md"]);
            assert_eq!(read("triage-1.md"), "reviewers: codex\n");
        }
    }

    /// Three copied reviews no PR holds are no review round.
    #[test]
    fn unverified_copies_do_not_count_toward_the_cap() {
        for kind in KINDS {
            let (world, _, _) = world(kind);
            let names = [1, 2, 3].map(|round| format!("findings-{round}-codex.md"));
            for name in &names {
                fs::write(dir(&world).join(name), "## 1. blocking: copied\n").expect("copy");
            }
            let list = names.join("\n") + "\n";
            fs::write(dir(&world).join("carried"), list).expect("list");
            let counted = lines(round_count(&fetch_args(&world, &[])));
            assert_eq!(counted.last().expect("count"), "reviews 0 of 3: none");
            let reviewed = lines(round_review(&fetch_args(&world, &[])));
            assert!(
                reviewed.contains(&"review 1 of 3".to_owned()),
                "{reviewed:?}"
            );
        }
    }

    /// A list that can't be read stays as it is while the directory can't be
    /// read whole: a shorter list would pass the copies it lacks as local.
    #[cfg(unix)]
    #[test]
    fn a_list_is_made_again_only_from_the_whole_directory() {
        use std::os::unix::fs::PermissionsExt as _;
        let (world, _, _) = world(ForgeKind::GitHub);
        let step_dir = dir(&world);
        fs::write(
            step_dir.join("findings-1-codex.md"),
            "## 1. blocking: copied\n",
        )
        .expect("copy");
        fs::write(step_dir.join("carried"), "findings-1").expect("torn");
        let mode = |mode| {
            fs::set_permissions(&step_dir, fs::Permissions::from_mode(mode)).expect("mode");
        };
        mode(0o300);
        let failed = round_fetch(&fetch_args(&world, &[]));
        mode(0o755);
        assert!(failed.is_err(), "{failed:?}");
        let list = || fs::read_to_string(step_dir.join("carried")).expect("list");
        assert_eq!(list(), "findings-1");
        round_fetch(&fetch_args(&world, &[])).expect("fetch");
        let carried = read_carried(&step_dir).expect("list");
        assert_eq!(carried.names, ["findings-1-codex.md"]);
    }

    /// A continuation that lists and writes its copies between the gate's
    /// reads of the list and of the files gives the gate no copy.
    #[test]
    fn a_copy_that_arrives_during_a_read_is_not_trusted() {
        let temp = tempfile::tempdir().expect("tmp");
        fs::write(temp.path().join("findings-1-codex.md"), "local").expect("local");
        let copy = "findings-2-codex.md";
        let mut reads = 0;
        let files = trusted_files(temp.path(), || {
            reads += 1;
            let list = read_carried(temp.path());
            if reads == 1 {
                write_carried(temp.path(), &[copy.to_owned()]).expect("list");
                fs::write(temp.path().join(copy), "copy").expect("copy");
            }
            list
        })
        .expect("files");
        assert_eq!(
            files.into_keys().collect::<Vec<_>>(),
            ["findings-1-codex.md"]
        );
    }

    /// A copy that arrives and is replaced by the posted text between the
    /// gate's two reads of the list leaves the list as empty as it was: the
    /// gate still reads the files again.
    #[test]
    fn a_copy_replaced_during_a_read_is_read_again() {
        let temp = tempfile::tempdir().expect("tmp");
        let dir = temp.path();
        let copy = "findings-1-codex.md";
        write_carried(dir, &[]).expect("empty list");
        let mut reads = 0;
        let files = trusted_files(dir, || {
            reads += 1;
            if reads == 2 {
                fs::write(dir.join(copy), "posted").expect("posted");
                write_carried(dir, &[]).expect("verified");
            }
            let list = read_carried(dir);
            assert_eq!(list.as_ref().expect("list").names, Vec::<String>::new());
            if reads == 1 {
                write_carried(dir, &[copy.to_owned()]).expect("list");
                fs::write(dir.join(copy), "copied").expect("copy");
            }
            list
        })
        .expect("files");
        assert_eq!(files.get(copy).map(String::as_str), Some("posted"));
        assert_eq!(reads, 3);
    }

    #[test]
    fn adopt_settles_one_answer_whichever_call_posted_first() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            let step_dir = dir(&world);
            let heads = format!("heads: {}\n", "a".repeat(40));
            let of = |text: &str| format!("{heads}## 1. blocking: {text}\n");
            own(&world, &pr, "findings-2-codex.md", &of("first"));
            fs::write(step_dir.join("findings-2-codex.md"), of("twin")).expect("local");
            let adopted = lines(adopt(&world, &pr, "findings-2-codex.md"));
            assert_eq!(adopted, vec!["adopted findings-2-codex.md".to_owned()]);
            assert_eq!(
                fs::read_to_string(step_dir.join("findings-2-codex.md")).expect("file"),
                of("first")
            );
            assert_eq!(
                lines(adopt(&world, &pr, "findings-2-codex.md")),
                vec!["same findings-2-codex.md".to_owned()]
            );
            for (reviewer, text) in [
                ("cursor", format!("{heads}{}", of("two lines"))),
                ("opus", of("short").replace(&"a".repeat(40), "abc1234")),
                ("fable", "## 1. blocking: none\n".to_owned()),
            ] {
                let file = format!("findings-2-{reviewer}.md");
                own(&world, &pr, &file, &text);
                fs::write(step_dir.join(&file), "result: none\n").expect("local");
                let error = adopt(&world, &pr, &file).expect_err("refused");
                assert!(error.starts_with(&format!("{file} has no one")), "{error}");
                // The same text here already is no better.
                fs::write(step_dir.join(&file), &text).expect("local");
                let error = adopt(&world, &pr, &file).expect_err("refused");
                assert!(error.starts_with(&format!("{file} has no one")), "{error}");
            }
            fs::write(step_dir.join("session-codex.md"), "019ae1c2-session\n").expect("session");
            assert_eq!(
                lines(adopt(&world, &pr, "session-codex.md")),
                vec!["none session-codex.md".to_owned()]
            );
            fs::write(step_dir.join("vote-2-1-codex.md"), "none: codex failed\n").expect("marker");
            own(
                &world,
                &pr,
                "vote-2-1-codex.md",
                "## 1. keep: yes\nseverity: blocking\n",
            );
            assert_eq!(
                lines(adopt(&world, &pr, "vote-2-1-codex.md")),
                vec!["kept vote-2-1-codex.md".to_owned()]
            );
            // A late call: a successor reserved round 3 past this call's round 1.
            fs::write(step_dir.join("findings-1-opus.md"), of("late")).expect("late");
            own(&world, &pr, "findings-1-opus.md", &of("counted"));
            fs::write(step_dir.join("round-3"), "").expect("reservation");
            assert_eq!(
                lines(adopt(&world, &pr, "findings-1-opus.md")),
                vec!["late findings-1-opus.md".to_owned()]
            );
            assert_eq!(
                fs::read_to_string(step_dir.join("findings-1-opus.md")).expect("file"),
                of("late")
            );
            assert!(adopt(&world, &pr, "findings-2.md").is_err());
            assert!(adopt(&world, &pr, "findings-9-codex.md").is_err());
        }
    }

    // Acceptance 7.
    #[test]
    fn rounds_are_never_given_twice() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            let forge: Arc<dyn RunForge> = world.forge.clone();
            let run = world.run.clone();
            let barrier = std::sync::Barrier::new(2);
            let mut numbers: Vec<String> = std::thread::scope(|scope| {
                let calls: Vec<_> = (0..2)
                    .map(|_| {
                        let (forge, run, barrier) = (forge.clone(), run.clone(), &barrier);
                        scope.spawn(move || {
                            set_test_forge(Some(forge));
                            barrier.wait();
                            let lines = lines(round(&round_args(&run, &[])));
                            set_test_forge(None);
                            lines.last().cloned().expect("round line")
                        })
                    })
                    .collect();
                calls
                    .into_iter()
                    .map(|call| call.join().expect("call"))
                    .collect()
            });
            numbers.sort();
            assert_eq!(numbers, ["round 1", "round 2"]);

            own(
                &world,
                &pr,
                "vote-4-1-codex.md",
                "## 1. keep: yes\nseverity: blocking\n",
            );
            fs::write(dir(&world).join("round-5"), "").expect("reservation");
            assert_eq!(
                lines(round(&round_args(&world.run, &[]))),
                vec!["fetched vote-4-1-codex.md".to_owned(), "round 6".to_owned()]
            );
            assert_eq!(
                reservations(&world),
                ["round-1", "round-2", "round-5", "round-6"]
            );
        }
    }

    // Acceptance 8 and 9.
    #[test]
    fn the_review_cap_counts_reviews_and_checks_but_not_the_after_check() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            let step_dir = dir(&world);
            for (name, text) in [
                ("round-1", ""),
                ("findings-1-codex.md", "## 1. blocking: a\n"),
                ("findings-1.md", "## 1. blocking: a\n"),
                ("round-2", ""),
                ("findings-2.md", "settled: 1\nlater: none\n"),
                ("round-3", ""),
                ("after-3.md", "after: 2\n"),
                ("findings-3.md", "after: 2\n"),
            ] {
                fs::write(step_dir.join(name), text).expect(name);
            }
            assert_eq!(
                lines(round_count(&fetch_args(&world, &[]))),
                vec!["none".to_owned(), "reviews 2 of 3: 1,2".to_owned()]
            );
            assert_eq!(
                lines(round_review(&fetch_args(&world, &[]))),
                vec![
                    "none".to_owned(),
                    "review 3 of 3".to_owned(),
                    "round 4".to_owned()
                ]
            );
            // Round 4's reservation wrote nothing yet: not counted.
            assert_eq!(
                lines(round_count(&fetch_args(&world, &[]))),
                vec!["none".to_owned(), "reviews 2 of 3: 1,2".to_owned()]
            );
            own(&world, &pr, "findings-4-codex.md", "## 1. blocking: b\n");
            let capped = round_review(&fetch_args(&world, &[])).expect("capped");
            assert_eq!(capped.code, 3);
            assert_eq!(
                capped.lines,
                vec![
                    "fetched findings-4-codex.md".to_owned(),
                    "capped 3: review rounds 1,2,4".to_owned()
                ]
            );
            assert_eq!(
                reservations(&world),
                ["round-1", "round-2", "round-3", "round-4"]
            );
        }
    }

    // #9141, rule 10: a migrated step's version-58 findings files on its
    // PRs count toward its cap, the recorder's own and another account's
    // none.
    #[test]
    fn a_migrated_steps_version_58_findings_count_toward_the_cap() {
        let last = |outcome: Result<Outcome, String>| lines(outcome).pop().unwrap_or_default();
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            let v58 = "heads: abcdef1\nread: src/lib.rs\n## 1. blocking: off by one\n";
            own(&world, &pr, "findings-1.md", v58);
            own(
                &world,
                &pr,
                "findings-2.md",
                "## 1. blocking: CI failed after agreement\nfailed lint\n",
            );
            comment(&world, &pr, "mallory", "findings-3.md", v58);
            assert_eq!(
                last(round_count(&fetch_args(&world, &[]))),
                "reviews 0 of 3: none"
            );
            assert!(!dir(&world).join("findings-3.md").exists());
            world
                .run
                .write(
                    "migrated",
                    "Migrated from protocol 1 at 2026-12-16T00:00:00Z: s1\n",
                )
                .expect("migrated");
            assert_eq!(
                last(round_count(&fetch_args(&world, &[]))),
                "reviews 1 of 3: 1"
            );
            own(&world, &pr, "findings-4-codex.md", "## 1. blocking: b\n");
            own(
                &world,
                &pr,
                "findings-5.md",
                "## 1. blocking: the job lint failed\n-\n",
            );
            let reviewed = lines(round_review(&fetch_args(&world, &[])));
            assert_eq!(
                reviewed[reviewed.len() - 2..],
                ["review 3 of 3".to_owned(), "round 6".to_owned()]
            );
            own(&world, &pr, "findings-6-codex.md", "## 1. blocking: c\n");
            let capped = round_review(&fetch_args(&world, &[])).expect("capped");
            assert_eq!(capped.code, 3);
            assert_eq!(
                capped.lines.last().map(String::as_str),
                Some("capped 3: review rounds 1,4,6")
            );
        }
    }

    // Acceptance 10.
    #[test]
    fn the_round_lock_waits_reclaims_and_never_takes_what_is_no_lock() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            let step_dir = dir(&world);
            let lock = step_dir.join(".round.lock");

            set_test_var("LARCH_IMPLEMENT_EPIC_ROUND_LOCK_SECONDS", "x");
            own(&world, &pr, "triage-1.md", "reviewers: codex\n");
            let refused = round(&round_args(&world.run, &[])).map(|outcome| outcome.lines);
            assert_eq!(
                refused,
                Err("LARCH_IMPLEMENT_EPIC_ROUND_LOCK_SECONDS must be a number of seconds, 0 or more"
                    .to_owned())
            );
            assert!(
                !step_dir.join("triage-1.md").exists(),
                "refused before the fetch"
            );

            set_test_var("LARCH_IMPLEMENT_EPIC_ROUND_LOCK_SECONDS", "0.2");
            fs::write(&lock, format!("{} round of s1 other\n", std::process::id()))
                .expect("live lock");
            let started = std::time::Instant::now();
            let held = round_review(&fetch_args(&world, &[]));
            assert!(
                held.as_ref().is_err_and(|why| why.contains("is held by")),
                "{held:?}"
            );
            assert!(started.elapsed() >= std::time::Duration::from_millis(200));
            assert!(reservations(&world).is_empty(), "nothing counted");
            assert!(!step_dir.join("triage-1.md").exists(), "nothing fetched");

            // No system gives a process pid i32::MAX: kill(2) finds none.
            let dead = i32::MAX;
            fs::write(&lock, format!("{dead} round of s1 gone\n")).expect("dead lock");
            assert_eq!(
                lines(round(&round_args(&world.run, &[])))
                    .last()
                    .map(String::as_str),
                Some("round 2")
            );
            assert!(!lock.exists(), "released");

            set_test_var("LARCH_IMPLEMENT_EPIC_ROUND_LOCK_SECONDS", "0");
            fs::create_dir(&lock).expect("directory");
            assert!(round(&round_args(&world.run, &[])).is_err());
            assert!(lock.is_dir(), "never taken");
            assert_eq!(reservations(&world), ["round-2"]);
        }
    }

    #[test]
    fn a_busy_take_over_of_a_dead_round_lock_is_waited_for_only_as_long_as_the_lock() {
        let dir = tempfile::tempdir().expect("dir");
        let lock = dir.path().join(".round.lock");
        let dead = format!("{} round of s1 gone\n", i32::MAX);
        fs::write(&lock, &dead).expect("dead lock");
        let marker = fs::File::create(dir.path().join(".round.lock.takeover")).expect("marker");
        marker.lock().expect("hold the marker");
        for seconds in [0.0, 0.2] {
            let started = std::time::Instant::now();
            let refused = RoundLock::take(dir.path(), "round of s1", seconds).err();
            let took = started.elapsed();
            assert!(
                refused.is_some_and(|why| why.contains("is held by")),
                "{seconds}"
            );
            // A take-over alone would be waited for a whole second.
            assert!(
                (Duration::from_secs_f64(seconds)..Duration::from_secs(1)).contains(&took),
                "{seconds}: {took:?}"
            );
            assert_eq!(fs::read_to_string(&lock).expect("lock"), dead);
        }
        drop(marker);
        drop(RoundLock::take(dir.path(), "round of s1", 0.0).expect("one try takes it"));
        assert!(!lock.exists(), "released");
    }

    #[test]
    fn takers_racing_a_dead_round_lock_beside_a_dead_reclaim_guard_go_one_at_a_time() {
        const TAKERS: usize = 3;
        let dir = tempfile::tempdir().expect("dir");
        let lock = dir.path().join(".round.lock");
        // What an older larch, killed while it reclaimed a lock, left.
        let guard = dir.path().join(".round.lock.reclaim");
        let left = format!("{} reclaim gone\n", i32::MAX);
        fs::write(&guard, &left).expect("dead guard");
        let inside = AtomicUsize::new(0);
        for _ in 0..25 {
            fs::write(&lock, format!("{} round of s1 gone\n", i32::MAX)).expect("dead lock");
            let start = Barrier::new(TAKERS);
            std::thread::scope(|scope| {
                for n in 0..TAKERS {
                    let (start, inside, dir, lock) = (&start, &inside, dir.path(), &lock);
                    scope.spawn(move || {
                        start.wait();
                        let who = format!("taker {n}");
                        let taken = RoundLock::take(dir, &who, 30.0).expect("taken");
                        assert_eq!(inside.fetch_add(1, Ordering::SeqCst), 0, "alone");
                        std::thread::sleep(Duration::from_millis(1));
                        let text = fs::read_to_string(lock).expect("lock");
                        assert!(text.contains(&who), "{text}");
                        inside.fetch_sub(1, Ordering::SeqCst);
                        drop(taken);
                    });
                }
            });
            assert!(!lock.exists(), "released");
        }
        assert_eq!(fs::read_to_string(&guard).expect("guard"), left, "unused");
    }

    #[test]
    fn failures_write_nothing() {
        for kind in KINDS {
            let (world, pr, _) = world(kind);
            own(&world, &pr, "triage-1.md", "reviewers: codex\n");
            world
                .forge
                .state()
                .failing
                .insert("current_user".to_owned());
            assert!(round_fetch(&fetch_args(&world, &[])).is_err());
            assert!(!dir(&world).join("triage-1.md").exists());
            assert!(round_fetch(&fetch_args(&world, &["not a pr"])).is_err());
            let mut other = fetch_args(&world, &[]);
            other.step = "s9".to_owned();
            assert!(round_fetch(&other).is_err());
            assert!(
                round_post(&RoundPostArgs {
                    run: world.run.dir.clone(),
                    step: "s1".to_owned(),
                    file: "../x.md".to_owned(),
                    what: None,
                    pr: Some(pr.clone()),
                    answered: None,
                    comment: None,
                    again: false,
                })
                .is_err()
            );
            assert!(
                round_post(&RoundPostArgs {
                    run: world.run.dir.clone(),
                    step: "s1".to_owned(),
                    file: "missing-1.md".to_owned(),
                    what: None,
                    pr: Some(pr),
                    answered: None,
                    comment: None,
                    again: false,
                })
                .is_err()
            );
        }
    }
}
