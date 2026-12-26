//! The account adapters of the vendors larch ships with.

use super::{
    AccountCapability, AccountIdentity, AccountInspection, AccountReading, AccountRole,
    AccountRoute, AccountVendor, CLAUDE_CONFIG_DIR_ENV,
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
            "CLAUDE_CODE_OAUTH_TOKEN",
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

    fn managed_environment(
        &self,
        _home: &Path,
        _user_home: &Path,
    ) -> Vec<(&'static str, OsString)> {
        // The caller sets the directory as the session spells it.
        Vec::new()
    }

    fn inspection(&self) -> AccountInspection {
        AccountInspection {
            arguments: vec!["auth", "status", "--json"],
            stdin: "",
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
            Some("chatgpt") if tokens => AccountRoute::Login,
            Some("apikey") => AccountRoute::ApiKey,
            // Older files carry no mode; Codex prefers their key.
            None if text(&stored, env::OPENAI_API_KEY).is_some() => AccountRoute::ApiKey,
            None if tokens => AccountRoute::Login,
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
        &[
            "model_provider",
            "--config=model_provider",
            "-cmodel_provider",
        ]
    }

    fn managed_environment(&self, home: &Path, _user_home: &Path) -> Vec<(&'static str, OsString)> {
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
                    workspace: text(account, "workspaceName"),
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

    fn launcher_subcommand(&self) -> Option<&'static str> {
        // `cursor agent` looks for the agent under `HOME`, which a managed
        // launch changes.
        Some("agent")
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
        &["--api-key", "--auth-token", "--endpoint"]
    }

    fn managed_environment(&self, home: &Path, user_home: &Path) -> Vec<(&'static str, OsString)> {
        vec![
            (env::HOME, home.as_os_str().to_owned()),
            (CURSOR_CREDENTIAL_STORE_ENV, CURSOR_FILE_STORE.into()),
            // The child's home is not the operator's, so name what Git and
            // the forge's CLI read there.
            (
                "GIT_CONFIG_GLOBAL",
                user_home.join(".gitconfig").into_os_string(),
            ),
            (
                env::GH_CONFIG_DIR,
                user_home.join(".config/gh").into_os_string(),
            ),
        ]
    }

    fn inspection(&self) -> AccountInspection {
        AccountInspection {
            arguments: vec!["status", "--format", "json"],
            stdin: "",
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
            timeout: INSPECTION_TIMEOUT,
        })
    }
}
