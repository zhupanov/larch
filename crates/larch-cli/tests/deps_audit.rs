//! Black-box coverage for `deps write-proposals`, which reads standard input.
//!
//! It runs the binary with a chosen stdin. An in-process test would read
//! whatever stdin `cargo test` inherited, and block for as long as it is open.

use assert_cmd::Command;
use serde_json::json;
use std::fs;
use tempfile::TempDir;

#[test]
fn write_proposals_reads_its_document_from_the_command_line_and_stdin() {
    let directory = TempDir::new().expect("temp directory");
    let machine = directory.path().join("fetch-machine.json");
    fs::write(
        &machine,
        json!({
            "status": "ok",
            "repo": "o/r",
            "issues": [{"number": 1, "title": "one"}],
        })
        .to_string(),
    )
    .expect("write machine snapshot");
    let fetch = directory.path().join("fetch.json");
    fs::write(
        &fetch,
        json!({
            "status": "ok",
            "repo": "o/r",
            "existing_edges": [],
            "warnings": [],
            "machine_fetch_file": machine,
        })
        .to_string(),
    )
    .expect("write operator snapshot");
    let output = directory.path().join("proposals.json");

    // Empty stdin reads as `{}`.
    for (stdin, document) in [
        ("", "{}\n"),
        (
            r#"{"closes": [{"issue": 1}]}"#,
            "{\n  \"closes\": [\n    {\n      \"issue\": 1\n    }\n  ]\n}\n",
        ),
    ] {
        Command::cargo_bin("larch")
            .expect("larch binary")
            .args(["deps", "write-proposals", "--fetch-file"])
            .arg(&fetch)
            .arg("--output-file")
            .arg(&output)
            .write_stdin(stdin)
            .assert()
            .success();
        assert_eq!(fs::read_to_string(&output).expect("the document"), document);
    }
}
