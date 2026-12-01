//! The unsupported-forge guard for command families not yet ported to GitLab.
//!
//! A family that reads or mutates forge state stops on a GitLab `origin`
//! before it runs, so no skill reaches a mutation there. The GitHub client
//! carries the same guard as a backstop for any other GitHub use. A later
//! migration issue lifts a family by removing it from [`forge_scoped`] once
//! its commands select their forge with
//! [`larch_adapters::forge::resolve_origin_forge`].

use crate::Domain;
use larch_adapters::{
    TokioProcessRunner,
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::forge::ForgeGuardError;
use std::env;

/// Return whether `domain` belongs to a forge command family that works only on GitHub.
pub const fn forge_scoped(domain: &Domain) -> bool {
    matches!(
        domain,
        Domain::Admission(_)
            | Domain::AnalyzeBugs(_)
            | Domain::AnalyzeIssues(_)
            | Domain::AuditRuns(_)
            | Domain::AuditUmbrella(_)
            | Domain::Blocker(_)
            | Domain::BlockIssue(_)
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
            | Domain::Issue(_)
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
            | Domain::Umbrella(_)
            | Domain::VoterCalibration(_)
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
            &["umbrella", "verify"],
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
        ] {
            assert!(!scoped(arguments), "{arguments:?}");
        }
    }

    #[test]
    fn the_guard_admits_a_repository_that_is_not_on_gitlab() {
        assert_eq!(refuse_unported_forge(), Ok(()));
    }
}
