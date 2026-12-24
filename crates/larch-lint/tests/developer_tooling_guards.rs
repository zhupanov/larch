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
        ".claude/skills/larch-size/SKILL.md",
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
            ".claude/skills/larch-size/SKILL.md:4: developer tooling spawns git; a Rust crate already provides this capability",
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
        ".claude/skills/larch-size/SKILL.md",
        b"Run `python3 python/cli.py plugin read-version`.\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-rust-owned-python"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            ".claude/skills/larch-size/SKILL.md:1: developer tooling invokes python/cli.py plugin read-version; command registry marks it Rust-owned",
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

fn inventory(extra: &str) -> String {
    format!(
        "# Git operation inventory\n\n<!-- git-ownership-matrix:start -->\n```text\nsurface\towner\tissue\toperations\n{extra}```\n<!-- git-ownership-matrix:end -->\n"
    )
}

fn service_inventory(rows: &str) -> String {
    format!(
        "<!-- github-service-ownership:start -->\n```text\noperation\tadapter_owner\tcurrent_owner\tplanning_issues\timplementation_parity\tconsumer_cutover\tpython_removal\tcommands\n{rows}```\n<!-- github-service-ownership:end -->\n"
    )
}

fn closure_registry(rows: &str) -> String {
    format!(
        "schema_version = 3\n\n[[commands]]\ndomain = \"fixture\"\nverb = \"run\"\nmachine_stdout = false\nowner = \"rust\"\nplanning_issue = 7681\nmigration_issue = 7681\n\n{rows}"
    )
}

fn closure_command(
    owner: &str,
    _parity: &str,
    _cutover: &str,
    _removal: &str,
    migration_issue: Option<u64>,
) -> String {
    let migration_issue = migration_issue.map_or_else(
        || "migration_issue = 7685\n".to_owned(),
        |issue| format!("migration_issue = {issue}\n"),
    );
    format!(
        "[[commands]]\ndomain = \"issue\"\nverb = \"migration-audit\"\nmachine_stdout = true\nowner = \"{owner}\"\nplanning_issue = 7685\n{migration_issue}\n"
    )
}

fn write_closure_baseline(repository: &TempRepo, registry_rows: &str) {
    repository.write(
        "crates/larch-lint/data/command-registry.toml",
        closure_registry(registry_rows).as_bytes(),
    );
    repository.write("hooks/hooks.json", b"{}\n");
    repository.write(
        "docs/github-service-inventory.md",
        service_inventory(
            "issues\tcrates/larch-adapters/src/github_rest.rs\trust\t#7682\tcomplete\tcomplete\tcomplete\tfixture run\n",
        )
        .as_bytes(),
    );
}

#[test]
fn developer_tooling_closure_rejects_unresolved_7685_inventory_row() {
    let repository = TempRepo::new();
    write_closure_baseline(&repository, "");
    repository.write(
        "docs/git-operation-inventory.md",
        inventory("scripts/developer.sh\tlater-domain\t#7685\tstatus\n").as_bytes(),
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-7685-closure"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "docs/git-operation-inventory.md:1: Git-operation inventory still has unresolved later-domain #7685 row: scripts/developer.sh",
        ))
        .stderr(predicate::str::is_empty());
}

#[test]
fn developer_tooling_closure_allows_other_later_domain_rows() {
    let repository = TempRepo::new();
    write_closure_baseline(&repository, "");
    repository.write(
        "docs/git-operation-inventory.md",
        inventory("python/larch/issue/tool.py\tlater-domain\t#7682\tls-tree\n").as_bytes(),
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-7685-closure"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());
}

#[test]
fn developer_tooling_closure_rejects_non_rust_7685_command() {
    let repository = TempRepo::new();
    write_closure_baseline(
        &repository,
        &closure_command("retired", "pending", "pending", "pending", None),
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-7685-closure"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "planning issue #7685 command issue migration-audit is not Rust-owned",
        ))
        .stderr(predicate::str::is_empty());
}

#[test]
fn developer_tooling_closure_rejects_missing_and_umbrella_migration_leaves() {
    let repository = TempRepo::new();
    let missing = closure_command("rust", "complete", "complete", "complete", None);
    let umbrella = closure_command("rust", "complete", "complete", "complete", Some(7685))
        .replace("verb = \"migration-audit\"", "verb = \"migration-report\"");
    write_closure_baseline(&repository, &(missing + &umbrella));
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-7685-closure"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "planning issue #7685 command issue migration-audit lacks an exact non-umbrella migration leaf",
        ))
        .stdout(predicate::str::contains(
            "planning issue #7685 command issue migration-report lacks an exact non-umbrella migration leaf",
        ))
        .stderr(predicate::str::is_empty());
}

#[test]
fn developer_tooling_closure_rejects_pending_7685_service_inventory_row() {
    let repository = TempRepo::new();
    write_closure_baseline(&repository, "");
    repository.write(
        "docs/github-service-inventory.md",
        service_inventory(
            "issues\tcrates/larch-adapters/src/github_rest.rs\tpython\t#7685\tpending\tpending\tpending\tfixture run\n",
        )
        .as_bytes(),
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-7685-closure"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "GitHub service inventory still has incomplete #7685 ownership for operation: issues",
        ))
        .stderr(predicate::str::is_empty());
}

#[test]
fn developer_tooling_closure_allows_a_completed_retired_7685_service_row() {
    let repository = TempRepo::new();
    write_closure_baseline(&repository, "");
    repository.write(
        "docs/github-service-inventory.md",
        service_inventory(
            "legacy-issues\tcrates/larch-adapters/src/github_rest.rs\tretired\t#7685\tnot-applicable\tcomplete\tcomplete\tfixture run\n",
        )
        .as_bytes(),
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "developer-tooling-7685-closure"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());
}

#[test]
fn developer_tooling_closure_fails_closed_on_malformed_service_matrix_evidence() {
    for (contents, message) in [
        (
            "<!-- github-service-ownership:start -->\noperation\tadapter_owner\tcurrent_owner\tplanning_issues\timplementation_parity\tconsumer_cutover\tpython_removal\tcommands\nissues\n<!-- github-service-ownership:end -->\n",
            "GitHub service ownership row must contain exactly eight tab-separated fields",
        ),
        (
            "<!-- github-service-ownership:start -->\n<!-- github-service-ownership:end -->\n",
            "GitHub service ownership matrix is empty",
        ),
    ] {
        let repository = TempRepo::new();
        write_closure_baseline(&repository, "");
        repository.write("docs/github-service-inventory.md", contents.as_bytes());
        repository.commit_all();

        TempRepo::command_from(repository.path())
            .args(["rule", "developer-tooling-7685-closure"])
            .assert()
            .code(2)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains(message));
    }
}
