//! Require larch's authenticated launcher for raw Codex dispatches.
//!
//! # Crate survey (issue #7612)
//!
//! | Need | Selection |
//! |---|---|
//! | Markdown fences | Reuse `MarkdownDocument` fence-state support. |
//! | Shell commands | Reuse the shared tree-sitter Bash parser, retaining only the larch-specific launcher match. |
//! | Rust process builders | Reuse `command_arguments` static builder analysis. |

use std::{collections::BTreeSet, path::Path, sync::LazyLock};

use regex::Regex;
use syn::{ExprCall, ExprMethodCall, visit::Visit};

use crate::{
    Finding, LintError, Repository, Rule, RuleMetadata, RuleOutput,
    suppression::reason,
    syntax::{FenceState, MarkdownDocument, leaf_bash_commands},
};

use super::{
    command_arguments::{Argument, Constants},
    syn_helpers,
};

const NAME: &str = "codex-exec-auth";
const DESCRIPTION: &str = "Require shared auth wiring for raw Codex dispatches";
const SUPPRESSION_TOKEN: &str = "lint-codex-exec-auth";
const MESSAGE: &str =
    "unwired Codex dispatch without auth wiring; use scripts/larch.sh agent launch-codex-exec";

const LAUNCH_MESSAGE: &str = "vendor executable started outside larch's process runner, which holds a launch to the selected account; use ExternalProgram::Vendor";
const KEY_MESSAGE: &str = "vendor credential variable used outside the account inventory; take the key from larch_adapters::accounts, or add the file to KEY_FILES with its reason";

/// The executables a registered vendor is started by.
const VENDOR_EXECUTABLES: [&str; 5] = ["claude", "codex", "cursor", "cursor-agent", "agent"];
/// The credential variables, by their name, their constant and their
/// `ChildEnvironment` variant.
const KEY_NAMES: [&str; 9] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "AnthropicApiKey",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "OpenAiApiKey",
    "CURSOR_API_KEY",
    "CURSOR_AUTH_TOKEN",
    "CursorApiKey",
];
/// The production files that may name a credential variable, each with what it
/// does with it. The runner removes the variable again under a managed account.
const KEY_FILES: [(&str, &str); 10] = [
    ("crates/larch-core/src/config.rs", "declares the names"),
    ("crates/larch-core/src/process.rs", "declares the child variables"),
    ("crates/larch-core/src/vendor/accounts/vendors.rs", "each vendor's account adapter"),
    ("crates/larch-core/src/vendor/auth.rs", "gives Cursor the key it is handed"),
    ("crates/larch-core/src/vendor/panel.rs", "names the key a reviewer call is handed"),
    ("crates/larch-adapters/src/accounts.rs", "hands out a key by the account decision"),
    ("crates/larch-adapters/src/vendor_reviewers.rs", "gives Codex the key it is handed"),
    (
        "crates/larch-cli/src/implement_epic_commands/review_cli.rs",
        "reads the keys by the account decision",
    ),
    ("crates/larch-cli/src/runtime_entrypoint.rs", "carries the environment into nested larch"),
    ("crates/larch-cli/src/waterfall_commands.rs", "carries the environment into nested larch"),
];

static CODEX_EXEC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(^|[^A-Za-z0-9_])["'\\]?codex["'\\]?\s+exec"#)
        .expect("Codex command expression is valid")
});

pub static METADATA: RuleMetadata = RuleMetadata::new(
    NAME,
    DESCRIPTION,
    "crates/larch-lint/migration-ledger/codex-exec-auth.toml",
);

#[derive(Debug)]
pub struct CodexExecAuthRule;

pub static RULE: CodexExecAuthRule = CodexExecAuthRule;

impl Rule for CodexExecAuthRule {
    fn name(&self) -> &'static str {
        NAME
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
        let mut findings = Vec::new();
        for path in repository.paths() {
            let source = repository.read_utf8(path)?;
            if is_shell_path(path.as_str()) {
                let syntax = repository.bash_syntax(path)?;
                findings.extend(check_shell(path.as_str(), &source, &syntax)?);
            } else if is_markdown_path(path.as_str()) {
                findings.extend(check_markdown(path.as_str(), &source)?);
            } else if has_lowercase_extension(path.as_str(), "rs") {
                findings.extend(check_rust(path.as_str(), &source)?);
            }
        }
        findings.sort();
        findings.dedup();
        Ok(RuleOutput::from_findings(findings))
    }
}

crate::register_rule!(METADATA, RULE);

fn is_shell_path(path: &str) -> bool {
    if !has_lowercase_extension(path, "sh") || path.rsplit('/').next().is_some_and(|name| name.starts_with("test-")) {
        return false;
    }
    let parts: Vec<&str> = path.split('/').collect();
    matches!(parts.as_slice(), ["scripts", _]) || matches!(parts.as_slice(), ["skills", _, "scripts", ..])
}

fn is_markdown_path(path: &str) -> bool {
    (path.starts_with("skills/") || path.starts_with(".claude/skills/")) && has_lowercase_extension(path, "md")
}

fn check_shell(
    path: &str,
    source: &str,
    syntax: &tree_sitter::Tree,
) -> Result<Vec<Finding>, LintError> {
    let mut lines = BTreeSet::new();
    for command in leaf_bash_commands(syntax) {
        let text = source.get(command.byte_range()).unwrap_or("");
        if CODEX_EXEC.is_match(text) && !range_suppressed(source, command, SUPPRESSION_TOKEN)? {
            lines.insert(line_number(command.start_position().row));
        }
    }
    Ok(lines
        .into_iter()
        .map(|line| Finding::new(path, line, MESSAGE))
        .collect())
}

fn range_suppressed(source: &str, node: tree_sitter::Node<'_>, token: &str) -> Result<bool, LintError> {
    let start = node.start_position().row;
    let end = node.end_position().row;
    source
        .lines()
        .skip(start)
        .take(end.saturating_sub(start) + 1)
        .try_fold(false, |suppressed, line| {
            Ok(suppressed || reason(line, token)?.is_some())
        })
}

fn check_markdown(path: &str, source: &str) -> Result<Vec<Finding>, LintError> {
    let mut findings = Vec::new();
    let mut pending = String::new();
    let mut pending_line = 0_usize;
    for line in MarkdownDocument::new(source).lines() {
        let inside_bash = matches!(line.fence_state(), FenceState::Inside { language: Some(language) } if is_bash(language));
        if !inside_bash || line.is_fence_boundary() {
            findings.extend(flush_markdown_line(path, &mut pending, &mut pending_line)?);
            continue;
        }
        if pending.is_empty() {
            pending_line = line.number();
        }
        pending.push_str(line.text());
        if pending.trim_end().ends_with('\\') {
            let length = pending
                .trim_end_matches(char::is_whitespace)
                .strip_suffix('\\')
                .map_or(0, str::len);
            pending.truncate(length);
            pending.push(' ');
            continue;
        }
        findings.extend(flush_markdown_line(path, &mut pending, &mut pending_line)?);
    }
    findings.extend(flush_markdown_line(path, &mut pending, &mut pending_line)?);
    Ok(findings)
}

const fn is_bash(language: &str) -> bool {
    language.eq_ignore_ascii_case("bash")
        || language.eq_ignore_ascii_case("sh")
        || language.eq_ignore_ascii_case("shell")
}

fn flush_markdown_line(
    path: &str,
    pending: &mut String,
    pending_line: &mut usize,
) -> Result<Vec<Finding>, LintError> {
    if pending.is_empty() {
        return Ok(Vec::new());
    }
    let line = std::mem::take(pending);
    let number = std::mem::replace(pending_line, 0);
    if line.trim_start().starts_with('#') || reason(&line, SUPPRESSION_TOKEN)?.is_some() || !CODEX_EXEC.is_match(&line) {
        return Ok(Vec::new());
    }
    let number = u32::try_from(number).map_err(|_| LintError::new(format!("{path}: line number exceeds u32")))?;
    Ok(vec![Finding::new(path, number, MESSAGE)])
}

fn check_rust(path: &str, source: &str) -> Result<Vec<Finding>, LintError> {
    let syntax = crate::syntax::RustSyntax::parse(path, source)?;
    let constants = Constants::from_file(syntax.file());
    let mut visitor = RustCommandVisitor {
        constants: &constants,
        lines: BTreeSet::new(),
    };
    visitor.visit_file(syntax.file());
    let account_lines = if is_production_rust(path) {
        let mut account = AccountVisitor {
            constants: &constants,
            keys_allowed: KEY_FILES.iter().any(|(file, _)| *file == path),
            found: BTreeSet::new(),
        };
        account.visit_file(syntax.file());
        account.found
    } else {
        BTreeSet::new()
    };
    visitor
        .lines
        .into_iter()
        .map(|line| (line, MESSAGE))
        .chain(account_lines)
        .filter_map(|(line, message)| {
            let text = source.lines().nth(line.saturating_sub(1)).unwrap_or("");
            match reason(text, SUPPRESSION_TOKEN) {
                Ok(None) => Some(Ok(Finding::new(path, u32::try_from(line).unwrap_or(u32::MAX), message))),
                Ok(Some(_)) => None,
                Err(error) => Some(Err(error)),
            }
        })
        .collect()
}

struct RustCommandVisitor<'syntax> {
    constants: &'syntax Constants<'syntax>,
    lines: BTreeSet<usize>,
}

impl<'ast> Visit<'ast> for RustCommandVisitor<'_> {
    fn visit_expr_method_call(&mut self, method: &'ast ExprMethodCall) {
        if let Some(command) = self.constants.extend_builder(method)
            && matches!(command.arguments.as_slice(), [Argument::Static(program), Argument::Static(action), ..] if program == "codex" && action == "exec")
        {
            self.lines.insert(command.root_span.start().line);
        }
        syn::visit::visit_expr_method_call(self, method);
    }
}

/// Whether `path` is compiled into the installed larch.
fn is_production_rust(path: &str) -> bool {
    path.starts_with("crates/")
        && path.contains("/src/")
        && !path.contains("/tests/")
        && !path.ends_with("/tests.rs")
        && !path.starts_with("crates/larch-lint/")
        && !path.starts_with("crates/larch-test-support/")
}

/// Finds a launch or a credential that passes by the account decision.
struct AccountVisitor<'syntax> {
    constants: &'syntax Constants<'syntax>,
    keys_allowed: bool,
    found: BTreeSet<(usize, &'static str)>,
}

impl AccountVisitor<'_> {
    fn key(&mut self, name: &str, span: proc_macro2::Span) {
        if !self.keys_allowed && KEY_NAMES.contains(&name) {
            self.found.insert((span.start().line, KEY_MESSAGE));
        }
    }
}

impl<'ast> Visit<'ast> for AccountVisitor<'_> {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if !syn_helpers::has_cfg_test(&item.attrs) {
            syn::visit::visit_item_mod(self, item);
        }
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if !syn_helpers::has_cfg_test(&item.attrs) {
            syn::visit::visit_item_fn(self, item);
        }
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if let syn::Expr::Path(function) = &*call.func
            && let [.., owner, name] = function.path.segments.iter().collect::<Vec<_>>().as_slice()
            && owner.ident == "Command"
            && name.ident == "new"
            && let Some(Argument::Static(program)) =
                call.args.first().map(|program| self.constants.argument(program))
            && program
                .rsplit('/')
                .next()
                .is_some_and(|name| VENDOR_EXECUTABLES.contains(&name))
        {
            self.found.insert((name.ident.span().start().line, LAUNCH_MESSAGE));
        }
        syn::visit::visit_expr_call(self, call);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        if let Some(last) = path.segments.last() {
            self.key(&last.ident.to_string(), last.ident.span());
        }
        syn::visit::visit_path(self, path);
    }

    fn visit_lit_str(&mut self, literal: &'ast syn::LitStr) {
        self.key(&literal.value(), literal.span());
    }
}

fn line_number(row: usize) -> u32 {
    u32::try_from(row + 1).unwrap_or(u32::MAX)
}

fn has_lowercase_extension(path: &str, expected: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension == expected)
}
