#[cfg(test)]
mod approvals_tests {
    use super::super::*;
    use crate::implement_epic::{
        ci::{Conclusion, Optional, Producer},
        forge::ForgeKind,
        landing::admin_merge_method,
    };
    use MergeMethod::{Merge, Rebase, Squash};

    const HEAD: &str = "1111111111111111111111111111111111111111";

    fn block_on<F: Future>(future: F) -> F::Output {
        use std::task::{Context, Poll, Waker};
        let mut context = Context::from_waker(Waker::noop());
        let mut future = Box::pin(future);
        loop {
            if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
                return output;
            }
        }
    }

    fn pr() -> PrState {
        PrState {
            open: true,
            head: HEAD.to_owned(),
            merge: Some(MergeStatus::Clear),
            ..PrState::default()
        }
    }

    fn rule(name: &str, required: u32, branches: &[&str]) -> ProjectRule {
        ProjectRule {
            name: name.to_owned(),
            kind: RuleKind::Regular,
            required,
            branches: branches.iter().map(|&branch| branch.to_owned()).collect(),
            all_protected: false,
            hidden_groups: false,
        }
    }

    fn mr_rule(name: &str, required: u32) -> MrRule {
        MrRule {
            name: name.to_owned(),
            kind: RuleKind::Regular,
            required,
            approved: false,
            hidden_groups: false,
            policy: None,
        }
    }

    fn protection(name: &str) -> Protection {
        Protection {
            name: name.to_owned(),
            wildcard: false,
            inherited: false,
            code_owners: true,
        }
    }

    fn gl_branch(branch: &str) -> GitLabBranch {
        GitLabBranch {
            branch: branch.to_owned(),
            keep: Some(None),
            access: Some(40),
            protected: Some(true),
            rules: Some(Vec::new()),
            protections: Some(Vec::new()),
            codeowners: Some(false),
            approvals_before_merge: Some(0),
            merge_trains: Some(false),
        }
    }

    fn gl_change() -> GitLabChange {
        GitLabChange {
            pr: pr(),
            overwritten: Some(false),
            mr_rules: Some(Vec::new()),
            changes_requested: Some(false),
            blocking_threads: Some(false),
            pipeline: Some(None),
            approval_owed: Some(true),
        }
    }

    fn gl(branch: &GitLabBranch, change: &GitLabChange) -> String {
        gitlab(branch, Some((change, HEAD))).to_string()
    }

    fn gh_branch() -> GitHubBranch {
        GitHubBranch {
            branch: "main".to_owned(),
            keep: Some(None),
            admin: Some(true),
            protection: Some(Some(ClassicProtection {
                reviews: 1,
                ..ClassicProtection::default()
            })),
            rulesets: Some(Vec::new()),
            queue: Some(false),
            methods: vec![Squash],
        }
    }

    fn gh_change() -> GitHubChange {
        GitHubChange {
            pr: pr(),
            changes_requested: Some(false),
            open_threads: Some(false),
            checks: Some(Vec::new()),
            behind: Some(false),
            approval_owed: Some(true),
        }
    }

    fn gh(branch: &GitHubBranch, change: &GitHubChange) -> String {
        github(branch, Some((change, HEAD))).to_string()
    }

    fn ruleset(name: &str) -> Ruleset {
        Ruleset {
            name: name.to_owned(),
            pull_request: true,
            reviews: 1,
            can_bypass: true,
            ..Ruleset::default()
        }
    }

    fn check(name: &str, state: CheckState) -> Check {
        Check {
            job: "1".to_owned(),
            workflow: String::new(),
            name: name.to_owned(),
            state,
            required: true,
            started: None,
            completed: None,
            url: String::new(),
            infra: None,
            cause: None,
            producer: Producer::Unknown,
            optional: Optional::No,
        }
    }

    #[test]
    fn keep_reason_drops_blanks_and_comments() {
        assert_eq!(
            keep_reason(b"# why\n\n  no lifts here \n#more\nask the team\n"),
            "no lifts here ask the team"
        );
    }

    #[test]
    fn gitlab_rule_applies_by_branch() {
        let mut branch = gl_branch("main");
        branch.rules = Some(vec![rule("r", 1, &[])]);
        assert_eq!(gl(&branch, &gl_change()), "lift rule r (1)");
        branch.rules = Some(vec![rule("r", 1, &["release"])]);
        assert_eq!(
            gl(&branch, &gl_change()),
            "kept unreadable: what owes the approval"
        );
        let mut change = gl_change();
        change.approval_owed = Some(false);
        assert_eq!(gl(&branch, &change), "none");
        let mut all = rule("r", 1, &["release"]);
        all.all_protected = true;
        branch.rules = Some(vec![all]);
        assert_eq!(gl(&branch, &gl_change()), "lift rule r (1)");
        branch.protected = Some(false);
        assert_eq!(gitlab(&branch, None).to_string(), "none");
    }

    #[test]
    fn gitlab_rule_matches_a_wildcard_protected_branch() {
        let mut branch = gl_branch("release/1.0");
        branch.rules = Some(vec![rule("rel", 1, &["release/*"])]);
        assert_eq!(gitlab(&branch, None).to_string(), "lift rule rel (1)");
        assert_eq!(gl(&branch, &gl_change()), "lift rule rel (1)");
        branch.branch = "main".to_owned();
        assert_eq!(gitlab(&branch, None).to_string(), "none");
    }

    #[test]
    fn gitlab_all_protected_rule_with_no_branches_skips_an_unprotected_base() {
        let mut all = rule("all", 1, &[]);
        all.all_protected = true;
        let mut branch = gl_branch("feature");
        branch.protected = Some(false);
        branch.rules = Some(vec![all]);
        assert_eq!(gitlab(&branch, None).to_string(), "none");
        let mut change = gl_change();
        change.approval_owed = Some(false);
        assert_eq!(gl(&branch, &change), "none");
        branch.protected = Some(true);
        assert_eq!(gitlab(&branch, None).to_string(), "lift rule all (1)");
    }

    #[test]
    fn protected_branch_names_match_with_wildcards() {
        assert!(branch_matches("main", "main"));
        assert!(branch_matches("release/*", "release/1.0"));
        assert!(branch_matches("*-stable", "16-stable"));
        assert!(branch_matches("a*b*c", "axxbyyc"));
        assert!(!branch_matches("release/*", "main"));
        assert!(!branch_matches("main", "mainline"));
    }

    #[test]
    fn gitlab_code_owners_need_the_file() {
        let mut branch = gl_branch("main");
        branch.protections = Some(vec![protection("main")]);
        branch.codeowners = Some(true);
        assert_eq!(gl(&branch, &gl_change()), "lift code owners on main");
        branch.codeowners = Some(false);
        assert_eq!(gitlab(&branch, None).to_string(), "none");
    }

    #[test]
    fn gitlab_approvals_before_merge_only_without_any_approver() {
        let mut branch = gl_branch("main");
        branch.approvals_before_merge = Some(1);
        assert_eq!(gl(&branch, &gl_change()), "lift approvals before merge (1)");
        let mut any = rule("any", 2, &[]);
        any.kind = RuleKind::AnyApprover;
        branch.rules = Some(vec![any]);
        assert_eq!(gl(&branch, &gl_change()), "lift rule any (2)");
    }

    #[test]
    fn gitlab_overwritten_mr_rules_stand_in() {
        let mut branch = gl_branch("main");
        branch.rules = Some(vec![rule("r", 1, &[])]);
        let mut change = gl_change();
        change.overwritten = Some(true);
        change.mr_rules = Some(vec![mr_rule("own", 0)]);
        change.approval_owed = Some(false);
        assert_eq!(gl(&branch, &change), "none");
        change.mr_rules = Some(vec![mr_rule("own", 2)]);
        change.approval_owed = Some(true);
        assert_eq!(gl(&branch, &change), "lift MR rule own (2)");
        change.overwritten = None;
        assert_eq!(gl(&branch, &change), "lift MR rule own (2)");
        change.mr_rules = None;
        assert_eq!(gl(&branch, &change), "kept unreadable: MR approval state");
    }

    #[test]
    fn gitlab_nothing_owed_needs_no_approval_state() {
        let mut branch = gl_branch("main");
        branch.rules = Some(vec![rule("r", 1, &[])]);
        let mut change = gl_change();
        change.mr_rules = None;
        change.approval_owed = Some(false);
        assert_eq!(gl(&branch, &change), "none");
    }

    #[test]
    fn gitlab_kept_cases() {
        let mut branch = gl_branch("main");
        branch.rules = Some(vec![rule("r", 1, &[])]);
        let mut change = gl_change();
        let mut policy = mr_rule("scan", 1);
        policy.policy = Some("scan_finding".to_owned());
        change.mr_rules = Some(vec![policy]);
        assert_eq!(
            gl(&branch, &change),
            "kept a security policy's rule: scan (scan_finding)"
        );
        let mut hidden = rule("r", 1, &[]);
        hidden.hidden_groups = true;
        branch.rules = Some(vec![hidden]);
        assert_eq!(gl(&branch, &gl_change()), "kept hidden groups in rule r");
        let mut hidden_mr = mr_rule("own", 1);
        hidden_mr.hidden_groups = true;
        change.overwritten = Some(true);
        change.mr_rules = Some(vec![hidden_mr]);
        assert_eq!(gl(&branch, &change), "kept hidden groups in MR rule own");
        let mut owners = gl_branch("main");
        owners.codeowners = Some(true);
        let mut wildcard = protection("release-*");
        wildcard.wildcard = true;
        owners.protections = Some(vec![wildcard]);
        assert_eq!(
            gl(&owners, &gl_change()),
            "kept code owners on a wildcard protection: release-*"
        );
        let mut group = protection("main");
        group.inherited = true;
        owners.protections = Some(vec![group]);
        assert_eq!(
            gl(&owners, &gl_change()),
            "kept code owners on a protection inherited from the group: main"
        );
        let mut trains = gl_branch("main");
        trains.merge_trains = Some(true);
        assert_eq!(gl(&trains, &gl_change()), "kept merge trains");
        let mut write = gl_branch("main");
        write.rules = Some(vec![rule("r", 1, &[])]);
        write.access = Some(30);
        assert_eq!(
            gl(&write, &gl_change()),
            "kept below the Maintain tier (access 30)"
        );
        write.keep = Some(Some("ask first".to_owned()));
        assert_eq!(
            gl(&write, &gl_change()),
            "kept .larch-keep-approvals: ask first"
        );
    }

    #[test]
    fn gitlab_gates_of_the_change() {
        let branch = gl_branch("main");
        let mut change = gl_change();
        change.blocking_threads = Some(true);
        assert_eq!(gl(&branch, &change), "kept unresolved threads");
        change = gl_change();
        change.changes_requested = Some(true);
        assert_eq!(gl(&branch, &change), "kept changes requested");
        change = gl_change();
        change.pipeline = Some(Some("failed".to_owned()));
        assert_eq!(gl(&branch, &change), "kept required pipeline failed");
        change = gl_change();
        change.pr.draft = true;
        assert_eq!(gl(&branch, &change), "kept not ready");
        change = gl_change();
        change.pr.head = "2".repeat(40);
        assert_eq!(
            gl(&branch, &change),
            format!("kept head moved to {}", "2".repeat(40))
        );
        change = gl_change();
        change.approval_owed = None;
        assert_eq!(gl(&branch, &change), "kept unreadable: approvals");
    }

    #[test]
    fn a_merge_status_is_a_fact_read() {
        let mut branch = gl_branch("main");
        branch.rules = Some(vec![rule("r", 1, &[])]);
        for owed in [true, false] {
            let mut change = gl_change();
            change.approval_owed = Some(owed);
            change.pr.merge = None;
            assert_eq!(gl(&branch, &change), "kept unreadable: merge status");
            change.pr.merge = Some(MergeStatus::Other("merge_request_blocked".to_owned()));
            assert_eq!(
                gl(&branch, &change),
                "kept merge status merge_request_blocked"
            );
            change.pr.merge = Some(MergeStatus::Conflict);
            assert_eq!(gl(&branch, &change), "kept conflict");
            change.pr.merge = Some(MergeStatus::Behind);
            assert_eq!(gl(&branch, &change), "kept behind its base");
            let mut hub = gh_change();
            hub.approval_owed = Some(owed);
            hub.pr.merge = None;
            assert_eq!(gh(&gh_branch(), &hub), "kept unreadable: merge status");
        }
    }

    #[test]
    fn settled_reads_again_while_still_worked_out() {
        use std::cell::Cell;
        let answers = ["unknown", "unknown", "clean"];
        let calls = Cell::new(0);
        let read = || {
            let index = calls.get();
            calls.set(index + 1);
            std::future::ready(Ok::<_, ()>(
                answers.get(index).copied().unwrap_or("unknown"),
            ))
        };
        let settle = |answer: &&str| (*answer != "unknown").then(|| answer.to_uppercase());
        let found = block_on(settled(read, || std::future::ready(()), settle));
        assert_eq!(found, Some(("clean", Some("CLEAN".to_owned()))));
        assert_eq!(calls.get(), 3);
        let never = || std::future::ready(Ok::<_, ()>("unknown"));
        let found = block_on(settled(never, || std::future::ready(()), settle));
        assert_eq!(found, Some(("unknown", None)), "never settled");
        let failing = || std::future::ready(Err::<&str, _>(()));
        assert_eq!(
            block_on(settled(failing, || std::future::ready(()), settle)),
            None
        );
    }

    #[test]
    fn stacked_base_reads_its_own_rules() {
        let mut branch = gl_branch("feature");
        branch.protected = Some(false);
        branch.rules = Some(vec![rule("main only", 1, &["main"])]);
        let mut change = gl_change();
        change.approval_owed = Some(false);
        assert_eq!(gl(&branch, &change), "none");
        branch.rules = Some(vec![rule("every", 1, &[])]);
        assert_eq!(gl(&branch, &gl_change()), "lift rule every (1)");
        let mut hub = gh_branch();
        hub.branch = "feature".to_owned();
        hub.protection = Some(None);
        let mut hub_change = gh_change();
        hub_change.approval_owed = Some(false);
        assert_eq!(gh(&hub, &hub_change), "none");
        hub.rulesets = Some(vec![ruleset("every")]);
        assert_eq!(
            gh(&hub, &gh_change()),
            "lift ruleset every: 1 approving review(s)"
        );
    }

    #[test]
    fn unreadable_is_never_none() {
        let mut branch = gl_branch("main");
        branch.rules = None;
        assert_eq!(gl(&branch, &gl_change()), "kept unreadable: approval rules");
        assert_eq!(
            gitlab(&branch, None).to_string(),
            "kept unreadable: approval rules"
        );
        let mut hub = gh_branch();
        hub.rulesets = None;
        assert_eq!(gh(&hub, &gh_change()), "kept unreadable: rulesets");
        let mut keep = gl_branch("main");
        keep.keep = None;
        assert_eq!(gl(&keep, &gl_change()), "kept unreadable: keep file");
    }

    #[test]
    fn branch_alone_lifts_or_keeps() {
        let mut branch = gl_branch("main");
        branch.rules = Some(vec![rule("r", 1, &[])]);
        assert_eq!(gitlab(&branch, None).to_string(), "lift rule r (1)");
        branch.keep = Some(Some("maintainers only".to_owned()));
        assert_eq!(
            gitlab(&branch, None).to_string(),
            "kept .larch-keep-approvals: maintainers only"
        );
        assert_eq!(
            github(&gh_branch(), None).to_string(),
            "lift protection on main: 1 approving review(s)"
        );
    }

    #[test]
    fn github_lift_items() {
        let mut branch = gh_branch();
        assert_eq!(
            gh(&branch, &gh_change()),
            "lift protection on main: 1 approving review(s)"
        );
        branch.protection = Some(Some(ClassicProtection {
            reviews: 2,
            last_push: true,
            code_owners: true,
            ..ClassicProtection::default()
        }));
        let mut owners = ruleset("rs");
        owners.code_owners = true;
        branch.rulesets = Some(vec![owners]);
        assert_eq!(
            gh(&branch, &gh_change()),
            "lift protection on main: 2 approving review(s), last push approval; \
             code owners on main; ruleset rs: 1 approving review(s); ruleset rs: code owners"
        );
        let mut queue = ruleset("q");
        queue.merge_queue = true;
        branch.rulesets = Some(vec![queue]);
        assert_eq!(gh(&branch, &gh_change()), "kept merge queue required");
        branch.rulesets = Some(Vec::new());
        branch.queue = Some(true);
        assert_eq!(gh(&branch, &gh_change()), "kept merge queue required");
        assert_eq!(
            github(&branch, None).to_string(),
            "kept merge queue required"
        );
        branch.queue = None;
        assert_eq!(gh(&branch, &gh_change()), "kept unreadable: merge queue");
        assert_eq!(
            github(&branch, None).to_string(),
            "kept unreadable: merge queue"
        );
    }

    #[test]
    fn github_lifts_only_past_checks_of_the_app_each_is_bound_to() {
        let given = |app: Producer, state: CheckState| Check {
            producer: app,
            ..check("build", state)
        };
        let green = CheckState::Done(Conclusion::Success);
        let (seven, eight) = (Producer::App(7), Producer::App(8));
        let lifted = "lift protection on main: 1 approving review(s)";
        for (apps, checks, expected) in [
            (vec![Some(7)], vec![given(seven, green)], lifted),
            (
                vec![Some(7)],
                vec![given(eight, green)],
                "kept required check build (app 7) missing",
            ),
            (
                vec![Some(7)],
                vec![given(Producer::Unknown, green)],
                "kept required check build (app 7) missing",
            ),
            (
                vec![Some(7), Some(8)],
                vec![given(seven, green)],
                "kept required check build (app 8) missing",
            ),
            (vec![None], vec![given(Producer::Unknown, green)], lifted),
            (
                vec![None],
                vec![given(Producer::Run, green)],
                "kept required check build missing",
            ),
        ] {
            let checks_of = |apps: &[Option<u64>]| -> Vec<RequiredCheck> {
                let rule = |app: &Option<u64>| RequiredCheck {
                    context: "build".to_owned(),
                    app: *app,
                };
                apps.iter().map(rule).collect()
            };
            let mut change = gh_change();
            change.checks = Some(checks);
            let mut classic = gh_branch();
            classic.protection = Some(Some(ClassicProtection {
                reviews: 1,
                checks: checks_of(&apps),
                ..ClassicProtection::default()
            }));
            assert_eq!(gh(&classic, &change), expected, "{apps:?}");
            let mut ruled = gh_branch();
            ruled.protection = Some(Some(ClassicProtection {
                reviews: 1,
                ..ClassicProtection::default()
            }));
            ruled.rulesets = Some(vec![Ruleset {
                checks: checks_of(&apps),
                can_bypass: true,
                ..Ruleset::default()
            }]);
            let read = gh(&ruled, &change);
            assert_eq!(read.starts_with("lift "), expected == lifted, "{read}");
            assert!(expected == lifted || read == expected, "{read}");
        }
    }

    #[test]
    fn github_kept_cases() {
        let branch = gh_branch();
        let mut change = gh_change();
        change.changes_requested = Some(true);
        assert_eq!(gh(&branch, &change), "kept changes requested");
        let mut resolve = gh_branch();
        resolve.protection = Some(Some(ClassicProtection {
            reviews: 1,
            conversations: true,
            checks: vec![RequiredCheck {
                context: "build".to_owned(),
                app: None,
            }],
            ..ClassicProtection::default()
        }));
        change = gh_change();
        change.open_threads = Some(true);
        assert_eq!(gh(&resolve, &change), "kept unresolved conversations");
        change = gh_change();
        change.checks = Some(vec![check("build", CheckState::Done(Conclusion::Failure))]);
        assert_eq!(gh(&resolve, &change), "kept required check build failed");
        change.checks = Some(vec![check("build", CheckState::Running)]);
        assert_eq!(gh(&resolve, &change), "kept required check build pending");
        change.checks = Some(Vec::new());
        assert_eq!(gh(&resolve, &change), "kept required check build missing");
        change.checks = Some(vec![check("build", CheckState::Done(Conclusion::Success))]);
        assert_eq!(
            gh(&resolve, &change),
            "lift protection on main: 1 approving review(s)"
        );
        let mut enforced = gh_branch();
        enforced.protection = Some(Some(ClassicProtection {
            reviews: 1,
            enforce_admins: true,
            ..ClassicProtection::default()
        }));
        assert_eq!(
            gh(&enforced, &gh_change()),
            "kept no bypass right: admins enforced"
        );
        let mut unread = gh_branch();
        unread.protection = None;
        assert_eq!(
            gh(&unread, &gh_change()),
            "kept unreadable: branch protection"
        );
        let mut member = gh_branch();
        member.admin = Some(false);
        assert_eq!(
            gh(&member, &gh_change()),
            "kept no bypass right: not an admin"
        );
        let mut strict = gh_branch();
        strict.protection = Some(None);
        let mut locked = ruleset("locked");
        locked.can_bypass = false;
        strict.rulesets = Some(vec![locked]);
        assert_eq!(
            gh(&strict, &gh_change()),
            "kept no bypass right: ruleset locked allows no bypass"
        );
    }

    #[test]
    fn github_rules_a_lift_would_carry_the_pr_past_keep_it() {
        let mut signed = gh_branch();
        let mut rules = ruleset("signed");
        rules.gates = vec!["required_signatures".to_owned()];
        signed.rulesets = Some(vec![rules]);
        assert_eq!(
            gh(&signed, &gh_change()),
            "kept ruleset signed: required_signatures"
        );
        assert_eq!(
            github(&signed, None).to_string(),
            "kept ruleset signed: required_signatures",
            "a branch read alone"
        );
        let mut classic = gh_branch();
        classic.protection = Some(Some(ClassicProtection {
            reviews: 1,
            gates: vec!["required_signatures".to_owned()],
            ..ClassicProtection::default()
        }));
        assert_eq!(
            gh(&classic, &gh_change()),
            "kept protection on main: required_signatures"
        );
        // Linear history keeps the PR only where the admin merge would use a
        // merge commit, not merely where the repository allows one.
        let mut linear = gh_branch();
        linear.protection = Some(Some(ClassicProtection {
            reviews: 1,
            gates: vec![LINEAR_HISTORY.to_owned()],
            ..ClassicProtection::default()
        }));
        let every = [Squash, Merge, Rebase];
        let admin = |order: &[MergeMethod], keep_commits| {
            admin_merge_method(ForgeKind::GitHub, order, &every, keep_commits)
                .into_iter()
                .collect::<Vec<_>>()
        };
        linear.methods = admin(&[Squash], false);
        assert_eq!(
            gh(&linear, &gh_change()),
            "lift protection on main: 1 approving review(s)",
            "merge commits allowed, but the order squashes"
        );
        linear.methods = admin(&every, false);
        assert_eq!(
            gh(&linear, &gh_change()),
            "lift protection on main: 1 approving review(s)",
            "the default order squashes first, and a later method runs only after a not-allowed answer"
        );
        linear.methods = admin(&[Merge, Squash], false);
        assert_eq!(
            gh(&linear, &gh_change()),
            "kept protection on main: required_linear_history",
            "an order whose first method is a merge commit"
        );
        linear.methods = admin(&[Squash], true);
        assert_eq!(
            gh(&linear, &gh_change()),
            "kept protection on main: required_linear_history",
            "a step that keeps its commits merges with a merge commit"
        );
    }

    #[test]
    fn a_ruleset_s_allowed_merge_methods_keep_a_method_it_leaves_out() {
        let mut limited = gh_branch();
        let mut rules = ruleset("squash-only");
        rules.merge_methods = Some(vec![Squash]);
        limited.rulesets = Some(vec![rules]);
        // The repository also allows merge commits and the order tries one
        // first.
        let admin = |order: &[MergeMethod]| {
            admin_merge_method(ForgeKind::GitHub, order, &[Squash, Merge], false)
                .into_iter()
                .collect::<Vec<_>>()
        };
        limited.methods = admin(&[Merge, Squash]);
        assert_eq!(
            gh(&limited, &gh_change()),
            "kept ruleset squash-only: allowed_merge_methods"
        );
        assert_eq!(
            github(&limited, None).to_string(),
            "kept ruleset squash-only: allowed_merge_methods",
            "a branch read alone"
        );
        for order in [&[Squash][..], &[Squash, Merge, Rebase][..]] {
            limited.methods = admin(order);
            assert_eq!(
                gh(&limited, &gh_change()),
                "lift protection on main: 1 approving review(s); ruleset squash-only: 1 approving review(s)",
                "the admin merge squashes: {order:?}"
            );
        }
    }

    #[test]
    fn github_strict_checks_read_behind_from_the_compare() {
        let mut strict = gh_branch();
        strict.protection = Some(Some(ClassicProtection {
            reviews: 1,
            strict: true,
            ..ClassicProtection::default()
        }));
        let mut change = gh_change();
        change.behind = Some(true);
        assert_eq!(gh(&strict, &change), "kept behind its base");
        // Told last: another reason the PR is kept comes first.
        change.pr.merge = Some(MergeStatus::Conflict);
        assert_eq!(gh(&strict, &change), "kept conflict");
        change.pr.merge = Some(MergeStatus::Clear);
        change.behind = None;
        assert_eq!(gh(&strict, &change), "kept unreadable: compare");
        change.behind = Some(false);
        assert_eq!(
            gh(&strict, &change),
            "lift protection on main: 1 approving review(s)"
        );
        let mut loose = gh_branch();
        let mut rules = ruleset("rs");
        rules.strict = true;
        loose.rulesets = Some(vec![rules]);
        change.behind = Some(true);
        assert_eq!(gh(&loose, &change), "kept behind its base", "a ruleset's");
        assert_eq!(
            gh(&gh_branch(), &change),
            "lift protection on main: 1 approving review(s)",
            "behind is no gate where the branch does not require it up to date"
        );
    }
}
