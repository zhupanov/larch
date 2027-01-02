//! Findings of an epic's final review that become children (#9566), on both fake
//! forges.
#[cfg(test)]
mod repair_children_tests {
    use super::super::{
        block_on,
        grand_findings::grand_findings_tests::{Epic, finding},
        names,
        phases::phases_tests::in_review,
    };
    use crate::implement_epic_commands::{
        BriefArgs, Run, StepOnlyArgs,
        advancing::note_words,
        checkpoint::{composed, state_to_write},
        epic_snapshot::folder,
        progress::begin,
        repair_children::{Next, Reviewed, answered, is_kept_private, next},
        room,
        splitting::split_start,
        steps::brief_at,
    };
    use larch_core::implement_epic::{
        forge::{AccessTier, Account, FailureKind, ForgeKind, RunForge},
        grand_review::{Finding, Findings},
        landed::Landed,
        panel_answer::{CLOSE, OPEN},
        repair_children::{Searched, entries, repaired_by, traced},
        resolution::Resolution,
        scheduler::{unfreed_blockers, unmet},
        table::{MovedRow, StateTable, Step, StepState, epic_mark},
        withheld_words::{WHAT, WHAT_PRIVATE},
    };
    use larch_core::review_engine::{localizing::Audience, subject::Severity};
    use larch_test_support::{CallHook, LostWrite};
    use std::{
        collections::BTreeMap, fs, os::unix::fs::PermissionsExt as _, path::PathBuf, sync::Arc,
        time::Duration,
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    type Done = Result<(Next, Vec<String>), String>;

    /// `count` findings of `round`, those in `critical` critical.
    fn some(round: u8, count: u32, critical: &[u32]) -> Vec<Finding> {
        let one = |number: u32| {
            let defect = format!("C1-R{round}-B{number:03}");
            let mut one = finding(number, &defect, &format!("round {round} saw {number}."));
            if critical.contains(&number) {
                one.severity = Severity::Critical;
                if let Some(told) = &mut one.told {
                    told.due.severity = Severity::Critical;
                }
            }
            one
        };
        (1..=count).map(one).collect()
    }

    /// A group of an answer; `more` are its other lines.
    fn group(heading: &str, round: u8, finds: &[u32], more: &[&str]) -> String {
        let mut text =
            format!("## {heading}\ntitle: repair the pages\nwhy: one cause\nlines: 90\n");
        for number in finds {
            text = format!("{text}finds: C1-R{round}-F{number}\n");
        }
        for line in more {
            text = format!("{text}{line}\n");
        }
        text
    }

    /// The epic with the findings of its rounds, the last of them the current one.
    struct Rounds {
        epic: Epic,
        all: Vec<Findings>,
        /// The PRs in the code that the rounds read.
        searched: Searched,
    }

    impl Rounds {
        fn new(kind: ForgeKind, app: Vec<Finding>, lib: Vec<Finding>) -> Self {
            let (epic, n) = (Epic::new(kind), names(kind));
            (epic.world.forge).add_issue(&epic.world.run.epic(), "the epic", "");
            begin(&epic.world.run, "r1", None).expect("progress");
            let landed = Landed::default().render();
            fs::write(epic.world.run.path("landed"), landed).expect("landed");
            let all = vec![epic.findings(1, n.app, app), epic.findings(1, n.lib, lib)];
            Self {
                epic,
                all,
                searched: Searched::default(),
            }
        }

        /// The next round found `app` in the first project alone.
        fn again(&mut self, round: u8, app: Vec<Finding>) {
            let n = self.epic.names();
            self.all.push(self.epic.findings(round, n.app, app));
        }

        fn with<T>(&self, then: impl FnOnce(&Reviewed<'_>) -> T) -> T {
            let n = self.epic.names();
            let place = self.all.last().expect("round").place.clone();
            then(&Reviewed {
                place: &place,
                all: &self.all,
                audience: Audience {
                    projects: &[n.app.to_owned(), n.lib.to_owned()],
                    closed: &[],
                },
                searched: &self.searched,
            })
        }

        fn next(&self) -> Done {
            let world = &self.epic.world;
            self.with(|it| block_on(next(&*world.forge, &world.run, it)))
        }

        fn answer(&self, groups: &[String]) -> Done {
            self.say(groups)?;
            self.next()
        }

        /// The driver's turn alone, which files nothing.
        fn say(&self, groups: &[String]) -> Result<(), String> {
            let Next::Group(file) = self.next()?.0 else {
                return Err("nothing to group".to_owned());
            };
            let request = fs::read_to_string(file).expect("request");
            let first = request.lines().next().expect("binding");
            let answer = format!("{OPEN}\n{first}\n{}\n{CLOSE}", groups.concat());
            let world = &self.epic.world;
            self.with(|it| block_on(answered(&*world.forge, &world.run, it, &answer)))
        }

        /// What was kept before the issue of finding `number` was made.
        fn pending(&self, number: u32) -> PathBuf {
            let end = format!(" C1-R1-F{number}");
            let all = folder(&self.epic.world.run).join("repairs/C1-R1");
            let mut all = fs::read_dir(all).expect("folder").map(|it| {
                let file = it.expect("file").path();
                let text = fs::read_to_string(&file).expect("text");
                (file, text)
            });
            let is_own = |(file, text): &(PathBuf, String)| {
                file.to_string_lossy().contains("/pending-") && text.ends_with(&end)
            };
            all.find(is_own).expect("kept").0
        }

        /// The next session begins with the state `table`: the last one recorded no
        /// more.
        fn lose(&self, table: &StateTable) {
            self.epic.world.run.save_table(table).expect("table");
            self.epic.world.run.save_found(&[]).expect("found");
        }

        /// Issue 11 of the first project, by one of its members.
        fn of_a_member(&self) -> String {
            self.of_a_member_in(self.epic.names().app)
        }

        fn of_a_member_in(&self, project: &str) -> String {
            let there = format!("{project}#11");
            let forge = &self.epic.world.forge;
            forge.add_issue(&there, "pages", "text");
            forge.state().issues.get_mut(&there).expect("issue").author = Some(Account {
                id: "8".to_owned(),
                login: "member".to_owned(),
            });
            (forge.state().tiers)
                .entry(project.to_owned())
                .or_default()
                .insert("member".to_owned(), AccessTier::Write);
            there
        }

        /// The session winds down while the forge does `operation` the next time.
        fn drain_at(&self, operation: &str) {
            let run = self.epic.world.run.dir.clone();
            let drain = move || fs::write(run.join("draining"), "5\n").expect("draining");
            let mut state = self.epic.world.forge.state();
            (state.before).insert(operation.to_owned(), CallHook(Box::new(drain)));
        }

        /// Another machine goes on: it has only what was posted.
        fn forget(&self) {
            fs::remove_dir_all(folder(&self.epic.world.run).join("repairs")).expect("forgotten");
        }

        fn table(&self) -> StateTable {
            self.epic.world.run.table().expect("table")
        }

        /// The step that repairs finding `number` of `round` in the first project.
        fn step(&self, round: u8, number: u32) -> Step {
            let name = format!("{} C1-R{round}-F{number}", self.epic.names().app);
            let name = name.parse().expect("reference");
            let table = self.table();
            let mut holding = table
                .steps
                .iter()
                .filter(|it| repaired_by(it).contains(&name));
            let step = holding.next().expect("a step").clone();
            assert_eq!(holding.count(), 0, "{name} is on one step");
            step
        }

        fn set(&self, step: &str, state: StepState) {
            let mut table = self.table();
            table.get_mut(step).expect("step").state = state;
            self.epic.world.run.save_table(&table).expect("table");
        }

        /// `step` has landed its PR 21, whose reference this is, and is done.
        fn lands(&self, step: &str) -> String {
            let mark = match self.epic.world.forge.kind() {
                ForgeKind::GitHub => '#',
                ForgeKind::GitLab => '!',
            };
            let pr = format!("{}{mark}21", self.epic.names().app);
            let mut table = self.table();
            let own = table.get_mut(step).expect("step");
            (own.state, own.mr) = (StepState::Done, vec![pr.clone()]);
            self.epic.world.run.save_table(&table).expect("table");
            pr
        }

        /// The bodies of the issues that were created.
        fn created(&self) -> Vec<String> {
            let state = self.epic.world.forge.state();
            let made = state.issues.iter().filter(|(name, _)| {
                name.rsplit_once('#')
                    .is_some_and(|(_, number)| number.len() > 2)
            });
            let bodies = made.map(|(_, issue)| issue.body.clone()).collect();
            drop(state);
            bodies
        }

        /// The epic's description as a checkpoint would write it now.
        fn composed(&self) -> String {
            let run = &self.epic.world.run;
            let state = state_to_write(run, "").expect("state");
            let known = BTreeMap::new();
            let forge = &*self.epic.world.forge;
            let written = block_on(composed(forge, run, state, "", (false, None), &known));
            written.expect("body").body
        }

        fn body(&self, step: &Step) -> String {
            let issue = step.issue.as_ref().expect("issue");
            self.epic.world.forge.state().issues[issue].body.clone()
        }
    }

    /// Acceptance 1, 3 and 7 of #9566.
    #[test]
    fn ready_repairs_start_together_and_a_blocked_one_waits() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 8, &[1]), some(1, 4, &[]));
            let n = names(kind);
            let (next, lines) = rounds
                .answer(&[
                    group(&format!("1 in {}", n.app), 1, &[1], &["changes: a.rs:1-9"]),
                    group(
                        &format!("2 in {}", n.app),
                        1,
                        &[2, 3, 4],
                        &["changes: a.rs:5"],
                    ),
                    group(
                        &format!("3 in {}", n.app),
                        1,
                        &[5, 6, 7, 8],
                        &["changes: b.rs", "needs: 1: the reader it adds"],
                    ),
                    group(
                        &format!("4 in {}", n.lib),
                        1,
                        &[1, 2, 3, 4],
                        &["changes: a.rs"],
                    ),
                ])
                .expect("filed");
            assert_eq!(next, Next::Filed);
            assert_eq!(
                lines.iter().filter(|it| it.starts_with("filed\t")).count(),
                4
            );
            let table = rounds.table();
            let (first, second, third) = (rounds.step(1, 1), rounds.step(1, 2), rounds.step(1, 5));
            assert_eq!(unfreed_blockers(&table, &first), [] as [&str; 0]);
            assert!(
                unfreed_blockers(&table, &second).is_empty(),
                "it only lands later"
            );
            assert_eq!(second.merge_after, [first.name.as_str()]);
            assert_eq!(unfreed_blockers(&table, &third), [first.name.as_str()]);
            let body = rounds.body(&third);
            assert!(body.contains("the reader it adds"), "{body}");
            assert!(
                body.contains(first.issue.as_ref().expect("issue")),
                "{body}"
            );
            for body in rounds.created() {
                let (own, other) = if body.contains("Findings to repair: 1\n") {
                    ("C1-R1-F1", n.lib)
                } else {
                    ("What was seen:", n.lib)
                };
                assert!(body.contains(own) && !body.contains(other), "{body}");
            }
            let rows = rounds.epic.world.run.found().expect("found");
            assert_eq!(rows.len(), 4);
            rounds.set(&first.name, StepState::Done);
            let table = rounds.table();
            assert_eq!(
                unfreed_blockers(&table, &rounds.step(1, 5)),
                [] as [&str; 0]
            );
            assert_eq!(unmet(&table, &rounds.step(1, 2)), None);
            let none = Resolution::new(n.epic);
            let traced = traced(&rounds.all, &table, &[], &none).expect("traced");
            assert_eq!(traced.len(), 12);
            let issue = first.issue.expect("issue");
            let merged = format!(
                ": {}, {issue}, {}; not checked",
                first.name,
                StepState::Done
            );
            assert!(traced[0].ends_with(&merged), "{traced:?}");
            assert_eq!(
                rounds.next(),
                Ok((Next::Filed, Vec::new())),
                "nothing is done twice"
            );
        }
    }

    /// Acceptance 4 and 8 of #9566: a stop, a lost reply and a list that is behind.
    #[test]
    fn a_stop_between_the_filings_doubles_nothing() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 4, &[]), Vec::new());
            let n = names(kind);
            let forge = &rounds.epic.world.forge;
            // Of the same title, and none of this epic's business.
            let other = format!("{}#7", n.app);
            forge.add_issue(&other, "repair the pages", "another matter");
            let own = |number: u32| {
                let file = format!("changes: f{number}.rs");
                group(&format!("{number} in {}", n.app), 1, &[number], &[&file])
            };
            forge
                .state()
                .pass_first
                .insert("create_issue".to_owned(), 1);
            forge
                .state()
                .fail_times
                .insert("create_issue".to_owned(), 1);
            let needs = ["changes: f4.rs", "needs: 2: its reader"];
            let last = group(&format!("4 in {}", n.app), 1, &[4], &needs);
            rounds
                .answer(&[own(1), own(2), own(3), last])
                .expect_err("a stop");
            // It holds the repair that waits for it, and no other.
            assert_eq!(rounds.created().len(), 2);
            rounds.step(1, 3);
            // Nobody knows whether the second arrived: it isn't made again yet.
            let (next, _) = rounds.next().expect("next");
            assert_eq!((next, rounds.created().len()), (Next::Wait, 2));
            let pending = rounds.pending(2);
            let old = std::time::SystemTime::now() - Duration::from_mins(11);
            (fs::File::options().write(true).open(&pending))
                .and_then(|file| file.set_modified(old))
                .expect("an older file");
            // Now it is made, but its reply is lost and the list is behind.
            forge.state().landed_refusals = 0;
            forge.script_refusal(
                "create_issue",
                FailureKind::Rejected,
                "as the real ones say",
            );
            rounds.next().expect_err("lost");
            let refused = rounds.with(|it| {
                let world = &rounds.epic.world;
                block_on(answered(&*world.forge, &world.run, it, "any"))
            });
            assert!(refused.expect_err("kept").contains("nobody knows yet"));
            let marker = format!(
                "<!-- implement-epic:repairs C1-R1-F2 in {} -->",
                rounds.epic.world.run.epic()
            );
            let (next, lines) = rounds.next().expect("next");
            assert_eq!(next, Next::Wait);
            assert!(lines.iter().any(|it| it.starts_with("wait\t")), "{lines:?}");
            let late = format!("{}#150", n.app);
            forge.add_issue(&late, "repair the pages", &format!("late\n\n{marker}\n"));
            let (next, lines) = rounds.next().expect("next");
            assert_eq!(next, Next::Filed, "{lines:?}");
            assert_eq!(rounds.created().len(), 4);
            assert_eq!(rounds.step(1, 2).issue, Some(late));
            assert_eq!(rounds.step(1, 4).blocked_by, [rounds.step(1, 2).name]);
            assert_eq!(forge.state().issues[&other].comments.len(), 0);
            assert_eq!(rounds.table().sharing(&other).len(), 0);
        }
    }

    /// A child that another machine filed and recorded nowhere is found again.
    #[test]
    fn another_machine_finds_what_was_filed_and_not_recorded() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 2, &[]), Vec::new());
            let n = names(kind);
            let forge = &rounds.epic.world.forge;
            let epic = rounds.epic.world.run.epic();
            let there = format!("{}#150", n.app);
            let marker = format!("<!-- implement-epic:repairs C1-R1-F1 in {epic} -->");
            forge.add_issue(&there, "filed", &marker);
            forge.add_issue(&format!("{}#151", n.app), "a copy", &marker);
            let by = Account {
                id: "9".to_owned(),
                login: "mallory".to_owned(),
            };
            let copy = format!("{}#149", n.app);
            forge.add_issue(&copy, "a copy", &marker);
            forge.state().issues.get_mut(&copy).expect("copy").author = Some(by);
            let (next, _) = rounds.next().expect("next");
            let Next::Group(request) = next else {
                panic!("one is left to group: {next:?}")
            };
            let request = fs::read_to_string(request).expect("request");
            assert!(request.contains("C1-R1-F2. ") && !request.contains("C1-R1-F1. "));
            assert_eq!(rounds.step(1, 1).issue, Some(there));
        }
    }

    /// The issue of a project that isn't the epic's names the epic by a digest, and is found
    /// again by that.
    #[test]
    fn a_child_elsewhere_is_found_again_by_its_mark() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, Vec::new(), some(1, 1, &[]));
            let (n, before) = (names(kind), rounds.table());
            let one = group(&format!("1 in {}", n.lib), 1, &[1], &["changes: a.rs:1-9"]);
            rounds.answer(&[one]).expect("filed");
            let created = rounds.created();
            assert_eq!(created.len(), 1);
            let mark = format!(" in {} -->", epic_mark(n.epic, n.lib));
            assert!(created[0].contains(&mark) && !created[0].contains(n.epic));
            rounds.lose(&before);
            rounds.forget();
            rounds.next().expect("found again");
            assert_eq!(rounds.created().len(), 1);
            let has = |it: &Step| !repaired_by(it).is_empty();
            assert_eq!(rounds.table().steps.iter().filter(|it| has(it)).count(), 1);
        }
    }

    /// A session that saw the filed issue alone gave it a plain step: what it repairs is
    /// told there, and nothing is filed again.
    #[test]
    fn a_plain_step_gets_the_findings_of_its_issue() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 1, &[]), Vec::new());
            let n = names(kind);
            let one = group(&format!("1 in {}", n.app), 1, &[1], &["changes: f1.rs"]);
            rounds.answer(&[one]).expect("filed");
            let filed = rounds.step(1, 1);
            let mut table = rounds.table();
            table.get_mut(&filed.name).expect("step").note = "pages".to_owned();
            rounds.epic.world.run.save_accepting(&table).expect("table");
            rounds.forget();
            let (next, lines) = rounds.next().expect("next");
            assert_eq!(next, Next::Filed, "{lines:?}");
            let step = rounds.step(1, 1);
            assert_eq!((&step.name, &step.issue), (&filed.name, &filed.issue));
            assert!(step.note.starts_with("pages"), "{}", step.note);
            assert_eq!(rounds.created().len(), 1);
        }
    }

    /// With the findings such a step gets what the repair waits for, and keeps what it has.
    #[test]
    fn a_plain_step_gets_what_its_repair_waits_for() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 3, &[]), Vec::new());
            let n = names(kind);
            let own = |number: u32, more: &[&str]| {
                group(&format!("{number} in {}", n.app), 1, &[number], more)
            };
            let all = [
                own(1, &["changes: a.rs"]),
                own(2, &["changes: a.rs"]),
                own(3, &["changes: a.rs", "needs: 1: the reader it adds"]),
            ];
            rounds.answer(&all).expect("filed");
            let filed = [1, 2, 3].map(|it| rounds.step(1, it));
            assert_eq!(filed[2].blocked_by, [filed[0].name.as_str()]);
            assert_eq!(filed[2].merge_after, [filed[1].name.as_str()]);
            let mut table = rounds.table();
            for (step, waits) in filed.iter().zip([&[][..], &[], &["s1"]]) {
                let step = table.get_mut(&step.name).expect("step");
                step.note = "pages".to_owned();
                step.blocked_by = waits.iter().map(|it| (*it).to_owned()).collect();
                step.merge_after.clear();
            }
            rounds.epic.world.run.save_accepting(&table).expect("table");
            rounds.forget();
            let (next, lines) = rounds.next().expect("next");
            assert_eq!(next, Next::Filed, "{lines:?}");
            let step = rounds.step(1, 3);
            assert_eq!(step.blocked_by, ["s1", filed[0].name.as_str()]);
            assert_eq!(step.merge_after, [filed[1].name.as_str()]);
            assert_eq!(rounds.step(1, 2).merge_after, [filed[0].name.as_str()]);
            assert_eq!(rounds.created().len(), 3);
        }
    }

    /// A line of another account gives a repair no finding.
    #[test]
    fn a_repair_gets_what_the_run_wrote() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 2, &[]), Vec::new());
            let n = names(kind);
            let forge = &rounds.epic.world.forge;
            let (there, epic) = (format!("{}#11", n.app), rounds.epic.world.run.epic());
            forge.add_issue(&there, "pages", "text");
            let own = |number: u32, more: &[&str]| {
                group(&format!("{number} in {}", n.app), 1, &[number], more)
            };
            let used = own(1, &["changes: f1.rs", "same as: #11: it asks for this"]);
            (rounds.answer(&[used, own(2, &["changes: f2.rs"])])).expect("filed");
            let other = rounds.step(1, 2);
            let mut table = rounds.table();
            table.steps.retain(|it| it.name != other.name);
            rounds.epic.world.run.save_table(&table).expect("table");
            rounds.forget();
            {
                let mut state = forge.state();
                let issues = &mut state.issues;
                issues.remove(&other.issue.expect("issue"));
                let issue = issues.get_mut(&there).expect("issue");
                issue.author = Some(Account {
                    id: "9".to_owned(),
                    login: "passer-by".to_owned(),
                });
                issue.body = format!("text\n\n<!-- implement-epic:repairs C1-R1-F2 in {epic} -->");
                drop(state);
            }
            let (next, lines) = rounds.next().expect("next");
            assert!(matches!(next, Next::Group(_)), "{next:?} {lines:?}");
            assert_eq!(repaired_by(&rounds.step(1, 1)).len(), 1);
        }
    }

    /// Acceptance 5 and 8 of #9566.
    #[test]
    fn only_an_open_issue_that_is_free_is_used() {
        for (kind, review) in KINDS.into_iter().flat_map(|it| [(it, 1), (it, 2)]) {
            let rounds = Rounds::new(kind, some(1, 5, &[]), Vec::new());
            let n = names(kind);
            in_review(&rounds.epic.world.run, review);
            let forge = &rounds.epic.world.forge;
            let at = |number: u32| format!("{}#{number}", n.app);
            for number in 11..=15 {
                forge.add_issue(&at(number), &format!("pages | {number}"), "text");
            }
            {
                let mut state = forge.state();
                let own = Some(rounds.epic.world.run.epic());
                state.issues.get_mut(&at(11)).expect("issue").parent = own;
                state.issues.get_mut(&at(12)).expect("issue").open = false;
                let parent = Some(format!("{}#99", n.lib));
                state.issues.get_mut(&at(13)).expect("issue").parent = parent;
                state.issues.get_mut(&at(14)).expect("issue").author = Some(Account {
                    id: "9".to_owned(),
                    login: "passer-by".to_owned(),
                });
            }
            let own = |number: u32| {
                let more = [
                    format!("changes: f{number}.rs"),
                    format!("same as: #{}: it asks for this", number + 10),
                ];
                let more: Vec<&str> = more.iter().map(String::as_str).collect();
                group(&format!("{number} in {}", n.app), 1, &[number], &more)
            };
            (rounds.answer(&[own(1), own(2), own(3), own(4), own(5)])).expect("filed");
            assert_eq!(rounds.step(1, 1).issue, Some(at(11)));
            assert_eq!(rounds.step(1, 5).issue, Some(at(15)));
            let comments = forge.state().issues[&at(11)].comments.clone();
            assert_eq!(comments.len(), 1);
            assert!(comments[0].body.contains("round 1 saw 1."));
            for (number, why) in [(2, "closed"), (3, "another epic"), (4, "can't write")] {
                let step = rounds.step(1, number);
                assert_ne!(step.issue, Some(at(number + 10)));
                let body = rounds.body(&step);
                let related = format!("{}, not used here: ", at(number + 10));
                assert!(body.contains(&related) && body.contains(why), "{body}");
                assert_eq!(forge.state().issues[&at(number + 10)].comments.len(), 0);
            }
            assert_eq!(rounds.next(), Ok((Next::Filed, Vec::new())));
        }
    }

    /// An issue that is for the project's members alone is not named in one that isn't.
    #[test]
    fn a_repair_names_no_issue_that_is_for_members() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 3, &[]), Vec::new());
            let n = names(kind);
            let forge = &rounds.epic.world.forge;
            let at = |number: u32| format!("{}#{number}", n.app);
            for number in [11, 12] {
                forge.add_issue(&at(number), "pages", "text");
                let mut state = forge.state();
                let issue = state.issues.get_mut(&at(number)).expect("issue");
                (issue.members_only, issue.open) = (true, number == 12);
                drop(state);
            }
            let own = |number: u32, more: &[&str]| {
                group(&format!("{number} in {}", n.app), 1, &[number], more)
            };
            let groups = [
                own(1, &["changes: a.rs", "same as: #11: it asks for this"]),
                own(2, &["changes: b.rs", "same as: #12: it asks for this"]),
                own(3, &["changes: c.rs", "needs: 2: the reader it adds"]),
            ];
            rounds.answer(&groups).expect("filed");
            assert_eq!(rounds.step(1, 2).issue, Some(at(12)));
            for number in [1, 3] {
                let body = rounds.body(&rounds.step(1, number));
                assert!(!body.contains("#11") && !body.contains("#12"), "{body}");
            }
            let waits = rounds.step(1, 3).blocked_by;
            assert_eq!(waits, [rounds.step(1, 2).name.as_str()]);
        }
    }

    /// Make `issue` one for members as the forge is next asked for an issue's parent.
    fn closes_late(rounds: &Rounds, issue: &str) {
        let (forge, issue) = (Arc::clone(&rounds.epic.world.forge), issue.to_owned());
        let closes = move || {
            let mut state = forge.state();
            state.issues.get_mut(&issue).expect("issue").members_only = true;
        };
        let mut state = rounds.epic.world.forge.state();
        (state.before).insert("parent_of".to_owned(), CallHook(Box::new(closes)));
    }

    /// Nor do the driver's own words name one, whichever group they are of.
    #[test]
    fn a_repair_has_no_words_that_name_an_issue_for_members() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 4, &[]), Vec::new());
            let n = names(kind);
            let there = format!("{}#11", n.app);
            let forge = &rounds.epic.world.forge;
            forge.add_issue(&there, "pages", "text");
            let mut state = forge.state();
            let issue = state.issues.get_mut(&there).expect("issue");
            (issue.members_only, issue.open) = (true, false);
            drop(state);
            let own = |number: u32, more: &[&str]| {
                group(&format!("{number} in {}", n.app), 1, &[number], more)
            };
            let needs = "needs: 2: the reader that #11 describes";
            let titled = own(4, &["changes: d.rs"]).replace("title: ", "title: as #11 says, ");
            assert!(titled.contains("#11"), "{titled}");
            let groups = [
                own(1, &["changes: a.rs", "same as: #11: the same", needs]),
                own(2, &["changes: b.rs"]),
                own(3, &["changes: c.rs", needs]),
                titled,
            ];
            rounds.answer(&groups).expect("filed");
            let blocker = rounds.step(1, 2).issue.expect("issue");
            for number in 1..=4 {
                let step = rounds.step(1, number);
                let body = rounds.body(&step);
                assert!(!body.contains("#11"), "{body}");
                assert_eq!(body.contains(&format!("{blocker}:\n")), number % 2 == 1);
                let issue = step.issue.expect("issue");
                let title = rounds.epic.world.forge.state().issues[&issue].title.clone();
                assert!(!title.contains("#11"), "{title}");
            }
        }
    }

    /// Nor is one named that was for everyone when the filing first looked at it.
    #[test]
    fn a_repair_names_no_issue_that_is_for_members_by_now() {
        for kind in KINDS {
            let mut rounds = Rounds::new(kind, some(1, 1, &[]), Vec::new());
            let n = names(kind);
            let heading = format!("1 in {}", n.app);
            rounds
                .answer(&[group(&heading, 1, &[1], &["changes: a.rs"])])
                .expect("filed");
            let old = rounds.step(1, 1);
            rounds.set(&old.name, StepState::Doing);
            rounds.again(2, some(2, 1, &[]));
            let issue = old.issue.expect("issue");
            closes_late(&rounds, &issue);
            let number = issue.rsplit('#').next().expect("number");
            let more = [
                "changes: c.rs".to_owned(),
                format!("same as: #{number}: the same"),
                format!("needs: {}: what #{number} adds", old.name),
            ];
            let more = more.each_ref().map(String::as_str);
            (rounds.answer(&[group(&heading, 2, &[1], &more)])).expect("filed");
            let state = rounds.epic.world.forge.state();
            assert!(!state.before.contains_key("parent_of"));
            drop(state);
            let new = rounds.step(2, 1);
            assert_ne!(new.name, old.name);
            assert_eq!(new.blocked_by, [old.name]);
            let body = rounds.body(&new);
            assert!(!body.contains(&format!("#{number}")), "{body}");
        }
    }

    /// A finding joins a planned step that has a size: its owner does it whole, and so does
    /// that of another step of the same issue.
    #[test]
    fn a_step_that_repairs_a_finding_is_not_split() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 1, &[]), Vec::new());
            let (n, run) = (names(kind), &rounds.epic.world.run);
            let mut table = rounds.table();
            let planned = table.get_mut("s1").expect("step");
            "size: 400 changed lines ; the pages".clone_into(&mut planned.note);
            let number = planned.issue.clone().expect("issue");
            let number = number.split_once('#').expect("number").1;
            let mut beside = planned.clone();
            (beside.name, beside.note) = ("s1b".to_owned(), "size: 300 changed lines".to_owned());
            table.steps.push(beside);
            run.save_table(&table).expect("table");
            let same = format!("same as: #{number}: it asks for this");
            let more = ["changes: a.rs", &same];
            let one = group(&format!("1 in {}", n.app), 1, &[1], &more);
            let (_, lines) = rounds.answer(&[one]).expect("joined");
            assert!(lines[0].starts_with("joined\ts1\t"), "{lines:?}");

            let mut table = rounds.table();
            let joined = table.get_mut("s1").expect("step");
            assert_eq!(
                joined.note,
                "size: 400 changed lines ; the pages ; repairs C1-R1-F1"
            );
            joined.state = StepState::Doing;
            table.get_mut("s1b").expect("step").state = StepState::Doing;
            run.save_table(&table).expect("table");
            let before = rounds.epic.world.forge.state().calls.len();
            for step in ["s1", "s1b"] {
                let dir = run.step_dir(step).expect("directory");
                let split = "## 1. One\nneeds: -\n- it parses\n\n## 2. Two\nneeds: 1\n- it files\n";
                fs::write(dir.join("split.md"), split).expect("split");
                let part = format!(
                    "Part 2 of #{number}, split at its start (over the plan's size: 900 lines against 400)\n\nIt files.\n"
                );
                fs::write(dir.join("part-2.md"), part).expect("part");
                let refused = split_start(&StepOnlyArgs {
                    run: run.dir.clone(),
                    step: step.to_owned(),
                });
                let refused = refused.expect("refused");
                assert_eq!(
                    refused.lines,
                    [format!(
                        "split refused step {step} repairs what the epic's review found: do it whole, in one PR"
                    )]
                );
                assert_eq!(refused.code, 1);
                let row = table.get(step).expect("step");
                let words = note_words(&dir, &table, row).expect("words");
                let template = rounds.epic.world.scratch().join("owner.md");
                fs::write(&template, "{{description}}: {{note_line}}\n").expect("template");
                let brief = BriefArgs {
                    run: run.dir.clone(),
                    step: step.to_owned(),
                    work: None,
                    role: "owner".to_owned(),
                    template,
                    why: Some("stuck split".to_owned()),
                    number: None,
                    context_file: None,
                    findings_file: None,
                    values: Vec::new(),
                    size: None,
                    reviewer: None,
                };
                let brief = brief_at(&brief, Some("/tmp/x/larch/58.1.0")).expect("brief");
                let path = brief.lines[0].strip_prefix("brief ").expect("path");
                let brief = fs::read_to_string(path).expect("brief");
                for told in [&words, &brief] {
                    assert!(!told.contains("size:"), "{told}");
                    assert!(step != "s1" || told.contains("the pages"), "{told}");
                }
            }
            assert_eq!(rounds.epic.world.forge.state().calls.len(), before);
            assert_eq!(rounds.table(), table);
        }
    }

    /// Acceptance 6 of #9566: the forge takes no more children, and every repair
    /// still has its step.
    #[test]
    fn a_full_epic_still_gets_every_repair() {
        for kind in KINDS {
            let mut rounds = Rounds::new(kind, some(1, 2, &[]), Vec::new());
            let n = names(kind);
            rounds.epic.world.forge.state().child_limit = Some(1);
            let own = |round: u8, number: u32, file: &str| {
                group(&format!("{number} in {}", n.app), round, &[number], &[file])
            };
            let all = [own(1, 1, "changes: a.rs"), own(1, 2, "changes: b.rs")];
            assert_eq!(rounds.answer(&all).expect("filed").0, Next::Filed);
            let rows = rounds.epic.world.run.found().expect("found");
            assert_eq!(rows.iter().filter(|it| it.child_limit).count(), 1);
            assert_eq!(rounds.step(1, 2).state, StepState::Todo);
            rounds.again(2, some(2, 2, &[]));
            let same = [own(2, 1, "changes: c.rs"), own(2, 2, "changes: c.rs")];
            let refused = rounds.answer(&same).expect_err("to be combined");
            assert!(refused.contains("make them one"), "{refused}");
            assert_eq!(rounds.created().len(), 2);
            let one = group(&format!("1 in {}", n.app), 2, &[1, 2], &["changes: c.rs"]);
            rounds.answer(&[one]).expect("filed");
            assert_eq!(rounds.step(2, 1).name, rounds.step(2, 2).name);
        }
    }

    /// Acceptance 9 of #9566.
    #[test]
    fn a_later_finding_joins_only_a_repair_that_waits() {
        for kind in KINDS {
            let mut rounds = Rounds::new(kind, some(1, 8, &[1]), Vec::new());
            let n = names(kind);
            let forge = &rounds.epic.world.forge;
            let heading = |number: u32| format!("{number} in {}", n.app);
            let first = [
                group(&heading(1), 1, &[1], &["changes: a.rs"]),
                group(&heading(2), 1, &[2, 3, 4, 5, 6, 7, 8], &["changes: b.rs"]),
            ];
            rounds.answer(&first).expect("filed");
            let (critical, wide) = (rounds.step(1, 1), rounds.step(1, 2));
            // It joins, over a stop between the issue's text and the step's note.
            let round = some(2, 3, &[]);
            let place = rounds.epic.findings(2, n.app, round);
            rounds.all.push(place);
            let joins = |step: &Step| format!("joins: {}", step.name);
            let second = [
                group(&heading(1), 2, &[1], &["changes: b.rs", &joins(&wide)]),
                group(&heading(2), 2, &[2], &["changes: b.rs", &joins(&critical)]),
                group(&heading(3), 2, &[3], &["changes: c.rs"]),
            ];
            forge.state().lost_writes.push_back(LostWrite::Applied);
            rounds.answer(&second).expect_err("a stop");
            assert!(rounds.body(&wide).contains("round 2 saw 1."));
            rounds.forget();
            let (next, _) = rounds.next().expect("next");
            assert!(
                matches!(next, Next::Group(_)),
                "the second waited for the first"
            );
            rounds.step(2, 3);
            assert_eq!(rounds.step(2, 1).name, wide.name);
            rounds.answer(&second[1..2]).expect("filed");
            assert_eq!(rounds.next().expect("next").0, Next::Filed);
            assert_eq!(rounds.step(2, 1).name, wide.name);
            let body = rounds.body(&wide);
            assert!(body.contains("Findings to repair: 8\n"), "{body}");
            assert_eq!(body.matches("round 2 saw 1.").count(), 1, "{body}");
            let own = rounds.step(2, 2);
            assert_ne!(own.name, critical.name, "a critical one stays alone");
            assert!(own.merge_after.contains(&critical.name));
            assert!(own.merge_after.contains(&wide.name), "both change b.rs");
            // A ninth finding, and one for a repair that has begun.
            rounds.set(&own.name, StepState::Doing);
            let (forge, all) = (&rounds.epic.world.forge, &mut rounds.all);
            all.push(rounds.epic.findings(3, n.app, some(3, 2, &[])));
            let before = forge.state().issues.len();
            let needs = format!("needs: {}: its reader", own.name);
            let third = [
                group(&heading(1), 3, &[1], &["changes: z.rs", &joins(&wide)]),
                group(
                    &heading(2),
                    3,
                    &[2],
                    &["changes: y.rs", &joins(&own), &needs],
                ),
            ];
            rounds.answer(&third).expect("filed");
            assert_eq!(rounds.epic.world.forge.state().issues.len(), before + 2);
            assert_eq!(rounds.step(3, 1).merge_after, [wide.name]);
            assert_eq!(rounds.step(3, 2).blocked_by, [own.name]);
            assert_eq!(rounds.step(3, 2).merge_after.len(), 0);
        }
    }

    /// The same defect of a later round is the same repair.
    #[test]
    fn a_defect_that_comes_back_is_told_to_its_repair() {
        for kind in KINDS {
            for state in [StepState::Todo, StepState::Doing, StepState::Done] {
                let mut rounds = Rounds::new(kind, some(1, 1, &[]), Vec::new());
                let n = names(kind);
                let one = group(&format!("1 in {}", n.app), 1, &[1], &["changes: a.rs"]);
                rounds.answer(&[one]).expect("filed");
                let step = rounds.step(1, 1);
                rounds.set(&step.name, state);
                if state == StepState::Done {
                    rounds.lands(&step.name);
                }
                let mut again = some(2, 1, &[]);
                again[0].first = Some(rounds.all[0].findings[0].defect.clone());
                rounds.again(2, again);
                if state == StepState::Doing {
                    // The comment lands, and its answer is lost.
                    let mut forge = rounds.epic.world.forge.state();
                    forge.lost_answers.insert("post_comment".to_owned());
                    drop(forge);
                    rounds.next().expect_err("no answer");
                }
                assert_eq!(rounds.next().expect("next").0, Next::Filed);
                assert_eq!(rounds.step(2, 1).name, step.name);
                let issue = step.issue.clone().expect("issue");
                let comments = rounds.epic.world.forge.state().issues[&issue]
                    .comments
                    .len();
                let told = rounds.body(&step).contains("round 2 saw 1.");
                assert_eq!(
                    (told, comments),
                    (state == StepState::Todo, usize::from(!told))
                );
                assert_eq!(rounds.next(), Ok((Next::Filed, Vec::new())));
                // The issue shows each of them, so the step is no private one.
                let table = rounds.table();
                let of = (&table, &rounds.step(2, 1));
                let epic = rounds.epic.world.run.epic();
                let forge: &dyn RunForge = &*rounds.epic.world.forge;
                let private = block_on(is_kept_private(forge, (&epic, None), of));
                assert_eq!(private, Ok(false), "{state:?}");
            }
        }
    }

    /// The code of the later round had the repair: the defect gets a new child, which says
    /// so, and the old step stays as it was (#10687). Of a private one only its owner
    /// reads that, and an issue for members is not named to others.
    #[test]
    fn a_defect_found_again_in_repaired_code_gets_a_new_child() {
        let each = |it| {
            let open = [(it, false, None), (it, true, None)];
            let closed = [false, true].map(|is_late| (it, false, Some(is_late)));
            open.into_iter().chain(closed)
        };
        for (kind, private, closes) in KINDS.into_iter().flat_map(each) {
            let mut rounds = Rounds::new(kind, some(1, 1, &[]), Vec::new());
            let n = names(kind);
            let one = |round| group(&format!("1 in {}", n.app), round, &[1], &["changes: a.rs"]);
            rounds.answer(&[one(1)]).expect("filed");
            let old = rounds.step(1, 1);
            let pr = rounds.lands(&old.name);
            let old = rounds.step(1, 1);
            rounds.searched = std::iter::once((1, pr.clone())).collect();
            let mut again = some(2, 1, &[]);
            again[0].first = Some(rounds.all[0].findings[0].defect.clone());
            again[0].private = private;
            rounds.again(2, again);
            let issue = old.issue.clone().expect("issue");
            let mut second = one(2);
            if closes == Some(true) {
                let number = issue.rsplit('#').next().expect("number");
                let more = ["changes: a.rs", &format!("same as: #{number}: the same")];
                second = group(&format!("1 in {}", n.app), 2, &[1], &more);
                closes_late(&rounds, &issue);
            } else if closes == Some(false) {
                let mut state = rounds.epic.world.forge.state();
                (state.issues.get_mut(&issue).expect("issue")).members_only = true;
            }
            let (next, lines) = rounds.answer(&[second]).expect("filed");
            assert_eq!(next, Next::Filed);
            let new = rounds.step(2, 1);
            assert_ne!(new.name, old.name, "{lines:?}");
            assert_eq!(rounds.step(1, 1), old);
            let body = rounds.body(&new);
            if closes.is_some() {
                let state = rounds.epic.world.forge.state();
                assert!(!state.before.contains_key("parent_of"));
                drop(state);
                assert!(!body.contains(&issue) && !body.contains(&pr), "{body}");
                assert!(body.contains("An earlier repair didn't hold, "), "{body}");
                continue;
            }
            let said = format!("An earlier repair didn't hold, {issue}, by {pr}.");
            assert_eq!(body.contains(&said), !private, "{body}");
            let dir = rounds.epic.world.run.step_dir(&new.name).expect("folder");
            let kept = fs::read_to_string(dir.join("private-C1-R2-F1.md"));
            assert_eq!(kept.is_ok_and(|it| it.contains(&said)), private);
            let state = rounds.epic.world.forge.state();
            assert_eq!(state.issues[&issue].comments.len(), 0);
            drop(state);
            assert_eq!(rounds.next(), Ok((Next::Filed, Vec::new())));
        }
    }

    /// Acceptance 10 of #9566, and a private finding's way to its owner.
    #[test]
    fn what_has_no_room_or_is_private_reaches_no_forge() {
        for kind in KINDS {
            let n = names(kind);
            let mut secret = some(1, 1, &[]);
            secret[0].private = true;
            let rounds = Rounds::new(kind, secret, Vec::new());
            let one = group(&format!("1 in {}", n.app), 1, &[1], &["changes: hole.rs"]);
            let (_, lines) = rounds.answer(&[one]).expect("filed");
            let bodies = rounds.created().concat();
            for word in ["round 1 saw", "hole.rs", "one cause", "repair the pages"] {
                assert!(!bodies.contains(word), "{bodies}");
            }
            let file = (lines.iter()).find_map(|it| it.strip_prefix("private\t"));
            let (_, file) = file.and_then(|it| it.split_once('\t')).expect("a file");
            fs::remove_file(file).expect("lost");
            rounds.next().expect("written again");
            let kept = fs::read_to_string(file).expect("kept");
            assert!(kept.contains("round 1 saw 1."), "{kept}");
            let mut elsewhere = rounds;
            fs::remove_file(file).expect("lost");
            elsewhere.forget();
            elsewhere.all[0].findings[0].told = None;
            let (_, lines) = elsewhere.next().expect("next");
            assert!(
                lines.iter().any(|it| it.starts_with("untold\t")),
                "{lines:?}"
            );

            let rounds = Rounds::new(kind, some(1, 1, &[]), Vec::new());
            let epic = rounds.epic.world.run.epic();
            let limit = 1_100_000;
            (rounds.epic.world.forge.state().issues.get_mut(&epic))
                .expect("epic")
                .body = "x".repeat(limit);
            let one = group(&format!("1 in {}", n.app), 1, &[1], &["changes: a.rs"]);
            let refused = rounds.answer(&[one]).expect_err("no room");
            assert!(refused.contains("nothing is filed"), "{refused}");
            assert_eq!(rounds.created().len(), 0);
            let groups = folder(&rounds.epic.world.run).join("repairs/C1-R1/groups.json");
            assert!(!groups.exists());

            // Nor is a repair told of what its step has no room for.
            let text = |body: &str| {
                let mut state = rounds.epic.world.forge.state();
                body.clone_into(&mut state.issues.get_mut(&epic).expect("epic").body);
            };
            text("");
            let one = group(&format!("1 in {}", n.app), 1, &[1], &["changes: a.rs"]);
            rounds.answer(&[one]).expect("filed");
            let step = rounds.step(1, 1);
            rounds.set(&step.name, StepState::Doing);
            text(&"x".repeat(limit));
            let mut rounds = rounds;
            let mut again = some(2, 1, &[]);
            again[0].first = Some(rounds.all[0].findings[0].defect.clone());
            rounds.again(2, again);
            rounds.next().expect_err("no room");
            let issue = step.issue.expect("issue");
            let state = rounds.epic.world.forge.state();
            assert_eq!(state.issues[&issue].comments.len(), 0);
        }
    }

    /// The filings of a machine that is gone keep their order, whatever the names of
    /// their projects and the numbers of their issues.
    #[test]
    fn another_machine_keeps_the_order_and_leaves_other_epics_alone() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 3, &[]), some(1, 1, &[]));
            let n = names(kind);
            let before = rounds.table();
            let files = ["changes: a.rs", "changes: b.rs", "changes: c.rs"];
            let groups = [
                group(
                    &format!("1 in {}", n.app),
                    1,
                    &[1],
                    &[files[0], "needs: 2: its api"],
                ),
                group(&format!("2 in {}", n.lib), 1, &[1], &[files[0]]),
                group(&format!("3 in {}", n.app), 1, &[2], &[files[1]]),
                group(&format!("4 in {}", n.app), 1, &[3], &[files[2]]),
            ];
            rounds.answer(&groups).expect("filed");
            let (first, last) = (rounds.step(1, 1), rounds.step(1, 3));
            assert_eq!(first.blocked_by.len(), 1);
            let blocking = rounds.table().get(&first.blocked_by[0]).cloned();
            let first_blocker = blocking.and_then(|it| it.issue).expect("issue");
            let waiting = first.issue.clone().expect("issue");
            let elsewhere = last.issue.expect("issue");
            rounds.epic.world.run.save_table(&before).expect("table");
            rounds.epic.world.run.save_found(&[]).expect("found");
            rounds.forget();
            (rounds.epic.world.forge.state().issues.get_mut(&elsewhere))
                .expect("issue")
                .parent = Some(format!("{}#99", n.lib));
            // The forge's list is behind: what waits for an unlisted one has no step.
            let blocker = first_blocker.as_str();
            let hidden = (rounds.epic.world.forge.state().issues)
                .remove(blocker)
                .expect("issue");
            let refused = rounds.next().expect_err("behind");
            assert!(refused.contains("isn't found"), "{refused}");
            assert_eq!(rounds.table().sharing(&waiting).len(), 0);
            (rounds.epic.world.forge.state().issues).insert(blocker.to_owned(), hidden);
            let next = rounds.next().expect("next").0;
            assert!(matches!(next, Next::Group(_)), "one is another epic's now");
            assert_eq!(rounds.step(1, 1).blocked_by, first.blocked_by);
            assert_eq!(rounds.step(1, 2).blocked_by.len(), 0);
            assert_eq!(rounds.table().sharing(&elsewhere).len(), 0);
            assert_eq!(rounds.created().len(), 4);
        }
    }

    /// Two that wait for each other's issue by a used one and by a join: both are
    /// found again from a state that knows neither.
    #[test]
    fn another_machine_finds_a_used_issue_and_a_joined_one() {
        for kind in KINDS {
            let mut rounds = Rounds::new(kind, some(1, 2, &[]), Vec::new());
            let n = names(kind);
            let before = rounds.table();
            let there = rounds.of_a_member();
            let heading = |number: u32| format!("{number} in {}", n.app);
            let same = ["changes: a.rs", "same as: #11: the same"];
            let first = [
                group(&heading(1), 1, &[1], &same),
                group(
                    &heading(2),
                    1,
                    &[2],
                    &["changes: b.rs", "needs: 1: its api"],
                ),
            ];
            rounds.answer(&first).expect("filed");
            let (used, own) = (rounds.step(1, 1), rounds.step(1, 2));
            assert_eq!(own.blocked_by, std::slice::from_ref(&used.name));
            rounds.again(2, some(2, 1, &[]));
            let more = ["changes: b.rs", &format!("joins: {}", own.name)];
            (rounds.answer(&[group(&heading(1), 2, &[1], &more)])).expect("joined");
            assert_eq!(rounds.step(2, 1).name, own.name);
            let run = &rounds.epic.world.run;
            run.save_table(&before).expect("table");
            run.save_found(&[]).expect("found");
            rounds.forget();
            assert_eq!(rounds.next().expect("next").0, Next::Filed);
            let (again, joined) = (rounds.step(1, 1), rounds.step(2, 1));
            assert_eq!((again.issue, &joined.issue), (Some(there), &own.issue));
            assert_eq!(joined.blocked_by, [again.name]);
            assert_eq!(rounds.created().len(), 1);
        }
    }

    /// What a session filed or used and recorded nowhere is found by what was kept,
    /// though no list shows it, and groups that name its step wait for that.
    #[test]
    fn the_next_session_restores_a_step_before_the_groups_that_need_it() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 3, &[]), Vec::new());
            let n = names(kind);
            let before = rounds.table();
            let there = rounds.of_a_member();
            let forge = &rounds.epic.world.forge;
            forge.state().child_limit = Some(0);
            let own = |number: u32, more: &[&str]| {
                group(&format!("{number} in {}", n.app), 1, &[number], more)
            };
            let all = [
                own(1, &["changes: a.rs", "same as: #11: the same"]),
                own(2, &["changes: c.rs"]),
                own(3, &["changes: c.rs"]),
            ];
            let next = rounds.answer(&all).expect("used").0;
            assert!(matches!(next, Next::Group(_)), "{next:?}");
            let used = rounds.step(1, 1);
            assert_eq!(used.issue.as_ref(), Some(&there));
            rounds.lose(&before);
            let next = rounds.next().expect("next").0;
            assert!(matches!(next, Next::Group(_)), "{next:?}");
            assert_eq!(rounds.step(1, 1).issue.as_ref(), Some(&there));

            let need = format!("needs: {}: its api", used.name);
            let rest = group(
                &format!("1 in {}", n.app),
                1,
                &[2, 3],
                &["changes: c.rs", &need],
            );
            rounds.say(&[rest]).expect("taken");
            rounds.lose(&before);
            assert_eq!(rounds.next().expect("next").0, Next::Filed);
            assert_eq!(rounds.step(1, 1).issue.as_ref(), Some(&there));
            let made = rounds.step(1, 2);
            assert_eq!(made.blocked_by, [used.name]);
            assert_eq!(forge.state().issues[&there].comments.len(), 1);

            // The forge doesn't list the new one yet.
            let made = made.issue.expect("issue");
            (forge.state().issues.get_mut(&made).expect("made").author) = Some(Account {
                id: "8".to_owned(),
                login: "member".to_owned(),
            });
            rounds.lose(&before);
            assert_eq!(rounds.next().expect("next").0, Next::Filed);
            assert_eq!(rounds.step(1, 3).issue, Some(made));
            assert_eq!(rounds.created().len(), 1);
        }
    }

    /// Each project numbers its findings from one, so two of them can have the same.
    #[test]
    fn issues_used_in_two_projects_are_both_found_again() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 1, &[]), some(1, 1, &[]));
            let n = names(kind);
            let before = rounds.table();
            let there = [n.app, n.lib].map(|it| rounds.of_a_member_in(it));
            let same = ["changes: a.rs", "same as: #11: the same"];
            let of = |at: u32, project: &str| group(&format!("{at} in {project}"), 1, &[1], &same);
            (rounds.answer(&[of(1, n.app), of(2, n.lib)])).expect("used");
            rounds.lose(&before);
            let groups = folder(&rounds.epic.world.run).join("repairs/C1-R1/groups.json");
            fs::remove_file(groups).expect("groups");
            assert_eq!(rounds.next().expect("next").0, Next::Filed);
            for issue in there {
                assert_eq!(rounds.table().sharing(&issue).len(), 1, "{issue}");
                let state = rounds.epic.world.forge.state();
                assert_eq!(state.issues[&issue].comments.len(), 1, "{issue}");
            }
            assert_eq!(rounds.created().len(), 0);
        }
    }

    /// The session's end is looked at again right before each write.
    #[test]
    fn a_session_that_winds_down_on_the_way_writes_nothing_more() {
        for kind in KINDS {
            let n = names(kind);
            for (operation, first, written) in [
                ("create_issue", &["changes: a.rs"][..], (1, 0)),
                (
                    "comments",
                    &["changes: a.rs", "same as: #11: the same"],
                    (0, 0),
                ),
            ] {
                let rounds = Rounds::new(kind, some(1, 2, &[]), Vec::new());
                let there = rounds.of_a_member();
                let own = |number: u32, more: &[&str]| {
                    group(&format!("{number} in {}", n.app), 1, &[number], more)
                };
                let both = [own(1, first), own(2, &["changes: b.rs"])];
                rounds.say(&both).expect("taken");
                rounds.drain_at(operation);
                let told = rounds.next().expect_err("it winds down");
                assert_eq!(told, "the session winds down", "{operation}");
                let comments = || {
                    let state = rounds.epic.world.forge.state();
                    state.issues[&there].comments.len()
                };
                assert_eq!((rounds.created().len(), comments()), written);

                let run = &rounds.epic.world.run;
                fs::remove_file(run.dir.join("draining")).expect("the next session");
                assert_eq!(rounds.next().expect("next").0, Next::Filed);
                assert_eq!(rounds.created().len() + comments(), 2);
            }
        }
    }

    /// A limit that is known after a stop breaks no filing off that was begun.
    #[test]
    fn what_was_begun_is_finished_before_the_rest_is_grouped_again() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 3, &[]), Vec::new());
            let n = names(kind);
            let there = format!("{}#11", n.app);
            (rounds.epic.world.forge).add_issue(&there, "pages", "text");
            let own = |number: u32, more: &[&str]| {
                group(&format!("{number} in {}", n.app), 1, &[number], more)
            };
            let all = [
                own(1, &["changes: a.rs"]),
                own(2, &["changes: a.rs"]),
                own(3, &["changes: b.rs", "same as: #11: the same"]),
            ];
            rounds.answer(&all).expect("filed");
            let run = &rounds.epic.world.run;
            let mut found = run.found().expect("found");
            found.retain(|it| it.issue != there);
            found[0].child_limit = true;
            run.save_found(&found).expect("found");
            assert_eq!(rounds.next().expect("next").0, Next::Filed);
            let found = run.found().expect("found");
            assert!(found.iter().any(|it| it.issue == there), "{found:?}");
        }
    }

    /// A private defect is back after its repair, and its text is elsewhere.
    #[test]
    fn a_private_finding_of_a_finished_repair_is_told_to_be_elsewhere() {
        let mut rounds = Rounds::new(ForgeKind::GitHub, some(1, 1, &[]), Vec::new());
        let one = format!("1 in {}", rounds.epic.names().app);
        (rounds.answer(&[group(&one, 1, &[1], &["changes: a.rs"])])).expect("filed");
        rounds.lands(&rounds.step(1, 1).name);
        let mut again = some(2, 1, &[]);
        again[0].first = Some(rounds.all[0].findings[0].defect.clone());
        again[0].private = true;
        again[0].told = None;
        rounds.again(2, again);
        let (next, lines) = rounds.next().expect("next");
        assert_eq!(next, Next::Filed);
        assert!(
            lines.iter().any(|it| it.starts_with("untold\t")),
            "{lines:?}"
        );
    }

    /// The record of the move names the findings, whatever the issue has.
    #[test]
    fn only_the_record_of_a_move_tells_what_left() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 2, &[]), Vec::new());
            let world = &rounds.epic.world;
            let issue = format!("{}#7", names(kind).app);
            let marker = format!(
                "<!-- implement-epic:repairs C1-R1-F2 in {} -->",
                world.run.epic()
            );
            (world.forge).add_issue(&issue, "pages", &format!("text\n\n{marker}\n"));
            let row = MovedRow {
                issue,
                to: None,
                repairs: Some("repairs C1-R1-F1".to_owned()),
            };
            world.run.save_moved(&[row]).expect("moved");
            let (next, lines) = rounds.next().expect("next");
            let Next::Group(file) = next else {
                panic!("{next:?}");
            };
            let asked = fs::read_to_string(file).expect("request");
            assert!(asked.contains("round 1 saw 2."), "{asked}");
            let moved: Vec<&String> = lines.iter().filter(|it| it.starts_with("moved")).collect();
            assert_eq!(moved.len(), 1, "{lines:?}");
            assert!(moved[0].ends_with("C1-R1-F1"), "{lines:?}");
        }
    }

    /// What the operator moved out of the epic stays out.
    #[test]
    fn a_moved_child_is_not_taken_back() {
        for kind in KINDS {
            let mut rounds = Rounds::new(kind, some(1, 1, &[]), Vec::new());
            let n = names(kind);
            let before = rounds.table();
            let one = group(&format!("1 in {}", n.app), 1, &[1], &["changes: a.rs"]);
            rounds.answer(&[one]).expect("filed");
            let step = rounds.step(1, 1);
            let issue = step.issue.expect("issue");
            let run = &rounds.epic.world.run;
            run.save_table(&before).expect("table");
            let row = MovedRow {
                issue: issue.clone(),
                to: None,
                repairs: entries(&step.note),
            };
            run.save_moved(&[row]).expect("moved");
            for machine in ["this", "another"] {
                let (next, lines) = rounds.next().expect("next");
                assert_eq!(next, Next::Filed, "{machine}");
                assert!(
                    lines.iter().any(|it| it.starts_with("moved\t")),
                    "{lines:?}"
                );
                assert_eq!(rounds.table().sharing(&issue).len(), 0);
                rounds.forget();
            }
            let mut again = some(2, 1, &[]);
            again[0].first = Some(rounds.all[0].findings[0].defect.clone());
            rounds.again(2, again);
            assert_eq!(rounds.next().expect("next").0, Next::Filed);
            assert_eq!(rounds.created().len(), 1);
        }
    }

    /// So does a defect that a lost review had found, once the driver knows it again.
    #[test]
    fn a_child_moved_out_in_a_lost_review_stays_out() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 1, &[]), Vec::new());
            let (n, run) = (names(kind), &rounds.epic.world.run);
            let before = rounds.table();
            let one = group(&format!("1 in {}", n.app), 1, &[1], &["changes: a.rs"]);
            rounds.answer(&[one]).expect("filed");
            let issue = rounds.step(1, 1).issue.expect("issue");
            run.save_table(&before).expect("table");
            let row = MovedRow {
                issue: issue.clone(),
                to: None,
                repairs: Some("repaired in review 1 C1-R1-F1".to_owned()),
            };
            run.save_moved(&[row]).expect("moved");
            in_review(run, 2);
            rounds.forget();
            let number = issue.split_once('#').expect("number").1;
            let same = format!("same as: #{number}: it asks for this");
            let more = ["changes: a.rs", &same];
            let one = group(&format!("1 in {}", n.app), 1, &[1], &more);
            // The comment lands, and its answer is lost.
            let forge = &rounds.epic.world.forge;
            (forge.state().lost_answers).insert("post_comment".to_owned());
            rounds.answer(&[one]).expect_err("nobody knows");
            forge.state().lost_answers.clear();
            assert_eq!(rounds.next().expect("next").0, Next::Filed);
            for _ in 0..2 {
                assert_eq!(rounds.table(), before);
                assert_eq!(rounds.created().len(), 1);
                let comments = rounds.epic.world.forge.state().issues[&issue]
                    .comments
                    .len();
                assert_eq!(comments, 1);
                rounds.forget();
                assert_eq!(rounds.next().expect("next").0, Next::Filed);
            }
        }
    }

    /// Another defect of the same review is none of what was moved, whatever the driver says.
    #[test]
    fn a_new_finding_stays_when_it_is_likened_to_a_moved_child() {
        for kind in KINDS {
            let mut rounds = Rounds::new(kind, some(1, 1, &[]), Vec::new());
            let n = names(kind);
            let before = rounds.table();
            let one = group(&format!("1 in {}", n.app), 1, &[1], &["changes: a.rs"]);
            rounds.answer(&[one]).expect("filed");
            let step = rounds.step(1, 1);
            let issue = step.issue.expect("issue");
            let run = &rounds.epic.world.run;
            run.save_table(&before).expect("table");
            let row = MovedRow {
                issue: issue.clone(),
                to: None,
                repairs: entries(&step.note),
            };
            run.save_moved(std::slice::from_ref(&row)).expect("moved");
            rounds.again(2, some(2, 1, &[]));
            let number = issue.split_once('#').expect("number").1;
            let same = format!("same as: #{number}: it asks for this");
            let more = ["changes: a.rs", &same];
            let one = group(&format!("1 in {}", n.app), 2, &[1], &more);
            assert_eq!(rounds.answer(&[one]).expect("filed").0, Next::Filed);
            assert_eq!(rounds.created().len(), 2);
            assert_ne!(rounds.step(2, 1).issue, Some(issue));
            let moved = rounds.epic.world.run.moved().expect("moved");
            assert_eq!(moved, [row]);
        }
    }

    /// The first refusal of a child has the rest of the round put together.
    #[test]
    fn a_limit_met_on_the_way_has_the_rest_grouped_again() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 3, &[]), Vec::new());
            let n = names(kind);
            let own = |number: u32, file: &str| {
                group(&format!("{number} in {}", n.app), 1, &[number], &[file])
            };
            let all = [
                own(1, "changes: a.rs"),
                own(2, "changes: c.rs"),
                own(3, "changes: c.rs"),
            ];
            // A stop once the first has its step: what was noted for it is still
            // there, and the limit is known.
            rounds.epic.world.forge.state().child_limit = None;
            rounds
                .epic
                .world
                .forge
                .state()
                .pass_first
                .insert("create_issue".to_owned(), 1);
            rounds
                .epic
                .world
                .forge
                .state()
                .fail_times
                .insert("create_issue".to_owned(), 1);
            rounds.answer(&all).expect_err("a stop");
            let run = &rounds.epic.world.run;
            let mut found = run.found().expect("found");
            found[0].child_limit = true;
            run.save_found(&found).expect("found");
            fs::remove_file(rounds.pending(2)).expect("never made");
            let (next, _) = rounds.next().expect("next");
            let Next::Group(file) = next else {
                panic!("the rest is asked anew")
            };
            rounds.epic.world.forge.state().child_limit = Some(0);
            assert!(
                fs::read_to_string(file)
                    .expect("request")
                    .contains("The epic is full")
            );
            assert_eq!(rounds.created().len(), 1);
            let rest = group(&format!("1 in {}", n.app), 1, &[2, 3], &["changes: c.rs"]);
            assert_eq!(rounds.answer(&[rest]).expect("filed").0, Next::Filed);
            assert_eq!(rounds.step(1, 2).name, rounds.step(1, 3).name);
        }
    }

    /// While the issue of one group may still come, those that the limit puts together are
    /// held, and no issue is made twice.
    #[test]
    fn a_limit_beside_an_uncertain_filing_keeps_the_rest_together() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, some(1, 5, &[]), Vec::new());
            let n = names(kind);
            let own = |number: u32, file: &str| {
                group(&format!("{number} in {}", n.app), 1, &[number], &[file])
            };
            let all = [
                own(1, "changes: a.rs"),
                own(2, "changes: b.rs"),
                own(3, "changes: c.rs"),
                own(4, "changes: c.rs"),
                own(5, "changes: d.rs"),
            ];
            let forge = &rounds.epic.world.forge;
            {
                let mut state = forge.state();
                // The first issue isn't known to be made, and the second is no child.
                (state.fail_times).insert("create_issue".to_owned(), 1);
                state.child_limit = Some(0);
            }
            rounds.answer(&all).expect_err("the first isn't known");
            assert_eq!(rounds.created().len(), 2, "the second and the fifth");
            let (next, _) = rounds.next().expect("next");
            assert_eq!(next, Next::Wait);
            assert_eq!(rounds.created().len(), 2);
            fs::remove_file(rounds.pending(1)).expect("never made");
            let (next, _) = rounds.next().expect("next");
            assert!(matches!(next, Next::Group(_)), "{next:?}");
            let rest = group(&format!("2 in {}", n.app), 1, &[3, 4], &["changes: c.rs"]);
            let all = [own(1, "changes: a.rs"), rest];
            assert_eq!(rounds.answer(&all).expect("filed").0, Next::Filed);
            assert_eq!(rounds.step(1, 3).name, rounds.step(1, 4).name);
            assert_eq!(rounds.created().len(), 4);
        }
    }

    /// What is added to an issue of another account is larch's own, also for another
    /// machine that has only what was posted.
    #[test]
    fn what_joins_an_issue_of_a_member_is_found_again() {
        for kind in KINDS {
            let mut rounds = Rounds::new(kind, some(1, 1, &[]), Vec::new());
            let heading = format!("1 in {}", names(kind).app);
            let there = rounds.of_a_member();
            let same = ["changes: a.rs", "same as: #11: it asks for this"];
            rounds
                .answer(&[group(&heading, 1, &[1], &same)])
                .expect("used");
            let used = rounds.step(1, 1);
            rounds.again(2, some(2, 1, &[]));
            let more = ["changes: a.rs", &format!("joins: {}", used.name)];
            let forge = &rounds.epic.world.forge;
            // The comment lands, and its answer is lost.
            (forge.state().lost_answers).insert("post_comment".to_owned());
            rounds
                .answer(&[group(&heading, 2, &[1], &more)])
                .expect_err("nobody knows");
            forge.state().lost_answers.clear();
            assert_eq!(repaired_by(&rounds.step(1, 1)).len(), 1);
            rounds.forget();
            assert_eq!(rounds.next().expect("next").0, Next::Filed);
            assert_eq!(rounds.step(2, 1).name, used.name);
            assert_eq!(rounds.body(&used), "text");
            let comments = forge.state().issues[&there].comments.clone();
            assert_eq!((rounds.created().len(), comments.len()), (0, 2));
            let added = &comments[1].body;
            assert!(added.starts_with("Findings to repair: 2\n"), "{added}");
        }
    }

    /// An issue that is there, once used, keeps its order, its places and its count.
    #[test]
    fn a_used_issue_keeps_blockers_places_and_count() {
        for kind in KINDS {
            let mut rounds = Rounds::new(kind, some(1, 2, &[]), Vec::new());
            let n = names(kind);
            let there = format!("{}#11", n.app);
            (rounds.epic.world.forge).add_issue(&there, "pages", "text");
            let heading = |number: u32| format!("{number} in {}", n.app);
            let first = [
                group(
                    &heading(1),
                    1,
                    &[1],
                    &["changes: a.rs", "same as: #11: the same"],
                ),
                group(&heading(2), 1, &[2], &["changes: b.rs"]),
            ];
            rounds.answer(&first).expect("filed");
            let (used, other) = (rounds.step(1, 1), rounds.step(1, 2));
            assert_eq!(used.issue, Some(there));
            rounds.again(2, some(2, 1, &[]));
            let needs = format!("needs: {}: its api", other.name);
            let more = ["changes: c.rs", "same as: #11: the same", &needs];
            rounds
                .answer(&[group(&heading(1), 2, &[1], &more)])
                .expect("filed");
            let joined = rounds.step(2, 1);
            assert_eq!(joined.name, used.name);
            assert_eq!(joined.blocked_by, [other.name]);
            let body = rounds.body(&joined);
            assert!(body.contains("Findings to repair: 2\n"), "{body}");
            rounds.again(3, some(3, 1, &[]));
            (rounds.answer(&[group(&heading(1), 3, &[1], &["changes: a.rs"])])).expect("filed");
            assert_eq!(rounds.step(3, 1).merge_after, [used.name]);
        }
    }

    /// Contract 26 of #10465: the plan of an epic tells nothing of another project.
    #[test]
    fn the_plan_shows_no_title_of_another_project() {
        for kind in KINDS {
            let rounds = Rounds::new(kind, Vec::new(), some(1, 1, &[]));
            let n = names(kind);
            let one = group(&format!("1 in {}", n.lib), 1, &[1], &["changes: a.rs"]);
            rounds.answer(&[one]).expect("filed");
            let body = rounds.composed();
            assert!(body.contains("Repair C1-R1-F1"), "{body}");
            assert!(!body.contains("repair the pages"), "{body}");
        }
    }

    /// #10683: whoever reads the epic can read the step's project, so that is no reason.
    #[test]
    fn the_plan_says_that_a_step_is_kept_private() {
        for kind in KINDS {
            let mut secret = some(1, 1, &[]);
            secret[0].private = true;
            let rounds = Rounds::new(kind, secret, Vec::new());
            let app = names(kind).app;
            let one = group(&format!("1 in {app}"), 1, &[1], &["changes: a.rs"]);
            rounds.answer(&[one]).expect("filed");
            let body = rounds.composed();
            // A GitLab group's epic belongs to no project, and names the finding.
            let told = match kind {
                ForgeKind::GitHub => WHAT_PRIVATE,
                ForgeKind::GitLab => "Repair C1-R1-F1",
            };
            assert!(body.contains(told), "{body}");
            assert!(!body.contains(WHAT), "{body}");
        }
    }

    /// A step's directory that can't be read, or `false` for the superuser, who reads all.
    fn unreadable_step(run: &Run) -> bool {
        let other = run.dir.join("steps/other");
        fs::create_dir_all(&other).expect("step");
        fs::set_permissions(&other, fs::Permissions::from_mode(0o000)).expect("mode");
        fs::read_dir(&other).is_err()
    }

    /// Nobody can tell where the repair's issue, or a step's directory, can't be read: the
    /// words are withheld, and the project isn't the reason.
    #[test]
    fn the_plan_blames_no_project_where_nobody_can_tell() {
        let n = names(ForgeKind::GitHub);
        for is_issue in [true, false] {
            let rounds = Rounds::new(ForgeKind::GitHub, some(1, 1, &[]), Vec::new());
            let one = group(&format!("1 in {}", n.app), 1, &[1], &["changes: a.rs"]);
            rounds.answer(&[one]).expect("filed");
            assert!(!rounds.composed().contains("withheld: "));
            let run = &rounds.epic.world.run;
            if is_issue {
                let issue = rounds.step(1, 1).issue.expect("issue");
                let forge = &rounds.epic.world.forge;
                let had = forge.state().issues.remove(&issue).is_some();
                assert!(had, "{issue}");
            } else if !unreadable_step(run) {
                continue;
            }
            let body = rounds.composed();
            assert!(body.contains(WHAT_PRIVATE), "{body}");
            assert!(!body.contains(WHAT), "{body}");
        }
    }

    /// The description has room for the fixed words of a private repair and for no more:
    /// both checks before the filing measure those. So they do of a public one while the
    /// records can't be read.
    #[test]
    fn a_withheld_repair_is_measured_by_the_words_that_are_written() {
        measured_by_what_is_written(true);
        measured_by_what_is_written(false);
    }

    fn measured_by_what_is_written(is_private: bool) {
        let kind = ForgeKind::GitHub;
        let n = names(kind);
        let mut found = some(1, 8, &[]);
        found[0].private = is_private;
        let rounds = Rounds::new(kind, found, Vec::new());
        if !is_private && !unreadable_step(&rounds.epic.world.run) {
            return;
        }
        // Its number is as long as the one that the checks before the filing take.
        rounds.epic.world.forge.state().next_number = 9_999_900;
        let of = [1, 2, 3, 4, 5, 6, 7, 8];
        let one = [group(
            &format!("1 in {}", n.app),
            1,
            &of,
            &["changes: a.rs"],
        )];
        let epic = rounds.epic.world.run.epic();
        let fill = |length: usize| {
            let mut state = rounds.epic.world.forge.state();
            state.issues.get_mut(&epic).expect("epic").body = "x".repeat(length);
        };
        let most = 200_000;
        fill(most);
        let refused = rounds.answer(&one).expect_err("no room");
        let numbers: Vec<usize> = refused
            .split(|it: char| !it.is_ascii_digit())
            .filter_map(|it| it.parse().ok())
            .collect();
        let [whole, limit] = numbers[..] else {
            panic!("{refused}");
        };
        fill(most - (whole - limit));
        rounds.answer(&one).expect("filed");
        assert_eq!(rounds.created().len(), 1);
        let body = rounds.composed();
        assert!(body.contains(WHAT_PRIVATE), "{body}");
        // What is written now fits as well, to the last character.
        let (forge, run) = (&*rounds.epic.world.forge, &rounds.epic.world.run);
        let table = rounds.table();
        block_on(room::check(forge, run, &table, &BTreeMap::new())).expect("room");
    }

    /// #10683: the check for room knows from its caller what isn't filed yet.
    #[test]
    fn filing_asks_nothing_of_an_issue_that_is_not_filed() {
        for kind in KINDS {
            let n = names(kind);
            let mut mixed = some(1, 2, &[]);
            mixed[0].private = true;
            let rounds = Rounds::new(kind, mixed, some(1, 1, &[]));
            let groups = [
                group(&format!("1 in {}", n.app), 1, &[1], &["changes: a.rs"]),
                group(&format!("2 in {}", n.app), 1, &[2], &["changes: b.rs"]),
                group(&format!("3 in {}", n.lib), 1, &[1], &["changes: c.rs"]),
            ];
            rounds.answer(&groups).expect("filed");
            assert_eq!(rounds.created().len(), 3);
            let asked = rounds.epic.world.forge.state().missing_reads.clone();
            assert!(!asked.iter().any(|it| it.contains("#99999")), "{asked:?}");
        }
    }
}
