//! Version-58 fixtures (#9140, acceptance 7, 11 and 12): a finished and a
//! live epic as version 58's own commands wrote them, on each fake forge,
//! frozen under `tests/fixtures/implement-epic/v58/<forge>/<epic>/`.
//!
//! `epic.txt` is the epic body; `forge.json` is the rest of the fake forge
//! (issues, comments, PRs); `golden.txt` is what resuming the fixture under
//! protocol 1 gave on version 58: each command's exit and output lines, the
//! final epic body, and the forge's writes, with times and paths masked.
//!
//! The files were made by the ignored `write_version_58_fixtures` test run on
//! the version-58 tree (`LARCH_WRITE_V58_FIXTURES=1 cargo test -p larch-cli
//! --bin larch write_version_58_fixtures -- --ignored`). They are committed,
//! not regenerated: the comparison test proves today's protocol 1 still
//! resumes them as version 58 did. This module avoids every signature that
//! changed after version 58 (`start-run` is parsed from its version-58
//! arguments), so it compiles on both trees.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod v58_fixture_tests {
    use super::super::{FakeWorkspace, World, block_on, check, lines, names};
    use crate::audit_epic_run_commands::audited::audited;
    use crate::implement_epic_commands::{
        DraftArgs, FileArgs, FoundArgs, Outcome, Run, RunArgs, StartRunArgs, StepArgs,
        StepOnlyArgs, WaitingAddArgs,
        checkpoint::{check_waiting, checkpoint, finish_epic, start_run, sync_verb},
        landing::{land, record_landing},
        scripted::{Formatted, reformat_make, reformat_recheck, reformat_settle},
        steps,
    };
    use clap::{FromArgMatches as _, Parser};
    use larch_core::implement_epic::{
        ci::Conclusion,
        forge::{AccessTier, ChangeState, Closer, Comment, ForgeKind, Mergeability},
        landing::{Change, FileChange},
        ops::ChildStatus,
        table::STATE_COLUMNS,
    };
    use larch_test_support::{FakeChange, FakeIssue, run_account};
    use serde_json::{Value, json};
    use std::fmt::Write as _;
    use std::path::{Path, PathBuf};

    /// `start-run` as version 58's brief calls it: no `--protocol`.
    #[derive(Parser)]
    struct StartRunCli {
        #[command(flatten)]
        args: StartRunArgs,
    }

    pub(in crate::implement_epic_commands::tests) fn start_run_v58(
        scratch: &Path,
        epic: &str,
        session: u32,
        extra: &[&str],
    ) -> StartRunArgs {
        let scratch = scratch.display().to_string();
        let session = session.to_string();
        let mut argv = vec![
            "start-run",
            "--scratch",
            &scratch,
            "--epic",
            epic,
            "--session",
            &session,
        ];
        argv.extend_from_slice(extra);
        let matches = <StartRunCli as clap::CommandFactory>::command()
            .try_get_matches_from(argv)
            .expect("start-run arguments");
        StartRunCli::from_arg_matches(&matches)
            .expect("start-run arguments")
            .args
    }

    fn kind_name(kind: ForgeKind) -> &'static str {
        match kind {
            ForgeKind::GitHub => "github",
            ForgeKind::GitLab => "gitlab",
        }
    }

    pub(in crate::implement_epic_commands::tests) fn fixture_dir(
        kind: ForgeKind,
        epic: &str,
    ) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/implement-epic/v58")
            .join(kind_name(kind))
            .join(epic)
    }

    // ---- Playing version 58's session ----------------------------------

    fn op(world: &World, operation: &str, step: &str) -> Vec<String> {
        lines(steps::step(&StepArgs {
            run: world.run.dir.clone(),
            operation: operation.to_owned(),
            step: step.to_owned(),
            argument: None,
        }))
    }

    /// An owner's hand-back for `step`, recorded.
    fn hand_back(world: &World, step: &str, text: &str) -> Vec<String> {
        let dir = world.run.step_dir(step).expect("dir");
        std::fs::write(dir.join("handback.md"), text).expect("handback");
        lines(steps::record(&StepOnlyArgs {
            run: world.run.dir.clone(),
            step: step.to_owned(),
        }))
    }

    /// PRs at `heads`, green CI, and an agreed hand-back.
    fn agree(world: &World, step: &str, prs: &[(&str, &str)]) {
        for (pr, head) in prs {
            world.forge.add_change(pr, &format!("{step}-branch"), head);
            world.forge.state().diffs.insert(
                (*head).to_owned(),
                Change::from([(
                    format!("{step}.rs"),
                    FileChange {
                        added: vec![step.to_owned()],
                        removed: Vec::new(),
                    },
                )]),
            );
            let project = pr.rsplit_once(['#', '!']).expect("pr").0;
            world.forge.script_checks(
                project,
                head,
                vec![vec![check("test", Conclusion::Success)]],
            );
        }
        let mr: Vec<&str> = prs.iter().map(|(pr, _)| *pr).collect();
        let head: Vec<&str> = prs.iter().map(|(_, head)| *head).collect();
        let recorded = hand_back(
            world,
            step,
            &format!(
                "step: {step}\nverdict: agreed\nmr: {}\nhead: {}\nmerged: -\nlanding: -\ndone_by: -\nred_after: 0\nrounds: 1\nblocking: 1\nother: 0\ncapped: 0\nescalate: none\nfound: none\n",
                mr.join(","),
                head.join(",")
            ),
        );
        assert_eq!(recorded.last().map(String::as_str), Some("next agreed"));
    }

    fn land_step(world: &World, step: &str) -> Vec<String> {
        let output = block_on(land(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            &FakeWorkspace::default(),
            step,
        ))
        .expect("land");
        block_on(record_landing(
            world.dyn_forge(),
            &world.run,
            step,
            &output.join("\n"),
        ))
        .expect("record")
    }

    fn child(world: &World, epic: &str, reference: &str, body: &str) {
        world
            .forge
            .add_issue(reference, &format!("Leaf {reference}"), body);
        world
            .forge
            .state()
            .issues
            .get_mut(reference)
            .expect("child")
            .parent = Some(epic.to_owned());
    }

    fn draft(world: &World, rows: &[(&str, &str, String, &str)]) {
        let mut text = STATE_COLUMNS.join("\t") + "\n";
        for (step, kind, issue, blocked) in rows {
            let _ = writeln!(
                text,
                "{step}\t{kind}\t{issue}\t{blocked}\t-\ttodo\t-\t-\t-\t0\t0\t0\t0\t0\t-"
            );
        }
        let file = world.run.dir.join("draft.tsv");
        std::fs::write(&file, text).expect("draft");
        lines(steps::draft(&DraftArgs {
            run: world.run.dir.clone(),
            file,
            no_skill_steps: false,
        }));
    }

    fn session_checkpoint(world: &World, closed: bool) -> Outcome {
        let transcripts = world.scratch().join("transcripts");
        std::fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
        let file = world.run.dir.join("continue-draft.md");
        std::fs::write(
            &file,
            "#### Where the run stands\nSession 1 ended.\n#### First\nnone.\n#### Instructions\nnone.\n",
        )
        .expect("continuation");
        lines(steps::continuation(&FileArgs {
            run: world.run.dir.clone(),
            file,
        }));
        let outcome = block_on(checkpoint(
            world.dyn_forge(),
            &world.run,
            Some(&transcripts),
            false,
            closed,
        ))
        .expect("checkpoint");
        assert!(
            outcome.lines[0].starts_with("checkpoint "),
            "{:?}",
            outcome.lines
        );
        outcome
    }

    fn setup(kind: ForgeKind) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        for project in [n.app, n.lib] {
            world.forge.add_project(project);
            world.forge.set_tier(project, "run-bot", AccessTier::Write);
        }
        let title = if kind == ForgeKind::GitHub {
            "[EPIC] Ship it"
        } else {
            "Ship it"
        };
        world.forge.add_issue(
            n.epic,
            title,
            "Plan.\n\n| Step | Issue | What |\n|---|---|---|\n| s1 | - | Base |\n\n## Exit\n- all closed\n",
        );
        world
    }

    /// Every step done, the epic closed.
    fn finished(kind: ForgeKind) -> World {
        let n = names(kind);
        let world = setup(kind);
        let base = format!("{}#2", n.lib);
        child(&world, n.epic, &base, "Base");
        draft(&world, &[("s1", "issue", base, "-")]);
        op(&world, "start", "s1");
        agree(
            &world,
            "s1",
            &[(&format!("{}{}11", n.lib, n.change), "a1a1a1a")],
        );
        assert_eq!(land_step(&world, "s1")[0], "step s1 merged");
        op(&world, "close", "s1");
        session_checkpoint(&world, false);
        let finish =
            block_on(finish_epic(world.dyn_forge(), &world.run, "Shipped.")).expect("finish");
        assert_eq!(finish.code, 0, "{:?}", finish.lines);
        session_checkpoint(&world, true);
        world
    }

    /// A disputed step and its person step, an agreed step not landed with a
    /// short head, an agreed reformat, a step with two PRs (one merged, one
    /// open), waiting rows and found rows.
    fn live(kind: ForgeKind) -> World {
        let n = names(kind);
        let world = setup(kind);
        let issue = |project: &str, number: u32| format!("{project}#{number}");
        let pr = |project: &str, number: u32| format!("{project}{}{number}", n.change);
        for (reference, body) in [
            (issue(n.lib, 2), "Base"),
            (issue(n.app, 3), "Left"),
            (issue(n.lib, 4), "Right"),
            (issue(n.app, 5), "Join"),
            (issue(n.app, 6), "Format app\n```reformat\nmake fmt\n```\n"),
            (issue(n.app, 9), "Sign the release"),
        ] {
            child(&world, n.epic, &reference, body);
        }
        draft(
            &world,
            &[
                ("s1", "issue", issue(n.lib, 2), "-"),
                ("s2", "issue", issue(n.app, 3), "s1"),
                ("s3", "issue", issue(n.lib, 4), "s1"),
                ("s4", "issue", issue(n.app, 5), "s1"),
                ("r1", "reformat", issue(n.app, 6), "-"),
                ("p1", "person", issue(n.app, 9), "-"),
            ],
        );
        let run = &world.run;
        lines(steps::waiting_add(&WaitingAddArgs {
            run: run.dir.clone(),
            kind: "person".to_owned(),
            reference: "p1".to_owned(),
            holds: "-".to_owned(),
            why: "sign the release".to_owned(),
            lift: None,
        }));

        // s1 lands and is done.
        op(&world, "start", "s1");
        agree(&world, "s1", &[(&pr(n.lib, 11), "a1a1a1a")]);
        assert_eq!(land_step(&world, "s1")[0], "step s1 merged");
        op(&world, "close", "s1");

        // s2: a disputed finding and the person step it made.
        op(&world, "start", "s2");
        let pr2 = pr(n.app, 12);
        world.forge.add_change(&pr2, "s2-branch", "b2b2b2b");
        let recorded = hand_back(
            &world,
            "s2",
            &"step: s2\nverdict: escalate\nmr: PR\nhead: b2b2b2b\nmerged: -\nlanding: -\ndone_by: -\nred_after: 0\nrounds: 2\nblocking: 2\nother: 1\ncapped: 1\nescalate: disputed findings-3.md 2\nfound: none\n".replace("PR", &pr2),
        );
        assert_eq!(
            recorded,
            ["escalate disputed findings-3.md 2", "next escalate"]
        );
        let body = run.dir.join("finding.md");
        std::fs::write(&body, "Both readings of finding 2.").expect("body");
        let person = lines(steps::found(&FoundArgs {
            run: run.dir.clone(),
            kind: "person".to_owned(),
            step: "s2".to_owned(),
            project: n.app.to_owned(),
            title: "Decide finding 2".to_owned(),
            body_file: body.clone(),
            bug_of: None,
            holds: Some("s2".to_owned()),
            ..FoundArgs::default()
        }));
        assert!(person[0].starts_with("found person "), "{person:?}");
        let bug = lines(steps::found(&FoundArgs {
            run: run.dir.clone(),
            kind: "bug".to_owned(),
            step: "s2".to_owned(),
            project: n.lib.to_owned(),
            title: "Base leaks".to_owned(),
            body_file: body,
            bug_of: Some("s1".to_owned()),
            holds: None,
            ..FoundArgs::default()
        }));
        assert!(bug[0].starts_with("found bug "), "{bug:?}");

        // s3: agreed, not landed, at a short head.
        op(&world, "start", "s3");
        agree(&world, "s3", &[(&pr(n.lib, 13), "c3c3c3c")]);

        // s4: two PRs; a person merged the first one, the second is open.
        op(&world, "start", "s4");
        let first = pr(n.app, 14);
        agree(
            &world,
            "s4",
            &[(&first, "d4d4d4d"), (&pr(n.lib, 15), "e5e5e5e")],
        );
        let mut state = world.forge.state();
        let change = state.changes.get_mut(&first).expect("first");
        change.state = ChangeState::Merged;
        change.merge_commit = Some("f6f6f6f".to_owned());
        drop(state);
        live_reformat(&world, n.app);
        session_checkpoint(&world, false);
        world
    }

    /// r1: a reformat agreed, not landed.
    fn live_reformat(world: &World, app: &str) {
        let run = &world.run;

        let workspace = FakeWorkspace {
            formatted: Formatted {
                changed: true,
                files: 3,
                lines: 40,
            },
            ..FakeWorkspace::default()
        };
        world.forge.script_checks(
            app,
            "c0ffee1",
            vec![vec![check("test", Conclusion::Success)]],
        );
        let made = block_on(reformat_make(
            world.dyn_forge(),
            &world.pace,
            run,
            &workspace,
            "r1",
        ))
        .expect("make");
        block_on(reformat_settle(
            world.dyn_forge(),
            run,
            "r1",
            &made.join("\n"),
        ))
        .expect("settle make");
        let checked = block_on(reformat_recheck(
            world.dyn_forge(),
            &world.pace,
            run,
            &workspace,
            "r1",
        ))
        .expect("recheck");
        let agreed = block_on(reformat_settle(
            world.dyn_forge(),
            run,
            "r1",
            &checked.join("\n"),
        ))
        .expect("settle check");
        assert_eq!(agreed.last().map(String::as_str), Some("next land r1"));
    }

    // ---- Freezing and loading the fake forge ---------------------------

    fn comments_json(comments: &[Comment]) -> Value {
        comments
            .iter()
            .map(|comment| {
                json!({
                    "id": comment.id,
                    "author": comment.author,
                    "trusted": comment.trusted,
                    "body": comment.body,
                })
            })
            .collect()
    }

    fn comments_from(value: &Value) -> Vec<Comment> {
        value
            .as_array()
            .expect("comments")
            .iter()
            .map(|comment| Comment {
                id: text(&comment["id"]),
                author: text(&comment["author"]),
                // The frozen files hold no id; the run's account wrote them all.
                author_id: run_account().id,
                trusted: comment["trusted"].as_bool().expect("trusted"),
                body: text(&comment["body"]),
                created_at: String::new(),
                system: false,
            })
            .collect()
    }

    fn text(value: &Value) -> String {
        value.as_str().expect("text").to_owned()
    }

    fn optional(value: &Value) -> Option<String> {
        value.as_str().map(str::to_owned)
    }

    fn status_name(status: Option<ChildStatus>) -> Value {
        status.map_or(Value::Null, |status| json!(format!("{status:?}")))
    }

    fn status_from(value: &Value) -> Option<ChildStatus> {
        value.as_str().map(|name| match name {
            "ToDo" => ChildStatus::ToDo,
            "InProgress" => ChildStatus::InProgress,
            "Done" => ChildStatus::Done,
            "NotPlanned" => ChildStatus::NotPlanned,
            other => panic!("unknown status {other}"),
        })
    }

    /// The fake forge as files: the epic body and everything else.
    fn freeze(world: &World, epic: &str) -> (String, String) {
        let state = world.forge.state();
        let issues: serde_json::Map<String, Value> = state
            .issues
            .iter()
            .map(|(reference, issue)| {
                let body = if reference == epic {
                    Value::Null
                } else {
                    json!(issue.body)
                };
                let closer = match &issue.closer {
                    None => Value::Null,
                    Some(Closer::Other(_)) => json!("other"),
                    Some(Closer::Change(url)) => json!({ "change": url }),
                };
                (
                    reference.clone(),
                    json!({
                        "title": issue.title,
                        "body": body,
                        "open": issue.open,
                        "status": status_name(issue.status),
                        "labels": issue.labels,
                        "parent": issue.parent,
                        "closer": closer,
                        "comments": comments_json(&issue.comments),
                    }),
                )
            })
            .collect();
        let changes: serde_json::Map<String, Value> = state
            .changes
            .iter()
            .map(|(reference, change)| {
                (
                    reference.clone(),
                    json!({
                        "project": change.project,
                        "state": format!("{:?}", change.state),
                        "head": change.head,
                        "branch": change.branch,
                        "base": change.base,
                        "draft": change.draft,
                        "merge_commit": change.merge_commit,
                        "mergeable": format!("{:?}", change.mergeable),
                        "merge_base": change.merge_base,
                        "comments": comments_json(&change.comments),
                    }),
                )
            })
            .collect();
        let projects: Vec<&String> = state.settings.keys().collect();
        let forge = json!({
            "projects": projects,
            "next_number": state.next_number,
            "issues": issues,
            "changes": changes,
        });
        (
            state.issues[epic].body.clone(),
            serde_json::to_string_pretty(&forge).expect("json") + "\n",
        )
    }

    /// A fresh world on the frozen fake forge.
    pub(in crate::implement_epic_commands::tests) fn load(kind: ForgeKind, dir: &Path) -> World {
        let world = World::new(kind, names(kind).epic);
        load_into(&world, kind, dir);
        world
    }

    /// Put the fixture in `dir` on `world`'s fake forge.
    pub(in crate::implement_epic_commands::tests) fn load_into(
        world: &World,
        kind: ForgeKind,
        dir: &Path,
    ) {
        let n = names(kind);
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).expect(name);
        let epic_body = read("epic.txt");
        let forge: Value = serde_json::from_str(&read("forge.json")).expect("forge.json");
        for project in forge["projects"].as_array().expect("projects") {
            world.forge.add_project(project.as_str().expect("project"));
        }
        let mut state = world.forge.state();
        state.next_number = forge["next_number"].as_u64().expect("next_number");
        for (reference, issue) in forge["issues"].as_object().expect("issues") {
            let body = if reference == n.epic {
                epic_body.clone()
            } else {
                text(&issue["body"])
            };
            let closer = match &issue["closer"] {
                Value::Null => None,
                Value::String(_) => Some(Closer::Other(None)),
                change => Some(Closer::Change(text(&change["change"]))),
            };
            state.issues.insert(
                reference.clone(),
                FakeIssue {
                    title: text(&issue["title"]),
                    body,
                    open: issue["open"].as_bool().expect("open"),
                    status: status_from(&issue["status"]),
                    labels: issue["labels"]
                        .as_array()
                        .expect("labels")
                        .iter()
                        .map(text)
                        .collect(),
                    comments: comments_from(&issue["comments"]),
                    closer,
                    parent: optional(&issue["parent"]),
                    author: Some(run_account()),
                    edits: Vec::new(),
                    edits_unreadable: false,
                    resolution: None,
                    closed_at: None,
                },
            );
        }
        for (reference, change) in forge["changes"].as_object().expect("changes") {
            let state_name = text(&change["state"]);
            let mergeable = text(&change["mergeable"]);
            state.changes.insert(
                reference.clone(),
                FakeChange {
                    project: text(&change["project"]),
                    state: match state_name.as_str() {
                        "Open" => ChangeState::Open,
                        "Merged" => ChangeState::Merged,
                        "Closed" => ChangeState::Closed,
                        other => panic!("unknown change state {other}"),
                    },
                    head: text(&change["head"]),
                    branch: text(&change["branch"]),
                    base: text(&change["base"]),
                    base_commit: None,
                    draft: change["draft"].as_bool().expect("draft"),
                    merge_commit: optional(&change["merge_commit"]),
                    squash_commit: None,
                    mergeable: match mergeable.as_str() {
                        "Clean" => Mergeability::Clean,
                        "Behind" => Mergeability::Behind,
                        "Conflict" => Mergeability::Conflict,
                        "Pending" => Mergeability::Pending,
                        other => panic!("unknown mergeability {other}"),
                    },
                    stale_base: false,
                    behind: false,
                    queue: false,
                    merge_base: optional(&change["merge_base"]),
                    comments: comments_from(&change["comments"]),
                    squash: None,
                    squash_on_merge: None,
                    checking: false,
                    source_project: Some(text(&change["project"])),
                    size: None,
                    merge_base_head: None,
                    title: String::new(),
                    description: String::new(),
                },
            );
        }
        state.calls.clear();
        drop(state);
    }

    // ---- Resuming under protocol 1 -------------------------------------

    fn record(out: &mut String, name: &str, result: Result<Outcome, String>) -> Option<Outcome> {
        let _ = writeln!(out, "$ {name}");
        match result {
            Ok(outcome) => {
                let _ = writeln!(out, "exit {}", outcome.code);
                for line in &outcome.lines {
                    out.push_str(line);
                    out.push('\n');
                }
                Some(outcome)
            }
            Err(why) => {
                let _ = writeln!(out, "refused {why}");
                None
            }
        }
    }

    /// Mask what changes from run to run: paths and times.
    fn mask(text: &str, scratch: &Path) -> String {
        let mut text = text.to_owned();
        for root in [
            scratch.to_path_buf(),
            scratch.canonicalize().expect("scratch"),
        ] {
            text = text.replace(&root.display().to_string(), "<scratch>");
        }
        let times = regex::Regex::new(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ").expect("regex");
        let keys = regex::Regex::new(r"\d{8}T\d{6}Z").expect("regex");
        let text = times.replace_all(&text, "<time>");
        keys.replace_all(&text, "<key>").into_owned()
    }

    /// Resume the fixture as a version-58 session 2 would, under protocol 1.
    fn resume(kind: ForgeKind, dir: &Path) -> String {
        let n = names(kind);
        let world = load(kind, dir);
        let mut out = String::new();
        let started = record(
            &mut out,
            "start-run",
            start_run(&start_run_v58(&world.scratch().join("s2"), n.epic, 2, &[])),
        );
        if let Some(started) = started {
            let run = Run {
                dir: PathBuf::from(started.lines[0].strip_prefix("run ").expect("run line")),
            };
            record(&mut out, "next", steps::next(&run));
            record(
                &mut out,
                "sync",
                sync_verb(&RunArgs {
                    run: run.dir.clone(),
                }),
            );
            record(
                &mut out,
                "check-waiting",
                block_on(check_waiting(world.dyn_forge(), &run)).map(Outcome::ok),
            );
            let transcripts = world.scratch().join("transcripts");
            std::fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
            // #9183: a protocol-1 checkpoint reads no panel usage rows, not
            // even one that protocol 2 could not price.
            let step = run
                .table()
                .ok()
                .and_then(|table| table.steps.first().map(|step| step.name.clone()));
            if let Some(step) = step {
                let usage = format!(
                    "{}\n{step}\treview\t1\tcodex\t1\tgpt-0.1-unpriced\t9\t0\t0\t9\t0\t1\t-\t-\tok\t0\tmetered\n",
                    larch_core::implement_epic::cost::cli::USAGE_HEADER
                );
                let dir = run.dir.join("steps").join(&step);
                std::fs::create_dir_all(&dir).expect("step dir");
                std::fs::write(dir.join("cli-usage.tsv"), usage).expect("usage rows");
            }
            record(
                &mut out,
                "checkpoint",
                block_on(checkpoint(
                    world.dyn_forge(),
                    &run,
                    Some(&transcripts),
                    false,
                    false,
                )),
            );
            // #9176's probe is a new command: a protocol-1 session never runs it.
            assert!(
                !run.dir
                    .join(crate::implement_epic_commands::reviewers::LOG)
                    .exists()
            );
        }
        let audit = world.scratch().join("audit");
        let audit = audited(&world.forge, n.epic, &audit).expect("audit");
        out.push_str("$ audit-epic-run read\n");
        out.push_str(&audit.lines.join("\n"));
        out.push('\n');
        for name in ["sessions.tsv", "timeline.tsv", "faults.tsv", "evidence.tsv"] {
            let _ = write!(out, "## {name}\n{}", audit.file(name));
        }
        let state = world.forge.state();
        out.push_str("## epic body\n");
        out.push_str(&state.issues[n.epic].body);
        out.push_str("## forge writes\n");
        for call in &state.calls {
            out.push_str(call);
            out.push('\n');
        }
        drop(state);
        mask(&out, world.scratch())
    }

    const EPICS: [&str; 2] = ["finished", "live"];

    fn played(kind: ForgeKind, epic: &str) -> World {
        if epic == "finished" {
            finished(kind)
        } else {
            live(kind)
        }
    }

    /// Run on the version-58 tree only, to make the frozen files.
    #[test]
    #[ignore = "writes the version-58 fixtures; run on the version-58 tree"]
    fn write_version_58_fixtures() {
        if std::env::var("LARCH_WRITE_V58_FIXTURES").is_err() {
            return;
        }
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for epic in EPICS {
                let dir = fixture_dir(kind, epic);
                std::fs::create_dir_all(&dir).expect("fixture dir");
                let (body, forge) = {
                    let world = played(kind, epic);
                    freeze(&world, names(kind).epic)
                };
                std::fs::write(dir.join("epic.txt"), body).expect("epic.txt");
                std::fs::write(dir.join("forge.json"), forge).expect("forge.json");
                std::fs::write(dir.join("golden.txt"), resume(kind, &dir)).expect("golden");
            }
        }
    }

    fn resumes_as_version_58_did(kind: ForgeKind) {
        for epic in EPICS {
            let dir = fixture_dir(kind, epic);
            let golden = std::fs::read_to_string(dir.join("golden.txt")).expect("golden");
            assert_eq!(resume(kind, &dir), golden, "{}", dir.display());
        }
    }

    #[test]
    fn protocol_one_resumes_the_version_58_fixtures_on_github() {
        resumes_as_version_58_did(ForgeKind::GitHub);
    }

    #[test]
    fn protocol_one_resumes_the_version_58_fixtures_on_gitlab() {
        resumes_as_version_58_did(ForgeKind::GitLab);
    }

    fn protocol_two_waits_for_the_migration(kind: ForgeKind) {
        let n = names(kind);
        let dir = fixture_dir(kind, "live");
        let world = load(kind, &dir);
        let before = world.forge.state().issues[n.epic].body.clone();
        let scratch = world.scratch().join("p2");
        let refused = start_run(&start_run_v58(&scratch, n.epic, 2, &["--protocol", "2"]));
        assert_eq!(
            refused.map(|outcome| outcome.lines),
            Err("protocol-1 records: the first loop-start of a protocol-2 loop, or `implement-epic migrate`, moves them to protocol 2 first".to_owned())
        );
        assert!(!scratch.exists(), "nothing written");
        assert_eq!(world.forge.state().issues[n.epic].body, before);
        assert_eq!(world.forge.state().calls, Vec::<String>::new());
    }

    #[test]
    fn protocol_two_refuses_the_live_version_58_fixtures() {
        protocol_two_waits_for_the_migration(ForgeKind::GitHub);
        protocol_two_waits_for_the_migration(ForgeKind::GitLab);
    }
}
