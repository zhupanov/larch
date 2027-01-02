#[cfg(test)]
pub mod review_engine_child_rounds_tests {
    use super::super::{
        child_rounds::{Child, folder, keep_checked, keep_claims, keep_gaps, keep_repairs},
        driving::save,
    };
    use crate::implement_epic_commands::{programs::set_test_programs, review_cli::ReviewClone};
    use larch_adapters::runtime::LarchRuntime;
    use larch_core::review_engine::{
        call::{CallId, Duty},
        checked::{Checked, Verdict},
        claims::{Claim, Group, Inventory, Outcome, Sorting},
        division::SINCE,
        left::{Cause, Gap, Gaps, Left},
        record::{Record, RecordRef, write},
        remainder::{read_remainder, remainder},
        repairs::{Due, Repairs, answered},
        rounds::{LAST_SEARCH, Next},
        settled::{Condition, Counts, Item, Said, Settled, Settlement},
        subject::{
            Assignment, ClaimId, ClaimRef, Commit, Digest, Evidence, EvidenceKind, FindingRef,
            ItemId, Party, Place, Revision, Severity, Unit,
        },
        verdict::{EXCHANGES, Grade, Side, Verdict as Word},
    };
    use larch_test_support::{RecordedGit, RunFolder, git};
    use std::{fmt::Write as _, fs, path::Path, sync::Arc};

    fn place(round: u8) -> Place {
        Place {
            subject: "acme/widgets#7".to_owned(),
            unit: Unit::Child {
                step: "7b".to_owned(),
            },
            round,
        }
    }

    fn call(round: u8, duty: Duty, reviewer: &str) -> CallId {
        CallId {
            place: place(round),
            reviewer: Party::new(reviewer).expect("party"),
            stands_for: None,
            assignment: Assignment::new("whole").expect("assignment"),
            duty,
            part: 1,
            attempt: 1,
        }
    }

    /// What `by` said of a claim.
    pub fn said(by: &str, side: Side, exchange: u32) -> Said {
        Said {
            by: Party::new(by).expect("party"),
            exchange,
            verdict: Word {
                claim: ClaimId::new("B001").expect("claim id"),
                side,
                grade: Grade::Moderate,
                why: "src/a.rs:3 shows it".to_owned(),
                changed: None,
            },
        }
    }

    /// What both voices said at once.
    pub fn settled(side: Side) -> Outcome {
        Outcome {
            private: false,
            side,
            said: ["child-generic", "child-peer"]
                .map(|by| said(by, side, 0))
                .into(),
            joined: Vec::new(),
        }
    }

    /// The settlement of `claims` with `items`.
    pub fn settlement(claims: &Inventory, items: Vec<Item>) -> Settlement {
        Settlement {
            calls: Vec::new(),
            place: claims.place.clone(),
            claims: named(claims),
            verdicts: vec![RecordRef {
                record: "review-verdicts".to_owned(),
                place: claims.place.clone(),
                digest: Digest::of("the verdicts"),
            }],
            contest: None,
            counts: Counts {
                claims: claims.claims.len(),
                ..Counts::default()
            },
            items,
        }
    }

    fn named<T: Record>(record: &T) -> RecordRef {
        RecordRef::of(record, &write(record).expect("written"))
    }

    /// A repository, and the review whose records are beside it.
    struct Review {
        folder: RunFolder,
        base: Commit,
    }

    /// What `child`'s review leaves, once it has ended.
    #[expect(
        clippy::redundant_closure_for_method_calls,
        reason = "the method alone is not general over the lifetime of the history"
    )]
    pub fn what_is_left(child: &Child) -> Result<Left, String> {
        child.history(|history| history.left())
    }

    impl Review {
        fn new() -> Self {
            let folder = RunFolder::new();
            let repo = folder.path().join("repo");
            fs::create_dir_all(&repo).expect("folder");
            git(&repo, &["init", "--quiet", "-b", "main"]);
            let base = commit(&repo, "base");
            Self { folder, base }
        }

        fn repo(&self) -> std::path::PathBuf {
            self.folder.path().join("repo")
        }

        fn dir(&self) -> std::path::PathBuf {
            self.folder.path().join("records")
        }

        /// The PR at a new commit, which changes the file `name`.
        fn push(&self, name: &str) -> Vec<Revision> {
            vec![Revision {
                of: "acme/widgets#12".to_owned(),
                base: self.base.clone(),
                head: commit(&self.repo(), name),
            }]
        }

        /// The next operation as whoever comes now reads it from the disk.
        fn next(&self, outside: &[Due]) -> Result<Next, String> {
            Child::load(&self.dir(), &place(1))?.history(|history| history.next(outside))
        }

        /// Repair what is due in a push that changes `name`.
        fn repair(&self, name: &str, outside: &[Due]) {
            let Ok(Next::Repair { round, due }) = self.next(outside) else {
                panic!("{:?}", self.next(outside));
            };
            let now = self.push(name);
            let mut text = String::new();
            for due in &due {
                let _ = write!(
                    text,
                    "## {}. fixed in {}\nchange: it asks for the length\nfailed: run crash: it fails\ncase 1: test cut_file: refused\nnearby: none: no other reader\nrecovery: none: it writes nothing\nelsewhere: no other\n",
                    due.cause, now[0].head
                );
            }
            let repairs = answered((&place(round), &now), &due, &text, &|_| true).expect("answers");
            for _ in 0..2 {
                self.keep(&repairs).expect("kept");
            }
        }

        fn keep(&self, repairs: &Repairs) -> Result<(), String> {
            let runner = RecordedGit::new("child_rounds");
            let repo = self.repo();
            let clone = ReviewClone::new(&repo, &runner);
            let runtime = LarchRuntime::current_thread().expect("runtime");
            runtime.block_on(keep_repairs(&self.dir(), &clone, repairs))
        }

        /// Check the last repairs, none of which is done.
        fn check(&self) {
            let Ok(Next::Check { round }) = self.next(&[]) else {
                panic!("{:?}", self.next(&[]));
            };
            let child = Child::load(&self.dir(), &place(1)).expect("loaded");
            let repairs = child.history(|history| {
                let last = history.rounds.last().expect("a round");
                last.repairs.last().expect("repairs").repairs.clone()
            });
            let checked = Checked {
                call: call(round, Duty::Check, "child-generic"),
                repairs: named(&repairs),
                revisions: repairs.revisions.clone(),
                verdicts: (repairs.due.iter())
                    .map(|due| Verdict {
                        cause: due.cause.clone(),
                        done: false,
                        why: "the test fails".to_owned(),
                        cases: Vec::new(),
                    })
                    .collect(),
                raised: Vec::new(),
                dispute: None,
            };
            keep_round(&self.dir(), &checked);
        }

        fn left(&self) -> Result<Left, String> {
            what_is_left(&Child::load(&self.dir(), &place(1))?)
        }
    }

    /// Keep `checked` and, in the second round, the claims of a search that found nothing
    /// beside it.
    pub fn keep_round(dir: &Path, checked: &Checked) {
        keep_checked(dir, checked).expect("kept");
        let round = checked.call.place.round;
        if round != LAST_SEARCH {
            return;
        }
        let first = Place {
            round: 1,
            ..checked.call.place.clone()
        };
        let child = Child::load(dir, &first).expect("loaded");
        let before: Vec<_> = (child.rounds()[..usize::from(round) - 1].iter())
            .filter_map(|it| it.claims.clone())
            .collect();
        let mut claims = checked.inventory(&before).expect("claims");
        claims.answered.push(CallId {
            duty: Duty::Search,
            assignment: Assignment::new(SINCE).expect("assignment"),
            ..checked.call.clone()
        });
        keep_claims(dir, &claims).expect("kept");
    }

    fn commit(repo: &Path, name: &str) -> Commit {
        fs::write(repo.join(name), name).expect("written");
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "--quiet", "-m", name]);
        Commit::new(&git(repo, &["rev-parse", "HEAD"])).expect("commit")
    }

    /// The claims of the first round: none, or one that is to be repaired.
    fn claims(revisions: Vec<Revision>, kept: bool) -> Inventory {
        let id = ClaimId::new("B001").expect("claim id");
        let claim = Claim {
            id: id.clone(),
            title: "a cut file".to_owned(),
            at: "src/a.rs:3".to_owned(),
            texts: vec!["it reads as empty".to_owned()],
            from: vec![FindingRef {
                place: place(1),
                finder: Party::new("child-proposer").expect("party"),
                assignment: Assignment::new("whole").expect("assignment"),
                number: 1,
                record: Digest::of("the search"),
            }],
            older: None,
            beside: None,
            carried: std::collections::BTreeSet::new(),
            kept: false,
        };
        let group = Group {
            claims: vec![id],
            outcome: settled(Side::Repair),
        };
        Inventory {
            place: place(1),
            revisions,
            answered: vec![
                call(1, Duty::Search, "child-generic"),
                call(1, Duty::Search, "child-proposer"),
            ],
            coverage: Vec::new(),
            claims: kept.then_some(claim).into_iter().collect(),
            known: Vec::new(),
            sorting: Sorting::Ended {
                calls: (kept
                    .then(|| call(1, Duty::Position, "child-peer"))
                    .into_iter())
                .collect(),
                groups: kept.then_some(group).into_iter().collect(),
            },
        }
    }

    fn red_job() -> Due {
        Due {
            cause: Cause::Job("CI/test".to_owned()),
            severity: Severity::Blocking,
            failure: "it fails".to_owned(),
            required: "it passes".to_owned(),
            cases: Vec::new(),
            proof: "it runs".to_owned(),
            evidence: Vec::new(),
        }
    }

    /// Acceptance 1: three rounds, each operation by someone who has only the
    /// records, and what the last push changed from the commits.
    #[test]
    fn a_review_goes_on_from_its_records_to_the_end() {
        let review = Review::new();
        assert_eq!(review.next(&[]), Ok(Next::Search));
        let found = claims(review.push("change"), false);
        keep_claims(&review.dir(), &found).expect("kept");
        keep_claims(&review.dir(), &found).expect("the same again");
        keep_claims(&review.dir(), &claims(found.revisions, true)).expect_err("others");
        assert_eq!(review.next(&[]), Ok(Next::Agree { round: 1 }));
        review.repair("one", &[red_job()]);
        review.left().expect_err("the check is due");
        review.check();
        review.repair("two", &[]);
        review.check();
        review.repair("three", &[]);
        assert_eq!(review.next(&[]), Ok(Next::Agree { round: 3 }));
        let left = review.left().expect("left");
        assert_eq!((left.place, left.repairs.len()), (place(3), 1));
        assert_eq!(left.repairs[0].changes[0].paths, ["three"]);

        // A round or a push that went missing is said, whatever is left of it.
        fs::remove_file(folder(&review.dir(), 2).join("repairs-1.json")).expect("removed");
        review
            .next(&[])
            .expect_err("the third round was opened by nothing");
        fs::remove_dir_all(folder(&review.dir(), 2)).expect("removed");
        review.next(&[]).expect_err("a round is missing");
    }

    /// What comes before or after the commit that the answer names is read by nobody after
    /// the last round, so it isn't taken for a part of the repair.
    #[test]
    fn a_last_repair_brings_nothing_that_it_does_not_name() {
        a_last_repair_with_another_commit("before");
        a_last_repair_with_another_commit("after");
        a_last_repair_with_another_commit("rebased");
    }

    fn a_last_repair_with_another_commit(stands: &str) {
        set_test_programs(Arc::new(RecordedGit::new("child_rounds")));
        let review = Review::new();
        let own = review.repo();
        git(&own, &["checkout", "--quiet", "-b", "pr"]);
        keep_claims(&review.dir(), &claims(review.push("change"), false)).expect("kept");
        review.repair("one", &[red_job()]);
        review.check();
        review.repair("two", &[]);
        review.check();
        let Ok(Next::Repair { round: 3, due }) = review.next(&[]) else {
            panic!("{:?}", review.next(&[]));
        };
        let head = |name: &str| review.push(name).remove(0).head;
        if stands == "rebased" {
            // As the forge does where the landing finds the PR behind its target.
            git(&own, &["checkout", "--quiet", "main"]);
            commit(&own, "newer");
            git(&own, &["checkout", "--quiet", "-B", "pr", "main"]);
            for name in ["change", "one", "two"] {
                commit(&own, name);
            }
        }
        let (fix, unread) = if stands != "before" {
            (head("three"), head("unrelated"))
        } else {
            let unread = head("unrelated");
            (head("three"), unread)
        };
        // Neither the target's commit, its plain merge nor an empty commit has to be named.
        git(&own, &["checkout", "--quiet", "main"]);
        let base = commit(&own, "theirs");
        git(&own, &["checkout", "--quiet", "pr"]);
        git(&own, &["merge", "--quiet", "--no-edit", "main"]);
        git(&own, &["commit", "--quiet", "--allow-empty", "-m", "none"]);
        let now = [Revision {
            of: "acme/widgets#12".to_owned(),
            base,
            head: Commit::new(&git(&own, &["rev-parse", "HEAD"])).expect("commit"),
        }];
        let fixed = |change: &str| {
            let text = format!(
                "## job CI/test. fixed in {fix}\nchange: {change}\nfailed: run crash: it fails\ncase 1: test cut_file: refused\nnearby: none: no other reader\nrecovery: none: it writes nothing\nelsewhere: no other\n"
            );
            let repairs = answered((&place(3), &now), &due, &text, &|_| true).expect("answers");
            review.keep(&repairs)
        };
        let refused = fixed("it waits").expect_err("unread");
        let only = format!("no answer names {unread}: ");
        assert!(refused.contains(&only), "{refused}");
        // A commit of another project, which has none in common with this one.
        let beside = own.join("beside");
        fs::create_dir(&beside).expect("a folder");
        git(&beside, &["init", "--quiet", "-b", "main"]);
        let other = commit(&beside, "elsewhere");
        let (from, to) = (beside.to_string_lossy(), "+refs/heads/main:refs/other/main");
        git(&own, &["fetch", "--quiet", &from, to]);
        fixed(&format!("it waits, to {other}")).expect_err("another project's");
        let both = format!("it waits, to {other} and {unread}");
        fixed(&both).expect("all of it is the repair");
    }

    /// A finder that was out is on record, or the review doesn't go on.
    #[test]
    fn a_gap_outlives_the_session_that_met_it() {
        let review = Review::new();
        let mut found = claims(review.push("change"), false);
        found.answered.pop();
        keep_claims(&review.dir(), &found).expect("kept");
        review.next(&[]).expect_err("the proposer is missing");
        let gaps = Gaps {
            place: place(1),
            gaps: vec![Gap {
                reviewer: Party::new("child-proposer").expect("party"),
                assignment: Assignment::new("whole").expect("assignment"),
                what: None,
                why: "both attempts failed".to_owned(),
            }],
        };
        for _ in 0..2 {
            keep_gaps(&review.dir(), &gaps).expect("kept");
        }
        assert_eq!(review.next(&[]), Ok(Next::Agree { round: 1 }));
        assert_eq!(review.left().expect("left").gaps, gaps.gaps);
        let child = Child::load(&review.dir(), &place(1)).expect("the review");
        let who = child.hand_back().swap_remove(0).1;
        assert!(who.contains("(out: child-proposer)"), "{who}");
    }

    /// Answers that don't say what the push did are kept by nothing, and the
    /// author can give them again.
    #[test]
    fn a_push_is_held_to_its_answers_before_it_is_kept() {
        let review = Review::new();
        let read = review.push("change");
        keep_claims(&review.dir(), &claims(read.clone(), false)).expect("kept");
        let answer = |now: &[Revision], text: &str| {
            answered((&place(1), now), &[red_job()], text, &|_| true).expect("answers")
        };
        let fixed = |now: &[Revision]| {
            answer(
                now,
                &format!(
                    "## job CI/test. fixed in {}\nchange: it waits\nfailed: run crash: it fails\ncase 1: test cut_file: refused\nnearby: none: no other reader\nrecovery: none: it writes nothing\nelsewhere: no other\n",
                    now[0].head
                ),
            )
        };
        let left = "## job CI/test. left: infrastructure: the runner was lost\n";
        review.keep(&fixed(&read)).expect_err("nothing was pushed");
        review
            .keep(&answer(&read, left))
            .expect("left where it was");
        assert_eq!(review.next(&[]), Ok(Next::Agree { round: 1 }));
        let now = review.push("more");
        review
            .keep(&answer(&now, left))
            .expect_err("nobody reviewed it");
        review.keep(&fixed(&now)).expect("a repair");
        assert_eq!(review.next(&[]), Ok(Next::Check { round: 2 }));
    }

    /// Contract 12: the target's changes alone keep the review.
    #[test]
    fn an_update_from_the_target_alone_opens_no_round() {
        for own in [false, true] {
            let review = Review::new();
            let repo = review.repo();
            git(&repo, &["checkout", "--quiet", "-b", "pr"]);
            let read = review.push("change");
            keep_claims(&review.dir(), &claims(read, false)).expect("kept");
            git(&repo, &["checkout", "--quiet", "main"]);
            let base = commit(&repo, "theirs");
            git(&repo, &["checkout", "--quiet", "pr"]);
            git(&repo, &["merge", "--quiet", "--no-edit", "main"]);
            if own {
                commit(&repo, "mine");
            }
            let now = vec![Revision {
                of: "acme/widgets#12".to_owned(),
                base,
                head: Commit::new(&git(&repo, &["rev-parse", "HEAD"])).expect("commit"),
            }];
            let left = "## job CI/test. left: target: main had the failure\n";
            let answer = answered((&place(1), &now), &[red_job()], left, &|_| true);
            let kept = review.keep(&answer.expect("answers"));
            assert_eq!(kept.is_err(), own, "{kept:?}");
            assert_eq!(review.next(&[]), Ok(Next::Agree { round: 1 }));
            if !own {
                let left = review.left().expect("left");
                assert_eq!(left.revisions, now);
                assert!(left.is_empty());
            }
        }
    }

    /// The records of the two voices are read where the command wrote them.
    #[test]
    fn a_settled_claim_is_due_with_its_condition() {
        let review = Review::new();
        let claims = claims(review.push("change"), true);
        let round = folder(&review.dir(), 1);
        fs::create_dir_all(&round).expect("folder");
        save(&round, "sorted.json", &claims).expect("sorted");
        assert_eq!(review.next(&[]), Ok(Next::Settle { round: 1 }));
        let item = Item {
            id: ItemId::new("7b-1").expect("item id"),
            claims: vec![ClaimRef {
                place: place(1),
                claim: claims.claims[0].id.clone(),
            }],
            finders: claims.claims[0].from.clone(),
            outcome: Settled::Repair {
                severity: Severity::Blocking,
                condition: Condition {
                    failure: "a cut file reads as empty".to_owned(),
                    required: "it is refused by name".to_owned(),
                    cases: Vec::new(),
                    proof: "cut it at every byte".to_owned(),
                    ways: Vec::new(),
                },
            },
            evidence: vec![Evidence {
                kind: EvidenceKind::Test,
                reference: "cut_file".to_owned(),
                shows: "the tail is gone".to_owned(),
            }],
            said: vec![said("child-generic", Side::Repair, 0)],
            apart: None,
            known: None,
        };
        let mut settlement = settlement(&claims, vec![item]);
        save(&round, "settlement.json", &settlement).expect("settlement");
        let Ok(Next::Repair { round: 1, due }) = review.next(&[red_job()]) else {
            panic!("{:?}", review.next(&[red_job()]));
        };
        assert_eq!(due.len(), 2, "the red job goes with it");
        assert_eq!(due[0].required, "it is refused by name");
        let severities = || {
            let child = Child::load(&review.dir(), &place(1)).expect("the review");
            let keys = child.hand_back();
            let critical = ["; 0 of", "; 1 of"].map(|of| keys[0].1.contains(of));
            (critical, keys[3].1.clone())
        };
        assert_eq!(severities(), ([true, false], "1".to_owned()));
        let Settled::Repair { severity, .. } = &mut settlement.items[0].outcome else {
            panic!("no repair");
        };
        *severity = Severity::Critical;
        save(&round, "settlement.json", &settlement).expect("settlement");
        assert_eq!(severities(), ([false, true], "1".to_owned()));
    }

    /// Two rounds' checks, and in the first round the search, by the stand-in of the
    /// generic reviewer; `apart` claims on which it and its peer stay apart.
    fn with_stand_ins(review: &Review, apart: usize) {
        let mut found = claims(review.push("change"), true);
        found.answered[0].reviewer = Party::new("child-generic-substitute").expect("party");
        found.answered[0].stands_for = Some(Party::new("child-generic").expect("party"));
        let one = found.claims[0].clone();
        let Sorting::Ended { groups, .. } = &mut found.sorting else {
            panic!("unsorted");
        };
        let group = groups[0].clone();
        for number in 2..=u32::try_from(apart).expect("few") {
            let id = ClaimId::new(&format!("B{number:03}")).expect("claim id");
            let mut claim = one.clone();
            claim.id = id.clone();
            claim.from[0].number = number;
            found.claims.push(claim);
            groups.push(Group {
                claims: vec![id],
                ..group.clone()
            });
        }
        keep_claims(&review.dir(), &found).expect("kept");
        let evidence = || {
            vec![Evidence {
                kind: EvidenceKind::Test,
                reference: "cut_file".to_owned(),
                shows: "the tail is gone".to_owned(),
            }]
        };
        let numbered = || {
            found.claims.iter().zip(1..).map(|(claim, number)| {
                let of = ClaimRef {
                    place: place(1),
                    claim: claim.id.clone(),
                };
                let id = ItemId::new(&format!("7b-{number}")).expect("item id");
                (id, vec![of], claim)
            })
        };
        let items = numbered().map(|(id, claims, claim)| Item {
            id,
            claims,
            finders: claim.from.clone(),
            outcome: Settled::Repair {
                severity: Severity::Critical,
                condition: Condition {
                    failure: "a cut file reads as empty".to_owned(),
                    required: "it is refused by name".to_owned(),
                    cases: Vec::new(),
                    proof: "cut it at every byte".to_owned(),
                    ways: Vec::new(),
                },
            },
            evidence: evidence(),
            said: vec![
                said("child-generic-substitute", Side::Repair, EXCHANGES),
                said("child-peer", Side::Leave, EXCHANGES),
            ],
            apart: Some("one voice maintains that it is severe".to_owned()),
            known: None,
        });
        let settlement = settlement(&found, items.collect());
        save(&folder(&review.dir(), 1), "settlement.json", &settlement).expect("settlement");
    }

    /// #9558, acceptance 6: what a child of three rounds, stand-ins and carried
    /// disagreements hands back is short, and whoever comes later has all of it
    /// from the records and the remainder.
    #[test]
    fn three_rounds_with_disagreements_hand_back_briefly() {
        const APART: usize = 6;
        let review = Review::new();
        with_stand_ins(&review, APART);
        review.repair("one", &[red_job()]);
        review.check();
        review.repair("two", &[]);
        review.check();
        review.repair("three", &[]);
        assert_eq!(review.next(&[]), Ok(Next::Agree { round: 3 }));

        let child = Child::load(&review.dir(), &place(1)).expect("a successor's");
        let keys = child.hand_back();
        let of = |key: &str| &*keys.iter().find(|(name, _)| *name == key).expect(key).1;
        let first = "1 child-generic-substitute (for child-generic) child-proposer, 2 ";
        assert!(of("reviewers").starts_with(first), "{keys:?}");
        assert!(of("reviewers").contains(", 3 "), "{keys:?}");
        assert_eq!((of("contested"), of("rounds")), ("6", "3"));
        let text: usize = keys
            .iter()
            .map(|(key, value)| key.len() + value.len() + 3)
            .sum();
        assert!(text < 400, "{keys:?}");

        let left = what_is_left(&child).expect("left");
        assert_eq!(
            (left.disagreements.len(), left.repairs.len()),
            (APART, APART + 1)
        );
        let files = remainder(&left).expect("its text");
        assert_eq!(files.len(), 1, "one file has it all");
        // By what the hand-back names, and nothing else.
        let (records, name) = (of("reviewers").split_once("; records "))
            .and_then(|(_, rest)| rest.split_once("; left "))
            .expect("the references");
        let of_the_rounds = "review-1 to review-3; calls reviews/";
        assert!(records.starts_with(of_the_rounds), "{records}");
        let read = read_remainder(name, Some(&files[0]), &place(3));
        assert_eq!(read, Ok(Some(left)));
    }
}
