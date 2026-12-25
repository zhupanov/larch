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
        let done = if verdict == "already-done" {
            "o/r#9"
        } else {
            "-"
        };
        let text = format!(
            "step: a\nverdict: {verdict}\nmr: {mr}\nhead: {head}\nmerged: -\nlanding: {landing}\napprovals: none\ndone_by: {done}\nred_after: {red}\nrisk: easy a word\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 2\nblocking: {blocking}\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: {next}\nleft: none\n"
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
        }
    }

    #[test]
    fn a_file_reads_back_and_another_version_is_refused() {
        let kept = begun(StepState::Review, &parsed("agreed", 1, "-"));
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
        let none = Traces {
            marked: false,
            recorded: false,
            unlisted: false,
            approval: false,
        };
        let marked = Traces {
            marked: true,
            ..none
        };
        let unlisted = Traces {
            unlisted: true,
            ..none
        };
        let approval = Traces {
            approval: true,
            ..none
        };
        let read = |state, red, handback: &OwnerHandbackV2, traces| {
            earlier(&table(state, red).steps[0], handback, traces)
        };
        let agreed = parsed("agreed", 1, "0");
        assert_eq!(read(StepState::Review, 1, &agreed, none), Earlier::Nothing);
        assert!(matches!(
            read(StepState::Agreed, 1, &agreed, none),
            Earlier::Unclear(_)
        ));
        let Earlier::Saved(start) = read(StepState::Agreed, 3, &agreed, marked) else {
            panic!("saved");
        };
        assert_eq!((start.state, start.red_after), (StepState::Review, 2));
        // Its reds can't be in a smaller total.
        assert!(matches!(
            read(StepState::Agreed, 0, &agreed, marked),
            Earlier::Unclear(_)
        ));
        let recorded = Traces {
            recorded: true,
            ..none
        };
        assert_eq!(
            read(StepState::Agreed, 1, &agreed, recorded),
            Earlier::Nothing
        );
        let more = parsed("more", 1, "1");
        assert_eq!(read(StepState::Review, 1, &more, none), Earlier::Nothing);
        assert!(matches!(
            read(StepState::Review, 1, &more, unlisted),
            Earlier::Unclear(_)
        ));
        let owed = parsed("review-required", 0, "-");
        assert!(matches!(
            read(StepState::Agreed, 0, &owed, none),
            Earlier::Unclear(_)
        ));
        assert_eq!(
            read(StepState::Agreed, 0, &owed, approval),
            Earlier::Nothing
        );
        let quiet = parsed("agreed", 0, "0");
        assert_eq!(read(StepState::Agreed, 0, &quiet, marked), Earlier::Nothing);
    }
}
