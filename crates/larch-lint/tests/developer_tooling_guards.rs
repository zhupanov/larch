use crate::support;

use predicates::prelude::*;
use support::TempRepo;

fn write_rust_owned_registry(repository: &TempRepo, domain: &str, verb: &str) {
    repository.write(
        "crates/larch-lint/data/command-registry.toml",
        format!(
            r#"schema_version = 3

[[commands]]
domain = "fixture"
verb = "run"
machine_stdout = false
owner = "rust"
planning_issue = 7661
migration_issue = 7661

[[commands]]
domain = "{domain}"
verb = "{verb}"
machine_stdout = false
owner = "rust"
planning_issue = 8094
migration_issue = 8094
"#
        )
        .as_bytes(),
    );
}

#[test]
fn rust_owned_python_passes_without_python_callers() {
    let repository = TempRepo::new();
    write_rust_owned_registry(&repository, "plugin", "read-version");
    repository.write(
        "Makefile",
        b"lint:\n\tpython3 python/cli.py lint keyword-only\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-rust-owned-python"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());
}

#[test]
fn rust_owned_python_fails_on_makefile_caller() {
    let repository = TempRepo::new();
    write_rust_owned_registry(&repository, "plugin", "read-version");
    repository.write(
        "Makefile",
        b"version:\n\tpython3 python/cli.py plugin read-version\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-rust-owned-python"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "Makefile:2: developer tooling invokes python/cli.py plugin read-version; command registry marks it Rust-owned",
        ))
        .stderr(predicate::str::is_empty());
}

#[test]
fn rust_owned_python_rejects_retired_directories_and_references() {
    let repository = TempRepo::new();
    for path in [
        "python/larch/agents/README.md",
        "python/larch/core/external_defaults.json",
        "python/tests/bgjob/fixture.txt",
        "python/tests/state/fixture.json",
        "python/tests/test_conftest_session_isolation.txt",
    ] {
        repository.write(path, b"retired\n");
    }
    repository.write("python/README.md", b"History only.\n");
    repository.write(
        "Makefile",
        b"agents:\n\tpython3 python/cli.py agent check-reviewers\n\tpython3 python/cli.py slack issue-announce\n",
    );
    repository.write("agent-lint.toml", b"# python/tests/agents\n");
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-rust-owned-python"])
        .assert()
        .code(1)
        .stdout(
            "Makefile:2: developer tooling references a retired Python dispatcher, package, or test path\n\
             Makefile:3: developer tooling references a retired Python dispatcher, package, or test path\n\
             agent-lint.toml:1: developer tooling references a retired Python dispatcher, package, or test path\n\
             python/larch/agents/README.md:1: retired runtime or test path returned\n\
             python/larch/core/external_defaults.json:1: retired runtime or test path returned\n\
             python/tests/bgjob/fixture.txt:1: retired runtime or test path returned\n\
             python/tests/state/fixture.json:1: retired runtime or test path returned\n\
             python/tests/test_conftest_session_isolation.txt:1: retired runtime or test path returned\n",
        )
        .stderr(predicate::str::is_empty());
}

#[test]
fn rust_owned_python_reads_quoted_and_continued_retired_calls() {
    let repository = TempRepo::new();
    repository.write(
        ".claude/skills/release/SKILL.md",
        b"```bash\npython3 \"$root/python/cli.py\" agent check-reviewers\npython3 \\\n  \"$root/python/cli.py\" \\\n  external-defaults read\npython3 \"$root/python/cli.py\" lint keyword-only\n```\n",
    );
    repository.write(
        ".claude/skills/release/scripts/variable.sh",
        b"#!/usr/bin/env bash\nCLI=\"$root/python/cli.py\"\npython3 \"$CLI\" slack issue-announce\n",
    );
    repository.write(
        "Makefile",
        b"tests:\n\tls python/tests/state\n\tls python/tests/bgjob\n\t$(PYTHON) \"python/cli.py\" agent $(VERB)\n",
    );
    repository.commit_all();

    let expected: Vec<String> = [
        ".claude/skills/release/SKILL.md:2",
        ".claude/skills/release/SKILL.md:4",
        ".claude/skills/release/scripts/variable.sh:2",
        "Makefile:2",
        "Makefile:3",
        "Makefile:4",
    ]
    .iter()
    .map(|location| {
        format!("{location}: developer tooling references a retired Python dispatcher, package, or test path")
    })
    .collect();
    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-rust-owned-python"])
        .assert()
        .code(1)
        .stdout(expected.join("\n") + "\n")
        .stderr(predicate::str::is_empty());
}

#[test]
fn crate_process_passes_with_vendor_and_documented_exceptions() {
    let repository = TempRepo::new();
    repository.write(
        "scripts/residual-bash-paths.txt",
        b"scripts/larch.sh\nscripts/sessionstart-health.sh\n",
    );
    repository.write(
        "scripts/larch.sh",
        b"#!/usr/bin/env bash\ngh release verify v1\n",
    );
    repository.write(
        "scripts/sessionstart-health.sh",
        b"#!/usr/bin/env bash\ngit rev-parse HEAD\n",
    );
    repository.write(
        ".github/actions/github-auth-config/action.yaml",
        b"runs:\n  using: composite\n  steps:\n    - run: gh auth status --hostname github.com\n",
    );
    repository.write(
        "scripts/vendor.sh",
        b"#!/usr/bin/env bash\nclaude -p hello\ncodex exec\ncursor agent\n",
    );
    repository.write(
        ".github/workflows/rust-release-assets.yaml",
        b"jobs:\n  upload:\n    steps:\n      - run: gh release upload tag asset\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-crate-process"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());
}

#[test]
fn crate_process_does_not_treat_the_residual_manifest_as_a_blanket_waiver() {
    let repository = TempRepo::new();
    repository.write(
        "scripts/residual-bash-paths.txt",
        b"scripts/unreviewed-gh.sh\n",
    );
    repository.write(
        "scripts/unreviewed-gh.sh",
        b"#!/usr/bin/env bash\ngh api /user\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-crate-process"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "scripts/unreviewed-gh.sh:2: developer tooling spawns gh; a Rust crate already provides this capability",
        ))
        .stderr(predicate::str::is_empty());
}

#[test]
fn crate_process_rejects_manifest_named_skill_runtime_surface() {
    let repository = TempRepo::new();
    repository.write(
        "scripts/residual-bash-paths.txt",
        b"skills/design/scripts/runtime-helper.sh\n",
    );
    repository.write(
        "skills/design/scripts/runtime-helper.sh",
        b"#!/usr/bin/env bash\ngit status --short\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-crate-process"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "skills/design/scripts/runtime-helper.sh:2: developer tooling spawns git; a Rust crate already provides this capability",
        ))
        .stderr(predicate::str::is_empty());
}

#[test]
fn crate_process_fails_on_gcloud_in_makefile() {
    let repository = TempRepo::new();
    repository.write("Makefile", b"auth:\n\tgcloud auth print-access-token\n");
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-crate-process"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "Makefile:2: developer tooling spawns gcloud; a Rust crate already provides this capability",
        ))
        .stderr(predicate::str::is_empty());
}

#[test]
fn crate_process_rejects_retained_skill_prompt_and_workflow_git() {
    let repository = TempRepo::new();
    repository.write(
        ".claude/skills/rebalance-tests/SKILL.md",
        b"Run:\n\n```bash\ngit status --short\n```\n",
    );
    repository.write(
        ".github/workflows/ci.yaml",
        b"jobs:\n  check:\n    steps:\n      - run: git rev-parse HEAD\n      - run: |\n          gh api /user\n",
    );
    repository.write(
        ".github/actions/unreviewed/action.yaml",
        b"runs:\n  using: composite\n  steps:\n      - run: gcloud auth print-access-token\n",
    );
    repository.write(
        ".pre-commit-config.yaml",
        b"repos:\n  - entry: gcloud auth print-access-token\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-crate-process"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            ".claude/skills/rebalance-tests/SKILL.md:4: developer tooling spawns git; a Rust crate already provides this capability",
        ))
        .stdout(predicate::str::contains(
            ".github/workflows/ci.yaml:4: developer tooling spawns git; a Rust crate already provides this capability",
        ))
        .stdout(predicate::str::contains(
            ".github/workflows/ci.yaml:6: developer tooling spawns gh; a Rust crate already provides this capability",
        ))
        .stdout(predicate::str::contains(
            ".pre-commit-config.yaml:2: developer tooling spawns gcloud; a Rust crate already provides this capability",
        ))
        .stdout(predicate::str::contains(
            ".github/actions/unreviewed/action.yaml:4: developer tooling spawns gcloud; a Rust crate already provides this capability",
        ))
        .stderr(predicate::str::is_empty());
}

#[test]
fn rust_owned_python_rejects_retained_developer_prompt() {
    let repository = TempRepo::new();
    write_rust_owned_registry(&repository, "plugin", "read-version");
    repository.write(
        ".claude/skills/rebalance-tests/SKILL.md",
        b"Run `python3 python/cli.py plugin read-version`.\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-rust-owned-python"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            ".claude/skills/rebalance-tests/SKILL.md:1: developer tooling invokes python/cli.py plugin read-version; command registry marks it Rust-owned",
        ))
        .stderr(predicate::str::is_empty());
}

#[test]
fn audit_runs_skill_is_no_longer_exempt_from_developer_tooling_guards() {
    // Regression for the observed stale-command defect: the audit-runs skill
    // kept prescribing the retired `python/cli.py git check-main-sync` route
    // and a raw `gh issue list` fence while its prefix exemption hid both.
    let repository = TempRepo::new();
    write_rust_owned_registry(&repository, "git", "check-main-sync");
    repository.write(
        ".claude/skills/audit-runs/SKILL.md",
        b"Probe with `python3 \"$PWD/python/cli.py\" git check-main-sync`.\n\n```bash\ngh issue list --state all --repo o/r --search \"keywords\"\n```\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-rust-owned-python"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            ".claude/skills/audit-runs/SKILL.md:1: developer tooling invokes python/cli.py git check-main-sync; command registry marks it Rust-owned",
        ))
        .stderr(predicate::str::is_empty());

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-crate-process"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            ".claude/skills/audit-runs/SKILL.md:4: developer tooling spawns gh; a Rust crate already provides this capability",
        ))
        .stderr(predicate::str::is_empty());
}

#[test]
fn audit_runs_skill_passes_when_it_calls_only_the_rust_owners() {
    let repository = TempRepo::new();
    write_rust_owned_registry(&repository, "git", "check-main-sync");
    repository.write(
        ".claude/skills/audit-runs/SKILL.md",
        b"```bash\n\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" git check-main-sync\n\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" audit-runs issue-search --repo o/r --keywords \"words\"\n```\n",
    );
    repository.commit_all();

    for rule in [
        "developer-tooling-rust-owned-python",
        "developer-tooling-crate-process",
    ] {
        TempRepo::command_from(repository.path())
            .args(["rule", rule])
            .assert()
            .success()
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::is_empty());
    }
}
