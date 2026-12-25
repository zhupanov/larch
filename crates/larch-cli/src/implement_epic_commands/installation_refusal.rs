//! What a run refused for its installation says (#9735): the installation it
//! needs, the one found, an approval restoration still owed, and how the run
//! goes on once the installation is back.

use super::ledger::{ledger, resume_tail};
use larch_core::implement_epic::{
    installation::{INSTALLATION_FILE, Installation},
    lift::{disk, lift_settings},
};
use std::{
    fs, io,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
};

/// The run a refusal is of, and what its next command must keep.
#[derive(Clone, Copy)]
pub struct Recovery<'a> {
    pub epic: &'a str,
    /// The running plugin's root, whose larch restores approvals.
    pub root: &'a Path,
    /// The loop directory.
    pub dir: &'a Path,
    /// `--continuation` and `--limit` as this `loop-start` was given them.
    pub given: Option<&'a Path>,
    pub limit: Option<usize>,
    /// The epic's description, when it was read.
    pub body: Option<&'a str>,
}

/// `verb` by the script of the installation at `root`, whatever the
/// environment names.
fn by(root: &str, verb: &str) -> String {
    format!(
        "`CLAUDE_PLUGIN_ROOT=\"{root}\" env -u LARCH_BINARY \"{root}/scripts/larch.sh\" implement-epic {verb}`"
    )
}

/// Whether the plugin at `root` can restore approvals: its script and its
/// executable are there and may run.
fn can_restore(root: &Path) -> bool {
    let runs = |file: &str| {
        fs::symlink_metadata(root.join(file))
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    };
    runs("scripts/larch.sh")
        && runs("bin/larch")
        && root.join(".claude-plugin/plugin.json").is_file()
        && root.join("skills/implement-epic/references/v2").is_dir()
}

/// The installation that restores approvals: the running plugin's at `root`,
/// else another in its plugin cache.
fn restoring(root: &Path) -> Option<PathBuf> {
    if can_restore(root) {
        return Some(root.to_owned());
    }
    let beside = fs::read_dir(root.parent()?).ok()?;
    let others = beside.flatten().map(|entry| entry.path());
    others.filter(|other| can_restore(other)).max()
}

/// The command that restores approvals a lift left off, when there are any
/// or larch cannot tell, as the first thing a refusal asks for.
fn restoration(root: &Path) -> String {
    let command = restoring(root).map_or_else(
        || "`implement-epic approvals restore` with any larch that works".to_owned(),
        |root| by(&root.display().to_string(), "approvals restore"),
    );
    let settings = lift_settings(super::bindings::env);
    let left = settings.map(|settings| match fs::read_dir(&settings.state_dir) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => None,
        _ => Some(disk::unrestored(&settings.state_dir, None).len()),
    });
    match left {
        Ok(Some(0)) => String::new(),
        Ok(Some(count)) => format!(
            "First restore the approvals {count} interrupted lift(s) left off: {command}, which works with any installed larch. "
        ),
        _ => format!(
            "Larch cannot tell whether an approval restoration is outstanding: first run {command}. "
        ),
    }
}

/// What the unreadable pin in `dir` still shows of the installation: its
/// version and root lines as they stand.
pub fn pin_evidence(dir: &Path) -> String {
    let path = dir.join(INSTALLATION_FILE);
    let text = fs::read(&path).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let cell = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('\t'))
            .unwrap_or("-")
            .to_owned()
    };
    format!(
        "the installation {} records, larch {} at {}",
        path.display(),
        cell("version"),
        cell("root")
    )
}

impl Recovery<'_> {
    /// How the run goes on with the installation at `plugin`: its session
    /// that is not concluded first, then the epic with the continuation and
    /// the limit it must keep.
    fn resume(&self, plugin: &str) -> String {
        // Each one not given is the stopped run's own.
        let [file, left] = resume_tail(self.dir, self.epic, self.body);
        let file = self
            .given
            .map_or(file, |file| format!(" {}", file.display()));
        let left = self.limit.map_or(left, |n| format!(" --limit {n}"));
        let start = format!("`/implement-epic {}{file}{left}`", self.epic);
        let rows = ledger(self.dir).unwrap_or_default();
        let Some(row) = rows.last().filter(|row| row.verdict == "-") else {
            return format!("resume with `claude --plugin-dir {plugin}` and {start}");
        };
        format!(
            "resume with `claude --plugin-dir {plugin}`: session {} is not concluded, so once its agent has ended run {} first and settle what it asks, then the command of its `resume` line; after an `exhausted` or `unknown` line going on takes a new `--limit <n>` from the operator, and only when it prints none of the three, {start}",
            row.session,
            by(
                plugin,
                &format!("loop-end --loop \"{}\"", self.dir.display())
            )
        )
    }

    /// A run refused because it `needs` an installation other than the one
    /// `found`, whose directory is `plugin` when it is known.
    pub fn refusal(&self, needs: &str, plugin: Option<&str>, found: &str, why: &str) -> String {
        format!(
            "the run of {} keeps the installation it started with: it needs {needs}; found {found} ({why}). {}Restore the required installation and the run's records, unchanged, then {}. Nothing of the run was changed.",
            self.epic,
            restoration(self.root),
            self.resume(plugin.unwrap_or("<its directory>"))
        )
    }

    /// [`Self::refusal`] for a run whose pin is `pin`.
    pub fn not_pinned(&self, pin: &Installation, found: &str, why: &str) -> String {
        self.refusal(&pin.named(), Some(&pin.root), found, why)
    }

    /// A run with no pin, refused for want of evidence.
    pub fn unestablished(&self, recorded: &str, found: &str, why: &str) -> String {
        format!(
            "the run of {} has no installation record, and which larch started it cannot be established ({why}). Last recorded: {recorded}; found {found}. {}Install that release beside the running one, or {}: a release with these checks needs trusted costs comments of the run whose `skill` lines all name one release's version, projection and source. Nothing of the run was changed.",
            self.epic,
            restoration(self.root),
            self.resume("<its directory>")
        )
    }

    /// A fresh run refused because its own installation can't be measured.
    pub fn unmeasured(&self, why: &str) -> String {
        let root = self.root.display().to_string();
        format!(
            "the installation at {root} cannot be recorded for a run of {} ({why}). {}Install that release again, with plain files, then {}. Nothing was started.",
            self.epic,
            restoration(self.root),
            self.resume(&root)
        )
    }
}
