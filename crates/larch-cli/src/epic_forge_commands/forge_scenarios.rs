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
        finish_epic, pending_batch, prepare_source,
        proposal::{IssueWindow, ProposalHost, resume_record, staged_description},
        publish_resume, resume_epic, sync_record, wire_epic,
    };
    use larch_core::{
        EpicSnapshot, LeafState, ProcessCancellation, ProposalRecord, ResolvedLeaf,
        compose_gitlab_epic_description,
        epic_forge::{EpicCapabilities, EpicForge, ForgeProject},
        epic_lift_removal::{pending_batch_digest, remove_unfiled_lifts},
        epic_parts::{
            DESCRIPTION_TOO_LARGE, GITHUB_DESCRIPTION_LIMIT, GITLAB_DESCRIPTION_LIMIT, PartComments,
        },
        epic_proposal_block,
        forge::{EpicChildRef, EpicRef},
        gitlab::{GitLabNamespacePath, GitLabProjectPath},
        implement_epic::{
            blocks,
            forge::{ForgeKind, Owed},
            lift::{LIFT_MARKER, carries_lift_section, filed_by, section},
        },
        mark_leaf_in_flight, prepare_gitlab_proposal, prepare_proposal_from_batch,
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
        fail_write: AtomicBool,
        /// Issues whose lifecycle marks them as owned by a larch run.
        managed: Mutex<Vec<u64>>,
        notes: Mutex<Vec<(u64, String)>>,
        parts: Mutex<PartComments>,
        github: Option<larch_core::GitHubRepositoryRef>,
    }

    impl FakeHost {
        fn new(forge: FakeEpicForge) -> Self {
            let host = Self {
                forge,
                project: project(),
                issues: Mutex::new(BTreeMap::new()),
                trusted: AtomicBool::new(true),
                fail_write: AtomicBool::new(false),
                managed: Mutex::new(Vec::new()),
                notes: Mutex::new(Vec::new()),
                parts: Mutex::default(),
                github: None,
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
            let (child, url) = self.github.as_ref().map_or_else(
                || {
                    (
                        EpicChildRef::GitLab {
                            project: self.project.clone(),
                            iid,
                        },
                        format!("https://gitlab.example.com/g/p/-/issues/{iid}"),
                    )
                },
                |repository| {
                    (
                        EpicChildRef::GitHub {
                            repository: repository.clone(),
                            number: iid,
                        },
                        format!("https://github.com/o/r/issues/{iid}"),
                    )
                },
            );
            issues.insert(
                iid,
                ProjectIssue {
                    iid,
                    id: 5000 + iid,
                    title: title.to_owned(),
                    body: body.to_owned(),
                    open: true,
                    url,
                },
            );
            drop(issues);
            self.forge.add_issue(&child);
            iid
        }

        fn epic_body(&self, epic: &EpicRef) -> String {
            self.forge.epic_body(epic).expect("epic")
        }
    }

    impl ProposalHost for FakeHost {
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

        fn comments(
            &self,
            _epic: &EpicRef,
        ) -> impl Future<Output = Result<PartComments, Refusal>> + Send {
            ready(Ok(self.parts.lock().expect("lock").clone()))
        }

        fn post(
            &self,
            _epic: &EpicRef,
            body: &str,
        ) -> impl Future<Output = Result<String, Refusal>> + Send {
            let mut parts = self.parts.lock().expect("lock");
            let id = (parts.len() + 1).to_string();
            parts.insert(id.clone(), body.to_owned());
            drop(parts);
            ready(Ok(id))
        }

        fn recent(
            &self,
            limit: usize,
        ) -> impl Future<Output = Result<IssueWindow, Refusal>> + Send {
            let issues = self.issues.lock().expect("lock");
            ready(Ok(IssueWindow {
                issues: issues.values().rev().take(limit).cloned().collect(),
                truncated: issues.len() > limit,
            }))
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

        fn replace_description(
            &self,
            epic: &EpicRef,
            before: &str,
            after: &str,
        ) -> impl Future<Output = Result<(), String>> + Send {
            ready(if self.fail_write.load(Ordering::SeqCst) {
                Err("interrupted".into())
            } else if self.forge.epic_body(epic).as_deref() == Some(before) {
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
                url: host.issues.lock().expect("lock")[&iid].url.clone(),
                issue_id: (5000 + iid).to_string(),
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

    fn partition(n: usize, edge_count: usize) -> (String, String) {
        use std::fmt::Write as _;
        let mut batch = String::new();
        let mut deps = String::new();
        let mut edges = 0;
        for index in 1..=n {
            writeln!(batch, "### 変更 {index} 🦀\n\n{}\n", "café⛄️ ".repeat(130)).expect("batch");
            for blocker in 1..index {
                if edges < edge_count {
                    writeln!(deps, "{blocker}\t{index}").expect("edge");
                    edges += 1;
                }
            }
        }
        (batch, deps)
    }

    fn checkpoint(host: &FakeHost, epic: &EpicRef, record: &ProposalRecord) -> Result<(), Refusal> {
        checkpoint_approved(host, epic, record, None)
    }

    fn checkpoint_approved(
        host: &FakeHost,
        epic: &EpicRef,
        record: &ProposalRecord,
        approved: Option<&str>,
    ) -> Result<(), Refusal> {
        if host.github.is_none() {
            return block_on(sync_record(host, epic, record, approved));
        }
        let before = host.epic_body(epic);
        let after = block_on(staged_description(host, epic, &before, record, approved))?;
        host.forge.set_epic_body(epic, &after);
        Ok(())
    }

    fn resume(host: &FakeHost, epic: &EpicRef) -> Result<ProposalRecord, Refusal> {
        if host.github.is_none() {
            block_on(resume_epic(host, epic))
        } else {
            block_on(resume_record(host, epic, "o/r", &host.epic_body(epic)))
        }
    }

    fn pending_proposal(
        github: bool,
        batch: &str,
        deps: &str,
    ) -> (FakeHost, EpicRef, ProposalRecord) {
        if !github {
            let host = FakeHost::gitlab();
            let source = prepared(&host, None).expect("prepared");
            let mut record = None;
            let made = block_on(create(&host, &source, batch, deps, |draft, _| {
                record = Some(draft.clone());
                Ok(())
            }))
            .expect("group epic");
            return (host, made.epic, record.expect("persisted"));
        }
        let world = EpicScenarioWorld::github();
        let mut host = FakeHost::new(FakeEpicForge::new(world.forge));
        let epic =
            block_on(
                host.forge
                    .create_epic(&world.project, "Split", SOURCE_BODY, &NeverCancelled),
            )
            .expect("source")
            .reference;
        let EpicRef::GitHub { repository, number } = &epic else {
            panic!("GitHub")
        };
        host.github = Some(repository.clone());
        let mut source = host
            .issues
            .lock()
            .expect("lock")
            .remove(&1)
            .expect("source");
        source.iid = *number;
        host.issues.lock().expect("lock").insert(*number, source);
        let snapshot = EpicSnapshot {
            repository: "o/r".into(),
            number: number.to_string(),
            title: "Split".into(),
            body: SOURCE_BODY.into(),
            state: "OPEN".into(),
            updated_at: "2026-12-01T00:00:00Z".into(),
            adopted_epic: false,
        };
        let (record, _) = prepare_proposal_from_batch(&snapshot, batch, deps).expect("partition");
        checkpoint(&host, &epic, &record).expect("published");
        (host, epic, record)
    }

    /// The end an earlier `/epic --approvals-lift` gave leaf `key`'s body.
    fn lift_tail(github: bool, key: u8) -> String {
        let (kind, owed) = if github {
            let name = "main".to_owned();
            (ForgeKind::GitHub, Owed::RulesetReviews { name, reviews: 1 })
        } else {
            (ForgeKind::GitLab, Owed::ApprovalsBeforeMerge(1))
        };
        let marker = filed_by("epic", "run-1", &key.to_string()).expect("marker");
        format!("{}{marker}", section(kind, "main", &[owed]))
    }

    /// An epic an earlier `/epic` published. It is seeded in place, since no
    /// new epic may carry a lift section.
    fn legacy_proposal(
        github: bool,
        batch: &str,
        deps: &str,
    ) -> (FakeHost, EpicRef, ProposalRecord) {
        if github {
            return pending_proposal(true, batch, deps);
        }
        let host = FakeHost::gitlab();
        let source = prepared(&host, None).expect("prepared");
        let context = compose_gitlab_epic_description(SOURCE_BODY).expect("context");
        let project = ForgeProject::GitLab(host.project.clone());
        let made = host
            .forge
            .create_epic(&project, "Split", &context, &NeverCancelled);
        let epic = block_on(made).expect("group epic").reference;
        let (record, _) = prepare_gitlab_proposal(&source.snapshot(&epic.to_string()), batch, deps)
            .expect("partition");
        checkpoint(&host, &epic, &record).expect("published");
        (host, epic, record)
    }

    /// Composing trims the text it publishes, so a filing marker that ends in
    /// blanks is refused too. Nothing is marked, created, persisted or closed.
    #[test]
    fn a_new_group_epic_with_a_lift_section_is_refused_before_any_write() {
        let tail = lift_tail(false, 1);
        for blanks in ["", " ", " \t\n"] {
            let lifted = format!("{tail}{blanks}");
            let batch = format!("### A\n\nA.\n\n### B\n\nB.\n\n{lifted}");
            let context = format!("Context.\n\n{lifted}");
            for (batch, body) in [(batch.as_str(), SOURCE_BODY), (BATCH, context.as_str())] {
                let host = FakeHost::gitlab();
                body.clone_into(
                    &mut host
                        .issues
                        .lock()
                        .expect("lock")
                        .get_mut(&1)
                        .expect("source")
                        .body,
                );
                let source = prepared(&host, None).expect("prepared");
                let refused = block_on(create_epic(
                    &host,
                    &source,
                    (batch, ""),
                    || panic!("no attempt is marked before the refusal"),
                    |_, _| panic!("nothing is persisted before the refusal"),
                ));
                assert_eq!(
                    refused.map(drop).map_err(|refusal| refusal.reason),
                    Err("approvals-lift-section"),
                    "{blanks:?}"
                );
                assert!(host.issues.lock().expect("lock")[&1].open);
                assert!(host.notes.lock().expect("lock").is_empty());
            }
        }
    }

    fn recover_to_fresh_scratch(host: &FakeHost, epic: &EpicRef) -> (ProposalRecord, String) {
        let dir = tempfile::tempdir().expect("scratch");
        let path = |name| dir.path().join(name).to_str().expect("path").to_owned();
        let values = BTreeMap::from([
            ("--output".to_owned(), path("proposal.json")),
            ("--issue-input-output".to_owned(), path("issue-input.txt")),
        ]);
        let recovered = resume(host, epic).expect("resume");
        assert_eq!(
            publish_resume(&values, Ok((epic.clone(), recovered)), "resume"),
            std::process::ExitCode::SUCCESS
        );
        let record = crate::epic_commands::load_record(&path("proposal.json")).expect("record");
        let batch = std::fs::read_to_string(path("issue-input.txt")).expect("batch");
        (record, batch)
    }

    fn wire_and_prove(host: &FakeHost, epic: &EpicRef, done: &ProposalRecord) {
        if host.github.is_some() {
            checkpoint(host, epic, done).expect("resolved");
            let refs = RecordRefs::read(done).expect("refs");
            block_on(wire_epic(&host.forge, &refs, done, &NeverCancelled)).expect("graph");
            assert_eq!(host.forge.epic_blocked_by(epic).len(), done.leaves.len());
        } else {
            block_on(finish_epic(host, done)).expect("finished");
        }
        let graph = block_on(host.forge.list_children(epic, &NeverCancelled)).expect("children");
        assert_eq!(graph.leaves.len(), done.leaves.len());
        assert_eq!(
            graph
                .leaves
                .iter()
                .map(|leaf| leaf.blockers.len())
                .sum::<usize>(),
            done.dependency_edges.len()
        );
        let restored = resume(host, epic).expect("read-back");
        assert_eq!(restored.leaves, done.leaves);
        assert_eq!(restored.dependency_edges, done.dependency_edges);
    }

    #[test]
    fn a_hundred_leaves_and_five_hundred_edges_resume_without_scratch_on_both_forges() {
        let (batch, deps) = partition(100, 500);
        for github in [true, false] {
            let (host, epic, mut proposal) = pending_proposal(github, &batch, &deps);
            let initial = host.epic_body(&epic);
            let limit = if github {
                GITHUB_DESCRIPTION_LIMIT
            } else {
                GITLAB_DESCRIPTION_LIMIT
            };
            assert!(initial.chars().count() < limit);
            assert!(!initial.contains("café") && !initial.contains("\"number\""));
            let count = {
                let mut parts = host.parts.lock().expect("lock");
                assert!(parts.len() > 1);
                for name in blocks::COMMENT_NAMES {
                    assert!(
                        parts
                            .values()
                            .all(|part| blocks::parse_comment(name, part).is_none())
                    );
                }
                let other = blocks::compose_comments("timeline", "session", "checkpoint");
                parts.insert("999".into(), other[0].clone());
                parts.len()
            };
            for leaf in &mut proposal.leaves {
                assert_eq!(leaf.number, "");
                leaf.state = LeafState::InFlight;
            }
            checkpoint(&host, &epic, &proposal).expect("in flight");
            for leaf in &proposal.leaves[..50] {
                host.file(&leaf.title, &leaf.body);
            }
            for _ in 0..110 {
                host.file("Unrelated", "Other work");
            }
            let (mut recovered, missing) = recover_to_fresh_scratch(&host, &epic);
            let items = larch_core::parse_issue_input(&missing).items;
            assert_eq!(items.len(), 50);
            for (item, original) in items.iter().zip(&proposal.leaves[50..]) {
                assert_eq!(
                    format!("[LEAF OF {}] {}", proposal.epic, item.title),
                    original.title
                );
                assert_eq!(item.body, original.body);
            }
            for leaf in &mut recovered.leaves[50..] {
                assert_eq!(leaf.state, LeafState::Pending);
                leaf.state = LeafState::InFlight;
            }
            checkpoint(&host, &epic, &recovered).expect("second batch");
            let done = file_all(&host, &recovered);
            wire_and_prove(&host, &epic, &done);
            assert_eq!(host.issues.lock().expect("lock").len(), 211);
            assert_eq!(host.parts.lock().expect("lock").len(), count);
            let final_body = host.epic_body(&epic);
            let mut extended = final_body.clone();
            for name in blocks::BODY_BLOCKS {
                extended =
                    blocks::write_block(&extended, name, Some(&"| Leaf | Waiting |\n".repeat(100)))
                        .expect("add implement-epic block");
            }
            assert!(extended.chars().count() < limit);
            host.forge.set_epic_body(&epic, &extended);
            checkpoint(&host, &epic, &done).expect("shared body");
            assert_eq!(
                epic_proposal_block(&host.epic_body(&epic)),
                epic_proposal_block(&final_body)
            );
        }
    }

    #[test]
    fn a_full_in_flight_batch_is_found_past_one_page_or_refused_if_the_window_runs_out() {
        let (batch, deps) = partition(100, 0);
        for github in [true, false] {
            let (host, epic, mut record) = pending_proposal(github, &batch, &deps);
            for leaf in &mut record.leaves {
                leaf.state = LeafState::InFlight;
            }
            checkpoint(&host, &epic, &record).expect("in flight");
            for leaf in &record.leaves {
                host.file(&leaf.title, &leaf.body);
            }
            for _ in 0..125 {
                host.file("Other work", "Other project");
            }
            let (done, pending) = recover_to_fresh_scratch(&host, &epic);
            assert_eq!(pending, "");
            assert!(
                done.leaves
                    .iter()
                    .all(|leaf| leaf.state == LeafState::Resolved && !leaf.issue_id.is_empty())
            );
            for _ in 0..400 {
                host.file("Newer issue", "Other project");
            }
            assert_eq!(
                resume(&host, &epic).map_err(|e| e.reason),
                Err("incomplete-in-flight-recovery")
            );
        }
    }

    /// A batch an earlier `/epic --approvals-lift` approved: `First` is
    /// filed with its section, the other two were handed to `/issue`, and
    /// only `Second` reached the forge before the interruption.
    #[test]
    fn a_pending_lift_section_needs_a_new_approval_and_files_no_issue_twice() {
        for github in [false, true] {
            let batch = format!(
                "### First\n\nOne.\n\n{}\n\n### Second\n\nTwo.\n\n{}\n\n### Third\n\nThree.\n\n{}\n",
                lift_tail(github, 1),
                lift_tail(github, 2),
                lift_tail(github, 3)
            );
            let (host, epic, record) = legacy_proposal(github, &batch, "1\t3\n2\t3\n");
            let mut flying = file_leaf(&host, &record, 0);
            for leaf in &mut flying.leaves[1..] {
                leaf.state = LeafState::InFlight;
            }
            checkpoint(&host, &epic, &flying).expect("in flight");
            let second = host.file(&flying.leaves[1].title, &flying.leaves[1].body);
            let published = host.epic_body(&epic);

            let dir = tempfile::tempdir().expect("scratch");
            let path = |name: &str| dir.path().join(name).to_str().expect("path").to_owned();
            let publish = |approved: Option<&str>| {
                let mut values = BTreeMap::from([
                    ("--output".to_owned(), path("proposal.json")),
                    ("--issue-input-output".to_owned(), path("issue-input.txt")),
                ]);
                if let Some(digest) = approved {
                    let _ = values.insert("--approved-batch".to_owned(), digest.to_owned());
                }
                let recovered = resume(&host, &epic).expect("resume");
                assert_eq!(recovered.leaves[1].number, second.to_string());
                publish_resume(&values, Ok((epic.clone(), recovered)), "resume")
            };
            // Without the new approval nothing but the changed batch is
            // written, and the epic keeps the original record.
            let refused = std::process::ExitCode::from(2);
            assert_eq!(publish(None), refused);
            assert_eq!(publish(Some("0")), refused);
            assert!(!std::path::Path::new(&path("proposal.json")).exists());
            assert_eq!(host.epic_body(&epic), published);
            let changed = std::fs::read_to_string(path("issue-input.txt")).expect("batch");
            assert!(changed.starts_with("### Third\n") && changed.ends_with("Three.\n"));
            assert!(!changed.contains(LIFT_MARKER));

            let digest = pending_batch_digest(&changed);
            assert_eq!(publish(Some(&digest)), std::process::ExitCode::SUCCESS);
            let next = crate::epic_commands::load_record(&path("proposal.json")).expect("record");
            assert_eq!(next.leaves[0], flying.leaves[0]);
            assert_eq!(next.leaves[1].body, flying.leaves[1].body);
            assert_ne!(next.leaves[2].identity, flying.leaves[2].identity);
            let next = mark_leaf_in_flight(&next, &next.leaves[2].identity).expect("marked");
            // The step that replaces the protected record checks the approval
            // itself, so the caller's file alone never changes it.
            for approved in [None, Some("0")] {
                assert_eq!(
                    checkpoint_approved(&host, &epic, &next, approved).map_err(|e| e.reason),
                    Err("lift-section-needs-approval")
                );
                assert_eq!(host.epic_body(&epic), published);
            }
            checkpoint_approved(&host, &epic, &next, Some(&digest))
                .expect("the approved change is published");
            // A crash here resumes the changed leaf without another question.
            let (again, pending) = recover_to_fresh_scratch(&host, &epic);
            assert_eq!(pending, changed);
            let done = file_all(&host, &again);
            assert!(!carries_lift_section(&done.leaves[2].body));
            wire_and_prove(&host, &epic, &done);
            // The source, the epic's own row on GitHub, and one issue a leaf.
            let issues = host.issues.lock().expect("lock");
            for leaf in &done.leaves {
                assert_eq!(
                    issues
                        .values()
                        .filter(|row| row.title == leaf.title)
                        .count(),
                    1
                );
            }
            assert_eq!(issues[&second].body, flying.leaves[1].body);
        }
    }

    /// An original leaf that reaches the forge after the resume read it as
    /// missing is found again before the approved change replaces it, and
    /// `mark-in-flight` never hands a lift section to `/issue`.
    #[test]
    fn a_late_original_leaf_stops_its_replacement() {
        for github in [false, true] {
            let batch = format!(
                "### First\n\nOne.\n\n{}\n\n### Second\n\nTwo.\n",
                lift_tail(github, 1)
            );
            let (host, epic, record) = legacy_proposal(github, &batch, "");
            let dir = tempfile::tempdir().expect("scratch");
            let path = dir.path().join("proposal.json").display().to_string();
            crate::epic_commands::persist_record(&path, &record).expect("saved");
            let line = ["--proposal", &path, "--all-pending", "true"].map(std::ffi::OsString::from);
            assert_eq!(
                crate::epic_commands::mark_in_flight(&line),
                std::process::ExitCode::from(2)
            );
            let flying = mark_leaf_in_flight(&record, &record.leaves[0].identity).expect("marked");
            checkpoint(&host, &epic, &flying).expect("in flight");
            let seen = resume(&host, &epic).expect("resume");
            let next = remove_unfiled_lifts(&seen)
                .expect("removable")
                .expect("changed")
                .record;
            let _ = host.file(&flying.leaves[0].title, &flying.leaves[0].body);
            let published = host.epic_body(&epic);
            let digest = pending_batch_digest(&pending_batch(&next));
            assert_eq!(
                checkpoint_approved(&host, &epic, &next, Some(&digest)),
                Err(Refusal::new("stale-proposal-record"))
            );
            assert_eq!(host.epic_body(&epic), published);
        }
    }

    /// Leaves that would become one leaf, and a section someone edited, stop
    /// the resume before any question, with the original identities.
    #[test]
    fn sections_that_cannot_be_taken_out_stop_the_resume_with_the_original_evidence() {
        for github in [false, true] {
            let twins = format!(
                "### Same\n\nOne.\n\n{}\n\n### Same\n\nOne.\n\n{}\n",
                lift_tail(github, 1),
                lift_tail(github, 2)
            );
            let edited = format!(
                "### First\n\nOne.\n\n{}\n\n### Second\n\nTwo.\n",
                lift_tail(github, 1).replace(LIFT_MARKER, &format!("Keep it.\n\n{LIFT_MARKER}"))
            );
            for (batch, deps, named) in [(twins, "1\t2\n", 2), (edited, "", 1)] {
                let (host, epic, record) = legacy_proposal(github, &batch, deps);
                let published = host.epic_body(&epic);
                let recovered = resume(&host, &epic).expect("resume");
                let refused = remove_unfiled_lifts(&recovered).expect_err("not removable");
                assert_eq!(refused.refusal.reason(), "lift-section-not-removable");
                for leaf in &record.leaves[..named] {
                    assert!(refused.detail.contains(&leaf.title), "{}", refused.detail);
                    assert!(
                        refused.detail.contains(&leaf.identity),
                        "{}",
                        refused.detail
                    );
                }
                let dir = tempfile::tempdir().expect("scratch");
                let path = |name: &str| dir.path().join(name).display().to_string();
                let values = BTreeMap::from([
                    ("--output".to_owned(), path("proposal.json")),
                    ("--issue-input-output".to_owned(), path("issue-input.txt")),
                ]);
                assert_eq!(
                    publish_resume(&values, Ok((epic.clone(), recovered)), "resume"),
                    std::process::ExitCode::from(2)
                );
                assert_eq!(std::fs::read_dir(dir.path()).expect("list").count(), 0);
                assert_eq!(host.epic_body(&epic), published);
            }
        }
    }

    #[test]
    fn an_empty_all_state_issue_list_is_never_proof_that_filing_did_not_start() {
        for github in [true, false] {
            let (host, epic, record) = pending_proposal(github, BATCH, DEPS);
            let before = host.epic_body(&epic);
            let flight = mark_leaf_in_flight(&record, &record.leaves[0].identity).expect("flight");
            let issues = std::mem::take(&mut *host.issues.lock().expect("lock"));
            assert_eq!(
                checkpoint(&host, &epic, &flight).map_err(|e| e.reason),
                Err("incomplete-in-flight-recovery")
            );
            assert_eq!(host.epic_body(&epic), before);
            *host.issues.lock().expect("lock") = issues;
            checkpoint(&host, &epic, &flight).expect("valid anchor");
            host.issues.lock().expect("lock").clear();
            assert_eq!(
                resume(&host, &epic).map_err(|e| e.reason),
                Err("incomplete-in-flight-recovery")
            );
        }
    }

    #[test]
    fn a_bad_child_result_cannot_poison_an_immutable_checkpoint() {
        for github in [true, false] {
            let (host, epic, record) = pending_proposal(github, BATCH, DEPS);
            let before = host.epic_body(&epic);
            let correct = file_all(&host, &record);
            for field in ["id", "url", "number", "swapped"] {
                let mut bad = correct.clone();
                let other = &correct.leaves[1];
                let first = &mut bad.leaves[0];
                match field {
                    "id" => first.issue_id.clone_from(&other.issue_id),
                    "url" => first.url.clone_from(&other.url),
                    "number" => first.number.clone_from(&other.number),
                    _ => {
                        first.issue_id.clone_from(&other.issue_id);
                        first.url.clone_from(&other.url);
                        first.number.clone_from(&other.number);
                    }
                }
                assert_eq!(
                    checkpoint(&host, &epic, &bad).map_err(|e| e.reason),
                    Err("incomplete-graph-state")
                );
                assert_eq!(host.epic_body(&epic), before);
            }
            checkpoint(&host, &epic, &correct).expect("correct bindings");
        }
    }

    #[test]
    fn a_first_gitlab_publication_can_retry_from_scratch_without_trusting_orphan_notes() {
        let host = FakeHost::gitlab();
        let source = prepared(&host, None).expect("prepared");
        let mut local = None;
        host.fail_write.store(true, Ordering::SeqCst);
        let created = block_on(create(&host, &source, BATCH, DEPS, |record, _| {
            assert!(host.parts.lock().expect("lock").is_empty());
            local = Some(record.clone());
            Ok(())
        }));
        assert_eq!(
            created.expect_err("write failed").reason,
            "record-sync-failed"
        );
        let record = local.expect("local record");
        let epic = RecordRefs::read(&record).expect("refs").epic;
        assert!(host.issues.lock().expect("lock")[&1].open);
        assert_eq!(host.parts.lock().expect("lock").len(), 1);
        assert_eq!(
            resume(&host, &epic).map_err(|e| e.reason),
            Err("incompatible-epic")
        );
        host.fail_write.store(false, Ordering::SeqCst);
        checkpoint(&host, &epic, &record).expect("retry");
        assert_eq!(resume(&host, &epic), Ok(record));
        assert_eq!(host.parts.lock().expect("lock").len(), 1);
    }

    #[test]
    fn missing_and_edited_parts_cannot_be_replaced_or_recovered_as_empty() {
        for github in [true, false] {
            let (host, epic, record) = pending_proposal(github, BATCH, DEPS);
            let before = host.epic_body(&epic);
            host.parts
                .lock()
                .expect("lock")
                .get_mut("1")
                .expect("part")
                .push('!');
            for reason in ["proposal-part-hash-mismatch", "proposal-part-missing"] {
                assert_eq!(resume(&host, &epic).map_err(|e| e.reason), Err(reason));
                assert_eq!(
                    checkpoint(&host, &epic, &record).map_err(|e| e.reason),
                    Err(reason)
                );
                assert_eq!(host.epic_body(&epic), before);
                host.parts.lock().expect("lock").remove("1");
            }
        }
    }

    #[test]
    fn legacy_records_under_both_markers_survive_a_failed_publication_and_complete() {
        for github in [true, false] {
            for marker in ["epic-proposal", "umbrella-proposal"] {
                let (host, epic, record) = pending_proposal(github, BATCH, DEPS);
                host.parts.lock().expect("lock").clear();
                let record = file_leaf(&host, &record, 0);
                let mut old = record.clone();
                old.leaves[0].issue_id = if github {
                    "I_node".into()
                } else {
                    String::new()
                };
                let inline = larch_core::render_proposal(&old);
                let before = if github {
                    format!("Context.\n<!-- larch:{marker} v1 -->\n```json\n{inline}\n```\n")
                } else {
                    format!(
                        "Context.\n<!-- larch:{marker}:start -->\n{inline}\n<!-- larch:{marker}:end -->\n"
                    )
                };
                host.forge.set_epic_body(&epic, &before);
                let published = block_on(staged_description(&host, &epic, &before, &record, None))
                    .expect("staged");
                assert!(published.contains("\"version\":2"));
                // Simulate the description write failing after the parts landed.
                assert_eq!(host.epic_body(&epic), before);
                assert_eq!(host.parts.lock().expect("lock").len(), 1);
                let (recovered, batch) = recover_to_fresh_scratch(&host, &epic);
                assert_eq!(recovered, record);
                assert_eq!(larch_core::parse_issue_input(&batch).items.len(), 2);
                wire_and_prove(&host, &epic, &file_all(&host, &recovered));
                assert_eq!(host.parts.lock().expect("lock").len(), 1);
            }
        }
    }

    #[test]
    fn a_101st_leaf_or_too_large_a_description_changes_nothing() {
        for github in [true, false] {
            let (host, epic, mut record) = pending_proposal(github, BATCH, DEPS);
            let before = host.epic_body(&epic);
            let parts = host.parts.lock().expect("lock").clone();
            let mut extra = record.clone();
            extra.leaves.resize(101, record.leaves[0].clone());
            assert_eq!(
                checkpoint(&host, &epic, &extra).map_err(|e| e.reason),
                Err("leaf-cap-exceeded")
            );
            assert_eq!(host.epic_body(&epic), before);
            let limit = if github {
                GITHUB_DESCRIPTION_LIMIT
            } else {
                GITLAB_DESCRIPTION_LIMIT
            };
            let large = format!(
                "{}\n{before}",
                "é".repeat(limit - before.chars().count() - 1)
            );
            host.forge.set_epic_body(&epic, &large);
            record = file_leaf(&host, &record, 0);
            assert_eq!(
                checkpoint(&host, &epic, &record).map_err(|e| e.reason),
                Err(DESCRIPTION_TOO_LARGE)
            );
            assert_eq!(host.epic_body(&epic), large);
            assert_eq!(*host.parts.lock().expect("lock"), parts);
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
        assert!(!block.contains("Do the first part."));
        assert_eq!(block_on(resume_epic(&host, &epic)), Ok(record.clone()));
        assert!(!host.issues.lock().expect("lock")[&1].open);
        assert_eq!(host.notes.lock().expect("lock")[0].0, 1);
        assert!(host.notes.lock().expect("lock")[0].1.contains(&reference));

        let record = file_all(&host, &record);
        block_on(sync_record(&host, &epic, &record, None)).expect("synced");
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
        assert!(block.contains("\"version\":2"));
        assert_eq!(block_on(resume_epic(&host, &epic)), Ok(record));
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
        block_on(sync_record(&host, &epic, &flying, None)).expect("synced");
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
    fn gitlab_sync_refuses_an_open_epic_without_a_proposal_block_before_posting_a_note() {
        let host = FakeHost::gitlab();
        let (epic, record, _) = created(&host, "");
        host.parts.lock().expect("lock").clear();
        host.forge.set_epic_body(&epic, "A different description.");
        assert_eq!(
            checkpoint(&host, &epic, &record).map_err(|e| e.reason),
            Err("incompatible-epic")
        );
        assert!(host.parts.lock().expect("lock").is_empty());
        assert_eq!(host.epic_body(&epic), "A different description.");
    }

    #[test]
    fn a_resume_refuses_an_untrusted_ambiguous_or_foreign_record() {
        let host = FakeHost::gitlab();
        let (epic, record, _) = created(&host, "");
        let flying = mark_leaf_in_flight(&record, &record.leaves[0].identity).expect("flight");
        block_on(sync_record(&host, &epic, &flying, None)).expect("synced");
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
        block_on(sync_record(&host, &epic, &record, None)).expect("synced");
        assert!(host.epic_body(&epic).ends_with(plan.trim_end()));
        let nested = format!(
            "<!-- implement-epic:plan:begin -->\n{}<!-- implement-epic:plan:end -->\n",
            larch_core::with_epic_proposal_block("", "{}").expect("block")
        );
        host.forge.set_epic_body(&epic, &nested);
        assert_eq!(
            block_on(sync_record(&host, &epic, &record, None)).map_err(|refusal| refusal.reason),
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
