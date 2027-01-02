//! The wide first round of a child's review (#10762): a large change in parts, the
//! issues beside its own, and what its author lists.
#[cfg(test)]
mod divided_child_tests {
    use super::super::{
        child_panel::child_panel_tests::{Child, TEXT, commit, has, write},
        child_review::child_review_tests::{FINDING, ITEM, REPAIR, agreed, repaired, request},
        names,
        whole_run::panel::LATE,
    };
    use crate::implement_epic_commands::{cleaning::clones_dir, review_first::child_inputs::given};
    use larch_core::implement_epic::{
        forge::{Comment, ForgeKind},
        table::{Step, StepKind},
    };
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::{Arc, Mutex},
    };

    /// A change of `files`, each with so many new lines, the first call of its review, and
    /// its head.
    fn of(files: &[(&str, usize)]) -> (Child, Vec<String>, String) {
        let child = Child::new();
        for (name, lines) in files {
            write(&child.own, name, &"1\n".repeat(*lines));
        }
        commit(&child.own, "More of it");
        let first = child.first();
        assert!(has(&first, "STARTED first-1-1"), "{:?}", first.lines);
        let head = child.head();
        (child, first.lines, head)
    }

    /// The parts of a change in two files, whose names are in the order of the parts.
    const LARGE: [(&str, usize); 2] = [("src/one.rs", 800), ("src/two.rs", 800)];

    /// Have every search of `child` find nothing but those that `fails` names by program
    /// and brief, which give no answer. The briefs that were read.
    fn answers(
        child: &Child,
        head: &str,
        fails: impl Fn(&str, &str) -> bool + Send + 'static,
    ) -> Arc<Mutex<Vec<(String, String)>>> {
        let briefs = Arc::new(Mutex::new(Vec::new()));
        let (read, head) = (briefs.clone(), head.to_owned());
        child.machine.panel.answer_by(move |program, stage| {
            let brief = fs::read_to_string(stage.join("brief.md")).expect("a brief");
            let (fails, own) = (fails(program, &brief), own_file(&brief));
            let called = (program.to_owned(), brief);
            read.lock().expect("the briefs").push(called);
            Some(if fails {
                "I can't.".to_owned()
            } else {
                format!("<<<IMPLEMENT-EPIC-ANSWER\nheads: {head}\nresult: none\nread: {own}\nfindings: 0\nIMPLEMENT-EPIC-ANSWER>>>")
            })
        });
        briefs
    }

    /// Which files a large change has is for who can read all that was reviewed.
    #[test]
    fn a_pr_names_no_file_of_a_withheld_review() {
        for public in [true, false] {
            let child = Child::new();
            let n = names(child.kind);
            for (name, lines) in LARGE {
                write(&child.own, name, &"1\n".repeat(lines));
            }
            commit(&child.own, "More of it");
            let forge = child.looped.world.forge.clone();
            forge.add_project(n.lib);
            let issue = format!("{}#9", n.lib);
            forge.add_issue(&issue, "Limits", "Its limits.");
            let mut state = forge.state();
            let settings = state.settings.get_mut(n.lib).expect("project");
            (settings.public_files, settings.public_items) = (public, public);
            drop(state);
            let mut table = child.run.table().expect("table");
            table.steps[0].issue = Some(issue);
            child.run.save_table(&table).expect("table");
            let (child, pr) = child.opened(TEXT);
            assert_eq!(child.fixed().division.parts.len(), 2);
            answers(&child, &child.head(), |_, _| false);
            child.job();
            let state = forge.state();
            let comments = &state.changes[&pr].comments;
            let told = comments.iter().any(|it| it.body.contains("src/two.rs"));
            drop(state);
            assert_eq!(told, public);
        }
    }

    fn is_part(brief: &str, file: &str) -> bool {
        brief.contains("## Your part") && brief.contains(&format!("\n- `{file}`"))
    }

    /// The file of `brief`'s part, or the first one.
    fn own_file(brief: &str) -> &'static str {
        LARGE[usize::from(is_part(brief, LARGE[1].0))].0
    }

    /// A part counts as searched only by an answer that names a file of it. One that names
    /// another part's is asked for again, and told why.
    #[test]
    fn a_part_isnt_searched_by_who_read_another() {
        let is_told = |brief: &str| {
            let whys = [
                "names no file of your part",
                "for `src/two.rs` of your part",
            ];
            whys.iter().any(|why| brief.contains(why))
        };
        for corrects in [true, false] {
            let (child, _, head) = of(&LARGE);
            let briefs = Arc::new(Mutex::new(Vec::new()));
            let read = briefs.clone();
            child.machine.panel.answer_by(move |_, stage| {
                let brief = fs::read_to_string(stage.join("brief.md")).expect("a brief");
                let is_told = is_told(&brief);
                let own = if is_told && corrects { LARGE[1].0 } else { LARGE[0].0 };
                // That it couldn't be opened is no search of it either.
                let more = if is_told { "" } else { ", src/two.rs could not be opened" };
                read.lock().expect("the briefs").push(brief);
                Some(format!("<<<IMPLEMENT-EPIC-ANSWER\nheads: {head}\nresult: none\nread: AGENTS.md, {own}{more}\nfindings: 0\nIMPLEMENT-EPIC-ANSWER>>>"))
            });
            let job = child.job();
            let end = if corrects { "empty" } else { "failed " };
            let line = format!("reviewer child-generic part-2-of-2 {end}");
            assert!(has(&job, &line), "{:?}", job.lines);
            // With both parts searched the one for what they missed follows.
            let missed = has(&job, "reviewer child-generic missed empty");
            assert_eq!(missed, corrects, "{:?}", job.lines);
            let briefs = briefs.lock().expect("the briefs").clone();
            let told = briefs.iter().filter(|it| is_told(it));
            // Without a right answer it is asked again, and so is its stand-in.
            assert_eq!(told.count() == 1, corrects);
        }
    }

    /// Each part has one search of the reviewer that checks later, and the other reviewer
    /// reads the whole.
    #[test]
    fn a_large_change_is_searched_in_parts_at_once() {
        let (child, first, head) = of(&LARGE);
        let warned = first.iter().any(|line| line.starts_with("large 160"));
        assert!(warned, "{first:?}");
        assert_eq!(child.fixed().division.parts.len(), 2);
        let briefs = answers(&child, &head, |_, _| false);
        let job = child.job();
        assert_eq!(
            (job.code, job.lines),
            (
                0,
                [
                    "reviewer child-generic part-1-of-2 empty",
                    "reviewer child-generic part-2-of-2 empty",
                    "reviewer child-proposer empty",
                    "reviewer child-generic missed empty",
                ]
                .map(str::to_owned)
                .to_vec()
            )
        );
        let briefs = briefs.lock().expect("the briefs").clone();
        let has = |program: &str, files: [bool; 2]| {
            briefs
                .iter()
                .filter(|(who, brief)| {
                    who == program && LARGE.map(|(file, _)| is_part(brief, file)) == files
                })
                .count()
        };
        assert_eq!(briefs.len(), 4);
        // The last one follows, and has the whole.
        assert!(briefs[3].1.contains("`known.md`"));
        assert!(!briefs[..3].iter().any(|it| it.1.contains("known.md")));
        assert_eq!(has("codex", [false, false]), 1);
        assert_eq!(has("codex", [true, false]), 1);
        assert_eq!(has("codex", [false, true]), 1);
        assert_eq!(has("sonnet", [false, false]), 1);
        let clones = clones_dir(&child.step_dir()).expect("the clones");
        for reads in [
            "child-generic-part-1-of-2",
            "child-generic-part-2-of-2",
            "child-proposer",
            "child-generic-missed",
        ] {
            assert!(clones.join(format!("review-{reads}")).is_dir(), "{reads}");
        }
    }

    /// The search after the others gets what they found. Without its answer there is no
    /// review, as without a part's. Asked again, it gets the list that it had.
    #[test]
    fn what_the_parts_missed_is_searched_for_with_their_findings() {
        for had in [None, Some("# The list that it was asked with first\n")] {
            let (child, _, head) = of(&LARGE);
            let kept = child.step_dir().join("review-1/known.md");
            if let Some(had) = had {
                let dir = kept.parent().expect("a folder");
                fs::create_dir_all(dir).expect("the review's folder");
                fs::write(&kept, had).expect("the list");
            }
            let known = Arc::new(Mutex::new(Vec::new()));
            let read = known.clone();
            child.machine.panel.answer_by(move |program, stage| {
                let of_all = fs::read_to_string(stage.join("known.md")).ok();
                let is_last = of_all.is_some();
                read.lock().expect("the lists").extend(of_all);
                Some(if is_last {
                    "I can't.".to_owned()
                } else if program == "sonnet" {
                    format!("<<<IMPLEMENT-EPIC-ANSWER\nheads: {head}\n{FINDING}\nIMPLEMENT-EPIC-ANSWER>>>")
                } else {
                    let brief = fs::read_to_string(stage.join("brief.md")).expect("a brief");
                    let own = own_file(&brief);
                    format!("<<<IMPLEMENT-EPIC-ANSWER\nheads: {head}\nresult: none\nread: {own}\nfindings: 0\nIMPLEMENT-EPIC-ANSWER>>>")
                })
            });
            let job = child.job();
            let missed = "reviewer child-generic missed failed ";
            assert!(has(&job, missed), "{:?}", job.lines);
            assert!(!child.step_dir().join("review-1/claims.json").exists());
            let lists = known.lock().expect("the lists").clone();
            // Two attempts of the reviewer and two of its stand-in, each asked twice.
            assert_eq!(lists.len(), 8);
            let first = had.unwrap_or("The login is dropped");
            assert!(lists.iter().all(|it| it.contains(first)), "{lists:?}");
            assert_eq!(fs::read_to_string(&kept).expect("the list"), lists[0]);
        }
    }

    /// The voices and the check read the whole. A large repair is searched in parts too.
    #[test]
    fn a_divided_review_goes_on_with_the_whole() {
        let child = Child::new();
        for (name, lines) in LARGE {
            write(&child.own, name, &"1\n".repeat(lines));
        }
        commit(&child.own, "More of it");
        let (child, pr) = child.opened(TEXT);
        let head = child.head();
        // Whichever part gets it, it has read both files.
        let both = FINDING.replace("read: ", "read: src/one.rs, src/two.rs, ");
        child.says("codex", &format!("heads: {head}\n{both}"));
        child.finds_nothing("sonnet", &head);
        let none = "result: none\nread: src/one.rs, src/two.rs\nfindings: 0";
        for _ in 0..2 {
            child.says("codex", &format!("heads: {head}\n{none}"));
        }
        child.both_say(REPAIR);
        assert_eq!(child.fixed().division.parts.len(), 2);
        assert_eq!(child.job().code, 0);
        let repair = request(&child.first());
        let asked = fs::read_to_string(repair.evidence).expect("the request");
        assert!(asked.contains(ITEM), "{asked}");

        for (name, lines) in LARGE {
            write(&child.own, name, &"2\n".repeat(lines / 2));
        }
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        let taken = child.answers(&repair.id, &repaired(ITEM, &head));
        taken.expect("taken");
        for _ in 0..2 {
            child.says(LATE, &format!("heads: {head}\n{none}"));
        }
        child.checked(&head, ITEM);
        agreed(&child.first(), 2);
        let late = child.machine.panel.late_reads();
        let briefs = late.iter().map(|read| {
            let stage = Path::new(read.rsplit(' ').next().expect("a stage"));
            fs::read_to_string(stage.join("brief.md")).expect("the brief")
        });
        let briefs: Vec<String> = briefs.collect();
        for (file, _) in LARGE {
            let of = briefs.iter().filter(|it| is_part(it, file));
            assert_eq!((of.count(), briefs.len()), (1, 2), "{file}");
        }
    }

    /// A smaller change has one search of each reviewer, and no warning.
    #[test]
    fn a_smaller_change_is_searched_whole() {
        let (child, first, head) = of(&[("src/one.rs", 700), ("src/two.rs", 700)]);
        assert!(!first.iter().any(|line| line.starts_with("large ")));
        assert_eq!(child.fixed().division.parts.len(), 0);
        let briefs = answers(&child, &head, |_, _| false);
        assert_eq!(child.job().code, 0);
        let briefs = briefs.lock().expect("the briefs").clone();
        assert_eq!(briefs.len(), 2);
        assert!(
            !briefs
                .iter()
                .any(|(_, brief)| brief.contains("## Your part"))
        );
    }

    /// Without one part, by its reviewer or the stand-in, there is no review. The other
    /// answers are kept, and only that part is asked for again.
    #[test]
    fn a_part_that_nobody_searches_is_no_review() {
        let (child, _, head) = of(&LARGE);
        // The brief of a second attempt says why the first one's answer wasn't taken.
        let of_two =
            |brief: &str| is_part(brief, "src/two.rs") || brief.contains("It could not be taken");
        let briefs = answers(&child, &head, move |_, brief| of_two(brief));
        let job = child.job();
        assert!(
            has(&job, "reviewer child-generic part-1-of-2 empty"),
            "{:?}",
            job.lines
        );
        assert!(
            has(&job, "reviewer child-generic part-2-of-2 failed "),
            "{:?}",
            job.lines
        );
        assert!(!child.step_dir().join("review-1/claims.json").exists());
        // Two attempts of the reviewer, and two of its stand-in.
        let briefs = briefs.lock().expect("the briefs").clone();
        let searched = |file| briefs.iter().filter(|it| is_part(&it.1, file)).count();
        assert_eq!((searched("src/one.rs"), searched("src/two.rs")), (1, 4));
        let others = briefs.iter().filter(|it| !of_two(&it.1)).count();
        assert_eq!(others, 2);
    }

    /// The issues of the steps that feed the change or use it, at most three, and only what
    /// every reader of its project can read.
    #[test]
    fn neighbours_come_from_the_plan_and_the_notes() {
        let github = ForgeKind::GitHub;
        for (kind, feeds, uses, notes, expected) in [
            (github, vec![], vec![], false, vec![]),
            (github, vec!["6"], vec!["7"], false, vec!["6", "7"]),
            (ForgeKind::GitLab, vec!["6"], vec![], false, vec!["6"]),
            (github, vec!["6"], vec![], true, vec!["6", "9"]),
            (
                github,
                vec!["6", "7"],
                vec!["8", "10"],
                true,
                vec!["6", "7", "8"],
            ),
        ] {
            let n = names(kind);
            let child = Child::on(kind);
            let forge = &child.looped.world.forge;
            let mut table = child.run.table().expect("table");
            let hidden = format!("{}-hidden#3", n.app);
            forge.add_project(&format!("{}-hidden", n.app));
            let mut state = forge.state();
            let closed = state.settings.get_mut(&format!("{}-hidden", n.app));
            closed.expect("the project").public_files = false;
            drop(state);
            forge.add_issue(&hidden, "Hidden", "Nobody reads it.");
            let mut add = |name: &str, issue: &str, waits: bool| {
                let mut step = Step::new(name, StepKind::Issue, Some(issue));
                if waits {
                    step.blocked_by.push("s1:agreed".to_owned());
                }
                table.steps.push(step);
            };
            for number in ["6", "7", "8", "9", "10"] {
                let issue = format!("{}#{number}", n.app);
                forge.add_issue(&issue, &format!("Issue {number}"), "Its work.");
                let note = Comment {
                    id: number.to_owned(),
                    author: "somebody".to_owned(),
                    author_id: String::new(),
                    trusted: false,
                    body: "A note.".to_owned(),
                    created_at: String::new(),
                    system: false,
                    internal: number == "8",
                };
                let mut state = forge.state();
                let noted = state.issues.get_mut(&issue).expect("the issue");
                noted.comments.push(note);
                drop(state);
                add(&format!("s{number}"), &issue, uses.contains(&number));
                // Another step of the same issue is no other neighbour.
                add(&format!("t{number}"), &issue, uses.contains(&number));
            }
            add("s3", &hidden, false);
            let own = table.steps.iter_mut().find(|it| it.name == "s1");
            own.expect("the step").blocked_by = (std::iter::once("s3".to_owned()))
                .chain(feeds.iter().map(|it| format!("s{it}:agreed")))
                .collect();
            if notes {
                let pr = format!("{}{}19", n.app, n.change);
                forge.add_change(&pr, "nine", &"9".repeat(40));
                let text =
                    "## Changed interfaces\n\n- `login`: new; producers [src/auth.rs](auth).\n";
                let mut state = forge.state();
                text.clone_into(&mut state.changes.get_mut(&pr).expect("pr").description);
                drop(state);
                let nine = table.steps.iter_mut().find(|it| it.name == "s9");
                // Its first one can't be read, which stops nothing.
                nine.expect("the step").mr = vec![format!("{}{}18", n.app, n.change), pr];
            }
            child.run.save_table(&table).expect("table");
            child.first();
            let expected: Vec<String> = expected
                .iter()
                .map(|number| format!("{}#{number}", n.app))
                .collect();
            let all = [&[format!("{}#5", n.app)], &expected[..]].concat();
            assert_eq!(given(&child.step_dir()), Ok(Some(all)));
            let inputs = child.step_dir().join("review-1/inputs");
            let list = fs::read_to_string(inputs.join("issues")).expect("the list");
            assert!(!list.contains("none"), "{list}");
            for at in 1..=4 {
                let text = fs::read_to_string(inputs.join(format!("neighbour-{at}.md")));
                let number = expected.get(at - 1).and_then(|it| it.rsplit('#').next());
                assert_eq!(
                    text.ok()
                        .map(|it| (it.contains("Its work."), it.contains("A note."))),
                    // One for members alone isn't shown.
                    number.map(|it| (true, it != "8"))
                );
            }
        }
    }

    fn described(child: &Child, list: &str) -> PathBuf {
        let file = child.own.with_file_name("pr.md");
        fs::write(&file, format!("{TEXT}\n## Lasting changes\n\n{list}")).expect("text");
        file
    }

    /// A test that the author names for a failure between two lasting changes is looked
    /// for at the reviewed commit, and nothing is fixed without it.
    #[test]
    fn a_named_test_has_to_be_there() {
        let child = Child::new();
        write(&child.own, "src/cut.rs", "fn cut_in_between() {}\n");
        commit(&child.own, "Test it");
        let inputs = |child: &Child| Path::exists(&child.step_dir().join("review-1/inputs.json"));
        for (file, name) in [
            ("src/cut.rs", "another"),
            ("src/none.rs", "cut_in_between"),
            ("src", "cut_in_between"),
            ("src/cut.rs", "in_between"),
        ] {
            described(
                &child,
                &format!("- test `{file}`: `{name}`: the push fails\n"),
            );
            let refused = child.first_by(&child.args(), &[]);
            assert!(
                refused.is_err_and(|why| why.contains(&format!("`{name}` in `{file}`"))),
                "{file}"
            );
            assert!(!inputs(&child));
        }
        described(
            &child,
            "- test `src/cut.rs`: `tests::cut_in_between`: the push fails\n- record `login.json`: written by `login`\n",
        );
        let first = child.first();
        assert!(
            has(
                &first,
                "lasting changes: 1 tests named, which are there, and 1 records. Nobody checked whether the list is complete"
            ),
            "{:?}",
            first.lines
        );
        assert!(inputs(&child));
    }
}
