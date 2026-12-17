#[cfg(test)]
pub(super) mod implement_epic_lift_tests {
    use super::super::*;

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
    fn settings_default_under_xdg_then_home() {
        let s = lift_settings(env(&[("XDG_STATE_HOME", "/x"), ("HOME", "/h")])).unwrap();
        assert_eq!(
            s.state_dir,
            PathBuf::from("/x/larch-implement-epic-approvals")
        );
        assert_eq!((s.lifts, s.lift_seconds), (3, 30));
        let s = lift_settings(env(&[("HOME", "/h")])).unwrap();
        assert_eq!(
            s.state_dir,
            PathBuf::from("/h/.local/state/larch-implement-epic-approvals")
        );
    }

    #[test]
    fn settings_refuse_malformed_values() {
        let base = [("HOME", "/h")];
        for (name, value) in [
            ("LARCH_IMPLEMENT_EPIC_APPROVALS_LIFTS", "three"),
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
    fn file_names_key_on_host_and_project_id() {
        let dir = Path::new("/s");
        let lock = lock_path(dir, "gitlab.example.com:8443", 42);
        assert_eq!(lock, PathBuf::from("/s/gitlab.example.com_8443_42.lock"));
        assert_eq!(
            takeover_path(&lock),
            PathBuf::from("/s/gitlab.example.com_8443_42.lock.take")
        );
        assert_eq!(
            takeover_path(&takeover_path(&lock)),
            PathBuf::from("/s/gitlab.example.com_8443_42.lock.take.take")
        );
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
        assert_eq!(
            count_path(dir, "gitlab.com", 42, 12),
            PathBuf::from("/s/gitlab.com_42_12.lifts")
        );
    }

    #[test]
    fn lock_content_round_trips() {
        let state = Path::new("/s/gitlab.com_42.20261217T120000Z.77.json");
        let content = lock_content(77, state);
        assert_eq!(parse_lock(&content), Some((77, state.to_path_buf())));
        assert_eq!(parse_lock("77\n"), None);
        assert_eq!(parse_lock("x\n/s/a\n"), None);
        assert_eq!(parse_lock("77\n/s/a\nextra\n"), None);
    }

    #[test]
    fn fourth_lift_of_one_pr_is_refused() {
        let mut taken = parse_count(None).unwrap();
        for _ in 0..3 {
            // Each run writes the count back; a new run reads it again.
            let written = take_lift(taken, DEFAULT_LIFTS).unwrap().to_string();
            taken = parse_count(Some(&written)).unwrap();
        }
        assert_eq!(taken, 3);
        assert_eq!(
            take_lift(taken, DEFAULT_LIFTS).unwrap_err(),
            "the lifts-per-PR cap (3) is used"
        );
        assert!(parse_count(Some("garbage")).is_err());
    }

    #[test]
    fn first_note_names_the_answer_and_settings() {
        let auth = Authorization::Answer {
            question: "q3".into(),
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
        let auth = Authorization::Grant {
            grant: "g1".into(),
            words: "lift anything in secret/project".into(),
        };
        let note = first_note(&auth, "!12", HEAD, &[]);
        assert!(note.starts_with(&format!("<!-- larch:approval-lift grant g1 !12 {HEAD} -->")));
        assert!(note.contains("authorized by the operator's standing grant g1."));
        assert!(!note.contains("secret"));
        let section =
            first_note_header(&Authorization::Section { issue: "#9".into() }, "!12", HEAD);
        assert!(section.contains("authorized by the approvals-lift section of #9."));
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
