//! Rust owners for the three `/implement` Step 8 ship-routing commands.
//!
//! These commands own durable input reconstruction, initial state, the bgjob
//! adapter, and post-OOS checkpoint bookkeeping. Rust owns ship, merge, and
//! finalization. Rust subprocesses enter through the verified bootstrap.

use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use larch_core::{
    DuplicatePolicy, KvDocument, ParseOptions, ProcessOutput, ShipState, ndjson_filed_evidence,
    private_atomic_write, read_universal_newlines, report::RunLogCorpus, state_file_has_kv,
    validate_run_id, validate_ship_result_env,
};

use crate::{
    argparse_compat::{ParsedCommandLine, parse_required_with_help},
    implement_child_seam::resolve_plugin_root,
    implement_commands::expected_tmpdir_basename_prefix,
    implement_dispatch_commands::{
        delegate_verified_larch, opt_string, parse_command_with_tmpdir, rehydrate_session,
        run_bgjob_adapt, safe_merge_env, tmpdir_from_env, unlink_safe,
    },
    tracking_issue_commands::adoption_sentinel_identity,
};

const SEED_PROGRAM: &str = "cli.py implement step-8-seed-initial";
const SEED_USAGE: &str = concat!(
    "usage: cli.py implement step-8-seed-initial [-h] [--merge MERGE]\n",
    "                                            [--draft DRAFT]\n",
    "                                            [--no-admin-fallback NO_ADMIN_FALLBACK]\n",
    "                                            [--no-logs-commit NO_LOGS_COMMIT]\n",
    "                                            [--manifest-path MANIFEST_PATH]\n",
    "                                            [--tool-label TOOL_LABEL]\n",
    "                                            [--stall-tracking STALL_TRACKING]\n",
    "                                            [--stall-step STALL_STEP]\n",
    "                                            [--bail-reason BAIL_REASON]\n",
    "                                            [--bail-failure-detail-log BAIL_FAILURE_DETAIL_LOG]",
);
const SEED_HELP: &str = concat!(
    "usage: cli.py implement step-8-seed-initial [-h] [--merge MERGE]\n",
    "                                            [--draft DRAFT]\n",
    "                                            [--no-admin-fallback NO_ADMIN_FALLBACK]\n",
    "                                            [--no-logs-commit NO_LOGS_COMMIT]\n",
    "                                            [--manifest-path MANIFEST_PATH]\n",
    "                                            [--tool-label TOOL_LABEL]\n",
    "                                            [--stall-tracking STALL_TRACKING]\n",
    "                                            [--stall-step STALL_STEP]\n",
    "                                            [--bail-reason BAIL_REASON]\n",
    "                                            [--bail-failure-detail-log BAIL_FAILURE_DETAIL_LOG]\n",
    "\n",
    "options:\n",
    "  -h, --help            show this help message and exit\n",
    "  --merge MERGE\n",
    "  --draft DRAFT\n",
    "  --no-admin-fallback NO_ADMIN_FALLBACK\n",
    "  --no-logs-commit NO_LOGS_COMMIT\n",
    "  --manifest-path MANIFEST_PATH\n",
    "  --tool-label TOOL_LABEL\n",
    "  --stall-tracking STALL_TRACKING\n",
    "  --stall-step STALL_STEP\n",
    "  --bail-reason BAIL_REASON\n",
    "  --bail-failure-detail-log BAIL_FAILURE_DETAIL_LOG",
);
const SHIP_PROGRAM: &str = "cli.py implement step-8-ship";
const SHIP_USAGE: &str = concat!(
    "usage: cli.py implement step-8-ship [-h] [--bgjob-child]\n",
    "                                    [--merge-result-env MERGE_RESULT_ENV]",
);
const SHIP_HELP: &str = concat!(
    "usage: cli.py implement step-8-ship [-h] [--bgjob-child]\n",
    "                                    [--merge-result-env MERGE_RESULT_ENV]\n",
    "\n",
    "options:\n",
    "  -h, --help            show this help message and exit\n",
    "  --bgjob-child\n",
    "  --merge-result-env MERGE_RESULT_ENV",
);
const OOS_PROGRAM: &str = "cli.py implement step-8-oos-checkpoint";
const OOS_USAGE: &str = "usage: cli.py implement step-8-oos-checkpoint [-h]";
const OOS_HELP: &str = "usage: cli.py implement step-8-oos-checkpoint [-h]\n\noptions:\n  -h, --help  show this help message and exit";
const SHIP_STEP: &str = "implement-step8-ship";
const SHIP_BUDGET_SECONDS: u32 = 21_600;
const SEED_OPTIONS: [&str; 10] = [
    "--merge",
    "--draft",
    "--no-admin-fallback",
    "--no-logs-commit",
    "--manifest-path",
    "--tool-label",
    "--stall-tracking",
    "--stall-step",
    "--bail-reason",
    "--bail-failure-detail-log",
];
/// Reconstruct and invoke the canonical create-if-absent ship-state seed.
pub fn step8_seed_initial(arguments: &[OsString]) -> ExitCode {
    let (parsed, tmpdir) = match parse_command_with_tmpdir(
        arguments,
        SEED_PROGRAM,
        SEED_USAGE,
        SEED_HELP,
        &SEED_OPTIONS,
        &[],
        &[],
    ) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let state_file = tmpdir.join("ship-pr-state.sh");
    if state_file_has_kv(&state_file) {
        eprintln!(
            "step-8-seed-initial: initial ship state is create-if-absent only; refusing to re-seed non-empty ship-pr-state.sh"
        );
        return ExitCode::from(2);
    }
    let durable = match resolve_seed_durable(&tmpdir) {
        Ok(durable) => durable,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let argv = seed_initial_argv(&tmpdir, state_file, &parsed, &durable);
    crate::ship_commands::seed_initial_state(&argv[2..])
}

struct SeedDurable {
    bootstrap: PathBuf,
    seed: PathBuf,
    session: PathBuf,
    branch: String,
    issue: String,
    run_id: String,
    repo: String,
    mapped_tool: String,
}

fn resolve_seed_durable(tmpdir: &Path) -> Result<SeedDurable, &'static str> {
    let bootstrap = tmpdir.join("bootstrap-routing.env");
    let seed = tmpdir.join("ship-seed-input.env");
    let session = tmpdir.join("session-env.sh");
    let parent = tmpdir.join("parent-issue.md");
    let sentinel = adoption_sentinel_identity(&parent);
    let branch = first_nonempty([
        read_first(&bootstrap, "BRANCH_NAME"),
        read_first(&parent, "BRANCH_NAME"),
        String::new(),
    ]);
    let issue = first_nonempty([
        read_first(&bootstrap, "ISSUE_NUMBER"),
        read_first(&parent, "ISSUE_NUMBER"),
        sentinel.as_ref().map_or_default(|row| row.0.clone()),
    ]);
    let run_id = first_nonempty([
        read_first(&bootstrap, "RUN_ID"),
        read_first(&session, "LARCH_RUN_ID"),
        read_first(&parent, "RUN_ID"),
        sentinel.as_ref().map_or_default(|row| row.1.clone()),
    ]);
    let repo = first_nonempty([read_first(&bootstrap, "REPO"), read_first(&session, "REPO")]);
    validate_seed_identity(&branch, &issue, &run_id, &repo)?;
    let mapped_tool = match read_first(&bootstrap, "coder").as_str() {
        "codex" => "Codex",
        "cursor" => "Cursor",
        "" => "",
        _ => "claude",
    }
    .to_owned();
    Ok(SeedDurable {
        bootstrap,
        seed,
        session,
        branch,
        issue,
        run_id,
        repo,
        mapped_tool,
    })
}

fn validate_seed_identity(
    branch: &str,
    issue: &str,
    run_id: &str,
    repo: &str,
) -> Result<(), &'static str> {
    if branch.is_empty() {
        return Err("step-8-seed-initial: BRANCH_NAME is required but missing from durable inputs");
    }
    if issue.is_empty() || !issue.chars().all(|character| character.is_ascii_digit()) {
        return Err("step-8-seed-initial: ISSUE_NUMBER must be a non-empty digit value");
    }
    if run_id.is_empty() {
        return Err("step-8-seed-initial: RUN_ID is required but missing from durable inputs");
    }
    if repo.is_empty() {
        return Err("step-8-seed-initial: REPO is required but missing from durable inputs");
    }
    Ok(())
}

fn seed_initial_argv(
    tmpdir: &Path,
    state_file: PathBuf,
    parsed: &ParsedCommandLine,
    durable: &SeedDurable,
) -> Vec<OsString> {
    let value = |flag: &str| opt_string(parsed.value(flag));
    vec![
        "ship".into(),
        "seed-initial-state".into(),
        "--tmpdir".into(),
        tmpdir.as_os_str().into(),
        "--state-file".into(),
        state_file.into_os_string(),
        "--branch".into(),
        durable.branch.clone().into(),
        "--issue".into(),
        durable.issue.clone().into(),
        "--repo".into(),
        durable.repo.clone().into(),
        "--run-id".into(),
        durable.run_id.clone().into(),
        "--manifest-path".into(),
        first_nonempty([
            value("--manifest-path"),
            read_first(&durable.seed, "MANIFEST_PATH"),
        ])
        .into(),
        "--tool-label".into(),
        first_nonempty([
            value("--tool-label"),
            read_first(&durable.seed, "TOOL_LABEL"),
            durable.mapped_tool.clone(),
            "claude".to_owned(),
        ])
        .into(),
        "--merge".into(),
        seed_option(parsed, "--merge", &durable.seed, "MERGE").into(),
        "--draft".into(),
        seed_option(parsed, "--draft", &durable.seed, "DRAFT").into(),
        "--forked".into(),
        first_nonempty([
            read_first(&durable.seed, "FORKED_TARGET"),
            read_first(&durable.session, "FORKED_TARGET"),
            "false".into(),
        ])
        .into(),
        "--repo-unavailable".into(),
        first_nonempty([
            read_first(&durable.bootstrap, "REPO_UNAVAILABLE"),
            read_first(&durable.session, "REPO_UNAVAILABLE"),
            "false".into(),
        ])
        .into(),
        "--deferred".into(),
        first_nonempty([
            read_first(&durable.bootstrap, "DEFERRED"),
            read_first(&durable.seed, "DEFERRED"),
            "false".into(),
        ])
        .into(),
        "--no-admin-fallback".into(),
        seed_option(
            parsed,
            "--no-admin-fallback",
            &durable.seed,
            "NO_ADMIN_FALLBACK",
        )
        .into(),
        "--no-logs-commit".into(),
        seed_option(parsed, "--no-logs-commit", &durable.seed, "NO_LOGS_COMMIT").into(),
        "--expected-session-id".into(),
        read_trimmed(&tmpdir.join("session-id")).into(),
        "--expected-tmpdir-basename-prefix".into(),
        expected_tmpdir_basename_prefix().into(),
        "--stall-tracking".into(),
        first_nonempty([value("--stall-tracking"), "false".into()]).into(),
        "--stall-step".into(),
        value("--stall-step").into(),
        "--bail-reason".into(),
        value("--bail-reason").into(),
        "--bail-failure-detail-log".into(),
        value("--bail-failure-detail-log").into(),
    ]
}

fn seed_option(parsed: &ParsedCommandLine, flag: &str, seed: &Path, key: &str) -> String {
    first_nonempty([
        opt_string(parsed.value(flag)),
        read_first(seed, key),
        "false".into(),
    ])
}

/// Launch or run the Step 8 ship bgjob.
pub fn step8_ship(arguments: &[OsString]) -> ExitCode {
    let (parsed, tmpdir) = match parse_command_with_tmpdir(
        arguments,
        SHIP_PROGRAM,
        SHIP_USAGE,
        SHIP_HELP,
        &["--merge-result-env"],
        &["--bgjob-child"],
        &[],
    ) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    if parsed.flag("--bgjob-child") {
        let merge_env = opt_string(parsed.value("--merge-result-env"));
        if merge_env.is_empty() {
            eprintln!("step-8-ship: --merge-result-env is required in child mode");
            return ExitCode::from(2);
        }
        return step8_ship_child(&tmpdir, &merge_env);
    }
    let result = (|| {
        let merge = safe_merge_env(
            &tmpdir,
            &tmpdir.join("bgjob").join(format!("{SHIP_STEP}.merge.env")),
        )?;
        run_bgjob_adapt(
            &tmpdir,
            SHIP_STEP,
            SHIP_BUDGET_SECONDS,
            "step-8-ship",
            &merge,
            &[],
            &[],
            None,
            true,
        )
    })();
    result.unwrap_or_else(|_error| {
        println!("BGJOB_ERROR=invalid-input");
        ExitCode::from(2)
    })
}

fn step8_ship_child(tmpdir: &Path, merge_result_env: &str) -> ExitCode {
    let state = tmpdir.join("ship-pr-state.sh");
    let selected = |environment: &str, key: &str, default: &str| {
        first_nonempty([
            env::var(environment).unwrap_or_default(),
            read_first(&state, key),
            default.to_owned(),
        ])
    };
    let branch = selected("BRANCH_NAME", "BRANCH_NAME", "");
    let issue = selected("ISSUE_NUMBER", "ISSUE_NUMBER", "");
    let run_id = selected("RUN_ID", "RUN_ID", "");
    let repo = selected("REPO", "REPO", "");
    let merge = selected("merge", "MERGE", "false");
    let draft = selected("draft", "DRAFT", "false");
    let forked = selected("forked_target", "FORKED_TARGET", "false");
    let repo_unavailable = selected("REPO_UNAVAILABLE", "REPO_UNAVAILABLE", "false");
    let manifest = selected("MANIFEST_PATH", "MANIFEST_PATH", "");
    let tool = selected("coder", "TOOL_LABEL", "claude");
    let no_admin = selected("no_admin_fallback", "NO_ADMIN_FALLBACK", "false");
    let no_logs = selected("no_logs_commit", "NO_LOGS_COMMIT", "false");
    for (name, value) in [
        ("BRANCH_NAME", branch.as_str()),
        ("RUN_ID", run_id.as_str()),
        ("REPO", repo.as_str()),
    ] {
        if value.is_empty() {
            eprintln!(
                "step-8-ship: missing {name} (not exported and absent from ship-pr-state.sh)"
            );
            return ExitCode::from(2);
        }
    }
    if let Err(error) = crate::ship_commands::validate_tmpdir(tmpdir) {
        eprintln!("step-8-ship: {error}");
        return ExitCode::from(1);
    }
    if let Err(error) = validate_ship_result_env(Path::new(merge_result_env), tmpdir) {
        eprintln!("step-8-ship: invalid result env: {error}");
        return ExitCode::from(1);
    }
    emit_phantom_probe();
    #[rustfmt::skip]
    let arguments = [
        "--branch".into(), branch.into(), "--issue".into(), issue.into(),
        "--repo".into(), repo.into(), "--run-id".into(), run_id.into(),
        "--tmpdir".into(), tmpdir.as_os_str().into(), "--manifest-path".into(), manifest.into(),
        "--state-file".into(), state.into_os_string(), "--tool-label".into(), tool.into(),
        "--merge".into(), merge.into(), "--draft".into(), draft.into(),
        "--forked".into(), forked.into(), "--repo-unavailable".into(), repo_unavailable.into(),
        "--no-admin-fallback".into(), no_admin.into(), "--no-logs-commit".into(), no_logs.into(),
        "--expected-session-id".into(), read_trimmed(&tmpdir.join("session-id")).into(),
        "--expected-tmpdir-basename-prefix".into(), expected_tmpdir_basename_prefix().into(),
        "--result-env-path".into(), merge_result_env.into(),
    ];
    crate::ship_pr_commands::pr(&arguments)
}

fn emit_phantom_probe() {
    for line in crate::phantom_probe_lines("8-pre-ship", None, true) {
        eprintln!("{line}");
    }
}

/// Run the OOS disposition checkpoint and its Step 8 post-pass bookkeeping.
pub fn step8_oos_checkpoint(arguments: &[OsString]) -> ExitCode {
    if let Err(code) =
        parse_required_with_help(arguments, OOS_PROGRAM, OOS_USAGE, OOS_HELP, &[], &[], &[])
    {
        return code;
    }
    let Ok(tmpdir) = tmpdir_from_env() else {
        return ExitCode::from(2);
    };
    rehydrate_session(&tmpdir);
    let mut argv = vec![
        "oos".into(),
        "disposition-checkpoint".into(),
        "--implement-tmpdir".into(),
        tmpdir.as_os_str().into(),
    ];
    if let Some(design) = env::var_os("DESIGN_TMPDIR").filter(|value| !value.is_empty()) {
        argv.extend(["--design-tmpdir".into(), design]);
    }
    let result = match verified_larch(&argv) {
        Ok(output) => output,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };
    let rc = result.status().code().unwrap_or(1);
    let stderr = result.stderr();
    let err = tmpdir.join("oos-disposition-checkpoint.stderr.log");
    let diagnostic_safe = if stderr.is_empty() {
        private_input_safe(&err)
    } else {
        append_private_bytes(&err, stderr, &tmpdir)
    };
    if diagnostic_safe {
        log_checkpoint_failure(&tmpdir, rc, &err);
    } else {
        eprintln!("step-8-oos-checkpoint: refusing unsafe stderr log");
    }
    if rc != 0 {
        println!("OOS_CHECKPOINT_RC={rc}");
        println!("NEXT_ACTION=stall");
        return ExitCode::SUCCESS;
    }
    match checkpoint_bookkeeping(&tmpdir) {
        Ok(()) => {
            refresh_execution_issues(&tmpdir);
            println!("OOS_CHECKPOINT_RC=0");
            println!("NEXT_ACTION=reship");
        }
        Err(error) => {
            eprintln!("step-8-oos-checkpoint: bookkeeping failed: {error}");
            println!("OOS_CHECKPOINT_RC=2");
            println!("NEXT_ACTION=stall");
        }
    }
    ExitCode::SUCCESS
}

fn checkpoint_bookkeeping(tmpdir: &Path) -> Result<(), String> {
    let run_id = resolve_disposition_run_id(tmpdir);
    if validate_run_id(&run_id).is_err() {
        return Err("cannot resolve canonical run id".to_owned());
    }
    let run_dir = tmpdir.join("larch-logs").join("implement").join(&run_id);
    let stats = run_dir.join("run-statistics.md");
    let stats_existed = stats.is_file();
    let mut stamp_attempted = false;
    let result = (|| {
        let count = read_universal_newlines(&run_dir.join("oos-issues.ndjson"))
            .map_or(0, |text| ndjson_filed_evidence(&text).len());
        private_atomic_write(
            &stats,
            &format!("Run {run_id}: {count} OOS issue(s) filed.\n"),
            tmpdir,
        )
        .map_err(|error| error.to_string())?;
        stamp_attempted = true;
        if !stamp_step9a1(tmpdir, &run_id, true)? {
            return Err("manifest stamp returned false".to_owned());
        }
        patch_oos_pending(&tmpdir.join("ship-pr-state.sh"))
    })();
    if result.is_err() {
        let rollback_complete = !stamp_attempted || stamp_step9a1(tmpdir, &run_id, false).is_ok();
        if rollback_complete && !stats_existed {
            let _ = unlink_safe(&stats, tmpdir);
        }
    }
    result
}

fn stamp_step9a1(tmpdir: &Path, run_id: &str, value: bool) -> Result<bool, String> {
    let manifest = tmpdir
        .join("larch-logs")
        .join("implement")
        .join(run_id)
        .join("manifest.json");
    if !manifest.is_file() {
        return Ok(false);
    }
    let fields = [format!("steps_ran.step9a1={value}")];
    let arguments = crate::run_log_commands::manifest_update_arguments(
        &tmpdir.join("larch-logs"),
        "implement",
        run_id,
        &fields,
    );
    let output = verified_larch(&arguments)
        .map_err(|error| format!("run-log manifest steps_ran.step9a1 update failed: {error}"))?;
    if !output.status().success() {
        let detail = output_detail(&output);
        return Err(format!(
            "run-log manifest steps_ran.step9a1 update failed: {detail}"
        ));
    }
    Ok(true)
}

fn resolve_disposition_run_id(tmpdir: &Path) -> String {
    let state = last_value_option(&tmpdir.join("finalize-state.sh"), "RUN_ID")
        .or_else(|| last_value_option(&tmpdir.join("ship-pr-state.sh"), "RUN_ID"))
        .unwrap_or_default();
    if !state.is_empty() {
        return state;
    }
    let session = tmpdir.join("session-id");
    if session.is_file() {
        return read_trimmed(&session);
    }
    let root = tmpdir.join("larch-logs").join("implement");
    let mut matches: Vec<PathBuf> = RunLogCorpus::new(root)
        .safe_child_run_directories()
        .into_iter()
        .filter(|path| path.join("oos-issues.ndjson").is_file())
        .collect();
    matches.sort();
    if matches.len() == 1 {
        return matches[0]
            .file_name()
            .map_or_default(|name| name.to_string_lossy().into_owned());
    }
    String::new()
}

fn log_checkpoint_failure(tmpdir: &Path, rc: i32, err: &Path) {
    if rc == 0 {
        return;
    }
    let log = tmpdir.join("execution-issues.md");
    let text = read_universal_newlines(&log).unwrap_or_default();
    let already = if rc == 1 {
        text.contains("Step step-8-oos-checkpoint —")
            || (text.contains("step-8-oos-checkpoint")
                && !text.contains("step-8-oos-checkpoint-validation"))
    } else {
        text.contains("step-8-oos-checkpoint-validation")
    };
    if already {
        return;
    }
    let site = if rc == 1 {
        "step-8-oos-checkpoint"
    } else {
        "step-8-oos-checkpoint-validation"
    };
    let _ = verified_larch(&[
        "run-log".into(),
        "append-failure".into(),
        "--log".into(),
        log.into_os_string(),
        "--site".into(),
        site.into(),
        "--tool".into(),
        "larch oos disposition-checkpoint".into(),
        "--exit-code".into(),
        rc.to_string().into(),
        "--category".into(),
        "Tool Failures".into(),
        "--output-file".into(),
        err.as_os_str().into(),
        "--redact".into(),
    ]);
}

fn refresh_execution_issues(tmpdir: &Path) {
    let _ = verified_larch(&[
        "execution-issues".into(),
        "refresh".into(),
        "--implement-tmpdir".into(),
        tmpdir.as_os_str().into(),
        "--best-effort".into(),
    ]);
}

fn patch_oos_pending(path: &Path) -> Result<(), String> {
    patch_ship_state_keys(path, &[("OOS_PENDING", "false".to_owned())], &[])
}

/// Patch a reviewed subset of the durable ship state without widening its key
/// or value grammar.
pub fn patch_ship_state_keys(
    state_path: &Path,
    updates: &[(&str, String)],
    removals: &[&str],
) -> Result<(), String> {
    let parent = state_path.parent().ok_or("ship state has no parent")?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let temporary = state_path.with_file_name(format!(
        "{}.tmp",
        state_path
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or_default()
    ));
    if let Ok(metadata) = fs::symlink_metadata(state_path) {
        if metadata.file_type().is_symlink() {
            return Err(format!(
                "refusing to write symlinked ship state path: {}",
                state_path.display()
            ));
        }
        if !metadata.is_file() {
            return Err(format!(
                "refusing patch-only ship state write: {}",
                state_path.display()
            ));
        }
    }
    if fs::symlink_metadata(&temporary).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        return Err(format!(
            "refusing to write symlinked ship state path: {}",
            state_path.display()
        ));
    }
    let mut state = ShipState::read(state_path)
        .map_err(|_error| format!("cannot patch ship state: {}", state_path.display()))?;
    if state.is_empty() {
        return Err(format!(
            "refusing patch-only ship state write: {}",
            state_path.display()
        ));
    }
    for key in removals {
        state.remove(key).map_err(|error| error.to_string())?;
    }
    for (key, value) in updates {
        state
            .set(key, value.clone())
            .map_err(|error| error.to_string())?;
    }
    let _validated = state.render().map_err(|error| error.to_string())?;
    state
        .write(state_path, parent)
        .map_err(|_error| format!("cannot patch ship state: {}", state_path.display()))
}

fn verified_larch(arguments: &[OsString]) -> Result<ProcessOutput, String> {
    let root = resolve_plugin_root()?;
    let cwd = env::current_dir().map_err(|error| error.to_string())?;
    delegate_verified_larch(&cwd, &root, arguments)
}

pub fn state_has_shell_kv(path: &Path) -> bool {
    state_file_has_kv(path)
}
fn read_first(path: &Path, key: &str) -> String {
    read_kv_document(path)
        .and_then(|document| document.select(DuplicatePolicy::First).remove(key))
        .unwrap_or_default()
}

fn last_value_option(path: &Path, key: &str) -> Option<String> {
    read_kv_document(path).and_then(|document| document.select(DuplicatePolicy::Last).remove(key))
}

fn read_kv_document(path: &Path) -> Option<KvDocument> {
    read_universal_newlines(path)
        .and_then(|text| KvDocument::parse(&text, ParseOptions::legacy()).ok())
}

fn read_trimmed(path: &Path) -> String {
    read_universal_newlines(path).map_or_default(|text| text.trim().to_owned())
}

fn first_nonempty<const N: usize>(values: [String; N]) -> String {
    values
        .into_iter()
        .find(|value| !value.is_empty())
        .unwrap_or_default()
}

fn append_private_bytes(path: &Path, bytes: &[u8], root: &Path) -> bool {
    let mut body = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => match fs::read(path) {
            Ok(body) => body,
            Err(_error) => return false,
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Ok(_) | Err(_) => return false,
    };
    body.extend_from_slice(bytes);
    private_atomic_write(path, &String::from_utf8_lossy(&body), root).is_ok()
}

fn private_input_safe(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(metadata) => metadata.is_file(),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

fn output_detail(output: &ProcessOutput) -> String {
    let stderr = String::from_utf8_lossy(output.stderr());
    if !stderr.trim().is_empty() {
        return stderr.trim().chars().take(300).collect();
    }
    let stdout = String::from_utf8_lossy(output.stdout());
    if !stdout.trim().is_empty() {
        return stdout.trim().chars().take(300).collect();
    }
    "run-log manifest failed".to_owned()
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsString, fs, path::Path};

    use crate::argparse_compat::parse_required_with_help;

    use super::{
        SEED_HELP, SEED_OPTIONS, SEED_PROGRAM, SEED_USAGE, append_private_bytes,
        checkpoint_bookkeeping, patch_ship_state_keys, private_input_safe,
        resolve_disposition_run_id, resolve_seed_durable, seed_initial_argv,
    };

    fn owned_root() -> (tempfile::TempDir, std::path::PathBuf) {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = fs::canonicalize(directory.path()).expect("canonical root");
        (directory, root)
    }

    fn argv_value(argv: &[OsString], flag: &str) -> String {
        let index = argv
            .iter()
            .position(|value| value == flag)
            .unwrap_or_else(|| panic!("{flag} is present"));
        argv[index + 1].to_string_lossy().into_owned()
    }

    #[test]
    fn seed_identity_names_the_first_missing_durable_input() {
        let (_directory, root) = owned_root();
        let bootstrap = root.join("bootstrap-routing.env");
        let error = |root: &Path| resolve_seed_durable(root).err().unwrap_or_default();
        assert!(error(&root).contains("BRANCH_NAME is required"));
        fs::write(&bootstrap, "BRANCH_NAME=feature\nISSUE_NUMBER=12a\n").expect("bootstrap");
        assert!(error(&root).contains("ISSUE_NUMBER must be a non-empty digit value"));
        fs::write(&bootstrap, "BRANCH_NAME=feature\nISSUE_NUMBER=12\n").expect("bootstrap");
        assert!(error(&root).contains("RUN_ID is required"));
        fs::write(root.join("session-env.sh"), "LARCH_RUN_ID=run-1\n").expect("session");
        assert!(error(&root).contains("REPO is required"));
    }

    #[test]
    fn seed_argv_prefers_cli_then_seed_file_then_defaults() {
        let (_directory, root) = owned_root();
        fs::write(
            root.join("bootstrap-routing.env"),
            "BRANCH_NAME=feature\nISSUE_NUMBER=12\ncoder=codex\nDEFERRED=true\n",
        )
        .expect("bootstrap");
        fs::write(
            root.join("session-env.sh"),
            "LARCH_RUN_ID=run-1\nREPO=owner/repo\nFORKED_TARGET=true\n",
        )
        .expect("session");
        fs::write(
            root.join("ship-seed-input.env"),
            "MERGE=true\nDRAFT=true\nMANIFEST_PATH=/seed/manifest.json\n",
        )
        .expect("seed input");
        fs::write(root.join("session-id"), "session-7\n").expect("session id");
        let durable = resolve_seed_durable(&root).expect("durable inputs");
        let parsed = parse_required_with_help(
            &[
                OsString::from("--draft"),
                OsString::from("false"),
                OsString::from("--stall-step"),
                OsString::from("8"),
            ],
            SEED_PROGRAM,
            SEED_USAGE,
            SEED_HELP,
            &SEED_OPTIONS,
            &[],
            &[],
        )
        .expect("seed arguments");
        let argv = seed_initial_argv(&root, root.join("ship-pr-state.sh"), &parsed, &durable);
        assert_eq!(argv_value(&argv, "--branch"), "feature");
        assert_eq!(argv_value(&argv, "--issue"), "12");
        assert_eq!(argv_value(&argv, "--run-id"), "run-1");
        assert_eq!(argv_value(&argv, "--repo"), "owner/repo");
        assert_eq!(argv_value(&argv, "--tool-label"), "Codex");
        assert_eq!(argv_value(&argv, "--merge"), "true");
        assert_eq!(argv_value(&argv, "--draft"), "false");
        assert_eq!(argv_value(&argv, "--manifest-path"), "/seed/manifest.json");
        assert_eq!(argv_value(&argv, "--forked"), "true");
        assert_eq!(argv_value(&argv, "--deferred"), "true");
        assert_eq!(argv_value(&argv, "--repo-unavailable"), "false");
        assert_eq!(argv_value(&argv, "--no-admin-fallback"), "false");
        assert_eq!(argv_value(&argv, "--expected-session-id"), "session-7");
        assert_eq!(argv_value(&argv, "--stall-tracking"), "false");
        assert_eq!(argv_value(&argv, "--stall-step"), "8");

        for (coder, label) in [("cursor", "Cursor"), ("other", "claude")] {
            fs::write(
                root.join("bootstrap-routing.env"),
                format!("BRANCH_NAME=feature\nISSUE_NUMBER=12\ncoder={coder}\n"),
            )
            .expect("bootstrap");
            let durable = resolve_seed_durable(&root).expect("durable inputs");
            let argv = seed_initial_argv(&root, root.join("ship-pr-state.sh"), &parsed, &durable);
            assert_eq!(argv_value(&argv, "--tool-label"), label);
        }
    }

    #[test]
    fn ship_state_patches_refuse_unsafe_or_absent_state() {
        let (_directory, root) = owned_root();
        let state = root.join("ship-pr-state.sh");
        let patch = |path: &Path| {
            patch_ship_state_keys(path, &[("OOS_PENDING", "false".to_owned())], &[])
                .err()
                .unwrap_or_default()
        };
        assert!(patch(&state).starts_with("cannot patch ship state:"));
        fs::write(&state, "UNRELATED=1\n").expect("unrelated state");
        assert!(patch(&state).starts_with("refusing patch-only ship state write:"));
        let directory_state = root.join("directory-state.sh");
        fs::create_dir(&directory_state).expect("directory state");
        assert!(patch(&directory_state).starts_with("refusing patch-only ship state write:"));
        #[cfg(unix)]
        {
            let linked = root.join("linked-state.sh");
            std::os::unix::fs::symlink(&state, &linked).expect("state symlink");
            assert!(patch(&linked).starts_with("refusing to write symlinked ship state path:"));
            fs::write(&state, "PHASE=checks\n").expect("state");
            std::os::unix::fs::symlink(root.join("elsewhere"), root.join("ship-pr-state.sh.tmp"))
                .expect("temporary symlink");
            assert!(patch(&state).starts_with("refusing to write symlinked ship state path:"));
        }
    }

    #[test]
    fn ship_state_patches_update_and_remove_only_reviewed_keys() {
        let (_directory, root) = owned_root();
        let state = root.join("ship-pr-state.sh");
        fs::write(&state, "PHASE=checks\nOOS_PENDING=true\nREBASE_COUNT=1\n").expect("state");
        assert_eq!(
            patch_ship_state_keys(&state, &[("NOT_A_KEY", "1".to_owned())], &[]).err(),
            Some("invalid ship state patch field: NOT_A_KEY".to_owned())
        );
        assert_eq!(
            patch_ship_state_keys(&state, &[], &["NOT_A_KEY"]).err(),
            Some("invalid ship state patch field: NOT_A_KEY".to_owned())
        );
        assert!(patch_ship_state_keys(&state, &[("PHASE", "a\nREPO=x".to_owned())], &[]).is_err());
        assert_eq!(
            fs::read_to_string(&state).expect("unchanged state"),
            "PHASE=checks\nOOS_PENDING=true\nREBASE_COUNT=1\n"
        );
        patch_ship_state_keys(
            &state,
            &[("OOS_PENDING", "false".to_owned())],
            &["REBASE_COUNT"],
        )
        .expect("patched state");
        assert_eq!(
            fs::read_to_string(&state).expect("patched state"),
            "PHASE=checks\nOOS_PENDING=false\n"
        );
    }

    #[test]
    fn disposition_run_id_resolution_follows_the_durable_precedence() {
        let (_directory, root) = owned_root();
        assert_eq!(resolve_disposition_run_id(&root), "");
        let runs = root.join("larch-logs/implement");
        for run in ["run-a", "run-b"] {
            fs::create_dir_all(runs.join(run)).expect("run directory");
            fs::write(runs.join(run).join("oos-issues.ndjson"), "").expect("oos ledger");
        }
        assert_eq!(
            resolve_disposition_run_id(&root),
            "",
            "two candidates are ambiguous"
        );
        fs::remove_file(runs.join("run-b/oos-issues.ndjson")).expect("drop one ledger");
        assert_eq!(resolve_disposition_run_id(&root), "run-a");
        fs::write(root.join("session-id"), "session-run\n").expect("session id");
        assert_eq!(resolve_disposition_run_id(&root), "session-run");
        fs::write(root.join("ship-pr-state.sh"), "RUN_ID=ship-run\n").expect("ship state");
        assert_eq!(resolve_disposition_run_id(&root), "ship-run");
        fs::write(
            root.join("finalize-state.sh"),
            "RUN_ID=old\nRUN_ID=final-run\n",
        )
        .expect("finalize state");
        assert_eq!(resolve_disposition_run_id(&root), "final-run");
    }

    #[test]
    fn checkpoint_bookkeeping_rolls_back_statistics_when_the_manifest_is_absent() {
        let (_directory, root) = owned_root();
        assert_eq!(
            checkpoint_bookkeeping(&root).err().as_deref(),
            Some("cannot resolve canonical run id")
        );
        fs::write(root.join("finalize-state.sh"), "RUN_ID=run-1\n").expect("finalize state");
        let run = root.join("larch-logs/implement/run-1");
        fs::create_dir_all(&run).expect("run directory");
        let stats = run.join("run-statistics.md");
        assert_eq!(
            checkpoint_bookkeeping(&root).err().as_deref(),
            Some("manifest stamp returned false")
        );
        assert!(
            !stats.exists(),
            "a failed stamp removes statistics it created"
        );
        fs::write(&stats, "prior statistics\n").expect("prior statistics");
        assert_eq!(
            checkpoint_bookkeeping(&root).err().as_deref(),
            Some("manifest stamp returned false")
        );
        assert!(
            stats.exists(),
            "pre-existing statistics survive the rollback"
        );
    }

    #[test]
    fn private_diagnostic_appends_refuse_non_regular_targets() {
        let (_directory, root) = owned_root();
        let log = root.join("stderr.log");
        assert!(private_input_safe(&log));
        assert!(append_private_bytes(&log, b"first\n", &root));
        assert!(append_private_bytes(&log, b"second\n", &root));
        assert_eq!(fs::read_to_string(&log).expect("log"), "first\nsecond\n");
        assert!(private_input_safe(&log));
        let directory_log = root.join("directory.log");
        fs::create_dir(&directory_log).expect("directory log");
        assert!(!private_input_safe(&directory_log));
        assert!(!append_private_bytes(&directory_log, b"x", &root));
    }
}
