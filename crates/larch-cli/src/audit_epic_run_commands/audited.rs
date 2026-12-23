//! One audit's `start` and `read` for other modules' tests: what a run wrote,
//! read back by the audit's own readers.

use super::{FiguresArgs, ReadArgs, StartArgs, read, stage, start, write_figures};
use crate::implement_epic_commands::watching::price_table;
use larch_core::{
    audit_epic_run::read_run,
    implement_epic::{
        forge::{AccessTier, ForgeKind, RunForge as _},
        records::marked_name,
        settings::Settings,
        table::project_of,
    },
};
use larch_test_support::FakeRunForge;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// An audit whose epic was read.
pub struct Audited {
    pub dir: PathBuf,
    /// What `read` printed, the evidence path under `<run>`.
    pub lines: Vec<String>,
}

/// Start an audit of `epic` under `scratch` and read it.
///
/// Every trusted commenter gets write access first: a run's own account has it.
///
/// # Errors
/// Returns the refusal of `start` or `read`.
pub fn audited(forge: &FakeRunForge, epic: &str, scratch: &Path) -> Result<Audited, String> {
    fs::create_dir_all(scratch).map_err(|error| error.to_string())?;
    let started = start(
        &StartArgs {
            epic: epic.to_owned(),
            scratch: scratch.to_owned(),
            dry_run: true,
        },
        || 1,
    )?;
    let dir = started.lines[0]
        .strip_prefix("run ")
        .map(PathBuf::from)
        .ok_or("`start` printed no run directory")?;
    let facts = read_run(&dir)?;
    if forge.kind() == ForgeKind::GitHub {
        let project = project_of(&facts.epic).ok_or("no project")?.to_owned();
        let mut state = forge.state();
        let writers: Vec<(String, String)> = state
            .issues
            .get(&facts.epic)
            .into_iter()
            .flat_map(|issue| &issue.comments)
            .filter(|comment| comment.trusted && marked_name(&comment.body).is_some())
            .map(|comment| (comment.author.clone(), comment.author_id.clone()))
            .collect();
        for (login, id) in writers {
            state
                .tiers
                .entry(project.clone())
                .or_default()
                .insert(login.clone(), AccessTier::Write);
            // A login's first comment is the one `read` asks about.
            state.login_holders.entry(login).or_insert(id);
        }
    }
    let base = dir.display().to_string();
    let lines = read(&ReadArgs { run: dir.clone() }, |_| None)?
        .lines
        .iter()
        .map(|line| line.replace(&base, "<run>"))
        .collect();
    Ok(Audited { dir, lines })
}

impl Audited {
    /// A file of the run directory.
    pub fn file(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    /// The figures `figures` computes from the run directory, as `figures.md`.
    pub fn figures(&self) -> String {
        write_figures(
            &FiguresArgs {
                run: self.dir.clone(),
                session: None,
                beside: None,
                path: false,
            },
            |_| None,
            &price_table(&Settings::default()).expect("the shipped prices"),
            stage,
        )
        .expect("figures")
        .lines
        .join("\n")
    }

    /// The faults of `block`, such as `costs`, a row each.
    pub fn faults(&self, block: &str) -> Vec<String> {
        self.file("faults.tsv")
            .lines()
            .skip(1)
            .filter(|row| row.split('\t').nth(1) == Some(block))
            .map(str::to_owned)
            .collect()
    }

    /// The cell of `column` in the row of table `name` whose `by` column is `key`.
    pub fn cell(&self, name: &str, by: &str, key: &str, column: &str) -> String {
        let text = self.file(name);
        let mut lines = text.lines();
        let header: Vec<&str> = lines.next().expect("header").split('\t').collect();
        let at = |name: &str| {
            header
                .iter()
                .position(|column| *column == name)
                .unwrap_or_else(|| panic!("no column `{name}` in {header:?}"))
        };
        let (by, column) = (at(by), at(column));
        lines
            .map(|line| line.split('\t').collect::<Vec<_>>())
            .find(|cells| cells[by] == key)
            .unwrap_or_else(|| panic!("no `{key}` in {text}"))[column]
            .to_owned()
    }
}
