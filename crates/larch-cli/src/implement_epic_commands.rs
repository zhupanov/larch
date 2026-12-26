//! `larch implement-epic`: the deterministic commands behind `/implement-epic`
//! (#9096).
//!
//! Each verb works on one session's run directory and, where it must, on the
//! forge through [`larch_core::implement_epic::forge::RunForge`]. The skill's
//! agents call these verbs and read their line-oriented output; the verbs
//! never interpret issue text, comments, or hand-backs beyond their fixed
//! grammars. Only the session agent writes the state tables.

pub mod account;
mod allowance;
mod approvals;
mod attempts;
mod authorizing;
pub mod binding;
pub mod bindings;
mod carrying;
mod checkpoint;
mod checks;
mod cleaning;
pub mod clone;
mod cost_table;
mod deciding;
mod finding;
mod fixing;
mod gating;
mod granting;
mod installation;
mod installation_refusal;
mod issuing;
mod land_check;
mod landing;
mod landing_left;
mod ledger;
mod lift_carry;
mod lifting;
pub mod locks;
mod loop_driver;
mod looping;
mod merge_target;
mod migrating;
mod operator_answers;
mod origins;
mod outstanding;
mod panel_briefs;
mod posting;
mod publishing;
mod record_session;
mod recording;
mod recovering;
mod replying;
mod reports;
mod resolving;
mod restricting;
pub mod review_cli;
pub mod reviewers;
mod reviewing;
mod round_files;
mod round_inputs;
mod rows;
mod rule;
mod same;
mod scripted;
mod splitting;
mod steps;
mod unfinished;
pub mod version;
mod waitlist;
pub mod watching;
mod work;

pub use ledger::suffix as id_suffix;
pub use merge_target::MergeTargetArgs;
pub use resolving::ResolutionArgs;
pub use rows::RowsArgs;

#[cfg(test)]
mod tests;

use clap::{Args, Subcommand};
use larch_core::implement_epic::{
    ops::RunLists,
    settings::Settings,
    table::{
        FoundRow, MovedRow, StateTable, Step, WaitingRow, parse_found_for, parse_list,
        parse_moved_for, parse_waiting_for, render_found_for, render_list, render_moved,
        render_waiting,
    },
};
use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::ExitCode,
};

/// The `implement-epic` verbs.
#[derive(Subcommand)]
pub enum ImplementEpicCommand {
    /// Create a session's run directory and load the epic's state (section 1, The session agent).
    #[command(name = "start-run")]
    StartRun(StartRunArgs),
    /// Validate a drafted state table and keep it (section 3, Plan drafting).
    Draft(DraftArgs),
    /// Print the plan table and the state block exactly as the next
    /// checkpoint writes them, from the run directory alone (#9164).
    ///
    /// Reads the state, waiting, found and moved tables and the run's
    /// `epic.md`; calls no forge and writes nothing. Prints the plan table,
    /// an empty line, then the state block. Exits 1 with `show: the steps
    /// wait for each other in a cycle` on stderr when they do.
    Show(RunArgs),
    /// File one part of a cross-repo step as its own sub-issue (section 3, Plan drafting).
    Split(SplitArgs),
    /// Protocol 2: record an owner's split of its step at the start (#9165).
    ///
    /// Reads `split.md` and each `part-<i>.md` from the step's directory and
    /// checks them all first: a fault prints `split refused <why>` and exits
    /// 1 with nothing posted, filed or changed. So does `split unsettled part
    /// <i>: <why>`, when which issue is a part, or whose, is for a person to
    /// settle. Then posts the split on the step's issue once, files parts 2 up
    /// once each as children of the epic, adds their steps first, adds them to
    /// every dependent of the step, and notes the split on the step. Safe to
    /// run again.
    #[command(name = "split-start")]
    SplitStart(StepOnlyArgs),
    /// Move a step through one transition and sync its child issue (section 3, Transitions).
    Step(StepArgs),
    /// Set columns of a step (section 3, State table).
    Set(SetArgs),
    /// Add a step (section 3, State table).
    Add(AddArgs),
    /// Run the scheduler (section 3, The scheduler).
    Next(RunArgs),
    /// Fill a brief into a file and print the one-line Agent prompt (section 1, Agent topology and The step owner).
    Brief(BriefArgs),
    /// Append one phase line to a step's log (section 1, The step owner).
    Log(LogArgs),
    /// Set an owner's deadline (section 3, Waiting without turns).
    Deadline(DeadlineArgs),
    /// Record an owner hand-back in one operation (section 1, The owner's hand-back). Under
    /// protocol 2 a replay changes nothing, and a forge failure exits 3 with
    /// an `unrecorded` line, to run again; `--reply` records an owner's reply
    /// that came with no hand-back file, when it is in the hand-back's form.
    Record(RecordArgs),
    /// Protocol 2: stop the bgjob jobs left running in one step directory,
    /// or in every step directory of the run, by their registry entries.
    #[command(name = "stop-jobs")]
    StopJobs(StopJobsArgs),
    /// Protocol 2: reconcile the steps a broken session left with what of it may still run (#9777)
    Recover(RecoverArgs),
    /// Check a worker hand-back's counts against its file (section 5, Checks of fixes).
    #[command(name = "check-worker")]
    CheckWorker(CheckWorkerArgs),
    /// Print the next round number of a step directory (section 4, Round files on a PR); under
    /// protocol 2 fetch, then reserve it under the step's round lock.
    Round(RoundArgs),
    /// Post a round file on a PR of the step (section 4, Round files on a PR).
    #[command(name = "round-post")]
    RoundPost(RoundPostArgs),
    /// Restore round files from the step's PRs (section 4, Round files on a PR).
    #[command(name = "round-fetch")]
    RoundFetch(RoundFetchArgs),
    /// Protocol 2: make one reviewer's file the one comment of it that counts.
    #[command(name = "round-adopt")]
    RoundAdopt(RoundAdoptArgs),
    /// Protocol 2: count the step's review rounds and reserve the next, up to 3.
    #[command(name = "round-review")]
    RoundReview(RoundFetchArgs),
    /// Protocol 2: count the step's review rounds, reserving nothing.
    #[command(name = "round-count")]
    RoundCount(RoundFetchArgs),
    /// Protocol 2: check a review round's triage and votes, and tally every
    /// item (#9185).
    ///
    /// Reads `triage-<n>.md`, every `findings-<n>-<reviewer>.md` and the vote
    /// files `vote-<n>-<k>-<party>.md` of discussion rounds 1 and 2 from the
    /// step directory, in one scan, and nothing from the forge. Prints one
    /// tab-separated line per item, `item <m> <fix|drop|open> <fix id or ->
    /// <blocking|not blocking|-> <how>`, then any `outage <k> opus due`,
    /// `outage <k> opus voted` or `outage <k> fix` line, the `settled` line,
    /// and `due discuss 1`, `due discuss 2` or `due compile`. Exits 1 with
    /// every fault found and nothing on stdout when a file is out of form.
    Settle(SettleArgs),
    /// Protocol 2: the checks of a round of fixes (#9188): `plan` gives each
    /// finding to its raisers, `substitute` names who checks for a failed
    /// reviewer, and `merge` makes the round's findings file of the checks.
    Checks(checks::ChecksArgs),
    /// Protocol 2: decide alone a finding the panel kept whose last fix is
    /// still short (#9189), or a blocking finding of the check after
    /// agreement whose unchecked last fix is short (#9190).
    ///
    /// Requires `findings-<round>.md` to hold the finding, and a panel round
    /// up to `round` to have kept it unless `round` is the check after
    /// agreement, where the finding must block. Adds `## <finding>. <why>` to
    /// `decided-<round>.md`, logs phase `decided` with `<round> <finding>
    /// <why>`, posts the file as a round file on the step's first PR, and
    /// comments the decision there. Each part is done once, so running it
    /// again with the same finding and words changes nothing; other words
    /// for a decided finding are refused.
    Decide(DecideArgs),
    /// Protocol 2: whether a step's review ran and agreed to the heads it is
    /// about to land (#9191).
    ///
    /// Reads the step's round files, only those this run wrote or fetched
    /// from the step's PRs as the run's own account's comments, its
    /// `cli-usage.tsv`, and the forge where a landed head is not one a review
    /// or check read. Prints one tab-separated line: `reviewed <step> <how>`
    /// (exit 0) or `blocked no review of <head>: <why>` (exit 4). Exits 1,
    /// the reason on stderr, for a step that is none of the run's, heads
    /// that don't match the PRs in number, and a forge read that fails.
    Reviewed(ReviewedArgs),
    /// Make a fresh clone of a step for one agent (#9169).
    Clone(CloneArgs),
    /// Stage a step for one reviewer call and call it (#9179).
    #[command(name = "review-cli")]
    ReviewCli(ReviewCliArgs),
    /// Wait for CI on one commit (section 6, Wait for CI on one commit).
    #[command(name = "ci-wait")]
    CiWait(CiWaitArgs),
    /// Read what a PR owes before it may merge (#9197).
    #[command(subcommand)]
    Approvals(ApprovalsCommand),
    /// Land a step's PRs at their agreed heads (section 6, The landing's course).
    Land(LandArgs),
    /// Record a landing's outcome (section 6, The landing's course).
    #[command(name = "land-record")]
    LandRecord(LandRecordArgs),
    /// Delete a merged step's clones and their build output.
    Clean(CleanArgs),
    /// Wait for the default branch's CI on a merge commit (section 6, Post-merge).
    #[command(name = "post-merge")]
    PostMerge(PostMergeArgs),
    /// Make a reformat step's PR by script (section 3, Reformat steps).
    #[command(name = "reformat-do")]
    ReformatDo(StepOnlyArgs),
    /// Check a reformat PR against the formatters (section 3, Reformat steps).
    #[command(name = "reformat-check")]
    ReformatCheck(StepOnlyArgs),
    /// Record a reformat verdict, or fall back to the full path (section 3, Reformat steps).
    #[command(name = "reformat-record")]
    ReformatRecord(ReformatRecordArgs),
    /// Run a chore step's guarded actions (section 3, Chore steps).
    Chore(StepOnlyArgs),
    /// Record a skill step's hand-back (section 3, Skill steps).
    #[command(name = "skill-record")]
    SkillRecord(StepOnlyArgs),
    /// Gather a skill step's reports into `reports.md`; wait for targets,
    /// move an answered report aside, or record a relayed one (#9205).
    Reports(ReportsArgs),
    /// The session agent's watcher wait (section 3, Waiting without turns).
    Watch(WatchArgs),
    /// File what a run found and make it a step (section 3, What a run finds).
    Found(FoundArgs),
    /// Move a todo step's issue out of the run (section 3, What a run finds).
    Move(MoveArgs),
    /// Log an anomaly, and file it when `SKILL_BUGS_REPO` is set (section 3, What a run finds).
    Anomaly(AnomalyArgs),
    /// Measure an agent's last-request context (section 1, Context limits); under protocol 2,
    /// `--step` measures the step's owner and logs the reading (#9170).
    Context(ContextArgs),
    /// Protocol 2: an owner's foreground `bgjob` wait, with its context
    /// reading at a job's first wait (#9170).
    Wait(JobWaitArgs),
    /// Protocol 2: the owner's foreground wait for its fixer's hand-back
    /// file `<step dir>/fixer-<n>.md` (#9175).
    ///
    /// Looks at once, then every `AWAIT_POLL` seconds for at most
    /// `AWAIT_SECONDS`, touching nothing in the step directory. Present: the
    /// file whole, then `await: exit 0`. Absent: `await: running`. At its
    /// first call for a file it first prints the owner's context line, kept
    /// in `<file>.context`. `--ended` looks once, and with no file logs
    /// `handback: fix <n> attempt <k>: ended with no file` and exits 1;
    /// `--attempt <k>` names the attempt a relayed report is of, and a
    /// `--ended` for an attempt already handled prints `await: fix <n>
    /// attempt <k>: handled already` and waits as without it. With no file,
    /// a wait without `--ended` fails the same once the run's transcript
    /// shows the round's fixers of the run's own lineage ended, and ends
    /// `await: end unread: <why>` in place of `await: running` when it
    /// cannot read that (#9444), a fixer with no `"finished": true` whose
    /// files are unchanged for 900 seconds or whose `finished` is not a
    /// boolean included (#9446).
    #[command(name = "await-file")]
    AwaitFile(AwaitFileArgs),
    /// Protocol 2: check a fixer's hand-back file `fixer-<n>.md` and its
    /// answers against `findings-<n>.md` and `decisions-<n>.md` (#9175).
    ///
    /// On success logs `handback: fix <n> <heads> fixed <n> disputed <n>
    /// later <n>`, renames `candidate-answers-<n>.md` to `answers-<n>.md`,
    /// and prints `answers <path>` and `heads <heads>`. On a refusal prints
    /// every fault, exits 1, and renames nothing.
    #[command(name = "fixer-check")]
    FixerCheck(FixerCheckArgs),
    /// Price the session and check the tripwire (section 3, Cost accounting and the tripwire).
    Price(PriceArgs),
    /// Protocol 2: set the run's tripwire limit, kept for its loop, or read
    /// the last pricing's tripwire lines (#9155).
    Tripwire(TripwireArgs),
    /// Write the run's state into the epic and sync its children (section 3, Checkpoints).
    Checkpoint(CheckpointArgs),
    /// Record a session that ended without its last checkpoint from its
    /// transcripts (protocol 2).
    #[command(name = "record-session")]
    RecordSession(RecordSessionArgs),
    /// Sync the epic's child issues (section 3, Child issue sync).
    Sync(RunArgs),
    /// Reopen an issue a person or a push closed while its step was
    /// unfinished, on the operator's word.
    Reopen(ReopenArgs),
    /// Add a waiting row (section 3, The waiting list).
    #[command(name = "waiting-add")]
    WaitingAdd(WaitingAddArgs),
    /// Ask the forge which waiting rows are settled (section 3, The waiting list).
    #[command(name = "waiting-check")]
    WaitingCheck(RunArgs),
    /// Settle a waiting row (section 3, The waiting list).
    #[command(name = "waiting-settle")]
    WaitingSettle(WaitingSettleArgs),
    /// Print each waiting row in full; calls no forge and writes nothing.
    #[command(name = "waiting-show")]
    WaitingShow(RunArgs),
    /// Check a continuation's form and keep it (section 1, The session agent).
    Continuation(FileArgs),
    /// Carry the step files a protocol-2 continuation names and print
    /// `ahead` hand-backs (section 1, The session agent).
    #[command(name = "continuation-read")]
    ContinuationRead(ContinuationReadArgs),
    /// Close the epic when everything is done and write the summary (section 1, The session agent).
    Finish(FileArgs),
    /// Start the next session of the loop (section 7, The loop driver).
    #[command(name = "loop-start")]
    LoopStart(LoopStartArgs),
    /// Read a session's hand-back and tell the loop what to do (section 7, The loop driver).
    #[command(name = "loop-end")]
    LoopEnd(LoopEndArgs),
    /// Record the operator's answer to one question (section 7, The loop driver). Under
    /// protocol 2 it also takes the operator's word on a person step: the
    /// ref is the person row's step (#9408).
    #[command(name = "loop-answer")]
    LoopAnswer(LoopAnswerArgs),
    /// Protocol 2: record the operator's standing grant (#9203): every lift
    /// question about an agreed step's PR in the projects of their instruction
    /// `lift approvals for <projects>` settles as a lift, for the loop under
    /// way. Prints `granted <g>
    /// <projects>`.
    #[command(name = "loop-grant")]
    LoopGrant(LoopGrantArgs),
    /// Protocol 2: end every open standing grant of the loop (#9203).
    /// Prints `ended <g>` for each, or `ended none`.
    #[command(name = "loop-hold")]
    LoopHold(LoopHoldArgs),
    /// Protocol 2: record a message of the operator's for the session
    /// (#9734), refused unless this host's transcript holds it as the
    /// operator's. Prints `word <w>`.
    #[command(name = "loop-word")]
    LoopWord(LoopWordArgs),
    /// Protocol 2: record an agent's report as evidence (#9734), with the
    /// origin the host gives for the agent. Prints `report <r> <from>`.
    #[command(name = "loop-report")]
    LoopReport(LoopReportArgs),
    /// Protocol 2: print the operator's words and the agents' reports that
    /// wait for this run's session, apart (#9734).
    Inbox(InboxArgs),
    /// Move a protocol-1 epic to protocol 2, or answer one held head (#9141).
    Migrate(MigrateArgs),
    /// Merge conflicts that are only Markdown table rows, in a clone where a
    /// merge is under way (#9194).
    Rows(RowsArgs),
    /// Merge a PR's current target branch into its branch in the owner's
    /// clone, for a conflict round after agreement (#9195): never a rebase.
    ///
    /// Prints `resolver <git|rows>` and `clean <new head>`, or
    /// `conflicts <paths>` with the merge left in progress; writes the
    /// round's `findings-<n>.md` and records a `conflict` note.
    #[command(name = "merge-target")]
    MergeTarget(MergeTargetArgs),
    /// Give a merge of the target resolved by hand after the last fix a round
    /// of its own, its resolution to be read alone (#9910).
    ///
    /// Writes the reserved round's `findings-<n>.md` and prints
    /// `read <PR> <from> <head> <paths>` for each PR.
    Resolution(ResolutionArgs),
    /// Decide whether the operator's lift of a PR at `--from` carries to a
    /// conflict round's head `--to` (#9202); print `carry <PR> <from> <to>:
    /// carried` or `...: not carried: <why>`, and record it in the step's
    /// `carry-<i>.txt` whenever both heads can be read.
    #[command(name = "lift-carry")]
    LiftCarry(lift_carry::LiftCarryArgs),
    /// Write an operator's rule into the epic's description, quoted, under
    /// `### The operator's rules` (#9160).
    ///
    /// The rule's text comes from `--file`, else from standard input. Prints
    /// `rule written <epic>`, or `rule there <epic>` when the section already
    /// holds the entry, tab-separated.
    Rule(RuleArgs),
    /// Probe the review panel's CLIs against `reviewers.tsv` (#9176).
    Reviewers(ReviewersArgs),
    /// Print the per-step cost table of the run's session, or with `--all`
    /// of every session of the epic (#9156).
    ///
    /// Reads the run's state, its session priced now (else its costs
    /// comment), the epic's trusted costs and timeline comments, and each
    /// PR's size; writes nothing. Prints a first line naming the sessions
    /// and what is unknown, then the table in a code fence. Exits 1 on a run
    /// with no state or a costs comment it can't read.
    Table(TableArgs),
    /// Print a step's review panel from the last risk line of its log (#9171).
    Panel(PanelArgs),
    /// Protocol 2: tally one round of a work outside steps (#9184).
    ///
    /// Reads each named reviewer's `answer-<round>-<cli>.md` in
    /// `steps/@<qref>/`; a reviewer with none whose retry failed is out and
    /// counts for no one. Prints `answer <cli> agreed|open <k>|out` per
    /// reviewer, then `agreed <round>`, `open <round> next <round + 1>`, or
    /// at round 3 `capped 3 question <ref>` after adding the points still
    /// open, with each reviewer's position, as a question (`capped 3
    /// operator` with `--cap-rule`). An ended work prints `ended <how>`.
    #[command(name = "work-round")]
    WorkRound(WorkRoundArgs),
}

#[derive(Args)]
pub struct WorkRoundArgs {
    #[arg(long)]
    run: PathBuf,
    /// The operator's question the work answers, `q<n>`.
    #[arg(long)]
    work: String,
    #[arg(long)]
    round: u32,
    /// The reviewers the operator named, comma-separated.
    #[arg(long)]
    reviewers: String,
    /// The operator's agreement rule: all, all-but-one or majority.
    #[arg(long, default_value = "all")]
    rule: String,
    /// The operator said what happens at the cap: add no question.
    #[arg(long)]
    cap_rule: bool,
}

#[derive(Args)]
pub struct RuleArgs {
    /// The epic: `owner/repo#n`, `group&iid`, a URL of either, or a bare number.
    #[arg(long)]
    epic: String,
    /// What the rule covers, one line with no tab and no `|` (`step s4`, `the run`).
    #[arg(long)]
    scope: String,
    /// The question the rule answered (`q3`), or `-`.
    #[arg(long)]
    question: String,
    /// The day the operator gave it, `YYYY-MM-DD`; today in UTC by default.
    #[arg(long)]
    date: Option<String>,
    /// The rule's text; standard input without it.
    #[arg(long)]
    file: Option<PathBuf>,
}

#[derive(Args)]
pub struct PanelArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// A reviewer a run's rule adds to every review of the step, whatever its
    /// risk (`fable`); repeatable, each printed once.
    #[arg(long = "add")]
    add: Vec<String>,
}

#[derive(Args)]
pub struct TableArgs {
    /// The session's run directory.
    #[arg(long)]
    run: PathBuf,
    /// Every session of the epic, from its costs comments.
    #[arg(long)]
    all: bool,
}

#[derive(Args)]
pub struct ReviewersArgs {
    /// Also append each line to `<run>/reviewers.log` with its UTC time, and
    /// hold the run's epic to the account and identities it began with.
    #[arg(long)]
    run: Option<PathBuf>,
    /// Go on with the epic under this session's account in place of the
    /// earlier one, only when the operator said so. Each reviewer starts a
    /// new conversation.
    #[arg(long, requires = "run")]
    replace_account: bool,
}

#[derive(Args)]
pub struct ReportsArgs {
    /// The skill step's directory, holding `reports/` and `reports.md`.
    #[arg(long)]
    step_dir: PathBuf,
    /// Gather until each target has a report, at most `AWAIT_SECONDS`:
    /// targets comma-separated, or `none`.
    #[arg(long, conflicts_with_all = ["answered", "relayed"])]
    wait: Option<String>,
    /// Gather, then move this target's report aside before it is answered.
    #[arg(long, conflicts_with = "relayed")]
    answered: Option<String>,
    /// Record the report of this target that came by message, from `--file`.
    #[arg(long, requires = "file")]
    relayed: Option<String>,
    /// The relayed report's file.
    #[arg(long, requires = "relayed")]
    file: Option<PathBuf>,
}

#[derive(Args)]
pub struct RunArgs {
    /// The session's run directory.
    #[arg(long)]
    run: PathBuf,
}

#[derive(Args)]
pub struct StepOnlyArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
}

#[derive(Args)]
pub struct CleanArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// Protocol 2: PRs of the step the state does not list yet,
    /// comma-separated, read while the state lists none.
    #[arg(long, value_delimiter = ',')]
    prs: Vec<String>,
}

/// The `approvals` verbs.
#[derive(Subcommand)]
pub enum ApprovalsCommand {
    /// Print what one PR at a head owes before it may merge, read from its
    /// own base branch: `none`, `lift <what>` or `kept <why>`.
    ///
    /// Prints one line and exits 0; writes nothing. Exits 1 on a malformed
    /// argument.
    Read(ApprovalsReadArgs),
    /// Put back what a killed or failed GitLab approval lift left: the state
    /// files given, or with none every leftover in the state directory.
    ///
    /// Prints one line a file, `<word> <state file> [<detail>]`, then its
    /// `merged, left`, `auto-merge not set again` and `merged in the window`
    /// lines. Exits 3 when any file is `left`, otherwise 0. Run it from a
    /// clone on the lift's GitLab host.
    Restore(ApprovalsRestoreArgs),
}

#[derive(Args)]
pub struct ApprovalsRestoreArgs {
    /// A state file to restore; repeatable.
    #[arg(long)]
    state: Vec<PathBuf>,
}

#[derive(Args)]
pub struct ApprovalsReadArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    pr: String,
    /// The head the PR must have, 40 hex.
    #[arg(long)]
    head: String,
}

#[derive(Args)]
pub struct LandArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// Protocol 2: the step's PRs, in order, when its owner lands it before
    /// the state records them. Comes with `--heads`.
    #[arg(long, value_delimiter = ',')]
    prs: Vec<String>,
    /// Protocol 2: the agreed head of each `--prs` PR, 40 hex, in the same order.
    #[arg(long, value_delimiter = ',')]
    heads: Vec<String>,
    /// Protocol 2: run every check the landing makes and merge nothing; one
    /// line a PR. Writes nothing and takes no lock. Refused under protocol 1.
    #[arg(long)]
    check: bool,
}

#[derive(Args)]
pub struct RecordArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// Protocol 2: the reply of the step's newest owner's Agent call, which
    /// came with no hand-back recorded.
    #[arg(long)]
    reply: Option<PathBuf>,
    /// Protocol 2: check the reply's form alone, changing nothing.
    #[arg(long, requires = "reply")]
    check: bool,
}

#[derive(Args)]
pub struct RecoverArgs {
    #[arg(long)]
    run: PathBuf,
    /// The question whose recorded answer says the agents it names stopped.
    #[arg(long)]
    confirmed: Option<String>,
}

#[derive(Args)]
pub struct StopJobsArgs {
    #[arg(long)]
    run: PathBuf,
    /// The one step whose jobs to stop; every step of the run without it.
    #[arg(long)]
    step: Option<String>,
}

#[derive(Args)]
pub struct FileArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    file: PathBuf,
}

#[derive(Args)]
pub struct ContinuationReadArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    file: Option<PathBuf>,
}

#[derive(Args)]
pub struct StartRunArgs {
    #[arg(long)]
    scratch: PathBuf,
    #[arg(long)]
    epic: String,
    #[arg(long)]
    session: u32,
    /// The run's protocol; version 58's brief never passes it.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=2))]
    protocol: u8,
    /// Protocol 2: the loop driver's transcript (`<id>.jsonl`), as
    /// `loop-start` resolved it; else found by `CLAUDE_CODE_SESSION_ID`.
    #[arg(long)]
    transcript: Option<PathBuf>,
    /// Protocol 2: the session's id, as `loop-start` printed it; it names
    /// the run directory and keys the session's comments.
    #[arg(long, requires = "loop_dir")]
    session_id: Option<String>,
    /// Protocol 2: the loop directory, as `loop-start` printed it.
    #[arg(long = "loop", requires = "session_id")]
    loop_dir: Option<PathBuf>,
    /// Protocol 2: the limited run's `<n>/<since>`, as `loop-start`
    /// printed its `limit` line (#9161).
    #[arg(long)]
    limit: Option<String>,
}

#[derive(Args)]
pub struct DraftArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    file: PathBuf,
    /// The operator declared no skill steps.
    #[arg(long)]
    no_skill_steps: bool,
}

#[derive(Args)]
pub struct SplitArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    #[arg(long)]
    project: String,
    #[arg(long)]
    title: String,
    #[arg(long)]
    body_file: PathBuf,
}

#[derive(Args)]
pub struct StepArgs {
    #[arg(long)]
    run: PathBuf,
    /// start, review, agreed, merged, close, already-done, give-up, or drop;
    /// under protocol 2 also done.
    operation: String,
    step: String,
    /// The PR of `already-done`, or the one-line why of `done`.
    argument: Option<String>,
}

#[derive(Args)]
pub struct SetArgs {
    #[arg(long)]
    run: PathBuf,
    step: String,
    /// `<column>=<value>` pairs.
    #[arg(required = true)]
    fields: Vec<String>,
    /// Allow a lower first-review count.
    #[arg(short = 'f')]
    force: bool,
}

#[derive(Args)]
pub struct AddArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    #[arg(long)]
    kind: String,
    #[arg(long)]
    issue: Option<String>,
    #[arg(long)]
    blocked_by: Option<String>,
    #[arg(long)]
    merge_after: Option<String>,
    #[arg(long)]
    note: Option<String>,
    /// Insert the step as row 1.
    #[arg(long)]
    first: bool,
}

#[derive(Args)]
pub struct BriefArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long, required_unless_present = "work", default_value = "")]
    step: String,
    /// Protocol 2: the operator's question (`q<n>`) whose work outside
    /// steps the agent does, in place of `--step` (#9184).
    #[arg(long)]
    work: Option<String>,
    /// owner, implementer, reviewer, fixer, checker, or skill; under
    /// protocol 2 also discuss.
    #[arg(long)]
    role: String,
    #[arg(long)]
    template: PathBuf,
    /// Why a step with a predecessor gets a new owner.
    #[arg(long)]
    why: Option<String>,
    /// A round number for a fixer or checker, or a successor's number.
    #[arg(long)]
    number: Option<u32>,
    /// A file whose text fills `{{context}}`, or the context line of
    /// `{{note_line}}` or `{{context_line}}`; refused for a template with
    /// none of them.
    #[arg(long)]
    context_file: Option<PathBuf>,
    /// A file whose text fills `{{findings}}`; refused for a template
    /// without it.
    #[arg(long)]
    findings_file: Option<PathBuf>,
    /// `key=value` fills.
    #[arg(long = "set")]
    values: Vec<String>,
    /// Protocol 2: the plan's words for the step's size, written as the
    /// `size:` line that opens `{{context}}`.
    #[arg(long)]
    size: Option<String>,
    /// Protocol 2: the reviewer CLI (`codex`, `cursor`, `opus` or `fable`)
    /// a review's, discussion vote's or check's brief is for.
    #[arg(long)]
    reviewer: Option<String>,
}

#[derive(Args)]
pub struct LogArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    #[arg(long)]
    phase: String,
    #[arg(long)]
    text: String,
}

#[derive(Args)]
pub struct DeadlineArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    #[arg(long, default_value_t = 10)]
    minutes: u64,
    /// The owner waits on CI.
    #[arg(long)]
    ci: bool,
}

/// The arguments of `check-worker`'s other forms, which clap refuses with
/// protocol 2's `--kind compiled --dir --round`.
const COMPILED_CONFLICTS: [&str; 12] = [
    "file",
    "counts",
    "run",
    "step",
    "fixed",
    "disputed",
    "later",
    "findings",
    "decisions",
    "blocking",
    "not_blocking",
    "only",
];

#[derive(Args)]
pub struct CheckWorkerArgs {
    /// The worker's file: findings and answers.
    #[arg(long, required_unless_present = "dir", conflicts_with_all = ["dir", "round"])]
    file: Option<PathBuf>,
    /// findings or answers; under protocol 2 also compiled and checked.
    #[arg(long)]
    kind: String,
    /// The claimed counts, comma-separated: version 58's form, and protocol
    /// 2's `findings`.
    #[arg(long, conflicts_with_all = ["dir", "round"])]
    counts: Option<String>,
    /// Protocol 2's compiled: the step directory, inside a run's `steps`.
    #[arg(long, requires = "round", conflicts_with_all = COMPILED_CONFLICTS)]
    dir: Option<PathBuf>,
    /// Protocol 2's compiled: the review round whose list to check.
    #[arg(
        long,
        requires = "dir",
        conflicts_with_all = COMPILED_CONFLICTS,
        value_parser = clap::value_parser!(u32).range(1..)
    )]
    round: Option<u32>,
    /// The run; its protocol says which form applies. Protocol 2's `answers`
    /// needs it.
    #[arg(long, requires = "step")]
    run: Option<PathBuf>,
    #[arg(long, requires = "run")]
    step: Option<String>,
    /// Protocol 2's `answers`: the claimed counts of each kind.
    #[arg(long)]
    fixed: Option<usize>,
    #[arg(long)]
    disputed: Option<usize>,
    #[arg(long)]
    later: Option<usize>,
    /// Protocol 2's `answers`: the findings file they answer; `checked`:
    /// the findings file checked, in its step directory.
    #[arg(long)]
    findings: Option<PathBuf>,
    /// Protocol 2's `answers`: the owner's decisions a fixer's answers follow.
    #[arg(long, requires = "findings")]
    decisions: Option<PathBuf>,
    /// Protocol 2's `answers`: the step's PRs, to hold the answers to their
    /// heads as the landing will.
    #[arg(long, requires_all = ["run", "findings"])]
    prs: Option<String>,
    /// Protocol 2's `checked`: the claimed blocking count.
    #[arg(long)]
    blocking: Option<u32>,
    /// Protocol 2's `checked`: the claimed not-blocking count.
    #[arg(long)]
    not_blocking: Option<u32>,
    /// Protocol 2's `checked`: the findings the check was given,
    /// comma-separated.
    #[arg(long)]
    only: Option<String>,
}

#[derive(Args)]
pub struct RoundArgs {
    /// A step directory: version 58's form, which reserves nothing.
    #[arg(long, required_unless_present = "run", conflicts_with_all = ["run", "step", "prs"])]
    dir: Option<PathBuf>,
    #[arg(long, requires = "step")]
    run: Option<PathBuf>,
    #[arg(long, requires = "run")]
    step: Option<String>,
    /// PRs of the step the state does not list yet, comma-separated.
    #[arg(long, value_delimiter = ',', requires = "run")]
    prs: Vec<String>,
}

#[derive(Args)]
pub struct RoundPostArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The file's name in the step directory.
    #[arg(long)]
    file: String,
    /// What the file is; protocol 1 needs it, protocol 2 says it from the name.
    #[arg(long)]
    what: Option<String>,
    /// The PR to post on. Protocol 2 needs it; protocol 1 takes the step's
    /// first PR, before the state records it or as recorded.
    #[arg(long)]
    pr: Option<String>,
    /// Protocol 2: the question about this pending post the operator answered.
    #[arg(long)]
    answered: Option<String>,
    /// With `--answered`: the id of the comment the operator named.
    #[arg(long, requires = "answered", conflicts_with = "again")]
    comment: Option<String>,
    /// With `--answered`: the operator allowed one more post.
    #[arg(long, requires = "answered")]
    again: bool,
}

#[derive(Args)]
pub struct RoundFetchArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// Protocol 2: PRs of the step the state does not list yet, comma-separated.
    #[arg(long, value_delimiter = ',')]
    prs: Vec<String>,
}

#[derive(Args)]
pub struct ReviewedArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The step's PRs in the state's order, comma-separated.
    #[arg(long, value_delimiter = ',', required = true)]
    prs: Vec<String>,
    /// One head per PR, comma-separated: 40 hexadecimal digits, or `-` for a
    /// merged PR.
    #[arg(long, value_delimiter = ',', required = true)]
    heads: Vec<String>,
    /// One merge commit per PR, comma-separated, `-` for none (the default).
    #[arg(long, value_delimiter = ',')]
    merged: Vec<String>,
    /// Fetch the step's round files from all its PRs first when its files
    /// show no review or hold files carried from an earlier run directory.
    #[arg(long)]
    fetch: bool,
}

#[derive(Args)]
pub struct RoundAdoptArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The PR whose comments settle the file.
    #[arg(long)]
    pr: String,
    /// The reviewer's file's name in the step directory.
    #[arg(long)]
    file: String,
}

#[derive(Args)]
pub struct SettleArgs {
    /// The step directory.
    #[arg(long)]
    dir: PathBuf,
    /// The review round `n` whose triage to settle.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    round: u32,
}

#[derive(Args)]
pub struct DecideArgs {
    /// The step directory, inside a run's `steps`.
    #[arg(long)]
    dir: PathBuf,
    /// The round `q` of the findings that hold the finding short: the
    /// check of the panel's last fix, the panel's own list, or the check
    /// after agreement.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    round: u32,
    /// The finding's number.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    finding: u32,
    /// Why the owner decides it so, one line.
    #[arg(long)]
    why: String,
    /// The step's first PR, while the state lists none for the step.
    #[arg(long)]
    pr: Option<String>,
}

#[derive(Args)]
pub struct CloneArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The step's PRs in order, comma-separated, in place of the state's.
    #[arg(long)]
    prs: Option<String>,
    /// The branch to check out when no PR is unmerged.
    #[arg(long)]
    branch: Option<String>,
}

/// `review-cli`'s options, every one checked by the command itself so a
/// malformed or missing one is a refusal (exit 1), never clap's exit 2.
#[derive(Args, Clone, Debug, Default)]
pub struct ReviewCliArgs {
    #[arg(long)]
    run: Option<PathBuf>,
    #[arg(long)]
    step: Option<String>,
    /// The reviewer: codex, cursor, opus or fable.
    #[arg(long)]
    cli: Option<String>,
    /// review, discuss or check.
    #[arg(long)]
    role: Option<String>,
    /// The filled-in brief, staged as brief.md.
    #[arg(long)]
    brief: Option<PathBuf>,
    /// The reviewer's own clone, with every PR branch of the step.
    #[arg(long)]
    clone: Option<PathBuf>,
    /// `<n>` for a review or check, `<n>-<k>` (k 1 or 2) for a vote.
    #[arg(long)]
    round: Option<String>,
    /// 1, or 2 for the one retry.
    #[arg(long)]
    attempt: Option<String>,
    /// The step's PRs in order, lowest of a stack first, comma-separated.
    #[arg(long)]
    prs: Option<String>,
    /// A check's findings file.
    #[arg(long)]
    findings: Option<PathBuf>,
    /// A check's answers file.
    #[arg(long)]
    answers: Option<PathBuf>,
    /// A check's heads the fix started from, one per PR, `-` for a merged PR.
    #[arg(long)]
    before: Option<String>,
    /// The findings a check is limited to, comma-separated.
    #[arg(long)]
    only: Option<String>,
    /// The reviewer whose findings a substitute (`--cli`) checks.
    #[arg(long = "for")]
    for_cli: Option<String>,
    /// A vote's discussion thread.
    #[arg(long)]
    thread: Option<PathBuf>,
    /// The only paths `diff-<i>.patch` holds, comma-separated: all that a
    /// scripted reformat's recheck found beyond the formatters (#9789).
    #[arg(long)]
    paths: Option<String>,
    /// The PR the reviewer's file is posted on.
    #[arg(long)]
    post: Option<String>,
    /// Protocol 2: the operator's question (`q<n>`) whose work outside
    /// steps the call reviews, in place of `--step` (#9184).
    #[arg(long)]
    work: Option<String>,
    /// The work's inputs, comma-separated files, staged beside `brief.md`.
    #[arg(long)]
    inputs: Option<String>,
}

#[derive(Args)]
pub struct CiWaitArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    pr: String,
    /// The head commit; under protocol 2 its full 40-digit SHA.
    #[arg(long)]
    head: String,
    /// Start the PR's CI once when its head has a CI configuration and no
    /// pipeline (protocol 2 only).
    #[arg(long)]
    start: bool,
}

#[derive(Args)]
pub struct LandRecordArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The landing's output file.
    #[arg(long)]
    file: PathBuf,
}

#[derive(Args)]
pub struct PostMergeArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    project: String,
    #[arg(long)]
    commit: String,
}

#[derive(Args)]
pub struct ReformatRecordArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The do or check output file.
    #[arg(long)]
    file: PathBuf,
}

#[derive(Args)]
pub struct WatchArgs {
    #[arg(long)]
    run: PathBuf,
    /// The Claude Code session directory holding `subagents/`.
    #[arg(long)]
    transcripts: Option<PathBuf>,
    /// Protocol 2: a wait while winding down, which ends neither on a trip
    /// nor on an unpriced session.
    #[arg(long)]
    tripped: bool,
}

#[derive(Args, Default)]
pub struct FoundArgs {
    #[arg(long)]
    run: PathBuf,
    /// bug, work, or person.
    #[arg(long)]
    kind: String,
    /// The step it was found in; under protocol 2 also `-` for none.
    #[arg(long)]
    step: String,
    #[arg(long)]
    project: String,
    #[arg(long)]
    title: String,
    #[arg(long)]
    body_file: PathBuf,
    /// The merged step it is a bug of (protocol 1).
    #[arg(long)]
    bug_of: Option<String>,
    /// Protocol 2, required: the merged step it is a bug of, or `none`.
    #[arg(long)]
    against: Option<String>,
    /// Protocol 2: labels for a new issue, comma-separated (`bug` is added
    /// once for a bug).
    #[arg(long)]
    labels: Option<String>,
    /// Protocol 2: the new step's name, else `b<n>`, `w<n>` or `p<n>`.
    #[arg(long)]
    name: Option<String>,
    /// Protocol 2: the new step's `blocked_by`, comma-separated steps, each
    /// may be `<step>:agreed`.
    #[arg(long)]
    blocked_by: Option<String>,
    /// Protocol 2: the new step's `merge_after`, as `--blocked-by`.
    #[arg(long)]
    merge_after: Option<String>,
    /// Protocol 2: comment on this issue number of `--project`, open and with
    /// exactly `--title`; no title search is made.
    #[arg(long)]
    issue: Option<u64>,
    /// Steps a person step holds.
    #[arg(long)]
    holds: Option<String>,
}

#[derive(Args)]
pub struct MoveArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The epic it moves to; none leaves it on no epic.
    #[arg(long)]
    to: Option<String>,
}

#[derive(Args)]
pub struct AnomalyArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    what: String,
    #[arg(long = "where")]
    place: String,
    #[arg(long)]
    instead: String,
}

#[derive(Args)]
pub struct ContextArgs {
    #[arg(long)]
    run: PathBuf,
    /// The agent's description.
    #[arg(long, required_unless_present = "step", conflicts_with = "step")]
    description: Option<String>,
    /// Protocol 2: measure this step's owner, and log the reading as the
    /// step's `context` note.
    #[arg(long, conflicts_with = "driver")]
    step: Option<String>,
    #[arg(long)]
    transcripts: Option<PathBuf>,
    /// Measure against `DRIVER_CONTEXT` instead of `CONTEXT`.
    #[arg(long)]
    driver: bool,
}

#[derive(Args)]
pub struct JobWaitArgs {
    #[arg(long)]
    run: PathBuf,
    /// The step whose owner waits; its directory is the job's tmpdir.
    #[arg(long)]
    step: String,
    /// The `bgjob` job's step name.
    #[arg(long)]
    job: String,
    #[arg(long)]
    transcripts: Option<PathBuf>,
}

#[derive(Args)]
pub struct AwaitFileArgs {
    #[arg(long)]
    run: PathBuf,
    /// The step whose owner waits.
    #[arg(long)]
    step: String,
    /// The fixer's hand-back file: `<step dir>/fixer-<n>.md`.
    #[arg(long)]
    file: PathBuf,
    /// The fixer's call has ended: look once, and fail with no file.
    #[arg(long)]
    ended: bool,
    /// The fixer attempt `--ended` is of, from the relayed report: 1, or 2
    /// for the successor. Default: the round's newest.
    #[arg(long, requires = "ended", value_parser = clap::value_parser!(u32).range(1..=2))]
    attempt: Option<u32>,
    #[arg(long)]
    transcripts: Option<PathBuf>,
}

#[derive(Args)]
pub struct FixerCheckArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The round of `findings-<n>.md` the fixer answers.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    round: u32,
    /// PRs of the step the state does not list yet, comma-separated.
    #[arg(long, value_delimiter = ',')]
    prs: Vec<String>,
}

#[derive(Args)]
pub struct PriceArgs {
    #[arg(long, required_unless_present = "date")]
    run: Option<PathBuf>,
    #[arg(long)]
    transcripts: Option<PathBuf>,
    /// Print the date the prices were read, and nothing else.
    #[arg(long)]
    date: bool,
}

#[derive(Args)]
pub struct TripwireArgs {
    #[arg(long)]
    run: PathBuf,
    /// The new limit in dollars a step.
    #[arg(long)]
    set: Option<String>,
}

#[derive(Args)]
pub struct CheckpointArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    transcripts: Option<PathBuf>,
    /// Record a session that died without its last checkpoint, with no averages.
    #[arg(long)]
    late: bool,
    /// The epic closed: drop the continuation block.
    #[arg(long)]
    epic_closed: bool,
    /// Protocol 2: one line for the session row's note (no tab, no `|`).
    #[arg(long)]
    note: Option<String>,
}

#[derive(Args)]
pub struct RecordSessionArgs {
    /// The epic the session ran.
    #[arg(long)]
    epic: String,
    /// The session's number.
    #[arg(long)]
    session: u32,
    /// The session's run directory: its key, number, anomalies and drain.
    #[arg(long, required_unless_present = "key", conflicts_with = "key")]
    run: Option<PathBuf>,
    /// The session's key, when its run directory is gone.
    #[arg(long)]
    key: Option<String>,
    /// The loop driver's transcript, when neither the run nor a binding names it.
    #[arg(long)]
    transcript: Option<PathBuf>,
    /// One line for the session row's note (no tab, no `|`).
    #[arg(long)]
    note: String,
}

#[derive(Args)]
pub struct ReopenArgs {
    #[arg(long)]
    run: PathBuf,
    /// The step whose issue a person closed; required, as the operator's word.
    #[arg(long)]
    person: Option<String>,
}

#[derive(Args)]
pub struct WaitingAddArgs {
    #[arg(long)]
    run: PathBuf,
    /// approval, decision, person, or question; author under protocol 2.
    #[arg(long)]
    kind: String,
    /// The ref; a question takes the next q<n>. Under protocol 2 a
    /// question's q<n> retries the add that gave it, and `-` takes the next.
    #[arg(long, default_value = "")]
    reference: String,
    #[arg(long, default_value = "-")]
    holds: String,
    #[arg(long)]
    why: String,
    /// Protocol 2: bind the question to this PR of an agreed step it holds,
    /// at the head the step is agreed at (#9202).
    #[arg(long)]
    lift: Option<String>,
}

#[derive(Args)]
pub struct WaitingSettleArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    reference: String,
    /// Protocol 1: the answer to log (`-` when not given). Protocol 2
    /// refuses it for every row: a question or person row's answer is the
    /// operator's words recorded by `loop-answer`, and no other row takes
    /// one.
    #[arg(long)]
    answer: Option<String>,
    /// Protocol 2: settle a question bound to this PR on the operator's
    /// recorded `lift`, writing the run's lift of it (#9202).
    #[arg(long)]
    lift: Option<String>,
    /// Protocol 2: settle a question or person row that has no recorded
    /// answer, because it is no longer asked; the why is logged (#9734).
    #[arg(long, conflicts_with = "lift")]
    withdrawn: Option<String>,
}

#[derive(Args)]
pub struct LoopStartArgs {
    #[arg(long)]
    scratch: PathBuf,
    #[arg(long)]
    epic: String,
    /// A continuation file for the first pass.
    #[arg(long)]
    continuation: Option<PathBuf>,
    /// Protocol 2: the loop driver's transcript (`<id>.jsonl`); else found
    /// by `CLAUDE_CODE_SESSION_ID`.
    #[arg(long)]
    transcript: Option<PathBuf>,
    /// Protocol 2: start a limited run of at most this many steps (#9161).
    #[arg(long)]
    limit: Option<String>,
}

#[derive(Args)]
pub struct MigrateArgs {
    #[arg(long)]
    scratch: PathBuf,
    #[arg(long)]
    epic: String,
    /// Read and resolve, but write nothing.
    #[arg(long)]
    dry_run: bool,
    /// The step a held head belongs to; with `--head`.
    #[arg(long, requires = "head")]
    step: Option<String>,
    /// `<PR>=<full SHA>`: the answer to the step's held head.
    #[arg(long, requires = "step")]
    head: Option<String>,
}

#[derive(Args)]
pub struct LoopEndArgs {
    #[arg(long = "loop")]
    dir: PathBuf,
    /// The operator cancelled the invocation: a loop that would go on stops
    /// as `cancelled` (protocol 2).
    #[arg(long)]
    cancel: bool,
}

#[derive(Args)]
pub struct LoopAnswerArgs {
    #[arg(long = "loop")]
    dir: PathBuf,
    /// The question's `q<n>`, or under protocol 2 a person row's step.
    #[arg(long)]
    reference: String,
    #[arg(long, allow_hyphen_values = true)]
    answer: String,
    /// `lift` or `hold`: required for a question bound to a PR's head
    /// (protocol 2), refused for any other.
    #[arg(long, value_parser = ["lift", "hold"])]
    grant: Option<String>,
}

#[derive(Args)]
pub struct LoopGrantArgs {
    #[arg(long = "loop")]
    dir: PathBuf,
    /// The projects, comma-separated, each in its forge's path form.
    #[arg(long)]
    projects: String,
    /// The operator's words, verbatim; they must name every project.
    #[arg(long, allow_hyphen_values = true)]
    words: String,
}

#[derive(Args)]
pub struct LoopHoldArgs {
    #[arg(long = "loop")]
    dir: PathBuf,
    /// The operator's words, verbatim.
    #[arg(long, allow_hyphen_values = true)]
    words: String,
}

#[derive(Args)]
pub struct LoopWordArgs {
    #[arg(long = "loop")]
    dir: PathBuf,
    /// The operator's whole message, verbatim.
    #[arg(long, allow_hyphen_values = true)]
    words: String,
}

#[derive(Args)]
pub struct LoopReportArgs {
    #[arg(long = "loop")]
    dir: PathBuf,
    /// The reporting agent's id, from its notice.
    #[arg(long)]
    agent: String,
    /// The report, verbatim.
    #[arg(long, allow_hyphen_values = true)]
    report: String,
}

#[derive(Args)]
pub struct InboxArgs {
    #[arg(long)]
    run: PathBuf,
    /// The `w<n>` and `r<n>` rows acted on, comma-separated: marked, and
    /// not printed again.
    #[arg(long, value_delimiter = ',')]
    done: Vec<String>,
}

/// A verb's result: its output lines and exit code.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct Outcome {
    pub lines: Vec<String>,
    pub code: u8,
}

impl Outcome {
    pub const fn ok(lines: Vec<String>) -> Self {
        Self { lines, code: 0 }
    }

    pub const fn with_code(lines: Vec<String>, code: u8) -> Self {
        Self { lines, code }
    }
}

pub type Verb = Result<Outcome, String>;

/// Dispatch one verb.
pub fn run(command: ImplementEpicCommand) -> ExitCode {
    let ends = matches!(
        command,
        ImplementEpicCommand::LoopStart(_) | ImplementEpicCommand::LoopEnd(_)
    );
    let result = dispatch(command);
    if ends && let Some(line) = refused_terminal(&result) {
        println!("{line}");
    }
    emit(result)
}

/// The `terminal` line beside the refusal of a `loop-start` or `loop-end`,
/// which ends the driver's invocation (#9795).
fn refused_terminal<T>(result: &Result<T, String>) -> Option<String> {
    let failed = larch_core::implement_epic::looping::Terminal::Failed;
    result.is_err().then(|| failed.line())
}

/// Print a verb's lines on stdout and exit with its code, or print
/// `refused <why>` on stderr and exit 1.
pub fn emit(result: Verb) -> ExitCode {
    let mut stdout = std::io::stdout().lock();
    match result {
        Ok(outcome) => {
            for line in &outcome.lines {
                let _ = writeln!(stdout, "{line}");
            }
            ExitCode::from(outcome.code)
        }
        Err(error) => {
            eprintln!("refused {}", error.replace(['\r', '\n'], " "));
            ExitCode::from(1)
        }
    }
}

fn dispatch(command: ImplementEpicCommand) -> Verb {
    refuse_protocol_one(&command)?;
    if let Some(root) = installation::admit_verb(&command)? {
        return Err(installation::hand_over(&root));
    }
    recovering::admit(&command)?;
    unfinished::admit(&command)?;
    dispatch_verb(command)
}

/// The protocol check before each command (#9212 rule 5): a run pinned to
/// protocol 1 keeps only `record` and `checkpoint`, by version 58's rules,
/// so a version-58 session can hand back and end. Every other verb of such
/// a run, a new run asked for protocol 1, and version 58's `round --dir`
/// are refused with [`protocol_1_removed`] for the running larch. The loop
/// verbs judge their loop themselves.
///
/// # Errors
/// That refusal, or a run's malformed `protocol` file.
fn refuse_protocol_one(command: &ImplementEpicCommand) -> Result<(), String> {
    use ImplementEpicCommand as C;
    let removed = || {
        larch_core::implement_epic::settings::protocol_1_removed(
            &version::Identity::running().version,
        )
    };
    if let C::StartRun(StartRunArgs { protocol: 1, .. })
    | C::Round(RoundArgs { dir: Some(_), .. }) = command
    {
        return Err(removed());
    }
    // A path that is no run directory is left to the verb to refuse.
    match named_run(command).map(Run::open) {
        Some(Ok(run)) if run.protocol()? == 1 => Err(removed()),
        _ => Ok(()),
    }
}

/// The run directory a verb names, other than `record` and `checkpoint`,
/// which drain a protocol-1 run too.
fn named_run(command: &ImplementEpicCommand) -> Option<&Path> {
    use ImplementEpicCommand as C;
    match command {
        C::Draft(DraftArgs { run, .. })
        | C::Split(SplitArgs { run, .. })
        | C::SplitStart(StepOnlyArgs { run, .. })
        | C::Step(StepArgs { run, .. })
        | C::Set(SetArgs { run, .. })
        | C::Add(AddArgs { run, .. })
        | C::Show(RunArgs { run, .. })
        | C::Next(RunArgs { run, .. })
        | C::Sync(RunArgs { run, .. })
        | C::WaitingCheck(RunArgs { run, .. })
        | C::WaitingShow(RunArgs { run, .. })
        | C::Brief(BriefArgs { run, .. })
        | C::Log(LogArgs { run, .. })
        | C::Deadline(DeadlineArgs { run, .. })
        | C::StopJobs(StopJobsArgs { run, .. })
        | C::Recover(RecoverArgs { run, .. })
        | C::RoundPost(RoundPostArgs { run, .. })
        | C::RoundFetch(RoundFetchArgs { run, .. })
        | C::RoundReview(RoundFetchArgs { run, .. })
        | C::RoundCount(RoundFetchArgs { run, .. })
        | C::RoundAdopt(RoundAdoptArgs { run, .. })
        | C::Reviewed(ReviewedArgs { run, .. })
        | C::Clone(CloneArgs { run, .. })
        | C::CiWait(CiWaitArgs { run, .. })
        | C::Approvals(ApprovalsCommand::Read(ApprovalsReadArgs { run, .. }))
        | C::Land(LandArgs { run, .. })
        | C::LandRecord(LandRecordArgs { run, .. })
        | C::Clean(CleanArgs { run, .. })
        | C::PostMerge(PostMergeArgs { run, .. })
        | C::ReformatDo(StepOnlyArgs { run, .. })
        | C::ReformatCheck(StepOnlyArgs { run, .. })
        | C::ReformatRecord(ReformatRecordArgs { run, .. })
        | C::Chore(StepOnlyArgs { run, .. })
        | C::SkillRecord(StepOnlyArgs { run, .. })
        | C::Watch(WatchArgs { run, .. })
        | C::Found(FoundArgs { run, .. })
        | C::Move(MoveArgs { run, .. })
        | C::Anomaly(AnomalyArgs { run, .. })
        | C::Context(ContextArgs { run, .. })
        | C::Wait(JobWaitArgs { run, .. })
        | C::AwaitFile(AwaitFileArgs { run, .. })
        | C::FixerCheck(FixerCheckArgs { run, .. })
        | C::Tripwire(TripwireArgs { run, .. })
        | C::Reopen(ReopenArgs { run, .. })
        | C::WaitingAdd(WaitingAddArgs { run, .. })
        | C::WaitingSettle(WaitingSettleArgs { run, .. })
        | C::Inbox(InboxArgs { run, .. })
        | C::Continuation(FileArgs { run, .. })
        | C::Finish(FileArgs { run, .. })
        | C::ContinuationRead(ContinuationReadArgs { run, .. })
        | C::MergeTarget(MergeTargetArgs { run, .. })
        | C::Resolution(ResolutionArgs { run, .. })
        | C::Panel(PanelArgs { run, .. })
        | C::WorkRound(WorkRoundArgs { run, .. })
        | C::Table(TableArgs { run, .. }) => Some(run),
        C::LiftCarry(args) => Some(&args.run),
        C::Round(RoundArgs { run, .. })
        | C::ReviewCli(ReviewCliArgs { run, .. })
        | C::Price(PriceArgs { run, .. })
        | C::RecordSession(RecordSessionArgs { run, .. })
        | C::Reviewers(ReviewersArgs { run, .. })
        | C::Rows(RowsArgs { run, .. }) => run.as_deref(),
        // Its compiled form names its run by the step directory alone.
        C::CheckWorker(CheckWorkerArgs { run, dir, .. }) => run
            .as_deref()
            .or_else(|| dir.as_deref()?.parent().and_then(Path::parent)),
        C::Settle(SettleArgs { dir, .. }) | C::Decide(DecideArgs { dir, .. }) => {
            dir.parent().and_then(Path::parent)
        }
        C::Reports(ReportsArgs { step_dir, .. }) => step_dir.parent().and_then(Path::parent),
        C::Checks(args) => checks::run_of(args),
        // `record` and `checkpoint` drain a protocol-1 run; the loop verbs
        // and `migrate` judge their loop themselves; the rest name no run.
        // No catch-all: a new verb must be placed here.
        C::StartRun(_)
        | C::Record(_)
        | C::Checkpoint(_)
        | C::LoopStart(_)
        | C::LoopEnd(_)
        | C::LoopAnswer(_)
        | C::LoopGrant(_)
        | C::LoopHold(_)
        | C::LoopWord(_)
        | C::LoopReport(_)
        | C::Migrate(_)
        | C::Rule(_)
        | C::Approvals(ApprovalsCommand::Restore(_)) => None,
    }
}

fn dispatch_verb(command: ImplementEpicCommand) -> Verb {
    use ImplementEpicCommand as C;
    match command {
        C::StartRun(args) => checkpoint::start_run(&args),
        C::Draft(args) => steps::draft(&args),
        C::Show(args) => steps::show(&args),
        C::Split(args) => steps::split(&args),
        C::SplitStart(args) => splitting::split_start(&args),
        C::Step(args) => steps::step(&args),
        C::Set(args) => steps::set(&args),
        C::Add(args) => steps::add(&args),
        C::Next(args) => steps::next(&Run::open(&args.run)?),
        C::Brief(args) => steps::brief(&args),
        C::Log(args) => steps::log(&args),
        C::Deadline(args) => steps::deadline(&args),
        C::Record(args) => replying::record(&args),
        C::StopJobs(args) => replying::stop_jobs(&args),
        C::Recover(args) => recovering::recover(&args),
        C::CheckWorker(args) => steps::check_worker(&args),
        C::Round(args) => round_files::round(&args),
        C::RoundPost(args) => round_files::round_post(&args),
        C::RoundFetch(args) => round_files::round_fetch(&args),
        C::RoundAdopt(args) => round_files::round_adopt(&args),
        C::RoundReview(args) => round_files::round_review(&args),
        C::RoundCount(args) => round_files::round_count(&args),
        C::Settle(args) => steps::settle(&args),
        C::Checks(args) => checks::checks(&args),
        C::Decide(args) => deciding::decide(&args),
        C::Reviewed(args) => reviewing::reviewed(&args),
        C::Clone(args) => clone::clone_verb(&args),
        C::ReviewCli(args) => review_cli::review_cli_verb(&args),
        C::CiWait(args) => landing::ci_wait_verb(&args),
        C::Approvals(ApprovalsCommand::Read(args)) => approvals::approvals_read(&args),
        C::Approvals(ApprovalsCommand::Restore(args)) => approvals::approvals_restore(&args),
        C::Land(args) => landing::land_verb(&args),
        C::LandRecord(args) => landing::land_record(&args),
        C::Clean(args) => cleaning::clean(&args),
        C::PostMerge(args) => landing::post_merge_verb(&args),
        C::ReformatDo(args) => scripted::reformat_do(&args),
        C::ReformatCheck(args) => scripted::reformat_check(&args),
        C::ReformatRecord(args) => scripted::reformat_record(&args),
        C::Chore(args) => scripted::chore(&args),
        C::SkillRecord(args) => steps::skill_record(&args),
        C::Reports(args) => reports::reports(&args),
        C::Watch(args) => watching::watch(&args),
        C::Found(args) => steps::found(&args),
        C::Move(args) => steps::move_out(&args),
        C::Anomaly(args) => steps::anomaly(&args),
        C::Context(args) => watching::context(&args),
        C::Wait(args) => watching::job_wait(&args),
        C::AwaitFile(args) => fixing::await_file(&args),
        C::FixerCheck(args) => fixing::fixer_check(&args),
        C::Price(args) => watching::price(&args),
        C::Tripwire(args) => watching::tripwire_verb(&args),
        C::Checkpoint(args) => checkpoint::checkpoint_verb(&args),
        C::RecordSession(args) => record_session::record_session(&args),
        C::Sync(args) => checkpoint::sync_verb(&args),
        C::Reopen(args) => checkpoint::reopen(&args),
        C::WaitingAdd(args) => steps::waiting_add(&args),
        C::WaitingCheck(args) => checkpoint::waiting_check(&args),
        C::WaitingSettle(args) => steps::waiting_settle(&args),
        C::WaitingShow(args) => waitlist::waiting_show(&args),
        C::Continuation(args) => steps::continuation(&args),
        C::ContinuationRead(args) => carrying::read(&args.run, args.file.as_deref()),
        C::Finish(args) => checkpoint::finish(&args),
        C::LoopStart(args) => looping::start(&args),
        C::LoopEnd(args) => looping::end(&args),
        C::LoopAnswer(args) => looping::answer(&args),
        C::LoopGrant(args) => granting::grant(&args),
        C::LoopHold(args) => granting::hold(&args),
        C::LoopWord(args) => origins::word(&args),
        C::LoopReport(args) => origins::report(&args),
        C::Inbox(args) => origins::inbox(&args),
        C::Migrate(args) => migrating::migrate(&args),
        C::Rows(args) => rows::rows(&args),
        C::MergeTarget(args) => merge_target::merge_target_verb(&args),
        C::Resolution(args) => resolving::resolution(&args),
        C::LiftCarry(args) => lift_carry::lift_carry(&args),
        C::Rule(args) => rule::rule(&args),
        C::Reviewers(args) => reviewers::reviewers(args.run.as_deref(), args.replace_account),
        C::Panel(args) => steps::panel(&args),
        C::WorkRound(args) => work::work_round(&args),
        C::Table(args) => cost_table::table_verb(&args),
    }
}

/// A limited run's `<n>/<since>` (#9161), in the run and the loop directory.
pub const LIMIT_FILE: &str = "limit";
/// The steps a limited run has counted, one per line (#9161).
pub const COUNTED_FILE: &str = "counted";

/// One session's run directory.
#[derive(Clone, Debug)]
pub struct Run {
    pub dir: PathBuf,
}

impl Run {
    /// Open an existing run directory.
    ///
    /// # Errors
    /// Refuses a directory that holds no `epic` file.
    pub fn open(dir: &Path) -> Result<Self, String> {
        if !dir.join("epic").is_file() {
            return Err(format!("{} is no run directory", dir.display()));
        }
        Ok(Self {
            dir: real_dir(dir)?,
        })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// A file's text, or empty when it is missing.
    #[must_use]
    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    /// A file that writes build on: its text, empty when it is missing.
    ///
    /// # Errors
    /// Names the file when it is there but can't be read.
    pub fn read_kept(&self, name: &str) -> Result<String, String> {
        granting::read_ledger(&self.path(name))
    }

    /// Write a file atomically.
    ///
    /// # Errors
    /// Names the file that could not be written.
    pub fn write(&self, name: &str, text: &str) -> Result<(), String> {
        write_atomic(&self.path(name), text)
    }

    pub fn exists(&self, name: &str) -> bool {
        self.path(name).exists()
    }

    /// The epic reference.
    #[must_use]
    pub fn epic(&self) -> String {
        self.read("epic").trim().to_owned()
    }

    /// The session number and key.
    #[must_use]
    pub fn session(&self) -> (u32, String) {
        let text = self.read("session");
        let mut words = text.split_whitespace();
        let number = words.next().and_then(|word| word.parse().ok()).unwrap_or(1);
        (number, words.next().unwrap_or("session").to_owned())
    }

    /// The state, each step whose hand-back's recording is unfinished as it
    /// was before it (#9790).
    ///
    /// # Errors
    /// Refuses a malformed table, and an unfinished recording it can't read.
    pub fn table(&self) -> Result<StateTable, String> {
        let mut table = self.saved_table()?;
        unfinished::hide(self, &mut table)?;
        Ok(table)
    }

    /// The state as `state.tsv` has it, unfinished recordings too.
    ///
    /// # Errors
    /// Refuses a malformed table.
    fn saved_table(&self) -> Result<StateTable, String> {
        StateTable::parse_for(&self.read("state.tsv"), self.protocol()?)
    }

    /// Save a state [`Self::table`] gave, keeping what an unfinished
    /// recording saved of a step this caller did not move.
    ///
    /// # Errors
    /// Refuses an invalid table, writing nothing.
    pub fn save_table(&self, table: &StateTable) -> Result<(), String> {
        let mut table = table.clone();
        unfinished::keep(self, &mut table, None)?;
        self.save_table_whole(&table)
    }

    /// Save a state [`Self::table`] gave as the recording of `step`'s
    /// hand-back left it, keeping what those of other steps saved.
    ///
    /// # Errors
    /// Refuses an invalid table, writing nothing.
    fn save_recorded(&self, table: &StateTable, step: &str) -> Result<(), String> {
        let mut table = table.clone();
        unfinished::keep(self, &mut table, Some(step))?;
        self.save_table_whole(&table)
    }

    /// Save a state as it is.
    ///
    /// # Errors
    /// Refuses an invalid table, writing nothing.
    fn save_table_whole(&self, table: &StateTable) -> Result<(), String> {
        let protocol = self.protocol()?;
        table.validate_for(protocol)?;
        self.write("state.tsv", &table.render_for(protocol))
    }

    /// # Errors
    /// Refuses a malformed list, or one that is there but can't be read.
    pub fn waiting(&self) -> Result<Vec<WaitingRow>, String> {
        parse_waiting_for(&self.read_kept("waiting.tsv")?, self.protocol()?)
    }

    /// # Errors
    /// Names the file that could not be written.
    pub fn save_waiting(&self, rows: &[WaitingRow]) -> Result<(), String> {
        self.write("waiting.tsv", &render_waiting(rows))
    }

    /// # Errors
    /// Refuses a malformed list.
    pub fn found(&self) -> Result<Vec<FoundRow>, String> {
        parse_found_for(&self.read("found.tsv"), self.protocol()?)
    }

    /// # Errors
    /// Names the file that could not be written.
    pub fn save_found(&self, rows: &[FoundRow]) -> Result<(), String> {
        self.write("found.tsv", &render_found_for(rows, self.protocol()?))
    }

    /// # Errors
    /// Refuses a malformed list.
    pub fn moved(&self) -> Result<Vec<MovedRow>, String> {
        parse_moved_for(&self.read("moved.tsv"), self.protocol()?)
    }

    /// # Errors
    /// Names the file that could not be written.
    pub fn save_moved(&self, rows: &[MovedRow]) -> Result<(), String> {
        self.write("moved.tsv", &render_moved(rows))
    }

    #[must_use]
    pub fn lists(&self) -> RunLists {
        RunLists {
            started: parse_list(&self.read("started")),
            finished: parse_list(&self.read("finished")),
            running: parse_list(&self.read("running")),
        }
    }

    /// # Errors
    /// Names the file that could not be written.
    pub fn save_lists(&self, lists: &RunLists) -> Result<(), String> {
        self.write("started", &render_list(&lists.started))?;
        self.write("finished", &render_list(&lists.finished))?;
        self.write("running", &render_list(&lists.running))
    }

    /// The step's directory, created on demand, as its real path: a step
    /// directory linked in from an earlier run is the directory it names.
    ///
    /// # Errors
    /// Refuses an unsafe step name.
    pub fn step_dir(&self, step: &str) -> Result<PathBuf, String> {
        if !larch_core::implement_epic::is_token(step) {
            return Err(format!("`{step}` is not a step name"));
        }
        let dir = self.dir.join("steps").join(step);
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        real_dir(&dir)
    }

    /// The directory of a work outside steps (#9184), `steps/@<qref>`,
    /// created on demand, as its real path.
    ///
    /// # Errors
    /// Refuses a `qref` that is no question's ref.
    pub fn work_dir(&self, qref: &str) -> Result<PathBuf, String> {
        if !larch_core::implement_epic::work::is_qref(qref) {
            return Err(format!("`{qref}` is no question's ref (q<n>)"));
        }
        let dir = self
            .dir
            .join("steps")
            .join(larch_core::implement_epic::work::key(qref));
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        real_dir(&dir)
    }

    /// A step's directory, or a work's by its key `@<qref>`.
    ///
    /// # Errors
    /// As [`Run::step_dir`] and [`Run::work_dir`].
    pub fn item_dir(&self, name: &str) -> Result<PathBuf, String> {
        larch_core::implement_epic::work::qref_of(name)
            .map_or_else(|| self.step_dir(name), |qref| self.work_dir(qref))
    }

    /// The keys of the run's works outside steps: each `steps/@<qref>`
    /// directory, sorted.
    #[must_use]
    pub fn work_keys(&self) -> Vec<String> {
        let steps = self.dir.join("steps");
        let mut keys: Vec<String> = file_names(&steps)
            .into_iter()
            .filter(|name| {
                larch_core::implement_epic::work::is_key(name) && steps.join(name).is_dir()
            })
            .collect();
        keys.sort();
        keys
    }

    /// Append one line to a step's `log.md`, or the run's own `log.md` for `-`.
    ///
    /// # Errors
    /// Names the file that could not be written.
    pub fn log(&self, step: &str, line: &str) -> Result<(), String> {
        let path = if step == "-" {
            self.path("log.md")
        } else {
            self.step_dir(step)?.join("log.md")
        };
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        writeln!(file, "{line}").map_err(|error| format!("{}: {error}", path.display()))
    }

    /// The run's protocol from `<run>/protocol`; a run without the file is protocol 1.
    ///
    /// # Errors
    /// Refuses a file holding anything but `1` or `2`.
    pub fn protocol(&self) -> Result<u8, String> {
        if !self.exists("protocol") {
            return Ok(1);
        }
        let text = self.read("protocol");
        larch_core::implement_epic::settings::parse_protocol(&text).ok_or_else(|| {
            format!(
                "{}: `{}` is not a protocol (1 or 2)",
                self.path("protocol").display(),
                text.trim()
            )
        })
    }

    /// The run's settings, read through [`bindings::env`]. Unit tests share
    /// one process with the operator's environment and run in parallel, so
    /// under test a setting keeps its default unless the test thread sets it
    /// with `set_test_var`.
    ///
    /// # Errors
    /// Names a malformed setting.
    pub fn settings() -> Result<Settings, String> {
        Settings::from_lookup(bindings::env)
    }
}

pub use crate::implement_commands::write_atomic;

/// A directory's real path, with no symlinked ancestor: on macOS `/var` is a
/// link to `/private/var`, and larch's path guards refuse a linked ancestor.
///
/// # Errors
/// Names the directory that could not be resolved.
pub fn real_dir(dir: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(dir).map_err(|error| format!("{}: {error}", dir.display()))
}

/// A path's real form before it exists: its nearest existing ancestor's
/// real path with the rest joined on, so nothing is created.
///
/// # Errors
/// Names the ancestor that could not be resolved.
pub fn real_path(path: &Path) -> Result<PathBuf, String> {
    for ancestor in path.ancestors() {
        let base = if ancestor.as_os_str().is_empty() {
            Path::new(".")
        } else {
            ancestor
        };
        if fs::symlink_metadata(base).is_ok() {
            let real = real_dir(base)?;
            let rest = path.strip_prefix(ancestor).unwrap_or(path);
            return Ok(if rest.as_os_str().is_empty() {
                real
            } else {
                real.join(rest)
            });
        }
    }
    Err(format!("{}: no ancestor exists", path.display()))
}

/// The names of the entries in `dir`, or none when it cannot be read.
#[must_use]
pub fn file_names(dir: &Path) -> Vec<String> {
    fs::read_dir(dir).map_or_default(|entries| {
        entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    })
}

/// Every name in `dir`, or the error that kept one from being read.
///
/// # Errors
/// A directory or an entry that can't be read.
pub fn all_file_names(dir: &Path) -> std::io::Result<Vec<String>> {
    fs::read_dir(dir)?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect()
}

/// The step `name` of `table`.
///
/// # Errors
/// Refuses a name the table has no step for.
pub fn named_step<'a>(table: &'a StateTable, name: &str) -> Result<&'a Step, String> {
    table.get(name).ok_or_else(|| format!("no step `{name}`"))
}

/// Read a file a caller named.
///
/// # Errors
/// Names the file that could not be read.
pub fn read_file(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

pub use larch_core::implement_epic::read_optional_file;
