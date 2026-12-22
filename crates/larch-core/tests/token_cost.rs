//! Differential parity tests for the token cost model and pricing tables.
//!
//! Both fixtures are recorded output of the retired owner
//! (`larch.report.report_tokens_cost.token_cost_from_args`,
//! `render_cost_line_from_args`, `token_cost_argv`, and `price_run`) over
//! exactly the inputs stored beside them. They are reviewed contract records,
//! not outputs of a live reference program. Update them together only for an
//! intentional pricing-contract change.

use larch_core::{
    CLAUDE_OPUS_4_8_MODEL, CLAUDE_OPUS_MODEL, RATE_TABLE, TOKEN_VENDORS, TokenCostError, TokenCounts,
    TokenObservationKind, TokenObservations, TokenRunRecord, TokenVendor, aggregate_vendor_tokens,
    cursor_buckets_are_detailed, display_rates, exact_rate_row, price_counts, price_run,
    python_round, rate_row, render_cost_kv, render_cost_line, vendor_totals_from_report,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const ARGV_CASES: &str = include_str!("fixtures/token_cost/argv-cases.json");
const RECORD_CASES: &str = include_str!("fixtures/token_cost/record-cases.json");
const FLAGS: &str = include_str!("fixtures/token_cost/flags.json");

fn cases(body: &str) -> Vec<Value> {
    serde_json::from_str(body).expect("recorded Python cases parse")
}

fn text(case: &Value, key: &str) -> String {
    case[key]
        .as_str()
        .unwrap_or_else(|| panic!("case field {key} is a string"))
        .to_owned()
}

fn argv_of(case: &Value) -> Vec<String> {
    case["argv"]
        .as_array()
        .expect("argv is an array")
        .iter()
        .map(|item| item.as_str().expect("argv item is a string").to_owned())
        .collect()
}

fn env_of(case: &Value) -> BTreeMap<String, String> {
    case["env"]
        .as_object()
        .expect("env is an object")
        .iter()
        .map(|(name, value)| {
            (
                name.clone(),
                value.as_str().expect("env value is a string").to_owned(),
            )
        })
        .collect()
}

fn report_of(case: &Value) -> Map<String, Value> {
    case["report"]
        .as_object()
        .expect("report is an object")
        .clone()
}

fn record_from_report(report: Map<String, Value>, main_model: &str) -> TokenRunRecord {
    TokenRunRecord {
        number: 8087,
        title: "fixture".to_owned(),
        url: String::new(),
        started_at: "2026-12-01T00:00:00Z".to_owned(),
        closed_at: "2026-12-01T01:00:00Z".to_owned(),
        claude: vendor_totals_from_report(&report, TokenVendor::Claude),
        codex: vendor_totals_from_report(&report, TokenVendor::Codex),
        cursor: vendor_totals_from_report(&report, TokenVendor::Cursor),
        claude_sub: vendor_totals_from_report(&report, TokenVendor::ClaudeSub),
        phase_rows: Vec::new(),
        raw_report: report,
        main_model: main_model.to_owned(),
    }
}

fn observations() -> TokenObservations {
    TokenObservations::default()
}

#[test]
fn every_recorded_flag_case_prices_exactly_like_the_python_owner() {
    for case in cases(ARGV_CASES) {
        let name = text(&case, "name");
        let argv = argv_of(&case);
        let env = env_of(&case);
        let (counts, claude_model) =
            TokenCounts::from_cost_argv(&argv).unwrap_or_else(|error| panic!("{name}: {error}"));
        let rates = display_rates(&env, &claude_model, &mut observations());
        let values = price_counts(&counts, &rates);
        assert_eq!(render_cost_kv(&values), text(&case, "kv"), "kv for {name}");
        assert_eq!(
            render_cost_line(&values),
            text(&case, "line"),
            "cost line for {name}"
        );
        let quiet = if counts.is_zero() {
            String::new()
        } else {
            render_cost_line(&values)
        };
        assert_eq!(quiet, text(&case, "quiet_line"), "quiet line for {name}");
    }
}

#[test]
fn every_recorded_run_report_prices_exactly_like_the_python_owner() {
    for case in cases(RECORD_CASES) {
        let name = text(&case, "name");
        let main_model = text(&case, "main_model");
        let record = record_from_report(report_of(&case), &main_model);
        let argv = argv_of(&case);
        let from_record = TokenCounts::from_run_record(&record, &mut observations());
        let from_argv = TokenCounts::from_cost_argv(&argv);
        if let Some(kv) = case["kv"].as_str() {
            let counts = from_record
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            let (argv_counts, argv_model) = from_argv
                .clone()
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(counts, argv_counts, "record counts match argv for {name}");
            assert_eq!(argv_model, main_model, "recorded model for {name}");
            let rates = display_rates(&BTreeMap::new(), &main_model, &mut observations());
            assert_eq!(
                render_cost_kv(&price_counts(&counts, &rates)),
                kv,
                "kv for {name}"
            );
        } else {
            assert!(
                matches!(from_record, Err(TokenCostError::NegativeCount(_lane))),
                "{name} refuses a negative bucket"
            );
            assert!(
                matches!(from_argv, Err(TokenCostError::InvalidCount(_raw))),
                "{name} refuses a negative count argument"
            );
        }
        let cost = price_run(&record, &BTreeMap::new(), &mut observations());
        let expected = &case["cost"];
        assert_eq!(
            json!({
                "claude_cost": cost.claude_cost,
                "codex_cost": cost.codex_cost,
                "cursor_cost": cost.cursor_cost,
                "cursor_composer_cost": cost.cursor_composer_cost,
                "cursor_grok_cost": cost.cursor_grok_cost,
                "claude_sub_cost": cost.claude_sub_cost,
                "total_cost": cost.total_cost,
                "priced_by_token_cost": cost.priced_by_token_cost,
            }),
            *expected,
            "run cost for {name}"
        );
    }
}

#[test]
fn an_unpriced_main_model_is_reported_and_still_costs_more_than_zero() {
    let mut sink = observations();
    let rates = display_rates(&BTreeMap::new(), "made-up-model-9", &mut sink);
    let opus = exact_rate_row(TokenVendor::Claude, CLAUDE_OPUS_MODEL).expect("opus row");
    assert!((rates.claude_input - opus.input).abs() < f64::EPSILON);
    assert!(rates.claude_input > 0.0);
    let reported: Vec<_> = sink
        .entries()
        .iter()
        .filter(|entry| entry.kind() == TokenObservationKind::UnpricedModel)
        .map(|entry| (entry.vendor().to_owned(), entry.detail().to_owned()))
        .collect();
    assert_eq!(
        reported,
        vec![("claude".to_owned(), "made-up-model-9".to_owned())]
    );
}

#[test]
fn an_unpriced_per_model_bucket_is_reported_for_every_lane() {
    let report = json!({
        "BUCKETS_codex": {"input": 10, "cached_input": 20, "output": 5},
        "BUCKETS_codex_by_model": {"gpt-9-unknown": {"input": 10, "cached_input": 20, "output": 5}},
        "BUCKETS_cursor": {"input": 10, "cache_read": 20, "output": 5},
        "BUCKETS_cursor_by_model": {"cursor-unknown": {"input": 10, "cache_read": 20, "output": 5}},
        "BUCKETS_claude_sub": {"input": 10, "cache_read": 20, "output": 5},
        "BUCKETS_claude_sub_by_model": {"glm-5.2": {"input": 10, "cache_read": 20, "output": 5}},
    });
    let record = record_from_report(
        report.as_object().expect("report object").clone(),
        CLAUDE_OPUS_4_8_MODEL,
    );
    let mut sink = observations();
    let counts = TokenCounts::from_run_record(&record, &mut sink).expect("counts");
    let mut reported: Vec<_> = sink
        .entries()
        .iter()
        .filter(|entry| entry.kind() == TokenObservationKind::UnpricedModel)
        .map(|entry| (entry.vendor().to_owned(), entry.detail().to_owned()))
        .collect();
    reported.sort();
    assert_eq!(
        reported,
        vec![
            ("claude_sub".to_owned(), "glm-5.2".to_owned()),
            ("codex".to_owned(), "gpt-9-unknown".to_owned()),
            ("cursor".to_owned(), "cursor-unknown".to_owned()),
        ]
    );
    // The substituted rows still price the tokens, so nothing is lost.
    assert_eq!(counts.codex.total(), 35);
    assert_eq!(counts.cursor.total(), 35);
    assert_eq!(counts.claude_sub.total(), 35);
}

/// A run of `model` as the main agent and as the only spawned Claude, with a
/// million tokens of every kind in each lane.
fn opus_run(model: &str) -> TokenRunRecord {
    let bucket = json!({
        "input": 1_000_000, "cache_read": 1_000_000, "cache_create_5m": 1_000_000,
        "cache_create_1h": 1_000_000, "output": 1_000_000,
    });
    let report = json!({
        "BUCKETS_claude": bucket,
        "BUCKETS_claude_sub": bucket,
        "BUCKETS_claude_sub_by_model": {model: bucket},
    });
    record_from_report(report.as_object().expect("report object").clone(), model)
}

#[test]
fn opus_5_6_prices_at_its_list_rates_and_is_the_default_claude_basis() {
    let row = exact_rate_row(TokenVendor::Claude, "claude-opus-5-6").expect("opus 5.6 row");
    assert_eq!(
        [
            row.input,
            row.cache_read,
            row.cache_create_5m,
            row.cache_create_1h,
            row.output
        ],
        [4.00, 0.20, 5.00, 8.00, 20.00]
    );
    assert_eq!(rate_row(TokenVendor::Claude, "", &mut observations()), row);
    let mut sink = observations();
    let cost = price_run(&opus_run("claude-opus-5-6"), &BTreeMap::new(), &mut sink);
    assert_eq!((cost.claude_cost, cost.claude_sub_cost), (37.20, 37.20));
    assert!(sink.entries().is_empty(), "{:?}", sink.entries());
}

#[test]
fn recorded_older_opus_usage_keeps_its_own_rates() {
    for (model, dollars) in [
        ("claude-opus-4-8", 46.75),
        ("claude-opus-4-8[1m]", 46.75),
        ("claude-opus-4-7", 46.75),
        ("claude-opus-4-7[1m]", 46.75),
        ("claude-opus-5", 46.75),
        ("claude-opus-5[1m]", 46.75),
        ("claude-opus-5-5", 37.20),
    ] {
        let cost = price_run(&opus_run(model), &BTreeMap::new(), &mut observations());
        assert_eq!(
            (cost.claude_cost, cost.claude_sub_cost),
            (dollars, dollars),
            "{model}"
        );
    }
}

#[test]
fn a_run_that_spawned_both_opus_versions_prices_each_at_its_own_rates() {
    let million = json!({"input": 1_000_000});
    let report = json!({
        "BUCKETS_claude_sub": {"input": 2_000_000},
        "BUCKETS_claude_sub_by_model": {
            CLAUDE_OPUS_4_8_MODEL: million,
            CLAUDE_OPUS_MODEL: million,
        },
    });
    let record = record_from_report(report.as_object().expect("report object").clone(), "");
    let cost = price_run(&record, &BTreeMap::new(), &mut observations());
    assert!((cost.claude_sub_cost - 9.0).abs() < f64::EPSILON);
}

#[test]
fn a_spawned_claude_bucket_with_no_model_split_is_past_usage_at_opus_4_8_rates() {
    let report = json!({"BUCKETS_claude_sub": {"input": 1_000_000, "output": 1_000_000}});
    let record = record_from_report(report.as_object().expect("report object").clone(), "");
    let cost = price_run(&record, &BTreeMap::new(), &mut observations());
    assert!((cost.claude_sub_cost - 30.0).abs() < f64::EPSILON);
}

#[test]
fn historical_codex_sol_ledgers_remain_priced_without_unknown_model_warnings() {
    let report = json!({
        "BUCKETS_codex": {"input": 1_000_000, "cached_input": 1_000_000, "output": 1_000_000},
        "BUCKETS_codex_by_model": {
            "gpt-5.6-sol": {"input": 1_000_000, "cached_input": 1_000_000, "output": 1_000_000},
        },
    });
    let record = record_from_report(
        report.as_object().expect("report object").clone(),
        CLAUDE_OPUS_4_8_MODEL,
    );
    let mut sink = observations();
    let cost = price_run(&record, &BTreeMap::new(), &mut sink);

    assert!((cost.codex_cost - 35.5).abs() < f64::EPSILON);
    assert!(sink.entries().is_empty(), "{:?}", sink.entries());
}

/// A run started at `started_at` whose Codex lane used a million tokens of
/// every kind on `model`, or with no model split when it is empty.
fn codex_run(model: &str, started_at: &str) -> TokenRunRecord {
    let bucket = json!({
        "input": 1_000_000, "cached_input": 1_000_000, "cache_create": 1_000_000,
        "output": 1_000_000, "total": 4_000_000,
    });
    let mut report = json!({"BUCKETS_codex": bucket});
    if !model.is_empty() {
        report["BUCKETS_codex_by_model"] = json!({model: bucket});
    }
    let mut record = record_from_report(report.as_object().expect("report object").clone(), "");
    started_at.clone_into(&mut record.started_at);
    record
}

/// `(Codex dollars, unpriced model ids)` of one [`codex_run`].
fn codex_dollars(model: &str, started_at: &str) -> (f64, Vec<String>) {
    let mut sink = observations();
    let cost = price_run(&codex_run(model, started_at), &BTreeMap::new(), &mut sink);
    let unpriced = sink
        .entries()
        .iter()
        .map(|entry| entry.detail().to_owned())
        .collect();
    (cost.codex_cost, unpriced)
}

#[test]
fn every_codex_model_prices_at_its_own_list_rates() {
    // Input + cached input + 30-minute cache write + output, read 2026-12-22 from
    // https://developers.openai.com/api/docs/pricing (standard, short context).
    for (model, dollars) in [
        ("gpt-6-astra", 10.00 + 1.00 + 12.50 + 50.00),
        ("gpt-5.6-sol", 5.00 + 0.50 + 6.25 + 30.00),
        ("gpt-5.6-terra", 2.00 + 0.20 + 2.50 + 12.00),
        ("gpt-5.6-luna", 0.20 + 0.02 + 0.25 + 1.20),
        // These two have no cache-write fee: a written token is ordinary input.
        ("gpt-5.5", 5.00 + 0.50 + 5.00 + 30.00),
        ("gpt-5.4-mini", 0.75 + 0.075 + 0.75 + 4.50),
    ] {
        let (cost, unpriced) = codex_dollars(model, "2026-12-01T00:00:00Z");
        assert!(
            (cost - python_round(dollars, 2)).abs() < f64::EPSILON,
            "{model}: {cost}"
        );
        assert!(unpriced.is_empty(), "{model}: {unpriced:?}");
    }
}

#[test]
fn a_codex_cache_write_is_priced_once_at_the_write_rate() {
    // 1,000,000 input tokens: 600,000 cached, 300,000 written, 100,000 ordinary.
    let stream = r#"{"type":"turn.completed","usage":{"input_tokens":1000000,"cached_input_tokens":600000,"cache_write_input_tokens":300000,"output_tokens":10000}}"#;
    let usage = larch_core::parse_codex_usage(stream).expect("usage");
    let bucket = json!({
        "input": usage.ordinary_input_tokens(),
        "cached_input": usage.cached_input_tokens(),
        "cache_create": usage.cache_write_input_tokens(),
        "output": usage.output_tokens(),
    });
    let report = json!({
        "BUCKETS_codex": bucket,
        "BUCKETS_codex_by_model": {"gpt-6-astra": bucket},
    });
    let report = report.as_object().expect("report object").clone();
    let record = record_from_report(report.clone(), "");
    let cost = price_run(&record, &BTreeMap::new(), &mut observations());
    // 0.1 * $10 + 0.6 * $1 + 0.3 * $12.50 + 0.01 * $50
    assert!((cost.codex_cost - 5.85).abs() < f64::EPSILON, "{cost:?}");
    assert_eq!(
        aggregate_vendor_tokens(&record, TokenVendor::Codex),
        1_010_000
    );
    // The final report prices the same run from the flags.
    let argv = larch_core::report::token_argv_from_report(&report, "");
    let (counts, _model) = TokenCounts::from_cost_argv(&argv).expect("counts");
    let rates = display_rates(&BTreeMap::new(), "", &mut observations());
    let values = price_counts(&counts, &rates);
    assert!((values.codex_cost - 5.85).abs() < f64::EPSILON);
    assert_eq!(values.codex_tokens, 1_010_000);
}

#[test]
fn a_run_before_the_price_cut_keeps_the_price_it_paid() {
    for (model, before, after) in [
        ("gpt-5.6-luna", 8.35, 1.67),
        ("gpt-5.6-terra", 20.88, 16.70),
    ] {
        for (started_at, dollars) in [
            ("2026-07-10T00:00:00Z", before),
            ("2026-07-29T23:59:59Z", before),
            ("2026-07-30T00:00:00Z", after),
            ("2026-12-01T00:00:00Z", after),
            ("", after),
        ] {
            let (cost, unpriced) = codex_dollars(model, started_at);
            assert!(
                (cost - dollars).abs() < f64::EPSILON,
                "{model} {started_at}: {cost}"
            );
            assert_eq!(unpriced, Vec::<String>::new());
            // The run's own summary prices it from the flags.
            let report = codex_run(model, started_at).raw_report;
            let argv = larch_core::report::token_argv_from_report(&report, started_at);
            let (counts, _model) = TokenCounts::from_cost_argv(&argv).expect("counts");
            let rates = display_rates(&BTreeMap::new(), "", &mut observations());
            let values = price_counts(&counts, &rates);
            assert!(
                (values.codex_cost - dollars).abs() < f64::EPSILON,
                "{model} {started_at}: {argv:?}"
            );
        }
    }
}

#[test]
fn past_codex_usage_never_takes_the_default_models_price() {
    let gpt_5_5 = 40.50;
    let astra = 73.50;
    for (model, dollars, unpriced) in [
        ("", gpt_5_5, vec![]),
        ("gpt-5.4", gpt_5_5, vec!["gpt-5.4".to_owned()]),
        ("gpt-7", astra, vec!["gpt-7".to_owned()]),
    ] {
        assert_eq!(
            codex_dollars(model, "2026-06-01T00:00:00Z"),
            (dollars, unpriced),
            "{model}"
        );
    }
}

#[test]
fn a_codex_input_override_keeps_the_cache_write_ratio() {
    let env = BTreeMap::from([
        ("LARCH_CODEX_INPUT_RATE_PER_M".to_owned(), "20".to_owned()),
        (
            "LARCH_CODEX_MINI_INPUT_RATE_PER_M".to_owned(),
            "4".to_owned(),
        ),
    ]);
    let written = |model: &str| {
        let bucket = json!({"cache_create": 1_000_000});
        let report = json!({"BUCKETS_codex": bucket, "BUCKETS_codex_by_model": {model: bucket}});
        let record = record_from_report(report.as_object().expect("object").clone(), "");
        price_run(&record, &env, &mut observations()).codex_cost
    };
    assert!((written("gpt-6-astra") - 25.0).abs() < f64::EPSILON);
    assert!((written("gpt-5.5") - 20.0).abs() < f64::EPSILON);
    assert!((written("gpt-5.6-luna") - 5.0).abs() < f64::EPSILON);
}

#[test]
fn legacy_cursor_grok_ledger_ids_keep_the_current_grok_rate() {
    let report = json!({
        "BUCKETS_cursor": {"input": 1_000_000, "cache_read": 1_000_000, "output": 1_000_000},
        "BUCKETS_cursor_by_model": {
            "cursor-grok-4.5-high": {"input": 1_000_000, "cache_read": 0, "output": 0},
            "grok-4.5": {"input": 0, "cache_read": 1_000_000, "output": 1_000_000},
        },
    });
    let record = record_from_report(
        report.as_object().expect("report object").clone(),
        CLAUDE_OPUS_4_8_MODEL,
    );
    let mut sink = observations();
    let cost = price_run(&record, &BTreeMap::new(), &mut sink);

    assert_eq!(cost.cursor_grok_cost, Some(8.5));
    assert!((cost.cursor_cost - 8.5).abs() < f64::EPSILON);
    let reported: Vec<_> = sink
        .entries()
        .iter()
        .filter(|entry| entry.kind() == TokenObservationKind::UnpricedModel)
        .map(|entry| (entry.vendor().to_owned(), entry.detail().to_owned()))
        .collect();
    assert_eq!(
        reported,
        vec![
            ("cursor".to_owned(), "cursor-grok-4.5-high".to_owned()),
            ("cursor".to_owned(), "grok-4.5".to_owned()),
        ]
    );
}

#[test]
fn a_priced_model_is_never_reported_as_unpriced() {
    let mut sink = observations();
    for (vendor, model, _row) in &RATE_TABLE {
        let _row = rate_row(*vendor, model, &mut sink);
    }
    assert!(sink.entries().is_empty(), "{:?}", sink.entries());
}

#[test]
fn the_rate_table_has_one_row_per_vendor_and_model() {
    let mut seen: Vec<(TokenVendor, &str)> = Vec::new();
    for (vendor, model, row) in &RATE_TABLE {
        assert!(
            !seen.contains(&(*vendor, model)),
            "duplicate rate row for {model}"
        );
        seen.push((*vendor, model));
        assert!(row.input >= 0.0 && row.cache_read >= 0.0 && row.output >= 0.0);
    }
    for vendor in TOKEN_VENDORS {
        let mut sink = observations();
        let fallback = rate_row(vendor, "", &mut sink);
        assert!(fallback.input > 0.0, "{vendor:?} has a positive default");
        assert!(sink.entries().is_empty(), "an empty model reports nothing");
    }
}

#[test]
fn rounding_matches_python_ties_to_even() {
    assert!((python_round(0.125, 2) - 0.12).abs() < f64::EPSILON);
    assert!((python_round(0.135, 2) - 0.14).abs() < f64::EPSILON);
    assert!((python_round(2.675, 2) - 2.67).abs() < f64::EPSILON);
    assert!((python_round(1.0e18, 2) - 1.0e18).abs() < f64::EPSILON);
}

#[test]
fn a_cursor_split_is_detailed_only_when_every_bucket_is_an_exact_integer() {
    let exact = json!({"composer-2.5": {"input": 1, "cache_read": 2, "output": 3}});
    assert!(cursor_buckets_are_detailed(Some(&exact)));
    let strings = json!({"composer-2.5": {"input": "1", "cache_read": " 2 ", "output": 3}});
    assert!(cursor_buckets_are_detailed(Some(&strings)));
    let missing = json!({"composer-2.5": {"input": 1}});
    assert!(cursor_buckets_are_detailed(Some(&missing)));
    for rejected in [
        json!({"composer-2.5": {"input": 1.0, "cache_read": 2, "output": 3}}),
        json!({"composer-2.5": {"input": true, "cache_read": 2, "output": 3}}),
        json!({"composer-2.5": {"input": null, "cache_read": 2, "output": 3}}),
        json!({"composer-2.5": {"input": "-1", "cache_read": 2, "output": 3}}),
        json!({"composer-2.5": {"input": "1,0", "cache_read": 2, "output": 3}}),
        json!({"composer-2.5": 5}),
        json!({}),
    ] {
        assert!(
            !cursor_buckets_are_detailed(Some(&rejected)),
            "{rejected} is not detailed"
        );
    }
    assert!(!cursor_buckets_are_detailed(None));
}

#[test]
fn the_flag_grammar_accepts_exactly_the_python_flag_set() {
    let recorded: Vec<String> = serde_json::from_str(FLAGS).expect("recorded Python flags parse");
    assert_eq!(
        recorded.len(),
        72,
        "the 41 count flags of the Python owner, the 5 of past spawned Opus usage, and the 26 \
         of Codex cache writes and per-model Codex usage"
    );
    for flag in &recorded {
        let argv = [flag.clone(), "7".to_owned()];
        let (counts, _model) = TokenCounts::from_cost_argv(&argv)
            .unwrap_or_else(|error| panic!("{flag} is accepted: {error}"));
        assert!(!counts.is_zero(), "{flag} assigns a count");
    }
    // Every plausible lane and field pairing that Python does not define stays
    // refused, so the derived grammar cannot silently widen the flag set.
    for lane in [
        "claude",
        "claude-sub",
        "claude-sub-opus-4-8",
        "claude-sub-sonnet",
        "claude-sub-haiku",
        "claude-sub-fable",
        "codex",
        "codex-mini",
        "codex-terra",
        "codex-terra-before-2026-07-30",
        "codex-mini-before-2026-07-30",
        "codex-sol",
        "codex-gpt-5-5",
        "codex-gpt-5-4-mini",
        "cursor",
        "cursor-grok",
    ] {
        for field in [
            "input",
            "cache-read",
            "cached-input",
            "cache-write",
            "cache-write-5m",
            "cache-write-1h",
            "output",
            "",
        ] {
            let flag = if field.is_empty() {
                format!("--{lane}-tokens")
            } else {
                format!("--{lane}-{field}-tokens")
            };
            let accepted = TokenCounts::from_cost_argv(&[flag.clone(), "7".to_owned()]).is_ok();
            assert_eq!(
                accepted,
                recorded.contains(&flag),
                "{flag} acceptance matches the Python owner"
            );
        }
    }
}

#[test]
fn an_unknown_pricing_flag_is_refused_instead_of_ignored() {
    for argv in [
        vec!["--made-up-tokens".to_owned(), "5".to_owned()],
        vec!["--claude-sub-sonnet-tokens".to_owned(), "5".to_owned()],
        vec!["--claude-cache-write-9h-tokens".to_owned(), "5".to_owned()],
        vec!["--claude-input-tokens".to_owned()],
        vec!["--claude-model".to_owned()],
    ] {
        assert!(
            matches!(
                TokenCounts::from_cost_argv(&argv),
                Err(TokenCostError::UnknownFlag(_flag))
            ),
            "{argv:?} is refused"
        );
    }
    assert!(matches!(
        TokenCounts::from_cost_argv(&["--claude-input-tokens".to_owned(), "-5".to_owned()]),
        Err(TokenCostError::InvalidCount(_raw))
    ));
}

#[test]
fn a_repeated_flag_replaces_the_earlier_value() {
    let argv = [
        "--claude-input-tokens".to_owned(),
        "10".to_owned(),
        "--claude-input-tokens".to_owned(),
        "25".to_owned(),
    ];
    let (counts, _model) = TokenCounts::from_cost_argv(&argv).expect("counts");
    assert_eq!(counts.claude.input, 25);
}

#[test]
fn a_zero_cursor_bucket_flag_still_marks_the_split_as_detailed() {
    let argv = ["--cursor-input-tokens".to_owned(), "0".to_owned()];
    let (counts, _model) = TokenCounts::from_cost_argv(&argv).expect("counts");
    assert!(counts.cursor_detail_present);
    assert!(counts.is_zero());
}

#[test]
fn a_lane_total_prefers_components_over_the_recorded_total() {
    let report = json!({
        "claude": {"totals": {"input": 5, "cache_read": 7, "output": 3, "total": 999}},
        "codex": {"totals": {"input": 0, "cached_input": 0, "output": 0, "total": 42}},
    });
    let record = record_from_report(report.as_object().expect("object").clone(), "");
    assert_eq!(aggregate_vendor_tokens(&record, TokenVendor::Claude), 15);
    assert_eq!(aggregate_vendor_tokens(&record, TokenVendor::Codex), 42);
}
