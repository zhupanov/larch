//! End-to-end coverage for `/epic` command discovery.

use std::process::{Command, Output};

const EPIC_VERBS: [(&str, &str); 8] = [
    ("prepare", "Usage: epic prepare "),
    ("persist-proposal", "Usage: epic persist-proposal "),
    ("mark-in-flight", "Usage: epic mark-in-flight "),
    ("record-resolved", "Usage: epic record-resolved "),
    (
        "reconcile-in-flight",
        "Usage: epic reconcile-in-flight ",
    ),
    ("mutate", "Usage: epic mutate "),
    ("verify", "Usage: epic verify "),
    ("verify-completion", "Usage: epic verify-completion "),
];

fn run(verb: &str, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_larch"))
        .args(["epic", verb])
        .args(arguments)
        .output()
        .expect("run epic command")
}

#[test]
fn every_epic_verb_prints_usage_for_help_and_usage_refusals() {
    for (verb, usage_prefix) in EPIC_VERBS {
        let refusal = run(verb, &[]);
        assert_eq!(
            refusal.status.code(),
            Some(2),
            "epic {verb} missing arguments must refuse"
        );
        assert_eq!(
            refusal.stdout, b"EPIC_FAILED=true\nREASON=usage\n",
            "epic {verb} must preserve its machine refusal envelope"
        );
        let usage = String::from_utf8(refusal.stderr).expect("usage stderr is UTF-8");
        assert!(
            usage.starts_with(usage_prefix),
            "epic {verb} usage stderr: {usage:?}"
        );

        for help in ["-h", "--help"] {
            let output = run(verb, &[help]);
            assert_eq!(
                output.status.code(),
                Some(0),
                "epic {verb} {help} must succeed"
            );
            assert!(
                output.stdout.is_empty(),
                "epic {verb} {help} must not emit machine rows"
            );
            let stderr = String::from_utf8(output.stderr).expect("help stderr is UTF-8");
            assert_eq!(
                stderr, usage,
                "epic {verb} {help} must print the usage refusal text"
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

fn larch(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_larch"))
        .args(arguments)
        .output()
        .expect("run larch")
}

#[test]
fn legacy_umbrella_verbs_are_hidden_aliases_of_the_epic_verbs() {
    for (verb, _) in EPIC_VERBS {
        let current = run(verb, &[]);
        let legacy = larch(&["umbrella", verb]);
        assert_eq!(legacy.status.code(), current.status.code(), "umbrella {verb}");
        assert_eq!(legacy.stdout, current.stdout, "umbrella {verb}");
        assert_eq!(legacy.stderr, current.stderr, "umbrella {verb}");
    }

    let current = larch(&["audit-epic", "parse", "--arguments", "#12"]);
    let legacy = larch(&["audit-umbrella", "parse", "--arguments", "#12"]);
    assert_eq!(current.status.code(), Some(0));
    assert_eq!(current.stdout, b"AUDIT_EPIC=12\n");
    assert_eq!(legacy.status.code(), current.status.code());
    assert_eq!(legacy.stdout, current.stdout);

    let help = larch(&["--help"]);
    assert_eq!(help.status.code(), Some(0));
    let help = String::from_utf8(help.stdout).expect("help stdout is UTF-8");
    let commands: Vec<&str> = help
        .lines()
        .filter_map(|line| line.strip_prefix("  "))
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert!(commands.contains(&"epic"), "{help}");
    assert!(commands.contains(&"audit-epic"), "{help}");
    assert!(!commands.contains(&"umbrella"), "{help}");
    assert!(!commands.contains(&"audit-umbrella"), "{help}");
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
        b"EPIC_COMPLETION_VERIFIED=true\nEPIC_REF=owner/repo#12\n"
    );
}

/// The snapshot `verb` reads, for a source with `body`.
fn composer_snapshot(verb: &str, body: &str) -> String {
    let value = if verb == "gitlab-create" {
        serde_json::json!({
            "version": 1, "forge": "gitlab", "project": "g/p", "group": "", "source": 1,
            "title": "Split", "body": body, "blocking_links": true,
        })
    } else {
        serde_json::json!({
            "repository": "owner/repo", "number": "12", "title": "Split", "body": body,
            "state": "OPEN", "updated_at": "2026-08-03T00:00:00Z",
        })
    };
    value.to_string()
}

/// Both proposal composers refuse a removed option, a drafted leaf that
/// carries a lift section and, on GitLab, a source that does. The reason is
/// their own, not a usage error, and nothing is written (#9709).
#[test]
fn the_proposal_composers_refuse_a_lift_before_any_effect() {
    use larch_core::implement_epic::{
        forge::{ForgeKind, Owed},
        lift::{filed_by, section},
    };
    let marker = filed_by("epic", "run-1", "1").expect("marker");
    let owed = [Owed::ApprovalsBeforeMerge(1)];
    let lift = format!("{}{marker}", section(ForgeKind::GitLab, "main", &owed));
    let plain = "### A\n\nA.\n\n### B\n\nB.\n".to_owned();
    let lifted = format!("### A\n\nA.\n\n### B\n\nB.\n\n{lift}\n");
    let options = [["--approvals-lift", "value"], ["--approvals-lift-run", "value"]];
    for verb in ["persist-proposal", "gitlab-create"] {
        let section_reason = ("approvals-lift-section", "carries an approvals-lift section");
        let option_reason = ("approvals-lift-removed", "were removed");
        let mut cases = vec![
            (&plain, String::new(), &options[0][..], option_reason),
            (&plain, String::new(), &options[1][..], option_reason),
            (&lifted, String::new(), &[][..], section_reason),
        ];
        if verb == "gitlab-create" {
            cases.push((&plain, format!("Context.\n\n{lift}"), &[][..], section_reason));
        }
        for (batch, body, extra, (reason, why)) in cases {
            let directory = tempfile::TempDir::new().expect("temporary directory");
            let root = std::fs::canonicalize(directory.path()).expect("resolve the root");
            let path = |name: &str| root.join(name).to_str().expect("utf-8 path").to_owned();
            std::fs::write(path("snapshot.json"), composer_snapshot(verb, &body))
                .expect("snapshot");
            std::fs::write(path("batch.md"), batch).expect("batch");
            let named = [
                ("--snapshot", "snapshot.json"),
                ("--batch-input", "batch.md"),
                ("--output", "new.json"),
                ("--issue-input-output", "input.txt"),
                ("--deps-output", "deps.tsv"),
            ]
            .map(|(flag, name)| (flag, path(name)));
            let mut line: Vec<&str> = named
                .iter()
                .flat_map(|(flag, value)| [*flag, value.as_str()])
                .collect();
            line.extend(extra);
            let refused = run(verb, &line);
            assert_eq!(refused.status.code(), Some(2), "{refused:?}");
            assert_eq!(
                String::from_utf8_lossy(&refused.stdout),
                format!("EPIC_FAILED=true\nREASON={reason}\n"),
                "{verb}"
            );
            let stderr = String::from_utf8_lossy(&refused.stderr);
            assert!(stderr.contains(why), "{verb}: {stderr}");
            assert_eq!(std::fs::read_dir(&root).expect("list").count(), 2, "{verb}");
        }
    }
}
