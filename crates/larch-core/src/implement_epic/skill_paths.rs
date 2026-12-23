//! `/implement-epic`'s own paths in larch's repository: what a proposal may
//! change, and whose history an audit reads.

/// The skill and its briefs, its Rust rules, its commands (the directory and
/// the `.rs` file beside it), and its contract.
pub const SKILL_PATHS: [&str; 4] = [
    "skills/implement-epic/",
    "crates/larch-core/src/implement_epic/",
    "crates/larch-cli/src/implement_epic_commands",
    "docs/implement-epic.md",
];

/// Whether the file at `path` is one of the skill's.
#[must_use]
pub fn is_skill_path(path: &str) -> bool {
    is_under(&SKILL_PATHS, path)
}

/// Whether the file at `path` is one of `paths`, each in [`SKILL_PATHS`]'
/// form.
#[must_use]
pub fn is_under(paths: &[&str], path: &str) -> bool {
    paths.iter().any(|own| {
        path.strip_prefix(own).is_some_and(|rest| {
            own.ends_with('/') || rest.is_empty() || rest == ".rs" || rest.starts_with('/')
        })
    })
}

#[cfg(test)]
mod tests {
    use super::is_skill_path;

    #[test]
    fn a_path_is_the_skills_only_whole() {
        for path in [
            "skills/implement-epic/SKILL.md",
            "crates/larch-core/src/implement_epic/audit/report.rs",
            "crates/larch-cli/src/implement_epic_commands.rs",
            "crates/larch-cli/src/implement_epic_commands/tests/same.rs",
            "docs/implement-epic.md",
        ] {
            assert!(is_skill_path(path), "{path}");
        }
        for path in [
            "skills/implement-epic-audit/SKILL.md",
            "crates/larch-cli/src/implement_epic_commands_old.rs",
            "docs/implement-epic.md.bak",
            "x/docs/implement-epic.md",
            "crates/larch-core/src/audit_epic_run/mod.rs",
        ] {
            assert!(!is_skill_path(path), "{path}");
        }
    }
}
