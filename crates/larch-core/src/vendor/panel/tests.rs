#[cfg(test)]
mod panel_tests {
    use super::super::*;
    use crate::vendor::{
        CodexEnvAuth, VendorLaunchRequest, build_claude_panel_argv, build_codex_resume_argv,
        build_codex_session_argv, build_cursor_ask_resume_argv, build_cursor_create_chat_argv,
    };

    const THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";
    const CLAUDE_SESSION: &str = "4f1c2a3b-5d6e-4f70-8a9b-0c1d2e3f4a5b";

    fn request(auth: CodexEnvAuth) -> VendorLaunchRequest {
        VendorLaunchRequest {
            model_args: vec![
                "-m".to_owned(),
                "gpt-6.3-astra".to_owned(),
                "-c".to_owned(),
                "model_reasoning_effort=high".to_owned(),
            ],
            prompt_via_stdin: true,
            codex_env_auth: auth,
            ..VendorLaunchRequest::new("/w", "/o/last.txt", "review it")
        }
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    fn no_fast(argv: &[String]) {
        for token in argv {
            let lower = token.to_lowercase();
            assert!(
                !lower.contains("fast")
                    && !lower.contains("priority")
                    && !lower.contains("service_tier"),
                "{token}"
            );
        }
    }

    #[test]
    fn codex_first_call_and_resume_argv_are_exact() {
        let first = build_codex_session_argv(&request(CodexEnvAuth::Omit)).expect("argv");
        assert_eq!(
            first.arguments(),
            strings(&[
                "exec",
                "--sandbox",
                "read-only",
                "-C",
                "/w",
                "-m",
                "gpt-6.3-astra",
                "-c",
                "model_reasoning_effort=high",
                "--output-last-message",
                "/o/last.txt",
                "--json",
                "--",
                "-",
            ])
        );
        no_fast(first.arguments());
        let keyed = build_codex_session_argv(&request(CodexEnvAuth::Include)).expect("argv");
        assert!(
            keyed
                .arguments()
                .iter()
                .any(|t| t == "model_provider=\"openai-larch-env\"")
        );
        no_fast(keyed.arguments());
        let handle = VendorSessionHandle::create("codex", THREAD).expect("handle");
        let resume = build_codex_resume_argv(&handle, &request(CodexEnvAuth::Omit)).expect("argv");
        assert_eq!(
            resume.arguments(),
            strings(&[
                "exec",
                "resume",
                THREAD,
                "-m",
                "gpt-6.3-astra",
                "-c",
                "model_reasoning_effort=high",
                "-c",
                "sandbox_mode=\"read-only\"",
                "--output-last-message",
                "/o/last.txt",
                "--json",
                "-",
            ])
        );
        assert!(
            !resume
                .arguments()
                .iter()
                .any(|t| t == "--last" || t == "-C" || t == "--sandbox")
        );
    }

    #[test]
    fn cursor_create_chat_and_ask_resume_argv_are_exact() {
        assert_eq!(
            build_cursor_create_chat_argv().arguments(),
            strings(&["agent", "create-chat"])
        );
        let handle = VendorSessionHandle::create("cursor", "chat-123").expect("handle");
        let request = VendorLaunchRequest {
            model_args: strings(&["--model", "composer-2.5"]),
            ..VendorLaunchRequest::new("/w", "", "review it")
        };
        let argv = build_cursor_ask_resume_argv(&handle, &request).expect("argv");
        assert_eq!(
            argv.arguments(),
            strings(&[
                "agent",
                "-p",
                "--resume",
                "chat-123",
                "--mode",
                "ask",
                "--trust",
                "--output-format",
                "json",
                "--model",
                "composer-2.5",
                "--workspace",
                "/w",
                "review it",
            ])
        );
        no_fast(argv.arguments());
    }

    #[test]
    fn claude_panel_argv_is_exact_and_resumes() {
        let first = build_claude_panel_argv("claude-opus-5-5", "high", "/w", None).expect("argv");
        let base = [
            "-p",
            "--output-format",
            "json",
            "--model",
            "claude-opus-5-5",
            "--effort",
            "high",
            "--restricted",
            "--strict-mcp-config",
            "--tools",
            "Read,Grep,Glob",
            "--permission-mode",
            "dontAsk",
            "--add-dir",
            "/w",
        ];
        assert_eq!(first.arguments(), strings(&base));
        no_fast(first.arguments());
        let handle = VendorSessionHandle::create("claude", CLAUDE_SESSION).expect("handle");
        let resume =
            build_claude_panel_argv("claude-opus-5-5", "high", "/w", Some(&handle)).expect("argv");
        let mut expected = strings(&base);
        expected.extend(strings(&["--resume", CLAUDE_SESSION]));
        assert_eq!(resume.arguments(), expected);
        let no_effort = build_claude_panel_argv("claude-opus-5-5", "-", "/w", None).expect("argv");
        assert!(!no_effort.arguments().iter().any(|t| t == "--effort"));
        let cursor = VendorSessionHandle::create("cursor", "chat-1").expect("handle");
        assert!(build_claude_panel_argv("m", "-", "/w", Some(&cursor)).is_err());
    }

    #[test]
    fn claude_handles_are_uuids() {
        assert!(VendorSessionHandle::create("claude", CLAUDE_SESSION).is_ok());
        assert!(VendorSessionHandle::create("claude", "chat-1").is_err());
    }

    #[test]
    fn a_fast_model_and_a_foreign_session_are_refused() {
        assert_eq!(
            check_request(Cli::Cursor, "composer-2.5-fast", None),
            Err(RequestError::FastModel("composer-2.5-fast".to_owned()))
        );
        let codex = VendorSessionHandle::create("codex", THREAD).expect("handle");
        assert_eq!(
            check_request(Cli::Opus, "claude-opus-5-5", Some(&codex)),
            Err(RequestError::WrongSession)
        );
        assert!(check_request(Cli::Codex, "gpt-6.3-astra", Some(&codex)).is_ok());
    }

    #[test]
    fn billing_follows_the_cli() {
        assert_eq!(
            billing(Cli::Codex, crate::accounts::AccountRoute::ApiKey),
            Billing::Metered
        );
        assert_eq!(
            billing(Cli::Codex, crate::accounts::AccountRoute::Login),
            Billing::Subscription
        );
        assert_eq!(
            billing(Cli::Cursor, crate::accounts::AccountRoute::ApiKey),
            Billing::Subscription
        );
        assert_eq!(
            billing(Cli::Fable, crate::accounts::AccountRoute::Login),
            Billing::Metered
        );
    }

    #[test]
    fn codex_usage_sums_turns_with_each_input_token_in_one_kind() {
        let stream = format!(
            "{{\"type\":\"thread.started\",\"thread_id\":\"{THREAD}\"}}\n\
             not json\n\
             {{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":100,\"cached_input_tokens\":40,\"output_tokens\":30,\"reasoning_output_tokens\":10,\"cache_write_input_tokens\":5}}}}\n\
             {{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":50,\"output_tokens\":7}}}}\n"
        );
        assert_eq!(
            codex_usage(&stream),
            PanelUsage {
                input: 105,
                cache_read: 40,
                cache_write: 5,
                cache_write_1h: 0,
                output: 37,
                reasoning: 10,
            }
        );
        assert_eq!(codex_thread_id(&stream).as_deref(), Some(THREAD));
        let twice = format!(
            "{{\"type\":\"thread.started\",\"thread_id\":\"{THREAD}\"}}\n\
             {{\"type\":\"thread.started\",\"thread_id\":\"{THREAD}\"}}\n"
        );
        assert_eq!(codex_thread_id(&twice), None);
        assert_eq!(codex_thread_id(""), None);
    }

    #[test]
    fn cursor_and_claude_usage() {
        let cursor = parse_json_result(
            Cli::Cursor,
            r#"{"type":"result","subtype":"success","result":"ok","session_id":"chat-1","usage":{"inputTokens":9,"cacheReadTokens":8,"cacheWriteTokens":7,"outputTokens":6,"reasoningTokens":2}}"#,
        )
        .expect("result");
        assert_eq!(
            cursor.usage,
            PanelUsage {
                input: 9,
                cache_read: 8,
                cache_write: 7,
                cache_write_1h: 0,
                output: 6,
                reasoning: 2,
            }
        );
        assert!(!cursor.is_error);
        let claude = parse_json_result(
            Cli::Opus,
            r#"{"subtype":"success","is_error":false,"result":"ok","session_id":"s","usage":{"input_tokens":3,"cache_read_input_tokens":4,"cache_creation_input_tokens":5,"output_tokens":6,"cache_creation":{"ephemeral_1h_input_tokens":9}}}"#,
        )
        .expect("result");
        assert_eq!(claude.usage.cache_write, 5);
        assert_eq!(claude.usage.cache_write_1h, 5);
        assert_eq!(claude.usage.reasoning, 0);
        let bare = parse_json_result(Cli::Fable, r#"{"result":"x"}"#).expect("result");
        assert_eq!(bare.usage, PanelUsage::default());
        assert!(parse_json_result(Cli::Opus, "[1]").is_none());
        assert!(parse_json_result(Cli::Opus, "oops").is_none());
        assert!(
            parse_json_result(Cli::Opus, r#"{"is_error":true}"#)
                .expect("r")
                .is_error
        );
        assert!(
            parse_json_result(Cli::Opus, r#"{"subtype":"error_max_turns"}"#)
                .expect("r")
                .is_error
        );
    }

    #[test]
    fn a_resumed_codex_thread_counts_its_own_tokens() {
        let first = PanelUsage {
            input: 25_810,
            output: 5,
            ..PanelUsage::default()
        };
        let second = PanelUsage {
            input: 51_638,
            output: 10,
            ..PanelUsage::default()
        };
        let own = second.less_baseline(&first);
        assert_eq!(own.input, 25_828);
        assert_eq!(own.output, 5);
        let above = PanelUsage {
            output: 99,
            ..first
        };
        assert_eq!(second.less_baseline(&above).output, 0);
        assert!(second.fell_below(&above) && !second.fell_below(&first));
    }

    #[test]
    fn codex_error_text_reads_error_and_turn_failed_events() {
        let stream = [
            r#"{"type":"thread.started","thread_id":"0199a213-81c0-7800-8aa1-bbab2a035a53"}"#,
            r#"{"type":"item.completed","item":{"type":"error","message":"a config warning"}}"#,
            r#"{"type":"error","message":"HTTP 429 Too Many Requests"}"#,
            "not json",
            r#"{"type":"turn.failed","error":{"message":"exceeded retry limit"}}"#,
        ]
        .join("\n");
        assert_eq!(
            codex_error_text(&stream),
            "HTTP 429 Too Many Requests\nexceeded retry limit\n"
        );
        assert_eq!(
            codex_error_text(r#"{"type":"turn.completed","usage":{"input_tokens":1}}"#),
            ""
        );
    }

    #[test]
    fn session_checks() {
        assert_eq!(check_session(None, None), Some(Outcome::NoSession));
        assert_eq!(check_session(None, Some("a")), None);
        assert_eq!(
            check_session(Some("a"), Some("b")),
            Some(Outcome::OtherSession)
        );
        assert_eq!(check_session(Some("a"), Some("a")), None);
    }

    const RESUMED: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";

    fn ended<'a>(status: i32, resumed: bool, answer: &'a str, error_text: &'a str) -> CallEnd<'a> {
        CallEnd {
            status: Some(status),
            resumed: resumed.then_some(RESUMED),
            answer,
            error_text,
            seconds: "0.5",
            ..CallEnd::default()
        }
    }

    #[test]
    fn every_class_from_a_scripted_output() {
        assert_eq!(classify(&ended(0, false, "fine", "")), Outcome::Answered);
        let timed = CallEnd {
            timed_out: true,
            ..ended(1, true, "", "HTTP 429")
        };
        assert_eq!(classify(&timed).reason(), "timed out after 0.5s");
        assert_eq!(
            classify(&ended(1, false, "", "Error: Not logged in")),
            Outcome::NotLoggedIn
        );
        let limited = classify(&ended(1, true, "", "HTTP 429 Too Many Requests"));
        assert_eq!(limited, Outcome::RateLimited);
        assert!(!limited.starts_new_session());
        let lost = classify(&ended(
            1,
            true,
            "",
            "No conversation found with session ID: 4f1c2a3b",
        ));
        assert_eq!(lost, Outcome::SessionLost);
        assert!(lost.starts_new_session());
        assert_eq!(
            classify(&ended(1, true, "", "No session slots available")),
            Outcome::Capacity
        );
        assert_eq!(
            classify(&ended(2, true, "", "boom\nmore")),
            Outcome::Failed {
                status: Some(2),
                detail: "boom".to_owned(),
            }
        );
        let first = classify(&ended(1, false, "", ""));
        assert_eq!(first.reason(), "exit 1");
        assert!(!first.starts_new_session());
        let signalled = CallEnd {
            status: None,
            ..ended(0, false, "", "")
        };
        assert_eq!(classify(&signalled).reason(), "killed by a signal");
        let empty_answer = ended(0, true, "", "");
        assert_eq!(
            classify(&empty_answer),
            Outcome::Failed {
                status: Some(0),
                detail: NO_ANSWER_TEXT.to_owned(),
            }
        );
        assert!(!classify(&empty_answer).starts_new_session());
        let long = "x".repeat(300);
        let Outcome::Failed { detail, .. } = classify(&ended(1, false, "", &long)) else {
            panic!("failed expected");
        };
        assert_eq!(detail.len(), FAILED_DETAIL_CHARS);
        let error_result = CallEnd {
            error_result: true,
            ..ended(0, false, "partial", "")
        };
        assert!(matches!(classify(&error_result), Outcome::Failed { .. }));
        assert!(Outcome::NoSession.earns_retry());
        assert!(!Outcome::Stopped.earns_retry());
        assert!(!Outcome::Answered.earns_retry());
    }

    /// #9783: only the CLI's own error that names the session loses it.
    #[test]
    fn only_the_session_named_missing_is_lost() {
        // An empty answer or a transport error says nothing of the session.
        for (answer, error) in [
            ("", ""),
            ("", "stream disconnected before completion"),
            ("", "thread resume failed: host not found"),
            ("", "connection reset by peer"),
            ("", "thread 'main' panicked: configuration file not found"),
            ("", "resuming the session\nerror: host not found"),
            ("", "session\nnot found"),
            ("", "chat 'chat-123' not found"),
            ("", "thread 0199a213-81c0-7800-8aa1-000000000000 not found"),
            ("The chat not found error; no conversation found.", ""),
        ] {
            let kept = classify(&ended(1, true, answer, error));
            assert!(matches!(kept, Outcome::Failed { .. }), "{kept:?}");
            assert!(!kept.starts_new_session());
        }
        for error in [
            "chat not found",
            "Error: no such session",
            "thread not found: 0199a213-81c0-7800-8aa1-bbab2a035a53",
            "thread 0199a213-81c0-7800-8aa1-bbab2a035a53 not found",
            "no rollout found for thread id 0199a213-81c0-7800-8aa1-bbab2a035a53",
            "Session with ID \"0199a213-81c0-7800-8aa1-bbab2a035a53\" does not exist",
        ] {
            let lost = classify(&ended(1, true, "", error));
            assert_eq!(lost, Outcome::SessionLost, "{error}");
        }
        // A Cursor chat's id need be no UUID, and its case counts.
        for (error, is_lost) in [
            ("chat 'chat-123' not found", true),
            ("Chat chat-123 does not exist", true),
            ("chat 'chat-1234' not found", false),
            ("chat 'CHAT-123' not found", false),
            ("chat host not found", false),
        ] {
            let cursor = CallEnd {
                resumed: Some("chat-123"),
                ..ended(1, true, "", error)
            };
            assert_eq!(classify(&cursor).starts_new_session(), is_lost, "{error}");
        }
    }

    #[test]
    fn a_runner_error_is_failed_and_never_session_lost() {
        let not_run = CallEnd {
            status: None,
            runner_error: Some("cannot spawn external process: No such file or directory"),
            ..ended(0, true, "", "")
        };
        let outcome = classify(&not_run);
        assert_eq!(
            outcome,
            Outcome::RunnerError {
                detail: "cannot spawn external process: No such file or directory".to_owned(),
            }
        );
        assert_eq!(outcome.as_str(), "failed");
        assert!(!outcome.reason().contains("signal"), "{}", outcome.reason());
        assert!(outcome.earns_retry());
        assert!(!outcome.starts_new_session());
        // A named error the CLI printed before the runner failed still wins.
        let limited = CallEnd {
            runner_error: Some("cannot wait for external process"),
            ..ended(1, true, "", "HTTP 429")
        };
        assert_eq!(classify(&limited), Outcome::RateLimited);
    }

    /// #9785: a key goes only to the CLI that logs in by it, and an unusable
    /// Cursor key to none.
    #[test]
    fn a_process_gets_the_key_its_login_takes_or_none() {
        let given = |cursor: &str| {
            [
                (ChildEnvironment::TempDir, OsString::from("/t")),
                (ChildEnvironment::Shell, OsString::from("/bin/sh")),
                (ChildEnvironment::OpenAiApiKey, OsString::from("a-key")),
                (ChildEnvironment::CursorApiKey, OsString::from(cursor)),
            ]
        };
        for (cli, env_key, cursor, key) in [
            (Cli::Codex, true, "c-key", Some("OPENAI_API_KEY=a-key")),
            (Cli::Codex, false, "c-key", None),
            (Cli::Cursor, true, "c-key", Some("CURSOR_API_KEY=c-key")),
            (Cli::Cursor, true, " ", None),
            (Cli::Cursor, true, "c\nX=1", None),
            (Cli::Sonnet, true, "c-key", None),
            (Cli::Opus, true, "c-key", None),
            (Cli::Fable, true, "c-key", None),
        ] {
            let made = PanelEnvironment::new(cli, env_key, &given(cursor)).expect("environment");
            let had: Vec<_> = made
                .entries()
                .iter()
                .map(|(name, value)| format!("{}={}", name.name(), value.to_string_lossy()))
                .collect();
            let claude = matches!(cli, Cli::Sonnet | Cli::Opus | Cli::Fable);
            let want: Vec<_> = ["TMPDIR=/t"]
                .into_iter()
                .chain(claude.then_some("CLAUDE_CODE_PROMPT_CACHE_TTL=5m"))
                .chain(["NO_OPEN_BROWSER=1"])
                .chain(key)
                .collect();
            assert_eq!(had, want, "{cli:?} {cursor:?}");
        }
        let blank = [(ChildEnvironment::OpenAiApiKey, OsString::from(" "))];
        let refused = PanelEnvironment::new(Cli::Codex, true, &blank).err();
        assert_eq!(refused, Some(RequestError::MissingKey));
    }

    #[test]
    fn a_claude_reviewer_stores_its_prompt_for_as_long_as_the_user_chose() {
        let name = ChildEnvironment::ClaudeCodePromptCacheTtl;
        for (cli, chosen, lifetime) in [
            (Cli::Opus, "1h", Some("1h")),
            (Cli::Opus, "", Some("5m")),
            (Cli::Codex, "1h", None),
            (Cli::Cursor, "1h", None),
        ] {
            let given = [(name, OsString::from(chosen))];
            let made = PanelEnvironment::new(cli, false, &given).expect("environment");
            let had = made.entries().iter().find(|(key, _)| *key == name);
            assert_eq!(
                had.and_then(|(_, value)| value.to_str()),
                lifetime,
                "{cli:?}"
            );
        }
    }

    /// #9785: the key is replaced as it is and as JSON may write it.
    #[test]
    fn a_key_is_masked_json_escaped_or_not() {
        let key = r#"a.K/"\é"#;
        let given = [(ChildEnvironment::OpenAiApiKey, OsString::from(key))];
        let made = PanelEnvironment::new(Cli::Codex, true, &given).expect("environment");
        for text in [
            key,
            r#"a.K/\"\\é"#,
            r#"a.K\/\"\\\u00e9"#,
            r"\u0061\u002e\u004b\u002F\u0022\u005C\u00E9",
            r#"\\u0061.K\\/\\\"\\\\é"#,
        ] {
            assert_eq!(made.masked(&format!("<{text}>")), "<<REDACTED-TOKEN>>");
        }
        for text in [r#"aXK/"\é"#, r#"A.K/"\é"#, r"\u0041.K"] {
            assert_eq!(made.masked(text), text);
        }

        let given = [(
            ChildEnvironment::CursorApiKey,
            OsString::from("a\tb\u{8}\u{c}z"),
        )];
        let made = PanelEnvironment::new(Cli::Cursor, false, &given).expect("environment");
        for text in [
            "a\tb\u{8}\u{c}z",
            r"a\tb\b\fz",
            r"a\\tb\\b\\fz",
            r"a\u0009b\u0008\u000cz",
        ] {
            assert_eq!(made.masked(&format!("<{text}>")), "<<REDACTED-TOKEN>>");
        }
        assert_eq!(made.masked(r"atb\b\fz"), r"atb\b\fz");
    }

    #[test]
    fn a_codex_stream_reports_its_spending_or_does_not() {
        let turn = r#"{"type":"turn.completed","usage":{"input_tokens":0,"output_tokens":0}}"#;
        let started = r#"{"type":"turn.started"}"#;
        let item = r#"{"type":"item.completed","item":{"type":"agent_message"}}"#;
        let warning = r#"{"type":"item.completed","item":{"type":"error"}}"#;
        let failed = r#"{"type":"turn.failed","error":{"message":"x"}}"#;
        let bare = r#"{"type":"turn.completed"}"#;
        for (stream, spending) in [
            (vec![item, turn], Spending::Reported),
            (vec![turn, item], Spending::Unreported),
            (vec![item, failed], Spending::Unreported),
            (vec![item, bare], Spending::Unreported),
            (vec![warning, failed], Spending::NoneSeen),
            (vec![started, warning, failed], Spending::Started),
            (vec![started, item, turn], Spending::Reported),
            (vec![turn, started, failed], Spending::Unreported),
        ] {
            assert_eq!(codex_spending(&stream.join("\n")), spending, "{stream:?}");
        }
    }

    /// #9794: a usage with a counter missing or no whole number is not
    /// reported; explicit zeros are.
    #[test]
    fn a_usage_is_reported_only_with_whole_counters() {
        let codex = |usage: &str| {
            codex_spending(&format!(
                "{{\"type\":\"turn.completed\",\"usage\":{usage}}}"
            ))
        };
        for usage in [
            "{}",
            r#"{"input_tokens":5}"#,
            r#"{"input_tokens":5,"output_tokens":"1"}"#,
            r#"{"input_tokens":5,"output_tokens":1,"cached_input_tokens":1.5}"#,
            r#"{"input_tokens":5,"output_tokens":1,"reasoning_output_tokens":-1}"#,
        ] {
            assert_eq!(codex(usage), Spending::Unreported, "{usage}");
        }
        let seen = |cli, usage: &str| {
            parse_json_result(cli, &format!("{{\"result\":\"ok\",\"usage\":{usage}}}"))
                .expect("a result")
                .usage_seen
        };
        for (cli, usage, whole) in [
            (Cli::Opus, r#"{"input_tokens":0,"output_tokens":0}"#, true),
            (
                Cli::Opus,
                r#"{"input_tokens":1,"output_tokens":2,"service_tier":"standard","cache_creation":{"ephemeral_1h_input_tokens":0}}"#,
                true,
            ),
            (Cli::Opus, "{}", false),
            (
                Cli::Opus,
                r#"{"input_tokens":1,"output_tokens":"2"}"#,
                false,
            ),
            (
                Cli::Opus,
                r#"{"input_tokens":1,"output_tokens":2,"cache_creation":{"ephemeral_1h_input_tokens":"3"}}"#,
                false,
            ),
            (
                Cli::Opus,
                r#"{"input_tokens":1,"output_tokens":2,"cache_creation":{"ephemeral_5m_input_tokens":"bad"}}"#,
                false,
            ),
            (
                Cli::Opus,
                r#"{"input_tokens":1,"output_tokens":2,"cache_creation":{"ephemeral_1h_input_tokens":0,"ephemeral_5m_input_tokens":0}}"#,
                true,
            ),
            (Cli::Cursor, r#"{"inputTokens":0,"outputTokens":0}"#, true),
            (Cli::Cursor, r#"{"outputTokens":3}"#, false),
            (
                Cli::Cursor,
                r#"{"inputTokens":1,"outputTokens":3,"cacheReadTokens":"x"}"#,
                false,
            ),
        ] {
            assert_eq!(seen(cli, usage), whole, "{usage}");
        }
    }
}
