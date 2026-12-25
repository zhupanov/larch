//! `implement-epic resolution` (#9910): a merge of the target resolved by hand
//! past the step's last fix, given a round of its own so that a reviewer reads
//! the resolution alone, past the caps too.

use super::{
    Outcome, Run, Verb, binding::with_forge, lift_carry, merge_target::reserved, named_step,
    reviewing,
};
use clap::Args;
use larch_core::implement_epic::{
    clone::parse_prs,
    conflict_round::{Record, Target, path_list},
    forge::RunForge,
    identity,
    reviewed::Resolution,
    table::project_of,
};
use std::{collections::BTreeSet, fmt::Write as _, path::PathBuf};

/// `resolution`'s arguments.
#[derive(Args)]
pub struct ResolutionArgs {
    /// The session's run directory.
    #[arg(long)]
    pub run: PathBuf,
    #[arg(long)]
    pub step: String,
    /// The round `round` reserved for the reading.
    #[arg(long)]
    pub round: u32,
    /// The step's PRs in order, comma-separated.
    #[arg(long)]
    pub prs: String,
}

/// One PR's unread resolution, with what its comparison is read from.
struct Found {
    item: Resolution,
    branch: String,
    source: identity::ObjectSource,
}

/// The step's PRs' heads now, and each unread resolution.
async fn find(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    prs: &[String],
) -> Result<(Vec<String>, Vec<Found>), String> {
    let table = run.table()?;
    let step = named_step(&table, step)?;
    let (changes, heads) = reviewing::current(forge, prs).await?;
    let mut found = Vec::new();
    for item in reviewing::resolutions(forge, run, step, prs, &heads).await? {
        found.push(Found {
            branch: changes[item.index].base.clone(),
            source: lift_carry::target_of(forge, &prs[item.index]).await?,
            item,
        });
    }
    Ok((
        changes.into_iter().map(|change| change.head).collect(),
        found,
    ))
}

/// The `resolution` verb: write `findings-<n>.md`, a conflict's round with one
/// finding a PR, its `heads:` the heads the merges were made on, and print
/// `read <PR> <from> <head> <paths>` for each.
///
/// # Errors
/// Refuses a round not reserved or with another findings file, a step the
/// gate blocks for another reason, and one with nothing of the kind to read.
pub fn resolution(args: &ResolutionArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let dir = run.step_dir(&args.step)?;
    let (prs, heads, found) = with_forge(&run.epic(), async |forge, _| {
        let prs = parse_prs(&args.prs, forge.kind())?;
        let (heads, found) = find(forge, &run, &args.step, &prs).await?;
        Ok((prs, heads, found))
    })?;
    reserved(&dir, args.round, &args.step)?;
    let mut before = heads.clone();
    let mut target = None;
    let mut all = BTreeSet::new();
    let mut text = String::new();
    let mut lines = Vec::new();
    for (
        number,
        Found {
            item,
            branch,
            source,
        },
    ) in (1..).zip(&found)
    {
        let pr = &prs[item.index];
        let (Some(first), Some(last)) = (item.merges.first(), item.merges.last()) else {
            continue;
        };
        let paths = lift_carry::resolved_paths(source, &item.merges)?;
        before[item.index].clone_from(&first.parent);
        target.get_or_insert_with(|| Target {
            project: project_of(pr).unwrap_or_default().to_owned(),
            branch: branch.clone(),
            commit: last.target.clone(),
        });
        let ids: Vec<&str> = item.merges.iter().map(|merge| merge.id.as_str()).collect();
        let (ids, listed) = (ids.join(","), path_list(&paths));
        let _ = writeln!(
            text,
            "## {number}. blocking: a conflict with {branch}\n{pr}: {ids} resolved it by hand, and no reviewer has read that: read {listed}\nFix: keep both the agreed change and the target's in {listed}."
        );
        lines.push(format!(
            "read {pr} {} {} {listed}",
            first.parent, heads[item.index]
        ));
        all.extend(paths);
    }
    if lines.is_empty() {
        return Err(format!("{} has no resolution left unread", args.step));
    }
    let record = Record {
        heads: before,
        target,
        paths: all.into_iter().collect(),
    };
    let text = record.render() + &text;
    let name = format!("findings-{}.md", args.round);
    let path = dir.join(&name);
    if path.exists() && super::read_file(&path)? != text {
        return Err(format!("{name} is there with other text"));
    }
    super::write_atomic(&path, &text)?;
    lines.insert(0, format!("wrote {name}"));
    Ok(Outcome::ok(lines))
}
