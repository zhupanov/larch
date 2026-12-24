# Old run-log prefix cleanup: 2026-12-01

This historical record covers the completed cleanup of issue #7957 (originally
`character-ai/larch#7967`). The cleanup command and its deletion authority have
been removed, so nothing here is an instruction to run. The cleanup used
`run-log cleanup-old-prefixes` at commit
`e7c2b839453ea41d6dac03e7ba8a91ab56d418a4`. The client repositories ran larch
`v57.0.22`.

## Result

The old repository-first prefixes are retired and empty:

```text
s3://zhupanov/larch/run-logs/
s3://zhupanov/agent-lint/run-logs/
```

The tool-first prefixes are the only supported remote run-log locations:

```text
s3://zhupanov/larch/larch/run-logs/
s3://zhupanov/larch/agent-lint/run-logs/
```

Bucket versioning is off. Rollback to the old layout is no longer available.

```text
report_uri=s3://zhupanov/larch/larch/migration-reports/20261201T080706Z-old-prefix-cleanup-v1.json
report_sha256=e94ea4883ee757deec6809c2dd5c9da0b1485c0e5f0c5c2c53310e7bb89d6881
cleanup_plan_sha256=455c9a307fa1f9c3dbfca8c60d4d5df222dc34ca6f6c0469ed6eec17eba5d666
deleted_objects=2672
old_prefix_objects=0
target_and_provenance_retained=true
```

| Client | Deleted objects | Deleted bytes | Retained target-only objects at plan time |
|---|---:|---:|---:|
| `larch` | 2,667 | 90,728,193 | 369 |
| `agent-lint` | 5 | 5,024 | 1 |

## Authority and retention

The frozen #7966 migration plan file was no longer available. With operator
approval, the cleanup used the #7966 final report as its authority. That
report pins the plan digest.

```text
migration_report=s3://zhupanov/larch/larch/migration-reports/20260724T072700Z-run-log-layout-v1.json
migration_report_sha256=33906c3093421d628b4d6d51727e5b43fbd064c2b057fe9f7bf2a65a5cf04fdc
pinned_migration_plan_sha256=77fc8d719b4b3d2b55cb5bdddd5b1b5b897daa80cfa0aa9efee5e9ac1b819c5f
migration_completed_at=2026-07-24T09:16:23Z
earliest_deletion_at=2026-08-23T09:16:23Z
```

Both client repositories had `tools-config.toml` SHA-256
`08c3bba8e4c6e7c9ff1ee62018fafa3d093030dbe325d7edc56272e7f600147c`. No
retention reset event was found:

- each old prefix still held exactly the frozen source keys;
- every migrated target still matched its reported size and digest.

Current larch reads only the `v2` pending-publication root. Two inert v1
pending records that name the old root stayed untouched. One was already
published to both layouts, and the other is a stale test fixture.

## Timeline

| Phase | UTC time |
|---|---|
| Plan created | `2026-12-01T06:37:40Z` |
| Apply approved by the operator | `2026-12-01T07:25:30Z` |
| Apply completed, no errors or resumes | `2026-12-01T07:41:14Z` |
| Independent verification completed | `2026-12-01T08:29:54Z` |

## Verification

The plan downloaded and hashed every source:

- every modern source was byte-identical to its target;
- every legacy source matched the pinned legacy inventory.

It also re-hashed and materialized every migrated target. Apply rechecked both
complete inventories before the first delete. It then deleted each planned key
with an ETag `If-Match` condition and confirmed the source was absent and the
target was unchanged.

Independent verification listed both old prefixes as empty. It re-hashed and
materialized all 2,672 migrated targets:

- members: 189,586;
- compressed bytes: 100,132,302;
- expanded bytes: 465,398,169;
- manifest-less archives: 0.

It also confirmed that every post-cutover target and every provenance object
was unchanged.

After deletion, one `status` smoke run from each client published only to its
tool-first target:

```text
s3://zhupanov/larch/larch/run-logs/status/7957-larch-smoke.tar.gz
s3://zhupanov/larch/agent-lint/run-logs/status/7957-agent-lint-smoke.tar.gz
```

Isolated cache validation:

| Client | Cold listed/downloaded | Warm present/downloaded/repaired | Storage-origin ID |
|---|---:|---:|---|
| `larch` | 3,037 / 3,037 | 3,037 / 0 / 0 | `562c7e27af5a311f8cc0cc3b9a9cb730da86b31f3777891547296733c76f22f9` |
| `agent-lint` | 7 / 7 | 7 / 0 / 0 | `bb85112595c03e760c340d688d07e10f3b77d7f0ddb9ddb25b9438aa46858ebd` |

Difficulty calibration and fluff analysis completed against the returned larch
corpus.

## Retained provenance

The cleanup kept:

- the pinned legacy inventory;
- the residual archive under `s3://zhupanov/larch/migration/`;
- every report under `s3://zhupanov/larch/larch/migration-reports/`.

Deleting those provenance objects needs a separate retention decision. Local
legacy caches and pending state were outside this remote cleanup.
