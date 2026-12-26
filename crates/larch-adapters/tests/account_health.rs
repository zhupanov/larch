//! Sign-in inspection with fake vendors: no login, service or model.

use larch_adapters::{
    account_health::{AccountReport, inspect_accounts, inspect_vendors},
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{
    VendorProgram,
    accounts::{
        AccountDecision, AccountHealth, AccountRoute, VendorAccount, VendorHome},
};
use larch_test_support::{FakeProcessRunner, Invented, ProcessOutputBuilder};
use std::{collections::BTreeMap, fs, path::Path};

const NOW: u64 = 1_800_000_000;

fn decision(label: &str) -> AccountDecision {
    AccountDecision {
        label: Some(label.to_owned()),
        host_setting: None,
        vendors: ["claude", "cursor", "invented"]
            .into_iter()
            .map(|key| {
                let account = VendorAccount {
                    home: VendorHome::Managed("/logins".into()),
                    route: AccountRoute::Login,
                    reason: "test",
                };
                (key, account)
            })
            .collect::<BTreeMap<_, _>>(),
    }
}

fn inspect(label: &str, evidence: &Path, cursor: &str) -> AccountReport {
    let runner = FakeProcessRunner::new([Ok(ProcessOutputBuilder::success()
        .stdout(cursor.as_bytes().to_vec())
        .build())]);
    let programs = [VendorProgram::Codex, VendorProgram::Cursor];
    let reports = LarchRuntime::current_thread()
        .expect("runtime")
        .block_on(inspect_accounts(
            &runner,
            &decision(label),
            &programs,
            evidence,
            NOW,
            &Cancellation::new(),
        ))
        .expect("inspection");
    // The account has no Codex, so Cursor alone is asked, and no model.
    assert_eq!(reports.len(), 1);
    assert_eq!(
        runner.requests()[0].arguments(),
        ["agent", "status", "--format", "json"]
    );
    reports.into_iter().next().expect("report")
}

fn user(id: u32) -> String {
    format!(r#"{{"isAuthenticated":true,"userInfo":{{"userId":{id},"email":"ada@b.c"}}}}"#)
}

#[test]
fn an_identity_is_kept_privately_and_checked_again() {
    use std::os::unix::fs::PermissionsExt as _;
    let state = tempfile::tempdir().expect("state");
    let evidence = state.path().join("larch/accounts.json");
    assert!(inspect("one", &evidence, &user(1)).is_usable());
    let kept = fs::read_to_string(&evidence).expect("evidence");
    assert!(!kept.contains("ada"));
    let mode = fs::metadata(&evidence).expect("file").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    assert!(inspect("one", &evidence, &user(1)).is_usable());
    let other = inspect("one", &evidence, &user(2));
    assert_eq!(other.health, AccountHealth::IdentityMismatch);
    assert_eq!(fs::read_to_string(&evidence).expect("evidence"), kept);

    let duplicate = inspect("two", &evidence, &user(1));
    assert!(duplicate.duplicate && !duplicate.is_usable());
    assert!(!duplicate.line().contains("ada"));
    assert!(inspect("two", &evidence, &user(2)).is_usable());
}

#[test]
fn an_answer_that_proves_nothing_starts_no_work() {
    let state = tempfile::tempdir().expect("state");
    let evidence = state.path().join("accounts.json");
    for (answer, health) in [
        (r#"{"isAuthenticated":true}"#, AccountHealth::Indeterminate),
        (r#"{"isAuthenticated":false}"#, AccountHealth::SignedOut),
        ("", AccountHealth::Indeterminate),
    ] {
        let report = inspect("one", &evidence, answer);
        assert_eq!(report.health, health);
        assert!(!report.is_usable());
    }
    assert!(!evidence.exists());
}

#[test]
fn an_invented_vendor_is_inspected_by_the_same_operation() {
    let state = tempfile::tempdir().expect("state");
    let evidence = state.path().join("accounts.json");
    let inspect = |printed: Option<&str>| {
        LarchRuntime::current_thread()
            .expect("runtime")
            .block_on(inspect_vendors(
                &[&Invented],
                &decision("one"),
                &evidence,
                NOW,
                async |vendor| {
                    assert_eq!(vendor.inspection().arguments, ["whoami"]);
                    printed.map(str::to_owned)
                },
            ))
            .expect("inspection")
            .remove(0)
    };
    assert!(inspect(Some("ada")).is_usable());
    assert_eq!(
        inspect(Some("bob")).health,
        AccountHealth::IdentityMismatch
    );
    let line = inspect(None).line();
    assert!(line.starts_with("account invented unavailable"), "{line}");
}
