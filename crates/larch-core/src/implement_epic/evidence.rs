//! What was observed of the ledgers that authorize a lift (#9523).
//!
//! [`Evidence`] is a whole, well-formed ledger, or the certain absence of
//! one; anything else is an [`EvidenceError`], and no row is ever skipped.
//! Only [`Evidence::read`] makes one, and every decision about a grant or a
//! lift is a method here, so code without evidence can't ask for one. A new
//! row or an edit gives a [`Rewrite`], which can be written and not decided
//! on. The lint `approval-ledger-read` keeps other production code from
//! naming these files.
//!
//! What no file means, for each:
//!
//! - `grants.tsv`: no grant. `loop-grant` writes it with the first grant, so
//!   nothing is ended or taken without it, and a lift that names a grant
//!   fails.
//! - `granted.tsv`: no lift was taken on a grant. The first settle on one
//!   writes it, so a settle may start without it, and a landing on a grant
//!   needs its row and fails.
//! - `lifts`: this run lifted nothing. Every lift is written there first.
//! - `answered.tsv`: no answer is recorded. A settle then needs a grant, and
//!   a landing on an answer fails. A landing on an answer needs neither
//!   grant ledger.
//! - `bound.tsv`: no question is bound to a PR, so none settles as a lift.
//!
//! An empty file is there and holds no row, so it authorizes as little.
//!
//! ```
//! use larch_core::implement_epic::{evidence::Evidence, grants::Grant};
//! let none: Evidence<Grant> = Evidence::read(&std::env::temp_dir().join("."))?;
//! assert!(none.taking("L", "o/r", None).is_err());
//! # Ok::<(), String>(())
//! ```
//!
//! No default, hand-built value or bare list stands in for it:
//!
//! ```compile_fail,E0599
//! use larch_core::implement_epic::{evidence::Evidence, grants::Grant};
//! let _ = Evidence::<Grant>::default().taking("L", "o/r", None);
//! ```
//!
//! ```compile_fail,E0451
//! use larch_core::implement_epic::{evidence::Evidence, grants::Grant};
//! let none = Evidence::<Grant> { path: "grants.tsv".into(), original: None, rows: None };
//! let _ = none.taking("L", "o/r", None);
//! ```
//!
//! ```compile_fail,E0599
//! use larch_core::implement_epic::grants::parse_grants;
//! let _ = parse_grants("").unwrap().taking("L", "o/r", None);
//! ```

use super::grants::{
    GRANTED, GRANTS, Grant, Granted, end_grants, next_grant, parse_granted, parse_grants,
    render_granted, render_grants, unconfirmed,
};
use super::landing::{answer_holds, grant_holds};
use super::ledger::cell_text;
use super::operator_answers::{
    ANSWERED, Answered, Asked, BOUND, Bound, LIFTS, Lift, answer_for, answered_already, binding_of,
    carried_entries, lift_refusal, parse_answered, parse_bound, parse_lifts, put_lift,
    render_answered, render_bound, render_lifts,
};
use std::{
    fmt, fs, io,
    ops::Deref,
    path::{Path, PathBuf},
};

/// A row of one of the ledgers. No code outside this module can name how it
/// is stored, or add another.
pub trait Record: stored::Stored {}

mod stored {
    pub trait Stored: Clone + Sized {
        const FILE: &'static str;
        /// # Errors
        /// Names the line that is no row.
        fn parse(text: &str) -> Result<Vec<Self>, String>;
        fn render(rows: &[Self]) -> String;
    }
}

macro_rules! record {
    ($row:ty, $file:ident, $parse:ident, $render:ident) => {
        impl Record for $row {}

        impl stored::Stored for $row {
            const FILE: &'static str = $file;
            fn parse(text: &str) -> Result<Vec<Self>, String> {
                $parse(text)
            }
            fn render(rows: &[Self]) -> String {
                $render(rows)
            }
        }
    };
}

record!(Grant, GRANTS, parse_grants, render_grants);
record!(Granted, GRANTED, parse_granted, render_granted);
record!(Lift, LIFTS, parse_lifts, render_lifts);
record!(Answered, ANSWERED, parse_answered, render_answered);
record!(Bound, BOUND, parse_bound, render_bound);

/// Why a ledger gives no evidence.
#[derive(Debug)]
pub enum EvidenceError {
    /// It may be there, and can't be read.
    Unreadable { path: PathBuf, cause: io::Error },
    /// A line of it is no row; the why names the file and the line.
    Malformed { why: String },
}

impl fmt::Display for EvidenceError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable { path, cause } => write!(out, "{}: {cause}", path.display()),
            Self::Malformed { why } => out.write_str(why),
        }
    }
}

impl std::error::Error for EvidenceError {}

impl From<EvidenceError> for String {
    fn from(error: EvidenceError) -> Self {
        error.to_string()
    }
}

/// One ledger as it was read.
#[derive(Debug)]
pub struct Evidence<R> {
    path: PathBuf,
    /// The text read, to put back after a write that must be undone.
    original: Option<String>,
    /// `None` when the file is certainly not there.
    rows: Option<Vec<R>>,
}

/// A row of an [`Evidence`], which alone gives one.
#[derive(Clone, Copy, Debug)]
pub struct Checked<'a, R> {
    row: &'a R,
    index: usize,
}

impl<R> Deref for Checked<'_, R> {
    type Target = R;
    fn deref(&self) -> &R {
        self.row
    }
}

/// A ledger's next text. It proves nothing until it is written and read.
#[derive(Debug)]
#[must_use]
pub struct Rewrite {
    path: PathBuf,
    text: String,
}

impl Rewrite {
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }
}

impl<R: Record> Evidence<R> {
    /// Read the ledger of `R`'s rows in `dir`, the loop's or the run's.
    ///
    /// # Errors
    /// Says why it proves nothing: unreadable, or a malformed line.
    pub fn read(dir: &Path) -> Result<Self, EvidenceError> {
        let path = dir.join(R::FILE);
        let text = fs::read_to_string(&path);
        Self::observed(path, text)
    }

    fn observed(path: PathBuf, text: io::Result<String>) -> Result<Self, EvidenceError> {
        let original = match text {
            Ok(text) => Some(text),
            // Certain only in a directory that is there, and of no broken link.
            Err(cause)
                if cause.kind() == io::ErrorKind::NotFound
                    && path.parent().is_some_and(Path::is_dir)
                    && path.symlink_metadata().is_err() =>
            {
                None
            }
            Err(cause) => return Err(EvidenceError::Unreadable { path, cause }),
        };
        let rows = original
            .as_deref()
            .map(R::parse)
            .transpose()
            .map_err(|why| EvidenceError::Malformed { why })?;
        Ok(Self {
            path,
            original,
            rows,
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The text read; `None` when there was no file.
    #[must_use]
    pub fn original(&self) -> Option<&str> {
        self.original.as_deref()
    }

    /// The rows for a decision of this module, which the module's table
    /// gives the meaning of no file.
    fn rows(&self) -> &[R] {
        self.rows.as_deref().unwrap_or_default()
    }

    fn checked(&self, index: usize) -> Checked<'_, R> {
        let row = &self.rows()[index];
        Checked { row, index }
    }

    fn rewrite(&self, edit: impl FnOnce(&mut Vec<R>)) -> Rewrite {
        let mut rows = self.rows().to_vec();
        edit(&mut rows);
        Rewrite {
            path: self.path.clone(),
            text: R::render(&rows),
        }
    }

    /// The ledger with `row` at its end.
    pub fn with(&self, row: R) -> Rewrite {
        self.rewrite(|rows| rows.push(row))
    }
}

/// What [`Evidence::ending`] did.
#[derive(Debug)]
pub struct Ending {
    /// The grants it ends.
    pub ended: Vec<String>,
    /// Every grant that `by` ended, now or before.
    pub by: Vec<String>,
    /// `None` when it ends none.
    pub rewrite: Option<Rewrite>,
}

impl Evidence<Grant> {
    #[must_use]
    pub fn next_id(&self) -> String {
        next_grant(self.rows())
    }

    #[must_use]
    pub fn records(&self, grant: &str) -> bool {
        self.rows().iter().any(|row| row.grant == grant)
    }

    #[must_use]
    pub fn open_ids(&self) -> Vec<String> {
        let open = self.rows().iter().filter(|row| row.open());
        open.map(|row| row.grant.clone()).collect()
    }

    /// End every open grant `pick` chooses, with `ended` and `by`.
    pub fn ending(&self, pick: impl Fn(&Grant) -> bool, ended: &str, by: &str) -> Ending {
        let mut ids = Vec::new();
        let mut all = Vec::new();
        let rewrite = self.rewrite(|rows| {
            ids = end_grants(rows, pick, ended, by);
            let by = cell_text(by);
            let theirs = rows.iter().filter(|row| row.by == by);
            all = theirs.map(|row| row.grant.clone()).collect();
        });
        Ending {
            rewrite: (!ids.is_empty()).then_some(rewrite),
            ended: ids,
            by: all,
        }
    }

    /// The grant that settles a lift question of the loop `loop_id` about a
    /// PR of `project`: open, naming the project in the operator's explicit
    /// instruction, and `earlier` itself when a settle cut short took it.
    ///
    /// # Errors
    /// Says that there is none, or that an earlier one must be given again.
    pub fn taking(
        &self,
        loop_id: &str,
        project: &str,
        earlier: Option<&str>,
    ) -> Result<Checked<'_, Grant>, String> {
        let covers = |row: &Grant| {
            row.covers(loop_id, project) && earlier.is_none_or(|earlier| earlier == row.grant)
        };
        let rows = self.rows();
        rows.iter()
            .position(|row| covers(row) && row.explicit())
            .map(|index| self.checked(index))
            .ok_or_else(|| {
                rows.iter().find(|row| covers(row)).map_or_else(
                    || format!("no open standing grant of this loop names {project}"),
                    |row| unconfirmed(&row.grant),
                )
            })
    }
}

impl Evidence<Granted> {
    /// The ledger with `row`, or `None` when it holds it already.
    #[must_use]
    pub fn with_once(&self, row: Granted) -> Option<Rewrite> {
        (!self.rows().contains(&row)).then(|| self.with(row))
    }
}

impl Evidence<Lift> {
    /// This run's lift of `pr`.
    ///
    /// # Errors
    /// Says that there is none.
    pub fn of(&self, pr: &str) -> Result<Checked<'_, Lift>, String> {
        self.rows()
            .iter()
            .position(|row| row.pr == pr)
            .map(|index| self.checked(index))
            .ok_or_else(|| format!("the operator lifted no approval of {pr}"))
    }

    /// The ledger with the lift that `answer` to `binding`'s question gives
    /// `pr`, in place of an earlier one.
    ///
    /// # Errors
    /// Says why that answer lifts nothing.
    pub fn by_answer(
        &self,
        answer: &Checked<Answered>,
        binding: &Checked<Bound>,
        pr: &str,
    ) -> Result<Rewrite, String> {
        lift_refusal(answer, binding, pr).map_or_else(|| Ok(self.lifting(binding, None)), Err)
    }

    /// The ledger with the lift of `binding`'s PR on `grant`.
    pub fn by_grant(&self, grant: &Checked<Grant>, binding: &Checked<Bound>) -> Rewrite {
        self.lifting(binding, Some(grant.grant.clone()))
    }

    fn lifting(&self, binding: &Bound, grant: Option<String>) -> Rewrite {
        let lift = Lift {
            pr: binding.pr.clone(),
            head: binding.head.clone(),
            question: binding.reference.clone(),
            grant,
        };
        self.rewrite(|rows| put_lift(rows, lift))
    }
}

impl Evidence<Answered> {
    /// Whether `reference`, asked by `run`, has an answer still open.
    #[must_use]
    pub fn already(&self, run: &str, reference: &str) -> bool {
        answered_already(self.rows(), run, reference)
    }

    /// How many answers to `reference`, asked by `run`, are recorded.
    #[must_use]
    pub fn count(&self, run: &str, reference: &str) -> usize {
        let theirs = |row: &&Answered| row.run == run && row.reference == reference;
        self.rows().iter().filter(theirs).count()
    }

    /// The newest open answer to `reference` asking `question`, whatever run
    /// asked it.
    #[must_use]
    pub fn to(&self, reference: &str, question: &str) -> Option<Checked<'_, Answered>> {
        answer_for(self.rows(), reference, question).map(|index| self.checked(index))
    }

    /// The ledger with `answer` used at `now`.
    pub fn using(&self, answer: &Checked<Answered>, now: &str) -> Rewrite {
        self.rewrite(|rows| now.clone_into(&mut rows[answer.index].used))
    }

    /// The entries `answers`, `answers.md`'s text, lacks for `kept`.
    #[must_use]
    pub fn carried(&self, kept: &[Asked], answers: &str) -> String {
        carried_entries(self.rows(), kept, answers)
    }

    /// Whether the operator's answer behind `lift` still holds (#9204).
    ///
    /// # Errors
    /// Why it no longer authorizes the lift.
    pub fn holds(&self, lift: &Checked<Lift>) -> Result<(), String> {
        answer_holds(self.rows(), lift)
    }
}

impl Evidence<Bound> {
    /// The open binding of `reference` asking `question`, whatever run asked.
    #[must_use]
    pub fn to(&self, reference: &str, question: &str) -> Option<Checked<'_, Bound>> {
        binding_of(self.rows(), reference, question).map(|index| self.checked(index))
    }

    /// The newest binding, used or not, that `lift` was taken on: what the
    /// retry of a settle cut short goes on from.
    #[must_use]
    pub fn behind(&self, lift: &Checked<Lift>, question: &str) -> Option<Checked<'_, Bound>> {
        let question = cell_text(question);
        self.rows()
            .iter()
            .rposition(|row| {
                row.reference == lift.question
                    && row.why == question
                    && row.pr == lift.pr
                    && row.head == lift.head
            })
            .map(|index| self.checked(index))
    }

    /// How often `run` asked `reference` bound.
    #[must_use]
    pub fn count(&self, run: &str, reference: &str) -> usize {
        let theirs = |row: &&Bound| row.run == run && row.reference == reference;
        self.rows().iter().filter(theirs).count()
    }

    /// The ledger with `row`, or `None` when its run bound it already.
    #[must_use]
    pub fn with_once(&self, row: Bound) -> Option<Rewrite> {
        let same =
            |it: &Bound| it.run == row.run && it.reference == row.reference && it.why == row.why;
        (!self.rows().iter().any(same)).then(|| self.with(row))
    }

    /// The ledger with every open row of `binding`'s question used at `now`;
    /// `None` when none is open.
    #[must_use]
    pub fn using(&self, binding: &Checked<Bound>, now: &str) -> Option<Rewrite> {
        let theirs = |row: &Bound| {
            row.open() && row.reference == binding.reference && row.why == binding.why
        };
        self.rows().iter().any(theirs).then(|| {
            self.rewrite(|rows| {
                for row in rows.iter_mut().filter(|row| theirs(row)) {
                    now.clone_into(&mut row.used);
                }
            })
        })
    }
}

/// Whether the standing grant behind `lift` still holds for the run `run` of
/// the loop `loop_id` (#9204).
///
/// # Errors
/// Why it no longer authorizes the lift.
pub fn granted_holds(
    grants: &Evidence<Grant>,
    granted: &Evidence<Granted>,
    lift: &Checked<Lift>,
    loop_id: &str,
    run: &str,
) -> Result<(), String> {
    grant_holds(grants.rows(), granted.rows(), lift, loop_id, run)
}

#[cfg(test)]
mod tests {
    use super::super::{
        grants::{GRANTED_HEADER, GRANTS_HEADER},
        operator_answers::{ANSWERED_HEADER, BOUND_HEADER},
    };
    use super::*;

    /// Each file absent, empty, well formed, with a bad line, unreadable,
    /// broken off and a directory: only the well-formed one authorizes, and
    /// the last four are errors. The read failure is injected, so a
    /// privileged account sees it too.
    fn states<R: Record + fmt::Debug>(valid: &str, authorizes: impl Fn(&Evidence<R>) -> bool) {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join(R::FILE);
        let read = || Evidence::<R>::read(dir.path());
        assert!(!authorizes(&read().expect("absent")), "{}", R::FILE);
        assert_eq!(read().expect("absent").original(), None);
        fs::write(&path, "").expect("empty");
        let empty = read().expect("empty");
        assert!(!authorizes(&empty) && empty.original() == Some(""));
        fs::write(&path, valid).expect("valid");
        assert!(authorizes(&read().expect("valid")), "{}", R::FILE);
        for bad in ["junk\n", "\n"] {
            fs::write(&path, format!("{valid}{bad}{valid}")).expect("bad");
            let line = format!("{}: line {}", R::FILE, valid.lines().count() + 1);
            let error = read().expect_err("malformed").to_string();
            assert!(error.contains(&line), "{error}");
        }
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::NotFound] {
            let error = Evidence::<R>::observed(path.clone(), Err(kind.into()));
            let error = error.expect_err("it is there").to_string();
            assert!(error.contains(R::FILE), "{error}");
        }
        fs::remove_file(&path).expect("remove");
        fs::create_dir(&path).expect("directory");
        read().expect_err("a directory");
        Evidence::<R>::read(&dir.path().join("gone")).expect_err("no directory to look in");
    }

    fn evidence<R: Record>(text: &str) -> Evidence<R> {
        Evidence::observed(R::FILE.into(), Ok(text.to_owned())).unwrap_or_else(|_| panic!("{text}"))
    }

    #[test]
    fn only_a_whole_ledger_authorizes() {
        let head = "a".repeat(40);
        let grants = format!("{GRANTS_HEADER}\ng1\tL\to/r\tt\t-\tlift approvals for o/r\t-\n");
        let granted = format!("{GRANTED_HEADER}\ng1\t/run\tq1\to/r#7\t{head}\n");
        let answered =
            format!("{ANSWERED_HEADER}\n/run\tq1\tlift\to/r#7\t{head}\tt\tlift\tLift it?\n");
        let on_answer: Evidence<Lift> = evidence(&format!("o/r#7\t{head}\tq1\n"));
        let on_grant: Evidence<Lift> = evidence(&format!("o/r#7\t{head}\tq1\tg1\n"));
        let (answer, grant) = (on_answer.of("o/r#7"), on_grant.of("o/r#7"));
        let (answer, grant) = (answer.expect("lift"), grant.expect("lift"));
        states::<Grant>(&grants, |read| {
            let holds = granted_holds(read, &evidence(&granted), &grant, "L", "/run");
            assert_eq!(read.taking("L", "o/r", None).is_ok(), holds.is_ok());
            holds.is_ok()
        });
        states::<Granted>(&granted, |read| {
            granted_holds(&evidence(&grants), read, &grant, "L", "/run").is_ok()
        });
        // No grant ledger is asked for.
        states::<Answered>(&answered, |read| read.holds(&answer).is_ok());
        states::<Lift>(&format!("o/r#7\t{head}\tq1\n"), |read| {
            read.of("o/r#7").is_ok()
        });
        let bound = format!("{BOUND_HEADER}\n/run\tq1\to/r#7\t{head}\tLift it?\t-\n");
        states::<Bound>(&bound, |read| read.to("q1", "Lift it?").is_some());
    }

    /// An earlier grant in other words lifts nothing; a new one beside it does.
    #[test]
    fn an_earlier_grant_in_other_words_is_given_again() {
        let vague = format!("{GRANTS_HEADER}\ng1\tL\to/r\tt\t-\tLift R, please\t-\n");
        let read: Evidence<Grant> = evidence(&vague);
        let why = read.taking("L", "o/r", None).expect_err("other words");
        assert_eq!(why, unconfirmed("g1"));
        let both = format!("{vague}g2\tL\to/r\tt\t-\tlift approvals for o/r\t-\n");
        let read: Evidence<Grant> = evidence(&both);
        assert_eq!(read.taking("L", "o/r", None).expect("g2").grant, "g2");
        assert!(read.taking("L", "o/r", Some("g1")).is_err());
        assert_eq!(read.open_ids(), ["g1", "g2"]);
    }
}
