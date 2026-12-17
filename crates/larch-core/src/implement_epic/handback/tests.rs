#[cfg(test)]
mod handback_tests {
    use super::super::*;
    use crate::implement_epic::table::{Step, StepKind, StepState};

    fn handback(verdict: &str, extra: &[(&str, &str)]) -> String {
        let mut fields: Vec<(String, String)> = [
            ("step", "7b"),
            ("verdict", verdict),
            ("mr", "o/r#10"),
            ("head", "abcdef1"),
            ("merged", "-"),
            ("landing", "-"),
            ("done_by", "-"),
            ("red_after", "1"),
            ("rounds", "2"),
            ("blocking", "3"),
            ("other", "1"),
            ("capped", "0"),
        ]
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect();
        let mut lines = Vec::new();
        for (key, value) in extra {
            if let Some(field) = fields.iter_mut().find(|(k, _)| k == key) {
                field.1 = (*value).to_owned();
            } else {
                lines.push(format!("{key}: {value}"));
            }
        }
        let mut text = fields
            .iter()
            .map(|(key, value)| format!("{key}: {value}"))
            .collect::<Vec<_>>()
            .join("\n");
        text.push('\n');
        for line in lines {
            text.push_str(&line);
            text.push('\n');
        }
        text
    }

    fn table() -> StateTable {
        let mut step = Step::new("7b", StepKind::Issue, Some("o/r#1"));
        step.state = StepState::Doing;
        step.rounds = 3;
        step.red_after = 1;
        StateTable::new(vec![step])
    }

    fn lists() -> RunLists {
        RunLists {
            started: vec!["7b".to_owned()],
            finished: Vec::new(),
            running: vec!["7b".to_owned()],
        }
    }

    #[test]
    fn a_merged_hand_back_records_in_one_operation() {
        let text = handback(
            "merged",
            &[
                ("merged", "1234567"),
                ("landing", "merged 7b"),
                ("found", "flaky test in x"),
            ],
        );
        let parsed = parse_owner(&text, "7b").expect("valid");
        let mut table = table();
        let mut lists = lists();
        let recorded = record_owner(&mut table, &mut lists, &parsed, "t").expect("record");
        assert_eq!(
            recorded.lines,
            ["landed o/r 1234567", "found flaky test in x", "next merged"]
        );
        let step = table.get("7b").expect("step");
        assert_eq!(step.state, StepState::Merged);
        assert_eq!(step.rounds, 3, "the higher count is kept");
        assert_eq!(step.blocking, 3);
        assert_eq!(step.red_after, 2, "red_after adds");
        assert_eq!(step.review, Review::Agreed);
        assert_eq!(lists.running.len(), 0);
        assert_eq!(lists.finished, ["7b"]);
    }

    #[test]
    fn review_required_adds_an_approval_row() {
        let text = handback(
            "review-required",
            &[("landing", "review-required o/r#10 code owner")],
        );
        let parsed = parse_owner(&text, "7b").expect("valid");
        let mut table = table();
        let mut lists = lists();
        let recorded = record_owner(&mut table, &mut lists, &parsed, "t").expect("record");
        let approval = recorded.approval.expect("row");
        assert_eq!(approval.reference, "o/r#10");
        assert_eq!(approval.holds, ["7b"]);
        assert_eq!(approval.why, "code owner");
        assert_eq!(table.get("7b").expect("step").state, StepState::Agreed);
    }

    #[test]
    fn escalations_and_already_done_record() {
        let text = handback(
            "escalate",
            &[
                ("escalate", "disputed findings-3.md 2,4"),
                ("escalate", "question which api"),
            ],
        );
        let parsed = parse_owner(&text, "7b").expect("valid");
        let mut table = table();
        let mut lists = lists();
        let recorded = record_owner(&mut table, &mut lists, &parsed, "t").expect("record");
        assert_eq!(recorded.lines.len(), 3);
        assert_eq!(table.get("7b").expect("step").review, Review::Disputed);
        assert_eq!(
            table.get("7b").expect("step").state,
            StepState::Review,
            "a reviewed step resumes in review"
        );

        let text = handback(
            "already-done",
            &[
                ("mr", "-"),
                ("head", "-"),
                ("blocking", "-"),
                ("other", "-"),
                ("done_by", "o/r#4"),
            ],
        );
        let parsed = parse_owner(&text, "7b").expect("valid");
        let mut table = self::table();
        let recorded = record_owner(&mut table, &mut lists, &parsed, "t").expect("record");
        assert_eq!(recorded.already_done.as_deref(), Some("o/r#4"));
        assert_eq!(table.get("7b").expect("step").state, StepState::Done);
    }

    #[test]
    fn every_fault_is_refused() {
        let faults: Vec<String> = vec![
            handback("merged", &[]).replace("capped: 0\n", ""),
            format!("{}capped: 1\n", handback("more", &[])),
            handback("more", &[("step", "8")]),
            handback("bogus", &[]),
            handback("more", &[("escalate", "weird thing")]),
            handback("more", &[("rounds", "x")]),
            handback("agreed", &[("mr", "-"), ("head", "-")]),
            handback("agreed", &[("blocking", "-")]),
            handback("agreed", &[("escalate", "stuck no")]),
            handback("merged", &[("merged", "-")]),
            handback(
                "review-required",
                &[("landing", "review-required o/r#99 x")],
            ),
            handback("agreed", &[("landing", "merged 7b")]),
            handback("escalate", &[]),
            handback("already-done", &[("blocking", "-"), ("other", "-")]),
            handback(
                "already-done",
                &[("mr", "-"), ("head", "-"), ("blocking", "-")],
            ),
            handback(
                "already-done",
                &[
                    ("mr", "-"),
                    ("head", "-"),
                    ("blocking", "2"),
                    ("done_by", "o/r#4"),
                ],
            ),
            handback("more", &[("done_by", "nope")])
                .replace("verdict: more", "verdict: already-done"),
            handback("more", &[("mr", "bad")]),
            handback("more", &[("head", "zz")]),
            handback("more", &[("head", "abcdef1,abcdef2")]),
            "not a key value line\n".to_owned(),
            format!("{}color: blue\n", handback("more", &[])),
        ];
        for text in &faults {
            assert!(parse_owner(text, "7b").is_err(), "accepted: {text}");
        }
        let agreed = parse_owner(&handback("agreed", &[("landing", "blocked tries 5")]), "7b");
        assert!(agreed.is_ok());
    }

    #[test]
    fn a_note_or_next_line_is_refused_naming_the_step_log() {
        for line in ["note: CI was red once", "next: run the review"] {
            let text = format!("{}{line}\n", handback("more", &[]));
            let key = line.split(':').next().unwrap_or_default();
            assert_eq!(
                parse_owner(&text, "7b"),
                Err(format!(
                    "unknown key `{key}`: put notes in the step log with `log --phase note`"
                ))
            );
        }
        let other = format!("{}color: blue\n", handback("more", &[]));
        assert_eq!(
            parse_owner(&other, "7b"),
            Err("unknown key `color`".to_owned())
        );
    }

    #[test]
    fn a_refused_record_changes_nothing() {
        let parsed =
            parse_owner(&handback("merged", &[("merged", "1234567")]), "7b").expect("valid");
        let mut table = table();
        table.steps[0].state = StepState::Done;
        let before = table.clone();
        let mut lists = lists();
        assert!(record_owner(&mut table, &mut lists, &parsed, "t").is_err());
        assert_eq!(table, before);
        assert_eq!(lists.running, ["7b"]);
    }

    #[test]
    fn worker_counts_match_their_files() {
        let findings = "## 1. blocking: a\nx\n## 2. not blocking: b\n## 3. blocking: c\n";
        let claim = WorkerClaim::Findings {
            blocking: 2,
            not_blocking: 1,
        };
        assert_eq!(check_worker(findings, claim), Ok(()));
        assert!(
            check_worker(
                findings,
                WorkerClaim::Findings {
                    blocking: 1,
                    not_blocking: 1
                }
            )
            .is_err()
        );
        assert_eq!(
            check_worker(
                "",
                WorkerClaim::Findings {
                    blocking: 0,
                    not_blocking: 0
                }
            ),
            Ok(())
        );
        assert!(check_worker("## 1. blocking: a\n## 1. blocking: b\n", claim).is_err());
        assert!(check_worker("## 1. maybe: a\n", claim).is_err());
        // #9363: a `## ` line with no `<n>. ` number is text.
        assert_eq!(
            check_worker(
                "## x. blocking: a\n## blocking\n",
                WorkerClaim::Findings {
                    blocking: 0,
                    not_blocking: 0
                }
            ),
            Ok(())
        );
        let answers = "## 1. fixed in abcdef1\n## 2. disputed\n## 3. later\n";
        let claim = WorkerClaim::Answers {
            fixed: 1,
            disputed: 1,
            later: 1,
        };
        assert_eq!(check_worker(answers, claim), Ok(()));
        assert!(check_worker("## 1. fixed in nope\n", claim).is_err());
        assert!(check_worker("## 1. fixed\n", claim).is_err());
    }

    // #9302: a protocol-1 findings file shows the heads and files it read.
    #[test]
    fn findings_carry_evidence_of_a_review() {
        let clean = "heads: abcdef1\nread: a.rs docs/b.md\n";
        assert_eq!(check_review_evidence(clean), Ok(()));
        let stacked = "heads: abcdef1 1234567\nread: a.rs\n\n## 1. blocking: a\nread: x\n";
        assert_eq!(check_review_evidence(stacked), Ok(()));
        let commas = "heads: abcdef1,1234567\nread: a.rs, docs/b.md\n";
        assert_eq!(check_review_evidence(commas), Ok(()));
        for refused in [
            "",
            "read: a.rs\n",
            "heads: abcdef1\n",
            "heads:\nread: a.rs\n",
            "heads: main\nread: a.rs\n",
            "heads: abcdef1\nread:\n",
            "heads: ,\nread: a.rs\n",
            "heads: abcdef1,main\nread: a.rs\n",
            "heads: abcdef1\nread: ,\n",
            "## 1. blocking: a\nheads: abcdef1\nread: a.rs\n",
        ] {
            assert!(check_review_evidence(refused).is_err(), "{refused:?}");
        }
    }
}
