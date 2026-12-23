#[cfg(test)]
mod conflict_round_tests {
    use super::super::*;

    const A: &str = "1111111111111111111111111111111111111111";
    const B: &str = "2222222222222222222222222222222222222222";
    const T: &str = "3333333333333333333333333333333333333333";

    #[test]
    fn path_lists_encode_commas_and_round_trip() {
        for path in [
            "a,b.md",
            "x y;%\t.md",
            "-",
            "%2C",
            "a%2Cb",
            ",",
            "-,file",
            "a,-",
            "-,-",
            "docs/a.md",
        ] {
            assert_eq!(
                decode_list_path(&encode_list_path(path)).as_deref(),
                Some(path),
                "{path}"
            );
        }
        assert_eq!(encode_list_path("a,b c.md"), "a%2Cb%20c.md");
        let paths = vec!["a,b.md".to_owned(), "src/x.rs".to_owned()];
        assert_eq!(path_list(&paths), "a%2Cb.md,src/x.rs");
        assert_eq!(parse_path_list(&path_list(&paths)), Some(paths));
        assert_eq!(parse_path_list("-"), Some(Vec::new()));
        assert_eq!(
            decode_list_path("a%2cb"),
            None,
            "only the canonical encoding"
        );
        assert_eq!(decode_list_path("-"), None, "a lone dash is no path");
        assert_eq!(decode_list_path("%2D%2Cfile"), None);
        assert_eq!(parse_path_list("a,,b"), None);
    }

    #[test]
    fn a_conflict_record_round_trips() {
        let record = Record {
            heads: vec![A.to_owned(), B.to_owned()],
            target: Some(Target {
                project: "acme/widgets".to_owned(),
                branch: "main".to_owned(),
                commit: T.to_owned(),
            }),
            paths: vec!["docs/a.md".to_owned(), "a,b.md".to_owned()],
        };
        let text = conflict_findings(&record, "main", "feature", "acme/widgets#9 conflicts");
        assert_eq!(
            text,
            format!(
                "heads: {A},{B}\ntarget: acme/widgets main {T}\npaths: docs/a.md,a%2Cb.md\n\
                 ## 1. blocking: a conflict with main\nacme/widgets#9 conflicts\n\
                 Fix: merge main into feature; never a rebase or a force-push.\n"
            )
        );
        assert_eq!(Record::parse(&text), Some(record));
        let none = Record {
            heads: vec![A.to_owned()],
            target: Some(Target {
                project: "g/p".to_owned(),
                branch: "lower".to_owned(),
                commit: T.to_owned(),
            }),
            paths: Vec::new(),
        };
        assert!(none.render().contains("paths: -\n"));
        assert_eq!(Record::parse(&none.render()), Some(none));
    }

    #[test]
    fn broken_records_are_refused() {
        assert_eq!(Record::parse("## 1. blocking: x\n"), None);
        assert_eq!(Record::parse("heads: abc\n"), None);
        assert_eq!(
            Record::parse(&format!(
                "heads: {A}\ntarget: acme/widgets main short\npaths: -\n"
            )),
            None
        );
        assert_eq!(
            Record::parse(&format!("heads: {A}\ntarget: acme/widgets main {T}\n")),
            None
        );
    }

    #[test]
    fn a_red_round_has_one_item_per_failed_line_before_the_heads() {
        let output = "failed 101 ci/build failure https://ci/1\nfailed 102 ci/lint failure https://ci/2\nhead acme/w#1 x -\nfailed 103 ci/late failure https://ci/3\nred acme/w#1 failed https://ci\n";
        let text = red_findings(&[A.to_owned()], output).expect("red findings");
        assert_eq!(
            text,
            format!(
                "heads: {A}\n## 1. blocking: the job ci/build failed\nfailed 101 ci/build failure https://ci/1\n\
                 ## 2. blocking: the job ci/lint failed\nfailed 102 ci/lint failure https://ci/2\n"
            )
        );
        let record = Record::parse(&text).expect("record");
        assert_eq!((record.heads, record.target), (vec![A.to_owned()], None));
        assert_eq!(
            red_findings(&[A.to_owned()], "red acme/w#1 failed u\n"),
            None
        );
    }

    #[test]
    fn conflict_notes_round_trip() {
        let note = ConflictNote {
            round: 5,
            pr: "acme/widgets#9".to_owned(),
            commit: T.to_owned(),
            clean: false,
            paths: vec!["src/a.rs".to_owned(), "x,y.md".to_owned()],
        };
        let text = note.to_string();
        assert_eq!(
            text,
            format!("conflict 5 acme/widgets#9: merged {T}, conflicts src/a.rs,x%2Cy.md")
        );
        assert_eq!(ConflictNote::parse(&text), Some(note));
        assert_eq!(
            ConflictNote::parse(&format!("conflict 5 acme/widgets#9: merged {T}, merged -")),
            None
        );
    }
}
