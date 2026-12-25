//! `implement-epic merge-target` (#9195): a conflict round after agreement
//! merges the PR's current target branch into the PR's branch, in the owner's
//! clone.
//!
//! The target branch and the target project's clone URL come from the forge:
//! the base repository on GitHub, the target project on GitLab, even for a
//! fork PR. The branch is fetched from there through the remote
//! `larch-target` and merged with `--no-ff`; nothing is ever rebased or
//! force-pushed, so every reviewed commit stays an ancestor of the new head.
//! Conflicted Markdown paths go to `rows` first. The round's findings file
//! and a `conflict` note are its record.

use super::{
    Outcome, Run, Verb,
    binding::with_forge,
    clone::{Git, failed, git_ref},
    rows,
};
use clap::Args;
use larch_adapters::{
    CommitRequest, FetchMode, FetchRequest, GitRefspec, GitRemote, GitUrl, GixRepository,
    MergeRequest, RemoteMutationRequest, runtime::LarchRuntime,
};
use larch_core::{
    Head, RepositoryRead as _, Revision, StatusOptions,
    implement_epic::{
        conflict_round::{ConflictNote, Record, Target, conflict_findings, path_list},
        forge::{ChangeRequest, RunForge},
        table::project_of,
        timeline::{self, Agreed, Form as _, LandingNote},
        utc_now,
    },
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// `merge-target`'s arguments.
#[derive(Args)]
pub struct MergeTargetArgs {
    /// The session's run directory.
    #[arg(long)]
    pub run: PathBuf,
    /// The step whose round this is.
    #[arg(long)]
    pub step: String,
    /// The round `round` reserved, or the one `land-record` wrote.
    #[arg(long)]
    pub round: u32,
    /// The PR whose target is merged in.
    #[arg(long)]
    pub pr: String,
    /// The owner's clone, on the PR's branch at its current head.
    #[arg(long)]
    pub clone: PathBuf,
}

/// The remote the target is fetched through.
const REMOTE: &str = "larch-target";

/// The heading line of a conflict round's one finding.
const HEADING: &str = "## 1. blocking: a conflict with ";

/// Whether a findings file is a conflict round's: its record lines, then
/// the conflict heading.
fn is_conflict_findings(text: &str) -> bool {
    Record::parse(text).is_some() && text.lines().any(|line| line.starts_with(HEADING))
}

/// The landing's why, the line under a conflict round's heading.
fn findings_why(text: &str) -> Option<String> {
    let mut lines = text.lines().skip_while(|line| !line.starts_with(HEADING));
    lines.next()?;
    lines.next().map(str::to_owned)
}

/// The why of the step's last logged landing that ended in a conflict of
/// `pr` (`note: landing: ends conflict <PR>: <why>`).
fn logged_why(dir: &Path, pr: &str) -> Option<String> {
    let log = fs::read_to_string(dir.join("log.md")).ok()?;
    log.lines().rev().find_map(|line| {
        let (_, text) = line.split_once(" note: ")?;
        match LandingNote::parse(text)? {
            LandingNote::Conflict { pr: logged, why } if logged == pr => Some(why),
            _ => None,
        }
    })
}

/// The heads of the step's last logged `agreed` line, the ones an owner's own
/// landing gave `land`; empty when it logged none.
fn logged_heads(dir: &Path) -> Vec<String> {
    let Ok(log) = fs::read_to_string(dir.join("log.md")) else {
        return Vec::new();
    };
    log.lines()
        .rev()
        .find_map(|line| Agreed::parse(line.split_once(" agreed: ")?.1))
        .map_or_default(|agreed| agreed.heads)
}

/// Refuse a clone that is not on the PR's source branch at the PR's current
/// head, has uncommitted changes, or is on the target branch.
fn check_clone(clone: &Path, change: &ChangeRequest, pr: &str) -> Result<GixRepository, String> {
    let at = clone.display();
    let repository =
        GixRepository::open(clone).map_err(|error| format!("{at} is no git clone: {error}"))?;
    let head = repository
        .head()
        .map_err(|error| format!("{at}: HEAD cannot be read: {error}"))?;
    let (branch, commit) = match &head {
        Head::Symbolic { name, target } => (
            String::from_utf8_lossy(name.as_bytes())
                .strip_prefix("refs/heads/")
                .map(str::to_owned),
            Some(target.to_hex()),
        ),
        Head::Detached { target } => (None, Some(target.to_hex())),
        Head::Unborn { .. } => (None, None),
    };
    if branch.as_deref() == Some(change.base.as_str()) {
        return Err(format!(
            "{at} is on the target branch {}: check out {pr}'s branch {}",
            change.base, change.branch
        ));
    }
    if branch.as_deref() != Some(change.branch.as_str()) {
        return Err(format!(
            "{at} is not on {pr}'s branch {}: check it out first",
            change.branch
        ));
    }
    if commit.as_deref() != Some(change.head.as_str()) {
        return Err(format!(
            "{at} is at {}, not at {pr}'s current head {}",
            commit.as_deref().unwrap_or("no commit"),
            change.head
        ));
    }
    let status = repository
        .local_status(&StatusOptions {
            pathspecs: Vec::new(),
            include_untracked: false,
            include_ignored: false,
        })
        .map_err(|error| format!("{at}: its status cannot be read: {error}"))?;
    if status.is_dirty() {
        return Err(format!(
            "{at} has uncommitted changes: commit or drop them first"
        ));
    }
    Ok(repository)
}

/// The owner's git in its clone, with the owner's own configuration.
struct Owner {
    runtime: LarchRuntime,
    git: Git,
}

impl Owner {
    /// Point the remote `larch-target` at `url`, adding it when missing.
    fn set_remote(&self, repository: &GixRepository, url: &str) -> Result<(), String> {
        let name = GitRemote::new(REMOTE).map_err(|error| error.to_string())?;
        let url = GitUrl::new(url).map_err(|error| error.to_string())?;
        let there = repository
            .remotes()
            .map_err(|error| format!("the clone's remotes cannot be read: {error}"))?
            .iter()
            .any(|remote| remote.name == REMOTE.as_bytes());
        let request = if there {
            RemoteMutationRequest::SetUrl { name, url }
        } else {
            RemoteMutationRequest::Add { name, url }
        };
        self.runtime
            .block_on(
                self.git
                    .cli()?
                    .remote_mutation(request, &self.git.cancellation),
            )
            .map_err(|error| failed(&format!("set the remote {REMOTE}"), &error))?;
        Ok(())
    }

    /// Fetch the target branch into `refs/remotes/larch-target/<branch>`.
    fn fetch(&self, branch: &str) -> Result<String, String> {
        let tracking = format!("refs/remotes/{REMOTE}/{branch}");
        let request = FetchRequest {
            remote: GitRemote::new(REMOTE).map_err(|error| error.to_string())?,
            refspec: Some(
                GitRefspec::new(format!("+refs/heads/{branch}:{tracking}"))
                    .map_err(|error| error.to_string())?,
            ),
            quiet: true,
            no_tags: true,
            mode: FetchMode::Standard,
        };
        self.runtime
            .block_on(self.git.cli()?.fetch(request, &self.git.cancellation))
            .map_err(|error| failed(&format!("fetch the target branch {branch}"), &error))?;
        Ok(tracking)
    }

    /// `git commit --no-edit`, concluding the merge.
    fn commit(&self) -> Result<(), String> {
        let request = CommitRequest {
            message: None,
            amend: false,
            no_edit: true,
            allow_empty: false,
            only: false,
            pathspec_from_file: None,
            pathspec_file_nul: false,
            paths: Vec::new(),
        };
        self.runtime
            .block_on(self.git.cli()?.commit(request, &self.git.cancellation))
            .map_err(|error| failed("commit the merge", &error))?;
        Ok(())
    }
}

fn resolve(repository: &GixRepository, revision: &str) -> Result<String, String> {
    repository
        .resolve_revision(&Revision::new(format!("{revision}^{{commit}}")))
        .map(|id| id.to_hex())
        .map_err(|error| format!("cannot resolve {revision}: {error}"))
}

/// What the merge left: who resolved it, else the paths still unmerged.
enum Merged {
    Clean(&'static str),
    Left(Vec<String>),
}

impl Owner {
    /// Merge `target` with `--no-ff`; on a conflict, `rows` on the
    /// conflicted `.md` paths, logged in `step`'s log, and a commit when
    /// nothing is left. Returns the conflicted paths and what was left.
    fn merge(
        &self,
        clone: &Path,
        target: &str,
        message: String,
        logged: (&Run, &str),
    ) -> Result<(Vec<String>, Merged), String> {
        let merge = MergeRequest::NoFastForward {
            theirs: git_ref(target)?,
            message: message.into(),
        };
        let Err(error) = self
            .runtime
            .block_on(self.git.cli()?.merge(merge, &self.git.cancellation))
        else {
            return Ok((Vec::new(), Merged::Clean("git")));
        };
        let conflicted = rows::unmerged_paths(clone)?;
        if conflicted.is_empty() {
            return Err(failed(&format!("merge {target}"), &error));
        }
        let markdown = rows::markdown(&conflicted);
        if !markdown.is_empty() && rows::merge_rows(clone, &markdown, Some(logged))?.code == 0 {
            self.commit()?;
            return Ok((conflicted, Merged::Clean("rows")));
        }
        let left = rows::unmerged_paths(clone)?;
        Ok((conflicted, Merged::Left(left)))
    }
}

/// Refuse a round `round` has not reserved.
pub(super) fn reserved(dir: &Path, round: u32, step: &str) -> Result<(), String> {
    if dir.join(format!("round-{round}")).exists() {
        return Ok(());
    }
    Err(format!(
        "round {round} of {step} is not reserved: reserve it with `round`"
    ))
}

/// The PRs `round --prs` listed in reservation `round-<round>`; none for a
/// round not reserved or reserved with no PR (`-`).
fn reserved_prs(dir: &Path, round: u32) -> Vec<String> {
    let Ok(text) = fs::read_to_string(dir.join(format!("round-{round}"))) else {
        return Vec::new();
    };
    text.lines()
        .next()
        .and_then(|line| line.split_once('\t'))
        .map_or_default(|(_, prs)| {
            prs.split(',')
                .map(str::trim)
                .filter(|pr| !pr.is_empty() && *pr != "-")
                .map(str::to_owned)
                .collect()
        })
}

/// A round that passed `checked_round`.
struct Checked {
    /// The step's PRs, in order: the state's, else the reservation's, else
    /// the PR whose landing the log ends in a conflict.
    prs: Vec<String>,
    /// The agreed heads, or `None` before any agreement: then the PRs'
    /// current heads are the record's.
    heads: Option<Vec<String>>,
    /// The why of a round `land-record` wrote.
    why: Option<String>,
}

/// The step's PRs and agreed heads and the landing's why, once the step,
/// the PR and the round pass: a round `land-record` wrote (its why), or one
/// `round` reserved.
///
/// An owner's own landing, and its CI wait, write no table, so the state may
/// list none of the step's PRs or heads yet. With no PR listed, a PR the
/// round's reservation lists (`round --prs`), or whose landing the step's log
/// ends in a conflict, is the step's. A round `land-record` wrote takes the
/// state's heads, which the session's landing used; a round `round` reserved
/// takes the step's last logged `agreed` line's, which the owner gave `land`.
/// Either falls back to the other, and with neither (a conflict before
/// agreement) to the PRs' current heads.
fn checked_round(run: &Run, args: &MergeTargetArgs) -> Result<Checked, String> {
    let table = run.table()?;
    let step = table
        .get(&args.step)
        .ok_or_else(|| format!("no step `{}`", args.step))?;
    let dir = run.step_dir(&args.step)?;
    let round = args.round;
    let mut prs = if step.mr.is_empty() {
        reserved_prs(&dir, round)
    } else {
        step.mr.clone()
    };
    if !prs.contains(&args.pr) {
        if !step.mr.is_empty() || logged_why(&dir, &args.pr).is_none() {
            return Err(format!("{} is none of {}'s PRs", args.pr, args.step));
        }
        prs.push(args.pr.clone());
    }
    let (written, why) = match fs::read_to_string(dir.join(format!("findings-{round}.md"))) {
        Ok(text) if is_conflict_findings(&text) => (true, findings_why(&text)),
        Ok(_) => {
            return Err(format!(
                "findings-{round}.md is no conflict round's file: reserve a round with `round`"
            ));
        }
        Err(_) => {
            reserved(&dir, round, &args.step)?;
            (false, None)
        }
    };
    let order = if written {
        [step.head.clone(), logged_heads(&dir)]
    } else {
        [logged_heads(&dir), step.head.clone()]
    };
    let heads = order.into_iter().find(|heads| !heads.is_empty());
    Ok(Checked { prs, heads, why })
}

/// A PR as the forge reads it, and its target project's clone URL.
///
/// # Errors
/// Names what could not be read.
pub(super) async fn change_and_url(
    forge: &dyn RunForge,
    pr: &str,
    project: &str,
) -> Result<(ChangeRequest, String), String> {
    let change = forge
        .read_change(pr)
        .await
        .map_err(|error| format!("cannot read {pr}: {error}"))?;
    let url = forge
        .settings(project)
        .await
        .map_err(|error| format!("cannot read {project}'s settings: {error}"))?
        .clone_url;
    Ok((change, url))
}

/// The current heads of `prs`, in order; `change` is `read`'s, already read.
async fn current_heads(
    forge: &dyn RunForge,
    prs: &[String],
    read: &str,
    change: &ChangeRequest,
) -> Result<Vec<String>, String> {
    let mut heads = Vec::new();
    for pr in prs {
        heads.push(if pr == read {
            change.head.clone()
        } else {
            forge
                .read_change(pr)
                .await
                .map_err(|error| format!("cannot read {pr}: {error}"))?
                .head
        });
    }
    Ok(heads)
}

/// The `merge-target` verb: print `resolver <git|rows>` and
/// `clean <new head>`, or `conflicts <paths>` with the merge left in
/// progress; write the round's findings file and log a `conflict` note.
///
/// # Errors
/// Refuses (exit 1) an unknown step or PR, a round neither reserved nor
/// written by `land-record`, and a clone not on the PR's source branch at
/// its current head, with uncommitted changes, or on the target branch.
pub fn merge_target_verb(args: &MergeTargetArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let checked = checked_round(&run, args)?;
    let project = project_of(&args.pr)
        .ok_or_else(|| format!("`{}` names no project", args.pr))?
        .to_owned();
    let (change, url, heads) = with_forge(&run.epic(), async |forge, _| {
        let (change, url) = change_and_url(forge, &args.pr, &project).await?;
        let heads = match checked.heads {
            Some(heads) => heads,
            None => current_heads(forge, &checked.prs, &args.pr, &change).await?,
        };
        Ok((change, url, heads))
    })?;
    let clone = fs::canonicalize(&args.clone)
        .map_err(|error| format!("{}: {error}", args.clone.display()))?;
    let repository = check_clone(&clone, &change, &args.pr)?;
    let owner = Owner {
        runtime: LarchRuntime::new().map_err(|error| error.to_string())?,
        git: Git::new(&clone),
    };
    owner.set_remote(&repository, &url)?;
    let tracking = owner.fetch(&change.base)?;
    let target = resolve(&repository, &tracking)?;
    let message = format!(
        "Merge branch '{}' of {project} into {}",
        change.base, change.branch
    );
    let (conflicted, outcome) =
        owner.merge(&clone, &target, message, (&run, args.step.as_str()))?;
    let dir = run.step_dir(&args.step)?;
    let why = checked
        .why
        .or_else(|| logged_why(&dir, &args.pr))
        .unwrap_or_else(|| format!("{} conflicts with {} at landing", args.pr, change.base));
    let record = Record {
        heads,
        target: Some(Target {
            project,
            branch: change.base.clone(),
            commit: target.clone(),
        }),
        paths: conflicted.clone(),
    };
    super::write_atomic(
        &dir.join(format!("findings-{}.md", args.round)),
        &conflict_findings(&record, &change.base, &change.branch, &why),
    )?;
    let note = ConflictNote {
        round: args.round,
        pr: args.pr.clone(),
        commit: target,
        clean: matches!(outcome, Merged::Clean(_)),
        paths: conflicted,
    };
    run.log(
        &args.step,
        &timeline::line(&utc_now(), "note", &note.to_string()),
    )?;
    Ok(Outcome::ok(match outcome {
        Merged::Clean(resolver) => {
            let merged = GixRepository::open(&clone).map_err(|error| error.to_string())?;
            vec![
                format!("resolver {resolver}"),
                format!("clean {}", resolve(&merged, "HEAD")?),
            ]
        }
        Merged::Left(left) => vec![format!("conflicts {}", path_list(&left))],
    }))
}
