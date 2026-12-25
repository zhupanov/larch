//! Session comments written as publications (#9763): a replacement retires
//! the whole comment before it, and one cut short is never read as mixed.
#[cfg(test)]
mod publications_tests {
    use super::super::{World, block_on, names};
    use crate::implement_epic_commands::{
        checkpoint::{checkpoint, write_comments},
        steps::post_comment_once,
    };
    use larch_core::implement_epic::{
        blocks::{COMMENT_NAMES, compose_comments},
        forge::ForgeKind,
        records::{Gathered, gather},
    };
    use std::fmt::Write as _;

    const KEY: &str = "20260101T000000Z";

    fn world(kind: ForgeKind) -> (World, &'static str) {
        let epic = names(kind).epic;
        let world = World::new(kind, epic);
        world.forge.add_project(names(kind).app);
        world.forge.add_issue(epic, "[EPIC] Ship it", "Plan.\n");
        (world, epic)
    }

    /// Text of two comments, each line naming its writing.
    fn two_parts(writing: &str) -> String {
        let text = (0..2_000).fold(String::new(), |mut text, row| {
            let _ = writeln!(text, "{writing} row {row} {}", "x".repeat(40));
            text
        });
        assert_eq!(compose_comments("costs", KEY, &text).len(), 2);
        text
    }

    fn write(world: &World, epic: &str, name: &str, text: &str) -> Result<(), String> {
        block_on(write_comments(world.dyn_forge(), epic, name, KEY, text))
    }

    fn read(world: &World, epic: &str) -> Gathered {
        gather(&world.forge.state().issues[epic].comments)
    }

    fn text(found: &Gathered, name: &str) -> Option<String> {
        let block = found.sessions.get(KEY)?.get(name)?;
        Some(block.text.clone())
    }

    fn bodies(world: &World, epic: &str) -> Vec<String> {
        let comments = world.forge.state().issues[epic].comments.clone();
        comments.into_iter().map(|comment| comment.body).collect()
    }

    /// Fail the `nth` next call of `operation`.
    fn fail(world: &World, operation: &str, nth: u32) {
        let mut state = world.forge.state();
        state.pass_first.insert(operation.to_owned(), nth - 1);
        state.fail_times.insert(operation.to_owned(), 1);
    }

    /// Text is made public before it is cut and posted, on both forges, and a
    /// timeline names no path of its run directory's (#9784).
    #[test]
    fn a_comment_is_public_and_a_timeline_is_relative_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, epic) = world(kind);
            let token = format!("ghp_{}", "a".repeat(24));
            // One long line, cut within a token wherever the cut falls.
            let long = format!("{token} ").repeat(4_000);
            write(&world, epic, "costs", &long).expect("write");
            let posted = bodies(&world, epic);
            assert!(posted.iter().all(|body| !body.contains("aaaa")));
            write(&world, epic, "costs", &long).expect("again");
            assert_eq!(bodies(&world, epic), posted);

            let target = names(kind).app.to_owned() + "#77";
            world.forge.add_issue(&target, "Leaf", "x");
            let forge = world.dyn_forge();
            for place in [epic, target.as_str()] {
                let id = block_on(forge.post_comment(place, &token)).expect("post");
                block_on(forge.edit_comment(place, &id, &format!("b {token}"))).expect("edit");
                let kept = block_on(forge.read_comment(place, &id)).expect("read");
                let kept = kept.expect("comment").body;
                assert!(kept.starts_with("b ") && !kept.contains(&token), "{kept}");
                let text = format!("a {token}");
                for _ in 0..2 {
                    block_on(post_comment_once(forge, place, &text)).expect("once");
                }
                let all = &world.forge.state().issues[place].comments;
                assert_eq!(all.iter().filter(|it| it.body.starts_with("a ")).count(), 1);
            }

            let dir = world.run.dir.to_string_lossy().into_owned();
            let real = std::fs::canonicalize(&dir).expect("real path");
            let written = format!(
                "clone {dir}/steps/s1/clones/s1-1\nin {real}/log.md, {dir}\n\
                 not {dir}-2/steps/s1, {real}.old/log.md\nWorking in {dir}. Then {real}.\nIn {dir}.",
                real = real.display()
            );
            world.run.write("log.md", &written).expect("log");
            block_on(checkpoint(forge, &world.run, None, false, false)).expect("checkpoint");
            let timeline = text(&read(&world, epic), "timeline").or_else(|| {
                let found = gather(&world.forge.state().issues[epic].comments);
                found
                    .sessions
                    .values()
                    .find_map(|it| Some(it.get("timeline")?.text.clone()))
            });
            let timeline = timeline.expect("timeline");
            let name = |path: &std::path::Path| {
                let name = path.file_name().expect("name");
                name.to_string_lossy().into_owned()
            };
            let (own, resolved) = (name(&world.run.dir), name(&real));
            assert!(
                timeline.contains(&format!(
                    "clone steps/s1/clones/s1-1\nin log.md, .\n\
                     not ../{own}-2/steps/s1, ../{resolved}.old/log.md\n\
                     Working in .. Then ..\nIn .."
                )),
                "{timeline}"
            );
            let parent = world.run.dir.parent().expect("parent").to_string_lossy();
            assert!(!timeline.contains(&*parent), "{timeline}");
            assert_eq!(world.run.read("log.md"), written);
        }
    }

    #[test]
    fn a_shorter_or_empty_replacement_retires_the_old_parts_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for name in COMMENT_NAMES {
                for legacy in [false, true] {
                    let (world, epic) = world(kind);
                    let post = |body: &str| {
                        block_on(world.dyn_forge().post_comment(epic, body)).expect("post");
                    };
                    write(&world, epic, name, "").expect("nothing to retire");
                    assert_eq!(bodies(&world, epic), Vec::<String>::new());
                    post("a person's comment");
                    let old = two_parts("old");
                    if legacy {
                        for part in compose_comments(name, KEY, &old) {
                            post(&part);
                        }
                    } else {
                        write(&world, epic, name, &old).expect("old");
                    }
                    assert_eq!(text(&read(&world, epic), name), Some(old));
                    for new in ["new row\n", ""] {
                        write(&world, epic, name, new).expect("new");
                        let found = read(&world, epic);
                        let want = Some(new.to_owned()).filter(|text| !text.is_empty());
                        assert_eq!(text(&found, name), want);
                        assert!(found.faults.is_empty(), "{:?}", found.faults);
                        let before = bodies(&world, epic);
                        write(&world, epic, name, new).expect("again");
                        assert_eq!(bodies(&world, epic), before, "one effect");
                    }
                    // Two parts again use the comment left over, not a third.
                    write(&world, epic, name, &two_parts("later")).expect("later");
                    assert_eq!(text(&read(&world, epic), name), Some(two_parts("later")));
                    assert_eq!(bodies(&world, epic).len(), 3);
                    assert_eq!(bodies(&world, epic)[0], "a person's comment");
                }
            }
        }
    }

    #[test]
    fn a_replacement_cut_short_is_never_mixed_and_a_retry_completes_it_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let new = two_parts("new");
            // What was there, the call that fails, and whether the comment
            // before it still reads.
            for (old, legacy, operation, nth, kept) in [
                (String::new(), false, "post_comment", 2, false),
                ("old\n".to_owned(), false, "edit_comment", 1, true),
                ("old\n".to_owned(), true, "edit_comment", 1, false),
                (two_parts("old"), false, "edit_comment", 1, true),
                (two_parts("old"), false, "edit_comment", 2, false),
                (two_parts("old"), true, "edit_comment", 2, false),
            ] {
                let (world, epic) = world(kind);
                if legacy {
                    for part in compose_comments("costs", KEY, &old) {
                        block_on(world.dyn_forge().post_comment(epic, &part)).expect("post");
                    }
                } else {
                    write(&world, epic, "costs", &old).expect("old");
                }
                fail(&world, operation, nth);
                write(&world, epic, "costs", &new).expect_err("cut short");
                let found = read(&world, epic);
                assert_eq!(text(&found, "costs"), kept.then(|| old.clone()));
                let unfinished = found.faults.iter().any(|it| it.unreadable && it.unfinished);
                assert_eq!(unfinished, !kept, "{:?}", found.faults);
                write(&world, epic, "costs", &new).expect("retry");
                let found = read(&world, epic);
                assert_eq!(text(&found, "costs"), Some(new.clone()));
                assert!(found.faults.is_empty(), "{:?}", found.faults);
                assert_eq!(bodies(&world, epic).len(), 2);
            }
        }
    }

    /// An old later part no reader can read is passed over like any other once
    /// the replacement is complete, and a session whose only comment is
    /// retired is not there.
    #[test]
    fn a_complete_replacement_passes_over_a_broken_old_part() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, epic) = world(kind);
            write(&world, epic, "costs", &two_parts("old")).expect("old");
            let second = world.forge.state().issues[epic].comments[1].clone();
            let (rest, _) = second.body.rsplit_once(":2 -->").expect("line");
            let bad_line = format!("{rest}:x -->\n");
            let marker = second.body.lines().next().expect("marker").to_owned();
            for body in [format!("{marker}\n```text\nopen\n"), bad_line] {
                assert_ne!(body, second.body);
                block_on(world.dyn_forge().edit_comment(epic, &second.id, &body)).expect("break");
                write(&world, epic, "costs", &two_parts("old")).expect("mended");
                assert!(text(&read(&world, epic), "costs").is_some());
                block_on(world.dyn_forge().edit_comment(epic, &second.id, &body)).expect("break");
                let found = read(&world, epic);
                assert_eq!(text(&found, "costs"), None);
                assert!(found.faults.iter().any(|fault| fault.unreadable));
                write(&world, epic, "costs", "new\n").expect("new");
                let found = read(&world, epic);
                assert_eq!(text(&found, "costs").as_deref(), Some("new\n"));
                assert!(found.faults.is_empty(), "{:?}", found.faults);
                write(&world, epic, "costs", "").expect("retired");
                let found = read(&world, epic);
                assert!(found.sessions.is_empty(), "{:?}", found.sessions);
                assert!(found.faults.is_empty(), "{:?}", found.faults);
            }
        }
    }

    /// The timeline's comment survives a log that can't be read and a run with
    /// no log, and a blank log, a step's alone too, retires it.
    #[test]
    fn a_checkpoint_retires_the_timeline_only_for_blank_logs_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for log in ["log.md", "steps/s1/log.md"] {
                let (world, epic) = world(kind);
                let key = world.run.session().1;
                let _ = std::fs::remove_file(world.run.dir.join("log.md"));
                let path = world.run.dir.join(log);
                std::fs::create_dir_all(path.parent().expect("parent")).expect("step");
                let _ = std::fs::remove_file(&path);
                block_on(write_comments(
                    world.dyn_forge(),
                    epic,
                    "timeline",
                    &key,
                    "old\n",
                ))
                .expect("old");
                for (bytes, kept) in [
                    (None, true),
                    (Some(&b"\xff\n"[..]), true),
                    (Some(b""), false),
                ] {
                    if let Some(bytes) = bytes {
                        std::fs::write(&path, bytes).expect("log");
                    }
                    let outcome = block_on(checkpoint(
                        world.dyn_forge(),
                        &world.run,
                        None,
                        false,
                        false,
                    ))
                    .expect("checkpoint");
                    let refused = outcome
                        .lines
                        .iter()
                        .any(|line| line.starts_with("comment timeline refused "));
                    assert_eq!(refused, bytes.is_some() && kept, "{:?}", outcome.lines);
                    if refused {
                        let why = format!("comment timeline refused {log}: ");
                        let dir = world.run.dir.to_string_lossy().into_owned();
                        assert!(
                            outcome.lines.iter().any(|line| line.starts_with(&why))
                                && outcome.lines.iter().all(|line| !line.contains(&dir)),
                            "{:?}",
                            outcome.lines
                        );
                    }
                    let found = read(&world, epic);
                    let there = found
                        .sessions
                        .get(&key)
                        .is_some_and(|blocks| blocks.contains_key("timeline"));
                    assert_eq!(there, kept, "{log} {bytes:?}");
                }
            }
        }
    }

    /// A blank `anomalies.md` retires its comment; no file, and a session
    /// that could not be priced, leave theirs as they are.
    #[test]
    fn a_checkpoint_tells_an_empty_update_from_none_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, epic) = world(kind);
            let key = world.run.session().1;
            for name in ["anomalies", "costs"] {
                block_on(write_comments(world.dyn_forge(), epic, name, &key, "old\n"))
                    .expect("old");
            }
            let point = || {
                block_on(checkpoint(
                    world.dyn_forge(),
                    &world.run,
                    None,
                    false,
                    false,
                ))
                .expect("checkpoint");
                let found = read(&world, epic).sessions.remove(&key).expect("session");
                ["anomalies", "costs"].map(|name| found.contains_key(name))
            };
            assert_eq!(point(), [true, true]);
            world.run.write("anomalies.md", "").expect("blank");
            assert_eq!(point(), [false, true]);
        }
    }
}
