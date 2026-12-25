//! `check-worker --kind compiled` (#9187): a round's compiled list checked
//! against the tally, its counts printed and its records written into the
//! step's log once; refused under protocol 1 as an unknown kind.
#[cfg(test)]
mod compiled_tests {
    use super::super::World;
    use crate::implement_epic_commands::{CheckWorkerArgs, steps};
    use clap::{CommandFactory as _, Parser};
    use larch_core::implement_epic::forge::ForgeKind;
    use std::{fs, path::Path};

    fn compiled(dir: &Path, round: u32) -> Result<Vec<String>, String> {
        steps::check_worker(&CheckWorkerArgs {
            prs: None,
            file: None,
            kind: "compiled".to_owned(),
            counts: None,
            dir: Some(dir.to_path_buf()),
            round: Some(round),
            run: None,
            step: None,
            fixed: None,
            disputed: None,
            later: None,
            findings: None,
            decisions: None,
            blocking: None,
            not_blocking: None,
            only: None,
        })
        .map(|outcome| outcome.lines)
    }

    /// `check-worker`'s arguments as clap parses them.
    #[derive(Parser)]
    struct CheckWorkerCli {
        #[command(flatten)]
        args: CheckWorkerArgs,
    }

    fn parses(argv: &[&str]) -> bool {
        CheckWorkerCli::command()
            .try_get_matches_from(std::iter::once("check-worker").chain(argv.iter().copied()))
            .is_ok()
    }

    #[test]
    fn dir_and_round_take_no_argument_of_the_other_forms() {
        let compiled = ["--kind", "compiled", "--dir", "d", "--round", "1"];
        assert!(parses(&compiled));
        for extra in [
            &["--run", "r", "--step", "s2"][..],
            &["--fixed", "3"],
            &["--disputed", "0"],
            &["--later", "0"],
            &["--findings", "f"],
            &["--findings", "f", "--decisions", "d"],
            &["--file", "f"],
            &["--counts", "1,0"],
        ] {
            let argv: Vec<&str> = compiled.iter().chain(extra).copied().collect();
            assert!(!parses(&argv), "{argv:?} parsed");
        }
    }

    #[test]
    fn file_is_required_without_dir_as_in_version_58() {
        assert!(!parses(&["--kind", "findings", "--counts", "1,0"]));
        assert!(parses(&[
            "--kind", "findings", "--file", "f", "--counts", "1,0"
        ]));
    }

    fn write(dir: &Path, name: &str, text: &str) {
        fs::write(dir.join(name), text).expect("write");
    }

    /// A protocol-2 run whose step `s1` has round 1 triaged, voted and
    /// compiled: item 1 accepted, item 2 dropped, item 3 fixed with the
    /// owner's `amend new`.
    fn world(protocol: &str) -> World {
        let world = World::new(ForgeKind::GitHub, "a/app#1");
        if !protocol.is_empty() {
            world.run.write("protocol", protocol).expect("protocol");
        }
        let dir = world.run.step_dir("s1").expect("step");
        write(
            &dir,
            "triage-1.md",
            "heads: abc\nreviewers: codex cursor\n## 1. accepted: one\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): guard it\n## 2. contested: two\nraised: cursor-1\nseverity: not blocking\nfix 2a (cursor-1): rename it\nwhy: the name is fine\n## 3. contested: three\nraised: codex-2, cursor-2\nseverity: blocking\nfix 3a (codex-2, cursor-2): retry\nwhy: it is not blocking\n",
        );
        write(
            &dir,
            "findings-1-codex.md",
            "## 1. blocking: x\n## 2. blocking: z\n",
        );
        write(
            &dir,
            "findings-1-cursor.md",
            "## 1. not blocking: y\n## 2. blocking: z\n",
        );
        for (party, three) in [
            (
                "owner",
                "## 3. amend new: read twice\nseverity: not blocking\nfix: read it twice\n",
            ),
            (
                "codex",
                "## 3. amend 3.1.owner: yes\nseverity: not blocking\n",
            ),
            ("cursor", "## 3. keep: fine\nseverity: not blocking\n"),
        ] {
            write(
                &dir,
                &format!("vote-1-1-{party}.md"),
                &format!("## 2. drop: fine\nseverity: not blocking\n{three}"),
            );
        }
        write(
            &dir,
            "findings-1.md",
            "heads: abc\n## 1. blocking: one\nsrc/a.rs:1\nwhy\nFix 1a: guard it\nsettled: accepted\n## 3. not blocking: three\nsrc/b.rs:2\nwhy\nFix 3.1.owner: read it twice\nsettled: agreed in round 1\n",
        );
        world
    }

    const RECORD: &str = "findings 1: 1 codex fix blocking accepted; 2 cursor drop - agreed-1; 3 codex,cursor fix not-blocking agreed-1";

    fn notes(dir: &Path) -> Vec<String> {
        fs::read_to_string(dir.join("log.md"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| Some(line.split_once(" note: ")?.1.to_owned()))
            .collect()
    }

    #[test]
    fn a_matching_list_prints_its_counts_and_records_the_round_once() {
        let world = world("2\n");
        let dir = world.run.dir.join("steps").join("s1");
        assert_eq!(
            compiled(&dir, 1).expect("passes"),
            ["findings-1.md: 1 blocking, 1 not blocking"]
        );
        assert_eq!(notes(&dir), [RECORD]);
        compiled(&dir, 1).expect("passes again");
        assert_eq!(notes(&dir), [RECORD], "nothing new on a second run");
    }

    #[test]
    fn a_list_off_the_tally_is_refused_with_every_fault_and_records_nothing() {
        let world = world("2\n");
        let dir = world.run.dir.join("steps").join("s1");
        let list = fs::read_to_string(dir.join("findings-1.md")).expect("list");
        write(
            &dir,
            "findings-1.md",
            &list
                .replace("read it twice", "retry")
                .replace("settled: accepted\n", ""),
        );
        let refusal = compiled(&dir, 1).expect_err("refused");
        assert!(
            refusal.starts_with("finding 1 has no `settled:` line")
                && refusal.contains("; finding 3's Fix 3.1.owner text differs"),
            "{refusal}"
        );
        assert_eq!(notes(&dir), Vec::<String>::new());
        fs::remove_file(dir.join("findings-1.md")).expect("remove");
        assert!(
            compiled(&dir, 1)
                .expect_err("missing")
                .contains("no findings-1.md")
        );
    }

    #[test]
    fn protocol_one_refuses_compiled_as_an_unknown_kind_and_checks_counts_as_before() {
        let world = world("");
        let dir = world.run.dir.join("steps").join("s1");
        assert_eq!(
            compiled(&dir, 1),
            Err(
                "findings takes 2 counts; answers, compiled and checked take their own flags"
                    .to_owned()
            )
        );
        assert_eq!(notes(&dir), Vec::<String>::new());
        // A protocol-1 findings file also shows its review (#9302).
        write(
            &dir,
            "findings-1-codex.md",
            "heads: abc1234\nread: src/a.rs\n## 1. blocking: x\n## 2. blocking: z\n",
        );
        let counts = |kind: &str, counts: &str| {
            steps::check_worker(&CheckWorkerArgs {
                prs: None,
                file: Some(dir.join("findings-1-codex.md")),
                kind: kind.to_owned(),
                counts: Some(counts.to_owned()),
                dir: None,
                round: None,
                run: None,
                step: None,
                fixed: None,
                disputed: None,
                later: None,
                findings: None,
                decisions: None,
                blocking: None,
                not_blocking: None,
                only: None,
            })
            .map(|outcome| outcome.lines)
        };
        assert_eq!(counts("findings", "2,0"), Ok(vec!["ok".to_owned()]));
        assert_eq!(
            counts("compiled", "2,0"),
            Err(
                "findings takes 2 counts; answers, compiled and checked take their own flags"
                    .to_owned()
            )
        );
        let elsewhere = tempfile::tempdir().expect("dir");
        assert!(
            compiled(elsewhere.path(), 1)
                .expect_err("no run")
                .contains("is no step directory of a run")
        );
    }
}
