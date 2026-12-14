# GitLab Service Inventory

This inventory records every GitLab operation larch can perform, the adapter
file that owns it, and the fake-server tests that cover it. The
`service-ownership` rule in `crates/larch-lint` checks the matrix below.

## Boundary

- `crates/larch-core/src/gitlab/auth.rs` owns the one credential lookup:
  `glab config get token --host <host>`, a closed process operation.
- `crates/larch-adapters/src/gitlab/mod.rs` is the single concrete GitLab
  client owner. `GitLabClient` builds one private `reqwest` client for the
  REST API v4 and the GraphQL API of one host.
- `crates/larch-adapters/src/gitlab/rest.rs` and
  `crates/larch-adapters/src/gitlab/graphql.rs` add typed operations on that
  client. REST paths, GraphQL documents, and the client never leave the
  adapter. Callers get `larch_core::gitlab` DTOs and a typed `GitLabError`.
- `crates/larch-core/src/gitlab/` owns host parsing, the transport policy,
  addressing, DTOs, and pure rules (merge status classes, failure classes,
  quick-action safety, and head-pipeline matching).
- `larch_core::forge::resolve_forge` selects the forge, and with it the GitLab
  host, from the `origin` remote; `crates/larch-adapters/src/forge.rs` reads
  `origin`, `LARCH_GITLAB_HOST`, and the `glab` login for it.

`service-ownership` keeps the GitLab API roots (`/api/v4`, `/api/graphql`),
GraphQL documents, and `reqwest` inside `crates/larch-adapters`. It allows one
GitLab client owner, refuses `GITLAB_TOKEN`, `GITLAB_ACCESS_TOKEN`, and
`OAUTH_TOKEN` in the GitLab adapter, and refuses `glab` in production shell.
The credential and transport contract lives in
[`supply-chain-credentials-and-services.md`](security/supply-chain-credentials-and-services.md#gitlab-credential-and-transport-boundary).

Forge selection (#9105) reads the GitLab login. The epic interface and the
issue-mutation owner below are the adapter's consumers. `/audit-epic` on GitLab
reads epics and issues, files corrective leaves through the same filing owner
as `/issue`, and links them through the epic interface
(`crates/larch-cli/src/audit_epic_commands/forge.rs`).

## Issue-mutation owner

`crates/larch-adapters/src/gitlab/issue_mutation.rs` is the GitLab twin of the
GitHub issue-mutation owner. It reads and writes issue and epic titles,
descriptions, and labels through the work item operations below, with the
shared request shapes, redaction, compare-and-swap, protected-body rules, and
read-back proof from `larch_core::issue_mutation`. It also moves an item's
lifecycle through its status widget or, without one, through labels, with the
status and label names from `larch_core::gitlab::GitLabLifecycleConfig`. The
[GitLab issue mutation and lifecycle contract](security/workflow-trust-and-mutations.md#gitlab-issue-mutation-and-lifecycle)
holds its rules. Its tests run against a stateful fake GitLab in
`crates/larch-adapters/src/gitlab/issue_mutation/tests.rs`.

The owner also files issues for `/issue` and links them for `/block-issue`
(`crates/larch-adapters/src/gitlab/issue_mutation/filing.rs`): it creates a
project issue with the authenticated user assigned and reads it back, closes an
orphan, keeps only labels the project defines, probes blocking-link capability,
and adds or removes `is_blocked_by` links through the epic interface. The
duplicate snapshot reads `newest_issues`, one page of the 100 newest project
issues. Epic recovery uses `recent_issues` to follow checked continuations
for up to 500 project issues. The group epic stores proposal parts through
`create_work_item_note` and verifies them with `work_item_notes`.
`larch_test_support::serve_gitlab` and `serve_github` serve one
stateful issue tracker as either forge, so the `/issue` command tests in
`crates/larch-cli/src/issue_batch_create_commands/forge_scenarios.rs` run the
same scenarios on both.

## Epic interface

`larch_core::epic_forge::EpicForge` is one epic interface for both forges. It
reads an epic, lists its children with their state, blockers, and full project
references, creates an epic, adds a child, adds or removes a leaf blocker,
closes an epic, and reads what closed an item. Adding a child, adding or
removing a blocker, and closing are idempotent and read back; creating an epic
is not, so it is never retried blindly. It has no title or body edit: those
writes stay with the centralized issue-mutation owner.

- `crates/larch-adapters/src/github/epic_forge.rs` wraps the existing typed
  GitHub operations. A child is a native sub-issue that also blocks the epic.
- `crates/larch-adapters/src/gitlab/epic_forge.rs` uses the operations below.
  An epic is a group work item. On GitLab an epic is never blocked by its
  leaves; the hierarchy widget plus the close guard
  `larch_core::epic_forge::require_closable` (every child closed) replaces
  GitHub's leaf-blocks-parent edges. A child of type Epic is reported as a
  nested epic, read only: larch never creates nested epics.
- An epic lives in the project's parent group. A project in a personal
  namespace fails with the typed `PersonalNamespace` error.
- The capability probe reads the group's `availableFeatures`
  (`hasEpicsFeature`, `hasBlockedIssuesFeature`). It needs no administrator
  access and no tier lookup. GitLab 18.1 and 18.2 lack the field, so there the
  probe fails as an unsupported version. Creating an epic does not depend on
  the probe: a group without epics lists no Epic work item type, and the
  create fails as unavailable.
- `larch_test_support::FakeEpicForge` is an in-memory implementation with
  either forge's semantics. `run_epic_forge_scenarios` runs one scenario suite
  against the fake on both forges and against both adapters, each over a
  stateful loopback fake written from the forge's API documentation.

## Adapter operation ownership

Each row names a tracked file under `crates/larch-adapters/src/gitlab/`, the
API it uses (`rest` or `graphql`), `pub async fn` methods that file defines,
and tests defined in `crates/larch-adapters/src/gitlab/tests.rs`. Operation
keys are unique, and every required operation has a row.

<!-- markdownlint-disable MD010 -->
<!-- gitlab-service-ownership:start -->
```text
operation	adapter_owner	api	adapter_methods	fake_server_tests
version	crates/larch-adapters/src/gitlab/mod.rs	rest	require_supported_version	version_check_rejects_instances_older_than_18_1
membership	crates/larch-adapters/src/gitlab/rest.rs	rest	current_user,member	ci_branch_and_membership_operations_use_the_documented_rest_paths,unauthorized_with_an_unchanged_token_checks_the_user_first
projects	crates/larch-adapters/src/gitlab/rest.rs	rest	project,project_group,ci_configured_at,repository_file_exists	head_pipeline_matching_covers_branch_merged_results_and_missing,ci_branch_and_membership_operations_use_the_documented_rest_paths,epic_creation_capabilities_and_project_groups_follow_the_documented_shapes
issues	crates/larch-adapters/src/gitlab/rest.rs	rest	issue,newest_issues,recent_issues,create_issue,update_issue	issue_operations_use_the_documented_rest_paths,newest_issues_reads_one_newest_first_page_and_reports_older_ones,recent_issues_follows_the_project_continuation_for_epic_recovery,requests_carry_a_bearer_token_and_errors_redact_it,insufficient_scope_is_a_credential_error_naming_the_scope
issue-notes	crates/larch-adapters/src/gitlab/rest.rs	rest	issue_notes,create_issue_note,update_issue_note	implement_epic_note_and_merge_request_operations_use_the_documented_paths,paged_reads_follow_link_and_next_page_headers_on_one_origin,posted_bodies_never_start_a_quick_action_outside_a_fence,rate_limited_reads_back_off_and_writes_report_retry_after
issue-state-events	crates/larch-adapters/src/gitlab/rest.rs	rest	issue_state_events	issue_operations_use_the_documented_rest_paths
issue-links	crates/larch-adapters/src/gitlab/rest.rs	rest	issue_links,create_issue_link,delete_issue_link	issue_operations_use_the_documented_rest_paths
merge-requests	crates/larch-adapters/src/gitlab/rest.rs	rest	create_merge_request,merge_request,wait_for_merge_status,open_merge_requests_from,close_merge_request	implement_epic_note_and_merge_request_operations_use_the_documented_paths,merge_request_operations_use_the_documented_rest_paths,merge_status_wait_polls_through_transient_states
merge	crates/larch-adapters/src/gitlab/rest.rs	rest	merge_merge_request	merge_answers_map_to_typed_errors
rebase	crates/larch-adapters/src/gitlab/rest.rs	rest	rebase_merge_request,wait_for_rebase	rebase_waits_for_a_new_head_or_a_new_merge_error
merge-request-reads	crates/larch-adapters/src/gitlab/rest.rs	rest	merge_request_approvals,merge_request_closes_issues,merge_request_diffs,compare,merge_request_versions	merge_request_operations_use_the_documented_rest_paths,head_pipeline_matching_covers_branch_merged_results_and_missing
merge-request-notes	crates/larch-adapters/src/gitlab/rest.rs	rest	merge_request_notes,create_merge_request_note	merge_request_operations_use_the_documented_rest_paths,posted_bodies_never_start_a_quick_action_outside_a_fence
ci	crates/larch-adapters/src/gitlab/rest.rs	rest	head_pipeline,pipelines_for_sha,pipeline_jobs,pipeline_bridges,retry_job,job_trace,commit_tags	head_pipeline_matching_covers_branch_merged_results_and_missing,ci_branch_and_membership_operations_use_the_documented_rest_paths
branches	crates/larch-adapters/src/gitlab/rest.rs	rest	branches,branch,delete_branch,protected_branches,protected_branch	ci_branch_and_membership_operations_use_the_documented_rest_paths
work-items	crates/larch-adapters/src/gitlab/graphql.rs	graphql	work_item,group_epics,issue_work_item_id,update_work_item	work_items_detect_widgets_and_page_connections,graphql_errors_with_http_200_are_failures,epic_creation_capabilities_and_project_groups_follow_the_documented_shapes,labels_resolve_by_exact_title_and_work_items_carry_labels_and_update_times
work-item-create	crates/larch-adapters/src/gitlab/graphql.rs	graphql	create_group_epic	epic_creation_capabilities_and_project_groups_follow_the_documented_shapes,linked_items_page_keep_unknown_link_types_and_fail_closed
work-item-linked-items	crates/larch-adapters/src/gitlab/graphql.rs	graphql	linked_items,add_linked_items,remove_linked_items	linked_items_page_keep_unknown_link_types_and_fail_closed
work-item-notes	crates/larch-adapters/src/gitlab/graphql.rs	graphql	work_item_notes,create_work_item_note,update_work_item_note	implement_epic_note_and_merge_request_operations_use_the_documented_paths
epic-capabilities	crates/larch-adapters/src/gitlab/graphql.rs	graphql	epic_capabilities	epic_creation_capabilities_and_project_groups_follow_the_documented_shapes
work-item-hierarchy	crates/larch-adapters/src/gitlab/graphql.rs	graphql	work_item_children	work_items_detect_widgets_and_page_connections
work-item-statuses	crates/larch-adapters/src/gitlab/graphql.rs	graphql	work_item_statuses	work_items_detect_widgets_and_page_connections
work-item-editor	crates/larch-adapters/src/gitlab/graphql.rs	graphql	work_item_editor	the_description_editor_is_the_last_editor_or_else_the_author
labels	crates/larch-adapters/src/gitlab/graphql.rs	graphql	namespace_label	labels_resolve_by_exact_title_and_work_items_carry_labels_and_update_times
merge-request-drafts	crates/larch-adapters/src/gitlab/graphql.rs	graphql	set_merge_request_draft	work_items_detect_widgets_and_page_connections,graphql_errors_with_http_200_are_failures
```
<!-- gitlab-service-ownership:end -->
<!-- markdownlint-enable MD010 -->

## Adding an operation

1. Add the typed method to `rest.rs` or `graphql.rs`, with DTOs in
   `larch_core::gitlab`. Map every enum through an `Other(String)` variant.
2. Add a fake-server test whose answers follow GitLab's API documentation.
   No test talks to a live GitLab.
3. Add or extend the operation's row above.
