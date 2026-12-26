#[cfg(test)]
mod unfinished_tests {
    use super::super::*;
    use crate::implement_epic::{
        handback::{
            recording::{digest, moves},
            v2::{parse_owner_v2, prepare},
        },
        table::StepKind,
    };

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    /// A hand-back of `verdict` for step `a` at `o/r#10`, with `red` reds and
    /// `blocking`.
    fn parsed(verdict: &str, red: u32, blocking: &str) -> OwnerHandbackV2 {
        let landing = if verdict == "review-required" {
            "review-required o/r#10 needs a person"
        } else {
            "-"
        };
        let (next, mr, head) = match verdict {
            "more" => ("round 2 fix", "o/r#10", HEAD),
            "already-done" => ("-", "-", "-"),
            _ => ("-", "o/r#10", HEAD),
        };
        let (merged, landing) = match verdict {
            "merged" => ("c0ffee1c0ffee1c0ffee1c0ffee1c0ffee1c0ffe", "merged"),
            _ => ("-", landing),
        };
        let escalate = match verdict {
            "escalate" => "infra ci down",
            _ => "none",
        };
        let done = if verdict == "already-done" {
            "o/r#9"
        } else {
            "-"
        };
        let text = format!(
            "step: a\nverdict: {verdict}\nmr: {mr}\nhead: {head}\nmerged: {merged}\nlanding: {landing}\napprovals: none\ndone_by: {done}\nred_after: {red}\nrisk: easy a word\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 2\nblocking: {blocking}\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: {escalate}\nfound: none\nnext: {next}\nleft: none\n"
        );
        parse_owner_v2(&text, "a").expect("valid")
    }

    fn table(state: StepState, red: u32) -> StateTable {
        let mut step = Step::new("a", StepKind::Issue, Some("o/r#1"));
        step.state = state;
        step.red_after = red;
        step.mr = vec!["o/r#10".to_owned()];
        step.head = vec![HEAD.to_owned()];
        StateTable {
            steps: vec![step],
            protocol: 2,
        }
    }

    fn begun(state: StepState, handback: &OwnerHandbackV2) -> Unfinished {
        let table = table(state, 2);
        let prepared = prepare(&table, handback).expect("prepared");
        let moves = moves(&prepared);
        let (rows, whole) = rows(&table, &RunLists::default(), &prepared, &moves);
        Unfinished {
            run: "/runs/r1".to_owned(),
            digest: digest(b"text"),
            owner: "a own".to_owned(),
            verdict: handback.owner.verdict.as_str().to_owned(),
            began: "2026-12-25T12:00:00.5Z".parse().expect("time"),
            moves: moves.iter().map(Move::describe).collect(),
            whole,
            rows,
            unclear: None,
            question: None,
            rest: Vec::new(),
            landing: None,
            shown: None,
        }
    }

    #[test]
    fn a_file_reads_back_and_another_version_is_refused() {
        let mut kept = begun(StepState::Review, &parsed("agreed", 1, "-"));
        assert_eq!(Unfinished::parse(&kept.render()), Ok(kept.clone()));
        kept.unclear = Some("why".to_owned());
        kept.question = Some(Asked {
            reference: "q1".to_owned(),
            since: "2026-12-25T00:00:00Z".to_owned(),
        });
        let step = "a-rest".to_owned();
        kept.rest = vec![
            Chosen::Proposed { step: step.clone() },
            Chosen::Sibling { step: step.clone() },
            Chosen::Part { step, issue: None },
        ];
        let text = kept.render();
        assert_eq!(Unfinished::parse(&text), Ok(kept));
        let later = text.replace("\"version\": 1", "\"version\": 2");
        assert_eq!(
            Unfinished::parse(&later),
            Err("its version is 2, not 1".to_owned())
        );
        assert!(Unfinished::parse("").is_err());
    }

    #[test]
    fn a_saved_end_reads_as_the_start_and_a_save_of_it_keeps_the_end() {
        let kept = begun(StepState::Review, &parsed("review-required", 1, "-"));
        let start = kept.rows[0].clone();
        let mut end = kept.rows.last().expect("end").clone();
        assert_eq!((end.state, end.red_after), (StepState::Agreed, 3));
        assert!(kept.saved(&end) && !kept.saved(&start));
        // Another command's cells are no part of the recording.
        end.blocked_by = vec!["b".to_owned()];
        let mut read = end.clone();
        kept.hide(&mut read);
        assert_eq!((read.state, read.red_after), (StepState::Review, 2));
        assert_eq!(read.blocked_by, ["b"]);
        kept.keep(&mut read, &end);
        assert_eq!(read, end);
        // A row the recording never leaves is shown, and saved, as it is.
        let mut other = end.clone();
        other.red_after = 9;
        assert!(!kept.explains(&other));
        let mut shown = other.clone();
        kept.hide(&mut shown);
        assert_eq!(shown, other);
        kept.keep(&mut shown, &end);
        assert_eq!(shown, other);
    }

    #[test]
    fn only_the_same_text_of_the_same_owner_is_admitted() {
        let kept = begun(StepState::Review, &parsed("agreed", 1, "-"));
        assert_eq!(kept.admit(&digest(b"text"), "a own"), Ok(()));
        assert!(kept.admit(&digest(b"edited"), "a own").is_err());
        let later = kept
            .admit(&digest(b"text"), "a own 2")
            .expect_err("another");
        assert!(later.contains("`a own`") && later.contains("`a own 2`"));
    }

    #[test]
    fn a_receipt_of_the_same_text_from_before_it_began_does_not_finish_it() {
        let kept = begun(StepState::Review, &parsed("agreed", 1, "-"));
        let receipt = |when: &str| RecordLine {
            digest: digest(b"text"),
            path: "/h".to_owned(),
            verdict: "agreed".to_owned(),
            when: when.parse().expect("time"),
        };
        assert!(!kept.finished_by(None));
        assert!(!kept.finished_by(Some(&receipt("2026-12-25T12:00:00Z"))));
        assert!(kept.finished_by(Some(&receipt("2026-12-25T12:00:01Z"))));
    }

    #[test]
    fn a_refused_move_leaves_no_end() {
        let handback = parsed("already-done", 1, "-");
        let kept = begun(StepState::Doing, &handback);
        assert!(!kept.whole);
        assert!(!kept.saved(kept.rows.last().expect("row")));
    }

    #[test]
    fn what_an_earlier_larch_left_is_told_or_asked_about() {
        let read = |state, red, handback: &OwnerHandbackV2, marked| {
            earlier(&table(state, red).steps[0], handback, marked)
        };
        let start = |found| match found {
            Earlier::Saved(start) => ("saved", start.state, start.red_after),
            Earlier::Moved(start) => ("moved", start.state, start.red_after),
            Earlier::Unclear(start, _) => ("unclear", start.state, start.red_after),
            Earlier::Nothing => panic!("nothing"),
        };
        let (review, agreed) = (StepState::Review, StepState::Agreed);
        let one = parsed("agreed", 1, "0");
        assert_eq!(read(review, 1, &one, false), Earlier::Nothing);
        assert_eq!(start(read(agreed, 1, &one, false)), ("unclear", review, 1));
        assert_eq!(start(read(agreed, 3, &one, true)), ("saved", review, 2));
        // Its reds can't be in a smaller total.
        assert_eq!(start(read(agreed, 0, &one, false)), ("moved", review, 0));
        assert_eq!(start(read(agreed, 0, &one, true)), ("unclear", review, 0));
        // Stopped between the save of the table and that of the lists.
        let more = parsed("more", 2, "1");
        assert_eq!(start(read(review, 2, &more, false)), ("unclear", review, 2));
        assert_eq!(read(review, 1, &more, false), Earlier::Nothing);
        assert_eq!(read(StepState::Merged, 2, &more, false), Earlier::Nothing);
        let owed = parsed("review-required", 0, "-");
        // Only its own mark proves that a `blocking: -` was admitted.
        assert_eq!(start(read(agreed, 0, &owed, false)), ("unclear", review, 0));
        assert_eq!(start(read(agreed, 0, &owed, true)), ("saved", review, 0));
        // The agreement a `merged` was saved with first has none of its reds.
        let merged = parsed("merged", 1, "1");
        assert_eq!(start(read(agreed, 1, &merged, false)), ("moved", review, 1));
        assert_eq!(read(review, 1, &merged, false), Earlier::Nothing);
        let mut elsewhere = table(agreed, 0).steps.remove(0);
        elsewhere.head = vec!["f".repeat(40)];
        assert_eq!(earlier(&elsewhere, &owed, false), Earlier::Nothing);
    }

    #[test]
    fn a_field_the_hand_back_leaves_out_keeps_the_rows() {
        for verdict in ["more", "escalate"] {
            let mut handback = parsed(verdict, 1, "-");
            handback.owner.mr.clear();
            handback.owner.head.clear();
            let found = |red| earlier(&table(StepState::Doing, red).steps[0], &handback, false);
            assert!(matches!(found(1), Earlier::Unclear(..)), "{verdict}");
            assert_eq!(found(0), Earlier::Nothing);
        }
    }

    #[test]
    fn a_step_of_another_issue_or_kind_is_refused_and_stays_hidden() {
        let kept = begun(StepState::Review, &parsed("agreed", 1, "-"));
        let mut row = kept.rows.last().expect("end").clone();
        assert_eq!(kept.admit_step(&row), Ok(()));
        row.issue = Some("o/r#2".to_owned());
        assert_eq!(
            kept.admit_step(&row),
            Err("it was the issue step of o/r#1 when the recording began, and is the issue step of o/r#2 now".to_owned())
        );
        kept.hide(&mut row);
        assert_eq!(row.state, StepState::Review);
        row.issue = Some("o/r#1".to_owned());
        row.kind = StepKind::Chore;
        assert!(kept.admit_step(&row).is_err());
    }
}
