//! The resolution of an epic (#9568), carried out on both fake forges, with the
//! answers of the driver and the reviewers played by the test.
#[cfg(test)]
mod grand_resolution_tests {
    use super::super::{
        Names, block_on, grand_findings::grand_findings_tests::Epic,
        phases::phases_tests::in_review, review_of, whole_epic::whole_epic_tests::cases,
    };
    use crate::{
        implement_epic_commands::{
            Verb,
            checkpoint::{composed, durable},
            epic_check::Frozen,
            epic_driver::{dir, position, standing, take},
            epic_resolution::{Does, WORK, folder, has_work, ledger, resolve_at},
            epic_snapshot,
            fell_short::last_said,
            progress,
        },
        review_engine_commands::{
            child_rounds,
            driving::Brought,
            grand::{Calls, MAP, judged_map},
            grand_tests::review_engine_grand_tests::{
                brought, frozen, judged, runs_on, to_request, verdict,
            },
            keeping::REVIEWS,
            keeping_tests::review_engine_keeping_tests::ledger as prices,
            records::{LEDGER, OWING, Records},
        },
    };
    use larch_core::{
        implement_epic::{
            advance::{HEADINGS, TRANSFER_FILE, Transfer},
            already_done,
            epic_snapshot::{Pinned, Snapshot, map::Judged},
            forge::{ChangeState, Failure, FailureKind, ForgeKind},
            going_on::{Condition, Harm, LateChecked, Verified, late_place},
            grand_review::{Finding, Findings, New, operation},
            grants::{Grant, render_grants},
            landed::{How, Landed, Landing, Paths, Sure, Target},
            operator_answers::{Answered, Bound, render_answered, render_bound},
            phases::Phase,
            repair_children::{repaired_by, traced},
            resolution::{Event, Means, Outcome, Series, State, Write, carrying::Owing},
            settings::Settings,
            table::{Step, StepKind, StepState, WaitingKind, WaitingRow, epic_mark},
        },
        review_engine::{
            asking::REQUEST,
            call::{CallId, Duty},
            claims::{Inventory, Sorting},
            conversation::Ran,
            evidence::unit_name,
            ledger::Status,
            material::{Origin, PrChange},
            record::{Record as _, RecordRef, take as read, write},
            remedies::Choice,
            settled::{Counts, Settlement},
            settling::{Material, plan},
            subject::{Assignment, Digest, ItemId, Party, Place, Revision, Severity, Unit},
        },
    };
    use std::{
        collections::{BTreeMap, BTreeSet},
        fmt::Write as _,
        fs,
        os::unix::fs::symlink,
        path::{Path, PathBuf},
        sync::Mutex,
        time::{Duration, SystemTime},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// What becomes of the children of an operation.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Lands {
        Merged,
        /// What it asks for was there already, by another's PR.
        There,
        /// It was about what a landed PR says, and that is replaced.
        Reworded,
        Dropped,
        /// It is ready but for an approval.
        Unapproved,
    }

    /// What a check says of the merged result.
    #[derive(Clone, Copy, Debug)]
    struct Said {
        holds: bool,
        meets: bool,
        /// A new claim, by its title.
        new: &'static str,
        /// What it adds to each answer.
        why: &'static str,
    }

    const GOOD: Said = Said {
        holds: true,
        meets: true,
        new: "",
        why: "",
    };
    const FAILS: Said = Said {
        holds: false,
        ..GOOD
    };

    /// The words of the choice that is better for a harm, none for its documentation.
    type Wants = dyn Fn(&str, &[String]) -> &'static str + Sync;

    /// Everything that isn't the command's.
    struct Script {
        wants: Box<Wants>,
        lands: Box<dyn Fn(u16) -> Lands + Sync>,
        says: Box<dyn Fn(u16) -> Said + Sync>,
        /// The path of a harm, by its defect.
        at: fn(&str) -> &'static str,
        /// What each plan does.
        plan: &'static str,
        /// The harms have one cause.
        joins: bool,
    }

    impl Script {
        fn new() -> Self {
            Self {
                wants: Box::new(|_, options| {
                    let first = |it: &str| options.first().is_some_and(|one| one == it);
                    let all = ["repair", "smaller", "off", "revert", "undo", "disable"];
                    all.into_iter().find(|it| first(it)).unwrap_or("")
                }),
                lands: Box::new(|_| Lands::Merged),
                says: Box::new(|_| GOOD),
                at: |_| "unknown",
                plan: "change it",
                joins: false,
            }
        }
    }

    /// An epic in its resolution.
    struct Play {
        epic: Epic,
        snapshot: Snapshot,
        harms: Vec<Harm>,
        script: Script,
        launched: Mutex<Vec<String>>,
        /// Where the calls of each question read the code.
        read: Mutex<BTreeMap<String, PathBuf>>,
        /// What each freezing starts from, by its folder.
        froze: Mutex<BTreeMap<PathBuf, Vec<Revision>>>,
        settings: Settings,
        /// How many of the next calls fail.
        away: Mutex<usize>,
        /// The branches of projects that the epic went into since its last search.
        since: Vec<Revision>,
    }

    /// The description of `epic` holds the state of its run already.
    fn holds(epic: &Epic) {
        let run = &epic.world.run;
        let (known, state) = (BTreeMap::new(), durable(run).expect("the state"));
        let forge = &*epic.world.forge;
        let written = block_on(composed(forge, run, state, "", (false, None), &known));
        let body = written.expect("a body").body;
        forge.add_issue(epic.names().epic, "the epic", &body);
    }

    impl Play {
        fn new(kind: ForgeKind, script: Script) -> Self {
            let epic = Epic::new(kind);
            let (run, n) = (&epic.world.run, epic.names());
            epic.world.forge.add_issue(n.epic, "the epic", "");
            progress::begin(run, "r1", None).expect("progress");
            let mut now = progress::of_run(run).expect("read").expect("one");
            (now.position.phase, now.position.cycle) = (Phase::Resolution, 1);
            now.position.round = 1;
            run.write("progress", &now.render()).expect("moved");
            fs::write(run.path("landed"), Landed::default().render()).expect("landed");
            holds(&epic);
            let snapshot = freeze(&epic_snapshot::folder(run), &n);
            Self {
                epic,
                snapshot,
                harms: Vec::new(),
                script,
                launched: Mutex::default(),
                read: Mutex::default(),
                froze: Mutex::default(),
                settings: Settings::default(),
                away: Mutex::default(),
                since: Vec::new(),
            }
        }

        fn names(&self) -> Names {
            self.epic.names()
        }

        /// The defect `name` was found in the change of a PR in each of `projects`.
        fn harm(mut self, name: &str, projects: &[&str], why: &str) -> Self {
            let harm = self.found(name, projects, why);
            self.harms.push(harm);
            self
        }

        /// A focused check found it.
        fn found(&self, name: &str, projects: &[&str], why: &str) -> Harm {
            let harm = Harm {
                defect: ItemId::new(name).expect("item"),
                severity: Severity::Blocking,
                private: false,
                findings: Vec::new(),
                why: why.to_owned(),
                prs: Vec::new(),
                older: false,
                unshown: false,
                due: None,
            };
            let folder = epic_snapshot::folder(&self.epic.world.run);
            let number = (1..99)
                .find(|it| !folder.join(format!("@closing.late-{it}")).exists())
                .expect("a number");
            let own = folder.join(format!("@closing.late-{number}"));
            fs::create_dir_all(&own).expect("folder");
            let place = late_place(&self.epic.world.run.epic(), number);
            let revisions: Vec<Revision> = self.revisions();
            let claims = Inventory {
                place: place.clone(),
                revisions: revisions.clone(),
                answered: vec![CallId {
                    place: place.clone(),
                    reviewer: Party::new("epic-generic").expect("party"),
                    stands_for: None,
                    assignment: Assignment::new("whole").expect("whole"),
                    duty: Duty::Check,
                    part: 1,
                    attempt: 1,
                }],
                coverage: Vec::new(),
                claims: Vec::new(),
                known: Vec::new(),
                sorting: Sorting::Ended {
                    calls: Vec::new(),
                    groups: Vec::new(),
                },
            };
            let kept = |name: &str, text: Result<String, String>| {
                fs::write(own.join(name), text.expect("text")).expect("a record");
            };
            let nothing = Material {
                scope: "",
                files: &[],
                spec: &[],
                known_as: &[],
                closed: &[],
            };
            let of = || RecordRef::of(&claims, &write(&claims).expect("text"));
            let parts = plan((&claims, of()), &nothing, Vec::new()).expect("a plan");
            let settled = Settlement {
                calls: Vec::new(),
                place: place.clone(),
                claims: of(),
                verdicts: Vec::new(),
                contest: None,
                counts: Counts::default(),
                items: Vec::new(),
            };
            kept("sorted.json", write(&claims));
            kept("settling.json", write(&parts));
            kept("settlement.json", write(&settled));
            let done = LateChecked {
                place,
                revisions,
                prs: (projects.iter())
                    .map(|it| self.pr(it, 30 + u32::try_from(number).expect("few")))
                    .collect(),
                harms: vec![harm.clone()],
            };
            fs::write(own.join("outcome.json"), write(&done).expect("text")).expect("outcome");
            harm
        }

        fn pr(&self, project: &str, number: u32) -> String {
            format!("{project}{}{number}", self.names().change)
        }

        fn revisions(&self) -> Vec<Revision> {
            let own = self.snapshot.revisions.iter();
            let own = own.map(Pinned::revision);
            own.chain(self.since.iter().cloned()).collect()
        }

        /// Change what the check `number` of late work has on record.
        fn rewrites(&self, number: u8, change: impl FnOnce(&mut LateChecked)) {
            let folder = epic_snapshot::folder(&self.epic.world.run);
            let own = folder.join(format!("@closing.late-{number}/outcome.json"));
            let text = fs::read_to_string(&own).expect("text");
            let mut done: LateChecked = read("outcome.json", &text).expect("a check");
            change(&mut done);
            fs::write(own, write(&done).expect("text")).expect("outcome");
        }

        fn state(&self) -> State {
            let ledger = ledger(&self.epic.world.run).expect("the ledger");
            ledger.state().expect("a state")
        }

        fn series(&self, name: &str) -> Series {
            let all = self.state().series.expect("an inventory");
            let one = all.into_iter().find(|it| it.name == name);
            one.unwrap_or_else(|| panic!("no {name}"))
        }

        /// The job once.
        fn job(&self) -> Verb {
            let trees = epic_snapshot::cycle_dir(&self.epic.world.run, 1).join("trees");
            let does = Does {
                harms: &|_| Ok(self.harms.clone()),
                freeze: &|_, dir, before| {
                    let own = dir.join("trees");
                    if !own.exists() {
                        let since = (dir.to_owned(), before.to_vec());
                        self.froze.lock().expect("froze").extend([since]);
                        fs::create_dir_all(dir).expect("folder");
                        symlink(&trees, &own).expect("the trees");
                    }
                    let changes = self.revisions().into_iter().map(|now| PrChange {
                        reviewed: now.clone(),
                        now,
                        goes_on: true,
                        pushes: Vec::new(),
                        files: vec![(Origin::Own, "src/a.rs".to_owned())],
                        own: "+two\n".to_owned(),
                        target: String::new(),
                        resolutions: String::new(),
                    });
                    Ok(Frozen {
                        revisions: self.revisions(),
                        changes: changes.collect(),
                        trees: own,
                        moves: 0,
                    })
                },
                calls: &|trees, (_, lost), act| {
                    act(&Calls {
                        runs_on: &runs_on,
                        holds: &|_| Ok(true),
                        ledger: prices(),
                        lost,
                        // No session is there to be priced.
                        begin: &|_| Ok(None),
                        launch: &|call, _, stage| {
                            let name = format!("{:?} {call}", call.duty);
                            let at = (call.place.to_string(), trees(call)?);
                            self.read.lock().expect("read").extend([at]);
                            self.launched.lock().expect("launched").push(name);
                            let mut away = self.away.lock().expect("away");
                            if *away > 0 {
                                *away -= 1;
                                let why = "exit 1".to_owned();
                                return Ok(brought(Ran::Failed { why }, String::new()));
                            }
                            drop(away);
                            Ok(self.answers(call, stage))
                        },
                    })
                },
            };
            let world = &self.epic.world;
            resolve_at(&world.run, &[], &does, (&world.pace, &self.settings))
        }

        /// What a reviewer says.
        fn answers(&self, call: &CallId, stage: &Path) -> Brought {
            let Unit::Resolution { check } = &call.place.unit else {
                panic!("{call}");
            };
            let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
            assert!(brief.contains("`declined: <what>`"), "{brief}");
            let answer = match call.duty {
                Duty::Check => {
                    let number = check.trim_start_matches('x').parse().expect("a number");
                    self.checks(stage, (self.script.says)(number))
                }
                Duty::Position if check.starts_with('x') => {
                    let why = format!("{}/src/a.rs:1 drops the tail", self.tree());
                    return verdict(&format!("B001 | repair | severe | {why}"));
                }
                _ => {
                    let request = fs::read_to_string(stage.join(REQUEST)).expect("request");
                    self.weighs(&request)
                }
            };
            brought(Ran::Answered, answer)
        }

        fn tree(&self) -> String {
            self.revisions()[0].of.clone()
        }

        fn checks(&self, stage: &Path, said: Said) -> String {
            let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
            let form = brief.rsplit_once("<<<IMPLEMENT-EPIC-ANSWER");
            let mut answer = String::from("<<<IMPLEMENT-EPIC-ANSWER");
            for line in form.expect("a form").1.lines() {
                if line.starts_with("heads: ") {
                    let _ = write!(answer, "\n{line}\n");
                }
                let name = line.strip_prefix("## ").and_then(|it| it.split_once(". "));
                if let Some((name, _)) = name.filter(|(name, _)| !name.starts_with("new")) {
                    let done = if name.starts_with("target") {
                        said.holds
                    } else {
                        said.meets
                    };
                    let word = if done { "done" } else { "not done" };
                    let _ = writeln!(answer, "## {name}. {word}: line 1 of {name}{}", said.why);
                }
            }
            if !said.new.is_empty() {
                let tree = self.tree();
                let _ = write!(
                    answer,
                    "## new 1. {}\nat: {tree}/src/a.rs:2\nA stop leaves it: {}\nAssumption: none\nRepair: drop it\n",
                    said.new, said.new
                );
            }
            let count = usize::from(!said.new.is_empty());
            let _ = write!(answer, "new: {count}\nIMPLEMENT-EPIC-ANSWER>>>");
            answer
        }

        /// How anybody judges what is left for a harm.
        fn weighs(&self, request: &str) -> String {
            let after = |heading: &str| -> &str {
                let rest = request.split_once(heading).map_or("", |(_, it)| it);
                rest.split("\n# ").next().unwrap_or_default()
            };
            let harm = after("# The harm `").split('`').next().expect("a name");
            let left = [after("# What has to go\n"), after("# What else is left\n")].concat();
            let mut own: Vec<&str> = Vec::new();
            let first = left.lines().find_map(|it| it.strip_prefix("## "));
            let defect = first.and_then(|it| it.split(' ').next()).expect("a defect");
            let at = (self.script.at)(defect).rsplit_once("main/");
            let changes = at.map_or("src/z.rs", |(_, path)| path);
            for line in left.lines().filter_map(|it| it.strip_prefix("## ")) {
                let project = line.rsplit_once(" in ").expect("a project").1;
                own.push(project.split(',').next().expect("a name"));
            }
            own.sort_unstable();
            own.dedup();
            let options: Vec<String> = (after("# What you judge now\n").lines())
                .filter_map(|it| it.strip_prefix("- `")?.split('`').next())
                .map(str::to_owned)
                .collect();
            let landed: Vec<&str> = (after("# The PRs that landed\n").lines())
                .filter_map(|it| it.strip_prefix("- ")?.split(' ').next())
                .collect();
            // The driver alone is told where the evidence is.
            let dir = after("and the PRs' descriptions are in `");
            if let Some(dir) = dir.split('`').next().filter(|it| !it.is_empty()) {
                assert!(Path::new(dir).join("epic/changes").is_dir(), "{dir}");
            }
            let choice = (self.script.wants)(harm, &options);
            let mut text = String::new();
            for option in options.iter().filter(|it| *it != "document") {
                if option != choice {
                    let _ = writeln!(text, "## {option}\njudgment: worse: no\nbreaks: all");
                    continue;
                }
                let _ = writeln!(text, "## {option}\njudgment: better: yes\nbreaks: nothing");
                for project in &own {
                    let _ = writeln!(
                        text,
                        "## {option} in {project}\ntitle: {option} the page of {harm}\ndo: {}\nchanges: {changes}",
                        self.script.plan
                    );
                    if option == "revert" {
                        // The other's change was built on the first one's.
                        if let [_, other] = own[..]
                            && *project == own[0]
                        {
                            let _ = writeln!(text, "needs: {other}: it calls the page");
                        }
                        for pr in landed.iter().filter(|it| it.starts_with(project)) {
                            let _ = writeln!(text, "reverts: {pr}");
                        }
                    }
                }
            }
            if options.iter().any(|it| it == "document") {
                let criteria = after("# The exit criteria\n");
                assert!(criteria.contains(DECIDED), "{criteria}");
                let criterion = criteria.split('`').nth(1);
                let _ = writeln!(
                    text,
                    "## document\nremains: it stops\nunmet: {}",
                    criterion.expect("a criterion")
                );
                for project in &own {
                    let _ = writeln!(
                        text,
                        "## document in {project}\ntitle: The page stops\neffect: it stops at {harm}\nmitigation: ask twice\nchanges: docs/a.md"
                    );
                }
            }
            to_request(request, &text)
        }

        /// What the driver says to the question `name`.
        fn driver(&self, name: &str, request: &str) -> String {
            if name.starts_with("harms-") {
                let mut text = String::new();
                let names = request.lines().filter_map(|it| it.strip_prefix("## "));
                let mut names: Vec<&str> = names
                    .filter_map(|it| Some(it.split_once(" in ")?.0))
                    .collect();
                names.dedup();
                if self.script.joins {
                    text.push_str("## 1\npath: unknown\n");
                    for name in names {
                        let _ = writeln!(text, "harm: {name}");
                    }
                    return to_request(request, &text);
                }
                for (number, name) in (1..).zip(names) {
                    let at = (self.script.at)(name);
                    let _ = writeln!(text, "## {number}\nharm: {name}\npath: {at}");
                }
                return to_request(request, &text);
            }
            let Some((check, what)) = name.strip_prefix('x').and_then(|it| it.split_once('-'))
            else {
                return self.weighs(request);
            };
            let check = format!("x{check}");
            if what.starts_with("words") {
                let (tree, app) = (self.tree(), self.names().app);
                let own = format!(
                    "## resolution-{check}-R1-B001 in {app}\ntitle: The page is lost\nfailure: a stop loses it\nrequired: keep it\n{}proof: cut it\nevidence: code {tree}/src/a.rs:1: it drops the tail\nrepair: drop it\n",
                    cases(request, &format!("resolution-{check}-R1-B001"))
                );
                return to_request(request, &own);
            }
            panic!("{name}: {request}")
        }

        /// Answer what the job asked. Whether it asked anything.
        fn answer(&self) -> bool {
            let run = &self.epic.world.run;
            let own = dir(run, 1);
            let stand = standing(run, &own, WORK).expect("read").expect("a stand");
            assert_eq!(stand.held, None);
            for one in &stand.questions {
                let file = epic_snapshot::folder(run).join(&one.file);
                let request = fs::read_to_string(&file).expect("request");
                let answer = self.driver(&one.name, &request);
                take(run, 1, &format!("{WORK}/{}", one.name), &answer).expect("answered");
            }
            !stand.questions.is_empty()
        }

        /// The steps that the resolution filed: each with its operation.
        fn steps(&self) -> Vec<(u16, Step)> {
            let table = self.epic.world.run.table().expect("table");
            let of = |step: Step| {
                let name = repaired_by(&step).first()?.name();
                let number = name.strip_prefix('X')?.split('-').next()?;
                Some((number.parse().ok()?, step))
            };
            let mut all: Vec<(u16, Step)> = table.steps.into_iter().filter_map(of).collect();
            all.sort_by_key(|(number, _)| *number);
            all
        }

        fn set(&self, name: &str, state: StepState, prs: &[String]) {
            let run = &self.epic.world.run;
            let mut table = run.table().expect("table");
            let step = table.get_mut(name).expect("step");
            step.state = state;
            step.mr = prs.to_vec();
            step.head = prs.iter().map(|_| "5ea1ed0".to_owned()).collect();
            run.save_table(&table).expect("table");
            let forge = &self.epic.world.forge;
            for pr in prs.iter().filter(|_| state == StepState::Done) {
                if !forge.state().changes.contains_key(pr) {
                    forge.add_change(pr, "fix", "5ea1ed0");
                    let mut state = forge.state();
                    state.changes.get_mut(pr).expect("a PR").state = ChangeState::Merged;
                }
            }
        }

        /// The PR of `step`, which makes operation `number`.
        fn own_pr(&self, number: u16, step: &Step) -> String {
            self.pr(&repaired_by(step)[0].project, 100 + u32::from(number))
        }

        /// Let the children go on. Whether one did.
        fn land(&self) -> bool {
            let mut went = false;
            for (number, step) in self.steps() {
                if step.state != StepState::Todo {
                    continue;
                }
                let pr = self.own_pr(number, &step);
                match (self.script.lands)(number) {
                    Lands::Merged => self.set(&step.name, StepState::Done, &[pr]),
                    Lands::There => {
                        self.set(&step.name, StepState::Done, std::slice::from_ref(&pr));
                        let run = &self.epic.world.run;
                        let mut table = run.table().expect("table");
                        let step = table.get_mut(&step.name).expect("step");
                        step.mr.clear();
                        step.head.clear();
                        step.note = already_done::noted(&step.note, &pr);
                        run.save_table(&table).expect("table");
                    }
                    Lands::Reworded => {
                        self.set(&step.name, StepState::Done, std::slice::from_ref(&pr));
                        self.set(&step.name, StepState::Done, &[]);
                        let text = r#"{"title":"a","description":"b"}"#;
                        let one = format!(
                            r#"{{"entries":[{{"step":"{}","pr":"{pr}","before":{text},"state":{{"replaced":{text}}}}}]}}"#,
                            step.name
                        );
                        let folder = epic_snapshot::folder(&self.epic.world.run);
                        fs::write(folder.with_file_name("own-texts.json"), one).expect("texts");
                    }
                    Lands::Dropped => self.set(&step.name, StepState::Dropped, &[]),
                    Lands::Unapproved => {
                        self.epic.world.forge.add_change(&pr, "fix", "5ea1ed0");
                        self.set(&step.name, StepState::Agreed, std::slice::from_ref(&pr));
                        owed(self, &pr, true);
                        let run = &self.epic.world.run;
                        let mut rows = run.waiting().expect("rows");
                        rows.push(waits(&pr, &step.name));
                        run.save_waiting(&rows).expect("rows");
                    }
                }
                went = true;
            }
            went
        }

        /// Go on until nothing changes any more.
        fn play(&self) {
            for _ in 0..80 {
                let lines = self.job().expect("grand-resolve").lines;
                assert!(!lines.iter().any(|it| it.starts_with("held")), "{lines:?}");
                let (answered, landed) = (self.answer(), self.land());
                if !answered && !landed {
                    return;
                }
                assert!(self.has_work(), "after {lines:?}");
            }
            panic!("it never ends: {:?}", self.state());
        }

        fn has_work(&self) -> bool {
            has_work(&self.epic.world.run).expect("read")
        }

        /// The operations of the series `name`, each with whether it did what it had to.
        fn went(&self, name: &str) -> Vec<(Choice, &'static str)> {
            let all = self.series(name).operations;
            let word = |it: &Option<Outcome>| match it {
                None => "open",
                Some(Outcome::Unlanded(_)) => "unlanded",
                Some(Outcome::Done) => "done",
                Some(Outcome::Failed(_)) => "failed",
                Some(Outcome::Harmful(_)) => "harmful",
                Some(Outcome::Documented(_)) => "told",
            };
            all.iter()
                .map(|it| (it.choice, word(&it.outcome)))
                .collect()
        }

        /// Where people are told of what the series `name` leaves.
        fn told(&self, name: &str) -> Vec<Write> {
            match self.series(name).operations.pop().and_then(|it| it.outcome) {
                Some(Outcome::Documented(all)) => all,
                other => panic!("{other:?}"),
            }
        }

        /// What the operator is told of `defect`, which cycle 1 found in `project` and
        /// `checks` were of.
        fn became(
            &self,
            (defect, project): (&str, &str),
            private: bool,
            checks: &[Verified],
        ) -> String {
            let run = &self.epic.world.run;
            let finding = |number, defect: &str, first| Finding {
                number,
                defect: ItemId::new(defect).expect("item"),
                first,
                severity: Severity::Blocking,
                private,
                told: None,
            };
            let found = Findings {
                review: None,
                place: Place {
                    subject: run.epic(),
                    unit: Unit::Epic { cycle: 1 },
                    round: 1,
                },
                project: project.to_owned(),
                revisions: self.revisions(),
                // The second is the same defect, found again.
                findings: vec![
                    finding(1, defect, None),
                    finding(2, "C2-R1-B009", Some(ItemId::new(defect).expect("item"))),
                ],
            };
            let table = run.table().expect("table");
            let ledger = ledger(run).expect("the ledger");
            let mut lines = traced(&[found], &table, checks, &ledger).expect("traced");
            let after = |line: &str| line.split_once("; then ").map(|(_, it)| it.to_owned());
            assert_eq!(after(&lines[0]), after(&lines[1]));
            lines.remove(0)
        }

        /// How often each kind of call was launched.
        fn calls(&self) -> BTreeMap<String, usize> {
            let mut all = BTreeMap::new();
            for name in self.launched.lock().expect("launched").iter() {
                *all.entry(name.clone()).or_default() += 1;
            }
            all
        }

        /// The issues that were made, with their texts.
        fn issues(&self) -> Vec<(String, String)> {
            let issues = self.epic.world.forge.state().issues.clone();
            let made = issues.into_iter().filter(|(name, _)| {
                let number = name.rsplit_once('#').map(|(_, it)| it.len());
                number.is_some_and(|it| it > 2)
            });
            made.map(|(name, it)| (name, format!("{}\n{}", it.title, it.body)))
                .collect()
        }
    }

    /// Keep `snapshot` and its map in the folder `cycle`, whose texts are its `own`.
    fn write_cycle(cycle: &Path, snapshot: &Snapshot, own: impl Fn(&str) -> String) {
        let text = write(snapshot).expect("text");
        let id = Digest::of(&text);
        fs::write(cycle.join("snapshot.json"), text).expect("snapshot");
        fs::write(cycle.join("snapshot.id"), format!("{id}\n")).expect("id");
        let judged = own(&judged(snapshot, &id, Status::Satisfied));
        // The driver put into the map what a later comment on the epic decided.
        let mut judged: Judged = serde_json::from_str(&judged).expect("answers");
        let mut all = judged.ledger.obligations.iter_mut();
        let exit = all.find(|it| it.id.ends_with("exit-1")).expect("the exit");
        exit.requirement.push_str(DECIDED);
        let judged = serde_json::to_string(&judged).expect("answers");
        let map = judged_map(&judged, snapshot, &id, &cycle.join("trees")).expect("a map");
        fs::write(cycle.join(MAP), write(&map).expect("text")).expect("map");
    }

    /// Freeze cycle 1 of an epic of two projects in `folder`, with its map.
    fn freeze(folder: &Path, n: &Names) -> Snapshot {
        let (snapshot, _) = frozen(folder);
        let own = |text: &str| {
            text.replace("a/app#1", "THE-EPIC")
                .replace("a/app", n.app)
                .replace("a~app", &n.app.replace('/', "~"))
                .replace("THE-EPIC", n.epic)
        };
        let cycle = folder.join("cycle-1");
        let mut snapshot: Snapshot = {
            let text = own(&serde_json::to_string(&snapshot).expect("text"));
            serde_json::from_str(&text).expect("a snapshot")
        };
        let other = folder.join("other");
        let mut lib = frozen(&other).0.revisions.remove(0);
        n.lib.clone_into(&mut lib.project);
        let trees = cycle.join("trees");
        let app = trees.join(snapshot.revisions[0].tree());
        if !app.exists() {
            fs::rename(trees.join("a~app@main"), &app).expect("the tree");
        }
        let its = other.join("cycle-1/trees/a~app@main");
        fs::rename(its, trees.join(lib.tree())).expect("the other tree");
        snapshot.revisions.push(lib);
        "One".clone_into(&mut snapshot.gathered.changes[0].description);
        write_cycle(&cycle, &snapshot, own);
        let again: Snapshot = {
            let text = fs::read_to_string(cycle.join("snapshot.json")).expect("text");
            read("snapshot.json", &text).expect("a snapshot")
        };
        assert_eq!(again.id(), snapshot.id());
        snapshot
    }

    const LOST: &str = "a page is lost";
    /// What stands in the map of a criterion, and not in the epic's text.
    const DECIDED: &str = " It was decided since: at once.";

    /// Acceptance 1 of #9568, with the inventory frozen once.
    #[test]
    fn each_remedy_ends_a_harm() {
        for (at, choice) in Choice::REMEDIES.into_iter().enumerate() {
            for kind in KINDS {
                let mut script = Script::new();
                let word = choice.word();
                script.wants = Box::new(move |_, _| word);
                let play = Play::new(kind, script);
                assert!(position(&play.epic.world.run).expect("read").is_some());
                let n = play.names();
                if choice == Choice::Revert {
                    landed(&play, &[(play.pr(n.app, 11), "s1")]);
                }
                let play = play.harm("late-1-R1-B001", &[n.app], LOST);
                play.play();
                assert_eq!(play.went("h1"), [(choice, "done")]);
                assert_eq!(play.series("h1").spent.len(), at + 1);
                assert!(play.state().is_over());
                assert_eq!(play.steps().len(), 1);
                let line = play.became(("late-1-R1-B001", n.app), false, &[]);
                let then = format!(
                    ": no repair in a cycle; then `{choice}` in the resolution: {}, ",
                    play.steps()[0].1.name
                );
                assert!(
                    line.contains(&then) && line.ends_with("; checked: it holds"),
                    "{line}"
                );
                let other = play.became(("late-1-R1-B001", n.lib), false, &[]);
                assert!(other.ends_with(" C1-R1-F1: no repair"), "{other}");
                let account = play.state().account();
                assert!(account.left.is_empty() && account.open.is_empty());
            }
        }
    }

    /// #10608: whoever weighs or checks is out for two looks. The job waits, and the harm
    /// ends as it does without an outage.
    #[test]
    fn the_resolution_waits_for_its_reviewers() {
        for kind in KINDS {
            let play = Play::new(kind, Script::new());
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            *play.away.lock().expect("away") = 12;
            play.play();
            assert_eq!(play.went("h1"), [(Choice::Repair, "done")]);
            assert_eq!(play.series("h1").spent.len(), 1);
        }
    }

    /// The PRs that the epic landed: each with its step.
    fn landed(play: &Play, all: &[(String, &str)]) {
        let own = all.iter().map(|(pr, step)| Landing {
            pr: pr.clone(),
            step: (*step).to_owned(),
            branch: "main".to_owned(),
            how: How::Unseen,
            reviewed: None,
            head: None,
            before: Some(HEAD.to_owned()),
            last: Some(HEAD.to_owned()),
            sure: Sure::Attributed,
            within: None,
            identity: None,
            undo: None,
            paths: Paths::of(&[], false),
            text: None,
            left: Vec::new(),
        });
        let landed = Landed {
            landings: own.collect(),
            ..Landed::default()
        };
        fs::write(play.epic.world.run.path("landed"), landed.render()).expect("landed");
    }

    /// Acceptance 3: a failed repair that changed something is on record, and the next
    /// choice follows it, never the same.
    #[test]
    fn a_failed_repair_is_followed_by_the_next_choice() {
        for kind in KINDS {
            let mut script = Script::new();
            script.says = Box::new(|number| if number == 1 { FAILS } else { GOOD });
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            play.play();
            let went = [(Choice::Repair, "failed"), (Choice::Smaller, "done")];
            assert_eq!(play.went("h1"), went);
            let line = play.became(("late-1-R1-B001", n.app), false, &[]);
            let last = "then `smaller` in the resolution: ";
            assert!(
                line.contains(last) && line.ends_with("; checked: it holds"),
                "{line}"
            );
            // Also behind a repair of the cycle that failed its check.
            let mut own = Step::new("b9", StepKind::Issue, Some(&format!("{}#9", n.app)));
            "repairs C1-R1-F1".clone_into(&mut own.note);
            let run = &play.epic.world.run;
            let mut table = run.table().expect("table");
            table.steps.push(own);
            run.save_table(&table).expect("saved");
            let check = Verified {
                noted: Vec::new(),
                place: Place {
                    subject: run.epic(),
                    unit: Unit::Repairs {
                        cycle: 1,
                        check: "repairs".to_owned(),
                    },
                    round: 1,
                },
                revisions: Vec::new(),
                repairs: Vec::new(),
                conditions: vec![Condition {
                    finding: format!("{} C1-R1-F1", n.app).parse().expect("a name"),
                    step: "b9".to_owned(),
                    done: false,
                    why: "it is lost still".to_owned(),
                }],
                new: New::default(),
                left: Vec::new(),
            };
            let line = play.became(("late-1-R1-B001", n.app), false, &[check]);
            let failed = format!(
                ": b9, {}#9, todo; checked: it doesn't hold: it is lost still; {last}",
                n.app
            );
            assert!(
                line.contains(&failed) && line.ends_with("; checked: it holds"),
                "{line}"
            );
            let first = play.own_pr(1, &play.steps()[0].1);
            assert_eq!(play.series("h1").operations[0].prs, [first]);
            // The next question tells what was done, and shows the code with it.
            let read = play.read.lock().expect("read").clone();
            let of = |own: &str| read.iter().find(|(name, _)| name.contains(own));
            // Each reads the code as it is then, and a check starts where its question was.
            for (name, own) in ["h1-1-", "x1", "h1-2-", "x2"].map(|it| (it, of(it))) {
                assert!(own.expect(name).1.ends_with("frozen/trees"), "{name}");
            }
            let froze = play.froze.lock().expect("froze").clone();
            assert_eq!(froze.len(), 5, "with the inventory");
            for one in play.series("h1").operations {
                assert_ne!(one.read, []);
                let own = format!("x{}/frozen", one.number);
                let since = froze
                    .iter()
                    .find(|(dir, _)| dir.ends_with(&own) || dir.to_string_lossy().ends_with(&own));
                assert_eq!(since.map(|(_, it)| it), Some(&one.read), "{froze:?}");
            }
            let text = play.series("h1").history();
            assert!(text.contains("repair"), "{text}");
            assert!(!play.has_work());
            let before = play.calls();
            assert!(
                play.job()
                    .expect("again")
                    .lines
                    .contains(&"done".to_owned())
            );
            assert_eq!(play.calls(), before);
        }
    }

    /// Acceptance 4: the revert takes along what was built on the change.
    #[test]
    fn a_revert_names_its_dependents_in_each_project() {
        for kind in KINDS {
            let mut script = Script::new();
            script.wants = Box::new(|_, _| "revert");
            let play = Play::new(kind, script);
            let n = play.names();
            let run = &play.epic.world.run;
            let mut table = run.table().expect("table");
            for step in &mut table.steps {
                step.state = StepState::Done;
            }
            table.steps[1].blocked_by = vec!["s1".to_owned()];
            run.save_table(&table).expect("table");
            let (own, below) = (play.pr(n.app, 11), play.pr(n.lib, 12));
            landed(&play, &[(own.clone(), "s1"), (below.clone(), "s2")]);
            let play = play.harm("late-1-R1-B001", &[n.app, n.lib], LOST);
            play.play();
            assert_eq!(play.went("h1"), [(Choice::Revert, "done")]);
            let steps = play.steps();
            let of = |project: &str| {
                let mut all = steps.iter().map(|(_, it)| it);
                let own = all.find(|it| repaired_by(it)[0].project == project);
                own.expect("a child").clone()
            };
            assert_eq!(steps.len(), 2);
            assert_eq!(of(n.app).blocked_by, [of(n.lib).name]);
            for (project, other) in [(n.app, n.lib), (n.lib, n.app)] {
                let line = play.became(("late-1-R1-B001", project), false, &[]);
                let (own, other) = (of(project).issue, of(other).issue);
                assert!(line.contains(&own.expect("an issue")), "{line}");
                assert!(!line.contains(&other.expect("an issue")), "{line}");
            }
            for (name, body) in play.issues() {
                let (is, other) = if name.starts_with(n.app) {
                    (&own, &below)
                } else {
                    (&below, &own)
                };
                assert!(body.contains(&format!("Take back: {is}")), "{name}: {body}");
                assert!(!body.contains(other.as_str()), "{name}: {body}");
                // The check's words are for the whole epic.
                assert!(!body.contains(LOST), "{name}: {body}");
            }
        }
    }

    /// Acceptance 5 and 13: what needs an approval is taken back at once, and an
    /// approval that comes later lands nothing.
    #[test]
    fn an_unapproved_remedy_is_taken_back() {
        for kind in KINDS {
            let mut script = Script::new();
            script.lands = Box::new(|number| {
                if number == 1 {
                    Lands::Unapproved
                } else {
                    Lands::Merged
                }
            });
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            // The row has the remedy's PR, so another step's transfer isn't asked.
            let other = play.epic.world.run.step_dir("s1").expect("its folder");
            fs::create_dir_all(&other).expect("folder");
            fs::write(other.join(TRANSFER_FILE), "{").expect("a damaged transfer");
            // The forge closes the PR, and its answer is lost.
            let lost = "close_change".to_owned();
            play.epic.world.forge.state().lost_answers.insert(lost);
            play.play();
            let went = [(Choice::Repair, "unlanded"), (Choice::Smaller, "done")];
            assert_eq!(play.went("h1"), went);
            let (_, step) = play.steps().remove(0);
            assert_eq!(step.state, StepState::Dropped);
            assert_eq!(play.epic.world.run.waiting(), Ok(Vec::new()));
            let pr = play.own_pr(1, &step);
            let state = play.epic.world.forge.state().changes[&pr].state;
            assert_eq!(state, ChangeState::Closed);
        }
    }

    /// B682: a remedy that is taken back leaves none of its PRs open, also none that only a
    /// reservation or an earlier round tells of, and another step's as it is.
    #[test]
    fn a_remedy_is_taken_back_with_every_pr_that_is_its_own() {
        for kind in KINDS {
            let mut script = Script::new();
            script.lands = Box::new(|number| {
                if number == 1 {
                    Lands::Unapproved
                } else {
                    Lands::Merged
                }
            });
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            while !play.land() {
                play.job().expect("grand-resolve");
                play.answer();
            }
            let (_, step) = play.steps().remove(0);
            let run = &play.epic.world.run;
            let forge = &play.epic.world.forge;
            let issue = step.issue.clone().expect("an issue");
            let number = issue.rsplit('#').next().expect("a number");
            let [others, held, read, given, sent] =
                [71, 72, 73, 74, 75].map(|it| play.pr(n.app, it));
            for (pr, name) in [(&others, "theirs"), (&held, "held"), (&read, "read")] {
                forge.add_change(pr, &format!("{number}-{name}"), &"b".repeat(40));
                let mut state = forge.state();
                let change = state.changes.get_mut(pr).expect("a PR");
                change.description = format!("part of {issue}");
                drop(state);
            }
            for pr in [&given, &sent] {
                forge.add_change(pr, "x", &"b".repeat(40));
            }
            let mut table = run.table().expect("table");
            table.get_mut("s1").expect("another step").mr = vec![others.clone()];
            run.save_table(&table).expect("table");
            let dir = run.step_dir(&step.name).expect("its folder");
            let reserved = format!("2027-01-01T00:00:00Z\t{others},{held}\n");
            fs::write(dir.join("round-1"), reserved).expect("a reservation");
            review_of(run, &step.name, &[&others, &read, &given]);
            let state = |pr: &String| forge.state().changes[pr].state;
            let headings = HEADINGS.map(|it| format!("## {it}\nnone\n")).concat();
            let hands_over = |step: &str| {
                let made = Transfer::new(
                    ("run", step, "an owner"),
                    vec![(sent.clone(), "b".repeat(40), "main".to_owned())],
                    Vec::new(),
                    "",
                    &headings,
                );
                let made = serde_json::to_string(&made.expect("transfer")).expect("text");
                let dir = run.step_dir(step).expect("its folder");
                fs::write(dir.join(TRANSFER_FILE), made).expect("transfer");
            };
            hands_over(&step.name);
            // While another step's review or owner has one too, nobody can tell whose it is.
            for (both, is_sent) in [(&read, false), (&sent, false), (&sent, true)] {
                let s1 = run.step_dir("s1").expect("its folder");
                if is_sent {
                    fs::remove_dir_all(child_rounds::folder(&s1, 1)).expect("gone");
                    hands_over("s1");
                } else {
                    review_of(run, "s1", &[both]);
                }
                let waits = play.job().expect("grand-resolve");
                let why = &waits.lines[0];
                assert_eq!(waits.code, 1);
                assert!(why.contains(both) && why.contains("step s1's"), "{why}");
                assert_eq!([&held, &read, &sent].map(state), [ChangeState::Open; 3]);
            }
            let theirs = run.step_dir("s1").expect("its folder").join(TRANSFER_FILE);
            fs::remove_file(theirs).expect("gone");
            play.job().expect("grand-resolve");
            // The review was given another step's PR, and one that nothing shows to be its own.
            assert_eq!([&others, &given].map(state), [ChangeState::Open; 2]);
            assert_eq!([&held, &read, &sent].map(state), [ChangeState::Closed; 3]);
        }
    }

    /// A child that ended without a PR changes nothing, and needs no check.
    #[test]
    fn a_remedy_that_lands_nothing_is_passed_over() {
        let mut script = Script::new();
        script.lands = Box::new(|number| {
            if number < 3 {
                Lands::Dropped
            } else {
                Lands::Merged
            }
        });
        let play = Play::new(ForgeKind::GitLab, script).harm("late-1-R1-B001", &["g/app"], LOST);
        play.play();
        let went = [
            (Choice::Repair, "unlanded"),
            (Choice::Smaller, "unlanded"),
            (Choice::Off, "done"),
        ];
        assert_eq!(play.went("h1"), went);
    }

    /// One that replaced what a landed PR says has no PR of its own, and is checked all the
    /// same (#10685).
    #[test]
    fn a_remedy_of_a_landed_prs_words_is_checked() {
        for kind in KINDS {
            let mut script = Script::new();
            script.lands = Box::new(|_| Lands::Reworded);
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            play.play();
            assert_eq!(play.went("h1"), [(Choice::Repair, "done")]);
        }
    }

    /// A note for the docs isn't written by other words of a landed PR (#10685).
    #[test]
    fn a_note_isnt_written_by_a_landed_prs_words() {
        for kind in KINDS {
            let mut script = Script::new();
            script.wants = Box::new(|_, _| "");
            script.lands = Box::new(|_| Lands::Reworded);
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            first_child(&play);
            assert!(play.land());
            play.job().expect("grand-resolve");
            let told = play.told("h1");
            assert!(
                told.iter()
                    .all(|it| it.means != Means::Docs || it.there.is_err())
            );
        }
    }

    /// A remedy that merged before it could be taken back counts.
    #[test]
    fn a_remedy_that_merged_meanwhile_is_checked() {
        for kind in KINDS {
            let mut script = Script::new();
            script.lands = Box::new(|_| Lands::Unapproved);
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            while !play.land() {
                play.job().expect("grand-resolve");
                play.answer();
            }
            let (_, step) = play.steps().remove(0);
            let pr = play.own_pr(1, &step);
            let forge = &play.epic.world.forge;
            forge.state().changes.get_mut(&pr).expect("a PR").state = ChangeState::Merged;
            play.job().expect("grand-resolve");
            assert_eq!(play.went("h1"), [(Choice::Repair, "open")]);
            assert_eq!(play.steps()[0].1.state, StepState::Agreed);
            play.epic.world.run.save_waiting(&[]).expect("rows");
            assert!(!play.has_work(), "its landing goes on");
            play.set(&step.name, StepState::Done, &[pr]);
            play.play();
            assert_eq!(play.went("h1"), [(Choice::Repair, "done")]);
        }
    }

    /// The same harm, which a lost review left, gets no second issue.
    #[test]
    fn a_harm_that_a_lost_review_told_is_told_there() {
        for kind in KINDS {
            let mut script = Script::new();
            script.wants = Box::new(|_, _| "");
            let play = Play::new(kind, script);
            let (n, run) = (play.names(), &play.epic.world.run);
            in_review(run, 3);
            holds(&play.epic);
            let (there, other) = (format!("{}#70", n.app), format!("{}#71", n.app));
            let marked =
                |name: &str| format!("It stops.\n\n<!-- larch:epic-left X4 in {name} -->\n");
            let forge = &play.epic.world.forge;
            forge.add_issue(&other, "The page stops", &marked("o/other#1"));
            let body = marked(&format!("{}, review 2", run.epic()));
            forge.add_issue(&there, "The page stops", &body);
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            let before = play.issues().len();
            play.play();
            // The question told its title.
            let (mut dirs, mut asked) = (
                vec![epic_snapshot::folder(&play.epic.world.run)],
                String::new(),
            );
            while let Some(dir) = dirs.pop() {
                for one in fs::read_dir(dir).expect("a folder") {
                    let path = one.expect("an entry").path();
                    if path.is_dir() {
                        dirs.push(path);
                    } else {
                        asked.push_str(&fs::read_to_string(path).unwrap_or_default());
                    }
                }
            }
            assert!(asked.contains(&format!("- {there}: The page stops")));
            assert!(!asked.contains(&other));
            assert_eq!(play.told("h1")[0].there, Ok(there));
            // The child alone that writes the note.
            assert_eq!(play.issues().len(), before + 1);
        }
    }

    /// Acceptance 6: nothing is worth it, so people are told, and the final report
    /// can say where.
    #[test]
    fn a_harm_that_is_left_is_told() {
        for kind in KINDS {
            let mut script = Script::new();
            script.wants = Box::new(|_, _| "");
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            play.play();
            assert_eq!(play.went("h1"), [(Choice::Document, "told")]);
            let account = play.state().account();
            let [left] = &account.left[..] else {
                panic!("{account:?}");
            };
            assert_eq!(
                (left.name.as_str(), &*left.project),
                ("late-1-R1-B001", n.app)
            );
            assert!(!left.unmet.is_empty(), "{left:?}");
            assert_eq!(left.told.len(), 2, "{left:?}");
            let told = play.told("h1");
            let means: Vec<Means> = told.iter().map(|it| it.means).collect();
            assert_eq!(means, [Means::Issue, Means::Docs]);
            let issue = told[0].there.clone().expect("an issue");
            let all = play.issues();
            let (_, body) = all
                .iter()
                .find(|(it, _)| *it == issue)
                .expect("it is there");
            for part in [
                "ask twice",
                "exit:1",
                "`late-1-R1-B001`, blocking, the harm itself",
                "`repair`: passed over as worse\n",
            ] {
                assert!(body.contains(part), "{part}: {body}");
            }
            // What the three said is for the whole epic.
            assert!(!body.contains("by driver") && !body.contains("it stops\n\nWhat"));
            let docs = play.own_pr(1, &play.steps()[0].1);
            assert_eq!(told[1].there, Ok(docs));
            // One for the harm and one for the child that writes the note.
            assert_eq!(all.len(), 2);
            let of_epic = play.epic.world.run.table().expect("table");
            assert!(
                of_epic
                    .steps
                    .iter()
                    .all(|it| it.issue.as_ref() != Some(&issue))
            );
        }
    }

    /// The issue of a harm that is left is written like that of a repair.
    #[test]
    fn the_issue_of_a_left_harm_is_written_like_a_repairs() {
        let mut script = Script::new();
        script.wants = Box::new(|_, all| if all.len() > 4 { "repair" } else { "" });
        script.says = Box::new(|_| Said {
            why: ": /tmp/implement-epic/acme-app-5-20270101T105424Z-7074/steps/b2/a.rs drops the page",
            ..FAILS
        });
        let mut play = Play::new(ForgeKind::GitHub, script);
        is_alone(&mut play);
        let n = play.names();
        let play = play.harm("late-1-R1-B001", &[n.app], LOST);
        play.play();
        let went = [(Choice::Repair, "failed"), (Choice::Document, "told")];
        assert_eq!(play.went("h1"), went);
        let issue = play.told("h1")[0].there.clone().expect("an issue");
        let all = play.issues();
        let (_, body) = all.iter().find(|(it, _)| *it == issue).expect("there");
        assert!(body.contains("drops the page"), "{body}");
        assert!(!body.contains("20270101T105424Z"), "{body}");
    }

    /// What a check says of a remedy counts for how the harm is told.
    #[test]
    fn a_check_of_a_remedy_decides_how_its_harm_is_told() {
        for kind in KINDS {
            let mut script = Script::new();
            script.wants = Box::new(|_, all| if all.len() > 4 { "repair" } else { "" });
            script.says = Box::new(|_| Said {
                why: ": an attacker gets the token",
                ..FAILS
            });
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            play.play();
            assert!(play.series("h1").harm.open[0].unworded);
            let means: Vec<Means> = play.told("h1").iter().map(|it| it.means).collect();
            assert_eq!(means, [Means::Private]);
        }
    }

    /// What the last cycle's check said goes to whoever chooses a remedy, and to whoever
    /// checks it.
    #[test]
    fn the_last_check_of_a_cycle_is_heard_by_choice_and_check() {
        let mut script = Script::new();
        script.says = Box::new(|number| if number == 1 { FAILS } else { GOOD });
        let play = Play::new(ForgeKind::GitHub, script);
        let n = play.names();
        let play = play.harm("late-1-R1-B001", &[n.app], LOST);
        let step = first_child(&play);
        falls_short(&play);
        let own = play.own_pr(1, &step);
        play.set(&step.name, StepState::Done, &[own]);
        while play.went("h1").len() < 2 {
            play.job().expect("grand-resolve");
            play.answer();
        }
        let of_epic = epic_snapshot::folder(&play.epic.world.run);
        let place = unit_name(&operation(&play.epic.world.run.epic(), 1).unit);
        let text = fs::read_to_string(of_epic.join(place).join(OWING)).expect("what it reads");
        let owing: Owing = read("it", &text).expect("a record");
        let said = format!("{:?}", owing.repairs().expect("repairs").answers[0]);
        assert!(said.contains("it is still lost"), "{said}");
        let asked = requests(&dir(&play.epic.world.run, 1));
        let second = asked.iter().find(|it| it.contains("operation 1"));
        let second = second.expect("the second choice");
        assert!(second.contains("\n> it is still lost\n"), "{second}");
    }

    /// The text of each question to the driver in `dir`.
    fn requests(dir: &Path) -> Vec<String> {
        let all = fs::read_dir(dir).expect("the folder");
        let all = all.map(|it| it.expect("a file").path());
        let all = all.filter(|it| it.to_string_lossy().contains("request-"));
        all.map(|it| fs::read_to_string(it).expect("text"))
            .collect()
    }

    /// People of another project read which criteria stay unmet, and not of which epic.
    #[test]
    fn a_harm_left_in_another_project_names_no_epic() {
        for kind in KINDS {
            let begun = || {
                let mut script = Script::new();
                script.wants = Box::new(|_, _| "");
                let play = Play::new(kind, script);
                let n = play.names();
                assert!(!n.epic.starts_with(n.lib), "{}", n.epic);
                (play.harm("late-1-R1-B001", &[n.lib], LOST), n)
            };
            let (play, n) = begun();
            play.play();
            let issue = play.told("h1")[0].there.clone().expect("an issue");
            let all = play.issues();
            let (_, body) = all.iter().find(|(it, _)| *it == issue).expect("there");
            assert!(body.contains("\n- `exit:1`\n"), "{body}");
            assert!(!body.contains(n.epic), "{body}");
            // One that an earlier larch made, whose answer was lost, is that issue too.
            let old = body.replace(&epic_mark(n.epic, n.lib), n.epic);
            assert_ne!(old, *body);
            let (play, _) = begun();
            let there = format!("{}#70", n.lib);
            play.epic
                .world
                .forge
                .add_issue(&there, "The page stops", &old);
            play.play();
            assert_eq!(play.told("h1")[0].there, Ok(there));
        }
    }

    /// The text of a private harm stays on this machine, whatever is done about it.
    #[test]
    fn a_private_harm_reaches_no_public_place() {
        for kind in KINDS {
            for leaves in [false, true] {
                let mut script = Script::new();
                script.wants = Box::new(move |_, _| if leaves { "" } else { "repair" });
                let play = Play::new(kind, script);
                let n = play.names();
                let mut play = play.harm("late-1-R1-B001", &[n.app], "the token is shown");
                play.harms[0].private = true;
                play.play();
                for (name, body) in play.issues() {
                    assert!(!body.contains("token is shown"), "{name}: {body}");
                    assert!(!body.contains("the page of"), "{name}: {body}");
                    assert!(!body.contains("ask twice"), "{name}: {body}");
                }
                let line = play.became(("late-1-R1-B001", n.app), true, &[]);
                let end = if leaves {
                    "no repair in a cycle; it stays, as told below"
                } else {
                    "; checked: it holds"
                };
                assert!(
                    line.contains(" (private): ") && line.ends_with(end),
                    "{line}"
                );
                if leaves {
                    assert_eq!(play.issues(), []);
                    let left = &play.state().account().left[0];
                    assert!(left.private && left.what.is_none(), "{left:?}");
                    let write = play.told("h1").remove(0);
                    assert_eq!(write.means, Means::Private);
                    let told = write.there.expect("a file");
                    assert!(
                        told.contains("left-x1-") && !told.contains("/Users"),
                        "{told}"
                    );
                }
            }
        }
    }

    /// #10618: a private harm stays open while its text is on another machine. Nothing
    /// says that it was told, and it goes on once the text is there.
    #[test]
    fn a_private_harm_without_its_text_is_not_told() {
        for kind in KINDS {
            let mut script = Script::new();
            script.wants = Box::new(|_, _| "");
            let play = Play::new(kind, script);
            let n = play.names();
            let mut play = play.harm("late-1-R1-B001", &[n.app], "the token is shown");
            play.harms[0].private = true;
            let run = &play.epic.world.run;
            let (path, drain) = (folder(run).join(LEDGER), run.dir.join("draining"));
            // The session winds down once the choice is made, and before it is carried out.
            let is_chosen = || {
                let series = play.state().series.unwrap_or_default();
                let mut all = series.iter().flat_map(|it| &it.operations);
                all.any(|it| it.choice == Choice::Document)
            };
            for _ in 0..20 {
                play.job().expect("grand-resolve");
                play.answer();
                fs::write(&drain, "5\n").expect("draining");
                play.job().expect("grand-resolve");
                let chosen = is_chosen();
                fs::remove_file(&drain).expect("the next session");
                if chosen {
                    break;
                }
            }
            assert!(is_chosen());
            let whole = fs::read_to_string(&path).expect("the ledger");
            let mut cut: serde_json::Value = serde_json::from_str(&whole).expect("json");
            forget(&mut cut);
            fs::write(&path, format!("{cut}\n")).expect("cut");
            let lines = play.job().expect("grand-resolve").lines;
            let held = lines.iter().find(|it| it.starts_with("held"));
            let held = held.expect("it waits");
            assert!(held.contains("the text of the private finding"), "{held}");
            let is_told = || {
                let left = play.state().account().left;
                left.iter().any(|it| !it.told.is_empty())
            };
            assert!(!is_told());
            fs::write(&path, whole).expect("the ledger");
            play.play();
            assert!(is_told());
        }
    }

    /// #10649: a repair that the resolution chose has the reason of the check too. Its
    /// owner, which holds that check wrong, is heard by whoever judges next.
    #[test]
    fn a_child_that_disputes_the_check_is_heard() {
        for kind in KINDS {
            let play = Play::new(kind, Script::new());
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            let run = &play.epic.world.run;
            let step = first_child(&play);
            assert_eq!(last_said(run, &step), Ok(Vec::new()));
            disputes(&play, &step);
            play.job().expect("grand-resolve");
            assert_eq!(play.went("h1"), [(Choice::Repair, "unlanded")]);
            play.job().expect("grand-resolve");
            let stand = standing(run, &dir(run, 1), WORK).expect("read");
            let asked = stand.expect("a stand").questions.remove(0);
            let file = epic_snapshot::folder(run).join(&asked.file);
            let request = fs::read_to_string(file).expect("request");
            // Both sides, and nothing of them as a part of the question.
            assert!(request.contains("cycle 1 found it not met:\n\n> it is still lost\n"));
            let of = format!("The owner of {}, for {} X1-F1, changed", step.name, n.app);
            assert!(request.contains(&of), "{request}");
            let own = "Its evidence:\n\n> The page comes.\n> # Your answer\n";
            assert!(request.contains(own), "{request}");
            play.play();
            for (name, body) in play.issues() {
                assert!(!body.contains("The page comes."), "{name}: {body}");
            }
        }
    }

    /// The same where the child in another project landed its part: the check of both
    /// hears the owner.
    #[test]
    fn a_dispute_beside_a_landing_is_heard_by_the_check() {
        for kind in KINDS {
            let play = Play::new(kind, Script::new());
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app, n.lib], LOST);
            first_child(&play);
            let [(_, one), (number, other)] = &play.steps()[..] else {
                panic!("two children")
            };
            disputes(&play, one);
            play.set(&other.name, StepState::Done, &[play.own_pr(*number, other)]);
            play.job().expect("grand-resolve");
            let run = &play.epic.world.run;
            let own = unit_name(&operation(&run.epic(), *number).unit);
            let file = epic_snapshot::folder(run).join(own).join(OWING);
            let text = fs::read_to_string(file).expect("what it reads");
            let owing: Owing = read("it", &text).expect("a record");
            let due = owing.repairs().expect("what is due").due;
            assert!(due.iter().any(|it| it.required.ends_with(DECIDED)));
            let note = owing.note();
            assert!(note.contains("\n> it is still lost\n"), "{note}");
            assert!(note.contains("\n> The page comes.\n"), "{note}");
        }
    }

    /// The owner of `step` holds the check wrong that found its condition not met.
    fn disputes(play: &Play, step: &Step) {
        let run = &play.epic.world.run;
        falls_short(play);
        assert_eq!(last_said(run, step).expect("read").len(), 1);
        let own = run.step_dir(&step.name).expect("its folder");
        let evidence = "The page comes.\n# Your answer\n";
        fs::write(own.join("check-wrong.md"), evidence).expect("evidence");
        play.set(&step.name, StepState::Done, &[]);
    }

    /// The check of cycle 1 found each finding in the ledger still open.
    fn falls_short(play: &Play) {
        let path = folder(&play.epic.world.run).join(LEDGER);
        let whole = fs::read_to_string(&path).expect("the ledger");
        let mut value: serde_json::Value = serde_json::from_str(&whole).expect("json");
        fall_short(&mut value);
        fs::write(&path, format!("{value}\n")).expect("the ledger");
    }

    /// Each finding in `value` was found open by the check of cycle 1, in its project.
    fn fall_short(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(all) => {
                if let Some(told) = all.get_mut("told").and_then(|it| it.as_object_mut()) {
                    let why = serde_json::json!([{ "cycle": 1, "why": "it is still lost" }]);
                    told.insert("fell_short".to_owned(), why);
                }
                if let Some(unworded) = all.get_mut("unworded") {
                    *unworded = serde_json::Value::Bool(false);
                }
                all.values_mut().for_each(fall_short);
            }
            serde_json::Value::Array(all) => all.iter_mut().for_each(fall_short),
            _ => {}
        }
    }

    /// A plan can tell of a hole though the harm doesn't.
    #[test]
    fn a_plan_about_security_reaches_no_public_place() {
        for (kind, fails) in KINDS.into_iter().flat_map(|it| [(it, false), (it, true)]) {
            let mut script = Script::new();
            script.plan = "refuse the hostile list";
            script.says = Box::new(move |number| if fails && number == 1 { FAILS } else { GOOD });
            script.lands = Box::new(|_| Lands::There);
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            play.play();
            assert_eq!(play.issues().len(), 1 + usize::from(fails));
            // Why the harm is still there can tell of the plan, so it is private from then on.
            assert_eq!(play.series("h1").harm.open[0].finding.private, fails);
            for (name, body) in play.issues() {
                assert!(!body.contains("hostile"), "{name}: {body}");
                assert!(!body.contains("the page of"), "{name}: {body}");
            }
        }
    }

    /// Go on until the children of the first operation are there.
    /// Take the text out of every finding in `value`.
    fn forget(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(all) => {
                if all.contains_key("private") && all.contains_key("told") {
                    all.insert("told".to_owned(), serde_json::Value::Null);
                }
                all.values_mut().for_each(forget);
            }
            serde_json::Value::Array(all) => all.iter_mut().for_each(forget),
            _ => {}
        }
    }

    fn first_child(play: &Play) -> Step {
        while play.steps().is_empty() {
            play.job().expect("grand-resolve");
            play.answer();
        }
        play.steps().remove(0).1
    }

    /// What a child left of its issue is a part of the remedy: nobody checks it, or goes on
    /// to the next choice, before all of it landed.
    #[test]
    fn a_remedy_waits_for_what_its_child_left() {
        let play = Play::new(ForgeKind::GitHub, Script::new());
        let n = play.names();
        let play = play.harm("late-1-R1-B001", &[n.app], LOST);
        let step = first_child(&play);
        play.set(&step.name, StepState::Done, &[play.pr(n.app, 101)]);
        let run = &play.epic.world.run;
        let mut table = run.table().expect("table");
        let mut rest = Step::new("rest", StepKind::Issue, step.issue.as_deref());
        rest.state = StepState::Todo;
        table.steps.push(rest);
        run.save_table(&table).expect("table");
        assert!(!play.has_work());
        play.job().expect("grand-resolve");
        assert!(!play.answer(), "nobody is asked");
        let rest = play.pr(n.app, 102);
        play.set("rest", StepState::Done, std::slice::from_ref(&rest));
        play.play();
        assert_eq!(play.went("h1"), [(Choice::Repair, "done")]);
        assert!(play.series("h1").operations[0].prs.contains(&rest));
    }

    /// Whoever dropped the child: no PR of it lands later, and what landed is checked.
    #[test]
    fn what_a_dropped_child_landed_is_checked_and_the_rest_is_closed() {
        for kind in KINDS {
            for (merged, dropped) in [(0, true), (1, true), (1, false), (2, false)] {
                let play = Play::new(kind, Script::new());
                let n = play.names();
                let play = play.harm("late-1-R1-B001", &[n.app], LOST);
                let step = first_child(&play);
                let prs = [play.pr(n.app, 101), play.pr(n.app, 102)];
                let forge = &play.epic.world.forge;
                for pr in &prs {
                    forge.add_change(pr, "fix", "5ea1ed0");
                }
                if merged > 0 {
                    let pr = &prs[merged - 1];
                    forge.state().changes.get_mut(pr).expect("a PR").state = ChangeState::Merged;
                }
                let state = if dropped {
                    StepState::Dropped
                } else {
                    StepState::Agreed
                };
                play.set(&step.name, state, &prs);
                if !dropped {
                    let run = &play.epic.world.run;
                    let row = waits(&prs[2 - merged], &step.name);
                    run.save_waiting(&[row]).expect("rows");
                }
                play.job().expect("grand-resolve");
                for (at, pr) in prs.iter().enumerate() {
                    let now = forge.state().changes[pr].state;
                    let expected = if at + 1 == merged {
                        ChangeState::Merged
                    } else {
                        ChangeState::Closed
                    };
                    assert_eq!(now, expected, "{pr}");
                }
                assert_eq!(play.steps()[0].1.state, StepState::Dropped);
                assert_eq!(play.epic.world.run.waiting(), Ok(Vec::new()));
                let one = play.series("h1").operations.remove(0);
                if merged == 0 {
                    assert!(matches!(one.outcome, Some(Outcome::Unlanded(_))));
                } else {
                    assert_eq!(one.prs, [prs[merged - 1].clone()]);
                }
            }
        }
    }

    fn waits(pr: &str, step: &str) -> WaitingRow {
        WaitingRow {
            kind: WaitingKind::Approval,
            reference: pr.to_owned(),
            holds: vec![step.to_owned()],
            since: "2026-01-01T00:00:00Z".to_owned(),
            why: "a review".to_owned(),
        }
    }

    /// An approval that is there or that can't be read, and a lift that the operator
    /// gave, end no remedy. A lift without its answer does.
    #[test]
    fn a_remedy_whose_approval_is_there_goes_on() {
        for kind in KINDS {
            let held = ["unread", "broken"];
            let ends = ["no answer", "refused"];
            let goes_on = ["approved", "lifted", "granted"];
            for way in held.into_iter().chain(ends).chain(goes_on) {
                let play = Play::new(kind, Script::new());
                let n = play.names();
                let play = play.harm("late-1-R1-B001", &[n.app], LOST);
                let step = first_child(&play);
                let pr = play.pr(n.app, 101);
                let (run, forge) = (&play.epic.world.run, &play.epic.world.forge);
                forge.add_change(&pr, "fix", HEAD);
                play.set(&step.name, StepState::Agreed, std::slice::from_ref(&pr));
                let mut table = run.table().expect("table");
                table.get_mut(&step.name).expect("step").head = vec![HEAD.to_owned()];
                run.save_table(&table).expect("table");
                run.save_waiting(&[waits(&pr, &step.name)]).expect("rows");
                owed(&play, &pr, way != "approved");
                if ["lifted", "no answer"].contains(&way) {
                    lift(&play, &pr, way == "lifted");
                }
                if way == "unread" {
                    let why = Failure::new(FailureKind::Timeout, "it timed out");
                    let refused = ("approval_owed".to_owned(), [why].into());
                    forge.state().refusals.extend([refused]);
                }
                if way == "broken" {
                    fs::write(run.path("lifts"), [0xff, 0xfe]).expect("lifts");
                }
                if ["refused", "granted"].contains(&way) {
                    asks(&play, (&pr, &step.name), way == "refused");
                }
                let lines = play.job().expect("grand-resolve").lines;
                let is_held = lines.iter().any(|it| it.starts_with("held"));
                assert_eq!(is_held, held.contains(&way), "{way}: {lines:?}");
                let (step, pr) = if ends.contains(&way) {
                    (StepState::Dropped, ChangeState::Closed)
                } else {
                    (StepState::Agreed, forge.state().changes[&pr].state)
                };
                assert_eq!(play.steps()[0].1.state, step, "{way}");
                assert_eq!(pr == ChangeState::Closed, ends.contains(&way));
            }
        }
    }

    /// The run asks for a lift of `pr`, which a standing grant covers unless an earlier
    /// lift `is_refused`.
    fn asks(play: &Play, (pr, step): (&str, &str), is_refused: bool) {
        lift(play, pr, false);
        let run = &play.epic.world.run;
        fs::remove_file(run.path("lifts")).expect("no lift");
        let mut row = waits(pr, step);
        (row.kind, row.reference) = (WaitingKind::Question, "q3".to_owned());
        if is_refused {
            row.why
                .push_str("; not carried from an earlier head: it changed; carry: none");
        }
        let bound = Bound {
            run: run.dir.display().to_string(),
            reference: "q3".to_owned(),
            pr: pr.to_owned(),
            head: HEAD.to_owned(),
            why: row.why.clone(),
            used: "-".to_owned(),
        };
        run.save_waiting(&[row]).expect("rows");
        let own = epic_snapshot::folder(run);
        let dir = own.parent().expect("a folder");
        fs::write(dir.join("bound.tsv"), render_bound(&[bound])).expect("bound");
        let project = play.names().app.to_owned();
        let grant = Grant {
            grant: "g1".to_owned(),
            loop_id: "L1".to_owned(),
            words: format!("lift approvals for {project}"),
            projects: project,
            given: "20261217T000000Z".to_owned(),
            ended: "-".to_owned(),
            by: "-".to_owned(),
        };
        fs::write(dir.join("grants.tsv"), render_grants(&[grant])).expect("grants");
    }

    /// The run's lift of `pr`, with the operator's answer if it `is_there`.
    fn lift(play: &Play, pr: &str, is_there: bool) {
        let run = &play.epic.world.run;
        // The records of the review stay where they are.
        let own = epic_snapshot::folder(run);
        let dir = own.parent().expect("a folder");
        let own = format!("loop\t{}\nloop_id\tL1\n", dir.display());
        run.write("run.tsv", &own).expect("run.tsv");
        let row = format!("{pr}\t{HEAD}\tq1\n");
        run.write("lifts", &row).expect("a lift");
        if is_there {
            let of = run.dir.display().to_string();
            let mut answer = Answered::new(&of, "q1", "lift", "Lift it?");
            "lift".clone_into(&mut answer.grant);
            pr.clone_into(&mut answer.pr);
            HEAD.clone_into(&mut answer.head);
            "20261217T000000Z".clone_into(&mut answer.used);
            fs::write(dir.join("answered.tsv"), render_answered(&[answer])).expect("answered");
        }
    }

    /// Say whether the forge still demands an approval of `pr`.
    fn owed(play: &Play, pr: &str, is_owed: bool) {
        let mut state = play.epic.world.forge.state();
        state.owed.insert(pr.to_owned(), is_owed);
    }

    const HEAD: &str = "5ea1ed05ea1ed05ea1ed05ea1ed05ea1ed05ea1e";

    /// A check that began ends before another one begins.
    #[test]
    fn a_check_that_waits_for_the_driver_is_not_overtaken() {
        let mut script = Script::new();
        script.at = |defect| match defect {
            "late-2-R1-B001" => "g~lib@main/src/a.rs",
            _ => "g~app@main/src/a.rs",
        };
        script.says = Box::new(|number| Said {
            why: "",
            new: if number == 2 { HARMFUL[0] } else { "" },
            ..GOOD
        });
        let play = Play::new(ForgeKind::GitLab, script);
        let n = play.names();
        let play =
            play.harm("late-1-R1-B001", &[n.app], LOST)
                .harm("late-2-R1-B001", &[n.lib], LOST);
        while play.steps().len() < 2 {
            play.job().expect("grand-resolve");
            play.answer();
        }
        let steps = play.steps();
        let done = |at: usize| {
            let (number, step) = &steps[at];
            play.set(&step.name, StepState::Done, &[play.own_pr(*number, step)]);
        };
        // One under review has landed nothing.
        let (number, step) = &steps[0];
        let pr = play.own_pr(*number, step);
        play.epic.world.forge.add_change(&pr, "fix", HEAD);
        play.set(&step.name, StepState::Agreed, std::slice::from_ref(&pr));
        done(1);
        play.job().expect("grand-resolve");
        let owing = epic_snapshot::folder(&play.epic.world.run);
        let owing = Records {
            folder: &owing,
            root: &owing.join(REVIEWS),
            moves: &[],
            epic: &play.epic.world.run.epic(),
        }
        .dir(&operation(&play.epic.world.run.epic(), 2))
        .join(OWING);
        let owing = fs::read_to_string(owing).expect("owing");
        assert!(!owing.contains(&pr), "{owing}");
        done(0);
        play.job().expect("again");
        let began = |of: &str| play.calls().keys().any(|it| it.contains(of));
        assert!(
            began("check x2 ") && !began("check x1 "),
            "{:?}",
            play.calls()
        );
        play.play();
        assert_eq!(play.went("h1"), [(Choice::Repair, "done")]);
        // A later check of late work knows what these found.
        let (run, epic) = (&play.epic.world.run, play.epic.world.run.epic());
        let folder = epic_snapshot::folder(run);
        let records = Records {
            folder: &folder,
            root: &folder.join(REVIEWS),
            moves: &[],
            epic: &epic,
        };
        let known = records.before(Some(&late_place(&epic, 9))).expect("read");
        let known: Vec<String> = known.iter().map(|it| it.place.to_string()).collect();
        assert!(known.iter().any(|it| it.contains("x2")), "{known:?}");
    }

    /// A child waits for one of another project. Nobody can land that one, so the other
    /// ends too, and the next choice follows.
    #[test]
    fn what_waits_for_a_dropped_child_ends_with_it() {
        for kind in KINDS {
            for landed_first in [false, true] {
                let mut script = Script::new();
                script.wants = Box::new(|_, options| {
                    let is_there = options.iter().any(|it| it == "revert");
                    if is_there { "revert" } else { "" }
                });
                let play = Play::new(kind, script);
                let n = play.names();
                let below = play.pr(n.lib, 12);
                landed(&play, &[(play.pr(n.app, 11), "s1"), (below, "s2")]);
                let play = play.harm("late-1-R1-B001", &[n.app, n.lib], LOST);
                first_child(&play);
                let steps = play.steps();
                let waits = |it: &&(u16, Step)| !it.1.blocked_by.is_empty();
                let waiting = steps.iter().find(waits).expect("one waits").1.clone();
                let first = steps
                    .iter()
                    .find(|it| !waits(it))
                    .expect("a first")
                    .1
                    .clone();
                assert_eq!(waiting.blocked_by, std::slice::from_ref(&first.name));
                let pr = play.pr(n.lib, 101);
                let own = std::slice::from_ref(&pr);
                if landed_first {
                    play.epic.world.forge.add_change(&pr, "fix", HEAD);
                    let mut state = play.epic.world.forge.state();
                    state.changes.get_mut(&pr).expect("a PR").state = ChangeState::Merged;
                }
                let prs = if landed_first { own } else { &[] };
                play.set(&first.name, StepState::Dropped, prs);
                assert!(play.has_work());
                play.job().expect("grand-resolve");
                let table = play.epic.world.run.table().expect("table");
                let now = table.get(&waiting.name).expect("a step").state;
                assert_eq!(now, StepState::Dropped);
                let one = play.series("h1").operations.remove(0);
                if landed_first {
                    assert_eq!(one.prs, own);
                } else {
                    assert!(matches!(one.outcome, Some(Outcome::Unlanded(_))));
                }
                play.play();
                assert!(play.state().is_over());
            }
        }
    }

    /// A harm turns out to be private while a public child writes its note: that one ends.
    #[test]
    fn a_note_that_became_private_ends_its_public_child() {
        for kind in KINDS {
            let mut script = Script::new();
            script.wants = Box::new(|_, _| "");
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            let step = first_child(&play);
            let pr = play.pr(n.app, 101);
            let forge = &play.epic.world.forge;
            forge.add_change(&pr, "docs", HEAD);
            // Its owner opened the PR, and the state doesn't have it yet.
            play.set(&step.name, StepState::Doing, &[]);
            let headings = HEADINGS
                .map(|it| {
                    format!(
                        "## {it}
none
"
                    )
                })
                .concat();
            let made = Transfer::new(
                ("run", &step.name, "an owner"),
                vec![(pr.clone(), HEAD.to_owned(), "main".to_owned())],
                Vec::new(),
                "",
                &headings,
            );
            let made = serde_json::to_string(&made.expect("transfer")).expect("text");
            let dir = play.epic.world.run.step_dir(&step.name).expect("a folder");
            fs::create_dir_all(&dir).expect("folder");
            fs::write(dir.join(TRANSFER_FILE), made).expect("transfer");
            play.found("late-1-R1-B001", &[n.app], LOST);
            play.rewrites(2, |it| it.harms[0].private = true);
            for _ in 0..2 {
                play.job().expect("grand-resolve");
            }
            assert_eq!(play.steps()[0].1.state, StepState::Dropped);
            assert_eq!(forge.state().changes[&pr].state, ChangeState::Closed);
            assert!(play.state().is_over());
            let told = play.told("h1");
            assert!(told.iter().any(|it| it.means == Means::Private), "{told:?}");
        }
    }

    /// What holds the rest of a note's issue ends with it when the harm becomes private.
    #[test]
    fn the_rest_of_a_note_that_became_private_ends_too() {
        let mut script = Script::new();
        script.wants = Box::new(|_, _| "");
        let play = Play::new(ForgeKind::GitHub, script);
        let n = play.names();
        let play = play.harm("late-1-R1-B001", &[n.app], LOST);
        let step = first_child(&play);
        play.set(&step.name, StepState::Done, &[play.pr(n.app, 101)]);
        let run = &play.epic.world.run;
        let mut table = run.table().expect("table");
        table
            .steps
            .push(Step::new("rest", StepKind::Issue, step.issue.as_deref()));
        run.save_table(&table).expect("table");
        let pr = play.pr(n.app, 102);
        let forge = &play.epic.world.forge;
        forge.add_change(&pr, "docs", HEAD);
        play.set("rest", StepState::Agreed, std::slice::from_ref(&pr));
        play.found("late-1-R1-B001", &[n.app], LOST);
        let own = epic_snapshot::folder(run).join("@closing.late-2/outcome.json");
        let text = fs::read_to_string(&own).expect("text");
        let mut done: LateChecked = read("outcome.json", &text).expect("a check");
        done.harms[0].private = true;
        fs::write(own, write(&done).expect("text")).expect("outcome");
        for _ in 0..2 {
            play.job().expect("grand-resolve");
        }
        assert_eq!(forge.state().changes[&pr].state, ChangeState::Closed);
        let table = run.table().expect("table");
        assert_eq!(table.get("rest").expect("step").state, StepState::Dropped);
    }

    /// One project's part is private and stays as it was written, while another child
    /// writes the other's note.
    #[test]
    fn a_private_note_outlives_the_child_of_another_project() {
        for kind in KINDS {
            let mut script = Script::new();
            script.joins = true;
            script.wants = Box::new(|_, _| "");
            script.lands = Box::new(|number| match number {
                1 => Lands::Dropped,
                _ => Lands::Merged,
            });
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            let mut play = play.harm("late-2-R1-B001", &[n.lib], "the token is shown");
            play.harms[1].private = true;
            play.play();
            assert!(play.state().is_over());
            let told = play.told("h1");
            let private = told.iter().filter(|it| it.means == Means::Private);
            assert!(private.count() > 0, "{told:?}");
            assert!(told.iter().all(|it| it.there.is_ok()), "{told:?}");
        }
    }

    /// A child that ended without its note: another one writes it, twice at most. The
    /// issue stays the one that it was.
    #[test]
    fn a_note_whose_child_ended_gets_another_child() {
        for kind in KINDS {
            for writes in [3, 9] {
                let mut script = Script::new();
                script.wants = Box::new(|_, _| "");
                script.lands = Box::new(move |number| {
                    if number < writes {
                        Lands::Dropped
                    } else {
                        Lands::Merged
                    }
                });
                let play = Play::new(kind, script);
                let n = play.names();
                let play = play.harm("late-1-R1-B001", &[n.app], LOST);
                first_child(&play);
                for _ in 0..3 {
                    assert!(play.land());
                    play.job().expect("grand-resolve");
                }
                assert!(!play.land());
                assert_eq!(play.steps().len(), 3);
                assert_eq!(play.issues().len(), 4);
                assert_eq!(play.state().is_over(), writes == 3);
                let told = play.told("h1");
                assert!(told[0].there.is_ok());
                assert_eq!(told[1].there.is_ok(), writes == 3, "{told:?}");
                assert_eq!(play.state().account().open.is_empty(), writes == 3);
            }
        }
    }

    const HARMFUL: [&str; 4] = [
        "The lock stays",
        "The list ends early",
        "The name is cut",
        "The clock goes back",
    ];

    /// Acceptance 8: every remedy does harm, and each undo holds.
    #[test]
    fn four_harmful_remedies_end_after_eight_checks() {
        // The other tests play both forges.
        let mut script = Script::new();
        script.says = Box::new(|number| Said {
            why: "",
            holds: number % 2 == 0,
            new: if number % 2 == 0 {
                ""
            } else {
                HARMFUL[usize::from(number / 2)]
            },
            meets: true,
        });
        let play = Play::new(ForgeKind::GitLab, script);
        let n = play.names();
        landed(&play, &[(play.pr(n.app, 11), "s1")]);
        let play = play.harm("late-1-R1-B001", &[n.app], LOST);
        play.play();
        let mut went = Vec::new();
        for choice in Choice::REMEDIES {
            went.extend([(choice, "harmful"), (Choice::Undo, "done")]);
        }
        went.push((Choice::Document, "told"));
        assert_eq!(play.went("h1"), went);
        let calls = play.calls();
        let checks = calls.keys().filter(|it| it.starts_with("Check "));
        assert_eq!(checks.count(), 16, "two reviewers, eight times");
        // The undo was for what the remedy broke, not for this one.
        let line = play.became(("late-1-R1-B001", n.app), false, &[]);
        assert!(
            line.contains("; then `revert` in the resolution: "),
            "{line}"
        );
        assert!(line.contains("; checked: it doesn't hold: "), "{line}");
        assert!(line.ends_with("; it stays, as told below"), "{line}");
        assert_eq!(play.state().account().left.len(), 1);
        assert_eq!(play.steps().len(), 9);
        assert_eq!(play.issues().len(), 10);
    }

    /// Acceptance 9: the undo does harm as well, or nobody approves it. The series
    /// ends, and all that is left is told.
    #[test]
    fn a_recovery_that_harms_or_is_barred_ends_the_series() {
        for kind in KINDS {
            for barred in [false, true] {
                let mut script = Script::new();
                script.lands = Box::new(move |number| {
                    if barred && number == 2 {
                        Lands::Unapproved
                    } else {
                        Lands::Merged
                    }
                });
                script.says = Box::new(|number| Said {
                    new: HARMFUL[usize::from(number - 1)],
                    ..GOOD
                });
                let play = Play::new(kind, script);
                let n = play.names();
                let play = play.harm("late-1-R1-B001", &[n.app], LOST);
                play.play();
                let second = if barred { "unlanded" } else { "harmful" };
                assert_eq!(
                    play.went("h1"),
                    [
                        (Choice::Repair, "harmful"),
                        (Choice::Undo, second),
                        (Choice::Document, "told")
                    ]
                );
                assert_ne!(play.state().account().left.len(), 0);
                assert_eq!(play.steps().len(), 3);
            }
        }
    }

    /// Acceptance 10: an empty inventory stays that, and a later discovery has one
    /// revert at most.
    #[test]
    fn a_later_discovery_has_one_revert_at_most() {
        for kind in KINDS {
            let mut script = Script::new();
            script.wants = Box::new(|_, _| "revert");
            script.says = Box::new(|_| FAILS);
            let play = Play::new(kind, script);
            assert!(play.has_work());
            play.play();
            assert!(play.state().is_over() && !play.has_work());
            play.play();
            assert_eq!(play.state().series, Some(Vec::new()));
            assert_eq!(play.calls(), BTreeMap::new());

            let n = play.names();
            let run = &play.epic.world.run;
            let mut now = progress::of_run(run).expect("read").expect("one");
            // It is found in the closing, which no move leads out of.
            now.position.phase = Phase::Closing;
            run.write("progress", &now.render()).expect("moved");
            landed(&play, &[(play.pr(n.app, 31), "s1")]);
            play.found("closing-late-1-R1-B001", &[n.app], LOST);
            assert!(play.has_work());
            play.play();
            let went = [(Choice::Revert, "failed"), (Choice::Document, "told")];
            assert_eq!(play.went("l1"), went);
            assert_eq!(play.state().account().left.len(), 1);
            // One that is older than what was checked names no change.
            let harm = play.found("closing-late-2-R1-B001", &[n.lib], LOST);
            let folder = epic_snapshot::folder(run).join("@closing.late-2/outcome.json");
            let text = fs::read_to_string(&folder).expect("outcome");
            assert!(!harm.older && text.contains("\"older\": false"), "{text}");
            fs::write(&folder, text.replace("\"older\": false", "\"older\": true")).expect("older");
            play.play();
            assert_eq!(play.series("l2").change, None);
            assert_eq!(play.went("l2"), [(Choice::Document, "told")]);
        }
    }

    /// #10476: what a review left is of its own step's PRs, and the check that read others
    /// along with them takes back none of those.
    #[test]
    fn what_a_review_left_is_of_its_own_change() {
        for kind in KINDS {
            let mut script = Script::new();
            script.wants = Box::new(|_, _| "");
            let play = Play::new(kind, script);
            play.play();
            let n = play.names();
            play.found("closing-late-1-R1-B001", &[n.app, n.lib], LOST);
            let own = play.pr(n.app, 31);
            play.rewrites(1, |it| it.harms[0].prs = vec![own.clone()]);
            play.job().expect("grand-resolve");
            let series = play.series("l1");
            assert_eq!(series.change, Some(own));
            let of: Vec<&str> = (series.harm.open.iter()).map(|it| &*it.project).collect();
            assert_eq!(of, [n.app]);
        }
    }

    /// #10476: a defect of the note that a child wrote in the docs belongs to the harm
    /// that the note tells of, though nobody had taken in that the note is there.
    #[test]
    fn a_defect_of_a_note_that_landed_just_now_is_no_discovery() {
        for (kind, is_recorded) in KINDS.map(|it| [(it, true), (it, false)]).concat() {
            let mut script = Script::new();
            script.wants = Box::new(|_, _| "");
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            let step = first_child(&play);
            let run = &play.epic.world.run;
            if !is_recorded {
                // A stop came once the child was there, before its operation said so.
                let mut ledger = ledger(run).expect("a ledger");
                ledger
                    .events
                    .retain(|it| !matches!(it, Event::Documented { .. }));
                let own = epic_snapshot::folder(run).join("resolution/ledger.json");
                fs::write(own, write(&ledger).expect("text")).expect("ledger");
            }
            // The child's second PR counts as its first.
            let prs = [play.pr(n.app, 101), play.pr(n.app, 102)];
            let forge = &play.epic.world.forge;
            for pr in &prs {
                forge.add_change(pr, "docs", HEAD);
                forge.state().changes.get_mut(pr).expect("a PR").state = ChangeState::Merged;
            }
            play.set(&step.name, StepState::Merged, &prs);
            play.found("closing-late-2-R1-B001", &[n.app], LOST);
            let [_, second] = &prs;
            play.rewrites(2, |it| it.prs = vec![second.clone()]);
            play.job().expect("grand-resolve");
            let all = play.state().series.expect("an inventory");
            let names: Vec<&str> = all.iter().map(|it| &*it.name).collect();
            assert_eq!(names, ["h1"]);
            play.set(&step.name, StepState::Done, &prs);
            play.play();
            let told = (Choice::Document, "told");
            assert_eq!(play.went("h1"), [told, told]);
            // What was there before the note is no harm of it, and is told of alone.
            let before = play.series("h1");
            play.found("closing-late-3-R1-B001", &[n.app], LOST);
            play.rewrites(3, |it| {
                it.prs = prs.to_vec();
                it.harms[0].older = true;
            });
            play.job().expect("grand-resolve");
            assert_eq!(play.series("h1").harm, before.harm);
            assert_eq!(play.series("l1").change, None);
        }
    }

    /// What nobody could tell of a review is told of, and takes no change back.
    #[test]
    fn a_doubt_reverts_nothing() {
        for (at, unshown) in [(1, true), (2, false)] {
            let mut script = Script::new();
            script.wants = Box::new(|_, _| "");
            let play = Play::new(ForgeKind::GitHub, script);
            play.play();
            let n = play.names();
            play.found("closing-late-1-R1-B001", &[n.app, n.lib], LOST);
            let own = play.pr(n.app, 31);
            play.rewrites(1, |it| {
                it.harms[0].prs = vec![own.clone()];
                it.harms[0].unshown = unshown;
            });
            play.job().expect("grand-resolve");
            let series = play.series("l1");
            assert_eq!(series.change, (!unshown).then_some(own), "{at}");
            assert_eq!(series.harm.open[0].project, n.app);
        }
    }

    /// The harm of a note turns out to be private when the note has just landed.
    #[test]
    fn a_note_that_landed_before_it_became_private_stops_nothing() {
        for kind in KINDS {
            let mut script = Script::new();
            script.wants = Box::new(|_, _| "");
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            first_child(&play);
            play.job().expect("grand-resolve");
            assert!(play.land());
            play.found("late-1-R1-B001", &[n.app], LOST);
            play.rewrites(2, |it| it.harms[0].private = true);
            for _ in 0..3 {
                play.job().expect("grand-resolve");
            }
            assert!(play.state().is_over());
            assert_eq!(play.series("h1").operations.len(), 1);
            let told = play.told("h1");
            assert!(told.iter().any(|it| it.means == Means::Private), "{told:?}");
        }
    }

    /// The epic has gone into the project `new` since its last search.
    fn goes_into(play: &mut Play, new: &str) {
        play.since = vec![Revision {
            of: format!("{}@main", new.replace('/', "~")),
            ..play.snapshot.revisions[0].revision()
        }];
        let other = play.epic.world.run.path("other");
        let _ = frozen(&other);
        let trees = epic_snapshot::cycle_dir(&play.epic.world.run, 1).join("trees");
        let its = other.join("cycle-1/trees/a~app@main");
        fs::rename(its, trees.join(&play.since[0].of)).expect("the tree");
        lands_in(&play.epic.world.run.dir, new);
    }

    /// The record says since now that the epic landed in `new`.
    fn lands_in(run: &Path, new: &str) {
        let landed = Landed {
            targets: vec![Target {
                project: new.to_owned(),
                branch: "main".to_owned(),
                start: HEAD.to_owned(),
                by: "step s1".to_owned(),
                seen: HEAD.to_owned(),
            }],
            ..Landed::default()
        };
        fs::write(run.join("landed"), landed.render()).expect("landed");
    }

    /// The epic of `play`, on GitHub, has its first project alone.
    fn is_alone(play: &mut Play) {
        play.snapshot.revisions.truncate(1);
        let cycle = epic_snapshot::cycle_dir(&play.epic.world.run, 1);
        write_cycle(&cycle, &play.snapshot, str::to_owned);
    }

    /// The epic can go into another project while a check runs, which reads that one too.
    #[test]
    fn a_check_keeps_the_words_on_a_project_that_came_meanwhile() {
        let mut play = Play::new(ForgeKind::GitHub, Script::new());
        is_alone(&mut play);
        let run = play.epic.world.run.dir.clone();
        play.script.says = Box::new(move |number| {
            if number > 1 {
                return GOOD;
            }
            lands_in(&run, "a/new");
            Said {
                why: ": src/b.rs of a/new drops the page",
                ..FAILS
            }
        });
        let n = play.names();
        let play = play.harm("late-1-R1-B001", &[n.app], LOST);
        play.play();
        assert_eq!(play.went("h1")[0], (Choice::Repair, "failed"));
        assert!(play.series("h1").harm.open[0].finding.private);
    }

    /// Two plans that change one file of a project that no search read go one after
    /// another, though their harms lie apart.
    #[test]
    fn plans_that_meet_in_a_new_project_wait_for_each_other() {
        let mut script = Script::new();
        script.at = |defect| match defect {
            "late-2-R1-B001" => "a~lib@main/src/a.rs",
            _ => "a~app@main/src/a.rs",
        };
        let mut play = Play::new(ForgeKind::GitHub, script);
        goes_into(&mut play, "a/new");
        let n = play.names();
        let play = play.harm("late-1-R1-B001", &[n.app, "a/new"], LOST).harm(
            "late-2-R1-B001",
            &[n.lib, "a/new"],
            LOST,
        );
        let begun = |name: &str| play.series(name).operations.len();
        for _ in 0..9 {
            play.job().expect("grand-resolve");
            if !play.answer() {
                break;
            }
        }
        assert_eq!([begun("h1"), begun("h2")], [1, 1]);
        let of = play.steps().into_iter().map(|(number, _)| number);
        assert_eq!(of.collect::<BTreeSet<_>>(), [1].into());
        play.play();
        assert_eq!(play.went("h2"), [(Choice::Repair, "done")]);
    }

    /// #10476: the epic can go into another project after its last search.
    #[test]
    fn a_harm_in_a_project_that_no_search_read_is_repaired() {
        for kind in KINDS {
            let mut play = Play::new(kind, Script::new());
            let n = play.names();
            let new = n.lib.replace("lib", "new");
            goes_into(&mut play, &new);
            let play = play.harm("late-1-R1-B001", &[&new], LOST);
            play.play();
            assert_eq!(play.went("h1"), [(Choice::Repair, "done")]);
            assert_eq!(repaired_by(&play.steps()[0].1)[0].project, new);
        }
    }

    /// Acceptance 11: two harms that can't meet go on together, and one that shares
    /// an interface waits. What becomes of the one doesn't stop the other.
    #[test]
    fn harms_that_cannot_meet_go_on_together() {
        for kind in KINDS {
            let mut script = Script::new();
            let app = kind == ForgeKind::GitHub;
            script.at = if app {
                |defect| match defect {
                    "late-2-R1-B001" => "a~lib@main/src/a.rs",
                    _ => "a~app@main/src/a.rs",
                }
            } else {
                |defect| match defect {
                    "late-2-R1-B001" => "g~lib@main/src/a.rs",
                    _ => "g~app@main/src/a.rs",
                }
            };
            script.says = Box::new(|number| if number == 1 { FAILS } else { GOOD });
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play
                .harm("late-1-R1-B001", &[n.app], LOST)
                .harm("late-2-R1-B001", &[n.lib], LOST)
                .harm("late-3-R1-B001", &[n.app], LOST);
            while play.steps().len() < 2 {
                play.job().expect("grand-resolve");
                play.answer();
            }
            let begun = |name: &str| play.series(name).operations.len();
            assert_eq!([begun("h1"), begun("h2"), begun("h3")], [1, 1, 0]);
            assert!(play.state().series.is_some_and(|it| it.len() == 3));
            play.play();
            assert_eq!(play.went("h1").len(), 2);
            assert_eq!(play.went("h2"), [(Choice::Repair, "done")]);
            assert_eq!(play.went("h3"), [(Choice::Repair, "done")]);
        }
    }

    /// Acceptance 7: whatever the job did, a stop comes before its ledger is kept,
    /// and each write of the forge loses its reply. Nothing is done twice.
    #[test]
    fn a_stop_at_any_point_doubles_nothing() {
        for kind in KINDS {
            let mut script = Script::new();
            script.says = Box::new(|number| Said {
                new: if number == 1 { HARMFUL[0] } else { "" },
                ..if number < 3 { GOOD } else { FAILS }
            });
            let play = Play::new(kind, script);
            let n = play.names();
            landed(&play, &[(play.pr(n.app, 11), "s1")]);
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            let run = &play.epic.world.run;
            let own = epic_snapshot::folder(run).join("resolution/ledger.json");
            let mut cuts = 0;
            for _ in 0..80 {
                let before = fs::read(&own).ok();
                play.job().expect("grand-resolve");
                let after = fs::read(&own).ok();
                if before != after {
                    // As if it had stopped before it could keep it.
                    match &before {
                        Some(text) => fs::write(&own, text).expect("ledger"),
                        None => fs::remove_file(&own).expect("ledger"),
                    }
                    play.job().expect("again");
                    assert_eq!(fs::read(&own).ok(), after);
                    cuts += 1;
                }
                let (answered, landed) = (play.answer(), play.land());
                if !answered && !landed {
                    break;
                }
            }
            assert!(cuts > 8, "{cuts}");
            assert!(play.state().is_over());
            let twice = play.calls().into_iter().find(|(_, count)| *count > 1);
            assert_eq!(twice, None);
            // Each operation has one child, and what is left has its issue.
            let steps = play.steps().len();
            assert_eq!(steps, play.series("h1").operations.len());
            assert_eq!(play.issues().len(), steps + 1);
        }
    }

    /// A forge that gives another reason each time for what it doesn't do is no progress:
    /// the job ends and says what it waits for.
    #[test]
    fn another_reason_is_no_progress() {
        for kind in KINDS {
            let mut script = Script::new();
            script.wants = Box::new(|_, _| "");
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            let forge = play.epic.world.forge.clone();
            // Once the child that writes the note has its issue.
            let refuse = {
                let forge = forge.clone();
                move || {
                    for number in 0..40 {
                        let why = format!("request {number} failed");
                        forge.script_refusal("open_issues", FailureKind::Denied, &why);
                    }
                }
            };
            let hook = larch_test_support::CallHook(Box::new(refuse));
            (forge.state().before).insert("create_issue".to_owned(), hook);
            while play.steps().is_empty() {
                play.job().expect("grand-resolve");
                play.answer();
            }
            assert!(play.land());
            let lines = play.job().expect("grand-resolve").lines;
            assert!(lines.iter().any(|it| it.starts_with("held")), "{lines:?}");
            assert!(!forge.state().refusals["open_issues"].is_empty());
            forge.state().refusals.clear();
            play.play();
            assert!(play.state().is_over());
        }
    }

    /// Acceptance 7: nobody knows whether the forge made an issue. It is not made again
    /// before the forge's list would have it.
    #[test]
    fn an_issue_without_a_reply_is_waited_for() {
        for kind in KINDS {
            let mut script = Script::new();
            script.wants = Box::new(|_, _| "");
            let play = Play::new(kind, script);
            let n = play.names();
            let play = play.harm("late-1-R1-B001", &[n.app], LOST);
            for _ in 0..2 {
                play.job().expect("grand-resolve");
                play.answer();
            }
            let run = &play.epic.world.run;
            let forge = &play.epic.world.forge;
            // The child that writes the note, and then the issue of the harm.
            for count in 0..2 {
                let create = "create_issue".to_owned();
                if count == 1 {
                    forge.state().pass_first.insert(create.clone(), 1);
                }
                forge.state().fail_times.insert(create, 1);
                for _ in 0..2 {
                    play.job().expect("grand-resolve");
                    assert_eq!(play.issues().len(), count);
                }
                let mut late = 0;
                let own = epic_snapshot::folder(run).join(["repairs/X1", "resolution"][count]);
                for entry in fs::read_dir(own).expect("folder") {
                    let path = entry.expect("entry").path();
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    if name.starts_with("pending-") {
                        let file = fs::File::options().write(true).open(&path);
                        let then = SystemTime::now() - Duration::from_mins(11);
                        file.expect("file").set_modified(then).expect("older");
                        late += 1;
                    }
                }
                assert_eq!(late, 1);
            }
            play.play();
            assert_eq!(play.went("h1"), [(Choice::Document, "told")]);
            assert_eq!(play.issues().len(), 2);
            assert!(play.state().is_over());
        }
    }
}
