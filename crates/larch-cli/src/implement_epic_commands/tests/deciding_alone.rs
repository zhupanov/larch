//! What a protocol-3 run does where it once asked the operator (#10679), on both fake
//! forges: the scripted host answers what the `session` command gives it, and nobody
//! answers a question.
#[cfg(test)]
pub(super) mod deciding_alone_tests {
    use super::super::{
        ODD_FOLDER,
        left_jobs::left_jobs_tests::leave,
        names,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, KINDS, verb},
    };
    use crate::implement_epic_commands::{
        answering, binding::Pace, deciding_alone, looping::record_answer, outcomes, recovering,
        rule_change, waitlist::ask_once,
    };
    use larch_core::implement_epic::{
        authority, deciding,
        forge::ForgeKind,
        sync::closed_early_question,
        table::{StepState, WaitingKind},
    };
    use std::{fs, path::Path};

    const LIFT: &str = "x/app#7 owes only an approval (one). Lift it? (lift x/app#7 at abc)";

    /// Every agent whose end nobody can tell has been silent for an hour more. Who they are.
    pub(in super::super) fn an_hour_later(host: &Host) -> String {
        let kept = host.looped.dir().join("silent.tsv");
        let text = fs::read_to_string(&kept).expect("who is silent");
        let hour = |line: &str| {
            let (who, since) = line.rsplit_once('\t').expect("a line");
            let since: i64 = since.parse().expect("seconds");
            format!("{who}\t{}\n", since - recovering::SILENT_SECONDS)
        };
        fs::write(&kept, text.lines().map(hour).collect::<String>()).expect("later");
        text
    }

    fn asks(host: &Host, step: &str, why: &str) -> String {
        let holds: Vec<String> = match step {
            "" => Vec::new(),
            step => vec![step.to_owned()],
        };
        ask_once(&host.run, &holds, why).expect("a question")
    }

    fn settled(host: &Host, question: &str, rest: &[&str]) -> Result<Vec<String>, String> {
        let run = host.dir();
        let words = ["settle-alone", "--run", &run, "--question", question];
        verb(&[&words[..], rest].concat()).map(|done| done.lines)
    }

    /// Each row of the waiting list, as `<kind> <reference>`.
    fn rows(host: &Host) -> Vec<String> {
        let rows = host.run.waiting().expect("rows").into_iter();
        rows.map(|row| format!("{} {}", row.kind.as_str(), row.reference))
            .collect()
    }

    fn questions(host: &Host) -> usize {
        let rows = host.run.waiting().expect("rows");
        let questions = rows.iter().filter(|row| row.kind == WaitingKind::Question);
        questions.count()
    }

    /// Start `step` by its next action, and have it land.
    fn lands(host: &Host, step: &str) {
        let start = format!("{step}.1");
        let (id, own) = (format!("id-{step}"), format!("{step} own"));
        host.started(&start, &id, &own);
        host.agent(&id, &own, Says::Ended);
        host.hand_back_read(step);
        host.finish(step);
    }

    /// The operator: "it should be able to decide all decidable questions by itself as
    /// often as is needed".
    fn decides(kind: ForgeKind) {
        let host = Host::new(kind, &[("a", "")]).begun();
        let same = "Is the old name in scope of a?";
        for (n, why) in [same, "Which of two?", same, "First or last?", same, same]
            .into_iter()
            .enumerate()
        {
            let question = asks(&host, "a", why);
            let lines = host.call(&[]);
            assert_eq!(lines[0], format!("action judge question:{question}"));
            let before = lines.iter().filter(|it| it.starts_with("before ")).count();
            let of_it = [0, 0, 1, 0, 2, 3][n];
            assert_eq!(before, of_it, "{lines:?}");
            // That is advice: the same decision again is as good as another.
            let told = lines.iter().any(|it| it.contains("take another way"));
            assert_eq!(told, of_it > 0, "{lines:?}");
            let done = settled(
                &host,
                &question,
                &["--decision", "it is", "--why", "the plan"],
            );
            assert_eq!(done, Ok(vec!["decided a".to_owned()]));
        }
        let note = host.run.table().expect("table").steps[0].note.clone();
        assert_eq!(deciding::entries(&note).count(), 6, "{note}");
        assert_eq!(deciding_alone::told(&host.run).expect("told").len(), 6);
        // And it goes on, and lands.
        assert_eq!(host.next(), "start a.1");
        lands(&host, "a");
        assert_eq!(questions(&host), 0);
        let next = host.next();
        assert!(!next.contains("operator"), "{next}");
    }

    #[test]
    fn a_step_decides_as_often_as_it_has_to_and_lands() {
        KINDS.into_iter().for_each(decides);
    }

    /// Each cause that is no wall and leaves no safe way: nothing is asked, the session
    /// gives the step up, what depends on it is held, the rest lands, and the end names it.
    fn gives_up(kind: ForgeKind, why: &str) {
        let host = Host::new(kind, &[("a", ""), ("b", "a"), ("c", "")]).begun();
        let give_up = || {
            let question = asks(&host, "a", why);
            let done = settled(&host, &question, &["--give-up", "--why", "no safe way"]);
            assert_eq!(done, Ok(vec!["given-up a".to_owned()]), "{why}");
        };
        give_up();
        assert_eq!(host.next(), "start c.1", "{why}");
        assert_eq!(rows(&host), ["decision a"], "{why}");
        lands(&host, "c");
        // All else has landed, so it is tried once more, by itself.
        assert_eq!(host.next(), "start a.1", "{why}");
        host.started("a.1", "id-a", "a own");
        host.agent("id-a", "a own", Says::Ended);
        host.hand_back_read("a");
        assert_eq!(questions(&host), 0);
        give_up();
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action end operator", "{lines:?}");
        let named = lines.iter().any(|line| line.contains("given up: a ("));
        assert!(named, "{lines:?}");
        assert_eq!(rows(&host), ["decision a"], "{why}");
        let state = host.run.table().expect("table").steps[1].state;
        assert_eq!(state, StepState::Todo);
        let told = deciding_alone::told(&host.run).expect("told");
        assert!(told[0].starts_with("given up a: "), "{told:?}");
    }

    #[test]
    fn what_has_no_safe_way_is_given_up_and_the_rest_lands() {
        let all = [
            "skill stopped (a.1): two targets are left",
            "chore refused, this run did nothing: no record",
            "chore stopped partway: one of two",
            "The recording of a landing can't be told",
            "x/app#7 was closed unmerged by its author: drop a, or what?",
        ];
        for (at, why) in all.into_iter().enumerate() {
            gives_up(KINDS[at % 2], why);
        }
    }

    /// A step whose issue a person closed is held while it is closed, and nobody opens it.
    fn closed(kind: ForgeKind) {
        let host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
        let issue = format!("{}#2", names(kind).app);
        let set = |is_open: bool| {
            let mut forge = host.looped.world.forge.state();
            forge.issues.get_mut(&issue).expect("the issue").open = is_open;
        };
        set(false);
        asks(
            &host,
            "a",
            &closed_early_question(&issue, "a", StepState::Todo),
        );
        assert_eq!(host.next(), "start b.1");
        lands(&host, "b");
        assert_eq!(host.next(), "end operator");
        assert_eq!(rows(&host), ["decision a"]);
        host.run.write("ending", "").ok();
        set(true);
        verb(&["waiting-check", "--run", &host.dir()]).expect("checked");
        assert_eq!(rows(&host), Vec::<String>::new());
    }

    #[test]
    fn a_step_whose_issue_was_closed_goes_on_once_it_is_open() {
        KINDS.into_iter().for_each(closed);
    }

    /// A wall holds its own steps and what depends on them, and nothing settles it but the
    /// operator.
    fn wall(kind: ForgeKind) {
        let host = Host::new(kind, &[("a", ""), ("b", "a"), ("c", "")]).begun();
        let run = host.dir();
        let add = |rest: &[&str]| {
            let words = ["waiting-add", "--run", &run, "--kind", "question"];
            verb(&[&words[..], &["--holds", "a"], rest].concat()).map(|done| done.lines)
        };
        let why = add(&["--why", "Which?"]).expect_err("no wall is named");
        assert!(why.contains("settle-alone"), "{why}");
        add(&["--why", "No login", "--wall", "luck"]).expect_err("no such wall");
        add(&["--why", "No login at the registry", "--wall", "login"]).expect("a wall");
        let row = host.run.waiting().expect("rows").remove(0);
        assert_eq!(row.why, "Wall (login): No login at the registry");
        assert_eq!(host.next(), "start c.1");
        lands(&host, "c");
        assert_eq!(host.next(), "end operator");
        for rest in [["--decision", "without"], ["--decision", "another account"]] {
            let refused = settled(
                &host,
                &row.reference,
                &[&rest[..], &["--why", "x"]].concat(),
            );
            assert!(
                refused
                    .expect_err("a wall")
                    .contains("waits for the operator")
            );
        }
        assert_eq!(rows(&host), [format!("question {}", row.reference)]);
    }

    #[test]
    fn a_wall_holds_only_the_steps_behind_it() {
        KINDS.into_iter().for_each(wall);
    }

    /// What passes by itself: the rest goes on, then the session sleeps in long calls, and
    /// the step goes on once its pause is over. Each pause is longer, and none is the last.
    fn passes(kind: ForgeKind) {
        let host = Host::new(kind, &[("a", ""), ("b", "a"), ("c", "")]).begun();
        let down = "escalate infra the forge's CI is down";
        assert_eq!(deciding_alone::takes(&host.run, "a", down), Ok(true));
        assert_eq!(host.next(), "start c.1");
        lands(&host, "c");
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action wait -", "{lines:?}");
        assert!(lines.contains(&format!("then session --run {} --rest", host.dir())));
        for (n, pause) in [600, 1200, 2400].into_iter().enumerate() {
            if n > 0 {
                deciding_alone::takes(&host.run, "a", down).expect("again");
            }
            let at = |ahead: i64| {
                let pace = Pace::fake(Host::now() + ahead);
                deciding_alone::settle_rows(&host.run, &pace).expect("settled");
                questions(&host)
            };
            assert_eq!(at(pause - 100), 1, "{pause}");
            assert_eq!(at(pause + 5), 0, "{pause}");
        }
        assert_eq!(rows(&host), Vec::<String>::new());
        assert_eq!(host.next(), "start a.1");
    }

    #[test]
    fn a_passing_wall_ends_by_itself_and_its_pauses_grow() {
        KINDS.into_iter().for_each(passes);
    }

    /// The owner whose result waited for the forge is woken once the pause is over.
    fn wakes(kind: ForgeKind) {
        let host = Host::new(kind, &[("a", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
        host.agent("id-a", "a own", Says::Ended);
        host.hand_back("a", "escalate", "-", None);
        let file = host.step_dir("a").join("handback.md");
        let text = fs::read_to_string(&file).expect("the hand-back");
        let line = "escalate: infra the forge's CI is down\nend: handback";
        fs::write(&file, text.replace("end: handback", line)).expect("its reason");
        host.after_given("a", &file);
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action wait -", "{lines:?}");
        assert!(lines.iter().any(|it| it.contains("--rest")), "{lines:?}");
        let later = Pace::fake(Host::now() + 620);
        let lines = host.call_at(&later, &[]).expect("session").lines;
        assert_eq!(lines[0], "action wake a.2", "{lines:?}");
    }

    #[test]
    fn an_owner_goes_on_after_the_pause() {
        KINDS.into_iter().for_each(wakes);
    }

    /// A landing whose PR can't be read then is tried again after the pause.
    #[test]
    fn a_landing_is_tried_again_after_the_pause() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            host.row("a", |row| {
                row.state = StepState::Agreed;
                row.mr = vec![format!("{}#7", names(kind).app)];
                row.head = vec!["a".repeat(40)];
            });
            let dir = host.step_dir("a");
            fs::create_dir_all(&dir).expect("step");
            let of = "handback: 3\nrequest: a.1\nstep: a\nverdict: agreed\nend: handback\n";
            answering::settle(&host.run, &dir, of).expect("settled");
            outcomes::keep(&dir, "a.1", &[]).expect("kept");
            assert_eq!(host.next(), "wait -");
            host.end_job("a:land-1", 0);
            assert_eq!(host.next(), "wait -");
            assert_eq!(host.jobs(), ["a:land-1"]);
            let later = Pace::fake(Host::now() + 620);
            host.call_at(&later, &[]).expect("session");
            assert_eq!(host.jobs(), ["a:land-1", "a:land-2"]);
        }
    }

    /// An owner of this session that is silent for an hour after its time was over counts
    /// as ended, and the next session goes on with its step.
    #[test]
    fn a_silent_owner_ends_with_its_session() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            assert_eq!(host.next(), "start a.1");
            assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
            let at = |minutes: i64| {
                let pace = Pace::fake(Host::now() + minutes * 60);
                host.call_at(&pace, &[]).expect("session").lines
            };
            assert_eq!(at(31)[0], "action stop a.1");
            assert_eq!(at(60)[0], "action judge a");
            host.agent("id-a", "a own", Says::Quiet);
            // What may still act is told anew where that has changed.
            at(80);
            assert_eq!(at(85)[0], "action wait -");
            // Its clones can't be listed yet, so they can't be taken from it.
            let clones = host.step_dir("a").join("clones");
            fs::write(&clones, "no folder").expect("clones");
            assert_ne!(at(100)[0], "action end host");
            fs::remove_file(&clones).expect("clones");
            let lines = at(100);
            assert_eq!(lines[0], "action end host", "{lines:?}");
            assert_eq!(questions(&host), 0);
            let settled = fs::read_to_string(host.looped.dir().join("recovered.tsv"));
            assert!(settled.expect("its end").contains("agent-id-a"));
        }
    }

    /// So does one that the host never showed, though it said it had started it.
    #[test]
    fn an_owner_that_the_host_does_not_show_ends_with_its_session() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            assert_eq!(host.next(), "start a.1");
            assert_eq!(
                host.after(&["--started", "a.1", "--agent", "id-a"]),
                "wait -"
            );
            let at = |minutes: i64| {
                let pace = Pace::fake(Host::now() + minutes * 60);
                host.call_at(&pace, &[]).expect("session").lines
            };
            assert_eq!(at(31)[0], "action stop a.1");
            assert_eq!(at(60)[0], "action judge a");
            at(80);
            let lines = at(100);
            assert_eq!(lines[0], "action end host", "{lines:?}");
        }
    }

    /// Another account is never tried: a login that is gone waits for a person.
    #[test]
    fn a_login_that_is_gone_is_a_wall() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", ""), ("b", ""), ("c", "")]).begun();
            let account = "escalate infra infrastructure: account codex-2 signed-out: codex ended the call as not signed in; sign in to codex in this account's own directory";
            for line in ["escalate infra signed out codex", account] {
                // Every step that meets it waits behind one question.
                for (step, holds) in [("a", "a"), ("b", "a,b"), ("b", "a,b")] {
                    assert_eq!(deciding_alone::takes(&host.run, step, line), Ok(true));
                    let row = host.run.waiting().expect("rows").remove(0);
                    assert!(row.why.starts_with("Wall (login): "), "{}", row.why);
                    assert_eq!(row.holds.join(","), holds);
                    assert_eq!(questions(&host), 1);
                }
                assert!(host.next().ends_with(" c.1"));
                host.run.save_waiting(&[]).expect("none");
            }
            // What a call left that was cut off between the two is taken together.
            let why = "Wall (login): signed out codex";
            for holds in ["a", "a,b"] {
                let holds: Vec<String> = holds.split(',').map(str::to_owned).collect();
                crate::implement_epic_commands::steps::add_question(&host.run, &holds, why)
                    .expect("a question");
            }
            let line = "escalate infra signed out codex";
            deciding_alone::takes(&host.run, "c", line).expect("taken");
            let waiting = host.run.waiting().expect("rows");
            assert_eq!(waiting.len(), 1, "{waiting:?}");
            assert_eq!(waiting[0].holds, ["a", "b", "c"]);
            host.run.save_waiting(&[]).expect("none");
            // An address with the word in it is none, nor is a quota that renews.
            for why in [
                "https://x.example/account/runs: the CI is down",
                "codex: the quota of this account renews at 5",
            ] {
                let line = format!("escalate infra {why}");
                assert_eq!(deciding_alone::takes(&host.run, "a", &line), Ok(true));
                let row = host.run.waiting().expect("rows").remove(0);
                assert!(!deciding::is_at_wall(&row.why), "{}", row.why);
                host.run.save_waiting(&[]).expect("none");
            }
        }
    }

    /// The same words of two steps hold both.
    #[test]
    fn each_step_that_meets_an_outage_waits() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", ""), ("b", ""), ("c", "")]).begun();
            for step in ["a", "b", "b"] {
                let down = "escalate infra the forge is down";
                assert_eq!(deciding_alone::takes(&host.run, step, down), Ok(true));
            }
            assert_eq!(questions(&host), 2);
            assert_eq!(host.next(), "start c.1");
        }
    }

    /// What only failed to be read is read again; an access that lacks is a person's.
    #[test]
    fn an_access_that_cannot_be_read_passes() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            let unread = "the author `ann` (id 1): access to x/lib could not be read (timed out)";
            let lacks = "the last editor `eve` (id 2) has no access to x/lib";
            let long = "the author `ann` (id 1): access to x/lib could not be read (timed out; retry later)";
            for (lacking, left) in [
                (vec![unread], 0),
                (vec![long], 0),
                (vec![unread, lacks], 1),
                (vec![lacks], 1),
            ] {
                let lacking: Vec<String> = lacking.into_iter().map(str::to_owned).collect();
                let why = authority::question("x/app#2", &["x/lib".to_owned()], &lacking);
                asks(&host, "a", &why);
                let later = Pace::fake(Host::now() + 100_000);
                deciding_alone::settle_rows(&host.run, &later).expect("settled");
                assert_eq!(questions(&host), left, "{why}");
                host.run.save_waiting(&[]).expect("none");
            }
        }
    }

    /// Nothing but a pause is left, and it never ends: after a day the session ends, and
    /// says what it waited for. A tripwire waits for none.
    fn stays(kind: ForgeKind) {
        let host = Host::new(kind, &[("a", "")]).begun();
        let down = "escalate infra the forge is down";
        let at = |hours: i64| {
            // Each try fails again.
            deciding_alone::takes(&host.run, "a", down).expect("taken");
            let pace = Pace::fake(Host::now() + hours * 3600);
            let paused = ["a".to_owned()].into();
            deciding_alone::paused_for_long(&host.run, &paused, pace.now()).expect("kept")
        };
        for hours in [0, 5, 11, 17, 23] {
            assert!(!at(hours), "{hours}");
        }
        assert!(at(25));
        // What went on in between begins anew.
        assert!(!at(40));
        let pauses = host.looped.dir().join("pauses.tsv");
        let text = fs::read_to_string(&pauses).expect("the pauses");
        let mut fields: Vec<String> = text.trim_end().split('\t').map(str::to_owned).collect();
        fields[2] = (Host::now() - 25 * 3600).to_string();
        fields[3] = Host::now().to_string();
        fs::write(&pauses, fields.join("\t") + "\n").expect("since a day");
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action end infrastructure", "{lines:?}");
        assert!(lines.iter().any(|it| it.contains("for a day")), "{lines:?}");
    }

    #[test]
    fn a_pause_without_end_ends_the_session_after_a_day() {
        KINDS.into_iter().for_each(stays);
    }

    #[test]
    fn a_tripwire_waits_for_no_pause_and_settles_nothing() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
            deciding_alone::takes(&host.run, "a", "escalate infra the forge is down")
                .expect("taken");
            asks(&host, "b", "x/app#3 could not be adopted: refused");
            host.run.write("tripped", "the cost\n").expect("tripped");
            assert_eq!(host.next(), "end tripwire");
            assert_eq!(questions(&host), 2);
        }
    }

    /// What the command can't settle is tried for an hour, and then the session decides.
    #[test]
    fn a_settlement_that_fails_comes_to_the_session() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            // It names no post that larch has a record of.
            let why = "Whether x/app!9 holds step a's findings-1.md is unknown: posting it ended with no answer, sha256 0, send 1, account 1";
            let question = asks(&host, "a", why);
            let lines = host.call(&[]);
            assert_eq!(lines[0], "action wait -", "{lines:?}");
            assert!(
                lines.iter().any(|it| it.contains("not settled yet")),
                "{lines:?}"
            );
            let later = Pace::fake(Host::now() + 3700);
            let lines = host.call_at(&later, &[]).expect("session").lines;
            assert_eq!(lines[0], format!("action judge question:{question}"));
            assert!(
                lines.iter().any(|it| it.contains("and fails: ")),
                "{lines:?}"
            );
        }
    }

    /// What can't be settled of one step keeps back no question of another, is tried again
    /// more and more seldom, and is told at the end.
    #[test]
    fn a_failure_keeps_back_nothing_else() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
            host.run.write("ends-later", "a\n").expect("cut off");
            let down = "escalate infra the forge is down";
            deciding_alone::takes(&host.run, "b", down).expect("taken");
            let at = |ahead: i64| {
                let pace = Pace::fake(Host::now() + ahead);
                let notes = deciding_alone::settle_rows(&host.run, &pace).expect("settled");
                let fails = host.run.read_kept("unsettled").expect("what fails");
                (notes, fails)
            };
            host.row("a", |row| row.state = StepState::Merged);
            let (notes, first) = at(700);
            assert_eq!(notes.len(), 1, "{notes:?}");
            assert!(first.starts_with("a\t"), "{first}");
            assert_eq!(questions(&host), 0);
            assert_eq!(at(730), (Vec::new(), first.clone()));
            assert_ne!(at(800).1, first);
            let told = deciding_alone::told(&host.run).expect("told");
            assert!(
                told.iter()
                    .any(|line| line.starts_with("a: nobody read its merge")),
                "{told:?}"
            );
        }
    }

    /// Nothing is settled before the continuation is read: it may bring an answer.
    #[test]
    fn nothing_is_settled_before_the_continuation_is_read() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            asks(&host, "a", "x/app#3 could not be adopted: refused");
            host.run
                .write("continuation-epic.md", "verdict: continue\n")
                .expect("a continuation");
            assert_eq!(host.next(), "judge continuation");
            assert_eq!(questions(&host), 1);
            host.run.write("continuation-read", "x\n").expect("read");
            host.next();
            assert_eq!(questions(&host), 0);
        }
    }

    /// A record of the answers that can't be read is no lack of one: nothing is done.
    #[test]
    fn nothing_is_decided_where_the_answers_cannot_be_read() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
            let question = asks(&host, "a", "Which folder?");
            asks(&host, "b", "x/app#3 could not be adopted: refused");
            let answers = host.looped.dir().join("answered.tsv");
            fs::write(&answers, b"\xff").expect("unreadable");
            let (rows_left, table) = (rows(&host), host.run.table().expect("table"));
            settled(&host, &question, &["--decision", "the first", "--why", "x"])
                .expect_err("unread");
            settled(&host, &question, &["--give-up", "--why", "x"]).expect_err("unread");
            deciding_alone::settle_rows(&host.run, &Pace::fake(Host::now())).expect_err("unread");
            assert_eq!(rows(&host), rows_left);
            assert_eq!(host.run.table().expect("table").steps, table.steps);
        }
    }

    /// A decision that was cut off before its question left the list is made again, and is
    /// there once; one of no step is known to the next session.
    #[test]
    fn a_decision_made_again_is_noted_once() {
        for kind in KINDS {
            let mut host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
            let holds = ["a".to_owned(), "b".to_owned()];
            let both = ask_once(&host.run, &holds, "Which order?").expect("asked");
            let none = asks(&host, "", "Is the epic's text right?");
            let had = host.run.waiting().expect("rows");
            let words = ["--decision", "a first", "--why", "b needs it"];
            for _ in 0..2 {
                host.run.save_waiting(&had).expect("cut off");
                for question in [&both, &none] {
                    settled(&host, question, &words).expect("decided");
                }
            }
            for step in host.run.table().expect("table").steps {
                let entries: Vec<&str> = deciding::entries(&step.note).collect();
                assert_eq!(entries.len(), 1, "{entries:?}");
                // Whoever may not read one of the two sees neither's words.
                assert!(deciding::steps_of(entries[0]).eq(["a", "b"]), "{entries:?}");
                let log =
                    fs::read_to_string(host.step_dir(&step.name).join("log.md")).expect("log");
                assert_eq!(log.matches("note: decided alone").count(), 1, "{log}");
            }
            assert_eq!(deciding_alone::told(&host.run).expect("told").len(), 3);
            host.broken_off_quietly(2);
            let before = deciding_alone::earlier(&host.run, &[], "Is the epic's text right?");
            assert_eq!(before.expect("read").len(), 1);
        }
    }

    /// The result of an owner that asks the same again tells what was decided before.
    #[test]
    fn a_result_tells_what_was_decided_before() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            assert_eq!(host.next(), "start a.1");
            host.started("a.1", "id-a", "a own");
            let run = host.dir();
            let words = [
                "settle-alone",
                "--run",
                &run,
                "--step",
                "a",
                "--asked",
                "Which of two?",
                "--decision",
                "the first",
                "--why",
                "the plan",
            ];
            verb(&words).expect("decided");
            host.agent("id-a", "a own", Says::Ended);
            host.hand_back("a", "escalate", "-", None);
            let file = host.step_dir("a").join("handback.md");
            let text = fs::read_to_string(&file).expect("the hand-back");
            let line = "escalate: question Which of two?\nend: handback";
            fs::write(&file, text.replace("end: handback", line)).expect("its question");
            host.after_given("a", &file);
            let lines = host.call(&[]);
            assert_eq!(lines[0], "action judge a.1", "{lines:?}");
            let has = |part: &str| lines.iter().any(|line| line.contains(part));
            assert!(
                has("before decided alone 1: \"Which of two?\" the first"),
                "{lines:?}"
            );
            assert!(
                has("--step a --asked 'Which of two?' --decision"),
                "{lines:?}"
            );
        }
    }

    /// Behavior 5: no verb of the session decides an approval, a rule of the repository,
    /// or an untrusted block alone.
    #[test]
    fn what_safety_keeps_for_the_operator_stays_theirs() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            for why in [
                LIFT,
                "May step a change a rule of its repository? The size. Its owner says that nothing within the rule meets the step's purpose: none",
                "x/app#2's block did not run, for want of write access: the last editor",
            ] {
                let question = asks(&host, "a", why);
                deciding_alone::settle_rows(&host.run, &Pace::fake(Host::now() + 1_000_000))
                    .expect("looked");
                for rest in [["--decision", "yes"], ["--why", "x"]] {
                    let words = [&rest[..], &["--why", "x"]].concat();
                    let words = if rest[0] == "--why" {
                        vec!["--give-up", "--why", "x"]
                    } else {
                        words
                    };
                    settled(&host, &question, &words).expect_err(why);
                }
                assert_eq!(rows(&host), [format!("question {question}")], "{why}");
                host.run.save_waiting(&[]).expect("none");
            }
        }
    }

    /// Words that the epic can't show are not written there, and an answer always wins.
    #[test]
    fn private_words_stay_private_and_an_answer_wins() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            let question = asks(&host, "a", "Which folder?");
            let private = ["--decision", "/Users/somebody/private", "--why", "x"];
            settled(&host, &question, &private).expect_err("a path");
            let note = host.run.table().expect("table").steps[0].note.clone();
            assert!(!note.contains("somebody"), "{note}");
            let words = format!("answer {question}: the second");
            record_answer(&host.looped.dir(), &question, &words, None, &Pace::fake(0))
                .expect("the answer");
            let why = settled(&host, &question, &["--decision", "the first", "--why", "x"]);
            assert!(why.expect_err("answered").contains("the operator answered"));
            let next = host.next();
            assert!(!next.contains("question:"), "{next}");
        }
    }

    /// A local path in a question of larch's own keeps nobody from deciding it, and stays out
    /// of what the epic shows.
    #[test]
    fn a_question_with_a_path_is_decided() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            let why = "Cannot read /Users/somebody/private/x.json: go on?";
            let question = asks(&host, "a", why);
            let said = ["--decision", "go on without it", "--why", "it is derived"];
            settled(&host, &question, &said).expect("decided");
            let note = host.run.table().expect("table").steps[0].note.clone();
            assert!(note.contains("go on without it"), "{note}");
            assert!(!note.contains("somebody"), "{note}");
            let before = deciding_alone::earlier(&host.run, &["a".to_owned()], why);
            assert_eq!(before.expect("read").len(), 1);
        }
    }

    /// A question of a broken session about an agent of no step held the epic for good,
    /// once the epic's review had added a child. Nothing is asked, and after an hour of
    /// silence the agent counts as ended.
    fn silent(kind: ForgeKind) {
        let mut host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
        let app = names(kind).app;
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "start b.1");
        let clone = host.step_dir("a").join("clones/app");
        let step = host.step_dir("a");
        fs::create_dir_all(clone.join(".git")).expect("clone");
        let remote = "[remote \"origin\"]\n\tpushurl = /its/own/place\n";
        fs::write(clone.join(".git/config"), remote).expect("config");
        // A run that can't be read may have a clone of the step too.
        let slug = host.run.epic().replace(['/', '#', '&'], "-");
        let runs = host.run.dir.parent().expect("the runs").to_path_buf();
        let unread = runs.join(format!("{slug}-earlier/epic"));
        // Nobody's run of the epic says nothing of it.
        fs::create_dir_all(runs.join("another/epic")).expect("another");
        let registry = host.looped.scratch().join("registry");
        let _job = leave(&step, &registry, "ci-1");
        host.started("b.1", "id-b", "b own");
        host.agent("id-a", "a own", Says::Quiet);
        host.agent("id-b", "b own", Says::Ended);
        host.agent("id-r", &format!("red-main {app}"), Says::Quiet);
        host.broken_off_quietly(2);
        host.read_on();
        // The agent of the repair holds no step.
        assert_eq!(host.next(), "wake b.2");
        host.agent("id-b", "b own", Says::Working);
        let waits = host.after(&["--started", "b.2", "--agent", "id-b"]);
        assert_eq!(waits, "wait -");
        assert_eq!(questions(&host), 0);
        assert!(clone.is_dir());
        // An hour later.
        fs::create_dir_all(&unread).expect("an unread run");
        assert!(an_hour_later(&host).contains("\tagent-id-r\t"));
        let done = verb(&["recover", "--run", &host.dir()]).expect("recovered");
        assert!(done.lines.iter().any(|it| it.starts_with("stopped a ci-1")));
        let kept = "kept the clones of a agent-id-a: ";
        let is_told = |line: &String| line.starts_with(kept) && line.contains("-earlier ");
        assert!(done.lines.iter().any(is_told), "{:?}", done.lines);
        assert!(clone.join(".git/config").is_file());
        assert!(!host.next().starts_with("start a."));
        fs::remove_dir_all(unread.parent().expect("the run")).expect("gone");
        let done = verb(&["recover", "--run", &host.dir()])
            .expect("recovered")
            .lines;
        let next = host.next();
        assert!(next.starts_with("start a."), "{next}");
        // Its job was stopped before.
        let at = |part: &str| done.iter().position(|line| line.starts_with(part));
        assert!(at("ended agent-id-a: ").is_some(), "{done:?}");
        // Its successor has a clone of its own, and the old one can push nothing.
        assert!(!clone.exists());
        let left = step.join("clones-left/app-1");
        let git = fs::read_to_string(left.join(".git")).expect("the clone left");
        assert!(git.starts_with("gitdir: /dev/null/"), "{git}");
        let config = fs::read_to_string(left.join("git-left/config"));
        assert_eq!(config.expect("its own"), remote);
        assert_eq!(questions(&host), 0);
    }

    #[test]
    fn a_silent_agent_of_a_broken_session_ends_by_itself() {
        KINDS.into_iter().for_each(silent);
    }

    /// Silence says nothing of a job: one whose list can't be read stays held, and a person
    /// is asked, until the list can be read again.
    #[test]
    fn a_job_that_cannot_be_read_never_counts_as_ended() {
        for kind in KINDS {
            let mut host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
            assert_eq!(host.next(), "start a.1");
            host.started("a.1", "id-a", "a own");
            host.agent("id-a", "a own", Says::Ended);
            let registry = host.looped.scratch().join("registry");
            fs::remove_dir_all(&registry).ok();
            fs::write(&registry, "no directory").expect("registry");
            host.broken_off_quietly(2);
            host.read_on();
            host.next();
            let why = host.run.waiting().expect("rows").remove(0).why;
            assert!(why.starts_with("Wall (person): Session 1 ("), "{why}");
            assert!(why.contains("(a/jobs)"), "{why}");
            // Nobody counts hours for it.
            let kept = host.looped.dir().join("silent.tsv");
            let kept = fs::read_to_string(kept).unwrap_or_default();
            assert!(!kept.contains("jobs"), "{kept}");
            fs::remove_file(&registry).expect("registry");
            host.next();
            assert_eq!(questions(&host), 0);
        }
    }

    /// A question that an earlier run left is settled by the same rule.
    #[test]
    fn a_question_of_an_earlier_run_is_settled_too() {
        for kind in KINDS {
            let mut host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
            asks(&host, "a", "skill stopped (a.1): one target is left");
            asks(&host, "b", "Which of two?");
            // The epic's state block keeps the rows from run to run.
            let rows_left = host.run.waiting().expect("rows");
            host.broken_off_quietly(2);
            host.run.save_waiting(&rows_left).expect("rows");
            host.read_on();
            let next = host.next();
            assert!(next.starts_with("judge question:"), "{next}");
            assert_eq!(questions(&host), 2);
        }
    }

    /// Refused answers of a child's review are asked for again after a pause.
    #[test]
    fn refused_answers_are_asked_for_again() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
            let why = "the review of step a can't go on after 4 calls: each answer to some work was refused";
            for pause in [600, 1200] {
                asks(&host, "a", why);
                let pace = |ahead| Pace::fake(Host::now() + ahead);
                deciding_alone::settle_rows(&host.run, &pace(pause - 100)).expect("looked");
                assert_eq!(questions(&host), 1);
                deciding_alone::settle_rows(&host.run, &pace(pause + 5)).expect("looked");
                assert_eq!(rows(&host), Vec::<String>::new());
            }
        }
    }

    /// A review that everyone declined is asked for no more: its step is given up.
    #[test]
    fn a_review_that_everyone_declined_is_given_up() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
            let why = "the review of step a can't go on after 3 calls: everyone who may do some work declined a part of it: the search";
            let handed = format!("escalate infra {why}");
            // Of another step it is taken for what passes.
            assert_eq!(deciding_alone::takes(&host.run, "b", &handed), Ok(true));
            let rows = host.run.waiting().expect("the rows");
            assert!(deciding::is_passing(&rows[0].why), "{}", rows[0].why);
            deciding_alone::withdraw(&host.run, &rows[0], "seen").expect("taken back");
            assert_eq!(deciding_alone::takes(&host.run, "a", &handed), Ok(true));
            deciding_alone::settle_rows(&host.run, &Pace::fake(Host::now())).expect("settled");
            assert_eq!(questions(&host), 0);
            let given_up = deciding_alone::given_up(&host.run).expect("the rows");
            assert!(
                matches!(&given_up[..], [(of, told)] if of == "a" && told.contains(why)),
                "{given_up:?}"
            );
            for at_start in [false, true] {
                assert_eq!(deciding_alone::try_again(&host.run, at_start), Ok(false));
            }
            assert_eq!(deciding_alone::given_up(&host.run), Ok(given_up));
        }
    }

    /// A rule's file in a folder with a space and an apostrophe in its name, as a printed
    /// command quotes it and not (#10681).
    #[test]
    fn a_rules_file_may_have_a_space_in_its_path() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            let dir = host.step_dir("a").join(ODD_FOLDER);
            fs::create_dir_all(&dir).expect("folder");
            assert!(ODD_FOLDER.contains(' ') && ODD_FOLDER.contains('\''));
            let file = dir.join("the rule.md").display().to_string();
            let quoted = larch_core::shell_quote(&file);
            for (n, path) in [&file, &quoted].into_iter().enumerate() {
                let text = format!("# The size {n}\n\nIt is too small for the step.\n");
                fs::write(Path::new(&file), text).expect("the rule");
                let filed = std::cell::RefCell::new(Vec::new());
                let own = |words: &[&str]| {
                    filed
                        .borrow_mut()
                        .extend(words.iter().map(|&it| it.to_owned()));
                    Ok(crate::implement_epic_commands::Outcome::ok(vec![
                        "filed".to_owned(),
                    ]))
                };
                let at = ("a", &*host.step_dir("a"));
                for line in [
                    format!("found rule x/app {path}"),
                    format!("escalate rule {path}"),
                ] {
                    assert_eq!(rule_change::settle(&host.run, at, &line, &own), Ok(true));
                }
                let filed = filed.into_inner();
                assert!(filed.contains(&"x/app".to_owned()), "{filed:?}");
                assert!(
                    filed.iter().any(|it| it.ends_with("the rule.md")),
                    "{filed:?}"
                );
            }
            assert_eq!(questions(&host), 2);
        }
    }
}
