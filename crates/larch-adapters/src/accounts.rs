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
        AccountVendor, AccountsDocument, CLAUDE_CONFIG_DIR_ENV, CLAUDE_HOST_ENV, DirectoryIdentity,
        LARCH_ACCOUNT_ENV, SelectionError, VendorHome, managed_launch, parse_accounts, select,
    },
    codex_env_auth_from_key, env as env_names, external_auth_verdict, hex_lower, is_executable,
};
use sha2::{Digest as _, Sha256};
use std::{
    env,
    error::Error,
    ffi::{OsStr, OsString},
    fmt,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

/// The operator's file, under the home directory.
pub const ACCOUNTS_FILE: &str = ".config/larch/larch.toml";
const ACCOUNTS_FILE_LIMIT: u64 = 1024 * 1024;
const CREDENTIAL_LIMIT: u64 = 1024 * 1024;

/// Why this process has no account decision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AccountError {
    /// The operator's file can't be trusted, read or understood.
    File(String),
    Selection(SelectionError),
}

impl fmt::Display for AccountError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(why) => write!(formatter, "~/{ACCOUNTS_FILE}: {why}"),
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
    let document = read_document(context)?;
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
    select(
        &document,
        &request,
        context.vendors,
        &directory_identity,
        &stored_route,
    )
    .map_err(AccountError::Selection)
}

/// The decision for this process, with `user_home` as the operator's home.
///
/// # Errors
///
/// As [`decide`].
pub fn account_decision(user_home: &Path) -> Result<AccountDecision, AccountError> {
    decide(AccountContext {
        vendors: &account_vendors(),
        user_home,
        variable: &|name| env::var_os(name),
    })
}

/// The decision for this process under its own `HOME`.
///
/// # Errors
///
/// As [`decide`], or when no home directory is known.
pub fn process_account_decision() -> Result<AccountDecision, AccountError> {
    account_decision(&process_home()?)
}

fn process_home() -> Result<PathBuf, AccountError> {
    env::var_os(env_names::HOME)
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .ok_or_else(no_home)
}

/// The host's configuration directory by the decision: its transcripts,
/// settings and usage are read there and nowhere else.
///
/// # Errors
///
/// As [`decide`], or when `HOME` is not set.
pub fn host_directory(
    variable: &dyn Fn(&str) -> Option<OsString>,
) -> Result<PathBuf, AccountError> {
    let user_home = variable(env_names::HOME)
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .ok_or_else(no_home)?;
    let vendors = account_vendors();
    let decision = decide(AccountContext {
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
    AccountError::File("HOME is not set".to_owned())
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
    if decision.is_managed() {
        return None;
    }
    account_vendor(program)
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
    let decision = decision.as_ref().map_err(ToString::to_string)?;
    let vendor = account_vendor(program);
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
                set: nested_environment(request),
                ..PreparedLaunch::default()
            });
        }
        _ => return Ok(PreparedLaunch::default()),
    };
    let vendors = account_vendors();
    let Ok(user_home) = process_home() else {
        return Ok(PreparedLaunch::default());
    };
    prepare_vendor(
        AccountContext {
            vendors: &vendors,
            user_home: &user_home,
            variable: &|name| env::var_os(name),
        },
        account_vendor(program),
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
    let decision = decide(context).map_err(|error| error.to_string())?;
    let mut launch = PreparedLaunch::default();
    if vendor.role() == AccountRole::Host
        && let (Some(name), Some(setting)) = (vendor.home_variable(), &decision.host_setting)
    {
        launch.set.push((name, setting.clone()));
    }
    let Some(home) = decision.managed_home(vendor.key()) else {
        return if decision.is_managed() {
            Err(omitted(vendor))
        } else {
            Ok(launch)
        };
    };
    if vendor.role() == AccountRole::External {
        check_home(vendor, home)?;
    }
    check_settings(vendor, home, arguments, working_directory)?;
    let environment = managed_launch(context.vendors, vendor, home, context.user_home, arguments)
        .map_err(|argument| {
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
    if vendor.role() == AccountRole::External
        && let Some(name) = vendor.home_variable()
        && let Some(private) = given(name)
    {
        let same = |home: &Path| {
            vendor
                .credential_file(home)
                .and_then(|file| fs::canonicalize(file).ok())
        };
        if same(Path::new(&private)).is_none() || same(Path::new(&private)) != same(home) {
            return Err(format!(
                "{name} given to {} holds another login than this account's",
                vendor.display_name()
            ));
        }
        launch.set.retain(|(set, _)| *set != name);
    }
    if let Some(subcommand) = vendor.launcher_subcommand() {
        launch.skip_first_argument = arguments.first().is_some_and(|first| first == subcommand);
        launch.executable =
            Some(find_executable(vendor, context).ok_or_else(|| {
                format!("{} is not installed on this PATH", vendor.display_name())
            })?);
    }
    launch.capability = vendor.capability();
    Ok(launch)
}

/// The variables that carry the decision into a nested larch command, which
/// starts from a cleared environment.
fn nested_environment(request: &ProcessRequest) -> Vec<(&'static str, OsString)> {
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
    // Name the entry, so that a child that loses a setting refuses to run
    // instead of selecting another account.
    if let Ok(decision) = process_account_decision()
        && let Some(label) = decision.label
    {
        set.retain(|(name, _)| *name != LARCH_ACCOUNT_ENV);
        set.push((LARCH_ACCOUNT_ENV, label.into()));
    }
    set
}

fn find_executable(vendor: &dyn AccountVendor, context: AccountContext<'_>) -> Option<PathBuf> {
    let path = (context.variable)(ChildEnvironment::Path.name()).unwrap_or_default();
    find_on_path(vendor, &path)
}

fn find_on_path(vendor: &dyn AccountVendor, path: &OsStr) -> Option<PathBuf> {
    vendor.executables().iter().find_map(|name| {
        env::split_paths(path)
            .filter(|directory| directory.is_absolute())
            .map(|directory| directory.join(name))
            .find(|file| is_executable(file))
    })
}

/// Refuse a managed home that isn't there, is open to others or holds no
/// login of the kind larch manages.
fn check_home(vendor: &dyn AccountVendor, home: &Path) -> Result<(), String> {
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

/// Refuse a launch whose settings sign in by something else than the selected
/// login. The operator's settings are never changed or switched off.
fn check_settings(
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
    let read = |path: &Path| match File::open(path) {
        Ok(file) => read_bounded(file, CREDENTIAL_LIMIT)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(Some)
            .ok_or_else(|| format!("a {name} settings file can't be read")),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(_) => Err(format!("a {name} settings file can't be read")),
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
    let Some(option) = vendor.settings_argument() else {
        return Ok(());
    };
    let mut arguments = arguments.iter().map(|argument| argument.to_string_lossy());
    while let Some(argument) = arguments.next() {
        if argument == "--" {
            break;
        }
        let value = if argument == option {
            arguments.next()
        } else {
            argument
                .strip_prefix(option)
                .and_then(|rest| rest.strip_prefix('='))
                .map(|value| value.to_owned().into())
        };
        let Some(value) = value else { continue };
        if value.trim_start().starts_with('{') {
            check(option, &value)?;
        } else if let Some(text) = read(&working_directory.join(&*value))? {
            check(option, &text)?;
        }
    }
    Ok(())
}

/// How a home's stored credential signs in. Its bytes go no further.
fn stored_route(vendor: &dyn AccountVendor, home: &Path) -> AccountRoute {
    vendor
        .credential_file(home)
        .and_then(|file| read_bounded(File::open(file).ok()?, CREDENTIAL_LIMIT).ok())
        .map_or(AccountRoute::Unknown, |bytes| vendor.stored_route(&bytes))
}

fn read_bounded(file: File, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limit {
        return Err(io::Error::other("the file is too large"));
    }
    Ok(bytes)
}

fn directory_identity(path: &Path) -> Option<DirectoryIdentity> {
    use std::os::unix::fs::MetadataExt as _;
    fs::metadata(path)
        .ok()
        .filter(fs::Metadata::is_dir)
        .map(|metadata| (metadata.dev(), metadata.ino()))
}

/// Read the operator's file once, from a handle whose owner and mode were
/// checked, so that what was checked is what is read.
fn read_document(context: AccountContext<'_>) -> Result<AccountsDocument, AccountError> {
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    let refuse = |why: &str| AccountError::File(why.to_owned());
    let path = context.user_home.join(ACCOUNTS_FILE);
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
                Ok(AccountsDocument::default())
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
    let source = String::from_utf8(bytes).map_err(|_| refuse("the file is not UTF-8"))?;
    parse_accounts(&source, context.user_home, context.vendors).map_err(|faults| {
        AccountError::File(
            faults
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; "),
        )
    })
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
/// That is the account, its credential's state, the executable, and the last
/// failure to sign in. Any
/// change gives another name, so no earlier verdict is found. Empty when
/// nothing is there to tell apart.
#[must_use]
pub fn evidence_scope(
    decision: &Result<AccountDecision, AccountError>,
    program: VendorProgram,
    path_env: Option<&str>,
) -> String {
    let vendor = account_vendor(program);
    let home = decided_home(decision, vendor);
    let executable = find_on_path(vendor, path_env.unwrap_or_default().as_ref())
        .and_then(|file| executable_identity(&file).ok());
    let credential = home
        .as_ref()
        .and_then(|home| vendor.credential_file(home))
        .and_then(|file| executable_identity(&file).ok());
    let failure =
        failure_mark(vendor, home.as_deref()).and_then(|(_, file)| executable_identity(&file).ok());
    if executable.is_none() && credential.is_none() && failure.is_none() {
        return String::new();
    }
    let route = decision.as_ref().ok().and_then(|decision| {
        decision
            .vendor(vendor.key())
            .map(|account| account.route.as_str())
    });
    let evidence = format!("{home:?} {route:?} {credential:?} {executable:?} {failure:?}");
    short_hash(&evidence)
}

fn decided_home(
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

/// The private record of the executables whose credential store was proved.
#[derive(Debug)]
pub struct StoreRecord {
    root: TemporaryRoot,
    path: PathBuf,
}

impl StoreRecord {
    /// The record of this user's `vendor` executable.
    ///
    /// # Errors
    ///
    /// Returns when the temporary root is unsafe.
    pub fn open(vendor: &str) -> Result<Self, PathSafetyError> {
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
