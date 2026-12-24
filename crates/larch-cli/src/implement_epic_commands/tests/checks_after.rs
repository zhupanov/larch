//! After agreement (#9190): `checks after`, `checks exhausted` and `checks
//! red` on a step directory, with `round-count` reading the result; protocol
//! 1 refuses them.
#[cfg(test)]
mod checks_after_tests {
    use super::super::{World, lines, names};
    use crate::implement_epic_commands::{
        RoundFetchArgs, Verb,
        checks::{self, ChecksArgs},
        round_files::round_count,
    };
    use clap::Parser;
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::{fs, path::PathBuf};

    const H: &str = "heads: bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[derive(Parser)]
    struct ChecksCli {
        #[command(flatten)]
        args: ChecksArgs,
    }

    fn run(argv: &[&str]) -> Verb {
        let cli = ChecksCli::try_parse_from(std::iter::once("checks").chain(argv.iter().copied()))
            .expect("parses");
        checks::checks(&cli.args)
    }

    /// A world of `protocol` with step `s1` on one PR.
    fn world(protocol: &str) -> World {
        let n = names(ForgeKind::GitHub);
        let world = World::new(ForgeKind::GitHub, n.epic);
        if !protocol.is_empty() {
            world.run.write("protocol", protocol).expect("protocol");
        }
        world.forge.add_project(n.lib);
        let pr = format!("{}{}7", n.lib, n.change);
        world.forge.add_change(&pr, "one", "abcdef1");
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{}#2", n.lib)));
        step.state = StepState::Review;
        step.mr = vec![pr];
        step.head = vec!["abcdef1".to_owned()];
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        world
    }

    fn dir(world: &World) -> PathBuf {
        world.run.step_dir("s1").expect("step")
    }

    fn write(world: &World, files: &[(&str, &str)]) {
        for (name, text) in files {
            fs::write(dir(world).join(name), text).expect(name);
        }
    }

    fn count(world: &World) -> String {
        lines(round_count(&RoundFetchArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: Vec::new(),
        }))
        .pop()
        .expect("count")
    }

    /// Acceptance 1, 4 and 5 through the verbs: a capped step's conflict
    /// round marked, run again with the same output, a substitute's check
    /// merged with `after: 4`, and no review round counted at any point.
    #[test]
    fn a_capped_steps_conflict_check_is_marked_merged_and_not_counted() {
        let world = world("2\n");
        write(
            &world,
            &[
                ("findings-1-codex.md", "heads: a\n## 1. blocking: x\n"),
                ("findings-1-cursor.md", "heads: a\nresult: none\n"),
                (
                    "findings-2.md",
                    "heads: a\nsettled: none\nlater: none\n## 1. blocking: x (open after round 1)\nraised by: codex\n",
                ),
                ("findings-3.md", "heads: a\nsettled: 1\nlater: none\n"),
                (
                    "findings-4.md",
                    "## 5. blocking: a conflict with main at landing: src/lib.rs\nFix: merge main in.\n",
                ),
                ("answers-4.md", "## 5. fixed in abcdef1\n"),
            ],
        );
        assert_eq!(count(&world), "reviews 3 of 3: 1,2,3");
        let at = dir(&world).display().to_string();
        let after = [
            "after", "--dir", &at, "--round", "4", "--into", "5", "codex", "cursor",
        ];
        assert_eq!(lines(run(&after)), ["codex 5"]);
        assert_eq!(
            fs::read_to_string(dir(&world).join("after-5.md")).expect("mark"),
            "after: 4\n"
        );
        assert_eq!(lines(run(&after)), ["codex 5"], "the same, run again");
        write(
            &world,
            &[(
                "findings-5-codex.md",
                &format!("{H}\nchecked by: cursor\nsettled: 5\nlater: none\n"),
            )],
        );
        assert_eq!(
            count(&world),
            "reviews 3 of 3: 1,2,3",
            "a stop before the merge"
        );
        assert_eq!(
            run(&["exhausted", "--dir", &at, "--round", "4", "--into", "5"]),
            Err("the check ran: findings-5-codex.md is there, so merge it".to_owned())
        );
        assert_eq!(
            lines(run(&[
                "merge", "--dir", &at, "--round", "4", "--into", "5", "codex",
            ])),
            ["wrote findings-5.md", "blocking: 0   not blocking: 0"]
        );
        assert_eq!(
            fs::read_to_string(dir(&world).join("findings-5.md")).expect("merged"),
            format!("{H}\nafter: 4\nsettled: 5\nlater: none\n")
        );
        assert_eq!(count(&world), "reviews 3 of 3: 1,2,3");
    }

    /// Acceptance 6 through the verb: the record's path, written once.
    #[test]
    fn exhausted_writes_its_record_once() {
        let world = world("2\n");
        write(
            &world,
            &[
                (
                    "findings-4.md",
                    "## 1. blocking: the job ci/test failed\nu\n",
                ),
                ("after-5.md", "after: 4\n"),
            ],
        );
        let at = dir(&world).display().to_string();
        let path = dir(&world).join("exhausted-5.md").display().to_string();
        let exhausted = ["exhausted", "--dir", &at, "--round", "4", "--into", "5"];
        assert_eq!(lines(run(&exhausted)), [path.as_str()]);
        assert_eq!(fs::read_to_string(&path).expect("record"), "exhausted: 4\n");
        assert_eq!(lines(run(&exhausted)), [path.as_str()]);
        fs::write(&path, "exhausted: 3\n").expect("other");
        assert_eq!(
            run(&exhausted),
            Err("exhausted-5.md is there with other text".to_owned())
        );
    }

    const MIXED: &str = "red failed https://ci.example/run/7 412\nfailed 101 ci/test failure https://ci.example/job/101\nfailed 102 ci/preview runner_system_failure https://ci.example/job/102\n";

    /// Acceptance 8 and 9 through the verb: a red round written and kept;
    /// an all-infrastructure red escalates and writes nothing.
    #[test]
    fn a_red_round_is_written_or_escalated() {
        let world = world("2\n");
        let at = dir(&world).display().to_string();
        let ci = dir(&world).join("ci.txt");
        fs::write(&ci, MIXED).expect("ci");
        let ci_at = ci.display().to_string();
        let red = ["red", "--dir", &at, "--round", "2", "--ci", &ci_at];
        assert_eq!(
            lines(run(&red)),
            ["wrote findings-2.md", "blocking: 2   not blocking: 0"]
        );
        assert_eq!(
            fs::read_to_string(dir(&world).join("findings-2.md")).expect("findings"),
            "## 1. blocking: the job ci/test failed\nhttps://ci.example/job/101\n## 2. blocking: the job ci/preview failed\nhttps://ci.example/job/102\n"
        );
        assert_eq!(
            lines(run(&red)),
            ["kept findings-2.md", "blocking: 2   not blocking: 0"]
        );
        fs::write(
            &ci,
            "red failed https://ci.example/run/8 30\nfailed 103 ci/test runner_system_failure https://ci.example/job/103\ninfra https://ci.example/run/8\n",
        )
        .expect("ci");
        assert_eq!(
            lines(run(&["red", "--dir", &at, "--round", "3", "--ci", &ci_at])),
            ["infra https://ci.example/run/8"]
        );
        assert!(!dir(&world).join("findings-3.md").exists());
    }

    /// Protocol 1 refuses every verb that writes a round file.
    #[test]
    fn protocol_one_refuses_them() {
        let world = world("");
        let at = dir(&world).display().to_string();
        write(
            &world,
            &[(
                "findings-1.md",
                "## 1. blocking: the job ci/test failed\nu\n",
            )],
        );
        assert_eq!(
            run(&[
                "after", "--dir", &at, "--round", "1", "--into", "2", "codex"
            ]),
            Err("checks after is protocol 2's; this run is protocol 1".to_owned())
        );
        assert_eq!(
            run(&["exhausted", "--dir", &at, "--round", "1", "--into", "2"]),
            Err("checks exhausted is protocol 2's; this run is protocol 1".to_owned())
        );
        assert_eq!(
            run(&["red", "--dir", &at, "--round", "2", "--ci", &at]),
            Err("checks red is protocol 2's; this run is protocol 1".to_owned())
        );
        assert!(!dir(&world).join("after-2.md").exists());
    }
}
