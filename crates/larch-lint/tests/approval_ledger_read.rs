use crate::support;

use predicates::prelude::*;
use support::TempRepo;

const READER: &str = "crates/larch-cli/src/reader.rs";

const FORMATS: [&str; 2] = [
    "crates/larch-core/src/implement_epic/grants.rs",
    "crates/larch-core/src/implement_epic/operator_answers.rs",
];

fn check(files: &[(&str, &str)]) -> assert_cmd::assert::Assert {
    let repository = TempRepo::new();
    for (path, text) in files {
        repository.write(path, text.as_bytes());
    }
    repository.commit_all();
    TempRepo::command_from(repository.path())
        .args(["rule", "approval-ledger-read"])
        .assert()
}

#[test]
fn approval_ledger_read_rejects_a_read_by_name_or_constant() {
    for (line, ledger) in [
        ("fn f(d: &Path) { let _ = std::fs::read_to_string(d.join(\"grants.tsv\")); }", "grants.tsv"),
        ("fn f(d: &Path) { let _ = read_optional(&d.join(\"granted.tsv\")); }", "granted.tsv"),
        ("fn f(d: &str) { let _ = read_optional_file(&format!(\"{d}/answered.tsv\")); }", "answered.tsv"),
        ("fn f(r: &Run) { let _ = read_optional(&r.path(\"lifts\")); }", "lifts"),
        ("fn f(d: &Path) { let _ = read_optional(&d.join(grants::GRANTS)); }", "grants.tsv"),
        ("fn f(d: &Path) { let _ = all!(d.join(operator_answers::BOUND)); }", "bound.tsv"),
        ("use larch_core::implement_epic::operator_answers::{Lift, LIFTS as FILE};", "lifts"),
    ] {
        check(&[(READER, &format!("//! A reader.\n{line}\n"))])
            .code(1)
            .stdout(predicate::str::contains(format!(
                "{READER}:2: approval ledger `{ledger}` is read and written only through implement_epic::evidence::Evidence"
            )))
            .stderr("");
    }
}

/// The modules of the formats name the ledgers and touch no file.
#[test]
fn approval_ledger_read_rejects_file_access_in_the_format_modules() {
    for path in FORMATS {
        for (line, name) in [
            ("use std::fs;", "fs"),
            ("use std::{io, fs as disk};", "fs"),
            ("use std::fs::File;", "File"),
            ("use tokio::fs::OpenOptions as Open;", "OpenOptions"),
            ("fn f(d: &std::path::Path) {}", "Path"),
            ("fn f(d: PathBuf) {}", "PathBuf"),
            ("fn f() { let _ = disk::read_to_string(GRANTS); }", "read_to_string"),
            ("fn f() { let _ = read_optional(&d.join(GRANTS)); }", "read_optional"),
            ("fn f() { let _ = all!(read_optional_file(LIFTS)); }", "read_optional_file"),
        ] {
            check(&[(path, &format!("//! A format.\n{line}\n"))])
                .code(1)
                .stdout(predicate::str::contains(format!(
                    "{path}:2: `{name}` in a module of the approval ledgers' formats"
                )))
                .stderr("");
        }
    }
}

#[test]
fn approval_ledger_read_passes_its_owners_tests_and_other_names() {
    let read = "fn f(d: &Path) { let _ = read_optional(&d.join(GRANTS)); let _ = read(\"grants.tsv\"); }\n";
    check(&[
        ("crates/larch-core/src/implement_epic/evidence.rs", read),
        (FORMATS[0], "/// See `Path`.\npub const GRANTS: &str = \"grants.tsv\";\n#[cfg(test)]\nmod tests { use std::fs; }\n"),
        (FORMATS[1], "pub const LIFTS: &str = \"lifts\";\nfn f() -> &'static str { LIFTS }\n"),
        ("crates/larch-cli/src/implement_epic_commands/tests/grants.rs", read),
        (
            READER,
            "/// Reads `grants.tsv`.\nfn f(d: &Path) { let _ = (d.join(\"old-grants.tsv\"), \"grants.tsv: gone\"); }\n#[cfg(test)]\nuse x::GRANTS;\n#[cfg(test)]\nfn g(d: &Path) { let _ = read_optional(&d.join(BOUND)); }\n#[cfg(test)]\nmod tests { fn h() { let _ = read(\"lifts\"); } }\n",
        ),
        (
            "crates/larch-cli/src/other.rs",
            "fn f() { let _ = read(\"lifts\"); } // lint-approval-ledger-read: ok another tool's file\n",
        ),
    ])
    .success();
}
