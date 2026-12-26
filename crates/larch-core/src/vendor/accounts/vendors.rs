//! The account adapters of the vendors larch ships with.

use super::{
    AccountCapability, AccountIdentity, AccountInspection, AccountReading, AccountRole,
    AccountRoute, AccountVendor, CLAUDE_CONFIG_DIR_ENV, Operator, OptionSettings,
};
use crate::config::env;
use serde_json::Value;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

const INSPECTION_TIMEOUT: Duration = Duration::from_secs(20);

/// The variable that makes Cursor keep its login in its home.
pub const CURSOR_CREDENTIAL_STORE_ENV: &str = "AGENT_CLI_CREDENTIAL_STORE";
/// Its value for the file store.
pub const CURSOR_FILE_STORE: &str = "file";

/// Claude Code, which larch runs under.
#[derive(Debug)]
pub struct ClaudeAccounts;
/// Codex.
#[derive(Debug)]
pub struct CodexAccounts;
/// Cursor's agent.
#[derive(Debug)]
pub struct CursorAccounts;

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)?
        .as_str()
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

/// A vendor's identifier, which some report as a number.
fn identifier(value: &Value, key: &str) -> Option<String> {
    text(value, key).or_else(|| value.get(key)?.as_i64().map(|number| number.to_string()))
}

impl AccountVendor for ClaudeAccounts {
    fn key(&self) -> &'static str {
        "claude"
    }

    fn display_name(&self) -> &'static str {
        "Claude"
    }

    fn role(&self) -> AccountRole {
        AccountRole::Host
    }

    fn executables(&self) -> &'static [&'static str] {
        &["claude"]
    }

    fn home_variable(&self) -> Option<&'static str> {
        Some(CLAUDE_CONFIG_DIR_ENV)
    }

    fn default_home(&self, user_home: &Path) -> PathBuf {
        user_home.join(".claude")
    }

    fn credential_file(&self, _home: &Path) -> Option<PathBuf> {
        // macOS keeps this login in the Keychain, so a file proves nothing.
        None
    }

    fn stored_route(&self, _credential: &[u8]) -> AccountRoute {
        AccountRoute::Unknown
    }

    fn metered(&self, _route: AccountRoute) -> bool {
        // larch prices every Claude call at list prices.
        true
    }

    fn excluded_environment(&self) -> &'static [&'static str] {
        &[
            env::ANTHROPIC_API_KEY,
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_AWS_API_KEY",
            "CLAUDE_CODE_OAUTH_REFRESH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_ANTHROPIC_AWS",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_FOUNDRY",
            "CLAUDE_CODE_USE_VERTEX",
        ]
    }

    fn key_variables(&self) -> &'static [&'static str] {
        &[env::ANTHROPIC_API_KEY]
    }

    fn refused_arguments(&self) -> &'static [&'static str] {
        &[]
    }

    fn settings_files(&self, home: &Path, directories: &[&Path]) -> Vec<PathBuf> {
        let mut files = vec![
            home.join("settings.json"),
            home.join("remote-settings.json"),
            PathBuf::from("/Library/Application Support/ClaudeCode/managed-settings.json"),
            PathBuf::from("/etc/claude-code/managed-settings.json"),
        ];
        files.extend(directories.iter().flat_map(|directory| {
            let project = directory.join(".claude");
            [
                project.join("settings.json"),
                project.join("settings.local.json"),
            ]
        }));
        files
    }

    fn settings_options(&self) -> &'static [&'static str] {
        &["--settings"]
    }

    fn option_settings(&self, _option: &str, arg: &str, _home: &Path) -> OptionSettings {
        if arg.trim_start().starts_with('{') {
            OptionSettings::Text(arg.to_owned())
        } else {
            OptionSettings::File(PathBuf::from(arg))
        }
    }

    fn installation_commands(&self) -> &'static [&'static str] {
        &["plugin"]
    }

    fn competing_setting(&self, settings: &str) -> Result<Option<String>, String> {
        let settings: Value =
            serde_json::from_str(settings).map_err(|_| "it is not valid JSON".to_owned())?;
        let given = |value: &Value| match value {
            Value::Null | Value::Bool(false) => false,
            Value::String(text) => !text.trim().is_empty(),
            _ => true,
        };
        if settings.get("apiKeyHelper").is_some_and(given) {
            return Ok(Some("apiKeyHelper".to_owned()));
        }
        Ok(settings.get("env").and_then(|variables| {
            self.excluded_environment()
                .iter()
                .find(|name| variables.get(**name).is_some_and(given))
                .map(|name| format!("env.{name}"))
        }))
    }

    fn managed_environment(
        &self,
        _home: &Path,
        _operator: Operator<'_>,
    ) -> Vec<(&'static str, OsString)> {
        // The caller sets the directory as the session spells it.
        Vec::new()
    }

    fn inspection(&self) -> AccountInspection {
        AccountInspection {
            arguments: vec!["auth", "status", "--json"],
            stdin: "",
            stdin_open: Duration::ZERO,
            timeout: INSPECTION_TIMEOUT,
        }
    }

    fn read_inspection(&self, stdout: &str) -> AccountReading {
        let Ok(answer) = serde_json::from_str::<Value>(stdout) else {
            return AccountReading::unread();
        };
        let signed_in = answer.get("loggedIn").and_then(Value::as_bool);
        if signed_in != Some(true) {
            return AccountReading {
                signed_in,
                ..AccountReading::unread()
            };
        }
        let first_party = text(&answer, "apiProvider").as_deref() == Some("firstParty");
        let route = match text(&answer, "authMethod").as_deref() {
            Some("claude.ai") if first_party => AccountRoute::Login,
            Some("api_key" | "api_key_helper") => AccountRoute::ApiKey,
            _ => AccountRoute::Unknown,
        };
        AccountReading {
            signed_in,
            route,
            identity: text(&answer, "email").map(|user| AccountIdentity {
                shown: Some(user.clone()),
                user,
                workspace: text(&answer, "orgId"),
            }),
            login_expires_at: text(&answer, "loginExpiresAt")
                .and_then(|at| crate::timestamp::parse_rfc3339(&at))
                .and_then(|at| u64::try_from(at.as_second()).ok()),
        }
    }
}

impl AccountVendor for CodexAccounts {
    fn key(&self) -> &'static str {
        "codex"
    }

    fn display_name(&self) -> &'static str {
        "Codex"
    }

    fn role(&self) -> AccountRole {
        AccountRole::External
    }

    fn executables(&self) -> &'static [&'static str] {
        &["codex"]
    }

    fn home_variable(&self) -> Option<&'static str> {
        Some(env::CODEX_HOME)
    }

    fn default_home(&self, user_home: &Path) -> PathBuf {
        user_home.join(".codex")
    }

    fn credential_file(&self, home: &Path) -> Option<PathBuf> {
        Some(home.join("auth.json"))
    }

    fn stored_route(&self, credential: &[u8]) -> AccountRoute {
        let Ok(stored) = serde_json::from_slice::<Value>(credential) else {
            return AccountRoute::Unknown;
        };
        let tokens = stored
            .get("tokens")
            .is_some_and(|tokens| text(tokens, "refresh_token").is_some());
        match text(&stored, "auth_mode").as_deref() {
            Some("apikey") => AccountRoute::ApiKey,
            // Older files carry no mode; Codex prefers their key.
            None if text(&stored, env::OPENAI_API_KEY).is_some() => AccountRoute::ApiKey,
            Some("chatgpt") | None if tokens => AccountRoute::Login,
            _ => AccountRoute::Unknown,
        }
    }

    fn excluded_environment(&self) -> &'static [&'static str] {
        &[
            env::OPENAI_API_KEY,
            "CODEX_API_KEY",
            "CODEX_ACCESS_TOKEN",
            "OPENAI_BASE_URL",
        ]
    }

    fn key_variables(&self) -> &'static [&'static str] {
        &[env::OPENAI_API_KEY]
    }

    fn refused_arguments(&self) -> &'static [&'static str] {
        &["--oss", "--local-provider"]
    }

    fn settings_files(&self, home: &Path, _directories: &[&Path]) -> Vec<PathBuf> {
        // Codex takes no provider and no credential store from a project.
        vec![
            home.join("config.toml"),
            PathBuf::from("/etc/codex/config.toml"),
            PathBuf::from("/etc/codex/managed_config.toml"),
        ]
    }

    fn settings_options(&self) -> &'static [&'static str] {
        &["--config", "-c", "--profile", "-p"]
    }

    fn option_settings(&self, option: &str, arg: &str, home: &Path) -> OptionSettings {
        if matches!(option, "--profile" | "-p") {
            return OptionSettings::File(home.join(format!("{arg}.config.toml")));
        }
        // As Codex reads it: a dotted key, then TOML, or else a plain text.
        let (key, given) = arg.split_once('=').unwrap_or((arg, ""));
        let setting = format!("{}={given}", key.trim());
        OptionSettings::Text(if setting.parse::<toml::Table>().is_ok() {
            setting
        } else {
            format!("{}={}", key.trim(), serde_json::Value::from(given.trim()))
        })
    }

    fn competing_setting(&self, settings: &str) -> Result<Option<String>, String> {
        let settings: toml::Table = settings
            .parse()
            .map_err(|_| "it is not valid TOML".to_owned())?;
        let profiles = settings.get("profiles").and_then(toml::Value::as_table);
        let in_profile = profiles
            .into_iter()
            .flat_map(toml::Table::values)
            .filter_map(|profile| codex_competing(profile.as_table()?))
            .map(|setting| format!("a profile's {setting}"))
            .next();
        Ok(codex_competing(&settings).map(str::to_owned).or(in_profile))
    }

    fn managed_environment(
        &self,
        home: &Path,
        _operator: Operator<'_>,
    ) -> Vec<(&'static str, OsString)> {
        vec![(env::CODEX_HOME, home.as_os_str().to_owned())]
    }

    fn inspection(&self) -> AccountInspection {
        AccountInspection {
            arguments: vec!["app-server"],
            stdin: concat!(
                r#"{"id":0,"method":"initialize","params":{"clientInfo":{"name":"larch","title":null,"version":"0"}}}"#,
                "\n",
                r#"{"method":"initialized"}"#,
                "\n",
                r#"{"id":1,"method":"account/read","params":{"refreshToken":false}}"#,
                "\n",
            ),
            // The server answers in well under a second, and drops what it
            // has not answered when its input ends.
            stdin_open: Duration::from_secs(3),
            timeout: INSPECTION_TIMEOUT,
        }
    }

    fn read_inspection(&self, stdout: &str) -> AccountReading {
        let answer = stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|message| message.get("id").and_then(Value::as_i64) == Some(1));
        let Some(result) = answer.as_ref().and_then(|answer| answer.get("result")) else {
            return AccountReading::unread();
        };
        let Some(account) = result.get("account") else {
            return AccountReading::unread();
        };
        if account.is_null() {
            return AccountReading::signed_out();
        }
        let route = match text(account, "type").as_deref() {
            Some("chatgpt") => AccountRoute::Login,
            Some("apiKey") => AccountRoute::ApiKey,
            _ => AccountRoute::Unknown,
        };
        AccountReading {
            signed_in: Some(true),
            route,
            identity: text(result, "userId")
                .or_else(|| text(account, "email"))
                .map(|user| AccountIdentity {
                    user,
                    shown: text(account, "email"),
                    workspace: result
                        .get("workspaceRouting")
                        .and_then(|routing| text(routing, "chatgptAccountId"))
                        .or_else(|| text(account, "workspaceName")),
                }),
            login_expires_at: None,
        }
    }
}

impl AccountVendor for CursorAccounts {
    fn key(&self) -> &'static str {
        "cursor"
    }

    fn display_name(&self) -> &'static str {
        "Cursor"
    }

    fn role(&self) -> AccountRole {
        AccountRole::External
    }

    fn executables(&self) -> &'static [&'static str] {
        &["cursor-agent", "agent"]
    }

    fn launcher(&self) -> Option<(&'static str, &'static str)> {
        // `cursor agent` looks for the agent under `HOME`, which a managed
        // launch changes.
        Some(("cursor", "agent"))
    }

    fn needs_private_home(&self) -> bool {
        true
    }

    fn home_variable(&self) -> Option<&'static str> {
        None
    }

    fn default_home(&self, user_home: &Path) -> PathBuf {
        user_home.to_path_buf()
    }

    fn credential_file(&self, home: &Path) -> Option<PathBuf> {
        Some(home.join(".cursor/auth.json"))
    }

    fn stored_route(&self, credential: &[u8]) -> AccountRoute {
        let Ok(stored) = serde_json::from_slice::<Value>(credential) else {
            return AccountRoute::Unknown;
        };
        if text(&stored, "apiKey").is_some() {
            AccountRoute::ApiKey
        } else if text(&stored, "refreshToken").is_some() {
            AccountRoute::Login
        } else {
            AccountRoute::Unknown
        }
    }

    fn metered(&self, _route: AccountRoute) -> bool {
        // Cursor accounts for a key's use in its plan, as for a login's.
        false
    }

    fn excluded_environment(&self) -> &'static [&'static str] {
        &[
            env::CURSOR_API_KEY,
            "GROK_BUILD_API_KEY",
            "CURSOR_AUTH_TOKEN",
            "CURSOR_API_KEY_FILE",
            "CURSOR_AUTH_TOKEN_FILE",
            "CURSOR_API_ENDPOINT",
        ]
    }

    fn key_variables(&self) -> &'static [&'static str] {
        &[env::CURSOR_API_KEY]
    }

    fn refused_arguments(&self) -> &'static [&'static str] {
        // A header can carry a credential too.
        &[
            "--api-key",
            "--auth-token",
            "--endpoint",
            "-e",
            "--header",
            "-H",
        ]
    }

    fn managed_environment(
        &self,
        home: &Path,
        operator: Operator<'_>,
    ) -> Vec<(&'static str, OsString)> {
        let exported = |name: &str| (operator.variable)(name).filter(|value| !value.is_empty());
        let settings = exported(env::XDG_CONFIG_HOME)
            .map(PathBuf::from)
            .filter(|directory| directory.is_absolute())
            .unwrap_or_else(|| operator.home.join(".config"));
        let git = exported("GIT_CONFIG_GLOBAL").unwrap_or_else(|| {
            let ordinary = operator.home.join(".gitconfig");
            let other = settings.join("git/config");
            if !(operator.is_file)(&ordinary) && (operator.is_file)(&other) {
                other
            } else {
                ordinary
            }
            .into_os_string()
        });
        let forge =
            exported(env::GH_CONFIG_DIR).unwrap_or_else(|| settings.join("gh").into_os_string());
        vec![
            (env::HOME, home.as_os_str().to_owned()),
            (CURSOR_CREDENTIAL_STORE_ENV, CURSOR_FILE_STORE.into()),
            // The child's home is not the operator's, so name what Git and
            // the forge's CLI read there.
            ("GIT_CONFIG_GLOBAL", git),
            (env::GH_CONFIG_DIR, forge),
        ]
    }

    fn inspection(&self) -> AccountInspection {
        AccountInspection {
            arguments: vec!["status", "--format", "json"],
            stdin: "",
            stdin_open: Duration::ZERO,
            timeout: INSPECTION_TIMEOUT,
        }
    }

    fn read_inspection(&self, stdout: &str) -> AccountReading {
        let Ok(answer) = serde_json::from_str::<Value>(stdout) else {
            return AccountReading::unread();
        };
        let signed_in = answer.get("isAuthenticated").and_then(Value::as_bool);
        let info = answer.get("userInfo");
        AccountReading {
            signed_in,
            route: if signed_in == Some(true) {
                AccountRoute::Login
            } else {
                AccountRoute::Unknown
            },
            identity: info.and_then(|info| {
                Some(AccountIdentity {
                    user: identifier(info, "userId").or_else(|| text(info, "email"))?,
                    workspace: identifier(info, "teamId"),
                    shown: text(info, "email"),
                })
            }),
            login_expires_at: None,
        }
    }

    fn capability(&self) -> Option<AccountCapability> {
        // An unsigned token no service accepts: `{"alg":"none"}`, then
        // `{"sub":"larch-store-check","exp":4102444800}`.
        let token = concat!(
            "eyJhbGciOiJub25lIn0",
            ".eyJzdWIiOiJsYXJjaC1zdG9yZS1jaGVjayIsImV4cCI6NDEwMjQ0NDgwMH0",
            ".x"
        );
        Some(AccountCapability {
            sample_path: ".cursor/auth.json",
            sample: format!(r#"{{"accessToken":"{token}","refreshToken":"{token}"}}"#),
            // A closed local port, so that the check reaches no service.
            arguments: vec!["-e", "http://127.0.0.1:9", "status", "--format", "json"],
            version_arguments: vec!["--version"],
            timeout: INSPECTION_TIMEOUT,
        })
    }
}

/// The settings by which one table of Codex's configuration signs in by
/// something else than the login in its home's file, or sends it elsewhere;
/// each with the one value that doesn't.
const CODEX_SIGN_IN: [(&str, &str); 5] = [
    ("model_provider", "openai"),
    ("cli_auth_credentials_store", "file"),
    ("forced_login_method", "chatgpt"),
    ("openai_base_url", ""),
    ("chatgpt_base_url", ""),
];

fn codex_competing(table: &toml::Table) -> Option<&'static str> {
    CODEX_SIGN_IN.iter().find_map(|(name, own)| {
        let value = table.get(*name)?;
        (value.as_str() != Some(own)).then_some(*name)
    })
}

#[cfg(test)]
mod tests {
    use super::{
        super::{AccountRoute, AccountVendor},
        ClaudeAccounts, CodexAccounts, CursorAccounts,
    };

    #[test]
    fn claude_says_who_is_signed_in_and_how() {
        let read = |text: &str| ClaudeAccounts.read_inspection(text);
        let login = read(
            r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","email":"a@b.c","orgId":"o"}"#,
        );
        assert_eq!(login.route, AccountRoute::Login);
        let identity = login.identity.expect("identity");
        assert_eq!(
            (identity.user.as_str(), identity.workspace.as_deref()),
            ("a@b.c", Some("o"))
        );
        let helper =
            r#"{"loggedIn":true,"authMethod":"api_key_helper","apiProvider":"firstParty"}"#;
        assert_eq!(read(helper).route, AccountRoute::ApiKey);
        let provider = r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"bedrock"}"#;
        assert_eq!(read(provider).route, AccountRoute::Unknown);
        assert_eq!(read(r#"{"loggedIn":false}"#).signed_in, Some(false));
        assert_eq!(read("Error").signed_in, None);
    }

    #[test]
    fn claude_settings_that_sign_in_otherwise_are_named() {
        let competing = |text: &str| ClaudeAccounts.competing_setting(text);
        for (settings, name) in [
            (r#"{"model":"opus","env":{"EDITOR":"vi"}}"#, None),
            (r#"{"apiKeyHelper":""}"#, None),
            (r#"{"apiKeyHelper":"key.sh"}"#, Some("apiKeyHelper")),
            (
                r#"{"env":{"CLAUDE_CODE_USE_BEDROCK":"1"}}"#,
                Some("env.CLAUDE_CODE_USE_BEDROCK"),
            ),
        ] {
            assert_eq!(competing(settings).expect("settings").as_deref(), name);
        }
        competing("{").expect_err("damaged");
    }

    #[test]
    fn codex_settings_that_sign_in_otherwise_are_named() {
        let competing = |text: &str| CodexAccounts.competing_setting(text).expect("settings");
        assert_eq!(competing("model = \"m\"\n[model_providers.proxy]\n"), None);
        assert_eq!(competing("model_provider = \"openai\"\n"), None);
        assert_eq!(competing("cli_auth_credentials_store = \"file\"\n"), None);
        for (text, name) in [
            ("model_provider = \"proxy\"\n", "model_provider"),
            (
                "cli_auth_credentials_store = \"auto\"\n",
                "cli_auth_credentials_store",
            ),
            (
                "[profiles.mine]\nmodel_provider = \"proxy\"\n",
                "a profile's model_provider",
            ),
            ("openai_base_url = \"http://x\"\n", "openai_base_url"),
        ] {
            assert_eq!(competing(text).as_deref(), Some(name));
        }
        CodexAccounts.competing_setting("a =").expect_err("damaged");
        let option = |value: &str| {
            let home = std::path::Path::new("/home");
            match CodexAccounts.option_settings("-c", value, home) {
                super::OptionSettings::Text(text) => competing(&text),
                super::OptionSettings::File(_) => panic!("a file"),
            }
        };
        assert_eq!(option("model_reasoning_effort=\"high\""), None);
        assert_eq!(option("sandbox_mode=read-only"), None);
        for value in ["model_provider=\"proxy\"", "model_provider = proxy"] {
            assert_eq!(option(value).as_deref(), Some("model_provider"));
        }
        assert_eq!(
            option("profiles.mine.cli_auth_credentials_store=keyring").as_deref(),
            Some("a profile's cli_auth_credentials_store")
        );
    }

    #[test]
    fn codex_workspaces_of_one_user_differ() {
        let read = |workspace: &str| {
            CodexAccounts.read_inspection(&format!(
                "{}\n{}\nnot json\n{{\"id\":1,\"result\":{{\"account\":{{\"type\":\"chatgpt\",\"email\":\"a@b.c\"}},\"userId\":\"u\",\"workspaceRouting\":{{\"chatgptAccountId\":\"{workspace}\"}}}}}}\n",
                r#"{"id":0,"result":{}}"#, r#"{"method":"account/updated","params":{}}"#,
            ))
        };
        assert_eq!(read("one").route, AccountRoute::Login);
        assert!(read("one").identity.is_some());
        assert_ne!(read("one").identity, read("two").identity);
        let out = CodexAccounts.read_inspection(r#"{"id":1,"result":{"account":null}}"#);
        assert_eq!(out.signed_in, Some(false));
        assert_eq!(CodexAccounts.read_inspection("").signed_in, None);
    }

    #[test]
    fn stored_credentials_show_how_they_sign_in() {
        let codex = |text: &str| CodexAccounts.stored_route(text.as_bytes());
        assert_eq!(
            codex(
                r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{"refresh_token":"r"}}"#
            ),
            AccountRoute::Login
        );
        assert_eq!(codex(r#"{"auth_mode":"apikey"}"#), AccountRoute::ApiKey);
        assert_eq!(codex(r#"{"OPENAI_API_KEY":"k"}"#), AccountRoute::ApiKey);
        assert_eq!(codex("{}"), AccountRoute::Unknown);
        let cursor = |text: &str| CursorAccounts.stored_route(text.as_bytes());
        assert_eq!(cursor(r#"{"refreshToken":"r"}"#), AccountRoute::Login);
        assert_eq!(cursor(r#"{"apiKey":"k"}"#), AccountRoute::ApiKey);
    }

    #[test]
    fn cursor_reports_its_user_and_team() {
        let read = |text: &str| CursorAccounts.read_inspection(text);
        let signed_in = read(r#"{"isAuthenticated":true,"userInfo":{"userId":7,"teamId":9}}"#);
        let identity = signed_in.identity.expect("identity");
        assert_eq!(
            (identity.user.as_str(), identity.workspace.as_deref()),
            ("7", Some("9"))
        );
        assert_eq!(read(r#"{"isAuthenticated":true}"#).identity, None);
        assert_eq!(read(r#"{"isAuthenticated":false}"#).signed_in, Some(false));
    }
}
