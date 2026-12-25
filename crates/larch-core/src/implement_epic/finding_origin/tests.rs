#[cfg(test)]
mod finding_origin_tests {
    use super::super::*;

    fn files(entries: &[(&str, &str)]) -> Files {
        entries
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect()
    }

    const OPEN: &str = "settled: none\nlater: none\n## 1. blocking: a\n## 4. blocking: n (new)\n";

    /// A review, a red round and a check of either whose checkers' files are lost.
    fn step() -> Files {
        files(&[
            ("findings-1-codex.md", "## 1. blocking: a\n"),
            ("findings-1.md", "## 1. blocking: a\n## 2. blocking: b\n"),
            ("findings-2.md", "## 1. blocking: the job ci failed\n"),
            ("findings-3.md", OPEN),
        ])
    }

    #[test]
    fn an_origin_is_recovered_only_where_the_files_tell_it() {
        let mut files = step();
        assert_eq!(of(&files, 1, 1), Some(Origins::from([(1, 1)])));
        assert_eq!(of(&files, 2, 1), Some(Origins::from([(2, 1)])));
        assert_eq!(of(&files, 3, 4), Some(Origins::from([(3, 4)])));
        assert_eq!(of(&files, 3, 9), None);
        // Round 3 may have checked either round's finding 1.
        assert_eq!(of(&files, 3, 1), None);
        for source in [1, 2] {
            let said = OPEN.replace(
                "blocking: a",
                &format!("blocking: a (open after round {source})"),
            );
            files.insert("findings-3.md".to_owned(), said);
            assert_eq!(of(&files, 3, 1), Some(Origins::from([(source, 1)])));
        }
        files.insert("findings-3.md".to_owned(), format!("after: 2\n{OPEN}"));
        assert_eq!(of(&files, 3, 1), Some(Origins::from([(2, 1)])));
        assert_eq!(of(&files, 3, 4), Some(Origins::from([(3, 4)])));
    }

    /// The whole check tells its source: only a check of the review can
    /// settle 2, whatever the open heading says.
    #[test]
    fn a_check_has_the_source_its_checkers_files_make_it_of() {
        for ending in ["1", "2"] {
            let open = format!("## 1. blocking: a (open after round {ending})");
            let mut files = files(&[
                (
                    "findings-1-codex.md",
                    "heads: x\n## 1. blocking: a\n## 2. blocking: b\n",
                ),
                (
                    "triage-1.md",
                    "reviewers: codex\n## 1. accepted: a\nraised: codex-1\nseverity: blocking\n## 2. accepted: b\nraised: codex-2\nseverity: blocking\n",
                ),
                (
                    "findings-1.md",
                    "heads: x\n## 1. blocking: a\n## 2. blocking: b\n",
                ),
                ("findings-2.md", "## 1. blocking: the job ci failed\nu\n"),
            ]);
            files.insert(
                "findings-3-codex.md".to_owned(),
                format!("heads: y\nsettled: 2\nlater: none\n{open}\nshort\n"),
            );
            files.insert(
                "findings-3.md".to_owned(),
                format!("heads: y\nsettled: 2\nlater: none\n{open}\nraised by: codex\nshort\n"),
            );
            assert_eq!(checks::verify(3, &files), Ok(()));
            assert_eq!(of(&files, 3, 1), Some(Origins::from([(1, 1)])));
        }
    }

    /// A list its checkers' files make of neither source has no origin,
    /// whatever its heading says: only a check of the review settles 2.
    #[test]
    fn a_check_no_source_makes_has_no_origin() {
        let review = "heads: x\n## 1. blocking: a\n## 2. blocking: b\n";
        for ending in ["1", "2"] {
            let open = format!("## 1. blocking: a (open after round {ending})");
            let answer = format!("heads: y\nsettled: 2\nlater: none\n{open}\nshort\n");
            let list =
                format!("heads: y\nsettled: none\nlater: none\n{open}\nraised by: codex\nshort\n");
            let files = files(&[
                ("findings-1-codex.md", review),
                ("findings-1.md", review),
                ("findings-2.md", "## 1. blocking: the job ci failed\nu\n"),
                ("findings-3-codex.md", &answer),
                ("findings-3.md", &list),
            ]);
            assert!(checks::verify(3, &files).is_err());
            assert_eq!(of(&files, 3, 1), None);
            assert!(!held_open(&files, 3, &Origins::from([(2, 1)])));
        }
    }

    #[test]
    fn a_panels_item_keeps_every_origin_it_raises() {
        let mut files = step();
        let check = "settled: none\nlater: none\n## 1. blocking: a (open after round 1)\n## 2. blocking: b (open after round 1)\n";
        files.insert("findings-3.md".to_owned(), check.to_owned());
        files.insert(
            "triage-4.md".to_owned(),
            "## 7. contested: both\nraised: check-1, check-2\n".to_owned(),
        );
        files.insert(
            "findings-4.md".to_owned(),
            "## 7. blocking: both\n".to_owned(),
        );
        let both = Origins::from([(1, 1), (1, 2)]);
        assert_eq!(of(&files, 4, 7), Some(both.clone()));
        files.insert(
            "findings-5.md".to_owned(),
            "settled: none\nlater: none\n## 7. blocking: both (open after round 4)\n".to_owned(),
        );
        assert_eq!(of(&files, 5, 7), Some(both));
        assert!(held_open(&files, 5, &Origins::from([(1, 2)])));
        assert!(!held_open(&files, 5, &Origins::from([(2, 1)])));
    }
}
