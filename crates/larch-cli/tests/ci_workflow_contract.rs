use std::{fs, path::Path};

fn repository_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn section(source: &str, heading: &str) -> String {
    source
        .split_once(heading)
        .unwrap_or_else(|| panic!("missing workflow section {heading:?}"))
        .1
        .lines()
        .take_while(|line| line.is_empty() || line.starts_with("    "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_contains_all(source: &str, needles: &[&str]) {
    for needle in needles {
        assert!(source.contains(needle), "missing {needle:?}");
    }
}

#[test]
fn selected_rust_paths_own_bootstrap_integration_without_python_checks() {
    let root = repository_root();
    let workflow = fs::read_to_string(root.join(".github/workflows/ci.yaml"))
        .expect("read CI workflow");
    let action = fs::read_to_string(root.join(".github/actions/rust-coverage/action.yaml"))
        .expect("read Rust coverage action");
    let full = section(&workflow, "\n  rust-full-shards:");
    let partial = section(&workflow, "\n  rust-partial:");
    let skip = section(&workflow, "\n  rust-skip:");

    for retired in [
        "\n  python-pyright:\n",
        "\n  python-tests:\n",
        "\n  python-rust-integration:\n",
        "name: python-tests-gate",
        "python/requirements-dev.txt",
        "python/requirements-test.txt",
        "make py-typecheck",
        "make py-test",
    ] {
        assert!(!workflow.contains(retired), "retains {retired:?}");
    }

    assert!(full.contains("COVERAGE_RUN_BOOTSTRAP_INTEGRATION: \"true\""));
    assert_contains_all(
        &action,
        &[
            "Run bootstrap integration with coverage executable",
            "COVERAGE_RUN_BOOTSTRAP_INTEGRATION == 'true'",
            "RUST_CI_MODE: full",
            "bash scripts/test-rust-integration-consumer.sh",
            "make test-findings-classification",
        ],
    );
    for (mode, producer) in [("partial", partial), ("skip", skip)] {
        assert!(producer.contains(&format!("RUST_CI_MODE: {mode}")));
        assert!(producer.contains("bash scripts/test-rust-integration-consumer.sh"));
        assert!(producer.contains("make test-findings-classification"));
    }
}

#[test]
fn retired_python_ci_assets_stay_absent() {
    let root = repository_root();
    for path in [
        "python/conftest.py",
        "python/pyproject.toml",
        "python/pyrightconfig.json",
        "python/pytest_sharding.py",
        "python/requirements-dev.txt",
        "python/requirements-test.txt",
        "python/ruff.toml",
        "python/shard-assignments.json",
        "scripts/lint-harness-pytest-partition.py",
    ] {
        assert!(!root.join(path).exists(), "retains {path}");
    }

    let makefile = fs::read_to_string(root.join("Makefile")).expect("read Makefile");
    for target in ["py-lint:", "py-typecheck:", "py-test:"] {
        assert!(!makefile.lines().any(|line| line == target));
    }

    for (path, retired) in [
        (".pre-commit-config.yaml", "      - id: ruff\n"),
        (".pre-commit-config.yaml", "      - id: pyright\n"),
        (".github/workflows/main-cache-publication.yaml", "main-cache-python"),
        (".github/actions/main-cache-keys/action.yaml", "pip-python"),
        (".github/main-cache-inventory.json", "site-python"),
        (
            ".github/workflows/main-cache-publication.yaml",
            "main-cache-test-harnesses",
        ),
        (".github/actions/main-cache-keys/action.yaml", "pip-test-harnesses"),
        (".github/main-cache-inventory.json", "site-test-harnesses"),
    ] {
        let source = fs::read_to_string(root.join(path)).unwrap_or_else(|error| {
            panic!("cannot read {path}: {error}");
        });
        assert!(!source.contains(retired), "{path} retains {retired:?}");
    }

    assert!(
        !root
            .join(".github/workflows/requirements-test-harnesses.txt")
            .exists(),
        "retains requirements-test-harnesses.txt"
    );

    let ci = fs::read_to_string(root.join(".github/workflows/ci.yaml")).expect("read ci.yaml");
    let harness_job = ci
        .split("\n  test-harnesses:\n")
        .nth(1)
        .and_then(|rest| rest.split("\n  ").next())
        .expect("test-harnesses job present");
    assert!(
        !harness_job.contains("actions/setup-python"),
        "test-harnesses job still installs Python"
    );
    assert!(
        !harness_job.contains("setup-python"),
        "test-harnesses job still references setup-python"
    );
}

#[test]
fn trusted_base_cache_key_cutovers_fall_back_to_full_rust_ci() {
    let root = repository_root();
    let workflow = fs::read_to_string(root.join(".github/workflows/ci.yaml"))
        .expect("read CI workflow");
    let selection = section(&workflow, "\n  rust-selection:");

    assert!(selection.contains(
        "continue-on-error: true\n        uses: ./.rust-ci-selector-base/.github/actions/main-cache-keys"
    ));
    assert_contains_all(
        &selection,
        &[
            "TRUSTED_POLICY_VALID: ${{ steps.trusted-main-policy-validation.outputs.valid }}",
            "fallback_selection trusted-main-policy-unavailable-or-invalid",
            "mode=full",
        ],
    );
}

#[test]
fn required_rust_checks_cover_each_execution_shape_without_a_serial_full_gate() {
    let root = repository_root();
    let workflow = fs::read_to_string(root.join(".github/workflows/ci.yaml"))
        .expect("read CI workflow");
    let coverage = section(&workflow, "\n  rust-coverage:");
    let gate = section(&workflow, "\n  rust-gate:");

    assert!(!workflow.contains("\n  rust-full:\n"));
    assert_contains_all(
        &coverage,
        &[
            "name: rust-coverage",
            "needs: [rust-selection, rust-full-lcov-tool, rust-full-shards, rust-full-policy, rust-partial, rust-skip]",
            "if: always()",
            "FULL_SHARDS_RESULT",
            "FULL_POLICY_RESULT",
            "FULL_TOOL_RESULT",
            "PARTIAL_RESULT",
            "SELECTION_RESULT",
            "SKIP_RESULT",
            "::error::rust-full shard result=%s",
            "::error::rust-full policy result=%s",
            "::error::rust-full LCOV tool result=%s",
            "case \"$mode\" in",
            "full)",
            "partial)",
            "skip)",
        ],
    );
    assert_contains_all(
        &gate,
        &[
            "name: rust-gate",
            "needs: [rust-lint, rust-deny, rust-full-shards, rust-full-policy, rust-partial, rust-skip]",
            "if: always()",
            "[ \"$lint_result\" = success ]",
            "[ \"$deny_result\" = success ]",
            "\"rust-full shard $full_shards_result\" \"rust-full policy $full_policy_result\"",
            "::error::${lane% *} result=failure",
            "success:success:skipped:skipped|skipped:skipped:success:skipped|skipped:skipped:skipped:success",
        ],
    );
    assert!(!gate.contains("needs: [rust-coverage"));
    assert!(!gate.contains("coverage_result"));
}

#[test]
fn rust_coverage_merges_every_report_with_a_prefetched_pinned_lcov_runtime() {
    let root = repository_root();
    let workflow = fs::read_to_string(root.join(".github/workflows/ci.yaml"))
        .expect("read CI workflow");
    let tool = section(&workflow, "\n  rust-full-lcov-tool:");
    let coverage = section(&workflow, "\n  rust-coverage:");

    assert_contains_all(
        &tool,
        &[
            "name: rust-full LCOV tool",
            "needs: [rust-selection]",
            "LCOV_PACKAGE_VERSION: 2.0-4ubuntu2",
            "ubuntu_sources=/etc/apt/sources.list.d/ubuntu.sources",
            "-o Dir::Etc::sourcelist=\"$ubuntu_sources\"",
            "-o Dir::Etc::sourceparts=\"$no_source_parts\"",
            "sudo apt-get \"${ubuntu_only[@]}\" update",
            "apt-get \"${ubuntu_only[@]}\" install --yes --no-install-recommends",
            "dpkg-query --listfiles",
            "--no-recursion --verbatim-files-from",
            "sha256sum lcov-runtime.tar.gz lcov-runtime.env packages.txt",
            "name: rust-coverage-lcov-tools",
        ],
    );
    assert_eq!(coverage.matches("actions/download-artifact@").count(), 1);
    assert_contains_all(
        &coverage,
        &[
            "RUST_COVERAGE_MIN_LINES: \"88.000\"",
            "pattern: rust-coverage-lcov-*",
            "tool_root=\"$RUNNER_TEMP/rust-coverage-shards/rust-coverage-lcov-tools\"",
            "sha256sum --check --strict SHA256SUMS",
            "test \"$archive_bytes\" -le 67108864",
            "test \"$archive_entry_count\" -le 16384",
            "unsafe LCOV runtime archive entry",
            "lcov: LCOV version 2.0-1",
            "LCOV_RUNTIME_BIN",
            "expected_report_count=\"$((RUST_COVERAGE_SHARD_COUNT + 1))\"",
            "policy_report=\"$shard_root/rust-coverage-lcov-policy/lcov.info\"",
            "rust-coverage-lcov-shard-$shard_index/lcov.info",
            "\"$LCOV_RUNTIME_BIN\" --parallel \"$expected_report_count\"",
            "LC_ALL=C awk -F: -v minimum=\"$RUST_COVERAGE_MIN_LINES\"",
            "malformed || found_records != hit_records || found == 0 || hit > found",
            "rate = 100 * hit / found",
            "if (rate < minimum)",
            "name: rust-coverage-lcov",
        ],
    );
    assert!(!coverage.contains("apt-get install"));
    assert!(!coverage.contains("lcov --summary"));
}

#[test]
fn release_signing_compiles_its_own_unoptimized_tool_without_a_cache() {
    let workflow =
        fs::read_to_string(repository_root().join(".github/workflows/rust-release-assets.yaml"))
            .expect("read release asset workflow");
    let sign = section(&workflow, "\n  sign:");
    let step = |marker: &str| {
        sign.split("\n      - ")
            .find(|step| step.contains(marker))
            .unwrap_or_else(|| panic!("missing step with {marker:?}"))
    };

    assert_contains_all(
        step("cargo build"),
        &[
            "CARGO_PROFILE_RELEASE_OPT_LEVEL: \"0\"",
            "cargo build --locked --release --package larch-cli",
        ],
    );
    // Without a `ref`, checkout uses the tag that the run was dispatched at.
    assert!(!step("actions/checkout@").contains("ref:"));
    assert!(!workflow.contains("actions/cache"));
    assert!(!workflow.contains("actions/download-artifact"));
}

/// Splits a workflow into its jobs, keyed by job id.
fn jobs(workflow: &str) -> Vec<(String, String)> {
    let (_, body) = workflow.split_once("\njobs:\n").expect("jobs section");
    let mut jobs: Vec<(String, String)> = Vec::new();
    for line in body.lines() {
        let id = line
            .strip_prefix("  ")
            .and_then(|rest| rest.strip_suffix(':'))
            .filter(|id| !id.starts_with([' ', '#']));
        if let Some(id) = id {
            jobs.push((id.to_owned(), String::new()));
        } else if let Some((_, job)) = jobs.last_mut() {
            job.push_str(line);
            job.push('\n');
        }
    }
    jobs
}

fn read(path: &str) -> String {
    fs::read_to_string(repository_root().join(path))
        .unwrap_or_else(|error| panic!("read {path}: {error}"))
}

const COVERAGE_CACHE_LIMIT: &str = "COVERAGE_TARGET_CACHE_MAX_BYTES: \"2000000000\"";

#[test]
fn only_the_main_publisher_saves_rust_dependency_caches() {
    let ci = read(".github/workflows/ci.yaml");
    let publisher = read(".github/workflows/main-cache-publication.yaml");
    let coverage_action = read(".github/actions/rust-coverage/action.yaml");

    // Pull request validation restores caches and never writes one.
    assert!(!ci.contains("actions/cache/save@"));
    assert!(!ci.contains("uses: actions/cache@"));
    assert!(!ci.contains("COVERAGE_TARGET_CACHE_PUBLICATION: \"main-push\""));
    let save = coverage_action
        .split("\n    - name: ")
        .find(|step| step.contains("actions/cache/save@"))
        .expect("coverage cache save step");
    assert_eq!(coverage_action.matches("actions/cache/save@").count(), 1);
    assert_contains_all(
        save,
        &[
            "github.ref == 'refs/heads/main' &&",
            "env.COVERAGE_TARGET_CACHE_PUBLICATION == 'main-push' && (github.event_name == 'push' ||",
        ],
    );

    // Each producer passes admission, compiles only on a miss, prunes the
    // workspace, saves the exact key, and never starts from an older cache.
    let publisher_jobs = jobs(&publisher);
    let producer = |id: &str| {
        let (_, job) = publisher_jobs
            .iter()
            .find(|(job_id, _)| job_id == id)
            .unwrap_or_else(|| panic!("missing publisher job {id}"));
        assert_contains_all(
            job,
            &[
                "needs: [main-cache-admission]",
                "if: github.event.repository.owner.type != 'Organization'",
                "    permissions:\n      contents: read\n    ",
                "actions/checkout@8e8c483db84b4bee98b60c0593521ed34d9990e8",
                "persist-credentials: false",
                "lookup-only: true",
            ],
        );
        job.clone()
    };
    let lint = producer("main-cache-rust-lint-deps");
    let mut rest = lint.as_str();
    for step in [
        "if: steps.rust-lint-deps-cache.outputs.cache-hit != 'true'",
        "make rust-clippy",
        "cargo build --locked --package larch-cli --bin larch",
        "cargo clean --workspace",
        "if: success() && steps.rust-lint-deps-cache.outputs.cache-hit != 'true'",
        "uses: actions/cache/save@",
        "path: target/debug",
        "key: ${{ steps.main-cache-keys.outputs.rust-lint-deps }}",
    ] {
        rest = rest
            .split_once(step)
            .unwrap_or_else(|| panic!("missing or misplaced {step:?}"))
            .1;
    }
    assert_contains_all(
        &producer("main-cache-coverage-target"),
        &[
            "uses: ./.github/actions/rust-coverage\n        if: steps.coverage-target-cache.outputs.cache-hit != 'true'",
            "RUST_COVERAGE_EXECUTION_ROLE: dependencies",
            "COVERAGE_TARGET_CACHE_PUBLICATION: \"main-push\"",
            "COVERAGE_TARGET_CACHE_KEY: ${{ steps.main-cache-keys.outputs.coverage-target }}",
            COVERAGE_CACHE_LIMIT,
        ],
    );
    assert!(!publisher.contains("restore-keys"));
    assert!(!publisher.contains("FALLBACK_KEY"));
}

#[test]
fn rust_dependency_cache_consumers_match_the_published_profile() {
    let ci_jobs = jobs(&read(".github/workflows/ci.yaml"));
    let consumers = ci_jobs
        .iter()
        .filter(|(_, job)| job.contains("uses: ./.github/actions/restore-rust-lint-deps"))
        .map(|(id, job)| {
            // Cargo ignores dependencies that were built with another profile.
            assert_contains_all(
                job,
                &[
                    "    runs-on: ubuntu-24.04\n",
                    "\n      CARGO_INCREMENTAL: \"0\"\n",
                    "\n      CARGO_PROFILE_DEV_DEBUG: \"0\"\n",
                    "\n      CARGO_PROFILE_TEST_DEBUG: \"0\"\n",
                    "key: ${{ steps.main-cache-keys.outputs.rust-lint-deps }}",
                    "fallback-key: ${{ steps.main-cache-keys.outputs.rust-lint-deps-fallback }}",
                ],
            );
            id.as_str()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        consumers,
        [
            "test-harnesses",
            "rust-lint",
            "contains-pins",
            "gitleaks",
            "agent-sync"
        ]
    );
    for id in ["rust-full-shards", "rust-full-policy"] {
        let (_, job) = ci_jobs
            .iter()
            .find(|(job_id, _)| job_id == id)
            .unwrap_or_else(|| panic!("missing job {id}"));
        assert_contains_all(
            job,
            &[
                COVERAGE_CACHE_LIMIT,
                "COVERAGE_TARGET_CACHE_KEY: ${{ steps.main-cache-keys.outputs.coverage-target }}",
                "COVERAGE_TARGET_CACHE_FALLBACK_KEY: ${{ steps.main-cache-keys.outputs.coverage-target-fallback }}",
            ],
        );
    }

    // The shards run setup-python, which exports a PKG_CONFIG_PATH that the
    // publisher does not have. aws-lc-sys and its dependents rebuild when it
    // differs, so no Cargo command may see it.
    let action = read(".github/actions/rust-coverage/action.yaml");
    // An unset reaches no other step, so look at this step alone.
    let compile = action
        .split_once("\n    - name: Run Rust coverage phases\n")
        .and_then(|(_, rest)| rest.split("\n    - ").next())
        .expect("coverage phases step");
    let (before, after) = compile
        .split_once("\n        unset PKG_CONFIG_PATH\n")
        .expect("coverage phases must drop PKG_CONFIG_PATH");
    assert!(!before.contains("cargo "), "a Cargo command runs too early");
    assert_contains_all(
        after,
        &[
            "cargo nextest run --workspace",
            "cargo build --locked --package larch-cli",
        ],
    );

    // One reviewed size limit covers every producer.
    assert!(read(".github/main-cache-inventory.json").contains("\"maximum_bytes\": 2000000000"));
    assert!(
        read(".github/workflows/main-cache-publication.yaml")
            .contains("--maximum-bytes 2000000000")
    );
}

#[test]
fn failed_rust_dependency_restores_only_cost_time() {
    assert!(
        read(".github/workflows/ci.yaml").contains("\n  SEGMENT_DOWNLOAD_TIMEOUT_MINS: \"2\"\n")
    );
    assert_contains_all(
        &read(".github/actions/restore-rust-lint-deps/action.yaml"),
        &[
            "if: steps.restore.outputs.cache-matched-key == ''",
            "run: rm -rf target/debug",
        ],
    );
    assert_contains_all(
        &read(".github/actions/rust-coverage/action.yaml"),
        &[
            "restore-keys: ${{ env.COVERAGE_TARGET_CACHE_FALLBACK_KEY }}",
            "rm -rf \"$GITHUB_WORKSPACE/target/llvm-cov-target\"",
        ],
    );
}

/// Runs the key script of the action against a small workspace.
fn cache_keys(event: &str, version_line: &str, serde: &str) -> (Vec<String>, Vec<String>) {
    let action = read(".github/actions/main-cache-keys/action.yaml");
    let (_, script) = action.split_once("      run: |\n").expect("key script");
    let script = script
        .lines()
        .map(|line| line.strip_prefix("        ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
        .replace("${{ inputs.cargo-incremental }}", "0")
        .replace("${{ inputs.cargo-profile-test-debug }}", "0")
        .replace("${{ inputs.cargo-profile-test-opt-level }}", "0")
        .replace("${{ inputs.", "")
        .replace(" }}", "");
    let workspace = tempfile::tempdir().expect("workspace");
    let version = version_line.split('"').nth(1).unwrap_or_default();
    let write = |path: &str, contents: &str| {
        let path = workspace.path().join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("create directory");
        fs::write(path, contents).expect("write fixture");
    };
    write(
        "Cargo.toml",
        &format!(
            "[workspace.package]\n{version_line}\n[workspace.dependencies]\nlarch-core = {{ version = \"={version}\" }}\n"
        ),
    );
    write(
        "Cargo.lock",
        &format!(
            "name = \"larch-core\"\nversion = \"{version}\"\n\nname = \"serde\"\nversion = \"{serde}\"\n"
        ),
    );
    write("rust-toolchain.toml", "channel\n");
    write("crates/larch-core/Cargo.toml", "version.workspace = true\n");
    let output = workspace.path().join("output");
    let mut command = std::process::Command::new("bash");
    command
        .args(["-c", &script])
        .current_dir(workspace.path())
        .env("GITHUB_EVENT_NAME", event)
        .env("GITHUB_OUTPUT", &output)
        .env("RUNNER_OS", "Linux")
        .env("RUNNER_ARCH", "X64")
        .env("RUST_POLICY_SOURCE_ROOT", ".");
    for name in [
        "AGENT_LINT_VERSION",
        "AGNIX_VERSION",
        "CARGO_INPUTS_HASH",
        "GITLEAKS_BINARY_SHA256",
        "GITLEAKS_VERSION",
        "PIP_AGENT_LINTERS_HASH",
        "PIP_LINT_HASH",
        "PIP_SHELLCHECK_HASH",
        "PRE_COMMIT_HASH",
        "RUST_POLICY_HASH",
        "RUST_TOOLCHAIN_HASH",
    ] {
        command.env(name, "0a1b");
    }
    let result = command.output().expect("run key script");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output = fs::read_to_string(output).expect("read keys");
    let values = |suffix: &str| {
        ["rust-lint-deps", "coverage-target"]
            .map(|name| {
                output
                    .lines()
                    .find_map(|line| line.strip_prefix(&format!("{name}{suffix}=")))
                    .unwrap_or_else(|| panic!("missing {name}{suffix}"))
                    .to_owned()
            })
            .to_vec()
    };
    (values(""), values("-fallback"))
}

#[test]
fn dependency_cache_keys_ignore_releases_and_fall_back_only_for_pull_requests() {
    let (keys, fallbacks) = cache_keys("pull_request", "version = \"59.0.0\"", "1.0.229");
    let (released, _) = cache_keys("pull_request", "version = \"59.1.0\"", "1.0.229");
    let (updated, _) = cache_keys("pull_request", "version = \"59.0.0\"", "1.0.230");
    assert_eq!(keys, released);
    // Valid manifests that the script cannot normalize still produce keys.
    let (commented, _) = cache_keys("pull_request", "version = \"59.0.0\" # release", "1.0.229");
    let (spaced, _) = cache_keys("pull_request", "version  =  \"59.0.0\"", "1.0.229");
    assert!(!commented.contains(&keys[0]) && !spaced.contains(&keys[0]));
    for ((key, fallback), updated) in keys.iter().zip(&fallbacks).zip(&updated) {
        assert_ne!(key, updated);
        assert_ne!(fallback, "");
        assert!(key.starts_with(fallback.as_str()));
        assert!(updated.starts_with(fallback.as_str()));
    }
    for event in ["push", "merge_group", "workflow_dispatch"] {
        let (exact, fallbacks) = cache_keys(event, "version = \"59.0.0\"", "1.0.229");
        assert_eq!(exact, keys);
        assert!(fallbacks.iter().all(String::is_empty));
    }
}
