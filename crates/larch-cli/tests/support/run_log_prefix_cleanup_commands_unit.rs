use super::*;

use std::sync::Mutex;

use larch_adapters::runtime::LarchRuntime;
use larch_core::{ObjectPage, ObjectStoreFuture, RemoteObject};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use crate::run_log_migration_commands::tests::{legacy_archive, modern_archive};

const REPORT_KEY: &str = "larch/larch/migration-reports/20260724T072700Z-run-log-layout-v1.json";
const PUBLISH_KEY: &str =
    "larch/larch/migration-reports/20260901T000000Z-old-prefix-cleanup-v1.json";
const PLAN_TIME: &str = "2026-09-01T00:00:00Z";
const APPROVED_AT: &str = "2026-09-01T12:00:00Z";
const APPLY_TIME: &str = "2026-09-02T00:00:00Z";
const LARCH_LEGACY: &str = "larch/run-logs/design/legacy-run.tar.gz";
const LARCH_MODERN: &str = "larch/run-logs/issue/modern-run.tar.gz";
const AGENT_MODERN: &str = "agent-lint/run-logs/triage/agent-run.tar.gz";
const TARGET_LEGACY: &str = "larch/larch/run-logs/design/legacy-run.tar.gz";
const TARGET_MODERN: &str = "larch/larch/run-logs/issue/modern-run.tar.gz";
const TARGET_AGENT: &str = "larch/agent-lint/run-logs/triage/agent-run.tar.gz";
const TARGET_SMOKE: &str = "larch/larch/run-logs/status/smoke-run.tar.gz";

/// In-memory S3 stand-in that pages listings and records every mutation call.
#[derive(Default)]
struct RecordingStore {
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
    mutations: Mutex<Vec<String>>,
    repeat_page_token: Mutex<bool>,
    overlap_pages: Mutex<bool>,
    fail_delete: Mutex<Option<String>>,
}

impl RecordingStore {
    fn put(&self, key: &str, value: Vec<u8>) {
        self.objects
            .lock()
            .expect("store lock")
            .insert(key.to_owned(), value);
    }

    fn remove(&self, key: &str) {
        self.objects
            .lock()
            .expect("store lock")
            .remove(key)
            .expect("fixture object exists");
    }

    fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.objects.lock().expect("store lock").get(key).cloned()
    }

    fn keys(&self) -> Vec<String> {
        self.objects
            .lock()
            .expect("store lock")
            .keys()
            .cloned()
            .collect()
    }

    fn mutations(&self) -> Vec<String> {
        self.mutations.lock().expect("mutation lock").clone()
    }
}

fn etag(value: &[u8]) -> String {
    format!(
        "\"{}\"",
        &larch_core::hex_lower(&Sha256::digest(value))[..32]
    )
}

fn remote(key: &str, value: &[u8]) -> RemoteObject {
    RemoteObject {
        key: key.to_owned(),
        size: value.len() as u64,
        etag: Some(etag(value)),
        version: None,
    }
}

impl ObjectStore for RecordingStore {
    fn preflight_prefix<'a>(&'a self, _: &'a str, _: &'a str) -> ObjectStoreFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn list_page<'a>(
        &'a self,
        _bucket: &'a str,
        prefix: &'a str,
        page_token: Option<&'a str>,
    ) -> ObjectStoreFuture<'a, ObjectPage> {
        Box::pin(async move {
            if *self.repeat_page_token.lock().expect("token lock") && page_token.is_some() {
                return Ok(ObjectPage {
                    objects: Vec::new(),
                    next_page_token: Some("again".to_owned()),
                });
            }
            let overlap = usize::from(*self.overlap_pages.lock().expect("overlap lock"));
            let start = page_token.map_or(0, |token| {
                token.parse::<usize>().unwrap_or(0).saturating_sub(overlap)
            });
            let matching: Vec<RemoteObject> = self
                .objects
                .lock()
                .expect("store lock")
                .iter()
                .filter(|(key, _)| key.starts_with(prefix))
                .map(|(key, value)| remote(key, value))
                .collect();
            let end = (start + 2).min(matching.len());
            let next_page_token = if *self.repeat_page_token.lock().expect("token lock") {
                Some("again".to_owned())
            } else {
                (end < matching.len()).then(|| end.to_string())
            };
            Ok(ObjectPage {
                objects: matching[start..end].to_vec(),
                next_page_token,
            })
        })
    }

    fn upload_create<'a>(
        &'a self,
        _bucket: &'a str,
        key: &'a str,
        source: &'a Path,
    ) -> ObjectStoreFuture<'a, RemoteObject> {
        Box::pin(async move {
            self.mutations
                .lock()
                .expect("mutation lock")
                .push(format!("upload {key}"));
            let value = fs::read(source).map_err(|_| ObjectStoreError::LocalIo)?;
            let mut objects = self.objects.lock().expect("store lock");
            if objects.contains_key(key) {
                return Err(ObjectStoreError::AlreadyExists);
            }
            objects.insert(key.to_owned(), value.clone());
            drop(objects);
            Ok(remote(key, &value))
        })
    }

    fn download<'a>(
        &'a self,
        _bucket: &'a str,
        key: &'a str,
        destination: &'a Path,
    ) -> ObjectStoreFuture<'a, ()> {
        Box::pin(async move {
            let value = self.get(key).ok_or(ObjectStoreError::NotFound)?;
            fs::File::create_new(destination)
                .and_then(|mut file| file.write_all(&value))
                .map_err(|_| ObjectStoreError::LocalIo)
        })
    }

    fn metadata<'a>(
        &'a self,
        _bucket: &'a str,
        key: &'a str,
    ) -> ObjectStoreFuture<'a, RemoteObject> {
        Box::pin(async move {
            self.get(key)
                .map(|value| remote(key, &value))
                .ok_or(ObjectStoreError::NotFound)
        })
    }
}

impl ObjectDelete for RecordingStore {
    fn delete_if_match<'a>(
        &'a self,
        _bucket: &'a str,
        key: &'a str,
        expected: &'a str,
    ) -> ObjectStoreFuture<'a, ()> {
        Box::pin(async move {
            self.mutations
                .lock()
                .expect("mutation lock")
                .push(format!("delete {key}"));
            if self.fail_delete.lock().expect("fault lock").as_deref() == Some(key) {
                return Err(ObjectStoreError::Transport);
            }
            let mut objects = self.objects.lock().expect("store lock");
            let result = match objects.get(key).map(|value| etag(value)) {
                Some(current) if current == expected => {
                    objects.remove(key);
                    Ok(())
                }
                Some(_) => Err(ObjectStoreError::AlreadyExists),
                None => Err(ObjectStoreError::NotFound),
            };
            drop(objects);
            result
        })
    }
}

struct Fixture {
    directory: tempfile::TempDir,
    store: RecordingStore,
    request: PlanRequest,
    runtime: LarchRuntime,
}

fn sha(value: &[u8]) -> String {
    larch_core::hex_lower(&Sha256::digest(value))
}

fn report_row(client: &str, kind: &str, key: &str, target: &[u8]) -> Value {
    let (skill, run_id) = parse_archive_key(key).expect("fixture key");
    json!({
        "archive_kind": kind,
        "client_repo": client,
        "run_id": run_id,
        "skill": skill,
        "source_key": key,
        "target_key": key,
        "target_sha256": sha(target),
        "target_size": target.len(),
        "verified": true,
    })
}

fn signed_report(rows: &[Value]) -> Value {
    let count = rows.len();
    let unsigned = json!({
        "apply_completed_at": "2026-07-24T07:27:00.548984Z",
        "independent_verification": {
            "completed_at": "2026-07-24T07:59:39.095797Z",
            "rows": rows,
            "target_manifestless_archives": 0,
            "verified_archives": count,
        },
        "migration_aggregates": {"total_archives": count},
        "migration_plan_sha256": "7".repeat(64),
        "schema": FINAL_REPORT_SCHEMA,
        "source_commit": "9".repeat(40),
        "source_objects_retained": true,
        "target_writes_create_only": true,
        "tool_version": "56.0.0",
    });
    self_hashed(&unsigned, "report_sha256").expect("signed report")
}

fn legacy_inventory(legacy_source: &[u8], legacy_content: &[u8]) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "archives": [{
            "archive_bytes": legacy_source.len(),
            "kind": "run",
            "member_count": 1,
            "object_key": LARCH_LEGACY,
            "run_id": "legacy-run",
            "sha256": sha(legacy_source),
            "skill": "design",
            "uncompressed_bytes": legacy_content.len(),
        }],
        "schema": "larch-run-log-migration-inventory-v1",
        "source_commit": "1".repeat(40),
        "source_files": [{
            "archive_member_path": "result.txt",
            "archive_object_key": LARCH_LEGACY,
            "bytes": legacy_content.len(),
            "git_oid": "2".repeat(40),
            "mode": "100644",
            "path": "larch-logs/design/legacy-run/result.txt",
            "sha256": sha(legacy_content),
        }],
        "storage_root": "s3://zhupanov/larch",
        "totals": {
            "archive_bytes": legacy_source.len(),
            "archive_objects": 1,
            "members": 1,
            "run_directories": 1,
            "source_paths": 1,
            "uncompressed_bytes": legacy_content.len(),
        },
    }))
    .expect("inventory JSON")
}

fn fixture() -> Fixture {
    let directory = tempfile::tempdir().expect("temporary directory");
    let root = directory.path();
    let legacy_content: &[u8] = b"legacy\n";
    let legacy_source = legacy_archive(legacy_content);
    let legacy_target = modern_archive(root, "design", "legacy-run", legacy_content);
    let larch_modern = modern_archive(root, "issue", "modern-run", b"larch\n");
    let agent_modern = modern_archive(root, "triage", "agent-run", b"agent\n");
    let smoke = modern_archive(root, "status", "smoke-run", b"smoke\n");
    let inventory = legacy_inventory(&legacy_source, legacy_content);
    let report = signed_report(&[
        report_row(
            "larch",
            "legacy",
            "run-logs/design/legacy-run.tar.gz",
            &legacy_target,
        ),
        report_row(
            "larch",
            "modern",
            "run-logs/issue/modern-run.tar.gz",
            &larch_modern,
        ),
        report_row(
            "agent-lint",
            "modern",
            "run-logs/triage/agent-run.tar.gz",
            &agent_modern,
        ),
    ]);
    let store = RecordingStore::default();
    for (key, value) in [
        (LARCH_LEGACY, legacy_source),
        (LARCH_MODERN, larch_modern.clone()),
        (AGENT_MODERN, agent_modern.clone()),
        (TARGET_LEGACY, legacy_target),
        (TARGET_MODERN, larch_modern),
        (TARGET_AGENT, agent_modern),
        (TARGET_SMOKE, smoke),
        ("larch/migration/inventory.json", inventory.clone()),
        ("larch/migration/residual-v1.tar.gz", b"residual".to_vec()),
        (REPORT_KEY, canonical_json(&report).expect("report bytes")),
    ] {
        store.put(key, value);
    }
    let issue = root.join("issue-7956.json");
    fs::write(
        &issue,
        format!(
            r#"{{"closedAt":"2026-10-03T06:26:49Z","state":"CLOSED","url":"{MIGRATION_ISSUE_URL}"}}"#
        ),
    )
    .expect("issue fixture");
    let mut values: BTreeMap<String, String> = [
        ("--larch-source-uri", "s3://zhupanov/larch"),
        ("--larch-target-uri", "s3://zhupanov/larch/larch"),
        ("--agent-lint-source-uri", "s3://zhupanov/agent-lint"),
        ("--agent-lint-target-uri", "s3://zhupanov/larch/agent-lint"),
        ("--legacy-schema", "larch-run-log-migration-inventory-v1"),
        ("--legacy-inventory-key", "migration/inventory.json"),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
    .collect();
    values.insert("--legacy-source-commit".to_owned(), "1".repeat(40));
    values.insert("--legacy-inventory-sha256".to_owned(), sha(&inventory));
    let request = PlanRequest {
        mappings: live_mappings(&values).expect("live mappings"),
        migration_report_key: REPORT_KEY.to_owned(),
        migration_report_sha256: report["report_sha256"].as_str().expect("digest").to_owned(),
        migration_plan_sha256: "7".repeat(64),
        migration_issue_json: issue,
        migration_completed_at: "2026-07-24T09:16:23Z".to_owned(),
        larch_release: "v57.0.22".to_owned(),
        larch_config_sha256: "a".repeat(64),
        agent_lint_config_sha256: "b".repeat(64),
        operator: "test-operator".to_owned(),
        tool_version: "57.0.22".to_owned(),
        source_commit: "c".repeat(40),
        output: root.join("cleanup-plan.json"),
        work_dir: root.join("work"),
    };
    Fixture {
        directory,
        store,
        request,
        runtime: LarchRuntime::current_thread().expect("test runtime"),
    }
}

fn at(text: &str) -> Timestamp {
    parse_utc(text, "fixture time").expect("fixture time")
}

impl Fixture {
    fn plan(&self) -> Result<Value, String> {
        self.runtime
            .block_on(plan_cleanup(&self.store, &self.request, at(PLAN_TIME)))
    }

    fn planned_sha(&self) -> String {
        self.plan().expect("plan")["plan_sha256"]
            .as_str()
            .expect("plan digest")
            .to_owned()
    }

    fn audit(&self) -> PathBuf {
        self.directory.path().join("cleanup-audit.ndjson")
    }

    fn apply(&self, plan_sha256: &str) -> Result<ApplyOutcome, String> {
        let request = ApplyRequest {
            plan: self.request.output.clone(),
            plan_sha256: plan_sha256.to_owned(),
            audit: self.audit(),
            operator: "test-operator".to_owned(),
            approved_at: APPROVED_AT.to_owned(),
        };
        self.runtime.block_on(apply_cleanup(
            &self.store,
            &self.store,
            &request,
            at(APPLY_TIME),
        ))
    }

    fn write_evidence(&self, mutate: impl FnOnce(&mut Value)) -> PathBuf {
        let client = |listed: u64| {
            json!({
                "analysis_consumers": ["fluff-analysis", "voter-calibration"],
                "cold_downloaded": listed,
                "cold_listed": listed,
                "storage_origin_id": "d".repeat(64),
                "warm_downloaded": 0,
                "warm_present": listed,
                "warm_repaired": 0,
            })
        };
        let mut evidence = json!({"agent-lint": client(1), "larch": client(3)});
        mutate(&mut evidence);
        let path = self.directory.path().join("sync-evidence.json");
        write_json_atomic(&path, &evidence).expect("sync evidence");
        path
    }

    fn verify(&self, plan_sha256: &str, evidence: PathBuf, key: &str) -> Result<Value, String> {
        let request = VerifyRequest {
            plan: self.request.output.clone(),
            plan_sha256: plan_sha256.to_owned(),
            audit: self.audit(),
            work_dir: self.request.work_dir.clone(),
            sync_evidence: evidence,
            final_report: self.directory.path().join("cleanup-report.json"),
            publish_report_key: key.to_owned(),
        };
        self.runtime.block_on(verify_cleanup(&self.store, &request))
    }

    fn audit_lines(&self) -> Vec<Value> {
        fs::read_to_string(self.audit())
            .expect("audit")
            .lines()
            .map(|line| serde_json::from_str(line).expect("audit JSON"))
            .collect()
    }

    fn deletes(&self) -> Vec<String> {
        self.store
            .mutations()
            .into_iter()
            .filter(|call| call.starts_with("delete "))
            .collect()
    }
}

type FixtureCase = (Box<dyn Fn(&mut Fixture)>, &'static str);
type ValueCase = (Box<dyn Fn(&mut Value)>, &'static str);
type StoreCase = (Box<dyn Fn(&RecordingStore)>, &'static str);

fn argv(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

#[test]
fn prefixes_are_exact_non_root_and_disjoint() {
    assert!(validate_prefix_pair("larch/run-logs/", "larch/larch/run-logs/").is_ok());
    assert!(validate_prefix_pair("agent-lint/run-logs/", "larch/agent-lint/run-logs/").is_ok());
    for (source, target) in [
        ("", "larch/larch/run-logs/"),
        ("run-logs/", "larch/larch/run-logs/"),
        ("/larch/run-logs/", "larch/larch/run-logs/"),
        ("larch/", "larch/larch/run-logs/"),
        ("larch/logs/", "larch/larch/run-logs/"),
        ("lar*ch/run-logs/", "larch/larch/run-logs/"),
        ("larch/run-logs?/run-logs/", "larch/larch/run-logs/"),
        ("larch/[a]/run-logs/", "larch/larch/run-logs/"),
        ("larch/run-logs/", "larch/run-logs/"),
        ("larch/run-logs/", "larch/run-logs/nested/run-logs/"),
        ("larch/run-logs/", ""),
    ] {
        assert!(
            validate_prefix_pair(source, target).is_err(),
            "{source} -> {target}"
        );
    }
    let mut values = BTreeMap::new();
    for (option, value) in [
        ("--larch-source-uri", "s3://zhupanov/larch*"),
        ("--larch-target-uri", "s3://zhupanov/larch/larch"),
        ("--agent-lint-source-uri", "s3://zhupanov/agent-lint"),
        ("--agent-lint-target-uri", "s3://zhupanov/larch/agent-lint"),
    ] {
        values.insert(option.to_owned(), value.to_owned());
    }
    assert_eq!(
        PlanRequest::from_values(&values).err().as_deref(),
        Some("storage roots must not contain wildcards")
    );
    let fixture = fixture();
    let mut bucket_root = fixture.request.mappings[1].clone();
    bucket_root.source = StorageRoot::parse("s3://zhupanov").expect("bucket root");
    assert!(mapping_prefixes(&bucket_root).is_err());
    let mut foreign = fixture.request.mappings[1].clone();
    foreign.source = StorageRoot::parse("s3://zhupanov/other").expect("foreign root");
    assert!(mapping_prefixes(&foreign).is_err());
}

#[test]
fn delete_guard_names_only_one_exact_planned_old_key() {
    let targets = ["larch/larch/run-logs/", "larch/agent-lint/run-logs/"];
    let planned = "run-logs/issue/run.tar.gz";
    assert!(
        guard_delete(
            "zhupanov",
            "larch/run-logs/issue/run.tar.gz",
            "larch/run-logs/",
            planned,
            &targets
        )
        .is_ok()
    );
    assert!(
        guard_delete(
            "zhupanov",
            "agent-lint/run-logs/issue/run.tar.gz",
            "agent-lint/run-logs/",
            planned,
            &targets
        )
        .is_ok()
    );
    for (bucket, key, prefix, relative) in [
        (
            "other",
            "larch/run-logs/issue/run.tar.gz",
            "larch/run-logs/",
            planned,
        ),
        (
            "zhupanov",
            "larch/larch/run-logs/issue/run.tar.gz",
            "larch/larch/run-logs/",
            planned,
        ),
        (
            "zhupanov",
            "larch/agent-lint/run-logs/issue/run.tar.gz",
            "larch/agent-lint/run-logs/",
            planned,
        ),
        (
            "zhupanov",
            "larch/migration/inventory.json",
            "larch/run-logs/",
            planned,
        ),
        (
            "zhupanov",
            "larch/larch/migration-reports/x.json",
            "larch/run-logs/",
            planned,
        ),
        (
            "zhupanov",
            "larch/run-logs/issue/other.tar.gz",
            "larch/run-logs/",
            planned,
        ),
        (
            "zhupanov",
            "larch/run-logs/",
            "larch/run-logs/",
            "run-logs/",
        ),
        (
            "zhupanov",
            "larch/run-logs/issue/*.tar.gz",
            "larch/run-logs/",
            "run-logs/issue/*.tar.gz",
        ),
        (
            "zhupanov",
            "larch/run-logs/issue",
            "larch/run-logs/",
            "run-logs/issue",
        ),
        (
            "zhupanov",
            "agent-lint/run-logs/issue/run.tar.gz",
            "larch/run-logs/",
            planned,
        ),
    ] {
        assert!(
            guard_delete(bucket, key, prefix, relative, &targets).is_err(),
            "{bucket} {key}"
        );
    }
}

#[test]
fn retention_issue_and_identity_gates_refuse_planning() {
    let cases: Vec<FixtureCase> = vec![
        (
            Box::new(|fixture| {
                fixture.request.migration_completed_at = "2026-08-15T00:00:00Z".to_owned();
            }),
            "the 30-day retention window has not elapsed",
        ),
        (
            Box::new(|fixture| {
                fixture.request.migration_completed_at = "2026-07-24T09:16:23+00:00".to_owned();
            }),
            "--migration-completed-at must be an RFC 3339 UTC timestamp",
        ),
        (
            Box::new(|fixture| {
                fixture.request.migration_completed_at = "2026-07-24T07:00:00Z".to_owned();
            }),
            "migration completion precedes its independent verification",
        ),
        (
            Box::new(|fixture| {
                fs::write(
                    &fixture.request.migration_issue_json,
                    format!(r#"{{"closedAt":null,"state":"OPEN","url":"{MIGRATION_ISSUE_URL}"}}"#),
                )
                .expect("open issue");
            }),
            "migration issue is not closed",
        ),
        (
            Box::new(|fixture| {
                fs::write(
                    &fixture.request.migration_issue_json,
                    r#"{"closedAt":"2026-07-24T09:16:23Z","state":"CLOSED","url":"https://github.com/zhupanov/larch/issues/1"}"#,
                )
                .expect("wrong issue");
            }),
            "migration issue state names a different issue",
        ),
        (
            Box::new(|fixture| fixture.request.migration_report_sha256 = "0".repeat(64)),
            "migration final report digest does not match its pin",
        ),
        (
            Box::new(|fixture| fixture.request.migration_plan_sha256 = "0".repeat(64)),
            "migration final report does not pin the completed migration",
        ),
        (
            Box::new(|fixture| fixture.request.larch_config_sha256 = "ABC".to_owned()),
            "--larch-config-sha256 must be lowercase 64-hex",
        ),
        (
            Box::new(|fixture| fixture.request.operator = "a\nb".to_owned()),
            "--operator must be a short single-line identity",
        ),
        (
            Box::new(|fixture| {
                fixture.request.migration_report_key = "larch/migration/inventory.json".to_owned();
            }),
            "report key must name one JSON object under migration-reports/",
        ),
        (
            Box::new(|fixture| {
                let checkout = fixture.directory.path().join("checkout");
                fs::create_dir_all(checkout.join(".git")).expect("git marker");
                fixture.request.work_dir = checkout.join("work");
            }),
            "cleanup work directory must be outside a Git checkout",
        ),
    ];
    for (mutate, expected) in cases {
        let mut fixture = fixture();
        mutate(&mut fixture);
        assert_eq!(fixture.plan().err().as_deref(), Some(expected));
        assert_eq!(fixture.store.mutations(), Vec::<String>::new());
    }
}

#[test]
fn migration_report_digest_and_rows_are_verified() {
    let fixture = fixture();
    let report: Value = serde_json::from_slice(&fixture.store.get(REPORT_KEY).expect("report"))
        .expect("report JSON");
    let plan_sha = "7".repeat(64);
    let check = |value: &Value| {
        let digest = value["report_sha256"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        verify_migration_report(value, &digest, &plan_sha).err()
    };
    assert!(check(&report).is_none());
    let resigned = |mutate: &dyn Fn(&mut Value)| {
        let mut value = report.clone();
        mutate(&mut value);
        self_hashed(&value, "report_sha256").expect("resigned report")
    };
    let rows = "/independent_verification/rows";
    let cases: Vec<(Value, &str)> = vec![
        (
            {
                let mut value = report.clone();
                value["tool_version"] = json!("tampered");
                value
            },
            "migration final report digest does not match its pin",
        ),
        (
            resigned(&|value| value["schema"] = json!("other")),
            "migration final report does not pin the completed migration",
        ),
        (
            resigned(&|value| value["source_objects_retained"] = json!(false)),
            "migration final report does not pin the completed migration",
        ),
        (
            resigned(&|value| value["extra"] = json!(1)),
            "migration final report fields are invalid",
        ),
        (
            resigned(&|value| {
                value["independent_verification"]["target_manifestless_archives"] = json!(1);
            }),
            "migration final report verification is incomplete",
        ),
        (
            resigned(&|value| value["independent_verification"]["verified_archives"] = json!(2)),
            "migration final report verification is incomplete",
        ),
        (
            resigned(&|value| value.pointer_mut(rows).expect("rows")[0]["verified"] = json!(false)),
            "migration final report row is not a verified archive",
        ),
        (
            resigned(&|value| {
                value.pointer_mut(rows).expect("rows")[2]["archive_kind"] = json!("legacy");
            }),
            "migration final report row is not a verified archive",
        ),
        (
            resigned(&|value| {
                value.pointer_mut(rows).expect("rows")[0]["client_repo"] = json!("other");
            }),
            "migration final report row is not a verified archive",
        ),
        (
            resigned(&|value| {
                value.pointer_mut(rows).expect("rows")[0]["target_key"] =
                    json!("run-logs/design/other.tar.gz");
            }),
            "migration final report row is not a verified archive",
        ),
        (
            resigned(&|value| {
                let rows = value.pointer_mut(rows).expect("rows");
                rows[1] = rows[0].clone();
            }),
            "migration final report has duplicate or case-colliding rows",
        ),
    ];
    for (value, expected) in cases {
        assert_eq!(check(&value).as_deref(), Some(expected), "{value}");
    }
}

#[test]
fn plan_is_read_only_canonical_and_self_hashed() {
    let fixture = fixture();
    let plan = fixture.plan().expect("plan");
    assert_eq!(fixture.store.mutations(), Vec::<String>::new());
    let keys: Vec<(&str, &str)> = plan["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| {
            (
                row["client_repo"].as_str().expect("client"),
                row["source_key"].as_str().expect("key"),
            )
        })
        .collect();
    assert_eq!(
        keys,
        [
            ("agent-lint", "run-logs/triage/agent-run.tar.gz"),
            ("larch", "run-logs/design/legacy-run.tar.gz"),
            ("larch", "run-logs/issue/modern-run.tar.gz"),
        ]
    );
    assert_eq!(
        plan["mappings"][0]["retained_target_only_keys"][0]["key"],
        json!("run-logs/status/smoke-run.tar.gz")
    );
    assert_eq!(
        plan["migration"]["migration_plan_file"],
        json!(MIGRATION_PLAN_FILE)
    );
    let provenance: Vec<&str> = plan["provenance"]
        .as_array()
        .expect("provenance")
        .iter()
        .map(|entry| entry["key"].as_str().expect("provenance key"))
        .collect();
    assert_eq!(
        provenance,
        [
            REPORT_KEY,
            "larch/migration/inventory.json",
            "larch/migration/residual-v1.tar.gz",
        ]
    );
    assert_eq!(
        plan["retention"]["earliest_deletion_at"],
        json!("2026-08-23T09:16:23Z")
    );
    assert_eq!(plan["aggregates"]["totals"]["objects"], json!(3));
    assert_eq!(
        plan["aggregates"]["by_archive_kind"]["legacy"]["archives"],
        json!(1)
    );
    let on_disk = fs::read(&fixture.request.output).expect("plan bytes");
    assert_eq!(on_disk, canonical_json(&plan).expect("canonical plan"));
    let digest = plan["plan_sha256"].as_str().expect("digest");
    assert!(load_cleanup_plan(&fixture.request.output, digest).is_ok());
    assert!(
        !String::from_utf8_lossy(&on_disk)
            .contains(fixture.directory.path().to_str().expect("UTF-8 path"))
    );
}

#[test]
fn reviewed_plan_tampering_is_rejected() {
    let fixture = fixture();
    let plan = fixture.plan().expect("plan");
    let tampered = fixture.directory.path().join("tampered.json");
    let resign = |mutate: &dyn Fn(&mut Value)| {
        let mut value = plan.clone();
        mutate(&mut value);
        let value = self_hashed(&value, "plan_sha256").expect("resigned plan");
        write_json_atomic(&tampered, &value).expect("tampered plan");
        load_cleanup_plan(&tampered, value["plan_sha256"].as_str().expect("digest")).err()
    };
    assert_eq!(
        load_cleanup_plan(&fixture.request.output, &"0".repeat(64))
            .err()
            .as_deref(),
        Some("cleanup plan digest does not match the reviewed pin")
    );
    let cases: Vec<ValueCase> = vec![
        (
            Box::new(|plan| plan["schema"] = json!("other")),
            "cleanup plan schema is invalid",
        ),
        (
            Box::new(|plan| {
                plan["mappings"][1]["source_uri"] = json!("s3://zhupanov/other");
            }),
            "live mapping is not allowlisted for agent-lint",
        ),
        (
            Box::new(|plan| plan["mappings"][1]["source_prefix"] = json!("agent-lint/")),
            "cleanup plan mapping prefixes are invalid",
        ),
        (
            Box::new(|plan| {
                let rows = plan["rows"].as_array_mut().expect("rows");
                rows.swap(1, 2);
            }),
            "cleanup plan rows are not unique and canonically ordered",
        ),
        (
            Box::new(|plan| {
                plan["rows"][0]["source_key"] = json!("run-logs/other/agent-run.tar.gz");
            }),
            "cleanup plan row identity is invalid",
        ),
        (
            Box::new(|plan| plan["rows"][0]["archive_kind"] = json!("legacy")),
            "cleanup plan row identity is invalid",
        ),
        (
            Box::new(|plan| plan["aggregates"]["totals"]["objects"] = json!(4)),
            "cleanup plan aggregates differ from its rows",
        ),
        (
            Box::new(|plan| plan["provenance"] = json!([])),
            "cleanup plan provenance is invalid",
        ),
        (
            Box::new(|plan| plan["provenance"][0]["key"] = json!(TARGET_SMOKE)),
            "cleanup plan provenance is invalid",
        ),
        (
            Box::new(|plan| plan["retention"]["retention_days"] = json!(1)),
            "cleanup plan retention evidence is invalid",
        ),
        (
            Box::new(|plan| plan["created_at"] = json!("2026-08-01T00:00:00Z")),
            "cleanup plan retention evidence is invalid",
        ),
    ];
    for (mutate, expected) in cases {
        assert_eq!(resign(&*mutate).as_deref(), Some(expected));
    }
}

#[test]
fn plan_rejects_source_and_target_drift_from_the_report() {
    let cases: Vec<StoreCase> = vec![
        (
            Box::new(|store| store.put("larch/run-logs/issue/late-run.tar.gz", b"late".to_vec())),
            "old source inventory differs from the migration report",
        ),
        (
            Box::new(|store| store.remove(AGENT_MODERN)),
            "old source inventory differs from the migration report",
        ),
        (
            Box::new(|store| store.put("larch/run-logs/issue/notes.txt", b"bad".to_vec())),
            "remote run-log inventory is invalid",
        ),
        (
            Box::new(|store| store.put("larch/run-logs/issue/empty-run.tar.gz", Vec::new())),
            "remote run-log inventory is invalid",
        ),
        (
            Box::new(|store| {
                store.put("larch/run-logs/issue/Modern-Run.tar.gz", b"case".to_vec());
            }),
            "remote run-log inventory is invalid",
        ),
        (
            Box::new(|store| *store.repeat_page_token.lock().expect("token lock") = true),
            "remote run-log listing repeated a page token",
        ),
        (
            Box::new(|store| *store.overlap_pages.lock().expect("overlap lock") = true),
            "remote run-log inventory is invalid",
        ),
        (
            Box::new(|store| store.remove(TARGET_AGENT)),
            "target inventory differs from the migration report",
        ),
        (
            Box::new(|store| {
                let mut grown = store.get(TARGET_MODERN).expect("target");
                grown.push(0);
                store.put(TARGET_MODERN, grown);
            }),
            "target inventory differs from the migration report",
        ),
        (
            Box::new(|store| {
                let size = store.get(TARGET_AGENT).expect("target").len();
                store.put(TARGET_AGENT, vec![0; size]);
            }),
            "target digest differs from the migration report",
        ),
        (
            Box::new(|store| {
                let size = store.get(LARCH_MODERN).expect("source").len();
                store.put(LARCH_MODERN, vec![1; size]);
            }),
            "old source archive differs from its proven migration digest",
        ),
        (
            Box::new(|store| {
                let size = store.get(LARCH_LEGACY).expect("legacy").len();
                store.put(LARCH_LEGACY, vec![0; size]);
            }),
            "old source archive differs from its proven migration digest",
        ),
        (
            Box::new(|store| {
                let size = store.get(TARGET_LEGACY).expect("legacy target").len();
                store.put(TARGET_LEGACY, vec![0; size]);
            }),
            "target digest differs from the migration report",
        ),
    ];
    for (mutate, expected) in cases {
        let fixture = fixture();
        mutate(&fixture.store);
        assert_eq!(fixture.plan().err().as_deref(), Some(expected));
        assert_eq!(fixture.store.mutations(), Vec::<String>::new());
    }
}

#[test]
fn apply_deletes_only_planned_old_keys_and_verify_publishes_once() {
    let fixture = fixture();
    let digest = fixture.planned_sha();
    let before = fixture.store.keys();
    assert_eq!(
        fixture.apply(&digest),
        Ok(ApplyOutcome {
            deleted: 3,
            resumed_skipped: 0
        })
    );
    assert_eq!(
        fixture.store.mutations(),
        [
            format!("delete {AGENT_MODERN}"),
            format!("delete {LARCH_LEGACY}"),
            format!("delete {LARCH_MODERN}"),
        ]
    );
    let after = fixture.store.keys();
    let removed: Vec<&String> = before.iter().filter(|key| !after.contains(key)).collect();
    assert_eq!(removed, [AGENT_MODERN, LARCH_LEGACY, LARCH_MODERN]);
    for retained in [
        TARGET_LEGACY,
        TARGET_MODERN,
        TARGET_AGENT,
        TARGET_SMOKE,
        REPORT_KEY,
        "larch/migration/inventory.json",
        "larch/migration/residual-v1.tar.gz",
    ] {
        assert!(after.iter().any(|key| key == retained), "{retained}");
    }
    let lines = fixture.audit_lines();
    assert_eq!(lines[0]["plan_sha256"], json!(digest));
    assert_eq!(lines[1]["kind"], json!("session"));
    assert!(
        lines[2..]
            .iter()
            .all(|line| line["kind"] == json!("deleted")
                && line["absence_verified"] == json!(true)
                && line["target_verified"] == json!(true))
    );

    assert_eq!(
        fixture.apply(&digest),
        Ok(ApplyOutcome {
            deleted: 0,
            resumed_skipped: 3
        })
    );
    assert_eq!(fixture.deletes().len(), 3);

    let report = fixture
        .verify(&digest, fixture.write_evidence(|_| {}), PUBLISH_KEY)
        .expect("verification");
    assert_eq!(report["target_and_provenance_retained"], json!(true));
    assert_eq!(report["deleted"]["objects"], json!(3));
    assert_eq!(report["target_verification"]["objects"], json!(3));
    assert_eq!(
        report["target_verification"]["retained_target_only_objects"],
        json!(1)
    );
    assert_eq!(report["cleanup_plan_sha256"], json!(digest));
    assert_eq!(report["mappings"][0]["source_objects_remaining"], json!(0));
    let published = fixture.store.get(PUBLISH_KEY).expect("published report");
    assert_eq!(published, canonical_json(&report).expect("report bytes"));
    assert!(
        !String::from_utf8_lossy(&published)
            .contains(fixture.directory.path().to_str().expect("UTF-8 path"))
    );
    let mut unsigned = report.as_object().expect("report object").clone();
    unsigned.remove("report_sha256");
    assert_eq!(
        sha256_bytes(&canonical_json(&Value::Object(unsigned)).expect("canonical")),
        report["report_sha256"].as_str().expect("digest")
    );
    assert_eq!(
        fixture
            .store
            .mutations()
            .iter()
            .filter(|call| call.starts_with("upload "))
            .collect::<Vec<_>>(),
        [&format!("upload {PUBLISH_KEY}")]
    );
}

#[test]
fn apply_refuses_any_drift_before_its_first_delete() {
    let cases: Vec<StoreCase> = vec![
        (
            Box::new(|store| store.put("larch/run-logs/issue/late-run.tar.gz", b"late".to_vec())),
            "old source prefix contains an unplanned object",
        ),
        (
            Box::new(|store| {
                let mut changed = store.get(LARCH_MODERN).expect("source");
                changed[0] ^= 1;
                store.put(LARCH_MODERN, changed);
            }),
            "source object changed after planning",
        ),
        (
            Box::new(|store| store.remove(LARCH_LEGACY)),
            "planned source object is absent without a completed audit row",
        ),
        (
            Box::new(|store| {
                let mut changed = store.get(TARGET_AGENT).expect("target");
                changed[0] ^= 1;
                store.put(TARGET_AGENT, changed);
            }),
            "target object is missing or changed after planning",
        ),
        (
            Box::new(|store| store.remove(TARGET_MODERN)),
            "target object is missing or changed after planning",
        ),
        (
            Box::new(|store| store.remove(TARGET_SMOKE)),
            "target object is missing or changed after planning",
        ),
    ];
    for (mutate, expected) in cases {
        let fixture = fixture();
        let digest = fixture.planned_sha();
        mutate(&fixture.store);
        assert_eq!(fixture.apply(&digest).err().as_deref(), Some(expected));
        assert_eq!(fixture.deletes(), Vec::<String>::new());
        let lines = fixture.audit_lines();
        let failure = lines.last().expect("failure line");
        assert_eq!(failure["kind"], json!("failure"));
        assert_eq!(failure["error_token"], json!(error_token(expected)));
        assert!(
            !fs::read_to_string(fixture.audit())
                .expect("audit")
                .contains(fixture.directory.path().to_str().expect("UTF-8 path"))
        );
    }

    let fixture = fixture();
    let digest = fixture.planned_sha();
    assert_eq!(
        fixture.apply(&"0".repeat(64)).err().as_deref(),
        Some("cleanup plan digest does not match the reviewed pin")
    );
    let early = ApplyRequest {
        plan: fixture.request.output.clone(),
        plan_sha256: digest,
        audit: fixture.audit(),
        operator: "test-operator".to_owned(),
        approved_at: "2026-08-01T00:00:00Z".to_owned(),
    };
    assert_eq!(
        fixture
            .runtime
            .block_on(apply_cleanup(
                &fixture.store,
                &fixture.store,
                &early,
                at(APPLY_TIME)
            ))
            .err()
            .as_deref(),
        Some("approval time is outside the plan's deletion window")
    );
    assert!(!fixture.audit().exists());
    assert_eq!(fixture.deletes(), Vec::<String>::new());
}

#[test]
fn interrupted_apply_resumes_only_from_the_same_plan_and_audit() {
    let fixture = fixture();
    let digest = fixture.planned_sha();
    *fixture.store.fail_delete.lock().expect("fault lock") = Some(LARCH_LEGACY.to_owned());
    assert_eq!(
        fixture.apply(&digest).err().as_deref(),
        Some("S3 object-store conditional delete failed")
    );
    let failure = fixture.audit_lines().pop().expect("failure line");
    assert_eq!(
        failure["error_token"],
        json!("s3-object-store-conditional-delete-failed")
    );
    assert_eq!(
        failure["last_attempted_key"],
        json!("run-logs/design/legacy-run.tar.gz")
    );
    assert_eq!(
        failure["source_objects_remaining"],
        json!({"agent-lint": 0, "larch": 2})
    );
    assert_eq!(
        failure["target_objects"],
        json!({"agent-lint": 1, "larch": 3})
    );

    *fixture.store.fail_delete.lock().expect("fault lock") = None;
    assert_eq!(
        fixture.apply(&digest),
        Ok(ApplyOutcome {
            deleted: 2,
            resumed_skipped: 1
        })
    );
    assert_eq!(
        fixture.deletes(),
        [
            format!("delete {AGENT_MODERN}"),
            format!("delete {LARCH_LEGACY}"),
            format!("delete {LARCH_LEGACY}"),
            format!("delete {LARCH_MODERN}"),
        ]
    );

    let agent = fixture.store.get(TARGET_AGENT).expect("target bytes");
    fixture.store.put(AGENT_MODERN, agent);
    assert_eq!(
        fixture.apply(&digest).err().as_deref(),
        Some("audited source deletion reappeared")
    );
    fixture.store.remove(AGENT_MODERN);
}

#[test]
fn apply_refuses_foreign_or_malformed_audit_files() {
    let fixture = fixture();
    let digest = fixture.planned_sha();
    let foreign = fixture.directory.path().join("foreign-audit.ndjson");
    let request = ApplyRequest {
        plan: fixture.request.output.clone(),
        plan_sha256: digest.clone(),
        audit: foreign.clone(),
        operator: "test-operator".to_owned(),
        approved_at: APPROVED_AT.to_owned(),
    };
    let apply_with = |audit: &str| {
        fs::write(&foreign, audit).expect("audit fixture");
        fixture
            .runtime
            .block_on(apply_cleanup(
                &fixture.store,
                &fixture.store,
                &request,
                at(APPLY_TIME),
            ))
            .err()
    };
    let header = format!(
        "{}\n",
        json!({"kind": "header", "plan_sha256": digest, "schema": AUDIT_SCHEMA})
    );
    let bogus_deletion = json!({
        "absence_verified": true, "client_repo": "larch", "deleted_at": APPLY_TIME,
        "etag": "\"x\"", "key": "run-logs/issue/modern-run.tar.gz", "kind": "deleted",
        "size": 1, "status": "deleted", "target_verified": true,
    });
    for (audit, expected) in [
        (
            format!(
                "{}\n",
                json!({"kind": "header", "plan_sha256": "0".repeat(64), "schema": AUDIT_SCHEMA})
            ),
            "cleanup audit is bound to a different plan",
        ),
        (
            header.trim_end().to_owned(),
            "cleanup audit is invalid or ends with a partial line",
        ),
        (
            format!("{header}{bogus_deletion}\n"),
            "cleanup audit deletion differs from the plan",
        ),
        (
            format!("{header}{header}"),
            "cleanup audit header is invalid",
        ),
    ] {
        assert_eq!(apply_with(&audit).as_deref(), Some(expected));
    }
    assert_eq!(fixture.deletes(), Vec::<String>::new());
}

#[test]
fn absent_source_with_audit_evidence_is_skipped_and_without_it_stops() {
    let fixture = fixture();
    let digest = fixture.planned_sha();
    fixture.store.remove(AGENT_MODERN);
    assert_eq!(
        fixture.apply(&digest).err().as_deref(),
        Some("planned source object is absent without a completed audit row")
    );
    let deletion = json!({
        "absence_verified": true,
        "client_repo": "agent-lint",
        "deleted_at": APPLY_TIME,
        "etag": etag(&fixture.store.get(TARGET_AGENT).expect("target")),
        "key": "run-logs/triage/agent-run.tar.gz",
        "kind": "deleted",
        "size": fixture.store.get(TARGET_AGENT).expect("target").len(),
        "status": "deleted",
        "target_verified": true,
    });
    let audit = fs::read_to_string(fixture.audit()).expect("audit");
    fs::write(fixture.audit(), format!("{audit}{deletion}\n")).expect("audit with evidence");
    assert_eq!(
        fixture.apply(&digest),
        Ok(ApplyOutcome {
            deleted: 2,
            resumed_skipped: 1
        })
    );
}

#[test]
fn verify_refuses_incomplete_changed_or_unproven_state() {
    let fixture = fixture();
    let digest = fixture.planned_sha();
    let evidence = fixture.write_evidence(|_| {});
    assert_eq!(
        fixture
            .verify(&digest, evidence.clone(), PUBLISH_KEY)
            .err()
            .as_deref(),
        Some("cleanup audit lacks a completed deletion")
    );
    fixture.apply(&digest).expect("apply");
    for key in [
        "larch/larch/migration-reports/20260901T000000Z.json",
        "larch/migration-reports/20260901T000000Z-old-prefix-cleanup-v1.json",
        "larch/larch/run-logs/20260901T000000Z-old-prefix-cleanup-v1.json",
        "larch/larch/migration-reports/-old-prefix-cleanup-v1.json/",
    ] {
        assert!(
            fixture.verify(&digest, evidence.clone(), key).is_err(),
            "{key}"
        );
    }
    let evidence_cases: Vec<ValueCase> = vec![
        (
            Box::new(|value| value["larch"]["warm_downloaded"] = json!(1)),
            "cold or warm reader validation did not pass",
        ),
        (
            Box::new(|value| value["agent-lint"]["warm_repaired"] = json!(1)),
            "cold or warm reader validation did not pass",
        ),
        (
            Box::new(|value| value["larch"]["cold_downloaded"] = json!(2)),
            "cold or warm reader validation did not pass",
        ),
        (
            Box::new(|value| value["larch"]["analysis_consumers"] = json!(["../x"])),
            "cold or warm reader validation did not pass",
        ),
        (
            Box::new(|value| value["larch"]["extra"] = json!(1)),
            "sync evidence fields are invalid",
        ),
    ];
    for (mutate, expected) in evidence_cases {
        let evidence = fixture.write_evidence(|value| mutate(value));
        assert_eq!(
            fixture
                .verify(&digest, evidence, PUBLISH_KEY)
                .err()
                .as_deref(),
            Some(expected)
        );
    }
    let evidence = fixture.write_evidence(|_| {});
    fixture.store.put(
        "agent-lint/run-logs/issue/late-run.tar.gz",
        b"late".to_vec(),
    );
    assert_eq!(
        fixture
            .verify(&digest, evidence.clone(), PUBLISH_KEY)
            .err()
            .as_deref(),
        Some("old source prefix is not empty")
    );
    fixture
        .store
        .remove("agent-lint/run-logs/issue/late-run.tar.gz");
    fixture
        .store
        .put("larch/migration/residual-v1.tar.gz", b"changed!".to_vec());
    assert_eq!(
        fixture
            .verify(&digest, evidence.clone(), PUBLISH_KEY)
            .err()
            .as_deref(),
        Some("migration provenance object changed after planning")
    );
    fixture
        .store
        .put("larch/migration/residual-v1.tar.gz", b"residual".to_vec());
    let mut changed = fixture.store.get(TARGET_MODERN).expect("target");
    changed[0] ^= 1;
    fixture.store.put(TARGET_MODERN, changed);
    assert_eq!(
        fixture
            .verify(&digest, evidence, PUBLISH_KEY)
            .err()
            .as_deref(),
        Some("target object is missing or changed after cleanup")
    );
    assert!(fixture.store.get(PUBLISH_KEY).is_none());
}

#[test]
fn command_requires_exact_authorization_before_storage_access() {
    let plan = [
        "--plan",
        "plan.json",
        "--plan-sha256",
        "0",
        "--audit",
        "audit.ndjson",
        "--operator",
        "tester",
        "--approved-at",
        APPROVED_AT,
    ];
    let with = |extra: &[&str]| {
        let mut arguments = vec!["apply"];
        arguments.extend(plan);
        arguments.extend(extra);
        cleanup_old_prefixes(&argv(&arguments))
    };
    assert_eq!(with(&[]), ExitCode::FAILURE);
    assert_eq!(
        with(&["--authorize-old-prefix-deletion"]),
        ExitCode::FAILURE
    );
    assert_eq!(
        with(&["--confirm-rollback-not-required"]),
        ExitCode::FAILURE
    );
    assert_eq!(
        with(&["--authorize-old", "--confirm-rollback"]),
        ExitCode::FAILURE
    );
    assert_eq!(
        with(&["--authorize-old-prefix-deletion=yes"]),
        ExitCode::from(2)
    );
    assert_eq!(
        cleanup_old_prefixes(&argv(&[
            "verify",
            "--plan",
            "p",
            "--plan-sha256",
            "0",
            "--audit",
            "a",
            "--work-dir",
            "w",
            "--sync-evidence",
            "s",
            "--final-report",
            "f",
            "--publish-report-key",
            PUBLISH_KEY,
        ])),
        ExitCode::FAILURE
    );
    for (arguments, expected) in [
        (vec![], ExitCode::from(2)),
        (vec!["unknown"], ExitCode::from(2)),
        (vec!["--help"], ExitCode::SUCCESS),
        (vec!["plan", "--help"], ExitCode::SUCCESS),
        (vec!["apply", "--help"], ExitCode::SUCCESS),
        (vec!["verify", "--help"], ExitCode::SUCCESS),
        (vec!["plan"], ExitCode::from(2)),
        (vec!["apply", "--unknown"], ExitCode::from(2)),
        (vec!["verify"], ExitCode::from(2)),
    ] {
        assert_eq!(
            cleanup_old_prefixes(&argv(&arguments)),
            expected,
            "{arguments:?}"
        );
    }
}

#[test]
fn error_tokens_are_fixed_and_path_free() {
    assert_eq!(
        error_token("refusing symlinked path or ancestor: /Users/someone/work"),
        "refusing-symlinked-path-or-ancestor"
    );
    assert_eq!(
        error_token("S3 object-store conditional delete failed"),
        "s3-object-store-conditional-delete-failed"
    );
    assert_eq!(error_token(": /tmp/x"), "unclassified-error");
    assert!(error_token(&"x ".repeat(200)).len() <= 96);
}
