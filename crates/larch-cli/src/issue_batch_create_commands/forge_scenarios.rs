//! `/issue` filing on both forges against one stateful fake tracker, served as
//! a loopback GitHub (`o/r`) or a loopback GitLab (`g/p`).
//!
//! The same scenarios run on each forge through the live command paths: single
//! and batch create with authenticated-user assignment, a duplicate, dependency
//! edges, the refusal of edges where the project offers no blocking links, and
//! an assignment the read-back does not show.

#[cfg(test)]
mod issue_forge_scenarios {
    use super::super::{
        BatchGateway, BatchOptions, LiveBatchGateway, require_blocking_links, run_batch,
    };
    use crate::{
        github_service::with_test_github_service,
        gitlab_service::with_test_gitlab,
        issue_create_commands::{
            CreateIssueOutcome, CreateTextSpec, FilingTarget, close_created_issue,
            create_issue_text,
        },
    };
    use larch_adapters::{forge::GitLabOrigin, github::OctocrabGitHubService};
    use larch_core::{
        BatchCreatePlan,
        gitlab::{GitLabHost, GitLabProjectPath},
    };
    use larch_test_support::{
        IssueTracker, ServedTracker, TRACKER_USER, serve_github, serve_gitlab,
    };
    use std::{collections::BTreeMap, fmt::Write as _, process::ExitCode, sync::Arc};

    #[derive(Clone, Copy, Debug)]
    enum Forge {
        GitHub,
        GitLab,
    }

    const FORGES: [Forge; 2] = [Forge::GitHub, Forge::GitLab];

    impl Forge {
        const fn repo(self) -> &'static str {
            match self {
                Self::GitHub => "o/r",
                Self::GitLab => "g/p",
            }
        }

        fn serve(self, tracker: IssueTracker) -> ServedTracker {
            match self {
                Self::GitHub => serve_github(tracker),
                Self::GitLab => serve_gitlab(tracker),
            }
            .expect("loopback tracker")
        }

        /// Run `action` as if `origin` named the served tracker's forge.
        fn run<T>(self, served: &ServedTracker, action: impl FnOnce() -> T) -> T {
            let base = served.stub.base_url().to_owned();
            match self {
                Self::GitHub => with_test_github_service(
                    Arc::new(move || OctocrabGitHubService::with_test_base(&base)),
                    action,
                ),
                Self::GitLab => with_test_gitlab(
                    GitLabOrigin {
                        host: GitLabHost::parse("gitlab.example.com").expect("host"),
                        project: GitLabProjectPath::parse("g/p").expect("project"),
                    },
                    &base,
                    action,
                ),
            }
        }
    }

    fn create_one(forge: Forge, title: &str) -> Result<CreateIssueOutcome, String> {
        let labels = ["bug".to_owned(), "missing".to_owned()];
        create_issue_text(&CreateTextSpec {
            title,
            title_prefix: "",
            body: "A body.\n",
            labels: &labels,
            repo: forge.repo(),
            context_file: "",
            run_id: "",
            trusted_root: "",
            operator_invoked: true,
            assign_authenticated_user: true,
            dry_run: false,
        })
    }

    fn plan(decisions: &str) -> BatchCreatePlan {
        BatchCreatePlan::parse(
            concat!(
                "ITEM_1_TITLE=One\n",
                "ITEM_1_BODY_FILE=/tmp/one\n",
                "ITEM_2_TITLE=Two\n",
                "ITEM_2_BODY_FILE=/tmp/two\n",
                "ITEM_3_TITLE=Three\n",
                "ITEM_3_BODY_FILE=/tmp/three\n",
                "ITEMS_TOTAL=3\n",
            ),
            decisions,
        )
        .expect("plan")
    }

    fn bodies() -> BTreeMap<usize, String> {
        [(1, "one"), (2, "two"), (3, "three")]
            .into_iter()
            .map(|(index, body)| (index, body.to_owned()))
            .collect()
    }

    fn options(forge: Forge) -> BatchOptions {
        BatchOptions {
            repo: forge.repo().to_owned(),
            operator_invoked: true,
            ..BatchOptions::default()
        }
    }

    #[test]
    fn a_single_create_files_assigns_and_reads_back_on_both_forges() {
        for forge in FORGES {
            let served = forge.serve(IssueTracker::with_open_issues(2));
            let outcome = forge.run(&served, || create_one(forge, "New issue"));
            let Ok(CreateIssueOutcome::Created { issue, title }) = outcome else {
                panic!("{forge:?}: {outcome:?}");
            };
            assert_eq!(
                (issue.number, title.as_str()),
                (3, "New issue"),
                "{forge:?}"
            );
            let tracker = served.snapshot();
            assert_eq!(tracker.issues[&3].assignees, [TRACKER_USER], "{forge:?}");
            assert_eq!(tracker.issues[&3].labels, ["bug"], "{forge:?}");
            assert_eq!(tracker.issues[&3].body, "A body.\n", "{forge:?}");
            served.stub.finish().expect("stub");
        }
    }

    #[test]
    fn an_assignment_missing_from_the_read_back_fails_and_closes_the_orphan_on_both_forges() {
        for forge in FORGES {
            let mut tracker = IssueTracker::with_open_issues(1);
            tracker.drop_assignees = true;
            let served = forge.serve(tracker);
            let error = forge
                .run(&served, || create_one(forge, "Unassigned"))
                .expect_err("the read-back must refuse");
            assert!(error.contains("invalid-read-back"), "{forge:?}: {error}");
            assert!(
                !served.snapshot().issues[&2].open,
                "{forge:?}: orphan left open"
            );
            served.stub.finish().expect("stub");
        }
    }

    #[test]
    fn the_create_and_cleanup_commands_run_end_to_end_on_gitlab() {
        let served = Forge::GitLab.serve(IssueTracker::with_open_issues(1));
        let arguments = |values: &[&str]| {
            values
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
        };
        let codes = Forge::GitLab.run(&served, || {
            [
                crate::issue_create_commands::create_one(&arguments(&[
                    "--title",
                    "Filed",
                    "--repo",
                    "g/p",
                    "--assign-authenticated-user",
                    "--operator-invoked",
                ])),
                crate::issue_create_commands::create_one(&arguments(&[
                    "--title",
                    "Elsewhere",
                    "--repo",
                    "other/p",
                    "--operator-invoked",
                ])),
                crate::issue_create_commands::cleanup_failed(&arguments(&["--issue-number", "2"])),
            ]
        });
        assert_eq!(
            codes,
            [ExitCode::SUCCESS, ExitCode::from(2), ExitCode::SUCCESS]
        );
        let tracker = served.snapshot();
        assert_eq!(tracker.issues.len(), 2);
        assert!(!tracker.issues[&2].open);
        served.stub.finish().expect("stub");
    }

    #[test]
    fn cleanup_closes_a_created_issue_and_gitlab_files_only_into_the_origin_project() {
        for forge in FORGES {
            let served = forge.serve(IssueTracker::with_open_issues(2));
            forge.run(&served, || {
                let (target, _) = FilingTarget::resolve(forge.repo()).expect("target");
                close_created_issue(&target, 2).expect("closed");
            });
            assert!(!served.snapshot().issues[&2].open, "{forge:?}");
            served.stub.finish().expect("stub");
        }
        let served = Forge::GitLab.serve(IssueTracker::default());
        let refusal = Forge::GitLab
            .run(&served, || FilingTarget::resolve("other/project").map(drop))
            .expect_err("another project");
        assert_eq!(
            refusal,
            "--repo other/project does not name the GitLab origin project g/p"
        );
        served.stub.finish().expect("stub");
    }

    #[test]
    fn a_batch_files_items_wires_edges_and_reports_a_duplicate_on_both_forges() {
        let plan = plan(concat!(
            "ITEM_1_VERDICT=CREATE\n",
            "ITEM_1_BLOCKED_BY=1\n",
            "ITEM_2_VERDICT=CREATE\n",
            "ITEM_2_BLOCKED_BY=ITEM_1\n",
            "ITEM_3_VERDICT=DUPLICATE\n",
            "ITEM_3_DUPLICATE_OF=2\n",
            "ITEM_3_DUPLICATE_OF_URL=https://example.test/issues/2\n",
        ));
        for forge in FORGES {
            let served = forge.serve(IssueTracker::with_open_issues(2));
            let options = options(forge);
            let report = forge.run(&served, || {
                let gateway = LiveBatchGateway::new(&options).expect("gateway");
                require_blocking_links(&plan, &gateway).expect("blocking links");
                run_batch(&plan, &bodies(), &gateway, &mut |_| {})
            });
            assert_eq!(
                (report.created, report.failed, report.deduplicated),
                (2, 0, 1),
                "{forge:?}: {:?}",
                report.rows
            );
            assert!(
                report
                    .rows
                    .contains(&("ISSUE_3_DUPLICATE_OF_NUMBER".to_owned(), "2".to_owned()))
            );
            let tracker = served.snapshot();
            assert_eq!(tracker.issues[&3].blocked_by, [1], "{forge:?}");
            assert_eq!(tracker.issues[&4].blocked_by, [3], "{forge:?}");
            assert_eq!(tracker.issues[&4].assignees, [TRACKER_USER], "{forge:?}");
            served.stub.finish().expect("stub");
        }
    }

    #[test]
    fn create_batch_refuses_edges_without_blocking_links_before_filing_and_dry_runs_skip_the_gate()
    {
        let directory = tempfile::tempdir().expect("directory");
        let root = std::fs::canonicalize(directory.path()).expect("root");
        let mut parse = String::new();
        for index in 1..=2 {
            let body = root.join(format!("item-{index}.txt"));
            std::fs::write(&body, format!("Body {index}.")).expect("body");
            writeln!(
                parse,
                "ITEM_{index}_TITLE=Item {index}\nITEM_{index}_BODY_FILE={}",
                body.display()
            )
            .expect("parse row");
        }
        parse.push_str("ITEMS_TOTAL=2\n");
        let parse_output = root.join("parse.env");
        std::fs::write(&parse_output, parse).expect("parse output");
        let edges = root.join("edges.env");
        std::fs::write(
            &edges,
            "ITEM_1_VERDICT=CREATE\nITEM_2_VERDICT=CREATE\nITEM_2_BLOCKED_BY=ITEM_1\n",
        )
        .expect("edges");
        let mut tracker = IssueTracker::with_open_issues(1);
        tracker.blocking_links = false;
        let served = Forge::GitLab.serve(tracker);
        let arguments = |extra: &[&str]| {
            let mut line = vec![
                "--parse-output".to_owned(),
                parse_output.display().to_string(),
                "--edges-file".to_owned(),
                edges.display().to_string(),
                "--repo".to_owned(),
                "g/p".to_owned(),
            ];
            line.extend(extra.iter().map(|value| (*value).to_owned()));
            line.into_iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
        };
        let codes = Forge::GitLab.run(&served, || {
            [
                super::super::create_batch(&arguments(&["--operator-invoked"])),
                super::super::create_batch(&arguments(&["--dry-run"])),
            ]
        });
        assert_eq!(codes, [ExitCode::from(1), ExitCode::SUCCESS]);
        assert_eq!(served.snapshot().issues.len(), 1, "nothing was filed");
        served.stub.finish().expect("stub");
    }

    #[test]
    fn edges_without_blocking_links_are_refused_before_any_create() {
        let with_edges = plan(concat!(
            "ITEM_1_VERDICT=CREATE\n",
            "ITEM_2_VERDICT=CREATE\n",
            "ITEM_2_BLOCKED_BY=ITEM_1\n",
            "ITEM_3_VERDICT=CREATE\n",
        ));
        let without_edges =
            plan("ITEM_1_VERDICT=CREATE\nITEM_2_VERDICT=CREATE\nITEM_3_VERDICT=CREATE\n");
        // GitHub offers issue dependencies on every repository, so a request with
        // edges proceeds; the shared gate's refusal is shown on GitHub through a
        // gateway that reports none, in the command's own tests.
        let served = Forge::GitHub.serve(IssueTracker::with_open_issues(1));
        let gate = Forge::GitHub.run(&served, || {
            let options = options(Forge::GitHub);
            let gateway = LiveBatchGateway::new(&options).expect("gateway");
            gateway.require_blocking_links()
        });
        assert_eq!(gate, Ok(()));
        served.stub.finish().expect("stub");

        for old_gitlab in [false, true] {
            let mut tracker = IssueTracker::with_open_issues(1);
            tracker.blocking_links = false;
            tracker.before_18_3 = old_gitlab;
            let served = Forge::GitLab.serve(tracker);
            let options = options(Forge::GitLab);
            let (refusal, report) = Forge::GitLab.run(&served, || {
                let gateway = LiveBatchGateway::new(&options).expect("gateway");
                let refusal = require_blocking_links(&with_edges, &gateway);
                assert_eq!(
                    served.snapshot().issues.len(),
                    1,
                    "nothing filed before the gate"
                );
                require_blocking_links(&without_edges, &gateway).expect("no edges, no question");
                (
                    refusal,
                    run_batch(&without_edges, &bodies(), &gateway, &mut |_| {}),
                )
            });
            let refusal = refusal.expect_err("edges must be refused");
            assert!(
                refusal.starts_with("blocking-links-unavailable: "),
                "{old_gitlab}: {refusal}"
            );
            assert_eq!((report.created, report.failed), (3, 0));
            served.stub.finish().expect("stub");
        }
    }
}
