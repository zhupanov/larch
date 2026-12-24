//! Migration guards for the developer-tooling surface (issues #8101 and #8345).
//!
//! # Crate survey (issue #8101)
//!
//! | Need | Candidates | Selection |
//! |---|---|---|
//! | Rust-owned verb set | fresh TOML walk, shared command-registry importer | Reuse [`crate::command_registry::rust_owned_selectors`]. |
//! | `python/cli.py` selector scan | local regex, shared extract_selectors | Reuse [`crate::command_registry::python_cli_selectors`]. |
//! | Shell and prompt argv discovery | line substrings, shared shell/Markdown parsers | Reuse [`crate::syntax::shell_commands`] and [`crate::syntax::markdown_shell_commands`]. |
//! | Command closure proof | fresh ledger/parser, command-registry rule | Reuse the syntax-aware closure projection from [`crate::command_registry`]. |
//! | Retained Python ownership | fresh issue-module scan, issue-python-free rule | Reuse the retained-module ownership projection from [`super::issue_python_free`]. |
//! | GitHub service closure | fresh Markdown parser, service-ownership rule | Reuse the narrow inventory query from [`super::service_ownership`]. |
//! | Git inventory closure | fresh Markdown parser, Git ownership rule | Reuse the narrow inventory query from [`super::git_ownership`]. |

use std::{collections::BTreeSet, path::Path};

use crate::{
    Finding, LintError, RepoPath, Repository, Rule, RuleMetadata, RuleOutput, command_registry,
    syntax,
};

use super::{
    git_ownership, issue_python_free,
    larch_runtime_entrypoint::RETIRED_PACKAGE_TOKENS,
    production_cargo_run::executable_index,
    service_ownership,
};

const RUST_OWNED_NAME: &str = "developer-tooling-rust-owned-python";
const RUST_OWNED_DESCRIPTION: &str =
    "Reject retired runtime paths and callers on developer tooling surfaces";
/// Retired directories and helpers. Any file there fails, whatever its type;
/// `no-tracked-python-source` covers Python sources everywhere.
const RETIRED_PATH_PREFIXES: [&str; 7] = [
    "python/larch/agents/",
    "python/larch/core/external_defaults",
    "python/tests/agents/",
    "python/tests/bgjob/",
    "python/tests/core/test_external_role_defaults",
    "python/tests/state/",
    "python/tests/test_conftest_session_isolation",
];
/// Dispatcher calls whose former domains must stay out of development tooling
/// even when the command registry has no row for the selector.
const RETIRED_DISPATCHER_CALLS: [&str; 3] =
    ["agent ", "external-defaults ", "slack issue-announce"];
const PYTHON_DISPATCHER: &str = "python/cli.py";
const PROCESS_NAME: &str = "developer-tooling-crate-process";
const PROCESS_DESCRIPTION: &str =
    "Reject developer-tooling child processes for crate-owned capabilities";
const INVENTORY_CLOSURE_NAME: &str = "developer-tooling-7685-closure";
const INVENTORY_CLOSURE_DESCRIPTION: &str =
    "Reject incomplete command, GitHub-service, and Git inventory migration evidence for #7685";
const RESIDUAL_BASH_PATH: &str = "scripts/residual-bash-paths.txt";
const RELEASE_WORKFLOW_PATH: &str = ".github/workflows/rust-release-assets.yaml";
const GITHUB_AUTH_CONFIG_PATH: &str = ".github/actions/github-auth-config/action.yaml";
const CLEAN_INSTALL_BOOTSTRAP_PATH: &str = "scripts/larch.sh";
const SUBMODULE_GUARD_PATH: &str = "scripts/block-submodule-edit.sh";
const STALE_PLUGIN_PATH: &str = "scripts/check-stale-plugin.sh";
const SESSIONSTART_HEALTH_PATH: &str = "scripts/sessionstart-health.sh";
const MAKEFILE_PATH: &str = "Makefile";
const PRE_COMMIT_PATH: &str = ".pre-commit-config.yaml";
const OTHER_DOMAIN_SKILL_PREFIXES: [&str; 1] = [".claude/skills/release/"];

/// Child-process executables a Rust crate already owns. Vendor products stay
/// permitted; only explicit, manifest-backed boundary exceptions remain.
const CRATE_OWNED_PROGRAMS: [&str; 3] = ["gcloud", "gh", "git"];
const EXTERNAL_PRODUCTS: [&str; 3] = ["claude", "codex", "cursor"];

pub static RUST_OWNED_METADATA: RuleMetadata = RuleMetadata::new(
    RUST_OWNED_NAME,
    RUST_OWNED_DESCRIPTION,
    "crates/larch-lint/migration-ledger/developer-tooling-rust-owned-python.toml",
);

pub static PROCESS_METADATA: RuleMetadata = RuleMetadata::new(
    PROCESS_NAME,
    PROCESS_DESCRIPTION,
    "crates/larch-lint/migration-ledger/developer-tooling-crate-process.toml",
);

pub static INVENTORY_CLOSURE_METADATA: RuleMetadata = RuleMetadata::new(
    INVENTORY_CLOSURE_NAME,
    INVENTORY_CLOSURE_DESCRIPTION,
    "crates/larch-lint/migration-ledger/developer-tooling-7685-closure.toml",
);

#[derive(Debug)]
pub struct DeveloperToolingRustOwnedPythonRule;

pub static RUST_OWNED_RULE: DeveloperToolingRustOwnedPythonRule =
    DeveloperToolingRustOwnedPythonRule;

#[derive(Debug)]
pub struct DeveloperToolingCrateProcessRule;

pub static PROCESS_RULE: DeveloperToolingCrateProcessRule = DeveloperToolingCrateProcessRule;

#[derive(Debug)]
pub struct DeveloperTooling7685ClosureRule;

pub static INVENTORY_CLOSURE_RULE: DeveloperTooling7685ClosureRule =
    DeveloperTooling7685ClosureRule;

crate::register_rule!(RUST_OWNED_METADATA, RUST_OWNED_RULE);
crate::register_rule!(PROCESS_METADATA, PROCESS_RULE);
crate::register_rule!(INVENTORY_CLOSURE_METADATA, INVENTORY_CLOSURE_RULE);

impl Rule for DeveloperToolingRustOwnedPythonRule {
    fn name(&self) -> &'static str {
        RUST_OWNED_NAME
    }

    fn description(&self) -> &'static str {
        RUST_OWNED_DESCRIPTION
    }

    fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
        let mut findings = retired_surface_findings(repository)?;
        let rust_owned = command_registry::rust_owned_selectors(repository)?;
        let residual = residual_bash_paths(repository)?;
        let rust_domains: BTreeSet<&str> = rust_owned
            .iter()
            .filter_map(|selector| selector.split_whitespace().next())
            .collect();
        for path in developer_tooling_paths(repository, &residual) {
            let source = repository.read_utf8(path)?;
            for (line, selector) in dispatcher_selectors(&source) {
                let matched = if let Some((domain, "*")) = selector.split_once(' ') {
                    rust_domains.contains(domain)
                } else {
                    rust_owned.contains(&selector)
                };
                if !matched {
                    continue;
                }
                findings.push(Finding::new(
                    path.as_str(),
                    line_u32(path.as_str(), line)?,
                    format!(
                        "developer tooling invokes python/cli.py {selector}; command registry marks it Rust-owned"
                    ),
                ));
            }
        }
        findings.sort();
        findings.dedup();
        Ok(RuleOutput::from_findings(findings))
    }
}

impl Rule for DeveloperToolingCrateProcessRule {
    fn name(&self) -> &'static str {
        PROCESS_NAME
    }

    fn description(&self) -> &'static str {
        PROCESS_DESCRIPTION
    }

    fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
        let residual = residual_bash_paths(repository)?;
        let mut findings = Vec::new();
        for path in developer_tooling_paths(repository, &residual) {
            let path_text = path.as_str();
            let source = repository.read_utf8(path)?;
            for hit in crate_process_hits(path, &source)? {
                if documented_process_exception(path_text, &hit.program, &residual) {
                    continue;
                }
                findings.push(Finding::new(
                    path_text,
                    hit.line,
                    format!(
                        "developer tooling spawns {}; a Rust crate already provides this capability",
                        hit.program
                    ),
                ));
            }
        }
        findings.sort();
        findings.dedup();
        Ok(RuleOutput::from_findings(findings))
    }
}

impl Rule for DeveloperTooling7685ClosureRule {
    fn name(&self) -> &'static str {
        INVENTORY_CLOSURE_NAME
    }

    fn description(&self) -> &'static str {
        INVENTORY_CLOSURE_DESCRIPTION
    }

    fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
        let mut findings = command_registry::planning_issue_closure_findings(repository, 7685)?;
        findings.extend(retained_module_closure_findings(
            issue_python_free::retained_module_paths_for_issue(7685),
            7685,
        ));
        findings.extend(
            service_ownership::unresolved_github_service_operations_for_issue(repository, 7685)?
                .into_iter()
                .map(|(operation, line)| {
                    Finding::new(
                        "docs/github-service-inventory.md",
                        line,
                        format!(
                            "GitHub service inventory still has incomplete #7685 ownership for operation: {operation}"
                        ),
                    )
                }),
        );
        findings.extend(
            git_ownership::unresolved_later_domain_paths(repository, 7685)?
                .into_iter()
                .map(|path| {
                    Finding::new(
                        git_ownership::INVENTORY_PATH,
                        1,
                        format!("Git-operation inventory still has unresolved later-domain #7685 row: {path}"),
                    )
                }),
        );
        findings.sort();
        findings.dedup();
        Ok(RuleOutput::from_findings(findings))
    }
}

fn retired_surface_findings(repository: &Repository) -> Result<Vec<Finding>, LintError> {
    let mut findings = Vec::new();
    for path in repository.paths() {
        let path_text = path.as_str();
        if RETIRED_PATH_PREFIXES
            .iter()
            .any(|prefix| path_text.starts_with(prefix))
        {
            findings.push(Finding::new(path_text, 1, "retired runtime or test path returned"));
        }
        if !is_retired_reference_surface(path_text) {
            continue;
        }
        let source = repository.read_utf8(path)?;
        let mut lines: BTreeSet<usize> = source
            .lines()
            .enumerate()
            .filter(|(_, line)| {
                RETIRED_PACKAGE_TOKENS.iter().any(|token| line.contains(token))
                    || names_retired_dispatcher_call(line)
            })
            .map(|(index, _)| index + 1)
            .collect();
        lines.extend(
            dispatcher_selectors(&source)
                .into_iter()
                .filter(|(_, selector)| is_retired_dispatcher_call(selector))
                .map(|(line, _)| line),
        );
        for line in lines {
            findings.push(Finding::new(
                path_text,
                line_u32(path_text, line)?,
                "developer tooling references a retired Python dispatcher, package, or test path",
            ));
        }
    }
    Ok(findings)
}

fn is_retired_dispatcher_call(selector: &str) -> bool {
    let call = format!("{selector} ");
    RETIRED_DISPATCHER_CALLS
        .iter()
        .any(|retired| call.starts_with(retired))
}

/// Whether a line calls a retired domain even when its verb is not a literal
/// word, which the selector reader needs.
fn names_retired_dispatcher_call(line: &str) -> bool {
    line.split(PYTHON_DISPATCHER).skip(1).any(|rest| {
        let call = rest.trim_start_matches(['"', '\'', ' ', '\t']);
        RETIRED_DISPATCHER_CALLS
            .iter()
            .any(|retired| call.starts_with(retired))
    })
}

/// Development sources outside the installed plugin. `larch-runtime-entrypoint`
/// covers the packaged ones.
fn is_retired_reference_surface(path: &str) -> bool {
    matches!(path, MAKEFILE_PATH | PRE_COMMIT_PATH | "agent-lint.toml")
        || path.starts_with(".claude/skills/")
        || path.starts_with(".github/workflows/")
        || path.starts_with(".github/actions/")
}

fn retained_module_closure_findings(
    paths: impl IntoIterator<Item = &'static str>,
    planning_issue: u64,
) -> Vec<Finding> {
    paths
        .into_iter()
        .map(|path| {
            Finding::new(
                path,
                1,
                format!("planning issue #{planning_issue} retains Python module ownership"),
            )
        })
        .collect()
}

#[derive(Debug)]
struct ProcessHit {
    line: u32,
    program: String,
}

fn developer_tooling_paths<'repository>(
    repository: &'repository Repository,
    residual: &BTreeSet<String>,
) -> Vec<&'repository RepoPath> {
    repository
        .paths()
        .iter()
        .filter(|path| {
            let path = path.as_str();
            is_developer_tooling_surface(path) || is_manifest_runtime_surface(path, residual)
        })
        .collect()
}

fn is_developer_tooling_surface(path: &str) -> bool {
    if path == MAKEFILE_PATH || path == PRE_COMMIT_PATH {
        return true;
    }
    if path.starts_with(".github/workflows/") {
        return matches!(extension(path), Some("yml" | "yaml"));
    }
    if path.starts_with(".github/actions/") {
        return matches!(path.rsplit('/').next(), Some("action.yml" | "action.yaml"));
    }
    if path.starts_with("scripts/") {
        return is_non_test_runtime_script(path);
    }
    if path.starts_with(".claude/skills/") {
        return !OTHER_DOMAIN_SKILL_PREFIXES
            .iter()
            .any(|prefix| path.starts_with(prefix))
            && matches!(extension(path), Some("md" | "sh"));
    }
    false
}

/// Include retained skill runtime scripts only when the canonical residual-Bash
/// manifest names them. Skills outside that manifest have separate owners.
fn is_manifest_runtime_surface(path: &str, residual: &BTreeSet<String>) -> bool {
    path.starts_with("skills/") && residual.contains(path) && is_non_test_runtime_script(path)
}

fn is_non_test_runtime_script(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    !name.starts_with("test-")
        && !name.starts_with("test_")
        && !path.contains("/fixtures/")
        && matches!(extension(path), Some("sh"))
}

fn extension(path: &str) -> Option<&str> {
    Path::new(path).extension()?.to_str()
}

fn residual_bash_paths(repository: &Repository) -> Result<BTreeSet<String>, LintError> {
    let path = RepoPath::from_trusted(RESIDUAL_BASH_PATH);
    if repository.paths().binary_search(&path).is_err() {
        return Ok(BTreeSet::new());
    }
    let source = repository.read_utf8(&path)?;
    Ok(source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect())
}

fn crate_process_hits(path: &RepoPath, source: &str) -> Result<Vec<ProcessHit>, LintError> {
    let path_text = path.as_str();
    match extension(path_text) {
        Some("sh") => shell_process_hits(path_text, syntax::shell_commands(source, 0)?),
        Some("md") => shell_process_hits(path_text, syntax::markdown_shell_commands(source)?),
        Some("yml" | "yaml") => yaml_process_hits(path_text, source),
        _ if path_text == MAKEFILE_PATH => makefile_process_hits(path_text, source),
        _ => Ok(Vec::new()),
    }
}

fn shell_process_hits(
    path: &str,
    commands: Vec<syntax::ShellCommand>,
) -> Result<Vec<ProcessHit>, LintError> {
    commands
        .into_iter()
        .filter_map(|command| {
            prohibited_program(command.words()).map(|program| (command.line(), program))
        })
        .map(|(line, program)| {
            Ok(ProcessHit {
                line: line_u32(path, line)?,
                program,
            })
        })
        .collect()
}

fn makefile_process_hits(path: &str, source: &str) -> Result<Vec<ProcessHit>, LintError> {
    let mut hits = Vec::new();
    for (index, raw_line) in source.lines().enumerate() {
        let Some(recipe) = raw_line.strip_prefix('\t') else {
            continue;
        };
        let recipe = recipe.trim_start_matches(['@', '-', '+']);
        hits.extend(shell_process_hits(
            path,
            syntax::shell_commands(recipe, index)?,
        )?);
    }
    Ok(hits)
}

fn yaml_process_hits(path: &str, source: &str) -> Result<Vec<ProcessHit>, LintError> {
    let mut hits = Vec::new();
    for (line, command) in syntax::yaml_shell_blocks(source) {
        hits.extend(shell_process_hits(
            path,
            syntax::shell_commands(&command, line.saturating_sub(1))?,
        )?);
    }
    Ok(hits)
}

fn prohibited_program(words: &[String]) -> Option<String> {
    let index = executable_index(words)?;
    let program = words.get(index)?;
    let base = program
        .rsplit('/')
        .next()
        .unwrap_or(program)
        .trim_end_matches(".exe")
        .to_owned();
    if EXTERNAL_PRODUCTS.contains(&base.as_str()) {
        return None;
    }
    CRATE_OWNED_PROGRAMS
        .contains(&base.as_str())
        .then_some(base)
}

fn documented_process_exception(path: &str, program: &str, residual: &BTreeSet<String>) -> bool {
    let manifest_backed = residual.contains(path);
    matches!(
        (path, program),
        (
            RELEASE_WORKFLOW_PATH
                | GITHUB_AUTH_CONFIG_PATH
                | CLEAN_INSTALL_BOOTSTRAP_PATH,
            "gh"
        ) | (
            SUBMODULE_GUARD_PATH | STALE_PLUGIN_PATH | SESSIONSTART_HEALTH_PATH,
            "git"
        )
    ) && (matches!(path, RELEASE_WORKFLOW_PATH | GITHUB_AUTH_CONFIG_PATH) || manifest_backed)
}

/// Return each `python/cli.py` selector with the line of its call, reading a
/// continued call as one. A call through a variable takes the line that first
/// names the dispatcher.
fn dispatcher_selectors(source: &str) -> BTreeSet<(usize, String)> {
    let mut calls = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut logical = String::new();
    let mut marker_line = None;
    let mut first_marker_line = None;
    for (index, line) in source.lines().enumerate() {
        if line.contains(PYTHON_DISPATCHER) {
            let _ = marker_line.get_or_insert(index + 1);
            let _ = first_marker_line.get_or_insert(index + 1);
        }
        if let Some(continued) = line.strip_suffix('\\') {
            logical.push_str(continued);
            logical.push(' ');
            continue;
        }
        logical.push_str(line);
        if let Some(line) = marker_line.take() {
            for selector in command_registry::python_cli_selectors(&logical) {
                let _ = seen.insert(selector.clone());
                let _ = calls.insert((line, selector));
            }
        }
        logical.clear();
    }
    for selector in command_registry::python_cli_selectors(source) {
        if !seen.contains(&selector) {
            let _ = calls.insert((first_marker_line.unwrap_or(1), selector));
        }
    }
    calls
}

fn line_u32(path: &str, line: usize) -> Result<u32, LintError> {
    u32::try_from(line).map_err(|_| LintError::new(format!("{path}: line number exceeds u32")))
}

#[cfg(test)]
mod tests {
    use super::{
        DeveloperTooling7685ClosureRule, executable_index, is_developer_tooling_surface,
        is_manifest_runtime_surface, prohibited_program, retained_module_closure_findings,
    };
    use crate::{GitCli, Repository, Rule};
    use std::{collections::BTreeSet, path::PathBuf};

    fn workspace_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root")
            .to_path_buf()
    }

    #[test]
    fn scopes_developer_tooling_surfaces() {
        assert!(is_developer_tooling_surface("Makefile"));
        assert!(is_developer_tooling_surface(".pre-commit-config.yaml"));
        assert!(is_developer_tooling_surface(".github/workflows/ci.yaml"));
        assert!(is_developer_tooling_surface(
            ".github/actions/github-auth-config/action.yaml"
        ));
        assert!(is_developer_tooling_surface("scripts/example.sh"));
        assert!(is_developer_tooling_surface(
            ".claude/skills/larch-size/SKILL.md"
        ));
        assert!(is_developer_tooling_surface(
            ".claude/skills/audit-runs/SKILL.md"
        ));
        assert!(!is_developer_tooling_surface("scripts/test-example.sh"));
        assert!(!is_developer_tooling_surface(
            ".claude/skills/release/SKILL.md"
        ));
        assert!(!is_developer_tooling_surface("skills/design/SKILL.md"));
        assert!(!is_developer_tooling_surface("crates/larch-cli/src/main.rs"));

        let residual = BTreeSet::from(["skills/design/scripts/runtime-helper.sh".to_owned()]);
        assert!(is_manifest_runtime_surface(
            "skills/design/scripts/runtime-helper.sh",
            &residual,
        ));
        assert!(!is_manifest_runtime_surface(
            "skills/design/scripts/unlisted.sh",
            &residual,
        ));
        assert!(!is_manifest_runtime_surface(
            "skills/design/scripts/test-runtime-helper.sh",
            &residual,
        ));
    }

    #[test]
    fn rejects_crate_owned_programs_and_keeps_vendors() {
        assert_eq!(
            prohibited_program(&["gcloud".into(), "auth".into()]),
            Some("gcloud".into())
        );
        assert_eq!(
            prohibited_program(&["env".into(), "FOO=1".into(), "gh".into(), "api".into()]),
            Some("gh".into())
        );
        assert_eq!(prohibited_program(&["claude".into(), "-p".into()]), None);
        assert_eq!(prohibited_program(&["codex".into(), "exec".into()]), None);
        assert_eq!(prohibited_program(&["cursor".into(), "agent".into()]), None);
        assert_eq!(
            prohibited_program(&["git".into(), "status".into()]),
            Some("git".into())
        );
    }

    #[test]
    fn finds_scalar_and_block_yaml_commands() {
        assert_eq!(
            crate::syntax::yaml_shell_blocks("entry: gh api /user\nrun: |\n  git status\n"),
            vec![
                (1, "gh api /user".to_owned()),
                (3, "git status\n".to_owned()),
            ]
        );
    }

    #[test]
    fn finds_executable_after_a_wrapper() {
        assert_eq!(executable_index(&["sudo".into(), "gh".into()]), Some(1));
    }

    #[test]
    fn closure_rejects_a_retained_python_module_owner() {
        let findings = retained_module_closure_findings(["retired/issue/legacy_governance"], 7685);

        assert_eq!(findings.len(), 1);
        assert_eq!(
            findings[0].to_string(),
            "retired/issue/legacy_governance:1: planning issue #7685 retains Python module ownership"
        );
    }

    #[test]
    fn closure_rule_proves_all_7685_command_and_service_owners_are_complete() {
        let root = workspace_root();
        let repository = Repository::discover(&GitCli, &root).expect("repository");

        assert_eq!(
            DeveloperTooling7685ClosureRule
                .check(&repository)
                .expect("closure proof")
                .findings(), []
        );
    }
}
