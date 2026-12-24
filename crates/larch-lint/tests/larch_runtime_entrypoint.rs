use crate::support;

use std::fmt::Write as _;

use predicates::prelude::*;
use support::TempRepo;

#[test]
fn larch_runtime_entrypoint_rejects_direct_binary_callers() {
    let repository = TempRepo::new();
    repository.write(
        "agents/direct.md",
        b"Run `\"$CLAUDE_PLUGIN_ROOT/bin/larch\" git clean-tree`.\n",
    );
    repository.write(
        "skills/example/SKILL.md",
        b"```bash\n${CLAUDE_PLUGIN_ROOT}/bin/larch git clean-tree\n```\n",
    );
    repository.write(
        "scripts/direct.sh",
        b"#!/usr/bin/env bash\nexec \"$CLAUDE_PLUGIN_ROOT/bin/larch\" \"$@\"\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "larch-runtime-entrypoint"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "agents/direct.md:1: direct bin/larch production entrypoint",
        ))
        .stdout(predicate::str::contains(
            "skills/example/SKILL.md:2: direct bin/larch production entrypoint",
        ))
        .stdout(predicate::str::contains(
            "scripts/direct.sh:2: direct bin/larch production entrypoint",
        ));
}

#[test]
fn larch_runtime_entrypoint_allows_bootstrap_and_nonproduction_surfaces() {
    let repository = TempRepo::new();
    repository.write(
        "scripts/larch.sh",
        b"#!/usr/bin/env bash\nexec \"$plugin_root/bin/larch\" \"$@\"\n",
    );
    repository.write(
        "scripts/test-entrypoint.sh",
        b"#!/usr/bin/env bash\n\"$CLAUDE_PLUGIN_ROOT/bin/larch\" example echo fixture\n",
    );
    repository.write("docs/example.md", b"`bin/larch` is installed output.\n");
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "larch-runtime-entrypoint"])
        .assert()
        .success()
        .stdout("")
        .stderr("");
}

#[test]
fn larch_runtime_entrypoint_rejects_retired_python_bridge_in_rust() {
    let repository = TempRepo::new();
    repository.write(
        "crates/example/src/bridge.rs",
        b"fn bridge() { let program = PythonVerbProgram::new(root)?;\nlet child = ExternalProgram::PythonVerb(program);\nrun_python_verb(args)?;\nlet dispatcher = root.join(\"python/cli.py\");\nlet alternate = root.join(\"python\").join(\"cli.py\"); }\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "larch-runtime-entrypoint"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "crates/example/src/bridge.rs:1: retired Python runtime bridge",
        ))
        .stdout(predicate::str::contains(
            "crates/example/src/bridge.rs:2: retired Python runtime bridge",
        ))
        .stdout(predicate::str::contains(
            "crates/example/src/bridge.rs:3: retired Python runtime bridge",
        ))
        .stdout(predicate::str::contains(
            "crates/example/src/bridge.rs:4: retired Python runtime bridge",
        ))
        .stdout(predicate::str::contains(
            "crates/example/src/bridge.rs:5: retired Python runtime bridge",
        ));
}

fn write_release_registry(repository: &TempRepo) {
    let mut registry = String::from("schema_version = 3\n");
    for (domain, verb) in [
        ("plugin", "read-version"),
        ("release", "finish"),
        ("upgrade-larch", "run"),
    ] {
        write!(
            registry,
            "\n[[commands]]\ndomain = \"{domain}\"\nverb = \"{verb}\"\nmachine_stdout = false\nowner = \"rust\"\nplanning_issue = 7674\nmigration_issue = 7749\n"
        )
        .expect("write registry row");
    }
    repository.write(
        "crates/larch-lint/data/command-registry.toml",
        registry.as_bytes(),
    );
}

fn entrypoint_findings(repository: &TempRepo) -> String {
    repository.commit_all();
    let output = TempRepo::command_from(repository.path())
        .args(["rule", "larch-runtime-entrypoint"])
        .assert()
        .code(1)
        .stderr("")
        .get_output()
        .stdout
        .clone();
    String::from_utf8(output).expect("UTF-8 findings")
}

#[test]
fn larch_runtime_entrypoint_requires_the_launcher_for_release_commands() {
    let repository = TempRepo::new();
    write_release_registry(&repository);
    repository.write(
        ".claude/skills/release/SKILL.md",
        b"```bash\n\"$PWD/scripts/larch.sh\" release finish --repo o/r\nlarch \\\n  release finish\n```\n",
    );
    repository.write(
        "scripts/version.sh",
        b"#!/usr/bin/env bash\n\"$root/scripts/larch.sh\" plugin read-version\n\"$driver\" plugin read-version\n",
    );
    repository.write(
        "skills/upgrade-larch/SKILL.md",
        b"```bash\n\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" upgrade-larch run\n\"$driver\" upgrade-larch run\ngh release view v1\n```\n",
    );

    assert_eq!(
        entrypoint_findings(&repository),
        ".claude/skills/release/SKILL.md:3: command caller bypasses scripts/larch.sh: release finish\n\
         scripts/version.sh:3: command caller bypasses scripts/larch.sh: plugin read-version\n\
         skills/upgrade-larch/SKILL.md:3: command caller bypasses scripts/larch.sh: upgrade-larch run\n"
    );
}

#[test]
fn larch_runtime_entrypoint_rejects_python_fallbacks_and_segmented_binaries() {
    let repository = TempRepo::new();
    repository.write(
        "scripts/larch.sh",
        b"#!/usr/bin/env bash\n# No python fallback.\nexec \"$plugin_root/bin/larch\" \"$@\" || python3 fallback\n",
    );
    repository.write(
        ".github/workflows/rust-release-assets.yaml",
        b"jobs:\n  build:\n    steps:\n      # python is gone\n      - run: |\n          scripts/larch.sh release finish || \\\n            python3 \\\n            -m retired release finish\n      - run: ./bin/larch release finish\n",
    );
    repository.write(
        "skills/example/SKILL.md",
        b"Join `\"bin\" / \"larch\"` to the root.\n",
    );

    assert_eq!(
        entrypoint_findings(&repository),
        ".github/workflows/rust-release-assets.yaml:7: .github/workflows/rust-release-assets.yaml contains a Python selector or fallback\n\
         .github/workflows/rust-release-assets.yaml:9: direct bin/larch production entrypoint; invoke ${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\n\
         scripts/larch.sh:3: scripts/larch.sh contains a Python selector or fallback\n\
         skills/example/SKILL.md:1: direct bin/larch production entrypoint; invoke ${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\n"
    );
}

#[test]
fn larch_runtime_entrypoint_rejects_the_retired_dispatcher_and_packages() {
    let repository = TempRepo::new();
    repository.write(
        "scripts/legacy.sh",
        b"#!/usr/bin/env bash\npython3 python/cli.py agent check-reviewers\n",
    );
    repository.write("hooks/notes.txt", b"larch.core.external_defaults\n");
    repository.write("docs/history.md", b"`python/cli.py` was the dispatcher.\n");

    assert_eq!(
        entrypoint_findings(&repository),
        "hooks/notes.txt:1: packaged source references a retired Python dispatcher, package, or test path\n\
         scripts/legacy.sh:2: packaged source references a retired Python dispatcher, package, or test path\n"
    );
}

#[test]
fn larch_runtime_entrypoint_requires_the_launcher_in_the_release_workflow() {
    let repository = TempRepo::new();
    write_release_registry(&repository);
    repository.write(
        ".github/workflows/rust-release-assets.yaml",
        b"jobs:\n  build:\n    steps:\n      - run: |\n          LARCH_BINARY=\"$GITHUB_WORKSPACE/target/release/larch\" \\\n            \"$GITHUB_WORKSPACE/scripts/larch.sh\" release finish\n      - run: ./target/release/larch release finish\n      - run: |\n          set -euo pipefail\n          \"$release_larch\" release finish --notes \"$(cat notes.md)\"\n",
    );

    assert_eq!(
        entrypoint_findings(&repository),
        ".github/workflows/rust-release-assets.yaml:7: command caller bypasses scripts/larch.sh: release finish\n\
         .github/workflows/rust-release-assets.yaml:10: command caller bypasses scripts/larch.sh: release finish\n"
    );
}

#[test]
fn larch_runtime_entrypoint_rejects_a_lookalike_launcher() {
    let repository = TempRepo::new();
    write_release_registry(&repository);
    repository.write(
        "scripts/finish.sh",
        b"#!/usr/bin/env bash\nscripts/larch.sh release finish\n./scripts/larch.sh release finish\n./other-scripts/larch.sh release finish\n",
    );

    assert_eq!(
        entrypoint_findings(&repository),
        "scripts/finish.sh:4: command caller bypasses scripts/larch.sh: release finish\n"
    );
}

#[test]
fn larch_runtime_entrypoint_rejects_a_binary_path_quoted_in_parts() {
    let repository = TempRepo::new();
    repository.write(
        "scripts/parts.sh",
        b"#!/usr/bin/env bash\n\"${CLAUDE_PLUGIN_ROOT}/bin\"/\"larch\" agent check-reviewers\nexec \"$root\"/bin/'larch' agent run --out \"$(mktemp)\"\n\"$root/sbin\"/\"larch\" agent run\n",
    );
    repository.write(
        "skills/example/SKILL.md",
        b"```bash\n\"${CLAUDE_PLUGIN_ROOT}/bin\"/\"larch\" agent check-reviewers\n```\nRun `\"$root/bin\"/\"larch\" agent run --out \"$(mktemp)\"`.\n",
    );
    repository.write(
        "hooks/hooks.json",
        br#"{"command": "\"${CLAUDE_PLUGIN_ROOT}/bin\"/\"larch\" hook run"}
{"command": "\"$root/bin\"/\"larch\" agent check-reviewers --out \"$(mktemp)\""}
"#,
    );

    let expected: Vec<String> = [
        "hooks/hooks.json:1",
        "hooks/hooks.json:2",
        "scripts/parts.sh:2",
        "scripts/parts.sh:3",
        "skills/example/SKILL.md:2",
        "skills/example/SKILL.md:4",
    ]
    .iter()
    .map(|location| {
        format!("{location}: direct bin/larch production entrypoint; invoke ${{CLAUDE_PLUGIN_ROOT}}/scripts/larch.sh")
    })
    .collect();
    assert_eq!(
        entrypoint_findings(&repository),
        expected.join("\n") + "\n"
    );
}

#[test]
fn larch_runtime_entrypoint_rejects_retired_python_names_in_production_rust() {
    let repository = TempRepo::new();
    let source: &[u8] = b"/// Replaces `python/cli.py`.\nconst MODULE: &str = \"larch.agents\";\nfn run() {\n    let _ = shell(\"python/cli.py agent check-reviewers\");\n    let _ = format!(\"{root}/python/tests/state\");\n}\n#[cfg(test)]\nmod tests {\n    const HISTORY: &str = \"python/cli.py plan-review run\";\n}\n";
    repository.write("crates/example/src/lib.rs", source);
    repository.write("crates/larch-lint/src/lib.rs", source);
    repository.write("crates/example/tests/history.rs", source);

    let expected: Vec<String> = [2, 4, 5]
        .iter()
        .map(|line| {
            format!("crates/example/src/lib.rs:{line}: production Rust references a retired Python dispatcher, package, or test path")
        })
        .collect();
    assert_eq!(
        entrypoint_findings(&repository),
        expected.join("\n") + "\n"
    );
}

#[test]
fn larch_runtime_entrypoint_skips_only_rust_that_requires_test_mode() {
    let repository = TempRepo::new();
    repository.write(
        "crates/example/src/lib.rs",
        br#"#[cfg(not(test))]
fn run() { shell("python/cli.py agent check-reviewers"); }
#[cfg(any(test, feature = "test-support"))]
fn shared() { shell("python/cli.py agent run"); }
#[cfg(test)]
fn history() { shell("python/cli.py agent run"); }
#[cfg(all(test, unix))]
fn unix_history() { shell("python/cli.py agent run"); }
#[cfg(any(test, all(test, unix)))]
fn any_history() { shell("python/cli.py agent run"); }
"#,
    );

    let expected: Vec<String> = [2, 4]
        .iter()
        .map(|line| {
            format!("crates/example/src/lib.rs:{line}: production Rust references a retired Python dispatcher, package, or test path")
        })
        .collect();
    assert_eq!(
        entrypoint_findings(&repository),
        expected.join("\n") + "\n"
    );
}

#[test]
fn larch_runtime_entrypoint_rejects_retired_issue_and_review_references() {
    let repository = TempRepo::new();
    repository.write(
        "skills/example/SKILL.md",
        b"Use larch.review.voting.\nSee python/larch/issue/triage.\nUse the review skill.\n",
    );
    repository.write(
        "hooks/hooks.json",
        b"{\"note\": \"python/larch/review\"}\n",
    );
    repository.write(
        "crates/example/src/lib.rs",
        b"fn run() { shell(\"larch.issue.tracking_issue\"); }\n",
    );

    let packaged = "packaged source references a retired Python dispatcher, package, or test path";
    assert_eq!(
        entrypoint_findings(&repository),
        format!(
            "crates/example/src/lib.rs:1: production Rust references a retired Python dispatcher, package, or test path\nhooks/hooks.json:1: {packaged}\nskills/example/SKILL.md:1: {packaged}\nskills/example/SKILL.md:2: {packaged}\n"
        )
    );
}
