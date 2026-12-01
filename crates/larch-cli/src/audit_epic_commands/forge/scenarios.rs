//! `/audit-epic` on both forges against the in-memory epic forge.
//!
//! Every shared scenario runs on GitHub and on GitLab through the same engine
//! and asserts the same outcome: a passing audit, a corrective batch,
//! deduplication against an open leaf, a refused security-sensitive gap,
//! refused out-of-scope edges, a protected leaf that keeps its dependencies,
//! and recovery after a partial apply (pending, in-flight, and resolved
//! leaves). Where the forges' models differ, the scenario names the
//! difference: on GitHub every child also blocks its epic, while GitLab's
//! hierarchy and close guard gate the epic. GitLab scenarios also cover a
//! child in another project of the group and the GitLab-only quick-action
//! refusal.

#[cfg(test)]
mod audit_epic_forge_scenarios {
    use super::super::{
        ApplyRun, AuditForgeHost, DependencyTarget, FilingFailure, PROTECTED_TARGET, Unpublishable,
        check_publishable, collect_snapshot, persist_remote,
    };
    use larch_core::{
        AUDIT_LEDGER_VERSION, AUDIT_PROPOSAL_VERSION, AuditDependency, AuditDependencyNode,
        AuditGraphState, AuditIssue, AuditLeafDraft, AuditLeafState, AuditLedger, AuditLedgerEntry,
        AuditProposal, AuditProposalDraft, AuditSnapshot, IMPLEMENTING_PREFIX, ProcessCancellation,
        RequirementStatus, audit_epic_label, audit_leaf_identity, audit_snapshot_sha256,
        audit_source_items, diagnose_audit_proposal,
        epic_forge::{EpicForge, ForgeProject},
        epic_leaf_opening_text,
        forge::{EpicChildRef, EpicRef},
        gitlab::GitLabProjectPath,
    };
    use larch_test_support::{EpicScenarioWorld, FakeEpicForge, NeverCancelled};
    use std::{
        collections::{BTreeMap, BTreeSet},
        future::{Future, ready},
        sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const UPDATED: &str = "2026-11-30T12:00:00Z";

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        larch_adapters::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(future)
    }

    /// One forge's project, epic, and issues, in memory.
    struct FakeHost {
        forge: FakeEpicForge,
        world: EpicScenarioWorld,
        gitlab: bool,
        issues: Mutex<BTreeMap<String, AuditIssue>>,
        labels: Mutex<BTreeMap<String, Vec<String>>>,
        /// Every issue filed with the authenticated user assigned.
        assigned: Mutex<Vec<String>>,
        assignee_unreadable: AtomicBool,
        unproven: AtomicBool,
    }

    impl FakeHost {
        fn new(world: EpicScenarioWorld) -> Self {
            let forge = FakeEpicForge::seeded(&world);
            let gitlab = matches!(world.project, ForgeProject::GitLab(_));
            let host = Self {
                forge,
                world,
                gitlab,
                issues: Mutex::new(BTreeMap::new()),
                labels: Mutex::new(BTreeMap::new()),
                assigned: Mutex::new(Vec::new()),
                assignee_unreadable: AtomicBool::new(false),
                unproven: AtomicBool::new(false),
            };
            let label = host.label();
            host.forge.set_epic_body(
                &host.world.epic,
                "<!-- larch:epic-proposal:start -->\n{}\n<!-- larch:epic-proposal:end -->\n",
            );
            for (index, leaf) in [
                host.world.open_leaf.clone(),
                host.world.other_open_leaf.clone(),
                host.world.closed_leaf.clone(),
            ]
            .iter()
            .enumerate()
            {
                host.put(
                    leaf,
                    &format!("[LEAF OF {label}] Part {}", index + 1),
                    &format!(
                        "{}\n\nDo part {}.",
                        epic_leaf_opening_text(&label),
                        index + 1
                    ),
                    *leaf != host.world.closed_leaf,
                );
            }
            host
        }

        fn github() -> Self {
            Self::new(EpicScenarioWorld::github())
        }

        fn gitlab() -> Self {
            Self::new(EpicScenarioWorld::gitlab())
        }

        fn label(&self) -> String {
            match &self.world.epic {
                EpicRef::GitHub { number, .. } => number.to_string(),
                EpicRef::GitLab { .. } => self.world.epic.to_string(),
            }
        }

        /// The audit number of an item: its GitHub number or a GitLab global id.
        fn number(item: &EpicChildRef) -> u64 {
            match item {
                EpicChildRef::GitHub { number, .. } => *number,
                EpicChildRef::GitLab { project, iid } => {
                    let offset = if project.as_str() == "g/p" {
                        5000
                    } else {
                        6000
                    };
                    offset + iid
                }
            }
        }

        fn put(&self, item: &EpicChildRef, title: &str, body: &str, open: bool) {
            let number = Self::number(item);
            let issue = AuditIssue {
                number,
                id: number + 100,
                title: title.to_owned(),
                body: body.to_owned(),
                state: if open { "open" } else { "closed" }.to_owned(),
                updated_at: UPDATED.to_owned(),
                url: format!("https://forge.example.com/{item}"),
                reference: if self.gitlab {
                    item.to_string()
                } else {
                    String::new()
                },
            };
            self.issues
                .lock()
                .expect("lock")
                .insert(item.to_string(), issue);
        }

        /// The next free child reference in the `origin` project.
        fn next_item(&self) -> EpicChildRef {
            let taken = self.issues.lock().expect("lock").len() as u64;
            let number = 20 + taken;
            match &self.world.project {
                ForgeProject::GitHub(repository) => EpicChildRef::GitHub {
                    repository: repository.clone(),
                    number,
                },
                ForgeProject::GitLab(project) => EpicChildRef::GitLab {
                    project: project.clone(),
                    iid: number,
                },
            }
        }

        /// Add an open issue in the `origin` project that belongs to no epic.
        fn add_open_issue(&self, title: &str, body: &str) -> EpicChildRef {
            let item = self.next_item();
            self.forge.add_issue(&item);
            self.put(&item, title, body, true);
            item
        }

        fn label_issue(&self, item: &EpicChildRef, label: &str) {
            self.labels
                .lock()
                .expect("lock")
                .insert(item.to_string(), vec![label.to_owned()]);
        }

        /// The epic's children that also block it: every child on GitHub,
        /// none on GitLab, whose hierarchy gates the epic instead.
        fn epic_gate(&self) -> Vec<String> {
            self.forge.epic_blocked_by(&self.world.epic)
        }

        fn children(&self) -> BTreeSet<String> {
            block_on(self.forge.list_children(&self.world.epic, &NeverCancelled))
                .expect("children")
                .leaves
                .iter()
                .map(|leaf| leaf.reference.to_string())
                .collect()
        }

        fn child_count(&self) -> usize {
            block_on(self.forge.list_children(&self.world.epic, &NeverCancelled))
                .expect("children")
                .leaves
                .len()
        }
    }

    impl AuditForgeHost for FakeHost {
        fn forge(&self) -> &dyn EpicForge {
            &self.forge
        }

        fn project(&self) -> &ForgeProject {
            &self.world.project
        }

        fn cancellation(&self) -> &dyn ProcessCancellation {
            &NeverCancelled
        }

        fn default_branch(&self) -> impl Future<Output = Result<String, String>> + Send {
            ready(Ok("main".to_owned()))
        }

        async fn snapshot(
            &self,
            epic: &EpicRef,
            default_branch: &str,
            audited_sha: &str,
        ) -> Result<AuditSnapshot, String> {
            collect_snapshot(self, epic, default_branch, audited_sha).await
        }

        fn epic_blockers(
            &self,
            epic: &EpicRef,
        ) -> impl Future<Output = Result<Option<BTreeSet<String>>, String>> + Send {
            ready(Ok((!self.gitlab).then(|| {
                self.forge.epic_blocked_by(epic).into_iter().collect()
            })))
        }

        /// A GitLab item a larch run owns carries the `larch::implementing`
        /// lifecycle label; a GitHub one carries the title prefix instead.
        fn dependency_target(
            &self,
            item: &EpicChildRef,
        ) -> impl Future<Output = Result<DependencyTarget, String>> + Send {
            let labels = self
                .labels
                .lock()
                .expect("lock")
                .get(&item.to_string())
                .cloned()
                .unwrap_or_default();
            ready(
                self.issues
                    .lock()
                    .expect("lock")
                    .get(&item.to_string())
                    .cloned()
                    .map(|issue| DependencyTarget {
                        issue,
                        managed: self.gitlab
                            && labels.iter().any(|label| label == "larch::implementing"),
                        labels,
                    })
                    .ok_or_else(|| format!("no issue {item}")),
            )
        }

        async fn epic(&self, epic: &EpicRef) -> Result<AuditIssue, String> {
            let stored = self
                .forge
                .read_epic(epic, &NeverCancelled)
                .await
                .map_err(|error| error.to_string())?;
            Ok(AuditIssue {
                number: 1,
                id: 9001,
                title: stored.title,
                body: stored.body,
                state: "open".to_owned(),
                updated_at: UPDATED.to_owned(),
                url: format!("https://forge.example.com/{epic}"),
                reference: if self.gitlab {
                    epic.to_string()
                } else {
                    String::new()
                },
            })
        }

        fn issue(
            &self,
            item: &EpicChildRef,
        ) -> impl Future<Output = Result<AuditIssue, String>> + Send {
            ready(
                self.issues
                    .lock()
                    .expect("lock")
                    .get(&item.to_string())
                    .cloned()
                    .ok_or_else(|| format!("no issue {item}")),
            )
        }

        fn newest_open_issues(
            &self,
        ) -> impl Future<Output = Result<Vec<AuditIssue>, String>> + Send {
            let project = self.world.project.to_string();
            ready(Ok(self
                .issues
                .lock()
                .expect("lock")
                .iter()
                .filter(|(key, issue)| key.starts_with(&project) && issue.state == "open")
                .map(|(_, issue)| issue.clone())
                .collect()))
        }

        fn file_leaf(
            &self,
            title: &str,
            body: &str,
        ) -> impl Future<Output = Result<AuditIssue, FilingFailure>> + Send {
            if self.assignee_unreadable.load(Ordering::SeqCst) {
                return ready(Err(FilingFailure::NotStarted(
                    "assignee-read-failed".to_owned(),
                )));
            }
            let item = self.add_open_issue(title, body);
            if self.unproven.load(Ordering::SeqCst) {
                return ready(Err(FilingFailure::Unproven("invalid-read-back".to_owned())));
            }
            self.assigned.lock().expect("lock").push(item.to_string());
            ready(Ok(
                self.issues.lock().expect("lock")[&item.to_string()].clone()
            ))
        }
    }

    fn snapshot(host: &FakeHost) -> AuditSnapshot {
        block_on(collect_snapshot(host, &host.world.epic, "main", SHA)).expect("snapshot")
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

    fn leaf(snapshot: &AuditSnapshot, title: &str, extra: &str, gap: usize) -> AuditLeafDraft {
        let label = audit_epic_label(&snapshot.epic);
        AuditLeafDraft {
            title: format!("[LEAF OF {label}] {title}"),
            body: format!(
                "{}\n\n## Program context\n\nAudited at {SHA}.\n\n## Problem\n\n{title} is missing.{extra}\n\n## Scope\n\n1. Add it.\n\n## Acceptance\n\nA test proves it.\n",
                epic_leaf_opening_text(&label)
            ),
            gap_ids: vec![format!("R-{gap:04}")],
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

    fn new_node(leaf: &AuditLeafDraft) -> AuditDependencyNode {
        AuditDependencyNode::New {
            identity: audit_leaf_identity(&leaf.title, &leaf.body),
        }
    }

    /// Persist `draft` against the live forge, returning the proposal and how many
    /// leaves an open issue already files.
    fn persist(
        host: &FakeHost,
        snapshot: &AuditSnapshot,
        ledger: &AuditLedger,
        draft: &AuditProposalDraft,
    ) -> Result<(AuditProposal, usize), String> {
        let mut proposal = diagnose_audit_proposal(snapshot, ledger, draft).expect("draft");
        check_publishable(&proposal).map_err(|refusal| format!("{refusal:?}"))?;
        let reused = block_on(persist_remote(host, snapshot, &mut proposal))?;
        Ok((proposal, reused))
    }

    /// Apply `proposal`, returning the outcome and the last saved proposal.
    fn apply(
        host: &FakeHost,
        snapshot: &AuditSnapshot,
        ledger: &AuditLedger,
        proposal: &mut AuditProposal,
    ) -> (Result<(), String>, Option<AuditProposal>) {
        let saved = Mutex::new(None);
        let save = |proposal: &AuditProposal| {
            *saved.lock().expect("lock") = Some(proposal.clone());
            Ok(())
        };
        let outcome = block_on(
            ApplyRun {
                host,
                snapshot,
                ledger,
                save: &save,
            }
            .apply(proposal),
        );
        (outcome, saved.into_inner().expect("lock"))
    }

    /// Apply `proposal` with a save that fails after `saves` succeed, as an
    /// interrupted run would, returning the outcome and the last saved proposal.
    fn apply_interrupted(
        host: &FakeHost,
        snapshot: &AuditSnapshot,
        ledger: &AuditLedger,
        proposal: &mut AuditProposal,
        saves: usize,
    ) -> (Result<(), String>, Option<AuditProposal>) {
        let record = Mutex::new((0, None));
        let save = |current: &AuditProposal| {
            let mut guard = record.lock().expect("lock");
            if guard.0 == saves {
                return Err("interrupted".to_owned());
            }
            guard.0 += 1;
            guard.1 = Some(current.clone());
            drop(guard);
            Ok(())
        };
        let outcome = block_on(
            ApplyRun {
                host,
                snapshot,
                ledger,
                save: &save,
            }
            .apply(proposal),
        );
        (outcome, record.into_inner().expect("lock").1)
    }

    fn both_forges(scenario: impl Fn(FakeHost)) {
        scenario(FakeHost::github());
        scenario(FakeHost::gitlab());
    }

    #[test]
    fn a_passing_audit_files_nothing_and_proves_the_graph_on_both_forges() {
        both_forges(|host| {
            let snapshot = snapshot(&host);
            assert_eq!(snapshot.historical_leaf_numbers.len(), 3);
            let ledger = ledger(&snapshot, 0);
            let (mut proposal, reused) =
                persist(&host, &snapshot, &ledger, &draft(Vec::new(), Vec::new()))
                    .expect("persist");
            assert_eq!(reused, 0);
            let (outcome, _) = apply(&host, &snapshot, &ledger, &mut proposal);
            assert_eq!(outcome, Ok(()));
            assert!(proposal.complete);
            assert!(host.assigned.lock().expect("lock").is_empty());
            assert_eq!(host.child_count(), 3);
            let gate: BTreeSet<String> = host.epic_gate().into_iter().collect();
            assert_eq!(
                gate,
                if host.gitlab {
                    BTreeSet::new()
                } else {
                    host.children()
                }
            );
            // A completed proposal only re-proves the graph.
            assert_eq!(apply(&host, &snapshot, &ledger, &mut proposal).0, Ok(()));
        });
    }

    #[test]
    fn a_corrective_batch_files_assigned_leaves_and_links_them_on_both_forges() {
        both_forges(|host| {
            let snapshot = snapshot(&host);
            let ledger = ledger(&snapshot, 2);
            let first = leaf(&snapshot, "Add the parser", "", 0);
            let second = leaf(&snapshot, "Wire the parser", "", 1);
            let epic = AuditDependencyNode::Existing {
                number: snapshot.epic.number,
            };
            let dependencies = vec![
                AuditDependency {
                    dependent: new_node(&second),
                    prerequisite: new_node(&first),
                },
                // The child relation owns both edges, so they are skipped
                // even on a managed epic a lifecycle precondition would refuse.
                AuditDependency {
                    dependent: epic.clone(),
                    prerequisite: new_node(&first),
                },
                AuditDependency {
                    dependent: epic,
                    prerequisite: AuditDependencyNode::Existing {
                        number: snapshot.historical_leaf_numbers[0],
                    },
                },
            ];
            let (mut proposal, reused) = persist(
                &host,
                &snapshot,
                &ledger,
                &draft(vec![first, second], dependencies),
            )
            .expect("persist");
            assert_eq!(reused, 0);
            let (outcome, saved) = apply(&host, &snapshot, &ledger, &mut proposal);
            assert_eq!(outcome, Ok(()));
            assert_eq!(saved.as_ref(), Some(&proposal));
            assert!(proposal.complete);
            assert_eq!(proposal.graph_state, AuditGraphState::Verified);
            let filed: Vec<String> = proposal
                .leaves
                .iter()
                .map(|leaf| {
                    assert_eq!(leaf.state, AuditLeafState::Resolved);
                    assert_eq!(leaf.reference.is_empty(), !host.gitlab);
                    leaf.url
                        .trim_start_matches("https://forge.example.com/")
                        .to_owned()
                })
                .collect();
            assert_eq!(*host.assigned.lock().expect("lock"), filed);
            let children = block_on(host.forge.list_children(&host.world.epic, &NeverCancelled))
                .expect("children");
            assert_eq!(children.leaves.len(), 5);
            let blockers = |reference: &str| {
                children
                    .leaves
                    .iter()
                    .find(|leaf| leaf.reference.to_string() == reference)
                    .expect("leaf")
                    .blockers
                    .iter()
                    .map(|blocker| blocker.reference.to_string())
                    .collect::<Vec<_>>()
            };
            assert_eq!(blockers(&filed[0]), Vec::<String>::new());
            assert_eq!(blockers(&filed[1]), [filed[0].clone()]);
            let gate: BTreeSet<String> = host.epic_gate().into_iter().collect();
            assert_eq!(
                gate,
                if host.gitlab {
                    BTreeSet::new()
                } else {
                    host.children()
                }
            );
            // A second run finds the transaction complete and files nothing.
            assert_eq!(apply(&host, &snapshot, &ledger, &mut proposal).0, Ok(()));
            assert_eq!(host.assigned.lock().expect("lock").len(), 2);
        });
    }

    #[test]
    fn an_exact_open_leaf_is_reused_instead_of_filed_on_both_forges() {
        both_forges(|host| {
            let snapshot = snapshot(&host);
            let ledger = ledger(&snapshot, 1);
            let only = leaf(&snapshot, "Add the parser", "", 0);
            let existing = host.add_open_issue(&only.title, &only.body);
            let (mut proposal, reused) =
                persist(&host, &snapshot, &ledger, &draft(vec![only], Vec::new()))
                    .expect("persist");
            assert_eq!(reused, 1);
            assert_eq!(apply(&host, &snapshot, &ledger, &mut proposal).0, Ok(()));
            assert!(host.assigned.lock().expect("lock").is_empty());
            assert_eq!(proposal.leaves[0].number, FakeHost::number(&existing));
            assert_eq!(host.child_count(), 4);
            // Two exact open copies make reuse ambiguous.
            let snapshot = self::snapshot(&host);
            let ledger = self::ledger(&snapshot, 1);
            let again = leaf(&snapshot, "Add the lexer", "", 0);
            host.add_open_issue(&again.title, &again.body);
            host.add_open_issue(&again.title, &again.body);
            assert_eq!(
                persist(&host, &snapshot, &ledger, &draft(vec![again], Vec::new())),
                Err("exact audit-leaf reuse is ambiguous".to_owned())
            );
        });
    }

    #[test]
    fn a_security_sensitive_gap_is_refused_before_anything_is_filed_on_both_forges() {
        both_forges(|host| {
            let snapshot = snapshot(&host);
            let ledger = ledger(&snapshot, 1);
            // Built at run time so no token literal sits in the source.
            let secret = format!(" The leaked token is glpat-{}.", "x".repeat(24));
            let sensitive = leaf(&snapshot, "Rotate the token", &secret, 0);
            let mut proposal =
                diagnose_audit_proposal(&snapshot, &ledger, &draft(vec![sensitive], Vec::new()))
                    .expect("draft");
            assert_eq!(
                check_publishable(&proposal),
                Err(Unpublishable::SecuritySensitive(1))
            );
            // Apply refuses the same batch even when it reaches it directly.
            let (outcome, _) = apply(&host, &snapshot, &ledger, &mut proposal);
            assert_eq!(
                outcome,
                Err("security-sensitive leaf 1 must stay private".to_owned())
            );
            assert!(host.assigned.lock().expect("lock").is_empty());
            assert_eq!(host.child_count(), 3);
            // Security words alone are ordinary audit text.
            let words = leaf(&snapshot, "Harden the auth check", " Avoid an RCE.", 0);
            assert!(persist(&host, &snapshot, &ledger, &draft(vec![words], Vec::new())).is_ok());
        });
    }

    #[test]
    fn a_gitlab_snapshot_reads_children_in_other_projects_of_the_group() {
        let host = FakeHost::gitlab();
        let other = EpicChildRef::GitLab {
            project: GitLabProjectPath::parse("g/q").expect("project"),
            iid: 2,
        };
        host.forge.add_issue(&other);
        host.put(&other, "Elsewhere", "Body.", true);
        block_on(
            host.forge
                .add_child(&host.world.epic, &other, &NeverCancelled),
        )
        .expect("child");
        let snapshot = snapshot(&host);
        let source = snapshot
            .sources
            .iter()
            .find(|source| source.issue.reference == "g/q#2")
            .expect("source");
        assert_eq!(source.roles, ["native"]);
        assert_eq!(snapshot.epic.reference, "g&1");
        assert_eq!(snapshot.repository, "g/p");
        // Both projects' iid 2 stay distinct audit sources.
        assert!(snapshot.historical_leaf_numbers.contains(&5002));
        assert!(snapshot.historical_leaf_numbers.contains(&6002));
        let ledger = ledger(&snapshot, 0);
        let (mut proposal, _) =
            persist(&host, &snapshot, &ledger, &draft(Vec::new(), Vec::new())).expect("persist");
        assert_eq!(apply(&host, &snapshot, &ledger, &mut proposal).0, Ok(()));
    }

    #[test]
    fn a_gitlab_batch_refuses_quick_actions_and_epic_edges() {
        let host = FakeHost::gitlab();
        let snapshot = snapshot(&host);
        let ledger = ledger(&snapshot, 1);
        let quick = leaf(&snapshot, "Close it", "\n/close", 0);
        let error = persist(&host, &snapshot, &ledger, &draft(vec![quick], Vec::new()))
            .expect_err("quick action");
        assert!(error.contains("leaf-quick-action"), "{error}");
        let only = leaf(&snapshot, "Add the parser", "", 0);
        let blocked_epic = AuditDependency {
            dependent: new_node(&only),
            prerequisite: AuditDependencyNode::Existing {
                number: snapshot.epic.number,
            },
        };
        let error = persist(
            &host,
            &snapshot,
            &ledger,
            &draft(vec![only], vec![blocked_epic]),
        )
        .expect_err("epic edge");
        assert!(error.contains("epic-dependency"), "{error}");
    }

    #[test]
    fn a_nested_epic_or_an_unmanaged_epic_is_refused() {
        let host = FakeHost::gitlab();
        host.forge
            .set_epic_body(&host.world.nesting_epic, "<!-- larch:epic-proposal -->");
        assert_eq!(
            block_on(collect_snapshot(
                &host,
                &host.world.nesting_epic,
                "main",
                SHA
            )),
            Err("nested epics are not supported".to_owned())
        );
        host.forge.set_epic_body(&host.world.epic, "No record.");
        assert_eq!(
            block_on(collect_snapshot(&host, &host.world.epic, "main", SHA)),
            Err("epic target is not a managed epic".to_owned())
        );
        // A leaf list without the proposal record marks only a GitHub epic
        // that predates the record; GitLab epics never do.
        let legacy = "## Leaf issues\n\n- #3\n";
        host.forge.set_epic_body(&host.world.epic, legacy);
        assert_eq!(
            block_on(collect_snapshot(&host, &host.world.epic, "main", SHA)),
            Err("epic target is not a managed epic".to_owned())
        );
        let github = FakeHost::github();
        github.forge.set_epic_body(&github.world.epic, legacy);
        assert!(block_on(collect_snapshot(&github, &github.world.epic, "main", SHA)).is_ok());
        assert_eq!(
            block_on(collect_snapshot(&host, &host.world.epic, "develop", SHA)),
            Err("repository default branch changed during snapshot".to_owned())
        );
    }

    #[test]
    fn a_changed_snapshot_stops_the_batch_before_mutation_on_both_forges() {
        both_forges(|host| {
            let snapshot = snapshot(&host);
            let ledger = ledger(&snapshot, 1);
            let only = leaf(&snapshot, "Add the parser", "", 0);
            let (mut proposal, _) =
                persist(&host, &snapshot, &ledger, &draft(vec![only], Vec::new()))
                    .expect("persist");
            host.put(&host.world.open_leaf, "Retitled", "Body.", true);
            assert_eq!(
                apply(&host, &snapshot, &ledger, &mut proposal).0,
                Err("audit snapshot changed before public mutation".to_owned())
            );
            assert!(host.assigned.lock().expect("lock").is_empty());
        });
    }

    #[test]
    fn an_unstarted_filing_resets_to_pending_and_an_unproven_one_recovers_on_both_forges() {
        both_forges(|host| {
            let snapshot = snapshot(&host);
            let ledger = ledger(&snapshot, 1);
            let only = leaf(&snapshot, "Add the parser", "", 0);
            let (mut proposal, _) =
                persist(&host, &snapshot, &ledger, &draft(vec![only], Vec::new()))
                    .expect("persist");
            host.assignee_unreadable.store(true, Ordering::SeqCst);
            let (outcome, saved) = apply(&host, &snapshot, &ledger, &mut proposal);
            assert!(
                outcome
                    .expect_err("not started")
                    .contains("reset to pending")
            );
            assert_eq!(
                saved.expect("saved").leaves[0].state,
                AuditLeafState::Pending
            );
            host.assignee_unreadable.store(false, Ordering::SeqCst);
            host.unproven.store(true, Ordering::SeqCst);
            let (outcome, saved) = apply(&host, &snapshot, &ledger, &mut proposal);
            assert!(outcome.expect_err("unproven").contains("remains in-flight"));
            assert_eq!(
                saved.expect("saved").leaves[0].state,
                AuditLeafState::InFlight
            );
            // The resumed run binds the one exact issue the unproven create left.
            host.unproven.store(false, Ordering::SeqCst);
            assert_eq!(apply(&host, &snapshot, &ledger, &mut proposal).0, Ok(()));
            assert!(proposal.complete);
            assert_eq!(host.child_count(), 4);
            assert!(host.assigned.lock().expect("lock").is_empty());
        });
    }

    #[test]
    fn a_run_interrupted_after_filing_resumes_without_filing_again_on_both_forges() {
        both_forges(|host| {
            let snapshot = snapshot(&host);
            let ledger = ledger(&snapshot, 1);
            let only = leaf(&snapshot, "Add the parser", "", 0);
            let (mut proposal, _) =
                persist(&host, &snapshot, &ledger, &draft(vec![only], Vec::new()))
                    .expect("persist");
            // Saves: in flight, resolved; the third, entering the graph, fails.
            let (outcome, saved) = apply_interrupted(&host, &snapshot, &ledger, &mut proposal, 2);
            assert_eq!(outcome, Err("interrupted".to_owned()));
            let mut resumed = saved.expect("saved");
            assert_eq!(resumed.leaves[0].state, AuditLeafState::Resolved);
            assert_eq!(resumed.graph_state, AuditGraphState::Pending);
            assert_eq!(host.assigned.lock().expect("lock").len(), 1);
            assert_eq!(apply(&host, &snapshot, &ledger, &mut resumed).0, Ok(()));
            assert!(resumed.complete);
            assert_eq!(host.assigned.lock().expect("lock").len(), 1);
            assert_eq!(host.child_count(), 4);
            // A run interrupted while wiring the graph resumes the same way.
            let snapshot = self::snapshot(&host);
            let ledger = self::ledger(&snapshot, 1);
            let again = leaf(&snapshot, "Add the lexer", "", 0);
            let (mut proposal, _) =
                persist(&host, &snapshot, &ledger, &draft(vec![again], Vec::new()))
                    .expect("persist");
            let (outcome, saved) = apply_interrupted(&host, &snapshot, &ledger, &mut proposal, 4);
            assert_eq!(outcome, Err("interrupted".to_owned()));
            let mut resumed = saved.expect("saved");
            assert_eq!(resumed.graph_state, AuditGraphState::InFlight);
            assert_eq!(apply(&host, &snapshot, &ledger, &mut resumed).0, Ok(()));
            assert!(resumed.complete);
            assert_eq!(host.assigned.lock().expect("lock").len(), 2);
            assert_eq!(host.child_count(), 5);
        });
    }

    #[test]
    fn a_protected_leaf_keeps_its_dependencies_on_both_forges() {
        for protect in ["lifecycle", "marker", "label"] {
            both_forges(|host| {
                let label = host.label();
                let target = host.world.open_leaf.clone();
                let opening = epic_leaf_opening_text(&label);
                match protect {
                    // Each forge records a run that owns a leaf its own way.
                    "lifecycle" if host.gitlab => {
                        host.label_issue(&target, "larch::implementing");
                    }
                    "lifecycle" => host.put(
                        &target,
                        &format!("{IMPLEMENTING_PREFIX}[LEAF OF {label}] Part 1"),
                        &format!("{opening}\n\nDo part 1."),
                        true,
                    ),
                    "marker" => host.put(
                        &target,
                        &format!("[LEAF OF {label}] Part 1"),
                        &format!("{opening}\n\n<!-- larch:plan -->\nDo part 1."),
                        true,
                    ),
                    _ => host.label_issue(&target, "needs-clarification"),
                }
                let snapshot = snapshot(&host);
                let ledger = ledger(&snapshot, 1);
                let only = leaf(&snapshot, "Add the parser", "", 0);
                let edge = AuditDependency {
                    dependent: AuditDependencyNode::Existing {
                        number: FakeHost::number(&target),
                    },
                    prerequisite: new_node(&only),
                };
                let (mut proposal, _) =
                    persist(&host, &snapshot, &ledger, &draft(vec![only], vec![edge]))
                        .expect("persist");
                let (outcome, _) = apply(&host, &snapshot, &ledger, &mut proposal);
                assert_eq!(outcome, Err(PROTECTED_TARGET.to_owned()), "{protect}");
                // The refusal comes before the batch's first public mutation.
                assert!(!proposal.complete);
                assert!(host.assigned.lock().expect("lock").is_empty(), "{protect}");
                assert_eq!(host.child_count(), 3, "{protect}");
                let children =
                    block_on(host.forge.list_children(&host.world.epic, &NeverCancelled))
                        .expect("children");
                let protected = children
                    .leaves
                    .iter()
                    .find(|leaf| leaf.reference == target)
                    .expect("leaf");
                assert!(protected.blockers.is_empty(), "{protect}");
            });
        }
    }

    #[test]
    fn security_words_on_a_leaf_never_stop_its_rewiring_on_both_forges() {
        both_forges(|host| {
            let label = host.label();
            let target = host.world.open_leaf.clone();
            host.put(
                &target,
                &format!("[LEAF OF {label}] Preserve secret-scrub guarantees"),
                &format!(
                    "{}\n\nDocument credential redaction.",
                    epic_leaf_opening_text(&label)
                ),
                true,
            );
            let snapshot = snapshot(&host);
            let ledger = ledger(&snapshot, 1);
            let only = leaf(&snapshot, "Add the parser", "", 0);
            let edge = AuditDependency {
                dependent: AuditDependencyNode::Existing {
                    number: FakeHost::number(&target),
                },
                prerequisite: new_node(&only),
            };
            let (mut proposal, _) =
                persist(&host, &snapshot, &ledger, &draft(vec![only], vec![edge]))
                    .expect("persist");
            assert_eq!(apply(&host, &snapshot, &ledger, &mut proposal).0, Ok(()));
            assert!(proposal.complete);
        });
    }

    #[test]
    fn edges_outside_the_leaf_graph_are_refused_on_both_forges() {
        both_forges(|host| {
            let snapshot = snapshot(&host);
            let ledger = ledger(&snapshot, 1);
            let only = leaf(&snapshot, "Add the parser", "", 0);
            let epic = AuditDependencyNode::Existing {
                number: snapshot.epic.number,
            };
            let historical = AuditDependencyNode::Existing {
                number: snapshot.historical_leaf_numbers[0],
            };
            // A leaf never blocks on the epic.
            let blocked_epic = draft(
                vec![only.clone()],
                vec![AuditDependency {
                    dependent: new_node(&only),
                    prerequisite: epic.clone(),
                }],
            );
            // The child relation owns `epic <- leaf`, so the audit never removes it.
            let mut removal = draft(vec![only], Vec::new());
            removal.remove_dependencies = vec![AuditDependency {
                dependent: epic,
                prerequisite: historical,
            }];
            for refused in [blocked_epic, removal] {
                let error = persist(&host, &snapshot, &ledger, &refused).expect_err("epic edge");
                assert!(error.contains("epic-dependency"), "{error}");
            }
            assert!(host.assigned.lock().expect("lock").is_empty());
        });
    }

    #[test]
    fn an_edge_to_an_issue_outside_the_leaf_graph_is_refused() {
        both_forges(|host| {
            let snapshot = snapshot(&host);
            let ledger = ledger(&snapshot, 1);
            let only = leaf(&snapshot, "Add the parser", "", 0);
            let mut proposal =
                diagnose_audit_proposal(&snapshot, &ledger, &draft(vec![only.clone()], Vec::new()))
                    .expect("draft");
            // An issue the snapshot holds that is not a leaf, such as a GitHub
            // control epic, never takes part in the leaf graph.
            proposal.historical_leaf_numbers.remove(0);
            proposal.dependencies = vec![AuditDependency {
                dependent: new_node(&only),
                prerequisite: AuditDependencyNode::Existing {
                    number: snapshot.historical_leaf_numbers[0],
                },
            }];
            assert_eq!(
                check_publishable(&proposal),
                Err(Unpublishable::Refused(
                    "proposal-violation constraint=non-leaf-dependency dependency=1".to_owned()
                ))
            );
        });
    }

    #[test]
    fn a_github_epic_gate_drift_is_refused_and_gitlab_has_no_gate_to_drift() {
        both_forges(|host| {
            let snapshot = snapshot(&host);
            let ledger = ledger(&snapshot, 0);
            let (mut proposal, _) =
                persist(&host, &snapshot, &ledger, &draft(Vec::new(), Vec::new()))
                    .expect("persist");
            assert_eq!(apply(&host, &snapshot, &ledger, &mut proposal).0, Ok(()));
            host.forge
                .drop_epic_blocker(&host.world.epic, &host.world.open_leaf);
            let expected = if host.gitlab {
                Ok(())
            } else {
                Err("every direct audit leaf must block its epic".to_owned())
            };
            assert_eq!(apply(&host, &snapshot, &ledger, &mut proposal).0, expected);
        });
    }
}
