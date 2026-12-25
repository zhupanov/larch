#[cfg(test)]
mod checks_tests {
    use super::super::*;

    const H: &str = "heads: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn files(pairs: &[(&str, &str)]) -> Files {
        pairs
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect()
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    fn lines(shares: &[Share]) -> Vec<String> {
        shares.iter().map(Share::line).collect()
    }

    /// Acceptance 1: each finding goes to its triage raisers; one raised by
    /// none of those given, and a failed job's, to the first; a panel
    /// item's `check-<i>` by finding `i`'s raisers in the latest earlier
    /// file; a merged check's by its `raised by:`.
    #[test]
    fn each_finding_goes_to_its_raisers() {
        let step = files(&[
            (
                "findings-1.md",
                "heads: x\nsettled: none\nlater: none\n## 2. blocking: old (open after round 0)\nraised by: opus\n",
            ),
            (
                "triage-2.md",
                "reviewers: codex cursor opus\n## 1. accepted: a\nraised: codex-1\nseverity: blocking\n## 2. contested: b\nraised: cursor-1, codex-2\n## 3. accepted: c\nraised: fable-1\n## 4. accepted: d\nraised: check-2\n",
            ),
            (
                "findings-2.md",
                "## 1. blocking: a\n## 2. not blocking: b\n## 3. blocking: c\n## 4. blocking: d\n## 5. blocking: the job test failed\n",
            ),
        ]);
        let reviewers = names(&["codex", "cursor", "opus"]);
        assert_eq!(
            lines(&plan(2, &reviewers, &step).expect("plan")),
            ["codex 1,2,3,5", "cursor 2", "opus 4"]
        );
        // With opus not among those given, its panel item goes to the first.
        assert_eq!(
            lines(&plan(2, &names(&["cursor", "codex"]), &step).expect("plan")),
            ["cursor 2,3,4,5", "codex 1,2"]
        );
        let merged = files(&[(
            "findings-3.md",
            "heads: x\nsettled: 1\nlater: none\n## 2. not blocking: b (open after round 2)\nraised by: cursor, codex\n## 6. blocking: n (new)\nraised by: opus\n",
        )]);
        assert_eq!(
            lines(&plan(3, &reviewers, &merged).expect("plan")),
            ["codex 2", "cursor 2", "opus 6"]
        );
    }

    /// A step after its first review: three findings of `triage-1.md`,
    /// codex and cursor raising 1, cursor 2 and opus 3, and codex's review
    /// numbering up to 4.
    fn reviewed() -> Files {
        files(&[
            (
                "triage-1.md",
                "reviewers: codex cursor opus\n## 1. accepted: a\nraised: codex-1, cursor-2\n## 2. accepted: b\nraised: cursor-1\n## 3. accepted: c\nraised: opus-1\n",
            ),
            (
                "findings-1.md",
                "## 1. blocking: a\n## 2. not blocking: b\n## 3. not blocking: c\n",
            ),
            ("findings-1-cursor.md", "heads: a\nresult: none\n"),
            ("findings-1-opus.md", "heads: a\nresult: none\n"),
            (
                "findings-1-codex.md",
                "heads: x\n## 1. blocking: a\n## 2. not blocking: x\n## 3. not blocking: y\n## 4. not blocking: z\n",
            ),
        ])
    }

    fn with(mut step: Files, pairs: &[(&str, &str)]) -> Files {
        step.extend(files(pairs));
        step
    }

    fn checked() -> Files {
        with(
            reviewed(),
            &[
                (
                    "findings-2-codex.md",
                    &format!(
                        "{H}\nsettled: 1\nlater: none\n## 5. not blocking: codex new (new)\nsrc/a.rs:1\nwhy\nFix: x\n"
                    ),
                ),
                (
                    "findings-2-cursor.md",
                    &format!(
                        "{H}\nsettled: none\nlater: 2\n## 1. blocking: a still (open after round 1)\nsrc/b.rs:2\n\n## 5. blocking: cursor new (new)\n"
                    ),
                ),
                (
                    "findings-2-opus.md",
                    &format!(
                        "{H}\nsettled: none\nlater: none\n## 3. not blocking: c still (open after round 1)\n## 6. not blocking: opus new (new)\n"
                    ),
                ),
            ],
        )
    }

    const MERGED: &str = "settled: none\nlater: 2\n## 1. blocking: a still (open after round 1)\nraised by: cursor\nsrc/b.rs:2\n## 3. not blocking: c still (open after round 1)\nraised by: opus\n## 5. not blocking: codex new (new)\nraised by: codex\nsrc/a.rs:1\nwhy\nFix: x\n## 6. blocking: cursor new (new)\nraised by: cursor\n## 7. not blocking: opus new (new)\nraised by: opus\n";

    /// [`reviewed`] by codex and cursor alone.
    fn two_reviewed() -> Files {
        let mut files = reviewed();
        files.remove("findings-1-opus.md");
        files
    }

    /// Acceptance 2: codex settles 1, cursor holds it open and leaves 2 for
    /// later, opus holds 3 open, and each raises one new finding.
    #[test]
    fn a_merge_keeps_what_any_checker_holds_open() {
        let reviewers = names(&["codex", "cursor", "opus"]);
        let step = checked();
        assert_eq!(
            lines(&plan(1, &reviewers, &step).expect("plan")),
            ["codex 1", "cursor 1,2", "opus 3"]
        );
        let merged = merge(1, 2, &reviewers, &step).expect("merge");
        assert_eq!(merged.text, format!("{H}\n{MERGED}"));
        assert_eq!((merged.blocking, merged.not_blocking), (2, 3));
        assert!(!merged.kept);
        let again = merge(
            1,
            2,
            &reviewers,
            &with(step, &[("findings-2.md", &merged.text)]),
        )
        .expect("again");
        assert!(again.kept);
        assert_eq!(again.text, merged.text);
    }

    /// Two checkers holding one finding open with different text: the first
    /// one's text, both named.
    #[test]
    fn the_first_checkers_text_stands_for_all() {
        let codex =
            format!("{H}\nsettled: 3\nlater: none\n## 1. blocking: first (open after round 1)\n");
        let step = with(
            two_reviewed(),
            &[
                ("findings-2-codex.md", &codex),
                (
                    "findings-2-cursor.md",
                    &format!(
                        "{H}\nsettled: 2\nlater: none\n## 1. blocking: second (open after round 1)\n"
                    ),
                ),
            ],
        );
        let reviewers = names(&["codex", "cursor"]);
        assert_eq!(
            merge(1, 2, &reviewers, &step).expect("merge").text,
            format!(
                "{H}\nsettled: 2,3\nlater: none\n## 1. blocking: first (open after round 1)\nraised by: codex, cursor\n"
            )
        );
        // #9765: neither an open finding's severity nor a blocker is waived.
        for (text, why) in [
            (
                codex.replace("blocking: first", "not blocking: first"),
                "findings-2-codex.md: open finding 1 is not blocking, but was given blocking: an open finding keeps its severity",
            ),
            (
                format!("{H}\nsettled: 3\nlater: 1\n"),
                "findings-2-codex.md: `later:` holds finding 1, which is blocking",
            ),
        ] {
            let step = with(step.clone(), &[("findings-2-codex.md", &text)]);
            assert_eq!(merge(1, 2, &reviewers, &step), Err(why.to_owned()));
        }
    }

    /// A check round 2 of [`two_reviewed`] whose two findings codex and cursor
    /// raised, with its record, its parts and `calls`, each the reviewer, who
    /// ran it, its attempt and its result.
    fn recorded(calls: &[(&str, &str, u8, &str)]) -> Files {
        let timed: Vec<_> = calls.iter().map(|call| (*call, (0, 0))).collect();
        recorded_at(&timed)
    }

    /// A call of [`recorded`], and the minutes it started and ended at. A
    /// `kept` one ran no CLI.
    type Timed<'a> = ((&'a str, &'a str, u8, &'a str), (u8, u8));

    /// [`recorded`], each call with the minutes it started and ended at.
    fn recorded_at(calls: &[Timed<'_>]) -> Files {
        let record = "step: s1\nround: 2\nrole: check\nsource: 1\npanel: codex,cursor,opus\nplan: codex 1,3;cursor 1,2\npaths: -\nbefore: -\npr: o/r#1\topen\ta\tb\to/r\tf\tmain\t-\t-\n";
        let mut step = with(two_reviewed(), &[("inputs-2.md", record)]);
        for (reviewer, numbers) in [("codex", &[1, 3]), ("cursor", &[1, 2])] {
            let (name, text) = inputs::assignment(record, 2, reviewer, numbers);
            step.insert(name, text);
            step.insert(
                format!("findings-2-{reviewer}.md"),
                format!("{H}\nsettled: {},{}\nlater: none\n", numbers[0], numbers[1]),
            );
        }
        for ((reviewer, by, attempt, result), (start, end)) in calls {
            let at = |minute: &u8| format!("2026-01-01T00:{minute:02}:00Z");
            let (part, call) = ((2, *reviewer), (*by, *attempt));
            let (name, text) = if *result == "kept" {
                inputs::kept_call(record, part, call, &at(start))
            } else {
                inputs::ended_call(record, part, call, (&at(start), &at(end)), result)
            };
            step.insert(name, text);
        }
        step
    }

    /// #9765: a check is its assigned reviewer's, or its substitute's once
    /// those before it failed their retry, by the round's own calls.
    #[test]
    fn a_check_is_held_to_the_calls_that_made_it() {
        let reviewers = names(&["codex", "cursor"]);
        let refused = |step: &Files| merge(1, 2, &reviewers, step).expect_err("refused");
        let codex = ("codex", "codex", 1, "ok");
        let cursor = ("cursor", "cursor", 1, "ok");
        merge(1, 2, &reviewers, &recorded(&[codex, cursor])).expect("both answered");
        merge(1, 2, &reviewers, &recorded(&[])).expect("no call recorded");
        assert!(refused(&recorded(&[codex])).contains("its newest call for cursor answered"));
        let mut part = recorded(&[codex, cursor]);
        let given = part["inputs-2-cursor.md"].replace("findings: 1,2", "findings: 2");
        part.insert("inputs-2-cursor.md".to_owned(), given);
        assert_eq!(
            refused(&part),
            "inputs-2-cursor.md gives cursor the findings 2, not 1,2"
        );

        // Cursor's part, checked by `by` in a round of `calls`.
        let by = |by: &str, calls: &[(&str, &str, u8, &str)]| {
            let mut step = recorded(&[&[codex], calls].concat());
            let text = step["findings-2-cursor.md"]
                .replace("settled:", &format!("checked by: {by}\nsettled:"));
            step.insert("findings-2-cursor.md".to_owned(), text);
            step
        };
        let (first, retry) = (
            ("cursor", "cursor", 1, "failed"),
            ("cursor", "cursor", 2, "failed"),
        );
        let stood = ("cursor", "codex", 1, "ok");
        let unproven =
            "do not show that cursor, and each substitute before codex, failed its retry";
        assert!(refused(&by("codex", &[cursor, stood])).contains(unproven));
        assert!(refused(&by("codex", &[first, stood])).contains(unproven));
        let failed = ("cursor", "codex", 1, "failed");
        assert!(
            refused(&by("codex", &[first, retry, failed]))
                .contains("its newest call for cursor answered")
        );
        // Opus, of the panel, answered no first review: the order passes it.
        let merged = merge(1, 2, &reviewers, &by("codex", &[first, retry, stood]));
        merged.expect("a substitute after the retry");
        // Out of the order: codex is before it only when it failed too.
        let mut three = by("opus", &[first, retry, ("cursor", "opus", 1, "ok")]);
        merge(1, 2, &reviewers, &three).expect("opus is next after cursor");
        let record = three["inputs-2.md"].replace("codex,cursor,opus", "opus,codex,cursor");
        three.insert("inputs-2.md".to_owned(), record);
        merge(1, 2, &reviewers, &three).expect("opus is next after cursor, wrapping");
        let record = three["inputs-2.md"].replace("opus,codex,cursor", "codex,opus,cursor");
        three.insert("inputs-2.md".to_owned(), record);
        assert!(refused(&three).contains("each substitute before opus"));
    }

    /// #9765: a substitute is called once the failures it stands in for are
    /// over, those of a substitute before it too.
    #[test]
    fn a_substitute_follows_the_failures_it_stands_in_for() {
        let reviewers = names(&["codex", "cursor"]);
        let merged = |by: &str, panel: &str, calls: &[Timed<'_>]| {
            let own = [
                (("codex", "codex", 1, "ok"), (0, 1)),
                (("cursor", "cursor", 1, "failed"), (0, 1)),
                (("cursor", "cursor", 2, "failed"), (5, 7)),
            ];
            let mut step = recorded_at(&[&own, calls].concat());
            let text = step["findings-2-cursor.md"]
                .replace("settled:", &format!("checked by: {by}\nsettled:"));
            step.insert("findings-2-cursor.md".to_owned(), text);
            let record = step["inputs-2.md"].replace("codex,cursor,opus", panel);
            step.insert("inputs-2.md".to_owned(), record);
            merge(1, 2, &reviewers, &step).map(|_| ())
        };
        let one = |start| {
            merged(
                "codex",
                "codex,cursor",
                &[(("cursor", "codex", 1, "ok"), (start, 9))],
            )
        };
        assert_eq!(one(8), Ok(()));
        for early in [3, 6] {
            assert!(
                one(early)
                    .expect_err("too early")
                    .contains("failed its retry before that call")
            );
        }
        // #9840: a kept answer is as early as the call that gave it.
        let kept = |start| {
            let calls = [
                (("cursor", "codex", 1, "ok"), (start, 9)),
                (("cursor", "codex", 2, "failed"), (10, 11)),
                (("cursor", "codex", 1, "kept"), (12, 12)),
            ];
            merged("codex", "codex,cursor", &calls)
        };
        assert_eq!(kept(8), Ok(()));
        for early in [3, 6] {
            assert!(
                kept(early)
                    .expect_err("too early, kept or not")
                    .contains("failed its retry before that call")
            );
        }
        // Cursor's part goes to codex, then opus.
        let two = |codex: (u8, u8), opus| {
            let calls = [
                (("cursor", "codex", 1, "failed"), (8, 9)),
                (("cursor", "codex", 2, "failed"), codex),
                (("cursor", "opus", 1, "ok"), (opus, 30)),
            ];
            merged("opus", "codex,opus,cursor", &calls)
        };
        assert_eq!(two((10, 12), 13), Ok(()));
        two((10, 12), 11).expect_err("opus before codex's retry ended");
        // Opus answered no first review: passed over, unless it was called.
        let past = |attempts: &[Timed<'_>], codex| {
            let last = [(("cursor", "codex", 1, "ok"), (codex, 30))];
            merged("codex", "codex,cursor,opus", &[attempts, &last].concat())
        };
        let opus = [
            (("cursor", "opus", 1, "failed"), (8, 9)),
            (("cursor", "opus", 2, "failed"), (10, 12)),
        ];
        assert_eq!(past(&[], 11), Ok(()));
        assert_eq!(past(&opus, 13), Ok(()));
        past(&opus, 11).expect_err("codex before opus's retry ended");
        past(&opus[..1], 13).expect_err("opus was not called again");
        // Codex failed its own part, and was called for cursor's all the same.
        let own = [
            (("codex", "codex", 1, "failed"), (0, 1)),
            (("codex", "codex", 2, "failed"), (2, 3)),
        ];
        let both = |opus| {
            let calls = [
                (("cursor", "codex", 1, "failed"), (8, 9)),
                (("cursor", "codex", 2, "failed"), (10, 12)),
                (("cursor", "opus", 1, "ok"), (opus, 30)),
            ];
            let timed = [
                &own[..],
                &[
                    (("cursor", "cursor", 1, "failed"), (0, 1)),
                    (("cursor", "cursor", 2, "failed"), (5, 7)),
                ],
                &calls,
            ]
            .concat();
            let mut step = recorded_at(&timed);
            let record = step["inputs-2.md"].replace("codex,cursor,opus", "codex,opus,cursor");
            step.insert("inputs-2.md".to_owned(), record);
            stands_in(&Calls::ended(&step, 2), 2, ("cursor", "opus"), &step)
        };
        assert!(both(13));
        assert!(!both(11), "opus before codex's retry for cursor ended");
    }

    /// #9765: a round of an earlier larch is rebuilt from the newest list
    /// before it, past failed jobs' and conflicts' alone.
    #[test]
    fn an_old_check_is_of_the_newest_list_before_it() {
        let reviewers = names(&["codex"]);
        let mut step = files(&[
            ("findings-1-codex.md", &format!("{H}\n## 1. blocking: a\n")),
            (
                "triage-1.md",
                "reviewers: codex\n## 1. accepted: a\nraised: codex-1\n",
            ),
            ("findings-1.md", "## 1. blocking: a\n"),
            (
                "findings-2-codex.md",
                &format!(
                    "{H}\nsettled: none\nlater: none\n## 1. blocking: a (open after round 1)\n## 2. blocking: b (new)\n"
                ),
            ),
        ]);
        let list = merge(1, 2, &reviewers, &step).expect("round 2").text;
        step.insert("findings-2.md".to_owned(), list);
        let settles = format!("{H}\nsettled: 1\nlater: none\n");
        step.insert("findings-3-codex.md".to_owned(), settles.clone());
        // It fits round 1's list, and passes over round 2's new blocker.
        step.insert("findings-3.md".to_owned(), settles);
        let why = verify(3, &step).expect_err("blocker 2 is gone");
        assert!(
            why.contains("findings-3-codex.md gives finding 2 no disposition"),
            "{why}"
        );
        // A failed job's list between a list and its check is passed over.
        let both = format!("{H}\nsettled: 1,2\nlater: none\n");
        step.remove("findings-3-codex.md");
        step.insert(
            "findings-3.md".to_owned(),
            "## 1. blocking: the job test failed\nu\n".to_owned(),
        );
        step.insert("findings-4-codex.md".to_owned(), both.clone());
        step.insert("findings-4.md".to_owned(), both);
        assert_eq!(verify(4, &step), Ok(()));
    }

    /// Acceptance 3: each refusal of `merge`, one case each.
    #[test]
    fn every_refusal_of_a_merge() {
        let reviewers = names(&["codex", "cursor", "opus"]);
        let refused =
            |step: &Files, reviewers: &[String]| merge(1, 2, reviewers, step).expect_err("refused");
        let mut missing = checked();
        missing.remove("findings-2-opus.md");
        assert_eq!(
            refused(&missing, &reviewers),
            "planned reviewer opus has no findings-2-opus.md"
        );
        let heads = with(
            checked(),
            &[(
                "findings-2-opus.md",
                "heads: bbbbbbb\nsettled: none\nlater: none\n## 3. not blocking: c (open after round 1)\n",
            )],
        );
        assert!(
            refused(&heads, &reviewers).contains("give different heads"),
            "{}",
            refused(&heads, &reviewers)
        );
        let not_given = with(
            checked(),
            &[(
                "findings-2-opus.md",
                &format!(
                    "{H}\nsettled: 2\nlater: none\n## 3. not blocking: c (open after round 1)\n"
                ),
            )],
        );
        assert_eq!(
            refused(&not_given, &reviewers),
            "findings-2-opus.md checks finding 2, which `checks plan` gave not to opus"
        );
        let none = with(
            checked(),
            &[(
                "findings-2-opus.md",
                &format!("{H}\nsettled: none\nlater: none\n"),
            )],
        );
        assert_eq!(
            refused(&none, &reviewers),
            "findings-2-opus.md gives finding 3 no disposition"
        );
        let two = with(
            checked(),
            &[(
                "findings-2-opus.md",
                &format!(
                    "{H}\nsettled: 3\nlater: none\n## 3. not blocking: c (open after round 1)\n"
                ),
            )],
        );
        assert_eq!(
            refused(&two, &reviewers),
            "findings-2-opus.md gives finding 3 two dispositions"
        );
        let other = with(checked(), &[("findings-2.md", "heads: x\nsettled: 1\n")]);
        assert_eq!(
            refused(&other, &reviewers),
            "findings-2.md is there with other text"
        );
        let mut nothing = checked();
        nothing.insert(
            "findings-1.md".to_owned(),
            "settled: 1\nlater: none\n".to_owned(),
        );
        assert_eq!(
            refused(&nothing, &reviewers),
            "findings-1.md holds no finding to check"
        );
        assert_eq!(
            refused(&checked(), &names(&["codex", "cursor", "codex"])),
            "reviewer codex is named twice"
        );
        assert_eq!(
            refused(&checked(), &names(&["codex", "Cursor"])),
            "`Cursor` is no reviewer's name: lowercase letters only"
        );
    }

    /// Acceptance 5: the next reviewer of the panel after the failed one,
    /// wrapping, none failed; none left; the substitute's new finding is
    /// raised by it and goes to it in the next plan.
    #[test]
    fn a_substitute_checks_for_a_failed_reviewer() {
        let panel = names(&["codex", "cursor", "opus"]);
        assert_eq!(
            substitute(&names(&["codex"]), &panel),
            Ok(Some("cursor".to_owned()))
        );
        assert_eq!(
            substitute(&names(&["opus"]), &panel),
            Ok(Some("codex".to_owned()))
        );
        assert_eq!(
            substitute(&names(&["codex", "cursor"]), &panel),
            Ok(Some("opus".to_owned()))
        );
        assert_eq!(
            substitute(&names(&["codex", "cursor", "opus"]), &panel),
            Ok(None)
        );
        assert_eq!(
            substitute(&names(&["fable"]), &panel),
            Err("failed reviewer `fable` is none of the reviewers".to_owned())
        );
        let reviewers = names(&["codex", "cursor"]);
        let step = with(
            two_reviewed(),
            &[
                (
                    "findings-2-codex.md",
                    &format!(
                        "{H}\nchecked by: cursor\nsettled: 1,3\nlater: none\n## 5. blocking: seen by cursor (new)\n"
                    ),
                ),
                (
                    "findings-2-cursor.md",
                    &format!("{H}\nsettled: 1,2\nlater: none\n"),
                ),
            ],
        );
        let merged = merge(1, 2, &reviewers, &step).expect("merge");
        assert!(
            merged
                .text
                .ends_with("## 5. blocking: seen by cursor (new)\nraised by: cursor\n"),
            "{}",
            merged.text
        );
        let next = with(step, &[("findings-2.md", &merged.text)]);
        assert_eq!(
            lines(&plan(2, &reviewers, &next).expect("plan")),
            ["cursor 5"]
        );
    }
}
