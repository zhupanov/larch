//! Keep public skill names apart from the commands of the supported coding tools.
//!
//! The checked inventory in `data/reserved-skill-names.toml` records what each
//! tool owns, where that was read, and when. The rule never contacts a service,
//! so a tool's new command is caught only once a maintainer refreshes the file.
//!
//! Crate survey: the inventory reuses the workspace `toml` and `serde` crates,
//! whose date type already refuses an impossible date; entry discovery reuses
//! [`PathSelector`]. Frontmatter needs only its `name` keys, so a YAML parser
//! is not added.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use toml::value::Datetime;

use crate::{
    Finding, LintError, PathSelector, RepoPath, Repository, Rule, RuleMetadata, RuleOutput,
};

const NAME: &str = "reserved-skill-names";
const DESCRIPTION: &str =
    "Reject public skill names that a supported coding tool or another skill already uses";
const INVENTORY_PATH: &str = "crates/larch-lint/data/reserved-skill-names.toml";
const SCHEMA_VERSION: u32 = 1;
const HOSTS: [&str; 3] = ["claude-code", "codex", "cursor"];
const SKILL_PATTERNS: &[&str] = &["skills/*/SKILL.md", ".claude/skills/*/SKILL.md"];
/// Command files register a name of their own, without a skill directory.
const COMMAND_PATTERNS: &[&str] = &["commands/**/*.md", ".claude/commands/**/*.md"];
const PLUGIN_MANIFESTS: [&str; 2] = [
    ".claude-plugin/plugin.json",
    ".claude-plugin/marketplace.json",
];
/// The only renames an exception may wait for: skill, replacement, epic.
const AGREED_RENAMES: [(&str, &str, u32); 3] = [
    ("design", "design-it", 9590),
    ("review", "review-it", 9590),
    ("status", "larch-status", 9634),
];

pub static METADATA: RuleMetadata = RuleMetadata::new(
    NAME,
    DESCRIPTION,
    "crates/larch-lint/migration-ledger/reserved-skill-names.toml",
);

#[derive(Debug)]
pub struct ReservedSkillNamesRule;

pub static RULE: ReservedSkillNamesRule = ReservedSkillNamesRule;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    schema_version: u32,
    hosts: Vec<Host>,
    #[serde(default)]
    exceptions: Vec<Exception>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Host {
    id: String,
    scope: String,
    checked: Datetime,
    sources: Vec<String>,
    matching: Matching,
    commands: Vec<String>,
    bundled: Vec<String>,
    aliases: BTreeMap<String, String>,
}

/// How a tool compares a typed command with the names it knows.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Matching {
    Exact,
    IgnoreAsciiCase,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exception {
    skill: String,
    path: String,
    replacement: String,
    epic: u32,
    recorded: Datetime,
    removal_condition: String,
}

/// One name a skill or command file registers.
struct PublicName {
    name: String,
    path: String,
    line: u32,
}

impl Rule for ReservedSkillNamesRule {
    fn name(&self) -> &'static str {
        NAME
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
        let text = repository.read_required_utf8(
            &RepoPath::from_trusted(INVENTORY_PATH),
            format!("{INVENTORY_PATH}: reserved-name inventory is missing"),
        )?;
        let inventory = parse_inventory(&text)?;
        let mut findings = check_manifests(repository)?;
        let names = public_names(repository, &mut findings)?;
        for name in &names {
            findings.extend(check_name(name, &inventory));
        }
        findings.extend(check_duplicates(&names));
        for exception in &inventory.exceptions {
            findings.extend(check_exception(exception, &inventory.hosts, &names, &text));
        }
        Ok(RuleOutput::from_findings(findings))
    }
}

fn parse_inventory(text: &str) -> Result<Inventory, LintError> {
    let inventory: Inventory = toml::from_str(text)
        .map_err(|error| invalid(format!("invalid inventory TOML: {error}")))?;
    if inventory.schema_version != SCHEMA_VERSION {
        return Err(invalid(format!("schema_version must be {SCHEMA_VERSION}")));
    }
    let mut ids = BTreeSet::new();
    for host in &inventory.hosts {
        if !HOSTS.contains(&host.id.as_str()) {
            return Err(invalid(format!("unknown host {:?}", host.id)));
        }
        if !ids.insert(host.id.as_str()) {
            return Err(invalid(format!("duplicate host {}", host.id)));
        }
        validate_host(host)?;
    }
    if let Some(missing) = HOSTS.iter().find(|id| !ids.contains(*id)) {
        return Err(invalid(format!("missing host {missing}")));
    }
    let mut skills = BTreeSet::new();
    for exception in &inventory.exceptions {
        let skill = &exception.skill;
        require_date(exception.recorded, &format!("exception {skill}: recorded"))?;
        if exception.removal_condition.trim().is_empty() {
            return Err(invalid(format!(
                "exception {skill}: removal_condition is empty"
            )));
        }
        if !skills.insert(skill) {
            return Err(invalid(format!("duplicate exception for {skill}")));
        }
    }
    Ok(inventory)
}

fn validate_host(host: &Host) -> Result<(), LintError> {
    let id = &host.id;
    require_date(host.checked, &format!("host {id}: checked"))?;
    if host.scope.trim().is_empty() {
        return Err(invalid(format!("host {id}: scope is empty")));
    }
    if host.sources.is_empty() || host.sources.iter().any(|source| source.trim().is_empty()) {
        return Err(invalid(format!(
            "host {id}: sources must name where the list was read"
        )));
    }
    if host.commands.is_empty() {
        return Err(invalid(format!("host {id}: commands is empty")));
    }
    let mut owned = BTreeSet::new();
    for name in host.commands.iter().chain(&host.bundled) {
        require_reserved_name(id, name)?;
        if !owned.insert(name) {
            return Err(invalid(format!("host {id}: {name} is listed twice")));
        }
    }
    for (alias, target) in &host.aliases {
        require_reserved_name(id, alias)?;
        if owned.contains(alias) {
            return Err(invalid(format!(
                "host {id}: {alias} is both a command and an alias"
            )));
        }
        if !owned.contains(target) {
            return Err(invalid(format!(
                "host {id}: alias {alias} names unknown command {target}"
            )));
        }
    }
    Ok(())
}

fn require_reserved_name(host: &str, name: &str) -> Result<(), LintError> {
    // A tool may put its own commands in a namespace, such as `ship:review`.
    if name.split(':').all(is_public_name) {
        Ok(())
    } else {
        Err(invalid(format!(
            "host {host}: malformed command name {name:?}"
        )))
    }
}

fn require_date(value: Datetime, field: &str) -> Result<(), LintError> {
    if value.date.is_some() && value.time.is_none() && value.offset.is_none() {
        Ok(())
    } else {
        Err(invalid(format!("{field} must be a date without a time")))
    }
}

fn is_public_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn invalid(message: impl std::fmt::Display) -> LintError {
    LintError::new(format!("{INVENTORY_PATH}: {message}"))
}

/// Collect the directory name and the declared name of every entry file.
///
/// A skill must declare its name on a plain unindented line, in frontmatter
/// whose other unindented lines are plain keys too. Every other YAML form, such
/// as an indented or a flow-style mapping, is a finding, so it can't hide a name
/// from this rule.
fn public_names(
    repository: &Repository,
    findings: &mut Vec<Finding>,
) -> Result<Vec<PublicName>, LintError> {
    let mut names = Vec::new();
    for path in PathSelector::new(SKILL_PATTERNS, &[])?.select(repository) {
        let directory = path.as_str().split('/').nth_back(1).unwrap_or_default();
        let source = repository.read_utf8(path)?;
        let declared = declared_names(&source);
        if declared.is_empty() {
            findings.push(Finding::new(
                path.as_str(),
                1,
                "frontmatter must declare the skill on an unindented `name: <name>` line, \
                 and its other unindented lines must be plain `key:` lines or comments",
            ));
        }
        if declared.iter().all(|(_, name)| name != directory) {
            names.push(PublicName {
                name: directory.to_owned(),
                path: path.as_str().to_owned(),
                line: 1,
            });
        }
        names.extend(declared.into_iter().map(|(line, name)| PublicName {
            name,
            path: path.as_str().to_owned(),
            line,
        }));
    }
    for path in PathSelector::new(COMMAND_PATTERNS, &[])?.select(repository) {
        let file = path.as_str().rsplit('/').next().unwrap_or_default();
        names.push(PublicName {
            name: file.strip_suffix(".md").unwrap_or(file).to_owned(),
            path: path.as_str().to_owned(),
            line: 1,
        });
    }
    Ok(names)
}

/// Return each distinct frontmatter `name` without its quotes or slash.
///
/// Return none when the frontmatter isn't a block mapping of plain unindented
/// keys. Only in that form is every top-level key at the start of a line.
fn declared_names(source: &str) -> Vec<(u32, String)> {
    let mut lines = (1_u32..).zip(source.lines());
    if lines
        .next()
        .is_none_or(|(_, line)| line.trim_end() != "---")
    {
        return Vec::new();
    }
    let mut names: Vec<(u32, String)> = Vec::new();
    let mut in_mapping = false;
    for (number, line) in lines.take_while(|(_, line)| line.trim_end() != "---") {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            if in_mapping {
                continue;
            }
            return Vec::new();
        }
        let Some((key, value)) = line.split_once(':') else {
            return Vec::new();
        };
        let key = unquote(key);
        if !is_plain_key(key) {
            return Vec::new();
        }
        in_mapping = true;
        if key != "name" {
            continue;
        }
        let value = value.split(" #").next().unwrap_or_default();
        let name = unquote(value);
        let name = name.strip_prefix('/').unwrap_or(name);
        if names.iter().all(|(_, known)| known != name) {
            names.push((number, name.to_owned()));
        }
    }
    names
}

fn is_plain_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn unquote(value: &str) -> &str {
    value.trim().trim_matches(['"', '\''])
}

/// Refuse a manifest that registers entries outside the scanned locations.
fn check_manifests(repository: &Repository) -> Result<Vec<Finding>, LintError> {
    let mut findings = Vec::new();
    for path in PathSelector::new(&PLUGIN_MANIFESTS, &[])?.select(repository) {
        let source = repository.read_utf8(path)?;
        let manifest: serde_json::Value = serde_json::from_str(&source)
            .map_err(|error| LintError::new(format!("{}: invalid JSON: {error}", path.as_str())))?;
        let plugins = manifest["plugins"].as_array().into_iter().flatten();
        for plugin in std::iter::once(&manifest).chain(plugins) {
            for key in ["commands", "skills"] {
                if plugin.get(key).is_some() {
                    findings.push(Finding::new(
                        path.as_str(),
                        1,
                        format!("`{key}` registers names this rule does not read; keep entries under skills/"),
                    ));
                }
            }
        }
    }
    Ok(findings)
}

fn check_name(public: &PublicName, inventory: &Inventory) -> Option<Finding> {
    let PublicName { name, path, line } = public;
    let owners = reserving_hosts(name, &inventory.hosts);
    if !owners.is_empty() {
        let excepted = inventory
            .exceptions
            .iter()
            .any(|exception| exception.skill == *name && exception.path == *path);
        return (!excepted).then(|| {
            Finding::new(
                path,
                *line,
                format!(
                    "/{name} is already a command of {}; choose another name",
                    owners.join(", ")
                ),
            )
        });
    }
    (!is_public_name(name)).then(|| {
        Finding::new(
            path,
            *line,
            format!("public name {name:?} must use lowercase letters, digits and hyphens"),
        )
    })
}

fn reserving_hosts<'inventory>(name: &str, hosts: &'inventory [Host]) -> Vec<&'inventory str> {
    hosts
        .iter()
        .filter(|host| {
            host.commands
                .iter()
                .chain(&host.bundled)
                .chain(host.aliases.keys())
                .any(|reserved| match host.matching {
                    Matching::Exact => reserved == name,
                    Matching::IgnoreAsciiCase => reserved.eq_ignore_ascii_case(name),
                })
        })
        .map(|host| host.id.as_str())
        .collect()
}

fn check_duplicates(names: &[PublicName]) -> Vec<Finding> {
    let mut first: BTreeMap<String, &str> = BTreeMap::new();
    let mut findings = Vec::new();
    for public in names {
        let key = public.name.to_ascii_lowercase();
        let owner = *first.entry(key).or_insert(&public.path);
        if owner != public.path {
            findings.push(Finding::new(
                &public.path,
                public.line,
                format!("/{} is already registered by {owner}", public.name),
            ));
        }
    }
    findings
}

fn check_exception(
    exception: &Exception,
    hosts: &[Host],
    names: &[PublicName],
    text: &str,
) -> Vec<Finding> {
    let Exception {
        skill,
        path,
        replacement,
        epic,
        ..
    } = exception;
    let mut problems = Vec::new();
    if !AGREED_RENAMES.contains(&(skill, replacement, *epic)) {
        problems.push("is not one of the agreed renames".to_owned());
    }
    if *path != format!("skills/{skill}/SKILL.md") {
        problems.push(format!("must name skills/{skill}/SKILL.md, not {path}"));
    }
    if !names
        .iter()
        .any(|public| public.name == *skill && public.path == *path)
    {
        problems.push("is stale: the skill is gone".to_owned());
    }
    if let Some(other) = names
        .iter()
        .find(|public| public.path == *path && public.name != *skill)
    {
        problems.push(format!("does not cover /{}, which {path} declares", other.name));
    }
    if names.iter().any(|public| public.name == *replacement) {
        problems.push(format!("is stale: /{replacement} exists"));
    }
    if reserving_hosts(skill, hosts).is_empty() {
        problems.push("is stale: no tool reserves the name".to_owned());
    }
    let row = format!("skill = \"{skill}\"");
    let line = (1_u32..)
        .zip(text.lines())
        .find_map(|(number, line)| (line.trim() == row).then_some(number))
        .unwrap_or(1);
    problems
        .into_iter()
        .map(|problem| {
            Finding::new(
                INVENTORY_PATH,
                line,
                format!("exception for /{skill} {problem}"),
            )
        })
        .collect()
}

crate::register_rule!(METADATA, RULE);
