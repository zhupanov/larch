//! A split at a step's start (#9165): `split-start`'s checks, its comment,
//! its parts filed once each, the dependents and the note, a run again
//! after a stop, the child limit, and `step close` while parts are open, on
//! both fake forges.
#[cfg(test)]
mod split_start_tests {
    use super::super::{World, lines, names};
    use crate::implement_epic_commands::{Outcome, StepArgs, StepOnlyArgs, splitting, steps};
    use larch_core::implement_epic::{
        forge::{Account, FailureKind, ForgeKind},
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_test_support::CallHook;

    const SPLIT: &str = "Over the plan's size.\n\n## 1. The parser\nneeds: -\n- it parses\n\n## 2. The verb\nneeds: 1\n- it files\n\n## 3. The docs\nneeds: 1,2\n- it is written down\n";

    fn issue(kind: ForgeKind, number: u32) -> String {
        format!("{}#{number}", names(kind).app)
    }

    fn body(part: u32) -> String {
        format!(
            "Part {part} of #4, split at its start (over the plan's size: 900 lines against 400 changed lines)\n\nIt changes one thing.\n"
        )
    }

    /// `s4` doing on `#4` with dependents `s7` (`blocked_by s4`) and `s8`
    /// (`merge_after s4:agreed`), and the owner's three-part split where
    /// part 3 needs 1 and 2, in a run of `protocol`.
    fn world(kind: ForgeKind, protocol: u8) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        let mut steps = Vec::new();
        for (name, number) in [("s1", 2), ("s4", 4), ("s7", 7), ("s8", 8)] {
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
            steps.push(Step::new(name, StepKind::Issue, Some(&reference)));
        }
        steps[1].state = StepState::Doing;
        steps[2].blocked_by = vec!["s4".to_owned()];
        // Protocol 1 knows no `<step>:agreed` item.
        steps[3].merge_after = vec![if protocol == 2 { "s4:agreed" } else { "s4" }.to_owned()];
        world
            .run
            .write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        let mut table = StateTable::new(steps);
        table.protocol = protocol;
        world.run.save_table(&table).expect("table");
        write(&world, "split.md", SPLIT);
        write(&world, "part-2.md", &body(2));
        write(&world, "part-3.md", &body(3));
        world
    }

    fn write(world: &World, name: &str, text: &str) {
        let dir = world.run.step_dir("s4").expect("step dir");
        std::fs::write(dir.join(name), text).expect("file");
    }

    fn split_start(world: &World) -> Result<Outcome, String> {
        splitting::split_start(&StepOnlyArgs {
            run: world.run.dir.clone(),
            step: "s4".to_owned(),
        })
    }

    fn created(world: &World) -> Vec<String> {
        world
            .forge
            .state()
            .calls
            .iter()
            .filter(|call| call.starts_with("create-issue "))
            .cloned()
            .collect()
    }

    /// The issues of parts 2 and 3, from `split.tsv`.
    fn part_issues(world: &World) -> Vec<String> {
        let text =
            std::fs::read_to_string(world.run.dir.join("steps/s4/split.tsv")).expect("split.tsv");
        text.lines()
            .skip(1)
            .map(|line| line.split('\t').nth(1).expect("issue").to_owned())
            .collect()
    }

    fn split_comments(world: &World, kind: ForgeKind) -> usize {
        world.forge.state().issues[&issue(kind, 4)]
            .comments
            .iter()
            .filter(|comment| {
                comment
                    .body
                    .lines()
                    .any(|line| line == "<!-- implement-epic:split:s4 -->")
            })
            .count()
    }

    const NOTE: &str = "parts s4-p2,s4-p3; left: parts s4-p2,s4-p3";

    /// Acceptances 1 and 5: the whole split, then a run again that files,
    /// posts and adds nothing.
    fn splits_and_runs_again(kind: ForgeKind) {
        let world = world(kind, 2);
        let four = issue(kind, 4);
        let printed = lines(split_start(&world));
        let parts = part_issues(&world);
        assert_eq!(
            printed,
            [
                format!("posted {four}"),
                format!("part 2 {} s4-p2 filed", parts[0]),
                format!("part 3 {} s4-p3 filed", parts[1]),
                "dependent s7 blocked_by s4-p2,s4-p3".to_owned(),
                "dependent s8 merge_after s4-p2:agreed,s4-p3:agreed".to_owned(),
                "noted s4".to_owned(),
                "split s4 3 parts".to_owned(),
            ]
        );
        let state = world.forge.state();
        for (part, filed) in (2_u32..).zip(&parts) {
            let filed = &state.issues[filed];
            assert_eq!(filed.parent.as_deref(), Some(names(kind).epic));
            assert!(filed.body.starts_with(&body(part)));
            assert!(
                filed
                    .body
                    .ends_with(&format!("\n{}\n", marker(names(kind).epic, &four, part)))
            );
        }
        assert_eq!(state.issues[&parts[0]].title, "The verb");
        drop(state);
        assert_eq!(split_comments(&world, kind), 1);
        let table = world.run.table().expect("table");
        let names: Vec<&str> = table.steps.iter().map(|step| step.name.as_str()).collect();
        assert_eq!(names, ["s4-p3", "s4-p2", "s1", "s4", "s7", "s8"]);
        assert_eq!(table.get("s4-p2").expect("p2").blocked_by, ["s4"]);
        assert_eq!(table.get("s4-p3").expect("p3").blocked_by, ["s4", "s4-p2"]);
        assert_eq!(
            table.get("s7").expect("s7").blocked_by,
            ["s4", "s4-p2", "s4-p3"]
        );
        assert_eq!(
            table.get("s8").expect("s8").merge_after,
            ["s4:agreed", "s4-p2:agreed", "s4-p3:agreed"]
        );
        assert_eq!(
            table.get("s4").expect("s4").note,
            format!("split: part 1 of the split posted on {four}; {NOTE}")
        );
        let found = world.run.found().expect("found");
        assert_eq!(found.len(), 2);
        assert!(
            found
                .iter()
                .all(|row| row.found_in == "s4" && row.against.as_deref() == Some("none"))
        );

        let state = world.run.read("state.tsv");
        let issues = world.forge.state().issues.len();
        let again = lines(split_start(&world));
        assert_eq!(
            again,
            [
                format!("posted already {four}"),
                format!("part 2 {} s4-p2 kept", parts[0]),
                format!("part 3 {} s4-p3 kept", parts[1]),
                "noted s4".to_owned(),
                "split s4 3 parts".to_owned(),
            ]
        );
        assert_eq!(world.run.read("state.tsv"), state);
        assert_eq!(world.forge.state().issues.len(), issues);
        assert_eq!(split_comments(&world, kind), 1);
        assert_eq!(world.run.found().expect("found").len(), 2);

        // A split rewritten since: the part whose title differs is named.
        write(
            &world,
            "split.md",
            &SPLIT.replace("The verb", "The command"),
        );
        let refused = split_start(&world).expect("refused");
        assert_eq!(refused.code, 1);
        assert!(
            refused.lines[0]
                .starts_with("split refused part 2's title differs from its split.tsv row"),
            "{:?}",
            refused.lines
        );
    }

    /// Acceptance 2: each fault refuses with nothing posted, filed or
    /// changed; so does a protocol-1 run.
    fn refuses_a_faulty_split(kind: ForgeKind) {
        let split =
            |text: &str| -> Vec<(&'static str, String)> { vec![("split.md", text.to_owned())] };
        let cases: Vec<(Vec<(&str, String)>, &str)> = vec![
            (
                split("## 1. One\nneeds: 2\n- a\n## 2. Two\nneeds: -\n- b\n"),
                "part 1 needs `2`",
            ),
            (
                split(&SPLIT.replace("needs: 1\n- it files", "needs: 3\n- it files")),
                "part 2 needs part 3, which comes after it",
            ),
            (
                split(&SPLIT.replace("needs: 1\n- it files", "needs: 2\n- it files")),
                "part 2 needs itself",
            ),
            (
                vec![("part-3.md", String::new())],
                "part-3.md is missing or empty",
            ),
            (
                vec![("part-2.md", body(3))],
                "part-2.md's first line is not `Part 2 of #4, split at its start",
            ),
            (
                vec![("part-2.md", format!("{}{}\n", body(2), old_marker(2)))],
                "part-2.md holds a split's marker line",
            ),
            (
                vec![("part-2.md", format!("{}{} \n", body(2), old_marker(2)))],
                "part-2.md holds a split's marker line",
            ),
            (split("## 1. One\nneeds: -\n- a\n"), "split.md has 1 part"),
            (
                split("## 1. One\nneeds: -\n- a\n## 3. Three\nneeds: 1\n- c\n"),
                "the part headings are not numbered 1, 2, ... in order",
            ),
        ];
        for (files, why) in cases {
            let world = world(kind, 2);
            for (name, text) in &files {
                write(&world, name, text);
            }
            let state = world.run.read("state.tsv");
            let refused = split_start(&world).expect("refused");
            assert_eq!(refused.code, 1, "{why}");
            assert_eq!(refused.lines.len(), 1);
            assert!(
                refused.lines[0].starts_with(&format!("split refused {why}")),
                "{why}: {:?}",
                refused.lines
            );
            assert!(world.forge.state().calls.is_empty(), "{why}");
            assert_eq!(split_comments(&world, kind), 0);
            assert_eq!(world.run.read("state.tsv"), state);
            assert!(!world.run.dir.join("steps/s4/split.tsv").exists());
        }

        // A part file that is not there at all.
        let missing = world(kind, 2);
        std::fs::remove_file(missing.run.dir.join("steps/s4/part-3.md")).expect("removed");
        let refused = split_start(&missing).expect("refused");
        assert_eq!(
            refused.lines,
            ["split refused part-3.md is missing or empty"]
        );
        assert_eq!(missing.forge.state().calls.len(), 0);
        drop(missing);

        let world = world(kind, 1);
        let refused = split_start(&world).expect("refused");
        assert_eq!(
            refused.lines,
            ["split refused split-start is protocol 2's: this run is protocol 1"]
        );
        assert_eq!(world.forge.state().calls.len(), 0);
    }

    /// Acceptance 3: a stop after part 2's issue is filed and before its row
    /// is written; the run again finds it by its marker and first line, past
    /// another epic's part that comes first.
    fn finds_a_part_filed_before_a_stop(kind: ForgeKind) {
        let world = world(kind, 2);
        let rows = world.run.dir.join("steps/s4/split.tsv");
        let blocker = rows.clone();
        world.forge.state().before.insert(
            "create_issue".to_owned(),
            CallHook(Box::new(move || {
                std::fs::create_dir_all(&blocker).expect("blocker");
            })),
        );
        assert!(split_start(&world).is_err());
        let calls = created(&world);
        assert_eq!(calls.len(), 1);
        let filed = calls[0].split(' ').nth(1).expect("reference").to_owned();
        std::fs::remove_dir(&rows).expect("unblock");
        let text = format!("{}\n", marked_part(OTHER, &issue(kind, 4), 2));
        let other = issue(kind, 10);
        // The fake lists issues in their references' order.
        assert!(other < filed, "{other} comes after {filed}");
        world.forge.add_issue(&other, "The verb", &text);
        let before = format!("{:?}", world.forge.state().issues[&other]);
        let printed = lines(split_start(&world));
        assert_eq!(printed[0], format!("posted already {}", issue(kind, 4)));
        let parts = part_issues(&world);
        assert_eq!(parts[0], filed);
        let table = world.run.table().expect("table");
        assert_eq!(table.get("s4-p2").expect("p2").issue.as_ref(), Some(&filed));
        assert_eq!(format!("{:?}", world.forge.state().issues[&other]), before);
        assert_eq!(printed[1], format!("part 2 {filed} s4-p2 found"));
        assert_eq!(printed[2], format!("part 3 {} s4-p3 filed", parts[1]));
        assert_eq!(created(&world).len(), 2);
        assert_eq!(split_comments(&world, kind), 1);
        assert_eq!(
            world.forge.state().issues[&parts[0]].parent.as_deref(),
            Some(names(kind).epic)
        );
    }

    /// Acceptance 4: a stop after part 2's row is written; the run again
    /// keeps it and files one issue.
    fn keeps_a_part_written_before_a_stop(kind: ForgeKind) {
        let world = world(kind, 2);
        {
            let mut state = world.forge.state();
            state.pass_first.insert("create_issue".to_owned(), 1);
            state.fail_times.insert("create_issue".to_owned(), 1);
        }
        assert!(split_start(&world).is_err());
        assert_eq!(created(&world).len(), 1);
        let printed = lines(split_start(&world));
        let parts = part_issues(&world);
        assert_eq!(printed[1], format!("part 2 {} s4-p2 kept", parts[0]));
        assert_eq!(printed[2], format!("part 3 {} s4-p3 filed", parts[1]));
        assert_eq!(created(&world).len(), 2);
        assert_eq!(world.run.found().expect("found").len(), 2);
    }

    /// Acceptance 6: the forge refuses the child link with its child limit.
    fn at_the_child_limit(kind: ForgeKind) {
        let world = world(kind, 2);
        world.forge.script_refusal(
            "add_child",
            FailureKind::ChildLimit,
            "the epic is at its limit",
        );
        let printed = lines(split_start(&world));
        let parts = part_issues(&world);
        assert_eq!(printed[2], format!("adopt {} no: child limit", parts[0]));
        assert_eq!(printed.last().map(String::as_str), Some("split s4 3 parts"));
        let found = world.run.found().expect("found");
        assert!(found[0].child_limit);
        assert!(!found[1].child_limit);
    }

    /// The epic of another run, on either forge.
    const OTHER: &str = "z/other#99";

    fn marker(epic: &str, source: &str, part: u32) -> String {
        format!("<!-- implement-epic:split:s4:part-{part} of {source} in {epic} -->")
    }

    fn old_marker(part: u32) -> String {
        format!("<!-- implement-epic:split:s4:part-{part} -->")
    }

    fn marked_part(epic: &str, source: &str, part: u32) -> String {
        format!("{}{}", body(part), marker(epic, source, part))
    }

    fn set_parent(world: &World, reference: &str, parent: Option<&str>) {
        world
            .forge
            .state()
            .issues
            .get_mut(reference)
            .expect("issue")
            .parent = parent.map(str::to_owned);
    }

    /// `split-start` stops `unsettled`, naming each of `named`, with
    /// nothing posted, filed, adopted or changed.
    fn unsettled(world: &World, kind: ForgeKind, named: &[&str]) {
        let files =
            ["state.tsv", "found.tsv", "steps/s4/split.tsv"].map(|file| world.run.read(file));
        let calls = world.forge.state().calls.len();
        let stopped = split_start(world).expect("stopped");
        assert_eq!(
            (stopped.code, stopped.lines.len()),
            (1, 1),
            "{:?}",
            stopped.lines
        );
        assert!(
            stopped.lines[0].starts_with("split unsettled part 2: "),
            "{:?}",
            stopped.lines
        );
        for name in named {
            assert!(
                stopped.lines[0].contains(name),
                "{name}: {:?}",
                stopped.lines
            );
        }
        assert!(stopped.lines[0].contains(&marker(names(kind).epic, &issue(kind, 4), 2)));
        assert_eq!(world.forge.state().calls.len(), calls);
        assert_eq!(
            ["state.tsv", "found.tsv", "steps/s4/split.tsv"].map(|file| world.run.read(file)),
            files
        );
    }

    /// #9793, acceptance 1: another epic splits a step of the same name in
    /// the same project into parts of the same titles, of another issue and
    /// then of the same one. Neither takes the other's parts.
    fn two_epics_keep_their_own_parts(kind: ForgeKind) {
        for source in [14, 4] {
            let world = world(kind, 2);
            let table = world.run.table().expect("table");
            lines(split_start(&world));
            let first = part_issues(&world);

            world
                .run
                .write("epic", &format!("{OTHER}\n"))
                .expect("epic");
            world.forge.add_issue(OTHER, "[EPIC] Another", "Plan.\n");
            std::fs::remove_file(world.run.dir.join("steps/s4/split.tsv")).expect("rows");
            if source != 4 {
                world
                    .forge
                    .add_issue(&issue(kind, source), "Leaf", "A leaf.\n");
            }
            let mut table = table;
            table.get_mut("s4").expect("s4").issue = Some(issue(kind, source));
            world.run.save_table(&table).expect("table");
            for part in [2, 3] {
                let text = body(part).replace("#4,", &format!("#{source},"));
                write(&world, &format!("part-{part}.md"), &text);
            }
            lines(split_start(&world));
            let second = part_issues(&world);
            assert_eq!(created(&world).len(), 4);
            let table = world.run.table().expect("table");
            assert_eq!(
                table.get("s4-p2").expect("p2").issue.as_ref(),
                Some(&second[0])
            );
            for (parts, epic) in [(&first, names(kind).epic), (&second, OTHER)] {
                for part in parts {
                    assert_eq!(
                        world.forge.state().issues[part].parent.as_deref(),
                        Some(epic)
                    );
                }
            }

            // A row that names the other epic's part changes nothing.
            let rows = world.run.dir.join("steps/s4/split.tsv");
            let text = std::fs::read_to_string(&rows).expect("rows");
            std::fs::write(&rows, text.replace(&second[0], &first[0])).expect("rows");
            let mut table = table;
            table.steps.retain(|step| !step.name.starts_with("s4-p"));
            for step in &mut table.steps {
                step.blocked_by.retain(|item| !item.starts_with("s4-p"));
                step.merge_after.retain(|item| !item.starts_with("s4-p"));
            }
            world.run.save_table(&table).expect("table");
            let state = world.run.read("state.tsv");
            let stopped = split_start(&world).expect("stopped");
            assert_eq!(stopped.code, 1);
            assert!(
                stopped.lines[0].starts_with(&format!(
                    "split unsettled part 2: its split.tsv row names {}: ",
                    first[0]
                )),
                "{:?}",
                stopped.lines
            );
            assert_eq!(world.run.read("state.tsv"), state);
            assert_eq!(created(&world).len(), 4);
        }
    }

    /// #9793, acceptance 3: a marker with no epic counts once a parent ties
    /// it to this epic, for a found part and for a row's.
    fn an_old_marker_needs_this_epic(kind: ForgeKind) {
        let epic = names(kind).epic;
        let (four, old) = (issue(kind, 4), issue(kind, 50));
        let text = format!("{}{}\n", body(2), old_marker(2));
        // The part's parent, its source's, and whether that settles it.
        for (part, source, settled) in [
            (None, Some(epic), true),
            (Some(epic), None, true),
            (None, None, false),
            (None, Some(OTHER), false),
            (Some(OTHER), Some(epic), false),
        ] {
            for row in [false, true] {
                let world = world(kind, 2);
                world.forge.add_issue(&old, "The verb", &text);
                set_parent(&world, &old, part);
                set_parent(&world, &four, source);
                if row {
                    write(
                        &world,
                        "split.tsv",
                        &format!("part\tissue\tstep\n2\t{old}\ts4-p2\n"),
                    );
                }
                if settled {
                    let printed = lines(split_start(&world));
                    let how = if row { "kept" } else { "found" };
                    assert_eq!(printed[1], format!("part 2 {old} s4-p2 {how}"));
                    assert_eq!(created(&world).len(), 1);
                } else {
                    unsettled(&world, kind, &[&old, "names no epic"]);
                }
            }
        }

        // A marker of this epic on another epic's child settles nothing.
        for row in [false, true] {
            let world = world(kind, 2);
            world
                .forge
                .add_issue(&old, "The verb", &marked_part(epic, &four, 2));
            set_parent(&world, &old, Some(OTHER));
            if row {
                write(
                    &world,
                    "split.tsv",
                    &format!("part\tissue\tstep\n2\t{old}\ts4-p2\n"),
                );
            }
            unsettled(&world, kind, &[&old, "it is another epic's child"]);
        }

        // Marked as the line says, another epic's part stays open, its own.
        let world = world(kind, 2);
        world.forge.add_issue(&old, "The verb", &text);
        set_parent(&world, &old, Some(OTHER));
        unsettled(
            &world,
            kind,
            &[&marker("<its epic>", "<its split issue>", 2)],
        );
        world
            .forge
            .add_issue(&old, "The verb", &marked_part(OTHER, &four, 2));
        lines(split_start(&world));
        assert!(!part_issues(&world).contains(&old));

        // The old marker of another issue's part is no candidate.
        let world = self::world(kind, 2);
        world
            .forge
            .add_issue(&old, "The verb", &text.replace("#4,", "#40,"));
        lines(split_start(&world));
        assert_eq!(created(&world).len(), 2);
    }

    /// #9793, acceptance 3: what may be the part and is not the only one, or
    /// disagrees with itself, and a list not read whole, change nothing.
    fn an_unclear_part_changes_nothing(kind: ForgeKind) {
        let epic = names(kind).epic;
        let (four, one, two) = (issue(kind, 4), issue(kind, 50), issue(kind, 51));
        let ours = marked_part(epic, &four, 2);

        let world = world(kind, 2);
        world.forge.add_issue(&one, "The verb", &ours);
        world.forge.add_issue(&two, "Renamed since", &ours);
        unsettled(&world, kind, &[&one, &two]);
        // A person closes one, and the other is the part.
        world.forge.state().issues.get_mut(&two).expect("two").open = false;
        let printed = lines(split_start(&world));
        assert_eq!(printed[1], format!("part 2 {one} s4-p2 found"));
        // A row's issue may be closed; two rows of a part may not stand.
        world.forge.state().issues.get_mut(&one).expect("one").open = false;
        assert_eq!(
            lines(split_start(&world))[1],
            format!("part 2 {one} s4-p2 kept")
        );
        let rows = world.run.dir.join("steps/s4/split.tsv");
        let text = std::fs::read_to_string(&rows).expect("rows");
        std::fs::write(&rows, format!("{text}2\t{two}\ts4-p2\n")).expect("rows");
        let stopped = split_start(&world).expect("stopped");
        assert_eq!(
            stopped.lines,
            [format!(
                "split unsettled part 2: split.tsv has 2 rows of it, {one}, {two}: remove the wrong ones"
            )]
        );

        for (body, why) in [
            (marker(epic, &four, 2), "its first line does not"),
            (body(2), "it has no marker"),
            (
                format!("{ours}\n{}", marker(OTHER, &four, 2)),
                "more than one part",
            ),
            (
                format!(
                    "{}{}\n<!-- implement-epic:split:s5:part-2 -->",
                    self::body(2),
                    old_marker(2)
                ),
                "more than one part",
            ),
            (old_marker(2), "its first line names no part"),
        ] {
            let world = self::world(kind, 2);
            world.forge.add_issue(&one, "The verb", &body);
            unsettled(&world, kind, &[&one, why]);
        }

        // An account that can't write filed it: it is no part.
        let stranger = Account {
            id: "77".to_owned(),
            login: "stranger".to_owned(),
        };
        let world = self::world(kind, 2);
        world.forge.add_issue(&one, "The verb", &ours);
        world
            .forge
            .state()
            .issues
            .get_mut(&one)
            .expect("one")
            .author = Some(stranger.clone());
        let printed = lines(split_start(&world));
        assert!(printed[1].ends_with(" filed"), "{printed:?}");
        assert!(!printed[1].contains(&format!("{one} ")), "{printed:?}");
        // Nor is it one by a row.
        let world = self::world(kind, 2);
        world.forge.add_issue(&one, "The verb", &ours);
        world
            .forge
            .state()
            .issues
            .get_mut(&one)
            .expect("one")
            .author = Some(stranger);
        write(
            &world,
            "split.tsv",
            &format!("part\tissue\tstep\n2\t{one}\ts4-p2\n"),
        );
        unsettled(&world, kind, &[&one, "can't write to the project"]);

        // A list the forge can't give whole.
        let world = self::world(kind, 2);
        world
            .forge
            .script_refusal("open_issues", FailureKind::Other, "more than 5000 rows");
        let error = split_start(&world)
            .map(|outcome| outcome.lines)
            .expect_err("cut");
        assert!(error.contains("more than 5000 rows"), "{error}");
        assert_eq!(world.forge.state().calls, [] as [String; 0]);
        assert_eq!(split_comments(&world, kind), 0);
        assert!(!world.run.dir.join("steps/s4/split.tsv").exists());
    }

    /// Acceptance 8: an open issue with a part's title but no marker is not
    /// that part.
    fn an_unmarked_issue_is_no_part(kind: ForgeKind) {
        let world = world(kind, 2);
        let other = issue(kind, 50);
        world
            .forge
            .add_issue(&other, "The verb", "Someone's verb.\n");
        let printed = lines(split_start(&world));
        let parts = part_issues(&world);
        assert_ne!(parts[0], other);
        assert_eq!(printed[1], format!("part 2 {} s4-p2 filed", parts[0]));
        assert_eq!(created(&world).len(), 2);
    }

    fn close(world: &World) -> Result<Outcome, String> {
        steps::step(&StepArgs {
            run: world.run.dir.clone(),
            operation: "close".to_owned(),
            step: "s4".to_owned(),
            argument: None,
        })
    }

    fn set_state(world: &World, name: &str, state: StepState) {
        let mut table = world.run.table().expect("table");
        table.get_mut(name).expect("step").state = state;
        world.run.save_table(&table).expect("saved");
    }

    /// Acceptance 7: `close` waits for every part under protocol 2, and
    /// closes at once under protocol 1.
    fn close_waits_for_the_parts(kind: ForgeKind) {
        let world = world(kind, 2);
        lines(split_start(&world));
        set_state(&world, "s4", StepState::Merged);
        set_state(&world, "s4-p2", StepState::Review);
        set_state(&world, "s4-p3", StepState::Merged);
        assert_eq!(
            close(&world).map(|outcome| outcome.lines),
            Err("close refused: parts s4-p2 not merged".to_owned())
        );
        assert!(world.forge.state().issues[&issue(kind, 4)].open);
        set_state(&world, "s4-p2", StepState::Merged);
        let closed = lines(close(&world));
        assert_eq!(closed[0], "step s4 done");
        assert!(!world.forge.state().issues[&issue(kind, 4)].open);

        let world = self::world(kind, 1);
        let mut table = world.run.table().expect("table");
        let s4 = table.get_mut("s4").expect("s4");
        s4.state = StepState::Merged;
        s4.note = format!(
            "split: part 1 of the split posted on {}; {NOTE}",
            issue(kind, 4)
        );
        world.run.save_table(&table).expect("saved");
        let closed = lines(close(&world));
        assert_eq!(closed[0], "step s4 done");
        assert!(!world.forge.state().issues[&issue(kind, 4)].open);
    }

    fn every_case(kind: ForgeKind) {
        splits_and_runs_again(kind);
        refuses_a_faulty_split(kind);
        finds_a_part_filed_before_a_stop(kind);
        keeps_a_part_written_before_a_stop(kind);
        an_unmarked_issue_is_no_part(kind);
        two_epics_keep_their_own_parts(kind);
        an_old_marker_needs_this_epic(kind);
        an_unclear_part_changes_nothing(kind);
        close_waits_for_the_parts(kind);
    }

    #[test]
    fn split_start_on_github() {
        every_case(ForgeKind::GitHub);
        at_the_child_limit(ForgeKind::GitHub);
    }

    #[test]
    fn split_start_on_gitlab() {
        every_case(ForgeKind::GitLab);
    }
}
