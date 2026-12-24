//! Require each production shell script to be an inventoried residual or a thin larch shim.

use std::sync::LazyLock;

use regex::Regex;

use crate::{
    Finding, LintError, PathSelector, RepoPath, Repository, Rule, RuleMetadata, RuleOutput,
    syntax::{all_shell_command_words, leaf_bash_commands, shell_command_words},
};

use super::{production_cargo_run::is_fixture_surface, residual_bash_manifest};

const NAME: &str = "residual-bash-shim";
const DESCRIPTION: &str = "Require production shell scripts to be residuals or thin larch shims";
const MAX_SHIM_LINES: usize = 25;
/// The wrapper `/implement` calls to refresh execution issues, and the skill
/// whose presence makes it required.
const REFRESH_WRAPPER: &str = "skills/implement/scripts/refresh-execution-issues.sh";
const REFRESH_SKILL: &str = "skills/implement/SKILL.md";
const REFRESH_MESSAGE: &str = "execution-issues refresh wrapper must only exec scripts/larch.sh execution-issues refresh \"$@\"";
const MESSAGE: &str = "production shell script must be listed in scripts/residual-bash-paths.txt or be an at-most-25-line exec-only scripts/larch.sh shim";

static ENV_ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*=").expect("environment assignment expression is valid")
});

/// `set` with shell options only. Every other form, such as `set --`, `set -`,
/// or a bare word, replaces or clears the arguments the wrapper forwards.
static SET_OPTIONS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^set(?: [-+][eux]+| [-+][eux]*o (?:errexit|nounset|pipefail|xtrace))+$")
        .expect("shell option expression is valid")
});

pub static METADATA: RuleMetadata = RuleMetadata::new(
    NAME,
    DESCRIPTION,
    "crates/larch-lint/migration-ledger/residual-bash-shim.toml",
);

#[derive(Debug)]
pub struct ResidualBashShimRule;

pub static RULE: ResidualBashShimRule = ResidualBashShimRule;

impl Rule for ResidualBashShimRule {
    fn name(&self) -> &'static str {
        NAME
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
        let residuals = residual_bash_manifest::required_paths(repository)?;
        let shell_scripts = PathSelector::new(&["**/*.sh"], &[])?;
        let mut findings = Vec::new();
        for path in shell_scripts.select(repository) {
            let path_text = path.as_str();
            if is_fixture_surface(path_text) || residuals.contains(path) {
                continue;
            }
            let source = repository.read_utf8(path)?;
            if !is_larch_shim(repository, path, &source)? {
                findings.push(Finding::new(path_text, 1, MESSAGE));
            }
        }
        check_refresh_wrapper(repository, &mut findings)?;
        Ok(RuleOutput::from_findings(findings))
    }
}

/// Hold the refresh wrapper to its exact delegation, even if the residual
/// manifest lists it.
fn check_refresh_wrapper(
    repository: &Repository,
    findings: &mut Vec<Finding>,
) -> Result<(), LintError> {
    let tracked = |path: &RepoPath| repository.paths().binary_search(path).is_ok();
    let wrapper = RepoPath::from_trusted(REFRESH_WRAPPER);
    if !tracked(&wrapper) {
        if tracked(&RepoPath::from_trusted(REFRESH_SKILL)) {
            findings.push(Finding::new(
                REFRESH_WRAPPER,
                1,
                "missing execution-issues refresh delegation wrapper",
            ));
        }
        return Ok(());
    }
    let source = repository.read_utf8(&wrapper)?;
    let delegates = is_larch_shim(repository, &wrapper, &source)? && {
        let syntax = repository.bash_syntax(&wrapper)?;
        // A `set` whose arguments run commands is not a leaf command.
        all_shell_command_words(&source)?.iter().all(|words| {
            words.first().is_none_or(|word| word != "set") || SET_OPTIONS.is_match(&words.join(" "))
        }) && leaf_bash_commands(&syntax).into_iter().any(|command| {
            let words = shell_command_words(command, &source);
            bootstrap_index(&words).is_some_and(|index| {
                words[index + 1..] == ["execution-issues", "refresh", "$@"]
            }) && source
                .get(command.byte_range())
                .is_some_and(|text| text.trim_end().ends_with("\"$@\""))
        })
    };
    if !delegates || source.contains("tracking-issue") {
        findings.push(Finding::new(REFRESH_WRAPPER, 1, REFRESH_MESSAGE));
    }
    Ok(())
}

fn is_larch_shim(
    repository: &Repository,
    path: &RepoPath,
    source: &str,
) -> Result<bool, LintError> {
    if source.lines().count() > MAX_SHIM_LINES {
        return Ok(false);
    }
    let syntax = repository.bash_syntax(path)?;
    if syntax.root_node().has_error() {
        return Ok(false);
    }
    let mut exec_count = 0;
    for command in leaf_bash_commands(&syntax) {
        let words = shell_command_words(command, source);
        let Some(program) = words.first().map(String::as_str) else {
            return Ok(false);
        };
        if program == "exec" {
            if bootstrap_index(&words).is_none() {
                return Ok(false);
            }
            exec_count += 1;
        } else if !matches!(
            program,
            "[" | "cd" | "dirname" | "export" | "pwd" | "set" | "test"
        ) {
            return Ok(false);
        }
    }
    Ok(exec_count == 1)
}

/// Return the index of the `scripts/larch.sh` word an `exec` command runs.
fn bootstrap_index(words: &[String]) -> Option<usize> {
    if words.first().map(String::as_str) != Some("exec") {
        return None;
    }
    let mut index = 1;
    if words.get(index).is_some_and(|word| word == "env") {
        index += 1;
        while words
            .get(index)
            .is_some_and(|word| ENV_ASSIGNMENT.is_match(word))
        {
            index += 1;
        }
    }
    let program = words.get(index)?.trim_start_matches("./");
    (program == "scripts/larch.sh" || program.ends_with("/scripts/larch.sh")).then_some(index)
}

crate::register_rule!(METADATA, RULE);
