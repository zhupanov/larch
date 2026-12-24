//! Require production Rust-backed commands to enter through `scripts/larch.sh`.

use std::{collections::BTreeSet, path::Path, sync::LazyLock};

use regex::Regex;

use crate::{
    Finding, LintError, Repository, Rule, RuleMetadata, RuleOutput, command_registry,
    syntax::{
        RustSyntax, ShellCommand, all_shell_commands, json_shell_commands, markdown_shell_commands,
        yaml_shell_blocks,
    },
};

use super::{
    production_cargo_run::executable_index,
    syn_helpers::{TestCode, string_literals},
};

const NAME: &str = "larch-runtime-entrypoint";
const DESCRIPTION: &str = "Reject bypassed or retired production runtime entrypoints";
const MESSAGE: &str =
    "direct bin/larch production entrypoint; invoke ${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh";
const RETIRED_PYTHON_MESSAGE: &str =
    "retired Python runtime bridge; compose through the verified scripts/larch.sh Rust entrypoint";
const RETIRED_PYTHON_TOKENS: [&str; 5] = [
    "PythonVerbProgram",
    "ExternalProgram::PythonVerb",
    "run_python_verb",
    "join(\"python/cli.py\")",
    "join(\"python\").join(\"cli.py\")",
];
pub(super) const LAUNCHER_PATH: &str = "scripts/larch.sh";
const BINARY_PATH: &str = "bin/larch";
const LINT_CRATE_PREFIX: &str = "crates/larch-lint/";
const RELEASE_WORKFLOW_PATH: &str = ".github/workflows/rust-release-assets.yaml";
const RETIRED_DISPATCHER: &str = "python/cli.py";
const RETIRED_PACKAGE_MESSAGE: &str =
    "packaged source references a retired Python dispatcher, package, or test path";
const RETIRED_RUST_REFERENCE_MESSAGE: &str =
    "production Rust references a retired Python dispatcher, package, or test path";
/// Names of the retired agent, issue, and review packages, their helpers, and
/// the retired tests. A reference fails even when its target is absent.
pub(super) const RETIRED_PACKAGE_TOKENS: [&str; 15] = [
    "larch.agents",
    "larch.issue",
    "larch.review",
    "python/larch/issue",
    "python/larch/review",
    "python/tests/issue",
    "python/tests/review",
    "python/larch/agents",
    "python/tests/agents",
    "python/tests/bgjob",
    "python/tests/state",
    "larch.core.external_defaults",
    "python/larch/core/external_defaults",
    "test_external_role_defaults",
    "test_conftest_session_isolation",
];
/// Domains whose registered commands must enter through the verified launcher
/// wherever a production shell command names them.
const RELEASE_DOMAINS: [&str; 3] = ["plugin", "release", "upgrade-larch"];

static DIRECT_BINARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^A-Za-z0-9_.-])bin/larch(?:$|[^A-Za-z0-9_.-])")
        .expect("direct larch binary expression is valid")
});
static SEGMENTED_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"[\"']bin[\"']\s*(?:/|,)\s*[\"']larch[\"']"#)
        .expect("segmented larch binary path expression is valid")
});

pub static METADATA: RuleMetadata = RuleMetadata::new(
    NAME,
    DESCRIPTION,
    "crates/larch-lint/migration-ledger/larch-runtime-entrypoint.toml",
);

#[derive(Debug)]
pub struct LarchRuntimeEntrypointRule;

pub static RULE: LarchRuntimeEntrypointRule = LarchRuntimeEntrypointRule;

impl Rule for LarchRuntimeEntrypointRule {
    fn name(&self) -> &'static str {
        NAME
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
        let mut findings = Vec::new();
        let release_selectors = release_selectors(repository)?;
        for path in repository.paths() {
            let path_text = path.as_str();
            if is_production_rust(path_text) {
                let source = repository.read_utf8(path)?;
                for (index, line) in source.lines().enumerate() {
                    if RETIRED_PYTHON_TOKENS
                        .iter()
                        .any(|token| line.contains(token))
                    {
                        findings.push(Finding::new(
                            path_text,
                            u32::try_from(index + 1).unwrap_or(u32::MAX),
                            RETIRED_PYTHON_MESSAGE,
                        ));
                    }
                }
                if !path_text.starts_with(LINT_CRATE_PREFIX) {
                    check_retired_rust_literals(path_text, &source, &mut findings)?;
                }
            }
            let is_workflow = path_text == RELEASE_WORKFLOW_PATH;
            if !is_packaged_source(path_text) && !is_production_surface(path_text) && !is_workflow {
                continue;
            }
            let source = repository.read_utf8(path)?;
            if is_packaged_source(path_text) {
                check_retired_packages(path_text, &source, &mut findings);
            }
            if path_text == LAUNCHER_PATH || is_workflow {
                check_python_fallback(path_text, &source, &mut findings);
            }
            if path_text == LAUNCHER_PATH || !(is_production_surface(path_text) || is_workflow) {
                continue;
            }
            let commands = production_commands(path_text, &source)?;
            check_release_callers(path_text, &commands, &release_selectors, &mut findings);
            let mut direct_lines: BTreeSet<usize> = source
                .lines()
                .enumerate()
                .filter(|(_, line)| DIRECT_BINARY.is_match(line) || SEGMENTED_PATH.is_match(line))
                .map(|(index, _)| index + 1)
                .collect();
            // The parsed word joins a path quoted in parts.
            direct_lines.extend(
                commands
                    .iter()
                    .filter(|command| runs_program(command, BINARY_PATH))
                    .map(ShellCommand::line),
            );
            findings.extend(
                direct_lines
                    .into_iter()
                    .map(|line| Finding::new(path_text, line_number(line), MESSAGE)),
            );
        }
        Ok(RuleOutput::from_findings(findings))
    }
}

fn release_selectors(repository: &Repository) -> Result<BTreeSet<String>, LintError> {
    Ok(command_registry::rust_owned_selectors(repository)?
        .into_iter()
        .filter(|selector| {
            selector
                .split_once(' ')
                .is_some_and(|(domain, _)| RELEASE_DOMAINS.contains(&domain))
        })
        .collect())
}

/// Sources the installed plugin carries. Development tooling is covered by
/// `developer-tooling-rust-owned-python`.
fn is_packaged_source(path: &str) -> bool {
    [".claude-plugin/", "agents/", "hooks/", "scripts/", "skills/"]
        .iter()
        .any(|root| path.starts_with(root))
}

fn check_retired_packages(path: &str, source: &str, findings: &mut Vec<Finding>) {
    for (index, line) in source.lines().enumerate() {
        if names_retired_python(line) {
            findings.push(Finding::new(path, line_number(index + 1), RETIRED_PACKAGE_MESSAGE));
        }
    }
}

fn names_retired_python(text: &str) -> bool {
    text.contains(RETIRED_DISPATCHER)
        || RETIRED_PACKAGE_TOKENS.iter().any(|token| text.contains(token))
}

/// Reject retired names in string literals that production code can run.
fn check_retired_rust_literals(
    path: &str,
    source: &str,
    findings: &mut Vec<Finding>,
) -> Result<(), LintError> {
    if !names_retired_python(source) {
        return Ok(());
    }
    let syntax = RustSyntax::parse(path, source)?;
    let lines: BTreeSet<usize> = string_literals(syntax.file(), TestCode::Skip)
        .into_iter()
        .filter(|(_, value)| names_retired_python(value))
        .map(|(line, _)| line)
        .collect();
    findings.extend(
        lines
            .into_iter()
            .map(|line| Finding::new(path, line_number(line), RETIRED_RUST_REFERENCE_MESSAGE)),
    );
    Ok(())
}

/// The launcher and the release workflow run no Python at all. Reading each
/// physical line also reads every part of a continued command.
fn check_python_fallback(path: &str, source: &str, findings: &mut Vec<Finding>) {
    for (index, line) in source.lines().enumerate() {
        let code = line.trim_start();
        let is_comment = code.starts_with('#') && !code.starts_with("#!");
        if !is_comment && code.contains("python") {
            findings.push(Finding::new(
                path,
                line_number(index + 1),
                format!("{path} contains a Python selector or fallback"),
            ));
        }
    }
}

/// Every shell command a production surface runs, in line order.
fn production_commands(path: &str, source: &str) -> Result<Vec<ShellCommand>, LintError> {
    let mut commands = if has_extension(path, "md") {
        markdown_shell_commands(source)?
    } else if has_extension(path, "sh") {
        all_shell_commands(source, 0)?
    } else if has_extension(path, "json") {
        json_shell_commands(path, source)?
    } else {
        let mut commands = Vec::new();
        for (line, block) in yaml_shell_blocks(source) {
            commands.extend(all_shell_commands(&block, line.saturating_sub(1))?);
        }
        commands
    };
    commands.sort_by_key(ShellCommand::line);
    Ok(commands)
}

/// Whether the command's executable is `program`, bare or below a directory.
pub(super) fn runs_program(command: &ShellCommand, program: &str) -> bool {
    executable_index(command.words())
        .and_then(|index| command.words().get(index))
        .and_then(|word| word.strip_suffix(program))
        .is_some_and(|directory| directory.is_empty() || directory.ends_with('/'))
}

fn check_release_callers(
    path: &str,
    commands: &[ShellCommand],
    selectors: &BTreeSet<String>,
    findings: &mut Vec<Finding>,
) {
    for command in commands {
        let words = command.words();
        let Some(selector) = words
            .windows(2)
            .map(|pair| pair.join(" "))
            .find(|selector| selectors.contains(selector))
        else {
            continue;
        };
        if !runs_program(command, LAUNCHER_PATH) {
            findings.push(Finding::new(
                path,
                line_number(command.line()),
                format!("command caller bypasses {LAUNCHER_PATH}: {selector}"),
            ));
        }
    }
}

fn line_number(line: usize) -> u32 {
    u32::try_from(line).unwrap_or(u32::MAX)
}

fn is_production_rust(path: &str) -> bool {
    path.starts_with("crates/")
        && path.contains("/src/")
        && has_extension(path, "rs")
        && path != "crates/larch-lint/src/rules/larch_runtime_entrypoint.rs"
}

pub(super) fn is_production_surface(path: &str) -> bool {
    if path.starts_with("skills/")
        || path.starts_with(".claude/skills/")
        || path.starts_with("agents/")
    {
        return has_extension(path, "md") || has_extension(path, "sh");
    }
    if path.starts_with("hooks/") {
        return has_extension(path, "json") || has_extension(path, "sh");
    }
    if path.starts_with("scripts/") {
        let name = path.rsplit('/').next().unwrap_or(path);
        return has_extension(path, "sh") && !name.starts_with("test-");
    }
    false
}

fn has_extension(path: &str, expected: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(expected))
}

crate::register_rule!(METADATA, RULE);

#[cfg(test)]
mod tests {
    use super::is_production_surface;

    #[test]
    fn scopes_only_runtime_sources() {
        assert!(is_production_surface("skills/example/SKILL.md"));
        assert!(is_production_surface("agents/example.md"));
        assert!(is_production_surface("hooks/hooks.json"));
        assert!(is_production_surface("scripts/example.sh"));
        assert!(!is_production_surface("docs/example.md"));
        assert!(!is_production_surface("scripts/test-example.sh"));
    }
}
