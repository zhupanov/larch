//! Sign-in inspection with fake vendors: no login, service or model.

use larch_adapters::{
    account_health::{
        AccountAdmission, AccountReport, admit_accounts, admit_vendors, inspect_vendors,
    },
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{
    VendorProgram, account_vendor,
    accounts::{
        AccountDecision, AccountHealth, AccountRoute, AccountVendor, VendorAccount, VendorHome,
    },
    implement_epic::cost::prices::Billing,
};
use larch_test_support::{FakeProcessRunner, Invented, ProcessOutputBuilder};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::{Arc, Barrier},
};

const NOW: u64 = 1_800_000_000;

fn decision(label: &str) -> AccountDecision {
    AccountDecision {
        label: Some(label.to_owned()),
        configured: ["one", "two"]
            .map(|label| (label.to_owned(), vec!["claude", "cursor", "invented"]))
            .into(),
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
        ..AccountDecision::default()
    }
}

fn inspect_by(
    decision: &AccountDecision,
    vendor: &'static dyn AccountVendor,
    evidence: &Path,
    printed: Option<&str>,
) -> AccountReport {
    LarchRuntime::current_thread()
        .expect("runtime")
        .block_on(inspect_vendors(&[vendor], decision, evidence, NOW, &|_| {
            let printed = printed.map(str::to_owned);
            Box::pin(async move { printed })
        }))
        .expect("inspection")
        .remove(0)
}

fn inspect(label: &str, evidence: &Path, cursor: &str) -> AccountReport {
    let vendor = account_vendor(VendorProgram::Cursor);
    inspect_by(&decision(label), vendor, evidence, Some(cursor))
}

#[test]
fn admission_asks_each_vendor_the_account_has_and_no_model() {
    let state = tempfile::tempdir().expect("state");
    let runner = FakeProcessRunner::new([Ok(ProcessOutputBuilder::success()
        .stdout(user(1).into_bytes())
        .build())]);
    let admission = LarchRuntime::current_thread()
        .expect("runtime")
        .block_on(admit_accounts(
            &runner,
            &Ok(decision("one")),
            &[VendorProgram::Codex, VendorProgram::Cursor],
            Some(&state.path().join("accounts.json")),
            &Cancellation::new(),
        ));
    assert_eq!(admission.refused.keys().collect::<Vec<_>>(), [&"codex"]);
    assert_eq!(admission.identities.len(), 1);
    assert_eq!(runner.requests().len(), 1);
    assert_eq!(
        runner.requests()[0].arguments(),
        ["agent", "status", "--format", "json"]
    );
}

#[test]
fn an_answer_cut_off_or_of_a_failed_command_admits_no_one() {
    let state = tempfile::tempdir().expect("state");
    let admit = |output: ProcessOutputBuilder| {
        let runner = FakeProcessRunner::new([Ok(output.build())]);
        LarchRuntime::current_thread()
            .expect("runtime")
            .block_on(admit_accounts(
                &runner,
                &Ok(decision("one")),
                &[VendorProgram::Cursor],
                Some(&state.path().join("accounts.json")),
                &Cancellation::new(),
            ))
    };
    for output in [
        ProcessOutputBuilder::success().truncated(true, false),
        ProcessOutputBuilder::failure(1),
    ] {
        let admission = admit(output.stdout(user(1).into_bytes()));
        assert!(admission.refused["cursor"].contains("unavailable"), "{admission:?}");
        assert!(admission.signed_out.is_empty());
        assert!(admission.identities.is_empty());
    }
    let out = br#"{"isAuthenticated":false}"#;
    let admission = admit(ProcessOutputBuilder::failure(1).stdout(out.as_slice()));
    assert!(admission.refused["cursor"].contains("signed-out"), "{admission:?}");
    assert!(admission.signed_out.contains("cursor"));
}

/// Two admissions whose vendors answer at the same moment, each label's login
/// as `who` says.
fn at_once(evidence: &Path, who: [&'static str; 2]) -> [AccountAdmission; 2] {
    let answered = Arc::new(Barrier::new(2));
    let admitting = |label: &'static str, who: &'static str| {
        let (answered, evidence) = (Arc::clone(&answered), evidence.to_path_buf());
        std::thread::spawn(move || {
            LarchRuntime::current_thread()
                .expect("runtime")
                .block_on(admit_vendors(
                    &[&Invented],
                    &Ok(decision(label)),
                    Some(&evidence),
                    &|_| {
                        answered.wait();
                        Box::pin(async move { Some(who.to_owned()) })
                    },
                ))
        })
    };
    let calls = [admitting("one", who[0]), admitting("two", who[1])];
    calls.map(|call| call.join().expect("an admission"))
}

#[test]
fn simultaneous_first_admissions_keep_every_identity_and_share_none() {
    for _ in 0..20 {
        let state = tempfile::tempdir().expect("state");
        let evidence = state.path().join("larch/accounts.json");
        let admitted = at_once(&evidence, ["ada", "bob"]);
        assert!(admitted.iter().all(|admission| admission.refused.is_empty()));
        for (label, other) in [("one", "bob"), ("two", "ada")] {
            let report = inspect_by(&decision(label), &Invented, &evidence, Some(other));
            assert_eq!(report.health, AccountHealth::IdentityMismatch, "{label}");
        }

        let state = tempfile::tempdir().expect("state");
        let evidence = state.path().join("larch/accounts.json");
        let refused: Vec<_> = at_once(&evidence, ["ada", "ada"])
            .into_iter()
            .flat_map(|admission| admission.refused.into_values())
            .collect();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].contains("duplicate-identity"), "{refused:?}");
    }
}

#[test]
fn a_renamed_label_keeps_its_logins() {
    let state = tempfile::tempdir().expect("state");
    let evidence = state.path().join("accounts.json");
    assert!(inspect("one", &evidence, &user(1)).is_usable());
    let mut renamed = decision("home");
    renamed.configured = BTreeMap::from([("home".to_owned(), vec!["cursor"])]);
    let vendor = account_vendor(VendorProgram::Cursor);
    let report = inspect_by(&renamed, vendor, &evidence, Some(&user(1)));
    assert!(report.is_usable(), "{report:?}");
    let kept = fs::read_to_string(&evidence).expect("evidence");
    // The earlier name's stays, which another command's file may still have.
    assert!(kept.contains("home") && kept.contains("one"), "{kept}");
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
    let inspect =
        |printed: Option<&str>| inspect_by(&decision("one"), &Invented, &evidence, printed);
    assert!(inspect(Some("ada")).is_usable());
    assert_eq!(
        inspect(Some("bob")).health,
        AccountHealth::IdentityMismatch
    );
    let line = inspect(None).line();
    assert!(line.starts_with("account invented unavailable"), "{line}");

    // Admission and billing take it as they take a vendor larch ships.
    let admit = |decision: AccountDecision, printed: &'static str| {
        LarchRuntime::current_thread()
            .expect("runtime")
            .block_on(admit_vendors(
                &[&Invented],
                &Ok(decision),
                Some(&evidence),
                &|vendor| {
                    assert_eq!(vendor.inspection().arguments, ["whoami"]);
                    Box::pin(async move { Some(printed.to_owned()) })
                },
            ))
    };
    let admitted = admit(decision("one"), "ada");
    assert!(admitted.refused.is_empty() && admitted.identities.contains_key("invented"));
    assert!(admit(decision("one"), "bob").refused["invented"].contains("identity-mismatch"));
    let mut without = decision("two");
    without.vendors.get_mut("invented").expect("invented").home = VendorHome::Omitted;
    assert!(admit(without, "ada").refused["invented"].contains("no Invented login"));
    assert_eq!(Invented.billing(AccountRoute::Login), Billing::Subscription);
    assert_eq!(Invented.billing(AccountRoute::ApiKey), Billing::Metered);
}
