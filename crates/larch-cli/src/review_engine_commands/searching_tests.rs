#[cfg(test)]
mod review_engine_searching_tests {
    use super::super::{
        driving::{Brought, Out},
        keeping::Keeper,
        keeping_tests::review_engine_keeping_tests::ledger,
        searching::{Asked, Searched, lines, rule_files, search, together},
    };
    use crate::implement_epic_commands::review_cli::ReviewClone;
    use larch_core::implement_epic::cost::prices::Billing;
    use larch_core::review_engine::{
        call::{CallId, Duty},
        conversation::{ATTEMPTS, Launch, Launched, Ran, RunsOn, Spent},
        evidence::{AnswerFile, Findings, unit_name},
        panel::{Level, Panel, Reviewer},
        searching::{A_CLONE, Material, collect},
        subject::{Assignment, Commit, Party, Place, Revision, Unit},
    };
    use larch_test_support::{FakeProcessRunner, RunFolder, git};
    use std::{
        collections::BTreeSet,
        fmt::Write as _,
        fs,
        path::Path,
        sync::{Condvar, Mutex},
        time::Duration,
    };

    const SUBJECT: &str = "a/app#1";

    fn child() -> Unit {
        Unit::Child {
            step: "s1".to_owned(),
        }
    }

    fn party(id: &str) -> Party {
        Party::new(id).expect("party")
    }

    fn revisions() -> Vec<Revision> {
        let commit = |digit: &str| Commit::new(&digit.repeat(40)).expect("commit");
        vec![Revision {
            of: "a/app#2".to_owned(),
            base: commit("a"),
            head: commit("b"),
        }]
    }

    fn brought(ran: Ran, answer: &str) -> Brought {
        Brought {
            ran,
            answer: answer.to_owned(),
            session: Some("s".to_owned()),
            spent: Spent {
                whole: true,
                ..Spent::default()
            },
        }
    }

    /// A finding at each of `lines` of one file, or a clean answer.
    fn finds(lines: &[usize]) -> Brought {
        let mut body = String::new();
        for (number, line) in (1u32..).zip(lines) {
            let _ = write!(
                body,
                "### {number}. it is lost\nat: src/a.rs:{line}\nSituation: a stop\nExpected: it is there\nActual: it is gone\nAssumption: none\nRepair: write it first\n"
            );
        }
        if lines.is_empty() {
            body.push_str("result: none\n");
        }
        let answer = format!(
            "<<<IMPLEMENT-EPIC-ANSWER\nheads: {}\n{body}read: src/a.rs\nfindings: {}\nIMPLEMENT-EPIC-ANSWER>>>",
            "b".repeat(40),
            lines.len()
        );
        brought(Ran::Answered, &answer)
    }

    fn fails() -> Brought {
        let why = "rate".to_owned();
        brought(Ran::Failed { why }, "")
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "it stands in for a probe that can fail"
    )]
    fn runs_on(one: &Reviewer) -> Result<RunsOn, Out> {
        Ok(RunsOn {
            setup: one.setup.clone(),
            account: "own".to_owned(),
            billing: Billing::Metered,
        })
    }

    type Says<'a> = dyn Fn(&CallId, &str) -> Brought + Sync + 'a;

    /// Have the finders of `unit` search in `round`.
    fn searched(root: &Path, unit: &Unit, round: u8, says: &Says<'_>) -> Searched {
        counted(root, (unit, round), &[], says).expect("searched")
    }

    /// The same, with the launches `lost` counted.
    fn counted(
        root: &Path,
        (unit, round): (&Unit, u8),
        lost: &[Launched],
        says: &Says<'_>,
    ) -> Result<Searched, String> {
        let panel = Panel::shipped().expect("panel");
        let level = if matches!(unit, Unit::Child { .. }) {
            Level::Child
        } else {
            Level::Epic
        };
        let whole = Assignment::new("whole").expect("assignment");
        let finders: Vec<(Party, Assignment)> = (panel.finders(level))
            .map(|one| (party(one.role.id), whole.clone()))
            .collect();
        let asked = Asked {
            demands: None,
            attempts: [ATTEMPTS; 2],
            begin: None,
            keeper: &Keeper {
                root,
                subject: SUBJECT,
                unit,
            },
            place: &Place {
                subject: SUBJECT.to_owned(),
                unit: unit.clone(),
                round,
            },
            finders: &finders,
            part: 1,
            division: None,
            material: &Material {
                scope: "`issue.md` is the issue.",
                files: &[("issue.md".to_owned(), "It must keep it.".to_owned())],
                rules: &[("AGENTS.md".to_owned(), "Lose nothing.".to_owned())],
                rule_lists: "",
                revisions: &revisions(),
                holds: A_CLONE,
                owes: &[],
            },
            panel: &panel,
            runs_on: &runs_on,
            takes_part: &[],
            holds: &|_| Ok(true),
            ledger: ledger(),
            lost,
        };
        let launch = |call: &CallId, _: &Launch, stage: &Path| {
            assert!(stage.join("issue.md").is_file() && stage.join("rules/AGENTS.md").is_file());
            let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
            Ok(says(call, &brief))
        };
        let ends = search(&asked, &launch);
        agree(root, (unit, round), &lines(&finders, &ends));
        together(ends)
    }

    /// Whether the lines say what the files of the round say.
    fn agree(root: &Path, (unit, round): (&Unit, u8), lines: &[String]) {
        let keeper = Keeper {
            root,
            subject: SUBJECT,
            unit,
        };
        for line in lines {
            let mut words = line.split(' ').skip(1);
            let (finder, end) = (words.next().expect("finder"), words.next().expect("end"));
            let by = line
                .split_once(" by ")
                .map_or(finder, |(_, by)| by.split_once(':').expect("why").0);
            let kept: Option<Findings> = (keeper.kept(&AnswerFile {
                reviewer: party(by),
                stands_for: (by != finder).then(|| party(finder)),
                assignment: Assignment::new("whole").expect("assignment"),
                duty: Duty::Search,
                part: 1,
                round,
            }))
            .expect("kept");
            let said = match end {
                "answered" => Some(words.next().and_then(|it| it.parse().ok()).expect("count")),
                "empty" => Some(0),
                "failed" => None,
                other => panic!("{other}: {line}"),
            };
            assert_eq!(kept.map(|it| it.findings.len()), said, "{line}");
        }
    }

    fn answers(searched: Searched) -> (Vec<Findings>, usize) {
        match searched {
            Searched::Done { answers, gaps, .. } => (answers, gaps.len()),
            other => panic!("{other:?}"),
        }
    }

    /// Acceptance 4 and 8, at both levels: every finder searches at the same
    /// time, and what two of them say alike is one claim.
    #[test]
    fn a_rounds_finders_search_at_once() {
        for (unit, finders) in [(child(), 2), (Unit::Epic { cycle: 1 }, 6)] {
            let folder = RunFolder::new();
            let root = folder.path();
            let (begun, more) = (Mutex::new(0), Condvar::new());
            let found = searched(root, &unit, 1, &|call, _| {
                *begun.lock().expect("begun") += 1;
                more.notify_all();
                let limit = Duration::from_secs(30);
                let all = more
                    .wait_timeout_while(begun.lock().expect("begun"), limit, |it| *it < finders);
                assert!(all.is_ok_and(|(all, _)| *all == finders), "not at once");
                match call.reviewer.as_str() {
                    "child-generic" | "epic-generic" => finds(&[1, 2]),
                    "child-proposer" | "epic-data" => finds(&[1]),
                    _ => finds(&[]),
                }
            });
            let (found, gaps) = answers(found);
            assert_eq!((found.len(), gaps), (finders, 0));
            let place = found[0].call.place.clone();
            let inventory =
                collect((&place, &revisions()), &found, Vec::new(), &[]).expect("claims");
            assert_eq!(inventory.claims.len(), 2);
            assert_eq!(inventory.claims[0].from.len(), 2);
        }
    }

    /// Acceptance 2: a malformed answer and a failure of another kind use up
    /// the same two attempts. A proposer that is out leaves a gap, and the first
    /// reviewer's stand-in makes its search.
    #[test]
    fn a_finder_has_two_attempts_whatever_fails() {
        let folder = RunFolder::new();
        let calls = Mutex::new(Vec::new());
        let found = searched(folder.path(), &child(), 1, &|call, brief| {
            let mut calls = calls.lock().expect("calls");
            calls.push(call.reviewer.clone());
            let own = calls.iter().filter(|it| **it == call.reviewer).count();
            drop(calls);
            if call.stands_for.is_some() {
                assert!(
                    brief.contains("Judge against:"),
                    "the covered role's search"
                );
                finds(&[])
            } else if own == 1 {
                brought(Ran::Answered, "I found nothing.")
            } else {
                assert!(brief.contains("no markers"), "it is told why");
                fails()
            }
        });
        let (found, gaps) = answers(found);
        assert_eq!((found.len(), gaps), (1, 1));
        assert_eq!(found[0].call.reviewer, party("child-generic-alternate"));
        assert_eq!(calls.lock().expect("calls").len(), 5);

        // Read again from the reply, it still names the model that wrote it.
        assert_eq!(found[0].setup.model, "gpt-6.3-astra-medium");
        let file = AnswerFile::of(&found[0].call).to_string();
        fs::remove_file(folder.path().join(unit_name(&child())).join(file)).expect("removed");
        let again = searched(folder.path(), &child(), 1, &|_, _| panic!("a call"));
        assert_eq!(answers(again).0, found);
    }

    /// A launch of the stand-in that left no reply is counted too, and then the
    /// round has no search of that role.
    #[test]
    fn a_lost_launch_of_a_stand_in_is_counted() {
        let folder = RunFolder::new();
        let root = folder.path();
        let unit = child();
        let round = (&unit, 1);
        let says = |call: &CallId, _: &str| {
            assert!(call.stands_for.is_none(), "killed");
            if call.reviewer == party("child-generic") {
                fails()
            } else {
                finds(&[])
            }
        };
        assert!(counted(root, round, &[], &says).is_err(), "killed");
        let nobody = |_: &CallId, _: &str| -> Brought { panic!("a call") };
        let Ok(Searched::Uncertain(open)) = counted(root, round, &[], &nobody) else {
            panic!("nobody knows how it ended");
        };
        assert!(open[0].call.stands_for.is_some());
        let ended = counted(root, round, &open, &nobody);
        assert!(!matches!(ended, Ok(Searched::Uncertain(_))), "{ended:?}");
    }

    /// A second round's findings go on in number, and an answered search isn't
    /// made again.
    #[test]
    fn numbers_go_on_over_the_rounds() {
        let folder = RunFolder::new();
        let root = folder.path();
        let first = searched(root, &child(), 1, &|_, _| finds(&[1, 2]));
        let again = searched(root, &child(), 1, &|_, _| panic!("a call"));
        assert_eq!(first, again);
        let (second, _) = answers(searched(root, &child(), 2, &|_, _| finds(&[3])));
        assert_eq!(second[0].findings[0].number, 3);
    }

    fn write_all(dir: &Path, files: &[(&str, &str)]) {
        for (name, text) in files {
            let path = dir.join(name);
            fs::create_dir_all(path.parent().expect("directory")).expect("directory");
            fs::write(path, text).expect("written");
        }
    }

    fn committed(dir: &Path) -> Commit {
        git(dir, &["commit", "-q", "-m", "x"]);
        Commit::new(&git(dir, &["rev-parse", "HEAD"])).expect("commit")
    }

    /// Acceptance 5: the rule files are the base's, those of the changed
    /// directories and the imported ones included.
    #[test]
    fn the_rule_files_are_those_of_the_base() {
        let folder = RunFolder::new();
        let dir = folder.path();
        git(dir, &["init", "-q", "-b", "main"]);
        let commit = |files: &[(&str, &str)]| {
            write_all(dir, files);
            git(dir, &["add", "-A"]);
            committed(dir)
        };
        let ruleless = commit(&[("src/a.rs", "1")]);
        let base = commit(&[
            (
                "CLAUDE.md",
                "@AGENTS.md\n@docs/style.md\n@../out.md\n@gone.md\n",
            ),
            ("AGENTS.md", "old"),
            ("docs/style.md", "@../CLAUDE.md"),
            ("api/v1/AGENTS.md", "api"),
            ("web/AGENTS.md", "web"),
        ]);
        // Rules shared by a symlink, one that leads out, and imports that are none.
        let link = |to: &str, name: &str| {
            std::os::unix::fs::symlink(to, dir.join(name)).expect("link");
        };
        fs::remove_file(dir.join("AGENTS.md")).expect("replaced");
        link("docs/team.md", "AGENTS.md");
        link("../out.md", "CONTRIBUTING.md");
        // One through a linked directory, and two that lead to each other.
        link("docs", "shared");
        link("shared/deep.md", "ARCHITECTURAL_INVARIANTS.md");
        link("api/CLAUDE.md", "ARCHITECTURAL_GUIDELINES.md");
        link("../ARCHITECTURAL_GUIDELINES.md", "api/CLAUDE.md");
        // `..` goes on from where a link led, and a submodule's files aren't here.
        link("docs/sub/deeper", "far");
        link("../far/../near.md", "api/CONTRIBUTING.md");
        link("vendored", "inside");
        link("nothing", "dangling");
        commit(&[
            (
                "docs/team.md",
                "@style.md\n@../docs\n@../inside/x.md\n@../dangling\n@../dangling/x.md\n",
            ),
            ("docs/sub/near.md", "near"),
            ("docs/sub/deeper/x.md", "x"),
            ("docs/deep.md", "deep"),
            ("CLAUDE.md", "```\n@web/AGENTS.md\n```\n"),
        ]);
        let module = format!("160000 {} 0\tvendored", "1".repeat(40));
        larch_test_support::index_info(dir, &[module.as_bytes()]);
        let linked = committed(dir);
        fs::remove_file(dir.join("AGENTS.md")).expect("replaced");
        let head = commit(&[("AGENTS.md", "new")]);
        let runner = FakeProcessRunner::default();
        let clone = ReviewClone::new(dir, &runner);
        let changed = BTreeSet::from(["api/v1/x/y.rs".to_owned()]);
        let rules = |base: &Commit| {
            let revision = Revision {
                of: "a/app#2".to_owned(),
                base: base.clone(),
                head: head.clone(),
            };
            rule_files(&clone, &revision, &changed).expect("rules")
        };
        let shared = rules(&linked);
        let names: Vec<&str> = shared.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "CLAUDE.md",
                "api/v1/AGENTS.md",
                "docs/deep.md",
                "docs/style.md",
                "docs/sub/near.md",
                "docs/team.md",
                "symlinks-that-lead-nowhere.md"
            ]
        );
        assert!(shared[5].1.starts_with("@style.md"));
        for lost in [
            "ARCHITECTURAL_GUIDELINES.md",
            "CONTRIBUTING.md",
            "api/CLAUDE.md",
            "docs/../inside/x.md",
            "docs/../dangling",
            "docs/../dangling/x.md",
        ] {
            assert!(shared[6].1.contains(&format!("- `{lost}`\n")), "{lost}");
        }
        let found = rules(&base);
        let names: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "AGENTS.md",
                "CLAUDE.md",
                "api/v1/AGENTS.md",
                "docs/style.md"
            ]
        );
        assert_eq!(found[0].1, "old");
        assert_eq!(rules(&ruleless), []);
    }
}
