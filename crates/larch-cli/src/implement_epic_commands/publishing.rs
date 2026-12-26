//! Where a step's round files go, and what may go there (#9786). Every post of
//! one takes a [`Destination`], which only [`establish`] makes, so no command
//! posts on a PR its own arguments alone call the step's.

use super::{
    Run, all_file_names, checkpoint,
    round_files::{self, check_pr, is_carried},
    round_inputs::{associated, known, shown, trusted},
    steps::settle_files,
};
use larch_adapters::{PathIntent, TemporaryRoot, read_utf8};
use larch_core::implement_epic::{
    checks::Files,
    forge::{ChangeRequest, RunForge},
    inputs::{self, Inputs},
    publishing::{self, Kind},
    read_evidence,
    table::project_of,
};
use std::{collections::BTreeSet, fs, path::Path, path::PathBuf};

/// A step's first PR, shown to be it, where its round files go.
#[derive(Clone, Debug)]
pub struct Destination {
    pub(super) step: String,
    pub(super) dir: PathBuf,
    pub(super) pr: String,
    /// The PRs shown to be the step's: this one and those of the table and of
    /// the rounds' records.
    prs: Vec<String>,
    migrated: bool,
}

/// The PRs each of the step's reservations `round-<n>` names, in its order. A
/// reservation holds what its call was given, so it shows no PR to be the
/// step's, and [`establish`] holds its order to the forge.
pub(super) fn reserved(dir: &Path) -> Result<Vec<Vec<String>>, String> {
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut reserved = Vec::new();
    for name in names {
        let path = dir.join(&name);
        let number = name.strip_prefix("round-");
        if number.is_some_and(|n| n.parse::<u32>().is_ok())
            && fs::symlink_metadata(&path).is_ok_and(|entry| entry.is_file())
        {
            let text = fs::read_to_string(&path).map_err(|error| format!("{name}: {error}"))?;
            let prs = text.trim_end().split_once('\t').map(|(_, prs)| prs);
            let prs = prs.filter(|prs| *prs != "-");
            reserved.extend(prs.map(|prs| prs.split(',').map(str::to_owned).collect()));
        }
    }
    Ok(reserved)
}

/// The PR of the step that `change` is stacked on: one of `named`, which the
/// step's rounds name, or one the forge has open that is shown to be the
/// step's, whose source branch `change` targets.
async fn lower(
    forge: &dyn RunForge,
    run: &Run,
    (step, dir, files): (&str, &Path, &Files),
    change: &ChangeRequest,
    named: &BTreeSet<String>,
) -> Result<Option<String>, String> {
    let project = project_of(&change.reference).unwrap_or_default();
    let target = change.base.as_str();
    let under = |other: &ChangeRequest| {
        other.reference != change.reference
            && other.branch == target
            && other.source_project.as_deref() == Some(project)
    };
    for pr in named.iter().filter(|pr| project_of(pr) == Some(project)) {
        let other = forge.read_change(pr).await;
        let other = other.map_err(|error| format!("cannot read {pr}: {error}"))?;
        if under(&other) {
            return Ok(Some(other.reference));
        }
    }
    // Every one from the branch: an unrelated PR may share it with the step's.
    let open = forge.changes_from(project, target).await;
    let open = open.map_err(|error| format!("cannot read {project}'s PRs: {error}"))?;
    for pr in open {
        let other = forge.read_change(&pr).await;
        let other = other.map_err(|error| format!("cannot read {pr}: {error}"))?;
        if under(&other) && shown(forge, run, step, dir, files, &other).await? {
            return Ok(Some(other.reference));
        }
    }
    Ok(None)
}

/// Show that `pr` is `step`'s first PR, for a file of `round`.
///
/// The state table says it. Before the first hand-back it lists none: then the
/// rounds' records and reservations give the order, all alike, the PR is
/// [`associated`] with the step by more than the call, and it is stacked on no
/// other PR of the step. With neither, a PR that targets its project's default
/// branch is the first.
///
/// # Errors
/// A PR in no form, another than the first, two sources that differ, a PR
/// stacked on another of the step, and a PR nothing shows to be the step's.
pub(super) async fn establish(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    pr: &str,
    round: Option<u32>,
) -> Result<Destination, String> {
    check_pr(run, pr)?;
    let table = run.table()?;
    let row = table.get(step).ok_or_else(|| format!("no step `{step}`"))?;
    let dir = run.step_dir(step)?;
    let files = trusted(&dir)?;
    let mut prs = known(run, step, &files)?;
    prs.push(pr.to_owned());
    let to = Destination {
        step: step.to_owned(),
        dir: dir.clone(),
        pr: pr.to_owned(),
        prs,
        migrated: checkpoint::migrated(run, step),
    };
    if let Some(round) = round
        && let Some(record) = inputs::of_round(&files, round)?
    {
        let first = record.references().into_iter().next().unwrap_or_default();
        if (record.step.as_str(), first.as_str()) != (step, pr) {
            return Err(format!(
                "{} is step {}'s, on {first}, not step {step}'s on {pr}",
                Inputs::file(round),
                record.step
            ));
        }
    }
    if let Some(first) = row.mr.first() {
        return if first == pr {
            Ok(to)
        } else {
            Err(format!("{pr} is not step {step}'s first PR, {first}"))
        };
    }
    if let Some(other) = table
        .steps
        .iter()
        .find(|row| row.mr.iter().any(|of| of == pr))
    {
        return Err(format!("{pr} is step {}'s, not step {step}'s", other.name));
    }
    let mut orders = reserved(&dir)?;
    orders.extend(inputs::records(step, &files).map(|record| record.references()));
    let mut firsts = orders.iter().filter_map(|prs| prs.first());
    if let Some(other) = firsts.find(|first| *first != pr) {
        return Err(format!(
            "a round of step {step} names {other} as its first PR, not {pr}: hand back, so that the state table records the step's PRs"
        ));
    }
    let change = forge.read_change(pr).await;
    let change = change.map_err(|error| format!("cannot read {pr}: {error}"))?;
    if orders.is_empty() {
        let project = project_of(pr).unwrap_or_default();
        let settings = forge.settings(project).await;
        let settings = settings.map_err(|error| format!("cannot read {project}: {error}"))?;
        if change.base != settings.default_branch {
            return Err(format!(
                "nothing shows {pr} to be step {step}'s first PR: reserve a round with `round --prs <the step's PRs in order>`"
            ));
        }
    }
    associated(
        forge,
        run,
        step,
        &dir,
        &files,
        std::slice::from_ref(&change),
    )
    .await?;
    let named = orders.iter().flatten().filter(|named| *named != pr);
    let named = named.cloned().collect::<BTreeSet<String>>();
    if !orders.is_empty()
        && let Some(other) = lower(forge, run, (step, &dir, &files), &change, &named).await?
    {
        return Err(format!(
            "{pr} is stacked on {other}, another PR of step {step}, so it is not the step's first: hand back, so that the state table records the step's PRs in order"
        ));
    }
    Ok(to)
}

/// Refuse a PR of `prs` that nothing but the call says is `step`'s, before its
/// comments are read as the step's evidence.
pub(super) async fn hold_prs(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    prs: &[String],
) -> Result<(), String> {
    let dir = run.step_dir(step)?;
    // A list of carried copies that cannot be read, which the fetch mends, or
    // an entry that is no regular file lets no local file show anything.
    let files = trusted(&dir).unwrap_or_default();
    let known = known(run, step, &files)?;
    for pr in prs.iter().filter(|pr| !known.contains(pr)) {
        let change = forge.read_change(pr).await;
        let change = change.map_err(|error| format!("cannot read {pr}: {error}"))?;
        associated(forge, run, step, &dir, &files, &[change]).await?;
    }
    Ok(())
}

impl Destination {
    /// Whether `text` may be posted as the step's `file`, by the step's files
    /// and it: a post is judged as it will stand among them.
    pub(super) fn check(&self, file: &str, text: &str) -> Result<(), String> {
        let mut files = settle_files(&self.dir)?;
        if let Some(Kind::Answers(_) | Kind::Decisions(_) | Kind::Inputs(_)) = Kind::of(file) {
            files.extend(trusted(&self.dir)?);
        }
        if !matches!(Kind::of(file), Some(Kind::Triage(_))) {
            files.insert(file.to_owned(), text.to_owned());
        }
        publishing::check((&self.step, &self.prs), file, text, &files, self.migrated)
    }

    /// The text of the step's own `file`, for a post that a comment of it may
    /// already stand for: [`Destination::read`] gives it to the post itself.
    ///
    /// # Errors
    /// An entry that is no regular file of the step directory, or none.
    pub(super) fn local(&self, file: &str) -> Result<String, String> {
        read_evidence(&self.dir.join(file))?.ok_or_else(|| format!("the step has no {file}"))
    }

    /// The text of the step's own `file`, checked for a post.
    ///
    /// # Errors
    /// A name of no public round file, told before anything is read; an entry
    /// that is no regular file of the step directory, any link among them; a
    /// carried copy; and what [`Destination::check`] refuses.
    pub(super) fn read(&self, file: &str) -> Result<String, String> {
        self.read_for(file, false)
    }

    /// [`Destination::read`], of a carried copy too when its post is `owed`:
    /// its own run checked it and was to post it (#9525).
    pub(super) fn read_for(&self, file: &str, owed: bool) -> Result<String, String> {
        let no = |why: &str| format!("{file} was not posted: {why}");
        let Some(kind) = Kind::of(file) else {
            self.check(file, "")?;
            return Err(no("its name is no public round file's"));
        };
        let triage = matches!(kind, Kind::Triage(_));
        let path = self.dir.join(file);
        match fs::symlink_metadata(&path) {
            Ok(entry) if entry.is_file() => {}
            Ok(_) if !triage => return Err(no("it is no regular file")),
            // `settle` says it of a triage, link or none.
            _ if triage => self.check(file, "")?,
            Ok(_) => {}
            Err(error) => return Err(no(&error.to_string())),
        }
        if !owed && is_carried(&self.dir, file)? {
            return Err(no(
                "it is a carried copy nothing verified: run `round-fetch` first",
            ));
        }
        let confined = TemporaryRoot::resolve(Some(&self.dir))
            .and_then(|root| root.confine(&path, PathIntent::Read))
            .map_err(|error| no(&error.to_string()))?;
        let text = read_utf8(&confined).map_err(|error| no(&error.to_string()))?;
        self.check(file, &text)?;
        Ok(text)
    }

    /// The comments' text of `file` that counts on the destination.
    pub(super) async fn counting(
        &self,
        forge: &dyn RunForge,
        file: &str,
    ) -> Result<Option<String>, String> {
        round_files::counting(forge, &self.step, &self.pr, file).await
    }
}
