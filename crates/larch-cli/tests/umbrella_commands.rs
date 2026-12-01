//! End-to-end coverage for `/umbrella` command discovery.

use std::process::{Command, Output};

const UMBRELLA_VERBS: [(&str, &str); 8] = [
    ("prepare", "Usage: umbrella prepare "),
    ("persist-proposal", "Usage: umbrella persist-proposal "),
    ("mark-in-flight", "Usage: umbrella mark-in-flight "),
    ("record-resolved", "Usage: umbrella record-resolved "),
    (
        "reconcile-in-flight",
        "Usage: umbrella reconcile-in-flight ",
    ),
    ("mutate", "Usage: umbrella mutate "),
    ("verify", "Usage: umbrella verify "),
    ("verify-completion", "Usage: umbrella verify-completion "),
];

fn run(verb: &str, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_larch"))
        .args(["umbrella", verb])
        .args(arguments)
        .output()
        .expect("run umbrella command")
}

#[test]
fn every_umbrella_verb_prints_usage_for_help_and_usage_refusals() {
    for (verb, usage_prefix) in UMBRELLA_VERBS {
        let refusal = run(verb, &[]);
        assert_eq!(
            refusal.status.code(),
            Some(2),
            "umbrella {verb} missing arguments must refuse"
        );
        assert_eq!(
            refusal.stdout, b"UMBRELLA_FAILED=true\nREASON=usage\n",
            "umbrella {verb} must preserve its machine refusal envelope"
        );
        let usage = String::from_utf8(refusal.stderr).expect("usage stderr is UTF-8");
        assert!(
            usage.starts_with(usage_prefix),
            "umbrella {verb} usage stderr: {usage:?}"
        );

        for help in ["-h", "--help"] {
            let output = run(verb, &[help]);
            assert_eq!(
                output.status.code(),
                Some(0),
                "umbrella {verb} {help} must succeed"
            );
            assert!(
                output.stdout.is_empty(),
                "umbrella {verb} {help} must not emit machine rows"
            );
            let stderr = String::from_utf8(output.stderr).expect("help stderr is UTF-8");
            assert_eq!(
                stderr, usage,
                "umbrella {verb} {help} must print the usage refusal text"
            );
            if verb == "persist-proposal" {
                assert!(
                    stderr.contains("ProposalRecord JSON object"),
                    "persist-proposal help must identify its proposal shape"
                );
            }
        }
    }
}

/// Bind every recorded leaf to issue 21, 22, ... and return the live rows.
fn resolve_every_leaf(proposal: &str) -> String {
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(proposal).expect("proposal"))
            .expect("proposal JSON");
    let mut rows = Vec::new();
    for (index, leaf) in record["leaves"]
        .as_array()
        .expect("leaves")
        .iter()
        .enumerate()
    {
        let identity = leaf["identity"].as_str().expect("identity");
        let number = (21 + index).to_string();
        let url = format!("https://github.com/owner/repo/issues/{number}");
        let marked = run(
            "mark-in-flight",
            &["--proposal", proposal, "--identity", identity],
        );
        assert_eq!(marked.status.code(), Some(0), "{marked:?}");
        let resolved = run(
            "record-resolved",
            &[
                "--proposal",
                proposal,
                "--identity",
                identity,
                "--number",
                &number,
                "--url",
                &url,
            ],
        );
        assert_eq!(resolved.status.code(), Some(0), "{resolved:?}");
        rows.push(serde_json::json!({
            "number": number,
            "title": leaf["title"],
            "body": leaf["body"],
        }));
    }
    serde_json::Value::Array(rows).to_string()
}

#[test]
fn verify_completion_publishes_the_epic_as_a_typed_reference() {
    let directory = tempfile::TempDir::new().expect("temporary directory");
    let root = std::fs::canonicalize(directory.path()).expect("resolve the temporary root");
    let path = |name: &str| root.join(name).to_str().expect("utf-8 path").to_owned();
    std::fs::write(
        path("snapshot.json"),
        "{\"body\": \"Shared.\", \"number\": \"12\", \"repository\": \"owner/repo\", \"state\": \"OPEN\", \"title\": \"Ship the thing\", \"updated_at\": \"2026-08-03T00:00:00Z\"}\n",
    )
    .expect("snapshot");
    std::fs::write(path("input.txt"), "### One\n\nFirst.\n\n### Two\n\nSecond.\n").expect("batch");
    std::fs::write(path("deps.tsv"), "1\t2\n").expect("edges");
    let persisted = run(
        "persist-proposal",
        &[
            "--snapshot",
            &path("snapshot.json"),
            "--batch-input",
            &path("input.txt"),
            "--deps",
            &path("deps.tsv"),
            "--output",
            &path("proposal.json"),
            "--issue-input-output",
            &path("issue-input.txt"),
            "--deps-output",
            &path("persisted-deps.tsv"),
        ],
    );
    assert_eq!(persisted.status.code(), Some(0), "{persisted:?}");
    std::fs::write(path("leaves.json"), resolve_every_leaf(&path("proposal.json")))
        .expect("leaves");

    let sentinel = path("complete.sentinel");
    let sentinel_root = root.to_str().expect("utf-8 path").to_owned();
    let input = path("input.txt");
    let deps = path("deps.tsv");
    let group = [
        "--sentinel-file",
        sentinel.as_str(),
        "--sentinel-root",
        sentinel_root.as_str(),
        "--prepared-input",
        input.as_str(),
        "--prepared-deps",
        deps.as_str(),
    ];
    let proposal = path("proposal.json");
    let leaves = path("leaves.json");
    let mut verify = vec!["--proposal", proposal.as_str(), "--leaves", leaves.as_str()];
    verify.extend(group);
    let verified = run("verify", &verify);
    assert_eq!(verified.stdout, b"GRAPH_VERIFIED=true\n", "{verified:?}");

    let mut completion = group.to_vec();
    completion.extend(["--repo", "owner/repo", "--issue", "12"]);
    let completed = run("verify-completion", &completion);
    assert_eq!(completed.status.code(), Some(0), "{completed:?}");
    assert_eq!(
        completed.stdout,
        b"UMBRELLA_COMPLETION_VERIFIED=true\nUMBRELLA_NUMBER=owner/repo#12\n"
    );
}
