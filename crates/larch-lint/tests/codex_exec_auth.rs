use crate::support;

use predicates::prelude::*;
use support::TempRepo;

#[test]
fn codex_exec_auth_covers_shell_markdown_and_rust_without_duplicate_shell_findings() {
    let repository = TempRepo::new();
    repository.write(
        "scripts/bad.sh",
        b"#!/usr/bin/env bash\nCODEX_HOME=/tmp/codex codex exec --full-auto\nA=1 B=codex exec --full-auto\necho \"$(codex exec --full-auto)\"\n",
    );
    repository.write(
        "skills/example/scripts/bad.sh",
        b"#!/usr/bin/env bash\ncodex exec --full-auto\n",
    );
    repository.write(
        "scripts/test-fixture.sh",
        b"#!/usr/bin/env bash\ncodex exec --full-auto\n",
    );
    repository.write(
        "skills/example/SKILL.md",
        b"```Bash\ncodex exec --full-auto\n```\n```python\ncodex exec --full-auto\n```\n````bash\n``` codex exec --full-auto\n````\n",
    );
    repository.write(
        ".claude/skills/example/SKILL.md",
        b"~~~sh\ncodex \\\n  exec --full-auto\n~~~\n",
    );
    repository.write(
        "crates/example/src/direct.rs",
        b"use std::process::Command;\nfn run() { Command::new(\"codex\").args([\"exec\", \"--full-auto\"]); }\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "codex-exec-auth"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "scripts/bad.sh:2: unwired Codex dispatch",
        ))
        .stdout(predicate::str::contains(
            "scripts/bad.sh:3: unwired Codex dispatch",
        ))
        .stdout(predicate::str::contains("scripts/bad.sh:4: unwired Codex dispatch").count(1))
        .stdout(predicate::str::contains(
            "skills/example/scripts/bad.sh:2: unwired Codex dispatch",
        ))
        .stdout(predicate::str::contains(
            "skills/example/SKILL.md:2: unwired Codex dispatch",
        ))
        .stdout(predicate::str::contains(
            "skills/example/SKILL.md:8: unwired Codex dispatch",
        ))
        .stdout(predicate::str::contains(
            ".claude/skills/example/SKILL.md:2: unwired Codex dispatch",
        ))
        .stdout(predicate::str::contains(
            "crates/example/src/direct.rs:2: unwired Codex dispatch",
        ))
        .stdout(predicate::str::contains("scripts/test-fixture.sh").not())
        .stdout(predicate::str::contains("SKILL.md:5:").not());
}

#[test]
fn codex_exec_auth_keeps_reasoned_suppressions_and_ignores_comments() {
    let repository = TempRepo::new();
    repository.write(
        "scripts/suppressed.sh",
        b"#!/usr/bin/env bash\ncodex exec --full-auto # lint-codex-exec-auth: ok fixture uses the documented escape hatch\n# codex exec --full-auto\n",
    );
    repository.write(
        "skills/example/SKILL.md",
        b"```shell\ncodex exec --full-auto # lint-codex-exec-auth: ok fixture documentation\n# codex exec --full-auto\n```\n",
    );
    repository.write(
        "crates/example/src/direct.rs",
        b"use std::process::Command;\nfn run() { Command::new(\"codex\").arg(\"exec\"); } // lint-codex-exec-auth: ok fixture exercises Rust suppression\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "codex-exec-auth"])
        .assert()
        .success()
        .stdout("")
        .stderr("");
}

/// Writes the product's own account registry into `repository`.
fn write_registry(repository: &TempRepo) {
    repository.write(
        "crates/larch-core/src/vendor/accounts/vendors.rs",
        include_bytes!("../../larch-core/src/vendor/accounts/vendors.rs"),
    );
}

#[test]
fn a_launch_or_a_credential_outside_the_account_decision_is_found() {
    let repository = TempRepo::new();
    let source = concat!(
        "use std::process::Command;\n",
        "const CLI: &str = \"/opt/bin/cursor-agent\";\n",
        "fn run() { Command::new(CLI).arg(\"-p\"); }\n",
        "fn key() { std::env::var(\"CODEX_API_KEY\"); }\n",
        "fn child() { give(ChildEnvironment::CursorApiKey); }\n",
        "fn token() { std::env::var(\"CODEX_ACCESS_TOKEN\"); }\n",
        "fn wrapper() { Command::new(\"cursor\"); }\n",
        "fn git(cursor_api_key: &str) { Command::new(\"git\").arg(cursor_api_key); }\n",
        "#[cfg(test)]\nmod tests { fn run() { Command::new(\"claude\"); } }\n",
    );
    repository.write("crates/example/src/bypass.rs", source.as_bytes());
    write_registry(&repository);
    repository.write("crates/example/tests/fixture.rs", source.as_bytes());
    repository.write(
        "crates/larch-core/src/vendor/auth.rs",
        b"fn child() { give(ChildEnvironment::CursorApiKey); }\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "codex-exec-auth"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "bypass.rs:3: vendor executable started",
        ))
        .stdout(predicate::str::contains("bypass.rs:4: vendor credential"))
        .stdout(predicate::str::contains("bypass.rs:5: vendor credential"))
        .stdout(predicate::str::contains("bypass.rs:6: vendor credential"))
        .stdout(predicate::str::contains(
            "bypass.rs:7: vendor executable started",
        ))
        .stdout(predicate::str::contains("bypass.rs:").count(5))
        .stdout(predicate::str::contains("fixture.rs").not())
        .stdout(predicate::str::contains("auth.rs").not());
}

#[test]
fn a_vendor_added_to_the_registry_joins_the_launch_inventory() {
    let repository = TempRepo::new();
    let bypass = concat!(
        "fn run() { std::process::Command::new(\"invented\"); }\n",
        "fn key() { std::env::var(\"INVENTED_KEY\"); }\n",
        "fn child() { give(ChildEnvironment::InventedKey); }\n",
    );
    write_registry(&repository);
    repository.write("crates/example/src/bypass.rs", bypass.as_bytes());
    repository.commit_all();
    TempRepo::command_from(repository.path())
        .args(["rule", "codex-exec-auth"])
        .assert()
        .success();

    repository.write(
        "crates/larch-core/src/vendor/accounts/invented.rs",
        include_bytes!("../../larch-test-support/src/accounts.rs"),
    );
    repository.commit_all();
    TempRepo::command_from(repository.path())
        .args(["rule", "codex-exec-auth"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "bypass.rs:1: vendor executable started",
        ))
        .stdout(predicate::str::contains("bypass.rs:2: vendor credential"))
        .stdout(predicate::str::contains("bypass.rs:3: vendor credential"));
}

#[test]
fn a_registry_that_names_no_vendor_is_an_error() {
    let repository = TempRepo::new();
    repository.write("crates/larch-core/Cargo.toml", b"[package]\n");
    repository.commit_all();
    TempRepo::command_from(repository.path())
        .args(["rule", "codex-exec-auth"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no AccountVendor"));
}
