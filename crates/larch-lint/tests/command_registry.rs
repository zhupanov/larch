use crate::support;

use std::fs;

use predicates::prelude::*;
use support::TempRepo;

fn command_row(owner: &str, clean_install_test: Option<&str>) -> String {
    let clean_install = clean_install_test.map_or_else(String::new, |fixture| {
        format!("clean_install_test = \"{fixture}\"\n")
    });
    format!(
        "schema_version = 3\n\n[[commands]]\ndomain = \"fixture\"\nverb = \"run\"\nmachine_stdout = false\nowner = \"{owner}\"\nplanning_issue = 7661\nmigration_issue = 7661\n{clean_install}"
    )
}

fn prepare(repository: &TempRepo, registry: &str) {
    repository.write(
        "crates/larch-lint/data/command-registry.toml",
        registry.as_bytes(),
    );
    repository.write("hooks/hooks.json", b"{\"hooks\": {}}\n");
    repository.write(
        "crates/larch-cli/tests/clean_install.rs",
        b"const CLEAN_INSTALL_CASES: &[CleanInstallCase] = &[CleanInstallCase::new(\"clean-install-fixture-run\", \"fixture\", \"run\")];\n",
    );
}

#[test]
fn live_fixture_registry_is_clean_and_reports_rust_ownership() {
    let repository = TempRepo::new();
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "command-registry"])
        .assert()
        .success()
        .stdout("")
        .stderr("");

    TempRepo::command_from(repository.path())
        .args(["command-registry", "report"])
        .assert()
        .success()
        .stdout(predicate::str::contains("## Rust command registry"))
        .stdout(predicate::str::contains("| Registered commands | 1 |"))
        .stdout(predicate::str::contains("| Rust-owned commands | 1 |"))
        .stdout(predicate::str::contains("| Retired commands | 0 |"))
        .stdout(predicate::str::contains("| #7661 | 1 | 1 | 0 |"))
        .stderr("");
}

#[test]
fn old_schema_and_python_fields_fail_closed() {
    let old_schema = TempRepo::new();
    prepare(
        &old_schema,
        "schema_version = 2\n\n[[commands]]\ndomain = \"fixture\"\nverb = \"run\"\nmachine_stdout = false\nowner = \"rust\"\nplanning_issue = 7661\nmigration_issue = 7661\n",
    );
    old_schema.commit_all();
    TempRepo::command_from(old_schema.path())
        .args(["rule", "command-registry"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains(
            "unsupported schema_version 2; expected 3",
        ));

    let python_field = TempRepo::new();
    let mut registry = command_row("rust", None);
    registry.push_str("python_module = \"fixture\"\n");
    prepare(&python_field, &registry);
    python_field.commit_all();
    TempRepo::command_from(python_field.path())
        .args(["rule", "command-registry"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("unknown field `python_module`"));
}

#[test]
fn duplicate_command_rows_fail_closed() {
    let repository = TempRepo::new();
    let mut registry = command_row("rust", None);
    let duplicate_row = command_row("rust", None);
    let (_, duplicate) = duplicate_row
        .split_once("[[commands]]")
        .expect("command marker");
    registry.push_str("\n[[commands]]");
    registry.push_str(duplicate);
    prepare(&repository, &registry);
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "command-registry"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains(
            "duplicate ownership row for fixture run",
        ));
}

#[test]
fn sync_refreshes_only_the_rust_caller_inventory() {
    let repository = TempRepo::new();
    prepare(
        &repository,
        &command_row("rust", Some("clean-install-fixture-run")),
    );
    repository.write(
        "scripts/runtime.sh",
        b"\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" fixture run\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["command-registry", "sync"])
        .assert()
        .success()
        .stdout(predicate::str::contains("COMMAND_REGISTRY_STATUS=synced"))
        .stdout(predicate::str::contains("CALLERS=1"))
        .stderr("");

    let registry = fs::read_to_string(
        repository
            .path()
            .join("crates/larch-lint/data/command-registry.toml"),
    )
    .expect("read synced registry");
    assert!(registry.contains("path = \"scripts/runtime.sh\""));
    assert!(registry.contains("rust = [\"fixture run\"]"));
    assert!(!registry.contains("python ="));
    assert!(!registry.contains("python_module"));

    repository.commit_all();
    TempRepo::command_from(repository.path())
        .args(["rule", "command-registry"])
        .assert()
        .success();
}

#[test]
fn caller_inventory_and_clean_install_coverage_are_enforced() {
    let repository = TempRepo::new();
    prepare(&repository, &command_row("rust", None));
    repository.write(
        "scripts/runtime.sh",
        b"\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" fixture run\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "command-registry"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "production caller scripts/runtime.sh is missing from the ledger",
        ))
        .stdout(predicate::str::contains(
            "clean-install-coverage-missing fixture run",
        ));
}

#[test]
fn live_caller_of_an_unregistered_command_is_rejected() {
    let source: &[u8] = b"`scripts/larch.sh` owns every call. `scripts/larch.sh fixture` runs it.\n\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" fixture run\n\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" fixture orphan \\\n  --flag\n\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" missing domain\n";
    for (path, kind) in [
        ("skills/example/SKILL.md", "skill"),
        (".claude/skills/example/SKILL.md", "skill"),
        (".github/actions/example/action.yaml", "ci"),
    ] {
        let repository = TempRepo::new();
        let command = command_row("rust", Some("clean-install-fixture-run"));
        let registry = format!(
            "{command}\n[[callers]]\npath = \"{path}\"\nkind = \"{kind}\"\nrust = [\"fixture run\"]\n"
        );
        prepare(&repository, &registry);
        repository.write(path, source);
        repository.commit_all();

        TempRepo::command_from(repository.path())
            .args(["rule", "command-registry"])
            .assert()
            .code(1)
            .stdout(predicate::str::contains(format!(
                "{path}:1: live command fixture orphan has no ownership row"
            )))
            .stdout(predicate::str::contains(
                "live command missing domain has no ownership row",
            ))
            .stdout(predicate::str::contains("fixture runs").not())
            .stdout(predicate::str::contains("owns every").not())
            .stdout(predicate::str::contains("clean-install-coverage-missing").not());
    }
}

#[test]
fn rows_without_an_exact_migration_leaf_fail_closed() {
    for leaf in ["0", "7685"] {
        let repository = TempRepo::new();
        let command = command_row("rust", None)
            .replace("migration_issue = 7661", &format!("migration_issue = {leaf}"));
        prepare(&repository, &command);
        repository.commit_all();

        TempRepo::command_from(repository.path())
            .args(["rule", "command-registry"])
            .assert()
            .code(2)
            .stderr(predicate::str::contains(
                "fixture run lacks an exact non-umbrella migration leaf",
            ));
    }
}

#[test]
fn calls_through_a_forwarding_function_are_live_callers() {
    let path = ".github/actions/example/action.yaml";
    let script = "  plugin_larch() {\n    LARCH_BINARY=\"$built\" \\\n      \"$GITHUB_WORKSPACE/scripts/larch.sh\" \"$@\"\n  }\n  # plugin_larch reads nothing here\n  echo plugin_larch reads nothing\n  true # plugin_larch reads nothing\n  echo \"; plugin_larch reads nothing\"\n  if plugin_larch --version \\\n    && plugin_larch fixture run --output out && time plugin_larch fixture orphan --root \"$(pwd)\"; then\n    other_larch fixture ignored\n  fi\n";
    let source = format!("run: |\n{script}");
    let commented = format!("run: | # plugin validation\n{script}");
    for (source, callers, finding) in [
        (
            &source,
            format!("[[callers]]\npath = \"{path}\"\nkind = \"ci\"\nrust = [\"fixture run\"]\n"),
            "live command fixture orphan has no ownership row",
        ),
        (
            &source,
            String::new(),
            "production caller .github/actions/example/action.yaml is missing from the ledger",
        ),
        (
            &commented,
            String::new(),
            "production caller .github/actions/example/action.yaml is missing from the ledger",
        ),
    ] {
        let repository = TempRepo::new();
        let command = command_row("rust", Some("clean-install-fixture-run"));
        prepare(&repository, &format!("{command}\n{callers}"));
        repository.write(path, source.as_bytes());
        repository.commit_all();

        TempRepo::command_from(repository.path())
            .args(["rule", "command-registry"])
            .assert()
            .code(1)
            .stdout(predicate::str::contains(finding))
            .stdout(predicate::str::contains("reads nothing").not())
            .stdout(predicate::str::contains("fixture ignored").not())
            .stdout(predicate::str::contains("stale kind or command selectors").not());
    }
}

#[test]
fn retired_commands_reject_live_callers() {
    let repository = TempRepo::new();
    let mut registry = command_row("retired", None);
    registry.push_str(
        "\n[[callers]]\npath = \"scripts/runtime.sh\"\nkind = \"script\"\nrust = [\"fixture run\"]\n",
    );
    prepare(&repository, &registry);
    repository.write(
        "scripts/runtime.sh",
        b"\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" fixture run\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "command-registry"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "retired command fixture run has live callers: scripts/runtime.sh",
        ));
}

#[test]
fn migration_issue_audit_checks_registry_and_plan_evidence() {
    let repository = TempRepo::new();
    prepare(&repository, &command_row("rust", None));
    let audit_path = repository.path().join("audit.json");
    repository.write(
        "audit.json",
        br#"{"schema_version":1,"rollout_enabled":true,"issues":[{"number":7661,"state":"open","executable_leaf":true,"command":{"domain":"fixture","verb":"run"},"plan_commands":[]}]}"#,
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args([
            "command-registry",
            "audit",
            "--input",
            audit_path.to_str().expect("UTF-8 fixture path"),
        ])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "migration-issue-command-drift issue=#7661 command=fixture run",
        ));
}

#[test]
fn every_implement_epic_clap_verb_needs_a_registry_row() {
    let row = |verb: &str| {
        format!(
            "\n[[commands]]\ndomain = \"implement-epic\"\nverb = \"{verb}\"\nmachine_stdout = false\nowner = \"rust\"\nplanning_issue = 9152\nmigration_issue = 9152\n"
        )
    };
    let source = b"pub enum ImplementEpicCommand {\n    /// Default kebab-case name.\n    StartRun(StartRunArgs),\n    #[command(name = \"record-session\")]\n    RecordSession(RecordSessionArgs),\n}\n";

    let missing = TempRepo::new();
    let mut registry = command_row("rust", None);
    registry.push_str(&row("start-run"));
    prepare(&missing, &registry);
    missing.write("crates/larch-cli/src/implement_epic_commands.rs", source);
    missing.commit_all();
    TempRepo::command_from(missing.path())
        .args(["rule", "command-registry"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "command-registry-row-missing implement-epic record-session",
        ))
        .stdout(predicate::str::contains("implement-epic start-run").not());

    let complete = TempRepo::new();
    registry.push_str(&row("record-session"));
    prepare(&complete, &registry);
    complete.write("crates/larch-cli/src/implement_epic_commands.rs", source);
    complete.commit_all();
    TempRepo::command_from(complete.path())
        .args(["rule", "command-registry"])
        .assert()
        .success()
        .stdout("")
        .stderr("");
}

#[test]
fn installed_domains_need_a_case_without_a_discovered_caller() {
    let selectors = [
        ("agent", "classify-diff"),
        ("analyze-issues", "render-chart"),
        ("bgjob", "reap"),
        ("bootstrap", "parse-routing"),
        ("issue", "context"),
        ("plugin", "read-version"),
        ("release", "package-asset"),
        ("run-log", "manifest"),
        ("session", "entry-gate"),
        ("tracking", "post-issue"),
        ("upgrade-larch", "sparse-dirs"),
        ("voting", "ballot-parse"),
    ];
    let row = |domain: &str, verb: &str, case: Option<&str>| {
        command_row("rust", case)
            .replace("schema_version = 3\n\n", "")
            .replace("\"fixture\"", &format!("\"{domain}\""))
            .replace("\"run\"", &format!("\"{verb}\""))
    };
    let fixture = |with_cases: bool| {
        let mut registry = command_row("rust", None);
        // The launcher runs this one before every case, so it needs none.
        registry.push('\n');
        registry.push_str(&row("bootstrap", "self-check", None));
        let mut cases = String::from("const CLEAN_INSTALL_CASES: &[CleanInstallCase] = &[\n");
        for (domain, verb) in selectors {
            let id = format!("clean-install-{domain}-{verb}");
            registry.push('\n');
            registry.push_str(&row(domain, verb, with_cases.then_some(id.as_str())));
            cases.push_str(&["CleanInstallCase::new(\"", &id, "\", \"", domain, "\", \"", verb, "\"),\n"].concat());
        }
        cases.push_str("];\n");
        let repository = TempRepo::new();
        prepare(&repository, &registry);
        repository.write("crates/larch-cli/tests/clean_install.rs", cases.as_bytes());
        repository.commit_all();
        repository
    };

    TempRepo::command_from(fixture(true).path())
        .args(["rule", "command-registry"])
        .assert()
        .success()
        .stdout("");

    let mut assertion = TempRepo::command_from(fixture(false).path())
        .args(["rule", "command-registry"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains("fixture run").not())
        .stdout(predicate::str::contains("bootstrap self-check").not());
    for (domain, verb) in selectors {
        assertion = assertion.stdout(predicate::str::contains(format!(
            "clean-install-coverage-missing {domain} {verb}"
        )));
    }
}

#[test]
fn an_installed_case_needs_a_current_owner() {
    let fixture = |owner: &str, cases: &str| {
        let repository = TempRepo::new();
        let live = command_row("rust", Some("clean-install-fixture-walk"))
            .replace("schema_version = 3\n\n", "")
            .replace("\"run\"", "\"walk\"");
        prepare(&repository, &(command_row(owner, None) + "\n" + &live));
        repository.write(
            "crates/larch-cli/tests/clean_install.rs",
            format!(
                "const CLEAN_INSTALL_CASES: &[CleanInstallCase] = &[CleanInstallCase::new(\"clean-install-fixture-walk\", \"fixture\", \"walk\"), {cases}];\n"
            )
            .as_bytes(),
        );
        repository.commit_all();
        repository
    };
    let case = r#"CleanInstallCase::new("clean-install-fixture-run", "fixture", "run")"#;
    let unowned = r#"CleanInstallCase::new("clean-install-issue-info", "issue", "info")"#;

    // Retiring a command with its case needs no list of former commands.
    TempRepo::command_from(fixture("retired", "").path())
        .args(["rule", "command-registry"])
        .assert()
        .success()
        .stdout("");
    for (owner, cases, message) in [
        (
            "retired",
            case,
            "retired command fixture run still has installed case clean-install-fixture-run",
        ),
        (
            "rust",
            unowned,
            "installed case clean-install-issue-info runs issue info, which has no registry row",
        ),
    ] {
        TempRepo::command_from(fixture(owner, cases).path())
            .args(["rule", "command-registry"])
            .assert()
            .code(1)
            .stdout(predicate::str::contains(message));
    }
}

#[test]
fn a_row_cannot_hand_its_command_to_another_commands_case() {
    let repository = TempRepo::new();
    let other = command_row("rust", Some("clean-install-fixture-run"))
        .replace("schema_version = 3\n\n", "")
        .replace("\"run\"", "\"walk\"");
    prepare(&repository, &(command_row("rust", None) + "\n" + &other));
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "command-registry"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "conflicting handoff: fixture walk names installed case clean-install-fixture-run, which runs fixture run",
        ));
}

#[test]
fn only_compiled_installed_cases_count_as_coverage() {
    let walk = r#"CleanInstallCase::new("clean-install-fixture-walk", "fixture", "walk")"#;
    let run = r#"CleanInstallCase::new("clean-install-fixture-run", "fixture", "run")"#;
    let unknown = "references unknown clean_install_test \"clean-install-fixture-run\"";
    let refused = "clean-install fixture row 2 is not a plain CleanInstallCase::new(id, domain, verb)";
    for (second, expected) in [
        (format!("{run},"), None),
        (format!("// {run},"), Some(unknown)),
        (format!("/* {run}, */"), Some(unknown)),
        (format!("#[cfg(any())] {run},"), Some(refused)),
    ] {
        let repository = TempRepo::new();
        let other = command_row("rust", Some("clean-install-fixture-walk"))
            .replace("schema_version = 3\n\n", "")
            .replace("\"run\"", "\"walk\"");
        prepare(
            &repository,
            &(command_row("rust", Some("clean-install-fixture-run")) + "\n" + &other),
        );
        repository.write(
            "crates/larch-cli/tests/clean_install.rs",
            format!(
                "const CLEAN_INSTALL_CASES: &[CleanInstallCase] = &[\n    {walk},\n    {second}\n];\n"
            )
            .as_bytes(),
        );
        repository.commit_all();
        let assertion = TempRepo::command_from(repository.path())
            .args(["rule", "command-registry"])
            .assert();
        match expected {
            None => assertion.success().stdout(""),
            Some(message) => assertion.code(2).stderr(predicate::str::contains(message)),
        };
    }
}
