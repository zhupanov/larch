//! The description's size limit by forge, with overflow parts (#9143), on
//! both fake forges: a protocol-2 checkpoint folds the state tables, then the
//! finished plan rows, into comments the body lists by id and hash; every
//! reader puts them back or fails; a part is posted and read back before the
//! body lists it and deleted only after a body that no longer lists it is
//! confirmed. Protocol 1 keeps version 58's cap.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod overflow_parts_tests {
    use super::super::{Names, Pace, World, block_on, lines, names};
    use crate::audit_epic_run_commands::audited::audited;
    use crate::implement_epic_commands::{
        DraftArgs, Run, RunArgs, StartRunArgs,
        checkpoint::{checkpoint_with, start_run},
        looping::{LoopPlace, Stops, start_loop, steps_line},
        steps,
    };
    use larch_core::epic_parts::Publication;
    use larch_core::implement_epic::{
        blocks::{self, parts},
        forge::{Comment, ForgeKind},
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_core::{DependencyEdge, ExpectedLeaf, LeafState, ProposalRecord};
    use std::{collections::BTreeMap, fmt::Write as _, fs, path::PathBuf};

    /// What GitLab's limit adds to GitHub's: an ASCII body this much longer
    /// meets GitLab's limit where the shorter one meets GitHub's.
    const GITLAB_EXTRA: usize = 900_000 - 65_536;

    /// A protocol-2 world on `kind` whose epic body is `text`, with an open
    /// child issue titled by `title` for each of the table's steps.
    fn world(
        kind: ForgeKind,
        text: &str,
        table: &StateTable,
        title: &dyn Fn(usize) -> String,
    ) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Big", text);
        for (index, step) in table.steps.iter().enumerate() {
            let issue = step.issue.clone().expect("issue");
            world
                .forge
                .add_issue(&issue, &title(index + 1), "A leaf.\n");
            world
                .forge
                .state()
                .issues
                .get_mut(&issue)
                .expect("child")
                .parent = Some(n.epic.to_owned());
        }
        world.run.write("protocol", "2\n").expect("protocol");
        world.run.save_table(table).expect("table");
        world.claude_session("0b6fd1c2");
        world
    }

    /// `count` todo steps `s1`... on issues `#2`..., each with a note of
    /// about `note` characters.
    fn table(n: &Names, count: usize, note: usize) -> StateTable {
        StateTable::new(
            (1..=count)
                .map(|index| {
                    let mut step = Step::new(
                        &format!("s{index}"),
                        StepKind::Issue,
                        Some(&format!("{}#{}", n.app, index + 1)),
                    );
                    step.note = format!("{index} {}", "n".repeat(note));
                    step
                })
                .collect(),
        )
    }

    /// The epic text padded for `kind`: GitLab's copy is longer by the
    /// difference of the limits.
    fn padded(kind: ForgeKind, text: &str) -> String {
        match kind {
            ForgeKind::GitHub => text.to_owned(),
            ForgeKind::GitLab => format!("{text}{}\n", "p".repeat(GITLAB_EXTRA)),
        }
    }

    fn short_title(index: usize) -> String {
        format!("Leaf {index}")
    }

    /// A title as long as a real leaf's.
    fn leaf_title(index: usize) -> String {
        format!("Leaf {index}: one step of the plan, with a title as long as a real leaf's")
    }

    fn checkpoint(world: &World) -> Result<Vec<String>, String> {
        let transcripts = world.scratch().join("transcripts");
        fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
        block_on(checkpoint_with(
            world.dyn_forge(),
            &Pace::fake(0),
            &world.run,
            Some(&transcripts),
            false,
            false,
            None,
        ))
        .map(|outcome| outcome.lines)
    }

    fn body(world: &World) -> String {
        world.forge.state().issues[&epic(world)].body.clone()
    }

    fn epic(world: &World) -> String {
        world.run.epic()
    }

    fn comments(world: &World) -> Vec<Comment> {
        world.forge.state().issues[&epic(world)].comments.clone()
    }

    /// The ids of the epic's part comments, oldest first.
    fn part_ids(world: &World) -> Vec<String> {
        comments(world)
            .iter()
            .filter(|comment| parts::is_part(&comment.body))
            .map(|comment| comment.id.clone())
            .collect()
    }

    fn listed_ids(world: &World) -> Vec<String> {
        parts::listings(&body(world))
            .expect("listings")
            .into_iter()
            .map(|listing| listing.id)
            .collect()
    }

    fn calls(world: &World, prefix: &str) -> usize {
        world
            .forge
            .state()
            .calls
            .iter()
            .filter(|call| call.starts_with(prefix))
            .count()
    }

    /// The checkpoint's `body` line: its size, and the rest.
    fn body_line(lines: &[String]) -> (usize, String) {
        let line = lines
            .iter()
            .find(|line| line.starts_with("body "))
            .unwrap_or_else(|| panic!("no body line: {lines:?}"));
        assert_eq!(
            lines.iter().position(|item| item == line),
            Some(1),
            "{lines:?}"
        );
        let rest = line.strip_prefix("body ").expect("body");
        let (size, rest) = rest.split_once('/').expect("size");
        (size.parse().expect("size"), rest.to_owned())
    }

    fn start(world: &World, name: &str, protocol: u8) -> Result<Vec<String>, String> {
        start_run(&StartRunArgs {
            scratch: world.scratch().join(name),
            epic: epic(world),
            session: 2,
            protocol,
            transcript: None,
            session_id: None,
            loop_dir: None,
            limit: None,
        })
        .map(|outcome| outcome.lines)
    }

    /// The run a `start-run` made.
    fn started(lines: &[String]) -> Run {
        Run {
            dir: PathBuf::from(lines[0].strip_prefix("run ").expect("run line")),
        }
    }

    struct NoStops;

    impl Stops for NoStops {
        fn watch(&self) -> Result<(), String> {
            Ok(())
        }

        fn stopped(&self) -> bool {
            false
        }
    }

    /// A `loop-start` of `protocol` into the scratch `name`.
    fn loop_start(world: &World, name: &str, protocol: u8) -> Result<Vec<String>, String> {
        let root = world.scratch().join(format!("{name}-root"));
        let references = root.join("skills/implement-epic/references");
        fs::create_dir_all(references.join("v2")).expect("references");
        fs::write(references.join("v2/session.md"), "Session {{session}}.\n").expect("brief");
        let scratch = world.scratch().join(name);
        let settings: BTreeMap<String, String> = [
            ("LARCH_IMPLEMENT_EPIC_PROTOCOL", protocol.to_string()),
            (
                "LARCH_IMPLEMENT_EPIC_LOOP_PID",
                std::process::id().to_string(),
            ),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect();
        start_loop(
            &LoopPlace {
                scratch: &scratch,
                epic: &epic(world),
                root: &root,
                workdir: &scratch,
                limit: None,
            },
            None,
            &|| Ok(scratch.join("driver.jsonl")),
            &|name| settings.get(name).cloned(),
            &Pace::fake(0),
            &NoStops,
            &|| Ok(super::super::panel(&[])),
        )
    }

    fn draft(world: &World) -> Result<Vec<String>, String> {
        let file = world.scratch().join("draft.tsv");
        fs::write(&file, world.run.table().expect("table").render_for(2)).expect("draft");
        steps::draft(&DraftArgs {
            run: world.run.dir.clone(),
            file,
            no_skill_steps: false,
        })
        .map(|outcome| outcome.lines)
    }

    fn audit_faults(world: &World, name: &str) -> String {
        audited(&world.forge, &epic(world), &world.scratch().join(name))
            .expect("audit")
            .file("faults.tsv")
    }

    fn hash(text: &str) -> String {
        parts::payload_hash(text)
    }

    /// The epic body as `/epic` leaves it: the text, then its record of 100
    /// filed leaves and 150 edges.
    pub(in crate::implement_epic_commands::tests) fn epic_record(text: &str, n: &Names) -> String {
        let identity = |index: usize| hash(&format!("leaf {index}"));
        let leaves = (1..=100)
            .map(|index| ExpectedLeaf {
                identity: identity(index),
                title: format!("[LEAF OF 1] {}", leaf_title(index)),
                body: format!("Leaf {index} of the epic.\n"),
                state: LeafState::Resolved,
                number: (index + 1).to_string(),
                url: format!("https://forge.test/{}/issues/{}", n.app, index + 1),
                issue_id: (5000 + index).to_string(),
            })
            .collect();
        let dependency_edges = edges()
            .into_iter()
            .map(|(blocker, blocked)| DependencyEdge {
                blocker: identity(blocker),
                blocked: identity(blocked),
            })
            .collect();
        let record = ProposalRecord {
            epic: "1".to_owned(),
            repository: n.app.to_owned(),
            expected_updated_at: "2026-01-01T00:00:00Z".to_owned(),
            common_context: String::new(),
            leaves,
            dependency_edges,
            prepared_input_sha256: hash("input"),
            prepared_deps_sha256: hash("deps"),
        };
        let publication = Publication::plan(&record, text).expect("plan");
        let ids: Vec<String> = (0..publication.parts().len())
            .map(|index| (900 + index).to_string())
            .collect();
        publication.render(text, &ids).expect("record")
    }

    /// 150 edges among 100 steps: each blocked by the one before, and the
    /// first 51 that can also by the one before that.
    fn edges() -> Vec<(usize, usize)> {
        let mut edges: Vec<(usize, usize)> = (2..=100).map(|index| (index - 1, index)).collect();
        edges.extend((3..=53).map(|index| (index - 2, index)));
        edges
    }

    /// 100 open steps under review, each with two PRs, two 40-character
    /// heads and a 200-character note, blocked as [`edges`] says.
    pub(in crate::implement_epic_commands::tests) fn worst_table(n: &Names) -> StateTable {
        let mut table = table(n, 100, 196);
        for (index, step) in table.steps.iter_mut().enumerate() {
            let number = index + 1;
            step.state = StepState::Review;
            step.mr = (0..2)
                .map(|pr| format!("{}{}{}", n.app, n.change, 200 + 2 * number + pr))
                .collect();
            step.head = (0..2)
                .map(|pr| format!("{:040x}", 2 * number + pr))
                .collect();
            step.blocked_by = edges()
                .iter()
                .filter(|(_, blocked)| *blocked == number)
                .map(|(blocker, _)| format!("s{blocker}"))
                .collect();
        }
        table
    }

    /// Acceptance 1 and 2: `/epic`'s worst case folds `state` on GitHub and
    /// fits unfolded on GitLab; every reader reads the same 100 steps back.
    fn worst_case(kind: ForgeKind) {
        let n = names(kind);
        let table = worst_table(&n);
        let text = epic_record("Ship protocol 2.\n\n", &n);
        let world = world(kind, &text, &table, &leaf_title);
        let written = checkpoint(&world).expect("checkpoint");
        let (size, rest) = body_line(&written);
        let body = body(&world);
        match kind {
            ForgeKind::GitHub => {
                assert_eq!(rest, "65536 characters fold state", "{written:?}");
                assert!(size < 65_536 && size == body.chars().count());
                assert_eq!(listed_ids(&world), part_ids(&world));
                assert_ne!(part_ids(&world), Vec::<String>::new());
            }
            ForgeKind::GitLab => {
                assert_eq!(rest, "900000 bytes fold none", "{written:?}");
                assert_eq!(size, body.len());
                assert!(size > 65_536, "the same body is over GitHub's limit");
                assert_eq!(part_ids(&world), Vec::<String>::new());
            }
        }
        assert_eq!(
            larch_core::epic_parts::description_record(&body).expect("record"),
            larch_core::epic_parts::description_record(&text).expect("record"),
            "/epic's record is kept"
        );
        let steps_line = blocks::steps_line(&table);
        let loaded = lines(start_run(&StartRunArgs {
            scratch: world.scratch().join("second"),
            epic: n.epic.to_owned(),
            session: 2,
            protocol: 2,
            transcript: None,
            session_id: None,
            loop_dir: None,
            limit: None,
        }));
        assert!(loaded.contains(&steps_line), "{loaded:?}");
        let run = started(&loaded);
        assert_eq!(run.table().expect("table").steps, table.steps);
        lines(steps::next(&run));
        let looped = loop_start(&world, "loop", 2).expect("loop-start");
        assert!(
            looped.contains(&steps_line.replace(' ', "\t")),
            "{looped:?}"
        );
        // A second checkpoint keeps the parts it lists: nothing is posted again.
        let posted = calls(&world, "comment ");
        checkpoint(&world).expect("again");
        assert_eq!(listed_ids(&world), part_ids(&world));
        assert!(
            calls(&world, "comment ") - posted <= 3,
            "only session comments"
        );
    }

    #[test]
    fn the_worst_case_folds_state_on_github() {
        worst_case(ForgeKind::GitHub);
    }

    #[test]
    fn the_worst_case_fits_unfolded_on_gitlab() {
        worst_case(ForgeKind::GitLab);
    }

    /// Acceptance 3: GitHub counts characters, GitLab bytes.
    #[test]
    fn a_multibyte_body_is_counted_by_each_forge_s_unit() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let text = format!("{}\n", "€".repeat(30_000));
            let world = world(kind, &text, &table(&n, 2, 10), &short_title);
            let (size, rest) = body_line(&checkpoint(&world).expect("checkpoint"));
            match kind {
                ForgeKind::GitHub => {
                    assert_eq!(rest, "65536 characters fold none");
                    assert!((30_000..31_000).contains(&size), "{size}");
                }
                ForgeKind::GitLab => {
                    assert_eq!(rest, "900000 bytes fold none");
                    assert!((90_000..91_000).contains(&size), "{size}");
                }
            }
            assert_eq!(part_ids(&world), Vec::<String>::new());
        }
    }

    /// Acceptance 4: over the limit with everything folded, nothing is
    /// posted or written.
    #[test]
    fn a_body_over_the_limit_folded_is_refused_with_nothing_posted() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let text = padded(kind, &format!("{}\n", "e".repeat(70_000)));
            let mut table = table(&n, 4, 10);
            table.steps[0].state = StepState::Done;
            let world = world(kind, &text, &table, &short_title);
            let refused = checkpoint(&world).expect_err("refused");
            let (limit, unit) = parts::limit(kind);
            assert!(
                refused.starts_with("the epic body would be ")
                    && refused.ends_with(&format!(
                        " {unit} with the state tables and finished plan rows folded, over {limit}: the epic is left as it is"
                    )),
                "{refused}"
            );
            assert_eq!(body(&world), text);
            assert_eq!(comments(&world), Vec::<Comment>::new());
            assert_eq!(calls(&world, "write-body "), 0);
        }
    }

    /// Acceptance 5: a second checkpoint that fails after posting the first
    /// of two new `state` comments leaves the epic as the first wrote it; a
    /// third deletes the orphan and both old comments.
    fn two_comment_part(kind: ForgeKind) {
        let n = names(kind);
        let first = table(&n, 100, 700);
        let world = world(kind, &padded(kind, "Big state.\n"), &first, &short_title);
        let (_, rest) = body_line(&checkpoint(&world).expect("first"));
        assert!(rest.ends_with(" fold state"), "{rest}");
        let old = part_ids(&world);
        assert_eq!(old.len(), 2);
        assert_eq!(listed_ids(&world), old);
        let first_body = body(&world);

        let mut second = first.clone();
        second.steps[0].note = "changed at the start".to_owned();
        second.steps[99].note = "changed at the end".to_owned();
        world.run.save_table(&second).expect("table");
        {
            let mut state = world.forge.state();
            state.pass_first.insert("post_comment".to_owned(), 1);
            state.fail_times.insert("post_comment".to_owned(), 1);
        }
        let refused = checkpoint(&world).expect_err("refused");
        assert!(
            refused.starts_with("part state 2/2 could not be posted: "),
            "{refused}"
        );
        assert_eq!(body(&world), first_body);
        let after = part_ids(&world);
        assert_eq!(after.len(), 3);
        assert_eq!(after[..2], old[..]);
        let read = lines(start_run(&StartRunArgs {
            scratch: world.scratch().join("between"),
            epic: n.epic.to_owned(),
            session: 2,
            protocol: 2,
            transcript: None,
            session_id: None,
            loop_dir: None,
            limit: None,
        }));
        assert_eq!(started(&read).table().expect("table").steps, first.steps);

        let deleted = calls(&world, "delete-comment ");
        checkpoint(&world).expect("third");
        assert_eq!(calls(&world, "delete-comment ") - deleted, 3);
        let kept = part_ids(&world);
        assert_eq!(kept.len(), 2);
        assert_eq!(listed_ids(&world), kept);
        assert!(kept.iter().all(|id| !after.contains(id)));
        let read = start(&world, "after", 2).expect("start");
        assert_eq!(started(&read).table().expect("table").steps, second.steps);
    }

    #[test]
    fn a_failed_part_post_leaves_the_last_checkpoint_on_github() {
        two_comment_part(ForgeKind::GitHub);
    }

    #[test]
    fn a_failed_part_post_leaves_the_last_checkpoint_on_gitlab() {
        two_comment_part(ForgeKind::GitLab);
    }

    /// Parts are cut and hashed from the public text (#9784): a token by each
    /// possible cut is in no part, and one in a name is refused by its field.
    #[test]
    fn a_fold_is_of_the_public_text_and_a_private_name_is_refused() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let token = format!("ghp_{}", "a".repeat(24));
            let mut rows = table(&n, 60, 1_500);
            for step in &mut rows.steps {
                step.note.push_str(&token);
            }
            let world = world(kind, &padded(kind, "Goal.\n"), &rows, &short_title);
            checkpoint(&world).expect("checkpoint");
            let first = part_ids(&world);
            assert!(first.len() > 1, "{first:?}");
            assert_eq!(listed_ids(&world), first);
            assert!(comments(&world).iter().all(|it| !it.body.contains("ghp_")));
            let read = || block_on(parts::unfold(world.dyn_forge(), n.epic, &body(&world)));
            let unfolded = read().expect("unfold");
            assert!(!unfolded.contains("ghp_") && unfolded.contains("s60\t"));
            checkpoint(&world).expect("again");
            assert_eq!(part_ids(&world), first, "the same parts");
            // The run's own table keeps its text.
            assert!(world.run.read("state.tsv").contains(&token));

            let held = body(&world);
            let mut private = rows.clone();
            private.steps[1].name.clone_from(&token);
            world.run.save_table(&private).expect("table");
            let why = checkpoint(&world).expect_err("a private name");
            assert!(why.contains("field `step` of row 2 of state.tsv"), "{why}");
            assert!(!why.contains("ghp_"), "{why}");
            assert_eq!(body(&world), held);
            assert_eq!(part_ids(&world), first);
            world.run.save_table(&rows).expect("table");
            checkpoint(&world).expect("corrected");

            let id = &part_ids(&world)[0];
            for comment in &mut world
                .forge
                .state()
                .issues
                .get_mut(n.epic)
                .expect("epic")
                .comments
            {
                if comment.id == *id {
                    comment.body = comment.body.replacen("nnn", "nmn", 1);
                }
            }
            assert!(
                read()
                    .expect_err("altered")
                    .contains("doesn't match its hash")
            );
        }
    }

    /// Acceptance 6: a listed part deleted or edited by hand fails every
    /// reader with its message; none reads an empty table.
    fn tampered(kind: ForgeKind) {
        let n = names(kind);
        for edit in [false, true] {
            let world = world(
                kind,
                &padded(kind, "Big state.\n"),
                &table(&n, 100, 700),
                &short_title,
            );
            checkpoint(&world).expect("first");
            let listed = parts::listings(&body(&world)).expect("listings");
            let id = listed[0].id.clone();
            let mut state = world.forge.state();
            let comments = &mut state.issues.get_mut(n.epic).expect("epic").comments;
            if edit {
                let comment = comments
                    .iter_mut()
                    .find(|comment| comment.id == id)
                    .expect("part");
                comment.body = comment.body.replacen("s1\tissue", "s9\tissue", 1);
            } else {
                comments.retain(|comment| comment.id != id);
            }
            drop(state);
            let message = format!(
                "the state block lists part state 1/2 in comment {id}, which {}: the state can't be read",
                if edit {
                    "doesn't match its hash"
                } else {
                    "is missing"
                }
            );
            let before = body(&world);
            assert_eq!(
                start(&world, &format!("start-{edit}"), 2),
                Err(message.clone())
            );
            assert_eq!(
                loop_start(&world, &format!("loop-{edit}"), 2),
                Err(message.clone())
            );
            assert_eq!(draft(&world), Err(message.clone()));
            assert_eq!(checkpoint(&world), Err(message.clone()));
            assert_eq!(body(&world), before);
            let faults = audit_faults(&world, &format!("audit-{edit}"));
            assert!(
                faults.contains(&format!(
                    "-\tstate\tyes\tthe state block is unreadable: {message}"
                )),
                "{faults}"
            );
        }
    }

    #[test]
    fn a_part_changed_by_hand_fails_every_reader_on_github() {
        tampered(ForgeKind::GitHub);
    }

    #[test]
    fn a_part_changed_by_hand_fails_every_reader_on_gitlab() {
        tampered(ForgeKind::GitLab);
    }

    /// Acceptance 7: a step blocked by a finished step whose plan row is
    /// folded starts, and its own row still names its blocker.
    fn folded_blocker(kind: ForgeKind) {
        let n = names(kind);
        let mut table = table(&n, 61, 20);
        for step in &mut table.steps[..60] {
            step.state = StepState::Done;
        }
        table.steps[60].blocked_by = vec!["s60".to_owned()];
        let long_title = |index: usize| format!("Leaf {index} {}", "t".repeat(1_100));
        let world = world(kind, &padded(kind, "Long titles.\n"), &table, &long_title);
        let written = checkpoint(&world).expect("checkpoint");
        let (_, rest) = body_line(&written);
        assert!(rest.ends_with(" fold state+plan"), "{written:?}");
        let plan = blocks::read_block(&body(&world), "plan").expect("plan");
        assert!(
            plan.contains(&format!("| s61 | Todo | {}#62 | s60 | Leaf 61 ", n.app)),
            "{plan}"
        );
        assert!(plan.contains("\nFinished steps: 60, in the part listed below.\n- part plan 1/"));
        assert!(!plan.contains("| s60 | Done |"), "{plan}");
        let loaded = start(&world, "second", 2).expect("start");
        let next = lines(steps::next(&started(&loaded)));
        assert!(next.contains(&"start s61 issue".to_owned()), "{next:?}");
        // The checkpoint reads the folded rows' text back: the plan is unchanged.
        let again = checkpoint(&world).expect("again");
        assert!(again.contains(&"plan 61 unchanged".to_owned()), "{again:?}");
        assert_eq!(
            blocks::read_block(&body(&world), "plan").expect("plan"),
            plan
        );
    }

    #[test]
    fn a_folded_blocker_frees_its_step_on_github() {
        folded_blocker(ForgeKind::GitHub);
    }

    #[test]
    fn a_folded_blocker_frees_its_step_on_gitlab() {
        folded_blocker(ForgeKind::GitLab);
    }

    /// #9164: after a checkpoint folds `state+plan`, `show` still prints the
    /// What of the finished rows folded into a part, because `epic.md` keeps
    /// the body unfolded; its output is the next checkpoint's plan and state
    /// blocks, unfolded.
    fn show_after_fold(kind: ForgeKind) {
        let n = names(kind);
        let mut table = table(&n, 61, 20);
        for step in &mut table.steps[..60] {
            step.state = StepState::Done;
        }
        let long_title = |index: usize| format!("Leaf {index} {}", "t".repeat(1_100));
        let world = world(kind, &padded(kind, "Long titles.\n"), &table, &long_title);
        world.run.write("run.tsv", "epic\tx\n").expect("run.tsv");
        let written = checkpoint(&world).expect("checkpoint");
        let (_, rest) = body_line(&written);
        assert!(rest.ends_with(" fold state+plan"), "{written:?}");

        let shown = lines(steps::show(&RunArgs {
            run: world.run.dir.clone(),
        }));
        assert!(
            !shown
                .iter()
                .any(|line| line.contains("(the note: no title yet)")),
            "{shown:?}"
        );
        let again = checkpoint(&world).expect("again");
        assert!(again.contains(&"plan 61 unchanged".to_owned()), "{again:?}");
        // `epic.md` is what the checkpoint composed before folding; the
        // forge's body unfolds to the same rows, the finished ones last.
        let composed = world.run.read("epic.md");
        let block = |text: &str, name: &str| blocks::read_block(text, name).expect("block");
        assert_eq!(
            shown.join("\n") + "\n",
            format!(
                "{}\n{}",
                block(&composed, "plan"),
                block(&composed, "state")
            )
        );
        let unfolded = block_on(parts::unfold(
            world.dyn_forge(),
            &epic(&world),
            &body(&world),
        ))
        .expect("unfold");
        let sorted = |text: &str| {
            let mut rows: Vec<String> = text.lines().map(str::to_owned).collect();
            rows.sort();
            rows
        };
        assert_eq!(
            sorted(&block(&unfolded, "plan")),
            sorted(&block(&composed, "plan"))
        );
        assert_eq!(block(&unfolded, "state"), block(&composed, "state"));
    }

    #[test]
    fn show_keeps_folded_what_on_github() {
        show_after_fold(ForgeKind::GitHub);
    }

    #[test]
    fn show_keeps_folded_what_on_gitlab() {
        show_after_fold(ForgeKind::GitLab);
    }

    fn continuation(lines: usize, width: usize) -> String {
        let mut text = "#### Where the run stands\n".to_owned();
        for index in 0..lines {
            let _ = writeln!(text, "{index} {}", "c".repeat(width));
        }
        text + "#### First\nGo on.\n#### Instructions\nNone.\n"
    }

    /// Acceptance 8, 9, 10 and 12: a body that fits again is written
    /// unfolded and its parts are cleaned up, a stranger's part comment is
    /// left alone, a failed deletion is retried by the next checkpoint, and a
    /// protocol-1 reader refuses the folded epic.
    fn fits_again(kind: ForgeKind) {
        let n = names(kind);
        let world = world(
            kind,
            &padded(kind, "Shrinks.\n"),
            &table(&n, 100, 300),
            &short_title,
        );
        world
            .run
            .write("continue.md", &continuation(50, 600))
            .expect("continuation");
        let (_, rest) = body_line(&checkpoint(&world).expect("folded"));
        assert!(rest.ends_with(" fold state"), "{rest}");
        let folded = part_ids(&world);
        assert_eq!(folded.len(), 1);
        let refusal = "this epic's records are protocol 2; a protocol-1 session cannot write them";
        assert_eq!(start(&world, "one", 1), Err(refusal.to_owned()));
        // A new loop is protocol 2 (#9212), which puts the folded block back
        // and never reads it as empty.
        let looped = loop_start(&world, "loop-one", 2).expect("loop-start");
        assert!(looped.contains(&"protocol\t2".to_owned()), "{looped:?}");
        assert!(
            looped.contains(&blocks::steps_line(&table(&n, 100, 300)).replace(' ', "\t")),
            "{looped:?}"
        );
        assert_eq!(steps_line(&body(&world), 1), Err(refusal.to_owned()));
        world
            .forge
            .state()
            .issues
            .get_mut(n.epic)
            .expect("epic")
            .comments
            .push(Comment {
                id: "77".to_owned(),
                author: "stranger".to_owned(),
                author_id: String::new(),
                trusted: false,
                body: format!(
                    "{}\nnot ours\n```text\nx\n```\n",
                    parts::part_marker("state", 1, 1)
                ),
                created_at: String::new(),
                system: false,
            });

        world
            .run
            .write("continue.md", &continuation(1, 10))
            .expect("continuation");
        world
            .forge
            .state()
            .fail_times
            .insert("delete_comment".to_owned(), 1);
        let written = checkpoint(&world).expect("unfolded");
        let (_, rest) = body_line(&written);
        assert!(rest.ends_with(" fold none"), "{written:?}");
        assert!(
            written.contains(&format!(
                "part {} left: failed: delete_comment returned 502",
                folded[0]
            )),
            "{written:?}"
        );
        assert_eq!(listed_ids(&world), Vec::<String>::new());
        assert!(
            blocks::read_block(&body(&world), "state")
                .expect("state")
                .contains("state.tsv")
        );
        assert_eq!(part_ids(&world), [folded[0].clone(), "77".to_owned()]);

        let written = checkpoint(&world).expect("retried");
        assert!(
            !written.iter().any(|line| line.starts_with("part ")),
            "{written:?}"
        );
        assert_eq!(
            part_ids(&world),
            ["77".to_owned()],
            "the stranger's comment stays"
        );
    }

    #[test]
    fn a_body_that_fits_again_is_unfolded_and_cleaned_up_on_github() {
        fits_again(ForgeKind::GitHub);
    }

    #[test]
    fn a_body_that_fits_again_is_unfolded_and_cleaned_up_on_gitlab() {
        fits_again(ForgeKind::GitLab);
    }

    /// Acceptance 11: protocol 1 keeps version 58's cap on both forges: the
    /// live fixture's body over 65,536 characters fails the checkpoint
    /// before anything is written.
    #[test]
    fn protocol_one_keeps_version_58_s_cap_on_both_forges() {
        use super::super::v58_fixtures::v58_fixture_tests::{fixture_dir, load, start_run_v58};
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = load(kind, &fixture_dir(kind, "live"));
            let started = lines(start_run(&start_run_v58(
                &world.scratch().join("s2"),
                n.epic,
                2,
                &[],
            )));
            let run = started_run(&started);
            let big = format!("{}{}\n", body_of(&world, n.epic), "x".repeat(66_000));
            world
                .forge
                .state()
                .issues
                .get_mut(n.epic)
                .expect("epic")
                .body = big.clone();
            let transcripts = world.scratch().join("transcripts");
            fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
            let refused = block_on(crate::implement_epic_commands::checkpoint::checkpoint(
                world.dyn_forge(),
                &run,
                Some(&transcripts),
                false,
                false,
            ));
            assert_eq!(
                refused.map(|outcome| outcome.lines),
                Err("the body would pass 65536 characters".to_owned())
            );
            assert_eq!(body_of(&world, n.epic), big);
            assert!(
                world.forge.state().calls.is_empty(),
                "{:?}",
                world.forge.state().calls
            );
        }
    }

    fn started_run(lines: &[String]) -> Run {
        started(lines)
    }

    fn body_of(world: &World, epic: &str) -> String {
        world.forge.state().issues[epic].body.clone()
    }
}
