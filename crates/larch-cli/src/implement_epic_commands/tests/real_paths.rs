//! Run and step paths are real (#9312): a scratch, run or step directory
//! reached through a symlink (macOS `/var` is one to `/private/var`, and a
//! session links earlier runs' step directories into its own) is resolved,
//! so larch's symlinked-ancestor guards pass every path the run prints or
//! fills into a brief. On both forges.
#[cfg(test)]
mod real_paths_tests {
    use super::super::{World, lines, names, panel};
    use crate::implement_epic_commands::{
        BriefArgs, Run, StartRunArgs,
        binding::Pace,
        checkpoint::start_run,
        looping::{LoopPlace, Stops, start_loop},
        steps,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{StateTable, Step, StepKind},
    };
    use std::{fs, os::unix::fs::symlink, path::Path};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// Neither `path` nor any of its ancestors is a symlink.
    fn assert_real(path: &Path) {
        for ancestor in path.ancestors() {
            let meta = fs::symlink_metadata(ancestor).expect("exists");
            assert!(
                !meta.file_type().is_symlink(),
                "{} has a symlinked ancestor {}",
                path.display(),
                ancestor.display()
            );
        }
        assert_eq!(fs::canonicalize(path).expect("resolves"), path);
    }

    #[test]
    fn start_run_prints_a_real_run_through_a_linked_scratch() {
        for kind in KINDS {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
            let real = world.scratch().join("real");
            fs::create_dir_all(&real).expect("real");
            let link = world.scratch().join("link");
            symlink(&real, &link).expect("link");
            let printed = lines(start_run(&StartRunArgs {
                scratch: link.join("scratch"),
                epic: n.epic.to_owned(),
                session: 1,
                protocol: 1,
                transcript: None,
                session_id: None,
                loop_dir: None,
                limit: None,
            }));
            let run = printed
                .iter()
                .find_map(|line| line.strip_prefix("run "))
                .expect("run line");
            let run = Path::new(run);
            assert!(run.starts_with(&real), "{kind:?}: {}", run.display());
            assert_real(run);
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

    #[test]
    fn loop_start_prints_a_real_loop_through_a_linked_scratch() {
        for kind in KINDS {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
            let root = world.scratch().join("plugin");
            let references = root.join("skills/implement-epic/references/v2");
            fs::create_dir_all(&references).expect("references");
            fs::write(references.join("session.md"), "Session {{session}}.\n").expect("brief");
            let transcript = world.claude_session("0b6fd1c2-aaaa");
            let real = world.scratch().join("real");
            fs::create_dir_all(&real).expect("real");
            let link = world.scratch().join("link");
            symlink(&real, &link).expect("link");
            // The scratch below the link does not exist yet.
            let scratch = link.join("scratch");
            let pid = std::process::id().to_string();
            let lookup = |name: &str| match name {
                "LARCH_IMPLEMENT_EPIC_PROTOCOL" => Some("2".to_owned()),
                "LARCH_IMPLEMENT_EPIC_LOOP_PID" => Some(pid.clone()),
                _ => None,
            };
            let printed = start_loop(
                &LoopPlace {
                    scratch: &scratch,
                    epic: n.epic,
                    root: &root,
                    workdir: &scratch,
                    limit: None,
                },
                None,
                &|| Ok(transcript.clone()),
                &lookup,
                &Pace::fake(0),
                &NoStops,
                &|| Ok(panel(&[])),
            )
            .expect("loop-start");
            let dir = printed
                .iter()
                .find_map(|line| line.strip_prefix("loop\t"))
                .expect("loop line");
            let dir = Path::new(dir);
            assert!(dir.starts_with(&real), "{kind:?}: {}", dir.display());
            assert_real(dir);
        }
    }

    #[test]
    fn a_linked_run_and_step_resolve_and_the_brief_fills_real_paths() {
        for kind in KINDS {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            let step = Step::new("s1", StepKind::Issue, Some(&format!("{}#5", n.app)));
            world
                .run
                .save_table(&StateTable::new(vec![step]))
                .expect("table");
            // An earlier run's step directory, linked into this run.
            let earlier = world.scratch().join("earlier/steps/s1");
            fs::create_dir_all(&earlier).expect("earlier");
            symlink(&earlier, world.run.dir.join("steps/s1")).expect("step link");
            let run_link = world.scratch().join("run-link");
            symlink(&world.run.dir, &run_link).expect("run link");

            let run = Run::open(&run_link).expect("open");
            assert_eq!(run.dir, world.run.dir);
            assert_eq!(run.step_dir("s1").expect("step"), earlier);

            world.run.write("protocol", "2\n").expect("protocol");
            let template = world.scratch().join("owner.md");
            fs::write(&template, "run={{run}}\nstep_dir={{step_dir}}\n").expect("template");
            let printed = lines(steps::brief_at(
                &BriefArgs {
                    run: run_link,
                    step: "s1".to_owned(),
                    work: None,
                    role: "owner".to_owned(),
                    template,
                    why: None,
                    number: None,
                    context_file: None,
                    findings_file: None,
                    values: Vec::new(),
                    size: None,
                    reviewer: None,
                },
                Some("/tmp/x/larch/58.1.0"),
            ));
            let brief = printed
                .iter()
                .find_map(|line| line.strip_prefix("brief "))
                .expect("brief line");
            assert_real(Path::new(brief));
            let filled = fs::read_to_string(brief).expect("brief");
            for line in filled.lines() {
                let path = line
                    .strip_prefix("run=")
                    .or_else(|| line.strip_prefix("step_dir="))
                    .expect("run= or step_dir= line");
                assert_real(Path::new(path));
            }
            assert!(filled.contains(&format!("step_dir={}", earlier.display())));
        }
    }
}
