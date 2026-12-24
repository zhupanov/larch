//! Protocol 2's waiting list (#9166): author rows, retried question adds,
//! approval rows that gain holds, `waiting-check`'s partial releases and
//! `waitlist` line, skill steps' PR states, and `waiting-show`, on both fake
//! forges; and protocol 1 deciding as before.
#[cfg(test)]
mod waitlist_v2_tests {
    use super::super::{World, block_on, lines, names};
    use crate::implement_epic_commands::{
        RunArgs, WaitingAddArgs,
        checkpoint::{check_waiting, checkpoint_with},
        steps, waitlist,
    };
    use larch_core::implement_epic::{
        forge::{ChangeState, ForgeKind, Mergeability},
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::fs;

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// A run of `protocol` with steps `s1` to `s6` on issues `#2` to `#7`.
    fn world(kind: ForgeKind, protocol: u8) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        if protocol == 2 {
            world.run.write("protocol", "2\n").expect("protocol");
        }
        let mut steps = Vec::new();
        for number in 1..=6 {
            let issue = format!("{}#{}", n.app, number + 1);
            world.forge.add_issue(&issue, "Leaf", "A leaf.\n");
            steps.push(Step::new(
                &format!("s{number}"),
                StepKind::Issue,
                Some(&issue),
            ));
        }
        world
            .run
            .save_table(&StateTable::new(steps))
            .expect("table");
        world
    }

    fn pr(kind: ForgeKind, number: u32) -> String {
        let n = names(kind);
        format!("{}{}{number}", n.app, n.change)
    }

    fn add(world: &World, kind: &str, reference: &str, holds: &str, why: &str) -> Vec<String> {
        lines(try_add(world, kind, reference, holds, why))
    }

    fn try_add(
        world: &World,
        kind: &str,
        reference: &str,
        holds: &str,
        why: &str,
    ) -> Result<crate::implement_epic_commands::Outcome, String> {
        steps::waiting_add(&WaitingAddArgs {
            run: world.run.dir.clone(),
            kind: kind.to_owned(),
            reference: reference.to_owned(),
            holds: holds.to_owned(),
            why: why.to_owned(),
            lift: None,
        })
    }

    fn check(world: &World) -> Vec<String> {
        block_on(check_waiting(world.dyn_forge(), &world.run)).expect("check")
    }

    /// Mark `step` agreed with `pr` as its PR.
    fn agree(world: &World, step: &str, pr: &str) {
        let mut table = world.run.table().expect("table");
        let row = table.get_mut(step).expect("step");
        row.state = StepState::Agreed;
        row.mr = vec![pr.to_owned()];
        row.head = vec!["abcdef1".to_owned()];
        world.run.save_table(&table).expect("agreed");
    }

    fn set_change(world: &World, pr: &str, state: ChangeState, mergeable: Mergeability) {
        let mut forge = world.forge.state();
        let change = forge.changes.get_mut(pr).expect("change");
        change.state = state;
        change.mergeable = mergeable;
        drop(forge);
    }

    fn log(world: &World, step: &str) -> String {
        let path = if step == "-" {
            world.run.dir.join("log.md")
        } else {
            world.run.dir.join("steps").join(step).join("log.md")
        };
        fs::read_to_string(path).unwrap_or_default()
    }

    fn count(text: &str, needle: &str) -> usize {
        text.lines().filter(|line| line.contains(needle)).count()
    }

    #[test]
    fn an_approval_row_becomes_an_author_row_that_only_a_merge_or_close_settles() {
        for kind in KINDS {
            let world = world(kind, 2);
            let pr = pr(kind, 12);
            world.forge.add_change(&pr, "b", "abcdef1");
            assert_eq!(
                add(&world, "approval", &pr, "s3", "review"),
                [format!("waiting {pr} added")]
            );
            let since = world.run.waiting().expect("rows")[0].since.clone();
            assert_eq!(
                add(&world, "author", &pr, "s5", "its author merges"),
                [format!("waiting author {pr} s3,s5")]
            );
            let rows = world.run.waiting().expect("rows");
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].kind.as_str(), "author");
            assert_eq!(rows[0].since, since);
            assert_eq!(rows[0].why, "its author merges");
            assert!(world.run.read("parked").contains("s5"));

            // However mergeable, the PR is the author's to merge.
            agree(&world, "s3", &pr);
            assert_eq!(check(&world), [format!("waitlist 1 {pr}")]);
            let next = lines(steps::next(&world.run));
            assert!(
                !next.iter().any(|line| line.starts_with("land ")),
                "{next:?}"
            );

            set_change(&world, &pr, ChangeState::Merged, Mergeability::Clean);
            assert_eq!(
                check(&world),
                [
                    format!("settled author {pr} merged s3,s5"),
                    "waitlist 0 -".to_owned()
                ]
            );

            // Refused refs.
            let other = if kind == ForgeKind::GitHub {
                format!("{}!12", names(kind).app)
            } else {
                format!("{}#12", names(kind).app)
            };
            for reference in [other, format!("{}#2", names(kind).app), "q1".to_owned()] {
                assert_eq!(
                    try_add(&world, "author", &reference, "s1", "x").map(|o| o.lines),
                    Err("waiting-add refused: an author's ref is its PR".to_owned()),
                    "{reference}"
                );
            }
        }
    }

    #[test]
    fn an_authors_pr_closed_unmerged_becomes_a_question() {
        for kind in KINDS {
            let world = world(kind, 2);
            let pr = pr(kind, 13);
            world.forge.add_change(&pr, "b", "abcdef1");
            add(&world, "question", "", "s1", "first");
            add(&world, "author", &pr, "s2", "theirs");
            let decision = format!("{}#20", names(kind).app);
            world.forge.add_issue(&decision, "Decide", "Which?\n");
            add(&world, "decision", &decision, "s4", "x");
            set_change(&world, &pr, ChangeState::Closed, Mergeability::Clean);
            let checked = check(&world);
            assert_eq!(checked[0], format!("settled author {pr} closed s2"));
            let rows = world.run.waiting().expect("rows");
            assert_eq!(
                rows[1].reference, "q2",
                "the question takes the row's place"
            );
            assert_eq!(rows[1].holds, ["s2"]);
            let why = format!("{pr} was closed unmerged by its author: drop s2, or what?");
            assert_eq!(rows[1].why, why);
            assert_eq!(
                count(&log(&world, "s2"), &format!("ask: q2 holds s2: {why}")),
                1
            );
            assert!(world.run.read("adds").lines().any(|line| line == "q2"));
        }
    }

    #[test]
    fn a_question_added_again_keeps_its_ref() {
        for kind in KINDS {
            let world = world(kind, 2);
            world.run.write("questions", "3\n").expect("given");
            assert_eq!(
                add(&world, "question", "-", "s2", "which way?"),
                ["waiting q4 added"]
            );
            // The add failed after its row, before its log line.
            fs::write(world.run.dir.join("steps/s2/log.md"), "").expect("no log");
            for _ in 0..2 {
                assert_eq!(
                    add(&world, "question", "q4", "s2", "which way?"),
                    ["waiting question q4 s2"]
                );
                assert_eq!(world.run.waiting().expect("rows").len(), 1);
                assert_eq!(count(&log(&world, "s2"), "ask: q4 holds s2: which way?"), 1);
            }
            assert_eq!(
                add(&world, "question", "q4", "s2", "another"),
                ["waiting q4 kept"]
            );
            assert_eq!(add(&world, "question", "", "-", "x"), ["waiting q5 added"]);
            assert_eq!(count(&log(&world, "-"), "ask: q5 holds -: x"), 1);
            add(&world, "question", "", "s2,s3", "both");
            assert_eq!(count(&log(&world, "s2"), "ask: q6 holds s2,s3: both"), 1);
            assert_eq!(log(&world, "s3"), "");
            add(&world, "person", "s1", "s1,s2", "sign");
            assert_eq!(count(&log(&world, "s2"), "escalate: held for s1: sign"), 1);
            assert_eq!(log(&world, "s1"), "");

            // A step not in the table is refused, writing nothing.
            let before = world.run.read("waiting.tsv");
            assert_eq!(
                try_add(&world, "question", "", "s9", "x").map(|o| o.lines),
                Err("waiting-add refused: no step s9".to_owned())
            );
            assert_eq!(world.run.read("waiting.tsv"), before);
        }
    }

    #[test]
    fn an_approval_row_releases_only_the_agreed_steps_of_its_pr() {
        for kind in KINDS {
            let world = world(kind, 2);
            let pr = pr(kind, 12);
            world.forge.add_change(&pr, "b", "abcdef1");
            add(&world, "approval", &pr, "s3", "review");
            assert_eq!(
                add(&world, "approval", &pr, "s4,s3", "behind"),
                [format!("waiting approval {pr} s3,s4")]
            );
            agree(&world, "s3", &pr);

            // Conflicted, with an approval owed (or a failed read): nothing.
            set_change(&world, &pr, ChangeState::Open, Mergeability::Conflict);
            world.forge.state().owed.insert(pr.clone(), true);
            assert_eq!(check(&world), [format!("waitlist 1 {pr}")]);
            world.forge.state().owed.insert(pr.clone(), false);
            world
                .forge
                .state()
                .failing
                .insert("approval_owed".to_owned());
            assert_eq!(check(&world), [format!("waitlist 1 {pr}")]);
            world.forge.state().failing.clear();

            // Behind and owing nothing: `s3` goes, `s4` waits on the merge.
            set_change(&world, &pr, ChangeState::Open, Mergeability::Behind);
            assert_eq!(
                check(&world),
                [format!("released {pr} s3"), format!("waitlist 1 {pr}")]
            );
            assert_eq!(world.run.waiting().expect("rows")[0].holds, ["s4"]);

            // Clean, holding the todo `s4` too: `s3` goes, `s4` waits on.
            add(&world, "approval", &pr, "s3", "again");
            set_change(&world, &pr, ChangeState::Open, Mergeability::Clean);
            assert_eq!(
                check(&world),
                [format!("released {pr} s3"), format!("waitlist 1 {pr}")]
            );
            assert_eq!(world.run.waiting().expect("rows")[0].holds, ["s4"]);

            // Clean, holding only the agreed step: settled, and no `land`.
            add(&world, "approval", &pr, "s3", "again");
            world.run.write("parked", "").expect("parked");
            let mut table = world.run.table().expect("table");
            table.get_mut("s4").expect("s4").state = StepState::Done;
            world.run.save_table(&table).expect("s4 done");
            world
                .run
                .write(
                    "waiting.tsv",
                    &world.run.read("waiting.tsv").replace("s4,s3", "s3"),
                )
                .expect("only s3");
            set_change(&world, &pr, ChangeState::Open, Mergeability::Clean);
            assert_eq!(
                check(&world),
                [
                    format!("settled approval {pr} approved s3"),
                    "waitlist 0 -".to_owned()
                ]
            );
            assert!(world.run.read("parked").contains("s3"));
        }
    }

    #[test]
    fn an_unreadable_parked_refuses_the_check_with_nothing_written() {
        const NOT_UTF8: &[u8] = b"\xff\xfe\n";
        for kind in KINDS {
            for protocol in [1, 2] {
                // A merged PR settles its row; under protocol 2 a behind one
                // releases its agreed step.
                let mut states = vec![(ChangeState::Merged, Mergeability::Clean)];
                if protocol == 2 {
                    states.push((ChangeState::Open, Mergeability::Behind));
                }
                for (state, mergeable) in states {
                    let world = world(kind, protocol);
                    let pr = pr(kind, 12);
                    world.forge.add_change(&pr, "b", "abcdef1");
                    add(&world, "approval", &pr, "s3", "review");
                    if protocol == 2 {
                        add(&world, "approval", &pr, "s4", "behind");
                    }
                    agree(&world, "s3", &pr);
                    set_change(&world, &pr, state, mergeable);
                    let parked = world.run.dir.join("parked");
                    fs::write(&parked, NOT_UTF8).expect("parked");
                    let waiting = world.run.read("waiting.tsv");
                    let table = world.run.read("state.tsv");
                    let logs = (log(&world, "s3"), log(&world, "s4"));
                    let refused = block_on(check_waiting(world.dyn_forge(), &world.run))
                        .expect_err("an unreadable parked refuses");
                    assert!(
                        refused.starts_with(&format!("{}: ", parked.display())),
                        "{refused}"
                    );
                    assert_eq!(fs::read(&parked).expect("parked"), NOT_UTF8);
                    assert_eq!(world.run.read("waiting.tsv"), waiting);
                    assert_eq!(world.run.read("state.tsv"), table);
                    assert_eq!((log(&world, "s3"), log(&world, "s4")), logs);
                }
            }
        }
    }

    #[test]
    fn a_merged_approval_marks_skill_steps_heads() {
        for kind in KINDS {
            let world = world(kind, 2);
            let n = names(kind);
            let (forty, gadget) = (pr(kind, 40), format!("{}{}41", n.lib, n.change));
            world.forge.add_change(&forty, "b", "abcdef1");
            let mut table = world.run.table().expect("table");
            for (name, head) in [("k", vec!["-", "open"]), ("l", Vec::new())] {
                let mut step = Step::new(name, StepKind::Skill, None);
                step.state = StepState::Doing;
                step.mr = vec![forty.clone(), gadget.clone()];
                step.head = head.into_iter().map(str::to_owned).collect();
                table.steps.push(step);
            }
            world.run.save_table(&table).expect("skill steps");
            add(&world, "approval", &forty, "k,l", "approval");
            set_change(&world, &forty, ChangeState::Merged, Mergeability::Clean);
            assert_eq!(
                check(&world)[0],
                format!("settled approval {forty} merged k,l")
            );
            let table = world.run.table().expect("table");
            assert_eq!(table.get("k").expect("k").head, ["merged", "open"]);
            assert_eq!(table.get("l").expect("l").head, Vec::<String>::new());
        }
    }

    #[test]
    fn checkpoint_prints_the_waitlist_and_show_prints_the_rows() {
        for kind in KINDS {
            let world = world(kind, 2);
            let pr = pr(kind, 12);
            let show = |world: &World| {
                lines(waitlist::waiting_show(&RunArgs {
                    run: world.run.dir.clone(),
                }))
            };
            assert_eq!(show(&world), Vec::<String>::new());
            add(&world, "question", "", "s1", "which way?");
            add(&world, "approval", &pr, "s2", "review");
            let calls = world.forge.state().calls.clone();
            let shown = show(&world);
            assert_eq!(shown.len(), 2);
            assert!(shown[0].starts_with("waiting question q1 s1 "), "{shown:?}");
            assert!(shown[0].ends_with(" which way?"), "{shown:?}");
            assert!(
                shown[1].starts_with(&format!("waiting approval {pr} s2 ")),
                "{shown:?}"
            );
            assert_eq!(world.forge.state().calls, calls, "no forge call");

            let transcripts = world.scratch().join("transcripts");
            fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
            let out = block_on(checkpoint_with(
                world.dyn_forge(),
                &crate::implement_epic_commands::binding::Pace::fake(0),
                &world.run,
                Some(&transcripts),
                false,
                false,
                None,
            ))
            .expect("checkpoint")
            .lines;
            assert!(out.contains(&format!("waitlist 2 q1,{pr}")), "{out:?}");
            assert!(
                !out.iter().any(|line| line.starts_with("waiting ")),
                "{out:?}"
            );

            world
                .run
                .write("waiting.tsv", "kind\tbogus\n")
                .expect("bad");
            assert!(
                waitlist::waiting_show(&RunArgs {
                    run: world.run.dir.clone(),
                })
                .is_err()
            );
        }
    }

    #[test]
    fn protocol_one_decides_as_before() {
        for kind in KINDS {
            let world = world(kind, 1);
            let pr = pr(kind, 12);
            world.forge.add_change(&pr, "b", "abcdef1");
            add(&world, "approval", &pr, "s3", "review");
            assert_eq!(
                add(&world, "approval", &pr, "s6", "again"),
                [format!("waiting {pr} kept")]
            );
            assert_eq!(
                add(&world, "question", "", "s2", "which?"),
                ["waiting q1 added"]
            );
            assert_eq!(
                add(&world, "question", "q1", "s2", "which?"),
                ["waiting q2 added"]
            );
            assert_eq!(count(&log(&world, "s2"), "ask: q1: which?"), 1);
            agree(&world, "s3", &pr);
            let checked = check(&world);
            assert_eq!(checked[0], format!("settled {pr} approved"));
            assert_eq!(checked[1], "land s3");
            assert!(
                checked[2].starts_with("waiting question q1 s2 "),
                "{checked:?}"
            );
            assert!(!checked.iter().any(|line| line.starts_with("waitlist")));
            assert!(try_add(&world, "author", &pr, "s3", "x").is_err());

            // Checkpoint prints a `waiting` line per row, and no `waitlist`.
            let transcripts = world.scratch().join("transcripts");
            fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
            let out = block_on(checkpoint_with(
                world.dyn_forge(),
                &crate::implement_epic_commands::binding::Pace::fake(0),
                &world.run,
                Some(&transcripts),
                false,
                false,
                None,
            ))
            .expect("checkpoint")
            .lines;
            let waiting: Vec<&String> = out
                .iter()
                .filter(|line| line.starts_with("waiting "))
                .collect();
            assert_eq!(waiting.len(), 2, "{out:?}");
            assert!(waiting[0].starts_with("waiting question q1 s2 "), "{out:?}");
            assert!(waiting[1].starts_with("waiting question q2 s2 "), "{out:?}");
            assert!(
                !out.iter().any(|line| line.starts_with("waitlist")),
                "{out:?}"
            );
        }
    }

    /// Acceptance 1 of #9773: questions asked at once keep their own refs,
    /// rows and logs, beside a row that was there before.
    #[test]
    fn questions_asked_at_once_are_all_kept() {
        let world = world(ForgeKind::GitHub, 2);
        add(&world, "question", "-", "s6", "Old?");
        let dir = &world.run.dir;
        std::thread::scope(|scope| {
            for number in 1..=5 {
                scope.spawn(move || {
                    let run = crate::implement_epic_commands::Run::open(dir).expect("run");
                    let step = format!("s{number}");
                    steps::add_question(&run, &[step], &format!("Which {number}?")).expect("added");
                });
            }
        });
        let rows = world.run.waiting().expect("rows");
        let mut refs: Vec<&str> = rows.iter().map(|row| row.reference.as_str()).collect();
        assert_eq!(refs[0], "q1");
        refs.sort_unstable();
        assert_eq!(refs, ["q1", "q2", "q3", "q4", "q5", "q6"]);
        for row in &rows[1..] {
            let ask = format!("ask: {} holds {}: {}", row.reference, row.holds[0], row.why);
            assert_eq!(count(&log(&world, &row.holds[0]), &ask), 1);
        }
        assert_eq!(world.run.read("questions").trim(), "6");
        assert!(!world.run.exists("state.lock"));
    }

    /// #9773: a person step holds its steps between one question and the
    /// next, a row from before the change included, until the step ends.
    #[test]
    fn a_person_step_holds_until_it_ends() {
        for kind in KINDS {
            let world = world(kind, 2);
            let mut table = world.run.table().expect("table");
            table.get_mut("s6").expect("s6").kind = StepKind::Person;
            world.run.save_table(&table).expect("saved");
            add(&world, "person", "s6", "s1,s2", "Sign it.");
            // As an earlier larch left it: the row alone knows its steps.
            world.run.save_table(&table).expect("old table");
            steps::settle_two(
                &world.run,
                "s6",
                None,
                Some("not yet"),
                &crate::implement_epic_commands::binding::Pace::fake(0),
            )
            .expect("settled");
            let next = lines(steps::next(&world.run));
            assert!(next.contains(&"person s6".to_owned()), "{next:?}");
            assert!(!next.iter().any(|line| line.starts_with("start s1 ")));
            assert!(next.iter().any(|line| line.starts_with("start s3 ")));
            steps::set(&crate::implement_epic_commands::SetArgs {
                run: world.run.dir.clone(),
                step: "s6".to_owned(),
                fields: vec!["note=ask Ann".to_owned()],
                force: false,
            })
            .expect("set");

            add(&world, "person", "s6", "-", "Signed now?");
            assert_eq!(world.run.waiting().expect("rows")[0].holds, ["s1", "s2"]);
            let issue = format!("{}#7", names(kind).app);
            world
                .forge
                .state()
                .issues
                .get_mut(&issue)
                .expect("issue")
                .open = false;
            assert_eq!(check(&world)[0], "settled person s6 closed s1,s2");
            let next = lines(steps::next(&world.run));
            assert!(next.iter().any(|line| line.starts_with("start s1 ")));
        }
    }

    /// The run of [`world`] with `s6` a person step, its table saved.
    fn person_world(kind: ForgeKind) -> World {
        let world = world(kind, 2);
        let mut table = world.run.table().expect("table");
        table.get_mut("s6").expect("s6").kind = StepKind::Person;
        world.run.save_table(&table).expect("saved");
        world
    }

    fn starts(world: &World, step: &str) -> bool {
        let start = format!("start {step} ");
        lines(steps::next(&world.run))
            .iter()
            .any(|line| line.starts_with(&start))
    }

    fn set_note(world: &World, note: &str) {
        steps::set(&crate::implement_epic_commands::SetArgs {
            run: world.run.dir.clone(),
            step: "s6".to_owned(),
            fields: vec![format!("note={note}")],
            force: false,
        })
        .expect("set");
    }

    fn note(world: &World) -> String {
        let table = world.run.table().expect("table");
        table.get("s6").expect("s6").note.clone()
    }

    fn close_person_issue(world: &World, kind: ForgeKind) {
        let issue = format!("{}#7", names(kind).app);
        let mut forge = world.forge.state();
        forge.issues.get_mut(&issue).expect("issue").open = false;
    }

    /// #9773: the first `next` holds what only the timelines say an earlier
    /// larch held, also when the row asked again since holds nothing.
    #[test]
    fn next_holds_what_the_timelines_say_a_person_step_held() {
        for asked_again in [false, true] {
            let world = person_world(ForgeKind::GitHub);
            fs::create_dir_all(world.run.dir.join("steps/s1")).expect("step");
            fs::write(
                world.run.dir.join("steps/s1/log.md"),
                "- 2026-01-01T00:00:00Z escalate: held for s6: Sign it.\n",
            )
            .expect("log");
            if asked_again {
                let rows =
                    "kind\tref\tholds\tsince\twhy\nperson\ts6\t-\t2026-01-02T00:00:00Z\tSign it.\n";
                world.run.write("waiting.tsv", rows).expect("row");
            }
            assert!(!starts(&world, "s1"), "asked again: {asked_again}");
            assert!(starts(&world, "s2"));
            assert_eq!(note(&world), "holds: s1");
        }
    }

    /// #9773: while one timeline can't be read, `next` refuses and records
    /// nothing, so the next pass still finds every hold.
    #[test]
    fn next_records_no_holds_while_a_timeline_is_unreadable() {
        let world = person_world(ForgeKind::GitHub);
        let log = |step: &str| world.run.dir.join("steps").join(step).join("log.md");
        let held = b"- 2026-01-01T00:00:00Z note: \xff\n- 2026-01-01T00:00:00Z escalate: held for s6: Sign it.\n";
        fs::create_dir_all(log("s1").parent().expect("dir")).expect("step");
        fs::write(log("s1"), held).expect("log");
        fs::create_dir_all(log("s2")).expect("a log that can't be read");
        let why = steps::next(&world.run).expect_err("refused");
        assert!(why.contains("steps/s2/log.md"), "{why}");
        try_add(&world, "person", "s6", "s3", "Sign it.").expect_err("refused");
        assert_eq!(note(&world), "");
        fs::remove_dir(log("s2")).expect("readable");
        fs::write(log("s2"), held).expect("log");
        assert!(!starts(&world, "s1") && !starts(&world, "s2"));
        assert_eq!(note(&world), "holds: s1,s2");
    }

    /// #9773: `holds: -` lets the steps go for good: the next note keeps it,
    /// and neither the timelines nor the listed row bring them back.
    #[test]
    fn released_steps_stay_released() {
        for listed in [false, true] {
            let world = person_world(ForgeKind::GitHub);
            add(&world, "person", "s6", "s1,s2", "Sign it.");
            let settle = || {
                steps::settle_two(
                    &world.run,
                    "s6",
                    None,
                    Some("not yet"),
                    &crate::implement_epic_commands::binding::Pace::fake(0),
                )
                .expect("settled");
            };
            if !listed {
                settle();
            }
            set_note(&world, "holds: -");
            assert!(starts(&world, "s1"), "listed: {listed}");
            if listed {
                assert_eq!(world.run.waiting().expect("rows")[0].holds.len(), 0);
                settle();
            }
            set_note(&world, "ask Ann");
            assert_eq!(note(&world), "ask Ann; holds: -");
            add(&world, "person", "s6", "-", "Signed now?");
            assert_eq!(world.run.waiting().expect("rows")[0].holds.len(), 0);
            assert!(starts(&world, "s1") && starts(&world, "s2"));
            // Only what is asked anew is held.
            add(&world, "person", "s6", "s2", "Signed now?");
            assert_eq!(world.run.waiting().expect("rows")[0].holds, ["s2"]);
            assert!(starts(&world, "s1") && !starts(&world, "s2"));
        }
    }

    /// #9773: a person row leaves only with its step closed: a refused close
    /// keeps the row and what it holds.
    #[test]
    fn a_person_row_stays_when_its_step_cannot_close() {
        for kind in KINDS {
            let world = person_world(kind);
            add(&world, "person", "s6", "s1", "Sign it.");
            let mut table = world.run.table().expect("table");
            table.get_mut("s6").expect("s6").state = StepState::Review;
            world.run.save_table(&table).expect("review");
            close_person_issue(&world, kind);
            block_on(check_waiting(world.dyn_forge(), &world.run)).expect_err("no close");
            assert_eq!(world.run.waiting().expect("rows").len(), 1);
            table.get_mut("s6").expect("s6").state = StepState::Todo;
            world.run.save_table(&table).expect("todo");
            let printed = check(&world);
            assert_eq!(
                printed[..2],
                ["settled person s6 closed s1", "step s6 done"].map(str::to_owned)
            );
            assert_eq!(world.run.waiting().expect("rows").len(), 0);
        }
    }

    /// #9773: larch asking its question again after an add cut short writes
    /// the missing parking and log line, once.
    #[test]
    fn a_question_larch_asks_again_repairs_its_add() {
        let world = world(ForgeKind::GitHub, 2);
        let holds = ["s2".to_owned()];
        let ask = || waitlist::ask_once(&world.run, &holds, "Which way?").expect("asked");
        assert_eq!(ask(), "q1");
        // As an add stopped right after its row left it.
        fs::remove_file(world.run.dir.join("parked")).expect("parked");
        fs::remove_file(world.run.dir.join("steps/s2/log.md")).expect("log");
        for _ in 0..2 {
            assert_eq!(ask(), "q1");
            assert_eq!(world.run.waiting().expect("rows").len(), 1);
            assert_eq!(world.run.read("parked").trim(), "s2");
            assert_eq!(count(&log(&world, "s2"), "ask: q1 holds s2: Which way?"), 1);
        }
        // A whole add is not made again.
        world.run.write("parked", "").expect("taken up");
        assert_eq!(ask(), "q1");
        assert_eq!(world.run.read("parked").trim(), "");
    }

    /// #9773: what the forge said holds for a row only while the row and the
    /// steps it holds are as they were.
    #[test]
    fn a_forge_read_is_dropped_when_its_row_or_steps_changed() {
        let world = world(ForgeKind::GitHub, 2);
        let pr = pr(ForgeKind::GitHub, 12);
        add(&world, "question", "", "s1", "first");
        add(&world, "approval", &pr, "s3", "review");
        let before = world.run.table().expect("table");
        let row = world.run.waiting().expect("rows")[1].clone();
        let place = || waitlist::unchanged(&world.run, &before, &row).expect("read");
        assert_eq!(place(), Some(1));
        agree(&world, "s2", &pr);
        assert_eq!(place(), Some(1), "a step it does not hold");
        agree(&world, "s3", &pr);
        assert_eq!(place(), None, "a held step");
        world.run.save_table(&before).expect("back");
        assert_eq!(place(), Some(1));
        add(&world, "approval", &pr, "s4", "review");
        assert_eq!(place(), None, "the row");
    }
}
