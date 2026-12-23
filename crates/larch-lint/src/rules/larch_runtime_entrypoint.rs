//! Require production Rust-backed commands to enter through `scripts/larch.sh`.

use std::{collections::BTreeSet, path::Path, sync::LazyLock};

use regex::Regex;

use crate::{
    Finding, LintError, Repository, Rule, RuleMetadata, RuleOutput, command_registry,
    syntax::{markdown_shell_commands, shell_commands},
};

use super::production_cargo_run::executable_index;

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
const LAUNCHER_PATH: &str = "scripts/larch.sh";
const RELEASE_WORKFLOW_PATH: &str = ".github/workflows/rust-release-assets.yaml";
const RETIRED_DISPATCHER: &str = "python/cli.py";
const RETIRED_PACKAGE_MESSAGE: &str =
    "packaged source references the retired Python dispatcher or agent package";
/// Names of the retired agent package, its helpers, and their tests.
pub(super) const RETIRED_PACKAGE_TOKENS: [&str; 7] = [
    "larch.agents",
    "python/larch/agents",
    "python/tests/agents",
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
            check_release_callers(path_text, &source, &release_selectors, &mut findings)?;
            for (index, line) in source.lines().enumerate() {
                if DIRECT_BINARY.is_match(line) || SEGMENTED_PATH.is_match(line) {
                    findings.push(Finding::new(
                        path_text,
                        u32::try_from(index + 1).unwrap_or(u32::MAX),
                        MESSAGE,
                    ));
                }
            }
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
        if line.contains(RETIRED_DISPATCHER)
            || RETIRED_PACKAGE_TOKENS.iter().any(|token| line.contains(token))
        {
            findings.push(Finding::new(path, line_number(index + 1), RETIRED_PACKAGE_MESSAGE));
        }
    }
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

fn check_release_callers(
    path: &str,
    source: &str,
    selectors: &BTreeSet<String>,
    findings: &mut Vec<Finding>,
) -> Result<(), LintError> {
    let commands = if has_extension(path, "md") {
        markdown_shell_commands(source)?
    } else if has_extension(path, "sh") {
        shell_commands(source, 0)?
    } else {
        return Ok(());
    };
    for command in commands {
        let words = command.words();
        let Some(selector) = words
            .windows(2)
            .map(|pair| pair.join(" "))
            .find(|selector| selectors.contains(selector))
        else {
            continue;
        };
        let through_launcher = executable_index(words)
            .and_then(|index| words.get(index))
            .is_some_and(|program| program.ends_with(LAUNCHER_PATH));
        if !through_launcher {
            findings.push(Finding::new(
                path,
                line_number(command.line()),
                format!("command caller bypasses {LAUNCHER_PATH}: {selector}"),
            ));
        }
    }
    Ok(())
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
