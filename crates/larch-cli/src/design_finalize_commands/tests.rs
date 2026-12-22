//! Focused state-machine coverage for the migrated design finalization owner.

#[cfg(test)]
mod design_finalize_commands_tests {
    use std::{
        cell::RefCell,
        collections::{BTreeMap, VecDeque},
        ffi::OsString,
        fs,
        path::{Path, PathBuf},
        process::ExitCode,
    };

    use larch_core::write_entry_at;
    use larch_test_support::{
        FAKE_CHILD_PID, FAKE_DAEMON_PID,
        FakeProcess::{self, Live, Recycled, Unanswered},
        FakeProcessHost, fake_registry_entry,
    };

    use super::super::*;
    use crate::design_step0_commands::ChildOutcome;

    fn child(code: i32, stdout: &str, stderr: &str) -> ChildOutcome {
        ChildOutcome {
            code,
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
        }
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn value_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|index| args.get(index + 1))
            .map(String::as_str)
    }

    fn write(path: impl AsRef<Path>, contents: &str) {
        fs::write(path, contents).expect("write fixture");
    }

    #[derive(Default)]
    struct QueueRunner {
        calls: RefCell<Vec<Vec<String>>>,
        environments: RefCell<Vec<Vec<(String, String)>>>,
        replies: RefCell<VecDeque<ChildOutcome>>,
    }

    impl QueueRunner {
        fn new(replies: impl IntoIterator<Item = ChildOutcome>) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                environments: RefCell::new(Vec::new()),
                replies: RefCell::new(replies.into_iter().collect()),
            }
        }
    }

    impl Step0Runner for QueueRunner {
        fn run(
            &self,
            _plugin_root: &Path,
            args: &[String],
            env: &[(String, String)],
            _merge_stderr: bool,
        ) -> ChildOutcome {
            self.calls.borrow_mut().push(args.to_vec());
            self.environments.borrow_mut().push(env.to_vec());
            self.replies
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| child(0, "", ""))
        }
    }

    struct PublishRunner {
        code: i32,
        body: String,
        stderr: String,
        persist: bool,
        calls: RefCell<Vec<Vec<String>>>,
        environments: RefCell<Vec<Vec<(String, String)>>>,
    }

    impl PublishRunner {
        fn new(code: i32, body: &str, stderr: &str, persist: bool) -> Self {
            Self {
                code,
                body: body.to_owned(),
                stderr: stderr.to_owned(),
                persist,
                calls: RefCell::new(Vec::new()),
                environments: RefCell::new(Vec::new()),
            }
        }
    }

    impl Step0Runner for PublishRunner {
        fn run(
            &self,
            _plugin_root: &Path,
            args: &[String],
            env: &[(String, String)],
            _merge_stderr: bool,
        ) -> ChildOutcome {
            self.calls.borrow_mut().push(args.to_vec());
            self.environments.borrow_mut().push(env.to_vec());
            match args.get(1).map(String::as_str) {
                Some("publish") => {
                    let attempt = env
                        .iter()
                        .find(|(key, _)| key == "LARCH_DESIGN_PUBLISH_ATTEMPT_ID")
                        .map_or("", |(_, value)| value);
                    let body = format!("{}PUBLISH_ATTEMPT_ID={attempt}\n", self.body);
                    if self.persist {
                        let root = value_after(args, "--design-tmpdir").expect("design tmpdir");
                        write(Path::new(root).join(".design-publish-result.env"), &body);
                    }
                    child(self.code, &body, &self.stderr)
                }
                Some("render-final-summary") => {
                    let root = value_after(args, "--design-tmpdir").expect("design tmpdir");
                    write(
                        Path::new(root).join("final-summary.md"),
                        "# Final summary\n",
                    );
                    child(0, "", "")
                }
                Some("stage-terminal-state") => child(0, "STAGED=true\n", ""),
                Some("log-publish") => child(0, "PUBLISH_OK=true\nRECOVERY_BRANCH=\n", ""),
                _ => child(0, "", ""),
            }
        }
    }

    fn assert_publish_timing_order_and_binding(runner: &PublishRunner, design: &Path) {
        let calls = runner.calls.borrow();
        let publish_index = calls
            .iter()
            .position(|call| call.get(1).map(String::as_str) == Some("publish"))
            .expect("publish call");
        let timing_index = calls
            .iter()
            .position(|call| call.get(1).map(String::as_str) == Some("mark"))
            .expect("timing mark");
        let summary_index = calls
            .iter()
            .position(|call| call.get(1).map(String::as_str) == Some("render-final-summary"))
            .expect("summary render");
        assert!(publish_index < timing_index && timing_index < summary_index);
        let canonical_design = fs::canonicalize(design).expect("canonical design tmpdir");
        assert_eq!(
            calls[timing_index][3],
            canonical_design
                .join("timing-ledger.tsv")
                .display()
                .to_string()
        );
        assert!(runner.environments.borrow()[timing_index].contains(&(
            "DESIGN_TMPDIR".to_owned(),
            canonical_design.display().to_string()
        )));
    }

    fn assert_queue_timing_binding(runner: &QueueRunner, design: &Path) {
        let timing_index = runner
            .calls
            .borrow()
            .iter()
            .position(|call| call.first().map(String::as_str) == Some("timing"))
            .expect("timing mark");
        let canonical_design = fs::canonicalize(design).expect("canonical design tmpdir");
        assert!(runner.environments.borrow()[timing_index].contains(&(
            "DESIGN_TMPDIR".to_owned(),
            canonical_design.display().to_string()
        )));
    }

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let sandbox = tempfile::tempdir().expect("sandbox");
        let design = sandbox.path().join("design");
        let plugin = sandbox.path().join("plugin");
        fs::create_dir_all(&design).expect("design directory");
        fs::create_dir_all(&plugin).expect("plugin directory");
        (sandbox, design, plugin)
    }

    fn wrapper_args(
        sandbox: &Path,
        design: &Path,
        plugin: &Path,
        session_id: &str,
        claude_pid: &str,
    ) -> Vec<OsString> {
        let source = sandbox.join("session.env");
        write(
            &source,
            &format!(
                "DESIGN_TMPDIR={}\nISSUE_NUMBER=8586\nSESSION_ID={session_id}\nREPO=acme/repo\n",
                design.display()
            ),
        );
        [
            "--session-env-path".into(),
            source.into_os_string(),
            "--plugin-root".into(),
            plugin.as_os_str().to_owned(),
            "--claude-pid".into(),
            claude_pid.into(),
        ]
        .into()
    }

    fn status(values: &[(&str, &str)]) -> BTreeMap<String, String> {
        values
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn context(session_id: &str, repo: &str) -> StepCtx {
        StepCtx {
            issue: "8586".to_owned(),
            session_id: session_id.to_owned(),
            repo: repo.to_owned(),
            claude_pid: "123".to_owned(),
            standalone_heavy_failed: String::new(),
        }
    }

    fn failure_status() -> BTreeMap<String, String> {
        status(&[
            ("LATEST_PHASE", "rename"),
            ("PLAN_WRITE_OK", "true"),
            ("PUBLISH_OK", "false"),
            ("RENAMED", "false"),
            ("LOG_PUBLISH_ATTEMPTED", "true"),
            ("LOG_PUBLISH_COMPLETED", "false"),
            ("PR_URL", "https://example.test/pr/1"),
        ])
    }

    #[test]
    fn plan_composition_helpers_cover_headers_trailers_and_acceptance() {
        let (_sandbox, design, _plugin) = fixture();
        assert_eq!(
            split_plan_body_and_trailers(strings(&["one\n", "two\n"])).1,
            [] as [std::string::String; 0]
        );
        let (body, trailers) =
            split_plan_body_and_trailers(strings(&["## Plan\n", "Body.\n", "diff_lines: 7\n"]));
        assert_eq!(body, strings(&["## Plan\n", "Body.\n"]));
        assert_eq!(trailers, strings(&["diff_lines: 7\n"]));
        assert_eq!(
            strip_leading_plan_header(&strings(&["\n", "## Plan  \r\n", "\n", "Body\n"])),
            strings(&["Body\n"])
        );
        assert!(digits("123") && !digits("") && !digits("12x"));

        let optional = design.join(".gate-b-optional-trailer-keys.values");
        write(
            &optional,
            "diff_added=10\ndiff_deleted=no\nmechanical_churn=true\nmechanical_churn=maybe\noversize_override=operator\nunknown=value\n",
        );
        assert_eq!(optional_trailer_lines(&optional).len(), 3);
        assert_eq!(
            optional_trailer_lines(&design.join("missing")),
            [] as [std::string::String; 0]
        );
        let (peeled_body, peeled) = peel_optional_trailers(strings(&[
            "Body\n",
            "diff_added: 2\n",
            "mechanical_churn: false",
            "\n",
        ]));
        assert_eq!(peeled_body, strings(&["Body\n"]));
        assert_eq!(peeled.len(), 2);

        assert_eq!(
            trailers_from_sidecars(&design, strings(&["Body\n"])).1,
            [] as [std::string::String; 0]
        );
        write(design.join("diff-lines.txt"), "not-a-number\n");
        assert_eq!(
            trailers_from_sidecars(&design, strings(&["Body\n"])).1,
            [] as [std::string::String; 0]
        );
        write(design.join("diff-lines.txt"), "42\n");
        assert_eq!(
            trailers_from_sidecars(&design, strings(&["Body\n"]))
                .1
                .last()
                .map(String::as_str),
            Some("diff_lines: 42\n")
        );
        assert_eq!(
            heading_level("### Testing strategy\n", Some("testing STRATEGY")),
            Some(3)
        );
        assert_eq!(heading_level("###No space", None), None);
        assert_eq!(
            heading_level("### Different", Some("Testing strategy")),
            None
        );
        assert!(
            acceptance_section(&strings(&[
                "### Testing strategy\n",
                "\n",
                "- Run the focused suite.\n",
                "### Next\n",
            ]))
            .contains("Run the focused suite")
        );
        assert_eq!(
            acceptance_section(&strings(&["### Testing strategy\n", "### Next\n"])),
            acceptance_section(&strings(&["Body\n"]))
        );

        auto_compose_plan_md(&design);
        write(design.join("plan.txt"), "");
        auto_compose_plan_md(&design);
        assert!(!design.join("composed-plan.md").exists());
        write(
            design.join("plan.txt"),
            "## Plan\n\n### Testing strategy\n\n- Run it.\n\n### Files\n\nBody.\n",
        );
        auto_compose_plan_md(&design);
        let composed = fs::read_to_string(design.join("composed-plan.md")).expect("composition");
        assert!(composed.contains("## Acceptance\n\n- Run it."));
        assert!(composed.ends_with("diff_lines: 42\n"));
        write(design.join("plan.txt"), "replacement\n");
        auto_compose_plan_md(&design);
        assert_eq!(
            fs::read_to_string(design.join("composed-plan.md")).unwrap(),
            composed
        );
        recompose_plan_md(&design);
        assert!(
            fs::read_to_string(design.join("composed-plan.md"))
                .unwrap()
                .contains("replacement")
        );
    }

    #[test]
    fn status_publish_and_tail_helpers_reject_unsafe_inputs() {
        let (_sandbox, design, _plugin) = fixture();
        assert!(validate_tmpdir(design.to_str().unwrap()).is_ok());
        assert!(validate_tmpdir(design.join("missing").to_str().unwrap()).is_err());
        assert_eq!(
            validate_step5c_adapter_tmpdir("").expect_err("missing adapter tmpdir"),
            (1, "design-step5c.sh: DESIGN_TMPDIR required".to_owned())
        );
        let dotted = design.join("..").join("design");
        let (code, message) = validate_step5c_adapter_tmpdir(dotted.to_str().unwrap())
            .expect_err("dotted adapter tmpdir");
        assert_eq!(code, 2);
        assert_eq!(
            message,
            "design-tmpdir: path must not contain '.' or '..' segments"
        );
        let rows = read_env_rows(
            "PLAN_WRITE_OK=true\r\nPUBLISH_OK=true\nUNKNOWN=no\nPUBLISH_OK=false\n",
            STEP5C_STATUS_ALLOW,
        );
        assert_eq!(get(&env_map(&rows), "PUBLISH_OK"), "false");
        assert_eq!(get(&env_map(&rows), "MISSING"), "");
        let status_path = design.join("status.env");
        write_status(&status_path, &[("PLAN_WRITE_OK".into(), "true".into())]).unwrap();
        assert!(read_env_file(&status_path, STEP5C_STATUS_ALLOW).is_some());
        assert!(read_env_file(&design.join("missing"), STEP5C_STATUS_ALLOW).is_none());

        let mut ctx = context("run-1", "acme/repo");
        ctx.standalone_heavy_failed = "false".into();
        let values = status(&[
            ("PLAN_WRITE_OK", "true"),
            ("PUBLISH_OK", "true"),
            ("VALIDATE_STATUS", "ok"),
        ]);
        assert!(
            early_status_rows(&ctx, "5", true, "", "", false, &values)
                .contains(&("VALIDATE_STATUS".into(), "ok".into()))
        );
        assert!(
            final_status_rows(&ctx, 0, false, true, &values)
                .contains(&("CLEANUP_ELIGIBLE".into(), "true".into()))
        );

        let result = design.join(".design-publish-result.env");
        write(
            &result,
            "PLAN_WRITE_OK=true\nPUBLISH_OK=true\nPUBLISH_ATTEMPT_ID=right\n",
        );
        let (primary, fallback) =
            safe_publish_values(&design, 0, "PUBLISH_OK=false\n", Some("right")).unwrap();
        assert!(!fallback && get(&primary, "PUBLISH_OK") == "true");
        assert!(safe_publish_values(&design, 0, "", Some("wrong")).is_err());
        let (fallback_values, fallback) =
            safe_publish_values(&design, 3, "PLAN_WRITE_OK=false\n", None).unwrap();
        assert!(fallback && get(&fallback_values, "PLAN_WRITE_OK") == "false");
        invalidate_publish_result(&design).unwrap();
        fs::create_dir(&result).unwrap();
        assert!(invalidate_publish_result(&design).is_err());
        fs::remove_dir(&result).unwrap();

        assert_eq!(
            bounded_tail(&"x".repeat(TAIL_BYTE_CAP + 11)).len(),
            TAIL_BYTE_CAP
        );
        assert_eq!(
            copy_tail(&design, "tail.log", "tail contents"),
            "tail contents"
        );
        assert_eq!(phase_tail(&design, "tail.log"), "tail contents");
        assert_eq!(phase_tail(&design, "absent.log"), "");
    }

    #[test]
    fn step5c_adapter_validates_controls_and_fingerprint_tokens() {
        assert_eq!(
            parse_step5c_adapter_args(&[
                "--bgjob-child".into(),
                "--session-env-path".into(),
                "source.env".into(),
            ])
            .expect_err("mid-argv child control"),
            "adapter child controls must be one terminal suffix"
        );
        assert_eq!(
            parse_step5c_adapter_args(&["--fresh-attempt".into(), "--fresh-attempt".into(),])
                .expect_err("duplicate fresh attempt"),
            "duplicate --fresh-attempt"
        );
        let child = parse_step5c_adapter_args(&[
            "--skip-validate".into(),
            "--bgjob-child".into(),
            "--merge-result-env".into(),
            "/tmp/result.env".into(),
        ])
        .expect("terminal child suffix");
        assert!(child.bgjob_child);
        assert_eq!(child.merge_result_env, "/tmp/result.env");
        assert_eq!(child.public_args, [OsString::from("--skip-validate")]);
        let control_shaped_path = parse_step5c_adapter_args(&[
            "--bgjob-child".into(),
            "--merge-result-env".into(),
            "--bgjob-child".into(),
        ])
        .expect("control-shaped merge path");
        assert!(control_shaped_path.bgjob_child);
        assert_eq!(control_shaped_path.merge_result_env, "--bgjob-child");

        let after_separator = parse_step5c_adapter_args(&["--".into(), "--fresh-attempt".into()])
            .expect("public fresh-attempt token");
        assert!(!after_separator.fresh_attempt);
        assert_eq!(
            after_separator.public_args,
            [OsString::from("--"), OsString::from("--fresh-attempt")]
        );

        let (_sandbox, design, _plugin) = fixture();
        assert_eq!(step5c_input_fingerprint(&design), "source-absent");
        write(design.join(".step3-review-result.env"), "review-result\n");
        assert_eq!(
            step5c_input_fingerprint(&design),
            larch_core::hex_lower(&Sha256::digest(b"review-result\n"))
        );
        assert_eq!(
            step5c_input_fingerprint_with(&design, |_| {
                Err(std::io::Error::other("injected read failure"))
            }),
            "compute-failed"
        );
    }

    #[test]
    fn step5c_parent_resolves_session_and_launches_typed_child() {
        let (sandbox, design, plugin) = fixture();
        let args = wrapper_args(sandbox.path(), &design, &plugin, "run-1", "123");
        let resolved = format!(
            "export DESIGN_TMPDIR={}\nexport ISSUE_NUMBER=8586\nexport SESSION_ID=run-1\nexport REPO=acme/repo\n",
            design.display()
        );
        let runner = QueueRunner::new([
            child(0, &resolved, ""),
            child(0, "BGJOB_STATUS=STARTED STEP=design-step5c PGID=9\n", ""),
        ]);
        assert_eq!(step5c_adapter_with(&args, &runner), ExitCode::SUCCESS);
        let calls = runner.calls.borrow();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0][..3], ["bgjob", "adapt", "--resolve-session-env"]);
        let adapt = &calls[1];
        assert_eq!(value_after(adapt, "--step"), Some("design-step5c"));
        assert_eq!(value_after(adapt, "--budget-s"), Some("21600"));
        assert_eq!(
            value_after(adapt, "--input-fingerprint"),
            Some("source-absent")
        );
        let separator = adapt
            .iter()
            .position(|value| value == "--")
            .expect("separator");
        assert_eq!(
            adapt[separator + 1],
            entrypoint(&plugin).display().to_string()
        );
        assert_eq!(&adapt[separator + 2..separator + 4], ["design", "step5c"]);
        assert!(!adapt.iter().any(|value| value == "--fresh-attempt"));
        drop(calls);

        write(design.join(".step3-review-result.env"), "review-result\n");
        let expected = larch_core::hex_lower(&Sha256::digest(b"review-result\n"));
        let runner = QueueRunner::new([
            child(0, &resolved, ""),
            child(0, "BGJOB_STATUS=STARTED STEP=design-step5c PGID=10\n", ""),
        ]);
        let mut fresh_args = vec![OsString::from("--fresh-attempt")];
        fresh_args.extend(args);
        assert_eq!(step5c_adapter_with(&fresh_args, &runner), ExitCode::SUCCESS);
        let calls = runner.calls.borrow();
        let adapt = &calls[1];
        assert!(
            adapt
                .iter()
                .any(|value| value == "--replace-completed-result")
        );
        assert_eq!(
            value_after(adapt, "--input-fingerprint"),
            Some(expected.as_str())
        );
    }

    #[test]
    fn step5c_child_merge_requires_and_copies_the_status_contract() {
        let (_sandbox, design, _plugin) = fixture();
        let merge = design.join("merge.env");
        write(&merge, "");
        write(
            design.join(".design-step5c-status.env"),
            "PUBLISH_RC=0\nPLAN_WRITE_OK=true\nPUBLISH_OK=true\nVALIDATE_STATUS=ok\nFINAL_SUMMARY_PATH=/tmp/final-summary.md\nCLEANUP_ELIGIBLE=true\n",
        );
        publish_step5c_merge_env(&design, &merge).expect("merge status");
        let body = fs::read_to_string(&merge).expect("merge body");
        assert!(body.contains("PUBLISH_RC=0\n"));
        assert!(body.contains("CLEANUP_ELIGIBLE=true\n"));

        write(
            design.join(".design-step5c-status.env"),
            "PUBLISH_RC=0\nPLAN_WRITE_OK=true\n",
        );
        assert!(publish_step5c_merge_env(&design, &merge).is_err());
    }

    #[test]
    fn step5c_child_suffix_runs_the_core_and_publishes_its_status() {
        let (sandbox, design, plugin) = fixture();
        let merge = design.join("merge.env");
        write(&merge, "");
        let mut args = wrapper_args(sandbox.path(), &design, &plugin, "run-1", "123");
        args.extend([
            OsString::from("--bgjob-child"),
            OsString::from("--merge-result-env"),
            merge.as_os_str().to_owned(),
        ]);
        let resolved = format!(
            "export DESIGN_TMPDIR={}\nexport ISSUE_NUMBER=8586\nexport SESSION_ID=run-1\nexport REPO=acme/repo\n",
            design.display()
        );
        let runner = QueueRunner::new([child(0, &resolved, "")]);

        assert_eq!(step5c_adapter_with(&args, &runner), ExitCode::from(1));
        assert_eq!(runner.calls.borrow().len(), 1);
        let body = fs::read_to_string(&merge).expect("child merge body");
        assert!(body.contains("PUBLISH_RC=not-run\n"));
        assert!(body.contains("PLAN_WRITE_OK=\n"));
        assert!(body.contains("PUBLISH_OK=\n"));
        assert!(body.contains("CLEANUP_ELIGIBLE=false\n"));
    }

    #[test]
    fn step5c_core_without_design_tmpdir_exits_one() {
        let (_sandbox, _design, plugin) = fixture();
        let env = Env::from([(
            "CLAUDE_PLUGIN_ROOT".to_owned(),
            plugin.display().to_string(),
        )]);

        assert_eq!(
            step5c_core_with(&[], &QueueRunner::default(), Some(&env)),
            ExitCode::from(1)
        );
    }

    #[test]
    fn failure_detail_helpers_cover_diagnostics_and_staging() {
        let (_sandbox, design, plugin) = fixture();
        write(
            design.join("design-publish-rename.stderr.log"),
            "rename failed\n",
        );
        write(
            design.join("design-publish-log.stderr.log"),
            "log publish failed ghp_abcdefghijklmnopqrstuvwxyz0123456789\nsecond line ignored\n",
        );
        let mut result = failure_status();
        assert!(record_log_publish_failure_detail(&design, &result).is_none());
        assert!(!design.join("execution-issues.md").exists());
        result.insert("LATEST_PHASE".to_owned(), "log-publish-failed".to_owned());
        assert_eq!(
            record_log_publish_failure_detail(&design, &result).as_deref(),
            Some("log publish failed <REDACTED-TOKEN>")
        );
        let issues = fs::read_to_string(design.join("execution-issues.md")).unwrap();
        assert!(issues.contains("log publish failed <REDACTED-TOKEN>"));
        assert!(!issues.contains("second line ignored"));
        assert!(!issues.contains("ghp_"));
        write(
            design.join("design-publish-log.stderr.log"),
            &format!("{}\n", "x".repeat(LOG_PUBLISH_DETAIL_CHAR_CAP + 1)),
        );
        assert!(
            record_log_publish_failure_detail(&design, &result)
                .expect("bounded detail")
                .ends_with(" [truncated]")
        );
        render_publish_failure_detail(
            &design,
            5,
            "exception",
            &result,
            "publish stdout",
            "Traceback: Error: publish exploded",
        )
        .unwrap();
        let detail = fs::read_to_string(design.join("design-publish-tail.failure.log")).unwrap();
        assert!(detail.contains("traceback=") && detail.contains("[rename_stderr]"));

        for staged in [child(0, "STAGED=false\n", ""), child(9, "", "stage stderr")] {
            let runner = QueueRunner::new([staged]);
            stage_failed_publish_tail(&runner, &plugin, &design, 5, &result);
            assert_eq!(runner.calls.borrow().len(), 2);
        }
        assert!(publish_evidence_present(
            &design,
            "PR_URL=https://example.test/pr/1\n"
        ));
        assert!(!publish_evidence_present(&design, "unrelated\n"));
        write(
            design.join(".design-publish-result.env"),
            "RECOVERY_BRANCH=recovery\n",
        );
        assert!(publish_evidence_present(&design, ""));
        fs::remove_file(design.join(".design-publish-result.env")).unwrap();
    }

    #[test]
    fn failure_summary_helpers_cover_publication_and_confinement() {
        let (_sandbox, design, plugin) = fixture();
        let result = failure_status();
        let empty_ctx = context("", "");
        assert!(!try_central_failed_summary(
            &QueueRunner::default(),
            &plugin,
            &design,
            &empty_ctx,
            ""
        ));
        let ctx = context("run-1", "acme/repo");
        write(design.join("final-summary.md"), "summary\n");
        assert!(try_central_failed_summary(
            &QueueRunner::new([
                child(0, "PUBLISH_OK=true\nRECOVERY_BRANCH=\n", ""),
                child(0, "", ""),
            ]),
            &plugin,
            &design,
            &ctx,
            ""
        ));
        assert!(!try_central_failed_summary(
            &QueueRunner::new([child(1, "PUBLISH_OK=false\n", "")]),
            &plugin,
            &design,
            &ctx,
            ""
        ));

        let nested = design.join("nested");
        fs::create_dir(&nested).unwrap();
        assert!(confined_summary_path(&nested.join("summary.md"), &design).is_some());
        assert!(
            confined_summary_path(&design.parent().unwrap().join("outside.md"), &design).is_none()
        );
        let summary = design.join("final-summary.md");
        let alternate = nested.join("summary.md");
        write(&summary, "stale\n");
        write(&alternate, "stale alternate\n");
        assert!(!render_summary(
            &QueueRunner::new([child(1, "", "render failed")]),
            &plugin,
            &design,
            &ctx,
            "failed-publish-tail",
            &alternate,
        ));
        assert!(!summary.exists() && !alternate.exists());
        assert!(render_summary(
            &QueueRunner::new([child(0, "", "")]),
            &plugin,
            &design,
            &ctx,
            "approved",
            &summary,
        ));
        let status_path = design.join(".design-step5c-status.env");
        write_status(&status_path, &[("PLAN_WRITE_OK".into(), "true".into())]).unwrap();
        emit_summary(&design, &summary, &status_path);
        write(&summary, "ready\n");
        emit_summary(&design, &summary, &status_path);
        let rows = env_map(&read_env_file(&status_path, STEP5C_STATUS_ALLOW).unwrap());
        assert_eq!(get(&rows, "FINAL_SUMMARY_READY"), "true");
        failed_publish_finish(
            &PublishRunner::new(2, "", "", false),
            &plugin,
            &design,
            &empty_ctx,
            2,
            "",
            &result,
        );
    }

    #[test]
    fn step5c_error_and_fallback_paths_preserve_status_contract() {
        let (sandbox, design, plugin) = fixture();
        assert_eq!(
            step5c_with(&["--session-env-path".into()], &QueueRunner::default()),
            ExitCode::from(2)
        );
        let args = wrapper_args(sandbox.path(), &design, &plugin, "", "123");
        assert_eq!(
            step5c_with(&args, &QueueRunner::default()),
            ExitCode::from(1)
        );
        fs::create_dir_all(design.join(".completed")).unwrap();
        write(design.join(".completed/step-5b"), "");
        write(design.join(".pause-requested"), "");
        assert_eq!(
            step5c_with(&args, &QueueRunner::new([child(3, "pause\n", "paused\n")])),
            ExitCode::from(3)
        );
        fs::remove_file(design.join(".pause-requested")).unwrap();

        fs::create_dir(design.join(".design-publish-result.env")).unwrap();
        assert_eq!(
            step5c_with(&args, &PublishRunner::new(0, "", "", false)),
            ExitCode::from(1)
        );
        fs::remove_dir(design.join(".design-publish-result.env")).unwrap();
        for code in [2, 9] {
            assert_eq!(
                step5c_with(
                    &args,
                    &PublishRunner::new(code, "", "publish failed", false)
                ),
                ExitCode::from(1)
            );
        }

        let rc3 = PublishRunner::new(3, "PLAN_WRITE_OK=true\nPUBLISH_OK=true\n", "", false);
        assert_eq!(step5c_with(&args, &rc3), ExitCode::SUCCESS);
        assert_publish_timing_order_and_binding(&rc3, &design);
        let rows = env_map(
            &read_env_file(
                &design.join(".design-step5c-status.env"),
                STEP5C_STATUS_ALLOW,
            )
            .unwrap(),
        );
        assert_eq!(get(&rows, "PUBLISH_STDOUT_FALLBACK"), "true");
        let rc5 = PublishRunner::new(
            5,
            "PLAN_WRITE_OK=false\nPUBLISH_OK=false\nPUBLISH_RC_SOURCE=\n",
            "Traceback: Error: tail failed",
            false,
        );
        assert_eq!(step5c_with(&args, &rc5), ExitCode::from(1));
        assert!(
            fs::read_to_string(design.join("design-publish-tail.failure.log"))
                .unwrap()
                .contains("rc_source=exception")
        );
        assert_eq!(
            step5c_with(
                &args,
                &PublishRunner::new(
                    4,
                    "PLAN_WRITE_OK=false\nPUBLISH_OK=false\nPUBLISH_REFUSE_REASON=unexpected\n",
                    "",
                    false,
                )
            ),
            ExitCode::SUCCESS
        );
        assert_eq!(
            step5c_with(
                &args,
                &PublishRunner::new(0, "PLAN_WRITE_OK=true\nPUBLISH_OK=true\n", "", true)
            ),
            ExitCode::SUCCESS
        );
    }

    #[test]
    fn step6_drops_the_row_only_of_a_job_proven_gone() {
        let in_flight = |processes: &[(i32, FakeProcess)]| {
            let (_sandbox, design, _plugin) = fixture();
            let entry = fake_registry_entry(&design, "run-1", STEP5C_STEP);
            let row = write_entry_at(&entry, Some(&design.join("registry"))).unwrap();
            let host = FakeProcessHost::new(processes);
            (entry_in_flight(&host, &row, &entry), row.exists())
        };
        let (daemon, child) = (FAKE_DAEMON_PID, FAKE_CHILD_PID);
        for processes in [
            vec![(daemon, Unanswered), (child, Unanswered)],
            vec![(daemon, Unanswered)],
            vec![(child, Unanswered)],
            vec![(daemon, Live), (child, Live)],
        ] {
            assert_eq!(in_flight(&processes), (true, true), "{processes:?}");
        }
        for processes in [vec![], vec![(daemon, Recycled), (child, Recycled)]] {
            assert_eq!(in_flight(&processes), (false, false), "{processes:?}");
        }
    }

    #[test]
    fn step6_helpers_cover_pause_preservation_and_prelude() {
        let (sandbox, design, plugin) = fixture();
        let ctx = context("run-1", "acme/repo");
        assert_eq!(
            value_after(&pause_args(&design, &ctx), "--repo"),
            Some("acme/repo")
        );
        assert!(!step6_in_flight(None) && !step6_in_flight(Some(&design)));
        assert_eq!(
            pause_if_requested(&QueueRunner::default(), &plugin, Some(&design), &ctx),
            None
        );
        write(design.join(".pause-requested"), "");
        assert_eq!(
            pause_if_requested(
                &QueueRunner::new([child(4, "pause\n", "pause stderr\n")]),
                &plugin,
                Some(&design),
                &ctx,
            ),
            Some(4)
        );
        fs::remove_file(design.join(".pause-requested")).unwrap();

        for (values, expected) in [
            (status(&[("PLAN_WRITE_OK", "false")]), "plan write"),
            (
                status(&[
                    ("PLAN_WRITE_OK", "true"),
                    ("STANDALONE_HEAVY_FAILED", "true"),
                ]),
                "standalone heavy",
            ),
            (
                status(&[
                    ("PLAN_WRITE_OK", "true"),
                    ("SESSION_ID", "run"),
                    ("PUBLISH_OK", "false"),
                ]),
                "publish did not",
            ),
            (
                status(&[("PLAN_WRITE_OK", "true"), ("CLEANUP_ELIGIBLE", "false")]),
                "cleanup not eligible",
            ),
        ] {
            assert!(preservation_message(&values).unwrap().contains(expected));
        }
        assert!(
            preservation_message(&status(&[
                ("PLAN_WRITE_OK", "true"),
                ("PUBLISH_OK", "true"),
                ("CLEANUP_ELIGIBLE", "true"),
            ]))
            .is_none()
        );
        assert!(matches!(
            step6_request(&["--claude-pid".into()], "design-step6-test.sh"),
            Err(code) if code == ExitCode::from(2)
        ));

        let args = wrapper_args(sandbox.path(), &design, &plugin, "run-1", "123");
        write(
            design.join(".design-step5c-status.env"),
            "PLAN_WRITE_OK=false\nPUBLISH_OK=false\nSESSION_ID=run-1\nCLEANUP_ELIGIBLE=false\n",
        );
        assert_eq!(
            step6_prelude_with(&args, &QueueRunner::default()),
            ExitCode::SUCCESS
        );
        assert_eq!(
            step6_cleanup_with(&args, &QueueRunner::default()),
            ExitCode::SUCCESS
        );
        write(
            design.join(".design-step5c-status.env"),
            "PLAN_WRITE_OK=true\nPUBLISH_OK=true\nSESSION_ID=run-1\nCLEANUP_ELIGIBLE=true\n",
        );
        let timing = QueueRunner::default();
        assert_eq!(step6_prelude_with(&args, &timing), ExitCode::SUCCESS);
        assert!(design.join(".completed/step-5d").is_file());
        assert_queue_timing_binding(&timing, &design);
        let invalid_pid = wrapper_args(sandbox.path(), &design, &plugin, "run-1", "bad-pid");
        assert_eq!(
            step6_cleanup_with(&invalid_pid, &QueueRunner::default()),
            ExitCode::from(2)
        );
    }
}
