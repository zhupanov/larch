//! Enforce service-adapter ownership and runtime CLI independence.
//!
//! Concrete GitHub and Google clients, arbitrary service request surfaces, and
//! the `gcloud` service CLI stay confined to `crates/larch-adapters`. Production
//! skills and scripts must not invoke `gcloud` or leak a service credential into
//! a child environment. The service inventories must name each concrete-client
//! owner so ownership never drifts away from its documentation. Runtime `gh` use
//! is confined to the core-owned typed credential lookup; see
//! `docs/github-service-inventory.md`. The GitLab client, its API roots, and the
//! `glab` CLI follow the same boundary; `docs/gitlab-service-inventory.md` holds
//! the GitLab operation matrix.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path as StdPath,
    sync::LazyLock,
};

use proc_macro2::{TokenStream, TokenTree};
use regex::Regex;
use serde::Deserialize;
use syn::{Attribute, ItemFn, ItemImpl, ItemMod, ItemUse, LitStr, Macro, UseTree, visit};
use tree_sitter::Node;

use crate::{
    Finding, LintError, PathSelector, RepoPath, Repository, Rule, RuleMetadata, RuleOutput,
    suppression,
    syntax::{FenceState, MarkdownDocument, RustSyntax, parse_bash},
};

use super::{larch_runtime_entrypoint::is_production_surface, syn_helpers};

const NAME: &str = "service-ownership";
const DESCRIPTION: &str =
    "Confine service clients, request surfaces, and CLIs to the adapter boundary";
const SUPPRESSION: &str = "lint-service-ownership";

const ADAPTERS_PREFIX: &str = "crates/larch-adapters/";
const GITHUB_INVENTORY: &str = "docs/github-service-inventory.md";
const GOOGLE_INVENTORY: &str = "docs/google-service-inventory.md";
const GITLAB_INVENTORY: &str = "docs/gitlab-service-inventory.md";
const GITLAB_ADAPTER_PREFIX: &str = "crates/larch-adapters/src/gitlab/";
const GITLAB_TESTS: &str = "crates/larch-adapters/src/gitlab/tests.rs";
const GITLAB_INVENTORY_START: &str = "<!-- gitlab-service-ownership:start -->";
const GITLAB_INVENTORY_END: &str = "<!-- gitlab-service-ownership:end -->";
const GITLAB_INVENTORY_HEADER: &str = "operation\tadapter_owner\tapi\tadapter_methods\tfake_server_tests";
const REQUIRED_GITLAB_OPERATIONS: [&str; 21] = [
    "branches",
    "ci",
    "epic-capabilities",
    "issue-links",
    "issue-notes",
    "issue-state-events",
    "issues",
    "membership",
    "merge",
    "merge-request-drafts",
    "merge-request-notes",
    "merge-request-reads",
    "merge-requests",
    "projects",
    "rebase",
    "version",
    "work-item-create",
    "work-item-hierarchy",
    "work-item-linked-items",
    "work-item-statuses",
    "work-items",
];
/// GitLab API roots. GitLab hosts are configurable, so these path roots, not a
/// fixed host name, mark a GitLab request surface.
const GITLAB_API_SURFACES: [&str; 2] = ["/api/v4", "/api/graphql"];
/// Environment credentials `glab` would prefer over its own login.
const GITLAB_GENERIC_CREDENTIALS: [&str; 3] = ["GITLAB_TOKEN", "GITLAB_ACCESS_TOKEN", "OAUTH_TOKEN"];
const COMMAND_REGISTRY: &str = "crates/larch-lint/data/command-registry.toml";
const INVENTORY_START: &str = "<!-- github-service-ownership:start -->";
const INVENTORY_END: &str = "<!-- github-service-ownership:end -->";
const INVENTORY_HEADER: &str = "operation\tadapter_owner\tcurrent_owner\tplanning_issues\timplementation_parity\tconsumer_cutover\tpython_removal\tcommands";
const CHIEF_MIGRATION_OWNER: &str = "#7687";
const REQUIRED_OPERATION_GROUPS: [&str; 10] = [
    "actions",
    "attestations",
    "comments",
    "issue-dependencies",
    "issue-sub-issues",
    "issues",
    "labels",
    "pull-requests",
    "releases",
    "repository-metadata",
];

/// Concrete HTTP and service client crates that only the adapter crate may use.
const CLIENT_CRATES: [&str; 7] = [
    "octocrab", "reqwest", "hyper", "ureq", "isahc", "surf", "curl",
];
/// Service request hosts that must not appear as string literals outside the adapter.
const SERVICE_HOSTS: [&str; 4] = [
    "api.github.com",
    "uploads.github.com",
    "githubusercontent.com",
    "googleapis.com",
];
/// Service credentials that must never enter a spawned child environment.
const CHILD_CREDENTIALS: [&str; 15] = [
    "AUTHORIZATION",
    "CLOUDSDK_AUTH_ACCESS_TOKEN",
    "CLOUDSDK_AUTH_REFRESH_TOKEN",
    "CLOUDSDK_CONFIG",
    "GH_ENTERPRISE_TOKEN",
    "LARCH_GH_TOKEN",
    "GH_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GITHUB_TOKEN",
    "GITLAB_ACCESS_TOKEN",
    "GITLAB_TOKEN",
    "OAUTH_TOKEN",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_API_KEY",
    "GOOGLE_OAUTH_ACCESS_TOKEN",
];

const GCLOUD_MESSAGE: &str =
    "production runtime must not invoke the gcloud CLI; use the Rust Google adapter";
const GLAB_MESSAGE: &str = "production runtime must not invoke the glab CLI; use the Rust GitLab adapter";
const RELEASE_GH_MESSAGE: &str =
    "release implementation invokes gh directly; use the typed GitHub service";
const DUPLICATE_GITLAB: &str =
    "duplicate concrete GitLab client owner; the GitLab HTTP client must be built by one adapter module";
const GENERIC_GITLAB_CREDENTIAL: &str = "GitLab service must not read GITLAB_TOKEN, GITLAB_ACCESS_TOKEN, or OAUTH_TOKEN; its only credential is the glab login";
const DUPLICATE_GITHUB: &str =
    "duplicate concrete GitHub client owner; Octocrab must be constructed by one adapter module";
const DUPLICATE_GOOGLE: &str =
    "duplicate concrete Google client owner; google-cloud-auth must be used by one adapter module";
const GRAPHQL_MESSAGE: &str = "GraphQL document appears outside crates/larch-adapters";
const GENERIC_GITHUB_CREDENTIAL: &str = "GitHub service must not read caller-supplied GH_TOKEN or GITHUB_TOKEN as a credential fallback";

static GRAPHQL: LazyLock<Regex> = LazyLock::new(|| {
    // Allow a named operation and a variable or directive preamble before the
    // selection set, so `query GetRepo($owner:String!){...}` is recognized.
    Regex::new(r"(?s)^\s*(?:query|mutation|subscription)\b[^({]*[({]")
        .expect("GraphQL operation expression is valid")
});

pub static METADATA: RuleMetadata = RuleMetadata::new(
    NAME,
    DESCRIPTION,
    "crates/larch-lint/migration-ledger/service-ownership.toml",
);

#[derive(Debug)]
pub struct ServiceOwnershipRule;

pub static RULE: ServiceOwnershipRule = ServiceOwnershipRule;

crate::register_rule!(METADATA, RULE);

impl Rule for ServiceOwnershipRule {
    fn name(&self) -> &'static str {
        NAME
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
        let mut findings = Vec::new();
        check_non_adapter_rust(repository, &mut findings)?;
        check_release_gh_processes(repository, &mut findings)?;
        let owners = check_client_owners(repository, &mut findings)?;
        check_inventory(repository, GITHUB_INVENTORY, &owners.github, &mut findings)?;
        check_inventory(repository, GOOGLE_INVENTORY, &owners.google, &mut findings)?;
        check_inventory(repository, GITLAB_INVENTORY, &owners.gitlab, &mut findings)?;
        check_github_operation_inventory(repository, &mut findings)?;
        check_gitlab_operation_inventory(repository, &mut findings)?;
        check_shell_surfaces(repository, &mut findings)?;
        findings.sort();
        findings.dedup();
        Ok(RuleOutput::from_findings(findings))
    }
}

#[derive(Debug, Deserialize)]
struct OwnershipLedger {
    #[serde(default)]
    commands: Vec<OwnershipCommand>,
}

#[derive(Debug, Deserialize)]
struct OwnershipCommand {
    domain: String,
    verb: String,
    owner: String,
    planning_issue: u64,
}

fn check_github_operation_inventory(
    repository: &Repository,
    findings: &mut Vec<Finding>,
) -> Result<(), LintError> {
    let inventory_path = RepoPath::from_trusted(GITHUB_INVENTORY);
    if repository.paths().binary_search(&inventory_path).is_err() {
        return Ok(());
    }
    let content = repository.read_utf8(&inventory_path)?;
    let lines: Vec<&str> = content.lines().collect();
    let Some(start) = lines.iter().position(|line| line.trim() == INVENTORY_START) else {
        findings.push(Finding::new(
            GITHUB_INVENTORY,
            1,
            "GitHub service ownership matrix is missing",
        ));
        return Ok(());
    };
    let Some(relative_end) = lines[start + 1..]
        .iter()
        .position(|line| line.trim() == INVENTORY_END)
    else {
        findings.push(Finding::new(
            GITHUB_INVENTORY,
            to_u32(start + 1),
            "GitHub service ownership matrix is unterminated",
        ));
        return Ok(());
    };
    let end = start + 1 + relative_end;
    let ledger = read_ownership_commands(repository)?;
    let mut rows = BTreeSet::new();
    let mut saw_header = false;
    for (index, raw) in lines[start + 1..end].iter().enumerate() {
        let line_number = start + index + 2;
        let line = raw.trim();
        if line.is_empty() || line.starts_with("```") {
            continue;
        }
        if !saw_header {
            saw_header = true;
            if line != INVENTORY_HEADER {
                findings.push(Finding::new(
                    GITHUB_INVENTORY,
                    to_u32(line_number),
                    "GitHub service ownership matrix has an invalid header",
                ));
            }
            continue;
        }
        let columns: Vec<&str> = raw.split('\t').collect();
        if columns.len() != 8 {
            findings.push(Finding::new(
                GITHUB_INVENTORY,
                to_u32(line_number),
                "GitHub service ownership row must contain exactly eight tab-separated fields",
            ));
            continue;
        }
        let operation = columns[0].trim();
        if !rows.insert(operation.to_owned()) {
            findings.push(Finding::new(
                GITHUB_INVENTORY,
                to_u32(line_number),
                format!("duplicate GitHub service operation owner `{operation}`"),
            ));
        }
        validate_operation_row(repository, &ledger, &columns, line_number, findings);
    }
    if !saw_header {
        findings.push(Finding::new(
            GITHUB_INVENTORY,
            to_u32(start + 1),
            "GitHub service ownership matrix is empty",
        ));
    }
    for required in REQUIRED_OPERATION_GROUPS {
        if !rows.contains(required) {
            findings.push(Finding::new(
                GITHUB_INVENTORY,
                to_u32(start + 1),
                format!(
                    "GitHub service operation `{required}` is missing from the ownership matrix"
                ),
            ));
        }
    }
    Ok(())
}

/// Return GitHub-service rows that still leave one planning issue incomplete.
///
/// Sibling closure guards consume this bounded projection instead of scanning
/// Markdown substrings. The matrix markers, header, tab grammar, and phase
/// columns remain defined by this module's canonical service-inventory owner.
pub(super) fn unresolved_github_service_operations_for_issue(
    repository: &Repository,
    issue: u64,
) -> Result<Vec<(String, u32)>, LintError> {
    let inventory_path = RepoPath::from_trusted(GITHUB_INVENTORY);
    if repository.paths().binary_search(&inventory_path).is_err() {
        return Err(LintError::new(format!(
            "{GITHUB_INVENTORY}: required GitHub service ownership matrix is missing"
        )));
    }
    let content = repository.read_utf8(&inventory_path)?;
    let lines: Vec<&str> = content.lines().collect();
    let start = lines
        .iter()
        .position(|line| line.trim() == INVENTORY_START)
        .ok_or_else(|| LintError::new(format!("{GITHUB_INVENTORY}: missing {INVENTORY_START}")))?;
    let relative_end = lines[start + 1..]
        .iter()
        .position(|line| line.trim() == INVENTORY_END)
        .ok_or_else(|| LintError::new(format!("{GITHUB_INVENTORY}: missing {INVENTORY_END}")))?;
    let end = start + 1 + relative_end;
    let mut header_seen = false;
    let mut unresolved = Vec::new();
    for (index, raw) in lines[start + 1..end].iter().enumerate() {
        let line_number = start + index + 2;
        let line = raw.trim();
        if line.is_empty() || line.starts_with("```") {
            continue;
        }
        if !header_seen {
            header_seen = true;
            if line != INVENTORY_HEADER {
                return Err(LintError::new(format!(
                    "{GITHUB_INVENTORY}: invalid GitHub service ownership header"
                )));
            }
            continue;
        }
        let columns: Vec<&str> = raw.split('\t').collect();
        if columns.len() != 8 {
            return Err(LintError::new(format!(
                "{GITHUB_INVENTORY}:{line_number}: GitHub service ownership row must contain exactly eight tab-separated fields"
            )));
        }
        let planning_issues = columns[3]
            .split(',')
            .map(|value| {
                value
                    .trim()
                    .strip_prefix('#')
                    .and_then(|value| value.parse::<u64>().ok())
                    .ok_or_else(|| {
                        LintError::new(format!(
                            "{GITHUB_INVENTORY}:{line_number}: invalid planning issue reference"
                        ))
                    })
            })
            .collect::<Result<BTreeSet<_>, _>>()?;
        if !planning_issues.contains(&issue) {
            continue;
        }
        let complete = (columns[2].trim() == "rust"
            && columns[4].trim() == "complete"
            && columns[5].trim() == "complete"
            && columns[6].trim() == "complete")
            || (columns[2].trim() == "retired"
                && columns[4].trim() == "not-applicable"
                && columns[5].trim() == "complete"
                && columns[6].trim() == "complete");
        if !complete {
            unresolved.push((columns[0].trim().to_owned(), to_u32(line_number)));
        }
    }
    if !header_seen {
        return Err(LintError::new(format!(
            "{GITHUB_INVENTORY}: GitHub service ownership matrix is empty"
        )));
    }
    Ok(unresolved)
}

fn read_ownership_commands(
    repository: &Repository,
) -> Result<BTreeMap<String, OwnershipCommand>, LintError> {
    let path = RepoPath::from_trusted(COMMAND_REGISTRY);
    let content = repository.read_utf8(&path)?;
    let ledger: OwnershipLedger = toml::from_str(&content)
        .map_err(|error| LintError::new(format!("{COMMAND_REGISTRY}: invalid TOML: {error}")))?;
    Ok(ledger
        .commands
        .into_iter()
        .map(|command| (format!("{} {}", command.domain, command.verb), command))
        .collect())
}

fn validate_operation_row(
    repository: &Repository,
    ledger: &BTreeMap<String, OwnershipCommand>,
    columns: &[&str],
    line_number: usize,
    findings: &mut Vec<Finding>,
) {
    let operation = columns[0].trim();
    let adapter = columns[1].trim();
    let owner = columns[2].trim();
    let planning_issues = columns[3].trim();
    let parity = columns[4].trim();
    let cutover = columns[5].trim();
    let removal = columns[6].trim();
    let selectors = columns[7].trim();
    if operation.is_empty()
        || !operation
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        inventory_finding(
            line_number,
            "GitHub service operation key is invalid",
            findings,
        );
    }
    let adapter_path = RepoPath::from_trusted(adapter);
    if !adapter.starts_with(ADAPTERS_PREFIX)
        || repository.paths().binary_search(&adapter_path).is_err()
    {
        inventory_finding(
            line_number,
            format!("GitHub service adapter owner `{adapter}` is not a tracked adapter path"),
            findings,
        );
    }
    if !matches!(owner, "rust" | "retired") {
        inventory_finding(
            line_number,
            "GitHub service current owner is invalid",
            findings,
        );
    }
    let issues: BTreeSet<u64> = planning_issues
        .split(',')
        .filter_map(|value| value.strip_prefix('#')?.parse().ok())
        .collect();
    if issues.is_empty()
        || issues.len() != planning_issues.split(',').count()
        || planning_issues
            .split(',')
            .any(|value| value == CHIEF_MIGRATION_OWNER)
    {
        inventory_finding(
            line_number,
            "GitHub service planning owner must name concrete issues and must not delegate to #7687",
            findings,
        );
    }
    let expected_phases = match owner {
        "rust" => Some(("complete", "complete", "complete")),
        "retired" => Some(("not-applicable", "complete", "complete")),
        _ => None,
    };
    if expected_phases != Some((parity, cutover, removal))
    {
        inventory_finding(
            line_number,
            "GitHub service migration state is invalid",
            findings,
        );
    }
    let (commands, unknown_selectors) = expand_inventory_selectors(selectors, ledger);
    for selector in unknown_selectors {
        inventory_finding(
            line_number,
            format!("GitHub service ownership row names unknown command selector `{selector}`"),
            findings,
        );
    }
    if commands.is_empty() {
        inventory_finding(
            line_number,
            "GitHub service ownership row names no production command",
            findings,
        );
        return;
    }
    for command in commands {
        if command.owner != owner || !issues.contains(&command.planning_issue)
        {
            inventory_finding(
                line_number,
                format!(
                    "GitHub service ownership row falsely claims migration state for {} {}",
                    command.domain, command.verb
                ),
                findings,
            );
        }
    }
}

fn expand_inventory_selectors<'a>(
    selectors: &str,
    ledger: &'a BTreeMap<String, OwnershipCommand>,
) -> (Vec<&'a OwnershipCommand>, Vec<String>) {
    let mut selected = BTreeMap::new();
    let mut unknown = Vec::new();
    for selector in selectors.split(',').map(str::trim) {
        if let Some(domain) = selector.strip_suffix(" *") {
            let prefix = format!("{domain} ");
            let before = selected.len();
            for (key, command) in ledger {
                if key.starts_with(&prefix) {
                    let _ = selected.insert(key.as_str(), command);
                }
            }
            if selected.len() == before {
                unknown.push(selector.to_owned());
            }
        } else if let Some(command) = ledger.get(selector) {
            let _ = selected.insert(selector, command);
        } else {
            unknown.push(selector.to_owned());
        }
    }
    (selected.into_values().collect(), unknown)
}

fn inventory_finding(line_number: usize, message: impl Into<String>, findings: &mut Vec<Finding>) {
    findings.push(Finding::new(GITHUB_INVENTORY, to_u32(line_number), message));
}

/// Check the GitLab operation matrix: each row names a tracked GitLab adapter
/// file, the API it uses, adapter methods that file defines, and fake-server
/// tests that exist, and every required operation group has a row.
fn check_gitlab_operation_inventory(
    repository: &Repository,
    findings: &mut Vec<Finding>,
) -> Result<(), LintError> {
    let inventory_path = RepoPath::from_trusted(GITLAB_INVENTORY);
    if repository.paths().binary_search(&inventory_path).is_err() {
        return Ok(());
    }
    let content = repository.read_utf8(&inventory_path)?;
    let lines: Vec<&str> = content.lines().collect();
    let gitlab_finding =
        |line: usize, message: String| Finding::new(GITLAB_INVENTORY, to_u32(line), message);
    let Some(start) = lines
        .iter()
        .position(|line| line.trim() == GITLAB_INVENTORY_START)
    else {
        findings.push(gitlab_finding(1, "GitLab service ownership matrix is missing".to_owned()));
        return Ok(());
    };
    let Some(end) = lines[start + 1..]
        .iter()
        .position(|line| line.trim() == GITLAB_INVENTORY_END)
        .map(|relative| start + 1 + relative)
    else {
        findings.push(gitlab_finding(
            start + 1,
            "GitLab service ownership matrix is unterminated".to_owned(),
        ));
        return Ok(());
    };
    let tests = read_optional(repository, GITLAB_TESTS)?;
    let mut rows = BTreeSet::new();
    let mut saw_header = false;
    for (index, raw) in lines[start + 1..end].iter().enumerate() {
        let line_number = start + index + 2;
        if raw.trim().is_empty() || raw.trim().starts_with("```") {
            continue;
        }
        if !saw_header {
            saw_header = true;
            if raw.trim() != GITLAB_INVENTORY_HEADER {
                findings.push(gitlab_finding(
                    line_number,
                    "GitLab service ownership matrix has an invalid header".to_owned(),
                ));
            }
            continue;
        }
        let columns: Vec<&str> = raw.split('\t').map(str::trim).collect();
        if columns.len() != 5 {
            findings.push(gitlab_finding(
                line_number,
                "GitLab service ownership row must contain exactly five tab-separated fields"
                    .to_owned(),
            ));
            continue;
        }
        if !rows.insert(columns[0].to_owned()) {
            findings.push(gitlab_finding(
                line_number,
                format!("duplicate GitLab service operation `{}`", columns[0]),
            ));
        }
        for message in gitlab_row_problems(repository, &columns, tests.as_deref())? {
            findings.push(gitlab_finding(line_number, message));
        }
    }
    for required in REQUIRED_GITLAB_OPERATIONS {
        if !rows.contains(required) {
            findings.push(gitlab_finding(
                start + 1,
                format!("GitLab service operation `{required}` is missing from the ownership matrix"),
            ));
        }
    }
    Ok(())
}

fn read_optional(
    repository: &Repository,
    path: &str,
) -> Result<Option<std::sync::Arc<str>>, LintError> {
    let path = RepoPath::from_trusted(path);
    if repository.paths().binary_search(&path).is_err() {
        return Ok(None);
    }
    repository.read_utf8(&path).map(Some)
}

fn gitlab_row_problems(
    repository: &Repository,
    columns: &[&str],
    tests: Option<&str>,
) -> Result<Vec<String>, LintError> {
    let [operation, adapter, api, methods, test_names] = columns else {
        return Ok(Vec::new());
    };
    let mut problems = Vec::new();
    if operation.is_empty()
        || !operation
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        problems.push("GitLab service operation key is invalid".to_owned());
    }
    if !matches!(*api, "rest" | "graphql") {
        problems.push(format!("GitLab service API `{api}` must be rest or graphql"));
    }
    let Some(source) = adapter
        .starts_with(GITLAB_ADAPTER_PREFIX)
        .then(|| read_optional(repository, adapter))
        .transpose()?
        .flatten()
    else {
        problems.push(format!(
            "GitLab service adapter owner `{adapter}` is not a tracked GitLab adapter path"
        ));
        return Ok(problems);
    };
    for method in methods.split(',').map(str::trim) {
        if method.is_empty() || !source.contains(&format!("pub async fn {method}(")) {
            problems.push(format!(
                "GitLab service adapter method `{method}` is not defined in {adapter}"
            ));
        }
    }
    for test in test_names.split(',').map(str::trim) {
        if test.is_empty() || !tests.is_some_and(|tests| tests.contains(&format!("fn {test}("))) {
            problems.push(format!(
                "GitLab fake-server test `{test}` is not defined in {GITLAB_TESTS}"
            ));
        }
    }
    Ok(problems)
}

// ---------------------------------------------------------------------------
// Checks A and B: concrete clients and request surfaces outside the adapter.
// ---------------------------------------------------------------------------

fn check_non_adapter_rust(
    repository: &Repository,
    findings: &mut Vec<Finding>,
) -> Result<(), LintError> {
    let selector = PathSelector::new(
        &["crates/*/src/*.rs", "crates/*/src/**/*.rs"],
        &["crates/larch-adapters/**", "crates/larch-lint/**"],
    )?;
    for path in selector.select(repository) {
        let source = repository.read_utf8(path)?;
        let syntax = RustSyntax::parse(path.as_str(), &source)?;
        let mut visitor = BoundaryVisitor::default();
        visit::Visit::visit_file(&mut visitor, syntax.file());
        visitor.hits.sort();
        visitor.hits.dedup();
        for (line, message) in visitor.hits {
            if suppression::number_unless_suppressed(&source, line, SUPPRESSION)?.is_none() {
                continue;
            }
            findings.push(Finding::new(path.as_str(), to_u32(line), message));
        }
    }
    Ok(())
}

/// Reject a `gh` program name in the release and upgrade code, commands and
/// adapters alike. The literal is the evidence, so naming the program through a
/// constant or a wrapper does not hide it.
fn check_release_gh_processes(
    repository: &Repository,
    findings: &mut Vec<Finding>,
) -> Result<(), LintError> {
    let selector = PathSelector::new(
        &[
            "crates/larch-cli/src/release*.rs",
            "crates/larch-cli/src/release*/**",
            "crates/larch-cli/src/upgrade*.rs",
            "crates/larch-cli/src/upgrade*/**",
            "crates/larch-adapters/src/upgrade*.rs",
            "crates/larch-adapters/src/upgrade*/**",
            "crates/larch-adapters/src/github/release*.rs",
            "crates/larch-adapters/src/github/release*/**",
        ],
        &[],
    )?;
    for path in selector.select(repository) {
        if extension(path.as_str()) != Some("rs") {
            continue;
        }
        let source = repository.read_utf8(path)?;
        let syntax = RustSyntax::parse(path.as_str(), &source)?;
        let mut visitor = GhProgramVisitor::default();
        visit::Visit::visit_file(&mut visitor, syntax.file());
        for line in visitor.lines {
            findings.push(Finding::new(path.as_str(), to_u32(line), RELEASE_GH_MESSAGE));
        }
    }
    Ok(())
}

#[derive(Default)]
struct GhProgramVisitor {
    lines: BTreeSet<usize>,
}

impl GhProgramVisitor {
    fn check(&mut self, line: usize, value: &str) {
        // A shell string (`gh release view`) starts with the program too.
        let program = value.split_whitespace().next().unwrap_or_default();
        if program_basename(program) == "gh" {
            let _ = self.lines.insert(line);
        }
    }
}

impl<'ast> visit::Visit<'ast> for GhProgramVisitor {
    fn visit_attribute(&mut self, _attribute: &'ast Attribute) {}

    fn visit_lit_str(&mut self, literal: &'ast LitStr) {
        self.check(literal.span().start().line, &literal.value());
    }

    fn visit_macro(&mut self, macro_call: &'ast Macro) {
        let mut strings = Vec::new();
        scan_macro_tokens(&macro_call.tokens, &mut strings, &mut Vec::new());
        for (line, value) in strings {
            self.check(line, &value);
        }
    }
}

#[derive(Default)]
struct BoundaryVisitor {
    hits: Vec<(usize, String)>,
}

impl BoundaryVisitor {
    fn check_string(&mut self, line: usize, value: &str) {
        if let Some(host) = SERVICE_HOSTS.iter().find(|host| value.contains(**host)) {
            self.hits.push((
                line,
                format!("service request host `{host}` appears outside {ADAPTERS_PREFIX}"),
            ));
        } else if let Some(root) = GITLAB_API_SURFACES.iter().find(|root| value.contains(**root)) {
            self.hits.push((
                line,
                format!("GitLab API surface `{root}` appears outside {ADAPTERS_PREFIX}"),
            ));
        } else if is_graphql_document(value) {
            self.hits.push((line, GRAPHQL_MESSAGE.to_owned()));
        }
    }
}

impl<'ast> visit::Visit<'ast> for BoundaryVisitor {
    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        let mut roots = Vec::new();
        use_roots(&item.tree, &mut roots);
        for (root, line) in roots {
            if let Some(client) = client_crate(&root) {
                self.hits.push((line, client_message(&client)));
            }
        }
        visit::visit_item_use(self, item);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        // A bare single-segment path can be a local variable named like a crate;
        // only a qualified `crate::item` path proves a concrete client is in use.
        if path.segments.len() >= 2
            && let Some(segment) = path.segments.first()
            && let Some(client) = client_crate(&segment.ident.to_string())
        {
            self.hits
                .push((segment.ident.span().start().line, client_message(&client)));
        }
        visit::visit_path(self, path);
    }

    fn visit_lit_str(&mut self, literal: &'ast LitStr) {
        self.check_string(literal.span().start().line, &literal.value());
        visit::visit_lit_str(self, literal);
    }

    // Attribute literals are documentation and configuration (`#[doc = "…"]`,
    // `#[path = "…"]`), never a service request surface. A doc comment that
    // names a host or GraphQL fragment must not be flagged.
    fn visit_attribute(&mut self, _attribute: &'ast Attribute) {}

    fn visit_macro(&mut self, macro_call: &'ast Macro) {
        let mut strings = Vec::new();
        let mut clients = Vec::new();
        scan_macro_tokens(&macro_call.tokens, &mut strings, &mut clients);
        for (line, value) in strings {
            self.check_string(line, &value);
        }
        for (line, client) in clients {
            self.hits.push((line, client_message(&client)));
        }
        visit::visit_macro(self, macro_call);
    }
}

fn client_crate(name: &str) -> Option<String> {
    if CLIENT_CRATES.contains(&name) || name.starts_with("google_cloud_") {
        Some(name.replace('_', "-"))
    } else {
        None
    }
}

fn client_message(client: &str) -> String {
    format!("concrete service client `{client}` is used outside {ADAPTERS_PREFIX}")
}

fn is_graphql_document(value: &str) -> bool {
    // A GraphQL variable (`$name`) is the precise signal that separates an
    // operation document from prose that merely opens with the keyword.
    GRAPHQL.is_match(value) && value.contains('$') && value.contains('}')
}

fn use_roots(tree: &UseTree, roots: &mut Vec<(String, usize)>) {
    match tree {
        UseTree::Path(path) => roots.push((path.ident.to_string(), path.ident.span().start().line)),
        UseTree::Name(name) => roots.push((name.ident.to_string(), name.ident.span().start().line)),
        UseTree::Rename(rename) => {
            roots.push((rename.ident.to_string(), rename.ident.span().start().line));
        }
        UseTree::Group(group) => {
            for item in &group.items {
                use_roots(item, roots);
            }
        }
        UseTree::Glob(_) => {}
    }
}

fn scan_macro_tokens(
    tokens: &TokenStream,
    strings: &mut Vec<(usize, String)>,
    clients: &mut Vec<(usize, String)>,
) {
    let trees: Vec<TokenTree> = tokens.clone().into_iter().collect();
    for (index, tree) in trees.iter().enumerate() {
        match tree {
            TokenTree::Literal(literal) => {
                if let Ok(parsed) = syn::parse_str::<LitStr>(&literal.to_string()) {
                    strings.push((literal.span().start().line, parsed.value()));
                }
            }
            TokenTree::Ident(ident) => {
                // A client crate used inside a macro body (`lazy_static! { …
                // octocrab::Octocrab … }`) shows up as an ident before a `::`.
                if let Some(client) = client_crate(&ident.to_string())
                    && matches!(trees.get(index + 1), Some(TokenTree::Punct(punct)) if punct.as_char() == ':')
                {
                    clients.push((ident.span().start().line, client));
                }
            }
            TokenTree::Group(group) => scan_macro_tokens(&group.stream(), strings, clients),
            TokenTree::Punct(_) => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Check C: one concrete-client owner per service inside the adapter crate.
// ---------------------------------------------------------------------------

/// Concrete-client owner paths per service.
struct ClientOwners {
    github: Vec<String>,
    google: Vec<String>,
    gitlab: Vec<String>,
}

fn check_client_owners(
    repository: &Repository,
    findings: &mut Vec<Finding>,
) -> Result<ClientOwners, LintError> {
    let selector = PathSelector::new(
        &[
            "crates/larch-adapters/src/*.rs",
            "crates/larch-adapters/src/**/*.rs",
        ],
        &[],
    )?;
    let mut github = Vec::new();
    let mut google = Vec::new();
    let mut gitlab = Vec::new();
    for path in selector.select(repository) {
        let source = repository.read_utf8(path)?;
        let syntax = RustSyntax::parse(path.as_str(), &source)?;
        let mut visitor = OwnerVisitor::default();
        visit::Visit::visit_file(&mut visitor, syntax.file());
        if let Some(line) = visitor.octocrab {
            github.push((path.as_str().to_owned(), line));
        }
        if let Some(line) = visitor.google {
            google.push((path.as_str().to_owned(), line));
        }
        if let (true, Some(line)) = (visitor.reqwest_client, visitor.gitlab_api_root) {
            gitlab.push((path.as_str().to_owned(), line));
        }
        if path.as_str().starts_with(GITLAB_ADAPTER_PREFIX) {
            for line in visitor.generic_gitlab_credentials {
                findings.push(Finding::new(
                    path.as_str(),
                    to_u32(line),
                    GENERIC_GITLAB_CREDENTIAL,
                ));
            }
        }
        if path
            .as_str()
            .starts_with("crates/larch-adapters/src/github")
        {
            for line in visitor.generic_github_credentials {
                findings.push(Finding::new(
                    path.as_str(),
                    to_u32(line),
                    GENERIC_GITHUB_CREDENTIAL,
                ));
            }
        }
    }
    if github.len() > 1 {
        for (path, line) in &github {
            findings.push(Finding::new(path, to_u32(*line), DUPLICATE_GITHUB));
        }
    }
    if google.len() > 1 {
        for (path, line) in &google {
            findings.push(Finding::new(path, to_u32(*line), DUPLICATE_GOOGLE));
        }
    }
    if gitlab.len() > 1 {
        for (path, line) in &gitlab {
            findings.push(Finding::new(path, to_u32(*line), DUPLICATE_GITLAB));
        }
    }
    let paths = |owners: Vec<(String, usize)>| owners.into_iter().map(|(path, _)| path).collect();
    Ok(ClientOwners {
        github: paths(github),
        google: paths(google),
        gitlab: paths(gitlab),
    })
}

#[derive(Default)]
struct OwnerVisitor {
    octocrab: Option<usize>,
    google: Option<usize>,
    generic_github_credentials: Vec<usize>,
    reqwest_client: bool,
    gitlab_api_root: Option<usize>,
    generic_gitlab_credentials: Vec<usize>,
}

impl<'ast> visit::Visit<'ast> for OwnerVisitor {
    fn visit_item_mod(&mut self, item: &'ast ItemMod) {
        // Construction inside a `#[cfg(test)]` module builds a fake client, not
        // the production owner, so it does not create a second owner.
        if syn_helpers::has_cfg_test(&item.attrs) {
            return;
        }
        visit::visit_item_mod(self, item);
    }

    fn visit_item_fn(&mut self, item: &'ast ItemFn) {
        if syn_helpers::has_cfg_test(&item.attrs) {
            return;
        }
        visit::visit_item_fn(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast ItemImpl) {
        if syn_helpers::has_cfg_test(&item.attrs) {
            return;
        }
        visit::visit_item_impl(self, item);
    }

    fn visit_attribute(&mut self, _attribute: &'ast Attribute) {}

    fn visit_lit_str(&mut self, literal: &'ast LitStr) {
        let value = literal.value();
        let line = literal.span().start().line;
        if GITLAB_API_SURFACES.iter().any(|root| value.contains(root)) {
            let _ = self.gitlab_api_root.get_or_insert(line);
        }
        if GITLAB_GENERIC_CREDENTIALS.contains(&value.as_str()) {
            self.generic_gitlab_credentials.push(line);
        }
        visit::visit_lit_str(self, literal);
    }

    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        let mut roots = Vec::new();
        use_roots(&item.tree, &mut roots);
        if let Some((_, line)) = roots.iter().find(|(root, _)| root == "google_cloud_auth") {
            let _ = self.google.get_or_insert(*line);
        }
        visit::visit_item_use(self, item);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        if let Some(line) = octocrab_builder_line(path) {
            let _ = self.octocrab.get_or_insert(line);
        }
        if path
            .segments
            .iter()
            .any(|segment| segment.ident == "google_cloud_auth")
            && let Some(segment) = path.segments.first()
        {
            let _ = self
                .google
                .get_or_insert_with(|| segment.ident.span().start().line);
        }
        if path.segments.iter().any(|segment| {
            matches!(
                segment.ident.to_string().as_str(),
                "GH_TOKEN" | "GITHUB_TOKEN"
            )
        }) && let Some(segment) = path.segments.last()
        {
            self.generic_github_credentials
                .push(segment.ident.span().start().line);
        }
        if let Some(segment) = path.segments.iter().find(|segment| {
            GITLAB_GENERIC_CREDENTIALS.contains(&segment.ident.to_string().as_str())
        }) {
            self.generic_gitlab_credentials
                .push(segment.ident.span().start().line);
        }
        if reqwest_builder(path) {
            self.reqwest_client = true;
        }
        visit::visit_path(self, path);
    }
}

/// Return whether a path builds a concrete `reqwest` client.
fn reqwest_builder(path: &syn::Path) -> bool {
    let idents: Vec<String> = path
        .segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect();
    idents.first().is_some_and(|first| first == "reqwest")
        && idents
            .windows(2)
            .any(|pair| matches!(pair[0].as_str(), "Client" | "ClientBuilder") && pair[1] == "builder")
}

fn octocrab_builder_line(path: &syn::Path) -> Option<usize> {
    let idents: Vec<String> = path
        .segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect();
    let constructs = idents
        .windows(2)
        .any(|pair| pair[0] == "Octocrab" && pair[1] == "builder")
        || idents.iter().any(|ident| ident == "OctocrabBuilder");
    constructs.then(|| {
        path.segments
            .first()
            .map_or(0, |segment| segment.ident.span().start().line)
    })
}

// ---------------------------------------------------------------------------
// Check D: the service inventories name each concrete-client owner.
// ---------------------------------------------------------------------------

fn check_inventory(
    repository: &Repository,
    inventory: &str,
    owners: &[String],
    findings: &mut Vec<Finding>,
) -> Result<(), LintError> {
    if owners.is_empty() {
        return Ok(());
    }
    let path = RepoPath::from_trusted(inventory);
    if repository.paths().binary_search(&path).is_err() {
        findings.push(Finding::new(
            inventory,
            1,
            format!("{inventory} is missing but a concrete service client owner exists"),
        ));
        return Ok(());
    }
    let content = repository.read_utf8(&path)?;
    for owner in owners {
        if !content.contains(owner.as_str()) {
            findings.push(Finding::new(
                inventory,
                1,
                format!("{inventory} does not name the concrete service client owner {owner}"),
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Check E: gcloud and credential child-environments in production shell.
// ---------------------------------------------------------------------------

fn check_shell_surfaces(
    repository: &Repository,
    findings: &mut Vec<Finding>,
) -> Result<(), LintError> {
    for path in repository.paths() {
        let path_text = path.as_str();
        if !is_production_surface(path_text) {
            continue;
        }
        let source = repository.read_utf8(path)?;
        match extension(path_text) {
            Some("sh") => scan_shell(path_text, &source, 0, findings)?,
            Some("md") => {
                for (offset, block) in bash_fence_blocks(&source) {
                    scan_shell(path_text, &block, offset, findings)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn scan_shell(
    path: &str,
    source: &str,
    offset: usize,
    findings: &mut Vec<Finding>,
) -> Result<(), LintError> {
    let tree = parse_bash(source)?;
    let mut hits = Vec::new();
    collect_shell_hits(tree.root_node(), source, &mut hits);
    hits.sort();
    hits.dedup();
    for (row, message) in hits {
        let line_text = source.lines().nth(row).unwrap_or("");
        if suppression::reason(line_text, SUPPRESSION)?.is_some() {
            continue;
        }
        findings.push(Finding::new(path, to_u32(row + offset + 1), message));
    }
    Ok(())
}

fn collect_shell_hits(node: Node<'_>, source: &str, hits: &mut Vec<(usize, String)>) {
    match node.kind() {
        "command" => {
            if let Some(name) = node.child_by_field_name("name") {
                let program = program_basename(node_text(name, source));
                if let Some(message) = forbidden_cli(&program) {
                    hits.push((name.start_position().row, message.to_owned()));
                } else if EXEC_WRAPPERS.contains(&program.as_str())
                    && let Some(wrapped) = wrapped_executable(node, source)
                    && let Some(message) =
                        forbidden_cli(&program_basename(node_text(wrapped, source)))
                {
                    hits.push((wrapped.start_position().row, message.to_owned()));
                }
                if program == "env" {
                    let mut cursor = node.walk();
                    for argument in node.children_by_field_name("argument", &mut cursor) {
                        if let Some(credential) =
                            credential_in_assignment(node_text(argument, source))
                        {
                            hits.push((
                                argument.start_position().row,
                                credential_message(&credential),
                            ));
                        }
                    }
                }
            }
        }
        "variable_assignment" => {
            if let Some(name) = node.child_by_field_name("name") {
                let variable = node_text(name, source);
                if is_child_credential(variable) {
                    hits.push((name.start_position().row, credential_message(variable)));
                }
            }
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_shell_hits(child, source, hits);
    }
}

/// Service CLIs production shell must never run.
fn forbidden_cli(program: &str) -> Option<&'static str> {
    match program {
        "gcloud" => Some(GCLOUD_MESSAGE),
        "glab" => Some(GLAB_MESSAGE),
        _ => None,
    }
}

fn credential_in_assignment(word: &str) -> Option<String> {
    let equals = word.find('=')?;
    let name = &word[..equals];
    is_child_credential(name).then(|| name.to_owned())
}

fn is_child_credential(name: &str) -> bool {
    CHILD_CREDENTIALS.contains(&name)
        || name.ends_with("_ACCESS_TOKEN")
        || name.ends_with("_REFRESH_TOKEN")
}

/// Process launchers whose real executable is the first non-option argument, so
/// `sudo gcloud …` and `env FOO=bar gcloud …` do not evade the CLI check.
const EXEC_WRAPPERS: [&str; 6] = ["sudo", "command", "env", "exec", "nohup", "xargs"];

fn wrapped_executable<'tree>(command: Node<'tree>, source: &str) -> Option<Node<'tree>> {
    let mut cursor = command.walk();
    command
        .children_by_field_name("argument", &mut cursor)
        .find(|argument| {
            let text = node_text(*argument, source);
            !text.starts_with('-') && !is_assignment_word(text)
        })
}

fn is_assignment_word(word: &str) -> bool {
    let mut saw_name = false;
    for character in word.chars() {
        if character == '=' {
            return saw_name;
        }
        if character == '_' || character.is_ascii_alphanumeric() {
            saw_name = true;
        } else {
            return false;
        }
    }
    false
}

fn credential_message(credential: &str) -> String {
    format!("service credential {credential} must not enter a child environment")
}

fn bash_fence_blocks(source: &str) -> Vec<(usize, String)> {
    let mut blocks = Vec::new();
    let mut current: Option<(usize, String)> = None;
    for line in MarkdownDocument::new(source).lines() {
        let executable = matches!(
            line.fence_state(),
            FenceState::Inside { language: Some(language) } if is_bash_language(language)
        ) && !line.is_fence_boundary();
        if executable {
            let entry =
                current.get_or_insert_with(|| (line.number().saturating_sub(1), String::new()));
            entry.1.push_str(line.text());
            entry.1.push('\n');
        } else if let Some(block) = current.take() {
            blocks.push(block);
        }
    }
    if let Some(block) = current.take() {
        blocks.push(block);
    }
    blocks
}

fn is_bash_language(language: &str) -> bool {
    matches!(
        language.to_ascii_lowercase().as_str(),
        "bash" | "sh" | "shell"
    )
}

fn program_basename(raw: &str) -> String {
    raw.trim_matches(['"', '\''])
        .rsplit('/')
        .next()
        .unwrap_or(raw)
        .to_owned()
}

fn node_text<'source>(node: Node<'_>, source: &'source str) -> &'source str {
    source.get(node.byte_range()).unwrap_or("")
}

fn extension(path: &str) -> Option<&str> {
    StdPath::new(path).extension()?.to_str()
}

fn to_u32(line: usize) -> u32 {
    u32::try_from(line).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::{
        GITHUB_INVENTORY, GITLAB_INVENTORY, GITLAB_INVENTORY_END, GITLAB_INVENTORY_HEADER,
        GITLAB_INVENTORY_START, GITLAB_TESTS, INVENTORY_END, INVENTORY_HEADER, INVENTORY_START,
        REQUIRED_GITLAB_OPERATIONS, RULE, check_gitlab_operation_inventory, client_crate,
        is_graphql_document, program_basename, unresolved_github_service_operations_for_issue,
    };
    use crate::{Git, LintError, Repository, Rule};
    use std::path::{Path, PathBuf};

    struct Fixture {
        _temporary: tempfile::TempDir,
        repository: Repository,
    }

    struct FakeGit {
        root: PathBuf,
        stream: Vec<u8>,
    }

    impl Git for FakeGit {
        fn repository_root(&self, _cwd: &Path) -> Result<PathBuf, LintError> {
            Ok(self.root.clone())
        }

        fn tracked_paths(&self, _root: &Path) -> Result<Vec<u8>, LintError> {
            Ok(self.stream.clone())
        }
    }

    fn repository_with(files: &[(&str, &str)]) -> Fixture {
        let temporary = tempfile::tempdir().expect("tempdir");
        let mut stream = Vec::new();
        for (relative, contents) in files {
            let path = temporary.path().join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("parents");
            }
            std::fs::write(&path, contents).expect("write");
            stream.extend(relative.as_bytes());
            stream.push(0);
        }
        let repository = Repository::discover(
            &FakeGit {
                root: temporary.path().to_path_buf(),
                stream,
            },
            temporary.path(),
        )
        .expect("repository");
        Fixture {
            _temporary: temporary,
            repository,
        }
    }

    fn inventory(rows: &str) -> String {
        format!("{INVENTORY_START}\n{INVENTORY_HEADER}\n{rows}{INVENTORY_END}\n")
    }

    #[test]
    fn client_crate_matches_concrete_clients_and_google_families() {
        assert_eq!(client_crate("octocrab").as_deref(), Some("octocrab"));
        assert_eq!(
            client_crate("google_cloud_auth").as_deref(),
            Some("google-cloud-auth")
        );
        assert_eq!(
            client_crate("google_cloud_storage").as_deref(),
            Some("google-cloud-storage")
        );
        assert_eq!(client_crate("OctocrabGitHubService"), None);
        assert_eq!(client_crate("larch_adapters"), None);
    }

    #[test]
    fn graphql_detection_requires_an_operation_and_a_body() {
        assert!(is_graphql_document(
            "query($owner:String!){repository(owner:$owner){name}}"
        ));
        assert!(is_graphql_document(
            "query GetRepo($owner:String!){repository(owner:$owner){name}}"
        ));
        assert!(is_graphql_document(
            "mutation Close($id:ID!){closeIssue(input:{issueId:$id}){clientMutationId}}"
        ));
        assert!(!is_graphql_document("query {}"));
        assert!(!is_graphql_document("select query from table"));
        assert!(!is_graphql_document(
            "query the settings {cached} for later reuse"
        ));
    }

    #[test]
    fn program_basename_strips_paths_and_quotes() {
        assert_eq!(program_basename("/usr/bin/gcloud"), "gcloud");
        assert_eq!(program_basename("\"gcloud\""), "gcloud");
        assert_eq!(program_basename("gh"), "gh");
    }

    #[test]
    fn planning_issue_service_closure_accepts_complete_rust_and_retired_rows() {
        let contents = inventory(
            "issues\tadapter\trust\t#7685\tcomplete\tcomplete\tcomplete\tissue migration-audit\n\
             legacy\tadapter\tretired\t#7685\tnot-applicable\tcomplete\tcomplete\t-\n\
             pull-requests\tadapter\trust\t#7687\tpending\tpending\tpending\tissue lifecycle\n",
        );
        let fixture = repository_with(&[(GITHUB_INVENTORY, &contents)]);

        assert_eq!(
            unresolved_github_service_operations_for_issue(&fixture.repository, 7685)
                .expect("closure proof"), [] as [(std::string::String, u32); 0]
        );
    }

    #[test]
    fn planning_issue_service_closure_reports_incomplete_matching_rows() {
        let contents = inventory(
            "issues\tadapter\tpython\t#7685\tpending\tcomplete\tcomplete\tissue migration-audit\n",
        );
        let fixture = repository_with(&[(GITHUB_INVENTORY, &contents)]);

        assert_eq!(
            unresolved_github_service_operations_for_issue(&fixture.repository, 7685)
                .expect("closure proof"),
            vec![("issues".to_owned(), 3)]
        );
    }

    #[test]
    fn planning_issue_service_closure_rejects_untrustworthy_matrix_evidence() {
        let missing = repository_with(&[]);
        assert!(
            unresolved_github_service_operations_for_issue(&missing.repository, 7685)
                .expect_err("missing inventory must fail closed")
                .to_string()
                .contains("required GitHub service ownership matrix is missing")
        );

        let bad_header = format!("{INVENTORY_START}\nwrong\n{INVENTORY_END}\n");
        let bad_header = repository_with(&[(GITHUB_INVENTORY, &bad_header)]);
        assert!(
            unresolved_github_service_operations_for_issue(&bad_header.repository, 7685)
                .expect_err("invalid header must fail closed")
                .to_string()
                .contains("invalid GitHub service ownership header")
        );

        let invalid_issue = inventory(
            "issues\tadapter\trust\t7685\tcomplete\tcomplete\tcomplete\tissue migration-audit\n",
        );
        let invalid_issue = repository_with(&[(GITHUB_INVENTORY, &invalid_issue)]);
        assert!(
            unresolved_github_service_operations_for_issue(&invalid_issue.repository, 7685)
                .expect_err("invalid issue reference must fail closed")
                .to_string()
                .contains("invalid planning issue reference")
        );
    }

    const GITLAB_OWNER: &str = "crates/larch-adapters/src/gitlab/mod.rs";

    fn gitlab_inventory(rows: &str) -> String {
        format!(
            "{GITLAB_INVENTORY_START}\n```text\n{GITLAB_INVENTORY_HEADER}\n{rows}```\n{GITLAB_INVENTORY_END}\n"
        )
    }

    fn complete_gitlab_rows() -> String {
        REQUIRED_GITLAB_OPERATIONS
            .iter()
            .flat_map(|operation| {
                [operation, "\t", GITLAB_OWNER, "\trest\tread\tit_reads\n"]
            })
            .collect()
    }

    fn gitlab_findings(inventory: &str) -> Vec<String> {
        let fixture = repository_with(&[
            (GITLAB_OWNER, "pub async fn read() {}\n"),
            (GITLAB_TESTS, "fn it_reads() {}\n"),
            (GITLAB_INVENTORY, inventory),
        ]);
        let mut findings = Vec::new();
        check_gitlab_operation_inventory(&fixture.repository, &mut findings).expect("check");
        findings.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn gitlab_matrix_accepts_complete_rows_and_reports_every_bad_field() {
        assert_eq!(
            gitlab_findings(&gitlab_inventory(&complete_gitlab_rows())),
            [] as [String; 0]
        );
        let bad_rows = format!(
            "{}{}",
            complete_gitlab_rows(),
            "issues\tcrates/larch-adapters/src/gitlab/mod.rs\trest\tread\tit_reads\n\
             Bad_Key\tcrates/larch-adapters/src/github/mod.rs\tsoap\tmissing\tnot_a_test\n\
             short\trow\n\
             extra\tcrates/larch-adapters/src/gitlab/mod.rs\tgraphql\tread,absent\tit_reads,\n"
        );
        let findings = gitlab_findings(&gitlab_inventory(&bad_rows)).join("\n");
        for expected in [
            "duplicate GitLab service operation `issues`",
            "GitLab service operation key is invalid",
            "GitLab service API `soap` must be rest or graphql",
            "is not a tracked GitLab adapter path",
            "exactly five tab-separated fields",
            "GitLab service adapter method `absent` is not defined",
            "GitLab fake-server test `` is not defined",
        ] {
            assert!(findings.contains(expected), "{expected} in {findings}");
        }
    }

    #[test]
    fn gitlab_matrix_reports_structural_gaps() {
        let missing_rows = gitlab_findings(&format!(
            "{GITLAB_INVENTORY_START}\nwrong header\n{GITLAB_INVENTORY_END}\n"
        ))
        .join("\n");
        assert!(missing_rows.contains("invalid header"));
        assert!(missing_rows.contains("`work-items` is missing"));
        assert!(gitlab_findings("no markers\n")[0].contains("matrix is missing"));
        assert!(
            gitlab_findings(&format!("{GITLAB_INVENTORY_START}\n"))[0].contains("unterminated")
        );
        let absent = repository_with(&[]);
        let mut findings = Vec::new();
        check_gitlab_operation_inventory(&absent.repository, &mut findings).expect("check");
        assert_eq!(findings, []);
    }

    #[test]
    fn gitlab_client_owner_credentials_surfaces_and_glab_stay_confined() {
        let client = "pub fn build() { let _ = reqwest::Client::builder(); }\nconst ROOT: &str = \"/api/v4/\";\n";
        let fixture = repository_with(&[
            (GITLAB_OWNER, client),
            ("crates/larch-adapters/src/gitlab_copy.rs", client),
            (
                "crates/larch-adapters/src/gitlab/rest.rs",
                "pub fn token() { let _ = std::env::var(\"GITLAB_TOKEN\"); let _ = env::OAUTH_TOKEN; }\n",
            ),
            (
                "crates/larch-core/src/leak.rs",
                "const PATH: &str = \"https://gitlab.example.com/api/graphql\";\n",
            ),
            ("scripts/fetch.sh", "#!/bin/bash\nglab api projects\nenv A=1 glab auth status\n"),
        ]);
        let findings: Vec<String> = RULE
            .check(&fixture.repository)
            .expect("rule")
            .findings()
            .iter()
            .map(ToString::to_string)
            .collect();
        let findings = findings.join("\n");
        for expected in [
            "crates/larch-adapters/src/gitlab/mod.rs:2: duplicate concrete GitLab client owner",
            "crates/larch-adapters/src/gitlab_copy.rs:2: duplicate concrete GitLab client owner",
            "crates/larch-adapters/src/gitlab/rest.rs:1: GitLab service must not read GITLAB_TOKEN",
            "crates/larch-core/src/leak.rs:1: GitLab API surface `/api/graphql` appears outside crates/larch-adapters/",
            "docs/gitlab-service-inventory.md:1: docs/gitlab-service-inventory.md is missing",
            "scripts/fetch.sh:2: production runtime must not invoke the glab CLI",
            "scripts/fetch.sh:3: production runtime must not invoke the glab CLI",
        ] {
            assert!(findings.contains(expected), "{expected} in {findings}");
        }
    }
}
