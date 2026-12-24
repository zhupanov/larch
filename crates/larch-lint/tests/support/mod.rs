use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Output},
};

use assert_cmd::assert::Assert;
use clap::Parser;
use tempfile::TempDir;

#[derive(Parser)]
#[command(name = "larch-lint-test")]
struct TestCli {
    #[command(flatten)]
    arguments: larch_lint::LintArguments,
}

pub struct LintTestCommand {
    current_dir: PathBuf,
    arguments: Vec<OsString>,
}

impl LintTestCommand {
    pub fn arg(&mut self, argument: impl Into<OsString>) -> &mut Self {
        self.arguments.push(argument.into());
        self
    }

    pub fn args<I, S>(&mut self, arguments: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.arguments.extend(arguments.into_iter().map(Into::into));
        self
    }

    pub fn assert(&self) -> Assert {
        let parsed = TestCli::try_parse_from(
            std::iter::once(OsString::from("larch-lint-test"))
                .chain(self.arguments.iter().cloned()),
        );
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = match parsed {
            Ok(cli) => larch_lint::run_cli_with_io(
                cli.arguments,
                Some(&self.current_dir),
                &mut stdout,
                &mut stderr,
            )
            .as_i32(),
            Err(error) => {
                stderr.extend_from_slice(error.to_string().as_bytes());
                error.exit_code()
            }
        };
        Assert::new(Output {
            status: exit_status(code),
            stdout,
            stderr,
        })
    }
}

#[cfg(unix)]
fn exit_status(code: i32) -> ExitStatus {
    use std::os::unix::process::ExitStatusExt as _;

    ExitStatus::from_raw(code << 8)
}

#[cfg(windows)]
fn exit_status(code: i32) -> ExitStatus {
    use std::os::windows::process::ExitStatusExt as _;

    ExitStatus::from_raw(code as u32)
}

pub struct TempRepo {
    directory: TempDir,
}

impl TempRepo {
    pub fn new() -> Self {
        let directory = tempfile::tempdir().expect("tempdir");
        run_git(directory.path(), ["init", "--quiet"]);
        let repository = Self { directory };
        seed_tracked_tree(&repository);
        repository
    }

    pub fn path(&self) -> &Path {
        self.directory.path()
    }

    pub fn write(&self, relative: &str, contents: &[u8]) {
        let path = self.path().join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create fixture parent");
        }
        fs::write(path, contents).expect("write fixture");
    }

    pub fn commit_all(&self) {
        run_git(self.path(), ["add", "--all"]);
        run_git(
            self.path(),
            [
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "user.name=Fixture",
                "commit",
                "--quiet",
                "-m",
                "fixture",
            ],
        );
    }

    pub fn command_from(cwd: impl Into<PathBuf>) -> LintTestCommand {
        LintTestCommand {
            current_dir: cwd.into(),
            arguments: Vec::new(),
        }
    }
}

fn seed_tracked_tree(repository: &TempRepo) {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (source_name, destination_prefix) in [
        ("migration-ledger", "crates/larch-lint/migration-ledger"),
        ("policy", "crates/larch-lint/policy"),
        ("config", "crates/larch-lint/config"),
    ] {
        let source = manifest_dir.join(source_name);
        if source.is_dir() {
            copy_tree(repository, &source, destination_prefix);
        }
    }
    // Fixture repos use an empty guideline baseline and a short guidelines
    // document so shared CLI tests stay independent of live debt.
    repository.write(
        "crates/larch-lint/config/guideline-no-exception-baseline.json",
        b"[]\n",
    );
    repository.write(
        "crates/larch-lint/config/bg-wait-allowlist.txt",
        b"# no retained exceptions\n",
    );
    repository.write(
        "crates/larch-lint/migration-ledger/static-token-refusal-fanout.toml",
        b"rule = \"static-token-refusal-fanout\"\n",
    );
    repository.write(
        "crates/larch-lint/config/skill-structure-pins.jsonl",
        b"# fixture manifest\n",
    );
    repository.write(
        "ARCHITECTURAL_GUIDELINES.md",
        b"### G-Fixture-1: Fixture guidance\n- Why: fixture body.\n- Deviate when: when a fixture needs an exception.\n",
    );
    repository.write(
        "skills/shared/topology.tsv",
        b"fixture\tfixture authority\tcomposition\tskills/shared/topology-authority.md\n",
    );
    repository.write(
        "skills/shared/topology-authority.md",
        b"fixture authority\n",
    );
    seed_skill_run_lifecycle_fixture(repository);
    repository.write(
        "crates/larch-lint/data/reserved-skill-names.toml",
        ["claude-code", "codex", "cursor"]
            .iter()
            .fold("schema_version = 1\n".to_owned(), |inventory, host| {
                inventory
                    + &format!(
                        "[[hosts]]\nid = \"{host}\"\nscope = \"fixture\"\nchecked = 2026-01-01\nsources = [\"fixture\"]\nmatching = \"exact\"\ncommands = [\"fixture\"]\nbundled = []\naliases = {{}}\n"
                    )
            })
            .as_bytes(),
    );
    repository.write(
        "README.md",
        b"<table>\n<tr><td><a href=\"docs/skills.md#design\"><code>/design</code></a></td></tr>\n<tr><td><a href=\"docs/skills.md#review\"><code>/review</code></a></td></tr>\n</table>\n",
    );
    repository.write("docs/skills.md", b"### `/design`\n\n### `/review`\n");
    repository.write(
        "scripts/lint-readability-preamble.tsv",
        b"__metadata__\tmetadata-min-count\t0\t\nskills/design/SKILL.md\tskill-exempt\t0\tfixture\t\nskills/review/SKILL.md\tskill-exempt\t0\tfixture\t\n",
    );
    repository.write("hooks/hooks.json", b"{\"hooks\": {}}\n");
    repository.write(
        "crates/larch-cli/tests/clean_install.rs",
        b"const CLEAN_INSTALL_CASES: &[CleanInstallCase] = &[CleanInstallCase::new(\"clean-install-fixture-run\", \"fixture\", \"run\")];\n",
    );
    repository.write(
        "crates/larch-lint/data/command-registry.toml",
        b"schema_version = 3\n\n[[commands]]\ndomain = \"fixture\"\nverb = \"run\"\nmachine_stdout = false\nowner = \"rust\"\nplanning_issue = 7661\nmigration_issue = 7661\n",
    );
    // The all-rule fixture must carry a structurally valid GitHub matrix: the
    // #7685 closure guard consumes it fail-closed even when this fixture has
    // no #7685-owned command.
    repository.write(
        "crates/larch-adapters/src/github/mod.rs",
        b"pub fn fixture_owner() {}\n",
    );
    repository.write(
        "docs/github-service-inventory.md",
        b"<!-- github-service-ownership:start -->\n```text\noperation\tadapter_owner\tcurrent_owner\tplanning_issues\timplementation_parity\tconsumer_cutover\tpython_removal\tcommands\nactions\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\nattestations\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\ncomments\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\nissue-dependencies\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\nissue-sub-issues\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\nissues\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\nlabels\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\npull-requests\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\nreleases\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\nrepository-metadata\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\n```\n<!-- github-service-ownership:end -->\n",
    );
    repository.write(
        "crates/larch-core/src/report/timing.rs",
        b"pub const TIMING_TASK_KINDS_ALLOWED: [&str; 1] = [\"fixture-kind\"];\n",
    );
    repository.write("scripts/residual-bash-paths.txt", b"# residual paths\n");
    for path in [
        "skills/shared/reviewer-templates.md",
        "agents/code-reviewer.md",
        "agents/reviewer-structure.md",
        "agents/reviewer-correctness.md",
        "agents/reviewer-testing.md",
        "agents/reviewer-security.md",
        "agents/reviewer-edge-cases.md",
        "agents/reviewer-plan-fidelity.md",
        "agents/reviewer-code-robustness.md",
        "docs/review-agents.md",
    ] {
        repository.write(
            path,
            b"**MANDATORY: READ ENTIRE FILE before composing fixture text: `${CLAUDE_PLUGIN_ROOT}/skills/shared/readability-style.md`.**\n`code-quality` / `risk-integration` / `correctness` / `architecture` / `security`\n",
        );
    }
}

fn seed_skill_run_lifecycle_fixture(repository: &TempRepo) {
    repository.write(
        "skills/shared/run-lifecycle.md",
        b"lifecycle-start lifecycle-finalize lifecycle-failure lifecycle-cancel lifecycle-early-return\n",
    );
    repository.write(
        "skills/shared/run-lifecycle-ownership.tsv",
        b"skill\tstart_owner\tterminal_owner\tno_archive_exception\n*\tskills/shared/run-lifecycle.md\tskills/shared/run-lifecycle.md\t-\n",
    );
    repository.write(".claude/skills/.keep", b"fixture\n");
    for (skill, path) in [
        ("review", "skills/review/SKILL.md"),
        ("design", "skills/design/SKILL.md"),
    ] {
        repository.write(
            path,
            format!(
                "---\nname: {skill}\n---\n# larch-run-lifecycle: shared-v1 skill={skill}\nallowed-tools: Bash\n**MANDATORY: Follow the complete shared lifecycle contract in `${{CLAUDE_PLUGIN_ROOT}}/skills/shared/run-lifecycle.md` with declared skill `{skill}`.**\ncode-quality / risk-integration / correctness / architecture / security\n"
            )
            .as_bytes(),
        );
    }
    repository.write(
        "crates/larch-cli/src/plan_prompt_commands.rs",
        b"const FOCUS_AREAS: &str = \"code-quality / risk-integration / correctness / architecture / security\";\n",
    );
}

fn copy_tree(repository: &TempRepo, source_dir: &Path, destination_prefix: &str) {
    let mut entries: Vec<_> = fs::read_dir(source_dir)
        .unwrap_or_else(|error| panic!("read {}: {error}", source_dir.display()))
        .map(|entry| entry.expect("directory entry"))
        .collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let metadata = entry.metadata().expect("entry metadata");
        if !metadata.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == "skill-structure-pins.jsonl" {
            continue;
        }
        let contents = fs::read(entry.path()).expect("read seeded file");
        repository.write(&format!("{destination_prefix}/{name}"), &contents);
    }
}

fn run_git<const N: usize>(root: &Path, args: [&str; N]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .status()
        .expect("run git fixture command");
    assert!(status.success(), "git fixture command failed: {status}");
}
