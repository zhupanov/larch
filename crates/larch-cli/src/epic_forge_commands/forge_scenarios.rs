//! `/epic` on both forges against the in-memory epic forge.
//!
//! GitLab scenarios run the whole GitLab path: conversion of a source issue
//! into a new group epic (in the project's group or a named one), filing,
//! resume after a partial filing, a personal-namespace refusal, and
//! missing-capability refusals. GitHub scenarios run the forge-neutral wiring
//! that follows the in-place conversion `epic mutate` already covers: wiring
//! after conversion, resume after a partial filing, the missing-capability
//! refusal, and a user-owned repository, which GitHub never refuses.

#[cfg(test)]
mod epic_forge_scenarios {
    use super::super::{
        Created, GitLabEpicHost, GitLabSource, ProjectIssue, RecordRefs, Refusal, create_epic,
        finish_epic, pending_batch, prepare_source, resume_epic, sync_record, wire_epic,
    };
    use larch_core::{
        EpicSnapshot, LeafState, ProcessCancellation, ProposalRecord, ResolvedLeaf,
        epic_forge::{EpicCapabilities, EpicForge, ForgeProject},
        epic_proposal_block,
        forge::{EpicChildRef, EpicRef},
        gitlab::{GitLabNamespacePath, GitLabProjectPath},
        mark_leaf_in_flight, parse_gitlab_proposal, prepare_proposal_from_batch,
        record_leaf_resolved,
    };
    use larch_test_support::{EpicScenarioWorld, FakeEpicForge, NeverCancelled};
    use std::{
        collections::BTreeMap,
        future::{Future, ready},
        sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    const BATCH: &str = "### First\n\nDo the first part.\n/close\n\n### Second\n\nThen the second.\n\n### Third\n\nLast.\n";
    const DEPS: &str = "1\t2\n";
    const SOURCE_BODY: &str = "Why we split this.\n/assign @someone\n";

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        larch_adapters::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(future)
    }

    fn project() -> GitLabProjectPath {
        GitLabProjectPath::parse("g/p").expect("project")
    }

    /// One GitLab project and its group, in memory.
    struct FakeHost {
        forge: FakeEpicForge,
        project: GitLabProjectPath,
        issues: Mutex<BTreeMap<u64, ProjectIssue>>,
        trusted: AtomicBool,
        /// Issues whose lifecycle marks them as owned by a larch run.
        managed: Mutex<Vec<u64>>,
        notes: Mutex<Vec<(u64, String)>>,
    }

    impl FakeHost {
        fn new(forge: FakeEpicForge) -> Self {
            let host = Self {
                forge,
                project: project(),
                issues: Mutex::new(BTreeMap::new()),
                trusted: AtomicBool::new(true),
                managed: Mutex::new(Vec::new()),
                notes: Mutex::new(Vec::new()),
            };
            host.file("Split the work", SOURCE_BODY);
            host
        }

        fn gitlab() -> Self {
            Self::new(FakeEpicForge::new(EpicScenarioWorld::gitlab().forge))
        }

        /// File one issue in the project, as `/issue` does, and return its iid.
        fn file(&self, title: &str, body: &str) -> u64 {
            let mut issues = self.issues.lock().expect("lock");
            let iid = issues.keys().max().copied().unwrap_or_default() + 1;
            issues.insert(
                iid,
                ProjectIssue {
                    iid,
                    id: 5000 + iid,
                    title: title.to_owned(),
                    body: body.to_owned(),
                    open: true,
                    url: format!("https://gitlab.example.com/g/p/-/issues/{iid}"),
                },
            );
            drop(issues);
            self.forge.add_issue(&EpicChildRef::GitLab {
                project: self.project.clone(),
                iid,
            });
            iid
        }

        fn epic_body(&self, epic: &EpicRef) -> String {
            self.forge.epic_body(epic).expect("epic")
        }
    }

    impl GitLabEpicHost for FakeHost {
        fn forge(&self) -> &dyn EpicForge {
            &self.forge
        }

        fn project(&self) -> &GitLabProjectPath {
            &self.project
        }

        fn cancellation(&self) -> &dyn ProcessCancellation {
            &NeverCancelled
        }

        fn issue(&self, iid: u64) -> impl Future<Output = Result<ProjectIssue, String>> + Send {
            ready(
                self.issues
                    .lock()
                    .expect("lock")
                    .get(&iid)
                    .cloned()
                    .ok_or_else(|| format!("no issue {iid}")),
            )
        }

        fn newest_issues(&self) -> impl Future<Output = Result<Vec<ProjectIssue>, String>> + Send {
            let issues = self.issues.lock().expect("lock");
            ready(Ok(issues.values().rev().cloned().collect()))
        }

        fn replace_description(
            &self,
            epic: &EpicRef,
            before: &str,
            after: &str,
        ) -> impl Future<Output = Result<(), String>> + Send {
            ready(if self.forge.epic_body(epic).as_deref() == Some(before) {
                self.forge.set_epic_body(epic, after);
                Ok(())
            } else {
                Err(String::from("stale-epic-description"))
            })
        }

        fn trusted_description(
            &self,
            epic: &EpicRef,
        ) -> impl Future<Output = Result<Option<String>, String>> + Send {
            ready(Ok(self
                .trusted
                .load(Ordering::SeqCst)
                .then(|| self.forge.epic_body(epic).unwrap_or_default())))
        }

        fn issue_managed(&self, iid: u64) -> impl Future<Output = Result<bool, String>> + Send {
            ready(Ok(self.managed.lock().expect("lock").contains(&iid)))
        }

        fn close_source(
            &self,
            iid: u64,
            note: &str,
        ) -> impl Future<Output = Result<(), String>> + Send {
            let mut issues = self.issues.lock().expect("lock");
            ready(issues.get_mut(&iid).map_or_else(
                || Err(String::from("no source")),
                |issue| {
                    issue.open = false;
                    self.notes
                        .lock()
                        .expect("lock")
                        .push((iid, note.to_owned()));
                    Ok(())
                },
            ))
        }
    }

    fn prepared(host: &FakeHost, group: Option<&str>) -> Result<GitLabSource, Refusal> {
        let group = group.map(|group| GitLabNamespacePath::parse(group).expect("group"));
        block_on(prepare_source(host, 1, group))
    }

    /// Create the epic from `batch` and `deps`, marking the attempt nowhere.
    async fn create(
        host: &FakeHost,
        source: &GitLabSource,
        batch: &str,
        deps: &str,
        persist: impl FnOnce(&ProposalRecord, &str) -> Result<(), &'static str> + Send,
    ) -> Result<Created, Refusal> {
        create_epic(host, source, (batch, deps), || Ok(()), persist).await
    }

    /// Create the epic and return it with the record `persist` received.
    fn created(host: &FakeHost, deps: &str) -> (EpicRef, ProposalRecord, String) {
        let source = prepared(host, None).expect("prepared");
        let persisted = Mutex::new(None);
        let created = block_on(create(host, &source, BATCH, deps, |record, input| {
            persisted
                .lock()
                .expect("lock")
                .replace((record.clone(), input.to_owned()));
            Ok(())
        }))
        .expect("created");
        let (record, input) = persisted.into_inner().expect("lock").expect("persisted");
        assert_eq!(created.leaves, 3);
        (created.epic, record, input)
    }

    /// File one recorded leaf as `/issue` does and bind it in the record.
    fn file_leaf(host: &FakeHost, record: &ProposalRecord, index: usize) -> ProposalRecord {
        let leaf = &record.leaves[index];
        let flying = mark_leaf_in_flight(record, &leaf.identity).expect("in flight");
        let iid = host.file(&leaf.title, &leaf.body);
        record_leaf_resolved(
            &flying,
            &ResolvedLeaf {
                identity: leaf.identity.clone(),
                number: iid.to_string(),
                url: format!("https://gitlab.example.com/g/p/-/issues/{iid}"),
                issue_id: String::new(),
            },
        )
        .expect("resolved")
    }

    fn file_all(host: &FakeHost, record: &ProposalRecord) -> ProposalRecord {
        (0..record.leaves.len()).fold(record.clone(), |record, index| {
            if record.leaves[index].state == LeafState::Resolved {
                record
            } else {
                file_leaf(host, &record, index)
            }
        })
    }

    fn child(host: &FakeHost, number: &str) -> EpicChildRef {
        EpicChildRef::GitLab {
            project: host.project.clone(),
            iid: number.parse().expect("iid"),
        }
    }

    #[test]
    fn a_gitlab_issue_converts_into_a_new_group_epic_with_escaped_bodies() {
        let host = FakeHost::gitlab();
        let (epic, record, input) = created(&host, DEPS);
        let EpicRef::GitLab { group, .. } = &epic else {
            panic!("a GitLab epic");
        };
        assert_eq!(group.as_str(), "g");
        // No title prefix on GitLab; the source's body is the escaped context.
        let stored = block_on(host.forge.read_epic(&epic, &NeverCancelled)).expect("epic");
        assert_eq!(stored.title, "Split the work");
        assert!(
            stored
                .body
                .starts_with("Why we split this.\n\\/assign @someone\n\n")
        );
        let reference = epic.to_string();
        assert_eq!(record.epic, reference);
        assert_eq!(record.repository, "g/p");
        // The context is the description itself, so the record does not repeat it.
        assert_eq!(record.common_context, "");
        assert_eq!(
            record.leaves[0].title,
            format!("[LEAF OF {reference}] First")
        );
        assert_eq!(
            record.leaves[0].body,
            format!(
                "This is a leaf of epic {reference}. Read the epic in full before acting.\n\n\
                 Do the first part.\n\\/close"
            )
        );
        assert!(input.contains("### First\n\n") && input.contains("\\/close"));
        // The record is in the description, and the source points at the epic.
        let block = epic_proposal_block(&host.epic_body(&epic))
            .expect("well formed")
            .expect("record block");
        assert_eq!(parse_gitlab_proposal(&block), Ok(record.clone()));
        assert!(!host.issues.lock().expect("lock")[&1].open);
        assert_eq!(host.notes.lock().expect("lock")[0].0, 1);
        assert!(host.notes.lock().expect("lock")[0].1.contains(&reference));

        let record = file_all(&host, &record);
        block_on(sync_record(&host, &epic, &record)).expect("synced");
        block_on(finish_epic(&host, &record)).expect("finished");
        let children = block_on(host.forge.list_children(&epic, &NeverCancelled)).expect("graph");
        assert_eq!(children.leaves.len(), 3);
        let second = children
            .leaves
            .iter()
            .find(|leaf| leaf.reference == child(&host, &record.leaves[1].number))
            .expect("second leaf");
        assert_eq!(
            second.blockers[0].reference,
            child(&host, &record.leaves[0].number)
        );
        // GitLab never makes a leaf block its epic.
        assert_eq!(host.forge.epic_blocked_by(&epic), [] as [String; 0]);
        let block = epic_proposal_block(&host.epic_body(&epic))
            .expect("well formed")
            .expect("record block");
        assert_eq!(parse_gitlab_proposal(&block), Ok(record));
    }

    #[test]
    fn a_named_group_holds_the_epic_even_for_a_personal_project() {
        let group = GitLabNamespacePath::parse("team").expect("group");
        let host = FakeHost::new(
            FakeEpicForge::new(EpicScenarioWorld::gitlab().forge)
                .with_personal_project(&project())
                .with_epic_group(group.clone()),
        );
        let source = prepared(&host, Some("team")).expect("prepared");
        assert_eq!(source.group, Some(group.clone()));
        assert_eq!(GitLabSource::parse(&source.render()), Ok(source.clone()));
        let created = block_on(create(&host, &source, BATCH, "", |_, _| Ok(()))).expect("created");
        assert!(matches!(created.epic, EpicRef::GitLab { group: ref home, .. } if *home == group));
    }

    #[test]
    fn a_gitlab_epic_resumes_from_its_description_after_a_partial_filing() {
        let host = FakeHost::gitlab();
        let (epic, record, _) = created(&host, DEPS);
        // The first leaf landed; the second was filed but the run died before
        // it was recorded; the third was never filed.
        let record = file_leaf(&host, &record, 0);
        let flying = mark_leaf_in_flight(&record, &record.leaves[1].identity).expect("flight");
        block_on(sync_record(&host, &epic, &flying)).expect("synced");
        let second = host.file(&flying.leaves[1].title, &flying.leaves[1].body);

        let resumed = block_on(resume_epic(&host, &epic)).expect("resumed");
        assert_eq!(resumed.leaves[0].state, LeafState::Resolved);
        assert_eq!(resumed.leaves[1].state, LeafState::Resolved);
        assert_eq!(resumed.leaves[1].number, second.to_string());
        assert_eq!(resumed.leaves[2].state, LeafState::Pending);
        let batch = pending_batch(&resumed);
        assert!(batch.starts_with("### Third\n\nThis is a leaf of epic "));
        assert!(!batch.contains("First") && !batch.contains("Second"));

        let done = file_all(&host, &resumed);
        assert_eq!(pending_batch(&done), "");
        block_on(finish_epic(&host, &done)).expect("finished");
        assert_eq!(
            block_on(host.forge.list_children(&epic, &NeverCancelled))
                .expect("graph")
                .leaves
                .len(),
            3
        );
    }

    #[test]
    fn a_resume_refuses_an_untrusted_ambiguous_or_foreign_record() {
        let host = FakeHost::gitlab();
        let (epic, record, _) = created(&host, "");
        let flying = mark_leaf_in_flight(&record, &record.leaves[0].identity).expect("flight");
        block_on(sync_record(&host, &epic, &flying)).expect("synced");
        host.trusted.store(false, Ordering::SeqCst);
        assert_eq!(
            block_on(resume_epic(&host, &epic))
                .map(drop)
                .map_err(|refusal| refusal.reason),
            Err("untrusted-proposal-record")
        );
        host.trusted.store(true, Ordering::SeqCst);
        // Two issues carry the in-flight leaf's exact title and body.
        for _ in 0..2 {
            host.file(&flying.leaves[0].title, &flying.leaves[0].body);
        }
        assert_eq!(
            block_on(resume_epic(&host, &epic))
                .map(drop)
                .map_err(|refusal| refusal.reason),
            Err("ambiguous-in-flight-recovery")
        );
        // A record copied from another epic does not resume this one.
        let other = EpicRef::GitLab {
            group: GitLabNamespacePath::parse("g").expect("group"),
            iid: 999,
        };
        let mut foreign = record;
        foreign.epic = other.to_string();
        let body = host.epic_body(&epic);
        let copied =
            larch_core::with_epic_proposal_block(&body, &larch_core::render_proposal(&foreign))
                .expect("copied");
        host.forge.set_epic_body(&epic, &copied);
        assert_eq!(
            block_on(resume_epic(&host, &epic))
                .map(drop)
                .map_err(|refusal| refusal.reason),
            Err("incompatible-epic")
        );
        host.forge.set_epic_body(&epic, "No record here.");
        assert_eq!(
            block_on(resume_epic(&host, &epic))
                .map(drop)
                .map_err(|refusal| refusal.reason),
            Err("incompatible-epic")
        );
    }

    #[test]
    fn a_personal_namespace_and_missing_capabilities_refuse_before_any_epic() {
        let personal = FakeHost::new(
            FakeEpicForge::new(EpicScenarioWorld::gitlab().forge).with_personal_project(&project()),
        );
        assert_eq!(
            prepared(&personal, None)
                .map(drop)
                .map_err(|refusal| refusal.reason),
            Err("personal-namespace")
        );
        let no_epics = FakeHost::new(
            FakeEpicForge::new(EpicScenarioWorld::gitlab().forge).with_capabilities(
                EpicCapabilities {
                    epics: false,
                    blocking_links: false,
                },
            ),
        );
        assert_eq!(
            prepared(&no_epics, None)
                .map(drop)
                .map_err(|refusal| refusal.reason),
            Err("epics-unavailable")
        );
        let no_links = FakeHost::new(
            FakeEpicForge::new(EpicScenarioWorld::gitlab().forge).with_capabilities(
                EpicCapabilities {
                    epics: true,
                    blocking_links: false,
                },
            ),
        );
        let source = prepared(&no_links, None).expect("prepared");
        assert!(!source.blocking_links);
        let refused = block_on(create(&no_links, &source, BATCH, DEPS, |_, _| {
            panic!("nothing is persisted before the refusal")
        }));
        assert_eq!(
            refused.map(drop).map_err(|refusal| refusal.reason),
            Err("blocking-links-unavailable")
        );
        // Nothing was created: the next epic the forge makes is its first.
        let created = block_on(create(&no_links, &source, BATCH, "", |_, _| Ok(())))
            .expect("a batch without edges files");
        assert!(matches!(created.epic, EpicRef::GitLab { iid: 101, .. }));
    }

    #[test]
    fn a_source_that_cannot_become_an_epic_is_refused() {
        for (body, open, reason) in [
            ("", false, "closed-input"),
            (
                "<!-- larch:epic-proposal v1 -->",
                true,
                "incompatible-input",
            ),
            (
                "<!-- larch:plan:start -->\n<!-- larch:plan:end -->",
                true,
                "incompatible-input",
            ),
            (
                "<!-- implement-epic:state:begin -->\n<!-- implement-epic:state:end -->",
                true,
                "incompatible-input",
            ),
        ] {
            let host = FakeHost::gitlab();
            if let Some(source) = host.issues.lock().expect("lock").get_mut(&1) {
                body.clone_into(&mut source.body);
                source.open = open;
            }
            assert_eq!(
                prepared(&host, None)
                    .map(drop)
                    .map_err(|refusal| refusal.reason),
                Err(reason)
            );
        }
        let host = FakeHost::gitlab();
        assert_eq!(
            block_on(prepare_source(&host, 9, None))
                .map(drop)
                .map_err(|r| r.reason),
            Err("read-failed")
        );
        let source = prepared(&host, None).expect("prepared");
        assert_eq!(
            block_on(create(&host, &source, "### Only\n\nOne.\n", "", |_, _| Ok(
                ()
            )))
            .map(drop)
            .map_err(|refusal| refusal.reason),
            Err("invalid-prepared-partition")
        );
    }

    #[test]
    fn local_paths_are_redacted_from_the_context_and_refused_in_a_leaf() {
        let host = FakeHost::gitlab();
        if let Some(source) = host.issues.lock().expect("lock").get_mut(&1) {
            "Seen in /Users/alice/repo/src/main.rs today.".clone_into(&mut source.body);
        }
        let (epic, _, _) = created(&host, "");
        assert!(
            host.epic_body(&epic)
                .starts_with("Seen in <OPERATOR_REPO_PATH>/src/main.rs today.\n")
        );

        let host = FakeHost::gitlab();
        let source = prepared(&host, None).expect("prepared");
        let batch = "### One\n\nEdit /Users/alice/repo/a.rs.\n\n### Two\n\nTwo.\n";
        assert_eq!(
            block_on(create(&host, &source, batch, "", |_, _| Ok(())))
                .map(drop)
                .map_err(|refusal| refusal.reason),
            Err("record-not-publishable")
        );
    }

    #[test]
    fn a_sync_keeps_implement_epic_blocks_and_refuses_to_rewrite_them() {
        let host = FakeHost::gitlab();
        let (epic, record, _) = created(&host, "");
        let plan =
            "<!-- implement-epic:plan:begin -->\n| Step |\n<!-- implement-epic:plan:end -->\n";
        let body = format!("{}\n{plan}", host.epic_body(&epic));
        host.forge.set_epic_body(&epic, &body);
        let record = file_leaf(&host, &record, 0);
        block_on(sync_record(&host, &epic, &record)).expect("synced");
        assert!(host.epic_body(&epic).ends_with(plan.trim_end()));
        let nested = format!(
            "<!-- implement-epic:plan:begin -->\n{}<!-- implement-epic:plan:end -->\n",
            larch_core::with_epic_proposal_block("", "{}").expect("block")
        );
        host.forge.set_epic_body(&epic, &nested);
        assert_eq!(
            block_on(sync_record(&host, &epic, &record)).map_err(|refusal| refusal.reason),
            Err("foreign-block-changed")
        );
    }

    #[test]
    fn a_record_naming_an_unrelated_issue_links_nothing() {
        let host = FakeHost::gitlab();
        let (epic, record, _) = created(&host, DEPS);
        let mut forged = file_all(&host, &record);
        let stranger = host.file("Stranger", "Not a leaf.");
        stranger
            .to_string()
            .clone_into(&mut forged.leaves[1].number);
        assert_eq!(
            block_on(finish_epic(&host, &forged)).map_err(|refusal| refusal.reason),
            Err("incomplete-graph-state")
        );
        let children = block_on(host.forge.list_children(&epic, &NeverCancelled)).expect("graph");
        // Nothing was linked: no leaf became a child, so no edge was added.
        assert_eq!(children.leaves.len(), 0);
    }

    #[test]
    fn a_gitlab_graph_with_a_stranger_or_a_missing_leaf_is_refused() {
        let host = FakeHost::gitlab();
        let (epic, record, _) = created(&host, "");
        let record = file_all(&host, &record);
        block_on(finish_epic(&host, &record)).expect("finished");
        // A leaf whose text drifted no longer proves the graph.
        let first: u64 = record.leaves[0].number.parse().expect("iid");
        host.issues
            .lock()
            .expect("lock")
            .get_mut(&first)
            .expect("leaf")
            .body
            .push_str(" edited");
        assert_eq!(
            block_on(finish_epic(&host, &record)).map_err(|refusal| refusal.reason),
            Err("incomplete-graph-state")
        );
        // A child larch never recorded is refused.
        let stranger = host.file("Stranger", "Not a leaf.");
        block_on(host.forge.add_child(
            &epic,
            &child(&host, &stranger.to_string()),
            &NeverCancelled,
        ))
        .expect("attached");
        let refs = RecordRefs::read(&record).expect("refs");
        assert_eq!(
            block_on(wire_epic(&host.forge, &refs, &record, &NeverCancelled))
                .map_err(|refusal| refusal.reason),
            Err("unexpected-epic-child")
        );
    }

    /// A GitHub epic after `epic mutate` converted its source in place, with
    /// its leaves filed.
    fn github_epic(forge: &FakeEpicForge, deps: &str) -> (RecordRefs, ProposalRecord) {
        let world = EpicScenarioWorld::github();
        let epic = block_on(forge.create_epic(&world.project, "Split", "", &NeverCancelled))
            .expect("epic")
            .reference;
        let EpicRef::GitHub { repository, number } = &epic else {
            panic!("a GitHub epic");
        };
        let snapshot = EpicSnapshot {
            repository: format!("{}/{}", repository.owner(), repository.name()),
            number: number.to_string(),
            title: String::from("[EPIC] Split"),
            body: String::from("Context."),
            state: String::from("OPEN"),
            updated_at: String::from("2026-12-01T00:00:00Z"),
            adopted_epic: false,
        };
        let (mut record, _) = prepare_proposal_from_batch(&snapshot, BATCH, deps).expect("record");
        for index in 0..record.leaves.len() {
            let number = 200 + index as u64;
            forge.add_issue(&EpicChildRef::GitHub {
                repository: repository.clone(),
                number,
            });
            let leaf = record.leaves[index].identity.clone();
            record = record_leaf_resolved(
                &mark_leaf_in_flight(&record, &leaf).expect("flight"),
                &ResolvedLeaf {
                    identity: leaf,
                    number: number.to_string(),
                    url: format!("https://github.com/o/r/issues/{number}"),
                    issue_id: String::new(),
                },
            )
            .expect("resolved");
        }
        (RecordRefs::read(&record).expect("refs"), record)
    }

    #[test]
    fn a_converted_github_epic_is_wired_through_the_epic_interface() {
        let forge = FakeEpicForge::new(EpicScenarioWorld::github().forge);
        let (refs, record) = github_epic(&forge, DEPS);
        assert!(matches!(refs.project, ForgeProject::GitHub(_)));
        block_on(wire_epic(&forge, &refs, &record, &NeverCancelled)).expect("wired");
        // Wiring again changes nothing and proves the same graph.
        block_on(wire_epic(&forge, &refs, &record, &NeverCancelled)).expect("idempotent");
        // On GitHub every leaf also blocks its epic.
        assert_eq!(forge.epic_blocked_by(&refs.epic).len(), 3);
        let children = block_on(forge.list_children(&refs.epic, &NeverCancelled)).expect("graph");
        let second = children
            .leaves
            .iter()
            .find(|leaf| leaf.reference.to_string().ends_with("#201"))
            .expect("second");
        assert!(second.blockers[0].reference.to_string().ends_with("#200"));
    }

    #[test]
    fn a_github_epic_resumes_after_a_partial_filing_and_refuses_missing_capabilities() {
        let forge = FakeEpicForge::new(EpicScenarioWorld::github().forge);
        let (refs, record) = github_epic(&forge, DEPS);
        // A leaf still in flight is not wired.
        let mut partial = record.clone();
        partial.leaves[2].state = LeafState::InFlight;
        assert_eq!(
            block_on(wire_epic(&forge, &refs, &partial, &NeverCancelled))
                .map_err(|refusal| refusal.reason),
            Err("incomplete-graph-state")
        );
        // Recovery binds it to its one issue, and the graph wires.
        let candidates = [larch_core::CandidateIssue {
            number: Some(202),
            url: String::from("https://github.com/o/r/issues/202"),
            title: record.leaves[2].title.clone(),
            body: record.leaves[2].body.clone(),
            issue_id: String::new(),
        }];
        let recovered =
            larch_core::reconcile_in_flight(&partial, &partial.leaves[2].identity, &candidates)
                .expect("recovered");
        let resumed = record_leaf_resolved(&partial, &recovered).expect("resolved");
        block_on(wire_epic(&forge, &refs, &resumed, &NeverCancelled)).expect("wired");

        let no_links = FakeEpicForge::new(EpicScenarioWorld::github().forge).with_capabilities(
            EpicCapabilities {
                epics: true,
                blocking_links: false,
            },
        );
        let (refs, record) = github_epic(&no_links, DEPS);
        assert_eq!(
            block_on(wire_epic(&no_links, &refs, &record, &NeverCancelled))
                .map_err(|refusal| refusal.reason),
            Err("blocking-links-unavailable")
        );
        assert_eq!(no_links.epic_blocked_by(&refs.epic), [] as [String; 0]);
        // Without edges the same forge wires: only links were missing.
        let (refs, record) = github_epic(&no_links, "");
        block_on(wire_epic(&no_links, &refs, &record, &NeverCancelled)).expect("wired");
    }

    #[test]
    fn a_github_epic_in_a_user_owned_repository_is_never_refused_as_personal() {
        // GitHub has no personal-namespace limit: `o/r` is owned by a user.
        let forge = FakeEpicForge::new(EpicScenarioWorld::github().forge);
        let (refs, record) = github_epic(&forge, "");
        assert!(
            block_on(forge.capabilities(&refs.project, &NeverCancelled))
                .expect("capabilities")
                .epics
        );
        block_on(wire_epic(&forge, &refs, &record, &NeverCancelled)).expect("wired");
    }

    #[test]
    fn a_managed_or_changed_source_is_refused_and_a_lost_local_record_resumes() {
        let host = FakeHost::gitlab();
        host.managed.lock().expect("lock").push(1);
        assert_eq!(
            prepared(&host, None)
                .map(drop)
                .map_err(|refusal| refusal.reason),
            Err("incompatible-input")
        );

        let host = FakeHost::gitlab();
        let source = prepared(&host, None).expect("prepared");
        if let Some(issue) = host.issues.lock().expect("lock").get_mut(&1) {
            issue.body.push_str("Edited after prepare.");
        }
        assert_eq!(
            block_on(create(&host, &source, BATCH, "", |_, _| Ok(())))
                .map(drop)
                .map_err(|refusal| refusal.reason),
            Err("stale-snapshot")
        );

        // The local record could not be written, but the epic's description
        // holds it, so the run resumes from the epic.
        let host = FakeHost::gitlab();
        let source = prepared(&host, None).expect("prepared");
        assert_eq!(
            block_on(create(&host, &source, BATCH, "", |_, _| Err(
                "proposal-write-failed"
            )))
            .map(drop)
            .map_err(|refusal| refusal.reason),
            Err("proposal-write-failed")
        );
        let epic = EpicRef::GitLab {
            group: GitLabNamespacePath::parse("g").expect("group"),
            iid: 101,
        };
        let resumed = block_on(resume_epic(&host, &epic)).expect("resumed");
        assert_eq!(resumed.leaves.len(), 3);
        assert!(
            host.issues.lock().expect("lock")[&1].open,
            "the source closes only after both copies"
        );
    }
}
