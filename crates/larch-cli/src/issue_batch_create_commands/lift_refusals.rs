//! Filing gives no authority over a merge (#9709), on both forges:
//! `create-one` and `create-batch` refuse the removed `--approvals-lift`
//! options and a body that carries an approvals-lift section, before any
//! request.

#[cfg(test)]
mod lift_refusal_tests {
    use super::super::create_batch;
    use crate::issue_batch_create_commands::forge_scenarios::issue_forge_scenarios::FORGES;
    use crate::issue_create_commands::{create_one, is_removed_lift_option};
    use larch_core::implement_epic::lift::{HEADING, LIFT_MARKER, filed_by};
    use larch_test_support::IssueTracker;
    use std::{ffi::OsString, fs, process::ExitCode};
    use tempfile::TempDir;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn both_spellings_are_named_in_either_form() {
        for token in [
            "--approvals-lift",
            "--approvals-lift-run",
            "--approvals-lift=lift.txt",
        ] {
            assert!(is_removed_lift_option(token), "{token}");
        }
        assert!(!is_removed_lift_option("--approvals"));
    }

    #[test]
    fn a_removed_option_or_a_lift_section_files_nothing_on_either_forge() {
        let marker = filed_by("issue", "run-1", "1").expect("marker");
        let lifted = format!("A body.\n\n{HEADING}\n\nMay merge.\n\n{LIFT_MARKER}\n{marker}\n");
        for forge in FORGES {
            let directory = TempDir::new().expect("directory");
            let root = fs::canonicalize(directory.path()).expect("root");
            let path = |name: &str| root.join(name).to_string_lossy().into_owned();
            fs::write(path("plain.txt"), "A body.\n").expect("plain");
            fs::write(path("lifted.txt"), &lifted).expect("lifted");
            fs::write(
                path("edges.env"),
                "ITEM_1_VERDICT=CREATE\nITEM_2_VERDICT=CREATE\n",
            )
            .expect("edges");
            let parse = |name: &str, second: &str| {
                fs::write(
                    path(name),
                    format!(
                        "ITEM_1_TITLE=One\nITEM_1_BODY_FILE={}\nITEM_2_TITLE=Two\nITEM_2_BODY_FILE={}\nITEMS_TOTAL=2\n",
                        path("plain.txt"),
                        path(second)
                    ),
                )
                .expect("parse output");
                path(name)
            };
            let one = |body: &str, extra: &[&str]| {
                let body = path(body);
                let base = [
                    "--title",
                    "Filed",
                    "--body-file",
                    &body,
                    "--repo",
                    forge.repo(),
                    "--operator-invoked",
                ];
                create_one(&args(&[&base[..], extra].concat()))
            };
            let batch = |parsed: &str, extra: &[&str]| {
                let edges = path("edges.env");
                let base = [
                    "--parse-output",
                    parsed,
                    "--edges-file",
                    &edges,
                    "--repo",
                    forge.repo(),
                    "--operator-invoked",
                ];
                create_batch(&args(&[&base[..], extra].concat()))
            };
            let plain = parse("plain.env", "plain.txt");
            let mixed = parse("mixed.env", "lifted.txt");
            let served = forge.serve(IssueTracker::with_open_issues(1));
            forge.run(&served, || {
                for extra in [
                    &["--approvals-lift", "lift.txt"][..],
                    &["--approvals-lift-run", "run-1"],
                    &["--approvals-lift"],
                ] {
                    assert_eq!(one("plain.txt", extra), ExitCode::from(1), "{forge:?}");
                    assert_eq!(batch(&plain, extra), ExitCode::from(1), "{forge:?}");
                }
                assert_eq!(one("lifted.txt", &[]), ExitCode::from(2), "{forge:?}");
                // The first item is plain, and is not filed either.
                assert_eq!(batch(&mixed, &[]), ExitCode::from(1), "{forge:?}");
            });
            assert_eq!(served.snapshot().issues.len(), 1, "{forge:?}");
            forge.run(&served, || {
                assert_eq!(one("plain.txt", &[]), ExitCode::SUCCESS, "{forge:?}");
                assert_eq!(batch(&plain, &[]), ExitCode::SUCCESS, "{forge:?}");
            });
            let tracker = served.snapshot();
            assert_eq!(tracker.issues.len(), 4, "{forge:?}");
            assert!(
                tracker
                    .issues
                    .values()
                    .all(|issue| !issue.body.contains(LIFT_MARKER))
            );
            served.stub.finish().expect("stub");
        }
    }
}
