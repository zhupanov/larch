//! Golden-driven black-box contracts for the design OOS verbs.

#[path = "support/recorded.rs"]
#[allow(dead_code)]
mod recorded_support;

use std::{
    env,
    path::{Path, PathBuf},
};

use recorded_support::{NormalizationRule, RecordedCase, Program, SeedFile, assert_recorded_case};

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("canonical repository root")
}

fn fixture_directory() -> PathBuf {
    repository_root().join("crates/larch-cli/tests/fixtures/recorded")
}


fn case(name: &'static str, verb: &str, tail: &[&str], mut seeds: Vec<SeedFile>) -> RecordedCase {
    seeds.push(SeedFile::text("design/.keep", ""));
    let root = repository_root();
    let binary = env!("CARGO_BIN_EXE_larch");
    let path = env::var("PATH").expect("PATH");
    let arguments = std::iter::once(verb.to_owned())
        .chain(tail.iter().map(|value| (*value).to_owned()))
        .collect::<Vec<_>>();
    let program = Program::new(binary)
        .args(std::iter::once("design".to_owned()).chain(arguments))
        .env("CLAUDE_PLUGIN_ROOT", &root.to_string_lossy())
        .env("LARCH_QUIET_DISABLE", "1")
        .env("OOS_ISSUES_PER_RUN_CAP", "1")
        .env("PATH", &path);
    RecordedCase {
        name,
        program,
        seed_files: seeds,
        side_effect_records: Vec::new(),
        normalization: vec![NormalizationRule::SandboxRoot],
    }
}

fn all_cases() -> Vec<RecordedCase> {
    let tmpdir = ["--design-tmpdir", "{sandbox}/design"];
    vec![
        case(
            "design-oos-prepare-ready",
            "file-oos-prepare",
            &[
                "--design-tmpdir",
                "{sandbox}/design",
                "--issue-number",
                "42",
            ],
            vec![
                SeedFile::text(
                    "design/oos-accepted-design.md",
                    concat!(
                        "### OOS_7: recovered\n- **Focus area**: architecture\n\n",
                        "### OOS_9: follow-up\n- **Description**: preserve this.\n",
                    ),
                ),
                SeedFile::text(
                    ".home/.cache/larch/design-oos-filed/42.accepted-design.md",
                    "### OOS_7: recovered\n- **Focus area**: architecture\n",
                ),
                SeedFile::text(
                    ".home/.cache/larch/design-oos-filed/42.md",
                    "OOS_FILE_MAP\t7\thttps://github.com/acme/repo/issues/7\n",
                ),
            ],
        ),
        case(
            "design-oos-prepare-all-security",
            "file-oos-prepare",
            &tmpdir,
            vec![SeedFile::text(
                "design/oos-accepted-design.md",
                "### OOS_4: private\n- **Focus area**: security-hardening\n",
            )],
        ),
        case(
            "design-oos-prepare-promotes-pool",
            "file-oos-prepare",
            &tmpdir,
            vec![SeedFile::text(
                "design/oos-aggregate-pool.md",
                "### FINDING_1: promoted\n- **Concern**: follow up.\nVote tally: YES=1 NO=0 Result=accepted Fileable=true\n",
            )],
        ),
        case(
            "design-oos-annotate-complete",
            "file-oos-annotate",
            &tmpdir,
            vec![
                SeedFile::text(
                    "design/oos-accepted-design.md",
                    "### OOS_7: follow-up\n- **Focus area**: architecture\n",
                ),
                SeedFile::text(
                    "design/oos-combined.md",
                    "### OOS_1: follow-up\n- **Focus area**: architecture\n",
                ),
                SeedFile::text("design/oos-design-filing-order.txt", "7\n"),
                SeedFile::text(
                    "design/oos-issue.stdout.txt",
                    "ISSUE_URL=https://github.com/acme/repo/issues/101\nISSUES_FAILED=0\n",
                ),
            ],
        ),
        case(
            "design-oos-annotate-partial",
            "file-oos-annotate",
            &tmpdir,
            vec![
                SeedFile::text(
                    "design/oos-accepted-design.md",
                    "### OOS_1: one\na\n\n### OOS_2: two\nb\n",
                ),
                SeedFile::text(
                    "design/oos-combined.md",
                    "### OOS_1: one\na\n\n### OOS_2: two\nb\n",
                ),
                SeedFile::text("design/oos-design-filing-order.txt", "1\n2\n"),
                SeedFile::text(
                    "design/oos-issue.stdout.txt",
                    "ISSUE_1_URL=https://github.com/acme/repo/issues/101\nISSUE_2_FAILED=true\nISSUES_FAILED=1\n",
                ),
            ],
        ),
        case(
            "design-oos-prepare-missing-tmpdir",
            "file-oos-prepare",
            &[],
            Vec::new(),
        ),
    ]
}

#[test]
fn recorded_design_oos_contract() {
    let goldens = fixture_directory().join("goldens");
    for case in all_cases() {
        let golden = goldens.join(format!("{}.golden.json", case.name));
        if let Err(error) = assert_recorded_case(&case, &golden) {
            panic!("{error}");
        }
    }
}

/// With more than one issue allowed per run, overlapping file scopes order the
/// filed follow-ups.
#[test]
fn prepare_orders_follow_ups_with_overlapping_file_scopes() {
    let sandbox = tempfile::TempDir::new().expect("sandbox");
    let design = sandbox.path().join("design");
    std::fs::create_dir(&design).expect("design directory");
    std::fs::write(
        design.join("oos-accepted-design.md"),
        concat!(
            "### OOS_1: first\n- **Description**: update `src/shared.rs:1-10`.\n\n",
            "### OOS_2: second\n- **Description**: update `src/shared.rs:5-15`.\n\n",
            "### OOS_3: third\n- **Description**: update `src/other.rs:5-15`.\n",
        ),
    )
    .expect("accepted follow-ups");
    assert_cmd::Command::cargo_bin("larch")
        .expect("larch binary")
        .args(["design", "file-oos-prepare", "--design-tmpdir"])
        .arg(&design)
        .env("HOME", sandbox.path())
        .env("OOS_ISSUES_PER_RUN_CAP", "3")
        .assert()
        .success();
    assert_eq!(
        std::fs::read_to_string(design.join("oos-intra-batch-deps.tsv")).expect("dependency rows"),
        "1\t2\n"
    );
}
