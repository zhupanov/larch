//! Where a step's round files go, and what may go there (#9786). Every post of
//! one takes a [`Destination`], which only [`establish`] makes, so no command
//! posts on a PR its own arguments alone call the step's.

use super::{
    Run, all_file_names, checkpoint,
    round_files::{self, check_pr, read_carried},
    round_inputs::{associated, known, trusted},
    steps::settle_files,
};
use larch_adapters::{PathIntent, TemporaryRoot, read_utf8};
use larch_core::implement_epic::{
    forge::RunForge,
    inputs::{self, Inputs},
    publishing::{self, Kind},
    table::project_of,
};
use std::{collections::BTreeSet, fs, path::Path, path::PathBuf};

/// A step's first PR, shown to be it, where its round files go.
#[derive(Clone, Debug)]
pub struct Destination {
    pub(super) step: String,
    pub(super) dir: PathBuf,
    pub(super) pr: String,
    migrated: bool,
}

/// The first PR each of the step's reservations `round-<n>` names. A
/// reservation holds what its call was given, so it proves the order alone.
fn reserved(dir: &Path) -> Result<BTreeSet<String>, String> {
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut firsts = BTreeSet::new();
    for name in names {
        let path = dir.join(&name);
        let number = name.strip_prefix("round-");
        if number.is_some_and(|n| n.parse::<u32>().is_ok())
            && fs::symlink_metadata(&path).is_ok_and(|entry| entry.is_file())
        {
            let text = fs::read_to_string(&path).map_err(|error| format!("{name}: {error}"))?;
            let prs = text.trim_end().split_once('\t').map(|(_, prs)| prs);
            let first = prs.and_then(|prs| prs.split(',').next());
            firsts.extend(first.filter(|pr| *pr != "-").map(str::to_owned));
        }
    }
    Ok(firsts)
}

/// Show that `pr` is `step`'s first PR, for a file of `round`.
///
/// The state table says it. Before the first hand-back it lists none: then the
/// rounds' records and reservations give the order, all alike, and the PR is
/// [`associated`] with the step by more than the call. With neither, a PR that
/// targets its project's default branch is the first.
///
/// # Errors
/// A PR in no form, another than the first, two sources that differ, and a PR
/// nothing shows to be the step's.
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
    let to = Destination {
        step: step.to_owned(),
        dir: dir.clone(),
        pr: pr.to_owned(),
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
    let mut firsts = reserved(&dir)?;
    firsts.extend(
        inputs::records(step, &files).filter_map(|record| record.references().into_iter().next()),
    );
    if let Some(other) = firsts.iter().find(|first| *first != pr) {
        return Err(format!(
            "a round of step {step} names {other} as its first PR, not {pr}: hand back, so that the state table records the step's PRs"
        ));
    }
    let change = forge.read_change(pr).await;
    let change = change.map_err(|error| format!("cannot read {pr}: {error}"))?;
    if firsts.is_empty() {
        let project = project_of(pr).unwrap_or_default();
        let settings = forge.settings(project).await;
        let settings = settings.map_err(|error| format!("cannot read {project}: {error}"))?;
        if change.base != settings.default_branch {
            return Err(format!(
                "nothing shows {pr} to be step {step}'s first PR: reserve a round with `round --prs <the step's PRs in order>`"
            ));
        }
    }
    associated(forge, run, step, &dir, &files, &[change]).await?;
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
    // A list of carried copies that cannot be read, which the fetch mends,
    // lets no local file show anything.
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
        publishing::check(&self.step, file, text, &files, self.migrated)
    }

    /// The text of the step's own `file`, checked for a post.
    ///
    /// # Errors
    /// A name of no public round file, told before anything is read; an entry
    /// that is no regular file of the step directory, any link among them; a
    /// carried copy; and what [`Destination::check`] refuses.
    pub(super) fn read(&self, file: &str) -> Result<String, String> {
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
        let carried = read_carried(&self.dir)?;
        if carried.names.iter().any(|name| name == file) {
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
