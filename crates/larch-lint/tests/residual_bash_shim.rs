use crate::support;

use predicates::prelude::*;
use support::TempRepo;

const MESSAGE: &str = "production shell script must be listed in scripts/residual-bash-paths.txt or be an at-most-25-line exec-only scripts/larch.sh shim";

#[test]
fn residual_bash_shim_allows_inventory_shims_fixtures_and_harnesses() {
    let repository = TempRepo::new();
    repository.write(
        "scripts/residual-bash-paths.txt",
        b"# approved residual\nscripts/retained.sh\nscripts/helpers.inc.bash\n",
    );
    repository.write(
        "scripts/retained.sh",
        b"#!/usr/bin/env bash\nprintf 'residual\\n'\n",
    );
    repository.write("scripts/helpers.inc.bash", b"fixture_helper() { :; }\n");
    repository.write(
        "skills/example/scripts/delegate.sh",
        b"#!/usr/bin/env bash\nset -euo pipefail\nSCRIPT_DIR=\"$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" && pwd -P)\"\nPLUGIN_ROOT=\"${CLAUDE_PLUGIN_ROOT:-$(cd \"$SCRIPT_DIR/../../..\" && pwd -P)}\"\nexport CLAUDE_PLUGIN_ROOT=\"$PLUGIN_ROOT\"\nexec env LARCH_MODE=fixture \"$PLUGIN_ROOT/scripts/larch.sh\" example echo \"$@\"\n",
    );
    let mut maximum = String::from("#!/usr/bin/env bash\nset -euo pipefail\n");
    for _ in 0..22 {
        maximum.push_str("# padding\n");
    }
    maximum.push_str("exec \"$CLAUDE_PLUGIN_ROOT/scripts/larch.sh\" example echo \"$@\"\n");
    repository.write("scripts/maximum-shim.sh", maximum.as_bytes());
    repository.write("scripts/test-harness.sh", b"#!/usr/bin/env bash\nprintf 'test\\n'\n");
    repository.write("fixtures/example/body.sh", b"#!/usr/bin/env bash\nprintf 'fixture\\n'\n");
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "residual-bash-shim"])
        .assert()
        .success()
        .stdout("")
        .stderr("");
}

#[test]
fn residual_bash_shim_rejects_unlisted_business_logic_and_non_larch_exec() {
    let repository = TempRepo::new();
    repository.write(
        "scripts/business.sh",
        b"#!/usr/bin/env bash\nset -euo pipefail\nprintf 'business logic\\n'\n",
    );
    repository.write(
        "scripts/wrong-exec.sh",
        b"#!/usr/bin/env bash\nset -euo pipefail\nexec /usr/bin/true\n",
    );
    repository.write(
        "scripts/sudo-exec.sh",
        b"#!/usr/bin/env bash\nset -euo pipefail\nexec sudo \"$CLAUDE_PLUGIN_ROOT/scripts/larch.sh\" example echo\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "residual-bash-shim"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(format!(
            "scripts/business.sh:1: {MESSAGE}\n"
        )))
        .stdout(predicate::str::contains(format!(
            "scripts/wrong-exec.sh:1: {MESSAGE}\n"
        )))
        .stdout(predicate::str::contains(format!(
            "scripts/sudo-exec.sh:1: {MESSAGE}\n"
        )))
        .stderr("");
}

#[test]
fn residual_bash_shim_rejects_overlong_and_multi_command_delegates() {
    let repository = TempRepo::new();
    let mut overlong = String::from("#!/usr/bin/env bash\nset -euo pipefail\n");
    for _ in 0..23 {
        overlong.push_str("# padding\n");
    }
    overlong.push_str("exec \"$CLAUDE_PLUGIN_ROOT/scripts/larch.sh\" example echo \"$@\"\n");
    repository.write("scripts/overlong.sh", overlong.as_bytes());
    repository.write(
        "scripts/multiple.sh",
        b"#!/usr/bin/env bash\nset -euo pipefail\n\"$CLAUDE_PLUGIN_ROOT/scripts/larch.sh\" example first\nexec \"$CLAUDE_PLUGIN_ROOT/scripts/larch.sh\" example second\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "residual-bash-shim"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(format!(
            "scripts/overlong.sh:1: {MESSAGE}\n"
        )))
        .stdout(predicate::str::contains(format!(
            "scripts/multiple.sh:1: {MESSAGE}\n"
        )))
        .stderr("");
}

#[test]
fn residual_bash_shim_fails_closed_on_invalid_inventory() {
    let repository = TempRepo::new();
    repository.write(
        "scripts/residual-bash-paths.txt",
        b"scripts/missing.sh\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "residual-bash-shim"])
        .assert()
        .code(2)
        .stdout("")
        .stderr(predicate::str::contains(
            "missing residual bash path: scripts/missing.sh",
        ));
}

#[test]
fn refresh_wrapper_must_exist_and_only_delegate() {
    const WRAPPER: &str = "skills/implement/scripts/refresh-execution-issues.sh";
    const REFUSED: &str = "execution-issues refresh wrapper must only exec scripts/larch.sh execution-issues refresh \"$@\"";
    let shim = |tail: &str| {
        format!("#!/usr/bin/env bash\nexec env LARCH_MODE=x \"$PLUGIN_ROOT/scripts/larch.sh\" {tail}\n")
    };
    let exact = shim("execution-issues refresh \"$@\"");
    let with_set = |set: &str| Some(exact.replace("exec env", &format!("{set}\nexec env")));
    let cases = [
        (Some(exact.clone()), None),
        (with_set("set -euo pipefail"), None),
        (with_set("set -e -o pipefail +x"), None),
        (with_set("set --"), Some(REFUSED)),
        (with_set("set -"), Some(REFUSED)),
        (with_set("set -- \"$(pwd)\""), Some(REFUSED)),
        (with_set("set -e --"), Some(REFUSED)),
        (with_set("set other"), Some(REFUSED)),
        (with_set("set -euo pipefail other"), Some(REFUSED)),
        (None, Some("missing execution-issues refresh delegation wrapper")),
        (Some(shim("execution-issues refresh")), Some(REFUSED)),
        (Some(shim("execution-issues refresh $@")), Some(REFUSED)),
        (Some(shim("execution-issues append \"$@\"")), Some(REFUSED)),
        (
            Some(exact.replace("exec env", "gh issue comment 1 --body-file x\nexec env")),
            Some(REFUSED),
        ),
        (
            Some(exact.replace("exec env", "# tracking-issue read\nexec env")),
            Some(REFUSED),
        ),
    ];
    for (wrapper, expected) in cases {
        let repository = TempRepo::new();
        // Listing the wrapper as a residual script does not exempt it.
        repository.write("scripts/residual-bash-paths.txt", WRAPPER.as_bytes());
        repository.write("skills/implement/SKILL.md", b"# Implement\n");
        if let Some(source) = &wrapper {
            repository.write(WRAPPER, source.as_bytes());
        } else {
            repository.write("scripts/residual-bash-paths.txt", b"# none\n");
        }
        repository.commit_all();
        let assertion = TempRepo::command_from(repository.path())
            .args(["rule", "residual-bash-shim"])
            .assert();
        match expected {
            None => assertion.success().stdout(""),
            Some(message) => assertion
                .code(1)
                .stdout(format!("{WRAPPER}:1: {message}\n")),
        };
    }
}
