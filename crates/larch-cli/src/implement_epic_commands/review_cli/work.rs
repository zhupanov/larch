//! `review-cli --work`: one reviewer call of a work outside steps (#9184).
//!
//! No PR and no clone: the work's inputs are copied into a staging
//! directory `steps/@<qref>/stage-<n>-<cli>-<attempt>-call<k>/` beside `brief.md`,
//! and the CLI runs there. One session per reviewer for the work, resumed
//! at each round, with a step's rules for a lost one. The answer is
//! `result: agreed` or numbered open points, written to
//! `answer-<n>-<cli>.md`; a malformed one fails the call, exit 2, for its
//! one retry. Nothing is posted. Every call that ran its CLI leaves one row
//! in the work's `cli-usage.tsv`, item `@<qref>`, and the next call or agent
//! of the work waits for a checkpoint to price it.

use super::{
    CallSetup, End, Ended, FAILED_EXIT, Outcome, Posted, ReviewCliArgs, Run, STOPPED_EXIT, Session,
    Staged, Stop, Target, Verb, Written, apart, end_of, note_replaced, read_file, run_cli,
    unrecorded,
};
use crate::implement_epic_commands::{
    locks,
    work::{Calling, priced, priced_first, question},
};
use larch_core::{
    implement_epic::{
        panel_pins::{PanelPins, Role},
        staging::parse_round,
        work,
    },
    reviewer_panel::check_request,
};
use std::{fs, io::Write as _, path::Path};

/// A work's call: its question, its request, and its inputs by name.
struct WorkCall {
    qref: String,
    request: super::Request,
    inputs: Vec<(String, String)>,
}

/// Check a work call's arguments and read its brief and inputs.
///
/// # Errors
/// Refuses `--step` and every option of a step's call, a role other than
/// review, a round past the cap, an input that cannot be read or whose name
/// is taken, and no pin for the CLI.
fn check(run: &Run, args: &ReviewCliArgs, pins: &PanelPins) -> Result<WorkCall, String> {
    let text = |value: Option<&String>, name: &str| super::required(value, name).cloned();
    if args.step.is_some() {
        return Err("--work is refused with --step: give one of them".to_owned());
    }
    let mut options = vec![
        (args.clone.is_some(), "--clone"),
        (args.prs.is_some(), "--prs"),
        (args.thread.is_some(), "--thread"),
        (args.paths.is_some(), "--paths"),
        (args.post.is_some(), "--post"),
    ];
    options.extend(super::check_options(args));
    super::refuse_given(&options, |name| {
        format!("{name} is a step's call's, not the work's")
    })?;
    let qref = text(args.work.as_ref(), "work")?;
    question(run, &qref)?;
    let cli = super::cli_of(args)?;
    let role_text = text(args.role.as_ref(), "role")?;
    if role_text != "review" {
        return Err(format!(
            "--role `{role_text}`: the work's panel only reviews (review)"
        ));
    }
    let round_text = text(args.round.as_ref(), "round")?;
    let round = parse_round(Role::Review, &round_text)?;
    if round > work::ROUND_CAP {
        return Err(format!(
            "--round {round}: the work runs at most {} rounds",
            work::ROUND_CAP
        ));
    }
    let attempt = super::attempt_of(args)?;
    let pin = pins
        .pin(Role::Review, cli)
        .ok_or_else(|| format!("reviewers.tsv pins no model for review {}", cli.as_str()))?;
    check_request(cli, &pin.model, None).map_err(|error| error.to_string())?;
    let mut inputs: Vec<(String, String)> = Vec::new();
    for item in text(args.inputs.as_ref(), "inputs")?.split(',') {
        let path = Path::new(item.trim());
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| format!("--inputs `{item}` names no file"))?;
        if name == "brief.md" || inputs.iter().any(|(taken, _)| taken == name) {
            return Err(format!(
                "--inputs: two files would be staged as {name} (brief.md is the brief's)"
            ));
        }
        inputs.push((name.to_owned(), read_file(path)?));
    }
    let dir = run.work_dir(&qref)?;
    let request = super::Request {
        step: work::key(&qref),
        cli,
        role: Role::Review,
        round_text,
        round,
        attempt,
        prs: Vec::new(),
        brief: read_file(super::required(args.brief.as_ref(), "brief")?)?,
        clone: dir,
        findings: None,
        answers: None,
        before: None,
        findings_file: None,
        only: None,
        thread: None,
        paths: None,
        for_cli: None,
        post: None,
        model: pin.model.clone(),
        effort: pin.effort.clone().unwrap_or_else(|| "-".to_owned()),
    };
    Ok(WorkCall {
        qref,
        request,
        inputs,
    })
}

/// Call one reviewer of a work's round and write its answer.
///
/// # Errors
/// Refuses, before anything is staged or started: every case [`check`]
/// refuses, an ended work, a call of the work under way, a call or row of
/// the work not priced yet, a session the transport cannot resume, a start
/// that cannot be recorded, and a kept Codex total that cannot be read.
pub(super) async fn review_cli(
    run: &Run,
    args: &ReviewCliArgs,
    setup: &CallSetup<'_>,
    seconds: f64,
    stop: impl Future<Output = ()> + Send,
) -> Verb {
    let WorkCall {
        qref,
        request,
        inputs,
    } = check(run, args, setup.pins)?;
    let dir = request.clone.clone();
    if let Ok(result) = fs::read_to_string(dir.join(work::RESULT_FILE)) {
        return Err(format!(
            "the work {} has ended: {}",
            work::key(&qref),
            result.trim()
        ));
    }
    let target = Target {
        to: None,
        dir: dir.clone(),
        file: work::answer_name(request.round, request.cli.as_str()),
        seconds,
    };
    match fs::symlink_metadata(target.path()) {
        Ok(meta) if meta.file_type().is_file() => {
            return Ok(Outcome::ok(vec![format!("kept {}", target.file)]));
        }
        Ok(_) => {
            let lines = vec![format!("failed {}", target.no_regular_file())];
            return Ok(Outcome::with_code(lines, FAILED_EXIT));
        }
        Err(_) => {}
    }
    priced_first(run, &dir)?;
    let session = Session::of(&dir, &request)?;
    let handle = session.handle(request.cli)?;
    // From here until its row is written the call holds the work, so no
    // other call or agent of it starts before a checkpoint prices this one.
    let calling = Calling::take(&dir, &call_line(&request))?;
    let refused = |why: String| {
        calling.release();
        why
    };
    // A call that ended between the check and the hold.
    priced(run, &dir).map_err(refused)?;
    let name = work::stage_name(request.round, request.cli.as_str(), request.attempt);
    let mut files = inputs;
    files.push(("brief.md".to_owned(), request.brief.clone()));
    let assignment = apart::assignment(&files, |_| true);
    let (stage_dir, output_dir) = apart::write_stage(&dir, &name, &files).map_err(refused)?;
    let mut staged = Staged {
        prompt: work::prompt(&stage_dir.display().to_string()),
        workdir: stage_dir.clone(),
        output_dir,
        stage_dir,
        heads: Vec::new(),
        check: None,
        inputs: None,
        assignment,
    };
    apart::tell_fault(&mut staged, &target, &request, session.resume.as_deref());
    let mut lines = vec![format!("staged {}", staged.stage_dir.display())];
    let mut stop = Stop::new(stop);
    if stop.arrived().await {
        staged.remove();
        calling.release();
        lines.push("stopped".to_owned());
        return Ok(Outcome::with_code(lines, STOPPED_EXIT));
    }
    let from = (handle.as_ref(), &[][..]);
    let ran = run_cli(&dir, &request, setup, &staged, from, &mut stop).await;
    let (called, counted, total, started) =
        ran.inspect_err(|_| staged.remove()).map_err(refused)?;
    // The answer stays, and the work's next pricing stops: its charge is
    // unknown.
    let total_kept = total.as_ref().err().is_none_or(|why| {
        let line = format!("unrecorded {why}");
        let kept = keep_unrecorded(&dir, &request, &line);
        lines.push(line);
        kept
    });
    let ended = Ended {
        session: &session,
        called: &called,
        counted,
        total: total.ok().flatten(),
        started,
        account: setup.account,
    };
    let end = Answered {
        staged: &staged,
        target: &target,
        ended: &ended,
        calling: &calling,
        total_kept,
    };
    Ok(answer(&request, &end, &mut stop, lines).await)
}

/// A call's `calling` line past its process id: its round, CLI and attempt.
fn call_line(request: &super::Request) -> String {
    format!(
        "round {} {} attempt {}",
        request.round_text,
        request.cli.as_str(),
        request.attempt
    )
}

/// What a call that ran ends with: its stage, its answer's file, the call,
/// its hold on the work, and whether a total it could not keep, if any, is
/// written down.
struct Answered<'a> {
    staged: &'a Staged,
    target: &'a Target,
    ended: &'a Ended<'a>,
    calling: &'a Calling,
    total_kept: bool,
}

/// Check the answer, write it, and record the call's usage row, then give
/// the hold back; a stop that arrived meanwhile is taken after the row.
/// Nothing is posted.
async fn answer<F: Future<Output = ()>>(
    request: &super::Request,
    answered: &Answered<'_>,
    stop: &mut Stop<F>,
    mut lines: Vec<String>,
) -> Outcome {
    let Answered {
        staged,
        target,
        ended,
        calling,
        total_kept,
    } = *answered;
    let session = ended.session;
    let mut refused = false;
    let end = end_of(request, ended, target, &mut lines, |id| {
        write(request, answered, id, &mut refused)
    });
    let status = end.status(staged);
    let recorded = unrecorded(&target.dir, request, ended, status).is_none_or(|line| {
        let kept = keep_unrecorded(&target.dir, request, &line);
        lines.push(line);
        kept
    });
    if let End::Written(_, id) = &end {
        note_replaced(request, target, session, id, &mut lines);
    }
    let stopped = matches!(end, End::Stopped) || stop.arrived().await;
    if end.settles_fault(stopped, refused) {
        apart::forget_fault(staged, target, request, session.resume.as_deref());
    }
    // A call neither its row nor its line names keeps the work held.
    if recorded && total_kept {
        calling.release();
    }
    end.outcome(stopped, Posted::Done, &target.file, lines)
}

/// Link a first call's session file into place, so a retry resumes it
/// even after a malformed answer, then check the answer's grammar and
/// write the answer file: written, or kept when another call's was there
/// first. `refused` says whether a refusal's correction was kept.
///
/// # Errors
/// A malformed answer, or a file that could not be written.
fn write(
    request: &super::Request,
    end: &Answered<'_>,
    id: &str,
    refused: &mut bool,
) -> Result<Written, String> {
    let (target, session) = (end.target, end.ended.session);
    if session.resume.is_none() {
        target.link_session(&session.file, id)?;
    }
    let position = work::parse_answer(&end.ended.called.result.answer).map_err(|fault| {
        *refused = apart::keep_fault(end.staged, target, request, id, &fault.correction());
        format!("malformed answer: {fault}")
    })?;
    let made = locks::create(&target.path(), &work::answer_text(&position))
        .map_err(|why| format!("the file could not be written: {why}"))?;
    Ok(if made { Written::Wrote } else { Written::Kept })
}

/// Name a call whose usage row could not be written in the work's
/// `unrecorded-calls` file, so the checkpoint stops on it as unpriced.
/// Whether the line was written.
fn keep_unrecorded(dir: &Path, request: &super::Request, line: &str) -> bool {
    let path = dir.join(work::UNRECORDED_FILE);
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| writeln!(file, "{}: {line}", call_line(request)))
        .is_ok()
}
