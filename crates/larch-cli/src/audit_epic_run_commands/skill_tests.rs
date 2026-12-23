//! The skill's text against the commands it runs, and the audit it replaced
//! gone from the repository (#9241).

#[cfg(test)]
mod audit_epic_run_skill_tests {
    use super::super::AuditEpicRunCommand;
    use clap::{Command as ClapCommand, Subcommand as _};
    use larch_adapters::git::GixRepository;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn read(path: &str) -> String {
        fs::read_to_string(root().join(path)).expect(path)
    }

    #[test]
    fn the_skill_names_every_command_and_each_is_registered() {
        let skill = read("skills/audit-epic-run/SKILL.md");
        let registry = read("crates/larch-lint/data/command-registry.toml");
        let command = AuditEpicRunCommand::augment_subcommands(ClapCommand::new("audit-epic-run"));
        let verbs: Vec<&str> = command
            .get_subcommands()
            .map(ClapCommand::get_name)
            .collect();
        for verb in &verbs {
            assert!(
                skill.contains(&format!("larch.sh\" audit-epic-run {verb} ")),
                "the skill never runs {verb}"
            );
            assert!(
                registry.contains(&format!("domain = \"audit-epic-run\"\nverb = \"{verb}\"\n")),
                "{verb} has no registry row"
            );
        }
        for named in skill.split("larch.sh\" audit-epic-run ").skip(1) {
            let verb = named.split_whitespace().next().unwrap_or_default();
            assert!(
                verbs.contains(&verb),
                "the skill runs no such command: {verb}"
            );
        }
    }

    /// The names are built here, so that this file doesn't hold them.
    #[test]
    fn the_replaced_audit_is_named_nowhere() {
        let names = ["-", "_"].map(|joint| ["audit", "implement", "epic"].join(joint));
        let listed = GixRepository::discover(&root())
            .and_then(|repository| repository.tracked_paths())
            .expect("the tracked paths");
        let mut read = 0;
        for path in &listed {
            let path = String::from_utf8_lossy(path.as_bytes());
            // A tracked link or a file deleted in the work tree has no text here.
            let Ok(bytes) = fs::read(root().join(&*path)) else {
                continue;
            };
            read += 1;
            let text = String::from_utf8_lossy(&bytes);
            for name in &names {
                assert!(
                    !path.contains(name) && !text.contains(name),
                    "{path} names {name}"
                );
            }
        }
        assert!(read > 1_000, "only {read} files were read");
    }
}
