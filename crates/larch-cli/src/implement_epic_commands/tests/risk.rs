//! A step's risk and its review panel (#9171): `log` checks a risk line by
//! the step's note under protocol 2, `panel` prints the panel of the last
//! risk line, and a resumed protocol-1 run refuses the phase as version 58
//! did. On both forges.
#[cfg(test)]
mod risk_tests {
    use super::super::{World, lines, names, v58_fixtures::v58_fixture_tests};
    use crate::implement_epic_commands::{LogArgs, PanelArgs, Run, checkpoint::start_run, steps};
    use larch_core::implement_epic::{
        forge::ForgeKind,
        risk::{WANT, no_risk},
        table::{StateTable, Step, StepKind},
        timeline::PHASES_1,
    };
    use std::{fs, path::Path};

    fn log(run: &Run, step: &str, phase: &str, text: &str) -> Result<(), String> {
        steps::log(&LogArgs {
            run: run.dir.clone(),
            step: step.to_owned(),
            phase: phase.to_owned(),
            text: text.to_owned(),
        })
        .map(|_| ())
    }

    fn panel(run: &Run, step: &str, add: &[&str]) -> Result<Vec<String>, String> {
        steps::panel(&PanelArgs {
            run: run.dir.clone(),
            step: step.to_owned(),
            add: add.iter().map(|name| (*name).to_owned()).collect(),
        })
        .map(|outcome| outcome.lines)
    }

    fn step_log(run: &Run, step: &str) -> String {
        fs::read_to_string(run.dir.join("steps").join(step).join("log.md")).unwrap_or_default()
    }

    /// A protocol-2 world whose table has a step per `(name, note)`.
    fn world(kind: ForgeKind, notes: &[(&str, &str)]) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.run.write("protocol", "2\n").expect("protocol");
        let steps = notes
            .iter()
            .enumerate()
            .map(|(i, (name, note))| {
                let mut step =
                    Step::new(name, StepKind::Issue, Some(&format!("{}#{}", n.app, i + 2)));
                step.note = (*note).to_owned();
                step
            })
            .collect();
        world
            .run
            .save_table(&StateTable::new(steps))
            .expect("table");
        world
    }

    fn the_risk_line_has_one_form(kind: ForgeKind) {
        let world = world(kind, &[("s1", "")]);
        let run = &world.run;
        assert_eq!(log(run, "s1", "risk", "easy one-line docs change"), Ok(()));
        for text in ["Easy x", "low x", "hard", "hard reason\nsecond line"] {
            assert_eq!(
                log(run, "s1", "risk", text),
                Err(WANT.to_owned()),
                "{text:?}"
            );
        }
        let written = step_log(run, "s1");
        assert_eq!(written.lines().count(), 1, "{written}");
        assert!(
            written.ends_with(" risk: easy one-line docs change\n"),
            "{written}"
        );
    }

    #[test]
    fn the_risk_line_has_one_form_on_github() {
        the_risk_line_has_one_form(ForgeKind::GitHub);
    }

    #[test]
    fn the_risk_line_has_one_form_on_gitlab() {
        the_risk_line_has_one_form(ForgeKind::GitLab);
    }

    fn a_note_forces_the_risk(kind: ForgeKind) {
        let world = world(kind, &[("s2", "risk: hard"), ("s3", "RISK: Risky")]);
        let run = &world.run;
        let error = log(run, "s2", "risk", "moderate small").expect_err("moderate");
        assert!(error.contains("`risk: hard`"), "{error}");
        assert_eq!(log(run, "s2", "risk", "hard it lands the panel"), Ok(()));
        assert_eq!(log(run, "s2", "risk", "risky it lands the panel"), Ok(()));
        let error = log(run, "s3", "risk", "hard x").expect_err("hard");
        assert!(error.contains("`RISK: Risky`"), "{error}");
        assert_eq!(log(run, "s3", "risk", "risky x"), Ok(()));
        assert_eq!(step_log(run, "s2").lines().count(), 2);
        assert_eq!(step_log(run, "s3").lines().count(), 1);
    }

    #[test]
    fn a_note_forces_the_risk_on_github() {
        a_note_forces_the_risk(ForgeKind::GitHub);
    }

    #[test]
    fn a_note_forces_the_risk_on_gitlab() {
        a_note_forces_the_risk(ForgeKind::GitLab);
    }

    fn the_panel_follows_the_last_risk(kind: ForgeKind) {
        let world = world(
            kind,
            &[("s1", ""), ("s2", ""), ("s3", ""), ("s5", ""), ("s6", "")],
        );
        let run = &world.run;
        log(run, "s1", "risk", "easy docs only").expect("easy");
        assert_eq!(
            panel(run, "s1", &[]),
            Ok(vec!["panel codex cursor".to_owned()])
        );
        log(run, "s2", "risk", "hard it lands").expect("hard");
        assert_eq!(
            panel(run, "s2", &[]),
            Ok(vec!["panel codex cursor opus".to_owned()])
        );
        log(run, "s3", "risk", "risky it lifts approvals").expect("risky");
        let fable = Ok(vec!["panel codex cursor opus fable".to_owned()]);
        assert_eq!(panel(run, "s3", &["fable"]), fable);
        assert_eq!(panel(run, "s3", &["fable", "fable"]), fable);
        assert_eq!(
            panel(run, "s3", &["gemini"]),
            Err(
                "unknown reviewer `gemini`: reviewers.tsv lists codex cursor opus fable".to_owned()
            )
        );
        // Rule 5: no risk line, no panel.
        assert_eq!(panel(run, "s5", &[]), Err(no_risk("s5")));
        assert!(!run.dir.join("steps/s5").exists(), "panel writes nothing");
        // A log that exists but cannot be read is an error, not "no risk".
        fs::create_dir_all(run.dir.join("steps/s6/log.md")).expect("log dir");
        let error = panel(run, "s6", &[]).expect_err("unreadable log");
        assert!(error.contains("steps/s6/log.md: "), "{error}");
        // Acceptance 5: the last risk line counts.
        log(run, "s1", "risk", "hard it grew").expect("hard");
        assert_eq!(
            panel(run, "s1", &[]),
            Ok(vec!["panel codex cursor opus".to_owned()])
        );
    }

    #[test]
    fn the_panel_follows_the_last_risk_on_github() {
        the_panel_follows_the_last_risk(ForgeKind::GitHub);
    }

    #[test]
    fn the_panel_follows_the_last_risk_on_gitlab() {
        the_panel_follows_the_last_risk(ForgeKind::GitLab);
    }

    /// Acceptance 6: a resumed version-58 run (protocol 1) refuses `risk` as
    /// version 58 did and takes every other phase with any text.
    fn protocol_one_has_no_risk(kind: ForgeKind) {
        let n = names(kind);
        let world = v58_fixture_tests::load(kind, &v58_fixture_tests::fixture_dir(kind, "live"));
        let started = lines(start_run(&v58_fixture_tests::start_run_v58(
            &world.scratch().join("s2"),
            n.epic,
            2,
            &[],
        )));
        let run = Run {
            dir: Path::new(started[0].strip_prefix("run ").expect("run line")).to_path_buf(),
        };
        assert_eq!(run.protocol(), Ok(1));
        let step = run.table().expect("table").steps[0].name.clone();
        let before = step_log(&run, &step);
        assert_eq!(
            log(&run, &step, "risk", "easy x"),
            Err("unknown phase `risk`".to_owned())
        );
        assert_eq!(step_log(&run, &step), before);
        for phase in PHASES_1 {
            assert_eq!(log(&run, &step, phase, "free words"), Ok(()), "{phase}");
        }
        assert_eq!(
            log(&run, &step, "note", "pushed the fix"),
            Ok(()),
            "protocol 1 checks no note's form"
        );
        assert_eq!(panel(&run, &step, &[]), Err(no_risk(&step)));
    }

    #[test]
    fn protocol_one_has_no_risk_on_github() {
        protocol_one_has_no_risk(ForgeKind::GitHub);
    }

    #[test]
    fn protocol_one_has_no_risk_on_gitlab() {
        protocol_one_has_no_risk(ForgeKind::GitLab);
    }
}
