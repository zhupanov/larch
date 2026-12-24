//! The owner's hand-back under protocol 2 (#9172): its keys recorded and its
//! refusals, each changing nothing, on both fake forges; and version 58's
//! hand-back recorded as before on a resumed version-58 fixture.
#[cfg(test)]
mod handback_v2_tests {
    use super::super::{
        FakeWorkspace, World, block_on, lines, names, v58_fixtures::v58_fixture_tests,
    };
    use crate::implement_epic_commands::{
        BriefArgs, Outcome, Run, StepOnlyArgs,
        checkpoint::start_run,
        landing::{land, record_landing},
        steps,
    };
    use larch_core::implement_epic::{
        forge::{ChangeState, ForgeKind},
        ops::ChildStatus,
        table::{Review, StateTable, Step, StepKind, StepState},
    };
    use std::fmt::Write as _;

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const KEPT: &str = "89abcdef0123456789abcdef0123456789abcdef";
    /// The head of a step's second PR, so that a kept head shows its PR.
    const KEPT_SECOND: &str = "fedcba9876543210fedcba9876543210fedcba98";
    const COMMIT: &str = "c0ffee1c0ffee1c0ffee1c0ffee1c0ffee1c0ffe";

    fn issue(kind: ForgeKind, number: u32) -> String {
        format!("{}#{number}", names(kind).app)
    }

    fn pr(kind: ForgeKind, number: u32) -> String {
        format!("{}{}{number}", names(kind).app, names(kind).change)
    }

    /// A protocol-2 run: an epic with children `#2` to `#6`, and steps `s2`
    /// doing with no PR, `s3` doing at PR 50, `s4` in review at PR 51, `s5`
    /// in review at PRs 52 and 53 (heads `KEPT` and `KEPT_SECOND`), and `n1`
    /// doing with no issue.
    fn world(kind: ForgeKind) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        for number in 2..=6 {
            let reference = issue(kind, number);
            world
                .forge
                .add_issue(&reference, &format!("Leaf {number}"), "A leaf.\n");
            world
                .forge
                .state()
                .issues
                .get_mut(&reference)
                .expect("child")
                .parent = Some(n.epic.to_owned());
        }
        world.run.write("protocol", "2\n").expect("protocol");
        let mut steps = Vec::new();
        for (name, number, state, prs) in [
            ("s2", Some(2), StepState::Doing, &[][..]),
            ("s3", Some(3), StepState::Doing, &[50][..]),
            ("s4", Some(4), StepState::Review, &[51][..]),
            ("s5", Some(5), StepState::Review, &[52, 53][..]),
            ("n1", None, StepState::Doing, &[][..]),
        ] {
            let reference = number.map(|number| issue(kind, number));
            let mut step = Step::new(name, StepKind::Issue, reference.as_deref());
            step.state = state;
            step.mr = prs.iter().map(|number| pr(kind, *number)).collect();
            step.head = [KEPT, KEPT_SECOND][..prs.len()]
                .iter()
                .map(|head| (*head).to_owned())
                .collect();
            step.decided_alone = Some(0);
            steps.push(step);
        }
        world
            .run
            .save_table(&StateTable::new(steps))
            .expect("table");
        world
            .run
            .write("running", "s2\ns3\ns4\ns5\nn1\n")
            .expect("running");
        world
    }

    /// A full protocol-2 hand-back of `verdict` for `step` at PR 50, with
    /// `extra` replacing a key or, for a key not in the form, added as a line.
    fn form(kind: ForgeKind, step: &str, verdict: &str, extra: &[(&str, &str)]) -> String {
        let mr = pr(kind, 50);
        let mut fields: Vec<(&str, String)> = [
            ("step", step),
            ("verdict", verdict),
            ("mr", &mr),
            ("head", HEAD),
            ("merged", "-"),
            ("landing", "-"),
            ("approvals", "none"),
            ("done_by", "-"),
            ("red_after", "0"),
            ("risk", "moderate touches the parser"),
            ("reviewers", "review 1 codex cursor; check 2 cursor"),
            ("contested", "1"),
            ("settled", "accepted 2 agreed 1 majority 0 tie 0 dropped 0"),
            ("rounds", "2"),
            ("blocking", "1"),
            ("other", "2"),
            ("capped", "0"),
            ("decided_alone", "2"),
            ("escalate", "none"),
            ("found", "none"),
            ("next", "-"),
            ("left", "none"),
        ]
        .iter()
        .map(|(key, value)| (*key, (*value).to_owned()))
        .collect();
        let mut text = String::new();
        for (key, value) in extra {
            match fields.iter_mut().find(|(k, _)| k == key) {
                Some(field) => field.1 = (*value).to_owned(),
                None => {
                    let _ = writeln!(text, "{key}: {value}");
                }
            }
        }
        let mut full = String::new();
        for (key, value) in fields.iter().filter(|(_, value)| value != "(drop)") {
            let _ = writeln!(full, "{key}: {value}");
        }
        full.push_str(&text);
        full
    }

    fn record(world: &World, step: &str, text: &str) -> Result<Outcome, String> {
        let dir = world.run.step_dir(step).expect("dir");
        std::fs::write(dir.join("handback.md"), text).expect("handback");
        super::super::reviewed_for(&dir, text);
        steps::record(&StepOnlyArgs {
            run: world.run.dir.clone(),
            step: step.to_owned(),
        })
    }

    fn log(world: &World, step: &str) -> String {
        std::fs::read_to_string(world.run.dir.join("steps").join(step).join("log.md"))
            .unwrap_or_default()
    }

    fn row(world: &World, step: &str) -> Step {
        world
            .run
            .table()
            .expect("table")
            .get(step)
            .expect("step")
            .clone()
    }

    /// Record `text` for `step`: refused, with the table, the running list,
    /// the step's log, its `next-phase` file and the forge all unchanged.
    fn refused(world: &World, step: &str, text: &str) -> String {
        let next_phase = world.run.step_dir(step).expect("dir").join("next-phase");
        let before = (
            world.run.read("state.tsv"),
            world.run.lists(),
            log(world, step),
            std::fs::read_to_string(&next_phase).ok(),
            world.forge.state().calls.len(),
        );
        let fault = record(world, step, text).expect_err("refused");
        let after = (
            world.run.read("state.tsv"),
            world.run.lists(),
            log(world, step),
            std::fs::read_to_string(&next_phase).ok(),
            world.forge.state().calls.len(),
        );
        assert_eq!(after, before, "{fault}");
        fault
    }

    fn comments(world: &World, reference: &str) -> Vec<String> {
        world.forge.state().issues[reference]
            .comments
            .iter()
            .map(|comment| comment.body.clone())
            .collect()
    }

    /// s3's `more` hand-back, with no review run, at round 3's fix.
    fn more(kind: ForgeKind) -> String {
        form(
            kind,
            "s3",
            "more",
            &[
                ("next", "round 3 fix (start at finding 2)"),
                ("blocking", "-"),
            ],
        )
    }

    /// Acceptance 2 to 4: `more` and its next phase, escalations, and heads.
    fn next_escalations_and_heads(kind: ForgeKind) {
        let world = world(kind);
        let s3 = world.run.step_dir("s3").expect("dir");

        // 2: a more hand-back keeps its phase for the successor. With no
        // review run, the step stays doing.
        assert_eq!(lines(record(&world, "s3", &more(kind))), ["next more"]);
        assert_eq!(
            std::fs::read_to_string(s3.join("next-phase")).expect("next-phase"),
            "round 3 fix\nstart at finding 2\n"
        );
        assert!(
            refused(&world, "s3", &form(kind, "s3", "more", &[]))
                .starts_with("a more hand-back names")
        );
        assert_eq!(
            refused(
                &world,
                "s3",
                &form(kind, "s3", "agreed", &[("next", "first review")])
            ),
            "next is a more hand-back's alone"
        );

        // 3: no review item leaves the step; a stuck owner is recorded.
        assert_eq!(
            refused(
                &world,
                "s3",
                &form(
                    kind,
                    "s3",
                    "escalate",
                    &[("escalate", "disputed findings-3.md 1,2")]
                )
            ),
            "a review item is never escalated: the step's panel decides it, then its owner"
        );
        let stuck = form(
            kind,
            "s3",
            "escalate",
            &[
                ("escalate", "stuck no-reviewer codex and cursor out"),
                ("blocking", "-"),
            ],
        );
        assert_eq!(
            lines(record(&world, "s3", &stuck)),
            [
                "escalate stuck no-reviewer codex and cursor out",
                "next escalate"
            ]
        );
        assert!(
            !s3.join("next-phase").exists(),
            "any other verdict removes it"
        );
        assert_eq!(row(&world, "s3").state, StepState::Doing);

        // 4: heads.
        let short = refused(
            &world,
            "s3",
            &form(kind, "s3", "agreed", &[("head", &HEAD[..12])]),
        );
        assert!(
            short.contains("want each PR's head as its 40 hex digits"),
            "{short}"
        );
        let two = format!("{},{}", pr(kind, 52), pr(kind, 53));
        assert_eq!(
            refused(&world, "s5", &form(kind, "s5", "agreed", &[("mr", &two)])),
            "one head per PR"
        );
        // A `-` keeps the row's head of that PR, never another PR's.
        let staged = format!("-,{HEAD}");
        let staged_at = |step: &str, prs: [u32; 2]| {
            let mr = format!("{},{}", pr(kind, prs[0]), pr(kind, prs[1]));
            form(kind, step, "agreed", &[("mr", &mr), ("head", &staged)])
        };
        assert_eq!(
            refused(&world, "s5", &staged_at("s5", [54, 53])),
            format!(
                "head - for {}: the step's row has no head of it to keep",
                pr(kind, 54)
            )
        );
        // The heads read as `-` are merged PRs, as the gate confirms.
        for (number, head) in [(53, KEPT_SECOND), (51, KEPT)] {
            let merged = pr(kind, number);
            world.forge.add_change(&merged, "feature", head);
            let mut state = world.forge.state();
            state.changes.get_mut(&merged).expect("change").state = ChangeState::Merged;
        }
        let recorded = lines(record(&world, "s5", &staged_at("s5", [53, 52])));
        assert_eq!(recorded, ["next agreed"]);
        assert_eq!(row(&world, "s5").head, [KEPT_SECOND, HEAD]);
        // A stacked PR added since the last record, the first merged.
        let recorded = lines(record(&world, "s4", &staged_at("s4", [51, 54])));
        assert_eq!(recorded, ["next agreed"]);
        assert_eq!(row(&world, "s4").head, [KEPT, HEAD]);
    }

    /// Acceptance 5, 6 and 1: counts, `blocking: -`, and a full agreed
    /// hand-back.
    fn counts_and_agreement(kind: ForgeKind) {
        let world = world(kind);
        let s3 = world.run.step_dir("s3").expect("dir");

        // 5 and 6: counts are bare numbers; `blocking: -` lands only a step
        // already in review.
        for (key, value) in [
            ("rounds", "0 (count failed)"),
            ("contested", "two"),
            ("blocking", "1 blocking"),
        ] {
            let fault = refused(&world, "s4", &form(kind, "s4", "agreed", &[(key, value)]));
            assert!(
                fault.starts_with(&format!(
                    "\"{key}: {value}\" is no number: want a bare number"
                )),
                "{fault}"
            );
        }
        let dash = |step: &str| form(kind, step, "agreed", &[("blocking", "-")]);
        let fault = refused(&world, "s3", &dash("s3"));
        assert!(
            fault.starts_with("blocking - is for a step already in review"),
            "{fault}"
        );
        assert_eq!(lines(record(&world, "s4", &dash("s4"))), ["next agreed"]);
        assert_eq!(row(&world, "s4").state, StepState::Agreed);

        // 1: a full agreed hand-back from doing: its fields, review then
        // agreed, decided_alone, and the next-phase file removed.
        assert_eq!(lines(record(&world, "s3", &more(kind))), ["next more"]);
        assert!(s3.join("next-phase").exists());
        assert_eq!(
            lines(record(&world, "s3", &form(kind, "s3", "agreed", &[]))),
            ["next agreed"]
        );
        let step = row(&world, "s3");
        assert_eq!(step.state, StepState::Agreed);
        assert_eq!(step.review, Review::Agreed);
        assert_eq!(
            (step.mr, step.head),
            (vec![pr(kind, 50)], vec![HEAD.to_owned()])
        );
        assert_eq!(
            (step.rounds, step.blocking, step.other, step.decided_alone),
            (2, 1, 2, Some(2))
        );
        assert!(!s3.join("next-phase").exists());
        assert!(!world.run.lists().running.contains(&"s3".to_owned()));
    }

    #[test]
    fn keys_are_recorded_and_refused_on_both_forges() {
        for kind in KINDS {
            next_escalations_and_heads(kind);
            counts_and_agreement(kind);
        }
    }

    /// #9199 acceptance 12: a hand-back's `approvals bypassed` line joins
    /// the step's note once, `|` in what it bypassed written as `/`.
    #[test]
    fn a_bypassed_approvals_line_joins_the_note() {
        let kind = ForgeKind::GitHub;
        let world = world(kind);
        let line = format!(
            "approvals|bypassed|ruleset a|b: 1 approving review(s)|https://forge.test/{}",
            pr(kind, 51)
        );
        let text = form(kind, "s4", "agreed", &[("approvals", &line)]);
        assert_eq!(lines(record(&world, "s4", &text)), ["next agreed"]);
        let added = "approvals bypassed ruleset a/b: 1 approving review(s)";
        assert_eq!(row(&world, "s4").note, added);
        let mut table = world.run.table().expect("table");
        table.get_mut("s4").expect("s4").note = format!("carried from s3; {added}");
        world.run.save_table(&table).expect("table");
        record(&world, "s4", &format!("{text}\n")).expect("again");
        assert_eq!(row(&world, "s4").note, format!("carried from s3; {added}"));
    }

    /// #9200: a hand-back's `approvals restored` line joins the step's note,
    /// and its `merged in the window` line is printed for the session's
    /// report.
    #[test]
    fn a_restored_approvals_line_joins_the_note_and_the_window_is_printed() {
        let kind = ForgeKind::GitLab;
        let world = world(kind);
        let lines_given =
            "approvals|restored|rule r (1)|12\napprovals: approvals|merged in the window|!15";
        let text = form(kind, "s4", "agreed", &[("approvals", lines_given)]);
        assert_eq!(
            lines(record(&world, "s4", &text)),
            ["next agreed", "approvals\tmerged in the window\t!15"]
        );
        assert_eq!(
            row(&world, "s4").note,
            "approvals restored rule r (1), lifted 12s"
        );
    }

    /// #9195 acceptance 7: every red after agreement is counted once. The
    /// owner's own landing writes no table, so its red is the hand-back's
    /// `red_after` 1; a red the session agent's landing found is
    /// land-record's 1, the next owner's hand-back says 0, and the state
    /// ends with 1.
    #[test]
    fn a_red_after_agreement_is_counted_once() {
        for kind in KINDS {
            let owner = form(
                kind,
                "s3",
                "more",
                &[
                    ("next", "round 3 fix (start at finding 2)"),
                    ("blocking", "-"),
                    ("red_after", "1"),
                ],
            );
            let first = world(kind);
            assert_eq!(lines(record(&first, "s3", &owner)), ["next more"]);
            assert_eq!(row(&first, "s3").red_after, 1);
            drop(first);

            let world = world(kind);
            let mut table = world.run.table().expect("table");
            let step = table.get_mut("s3").expect("s3");
            step.state = StepState::Agreed;
            step.head = vec![HEAD.to_owned()];
            world.run.save_table(&table).expect("table");
            let pr = pr(kind, 50);
            world.forge.add_change(&pr, "feature", HEAD);
            let red = format!(
                "failed test-1 ci/test failure https://ci/1\nhead {pr} {HEAD} -\nred {pr} failed https://ci"
            );
            block_on(record_landing(world.dyn_forge(), &world.run, "s3", &red))
                .expect("land-record");
            assert_eq!(row(&world, "s3").red_after, 1, "land-record counts it");
            assert_eq!(lines(record(&world, "s3", &more(kind))), ["next more"]);
            assert_eq!(row(&world, "s3").red_after, 1, "never again by the owner");
        }
    }

    /// #9188 acceptance 7: a check round that no checker and no
    /// substitute could run is escalated `stuck no-reviewer`, and `land`
    /// refuses the step, which is not `agreed`.
    #[test]
    fn a_round_nobody_checked_is_stuck_and_never_lands() {
        for kind in KINDS {
            let world = world(kind);
            let stuck = form(
                kind,
                "s3",
                "escalate",
                &[
                    ("escalate", "stuck no-reviewer codex cursor and opus failed"),
                    ("blocking", "-"),
                ],
            );
            assert_eq!(
                lines(record(&world, "s3", &stuck)),
                [
                    "escalate stuck no-reviewer codex cursor and opus failed",
                    "next escalate"
                ]
            );
            let landed = block_on(land(
                world.dyn_forge(),
                &world.pace,
                &world.run,
                &FakeWorkspace::default(),
                "s3",
            ));
            assert!(
                landed
                    .as_ref()
                    .is_err_and(|why| why.ends_with(", not agreed")),
                "{landed:?}"
            );
        }
    }

    fn already_done(kind: ForgeKind, done_by: &str) -> String {
        form(
            kind,
            "s2",
            "already-done",
            &[
                ("mr", "-"),
                ("head", "-"),
                ("blocking", "-"),
                ("risk", "-"),
                ("done_by", done_by),
            ],
        )
    }

    /// Acceptance 7: `done_by` a merged PR, an unmerged one, a line naming
    /// no PR, and a line holding a PR's page.
    fn done_by(kind: ForgeKind) {
        let world = world(kind);
        let s2 = issue(kind, 2);
        let done = pr(kind, 12);
        world.forge.add_change(&done, "done-branch", HEAD);
        // An open PR is refused after the fields are set (#9173).
        assert_eq!(
            record(&world, "s2", &already_done(kind, &done)).map(|_| ()),
            Err(format!("{done} is not merged"))
        );
        assert_eq!(row(&world, "s2").state, StepState::Doing);
        let page = format!("see https://forge.test/{}/pull/12", names(kind).app);
        assert_eq!(
            refused(&world, "s2", &already_done(kind, &page)),
            "done_by is the merged PR alone, or a line naming no PR"
        );
        let mut state = world.forge.state();
        let change = state.changes.get_mut(&done).expect("change");
        change.state = ChangeState::Merged;
        change.merge_commit = Some(COMMIT.to_owned());
        drop(state);
        assert_eq!(
            lines(record(&world, "s2", &already_done(kind, &done))),
            [format!("status {s2} done"), "next already-done".to_owned()]
        );
        assert_eq!(row(&world, "s2").state, StepState::Done);
        assert_eq!(
            comments(&world, &s2),
            [format!(
                "<!-- implement-epic:s2:done -->\nDone already by {done} (merge commit {COMMIT}); step `s2` of the epic records it."
            )]
        );
        let closed = world.forge.state().issues[&s2].clone();
        assert!(!closed.open);
        assert_eq!(closed.status, Some(ChildStatus::Done));
    }

    /// Acceptance 7: a Done-when that holds with no PR.
    fn done_with_no_pr(kind: ForgeKind) {
        let world = world(kind);
        let s2 = issue(kind, 2);
        let why = "answered on the issue, nothing to change";
        assert_eq!(
            lines(record(&world, "s2", &already_done(kind, why))),
            [format!("status {s2} done"), "next already-done".to_owned()]
        );
        let step = row(&world, "s2");
        assert_eq!(step.state, StepState::Done);
        assert!(step.mr.is_empty() && step.head.is_empty());
        assert_eq!(
            comments(&world, &s2),
            [format!(
                "<!-- implement-epic:s2:done -->\nStep s2 is done with no PR or review of its own: its Done-when holds with no change to make. {why} (/implement-epic)"
            )]
        );
        assert!(!world.forge.state().issues[&s2].open);
        assert_eq!(
            log(&world, "s2")
                .matches(&format!(" note: done with no PR: {why}"))
                .count(),
            1
        );
        // A step with a PR of its own is not done with no PR: refused after
        // the fields are set, before any forge call (#9173).
        let calls = world.forge.state().calls.len();
        let fault = record(
            &world,
            "s3",
            &form(
                kind,
                "s3",
                "already-done",
                &[
                    ("mr", "-"),
                    ("head", "-"),
                    ("blocking", "-"),
                    ("done_by", why),
                ],
            ),
        )
        .map(|_| ())
        .expect_err("refused");
        assert!(fault.contains("has a PR of its own"), "{fault}");
        assert_eq!(world.forge.state().calls.len(), calls);
        assert_eq!(row(&world, "s3").state, StepState::Doing);
    }

    #[test]
    fn done_by_is_the_merged_pr_or_a_line_naming_none_on_both_forges() {
        for kind in KINDS {
            done_by(kind);
            done_with_no_pr(kind);
        }
    }

    /// Acceptance 8 and 9: `left`, and faults of the form.
    fn left_and_the_form(kind: ForgeKind) {
        let world = world(kind);
        let left = ("left", "the docs part");
        let fault = refused(
            &world,
            "s3",
            &form(
                kind,
                "s3",
                "escalate",
                &[left, ("escalate", "infra ci down")],
            ),
        );
        assert!(fault.starts_with("left is for merged"), "{fault}");
        assert_eq!(
            refused(&world, "n1", &form(kind, "n1", "agreed", &[left])),
            "`n1` has no issue: give `left: none`"
        );
        let more = form(kind, "s3", "more", &[left, ("next", "first review")]);
        for _ in 0..2 {
            assert_eq!(lines(record(&world, "s3", &more)), ["next more"]);
        }
        assert_eq!(
            log(&world, "s3")
                .matches(
                    " note: left ignored on a more, its next carrying the work left: the docs part"
                )
                .count(),
            1,
            "{}",
            log(&world, "s3")
        );

        let full = form(kind, "s4", "agreed", &[]);
        for (text, want) in [
            (form(kind, "s4", "agreed", &[("contested", "(drop)")]), "missing key `contested`".to_owned()),
            (form(kind, "s4", "agreed", &[("verdicts", "x")]), "unknown key `verdicts`".to_owned()),
            (format!("{full}reviewers: codex\n"), "duplicate key `reviewers`".to_owned()),
            (
                form(kind, "s4", "agreed", &[("settled", "accepted 1 agreed 1")]),
                "\"settled: accepted 1 agreed 1\" is not the form: want accepted <n> agreed <n> majority <n> tie <n> dropped <n>, or -".to_owned(),
            ),
            (
                form(kind, "s4", "merged", &[("risk", "-"), ("merged", COMMIT), ("landing", "merged s4")]),
                "merged needs a level of risk: want risk: <easy|moderate|hard|risky> <reason>".to_owned(),
            ),
            // #9212: version 58's `disputed` and short SHAs stay for a run pinned to 1.
            (
                form(kind, "s4", "escalate", &[("escalate", "disputed findings-3.md 1")]),
                "a review item is never escalated: the step's panel decides it, then its owner".to_owned(),
            ),
            (
                form(kind, "s4", "merged", &[("merged", "c0ffee1"), ("landing", "merged s4")]),
                "`c0ffee1` is no full commit SHA: want its 40 hex digits".to_owned(),
            ),
        ] {
            assert_eq!(refused(&world, "s4", &text), want);
        }
    }

    #[test]
    fn left_and_the_forms_faults_on_both_forges() {
        for kind in KINDS {
            left_and_the_form(kind);
        }
    }

    /// Acceptance 10: protocol 1 records version 58's hand-back, a disputed
    /// escalation at a short head, on a resumed version-58 fixture.
    #[test]
    fn protocol_one_records_a_version_58_hand_back_as_before() {
        for kind in KINDS {
            let n = names(kind);
            let dir = v58_fixture_tests::fixture_dir(kind, "live");
            let world = v58_fixture_tests::load(kind, &dir);
            let started = lines(start_run(&v58_fixture_tests::start_run_v58(
                &world.scratch().join("s2"),
                n.epic,
                2,
                &[],
            )));
            let run = Run {
                dir: started[0].strip_prefix("run ").expect("run line").into(),
            };
            assert_eq!(run.protocol(), Ok(1));
            // #9212: `brief` is refused for a run pinned to 1; `record` stays.
            let template = world.scratch().join("owner.md");
            std::fs::write(&template, "You own {{step}} of {{epic}}.\n").expect("template");
            let refused = steps::brief(&BriefArgs {
                run: run.dir.clone(),
                step: "s2".to_owned(),
                work: None,
                role: "owner".to_owned(),
                template,
                why: Some("other".to_owned()),
                number: None,
                context_file: None,
                findings_file: None,
                values: Vec::new(),
                size: None,
                reviewer: None,
            })
            .map(|_| ())
            .expect_err("brief is refused on a run pinned to 1");
            assert!(
                refused.starts_with("protocol 1 was removed in larch "),
                "{refused}"
            );
            let pr2 = format!("{}{}12", n.app, n.change);
            let handback = format!(
                "step: s2\nverdict: escalate\nmr: {pr2}\nhead: b2b2b2b\nmerged: -\nlanding: -\ndone_by: -\nred_after: 0\nrounds: 3\nblocking: 2\nother: 1\ncapped: 1\nescalate: disputed findings-4.md 1\nfound: none\n"
            );
            let handback_file = run.step_dir("s2").expect("dir").join("handback.md");
            // #9328: a `note:` line is refused whole, naming the step log.
            let state = std::fs::read_to_string(run.dir.join("state.tsv")).expect("state");
            std::fs::write(&handback_file, format!("{handback}note: CI was red once\n"))
                .expect("handback");
            let refusal = steps::record(&StepOnlyArgs {
                run: run.dir.clone(),
                step: "s2".to_owned(),
            })
            .map(|_| ())
            .expect_err("a note line is refused");
            assert!(refusal.contains("`log --phase note`"), "{refusal}");
            assert_eq!(
                std::fs::read_to_string(run.dir.join("state.tsv")).expect("state"),
                state
            );
            std::fs::write(&handback_file, handback).expect("handback");
            let recorded = lines(steps::record(&StepOnlyArgs {
                run: run.dir.clone(),
                step: "s2".to_owned(),
            }));
            assert_eq!(
                recorded,
                ["escalate disputed findings-4.md 1", "next escalate"]
            );
            let table = run.table().expect("table");
            let step = table.get("s2").expect("s2");
            assert_eq!((step.review, step.rounds), (Review::Disputed, 3));
            assert_eq!(step.head, ["b2b2b2b"]);
        }
    }
}
