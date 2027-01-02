//! `larch accounts`: the one account procedure, for the skill and a terminal.
//!
//! The skill's commands print one JSON report each, and the terminal's wizard
//! asks the same questions as plain text. What to ask and do next is decided
//! by [`larch_adapters::account_setup`] alone.

use crate::implement_epic_commands::account::in_use;
use clap::{Args, Subcommand, ValueEnum};
use larch_adapters::{
    account_files::refresh_launchers,
    account_leftovers::LoginRecord,
    account_login::{ActionUnderWay, LoginFailure, OperatorPort, PrivateBrowser, Told},
    account_setup::{Begin, SetupEngine, SetupReport},
    runtime::{Cancellation, LarchRuntime, cancel_on_shutdown_signal},
};
use larch_core::{
    account_vendors,
    accounts::{
        setup::{Answers, DIRECTORY, Interface, Next, Question},
        signin::OperatorAction,
    },
};
use std::{
    env,
    fs::File,
    io::{self, Write as _},
    path::PathBuf,
    process::ExitCode,
    thread,
};
use tokio::sync::oneshot;

#[derive(Subcommand)]
pub enum AccountsCommand {
    /// Start or go on with an account operation, and print what is next.
    Plan(PlanArguments),
    /// Run the sign-in the operation waits for, in a private browser window.
    Login(StepArguments),
    /// Take the operator's answers to the open questions.
    Confirm(ConfirmArguments),
    /// Print the state of every configured login. Changes nothing.
    Check,
    /// Start the removal of one account.
    Remove(LabelArguments),
    /// Go through the whole procedure in this terminal.
    Wizard(WizardArguments),
    /// Write the terminal's larch-accounts command.
    InstallLauncher,
    /// Have the launchers that are there refuse the home directory.
    RefreshLaunchers,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum Purpose {
    Setup,
    Repair,
    Replace,
    Cancel,
}

#[derive(Args)]
pub struct PlanArguments {
    /// What to start; without it, the operation under way or what is needed.
    #[arg(long = "for", value_enum)]
    purpose: Option<Purpose>,
    /// The account to repair or whose login to replace.
    #[arg(long)]
    label: Option<String>,
    #[arg(long)]
    vendor: Option<String>,
    /// Another directory to look for a sign-in in.
    #[arg(long = "directory", num_args = 2, value_names = ["VENDOR", "PATH"])]
    directories: Vec<String>,
}

#[derive(Args)]
pub struct StepArguments {
    #[arg(long)]
    operation: String,
    #[arg(long)]
    revision: String,
}

#[derive(Args)]
pub struct ConfirmArguments {
    #[command(flatten)]
    step: StepArguments,
    /// One answer to one question; an empty one is none of its choices.
    #[arg(long = "answer", num_args = 2, value_names = ["QUESTION", "ANSWER"])]
    answers: Vec<String>,
}

#[derive(Args)]
pub struct LabelArguments {
    #[arg(long)]
    label: String,
}

#[derive(Args)]
pub struct WizardArguments {
    /// check, setup, repair, replace, remove or cancel; without it, whatever
    /// is needed.
    action: Option<String>,
    /// The account, for repair, replace and remove.
    label: Option<String>,
    /// The vendor, for repair and replace.
    vendor: Option<String>,
    /// With setup, another directory to look for a sign-in in.
    #[arg(long = "directory", num_args = 2, value_names = ["VENDOR", "PATH"])]
    directories: Vec<String>,
}

fn directories(given: &[String]) -> Vec<(String, PathBuf)> {
    let pairs = given.as_chunks::<2>().0.iter();
    pairs
        .map(|[vendor, path]| (vendor.clone(), PathBuf::from(path)))
        .collect()
}

fn begin(
    purpose: Option<Purpose>,
    label: Option<String>,
    vendor: Option<String>,
    directories: Vec<(String, PathBuf)>,
) -> Result<Begin, String> {
    if !directories.is_empty() && purpose != Some(Purpose::Setup) {
        return Err("a directory can be given to a setup alone".to_owned());
    }
    let named = || label.zip(vendor).ok_or("name the account and the vendor");
    Ok(match purpose {
        None => Begin::Continue,
        Some(Purpose::Setup) => Begin::Setup(directories),
        Some(Purpose::Cancel) => Begin::Cancel,
        Some(Purpose::Repair) => {
            let (label, vendor) = named()?;
            Begin::Repair { label, vendor }
        }
        Some(Purpose::Replace) => {
            let (label, vendor) = named()?;
            Begin::Replace { label, vendor }
        }
    })
}

/// Run `command`; its report goes to standard output.
pub fn run(command: AccountsCommand) -> ExitCode {
    let interface = if matches!(command, AccountsCommand::Wizard(_)) {
        Interface::Terminal
    } else {
        Interface::Session
    };
    let ran = with_engine(interface, |engine, runtime, cancellation| {
        let report = match command {
            AccountsCommand::Plan(given) => {
                let PlanArguments {
                    purpose,
                    label,
                    vendor,
                    directories,
                } = given;
                let begin = begin(purpose, label, vendor, self::directories(&directories))?;
                runtime.block_on(engine.plan(begin))
            }
            AccountsCommand::Login(step) => {
                let browser = Operator { terminal: false };
                let step = (step.operation.as_str(), step.revision.as_str());
                listen(runtime, cancellation);
                let login = engine.login(step.0, step.1, &browser, cancellation);
                let report = runtime.block_on(login);
                // The next question names who signed in, and a background
                // job keeps what is printed: `plan` asks it.
                report.map(|report| SetupReport {
                    next: Next::Nothing,
                    ..report
                })
            }
            AccountsCommand::Confirm(given) => {
                let ConfirmArguments { step, answers } = given;
                let mut by_question = Answers::new();
                for [id, answer] in answers.as_chunks::<2>().0 {
                    let given = by_question.entry(id.clone()).or_default();
                    given.extend(Some(answer.clone()).filter(|answer| !answer.is_empty()));
                }
                runtime.block_on(engine.confirm(&step.operation, &step.revision, &by_question))
            }
            AccountsCommand::Check => runtime.block_on(engine.check()),
            AccountsCommand::Remove(LabelArguments { label }) => {
                runtime.block_on(engine.plan(Begin::Remove { label }))
            }
            AccountsCommand::InstallLauncher => {
                for note in engine.install_launcher()? {
                    println!("{note}");
                }
                return Ok(());
            }
            AccountsCommand::RefreshLaunchers => {
                let refreshed = refresh_launchers(engine.user_home);
                for note in refreshed.into_iter().chain(engine.renew_launchers()?) {
                    println!("{note}");
                }
                return Ok(());
            }
            AccountsCommand::Wizard(given) => {
                return wizard(engine, runtime, cancellation, given);
            }
        }?;
        println!(
            "{}",
            serde_json::to_string(&report).map_err(|e| e.to_string())?
        );
        Ok(())
    });
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("larch accounts: {why}");
            ExitCode::FAILURE
        }
    }
}

fn with_engine(
    interface: Interface,
    run: impl FnOnce(&SetupEngine<'_>, &LarchRuntime, &Cancellation) -> Result<(), String>,
) -> Result<(), String> {
    let user_home = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .ok_or("HOME is not set to an absolute path")?;
    let runtime = LarchRuntime::new().map_err(|error| error.to_string())?;
    let cancellation = Cancellation::new();
    let vendors = account_vendors();
    let engine = SetupEngine {
        vendors: &vendors,
        user_home: &user_home,
        variable: &|name| env::var_os(name),
        interface,
        in_use: &in_use,
    };
    run(&engine, &runtime, &cancellation)
}

/// Opens a private window; in a terminal without a supported browser, gives
/// the link to the operator there and nowhere else.
struct Operator {
    terminal: bool,
}

impl OperatorPort for Operator {
    fn act(
        &self,
        action: &OperatorAction,
        record: &LoginRecord,
    ) -> Result<Box<dyn ActionUnderWay>, LoginFailure> {
        let link = match action {
            OperatorAction::PrivateBrowser(link) => link,
            // The step's own text has it, and needs no browser.
            OperatorAction::Instruction(_) => return Ok(Box::new(Told)),
        };
        if let Some(browser) = PrivateBrowser::installed() {
            return browser.act(action, record);
        }
        if !self.terminal {
            return Err(LoginFailure::NoBrowser);
        }
        let mut terminal = File::options().write(true).open("/dev/tty")?;
        writeln!(
            terminal,
            "Open this sign-in link in a new private window and finish signing in there. Return here when you have finished.\n\n{}\n",
            link.expose()
        )?;
        Ok(Box::new(Told))
    }
}

/// Have a shutdown signal cancel this command from now on, also between its
/// sign-ins: once a signal is listened for, nothing else ends the process. A
/// sign-in's command and browser are still stopped first.
fn listen(runtime: &LarchRuntime, cancellation: &Cancellation) {
    let cancellation = cancellation.clone();
    runtime.spawn(async move { cancel_on_shutdown_signal(&cancellation).await.map(drop) });
}

fn wizard(
    engine: &SetupEngine<'_>,
    runtime: &LarchRuntime,
    cancellation: &Cancellation,
    given: WizardArguments,
) -> Result<(), String> {
    let WizardArguments {
        action,
        label,
        vendor,
        directories,
    } = given;
    let directories = self::directories(&directories);
    if !directories.is_empty() && action.as_deref() != Some("setup") {
        return Err("a directory can be given to a setup alone".to_owned());
    }
    let start = match action.as_deref() {
        Some("check") => {
            show(&runtime.block_on(engine.check())?);
            return Ok(());
        }
        Some("remove") => Begin::Remove {
            label: label.ok_or("name the account to remove")?,
        },
        Some(name) => {
            let purpose = Purpose::from_str(name, false)
                .map_err(|_| "use check, setup, repair, replace, remove or cancel")?;
            begin(Some(purpose), label, vendor, directories)?
        }
        None => Begin::Continue,
    };
    listen(runtime, cancellation);
    let line = |prompt: &str| line(runtime, cancellation, prompt);
    let mut report = runtime.block_on(engine.plan(start))?;
    loop {
        show(&report);
        let step = report.operation.clone().zip(report.revision.clone());
        let (id, revision) = step.unwrap_or_default();
        report = match &report.next {
            Next::Nothing => return Ok(()),
            Next::Apply => runtime.block_on(engine.plan(Begin::Continue))?,
            Next::Login { instruction } => {
                println!("{instruction}");
                if !report.notes.is_empty() && !line("Try again? [y/n] ")?.starts_with('y') {
                    println!("Go on later with larch-accounts.");
                    return Ok(());
                }
                let operator = Operator { terminal: true };
                let login = engine.login(&id, &revision, &operator, cancellation);
                let report = runtime.block_on(login)?;
                if cancellation.is_cancelled() {
                    println!("Stopped; go on later with larch-accounts.");
                    return Ok(());
                }
                report
            }
            Next::Ask { questions } => {
                let mut answers = Answers::new();
                for question in questions {
                    answers.insert(question.id.clone(), ask(question, &line)?);
                }
                match runtime.block_on(engine.confirm(&id, &revision, &answers)) {
                    Ok(report) => report,
                    Err(why) => {
                        println!("{why}");
                        runtime.block_on(engine.plan(Begin::Continue))?
                    }
                }
            }
        };
    }
}

fn show(report: &SetupReport) {
    for account in &report.accounts {
        println!("{} {}: {}", account.label, account.name, account.state);
        if !account.usable || account.repair {
            println!("  {}", account.detail);
        }
    }
    for note in &report.notes {
        println!("{note}");
    }
}

/// Ask for one line. The read has a thread of its own, which ends with the
/// process, so that a signal is heard meanwhile.
fn line(
    runtime: &LarchRuntime,
    cancellation: &Cancellation,
    prompt: &str,
) -> Result<String, String> {
    print!("{prompt}");
    io::stdout().flush().map_err(|error| error.to_string())?;
    let (send, received) = oneshot::channel();
    thread::spawn(move || {
        let mut text = String::new();
        let read = io::stdin().read_line(&mut text);
        let _ = send.send(read.map(|length| (length, text)));
    });
    let read = runtime.block_on(async {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => None,
            read = received => Some(read),
        }
    });
    match read {
        None => Err("stopped; go on later with larch-accounts".to_owned()),
        Some(Ok(Ok((length, text)))) if length > 0 => Ok(text.trim().to_owned()),
        Some(Ok(Err(error))) => Err(error.to_string()),
        Some(_) => Err("no answer; go on later with larch-accounts".to_owned()),
    }
}

/// Ask one question until its answer is one of its choices.
fn ask(
    question: &Question,
    line: &dyn Fn(&str) -> Result<String, String>,
) -> Result<Vec<String>, String> {
    println!("\n{}", question.text);
    for (index, choice) in question.choices.iter().enumerate() {
        println!("  {}. {}", index + 1, choice.label);
    }
    let prompt = match (question.multiple, question.directory) {
        (true, _) => "Numbers, separated by spaces, or nothing for none: ",
        (false, true) => "A number, or the path of another directory: ",
        (false, false) => "A number: ",
    };
    loop {
        let given = line(prompt)?;
        if question.directory && (given.starts_with('/') || given.starts_with("~/")) {
            return Ok(vec![format!("{DIRECTORY}{given}")]);
        }
        let chosen: Option<Vec<String>> = given
            .split_whitespace()
            .map(|number| {
                let index = number.parse::<usize>().ok()?.checked_sub(1)?;
                Some(question.choices.get(index)?.answer.clone())
            })
            .collect();
        if let Some(chosen) = chosen
            && (question.multiple || chosen.len() == 1)
        {
            return Ok(chosen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instruction_needs_no_browser_in_any_interface() {
        let state = tempfile::tempdir().expect("state");
        for terminal in [false, true] {
            let told = Operator { terminal }.act(
                &OperatorAction::Instruction("Press the key."),
                &LoginRecord::of(state.path()),
            );
            assert!(told.is_ok());
        }
    }
}
