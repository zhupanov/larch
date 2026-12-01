//! The GitLab audit verbs' refusals and re-baseline handoffs, and the live
//! GitLab host against the stateful loopback GitLab from `larch_test_support`.

#[cfg(test)]
mod audit_epic_forge_tests {
    use super::super::super::{ApplyArguments, PersistProposalArguments, apply, persist_proposal};
    use super::super::{
        AuditForgeHost, FilingFailure, GitlabSnapshotArguments, gitlab_snapshot, on_gitlab,
    };
    use crate::gitlab_service::with_test_gitlab;
    use larch_adapters::forge::GitLabOrigin;
    use larch_core::{
        AUDIT_LEDGER_VERSION, AUDIT_PROPOSAL_VERSION, AuditIssue, AuditLedger, AuditLedgerEntry,
        AuditProposalDraft, AuditSnapshot, AuditSource, RequirementStatus, audit_snapshot_sha256,
        audit_source_items, build_audit_proposal,
        forge::{EpicChildRef, EpicRef},
        gitlab::{GitLabHost, GitLabNamespacePath, GitLabProjectPath},
        render_audit_ledger, render_audit_proposal, render_audit_snapshot,
    };
    use larch_test_support::{
        GitFixture, GitFixtureError, GitRepository, IssueTracker, TRACKER_USER, serve_gitlab,
    };
    use std::{fs, path::Path};

    fn origin() -> GitLabOrigin {
        GitLabOrigin {
            host: GitLabHost::parse("gitlab.example.com").expect("host"),
            project: GitLabProjectPath::parse("g/p").expect("project"),
        }
    }

    fn issue(iid: u64) -> EpicChildRef {
        EpicChildRef::GitLab {
            project: GitLabProjectPath::parse("g/p").expect("project"),
            iid,
        }
    }

    fn snapshot_arguments(epic: &str, root: &Path) -> GitlabSnapshotArguments {
        GitlabSnapshotArguments {
            epic: epic.to_owned(),
            repo_root: root.to_path_buf(),
            output_root: root.to_path_buf(),
            output: root.join("snapshot.json"),
            worktree: root.join("worktree"),
        }
    }

    fn audit_issue(number: u64, title: &str, body: &str, reference: &str) -> AuditIssue {
        AuditIssue {
            number,
            id: number,
            title: title.to_owned(),
            body: body.to_owned(),
            state: "open".to_owned(),
            updated_at: "2026-11-30T12:00:00Z".to_owned(),
            url: format!("https://gitlab.example.com/{reference}"),
            reference: reference.to_owned(),
        }
    }

    /// A GitLab snapshot of epic `g&1` audited at `sha`, with one leaf.
    fn gitlab_snapshot_at(sha: &str, branch: &str) -> AuditSnapshot {
        let epic = audit_issue(2001, "Ship it", "<!-- larch:epic-proposal:start -->", "g&1");
        let leaf = audit_issue(1002, "[LEAF OF g&1] Part", "Do it.", "g/p#2");
        AuditSnapshot {
            version: larch_core::AUDIT_SNAPSHOT_VERSION,
            repository: "g/p".to_owned(),
            default_branch: branch.to_owned(),
            audited_sha: sha.to_owned(),
            epic: epic.clone(),
            sources: vec![
                AuditSource {
                    id: "epic:2001".to_owned(),
                    roles: vec!["epic".to_owned()],
                    issue: epic,
                },
                AuditSource {
                    id: "leaf:1002".to_owned(),
                    roles: vec!["native".to_owned()],
                    issue: leaf,
                },
            ],
            historical_leaf_numbers: vec![1002],
        }
    }

    #[test]
    fn the_gitlab_verbs_refuse_bad_input_and_a_github_origin() {
        let directory = tempfile::tempdir().expect("directory");
        let root = directory.path();
        for epic in ["7", "g/p#7", "g&0", "g&1 extra", "g&01"] {
            assert!(
                gitlab_snapshot(&snapshot_arguments(epic, root))
                    .expect_err("epic")
                    .contains("--epic")
            );
        }
        assert!(
            gitlab_snapshot(&snapshot_arguments("g&1", root))
                .expect_err("origin")
                .contains("not-gitlab-origin")
        );
        assert!(!root.join("snapshot.json").exists());
    }

    /// Write `snapshot`, a ledger that finds no gap, and its empty proposal.
    fn write_satisfied_artifacts(root: &Path, snapshot: &AuditSnapshot) {
        fs::write(
            root.join("snapshot.json"),
            render_audit_snapshot(snapshot).expect("snapshot"),
        )
        .expect("write snapshot");
        let ledger = AuditLedger {
            version: AUDIT_LEDGER_VERSION,
            snapshot_sha256: audit_snapshot_sha256(snapshot),
            entries: audit_source_items(snapshot)
                .into_iter()
                .enumerate()
                .map(|(index, item)| AuditLedgerEntry {
                    id: format!("R-{index}"),
                    source_id: item.id,
                    requirement: "It holds.".to_owned(),
                    status: RequirementStatus::Satisfied,
                    code_evidence: vec!["src/lib.rs".to_owned()],
                    test_evidence: vec!["tests/lib.rs".to_owned()],
                    reason: String::new(),
                })
                .collect(),
        };
        fs::write(
            root.join("ledger.json"),
            render_audit_ledger(&ledger).expect("ledger"),
        )
        .expect("write ledger");
        let proposal = build_audit_proposal(
            snapshot,
            &ledger,
            &AuditProposalDraft {
                version: AUDIT_PROPOSAL_VERSION,
                leaves: Vec::new(),
                dependencies: Vec::new(),
                remove_dependencies: Vec::new(),
            },
        )
        .expect("proposal");
        fs::write(
            root.join("proposal.json"),
            render_audit_proposal(&proposal).expect("render"),
        )
        .expect("write proposal");
    }

    /// On a GitLab `origin`, persist and apply name only the `origin` project
    /// and hand off a re-baseline before any GitLab contact.
    #[test]
    fn gitlab_persist_and_apply_select_the_origin_project_and_rebaseline() {
        let repository = match GitRepository::builder(GitFixture::Refs).build() {
            Ok(repository) => repository,
            Err(GitFixtureError::Skip(skip)) => {
                eprintln!("explicit capability skip: {skip}");
                return;
            }
            Err(error) => panic!("git fixture failed: {error}"),
        };
        let repo_root = repository.root().to_path_buf();
        let root_text = repo_root.to_str().expect("utf-8 root").to_owned();
        assert!(
            repository
                .git(["remote", "add", "origin", &root_text])
                .expect("add origin")
                .success()
        );
        let head = repository
            .git(["symbolic-ref", "--short", "HEAD"])
            .expect("branch");
        let branch = String::from_utf8_lossy(&head.stdout).trim().to_owned();
        let session = tempfile::tempdir().expect("session");
        let root = session.path().to_path_buf();
        write_satisfied_artifacts(&root, &gitlab_snapshot_at(&"0".repeat(40), &branch));
        let persist = |repository: &str| {
            persist_proposal(&PersistProposalArguments {
                repository: repository.to_owned(),
                repo_root: repo_root.clone(),
                root: root.clone(),
                snapshot: root.join("snapshot.json"),
                ledger: root.join("ledger.json"),
                proposal_input: root.join("draft.json"),
                proposal: root.join("persisted.json"),
            })
        };
        let apply_with = |repository: &str| {
            apply(&ApplyArguments {
                repository: repository.to_owned(),
                repo_root: repo_root.clone(),
                root: root.clone(),
                snapshot: root.join("snapshot.json"),
                ledger: root.join("ledger.json"),
                proposal: root.join("proposal.json"),
                operator_invoked: true,
            })
        };
        let served = serve_gitlab(IssueTracker::with_open_issues(0)).expect("tracker");
        with_test_gitlab(origin(), served.stub.base_url(), || {
            for refused in ["o/r", "g/other"] {
                assert!(
                    persist(refused)
                        .expect_err("persist")
                        .contains("GitLab origin")
                );
                assert!(
                    apply_with(refused)
                        .expect_err("apply")
                        .contains("GitLab origin")
                );
            }
            assert_eq!(persist("g/p"), Ok(()));
            assert_eq!(apply_with("g/p"), Ok(()));
        });
        assert!(!root.join("persisted.json").exists());
    }

    #[test]
    fn the_live_host_reads_and_files_through_the_gitlab_owner() {
        let served = serve_gitlab(IssueTracker::with_open_issues(2)).expect("tracker");
        with_test_gitlab(origin(), served.stub.base_url(), || {
            let outcome = on_gitlab(&origin(), async |host| {
                assert_eq!(host.default_branch().await?, "main");
                let first = host.issue(&issue(1)).await?;
                assert_eq!(first.reference, "g/p#1");
                assert_eq!(first.number, first.id);
                assert_eq!(first.state, "open");
                assert_eq!(first.updated_at, "2026-11-30T12:00:00.000Z");
                assert!(host.issue(&issue(9)).await.is_err());
                assert_eq!(host.newest_open_issues().await?.len(), 2);
                let filed = host
                    .file_leaf("[LEAF OF g&1] Add the parser", "Body.\n")
                    .await
                    .map_err(|failure| format!("{failure:?}"))?;
                assert_eq!(filed.reference, "g/p#3");
                assert_eq!(filed.body, "Body.\n");
                // A group work item that is not an epic is refused.
                let epic = EpicRef::GitLab {
                    group: GitLabNamespacePath::parse("g").expect("group"),
                    iid: 1,
                };
                assert!(
                    host.epic(&epic)
                        .await
                        .expect_err("epic")
                        .contains("not an epic")
                );
                Ok(())
            });
            assert_eq!(outcome, Ok(()));
        });
        let tracker = served.snapshot();
        assert_eq!(tracker.issues[&3].assignees, [TRACKER_USER]);
    }

    #[test]
    fn an_unproven_assignment_closes_the_orphan_and_stays_in_flight() {
        let mut tracker = IssueTracker::with_open_issues(1);
        tracker.drop_assignees = true;
        let served = serve_gitlab(tracker).expect("tracker");
        with_test_gitlab(origin(), served.stub.base_url(), || {
            let outcome = on_gitlab(&origin(), async |host| {
                Ok(host
                    .file_leaf("[LEAF OF g&1] Add the parser", "Body.\n")
                    .await)
            });
            assert!(matches!(outcome, Ok(Err(FilingFailure::Unproven(_)))));
        });
        assert!(!served.snapshot().issues[&2].open);
    }

    #[test]
    fn a_gitlab_origin_parses_one_epic_reference() {
        use super::super::super::{
            AuditEpicCommand, ParseArguments, parse_gitlab_epic_argument, run,
        };
        use std::process::ExitCode;
        assert_eq!(
            parse_gitlab_epic_argument("g/sub&5"),
            Ok("g/sub&5".to_owned())
        );
        for refused in ["5", "#5", "g&0", "g/p#5", " g&5", "g&5 extra"] {
            assert!(parse_gitlab_epic_argument(refused).is_err(), "{refused:?}");
        }
        let served = serve_gitlab(IssueTracker::with_open_issues(0)).expect("tracker");
        with_test_gitlab(origin(), served.stub.base_url(), || {
            let parse = |arguments: &str| {
                run(AuditEpicCommand::Parse(ParseArguments {
                    arguments: arguments.to_owned(),
                }))
            };
            assert_eq!(parse("g&5"), ExitCode::SUCCESS);
            assert_eq!(parse("5"), ExitCode::FAILURE);
        });
    }
}
