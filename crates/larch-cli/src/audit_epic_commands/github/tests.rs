//! The live GitHub host and verbs against the stateful loopback GitHub from
//! `larch_test_support`: `/audit-epic` persist and apply run through the
//! shared engine, file assigned leaves, wire them as native sub-issues that
//! block the epic, and keep every rule the GitHub path pinned.

#[cfg(test)]
mod audit_epic_github_tests {
    use super::super::super::{
        ApplyArguments, PersistProposalArguments, SnapshotArguments, apply,
        forge::{
            ApplyRun, AuditForgeHost as _, PROTECTED_TARGET, collect_snapshot, persist_remote,
        },
        persist_proposal, snapshot,
    };
    use super::super::on_github;
    use crate::github_service::with_test_github_service;
    use larch_adapters::github::OctocrabGitHubService;
    use larch_core::{
        AUDIT_LEDGER_VERSION, AUDIT_PROPOSAL_VERSION, AuditDependency, AuditDependencyNode,
        AuditLeafDraft, AuditLedger, AuditLedgerEntry, AuditProposal, AuditProposalDraft,
        AuditSnapshot, GitHubRepositoryRef, RequirementStatus, audit_leaf_identity,
        audit_snapshot_sha256, audit_source_items, diagnose_audit_proposal, epic_leaf_opening_text,
        forge::EpicRef, parse_audit_proposal, parse_audit_snapshot, render_audit_ledger,
    };
    use larch_test_support::{
        GitFixture, GitFixtureError, GitRepository, IssueTracker, ServedTracker, TRACKER_USER,
        TrackedIssue, serve_github,
    };
    use std::{fs, sync::Arc};

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn repository() -> GitHubRepositoryRef {
        GitHubRepositoryRef::new("o", "r").expect("repository")
    }

    fn epic() -> EpicRef {
        EpicRef::GitHub {
            repository: repository(),
            number: 10,
        }
    }

    fn opening() -> String {
        epic_leaf_opening_text("10")
    }

    /// Epic `#10` with one native leaf, `#11`, that blocks it.
    fn tracker(leaf_title: &str, leaf_body: &str) -> IssueTracker {
        let mut tracker = IssueTracker::with_open_issues(0);
        tracker.issues.insert(
            10,
            TrackedIssue {
                body: "<!-- larch:epic-proposal:start -->\n{}\n<!-- larch:epic-proposal:end -->\n"
                    .to_owned(),
                blocked_by: vec![11],
                ..TrackedIssue::open("[EPIC] Fixture")
            },
        );
        tracker.issues.insert(
            11,
            TrackedIssue {
                body: leaf_body.to_owned(),
                parent: Some(10),
                ..TrackedIssue::open(leaf_title)
            },
        );
        tracker
    }

    fn plain_tracker() -> IssueTracker {
        tracker(
            "[LEAF OF 10] Existing leaf",
            &format!("{}\n\nExisting scope.", opening()),
        )
    }

    /// Run `action` with every GitHub command talking to `served`.
    fn on_served<T>(served: &ServedTracker, action: impl FnOnce() -> T) -> T {
        let base = served.stub.base_url().to_owned();
        with_test_github_service(
            Arc::new(move || OctocrabGitHubService::with_test_base(&base)),
            action,
        )
    }

    fn requests(served: &ServedTracker) -> Vec<String> {
        served
            .stub
            .requests()
            .expect("requests")
            .into_iter()
            .map(|request| format!("{} {}", request.method, request.path))
            .collect()
    }

    /// A ledger with every item satisfied except the first `gaps` items.
    fn ledger(snapshot: &AuditSnapshot, gaps: usize) -> AuditLedger {
        AuditLedger {
            version: AUDIT_LEDGER_VERSION,
            snapshot_sha256: audit_snapshot_sha256(snapshot),
            entries: audit_source_items(snapshot)
                .into_iter()
                .enumerate()
                .map(|(index, item)| {
                    let gap = index < gaps;
                    AuditLedgerEntry {
                        id: format!("R-{index:04}"),
                        source_id: item.id,
                        requirement: "The requirement holds.".to_owned(),
                        status: if gap {
                            RequirementStatus::Gap
                        } else {
                            RequirementStatus::Satisfied
                        },
                        code_evidence: vec!["src/lib.rs".to_owned()],
                        test_evidence: if gap {
                            Vec::new()
                        } else {
                            vec!["tests/lib.rs".to_owned()]
                        },
                        reason: String::new(),
                    }
                })
                .collect(),
        }
    }

    fn leaf(title: &str, gap: usize) -> AuditLeafDraft {
        leaf_at(title, gap, SHA)
    }

    fn leaf_at(title: &str, gap: usize, sha: &str) -> AuditLeafDraft {
        AuditLeafDraft {
            title: format!("[LEAF OF 10] {title}"),
            body: format!(
                "{}\n\n## Program context\n\nAudited at {sha}.\n\n## Problem\n\n{title} is missing.\n\n## Scope\n\n1. Add it.\n\n## Acceptance\n\nA test proves it.\n",
                opening()
            ),
            gap_ids: vec![format!("R-{gap:04}")],
        }
    }

    fn new_node(leaf: &AuditLeafDraft) -> AuditDependencyNode {
        AuditDependencyNode::New {
            identity: audit_leaf_identity(&leaf.title, &leaf.body),
        }
    }

    fn draft(
        leaves: Vec<AuditLeafDraft>,
        dependencies: Vec<AuditDependency>,
    ) -> AuditProposalDraft {
        AuditProposalDraft {
            version: AUDIT_PROPOSAL_VERSION,
            leaves,
            dependencies,
            remove_dependencies: Vec::new(),
        }
    }

    /// Snapshot epic `#10`, persist `draft` against it, and apply the batch,
    /// all through the live GitHub host.
    fn audit(
        gaps: usize,
        draft: &AuditProposalDraft,
    ) -> Result<(AuditSnapshot, AuditLedger, AuditProposal), String> {
        on_github(&repository(), async |host| {
            let snapshot = host.snapshot(&epic(), "main", SHA).await?;
            let ledger = ledger(&snapshot, gaps);
            let mut proposal =
                diagnose_audit_proposal(&snapshot, &ledger, draft).expect("proposal");
            let _ = persist_remote(host, &snapshot, &mut proposal).await?;
            apply_with(host, &snapshot, &ledger, &mut proposal).await?;
            Ok((snapshot, ledger, proposal))
        })
    }

    async fn apply_with(
        host: &super::super::GitHubAuditHost<'_>,
        snapshot: &AuditSnapshot,
        ledger: &AuditLedger,
        proposal: &mut AuditProposal,
    ) -> Result<(), String> {
        let save = |_: &AuditProposal| Ok(());
        ApplyRun {
            host,
            snapshot,
            ledger,
            save: &save,
        }
        .apply(proposal)
        .await
    }

    /// For an epic whose leaves are all native sub-issues, GitHub's
    /// search-based snapshot audits exactly what the hierarchy snapshot GitLab
    /// uses audits. GitHub adds what its older leaf conventions name: a
    /// `[LEAF OF]` orphan and a leaf listed only in the epic's leaf section,
    /// which apply attaches, and a controlling epic the body references, which
    /// stays program context. GitLab epics predate none of these conventions.
    #[test]
    fn the_github_snapshot_audits_the_same_items_as_the_epic_hierarchy() {
        let mut tracker = plain_tracker();
        tracker.issues.insert(
            12,
            TrackedIssue {
                body: format!("{}\n\nOrphan scope.", opening()),
                ..TrackedIssue::open("[LEAF OF 10] Orphan leaf")
            },
        );
        let ids = |snapshot: &AuditSnapshot| {
            snapshot
                .sources
                .iter()
                .map(|source| source.id.clone())
                .collect::<Vec<_>>()
        };
        let served = serve_github(tracker).expect("tracker");
        let snapshots = || {
            on_github(&repository(), async |host| {
                Ok((
                    host.snapshot(&epic(), "main", SHA).await?,
                    collect_snapshot(host, &epic(), "main", SHA).await?,
                ))
            })
            .expect("snapshots")
        };
        on_served(&served, || {
            let (search, hierarchy) = snapshots();
            assert_eq!(search.historical_leaf_numbers, [11, 12]);
            assert_eq!(hierarchy.historical_leaf_numbers, [11]);
            let (_, _, proposal) = audit(0, &draft(Vec::new(), Vec::new())).expect("audit");
            assert!(proposal.complete);
            let (search, hierarchy) = snapshots();
            assert_eq!(search, hierarchy);
            assert_eq!(search.historical_leaf_numbers, [11, 12]);
        });
        let state = served.snapshot();
        assert_eq!(state.issues[&12].parent, Some(10));
        assert_eq!(state.issues[&10].blocked_by, [11, 12]);

        let mut tracker = plain_tracker();
        tracker
            .issues
            .get_mut(&10)
            .expect("epic")
            .body
            .push_str("\n## Leaf issues\n\n- [ ] #13\n\nRead #14 for program context.\n");
        tracker.issues.insert(13, TrackedIssue::open("Listed leaf"));
        tracker
            .issues
            .insert(14, TrackedIssue::open("[EPIC] Program"));
        let served = serve_github(tracker).expect("tracker");
        on_served(&served, || {
            let (search, hierarchy) = snapshots();
            assert_eq!(
                ids(&search),
                ["control:14", "epic:10", "leaf:11", "leaf:13"]
            );
            assert_eq!(ids(&hierarchy), ["epic:10", "leaf:11"]);
            let (_, _, proposal) = audit(0, &draft(Vec::new(), Vec::new())).expect("audit");
            assert!(proposal.complete);
            let (search, hierarchy) = snapshots();
            assert_eq!(
                ids(&search),
                ["control:14", "epic:10", "leaf:11", "leaf:13"]
            );
            assert_eq!(ids(&hierarchy), ["epic:10", "leaf:11", "leaf:13"]);
        });
        assert_eq!(served.snapshot().issues[&14].parent, None);
    }

    /// Persist binds the batch to GitHub's search snapshot, and apply refuses
    /// it when an audited source changed in between.
    #[test]
    fn a_github_snapshot_that_changes_after_persist_stops_apply() {
        let served = serve_github(plain_tracker()).expect("tracker");
        on_served(&served, || {
            let outcome = on_github(&repository(), async |host| {
                let snapshot = host.snapshot(&epic(), "main", SHA).await?;
                let ledger = ledger(&snapshot, 1);
                let mut proposal = diagnose_audit_proposal(
                    &snapshot,
                    &ledger,
                    &draft(vec![leaf("Add the parser", 0)], Vec::new()),
                )
                .expect("proposal");
                let _ = persist_remote(host, &snapshot, &mut proposal).await?;
                served
                    .tracker
                    .lock()
                    .expect("tracker")
                    .issues
                    .get_mut(&11)
                    .expect("leaf")
                    .title = "[LEAF OF 10] Retitled".to_owned();
                apply_with(host, &snapshot, &ledger, &mut proposal).await
            });
            assert_eq!(
                outcome,
                Err("audit snapshot changed before public mutation".to_owned())
            );
        });
        assert_eq!(served.snapshot().issues.len(), 2);
    }

    /// GitHub's epic interface supports only blockers in the leaf's own
    /// repository, so a child blocked from another repository stops apply
    /// before its first public mutation.
    #[test]
    fn a_github_child_blocked_from_another_repository_stops_apply() {
        let mut tracker = plain_tracker();
        tracker.issues.get_mut(&11).expect("leaf").blocked_by = vec![99];
        let served = serve_github(tracker).expect("tracker");
        let outcome = on_served(&served, || {
            audit(1, &draft(vec![leaf("Add the parser", 0)], Vec::new()))
        });
        assert!(
            outcome
                .map(|_| ())
                .expect_err("foreign blocker")
                .contains("in another repository")
        );
        assert_eq!(served.snapshot().issues.len(), 2);
    }

    /// The `snapshot`, `persist-proposal`, and `apply` verbs on a GitHub
    /// `origin` file each leaf assigned, attach it as a sub-issue that blocks
    /// the epic, apply the batch's edges, skip the edge the child relation
    /// owns, never run keyword triage, and file nothing on a second run.
    #[allow(clippy::too_many_lines)] // One end-to-end verb run proves the whole GitHub path.
    #[test]
    fn github_verbs_apply_a_corrective_batch_through_the_shared_engine() {
        let Some(fixture) = GitRepository::builder(GitFixture::Refs)
            .build()
            .map(Some)
            .or_else(|error| match error {
                GitFixtureError::Skip(skip) => {
                    use std::io::Write;
                    let _ = writeln!(std::io::stderr(), "explicit capability skip: {skip}");
                    Ok(None)
                }
                error => Err(error),
            })
            .expect("git fixture")
        else {
            return;
        };
        let repo_root = fixture.root().to_path_buf();
        let root_text = repo_root.to_str().expect("utf-8 root").to_owned();
        assert!(
            fixture
                .git(["remote", "add", "origin", &root_text])
                .expect("add origin")
                .success()
        );
        let branch = String::from_utf8_lossy(
            &fixture
                .git(["symbolic-ref", "--short", "HEAD"])
                .expect("branch")
                .stdout,
        )
        .trim()
        .to_owned();
        // A leaf whose text discusses security work is still rewired.
        let mut tracker = tracker(
            "[LEAF OF 10] Preserve secret-scrub guarantees",
            &format!("{}\n\nDocument credential redaction.", opening()),
        );
        tracker.default_branch = branch;
        let served = serve_github(tracker).expect("tracker");
        let session = tempfile::tempdir().expect("session");
        let root = session.path();
        on_served(&served, || {
            snapshot(&SnapshotArguments {
                repository: "o/r".to_owned(),
                issue: 10,
                repo_root: repo_root.clone(),
                output_root: root.to_path_buf(),
                output: root.join("snapshot.json"),
                worktree: root.join("worktree"),
            })
            .expect("snapshot");
            let snapshot = parse_audit_snapshot(
                &fs::read_to_string(root.join("snapshot.json")).expect("snapshot"),
            )
            .expect("parse snapshot");
            let ledger = ledger(&snapshot, 2);
            let first = leaf_at("Add the parser", 0, &snapshot.audited_sha);
            let second = leaf_at("Wire the parser", 1, &snapshot.audited_sha);
            let dependencies = vec![
                AuditDependency {
                    dependent: new_node(&second),
                    prerequisite: new_node(&first),
                },
                AuditDependency {
                    dependent: AuditDependencyNode::Existing { number: 11 },
                    prerequisite: new_node(&first),
                },
                AuditDependency {
                    dependent: AuditDependencyNode::Existing { number: 10 },
                    prerequisite: new_node(&first),
                },
            ];
            fs::write(
                root.join("ledger.json"),
                render_audit_ledger(&ledger).expect("ledger"),
            )
            .expect("write ledger");
            fs::write(
                root.join("draft.json"),
                serde_json::to_string(&draft(vec![first, second], dependencies)).expect("draft"),
            )
            .expect("write draft");
            persist_proposal(&PersistProposalArguments {
                repository: "o/r".to_owned(),
                repo_root: repo_root.clone(),
                root: root.to_path_buf(),
                snapshot: root.join("snapshot.json"),
                ledger: root.join("ledger.json"),
                proposal_input: root.join("draft.json"),
                proposal: root.join("proposal.json"),
            })
            .expect("persist");
            let apply_once = || {
                apply(&ApplyArguments {
                    repository: "o/r".to_owned(),
                    repo_root: repo_root.clone(),
                    root: root.to_path_buf(),
                    snapshot: root.join("snapshot.json"),
                    ledger: root.join("ledger.json"),
                    proposal: root.join("proposal.json"),
                    operator_invoked: true,
                })
            };
            apply_once().expect("apply");
            let proposal = parse_audit_proposal(
                &fs::read_to_string(root.join("proposal.json")).expect("proposal"),
            )
            .expect("parse proposal");
            assert!(proposal.complete);
            assert_eq!(
                proposal
                    .leaves
                    .iter()
                    .map(|leaf| leaf.number)
                    .collect::<Vec<_>>(),
                [12, 13]
            );
            // A second run proves the completed graph and files nothing.
            apply_once().expect("second apply");
        });
        let state = served.snapshot();
        assert_eq!(state.issues.len(), 4);
        for number in [11, 12, 13] {
            assert_eq!(state.issues[&number].parent, Some(10), "#{number}");
        }
        for number in [12, 13] {
            assert_eq!(state.issues[&number].assignees, [TRACKER_USER]);
        }
        assert_eq!(state.issues[&10].blocked_by, [11, 12, 13]);
        assert_eq!(state.issues[&11].blocked_by, [12]);
        assert_eq!(state.issues[&12].blocked_by, Vec::<u64>::new());
        assert_eq!(state.issues[&13].blocked_by, [12]);
        let requests = requests(&served);
        assert!(
            requests
                .iter()
                .all(|request| !request.contains("/comments"))
        );
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.as_str() == "POST /repos/o/r/issues")
                .count(),
            2
        );
    }

    /// A leaf that is being implemented or clarified, or whose body carries a
    /// larch marker, keeps its dependencies, and the batch stops before it
    /// files anything.
    #[test]
    fn a_protected_github_leaf_refuses_rewiring() {
        let implementing = tracker(
            "[IMPLEMENTING] [LEAF OF 10] Existing leaf",
            &format!("{}\n\nExisting scope.", opening()),
        );
        let planned = tracker(
            "[LEAF OF 10] Existing leaf",
            &format!("{}\n\n<!-- larch:plan -->\nExisting scope.", opening()),
        );
        let mut clarifying = plain_tracker();
        clarifying
            .issues
            .get_mut(&11)
            .expect("leaf")
            .labels
            .push("needs-clarification".to_owned());
        for tracker in [implementing, planned, clarifying] {
            let served = serve_github(tracker).expect("tracker");
            let only = leaf("Add the parser", 0);
            let edge = AuditDependency {
                dependent: AuditDependencyNode::Existing { number: 11 },
                prerequisite: new_node(&only),
            };
            let outcome = on_served(&served, || audit(1, &draft(vec![only], vec![edge])));
            assert_eq!(outcome.map(|_| ()), Err(PROTECTED_TARGET.to_owned()));
            let state = served.snapshot();
            assert_eq!(state.issues.len(), 2);
            assert_eq!(state.issues[&11].blocked_by, Vec::<u64>::new());
            assert!(
                requests(&served)
                    .iter()
                    .all(|request| !request.starts_with("POST "))
            );
        }
    }

    /// Every child must still block a GitHub epic when a completed batch is
    /// proved again; GitLab gates its epic through the hierarchy instead.
    #[test]
    fn a_github_child_that_stops_blocking_its_epic_is_refused() {
        let served = serve_github(plain_tracker()).expect("tracker");
        on_served(&served, || {
            let (snapshot, ledger, mut proposal) =
                audit(0, &draft(Vec::new(), Vec::new())).expect("audit");
            served
                .tracker
                .lock()
                .expect("tracker")
                .issues
                .get_mut(&10)
                .expect("epic")
                .blocked_by
                .clear();
            assert_eq!(
                on_github(&repository(), async |host| {
                    apply_with(host, &snapshot, &ledger, &mut proposal).await
                }),
                Err("every direct audit leaf must block its epic".to_owned())
            );
        });
    }

    #[test]
    fn the_github_host_refuses_items_of_another_repository() {
        let served = serve_github(plain_tracker()).expect("tracker");
        on_served(&served, || {
            let other = GitHubRepositoryRef::new("o", "other").expect("repository");
            let outcome = on_github(&repository(), async |host| {
                host.issue(&larch_core::forge::EpicChildRef::GitHub {
                    repository: other.clone(),
                    number: 11,
                })
                .await
            });
            assert!(
                outcome
                    .expect_err("foreign")
                    .contains("not an issue of o/r")
            );
        });
        assert_eq!(requests(&served), Vec::<String>::new());
    }
}
