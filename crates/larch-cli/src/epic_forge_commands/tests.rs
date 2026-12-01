//! The `epic` forge verbs' command lines and their live GitLab host against
//! the stateful loopback GitLab from `larch_test_support`.

#[cfg(test)]
mod epic_forge_command_tests {
    use super::super::{
        GitLabEpicHost, GitLabSource, gitlab_create, gitlab_finish, gitlab_prepare, gitlab_resume,
        gitlab_sync, on_gitlab, wire,
    };
    use crate::gitlab_service::with_test_gitlab;
    use larch_adapters::forge::GitLabOrigin;
    use larch_core::{
        EpicSnapshot,
        gitlab::{GitLabHost, GitLabProjectPath},
        prepare_gitlab_proposal, render_proposal,
    };
    use larch_test_support::{IssueTracker, TrackedIssue, serve_gitlab};
    use std::{ffi::OsString, fs, process::ExitCode};

    fn arguments(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    fn origin() -> GitLabOrigin {
        GitLabOrigin {
            host: GitLabHost::parse("gitlab.example.com").expect("host"),
            project: GitLabProjectPath::parse("g/p").expect("project"),
        }
    }

    /// A GitLab record for `g&5` with two pending leaves.
    fn gitlab_record() -> String {
        let snapshot = EpicSnapshot {
            repository: String::from("g/p"),
            number: String::from("g&5"),
            title: String::from("Split"),
            body: String::from("Context."),
            state: String::from("OPEN"),
            updated_at: String::new(),
            adopted_epic: false,
        };
        let (record, _) =
            prepare_gitlab_proposal(&snapshot, "### A\n\nA.\n\n### B\n\nB.\n", "").expect("record");
        render_proposal(&record)
    }

    #[test]
    fn every_verb_prints_its_usage_and_refuses_a_bad_line() {
        type Verb = fn(&[OsString]) -> ExitCode;
        let verbs: [Verb; 6] = [
            wire,
            gitlab_prepare,
            gitlab_create,
            gitlab_sync,
            gitlab_resume,
            gitlab_finish,
        ];
        for verb in verbs {
            assert_eq!(verb(&arguments(&["--help"])), ExitCode::SUCCESS);
            assert_eq!(verb(&arguments(&[])), ExitCode::from(2));
            assert_eq!(verb(&arguments(&["--unknown", "x"])), ExitCode::from(2));
        }
    }

    #[test]
    fn the_gitlab_verbs_refuse_without_a_gitlab_origin() {
        let directory = tempfile::tempdir().expect("directory");
        let path = |name: &str| directory.path().join(name).display().to_string();
        let record = path("proposal.json");
        fs::write(&record, gitlab_record()).expect("record");
        let snapshot = path("snapshot.json");
        let source = GitLabSource {
            project: GitLabProjectPath::parse("g/p").expect("project"),
            group: None,
            issue: 1,
            title: String::from("Split"),
            body: String::new(),
            blocking_links: true,
        };
        fs::write(&snapshot, source.render()).expect("snapshot");
        fs::write(path("batch.md"), "### A\n\nA.\n\n### B\n\nB.\n").expect("batch");
        for line in [
            vec!["--issue", "1", "--output", &path("out.json")],
            vec!["--issue", "x", "--output", &path("out.json")],
        ] {
            assert_eq!(gitlab_prepare(&arguments(&line)), ExitCode::from(2));
        }
        assert_eq!(
            gitlab_create(&arguments(&[
                "--snapshot",
                &snapshot,
                "--batch-input",
                &path("batch.md"),
                "--output",
                &path("new.json"),
                "--issue-input-output",
                &path("input.txt"),
                "--deps-output",
                &path("deps.tsv"),
            ])),
            ExitCode::from(2)
        );
        for verb in [gitlab_sync, gitlab_finish] {
            assert_eq!(
                verb(&arguments(&["--proposal", &record])),
                ExitCode::from(2)
            );
        }
        assert_eq!(
            gitlab_resume(&arguments(&[
                "--epic",
                "g&5",
                "--output",
                &path("resumed.json"),
                "--issue-input-output",
                &path("pending.txt"),
            ])),
            ExitCode::from(2)
        );
        // A GitLab record never wires through the GitHub forge.
        assert_eq!(
            wire(&arguments(&["--proposal", &record])),
            ExitCode::from(2)
        );
        assert!(!directory.path().join("new.json").exists());
        assert!(!directory.path().join("resumed.json").exists());
    }

    #[test]
    fn a_gitlab_source_is_prepared_through_the_live_host() {
        let mut tracker = IssueTracker::with_open_issues(2);
        tracker.issues.insert(
            3,
            TrackedIssue {
                body: String::from("Context.\n/close"),
                ..TrackedIssue::open("Split the work")
            },
        );
        tracker.issues.insert(
            4,
            TrackedIssue {
                labels: vec![String::from("larch::implementing")],
                ..TrackedIssue::open("Under way")
            },
        );
        tracker.blocking_links = false;
        let served = serve_gitlab(tracker).expect("tracker");
        let directory = tempfile::tempdir().expect("directory");
        let output = directory.path().join("snapshot.json");
        let output_text = output.display().to_string();
        with_test_gitlab(origin(), served.stub.base_url(), || {
            // An issue a larch run owns is never turned into an epic.
            assert_eq!(
                gitlab_prepare(&arguments(&["--issue", "4", "--output", &output_text])),
                ExitCode::from(2)
            );
            assert!(!output.exists());
            assert_eq!(
                gitlab_prepare(&arguments(&["--issue", "3", "--output", &output_text])),
                ExitCode::SUCCESS
            );
            let source = GitLabSource::parse(&fs::read_to_string(&output).expect("snapshot"))
                .expect("parse");
            assert_eq!(source.title, "Split the work");
            assert_eq!(source.body, "Context.\n/close");
            assert!(!source.blocking_links);
            assert_eq!(
                gitlab_prepare(&arguments(&["--issue", "9", "--output", &output_text])),
                ExitCode::from(2)
            );
            assert_eq!(
                gitlab_prepare(&arguments(&[
                    "--issue",
                    "3",
                    "--output",
                    &output_text,
                    "--group",
                    "bad//group",
                ])),
                ExitCode::from(2)
            );
        });
    }

    #[test]
    fn the_live_host_reads_issues_and_closes_a_source_with_a_note() {
        let served = serve_gitlab(IssueTracker::with_open_issues(2)).expect("tracker");
        with_test_gitlab(origin(), served.stub.base_url(), || {
            let outcome = on_gitlab(&origin(), None, async |host| {
                let newest = host.newest_issues().await.expect("newest");
                assert_eq!(
                    newest.iter().map(|issue| issue.iid).collect::<Vec<_>>(),
                    [2, 1]
                );
                assert!(host.issue(1).await.expect("issue").open);
                host.close_source(1, "Moved to epic g&4.")
                    .await
                    .expect("closed");
                assert!(!host.issue(1).await.expect("issue").open);
                Ok(())
            });
            assert_eq!(outcome, Ok(()));
        });
        let tracker = served.snapshot();
        assert_eq!(tracker.issues[&1].notes, ["Moved to epic g&4."]);
        assert!(tracker.issues[&2].open);
    }
}
