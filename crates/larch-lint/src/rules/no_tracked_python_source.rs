//! Fail when the tracked tree contains any Python source file.
//!
//! Umbrella #8926 finished retiring the Python runtime: `python/` is deleted
//! and `git ls-files '*.py'` is empty. This rule owns that outcome for the whole
//! tree: it fails when any tracked path ends in `.py`, in any letter case, so no
//! domain rule lists the sources it retired.

use crate::{Finding, LintError, Repository, Rule, RuleMetadata, RuleOutput};

const NAME: &str = "no-tracked-python-source";
const DESCRIPTION: &str = "Fail when any tracked path is a Python source file";
const MESSAGE: &str = "tracked Python source is not permitted after the Rust migration";

pub static METADATA: RuleMetadata = RuleMetadata::new(
    NAME,
    DESCRIPTION,
    "crates/larch-lint/migration-ledger/no-tracked-python-source.toml",
);

#[derive(Debug)]
pub struct NoTrackedPythonSourceRule;

pub static RULE: NoTrackedPythonSourceRule = NoTrackedPythonSourceRule;

crate::register_rule!(METADATA, RULE);

impl Rule for NoTrackedPythonSourceRule {
    fn name(&self) -> &'static str {
        NAME
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
        let findings = repository
            .paths()
            .iter()
            .filter(|path| is_python_source(path.as_str()))
            .map(|path| Finding::new(path.as_str(), 1, MESSAGE))
            .collect();
        Ok(RuleOutput::from_findings(findings))
    }
}

fn is_python_source(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .unwrap_or(path)
        .rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("py"))
}

#[cfg(test)]
mod tests {
    use super::{MESSAGE, NoTrackedPythonSourceRule};
    use crate::{Finding, Git, LintError, Repository, Rule};
    use std::path::{Path, PathBuf};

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

    fn repository_with(files: &[(&str, &str)]) -> (tempfile::TempDir, Repository) {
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
        (temporary, repository)
    }

    #[test]
    fn fails_on_a_tracked_python_source() {
        let (_temporary, repository) = repository_with(&[("scripts/x.py", "print('x')\n")]);
        let output = NoTrackedPythonSourceRule.check(&repository).expect("check");
        assert_eq!(output.findings().len(), 1);
        let rendered = output.findings()[0].to_string();
        assert!(rendered.starts_with("scripts/x.py:1:"), "{rendered}");
        assert!(rendered.contains(MESSAGE), "{rendered}");
    }

    #[test]
    fn fails_on_every_former_source_and_extension_case() {
        let former = [
            "python/larch/agents/agents.py",
            "python/larch/bgjob/daemon.PY",
            "python/larch/core/cleanup_skill.py",
            "python/larch/core/external_defaults.Py",
            "python/larch/core/upgrade_larch.py",
            "python/larch/implement/ship_recovery.py",
            "python/larch/issue/execution_issues.py",
            "python/larch/issue/tracking_issue.py",
            "python/larch/release/assets.pY",
            "python/larch/report/progress_file.py",
            "python/larch/report/run_log_manifest.py",
            "python/larch/report/timing.py",
            "python/larch/review/voting.py",
            "python/larch/state/stall_recovery.py",
        ];
        let (_temporary, repository) = repository_with(&former.map(|path| (path, "pass\n")));
        let output = NoTrackedPythonSourceRule.check(&repository).expect("check");
        let expected = former.map(|path| Finding::new(path, 1, MESSAGE));
        assert_eq!(output.findings(), expected);
    }

    #[test]
    fn passes_when_no_python_source_is_tracked() {
        let (_temporary, repository) = repository_with(&[
            ("crates/larch-lint/src/lib.rs", "// rust\n"),
            ("scripts/larch.sh", "#!/usr/bin/env bash\n"),
            ("docs/notes.md", "# notes\n"),
        ]);
        let output = NoTrackedPythonSourceRule.check(&repository).expect("check");
        assert!(output.findings().is_empty(), "{:?}", output.findings());
    }
}
