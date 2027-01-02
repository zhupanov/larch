//! The account decision of this process, and the launch it allows.
//!
//! Every vendor launch goes through [`crate::TokioProcessRunner`], which asks
//! [`prepare_launch`] for the child's sign-in. So no launcher can choose
//! another login, restore an excluded credential or skip the decision.

use crate::{FileIoError, PathSafetyError, TemporaryRoot, atomic_write_utf8_in};
use larch_core::{
    ChildEnvironment, CodexEnvAuth, ExternalAuthVerdict, ExternalProgram, ProcessRequest,
    VendorProgram, account_vendor, account_vendors,
    accounts::{
        AccountCapability, AccountDecision, AccountRequest, AccountRole, AccountRoute,
        AccountVendor, AccountsDocument, AccountsFault, CLAUDE_CONFIG_DIR_ENV, CLAUDE_HOST_ENV,
        DirectoryIdentity, LARCH_ACCOUNT_ENV, LARCH_ACCOUNT_SELECTED_ENV,
        LARCH_ACCOUNTS_DOCUMENT_ENV, NO_ACCOUNTS_DOCUMENT, Operator, OptionSettings,
        SelectionError, VendorHome, managed_launch, parse_accounts, select, setup::FileIdentity,
    },
    codex_env_auth_from_key, env as env_names, external_auth_verdict, hex_lower, is_executable,
};
use sha2::{Digest as _, Sha256};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    env,
    error::Error,
    ffi::{OsStr, OsString},
    fmt,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

/// The operator's file, under the home directory.
pub const ACCOUNTS_FILE: &str = ".config/larch/larch.toml";
const ACCOUNTS_FILE_LIMIT: u64 = 1024 * 1024;
const CREDENTIAL_LIMIT: u64 = 1024 * 1024;

/// What this process decided by each operator's file.
static ADMITTED: Mutex<BTreeMap<PathBuf, Admitted>> = Mutex::new(BTreeMap::new());

/// The decision this process made for each request.
type Admitted = Vec<(AccountRequest, AccountDecision)>;

/// Why this process has no account decision. Its text names no label, so that
/// a log or a brief may hold it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AccountError {
    /// The operator's file can't be trusted, read or understood.
    File(String),
    Faults(Vec<AccountsFault>),
    Selection(SelectionError),
}

impl fmt::Display for AccountError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(why) => write!(formatter, "~/{ACCOUNTS_FILE}: {why}"),
            Self::Faults(faults) => {
                let faults: Vec<_> = faults.iter().map(ToString::to_string).collect();
                write!(formatter, "~/{ACCOUNTS_FILE}: {}", faults.join("; "))
            }
            Self::Selection(error) => error.fmt(formatter),
        }
    }
}

impl Error for AccountError {}

/// What a decision is made from. Tests give their own.
#[derive(Clone, Copy)]
pub struct AccountContext<'a> {
    pub vendors: &'a [&'static dyn AccountVendor],
    pub user_home: &'a Path,
    pub variable: &'a dyn Fn(&str) -> Option<OsString>,
}

/// Make the decision this process's environment and the operator's file give.
///
/// # Errors
///
/// Returns why no account can be selected; the caller must not launch.
pub fn decide(context: AccountContext<'_>) -> Result<AccountDecision, AccountError> {
    carried(context, &request_of(context))
}

/// The decision for `request`, when it is the one this command was given.
fn carried(
    context: AccountContext<'_>,
    request: &AccountRequest,
) -> Result<AccountDecision, AccountError> {
    let document = carried_document(context)?;
    let decision = choose(context, &document, request)?;
    match carried_mark(context) {
        Some(mark) if mark != *decision.mark() => Err(changed_account()),
        _ => Ok(decision),
    }
}

fn carried_mark(context: AccountContext<'_>) -> Option<OsString> {
    (context.variable)(LARCH_ACCOUNT_SELECTED_ENV).filter(|mark| !mark.is_empty())
}

/// The operator's file. An earlier larch gives no mark of the account, only the
/// version of the whole file, which it has to be then.
fn carried_document(context: AccountContext<'_>) -> Result<AccountsDocument, AccountError> {
    // A relative home would let the working directory supply the file.
    if !context.user_home.is_absolute() {
        return Err(no_home());
    }
    let document = read_document(context)?;
    if carried_mark(context).is_none()
        && (context.variable)(LARCH_ACCOUNTS_DOCUMENT_ENV).is_some_and(|carried| {
            !carried.is_empty() && carried != carried_identity(&document.identity)
        })
    {
        return Err(changed_account());
    }
    Ok(document)
}

fn request_of(context: AccountContext<'_>) -> AccountRequest {
    let variable = |name: &str| (context.variable)(name).filter(|value| !value.is_empty());
    let mut request = AccountRequest {
        hosted: variable(CLAUDE_HOST_ENV).is_some(),
        host_setting: variable(CLAUDE_CONFIG_DIR_ENV),
        selector: variable(LARCH_ACCOUNT_ENV).map(|label| label.to_string_lossy().into_owned()),
        user_home: context.user_home.to_path_buf(),
        ..AccountRequest::default()
    };
    for vendor in context.vendors {
        if vendor.role() == AccountRole::External
            && let Some(home) = vendor.home_variable().and_then(variable)
        {
            request
                .ambient_homes
                .insert(vendor.key(), PathBuf::from(home));
        }
        if vendor.key_variables().iter().any(|name| {
            variable(name).is_some_and(|value| !value.to_string_lossy().trim().is_empty())
        }) {
            request.ambient_keys.push(vendor.key());
        }
    }
    request
}

fn choose(
    context: AccountContext<'_>,
    document: &AccountsDocument,
    request: &AccountRequest,
) -> Result<AccountDecision, AccountError> {
    select(
        document,
        request,
        context.vendors,
        &directory_identity,
        &stored_route,
    )
    .map_err(AccountError::Selection)
}

/// What carries a document's identity into nested commands.
const fn carried_identity(identity: &str) -> &str {
    if identity.is_empty() {
        NO_ACCOUNTS_DOCUMENT
    } else {
        identity
    }
}

fn changed_account() -> AccountError {
    AccountError::File(
        "this account changed after this command began to use it; start the command again"
            .to_owned(),
    )
}

/// The decision for this process, with `user_home` as the operator's home.
///
/// A later version of the operator's file that changes the account is refused,
/// so what was admitted is what is launched and billed. Any other change of the
/// file is none of this process's.
///
/// # Errors
///
/// As [`decide`], or when the account changed since the first decision.
pub fn account_decision(user_home: &Path) -> Result<AccountDecision, AccountError> {
    decide_once(AccountContext {
        vendors: &account_vendors(),
        user_home,
        variable: &|name| env::var_os(name),
    })
}

/// [`account_decision`] by an environment the caller gives.
///
/// # Errors
///
/// As [`account_decision`].
pub fn decide_once(context: AccountContext<'_>) -> Result<AccountDecision, AccountError> {
    let request = request_of(context);
    let decision = carried(context, &request)?;
    let mut admitted = ADMITTED.lock().unwrap_or_else(PoisonError::into_inner);
    let made = admitted.entry(context.user_home.to_path_buf()).or_default();
    let earlier = made.iter().find(|(asked, _)| *asked == request);
    let earlier = earlier.map(|(_, decision)| decision.clone());
    if earlier.is_none() {
        made.push((request, decision.clone()));
    }
    drop(admitted);
    let Some(earlier) = earlier else {
        return Ok(decision);
    };
    if earlier.mark() != decision.mark() {
        return Err(changed_account());
    }
    Ok(if decision.is_managed() {
        decision
    } else {
        // How an ordinary login signs in is told once.
        earlier
    })
}

/// The decision for this process under its own `HOME`.
///
/// # Errors
///
/// As [`account_decision`], or when no home directory is known.
pub fn process_account_decision() -> Result<AccountDecision, AccountError> {
    account_decision(&process_home()?)
}

fn process_home() -> Result<PathBuf, AccountError> {
    env::var_os(env_names::HOME)
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .ok_or_else(no_home)
}

/// The host's configuration directory by the decision: its transcripts,
/// settings and usage are read there and nowhere else.
///
/// The decision is the one this process launches by, so a transcript is never
/// another account's.
///
/// # Errors
///
/// As [`decide_once`], or when `HOME` is not set.
pub fn host_directory(
    variable: &dyn Fn(&str) -> Option<OsString>,
) -> Result<PathBuf, AccountError> {
    let user_home = variable(env_names::HOME)
        .map(PathBuf::from)
        .ok_or_else(no_home)?;
    let vendors = account_vendors();
    let decision = decide_once(AccountContext {
        vendors: &vendors,
        user_home: &user_home,
        variable,
    });
    let host = vendors
        .into_iter()
        .find(|vendor| vendor.role() == AccountRole::Host);
    host.and_then(|host| decided_home(&decision, host))
        .ok_or_else(|| decision.err().unwrap_or_else(no_home))
}

/// [`host_directory`] by this process's environment.
///
/// # Errors
///
/// As [`host_directory`].
pub fn process_host_directory() -> Result<PathBuf, AccountError> {
    host_directory(&|name| env::var_os(name))
}

fn no_home() -> AccountError {
    AccountError::File("HOME is not set to an absolute path".to_owned())
}

/// The exported key a launch of `program` may sign in by, `None` when a
/// managed login is selected or no decision can be made. Such a launch is
/// refused by [`prepare_launch`], which says why.
#[must_use]
pub fn exported_key(program: VendorProgram) -> Option<String> {
    let decision = process_account_decision().ok()?;
    key_under(&decision, program, &|name| env::var_os(name))
}

/// [`exported_key`] with the variable `program`'s child reads it from.
#[must_use]
pub fn exported_child_key(program: VendorProgram) -> Option<(ChildEnvironment, String)> {
    let variable = match program {
        VendorProgram::Claude => ChildEnvironment::AnthropicApiKey,
        VendorProgram::Codex => ChildEnvironment::OpenAiApiKey,
        VendorProgram::Cursor => ChildEnvironment::CursorApiKey,
    };
    Some((variable, exported_key(program)?))
}

/// The key `decision` lets a launch of `program` sign in by.
#[must_use]
pub fn key_under(
    decision: &AccountDecision,
    program: VendorProgram,
    variable: &dyn Fn(&str) -> Option<OsString>,
) -> Option<String> {
    vendor_key(decision, account_vendor(program), variable)
}

fn vendor_key(
    decision: &AccountDecision,
    vendor: &dyn AccountVendor,
    variable: &dyn Fn(&str) -> Option<OsString>,
) -> Option<String> {
    if decision.is_managed() {
        return None;
    }
    vendor
        .key_variables()
        .iter()
        .find_map(|name| variable(name)?.into_string().ok())
}

/// How a Codex launch signs in, by the process's decision.
#[must_use]
pub fn codex_auth() -> CodexEnvAuth {
    codex_env_auth_from_key(exported_key(VendorProgram::Codex).as_deref())
}

/// The directory `key`'s login and settings come from.
///
/// # Errors
///
/// As [`decide`], or when the selected account leaves the vendor out.
pub fn vendor_source_home(user_home: &Path, program: VendorProgram) -> Result<PathBuf, String> {
    let vendor = account_vendor(program);
    let decision = account_decision(user_home).map_err(|error| error.to_string())?;
    match decision.vendor(vendor.key()).map(|account| &account.home) {
        Some(VendorHome::Managed(home) | VendorHome::Ordinary(home)) => Ok(home.clone()),
        Some(VendorHome::Omitted) | None => Err(omitted(vendor)),
    }
}

/// Refuse `program` where no account was selected, or where the selected
/// account leaves it out. The reason names the route to configure it.
///
/// # Errors
///
/// Returns that reason; it carries no private path.
pub fn require_vendor(
    decision: &Result<AccountDecision, AccountError>,
    program: VendorProgram,
) -> Result<(), String> {
    require_account(decision, account_vendor(program))
}

/// [`require_vendor`] for any registered vendor.
///
/// # Errors
///
/// As [`require_vendor`].
pub fn require_account(
    decision: &Result<AccountDecision, AccountError>,
    vendor: &dyn AccountVendor,
) -> Result<(), String> {
    let decision = decision.as_ref().map_err(ToString::to_string)?;
    match decision.vendor(vendor.key()).map(|account| &account.home) {
        Some(VendorHome::Managed(_) | VendorHome::Ordinary(_)) => Ok(()),
        Some(VendorHome::Omitted) | None => Err(omitted(vendor)),
    }
}

fn omitted(vendor: &dyn AccountVendor) -> String {
    format!(
        "this account has no {name} login; add {key} to it in ~/{ACCOUNTS_FILE} to use {name}",
        name = vendor.display_name(),
        key = vendor.key(),
    )
}

/// Whether `vendor` is installed on `path`. A managed launch runs one of the
/// adapter's own executables, so that is what is looked for; `ordinary` looks
/// for the launcher used without accounts.
#[must_use]
pub fn installed_under(
    decision: &Result<AccountDecision, AccountError>,
    vendor: &dyn AccountVendor,
    path: Option<&str>,
    ordinary: impl FnOnce() -> bool,
) -> bool {
    if decision
        .as_ref()
        .is_ok_and(|decision| decision.managed_home(vendor.key()).is_some())
    {
        find_on_path(vendor, path.unwrap_or_default().as_ref()).is_some()
    } else {
        ordinary()
    }
}

/// [`installed_under`] this process's decision and `PATH`, for a binary of
/// any name: one that is no vendor's launcher is looked for by `ordinary`.
#[must_use]
pub fn binary_installed(name: &str, ordinary: impl FnOnce() -> bool) -> bool {
    let path = env::var(ChildEnvironment::Path.name()).ok();
    match account_vendors()
        .into_iter()
        .find(|vendor| vendor.key() == name)
    {
        Some(vendor) => installed_under(
            &process_account_decision(),
            vendor,
            path.as_deref(),
            ordinary,
        ),
        None => ordinary(),
    }
}

/// What the runner changes in one child's launch.
#[derive(Debug, Default)]
pub struct PreparedLaunch {
    /// The vendor's registry key, for a managed launch.
    pub vendor: Option<&'static str>,
    pub remove: Vec<&'static str>,
    pub set: Vec<(&'static str, OsString)>,
    /// The executable to run instead of the request's, resolved under the
    /// operator's own home, and whether it replaces the first argument.
    pub executable: Option<PathBuf>,
    pub skip_first_argument: bool,
    /// The store check this executable must have passed.
    pub capability: Option<AccountCapability>,
    /// The login a managed launch signs in by, for its confirmation.
    pub decision: Option<AccountDecision>,
}

/// Decide a child's sign-in, or refuse the launch.
///
/// # Errors
///
/// Returns the operator's explanation; it carries no private path.
pub fn prepare_launch(request: &ProcessRequest) -> Result<PreparedLaunch, String> {
    let program = match request.program() {
        ExternalProgram::Vendor(program) => *program,
        ExternalProgram::Larch(_) => {
            return Ok(PreparedLaunch {
                set: nested_environment(request)?,
                ..PreparedLaunch::default()
            });
        }
        _ => return Ok(PreparedLaunch::default()),
    };
    let vendor = account_vendor(program);
    if manages_installation(vendor, request.arguments()) {
        return Ok(PreparedLaunch::default());
    }
    let user_home = process_home().map_err(|error| error.to_string())?;
    let decision = account_decision(&user_home).map_err(|error| error.to_string())?;
    prepare_decided(
        AccountContext {
            vendors: &account_vendors(),
            user_home: &user_home,
            variable: &|name| env::var_os(name),
        },
        decision,
        vendor,
        request.arguments(),
        request.working_directory(),
        &|name| {
            request
                .environment()
                .iter()
                .find(|(key, _)| key.name() == name)
                .map(|(_, value)| value.clone())
        },
    )
}

/// Whether a launch only manages the installed product, which every account
/// shares. It calls no model, so it belongs to no account.
fn manages_installation(vendor: &dyn AccountVendor, arguments: &[OsString]) -> bool {
    arguments.first().is_some_and(|first| {
        vendor
            .installation_commands()
            .iter()
            .any(|command| first == command)
    })
}

/// [`prepare_launch`] for one registered vendor. `given` is the variable the
/// launcher set for the child itself.
///
/// # Errors
///
/// As [`prepare_launch`].
pub fn prepare_vendor(
    context: AccountContext<'_>,
    vendor: &'static dyn AccountVendor,
    arguments: &[OsString],
    working_directory: &Path,
    given: &dyn Fn(&str) -> Option<OsString>,
) -> Result<PreparedLaunch, String> {
    if manages_installation(vendor, arguments) {
        return Ok(PreparedLaunch::default());
    }
    let decision = decide(context).map_err(|error| error.to_string())?;
    prepare_decided(
        context,
        decision,
        vendor,
        arguments,
        working_directory,
        given,
    )
}

fn prepare_decided(
    context: AccountContext<'_>,
    decision: AccountDecision,
    vendor: &'static dyn AccountVendor,
    arguments: &[OsString],
    working_directory: &Path,
    given: &dyn Fn(&str) -> Option<OsString>,
) -> Result<PreparedLaunch, String> {
    let mut launch = PreparedLaunch::default();
    // The home the launcher made for the child, if it made one.
    let private = vendor
        .home_variable()
        .filter(|_| vendor.role() == AccountRole::External)
        .and_then(|name| Some((name, PathBuf::from(given(name)?))));
    if vendor.role() == AccountRole::Host
        && let (Some(name), Some(setting)) = (vendor.home_variable(), &decision.host_setting)
    {
        launch.set.push((name, setting.clone()));
    }
    let Some(home) = decision.managed_home(vendor.key()) else {
        if decision.is_managed() {
            return Err(omitted(vendor));
        }
        // The child's environment is cleared, so a home the operator chose is
        // named again.
        if vendor.role() == AccountRole::External
            && private.is_none()
            && let Some(name) = vendor.home_variable()
            && (context.variable)(name).is_some_and(|value| !value.is_empty())
            && let Some(VendorHome::Ordinary(home)) =
                decision.vendor(vendor.key()).map(|account| &account.home)
        {
            let home = std::path::absolute(home).map_err(|_| format!("{name} is not a path"))?;
            launch.set.push((name, home.into_os_string()));
        }
        return Ok(launch);
    };
    if vendor.role() == AccountRole::External {
        check_home(vendor, home)?;
    }
    if vendor.needs_private_home() {
        check_private(vendor, home, context.user_home)?;
    }
    let effective = private.as_ref().map_or(home, |(_, private)| private);
    check_settings(vendor, effective, arguments, working_directory)?;
    let operator = Operator {
        home: context.user_home,
        variable: context.variable,
        is_file: &|path| path.is_file(),
    };
    let environment =
        managed_launch(context.vendors, vendor, home, operator, arguments).map_err(|argument| {
            format!(
                "{} argument {argument} selects another sign-in than this account's",
                vendor.display_name()
            )
        })?;
    launch.vendor = Some(vendor.key());
    launch.remove = environment.remove;
    launch.set.extend(environment.set);
    // A launcher may give the child a private home for its settings, as long
    // as the login in it is the selected account's own file.
    if let Some((name, private)) = &private {
        let same = |home: &Path| {
            vendor
                .credential_file(home)
                .and_then(|file| fs::canonicalize(file).ok())
        };
        if same(private).is_none() || same(private) != same(home) {
            return Err(format!(
                "{name} given to {} holds another login than this account's",
                vendor.display_name()
            ));
        }
        launch.set.retain(|(set, _)| set != name);
    }
    if let Some((_, subcommand)) = vendor.launcher() {
        launch.skip_first_argument = arguments.first().is_some_and(|first| first == subcommand);
        launch.executable =
            Some(find_executable(vendor, context).ok_or_else(|| {
                format!("{} is not installed on this PATH", vendor.display_name())
            })?);
    }
    launch.capability = vendor.capability();
    launch.decision = Some(decision);
    Ok(launch)
}

/// The first words of larch's own commands on the shared installation, which
/// start no vendor and so need no account.
const LARCH_INSTALLATION_COMMANDS: [&str; 3] = [
    "bootstrap",
    "--latest-stable-version",
    "--preflight-release",
];

/// The variables that carry the decision into a nested larch command, which
/// starts from a cleared environment.
///
/// # Errors
///
/// Returns why there is no decision to carry: the child would make another.
fn nested_environment(request: &ProcessRequest) -> Result<Vec<(&'static str, OsString)>, String> {
    let mut set: Vec<(&'static str, OsString)> = [
        CLAUDE_HOST_ENV,
        CLAUDE_CONFIG_DIR_ENV,
        LARCH_ACCOUNT_ENV,
        env_names::CODEX_HOME,
    ]
    .into_iter()
    .filter(|name| {
        !request
            .environment()
            .iter()
            .any(|(key, _)| key.name() == *name)
    })
    .filter_map(|name| {
        env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(|value| (name, value))
    })
    .collect();
    // Name the entry and what was selected, so that a child that loses a
    // setting or reads another pairing refuses to run instead of selecting
    // another account.
    let decision = match process_account_decision() {
        Ok(decision) => decision,
        Err(_)
            if request.arguments().first().is_some_and(|first| {
                LARCH_INSTALLATION_COMMANDS.iter().any(|own| first == own)
            }) =>
        {
            return Ok(set);
        }
        Err(why) => return Err(why.to_string()),
    };
    let document = carried_identity(&decision.document);
    set.push((LARCH_ACCOUNTS_DOCUMENT_ENV, document.into()));
    set.push((LARCH_ACCOUNT_SELECTED_ENV, decision.mark().into()));
    if let Some(label) = decision.label {
        set.retain(|(name, _)| *name != LARCH_ACCOUNT_ENV);
        set.push((LARCH_ACCOUNT_ENV, label.into()));
    }
    Ok(set)
}

fn find_executable(vendor: &dyn AccountVendor, context: AccountContext<'_>) -> Option<PathBuf> {
    let path = (context.variable)(ChildEnvironment::Path.name()).unwrap_or_default();
    find_on_path(vendor, &path)
}

pub(crate) fn find_on_path(vendor: &dyn AccountVendor, path: &OsStr) -> Option<PathBuf> {
    vendor.executables().iter().find_map(|name| {
        env::split_paths(path)
            .filter(|directory| directory.is_absolute())
            .map(|directory| directory.join(name))
            .find(|file| is_executable(file))
    })
}

/// Refuse a managed home that isn't there or is open to others.
fn check_directory(vendor: &dyn AccountVendor, home: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt as _;
    let name = vendor.display_name();
    let metadata = fs::metadata(home).map_err(|_| {
        format!("this account's {name} directory is missing or can't be read; larch uses no other in its place")
    })?;
    if !metadata.is_dir()
        || metadata.uid() != nix::unistd::Uid::effective().as_raw()
        || metadata.mode() & 0o022 != 0
    {
        return Err(format!(
            "this account's {name} directory must be yours, and no one else may write to it"
        ));
    }
    Ok(())
}

/// Refuse a home that is the operator's own.
fn check_own(vendor: &dyn AccountVendor, home: &Path, user_home: &Path) -> Result<(), String> {
    let name = vendor.display_name();
    let own = directory_identity(home);
    if own == directory_identity(user_home)
        || own == directory_identity(&vendor.default_home(user_home))
    {
        return Err(format!(
            "this account's {name} directory is your own home; give the account a directory of its own and sign in to {name} there"
        ));
    }
    Ok(())
}

fn linked_login(vendor: &dyn AccountVendor) -> String {
    let name = vendor.display_name();
    format!(
        "this account's {name} login is a link to one outside its directory; remove the link and sign in to {name} there"
    )
}

/// Refuse to start `vendor`'s login in a home that no managed launch would
/// take, or where the login would be written outside it. The login itself may
/// be missing.
pub(crate) fn check_before_login(
    vendor: &dyn AccountVendor,
    home: &Path,
    user_home: &Path,
) -> Result<(), String> {
    if vendor.role() != AccountRole::External {
        return Ok(());
    }
    check_directory(vendor, home)?;
    if vendor.needs_private_home() {
        check_own(vendor, home, user_home)?;
    }
    let Some(login) = vendor.credential_file(home) else {
        return Ok(());
    };
    let inside = |path: &Path| {
        fs::canonicalize(home)
            .and_then(|home| Ok(fs::canonicalize(path)?.starts_with(home)))
            .unwrap_or(false)
    };
    // From the file up to the home: what is there must lead nowhere else.
    let there = login
        .ancestors()
        .take_while(|path| *path != home)
        .find(|path| fs::symlink_metadata(path).is_ok());
    if there.is_none_or(inside) && !shares_ordinary(vendor, &login, user_home) {
        Ok(())
    } else {
        Err(linked_login(vendor))
    }
}

/// Refuse a managed home that isn't there, is open to others or holds no
/// login of the kind larch manages.
pub(crate) fn check_home(vendor: &dyn AccountVendor, home: &Path) -> Result<(), String> {
    check_directory(vendor, home)?;
    let name = vendor.display_name();
    match stored_route(vendor, home) {
        AccountRoute::Login => Ok(()),
        AccountRoute::ApiKey => Err(format!(
            "this account's {name} directory holds an API key, not a login; sign in to {name} there"
        )),
        AccountRoute::Unknown => Err(format!(
            "this account is signed out of {name}; sign in to {name} in its directory"
        )),
    }
}

/// Refuse a home that is the operator's own, or whose login is not a file of
/// its own: a managed call would read or renew the ordinary login.
pub(crate) fn check_private(
    vendor: &dyn AccountVendor,
    home: &Path,
    user_home: &Path,
) -> Result<(), String> {
    check_own(vendor, home, user_home)?;
    let Some(login) = vendor.credential_file(home) else {
        return Ok(());
    };
    let inside = fs::canonicalize(home)
        .and_then(|home| Ok(fs::canonicalize(&login)?.starts_with(home)))
        .unwrap_or(false);
    if !inside || shares_ordinary(vendor, &login, user_home) {
        return Err(linked_login(vendor));
    }
    Ok(())
}

/// Whether `login`, in a home of its own, is the operator's ordinary login by
/// another name, as a hard link is.
fn shares_ordinary(vendor: &dyn AccountVendor, login: &Path, user_home: &Path) -> bool {
    vendor.needs_private_home()
        && vendor
            .credential_file(&vendor.default_home(user_home))
            .is_some_and(|ordinary| same_file(login, &ordinary))
}

fn same_file(one: &Path, other: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let identity = |path| {
        fs::metadata(path)
            .ok()
            .map(|metadata| (metadata.dev(), metadata.ino()))
    };
    identity(one).is_some() && identity(one) == identity(other)
}

/// A settings file as [`open_settings`] finds it.
pub(crate) enum SettingsFile {
    Missing,
    /// No regular file, or a link to one that others may change.
    Unsafe {
        linked: bool,
    },
    Open(File),
}

/// Open a settings file, also through a link that shares it between homes, as
/// a vendor does. What a link leads to must be the operator's own file, which
/// no one else can write; for a file outside the login's home, `or_roots`,
/// it may be the system's too.
///
/// # Errors
///
/// Returns when the file is there and can't be opened.
pub(crate) fn open_settings(path: &Path, or_roots: bool) -> io::Result<SettingsFile> {
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    let linked = fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_symlink());
    let opened = File::options()
        .read(true)
        .custom_flags(nix::libc::O_NONBLOCK)
        .open(path);
    let file = match opened {
        Ok(file) => file,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(SettingsFile::Missing);
        }
        Err(error) => return Err(error),
    };
    // What was checked is what is read.
    let metadata = file.metadata()?;
    let own = metadata.uid() == nix::unistd::Uid::effective().as_raw()
        || (or_roots && metadata.uid() == 0);
    if metadata.is_file() && (!linked || (own && metadata.mode() & 0o022 == 0)) {
        Ok(SettingsFile::Open(file))
    } else {
        Ok(SettingsFile::Unsafe { linked })
    }
}

/// Refuse a launch whose settings sign in by something else than the selected
/// login. `home` is the one the child reads its settings from. The operator's
/// settings are never changed or switched off.
pub(crate) fn check_settings(
    vendor: &dyn AccountVendor,
    home: &Path,
    arguments: &[OsString],
    working_directory: &Path,
) -> Result<(), String> {
    let name = vendor.display_name();
    let check = |place: &str, text: &str| match vendor.competing_setting(text) {
        Ok(None) => Ok(()),
        Ok(Some(setting)) => Err(format!(
            "{setting} in {name}'s {place} selects another sign-in than this account's login; remove it there, or start this command without {name} accounts"
        )),
        Err(why) => Err(format!("{name}'s {place} can't be checked: {why}")),
    };
    // `None` when the file isn't there.
    let read = |path: &Path| match open_settings(path, !path.starts_with(home)) {
        Ok(SettingsFile::Missing) => Ok(None),
        Ok(SettingsFile::Open(file)) => read_bounded(file, CREDENTIAL_LIMIT)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(Some)
            .ok_or_else(|| format!("a {name} settings file can't be read")),
        Ok(SettingsFile::Unsafe { linked: true }) => Err(format!(
            "a {name} settings file links to a file that is not yours alone to write"
        )),
        Ok(SettingsFile::Unsafe { linked: false }) | Err(_) => {
            Err(format!("a {name} settings file can't be read"))
        }
    };
    // Without a repository the project is the working directory alone, so a
    // directory above it, such as the operator's home, is no project.
    let project = working_directory
        .ancestors()
        .position(|directory| directory.join(".git").exists())
        .unwrap_or_default();
    let directories: Vec<&Path> = working_directory.ancestors().take(project + 1).collect();
    for file in vendor.settings_files(home, &directories) {
        if let Some(text) = read(&file)? {
            let place = file.file_name().unwrap_or_default().to_string_lossy();
            check(&place, &text)?;
        }
    }
    let mut arguments = arguments.iter().map(|argument| argument.to_string_lossy());
    while let Some(argument) = arguments.next() {
        if argument == "--" {
            break;
        }
        for option in vendor.settings_options() {
            let value = if argument == *option {
                arguments.next()
            } else {
                attached_value(&argument, option).map(|value| Cow::Owned(value.to_owned()))
            };
            let Some(value) = value else { continue };
            match vendor.option_settings(option, &value, home) {
                OptionSettings::Text(text) => check(option, &text)?,
                OptionSettings::File(file) => {
                    if let Some(text) = read(&working_directory.join(file))? {
                        check(option, &text)?;
                    }
                }
            }
            break;
        }
    }
    Ok(())
}

/// The value one argument gives `option` itself: `--name=value` for a long
/// option, and also `-nvalue` for a short one.
fn attached_value<'a>(argument: &'a str, option: &str) -> Option<&'a str> {
    let rest = argument.strip_prefix(option)?;
    if option.starts_with("--") {
        rest.strip_prefix('=')
    } else {
        Some(rest.strip_prefix('=').unwrap_or(rest))
    }
}

/// How a home's stored credential signs in. Its bytes go no further.
fn stored_route(vendor: &dyn AccountVendor, home: &Path) -> AccountRoute {
    vendor
        .credential_file(home)
        .and_then(|file| read_bounded(File::open(file).ok()?, CREDENTIAL_LIMIT).ok())
        .map_or(AccountRoute::Unknown, |bytes| vendor.stored_route(&bytes))
}

/// The bytes of the regular file `path`, of at most `limit` bytes. Anything
/// else there is refused, without waiting for it.
pub(crate) fn read_regular(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut options = File::options();
    let options = options.read(true).custom_flags(nix::libc::O_NONBLOCK);
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("this is not a regular file"));
    }
    read_bounded(file, limit)
}

fn read_bounded(file: File, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limit {
        return Err(io::Error::other("the file is too large"));
    }
    Ok(bytes)
}

pub(crate) fn directory_identity(path: &Path) -> Option<DirectoryIdentity> {
    use std::os::unix::fs::MetadataExt as _;
    fs::metadata(path)
        .ok()
        .filter(fs::Metadata::is_dir)
        .map(|metadata| (metadata.dev(), metadata.ino()))
}

/// Read the operator's file once, from a handle whose owner and mode were
/// checked, so that what was checked is what is read.
fn read_document(context: AccountContext<'_>) -> Result<AccountsDocument, AccountError> {
    read_source(context.user_home)?.map_or_else(
        || Ok(AccountsDocument::default()),
        |source| {
            parse_accounts(&source, context.user_home, context.vendors)
                .map_err(AccountError::Faults)
        },
    )
}

/// The text of the operator's file, `None` where there is none.
pub(crate) fn read_source(user_home: &Path) -> Result<Option<String>, AccountError> {
    Ok(read_source_file(user_home)?.map(|(source, _)| source))
}

/// [`read_source`], with the identity of the file it was read from.
pub(crate) fn read_source_file(
    user_home: &Path,
) -> Result<Option<(String, FileIdentity)>, AccountError> {
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    let refuse = |why: &str| AccountError::File(why.to_owned());
    let path = user_home.join(ACCOUNTS_FILE);
    let file = match File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return if fs::symlink_metadata(&path).is_ok() {
                Err(refuse("the file must not be a symbolic link"))
            } else {
                Ok(None)
            };
        }
        Err(error) if error.raw_os_error() == Some(nix::libc::ELOOP) => {
            return Err(refuse("the file must not be a symbolic link"));
        }
        Err(_) => return Err(refuse("the file can't be read")),
    };
    let metadata = file
        .metadata()
        .map_err(|_| refuse("the file can't be read"))?;
    if !metadata.is_file() {
        return Err(refuse("this is not a regular file"));
    }
    if metadata.uid() != nix::unistd::Uid::effective().as_raw() || metadata.mode() & 0o022 != 0 {
        return Err(refuse(
            "the file must be yours, and no one else may write to it",
        ));
    }
    let bytes = read_bounded(file, ACCOUNTS_FILE_LIMIT)
        .map_err(|_| refuse("the file can't be read, or is over 1 MiB"))?;
    String::from_utf8(bytes)
        .map(|source| Some((source, (metadata.dev(), metadata.ino()))))
        .map_err(|_| refuse("the file is not UTF-8"))
}

/// Identify an executable so that an update of it, or another in its place,
/// is another executable.
///
/// # Errors
///
/// Returns when the file can't be read.
pub fn executable_identity(executable: &Path) -> io::Result<String> {
    use std::os::unix::fs::MetadataExt as _;
    let resolved = fs::canonicalize(executable)?;
    let metadata = fs::metadata(&resolved)?;
    Ok(format!(
        "{} {} {} {} {}.{}",
        resolved.display(),
        metadata.dev(),
        metadata.ino(),
        metadata.size(),
        metadata.mtime(),
        metadata.mtime_nsec(),
    ))
}

/// Names what a probe's verdict of `program` holds for.
///
/// That is the account, the state of its credential or exported key, the
/// executable, and the last failure to sign in. Any change gives another name,
/// so no earlier verdict is found. Empty when nothing is there to tell apart.
#[must_use]
pub fn evidence_scope(
    decision: &Result<AccountDecision, AccountError>,
    program: VendorProgram,
    path_env: Option<&str>,
) -> String {
    vendor_scope(decision, account_vendor(program), path_env)
}

/// [`evidence_scope`] for any registered vendor.
pub(crate) fn vendor_scope(
    decision: &Result<AccountDecision, AccountError>,
    vendor: &dyn AccountVendor,
    path_env: Option<&str>,
) -> String {
    let home = decided_home(decision, vendor);
    let exported = decision
        .as_ref()
        .ok()
        .and_then(|decision| vendor_key(decision, vendor, &|name| env::var_os(name)))
        .map(|key| hex_lower(&Sha256::digest(key.as_bytes())));
    let executable = find_on_path(vendor, path_env.unwrap_or_default().as_ref())
        .and_then(|file| executable_identity(&file).ok());
    let credential = home
        .as_ref()
        .and_then(|home| vendor.credential_file(home))
        .and_then(|file| executable_identity(&file).ok());
    let failure =
        failure_mark(vendor, home.as_deref()).and_then(|(_, file)| executable_identity(&file).ok());
    if executable.is_none() && credential.is_none() && failure.is_none() && exported.is_none() {
        return String::new();
    }
    let route = decision.as_ref().ok().and_then(|decision| {
        decision
            .vendor(vendor.key())
            .map(|account| account.route.as_str())
    });
    let evidence =
        format!("{home:?} {route:?} {credential:?} {executable:?} {failure:?} {exported:?}");
    short_hash(&evidence)
}

pub(crate) fn decided_home(
    decision: &Result<AccountDecision, AccountError>,
    vendor: &dyn AccountVendor,
) -> Option<PathBuf> {
    match &decision.as_ref().ok()?.vendor(vendor.key())?.home {
        VendorHome::Managed(home) | VendorHome::Ordinary(home) => Some(home.clone()),
        VendorHome::Omitted => None,
    }
}

fn short_hash(text: &str) -> String {
    let mut name = hex_lower(&Sha256::digest(text.as_bytes()));
    name.truncate(16);
    name
}

/// The file whose change says a home's login failed.
fn failure_mark(
    vendor: &dyn AccountVendor,
    home: Option<&Path>,
) -> Option<(TemporaryRoot, PathBuf)> {
    let home = short_hash(&home?.to_string_lossy());
    let root = TemporaryRoot::resolve(Some(&env::temp_dir())).ok()?;
    let path = root.path().join(format!(
        "larch-account-failure-{}-{}-{home}",
        nix::unistd::Uid::effective(),
        vendor.key()
    ));
    Some((root, path))
}

/// [`external_auth_verdict`] of a finished call. A failure to sign in also
/// ends every earlier probe verdict of that vendor.
#[must_use]
pub fn call_auth_verdict<'a>(
    tool: &str,
    texts: impl IntoIterator<Item = &'a str>,
) -> ExternalAuthVerdict {
    let verdict = external_auth_verdict(tool, texts);
    if verdict == ExternalAuthVerdict::Auth {
        forget_evidence(tool);
    }
    verdict
}

/// End every earlier probe verdict of the vendor named `key`.
pub fn forget_evidence(key: &str) {
    if let Some(vendor) = account_vendors()
        .into_iter()
        .find(|vendor| vendor.key() == key)
        && let Some((root, path)) = failure_mark(
            vendor,
            decided_home(&process_account_decision(), vendor).as_deref(),
        )
    {
        // A mark that can't be written leaves verdicts that expire by age.
        let _ = atomic_write_utf8_in(&root, &path, "", true, 0o600);
    }
}

/// A private record of one thing that was shown to hold: an executable whose
/// credential store was proved, or a login that was confirmed.
#[derive(Debug)]
pub struct PrivateRecord {
    root: TemporaryRoot,
    path: PathBuf,
}

impl PrivateRecord {
    /// The record of the login `vendor` was last confirmed with in `home`,
    /// beside `evidence`.
    ///
    /// # Errors
    ///
    /// Returns when that directory isn't there or is unsafe.
    pub fn confirmed_login(
        evidence: &Path,
        vendor: &str,
        home: &Path,
    ) -> Result<Self, PathSafetyError> {
        let root = TemporaryRoot::resolve(evidence.parent())?;
        let home = short_hash(&home.to_string_lossy());
        let path = root.path().join(format!("confirmed-{vendor}-{home}"));
        Ok(Self { root, path })
    }

    /// The record of this user's `vendor` executable.
    ///
    /// # Errors
    ///
    /// Returns when the temporary root is unsafe.
    pub fn proved_store(vendor: &str) -> Result<Self, PathSafetyError> {
        let root = TemporaryRoot::resolve(Some(&env::temp_dir()))?;
        let uid = nix::unistd::Uid::effective();
        let path = root
            .path()
            .join(format!("larch-account-store-{uid}-{vendor}"));
        Ok(Self { root, path })
    }

    /// Whether `identity` was proved. A record someone else wrote is none.
    #[must_use]
    pub fn proves(&self, identity: &str) -> bool {
        use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
        let Ok(file) = File::options()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(&self.path)
        else {
            return false;
        };
        file.metadata().is_ok_and(|metadata| {
            metadata.is_file()
                && metadata.uid() == nix::unistd::Uid::effective().as_raw()
                && metadata.mode().trailing_zeros() >= 6
        }) && read_bounded(file, 64 * 1024).is_ok_and(|bytes| bytes == identity.as_bytes())
    }

    /// Record `identity` as proved.
    ///
    /// # Errors
    ///
    /// Returns when the record can't be written.
    pub fn write(&self, identity: &str) -> Result<(), FileIoError> {
        atomic_write_utf8_in(&self.root, &self.path, identity, true, 0o600)
    }
}
