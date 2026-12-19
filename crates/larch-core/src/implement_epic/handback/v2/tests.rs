#[cfg(test)]
mod handback_v2_tests {
    use super::super::*;
    use crate::implement_epic::{
        brief::{Phase, RoundWork},
        handback::recording::{self, Move},
        ops::RunLists,
        table::{Step, StepKind},
        timeline::Level,
    };
    use std::fmt::Write as _;

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER_HEAD: &str = "89abcdef0123456789abcdef0123456789abcdef";
    const THIRD_HEAD: &str = "fedcba9876543210fedcba9876543210fedcba98";
    const MERGED: &str = "c0ffee1c0ffee1c0ffee1c0ffee1c0ffee1c0ffe";

    /// A full protocol-2 hand-back of `verdict`, with `extra` replacing a key
    /// or, for a key not in the form, added as one more line.
    fn handback(verdict: &str, extra: &[(&str, &str)]) -> String {
        let mut fields: Vec<(String, String)> = [
            ("step", "7b"),
            ("verdict", verdict),
            ("mr", "o/r#10"),
            ("head", HEAD),
            ("merged", "-"),
            ("landing", "-"),
            ("approvals", "none"),
            ("done_by", "-"),
            ("red_after", "1"),
            ("risk", "moderate touches the parser"),
            ("reviewers", "review 1 codex cursor; check 2 cursor"),
            ("contested", "1"),
            ("settled", "accepted 2 agreed 1 majority 0 tie 0 dropped 1"),
            ("rounds", "2"),
            ("blocking", "3"),
            ("other", "1"),
            ("capped", "0"),
            ("decided_alone", "1"),
            ("escalate", "none"),
            ("found", "none"),
            ("next", "-"),
            ("left", "none"),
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
        let mut text = String::new();
        for (key, value) in &fields {
            let _ = writeln!(text, "{key}: {value}");
        }
        for line in lines {
            text.push_str(&line);
            text.push('\n');
        }
        text
    }

    fn without(text: &str, key: &str) -> String {
        let mut kept = String::new();
        for line in text
            .lines()
            .filter(|line| !line.starts_with(&format!("{key}:")))
        {
            let _ = writeln!(kept, "{line}");
        }
        kept
    }

    fn table(state: StepState, issue: Option<&str>) -> StateTable {
        let mut step = Step::new("7b", StepKind::Issue, issue);
        step.state = state;
        step.rounds = 3;
        step.decided_alone = Some(0);
        if state != StepState::Doing {
            step.mr = vec!["o/r#10".to_owned()];
            step.head = vec![OTHER_HEAD.to_owned()];
        }
        StateTable::new(vec![step])
    }

    fn lists() -> RunLists {
        RunLists {
            started: vec!["7b".to_owned()],
            finished: Vec::new(),
            running: vec!["7b".to_owned()],
        }
    }

    /// Record `parsed` as `record` does with every forge call made: its
    /// moves in order, then what adds. Nothing changes on a fault.
    fn record(
        table: &mut StateTable,
        lists: &mut RunLists,
        parsed: &OwnerHandbackV2,
    ) -> Result<Vec<String>, String> {
        let prepared = prepare(table, parsed)?;
        let (mut copy, mut copy_lists) = (table.clone(), lists.clone());
        for next in recording::moves(&prepared) {
            recording::make(&mut copy, &mut copy_lists, &prepared, &next)?;
        }
        let lines = recording::finish(&mut copy, &mut copy_lists, &prepared)?;
        *table = copy;
        *lists = copy_lists;
        Ok(lines)
    }

    fn refused(text: &str) -> String {
        parse_owner_v2(text, "7b").expect_err("refused")
    }

    #[test]
    fn a_full_agreed_hand_back_parses_and_records() {
        let text = format!(
            "{}approvals: approvals o/r#11|1|1\n",
            handback("agreed", &[("approvals", "approvals o/r#10|1|0")])
        );
        let parsed = parse_owner_v2(&text, "7b").expect("valid");
        assert_eq!(parsed.owner.head, [HEAD]);
        assert_eq!(
            parsed.risk.as_ref().map(|risk| risk.level),
            Some(Level::Moderate)
        );
        assert_eq!(
            parsed.settled,
            Some(Settled {
                accepted: 2,
                agreed: 1,
                majority: 0,
                tie: 0,
                dropped: 1
            })
        );
        assert_eq!(
            parsed.approvals,
            ["approvals o/r#10|1|0", "approvals o/r#11|1|1"]
        );
        let mut table = table(StepState::Doing, Some("o/r#1"));
        let mut lists = lists();
        let recorded = record(&mut table, &mut lists, &parsed).expect("record");
        assert_eq!(recorded, ["next agreed"]);
        let step = table.get("7b").expect("step");
        assert_eq!(step.state, StepState::Agreed);
        assert_eq!(
            (step.rounds, step.blocking, step.decided_alone),
            (3, 3, Some(1))
        );
        assert_eq!(lists.running, Vec::<String>::new());
    }

    #[test]
    fn decided_alone_is_set_only_above_the_states() {
        let parsed = parse_owner_v2(
            &handback("more", &[("decided_alone", "0"), ("next", "first review")]),
            "7b",
        )
        .expect("valid");
        for (state, wanted) in [(None, None), (Some(2), Some(2))] {
            let mut table = table(StepState::Doing, Some("o/r#1"));
            table.get_mut("7b").expect("step").decided_alone = state;
            record(&mut table, &mut lists(), &parsed).expect("record");
            assert_eq!(table.get("7b").expect("step").decided_alone, wanted);
        }
    }

    #[test]
    fn next_is_a_more_hand_backs_alone() {
        let parsed = parse_owner_v2(
            &handback("more", &[("next", "round 3 fix (start at finding 2)")]),
            "7b",
        )
        .expect("valid");
        let next = parsed.next.expect("next");
        assert_eq!(next.phase, Phase::Round(3, RoundWork::Fix));
        assert_eq!(next.advice.as_deref(), Some("start at finding 2"));
        assert!(refused(&handback("more", &[])).starts_with("a more hand-back names"));
        assert!(
            refused(&handback("more", &[("next", "later")]))
                .starts_with("\"next: later\" is no phase")
        );
        assert_eq!(
            refused(&handback("agreed", &[("next", "first review")])),
            "next is a more hand-back's alone"
        );
    }

    #[test]
    fn a_disputed_escalation_is_refused_and_stuck_is_taken() {
        assert_eq!(
            refused(&handback(
                "escalate",
                &[("escalate", "disputed findings-3.md 1,2")]
            )),
            "a review item is never escalated: the step's panel decides it, then its owner"
        );
        assert_eq!(
            refused(&handback("escalate", &[("escalate", "person decide")])),
            "unknown escalation kind `person`"
        );
        let parsed = parse_owner_v2(
            &handback(
                "escalate",
                &[("escalate", "stuck no-reviewer codex and cursor out")],
            ),
            "7b",
        )
        .expect("valid");
        assert_eq!(
            parsed.owner.escalate,
            ["stuck no-reviewer codex and cursor out"]
        );
    }

    #[test]
    fn heads_are_full_and_one_per_pr() {
        let short = refused(&handback("agreed", &[("head", &HEAD[..12])]));
        assert!(
            short.ends_with("want each PR's head as its 40 hex digits (git rev-parse of its branch), or - for one merged already"),
            "{short}"
        );
        assert!(
            refused(&handback("agreed", &[("head", &HEAD.to_ascii_uppercase())]))
                .contains("no full head")
        );
        let two = format!("-,{HEAD}");
        let parsed = parse_owner_v2(
            &handback("agreed", &[("mr", "o/r#10,o/r#11"), ("head", &two)]),
            "7b",
        )
        .expect("valid");
        assert_eq!(parsed.owner.head, ["-", HEAD]);
        assert_eq!(
            refused(&handback("agreed", &[("mr", "o/r#10,o/r#11")])),
            "one head per PR"
        );
        // A `-` keeps the row's head of that PR, wherever the row holds
        // it, and needs one.
        let row = |mr: &[&str], head: &[&str]| {
            let mut table = table(StepState::Review, Some("o/r#1"));
            let step = table.get_mut("7b").expect("step");
            step.mr = mr.iter().map(|pr| (*pr).to_owned()).collect();
            step.head = head.iter().map(|head| (*head).to_owned()).collect();
            table
        };
        let staged = |mr: &str| {
            parse_owner_v2(&handback("agreed", &[("mr", mr), ("head", &two)]), "7b").expect("valid")
        };
        for (mr, kept) in [("o/r#10,o/r#11", OTHER_HEAD), ("o/r#11,o/r#10", THIRD_HEAD)] {
            let mut table = row(&["o/r#10", "o/r#11"], &[OTHER_HEAD, THIRD_HEAD]);
            record(&mut table, &mut lists(), &staged(mr)).expect("record");
            assert_eq!(table.get("7b").expect("step").head, [kept, HEAD], "{mr}");
        }
        // A stacked PR added since the last record, the first merged.
        let mut table = row(&["o/r#10"], &[OTHER_HEAD]);
        record(&mut table, &mut lists(), &parsed).expect("record");
        assert_eq!(table.get("7b").expect("step").head, [OTHER_HEAD, HEAD]);
        // Another PR's head is never kept.
        let mut table = row(&["o/r#10", "o/r#11"], &[OTHER_HEAD, THIRD_HEAD]);
        assert_eq!(
            record(&mut table, &mut lists(), &staged("o/r#12,o/r#11")),
            Err("head - for o/r#12: the step's row has no head of it to keep".to_owned())
        );
        let mut bare = self::table(StepState::Doing, Some("o/r#1"));
        assert_eq!(
            record(&mut bare, &mut lists(), &parsed),
            Err("head - for o/r#10: the step's row has no head of it to keep".to_owned())
        );
    }

    #[test]
    fn counts_are_bare_numbers() {
        for (key, value, want) in [
            ("rounds", "0 (count failed)", "0 for none"),
            ("contested", "two", "0 for none"),
            ("decided_alone", "+1", "0 for none"),
            ("blocking", "1 blocking", "or - for a review"),
            ("other", "", "or - for a review"),
        ] {
            let fault = refused(&handback("more", &[(key, value), ("next", "first review")]));
            assert!(
                fault.starts_with(&format!(
                    "\"{key}: {value}\" is no number: want a bare number"
                )) && fault.contains(want),
                "{fault}"
            );
        }
        assert_eq!(
            refused(&handback(
                "escalate",
                &[
                    ("rounds", "0 (count failed)"),
                    ("escalate", "infra ci down")
                ]
            )),
            "\"rounds: 0 (count failed)\" is no number: want a bare number, 0 for none, and any explanation on an escalate line"
        );
        // An annotation copied from the form, three spaces then `(`, is dropped.
        let parsed = parse_owner_v2(
            &handback("agreed", &[("blocking", "-   (first review only)")]),
            "7b",
        )
        .expect("valid");
        assert_eq!(parsed.owner.blocking, None);
    }

    #[test]
    fn blocking_dash_lands_only_a_step_in_review() {
        let parsed =
            parse_owner_v2(&handback("agreed", &[("blocking", "-")]), "7b").expect("valid");
        let mut review = table(StepState::Review, Some("o/r#1"));
        record(&mut review, &mut lists(), &parsed).expect("record");
        assert_eq!(review.get("7b").expect("step").state, StepState::Agreed);
        let mut doing = table(StepState::Doing, Some("o/r#1"));
        let before = doing.clone();
        let fault = record(&mut doing, &mut lists(), &parsed).expect_err("refused");
        assert!(
            fault.starts_with("blocking - is for a step already in review"),
            "{fault}"
        );
        assert_eq!(doing, before);
    }

    #[test]
    fn done_by_is_the_merged_pr_or_a_line_naming_none() {
        let done = |value: &str| {
            parse_owner_v2(
                &handback(
                    "already-done",
                    &[
                        ("mr", "-"),
                        ("head", "-"),
                        ("blocking", "-"),
                        ("done_by", value),
                        ("risk", "-"),
                    ],
                ),
                "7b",
            )
        };
        let pr = done("acme/widgets#12").expect("a PR");
        assert_eq!(
            (pr.owner.done_by.as_deref(), pr.done_why),
            (Some("acme/widgets#12"), None)
        );
        let mr = done("acme/widgets!12").expect("an MR");
        assert_eq!(mr.owner.done_by.as_deref(), Some("acme/widgets!12"));
        let why = done("answered on the issue, nothing to change").expect("a why");
        assert_eq!(
            (why.owner.done_by, why.done_why.as_deref()),
            (None, Some("answered on the issue, nothing to change"))
        );
        assert!(
            done("see acme/widgets#12 for the history").is_ok(),
            "# names issues too"
        );
        for named in [
            "see https://example.com/acme/widgets/pull/12",
            "see https://gitlab.example.com/a/b/-/merge_requests/3",
            "done by !12",
        ] {
            assert_eq!(
                done(named).map(|_| ()),
                Err("done_by is the merged PR alone, or a line naming no PR".to_owned()),
                "{named}"
            );
        }
        assert_eq!(
            done("-").map(|_| ()),
            Err("already-done needs done_by".to_owned())
        );
        assert_eq!(
            refused(&handback("agreed", &[("done_by", "o/r#9")])),
            "done_by is an already-done hand-back's alone"
        );
        assert!(
            refused(&handback("already-done", &[("done_by", "o/r#9")]))
                .starts_with("already-done carries")
        );
    }

    #[test]
    fn a_done_why_moves_the_step_done() {
        let parsed = parse_owner_v2(
            &handback(
                "already-done",
                &[
                    ("mr", "-"),
                    ("head", "-"),
                    ("blocking", "-"),
                    ("done_by", "nothing to change"),
                    ("risk", "-"),
                ],
            ),
            "7b",
        )
        .expect("valid");
        let why = "nothing to change".to_owned();
        assert_eq!(
            recording::moves(&parsed),
            [
                Move::Fields,
                Move::LogWhy(why.clone()),
                Move::Note,
                Move::Status,
                Move::Done(why),
            ]
        );
        let mut table = table(StepState::Doing, Some("o/r#1"));
        record(&mut table, &mut lists(), &parsed).expect("record");
        assert_eq!(table.get("7b").expect("step").state, StepState::Done);
    }

    #[test]
    fn left_is_for_a_landed_step_with_an_issue() {
        for (verdict, key, value) in [
            ("escalate", "escalate", "infra ci down"),
            ("already-done", "done_by", "nothing to change"),
        ] {
            let fault = refused(&handback(
                verdict,
                &[("left", "the docs part"), (key, value)],
            ));
            assert!(
                fault.starts_with("left is for merged"),
                "{verdict}: {fault}"
            );
        }
        let parsed =
            parse_owner_v2(&handback("agreed", &[("left", "the docs part")]), "7b").expect("valid");
        assert_eq!(parsed.left.as_deref(), Some("the docs part"));
        let mut table = table(StepState::Doing, None);
        assert_eq!(
            record(&mut table, &mut lists(), &parsed),
            Err("`7b` has no issue: give `left: none`".to_owned())
        );
        assert!(
            parse_owner_v2(&handback("agreed", &[("left", "-")]), "7b")
                .expect("valid")
                .left
                .is_none()
        );
    }

    #[test]
    fn the_risk_is_no_lower_than_the_steps_note_forces() {
        let easy =
            parse_owner_v2(&handback("agreed", &[("risk", "easy one line")]), "7b").expect("valid");
        let mut table = table(StepState::Doing, Some("o/r#1"));
        table.get_mut("7b").expect("step").note = "Risk: hard, the parser".to_owned();
        let before = table.clone();
        assert_eq!(
            record(&mut table, &mut lists(), &easy),
            Err("\"risk: easy one line\": the step's note `Risk: hard, the parser` says `Risk: hard`: log `hard` or higher, not `easy`".to_owned())
        );
        assert_eq!(table, before);
        let hard = parse_owner_v2(&handback("agreed", &[("risk", "hard the parser")]), "7b")
            .expect("valid");
        record(&mut table, &mut lists(), &hard).expect("record");
    }

    #[test]
    fn the_whole_form_is_checked() {
        let full = handback("agreed", &[]);
        assert_eq!(
            refused(&without(&full, "contested")),
            "missing key `contested`"
        );
        assert_eq!(refused(&without(&full, "next")), "missing key `next`");
        assert_eq!(
            refused(&handback("agreed", &[("verdicts", "x")])),
            "unknown key `verdicts`"
        );
        assert_eq!(
            refused(&format!("{full}risk: easy again\n")),
            "duplicate key `risk`"
        );
        for bad in [
            "accepted 1 agreed 1 majority 0 tie 0",
            "agreed 1 accepted 1 majority 0 tie 0 dropped 0",
            "accepted 1 agreed one majority 0 tie 0 dropped 0",
        ] {
            assert!(
                refused(&handback("agreed", &[("settled", bad)])).contains("want accepted <n>"),
                "{bad}"
            );
        }
        assert!(parse_owner_v2(&handback("agreed", &[("settled", "-")]), "7b").is_ok());
        assert_eq!(
            refused(&handback("merged", &[("risk", "-"), ("merged", MERGED)])),
            "merged needs a level of risk: want risk: <easy|moderate|hard|risky> <reason>"
        );
        assert!(
            refused(&handback("agreed", &[("risk", "huge yes")]))
                .contains("want <easy|moderate|hard|risky>")
        );
        assert_eq!(
            refused(&handback(
                "merged",
                &[
                    ("mr", "o/r#10,o/r#11"),
                    ("head", &format!("{HEAD},{HEAD}")),
                    ("merged", MERGED)
                ]
            )),
            "merged needs one merge commit per PR, none -"
        );
        assert_eq!(
            refused(&handback("agreed", &[("reviewers", "")])),
            "reviewers is blank: give it, or -"
        );
        for verdict in ["agreed", "escalate"] {
            assert_eq!(
                refused(&handback(
                    verdict,
                    &[("left", ""), ("escalate", "infra ci down")]
                )),
                "left is blank: give it, or none",
                "{verdict}"
            );
        }
        assert_eq!(
            refused(&handback("more", &[("left", ""), ("next", "first review")])),
            "left is blank: give it, or none"
        );
        assert!(
            refused(&handback("agreed", &[("step", "8")])).starts_with("the hand-back is for step")
        );
    }
}
