#[cfg(test)]
mod lift_tests {
    use super::super::*;
    use crate::implement_epic::forge::LiftKind;
    use std::collections::BTreeMap;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn settings_default_under_the_state_home_and_refuse_malformed_values() {
        let settings = lift_settings(lookup(&[("HOME", "/home/u")])).expect("settings");
        assert_eq!(
            settings,
            LiftSettings {
                state_dir: PathBuf::from("/home/u/.local/state/larch-implement-epic-approvals"),
                lifts: 3,
            }
        );
        let settings = lift_settings(lookup(&[
            ("HOME", "/home/u"),
            ("XDG_STATE_HOME", "/state"),
            ("LARCH_IMPLEMENT_EPIC_APPROVALS_LIFTS", "5"),
        ]))
        .expect("settings");
        assert_eq!(
            settings.state_dir,
            PathBuf::from("/state/larch-implement-epic-approvals")
        );
        assert_eq!(settings.lifts, 5);
        let settings = lift_settings(lookup(&[("LARCH_IMPLEMENT_EPIC_APPROVALS_STATE", "/x")]))
            .expect("settings");
        assert_eq!(settings.state_dir, PathBuf::from("/x"));
        for (name, value) in [
            ("LARCH_IMPLEMENT_EPIC_APPROVALS_LIFTS", "0"),
            ("LARCH_IMPLEMENT_EPIC_APPROVALS_LIFTS", "three"),
            ("LARCH_IMPLEMENT_EPIC_APPROVALS_STATE", "relative"),
        ] {
            assert!(
                lift_settings(lookup(&[("HOME", "/home/u"), (name, value)])).is_err(),
                "{name}={value}"
            );
        }
        assert!(lift_settings(lookup(&[])).is_err(), "no HOME");
    }

    #[test]
    fn a_place_names_its_lock_and_counts_by_host_and_project_id() {
        let place = LiftPlace {
            host: "github.com".to_owned(),
            project_id: 42,
        };
        let dir = Path::new("/s");
        assert_eq!(place.lock(dir), PathBuf::from("/s/github.com_42.lock"));
        assert_eq!(
            place.count(dir, 12),
            PathBuf::from("/s/github.com_42_12.lifts")
        );
    }

    #[test]
    fn a_live_lock_holds_and_only_its_holder_removes_it() {
        let dir = tempfile::tempdir().expect("dir"); // lint-tempfile-dir: ok a disposable state directory per test
        let path = dir.path().join("h_1.lock");
        let first = ApprovalsLock::take(&path, &lock_line(10, "a"), &|_| true)
            .expect("take")
            .expect("held");
        assert!(
            ApprovalsLock::take(&path, &lock_line(11, "b"), &|_| true)
                .expect("take")
                .is_none()
        );
        drop(first);
        assert!(!path.exists());
        let second = ApprovalsLock::take(&path, &lock_line(11, "b"), &|_| true)
            .expect("take")
            .expect("held");
        assert_eq!(second.path(), path);
    }

    #[test]
    fn twelve_takers_of_one_dead_lock_leave_exactly_one_holder() {
        const DEAD: u32 = 7;
        for _ in 0..20 {
            let dir = tempfile::tempdir().expect("dir"); // lint-tempfile-dir: ok a disposable state directory per test
            let path = dir.path().join("h_1.lock");
            std::fs::write(&path, lock_line(DEAD, "gone")).expect("dead lock");
            // A dead take-over's lock is taken over too.
            std::fs::write(with_suffix(&path, ".take"), lock_line(DEAD, "gone"))
                .expect("dead take");
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(12));
            #[expect(
                clippy::needless_collect,
                reason = "every taker starts before any is joined"
            )]
            let handles: Vec<_> = (0..12u32)
                .map(|taker| {
                    let path = path.clone();
                    let barrier = std::sync::Arc::clone(&barrier);
                    std::thread::spawn(move || {
                        barrier.wait();
                        let line = lock_line(100 + taker, "x");
                        ApprovalsLock::take(&path, &line, &|pid| pid != DEAD).expect("take")
                    })
                })
                .collect();
            let held: Vec<ApprovalsLock> = handles
                .into_iter()
                .filter_map(|handle| handle.join().expect("taker"))
                .collect();
            assert_eq!(held.len(), 1, "exactly one holds the lock");
            drop(held);
            let left: Vec<_> = std::fs::read_dir(dir.path())
                .expect("dir")
                .map(|entry| entry.expect("entry").file_name())
                .collect();
            assert!(left.is_empty(), "no lock or temporary file left: {left:?}");
        }
    }

    #[test]
    fn a_count_file_keeps_one_line_a_lift() {
        let dir = tempfile::tempdir().expect("dir"); // lint-tempfile-dir: ok a disposable state directory per test
        let path = dir.path().join("h_1_12.lifts");
        assert_eq!(lifts_used(&path), Ok(0));
        count_lift(&path, &"a".repeat(40)).expect("count");
        count_lift(&path, &"b".repeat(40)).expect("count");
        assert_eq!(lifts_used(&path), Ok(2));
        let text = std::fs::read_to_string(&path).expect("count file");
        let first = text.lines().next().expect("line");
        let fields: Vec<&str> = first.split('\t').collect();
        assert_eq!(fields.len(), 3, "{first}");
        assert_eq!(fields[1], "a".repeat(40));
    }

    #[test]
    fn the_note_head_names_the_authorization_never_its_words() {
        let head = "c".repeat(40);
        let section = Authorization {
            kind: LiftKind::Section,
            reference: "acme/widgets#7".to_owned(),
            words: String::new(),
        };
        assert_eq!(
            note_head(&section, "acme/widgets#12", &head),
            format!(
                "<!-- larch:approval-lift section acme/widgets#7 acme/widgets#12 {head} -->\nlarch merges this PR without its approval, at `{head}`, authorized by the approvals-lift section of acme/widgets#7.\n"
            )
        );
        let answer = Authorization {
            kind: LiftKind::Answer,
            reference: "q3".to_owned(),
            words: "lift it".to_owned(),
        };
        assert!(
            note_head(&answer, "acme/widgets#12", &head)
                .contains("authorized by the operator's answer \"lift\" to q3.")
        );
        let grant = Authorization {
            kind: LiftKind::Grant,
            reference: "g1".to_owned(),
            words: "lift anything in acme/private".to_owned(),
        };
        let note = note_head(&grant, "acme/widgets#12", &head);
        assert!(note.contains("authorized by the operator's standing grant g1."));
        assert!(!note.contains("acme/private"));
        assert!(markable("acme/widgets#7") && markable("q3"));
        assert!(!markable("a b") && !markable("x-->") && !markable(""));
    }

    #[test]
    fn a_bypassed_line_becomes_the_step_note() {
        let added = bypassed_note(
            "approvals\tbypassed\tprotection on main: 1 approving review(s)\thttps://github.com/a/b/pull/12",
        );
        assert_eq!(
            added.as_deref(),
            Some("approvals bypassed protection on main: 1 approving review(s)")
        );
        assert_eq!(
            bypassed_note("approvals|bypassed|ruleset a|b: code owners|https://u").as_deref(),
            Some("approvals bypassed ruleset a/b: code owners")
        );
        assert_eq!(bypassed_note("approvals|restored|x|3"), None);
        assert_eq!(bypassed_note("none"), None);
        let added = "approvals bypassed x";
        assert_eq!(with_note("-", added), added);
        assert_eq!(with_note("", added), added);
        assert_eq!(
            with_note("risk: hard", added),
            "risk: hard; approvals bypassed x"
        );
        assert_eq!(
            with_note("risk: hard; approvals bypassed x", added),
            "risk: hard; approvals bypassed x"
        );
    }
}

#[cfg(test)]
mod section_tests {
    use super::super::*;

    fn owed() -> Vec<Owed> {
        vec![Owed::RulesetReviews {
            name: "main".to_owned(),
            reviews: 1,
        }]
    }

    #[test]
    fn none_prints_nothing_and_kept_prints_one_unmarked_line() {
        assert_eq!(text_for(ForgeKind::GitHub, "main", &Requirement::None), "");
        let kept = text_for(
            ForgeKind::GitLab,
            "main",
            &Requirement::Kept(Kept::Unreadable("PR".to_owned())),
        );
        assert_eq!(kept.lines().count(), 1);
        assert!(kept.starts_with("Its PR needs a person's approval to merge: larch keeps"));
        assert!(!kept.contains(LIFT_MARKER));
    }

    #[test]
    fn the_section_ends_in_the_marker_with_each_forges_sentence() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let text = text_for(kind, "main", &Requirement::Lift(owed()));
            assert!(text.starts_with(HEADING));
            assert!(text.contains(
                "This project requires an approval to merge into `main`: ruleset main: 1 approving review(s)."
            ));
            assert!(text.contains(forge_sentence(kind)));
            assert_eq!(text.trim_end().lines().last(), Some(LIFT_MARKER));
        }
        assert_ne!(
            forge_sentence(ForgeKind::GitHub),
            forge_sentence(ForgeKind::GitLab)
        );
    }

    #[test]
    fn a_filing_marker_counts_only_after_the_lift_marker() {
        let marker = filed_by("issue", "run-1", "1").expect("marker");
        let good = format!("body\n\n{LIFT_MARKER}\n{marker}\n");
        assert_eq!(markers_missing("o/r#1", &good), None);
        assert_eq!(
            markers_missing("o/r#1", "body"),
            Some("o/r#1 has no approvals-lift section".to_owned())
        );
        let before = format!("{marker}\n{LIFT_MARKER}\n");
        assert_eq!(
            markers_missing("o/r#1", &before),
            Some("o/r#1's approvals-lift section has no filing marker after it".to_owned())
        );
        let other = format!("{LIFT_MARKER}\n<!-- larch:filed-by someone run 1 -->\n");
        assert!(markers_missing("o/r#1", &other).is_some());
    }

    #[test]
    fn filed_by_takes_single_tokens_from_the_filing_skills() {
        assert_eq!(
            filed_by("implement-epic", "o/r#9", "-").as_deref(),
            Some("<!-- larch:filed-by implement-epic o/r#9 - -->")
        );
        assert_eq!(filed_by("design", "r", "1"), None);
        assert_eq!(filed_by("epic", "a b", "1"), None);
        assert_eq!(filed_by("epic", "r", ""), None);
    }

    #[test]
    fn an_addition_reads_each_output_and_ends_a_body_with_it() {
        let none = Addition::parse("").expect("none");
        assert_eq!(none.name(), "none");
        assert_eq!(
            none.apply("body\n", "issue", "run-1", "1"),
            Ok("body\n".to_owned())
        );

        let kept_text = kept_note("PR");
        let kept = Addition::parse(&kept_text).expect("kept");
        assert_eq!(kept.name(), "kept");
        assert_eq!(
            kept.apply("body\n", "issue", "run-1", "1"),
            Ok(format!("body\n\n{}", kept_text.trim_end()))
        );

        let section = text_for(ForgeKind::GitHub, "main", &Requirement::Lift(owed()));
        let lift = Addition::parse(&section).expect("lift");
        assert_eq!(lift.name(), "lift");
        let body = lift.apply("body", "epic", "run-1", "2").expect("lifted");
        assert_eq!(
            body,
            format!(
                "body\n\n{}\n<!-- larch:filed-by epic run-1 2 -->",
                section.trim_end()
            )
        );
        assert_eq!(markers_missing("o/r#1", &body), None);
        assert!(lift.apply("body", "epic", "a b", "2").is_err());
    }

    #[test]
    fn text_that_is_no_lift_section_output_is_refused() {
        for text in [
            "hello",
            "## Merging without an approval\n\nno marker",
            "Its PR needs a person's approval to merge: larch keeps this project's requirement (a).\nmore",
            &format!("{HEADING}\n{LIFT_MARKER}\n{LIFT_MARKER}\n"),
        ] {
            assert!(Addition::parse(text).is_err(), "{text}");
        }
    }
}
