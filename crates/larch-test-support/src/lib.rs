//! Shared, deterministic fixtures for Rust tests in the larch workspace.

#[cfg(unix)]
mod accounts;
mod audit_panel;
mod clock;
mod design;
mod environment;
mod epic_forge;
mod filesystem;
mod git;
mod held_limit;
mod http;
mod issue;
mod issue_forge;
mod lift_section;
mod process;
mod process_identity;
mod run_forge;
mod run_log;
mod snapshot_util;
mod vendor;

#[cfg(unix)]
pub use accounts::{ClaudeProject, Invented};
pub use audit_panel::{AuditPanelClis, CLAUDE_SESSION, CODEX_THREAD, CURSOR_CHAT, codex_answers};
pub use clock::TestClock;
pub use design::{
    DesignEntrySnapshot, DesignFixture, DesignGithubScenario, DesignParityOracle, DesignSession,
    DesignSessionBuilder, DesignSessionSnapshot, DesignSessionState, DesignStdoutField,
    DesignStdoutSnapshot,
};
pub use environment::TestEnvironment;
pub use epic_forge::{EpicScenarioWorld, FakeEpicForge, run_epic_forge_scenarios};
pub use filesystem::TestWorkspace;
pub use git::{
    BoundedBytes, ExecutionSnapshot, ExitClass, FixtureCapability, FixtureSkip, GitCommandOutput,
    GitFixture, GitFixtureError, GitObjectFormat, GitRepository, GitRepositoryBuilder,
    ProbeSnapshot, SemanticSnapshot, SnapshotEntry, SnapshotEntryKind,
};
pub use held_limit::run_to_limit;
pub use http::{HttpResponse, HttpResponseBuilder, HttpResponseError};
pub use issue::{
    IssueEdge, IssueFixture, IssueGraph, IssueGraphBuilder, IssueGraphSnapshot, IssueGraphState,
    IssueNodeSnapshot, IssueParityOracle, IssueRecord, IssueServiceExchange, IssueServiceRequest,
    IssueServiceResponse, IssueServiceStub, IssueState, IssueStdoutField, IssueStdoutSnapshot,
    StubRequest,
};
pub use issue_forge::{
    IssueTracker, ServedTracker, TRACKER_USER, TRACKER_USER_ID, TrackedIssue, serve_github,
    serve_gitlab,
};
pub use lift_section::legacy_lift_section;
pub use process::{FakeProcessRunner, NeverCancelled, ProcessOutputBuilder};
pub use process_identity::{
    FAKE_CHILD_PID, FAKE_DAEMON_PID, FakeProcess, FakeProcessHost, fake_registry_entry,
};
pub use run_forge::{
    BodyEdit, CallHook, FakeApprovalBranch, FakeApprovalChange, FakeChange, FakeIssue,
    FakeLiftClock, FakeLiftEnv, FakeLiftProject, FakePipeline, FakeRunForge, FakeStart, FakeState,
    LostWrite, run_account,
};
pub use run_log::{
    DurabilityState, LocalObjectStore, ObjectMetadata, ObjectStoreError, ObjectStoreErrorKind,
    ParityDifference, ReportSnapshot, ReportingParityOracle, RunLogFixture, RunLogSnapshot,
    RunLogTree, RunLogTreeBuilder,
};
pub use vendor::{
    VENDOR_FIXTURE_SCRIPT_FILE, VendorBinarySet, VendorChunk, VendorContractFixture,
    VendorFixtureError, VendorProcessHarness, VendorRunOptions, VendorScript, VendorStream,
    vendor_ready_file, vendor_test_binary_main,
};
