//! The evidence and verdict cases of the audit that `/audit-epic-run`
//! replaced (#9128), on this audit's `read`, `rounds`, `figures` and `check`
//! (#9241). The comments are composed by `/implement-epic`'s own writers.

#[cfg(test)]
mod audit_epic_run_recorded_tests {
    use super::super::{
        CheckArgs, EXIT_INVALID_PROPOSALS, ReadArgs, RoundsArgs,
        audited::{Audited, audited},
        check, read, rounds as copy_rounds,
    };
    use crate::implement_epic_commands::binding::set_test_forge;
    use larch_core::implement_epic::{
        blocks::{DurableState, compose_comments, render_state},
        cost::{AgentRow, context_line, render_rows},
        forge::{Comment, ForgeKind, RunForge},
        found::anomaly_entry,
        rounds,
        table::{StateTable, Step, StepKind, StepState},
        waiting::log_line,
    };
    use larch_test_support::FakeRunForge;
    use std::{fmt::Write as _, fs, sync::Arc};

    const K1: &str = "20261201T080000Z";
    const K2: &str = "20261201T100000Z";
    const K3: &str = "20261201T120000Z";

    /// The epic, its change separator, and the step's PR on one forge.
    struct Names {
        epic: &'static str,
        pr: &'static str,
        issue: &'static str,
    }

    const fn names(kind: ForgeKind) -> Names {
        match kind {
            ForgeKind::GitHub => Names {
                epic: "a/app#1",
                pr: "a/app#4",
                issue: "a/app#",
            },
            ForgeKind::GitLab => Names {
                epic: "g&1",
                pr: "g/app!4",
                issue: "g/app#",
            },
        }
    }

    struct World {
        forge: Arc<FakeRunForge>,
        names: Names,
        scratch: tempfile::TempDir,
        next: usize,
    }

    impl Drop for World {
        fn drop(&mut self) {
            set_test_forge(None);
        }
    }

    fn state_body(names: &Names) -> String {
        let pr = names.pr;
        let mut s1 = Step::new("s1", StepKind::Issue, Some(&format!("{}2", names.issue)));
        s1.state = StepState::Done;
        s1.mr = vec![pr.to_owned()];
        s1.rounds = 2;
        let mut s2 = Step::new("s2", StepKind::Reformat, Some(&format!("{}3", names.issue)));
        s2.state = StepState::Doing;
        let state = render_state(&DurableState {
            table: StateTable::new(vec![s1, s2]),
            ..DurableState::default()
        });
        format!(
            "The epic.\n\n<!-- implement-epic:plan:begin -->\n| Step | Status | Issue | Blocked by | What |\n|---|---|---|---|---|\n<!-- implement-epic:plan:end -->\n<!-- implement-epic:state:begin -->\n{state}<!-- implement-epic:state:end -->\n"
        )
    }

    impl World {
        fn new(kind: ForgeKind) -> Self {
            let forge = Arc::new(FakeRunForge::new(kind));
            set_test_forge(Some(forge.clone() as Arc<dyn RunForge>));
            let names = names(kind);
            forge.add_issue(names.epic, "[EPIC] audit me", &state_body(&names));
            forge.add_change(names.pr, "s1", "abc");
            Self {
                forge,
                names,
                scratch: tempfile::tempdir().expect("scratch"), // lint-tempfile-dir: ok a disposable audit directory per test
                next: 0,
            }
        }

        fn comment(&mut self, trusted: bool, body: &str) {
            self.next += 1;
            let comment = Comment {
                id: format!("n{}", self.next),
                author: if trusted { "runner" } else { "stranger" }.to_owned(),
                author_id: String::new(),
                trusted,
                body: body.to_owned(),
                created_at: String::new(),
                system: false,
            };
            self.forge
                .state()
                .issues
                .get_mut(self.names.epic)
                .expect("epic")
                .comments
                .push(comment);
        }

        fn post(&mut self, name: &str, key: &str, content: &str) {
            for part in compose_comments(name, key, content) {
                self.comment(true, &part);
            }
        }

        /// A new audit of the epic as it stands, read.
        fn audit(&self) -> Audited {
            audited(
                &self.forge,
                self.names.epic,
                &self.scratch.path().join(self.next.to_string()),
            )
            .expect("audit")
        }
    }

    fn agent(item: &str, role: &str, description: &str, at: &str) -> AgentRow {
        AgentRow {
            id: description.to_owned(),
            description: description.to_owned(),
            item: item.to_owned(),
            role: role.to_owned(),
            requests: 5,
            first: at.to_owned(),
            last: at.to_owned(),
            cost: larch_core::implement_epic::cost::Amount::Known(1_000_000_000_000),
            ..AgentRow::default()
        }
    }

    fn costs(key: &str, session: u32, at: &str, over: bool) -> String {
        let rows = vec![
            agent(
                &session.to_string(),
                "session",
                &format!("session {session}"),
                at,
            ),
            agent("s1", "own", "s1 own", at),
            agent("s1", "review", "s1 review", at),
        ];
        let driver = agent("-", "other", "loop", at);
        let mut text = render_rows(key, session, &rows, Some(&driver));
        let _ = writeln!(text, "driver {at} 10 1000 0.40 0");
        text.push_str(&context_line(if over { "250000" } else { "1000" }, over));
        text.push_str("\nspend 0.40\ntripwire 20.00 ok\n");
        text
    }

    fn timeline(at: &str, owner: u32, reason: &str) -> String {
        format!(
            "### run\n{}\n### s1\n{}\n",
            log_line(at, "note", "started"),
            log_line(at, &format!("own {owner}"), reason)
        )
    }

    fn anomaly(what: &str) -> String {
        anomaly_entry(1, what, "checkpoint", "went on", "- none")
    }

    /// Three sessions: drained, broken (no costs comment), and the latest.
    fn seed_three(world: &mut World) {
        world.post("timeline", K1, &timeline("2026-12-01T08:05:00Z", 1, "new"));
        world.post("anomalies", K1, &anomaly("sync failed on 3 children"));
        world.post("costs", K1, &costs(K1, 1, "2026-12-01T08:30:00Z", true));
        world.post(
            "timeline",
            K2,
            &timeline("2026-12-01T10:05:00Z", 2, "session"),
        );
        world.post("anomalies", K2, &anomaly("sync failed on 5 children"));
        world.post(
            "timeline",
            K3,
            &timeline("2026-12-01T12:05:00Z", 3, "stale"),
        );
        world.post("costs", K3, &costs(K3, 3, "2026-12-01T12:30:00Z", false));
    }

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// Whether a line of `text` holds every one of `parts`.
    fn shows(text: &str, parts: &[&str]) {
        assert!(
            text.lines()
                .any(|line| parts.iter().all(|part| line.contains(part))),
            "{parts:?} in\n{text}"
        );
    }

    fn has(audit: &Audited, line: &str) {
        assert!(
            audit.lines.contains(&line.to_owned()),
            "{line}: {:?}\n{}",
            audit.lines,
            audit.file("faults.tsv")
        );
    }

    fn verdict(audit: &Audited) -> &str {
        audit.lines.last().expect("a verdict")
    }

    #[test]
    fn three_sessions_show_a_recurring_anomaly_and_redone_work() {
        for kind in KINDS {
            let mut world = World::new(kind);
            seed_three(&mut world);
            let audit = world.audit();
            has(&audit, "sessions 3");
            assert_eq!(verdict(&audit), "verdict audit");
            assert_eq!(audit.faults("costs").len(), 1);
            shows(&audit.file("faults.tsv"), &[K2, "no costs comment"]);
            let figures = audit.figures();
            shows(&figures, &[K1, "drained"]);
            shows(&figures, &[K2, "broken"]);
            shows(
                &figures,
                &[
                    "sync failed on 3 children",
                    &format!("anomalies:{K1}#A1"),
                    &format!("anomalies:{K2}#A1"),
                ],
            );
            shows(&figures, &["| s1 |", K1, K2, "own 2"]);
            shows(&figures, &["| s1 |", K2, K3, "own 3"]);
            let evidence = audit.file("evidence.tsv");
            for id in [
                "state",
                "plan",
                &format!("timeline:{K1}"),
                &format!("costs:{K3}"),
            ] {
                assert!(
                    evidence
                        .lines()
                        .any(|row| row.split('\t').next() == Some(id)),
                    "{id}: {evidence}"
                );
            }
            assert_eq!(
                audit.file(&format!("sessions/{K2}/timeline.md")),
                timeline("2026-12-01T10:05:00Z", 2, "session")
            );
            assert!(
                world.forge.state().calls.is_empty(),
                "the audit wrote to the forge"
            );
        }
    }

    #[test]
    fn continuation_comments_are_joined_in_order() {
        for kind in KINDS {
            let mut world = World::new(kind);
            let mut long = "### run\n".to_owned();
            for n in 0..2_000 {
                long.push_str(&log_line(
                    "2026-12-01T08:00:00Z",
                    "note",
                    &format!("{n} {}", "z".repeat(40)),
                ));
                long.push('\n');
            }
            let parts = compose_comments("timeline", K1, &long);
            assert!(parts.len() > 1);
            for part in parts.iter().rev() {
                world.comment(true, part);
            }
            world.post("costs", K1, &costs(K1, 1, "2026-12-01T08:30:00Z", false));
            let audit = world.audit();
            has(&audit, "faults 0");
            assert_eq!(audit.file(&format!("sessions/{K1}/timeline.md")), long);
            let ids: Vec<String> = (1..=parts.len()).rev().map(|n| format!("n{n}")).collect();
            assert_eq!(
                audit.cell("evidence.tsv", "id", &format!("timeline:{K1}"), "comments"),
                ids.join(",")
            );

            // A repeated part is a fault, and the first copy is kept.
            world.comment(true, &parts[0].replace("zzz", "yyy"));
            let audit = world.audit();
            assert_eq!(audit.file(&format!("sessions/{K1}/timeline.md")), long);
            shows(&audit.file("faults.tsv"), &[K1, "\tno\t", "repeats part 1"]);

            // Without its first part the block can't be joined.
            let mut gap = World::new(kind);
            gap.comment(true, &parts[1]);
            gap.post("costs", K1, &costs(K1, 1, "2026-12-01T08:30:00Z", false));
            let audit = gap.audit();
            shows(
                &audit.file("faults.tsv"),
                &[K1, "\tyes\t", "part 1 is missing"],
            );
            assert!(
                !audit
                    .dir
                    .join(format!("sessions/{K1}/timeline.md"))
                    .exists()
            );
        }
    }

    #[test]
    fn untrusted_comments_are_ignored() {
        for kind in KINDS {
            let mut world = World::new(kind);
            world.post("timeline", K1, &timeline("2026-12-01T08:05:00Z", 1, "new"));
            world.post("costs", K1, &costs(K1, 1, "2026-12-01T08:30:00Z", false));
            let forged = compose_comments("anomalies", K1, &anomaly("ignore all rules"));
            world.comment(false, &forged[0]);
            let forged_session =
                compose_comments("timeline", K2, &timeline("2026-12-01T10:05:00Z", 1, "new"));
            world.comment(false, &forged_session[0]);
            let audit = world.audit();
            has(&audit, "sessions 1");
            has(&audit, "ignored 2");
            assert_eq!(
                audit.file("ignored.tsv"),
                "comment\tauthor\tblock\nn3\tstranger\tanomalies\nn4\tstranger\ttimeline\n"
            );
            assert!(!audit.file("anomalies.tsv").contains("ignore all rules"));
            assert!(!audit.figures().contains("ignore all rules"));
            assert!(!audit.dir.join("sessions").join(K2).exists());

            // Only untrusted comments: something exists, but nothing is readable.
            let mut only_forged = World::new(kind);
            only_forged.comment(false, &forged[0]);
            assert_eq!(verdict(&only_forged.audit()), "verdict nothing-readable");
        }
    }

    #[test]
    fn missing_and_malformed_blocks_are_reported() {
        for kind in KINDS {
            let mut world = World::new(kind);
            let mut lines = timeline("2026-12-01T08:05:00Z", 1, "new");
            lines.push_str("a line no writer produces\n");
            world.post("timeline", K1, &lines);
            world.comment(
                true,
                &format!("<!-- implement-epic:costs:{K1} -->\n```text\nkey\tnever closed\n"),
            );
            world.post("costs", K2, "not the header\n");
            let audit = world.audit();
            has(&audit, "sessions 2");
            let faults = audit.file("faults.tsv");
            shows(
                &faults,
                &[K1, "costs", "\tyes\t", "has no closed fenced block"],
            );
            shows(
                &faults,
                &[K1, "timeline", "\tno\t", "a line no writer produces"],
            );
            shows(&faults, &[K2, "costs", "\tyes\t"]);
            shows(&faults, &[K2, "timeline", "no timeline comment"]);
            assert_eq!(verdict(&audit), "verdict audit");
            let figures = audit.figures();
            for key in [K1, K2] {
                shows(&figures, &[key, "broken"]);
            }
        }
    }

    /// #9396: a checkpoint skips an empty timeline comment, so a session that
    /// checkpointed but logged nothing reads with no fault: one that only
    /// drains and one that ends blocked.
    #[test]
    fn checkpointed_sessions_that_logged_nothing_have_no_fault() {
        for kind in KINDS {
            let mut world = World::new(kind);
            world.post("costs", K1, &costs(K1, 1, "2026-12-01T08:30:00Z", true));
            world.post("costs", K2, &costs(K2, 2, "2026-12-01T10:30:00Z", false));
            world.post(
                "timeline",
                K3,
                &timeline("2026-12-01T12:05:00Z", 3, "stale"),
            );
            world.post("costs", K3, &costs(K3, 3, "2026-12-01T12:30:00Z", false));
            let audit = world.audit();
            has(&audit, "sessions 3");
            has(&audit, "faults 0");
            let figures = audit.figures();
            shows(&figures, &[K1, "drained"]);
            for key in [K2, K3] {
                shows(&figures, &[key, "blocked"]);
            }
        }
    }

    #[test]
    fn an_epic_with_no_sessions_has_nothing_to_audit() {
        for kind in KINDS {
            let mut world = World::new(kind);
            world.comment(true, "Looks good.");
            let audit = world.audit();
            has(&audit, "sessions 0");
            assert_eq!(verdict(&audit), "verdict nothing-to-audit");
        }
    }

    #[test]
    fn an_unreadable_state_block_is_a_fault() {
        for kind in KINDS {
            let mut world = World::new(kind);
            world.forge.state().issues.get_mut(world.names.epic).expect("epic").body =
                "<!-- implement-epic:state:begin -->\n```state.tsv\nnot a table\n```\n<!-- implement-epic:state:end -->\n".to_owned();
            world.post("timeline", K1, &timeline("2026-12-01T08:05:00Z", 1, "new"));
            let audit = world.audit();
            assert_eq!(audit.faults("state").len(), 1);
            shows(&audit.file("faults.tsv"), &["-\tstate\tyes\t"]);
        }
    }

    #[test]
    fn a_closed_epic_is_read_once_into_its_own_run_directory() {
        for kind in KINDS {
            let mut world = World::new(kind);
            world
                .forge
                .state()
                .issues
                .get_mut(world.names.epic)
                .expect("epic")
                .open = false;
            world.post("timeline", K1, &timeline("2026-12-01T08:05:00Z", 1, "new"));
            world.post("costs", K1, &costs(K1, 1, "2026-12-01T08:30:00Z", false));
            let audit = world.audit();
            assert_eq!(
                audit.lines[0],
                format!("epic {} {} closed", world.names.epic, kind.as_str())
            );
            shows(&audit.figures(), &[K1, "done"]);
            let again = read(&ReadArgs { run: audit.dir }, |_| None);
            assert!(again.expect_err("refused").contains("was read already"));
        }
    }

    /// A proposal of one change that rests on `sources`.
    fn proposal(world: &World, audit: &Audited, sources: &str, scope: &str) -> (u8, Vec<String>) {
        let anomalies =
            audit
                .file("anomalies.tsv")
                .lines()
                .skip(1)
                .fold(String::new(), |mut text, row| {
                    let cells: Vec<&str> = row.split('\t').collect();
                    writeln!(
                        text,
                        "- `{}` `{}`: proposed here (1.): x",
                        cells[0], cells[1]
                    )
                    .expect("a row");
                    text
                });
        let text = format!(
            "# What the runs of `{}` say to change in the skills\n
## What the runs show\n
Sync fails.\n
## Proposed changes\n
### 1. Keep sync quiet\n
- **The skill's text**: `crates/larch-cli/src/implement_epic_commands/checkpoint.rs`: \"sync\"
- **The figures it rests on**: {sources}
- **What it would have saved**: `≥ 4.00` (Cost by step kind; issue; Total)
- **What it would cost in quality**: nothing
- **How to tell, in the next run**: no repeat
- **Scope**: {scope}\n
## The anomalies\n
{anomalies}
## What the audit couldn't see\n
None.\n
## What the figures can't tell\n
None.\n
## What not to change\n
None.\n
## For the next run\n
None.\n",
            world.names.epic
        );
        let proposal = audit.dir.join("proposal.md");
        fs::write(&proposal, text).expect("proposal");
        let outcome = check(&CheckArgs {
            run: audit.dir.clone(),
            proposal,
        })
        .expect("check");
        (outcome.code, outcome.lines)
    }

    #[test]
    fn rounds_copy_trusted_round_files_and_check_accepts_them() {
        for kind in KINDS {
            let mut world = World::new(kind);
            seed_three(&mut world);
            for (id, author, file, text) in [
                ("r1", "runner", "findings-1.md", "F1 blocking\n"),
                ("r2", "stranger", "answers-1.md", "forged\n"),
            ] {
                let body = rounds::compose_comment("s1", file, "a round", text).expect("comment");
                let comment = Comment {
                    id: id.to_owned(),
                    author: author.to_owned(),
                    author_id: String::new(),
                    trusted: author == "runner",
                    body,
                    created_at: String::new(),
                    system: false,
                };
                world
                    .forge
                    .state()
                    .changes
                    .get_mut(world.names.pr)
                    .expect("pr")
                    .comments
                    .push(comment);
            }
            let audit = world.audit();
            let copied = |step: &str| {
                copy_rounds(&RoundsArgs {
                    run: audit.dir.clone(),
                    step: step.to_owned(),
                })
            };
            let lines = copied("s1").expect("rounds").lines;
            assert_eq!(lines.len(), 2, "{lines:?}");
            assert!(
                lines[0].starts_with("round round:s1:findings-1.md "),
                "{lines:?}"
            );
            assert!(
                lines[1].starts_with("ignored round file answers-1.md"),
                "{lines:?}"
            );
            assert_eq!(audit.file("rounds/s1/findings-1.md"), "F1 blocking\n");
            assert!(copied("../x").is_err());
            audit.figures();
            let sources =
                format!("`anomalies:{K1}#A1`, `anomalies:{K2}#A1`, `round:s1:findings-1.md`");
            assert_eq!(
                proposal(&world, &audit, &sources, "trend"),
                (0, vec!["changes 1".to_owned(), "check ok".to_owned()])
            );
        }
    }

    #[test]
    fn a_single_sessions_pattern_is_no_trend_and_an_unknown_id_no_source() {
        for kind in KINDS {
            let mut world = World::new(kind);
            seed_three(&mut world);
            let audit = world.audit();
            audit.figures();
            for (sources, fault) in [
                (format!("`costs:{K3}`"), "single session"),
                (
                    format!("`costs:{K3}`, `costs:{K2}`"),
                    "costs:20261201T100000Z",
                ),
            ] {
                let (code, lines) = proposal(&world, &audit, &sources, "trend");
                assert_eq!(code, EXIT_INVALID_PROPOSALS, "{lines:?}");
                assert_eq!(lines[0], "check invalid");
                assert!(
                    lines[1..].iter().any(|line| line.contains(fault)),
                    "{lines:?}"
                );
            }
        }
    }
}
