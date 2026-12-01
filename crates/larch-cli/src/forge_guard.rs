//! The unsupported-forge guard for command families not yet ported to GitLab.
//!
//! A family that reads or mutates forge state stops on a GitLab `origin`
//! before it runs, so no skill reaches a mutation there. The GitHub client
//! carries the same guard as a backstop for any other GitHub use. A later
//! migration issue lifts a family by removing it from [`forge_scoped`] once
//! its commands select their forge with
//! [`larch_adapters::forge::resolve_origin_forge`]. The `issue`, `epic`, and
//! `audit-epic` families are lifted verb by verb: the `/issue`, `/epic`, and
//! `/audit-epic` verbs that run on GitLab leave the guard, the rest stay
//! guarded.

use crate::{AuditEpicCommand, Domain, EpicCommand, IssueCommand};
use larch_adapters::{
    TokioProcessRunner,
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::forge::ForgeGuardError;
use std::env;

/// Return whether `domain` belongs to a forge command family that works only on GitHub.
pub const fn forge_scoped(domain: &Domain) -> bool {
    if let Domain::Issue(command) = domain {
        return !issue_verb_ported(command);
    }
    if let Domain::Epic(command) = domain {
        return !epic_verb_ported(command);
    }
    if let Domain::AuditEpic(command) = domain {
        return !audit_epic_verb_ported(command);
    }
    matches!(
        domain,
        Domain::Admission(_)
            | Domain::AnalyzeBugs(_)
            | Domain::AnalyzeIssues(_)
            | Domain::AuditRuns(_)
            | Domain::Blocker(_)
            | Domain::Clarify(_)
            | Domain::CombineIssues(_)
            | Domain::CompleteUmbrella(_)
            | Domain::Debate(_)
            | Domain::Decompose(_)
            | Domain::Deps(_)
            | Domain::Design(_)
            | Domain::Diagrams(_)
            | Domain::Difficulty(_)
            | Domain::ExecutionIssues(_)
            | Domain::FinalReport(_)
            | Domain::ForkedRepo(_)
            | Domain::Gh(_)
            | Domain::Implement(_)
            | Domain::ImplementFinalize(_)
            | Domain::LearnFromBugs(_)
            | Domain::Merge(_)
            | Domain::Oos(_)
            | Domain::Plan(_)
            | Domain::PlanReceipt(_)
            | Domain::Pr(_)
            | Domain::Push(_)
            | Domain::RejectedAnalysis(_)
            | Domain::ReportTokens(_)
            | Domain::Ship(_)
            | Domain::StallRecovery(_)
            | Domain::Tracking(_)
            | Domain::TrackingIssue(_)
            | Domain::Triage(_)
            | Domain::VoterCalibration(_)
    )
}

/// Return whether an `epic` verb is one `/epic` runs on GitLab. Conversion in
/// place, its proof, and the prepared-partition handoff stay GitHub-only.
const fn epic_verb_ported(command: &EpicCommand) -> bool {
    matches!(
        command,
        EpicCommand::MarkInFlight(_)
            | EpicCommand::RecordResolved(_)
            | EpicCommand::Wire(_)
            | EpicCommand::GitlabPrepare(_)
            | EpicCommand::GitlabCreate(_)
            | EpicCommand::GitlabSync(_)
            | EpicCommand::GitlabResume(_)
            | EpicCommand::GitlabFinish(_)
    )
}

/// Return whether an `audit-epic` verb runs on GitLab: the local artifact
/// verbs, `persist-proposal` and `apply`, which select their forge from
/// `origin`, and `gitlab-snapshot`. `snapshot` stays GitHub-only.
const fn audit_epic_verb_ported(command: &AuditEpicCommand) -> bool {
    matches!(
        command,
        AuditEpicCommand::Parse(_)
            | AuditEpicCommand::LeafIdentity(_)
            | AuditEpicCommand::ValidateLedger(_)
            | AuditEpicCommand::RemoveWorktree(_)
            | AuditEpicCommand::PersistProposal(_)
            | AuditEpicCommand::Apply(_)
            | AuditEpicCommand::GitlabSnapshot(_)
    )
}

/// Return whether an `issue` verb is one `/issue` runs, which work on GitLab.
const fn issue_verb_ported(command: &IssueCommand) -> bool {
    matches!(
        command,
        IssueCommand::AddBlockedBy(_)
            | IssueCommand::AllocateCandidates(_)
            | IssueCommand::CleanupFailed(_)
            | IssueCommand::CreateBatch(_)
            | IssueCommand::CreateOne(_)
            | IssueCommand::FetchIssueDetails(_)
            | IssueCommand::ListIssues(_)
            | IssueCommand::ParseInput(_)
            | IssueCommand::ProbeBlocker(_)
            | IssueCommand::ResolveRepo(_)
            | IssueCommand::WriteSentinel(_)
    )
}

/// Refuse a GitLab `origin` for the repository at the current directory.
///
/// A setup failure lets the command run: its GitHub client repeats the guard.
///
/// # Errors
/// Returns [`ForgeGuardError`] when `origin` is on GitLab or `LARCH_GITLAB_HOST` is malformed.
pub fn refuse_unported_forge() -> Result<(), ForgeGuardError> {
    let (Ok(working_directory), Ok(runtime)) = (env::current_dir(), LarchRuntime::new()) else {
        return Ok(());
    };
    runtime.block_on(async {
        larch_adapters::forge::refuse_unported_forge(
            &TokioProcessRunner::default(),
            &working_directory,
            &Cancellation::new(),
        )
        .await
    })
}

#[cfg(test)]
mod tests {
    use super::{forge_scoped, refuse_unported_forge};
    use crate::Cli;
    use clap::Parser;

    fn scoped(arguments: &[&str]) -> bool {
        let cli = Cli::try_parse_from(std::iter::once("larch").chain(arguments.iter().copied()))
            .unwrap_or_else(|error| panic!("{arguments:?}: {error}"));
        forge_scoped(&cli.domain)
    }

    #[test]
    fn forge_families_are_guarded_and_local_families_are_not() {
        for arguments in [
            ["issue", "state"].as_slice(),
            &["epic", "verify"],
            &["epic", "prepare"],
            &["epic", "mutate"],
            &["push", "branch"],
            &["design", "step0-parse"],
        ] {
            assert!(scoped(arguments), "{arguments:?}");
        }
        for arguments in [
            ["hook", "anti-read-poll"].as_slice(),
            &["session", "setup"],
            &["plan-block", "read", "--issue", "1", "--output", "plan.md"],
            &[
                "named-block",
                "write",
                "--marker",
                "plan",
                "--issue",
                "1",
                "--delete",
            ],
            &["progress", "statusline"],
            &["kv", "get", "--key", "KEY"],
            &["issue", "create-one"],
            &["issue", "create-batch"],
            &["issue", "list-issues"],
            &["issue", "resolve-repo"],
            &["block-issue", "add-blocked-by"],
            &["epic", "wire"],
            &["epic", "gitlab-prepare"],
            &["epic", "gitlab-create"],
            &["epic", "gitlab-sync"],
            &["epic", "gitlab-resume"],
            &["epic", "gitlab-finish"],
            &["epic", "mark-in-flight"],
            &["epic", "record-resolved"],
            &["audit-epic", "parse", "--arguments", "g&1"],
            &[
                "audit-epic",
                "apply",
                "--repository",
                "g/p",
                "--repo-root",
                "/r",
                "--root",
                "/t",
                "--snapshot",
                "/t/s",
                "--ledger",
                "/t/l",
                "--proposal",
                "/t/p",
            ],
        ] {
            assert!(!scoped(arguments), "{arguments:?}");
        }
    }

    #[test]
    fn the_guard_admits_a_repository_that_is_not_on_gitlab() {
        assert_eq!(refuse_unported_forge(), Ok(()));
    }
}
