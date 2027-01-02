//! What a push has to repair, and its author's answers (#9830).
//!
//! A settled item, a failed job of CI and a conflict are asked for in one form
//! and answered in one file. The answers are checked for completeness alone:
//! every case of the agreed condition, the paths beside it, the recovery it
//! touches and the same mistake elsewhere have evidence or a reason why not.
//! Whether a repair is right is for the reviewer that checks it.

use super::{
    left::{Cause, Touched, public_name},
    record::Record,
    settled::{Contested, Item, Settled},
    subject::{
        Commit, Evidence, EvidenceKind, Place, Revision, Severity, check_evidence, distinct, filled,
    },
};
use crate::{
    implement_epic::timeline::is_full_sha, private_key_line, text::balanced_fence_line_indices,
};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// One thing that a push has to answer, as it was agreed. Its author can't
/// change it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Due {
    pub cause: Cause,
    pub severity: Severity,
    /// The concrete failure.
    pub failure: String,
    /// The result required in its place, its text in full.
    pub required: String,
    /// The cases it covers, counterexamples among them. Without one, the
    /// failure is the only case.
    pub cases: Vec<String>,
    /// What tells a real repair from a superficial one.
    pub proof: String,
    /// What the item was settled on. None for a job or a conflict.
    pub evidence: Vec<Evidence>,
}

impl Due {
    /// What `item` asks for, `None` when nothing is to be repaired.
    #[must_use]
    pub fn of(item: &Item) -> Option<Self> {
        let Settled::Repair {
            severity,
            condition,
        } = &item.outcome
        else {
            return None;
        };
        Some(Self {
            cause: Cause::Item(item.id.clone()),
            severity: *severity,
            failure: condition.failure.clone(),
            required: condition.required.clone(),
            cases: condition.cases.clone(),
            proof: condition.proof.clone(),
            evidence: item.evidence.clone(),
        })
    }

    /// The cases an answer has to show, at least one.
    #[must_use]
    pub fn all_cases(&self) -> &[String] {
        if self.cases.is_empty() {
            std::slice::from_ref(&self.failure)
        } else {
            &self.cases
        }
    }

    /// Take the cases and the evidence of `other` too, each once.
    pub(crate) fn adds(&mut self, other: &Self) {
        let mut cases = self.all_cases().to_vec();
        for one in other.all_cases() {
            if !cases.contains(one) {
                cases.push(one.clone());
            }
        }
        if cases != self.all_cases() {
            self.cases = cases;
        }
        for one in &other.evidence {
            if !self.evidence.contains(one) {
                self.evidence.push(one.clone());
            }
        }
    }

    /// Every text of it.
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        let one = [&self.failure, &self.required, &self.proof];
        let evidence = (self.evidence.iter()).flat_map(|it| [&it.reference, &it.shows]);
        (one.into_iter().chain(&self.cases))
            .chain(evidence)
            .map(String::as_str)
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        let what = self.cause.to_string();
        if what.contains(['\n', '\r']) || what.trim_end().len() != what.len() {
            return Err(format!("{what:?} is no name on one line"));
        }
        if private_key_line(&what).is_some() {
            return Err(
                "a job's name has a private key's BEGIN mark, and no answer can name it".to_owned(),
            );
        }
        filled(&what, "failure", &self.failure)?;
        filled(&what, "required result", &self.required)?;
        filled(&what, "proof of a repair", &self.proof)?;
        check_evidence(&what, &self.evidence, false)?;
        self.cases
            .iter()
            .try_for_each(|case| filled(&what, "case", case))
    }

    fn write(&self, text: &mut String) {
        let severity = match self.severity {
            Severity::Critical => "critical",
            Severity::Blocking => "blocking",
        };
        let _ = writeln!(text, "## {}. {severity}\n", self.cause);
        self.body(text);
        text.push('\n');
    }

    /// Its lines below the heading.
    pub(super) fn body(&self, text: &mut String) {
        let _ = writeln!(text, "failure: {}", inset(&self.failure));
        let _ = writeln!(text, "required: {}", inset(&self.required));
        for (at, case) in self.all_cases().iter().enumerate() {
            let _ = writeln!(text, "case {}: {}", at + 1, inset(case));
        }
        let _ = writeln!(text, "proof: {}", inset(&self.proof));
        for one in &self.evidence {
            let _ = writeln!(
                text,
                "settled on: {} {}: {}",
                one.kind.word(),
                inset(&one.reference),
                inset(&one.shows)
            );
        }
    }
}

/// `text` with every further line set in, so that none of them is a heading.
pub(crate) fn inset(text: &str) -> String {
    text.trim().replace('\n', "\n  ")
}

/// Everything asked for, as the author and the checker read it.
#[must_use]
pub fn asked(due: &[Due]) -> String {
    let mut text = String::new();
    for one in due {
        one.write(&mut text);
    }
    text
}

/// The answers to all that one round asked to repair.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Repairs {
    /// The round whose findings, jobs and conflicts these are.
    pub place: Place,
    /// Each PR at the head that holds the repairs.
    pub revisions: Vec<Revision>,
    pub due: Vec<Due>,
    /// One for each of `due`, in its order.
    pub answers: Vec<Answer>,
    /// Whether their check reads nothing but them, as
    /// [`Place::reads_only_repairs`](super::subject::Place::reads_only_repairs) says.
    /// What an earlier larch had checked doesn't say it, and is asked and read as then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_repairs: bool,
}

/// What became of one thing asked for.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Answer {
    Fixed(Box<Fix>),
    /// A failed job alone: it stays red, and why.
    Left {
        because: Because,
        why: String,
    },
}

/// Why a failed job is left.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Because {
    /// The infrastructure failed, not the change.
    Infrastructure,
    /// The target branch has the same failure without the change.
    Target,
    /// The change can't be repaired yet.
    Unrepaired,
}

impl Because {
    const ALL: [Self; 3] = [Self::Infrastructure, Self::Target, Self::Unrepaired];

    const fn word(self) -> &'static str {
        match self {
            Self::Infrastructure => "infrastructure",
            Self::Target => "target",
            Self::Unrepaired => "unrepaired",
        }
    }
}

/// A repair and what shows it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Fix {
    /// The last commit that belongs to it.
    pub commit: Commit,
    /// The cause, and what was changed.
    pub change: String,
    /// The failure seen without the repair.
    pub failed: Shown,
    /// For each case asked for, in its order, what shows it.
    pub cases: Vec<Vec<Evidence>>,
    /// The paths next to the disputed one.
    pub nearby: Shown,
    /// The recovery it touches.
    pub recovery: Shown,
    /// Where the same mistake was looked for, and what was found.
    pub elsewhere: String,
    /// Why no focused test shows it, where none does.
    pub no_test: Option<String>,
    /// Of a job's faults alone: which of them are left, and why.
    pub left: Option<String>,
}

/// Evidence, or why there is none.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Shown {
    By(Vec<Evidence>),
    Not { why: String },
}

impl Shown {
    fn evidence(&self) -> &[Evidence] {
        match self {
            Self::By(evidence) => evidence,
            Self::Not { .. } => &[],
        }
    }

    fn check(&self, what: &str, part: &str) -> Result<(), String> {
        match self {
            Self::By(evidence) => check_evidence(&format!("{what}'s `{part}`"), evidence, true),
            Self::Not { why } => filled(what, &format!("reason for no `{part}`"), why),
        }
    }
}

impl Fix {
    /// All its evidence, that for the cases first.
    #[must_use]
    pub fn evidence(&self) -> Vec<Evidence> {
        let cases = self.cases.iter().flatten();
        let rest = [&self.failed, &self.nearby, &self.recovery];
        cases
            .chain(rest.into_iter().flat_map(Shown::evidence))
            .cloned()
            .collect()
    }

    /// Its labelled lines.
    pub(super) fn write(&self, text: &mut String) {
        let _ = writeln!(text, "change: {}", inset(&self.change));
        shown(text, "failed", &self.failed);
        for (at, evidence) in self.cases.iter().enumerate() {
            pieces(text, &format!("case {}", at + 1), evidence);
        }
        shown(text, "nearby", &self.nearby);
        shown(text, "recovery", &self.recovery);
        let _ = writeln!(text, "elsewhere: {}", inset(&self.elsewhere));
        if let Some(why) = &self.no_test {
            let _ = writeln!(text, "no test: {}", inset(why));
        }
        if let Some(left) = &self.left {
            let _ = writeln!(text, "left: {}", inset(left));
        }
    }

    pub(super) fn check(&self, due: &Due) -> Result<(), String> {
        let what = due.cause.to_string();
        filled(&what, "`change`", &self.change)?;
        filled(&what, "`elsewhere`", &self.elsewhere)?;
        self.failed.check(&what, "failed")?;
        self.nearby.check(&what, "nearby")?;
        self.recovery.check(&what, "recovery")?;
        let asked = due.all_cases().len();
        if self.cases.len() != asked {
            return Err(format!(
                "{what} has evidence for {} of its {asked} cases",
                self.cases.len()
            ));
        }
        for (at, evidence) in self.cases.iter().enumerate() {
            check_evidence(&format!("{what}'s case {}", at + 1), evidence, true)?;
        }
        if let Some(left) = &self.left {
            if !matches!(due.cause, Cause::Job(_)) {
                return Err(format!("{what} can't be left in part"));
            }
            filled(&what, "`left`", left)?;
        }
        let tested = (self.cases.iter().flatten()).any(|one| one.kind == EvidenceKind::Test);
        match &self.no_test {
            None if !tested => Err(format!(
                "{what} is shown by no test, and `no test` gives no reason"
            )),
            Some(why) => filled(&what, "reason for no test", why),
            None => Ok(()),
        }
    }
}

impl Record for Repairs {
    const KIND: &'static str = "review-repairs";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        self.due.iter().try_for_each(Due::check)?;
        if self.revisions.is_empty() {
            return Err("the repairs are bound to no revision".to_owned());
        }
        distinct("a revision", self.revisions.iter().map(|it| &it.of))?;
        distinct(
            "a thing to repair",
            self.due.iter().map(|due| due.cause.to_string()),
        )?;
        if self.answers.len() != self.due.len() {
            return Err("the answers aren't one for each thing to repair".to_owned());
        }
        for (due, answer) in self.due.iter().zip(&self.answers) {
            match answer {
                Answer::Fixed(fix) => fix.check(due)?,
                Answer::Left { why, .. } => {
                    if !matches!(due.cause, Cause::Job(_)) {
                        return Err(format!("{} can't be left", due.cause));
                    }
                    filled(&due.cause.to_string(), "reason", why)?;
                }
            }
        }
        Ok(())
    }
}

/// One push of a round: the answers that came with it, and what it changed.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Push {
    pub repairs: Repairs,
    /// One for each PR whose head it moved.
    pub changes: Vec<Touched>,
    /// What larch saw fail before it, for a repair that no reviewer reads any more. It
    /// goes with the push to where nothing else tells of it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen: Vec<Failed>,
}

/// A check of the step's own as it ran: the same words elsewhere are another one.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OwnRun {
    pub words: Vec<String>,
    /// Empty for the top of the checkout.
    pub directory: String,
}

impl OwnRun {
    /// It as everyone may read it, which tells it from every other one as before. What is
    /// public stays as it is.
    #[must_use]
    pub fn public(mut self) -> Self {
        let whole = serde_json::json!(self.words).to_string();
        if let Some(name) = public_name(&self.words.join(" "), &whole) {
            self.words = vec![name];
        }
        if let Some(name) = public_name(&self.directory, &self.directory) {
            self.directory = name;
        }
        self
    }
}

/// Something that larch saw fail. It is posted with the repair, so each name in it is as
/// everyone may read it: [`Self::red`] and [`Self::check`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Failed {
    /// The PR it was seen on; `None` for a check in the step's own clone.
    pub of: Option<String>,
    pub head: String,
    /// The names of what failed.
    pub names: Vec<String>,
    /// It in words.
    pub said: String,
    /// The check in the step's own clone that it is of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<OwnRun>,
}

impl Failed {
    /// The jobs `names` of the PR `of` at `head`.
    #[must_use]
    pub fn red(of: String, head: String, names: Vec<String>) -> Self {
        let names = names.into_iter();
        let names: Vec<String> = names
            .map(|it| public_name(&it, &it).unwrap_or(it))
            .collect();
        Self {
            of: Some(of),
            head,
            said: format!("the red CI ({})", names.join(", ")),
            names,
            run: None,
        }
    }

    /// The check `run` at `head`.
    #[must_use]
    pub fn check(head: String, run: OwnRun) -> Self {
        let words = run.words.join(" ");
        // An answer names it so, and the digest is that of the words as one.
        let name = public_name(&words, &words).unwrap_or(words);
        let run = run.public();
        let said = if run.directory.is_empty() {
            format!("the failed check `{name}`")
        } else {
            format!("the failed check `{name}` in `{}`", run.directory)
        };
        Self {
            of: None,
            head,
            said,
            names: vec![name],
            run: Some(run),
        }
    }
}

impl Push {
    /// Whether something was repaired, and not only left.
    #[must_use]
    pub fn repairs_something(&self) -> bool {
        let fixed = |answer: &Answer| matches!(answer, Answer::Fixed(_));
        self.repairs.answers.iter().any(fixed)
    }

    /// Whether its repairs need a check: that of a settled item, and one that
    /// isn't proven to leave the PR's own change as it was.
    #[must_use]
    pub fn needs_check(&self) -> bool {
        let item = |(due, answer): (&Due, &Answer)| {
            matches!((&due.cause, answer), (Cause::Item(_), Answer::Fixed(_)))
        };
        let changed = !self.changes.iter().all(|it| it.equivalent);
        self.repairs_something()
            && (changed || self.repairs.due.iter().zip(&self.repairs.answers).any(item))
    }

    /// Refuse a push that doesn't go on from `before`, where the PRs stood, and
    /// one whose answers don't say what it did.
    ///
    /// # Errors
    /// Says what the author has to answer otherwise.
    pub fn follows(&self, before: &[Revision]) -> Result<(), String> {
        let mut moved = Vec::new();
        for now in &self.repairs.revisions {
            let old = before.iter().find(|it| it.of == now.of);
            let old = old.ok_or_else(|| format!("nobody reviewed {}", now.of))?;
            if old.head != now.head {
                moved.push((&now.of, &old.head, &now.head));
            }
        }
        let changes = self.changes.iter().map(|it| &it.change);
        if !changes.map(|it| (&it.pr, &it.from, &it.to)).eq(moved) {
            return Err("what the push changed isn't on record".to_owned());
        }
        if self.repairs_something() {
            if self.changes.is_empty() {
                return Err(
                    "an answer says `fixed` and nothing was pushed since the last one: push the repair, or say why the job is left"
                        .to_owned(),
                );
            }
        } else if let Some(other) = self.changes.iter().find(|it| !it.equivalent) {
            return Err(format!(
                "every job was left, and {} changed: a change that repairs nothing is reviewed by nobody",
                other.change.pr
            ));
        }
        Ok(())
    }
}

impl Record for Push {
    const KIND: &'static str = "review-push";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.repairs.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        self.repairs.check()?;
        self.changes.iter().try_for_each(|it| {
            if it.equivalent && !it.paths.is_empty() {
                return Err(format!(
                    "{} is said to be the same, and {} changed",
                    it.change.pr,
                    it.paths.join(", ")
                ));
            }
            it.change.check()
        })
    }
}

impl Repairs {
    /// The commits that the repairs name: where each is `fixed in`, and those that its
    /// `change` names in full, as further ones and those of another PR.
    #[must_use]
    pub fn commits(&self) -> Vec<&str> {
        let fixes = self.answers.iter().filter_map(|answer| match answer {
            Answer::Fixed(fix) => Some(fix),
            Answer::Left { .. } => None,
        });
        let named = fixes.flat_map(|fix| {
            let words = fix.change.split(|it: char| !it.is_ascii_alphanumeric());
            std::iter::once(fix.commit.as_str()).chain(words.filter(|it| is_full_sha(it)))
        });
        named.collect()
    }

    /// The answers' text, in the form [`answered`] reads.
    #[must_use]
    pub fn text(&self) -> String {
        let mut text = String::new();
        for (due, answer) in self.due.iter().zip(&self.answers) {
            match answer {
                Answer::Left { because, why } => {
                    let word = because.word();
                    let _ = writeln!(text, "## {}. left: {word}: {}\n", due.cause, why.trim());
                }
                Answer::Fixed(fix) => {
                    let _ = writeln!(text, "## {}. fixed in {}\n", due.cause, fix.commit);
                    fix.write(&mut text);
                    text.push('\n');
                }
            }
        }
        text
    }
}

fn shown(text: &mut String, label: &str, shown: &Shown) {
    match shown {
        Shown::By(evidence) => pieces(text, label, evidence),
        Shown::Not { why } => {
            let _ = writeln!(text, "{label}: none: {}", inset(why));
        }
    }
}

fn pieces(text: &mut String, label: &str, evidence: &[Evidence]) {
    for one in evidence {
        let _ = writeln!(
            text,
            "{label}: {} {}: {}",
            one.kind.word(),
            one.reference,
            inset(&one.shows)
        );
    }
}

/// The labelled lines of one answer, a further line joined to the one before.
type Fields = Vec<(String, String)>;

const LABELS: [&str; 7] = [
    "change",
    "failed",
    "nearby",
    "recovery",
    "elsewhere",
    "no test",
    "left",
];

fn label(line: &str) -> Option<(String, String)> {
    let (label, rest) = line.split_once(':')?;
    let known = LABELS.contains(&label)
        || label
            .strip_prefix("case ")
            .is_some_and(|number| number.parse::<usize>().is_ok());
    known.then(|| (label.to_owned(), rest.trim().to_owned()))
}

/// Read the author's file `text` as the answers to `due` in the round `place`,
/// whose repairs are at `revisions`. `pushed` tells whether a commit came after
/// the reviewed head.
///
/// # Errors
/// Every fault, each with the name of what it is about.
pub fn answered(
    (place, revisions): (&Place, &[Revision]),
    due: &[Due],
    text: &str,
    pushed: &dyn Fn(&Commit) -> bool,
) -> Result<Repairs, Vec<String>> {
    let lines: Vec<&str> = text.lines().collect();
    let fenced = balanced_fence_line_indices(&lines);
    let mut faults = Vec::new();
    // It couldn't be made public, and what follows the mark may be a key.
    if let Some(line) = private_key_line(text) {
        faults.push(format!(
            "line {line} has a private key's BEGIN mark: write it in words, and no key"
        ));
    }
    let mut given: Vec<Option<(String, Fields)>> = vec![None; due.len()];
    let mut at = None;
    for (index, line) in lines.iter().enumerate() {
        let heading = line
            .strip_prefix("## ")
            .filter(|_| !fenced.contains(&index));
        if let Some(heading) = heading {
            at = place_of(due, heading);
            match at.and_then(|(of, rest)| Some((of, rest, given.get_mut(of)?))) {
                Some((_, rest, slot @ None)) => *slot = Some((rest.to_owned(), Vec::new())),
                Some((of, ..)) => {
                    faults.push(format!("{} is answered twice", due[of].cause));
                    at = None;
                }
                None => faults.push(format!("`{heading}` answers nothing that was asked")),
            }
            continue;
        }
        let Some((_, fields)) = at.and_then(|(of, _)| given[of].as_mut()) else {
            continue;
        };
        if let Some(field) = label(line).filter(|_| !fenced.contains(&index)) {
            fields.push(field);
        } else if let Some((_, last)) = fields.last_mut() {
            last.push('\n');
            last.push_str(line.strip_prefix("  ").unwrap_or(line));
        }
    }
    let mut answers = Vec::new();
    for (due, given) in due.iter().zip(given) {
        match given {
            None => faults.push(format!("{} has no answer", due.cause)),
            Some((kind, fields)) => match answer(due, &kind, &fields, pushed) {
                Ok(answer) => answers.push(answer),
                Err(why) => faults.extend(why),
            },
        }
    }
    let repairs = Repairs {
        place: place.clone(),
        revisions: revisions.to_vec(),
        due: due.to_vec(),
        answers,
        only_repairs: false,
    };
    if faults.is_empty()
        && let Err(why) = repairs.check()
    {
        faults.push(why);
    }
    if faults.is_empty() {
        Ok(repairs)
    } else {
        Err(faults)
    }
}

/// What the author's file `text` contests of `due`, `None` when it contests nothing:
/// `## <item>. contested: <fact>`, and what follows to the next heading.
///
/// # Errors
/// Every fault: an answer about something else beside it, and what nobody settled.
#[must_use]
pub fn contested(due: &[Due], text: &str) -> Option<Result<Vec<Contested>, Vec<String>>> {
    const MARK: &str = "contested:";
    let lines: Vec<&str> = text.lines().collect();
    let fenced = balanced_fence_line_indices(&lines);
    let (mut all, mut faults) = (Vec::<Contested>::new(), Vec::new());
    let mut is_contest = false;
    let mut is_open = false;
    for (index, line) in lines.iter().enumerate() {
        let heading = (line.strip_prefix("## ")).filter(|_| !fenced.contains(&index));
        let Some(heading) = heading else {
            if let Some(last) = all.last_mut().filter(|_| is_open) {
                last.fact.push('\n');
                last.fact.push_str(line);
            }
            continue;
        };
        is_open = false;
        let found = place_of(due, heading);
        let Some(fact) = found.and_then(|(_, rest)| rest.strip_prefix(MARK)) else {
            faults.push(format!(
                "`{heading}` contests nothing: contest first, and repair what is then asked"
            ));
            continue;
        };
        is_contest = true;
        let item = found.and_then(|(at, _)| due[at].cause.item());
        match item {
            None => faults.push(format!("`{heading}`: only a settled item can be contested")),
            Some(item) if all.iter().any(|it| it.item == *item) => {
                faults.push(format!("{item} is contested twice"));
            }
            Some(item) => {
                is_open = true;
                all.push(Contested {
                    item: item.clone(),
                    fact: fact.to_owned(),
                });
            }
        }
    }
    for one in &mut all {
        one.fact = one.fact.trim().to_owned();
        if one.fact.is_empty() {
            faults.push(format!("{} is contested without a fact", one.item));
        }
    }
    let read = if faults.is_empty() {
        Ok(all)
    } else {
        Err(faults)
    };
    is_contest.then_some(read)
}

/// The form of the answers to `due`, as [`answered`] reads them.
#[must_use]
pub fn form(due: &[Due]) -> String {
    let mut text = String::new();
    for one in due {
        let _ = writeln!(
            text,
            "## {}. fixed in <full commit id>\nchange: <the cause, and what you changed>\nfailed: <test, contract, code or run> <where>: <how it failed without the repair>",
            one.cause
        );
        for case in 1..=one.all_cases().len() {
            let _ = writeln!(text, "case {case}: test <its name>: <what it shows>");
        }
        text.push_str("nearby: code <file>:<line>: <why the path beside it holds>\nrecovery: test <its name>: <what it shows>\nelsewhere: <where you looked, and what you found>\n\n");
    }
    text
}

/// Most faults that a refusal lists, and most characters of each.
const LISTED: usize = 20;
const LISTED_CHARS: usize = 300;

/// `faults` as a bounded text that says how many it leaves out.
#[must_use]
pub fn refusal(faults: &[String]) -> String {
    let mut text = String::new();
    for fault in faults.iter().take(LISTED) {
        let short: String = fault.chars().take(LISTED_CHARS).collect();
        let cut = if short.len() < fault.len() { "…" } else { "" };
        let _ = writeln!(text, "{short}{cut}");
    }
    if let Some(more) = faults.len().checked_sub(LISTED).filter(|more| *more > 0) {
        let _ = writeln!(text, "and {more} more");
    }
    text
}

/// Which of `due` a heading `<name>. <rest>` is about, and the rest. A job's
/// name may hold a dot, so the longest name that fits is taken.
pub(super) fn place_of<'a>(due: &[Due], heading: &'a str) -> Option<(usize, &'a str)> {
    due.iter()
        .enumerate()
        .filter_map(|(at, due)| {
            let name = due.cause.to_string();
            let rest = heading.strip_prefix(&name)?.strip_prefix(". ")?;
            Some((name.len(), at, rest))
        })
        .max_by_key(|(length, ..)| *length)
        .map(|(_, at, rest)| (at, rest.trim_end()))
}

fn answer(
    due: &Due,
    kind: &str,
    fields: &Fields,
    pushed: &dyn Fn(&Commit) -> bool,
) -> Result<Answer, Vec<String>> {
    let what = &due.cause;
    if let Some(left) = kind.strip_prefix("left: ") {
        return left_answer(what, left).map_err(|why| vec![why]);
    }
    let Some(sha) = kind.strip_prefix("fixed in ") else {
        return Err(vec![format!("{what} is neither `fixed in <sha>` nor left")]);
    };
    let mut faults = Vec::new();
    let commit = Commit::new(sha)
        .inspect_err(|why| faults.push(format!("{what}: {why}")))
        .ok();
    if let Some(commit) = commit.as_ref().filter(|commit| !pushed(commit)) {
        faults.push(format!(
            "{what}: {commit} is no commit since the reviewed head"
        ));
    }
    let all = |label: &str| -> Vec<&str> {
        let own = fields.iter().filter(|(of, _)| of == label);
        own.map(|(_, text)| text.trim()).collect()
    };
    let mut one = |label: &str| {
        let texts = all(label);
        if texts.len() != 1 || texts[0].is_empty() {
            faults.push(format!("{what} needs one `{label}:` line"));
        }
        texts.first().copied().unwrap_or_default().to_owned()
    };
    let (change, elsewhere) = (one("change"), one("elsewhere"));
    let mut evidence = |label: &str, texts: &[&str]| {
        if texts.is_empty() {
            faults.push(format!("{what} has no evidence for `{label}`"));
        }
        let read = texts.iter().filter_map(|text| {
            let piece = piece(text);
            if piece.is_none() {
                faults.push(format!(
                    "{what}'s `{label}` is no `<test, contract, code or run> <where>: <what it shows>`"
                ));
            }
            piece
        });
        read.collect::<Vec<Evidence>>()
    };
    let mut part = |label: &str| {
        let texts = all(label);
        if let [text] = texts.as_slice()
            && let Some(why) = text.strip_prefix("none:")
        {
            return Shown::Not {
                why: why.trim().to_owned(),
            };
        }
        Shown::By(evidence(label, &texts))
    };
    let (failed, nearby, recovery) = (part("failed"), part("nearby"), part("recovery"));
    let cases = (1..=due.all_cases().len())
        .map(|number| {
            let label = format!("case {number}");
            evidence(&label, &all(&label))
        })
        .collect::<Vec<_>>();
    let known = |label: &str| {
        let number = label.strip_prefix("case ");
        number.is_none_or(|number| (1..=cases.len()).any(|of| number == of.to_string()))
    };
    for (label, _) in fields.iter().filter(|(label, _)| !known(label)) {
        faults.push(format!("{what} has no `{label}`"));
    }
    let mut most_one = |label: &str| {
        let texts = all(label);
        if texts.len() > 1 {
            faults.push(format!("{what} has more than one `{label}:` line"));
        }
        texts.first().map(|text| (*text).to_owned())
    };
    let (no_test, left) = (most_one("no test"), most_one("left"));
    let Some(commit) = commit.filter(|_| faults.is_empty()) else {
        return Err(faults);
    };
    let fix = Fix {
        commit,
        change,
        failed,
        cases,
        nearby,
        recovery,
        elsewhere,
        no_test,
        left,
    };
    fix.check(due).map_err(|why| vec![why])?;
    Ok(Answer::Fixed(Box::new(fix)))
}

/// What follows `left: `, which only a job may be.
fn left_answer(what: &Cause, left: &str) -> Result<Answer, String> {
    if !matches!(what, Cause::Job(_)) {
        return Err(format!("{what} can't be left"));
    }
    Because::ALL
        .into_iter()
        .find_map(|because| {
            let why = left.strip_prefix(because.word())?.strip_prefix(": ")?;
            let why = why.trim().to_owned();
            Some(Answer::Left { because, why })
        })
        .ok_or_else(|| {
            format!(
                "{what} is left for no known reason: want `left: infrastructure: <why>`, `left: target: <why>` or `left: unrepaired: <why>`"
            )
        })
}

/// `<kind> <reference>: <what it shows>`.
#[must_use]
pub fn piece(text: &str) -> Option<Evidence> {
    let (kind, rest) = text.split_once(' ')?;
    let kind = EvidenceKind::ALL
        .into_iter()
        .find(|known| known.word() == kind)?;
    let (reference, shows) = rest.split_once(": ")?;
    let (reference, shows) = (reference.trim(), shows.trim());
    (!reference.is_empty() && !shows.is_empty()).then(|| Evidence {
        kind,
        reference: reference.to_owned(),
        shows: shows.to_owned(),
    })
}
