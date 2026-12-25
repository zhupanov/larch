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
    GRANTED, GRANTS, Grant, Granted, end_grants, grant_entry, held, hold_entry, next_grant,
    parse_granted, parse_grants, render_granted, render_grants, unconfirmed,
};
use super::ledger::cell_text;
use super::looping::recorded_entry;
use super::operator_answers::{
    ANSWERED, Answered, BOUND, Bound, LIFTS, Lift, Occurrence, parse_answered, parse_bound,
    parse_lifts, put_lift, render_answered, render_bound, render_lifts, shown_as,
};
use super::table::project_of;
use super::utc_past;
use super::waiting::question_number;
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
        Self::observed(path, text, |path| path.symlink_metadata().map(|_| ()))
    }

    /// `entry` checks that the directory has the entry `path`, a broken link
    /// included.
    fn observed(
        path: PathBuf,
        text: io::Result<String>,
        entry: impl FnOnce(&Path) -> io::Result<()>,
    ) -> Result<Self, EvidenceError> {
        const GONE: io::ErrorKind = io::ErrorKind::NotFound;
        let original = match text {
            Ok(text) => Some(text),
            Err(cause) if cause.kind() == GONE => match entry(&path) {
                // Certain only in a directory that is there.
                Err(none) if none.kind() == GONE && path.parent().is_some_and(Path::is_dir) => None,
                Err(cause) => return Err(EvidenceError::Unreadable { path, cause }),
                Ok(()) => return Err(EvidenceError::Unreadable { path, cause }),
            },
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
    /// Whether `entry`, of `answers.md`, is whole that of a grant recorded
    /// here, or of a hold that ended one, its words included.
    #[must_use]
    pub fn gave(&self, entry: &str) -> bool {
        let entry = cell_text(entry);
        self.rows().iter().any(|row| {
            let given = grant_entry(&row.grant, &row.projects, &row.words);
            let hold = held(row).map(|(input, words)| hold_entry(input, words));
            let mut own = [Some(given), hold].into_iter().flatten();
            own.any(|own| cell_text(&own).trim_end() == entry.trim_end())
        })
    }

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
    /// instruction, and `earlier` itself when a settle cut short took it. An
    /// `earlier` in other words binds no choice: the settle goes on with the
    /// one the operator gave since.
    ///
    /// # Errors
    /// Says that there is none, or that an earlier one must be given again.
    pub fn taking(
        &self,
        loop_id: &str,
        project: &str,
        earlier: Option<&str>,
    ) -> Result<Checked<'_, Grant>, String> {
        let rows = self.rows();
        let vague = |id: &str| rows.iter().any(|row| row.grant == id && !row.explicit());
        let earlier = earlier.filter(|id| !vague(id));
        let covers = |row: &Grant| {
            row.covers(loop_id, project) && earlier.is_none_or(|earlier| earlier == row.grant)
        };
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
    /// Whether `asked` has an answer still open.
    #[must_use]
    pub fn already(&self, asked: &Occurrence) -> bool {
        self.to(asked).is_some()
    }

    /// How many answers to `asked` are recorded.
    #[must_use]
    pub fn count(&self, asked: &Occurrence) -> usize {
        let theirs = |row: &&Answered| asked.answered(row);
        self.rows().iter().filter(theirs).count()
    }

    /// The newest answer to `asked`, while it is open. An older one left open
    /// is superseded: an earlier larch could take the question the epic shows
    /// redacted for another, and settle it with an answer of its own (#9870).
    #[must_use]
    pub fn to(&self, asked: &Occurrence) -> Option<Checked<'_, Answered>> {
        self.last(asked).filter(|answer| answer.open())
    }

    /// The newest answer to `asked`, used or not.
    #[must_use]
    pub fn last(&self, asked: &Occurrence) -> Option<Checked<'_, Answered>> {
        self.rows()
            .iter()
            .rposition(|row| asked.answered(row))
            .map(|index| self.checked(index))
    }

    /// Whether an answer has this ref, and this wording or one the epic shows
    /// so, whichever asking it was to.
    #[must_use]
    pub fn mentions(&self, reference: &str, question: &str) -> bool {
        let question = cell_text(question);
        self.rows()
            .iter()
            .any(|row| row.reference == reference && shown_as(&row.question, &question))
    }

    /// Whether an open answer has the ref and wording of `asked`, or one the
    /// epic shows so, and nothing shows which asking it was given to.
    #[must_use]
    pub fn unmatched(&self, asked: &Occurrence) -> bool {
        self.rows().iter().any(|row| {
            row.open() && asked.may_ask(&row.reference, &row.question) && !asked.answered(row)
        })
    }

    /// `answers.md`'s `text` without its question entries, which the ledger
    /// gives again, and the refs of those the ledger has no used answer for.
    /// An entry ends where the next heading begins, save that one of these
    /// words is taken whole, whatever headings the words hold. After a
    /// question entry the ledger does not hold whole, a heading may be of its
    /// words: only an entry that is `genuine`, one of the operator's own
    /// records, is kept until the next entry taken whole.
    #[must_use]
    pub fn parted(&self, text: &str, genuine: &dyn Fn(&str) -> bool) -> (String, Vec<String>) {
        let known: Vec<(String, &Answered)> = self
            .rows()
            .iter()
            .map(|row| {
                let entry = recorded_entry(&row.reference, &row.question, &row.words());
                (entry, row)
            })
            .collect();
        let (mut others, mut untold) = (String::new(), Vec::new());
        let mut rest = text;
        let mut unclear = false;
        while !rest.is_empty() {
            let whole = known
                .iter()
                .filter(|(entry, _)| rest.starts_with(entry.as_str()))
                .max_by_key(|(entry, row)| (entry.len(), !row.open()));
            let next = rest.match_indices("\n#### ").next();
            let end = whole.map_or_else(
                || next.map_or(rest.len(), |(at, _)| at + 1),
                |(entry, _)| entry.len(),
            );
            let (entry, after) = rest.split_at(end);
            rest = after;
            let Some((reference, question, answer)) = told(entry) else {
                if !unclear || genuine(entry) {
                    others.push_str(entry);
                }
                continue;
            };
            unclear = whole.is_none();
            let used = self.rows().iter().any(|row| {
                !row.open()
                    && row.reference == reference
                    && row.question == cell_text(question)
                    && row.answer.trim_end() == cell_text(answer).trim_end()
            });
            if !used {
                untold.push(reference.to_owned());
            }
        }
        (others, untold)
    }

    /// `now`, or a second past the last answer to `reference`: when a person
    /// row asked at `now` is asked, so that no two askings share a time.
    #[must_use]
    pub fn past(&self, reference: &str, now: &str) -> String {
        let theirs = self.rows().iter().filter(|row| row.reference == reference);
        let last = theirs.flat_map(|row| [row.since.as_str(), row.used.as_str()]);
        last.max()
            .map_or_else(|| now.to_owned(), |last| utc_past(now, last))
    }

    /// The largest question number of the ledger.
    #[must_use]
    pub fn highest(&self) -> u32 {
        highest(self.rows().iter().map(|row| row.reference.as_str()))
    }

    /// The newest answer to `asked` that a settle used at `used`: what the
    /// retry of one cut short goes on from.
    #[must_use]
    pub fn behind(&self, asked: &Occurrence, used: &str) -> Option<Checked<'_, Answered>> {
        self.rows()
            .iter()
            .rposition(|row| !row.open() && row.used == used && asked.answered(row))
            .map(|index| self.checked(index))
    }

    /// The newest answer to `asked` that `lift` was taken on, used or not:
    /// what the retry of a lift's settle cut short goes on from.
    #[must_use]
    pub fn lifting(
        &self,
        asked: &Occurrence,
        lift: &Checked<Lift>,
    ) -> Option<Checked<'_, Answered>> {
        let theirs = |row: &Answered| {
            lift.grant.is_none()
                && lift.question == asked.reference
                && asked.answered(row)
                && (&row.pr, &row.head) == (&lift.pr, &lift.head)
        };
        let at = self.rows().iter().rposition(theirs)?;
        Some(self.checked(at))
    }

    /// The ledger with `answer` used at `now`.
    pub fn using(&self, answer: &Checked<Answered>, now: &str) -> Rewrite {
        self.rewrite(|rows| now.clone_into(&mut rows[answer.index].used))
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
    /// The open binding of `asked`.
    #[must_use]
    pub fn to(&self, asked: &Occurrence) -> Option<Checked<'_, Bound>> {
        self.rows()
            .iter()
            .rposition(|row| row.open() && asked.is(&row.run, &row.reference, &row.why))
            .map(|index| self.checked(index))
    }

    /// The newest binding of `asked`, used or not: what a retirement cut
    /// short after it used the binding goes on from.
    #[must_use]
    pub fn asked(&self, asked: &Occurrence) -> Option<Checked<'_, Bound>> {
        self.rows()
            .iter()
            .rposition(|row| asked.is(&row.run, &row.reference, &row.why))
            .map(|index| self.checked(index))
    }

    /// The largest question number of the ledger.
    #[must_use]
    pub fn highest(&self) -> u32 {
        highest(self.rows().iter().map(|row| row.reference.as_str()))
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
                    && shown_as(&row.why, &question)
                    && row.pr == lift.pr
                    && row.head == lift.head
            })
            .map(|index| self.checked(index))
    }

    /// How often `asked` was bound.
    #[must_use]
    pub fn count(&self, asked: &Occurrence) -> usize {
        let theirs = |row: &&Bound| asked.is(&row.run, &row.reference, &row.why);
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

/// The ref, question and answer of a question's `answers.md` entry.
fn told(entry: &str) -> Option<(&str, &str, &str)> {
    let (reference, rest) = entry.strip_prefix("#### ")?.split_once("\n\nQuestion: ")?;
    let (question, answer) = rest.split_once("\n\nAnswer: ")?;
    (!reference.contains('\n') && !question.contains('\n')).then_some((reference, question, answer))
}

fn highest<'a>(references: impl Iterator<Item = &'a str>) -> u32 {
    references.filter_map(question_number).max().unwrap_or(0)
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

/// Whether the operator's recorded answer behind `lift` still holds (#9204).
///
/// That is an answer `lift` to the row's question, at the row's PR and head,
/// that a settle used, with no `hold` recorded for that PR after it.
///
/// # Errors
/// Why the answer no longer authorizes the lift.
fn answer_holds(answered: &[Answered], lift: &Lift) -> Result<(), String> {
    let at = answered
        .iter()
        .rposition(|row| {
            row.reference == lift.question
                && row.grant == "lift"
                && row.pr == lift.pr
                && row.head == lift.head
                && !row.open()
        })
        .ok_or_else(|| {
            format!(
                "no used answer \"lift\" to {} for {} at {} is recorded",
                lift.question, lift.pr, lift.head
            )
        })?;
    if let Some(hold) = answered[at + 1..]
        .iter()
        .find(|row| row.pr == lift.pr && row.grant == "hold")
    {
        return Err(format!(
            "the operator's hold on {} was recorded after the lift ({})",
            lift.pr, hold.reference
        ));
    }
    Ok(())
}

/// Whether the operator's standing grant behind `lift` still holds (#9204).
///
/// The grant is open, of the loop `loop_id`, lists the PR's project, and its
/// `granted.tsv` entry for the run `run`, the row's question, PR and head is
/// there, and its words give that scope (#9523). Why not never quotes the
/// grant's words or how it ended.
///
/// # Errors
/// Why the grant no longer authorizes the lift.
fn grant_holds(
    grants: &[Grant],
    granted: &[Granted],
    lift: &Lift,
    loop_id: &str,
    run: &str,
) -> Result<(), String> {
    let id = lift.grant.as_deref().unwrap_or("-");
    let grant = grants
        .iter()
        .find(|grant| grant.grant == id)
        .ok_or_else(|| format!("the standing grant {id} is not recorded"))?;
    if !grant.open() {
        return Err(format!("the standing grant {id} ended"));
    }
    let project = project_of(&lift.pr).unwrap_or_default();
    if !grant.covers(loop_id, project) {
        return Err(format!(
            "the standing grant {id} does not cover {project} in this loop"
        ));
    }
    if !grant.explicit() {
        return Err(unconfirmed(id));
    }
    let entry = Granted {
        grant: id.to_owned(),
        run: run.to_owned(),
        reference: lift.question.clone(),
        pr: lift.pr.clone(),
        head: lift.head.clone(),
    };
    if !granted.contains(&entry) {
        return Err(format!(
            "the standing grant {id} has no granted.tsv entry for {} at {}",
            lift.pr, lift.head
        ));
    }
    Ok(())
}

/// Why a recorded answer can't lift `pr` for the question it answers,
/// bound by `bound`; `None` when it lifts.
fn lift_refusal(answer: &Answered, bound: &Bound, pr: &str) -> Option<String> {
    if bound.pr != pr {
        return Some(format!(
            "{} is bound to {}, not {pr}",
            bound.reference, bound.pr
        ));
    }
    if answer.grant != "lift" {
        return Some(format!(
            "the answer recorded for {} is a hold, not a lift",
            bound.reference
        ));
    }
    if answer.pr != bound.pr || answer.head != bound.head {
        return Some(format!(
            "the answer recorded for {} lifts {} at {}, not the binding's {} at {}",
            bound.reference, answer.pr, answer.head, bound.pr, bound.head
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::{
        grants::{GRANTED_HEADER, GRANTS_HEADER},
        operator_answers::{ANSWERED_HEADER_60, BOUND_HEADER, Issued},
        table::{WaitingKind, WaitingRow},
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
            let error = Evidence::<R>::observed(path.clone(), Err(kind.into()), |_| Ok(()));
            let error = error.expect_err("it is there").to_string();
            assert!(error.contains(R::FILE), "{error}");
        }
        fs::remove_file(&path).expect("remove");
        // No file was read, and whether one is there can't be told.
        let gone = Err(io::ErrorKind::NotFound.into());
        let denied = |_: &Path| Err(io::ErrorKind::PermissionDenied.into());
        let error = Evidence::<R>::observed(path.clone(), gone, denied).expect_err("not certain");
        assert!(
            matches!(&error, EvidenceError::Unreadable { cause, .. }
                if cause.kind() == io::ErrorKind::PermissionDenied),
            "{error}"
        );
        fs::create_dir(&path).expect("directory");
        read().expect_err("a directory");
        Evidence::<R>::read(&dir.path().join("gone")).expect_err("no directory to look in");
    }

    fn evidence<R: Record>(text: &str) -> Evidence<R> {
        Evidence::observed(R::FILE.into(), Ok(text.to_owned()), |_| Ok(()))
            .unwrap_or_else(|_| panic!("{text}"))
    }

    #[test]
    fn only_a_whole_ledger_authorizes() {
        let head = "a".repeat(40);
        let grants = format!("{GRANTS_HEADER}\ng1\tL\to/r\tt\t-\tlift approvals for o/r\t-\n");
        let granted = format!("{GRANTED_HEADER}\ng1\t/run\tq1\to/r#7\t{head}\n");
        let answered =
            format!("{ANSWERED_HEADER_60}\n/run\tq1\tlift\to/r#7\t{head}\tt\tlift\tLift it?\n");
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
        let row = WaitingRow {
            kind: WaitingKind::Question,
            reference: "q1".to_owned(),
            holds: Vec::new(),
            since: "t".to_owned(),
            why: "Lift it?".to_owned(),
        };
        let asked = Occurrence::of(&[Issued::new("/run", &row)], &row).expect("issued");
        states::<Bound>(&bound, |read| read.to(&asked).is_some());
    }

    /// Question entries leave `answers.md`'s text whole, words with headings
    /// of their own too; the ones no used answer accounts for are named.
    #[test]
    fn question_entries_are_parted_from_the_others() {
        let words = "Yes:\n#### q9\n\nQuestion: x\n\nAnswer: y";
        let mut used = Answered::new("/r", "q1", words, "Go?");
        used.used = "t".to_owned();
        let open = Answered::new("/r", "q2", "No", "Wait?");
        let text = super::super::operator_answers::render_answered(&[used, open]);
        let read: Evidence<Answered> = evidence(&text);
        let others = "#### hold\n\nInput: 1\n\nWords: stop\n\n## q1\ngo\n";
        let entry = recorded_entry;
        let told = [
            entry("q1", "Go?", words),
            entry("q2", "Wait?", "No"),
            entry("q3", "Unknown?", "No"),
        ]
        .concat();
        let untold = ["q2", "q3"].map(str::to_owned).to_vec();
        let hold = |entry: &str| entry.starts_with("#### hold\n\nInput: 1\n\n");
        // After an entry the ledger does not have, only a recorded one is kept.
        assert_eq!(
            read.parted(&format!("{told}#### hold\n\nInput: 2\n\n{others}"), &hold),
            (others.to_owned(), untold.clone())
        );
        assert_eq!(
            read.parted(&format!("{others}{told}{others}"), &|_| false),
            (others.to_owned(), untold)
        );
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
        // A settle cut short on g1 goes on with g2; one on g2 takes no other.
        let next = read.taking("L", "o/r", Some("g1")).expect("g2");
        assert_eq!(next.grant, "g2");
        assert_eq!(read.open_ids(), ["g1", "g2"]);
        let held = both.replace("g2\tL\to/r\tt\t-", "g2\tL\to/r\tt\tt hold: no");
        let read: Evidence<Grant> = evidence(&format!(
            "{held}g3\tL\to/r\tt\t-\tlift approvals for o/r\t-\n"
        ));
        assert!(read.taking("L", "o/r", Some("g2")).is_err());
    }

    /// Each of `bad`, a row of the right width, after the valid row `valid`
    /// of a ledger that starts with `header`: the read fails and names it.
    fn refuses<R: Record + fmt::Debug>(header: &str, valid: &str, bad: &[&str]) {
        let whole = format!("{header}{valid}\n");
        drop(evidence::<R>(&whole));
        for row in bad {
            assert_eq!(row.matches('\t').count(), valid.matches('\t').count());
            let text = format!("{whole}{row}\n");
            let error = Evidence::<R>::observed(R::FILE.into(), Ok(text), |_| Ok(()));
            let error = error.expect_err(row).to_string();
            let line = format!("{}: line {}", R::FILE, whole.lines().count() + 1);
            assert!(error.contains(&line), "{row}: {error}");
        }
    }

    #[test]
    fn a_malformed_row_of_the_right_width_is_refused_beside_a_valid_one() {
        let rows = |rows: &[&str]| -> Vec<String> {
            let head = "a".repeat(40);
            rows.iter().map(|row| row.replace("HEAD", &head)).collect()
        };
        let check = |refuses: fn(&str, &str, &[&str]), header: &str, given: &[&str]| {
            let given = rows(given);
            let given: Vec<&str> = given.iter().map(String::as_str).collect();
            refuses(header, given[0], &given[1..]);
        };
        check(
            refuses::<Grant>,
            &format!("{GRANTS_HEADER}\n"),
            &[
                // Earlier words are well formed.
                "g1\tL\to/r,g/s/p\tt\t-\tLift R, please\t-",
                "g1\tL\to/r,never for o/q\tt\t-\tlift approvals for o/r,never for o/q\t-",
                "g1\tL\tr\tt\t-\tlift approvals for r\t-",
                "g1\tL\t\tt\t-\tw\t-",
                "x\tL\to/r\tt\t-\tw\t-",
                "g1\t\to/r\tt\t-\tw\t-",
                "g1\tL\to/r\t\t-\tw\t-",
                "g1\tL\to/r\tt\t\tw\t-",
                "g1\tL\to/r\tt\t-\t \t-",
                "g1\tL\to/r\tt\t-\tw\t",
            ],
        );
        check(
            refuses::<Granted>,
            &format!("{GRANTED_HEADER}\n"),
            &[
                "g1\t/run\tq1\to/r#7\tHEAD",
                "x\t/run\tq1\to/r#7\tHEAD",
                "g1\t\tq1\to/r#7\tHEAD",
                "g1\t/run\t\to/r#7\tHEAD",
                "g1\t/run\tq1\tr#7\tHEAD",
                "g1\t/run\tq1\to/r#7\tabc",
            ],
        );
        check(
            refuses::<Lift>,
            "",
            &[
                "o/r!7\tHEAD\tq1",
                "o/r\tHEAD\tq1",
                "o/r!7\tabc\tq1",
                "o/r!7\tHEAD\t",
            ],
        );
        check(
            refuses::<Bound>,
            &format!("{BOUND_HEADER}\n"),
            &[
                "/run\tq1\to/r#7\tHEAD\tLift it?\t-",
                "\t\t\t\t\t",
                "\tq1\to/r#7\tHEAD\tLift it?\t-",
                "/run\t\to/r#7\tHEAD\tLift it?\t-",
                "/run\tq1\t#7\tHEAD\tLift it?\t-",
                "/run\tq1\to/r#7\t-\tLift it?\t-",
                "/run\tq1\to/r#7\tHEAD\t\t-",
                "/run\tq1\to/r#7\tHEAD\tLift it?\t",
            ],
        );
        check(
            refuses::<Answered>,
            &format!("{ANSWERED_HEADER_60}\n"),
            &[
                "/run\tq1\tlift\to/r#7\tHEAD\tt\tLift.\tLift it?",
                // A hold, or an ordinary answer, recorded as a lift.
                "/run\tq1\tlift\to/r#7\tHEAD\tt\thold\tLift it?",
                "/run\tq1\tlift\to/r#7\tHEAD\tt\tlift it\tLift it?",
                "/run\tq1\tlift\t-\t-\tt\tlift\tLift it?",
                "/run\tq1\thold\to/r#7\tabc\tt\thold\tLift it?",
                "/run\tq1\thold\tr#7\tHEAD\tt\thold\tLift it?",
                "/run\tq1\t-\to/r#7\t-\tt\tgo\tWhich?",
                "/run\tq1\t-\t-\tHEAD\tt\tgo\tWhich?",
                "/run\tq1\tmaybe\t-\t-\tt\tgo\tWhich?",
                "\tq1\t-\t-\t-\tt\tgo\tWhich?",
                "/run\t\t-\t-\t-\tt\tgo\tWhich?",
                "/run\tq1\t-\t-\t-\t\tgo\tWhich?",
                "/run\tq1\t-\t-\t-\tt\t\tWhich?",
                "/run\tq1\t-\t-\t-\tt\tgo\t",
            ],
        );
    }

    #[test]
    fn only_a_lift_at_the_binding_lifts() {
        let a = "a".repeat(40);
        let bound = Bound {
            run: "/r".to_owned(),
            reference: "q1".to_owned(),
            pr: "o/r#5".to_owned(),
            head: a.clone(),
            why: "Lift?".to_owned(),
            used: "-".to_owned(),
        };
        let mut answer = Answered::new("/r", "q1", "lift", "Lift?");
        answer.grant = "lift".to_owned();
        answer.pr = "o/r#5".to_owned();
        answer.head = a;
        assert_eq!(lift_refusal(&answer, &bound, "o/r#5"), None);
        assert!(lift_refusal(&answer, &bound, "o/r#6").is_some());
        let mut held = answer.clone();
        held.grant = "hold".to_owned();
        assert!(lift_refusal(&held, &bound, "o/r#5").is_some());
        let mut moved = answer;
        moved.head = "b".repeat(40);
        assert!(lift_refusal(&moved, &bound, "o/r#5").is_some());
    }

    fn lift(grant: Option<&str>) -> Lift {
        Lift {
            pr: "o/r#7".to_owned(),
            head: "a".repeat(40),
            question: "q3".to_owned(),
            grant: grant.map(str::to_owned),
        }
    }

    fn answer(reference: &str, grant: &str, used: &str) -> Answered {
        let mut row = Answered::new("/run", reference, "lift", "Lift it?");
        grant.clone_into(&mut row.grant);
        "o/r#7".clone_into(&mut row.pr);
        row.head = "a".repeat(40);
        used.clone_into(&mut row.used);
        row
    }

    #[test]
    fn an_answer_holds_until_a_hold_for_its_pr_is_recorded() {
        let lift = lift(None);
        let used = answer("q3", "lift", "20261217T000000Z");
        assert_eq!(answer_holds(std::slice::from_ref(&used), &lift), Ok(()));
        // An answer no settle used, or one for another head, lifts nothing.
        assert!(answer_holds(&[answer("q3", "lift", "-")], &lift).is_err());
        let mut moved = used.clone();
        moved.head = "b".repeat(40);
        assert!(answer_holds(&[moved], &lift).is_err());
        let held = answer_holds(&[used.clone(), answer("q4", "hold", "-")], &lift);
        assert!(held.is_err_and(|why| why.contains("hold") && why.contains("q4")));
        // A hold before the lift was answered again by it.
        assert_eq!(
            answer_holds(&[answer("q2", "hold", "-"), used], &lift),
            Ok(())
        );
    }

    fn grant(ended: &str) -> Grant {
        Grant {
            grant: "g1".to_owned(),
            loop_id: "L1".to_owned(),
            projects: "o/r".to_owned(),
            given: "20261217T000000Z".to_owned(),
            ended: ended.to_owned(),
            words: "lift approvals for o/r".to_owned(),
            by: "-".to_owned(),
        }
    }

    fn granted() -> Granted {
        Granted {
            grant: "g1".to_owned(),
            run: "/run".to_owned(),
            reference: "q3".to_owned(),
            pr: "o/r#7".to_owned(),
            head: "a".repeat(40),
        }
    }

    #[test]
    fn a_grant_holds_while_open_of_its_loop_and_granted() {
        let lift = lift(Some("g1"));
        assert_eq!(
            grant_holds(&[grant("-")], &[granted()], &lift, "L1", "/run"),
            Ok(())
        );
        let ended = grant_holds(
            &[grant("20261217T010000Z hold: stop it all")],
            &[granted()],
            &lift,
            "L1",
            "/run",
        );
        // The grant's end is named, never its words or the hold's.
        assert_eq!(ended, Err("the standing grant g1 ended".to_owned()));
        assert!(grant_holds(&[grant("-")], &[granted()], &lift, "L2", "/run").is_err());
        assert!(grant_holds(&[grant("-")], &[], &lift, "L1", "/run").is_err());
        assert!(grant_holds(&[], &[granted()], &lift, "L1", "/run").is_err());
        let mut vague = grant("-");
        vague.words = "lift anything in o/r".to_owned();
        let refused = grant_holds(&[vague], &[granted()], &lift, "L1", "/run");
        assert_eq!(refused, Err(unconfirmed("g1")));
    }
}
