#[cfg(test)]
pub(super) mod implement_epic_lift_live_tests {
    use super::super::super::{LiftPlace, Outcome, RecordedSetting, lock_line, state_path};
    use super::super::*;
    use crate::implement_epic::approvals::{
        self, MergeStatus, MrRule, PrState, ProjectRule, Protection, RuleKind,
    };
    use std::fs;

    const HEAD: &str = "1111111111111111111111111111111111111111";

    fn recorded(name: &str, original: &str, lifted: &str) -> RecordedSetting {
        RecordedSetting {
            name: name.to_owned(),
            original: original.to_owned(),
            lifted: lifted.to_owned(),
            rest: String::new(),
            mr_rule: name.starts_with("MR rule "),
            outcome: None,
        }
    }

    fn state(pid: u32, settings: Vec<RecordedSetting>) -> LiftState {
        let mut state = LiftState::new("h".into(), 4, 12, HEAD.into(), pid);
        "g/p!12".clone_into(&mut state.change);
        state.settings = settings;
        state
    }

    fn rule(name: &str, required: u32, branches: &[&str]) -> ProjectRule {
        ProjectRule {
            name: name.to_owned(),
            kind: RuleKind::Regular,
            required,
            branches: branches.iter().map(|b| (*b).to_owned()).collect(),
            all_protected: false,
            hidden_groups: false,
        }
    }

    /// `main` as GitLab answers it while `rule r` and `code owners on main` are
    /// lifted.
    fn lifted_branch() -> GitLabBranch {
        GitLabBranch {
            branch: "main".into(),
            keep: Some(None),
            access: Some(40),
            protected: Some(true),
            rules: Some(vec![rule("r", 0, &[]), rule("other", 0, &["release"])]),
            protections: Some(vec![Protection {
                name: "main".into(),
                wildcard: false,
                inherited: false,
                code_owners: false,
            }]),
            codeowners: Some(true),
            approvals_before_merge: Some(0),
            merge_trains: Some(false),
        }
    }

    /// An open MR at [`HEAD`] that GitLab says owes nothing while lifted.
    fn lifted_change(mr_rules: Vec<MrRule>) -> GitLabChange {
        GitLabChange {
            pr: PrState {
                open: true,
                draft: false,
                head: HEAD.into(),
                merge: Some(MergeStatus::Clear),
            },
            overwritten: Some(!mr_rules.is_empty()),
            mr_rules: Some(mr_rules),
            changes_requested: Some(false),
            blocking_threads: Some(false),
            pipeline: Some(None),
            approval_owed: Some(false),
        }
    }

    #[test]
    fn a_live_holder_s_own_file_is_the_live_lift_and_any_other_is_left() {
        let dir = tempfile::tempdir().expect("dir");
        let holds = |line: &str| line.starts_with("7 ") || line.starts_with("9 ");
        assert_eq!(live_lift(dir.path(), "h", 4, &holds), None);
        let path = state_path(dir.path(), "h", 4, "20261217T000000Z", 7);
        let lock = LiftPlace {
            host: "h".to_owned(),
            project_id: 4,
        }
        .lock(dir.path());
        let held_by = |pid| lock_line(pid, &path.display().to_string(), None);
        // The lock is taken before the state file is written: nothing is lifted.
        fs::write(&lock, held_by(7)).expect("lock");
        assert_eq!(live_lift(dir.path(), "h", 4, &holds), None);
        let live = state(7, vec![recorded("rule r", "2", "0")]);
        disk::write_state(&path, &live).expect("state");
        assert_eq!(
            live_lift(dir.path(), "h", 4, &holds),
            Some(LiveLift::Lifted(live.clone()))
        );
        // Another project's lock and files are not this project's.
        assert_eq!(live_lift(dir.path(), "h", 5, &holds), None);
        // Its holder died: the file is left.
        assert_eq!(
            live_lift(dir.path(), "h", 4, &|line| line.starts_with("9 ")),
            Some(LiveLift::Left(path.clone()))
        );
        // A restore of it holds the lock now: still left until it succeeds.
        fs::write(&lock, held_by(9)).expect("restore lock");
        assert_eq!(
            live_lift(dir.path(), "h", 4, &holds),
            Some(LiveLift::Left(path.clone()))
        );
        let mut done = live;
        done.restored = true;
        disk::write_state(&path, &done).expect("restored");
        assert_eq!(live_lift(dir.path(), "h", 4, &holds), None);
    }

    #[test]
    fn a_lifted_read_puts_back_the_recorded_values_and_owes_the_approval() {
        let live = state(
            7,
            vec![
                recorded("rule r", "2", "0"),
                recorded("rule other", "1", "0"),
                recorded("code owners on main", "true", "false"),
                recorded("approvals before merge", "3", "0"),
            ],
        );
        let mut lab = lifted_change(Vec::new());
        assert_eq!(
            approvals::gitlab(&lifted_branch(), Some((&lab, HEAD))).to_string(),
            "none",
            "the live, lifted values owe nothing"
        );
        let mut branch = lifted_branch();
        assert!(unlift_branch(&mut branch, &live));
        unlift_change(&mut lab, &live, 13, true);
        assert_eq!(lab.approval_owed, Some(true));
        assert_eq!(
            approvals::gitlab(&branch, Some((&lab, HEAD))).to_string(),
            "lift rule r (2); code owners on main; approvals before merge (3)"
        );
    }

    #[test]
    fn only_outstanding_values_still_lifted_are_put_back() {
        let mut settled = recorded("rule r", "2", "0");
        settled.outcome = Some(Outcome::Restored);
        let live = state(
            7,
            vec![
                settled,
                // The live value is not the one the lift set: a person's.
                recorded("code owners on main", "true", "nope"),
                recorded("rule other", "1", "0"),
            ],
        );
        let mut branch = lifted_branch();
        assert!(
            !unlift_branch(&mut branch, &live),
            "a rule on another branch does not apply to main"
        );
        assert_eq!(branch.rules.as_ref().expect("rules")[0].required, 0);
        assert_eq!(branch.rules.as_ref().expect("rules")[1].required, 1);
        assert!(!branch.protections.as_ref().expect("protections")[0].code_owners);
        let mut lab = lifted_change(Vec::new());
        unlift_change(&mut lab, &live, 12, false);
        assert_eq!(lab.approval_owed, Some(false), "the live answer stands");
    }

    #[test]
    fn an_mr_rule_is_put_back_only_for_the_lock_holder_s_mr() {
        let live = state(7, vec![recorded("MR rule m", "2", "0")]);
        let mr_rule = || MrRule {
            name: "m".into(),
            kind: RuleKind::Regular,
            required: 0,
            approved: true,
            hidden_groups: false,
            policy: None,
        };
        let mut other = lifted_change(vec![mr_rule()]);
        unlift_change(&mut other, &live, 13, false);
        assert_eq!(other.approval_owed, Some(false));
        assert_eq!(other.mr_rules.as_ref().expect("rules")[0].required, 0);
        let mut own = lifted_change(vec![mr_rule()]);
        unlift_change(&mut own, &live, 12, false);
        let mut branch = lifted_branch();
        branch.protections = Some(Vec::new());
        assert_eq!(
            approvals::gitlab(&branch, Some((&own, HEAD))).to_string(),
            "lift MR rule m (2)"
        );
    }

    #[test]
    fn a_recorded_value_that_does_not_parse_leaves_its_fact_unread() {
        let live = state(7, vec![recorded("rule r", "two", "0")]);
        let mut branch = lifted_branch();
        unlift_branch(&mut branch, &live);
        assert_eq!(branch.rules, None);
    }
}
