//! `/issue --approvals-lift` and `/epic --approvals-lift` (#9201) on both
//! forges: `create-one`, `create-batch` and `epic persist-proposal` end each
//! new body with `lift-section`'s output for a `lift`, `kept` or `none`
//! project, a dry run files nothing, and without the flag the bodies are
//! unchanged.

#[cfg(test)]
mod lift_filing_scenarios {
    use super::super::{BatchOptions, LiveBatchGateway, load_batch, run_batch};
    use crate::issue_batch_create_commands::forge_scenarios::issue_forge_scenarios::{
        FORGES, Forge,
    };
    use larch_core::implement_epic::{
        forge::{ForgeKind, Kept, Owed, Requirement},
        lift::{kept_note, markers_missing, text_for},
    };
    use larch_core::{BatchCreatePlan, EpicSnapshot, parse_issue_input, render_snapshot};
    use larch_test_support::IssueTracker;
    use std::{collections::BTreeMap, fmt::Write as _};
    use std::{ffi::OsString, fs, path::Path, process::ExitCode};
    use tempfile::TempDir;

    const RUN: &str = "issue-run-7";

    /// `lift-section`'s output on `forge` for each requirement, by name.
    fn outputs(forge: Forge) -> [(&'static str, String); 3] {
        let kind = match forge {
            Forge::GitHub => ForgeKind::GitHub,
            Forge::GitLab => ForgeKind::GitLab,
        };
        let owed = vec![Owed::RulesetReviews {
            name: "main".to_owned(),
            reviews: 1,
        }];
        [
            ("lift", text_for(kind, "main", &Requirement::Lift(owed))),
            (
                "kept",
                text_for(
                    kind,
                    "main",
                    &Requirement::Kept(Kept::Unreadable("rules".to_owned())),
                ),
            ),
            ("none", text_for(kind, "main", &Requirement::None)),
        ]
    }

    /// The body `name`'s requirement leaves after `body` for item `key`.
    fn expected(body: &str, name: &str, output: &str, key: &str) -> String {
        match name {
            "lift" => format!(
                "{body}\n\n{}\n<!-- larch:filed-by issue {RUN} {key} -->",
                output.trim_end()
            ),
            "kept" => format!("{body}\n\n{}", output.trim_end()),
            _ => body.to_owned(),
        }
    }

    /// A two-item batch below `root`, with the lift file when `output` is set.
    fn batch(root: &Path, forge: Forge, output: Option<&str>, dry_run: bool) -> BatchOptions {
        for (name, body) in [("one.txt", "One body."), ("two.txt", "Two body.")] {
            fs::write(root.join(name), body).expect("body");
        }
        let parse = root.join("parse.env");
        fs::write(
            &parse,
            format!(
                "ITEM_1_TITLE=One\nITEM_1_BODY_FILE={}\nITEM_2_TITLE=Two\nITEM_2_BODY_FILE={}\nITEMS_TOTAL=2\n",
                root.join("one.txt").display(),
                root.join("two.txt").display()
            ),
        )
        .expect("parse output");
        let edges = root.join("edges.env");
        fs::write(&edges, "ITEM_1_VERDICT=CREATE\nITEM_2_VERDICT=CREATE\n").expect("edges");
        let mut options = BatchOptions {
            parse_output: parse.to_string_lossy().into_owned(),
            edges_file: edges.to_string_lossy().into_owned(),
            repo: forge.repo().to_owned(),
            operator_invoked: true,
            dry_run,
            ..BatchOptions::default()
        };
        if let Some(output) = output {
            let lift = root.join("lift.txt");
            fs::write(&lift, output).expect("lift file");
            options.approvals_lift = lift.to_string_lossy().into_owned();
            options.approvals_lift_run = RUN.to_owned();
        }
        options
    }

    #[test]
    fn a_batch_ends_each_new_body_with_its_projects_addition_on_both_forges() {
        for forge in FORGES {
            for (name, output) in outputs(forge) {
                for dry_run in [true, false] {
                    let directory = TempDir::new().expect("directory");
                    let root = fs::canonicalize(directory.path()).expect("root");
                    let options = batch(&root, forge, Some(&output), dry_run);
                    let (plan, bodies, lift) = load_batch(&options).expect("loads");
                    assert_eq!(lift.map(|lift| lift.name()), Some(name));
                    let served = forge.serve(IssueTracker::with_open_issues(1));
                    let report = forge.run(&served, || {
                        let gateway = LiveBatchGateway::new(&options).expect("gateway");
                        run_batch(&plan, &bodies, &gateway, &mut |_| {})
                    });
                    assert_eq!((report.created, report.failed), (2, 0), "{forge:?} {name}");
                    let tracker = served.snapshot();
                    if dry_run {
                        assert_eq!(tracker.issues.len(), 1, "{forge:?} {name}: a dry run files");
                    } else {
                        for (number, body, key) in [(2, "One body.", "1"), (3, "Two body.", "2")] {
                            let filed = &tracker.issues[&number].body;
                            assert_eq!(filed, &expected(body, name, &output, key), "{forge:?}");
                            assert_eq!(markers_missing("i", filed).is_none(), name == "lift");
                        }
                    }
                    served.stub.finish().expect("stub");
                }
            }
        }
    }

    #[test]
    fn without_the_flag_a_batch_files_its_bodies_unchanged() {
        let directory = TempDir::new().expect("directory");
        let root = fs::canonicalize(directory.path()).expect("root");
        let (_, bodies, lift) =
            load_batch(&batch(&root, Forge::GitHub, None, false)).expect("loads");
        assert_eq!(lift, None);
        assert_eq!(
            bodies.values().cloned().collect::<Vec<_>>(),
            ["One body.", "Two body."]
        );
    }

    #[test]
    fn a_lift_file_that_is_no_lift_section_output_or_a_lone_flag_is_refused() {
        let directory = TempDir::new().expect("directory");
        let root = fs::canonicalize(directory.path()).expect("root");
        let options = batch(
            &root,
            Forge::GitHub,
            Some("an approval is not needed"),
            false,
        );
        assert!(load_batch(&options).is_err());
        let args = |values: &[&str]| values.iter().map(OsString::from).collect::<Vec<_>>();
        let lone = args(&[
            "--parse-output",
            &options.parse_output,
            "--edges-file",
            &options.edges_file,
            "--repo",
            "o/r",
            "--operator-invoked",
            "--approvals-lift-run",
            RUN,
        ]);
        assert!(BatchOptions::parse(&lone).is_err());
    }

    #[test]
    fn create_one_ends_its_body_with_the_addition_and_a_dry_run_files_nothing() {
        let args = |values: &[&str]| values.iter().map(OsString::from).collect::<Vec<_>>();
        for forge in FORGES {
            for (name, output) in outputs(forge) {
                let directory = TempDir::new().expect("directory");
                let body = directory.path().join("body.txt");
                fs::write(&body, "A body.\n").expect("body");
                let lift = directory.path().join("lift.txt");
                fs::write(&lift, &output).expect("lift file");
                let (body, lift) = (body.to_string_lossy(), lift.to_string_lossy());
                let base = [
                    "--title",
                    "Filed",
                    "--body-file",
                    &body,
                    "--repo",
                    forge.repo(),
                    "--operator-invoked",
                    "--approvals-lift",
                    &lift,
                    "--approvals-lift-run",
                    RUN,
                ];
                let served = forge.serve(IssueTracker::with_open_issues(1));
                let codes = forge.run(&served, || {
                    let dry = [&base[..], &["--dry-run"]].concat();
                    [
                        crate::issue_create_commands::create_one(&args(&dry)),
                        crate::issue_create_commands::create_one(&args(&base)),
                    ]
                });
                assert_eq!(codes, [ExitCode::SUCCESS, ExitCode::SUCCESS], "{forge:?}");
                let tracker = served.snapshot();
                assert_eq!(tracker.issues.len(), 2, "{forge:?} {name}: one live create");
                let want = if name == "none" {
                    "A body.\n".to_owned()
                } else {
                    expected("A body.", name, &output, "1")
                };
                assert_eq!(tracker.issues[&2].body, want, "{forge:?} {name}");
                served.stub.finish().expect("stub");
            }
        }
        assert_eq!(kept_note("x").lines().count(), 1);
    }

    /// `epic persist-proposal` over a two-leaf batch in a fresh root, with
    /// `--approvals-lift` when `output` is set: the leaf bodies the record
    /// keeps and the `/issue` input it writes, or `None` on a refusal.
    fn persist(output: Option<&str>, run: &str) -> Option<(Vec<String>, String)> {
        let directory = TempDir::new().expect("directory");
        let root = fs::canonicalize(directory.path()).expect("root");
        let path = |name: &str| root.join(name).to_string_lossy().into_owned();
        let snapshot = EpicSnapshot {
            repository: "o/r".to_owned(),
            number: "12".to_owned(),
            title: "Split".to_owned(),
            body: "Shared.".to_owned(),
            state: "OPEN".to_owned(),
            updated_at: "2026-12-01T00:00:00Z".to_owned(),
            adopted_epic: false,
        };
        fs::write(path("snapshot.json"), render_snapshot(&snapshot)).expect("snapshot");
        fs::write(
            path("batch.md"),
            "### One\n\nFirst.\n\n### Two\n\nSecond.\n",
        )
        .expect("batch");
        let mut values = vec![
            "--snapshot".to_owned(),
            path("snapshot.json"),
            "--batch-input".to_owned(),
            path("batch.md"),
            "--output".to_owned(),
            path("proposal.json"),
            "--issue-input-output".to_owned(),
            path("issue-input.txt"),
            "--deps-output".to_owned(),
            path("deps.tsv"),
        ];
        if let Some(output) = output {
            fs::write(path("lift.txt"), output).expect("lift file");
            values.extend([
                "--approvals-lift".to_owned(),
                path("lift.txt"),
                "--approvals-lift-run".to_owned(),
                run.to_owned(),
            ]);
        }
        let values: Vec<OsString> = values.into_iter().map(OsString::from).collect();
        if crate::epic_commands::persist_proposal(&values) != ExitCode::SUCCESS {
            return None;
        }
        let record = crate::epic_commands::load_record(&path("proposal.json")).expect("record");
        let input = fs::read_to_string(path("issue-input.txt")).expect("issue input");
        Some((
            record.leaves.into_iter().map(|leaf| leaf.body).collect(),
            input,
        ))
    }

    #[test]
    fn epic_leaves_carry_the_addition_from_the_record_to_the_filed_issue_on_both_forges() {
        let unlifted = persist(None, RUN).expect("persists without the flag").0;
        for forge in FORGES {
            for (name, output) in outputs(forge) {
                let (leaves, input) = persist(Some(&output), "epic-run-3").expect("persists");
                for (position, (leaf, base)) in leaves.iter().zip(&unlifted).enumerate() {
                    let want = match name {
                        "lift" => format!(
                            "{base}\n\n{}\n<!-- larch:filed-by epic epic-run-3 {} -->",
                            output.trim_end(),
                            position + 1
                        ),
                        "kept" => format!("{base}\n\n{}", output.trim_end()),
                        _ => base.clone(),
                    };
                    assert_eq!(leaf, &want, "{forge:?} {name}");
                }
                // `/issue` files the composed input; the live bodies are the
                // recorded ones, which `record-resolved` requires.
                let items = parse_issue_input(&input).items;
                let mut rows = String::new();
                let mut bodies = BTreeMap::new();
                for (index, item) in items.iter().enumerate() {
                    let _ = write!(
                        rows,
                        "ITEM_{0}_TITLE={1}\nITEM_{0}_BODY_FILE=/tmp/leaf-{0}\n",
                        index + 1,
                        item.title
                    );
                    let _ = bodies.insert(index + 1, item.body.clone());
                }
                let _ = writeln!(rows, "ITEMS_TOTAL={}", items.len());
                let plan =
                    BatchCreatePlan::parse(&rows, "ITEM_1_VERDICT=CREATE\nITEM_2_VERDICT=CREATE\n")
                        .expect("plan");
                let served = forge.serve(IssueTracker::with_open_issues(1));
                let report = forge.run(&served, || {
                    let options = BatchOptions {
                        repo: forge.repo().to_owned(),
                        title_prefix: "[LEAF OF 12]".to_owned(),
                        operator_invoked: true,
                        ..BatchOptions::default()
                    };
                    let gateway = LiveBatchGateway::new(&options).expect("gateway");
                    run_batch(&plan, &bodies, &gateway, &mut |_| {})
                });
                assert_eq!((report.created, report.failed), (2, 0), "{forge:?} {name}");
                let tracker = served.snapshot();
                for (number, leaf) in [(2, &leaves[0]), (3, &leaves[1])] {
                    assert_eq!(&tracker.issues[&number].body, leaf, "{forge:?} {name}");
                }
                served.stub.finish().expect("stub");
            }
        }
        assert!(persist(Some("an approval is not needed"), RUN).is_none());
        assert!(persist(Some(&outputs(Forge::GitHub)[0].1), "a b").is_none());
    }
}
