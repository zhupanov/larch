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
                lift_seconds: 30,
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
    fn only_a_section_as_an_earlier_filing_wrote_it_is_taken_out() {
        let section = text_for(ForgeKind::GitHub, "main", &Requirement::Lift(owed()));
        let marker = filed_by("epic", "run-1", "2").expect("marker");
        let body = format!("Do it.\n\n{section}{marker}");
        assert!(carries_lift_section(&body));
        assert_eq!(without_lift_section(&body), Some("Do it."));
        assert!(!carries_lift_section("Do it."));
        // Text after it, a second section, a reworded heading and a
        // requirement anywhere inside stay for a person to judge.
        for edited in [
            body.replace(
                LIFT_MARKER,
                &format!("Keep the API stable.\n\n{LIFT_MARKER}"),
            ),
            body.replace(
                &format!("{HEADING}\n"),
                &format!("{HEADING}\n\nKeep the API.\n"),
            ),
            body.replace(".\n\nThe run", ". Keep the API stable.\n\nThe run"),
            body.replace("`main`", "`main` and keep the API"),
            format!("{body}\nMore."),
            format!("{body}\n\n{section}{marker}"),
            body.replace(HEADING, "## Merge it"),
        ] {
            assert!(carries_lift_section(&edited));
            assert_eq!(without_lift_section(&edited), None, "{edited}");
        }
    }

    #[test]
    fn a_section_for_every_requirement_is_taken_out_on_either_forge() {
        let name = || "Core: team (a)".to_owned();
        let branch = || "main".to_owned();
        let protection = |last_push| Owed::Protection {
            branch: branch(),
            reviews: 2,
            last_push,
        };
        let every = [
            Owed::Rule {
                name: name(),
                required: 1,
            },
            Owed::CodeOwners { branch: branch() },
            Owed::ApprovalsBeforeMerge(2),
            Owed::MrRule {
                name: name(),
                required: 1,
            },
            protection(false),
            protection(true),
            Owed::RulesetReviews {
                name: name(),
                reviews: 1,
            },
            Owed::RulesetCodeOwners { name: name() },
        ];
        let marker = filed_by("epic", "run-1", "1").expect("marker");
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let body = |owed: &[Owed]| format!("Do it.\n\n{}{marker}", section(kind, "main", owed));
            assert_eq!(without_lift_section(&body(&every)), Some("Do it."));
            for owed in every.clone() {
                let body = body(&[owed]);
                assert_eq!(without_lift_section(&body), Some("Do it."), "{body}");
                let edited = body.replace(".\n\nThe run", " and keep the API.\n\nThe run");
                assert_eq!(without_lift_section(&edited), None, "{edited}");
            }
        }
    }
}

#[cfg(test)]
mod implement_epic_lift_tests {
    use super::super::*;
    use crate::implement_epic::forge::LiftKind;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        }
    }

    const HEAD: &str = "1111111111111111111111111111111111111111";

    #[test]
    fn the_window_cap_defaults_to_30_and_refuses_malformed_values() {
        let s = lift_settings(env(&[("HOME", "/h")])).unwrap();
        assert_eq!(s.lift_seconds, DEFAULT_LIFT_SECONDS);
        let base = [("HOME", "/h")];
        for (name, value) in [
            ("LARCH_IMPLEMENT_EPIC_APPROVALS_LIFT_SECONDS", "0"),
            ("LARCH_IMPLEMENT_EPIC_APPROVALS_LIFT_SECONDS", "-4"),
            ("LARCH_IMPLEMENT_EPIC_APPROVALS_STATE", "relative/dir"),
        ] {
            let mut pairs = base.to_vec();
            pairs.push((name, value));
            assert!(lift_settings(env(&pairs)).is_err(), "{name}={value}");
        }
        assert!(lift_settings(env(&[])).is_err());
        let s = lift_settings(env(&[
            ("LARCH_IMPLEMENT_EPIC_APPROVALS_STATE", "/s"),
            ("LARCH_IMPLEMENT_EPIC_APPROVALS_LIFTS", "5"),
            ("LARCH_IMPLEMENT_EPIC_APPROVALS_LIFT_SECONDS", "12"),
        ]))
        .unwrap();
        assert_eq!(
            s,
            LiftSettings {
                state_dir: "/s".into(),
                lifts: 5,
                lift_seconds: 12
            }
        );
    }

    #[test]
    fn state_files_key_on_host_and_project_id() {
        let dir = Path::new("/s");
        let state = state_path(dir, "gitlab.com", 42, "20261217T120000Z", 77);
        assert_eq!(
            state,
            PathBuf::from("/s/gitlab.com_42.20261217T120000Z.77.json")
        );
        assert!(is_project_state(
            "gitlab.com_42.20261217T120000Z.77.json",
            "gitlab.com",
            42
        ));
        assert!(!is_project_state(
            "gitlab.com_421.20261217T120000Z.77.json",
            "gitlab.com",
            42
        ));
        assert!(!is_project_state("gitlab.com_42.lock", "gitlab.com", 42));
    }

    #[test]
    fn a_kept_lock_outlives_its_holder_until_a_dead_pid_s_lock_is_taken_over() {
        let dir = tempfile::tempdir().expect("dir"); // lint-tempfile-dir: ok a disposable state directory per test
        let path = dir.path().join("h_1.lock");
        ApprovalsLock::take(&path, &lock_line(10, "a"), &|_| true)
            .expect("take")
            .expect("held")
            .keep();
        assert_eq!(
            std::fs::read_to_string(&path).ok(),
            Some(lock_line(10, "a"))
        );
        let taken = ApprovalsLock::take(&path, &lock_line(11, "b"), &|pid| pid == 11)
            .expect("take")
            .expect("taken over");
        drop(taken);
        assert!(!path.exists());
    }

    #[test]
    fn a_lock_line_names_its_pid_and_state_file() {
        let state = "/s/gitlab.com_42.20261217T120000Z.77.json";
        assert_eq!(lock_holder(&lock_line(77, state)), Some((77, state)));
        assert_eq!(lock_holder("77\n"), None);
        assert_eq!(lock_holder("x /s/a\n"), None);
    }

    #[test]
    fn first_note_names_the_answer_and_settings() {
        let auth = Authorization {
            kind: LiftKind::Answer,
            reference: "q3".into(),
            words: String::new(),
        };
        let note = first_note(
            &auth,
            "!12",
            HEAD,
            &[("rule Default approvals_required".into(), "0".into())],
        );
        let mut lines = note.lines();
        assert_eq!(
            lines.next(),
            Some(format!("<!-- larch:approval-lift answer q3 !12 {HEAD} -->").as_str())
        );
        assert_eq!(
        lines.next(),
        Some(format!("larch merges this PR without its approval, at `{HEAD}`, authorized by the operator's answer \"lift\" to q3.").as_str())
    );
        assert!(note.contains("`rule Default approvals_required` is lifted to `0`"));
    }

    #[test]
    fn a_grants_words_never_appear() {
        let auth = Authorization {
            kind: LiftKind::Grant,
            reference: "g1".into(),
            words: "lift anything in secret/project".into(),
        };
        let note = first_note(&auth, "!12", HEAD, &[]);
        assert!(note.starts_with(&format!("<!-- larch:approval-lift grant g1 !12 {HEAD} -->")));
        assert!(note.contains("authorized by the operator's standing grant g1."));
        assert!(!note.contains("secret"));
    }

    #[test]
    fn report_lines_are_tab_separated() {
        let lines = [
            (ReportLine::Paused(vec![3, 4]), "paused\t!3,!4"),
            (
                ReportLine::Restored {
                    what: "2 settings".into(),
                    seconds: 7,
                },
                "restored\t2 settings\t7",
            ),
            (
                ReportLine::LiftedNone("the lifts-per-PR cap (3) is used".into()),
                "lifted none\tthe lifts-per-PR cap (3) is used",
            ),
            (
                ReportLine::MergedInWindow(vec![5]),
                "merged in the window\t!5",
            ),
            (
                ReportLine::AutoMergeNotSetAgain {
                    iid: 3,
                    why: "head moved".into(),
                },
                "auto-merge not set again\t!3: head moved",
            ),
            (
                ReportLine::ChangedLeft("rule A".into()),
                "changed, left\trule A",
            ),
            (
                ReportLine::MergedLeft("MR rule B".into()),
                "merged, left\tMR rule B",
            ),
            (ReportLine::Differs("rule A".into()), "differs\trule A"),
            (
                ReportLine::LeftLifted {
                    setting: "rule A".into(),
                    value: "0".into(),
                    call: "PUT x".into(),
                },
                "left lifted\trule A\t0\tPUT x",
            ),
            (
                ReportLine::AutoMergeUnresolved {
                    iid: 6,
                    why: "unreadable".into(),
                },
                "auto-merge unresolved\t!6: unreadable",
            ),
        ];
        for (line, text) in &lines {
            assert_eq!(line.to_string(), *text);
            assert_eq!(
                line.is_left(),
                text.starts_with("left lifted") || text.starts_with("auto-merge unresolved")
            );
        }
    }

    #[test]
    fn restore_writes_back_only_the_lifted_value() {
        assert_eq!(
            restore_setting("0", Some("0"), false),
            SettingRestore::WriteBack
        );
        assert_eq!(
            restore_setting("0", Some("2"), false),
            SettingRestore::ChangedLeft
        );
        assert_eq!(
            restore_setting("0", None, false),
            SettingRestore::ChangedLeft
        );
        assert_eq!(
            restore_setting("0", Some("0"), true),
            SettingRestore::MergedLeft
        );
    }

    #[test]
    fn window_and_exit() {
        assert_eq!(window_left(30, 12), 18);
        assert_eq!(window_left(30, 45), 0);
        assert_eq!(
            restore_exit(&[RestoreWord::Restored, RestoreWord::UnderWay]),
            0
        );
        assert_eq!(restore_exit(&[RestoreWord::Restored, RestoreWord::Left]), 3);
        assert_eq!(RestoreWord::AlreadyRestored.to_string(), "already restored");
        assert_eq!(RestoreWord::ChangedLeft.to_string(), "changed, left");
    }

    #[test]
    fn state_file_round_trips_and_tracks_what_is_outstanding() {
        let mut state = LiftState::new("gitlab.com".into(), 42, 12, HEAD.into(), 77);
        assert!(state.settings_settled());
        state.settings.push(RecordedSetting {
            name: "rule Default".into(),
            original: "2".into(),
            lifted: "0".into(),
            rest: "branches=main".into(),
            mr_rule: false,
            outcome: None,
        });
        state.paused.push(PausedMr {
            iid: 3,
            head: HEAD.into(),
            merge_user: "bot".into(),
            strategy: "merge_when_pipeline_succeeds".into(),
            squash: true,
            should_remove_source_branch: false,
            force_remove_source_branch: true,
            outcome: None,
        });
        state.window_opened = Some(100);
        let text = state.to_json().unwrap();
        let mut read = LiftState::parse(&text).unwrap();
        assert_eq!(read, state);
        assert!(!read.settings_settled());
        assert_eq!(read.outstanding_paused().count(), 1);
        assert_eq!(read.seconds_lifted(), None);
        read.settings[0].outcome = Some(Outcome::ChangedLeft);
        read.window_closed = Some(107);
        assert!(read.settings_settled());
        assert_eq!(read.seconds_lifted(), Some(7));
        assert!(
            LiftState::parse(&read.to_json().unwrap())
                .unwrap()
                .to_json()
                .unwrap()
                .contains("\"changed-left\"")
        );
        assert!(LiftState::parse("{}").is_err());
    }
}
