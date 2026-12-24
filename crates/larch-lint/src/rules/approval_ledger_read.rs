//! Keep the ledgers that authorize a lift behind their checked reader (#9523).

use crate::{Finding, LintError, Repository, Rule, RuleMetadata, RuleOutput, suppression};

use super::{
    path_discovery,
    syn_helpers::{TestCode, identifiers, string_literals},
};

const NAME: &str = "approval-ledger-read";
const DESCRIPTION: &str =
    "Reject production uses of an approval ledger's file outside implement_epic::evidence";
const SUPPRESSION_TOKEN: &str = "lint-approval-ledger-read";
/// The module that reads the ledgers, and the two that hold their formats.
const OWNERS: &[&str] = &[
    "crates/larch-core/src/implement_epic/evidence.rs",
    "crates/larch-core/src/implement_epic/grants.rs",
    "crates/larch-core/src/implement_epic/operator_answers.rs",
];
/// Each ledger's path constant and file name.
const LEDGERS: &[(&str, &str)] = &[
    ("GRANTS", "grants.tsv"),
    ("GRANTED", "granted.tsv"),
    ("LIFTS", "lifts"),
    ("ANSWERED", "answered.tsv"),
    ("BOUND", "bound.tsv"),
];

pub static METADATA: RuleMetadata = RuleMetadata::new(
    NAME,
    DESCRIPTION,
    "crates/larch-lint/migration-ledger/approval-ledger-read.toml",
);

#[derive(Debug)]
pub struct ApprovalLedgerReadRule;

pub static RULE: ApprovalLedgerReadRule = ApprovalLedgerReadRule;

impl Rule for ApprovalLedgerReadRule {
    fn name(&self) -> &'static str {
        NAME
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
        let mut findings = Vec::new();
        for path in path_discovery::selected_rust_sources(repository)? {
            let text = path.as_str();
            if OWNERS.contains(&text)
                || text.starts_with("crates/larch-lint/")
                || path_discovery::is_test_path(text)
            {
                continue;
            }
            let (source, syntax) = path_discovery::read_rust_syntax(repository, path)?;
            let names = identifiers(syntax.file(), TestCode::Skip)
                .into_iter()
                .filter_map(|(line, name)| {
                    let ledger = LEDGERS.iter().find(|(constant, _)| *constant == name)?;
                    Some((line, ledger.1))
                });
            let literals = string_literals(syntax.file(), TestCode::Skip)
                .into_iter()
                .filter_map(|(line, value)| {
                    let file = value.rsplit('/').next()?;
                    let ledger = LEDGERS.iter().find(|(_, name)| *name == file)?;
                    Some((line, ledger.1))
                });
            for (line, ledger) in names.chain(literals) {
                if let Some(line) =
                    suppression::number_unless_suppressed(&source, line, SUPPRESSION_TOKEN)?
                {
                    findings.push(Finding::new(
                        text,
                        line,
                        format!(
                            "approval ledger `{ledger}` is read and written only through implement_epic::evidence::Evidence"
                        ),
                    ));
                }
            }
        }
        findings.sort();
        findings.dedup();
        Ok(RuleOutput::from_findings(findings))
    }
}

crate::register_rule!(METADATA, RULE);
